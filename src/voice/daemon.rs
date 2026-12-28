use std::io::Write as _;
use std::os::unix::net::UnixStream as StdStream;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use rust_i18n::t;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{mpsc, oneshot};

use crate::voice::agent::{Agent, AgentEvent};
use crate::voice::audio::{Player, Recorder};
use crate::voice::config::{Config, Mode, runtime_dir};
use crate::voice::shortcut::{self, Key};
use crate::voice::speech::{Ears, MIC_RATE, Mouth};
use crate::voice::text::Sentences;
use crate::voice::tray::Tray;
use crate::voice::view::{State, View};
use crate::voice::{i18n, install, models};

/// A shorter press is a tap: it stops everything instead of recording.
const TAP: Duration = Duration::from_millis(250);
/// In case the release of the key never arrives.
const LONGEST: Duration = Duration::from_secs(180);

pub enum Event {
    Key(Key),
    ShortcutLost(String),
    Download(u64),
    Models(Result<()>),
    Heard(String),
    Agent(u64, AgentEvent),
    Spoken(u64),
    Command(String, Option<oneshot::Sender<Value>>),
    Level,
}

enum Speech {
    Sentence {
        turn: u64,
        text: String,
        lang: String,
        voice: i32,
        speed: f32,
    },
    End(u64),
}

type Events = mpsc::UnboundedSender<Event>;

pub fn socket_path() -> PathBuf {
    runtime_dir().join("sock")
}

/// One line in, one JSON line out.
pub fn request(line: &str) -> Result<Value> {
    let mut s = StdStream::connect(socket_path()).context(t!("state.off"))?;
    s.set_read_timeout(Some(Duration::from_secs(5)))?;
    writeln!(s, "{line}")?;
    let mut reply = String::new();
    std::io::BufRead::read_line(&mut std::io::BufReader::new(s), &mut reply)?;
    Ok(serde_json::from_str(&reply)?)
}

struct Daemon {
    config: Config,
    events: Events,
    ears: std::sync::mpsc::Sender<Vec<f32>>,
    mouth: std::sync::mpsc::Sender<Speech>,
    /// Which answer may be heard; the voice drops anything older.
    turn: Arc<AtomicU64>,
    agent: Option<Agent>,
    agent_no: u64,
    recorder: Option<Recorder>,
    /// The key was pressed over an answer or a task, which a tap then stops.
    interrupting: bool,
    ready: bool,
    transcribing: bool,
    busy: bool,
    /// The task was stopped, and what still comes from it is ignored.
    muted: bool,
    working: bool,
    speaking: bool,
    sentences: Sentences,
    heard: String,
    answer: String,
    notice: String,
    error: String,
    trigger: String,
    hide_at: Option<Instant>,
    shown: Option<View>,
    overlay: Option<tokio::process::ChildStdin>,
    overlay_child: Option<tokio::process::Child>,
    tray: Option<ksni::Handle<Tray>>,
    reconfigure: mpsc::Sender<()>,
}

pub async fn serve() -> Result<()> {
    let config = Config::load()?;
    i18n::apply(&config.ui_language);
    install::files()?;
    let sock = socket_path();
    std::fs::create_dir_all(sock.parent().unwrap())?;
    if StdStream::connect(&sock).is_ok() {
        bail!("golem voice is already running");
    }
    let _ = std::fs::remove_file(&sock);
    let listener = UnixListener::bind(&sock)?;
    let (events, mut inbox) = mpsc::unbounded_channel();

    let turn = Arc::new(AtomicU64::new(0));
    let (ears, mouth) = voice_threads(&events, &turn);
    let (reconfigure, asked) = mpsc::channel(1);
    let (tx, trigger) = (events.clone(), config.shortcut.clone());
    tokio::spawn(async move {
        let keys = tx.clone();
        let e = shortcut::watch(&trigger, asked, move |k| {
            let _ = keys.send(Event::Key(k));
        })
        .await;
        if let Err(e) = e {
            let _ = tx.send(Event::ShortcutLost(format!("{e:#}")));
        }
    });
    tokio::spawn(accept(listener, events.clone()));
    let tray = Tray::start(events.clone()).await;

    let mut d = Daemon {
        config,
        events: events.clone(),
        ears,
        mouth,
        turn,
        agent: None,
        agent_no: 0,
        recorder: None,
        interrupting: false,
        ready: false,
        transcribing: false,
        busy: false,
        muted: false,
        working: false,
        speaking: false,
        sentences: Sentences::default(),
        heard: String::new(),
        answer: String::new(),
        notice: String::new(),
        error: String::new(),
        trigger: String::new(),
        hide_at: None,
        shown: None,
        overlay: None,
        overlay_child: None,
        tray,
        reconfigure,
    };
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    loop {
        let hide = d.hide_at;
        tokio::select! {
            Some(e) = inbox.recv() => {
                if d.handle(e).await? {
                    break;
                }
            }
            _ = async { tokio::time::sleep_until(hide.unwrap().into()).await }, if hide.is_some() => {
                d.hide_at = None;
                d.heard.clear();
                d.answer.clear();
                d.notice.clear();
                d.error.clear();
            }
            _ = tokio::signal::ctrl_c() => break,
            _ = term.recv() => break,
        }
        d.show().await;
    }
    d.turn.fetch_add(1, Ordering::SeqCst);
    let _ = std::fs::remove_file(&sock);
    Ok(())
}

/// The models are heavy and block, so each gets its own thread for the life of the daemon.
fn voice_threads(
    events: &Events,
    turn: &Arc<AtomicU64>,
) -> (
    std::sync::mpsc::Sender<Vec<f32>>,
    std::sync::mpsc::Sender<Speech>,
) {
    let (ears_tx, ears_rx) = std::sync::mpsc::channel::<Vec<f32>>();
    let (mouth_tx, mouth_rx) = std::sync::mpsc::channel::<Speech>();
    let (fetched, wait) = std::sync::mpsc::channel::<()>();
    let tx = events.clone();
    tokio::spawn(async move {
        for m in [&models::MOUTH, &models::EARS] {
            if m.present() {
                continue;
            }
            let progress = tx.clone();
            let done = m
                .fetch(move |p| {
                    let _ = progress.send(Event::Download(p));
                })
                .await;
            if let Err(e) = done {
                let _ = tx.send(Event::Models(Err(e)));
                return;
            }
        }
        let _ = fetched.send(());
    });
    let (tx, turn) = (events.clone(), turn.clone());
    std::thread::spawn(move || {
        if wait.recv().is_err() {
            return;
        }
        let mouth = std::thread::spawn(|| Mouth::load(&models::MOUTH.dir()));
        let ears = Ears::load(&models::EARS.dir());
        let loaded = mouth
            .join()
            .expect("voice model")
            .and_then(|m| Ok((m, ears?)));
        let (mouth, ears) = match loaded {
            Ok(l) => l,
            Err(e) => {
                let _ = tx.send(Event::Models(Err(e)));
                return;
            }
        };
        let _ = tx.send(Event::Models(Ok(())));
        let say = tx.clone();
        std::thread::spawn(move || speak(mouth, mouth_rx, &turn, &say));
        for samples in ears_rx {
            let _ = tx.send(Event::Heard(ears.transcribe(&samples)));
        }
    });
    (ears_tx, mouth_tx)
}

fn speak(
    mouth: Mouth,
    inbox: std::sync::mpsc::Receiver<Speech>,
    turn: &AtomicU64,
    events: &Events,
) {
    let mut player: Option<(u64, Player)> = None;
    let start = |t: u64| {
        let events = events.clone();
        Player::start(mouth.rate(), move |r| {
            if let Err(e) = r {
                eprintln!("speakers: {e:#}");
            }
            let _ = events.send(Event::Spoken(t));
        })
    };
    loop {
        let message = inbox.recv_timeout(Duration::from_millis(30));
        let now = turn.load(Ordering::SeqCst);
        if player.as_ref().is_some_and(|(t, _)| *t != now)
            && let Some((_, p)) = player.take()
        {
            p.stop();
        }
        match message {
            Ok(Speech::Sentence {
                turn: t,
                text,
                lang,
                voice,
                speed,
            }) if t == now => {
                let voice = voice.clamp(0, mouth.voices().max(1) - 1);
                if let Some(samples) = mouth.say(&text, &lang, voice, speed)
                    && turn.load(Ordering::SeqCst) == t
                {
                    player.get_or_insert_with(|| (t, start(t))).1.push(&samples);
                }
            }
            Ok(Speech::End(t)) if t == now => match player.take() {
                // Keep it, closed, so a later stop can still cut it.
                Some((t, p)) => {
                    p.close();
                    player = Some((t, p));
                }
                None => {
                    let _ = events.send(Event::Spoken(t));
                }
            },
            Ok(_) | Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
        }
    }
}

async fn accept(listener: UnixListener, events: Events) {
    while let Ok((conn, _)) = listener.accept().await {
        let events = events.clone();
        tokio::spawn(async move {
            let _ = client(conn, events).await;
        });
    }
}

async fn client(conn: UnixStream, events: Events) -> Result<()> {
    let (r, mut w) = conn.into_split();
    let mut line = String::new();
    BufReader::new(r).read_line(&mut line).await?;
    let (tx, rx) = oneshot::channel();
    events
        .send(Event::Command(line.trim().to_string(), Some(tx)))
        .ok()
        .context("stopping")?;
    w.write_all(format!("{}\n", rx.await?).as_bytes()).await?;
    Ok(())
}

impl Daemon {
    /// True when the daemon must quit.
    async fn handle(&mut self, e: Event) -> Result<bool> {
        match e {
            Event::Key(Key::Bound(t)) => self.trigger = t,
            Event::Key(Key::Down) => match self.config.mode {
                Mode::Hold => self.listen(),
                Mode::Toggle => self.toggle().await,
            },
            Event::Key(Key::Up) => {
                if self.config.mode == Mode::Hold {
                    let tap = self
                        .recorder
                        .as_ref()
                        .is_some_and(|r| r.since.elapsed() < TAP);
                    if tap {
                        self.recorder = None;
                        self.stop().await;
                        let hint = if self.interrupting {
                            t!("hint.stopped")
                        } else {
                            t!("hint.hold")
                        };
                        self.notify(hint.into_owned());
                    } else {
                        self.send_recording().await;
                    }
                }
            }
            Event::ShortcutLost(e) => {
                eprintln!("shortcut: {e}");
                self.trigger.clear();
                self.fail(t!("hint.no_shortcut", error = e).into_owned());
            }
            Event::Download(p) => {
                self.notice = t!("state.downloading", percent = p).into_owned();
                self.hide_at = None;
            }
            Event::Models(Ok(())) => {
                self.ready = true;
                self.notice.clear();
            }
            Event::Models(Err(e)) => self.fail(format!("{e:#}")),
            Event::Heard(text) => {
                self.transcribing = false;
                if text.is_empty() {
                    self.notify(t!("hint.nothing_heard").into_owned());
                } else {
                    self.ask(text).await;
                }
            }
            Event::Agent(n, e) if n == self.agent_no => self.agent_event(e),
            Event::Agent(..) => {}
            Event::Spoken(t) => {
                if t == self.turn.load(Ordering::SeqCst) {
                    self.speaking = false;
                    self.linger();
                }
            }
            Event::Level => {
                if self
                    .recorder
                    .as_ref()
                    .is_some_and(|r| r.since.elapsed() > LONGEST)
                {
                    self.send_recording().await;
                }
            }
            Event::Command(line, reply) => {
                let (verb, rest) = line.split_once(' ').unwrap_or((&line, ""));
                let mut quit = false;
                match verb {
                    "status" => {}
                    "press" => self.listen(),
                    "release" => self.send_recording().await,
                    "toggle" => self.toggle().await,
                    "stop" => self.stop().await,
                    "ask" if !rest.trim().is_empty() => self.ask(rest.trim().to_string()).await,
                    "say" => {
                        self.hush();
                        self.speak(rest.to_string());
                        self.end_speech();
                    }
                    "new" => {
                        self.stop().await;
                        self.agent = None;
                        self.busy = false;
                        self.muted = false;
                        self.notify(t!("hint.new_conversation").into_owned());
                    }
                    "reload" => match Config::load() {
                        Ok(c) => self.apply(c).await,
                        Err(e) => self.fail(format!("{e:#}")),
                    },
                    "shortcut" => {
                        let _ = self.reconfigure.try_send(());
                    }
                    "quit" => quit = true,
                    _ => {
                        if let Some(r) = reply {
                            let _ = r.send(json!({ "error": format!("unknown command {verb:?}") }));
                        }
                        return Ok(false);
                    }
                }
                if let Some(r) = reply {
                    let _ = r.send(self.status());
                }
                return Ok(quit);
            }
        }
        Ok(false)
    }

    fn status(&self) -> Value {
        json!({
            "state": self.state(),
            "title": self.title(),
            "shortcut": self.trigger,
            "heard": self.heard,
            "answer": self.answer,
            "error": self.error,
        })
    }

    fn state(&self) -> State {
        if self.recorder.is_some() {
            State::Listening
        } else if self.transcribing {
            State::Transcribing
        } else if !self.error.is_empty() {
            State::Error
        } else if !self.ready {
            State::Loading
        } else if self.busy && !self.muted && self.working {
            State::Working
        } else if self.speaking {
            State::Speaking
        } else if self.busy && !self.muted {
            State::Thinking
        } else {
            State::Ready
        }
    }

    fn title(&self) -> String {
        match self.state() {
            State::Loading | State::Ready | State::Working if !self.notice.is_empty() => {
                self.notice.clone()
            }
            State::Error => self.error.clone(),
            s => s.label(),
        }
    }

    fn listen(&mut self) {
        if self.recorder.is_some() || !self.ready {
            return;
        }
        self.interrupting = self.busy || self.speaking || self.hide_at.is_some();
        self.hush();
        self.error.clear();
        self.notice.clear();
        self.hide_at = None;
        self.recorder = Some(Recorder::start());
        let events = self.events.clone();
        tokio::spawn(async move {
            for _ in 0..(LONGEST.as_millis() / 80 + 20) {
                tokio::time::sleep(Duration::from_millis(80)).await;
                if events.send(Event::Level).is_err() {
                    break;
                }
            }
        });
    }

    async fn toggle(&mut self) {
        if self.recorder.is_some() {
            self.send_recording().await;
        } else {
            self.listen();
        }
    }

    async fn send_recording(&mut self) {
        let Some(r) = self.recorder.take() else {
            return;
        };
        match r.finish().await {
            Ok(s) if s.len() < MIC_RATE as usize / 5 => {
                self.fail(t!("hint.silent_mic").into_owned());
            }
            Ok(s) => {
                self.transcribing = true;
                let _ = self.ears.send(s);
            }
            Err(e) => self.fail(format!("{e:#}")),
        }
    }

    async fn ask(&mut self, text: String) {
        self.hush();
        self.hide_at = None;
        self.error.clear();
        self.notice.clear();
        self.answer.clear();
        self.working = false;
        self.heard = text;
        if let Err(e) = self.send_to_agent().await {
            self.agent = None;
            self.busy = false;
            self.fail(format!("{e:#}"));
        }
    }

    async fn send_to_agent(&mut self) -> Result<()> {
        if self.agent.is_none() {
            self.agent_no += 1;
            self.muted = false;
            let (n, events) = (self.agent_no, self.events.clone());
            self.agent = Some(Agent::spawn(&self.config, move |e| {
                let _ = events.send(Event::Agent(n, e));
            })?);
        }
        self.busy = true;
        self.agent.as_mut().unwrap().ask(&self.heard).await
    }

    fn agent_event(&mut self, e: AgentEvent) {
        match e {
            AgentEvent::Done(_) if self.muted => {
                // Only the stopped task ends here: a question asked since is still to come.
                self.muted = false;
                self.busy = !self.heard.is_empty() && self.hide_at.is_none();
            }
            AgentEvent::Gone(why) => {
                self.agent = None;
                self.muted = false;
                if self.busy {
                    self.busy = false;
                    let mut s = t!("hint.agent_gone").into_owned();
                    if !why.is_empty() {
                        s = format!("{s}: {why}");
                    }
                    self.fail(s);
                }
            }
            _ if self.muted => {}
            AgentEvent::Message => {
                self.busy = true;
                self.working = false;
                self.answer.clear();
                self.notice.clear();
            }
            AgentEvent::Text(t) => {
                self.answer.push_str(&t);
                for s in self.sentences.push(&t) {
                    self.say(s);
                }
            }
            AgentEvent::Tool(label) => {
                self.working = true;
                self.notice = label;
                if let Some(s) = self.sentences.finish() {
                    self.say(s);
                }
            }
            AgentEvent::Done(error) => {
                self.busy = false;
                self.working = false;
                self.notice.clear();
                if let Some(s) = self.sentences.finish() {
                    self.say(s);
                }
                if let Some(e) = error {
                    self.fail(e);
                } else {
                    self.end_speech();
                }
            }
        }
    }

    fn say(&mut self, text: String) {
        if self.config.speak && self.recorder.is_none() {
            self.speak(text);
        }
    }

    fn speak(&mut self, text: String) {
        self.speaking = true;
        let _ = self.mouth.send(Speech::Sentence {
            turn: self.turn.load(Ordering::SeqCst),
            text,
            lang: self.config.language.clone(),
            voice: self.config.voice,
            speed: self.config.speed as f32,
        });
    }

    fn end_speech(&mut self) {
        if self.speaking {
            let turn = self.turn.load(Ordering::SeqCst);
            let _ = self.mouth.send(Speech::End(turn));
        } else {
            self.linger();
        }
    }

    fn linger(&mut self) {
        if !self.busy && self.recorder.is_none() && !self.transcribing {
            let secs = if self.answer.is_empty() {
                0.0
            } else {
                self.config.linger.clamp(1.0, 600.0)
            };
            self.hide_at = Some(Instant::now() + Duration::from_secs_f64(secs));
        }
    }

    /// Cuts the voice, not the task.
    fn hush(&mut self) {
        self.turn.fetch_add(1, Ordering::SeqCst);
        self.sentences = Sentences::default();
        self.speaking = false;
    }

    async fn stop(&mut self) {
        self.hush();
        self.recorder = None;
        self.working = false;
        if self.busy
            && !self.muted
            && let Some(a) = &mut self.agent
        {
            self.muted = true;
            if a.interrupt().await.is_err() {
                self.agent = None;
                self.busy = false;
                self.muted = false;
            }
            self.notify(t!("hint.stopped").into_owned());
        } else {
            self.hide_at = Some(Instant::now());
        }
    }

    fn notify(&mut self, s: String) {
        self.notice = s;
        self.answer.clear();
        self.heard.clear();
        self.hide_at = Some(Instant::now() + Duration::from_secs(3));
    }

    fn fail(&mut self, e: String) {
        eprintln!("{e}");
        self.error = e;
        self.hide_at = Some(Instant::now() + Duration::from_secs(12));
    }

    async fn apply(&mut self, config: Config) {
        let old = std::mem::replace(&mut self.config, config);
        let new = &self.config;
        i18n::apply(&new.ui_language);
        if (&old.model, old.access, &old.directory) != (&new.model, new.access, &new.directory) {
            self.stop().await;
            self.agent = None;
            self.busy = false;
            self.muted = false;
        }
        if old.speak && !self.config.speak {
            self.hush();
        }
    }

    async fn show(&mut self) {
        let state = self.state();
        let shown = self.config.overlay
            && (self.hide_at.is_some()
                || !matches!(state, State::Ready | State::Loading)
                || (state == State::Loading && !self.notice.is_empty()));
        let view = View {
            shown,
            state,
            title: self.title(),
            heard: self.heard.clone(),
            answer: self.answer.clone(),
            level: self.recorder.as_ref().map_or(0.0, Recorder::level),
            corner: self.config.corner,
        };
        if self.shown.as_ref() == Some(&view) {
            return;
        }
        if let Some(t) = &self.tray {
            let title = view.title.clone();
            if self.shown.as_ref().map(|v| (v.state, &v.title)) != Some((state, &title)) {
                t.update(move |t| t.set(state, title)).await;
            }
        }
        let was_shown = self.shown.as_ref().is_some_and(|v| v.shown);
        if shown {
            // The first write to an overlay that died is the one that finds out.
            for _ in 0..2 {
                match self.draw(&view).await {
                    Ok(()) => break,
                    Err(e) => eprintln!("overlay: {e:#}"),
                }
                self.overlay = None;
            }
        } else if was_shown {
            // Closing its input ends it: nothing graphical stays in memory between two talks.
            self.overlay = None;
        }
        self.shown = Some(view);
    }

    async fn draw(&mut self, view: &View) -> Result<()> {
        if self.overlay.is_none() {
            // GNOME lets no Wayland window place itself above the others; an X11 pop-up can.
            let mut child = tokio::process::Command::new(std::env::current_exe()?)
                .args(["voice", "overlay"])
                .env_remove("WAYLAND_DISPLAY")
                .env_remove("WAYLAND_SOCKET")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .kill_on_drop(true)
                .spawn()?;
            self.overlay = child.stdin.take();
            let mut clicks = BufReader::new(child.stdout.take().unwrap()).lines();
            let events = self.events.clone();
            tokio::spawn(async move {
                while let Ok(Some(line)) = clicks.next_line().await {
                    let _ = events.send(Event::Command(line, None));
                }
            });
            self.overlay_child = Some(child);
        }
        let line = format!("{}\n", serde_json::to_string(view)?);
        self.overlay
            .as_mut()
            .unwrap()
            .write_all(line.as_bytes())
            .await?;
        Ok(())
    }
}
