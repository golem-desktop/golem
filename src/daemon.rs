use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{Mutex, Notify};

use crate::atspi::{Atspi, Element};
use crate::capture::{self, Latest};
use crate::command;
use crate::desktop::Desktop;
use crate::host;
use crate::input::Input;
use crate::mutter::Mutter;

#[derive(Serialize, Deserialize, Debug)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Request {
    Status,
    Shot {
        region: Option<[u32; 4]>,
    },
    Act {
        lines: Vec<String>,
        shot: bool,
        #[serde(default)]
        human: bool,
    },
    Run {
        argv: Vec<String>,
    },
    Elements {
        app: Option<String>,
        all: bool,
        hidden: bool,
    },
    Env,
    Down,
}

pub fn socket_path() -> PathBuf {
    host::runtime_dir().join("sock")
}

fn shots_dir() -> PathBuf {
    socket_path().with_file_name("shots")
}

struct Agent {
    desktop: Desktop,
    input: Input,
    frames: Latest,
    shot_no: std::sync::atomic::AtomicU64,
    bus: zbus::Connection,
    atspi: Mutex<Option<Arc<Atspi>>>,
    elements: Mutex<Vec<Element>>,
}

impl Agent {
    async fn atspi(&self) -> Result<Arc<Atspi>> {
        let mut slot = self.atspi.lock().await;
        if let Some(a) = slot.as_ref() {
            return Ok(a.clone());
        }
        let a = Arc::new(Atspi::connect(&self.bus).await?);
        *slot = Some(a.clone());
        Ok(a)
    }

    async fn element(&self, n: usize) -> Result<Element> {
        let els = self.elements.lock().await;
        els.iter()
            .find(|e| e.id == n)
            .cloned()
            .with_context(|| format!("no #{n}; run `golem elements` first"))
    }
}

pub async fn serve(width: u32, height: u32) -> Result<()> {
    let t0 = Instant::now();
    let sock = socket_path();
    std::fs::create_dir_all(sock.parent().unwrap())?;
    std::fs::create_dir_all(shots_dir())?;
    let desktop = Desktop::start(width, height).await?;
    let conn = desktop.connect().await?;
    let mutter = Mutter::start(&conn, "Meta-0").await?;
    let frames = capture::spawn(mutter.node_id, 30);
    // The pointer starts in the top-left hot corner, where the first move would open the overview.
    let centre = (width as f64 / 2.0, height as f64 / 2.0);
    mutter.motion(centre.0, centre.1).await?;
    // Mutter drops the first key event of a new virtual keyboard; spend it on a lone Shift.
    mutter.keysym(0xffe1, true).await?;
    mutter.keysym(0xffe1, false).await?;
    let input = Input::new(mutter, (width as f64, height as f64), centre);
    let _ = std::fs::remove_file(&sock);
    let listener = UnixListener::bind(&sock)?;
    eprintln!("desktop {width}x{height} up in {:?}", t0.elapsed());

    let agent = Arc::new(Agent {
        desktop,
        input,
        frames,
        shot_no: 0.into(),
        bus: conn,
        atspi: Mutex::new(None),
        elements: Mutex::new(Vec::new()),
    });
    let lock = Arc::new(Mutex::new(()));
    let stop = Arc::new(Notify::new());
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                let (conn, _) = accepted?;
                let (agent, lock, stop) = (agent.clone(), lock.clone(), stop.clone());
                tokio::spawn(async move {
                    if let Err(e) = client(conn, &agent, &lock, &stop).await {
                        eprintln!("client: {e:#}");
                    }
                });
            }
            _ = stop.notified() => break,
        }
    }
    let _ = std::fs::remove_file(&sock);
    close_apps(&agent.desktop.wayland).await;
    drop(agent);
    Ok(())
}

/// Asks the apps of the hidden desktop to quit before the compositor goes away, so a browser
/// saves its session instead of restoring it as a crash next time.
async fn close_apps(wayland: &str) {
    // gnome-shell is started without WAYLAND_DISPLAY, so only apps match.
    let needle = format!("WAYLAND_DISPLAY={wayland}");
    let running = || {
        let script = r#"grep -lzxF -e "$1" /proc/[0-9]*/environ 2>/dev/null"#;
        let out = host::program("sh")
            .args(["-c", script, "sh", &needle])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default();
        out.lines()
            .filter_map(|l| l.split('/').nth(2).map(String::from))
            .collect::<Vec<_>>()
    };
    let pids = running();
    if pids.is_empty() {
        return;
    }
    let _ = host::program("kill").args(&pids).status();
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline && running().iter().any(|p| pids.contains(p)) {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn client(conn: UnixStream, agent: &Agent, lock: &Mutex<()>, stop: &Notify) -> Result<()> {
    let (r, mut w) = conn.into_split();
    let mut lines = BufReader::new(r).lines();
    while let Some(line) = lines.next_line().await? {
        let req: Request = serde_json::from_str(&line)?;
        let down = matches!(req, Request::Down);
        let reply = {
            let _g = lock.lock().await;
            match handle(req, agent).await {
                Ok(v) => v,
                Err(e) => json!({ "error": format!("{e:#}") }),
            }
        };
        w.write_all(format!("{reply}\n").as_bytes()).await?;
        if down {
            stop.notify_one();
        }
    }
    Ok(())
}

async fn handle(req: Request, a: &Agent) -> Result<Value> {
    let t = Instant::now();
    Ok(match req {
        Request::Status => {
            let (seq, age) = a
                .frames
                .with(|f| f.map(|f| (f.seq, f.at.elapsed().as_millis())))
                .unwrap_or((0, 0));
            json!({ "width": a.desktop.width, "height": a.desktop.height, "frames": seq, "last_frame_ms_ago": age })
        }
        Request::Env => {
            json!({ "env": a.desktop.env().into_iter().collect::<std::collections::BTreeMap<_, _>>() })
        }
        Request::Down => json!({ "ok": true }),
        Request::Shot { region } => {
            wait_first_frame(&a.frames).await?;
            let path = save_shot(a, region)?;
            json!({ "shot": path, "ms": t.elapsed().as_millis() })
        }
        Request::Run { argv } => {
            let Some((prog, args)) = argv.split_first() else {
                bail!("nothing to run")
            };
            let log = std::fs::File::create(crate::state_dir().join("apps.log"))?;
            let mut app = host::program(prog).unset("DISPLAY").detached();
            for (k, v) in a.desktop.env() {
                app = app.env(k, v);
            }
            let mut cmd = app.args(args);
            cmd.stdin(Stdio::null())
                .stdout(log.try_clone()?)
                .stderr(log);
            unsafe {
                use std::os::unix::process::CommandExt;
                cmd.pre_exec(|| {
                    libc::setsid();
                    Ok(())
                });
            }
            let mut child = cmd.spawn().with_context(|| format!("spawn {prog}"))?;
            if host::flatpak() {
                // Only the helper's exit code tells that the program is missing.
                tokio::time::sleep(Duration::from_millis(300)).await;
                if child.try_wait()?.is_some_and(|s| s.code() == Some(127)) {
                    bail!("spawn {prog}: not found");
                }
                json!({})
            } else {
                json!({ "pid": child.id() })
            }
        }
        Request::Elements { app, all, hidden } => {
            let at = a.atspi().await?;
            let (app, els) = at.elements(app.as_deref(), all, hidden).await?;
            let lines: Vec<String> = els.iter().map(Element::line).collect();
            *a.elements.lock().await = els;
            json!({ "app": app, "elements": lines, "ms": t.elapsed().as_millis() })
        }
        Request::Act { lines, shot, human } => {
            let before = a.frames.with(|f| f.map(|f| f.seq)).unwrap_or(0);
            let mut done = Vec::new();
            for line in &lines {
                for l in line.lines().map(str::trim).filter(|l| !l.is_empty()) {
                    let cmd = command::parse(l).with_context(|| format!("{l:?}"))?;
                    let note = run_one(a, &cmd, human)
                        .await
                        .with_context(|| format!("{l:?}"))?;
                    done.push(match note {
                        Some(n) => format!("{l} -> {n}"),
                        None => l.to_string(),
                    });
                }
            }
            let acted = t.elapsed().as_millis();
            let mut out = json!({ "done": done, "act_ms": acted });
            if shot {
                let settled = settle(&a.frames, before).await;
                out["changed"] = json!(settled.changed);
                out["settle_ms"] = json!(settled.waited.as_millis());
                out["shot"] = json!(save_shot(a, None)?);
            }
            out["ms"] = json!(t.elapsed().as_millis());
            out
        }
    })
}

async fn run_one(a: &Agent, cmd: &command::Command, human: bool) -> Result<Option<String>> {
    use command::Command::*;
    match cmd {
        PressElement(n) => a.atspi().await?.press(&a.element(*n).await?).await?,
        FocusElement(n) => a.atspi().await?.focus(&a.element(*n).await?).await?,
        TypeElement(n, text) => {
            let at = a.atspi().await?;
            let el = a.element(*n).await?;
            if !at.set_text(&el, text).await? {
                at.focus(&el).await?;
                a.input
                    .run(
                        &Type(text.clone()),
                        (a.desktop.width, a.desktop.height),
                        human,
                    )
                    .await?;
            }
        }
        WaitFor {
            text,
            gone,
            timeout,
        } => return wait_for(a, text, *gone, *timeout).await.map(Some),
        WaitIdle(timeout) => return wait_idle(&a.frames, *timeout).await.map(Some),
        other => {
            a.input
                .run(other, (a.desktop.width, a.desktop.height), human)
                .await?
        }
    }
    Ok(None)
}

/// Polls the active app's tree; the elements seen last become the #N targets, as after `golem elements`.
async fn wait_for(a: &Agent, text: &str, gone: bool, timeout: u64) -> Result<String> {
    let at = a.atspi().await?;
    let needle = text.to_lowercase();
    let start = Instant::now();
    let deadline = start + Duration::from_millis(timeout);
    loop {
        // The tree can briefly vanish while a page swaps documents: treat that as "not there yet".
        let els = at.snapshot().await.map(|(_, e)| e).unwrap_or_default();
        // The window title and tab names show the new page's title before its content is there.
        let page = els.iter().any(|e| e.in_page);
        let hit = els
            .iter()
            .filter(|e| e.in_page || !page)
            .find(|e| e.mentions(&needle))
            .map(Element::line);
        let ms = start.elapsed().as_millis();
        let empty = els.is_empty();
        *a.elements.lock().await = els;
        match (hit, gone) {
            (Some(line), false) => return Ok(format!("{line} ({ms} ms)")),
            (None, true) if !empty => return Ok(format!("gone ({ms} ms)")),
            _ => {}
        }
        if Instant::now() >= deadline {
            bail!(
                "{text:?} {} after {timeout} ms",
                if gone { "still there" } else { "not found" }
            );
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Idle once no frame has come for a while: a page that is still loading keeps repainting.
async fn wait_idle(frames: &Latest, timeout: u64) -> Result<String> {
    const QUIET: Duration = Duration::from_millis(300);
    let start = Instant::now();
    loop {
        tokio::time::sleep(Duration::from_millis(20)).await;
        let age = frames.with(|f| f.map(|f| f.at.elapsed())).unwrap_or(QUIET);
        let waited = start.elapsed();
        if age >= QUIET && waited >= QUIET {
            return Ok(format!("idle ({} ms)", waited.as_millis()));
        }
        if waited.as_millis() as u64 >= timeout {
            bail!("screen still changing after {timeout} ms");
        }
    }
}

async fn wait_first_frame(frames: &Latest) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(5);
    while frames.with(|f| f.is_none()) {
        if Instant::now() > deadline {
            bail!("no frame from the screen cast");
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Ok(())
}

struct Settled {
    changed: bool,
    waited: Duration,
}

/// Mutter only sends a frame when the screen changes, so the screen has settled once frames stop coming.
async fn settle(frames: &Latest, before: u64) -> Settled {
    const QUIET: Duration = Duration::from_millis(120);
    const FIRST_CHANGE: Duration = Duration::from_millis(350);
    const MAX: Duration = Duration::from_millis(3000);
    let start = Instant::now();
    loop {
        tokio::time::sleep(Duration::from_millis(15)).await;
        let (seq, age) = frames
            .with(|f| f.map(|f| (f.seq, f.at.elapsed())))
            .unwrap_or((0, Duration::ZERO));
        let changed = seq != before;
        let waited = start.elapsed();
        if (changed && age >= QUIET) || (!changed && waited >= FIRST_CHANGE) || waited >= MAX {
            return Settled { changed, waited };
        }
    }
}

fn save_shot(a: &Agent, region: Option<[u32; 4]>) -> Result<String> {
    let png = a
        .frames
        .with(|f| f.map(|f| capture::to_png(f, region)))
        .context("no frame yet")??;
    let n = a.shot_no.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = shots_dir();
    let path = dir.join(format!("{n:05}.png"));
    std::fs::write(&path, png)?;
    if n >= 50 {
        let _ = std::fs::remove_file(dir.join(format!("{:05}.png", n - 50)));
    }
    Ok(path.display().to_string())
}

pub async fn request(req: &Request) -> Result<Value> {
    let mut conn = UnixStream::connect(socket_path()).await?;
    conn.write_all(format!("{}\n", serde_json::to_string(req)?).as_bytes())
        .await?;
    let mut line = String::new();
    BufReader::new(conn).read_line(&mut line).await?;
    let v: Value = serde_json::from_str(&line).context("daemon closed the connection")?;
    if let Some(e) = v.get("error") {
        bail!("{}", e.as_str().unwrap_or_default());
    }
    Ok(v)
}

pub async fn ensure_running(width: u32, height: u32) -> Result<bool> {
    if UnixStream::connect(socket_path()).await.is_ok() {
        return Ok(false);
    }
    let log = crate::state_dir().join("daemon.log");
    let size = format!("{width}x{height}");
    // A transient user service, so the desktop outlives the cgroup of whoever started it
    // (an agent session that gets restarted takes its whole scope down with it).
    // The service starts from the user manager's environment, not from ours.
    let unit = match std::env::var_os("GOLEM_RUNTIME_DIR") {
        Some(_) => format!(
            "--setenv=GOLEM_RUNTIME_DIR={}",
            std::path::absolute(host::runtime_dir())?.display()
        ),
        None => "--unit=golem".into(),
    };
    let systemd = host::program("systemd-run")
        .args([
            "--user",
            "--quiet",
            "--collect",
            &unit,
            "--property=KillMode=mixed",
            &format!("--property=StandardError=truncate:{}", log.display()),
        ])
        .args(host::golem())
        .args(["daemon", "--size", &size])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    if !systemd.is_ok_and(|s| s.success()) {
        let mut cmd = std::process::Command::new(std::env::current_exe()?);
        cmd.args(["daemon", "--size", &size])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(&log)?);
        unsafe {
            use std::os::unix::process::CommandExt;
            cmd.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
        cmd.spawn()?;
    }
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        if UnixStream::connect(socket_path()).await.is_ok()
            && request(&Request::Status).await.is_ok()
        {
            return Ok(true);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    bail!(
        "daemon did not start, see {}",
        crate::state_dir().join("daemon.log").display()
    )
}
