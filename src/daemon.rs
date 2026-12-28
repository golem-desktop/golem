use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{Mutex, Notify};

use crate::atspi::{Atspi, Element};
use crate::capture::{self, Latest};
use crate::command::{self, WindowRef};
use crate::desktop::Desktop;
use crate::host;
use crate::input::Input;
use crate::live::{self, Portal, Window, Windows};
use crate::mutter::Mutter;
use crate::remote::Remote;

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
    Windows,
    Down,
}

/// The user's own desktop has a daemon apart, next to the one of the hidden desktop.
fn dir(live: bool) -> PathBuf {
    let dir = host::runtime_dir();
    if live { dir.join("live") } else { dir }
}

fn socket_path(live: bool) -> PathBuf {
    dir(live).join("sock")
}

struct Screen {
    input: Input,
    frames: Latest,
    /// Place on the whole desktop, in logical pixels.
    x: i32,
    y: i32,
    width: u32,
    height: u32,
}

impl Screen {
    /// Screenshots of a scaled screen have more pixels than the desktop counts for it.
    fn frame(&self) -> (u32, u32) {
        self.frames
            .with(|f| f.map(|f| (f.width, f.height)))
            .unwrap_or((self.width, self.height))
    }

    fn holds(&self, (x, y): (i32, i32)) -> bool {
        (self.x..self.x + self.width as i32).contains(&x)
            && (self.y..self.y + self.height as i32).contains(&y)
    }
}

struct Live {
    portal: Arc<Portal>,
    windows: Windows,
    listed: Mutex<Vec<Window>>,
}

struct Agent {
    /// None when golem drives the user's own desktop.
    desktop: Option<Desktop>,
    live: Option<Live>,
    screens: Vec<Screen>,
    current: AtomicUsize,
    shots: PathBuf,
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
        let a = Arc::new(Atspi::connect(&self.bus, self.live.is_some()).await?);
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

    fn screen(&self) -> &Screen {
        &self.screens[self.current.load(Ordering::Relaxed)]
    }

    fn live(&self) -> Result<&Live> {
        self.live
            .as_ref()
            .context("only `golem --live` has screens and windows to choose from")
    }

    fn screen_of(&self, w: &Window) -> Option<usize> {
        self.screens.iter().position(|s| s.holds(w.centre()))
    }

    async fn windows(&self) -> Result<Vec<String>> {
        let live = self.live()?;
        let all = live.windows.list().await?;
        let lines = all
            .iter()
            .enumerate()
            .map(|(i, w)| w.line(i + 1, self.screen_of(w).map(|s| s + 1)))
            .collect();
        *live.listed.lock().await = all;
        Ok(lines)
    }

    /// Brings a window to the front, and points screenshots and clicks at its screen.
    async fn activate(&self, target: &WindowRef) -> Result<String> {
        let live = self.live()?;
        let id = match target {
            WindowRef::Number(n) => {
                let listed = live.listed.lock().await;
                let w = n.checked_sub(1).and_then(|i| listed.get(i));
                w.with_context(|| format!("no window {n}; run `golem --live windows` first"))?
                    .id
            }
            WindowRef::Text(t) => {
                live::find(&live.windows.list().await?, t)
                    .with_context(|| format!("no window matches {t:?}"))?
                    .id
            }
        };
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut all = live.windows.activate(id).await?;
        let w = loop {
            let w = all.iter().find(|w| w.id == id);
            let w = w.context("the window is gone; run `golem --live windows` again")?;
            if w.focused {
                break w.clone();
            }
            if Instant::now() > deadline {
                bail!("GNOME did not bring {} {:?} to the front", w.app, w.title);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
            all = live.windows.list().await?;
        };
        let screen = self
            .screen_of(&w)
            .with_context(|| format!("{} is on a screen that is not shared", w.app))?;
        self.current.store(screen, Ordering::Relaxed);
        // The Shell slides from one workspace to another, and clicks land on what is moving.
        tokio::time::sleep(Duration::from_millis(300)).await;
        Ok(format!("{} {:?} on screen {}", w.app, w.title, screen + 1))
    }
}

pub async fn serve_live() -> Result<()> {
    // Leaves the agent's shell enough time to report that nobody answered.
    const ANSWER: Duration = Duration::from_secs(100);
    let sock = socket_path(true);
    let listener = listen(&sock)?;
    let started = match tokio::time::timeout(ANSWER, start_live()).await {
        Ok(r) => r,
        Err(_) => Err(anyhow::anyhow!("nobody answered GNOME's permission dialog")),
    };
    let agent = match started {
        Ok(a) => Arc::new(a),
        Err(e) => {
            let _ = std::fs::remove_file(&sock);
            let reply = json!({ "error": format!("{e:#}") });
            while let Ok(Ok((mut conn, _))) =
                tokio::time::timeout(Duration::from_millis(200), listener.accept()).await
            {
                // Closing with an unread request would reset the connection before the reply.
                let mut request = String::new();
                let _ = BufReader::new(&mut conn).read_line(&mut request).await;
                let _ = conn.write_all(format!("{reply}\n").as_bytes()).await;
            }
            return Err(e);
        }
    };
    let portal = agent.live()?.portal.clone();
    let closed = async {
        let _ = portal.closed().await;
        // Stopped by the user from the top bar, which takes the permission back. At logout the
        // Shell goes away too.
        tokio::time::sleep(Duration::from_secs(1)).await;
        let shell = match zbus::fdo::DBusProxy::new(&agent.bus).await {
            Ok(p) => p
                .name_has_owner("org.gnome.Shell".try_into()?)
                .await
                .unwrap_or(false),
            Err(_) => false,
        };
        // A Flatpak does not see the Shell on the bus: asking again is the safe guess.
        if shell || host::flatpak() {
            live::forget();
        }
        anyhow::Ok(())
    };
    tokio::select! {
        r = accept(listener, agent.clone(), Some(Duration::from_secs(300))) => {
            portal.close().await;
            r?;
        }
        r = closed => {
            r?;
            eprintln!("the sharing was stopped");
        }
    }
    let _ = std::fs::remove_file(&sock);
    Ok(())
}

async fn start_live() -> Result<Agent> {
    crate::voice::prepare_live()?;
    let (portal, monitors) = Portal::start().await?;
    let windows = Windows::start().await?;
    let screens: Vec<Screen> = monitors
        .into_iter()
        .map(|m| {
            let (width, height) = (m.size.0 as f64, m.size.1 as f64);
            let remote = Remote::Portal(portal.clone(), m.node_id);
            Screen {
                input: Input::new(remote, (width, height), (width / 2.0, height / 2.0)),
                frames: capture::spawn(m.node_id, Some(m.pipewire), 30),
                x: m.position.0,
                y: m.position.1,
                width: m.size.0 as u32,
                height: m.size.1 as u32,
            }
        })
        .collect();
    let agent = Agent {
        desktop: None,
        live: Some(Live {
            portal,
            windows,
            listed: Mutex::default(),
        }),
        screens,
        current: 0.into(),
        shots: dir(true).join("shots"),
        shot_no: 0.into(),
        bus: zbus::Connection::session().await?,
        atspi: Mutex::new(None),
        elements: Mutex::new(Vec::new()),
    };
    std::fs::create_dir_all(&agent.shots)?;
    let all = agent.live()?.windows.list().await.unwrap_or_default();
    if let Some(s) = all
        .iter()
        .find(|w| w.focused)
        .and_then(|w| agent.screen_of(w))
    {
        agent.current.store(s, Ordering::Relaxed);
    }
    Ok(agent)
}

fn listen(sock: &std::path::Path) -> Result<UnixListener> {
    let dir = sock.parent().unwrap();
    std::fs::create_dir_all(dir)?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    let _ = std::fs::remove_file(sock);
    Ok(UnixListener::bind(sock)?)
}

pub async fn serve(width: u32, height: u32) -> Result<()> {
    let t0 = Instant::now();
    let sock = socket_path(false);
    let shots = dir(false).join("shots");
    std::fs::create_dir_all(&shots)?;
    let desktop = Desktop::start(width, height).await?;
    let conn = desktop.connect().await?;
    let mutter = Mutter::start(&conn, "Meta-0").await?;
    let frames = capture::spawn(mutter.node_id, None, 30);
    // The pointer starts in the top-left hot corner, where the first move would open the overview.
    let centre = (width as f64 / 2.0, height as f64 / 2.0);
    mutter.motion(centre.0, centre.1).await?;
    // Mutter drops the first key event of a new virtual keyboard; spend it on a lone Shift.
    mutter.keysym(0xffe1, true).await?;
    mutter.keysym(0xffe1, false).await?;
    let input = Input::new(
        Remote::Mutter(mutter),
        (width as f64, height as f64),
        centre,
    );
    let listener = listen(&sock)?;
    eprintln!("desktop {width}x{height} up in {:?}", t0.elapsed());

    let agent = Arc::new(Agent {
        desktop: Some(desktop),
        live: None,
        screens: vec![Screen {
            input,
            frames,
            x: 0,
            y: 0,
            width,
            height,
        }],
        current: 0.into(),
        shots,
        shot_no: 0.into(),
        bus: conn,
        atspi: Mutex::new(None),
        elements: Mutex::new(Vec::new()),
    });
    accept(listener, agent.clone(), None).await?;
    let _ = std::fs::remove_file(&sock);
    if let Some(d) = &agent.desktop {
        close_apps(&d.wayland).await;
    }
    Ok(())
}

/// Answers requests until `golem down`, or until none came for `idle`.
async fn accept(listener: UnixListener, agent: Arc<Agent>, idle: Option<Duration>) -> Result<()> {
    let lock = Arc::new(Mutex::new(()));
    let stop = Arc::new(Notify::new());
    let mut last = Instant::now();
    let mut tick = tokio::time::interval(Duration::from_secs(5));
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                let (conn, _) = accepted?;
                last = Instant::now();
                let (agent, lock, stop) = (agent.clone(), lock.clone(), stop.clone());
                tokio::spawn(async move {
                    if let Err(e) = client(conn, &agent, &lock, &stop).await {
                        eprintln!("client: {e:#}");
                    }
                });
            }
            _ = stop.notified() => return Ok(()),
            _ = tick.tick() => {
                if lock.try_lock().is_err() {
                    last = Instant::now();
                }
                if idle.is_some_and(|i| last.elapsed() > i) {
                    return Ok(());
                }
            }
        }
    }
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
            let current = a.current.load(Ordering::Relaxed);
            let screens: Vec<Value> = a
                .screens
                .iter()
                .enumerate()
                .map(|(i, s)| {
                    let (width, height) = s.frame();
                    let frames = s.frames.with(|f| f.map(|f| f.seq)).unwrap_or(0);
                    json!({ "width": width, "height": height, "frames": frames, "current": i == current })
                })
                .collect();
            json!({ "screens": screens })
        }
        Request::Env => {
            let d = a
                .desktop
                .as_ref()
                .context("your own desktop needs no particular environment")?;
            json!({ "env": d.env().into_iter().collect::<std::collections::BTreeMap<_, _>>() })
        }
        Request::Down => json!({ "ok": true }),
        Request::Windows => json!({ "windows": a.windows().await? }),
        Request::Shot { region } => {
            first_frame(a).await?;
            let path = save_shot(a, region)?;
            json!({ "shot": path, "ms": t.elapsed().as_millis() })
        }
        Request::Run { argv } => {
            let Some((prog, args)) = argv.split_first() else {
                bail!("nothing to run")
            };
            let log = std::fs::File::create(crate::state_dir().join("apps.log"))?;
            let mut app = host::program(prog).detached();
            if let Some(d) = &a.desktop {
                app = app.unset("DISPLAY");
                for (k, v) in d.env() {
                    app = app.env(k, v);
                }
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
            let seq = |s: &Screen| s.frames.with(|f| f.map(|f| f.seq)).unwrap_or(0);
            let before: Vec<u64> = a.screens.iter().map(seq).collect();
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
                let current = a.current.load(Ordering::Relaxed);
                first_frame(a).await?;
                let settled = settle(&a.screen().frames, before[current]).await;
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
                let s = a.screen();
                s.input.run(&Type(text.clone()), s.frame(), human).await?;
            }
        }
        WaitFor {
            text,
            gone,
            timeout,
        } => return wait_for(a, text, *gone, *timeout).await.map(Some),
        WaitIdle(timeout) => return wait_idle(&a.screen().frames, *timeout).await.map(Some),
        Screen(n) => {
            a.live()?;
            if !(1..=a.screens.len()).contains(n) {
                bail!("there are {} shared screens", a.screens.len());
            }
            a.current.store(n - 1, Ordering::Relaxed);
        }
        Window(w) => return a.activate(w).await.map(Some),
        other => {
            let s = a.screen();
            s.input.run(other, s.frame(), human).await?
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
        let (els, unreadable) = match at.snapshot().await {
            Ok((_, e)) => (e, None),
            Err(e) => (Vec::new(), Some(e)),
        };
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
            if let Some(e) = unreadable {
                return Err(e);
            }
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

async fn first_frame(a: &Agent) -> Result<()> {
    let s = a.screen();
    if let Some(live) = &a.live
        && wait_frame(&s.frames, Duration::from_millis(300))
            .await
            .is_err()
    {
        // A screen where nothing moves sends nothing. Without the extension to repaint it, the
        // pointer has to.
        let asked = live.windows.redraw().await.is_ok();
        if !asked || wait_frame(&s.frames, Duration::from_secs(1)).await.is_err() {
            s.input.centre().await?;
        }
    }
    wait_frame(&s.frames, Duration::from_secs(5)).await
}

async fn wait_frame(frames: &Latest, limit: Duration) -> Result<()> {
    let deadline = Instant::now() + limit;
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
        .screen()
        .frames
        .with(|f| f.map(|f| capture::to_png(f, region)))
        .context("no frame yet")??;
    let n = a.shot_no.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = a.shots.join(format!("{n:05}.png"));
    std::fs::write(&path, png)?;
    if n >= 50 {
        let _ = std::fs::remove_file(a.shots.join(format!("{:05}.png", n - 50)));
    }
    Ok(path.display().to_string())
}

pub async fn request(live: bool, req: &Request) -> Result<Value> {
    let mut conn = UnixStream::connect(socket_path(live)).await?;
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

pub async fn ensure_running(live: bool, width: u32, height: u32) -> Result<bool> {
    if UnixStream::connect(socket_path(live)).await.is_ok() {
        return Ok(false);
    }
    let name = if live { "live.log" } else { "daemon.log" };
    let log = crate::state_dir().join(name);
    let size = format!("{width}x{height}");
    let args: &[&str] = if live {
        &["--live", "daemon"]
    } else {
        &["daemon", "--size", &size]
    };
    // A transient user service, so the desktop outlives the cgroup of whoever started it
    // (an agent session that gets restarted takes its whole scope down with it).
    // The service starts from the user manager's environment, not from ours.
    let unit = match std::env::var_os("GOLEM_RUNTIME_DIR") {
        Some(_) => format!(
            "--setenv=GOLEM_RUNTIME_DIR={}",
            std::path::absolute(host::runtime_dir())?.display()
        ),
        None if live => "--unit=golem-live".into(),
        None => "--unit=golem".into(),
    };
    let systemd = host::program("systemd-run")
        .args([
            "--user",
            "--quiet",
            "--collect",
            &unit,
            // Apps started on the user's own desktop outlive golem.
            if live {
                "--property=KillMode=process"
            } else {
                "--property=KillMode=mixed"
            },
            &format!("--property=StandardError=truncate:{}", log.display()),
        ])
        .args(host::golem())
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    if !systemd.is_ok_and(|s| s.success()) {
        let mut cmd = std::process::Command::new(std::env::current_exe()?);
        cmd.args(args)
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
        if UnixStream::connect(socket_path(live)).await.is_ok() {
            // Answers once the user has.
            if live {
                return request(live, &Request::Status).await.map(|_| true);
            }
            if request(live, &Request::Status).await.is_ok() {
                return Ok(true);
            }
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    bail!("daemon did not start, see {}", log.display())
}
