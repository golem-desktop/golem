use std::collections::HashMap;
use std::io::Write;
use std::os::fd::OwnedFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use ashpd::desktop::remote_desktop::{
    Axis, DeviceType, KeyState, RemoteDesktop, SelectDevicesOptions,
};
use ashpd::desktop::screencast::{CursorMode, Screencast, SelectSourcesOptions, SourceType};
use ashpd::desktop::{PersistMode, Session};
use futures_util::StreamExt;
use serde::Deserialize;
use serde_json::json;
use tokio::sync::oneshot;
use zbus::message::Header;
use zbus::names::OwnedUniqueName;
use zbus::object_server::SignalEmitter;

use crate::host::{self, APP_ID};

const PATH: &str = "/io/github/golem_desktop/golem/Live";

fn token_path() -> PathBuf {
    crate::state_dir().join("live-token")
}

/// Whether GNOME will let golem in again without asking.
pub fn remembered() -> bool {
    token_path().exists()
}

pub fn forget() {
    let _ = std::fs::remove_file(token_path());
}

fn remember(token: &str) -> Result<()> {
    let tmp = token_path().with_extension("new");
    let _ = std::fs::remove_file(&tmp);
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?
        .write_all(token.as_bytes())?;
    std::fs::rename(tmp, token_path())?;
    Ok(())
}

pub struct Monitor {
    pub node_id: u32,
    pub pipewire: OwnedFd,
    pub position: (i32, i32),
    pub size: (i32, i32),
}

/// The user's own desktop, through the portal that asks them for permission.
pub struct Portal {
    remote: RemoteDesktop,
    session: Session<RemoteDesktop>,
}

impl Portal {
    pub async fn start() -> Result<(Arc<Self>, Vec<Monitor>)> {
        host::register().await?;
        let remote = RemoteDesktop::new().await?;
        let cast = Screencast::new().await?;
        let session = remote.create_session(Default::default()).await?;
        let token = std::fs::read_to_string(token_path()).ok();
        remote
            .select_devices(
                &session,
                SelectDevicesOptions::default()
                    .set_devices(DeviceType::KEYBOARD | DeviceType::POINTER)
                    .set_persist_mode(PersistMode::ExplicitlyRevoked)
                    .set_restore_token(token.as_deref()),
            )
            .await?
            .response()?;
        cast.select_sources(
            &session,
            SelectSourcesOptions::default()
                .set_sources(SourceType::MONITOR)
                .set_multiple(true)
                .set_cursor_mode(CursorMode::EMBEDDED),
        )
        .await?
        .response()?;
        let granted = remote
            .start(&session, None, Default::default())
            .await?
            .response()
            .context("access to your desktop was refused")?;
        match granted.restore_token() {
            Some(t) => remember(t)?,
            None => forget(),
        }
        if !granted
            .devices()
            .contains(DeviceType::KEYBOARD | DeviceType::POINTER)
        {
            forget();
            bail!("GNOME shared the screen without remote interaction; turn it on in the dialog");
        }
        let mut monitors = Vec::new();
        for s in granted.streams() {
            monitors.push(Monitor {
                node_id: s.pipe_wire_node_id(),
                pipewire: cast
                    .open_pipe_wire_remote(&session, Default::default())
                    .await?,
                position: s.position().unwrap_or_default(),
                size: s.size().context("a shared screen has no size")?,
            });
        }
        if monitors.is_empty() {
            forget();
            bail!("no screen was shared");
        }
        monitors.sort_by_key(|m| m.position);
        Ok((Arc::new(Portal { remote, session }), monitors))
    }

    /// Returns once the user stops the sharing from GNOME's top bar, or logs out.
    pub async fn closed(&self) -> Result<()> {
        let mut closed = std::pin::pin!(self.session.receive_closed().await?);
        closed.next().await;
        Ok(())
    }

    pub async fn close(&self) {
        let _ = self.session.close().await;
    }

    pub async fn motion(&self, stream: u32, x: f64, y: f64) -> Result<()> {
        Ok(self
            .remote
            .notify_pointer_motion_absolute(&self.session, stream, x, y, Default::default())
            .await?)
    }

    pub async fn button(&self, button: i32, pressed: bool) -> Result<()> {
        Ok(self
            .remote
            .notify_pointer_button(&self.session, button, state(pressed), Default::default())
            .await?)
    }

    pub async fn axis_discrete(&self, horizontal: bool, steps: i32) -> Result<()> {
        let axis = if horizontal {
            Axis::Horizontal
        } else {
            Axis::Vertical
        };
        Ok(self
            .remote
            .notify_pointer_axis_discrete(&self.session, axis, steps, Default::default())
            .await?)
    }

    pub async fn keysym(&self, sym: u32, pressed: bool) -> Result<()> {
        Ok(self
            .remote
            .notify_keyboard_keysym(
                &self.session,
                sym as i32,
                state(pressed),
                Default::default(),
            )
            .await?)
    }
}

fn state(pressed: bool) -> KeyState {
    if pressed {
        KeyState::Pressed
    } else {
        KeyState::Released
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct Window {
    pub id: u64,
    pub app: String,
    pub title: String,
    pub workspace: i32,
    pub focused: bool,
    pub minimized: bool,
    /// x, y, width and height on the whole desktop.
    pub rect: [i32; 4],
}

impl Window {
    pub fn centre(&self) -> (i32, i32) {
        let [x, y, w, h] = self.rect;
        (x + w / 2, y + h / 2)
    }

    pub fn line(&self, number: usize, screen: Option<usize>) -> String {
        let mut place = match screen {
            Some(s) => format!("screen {s}"),
            None => "screen not shared".into(),
        };
        place.push_str(&format!(", workspace {}", self.workspace));
        if self.minimized {
            place.push_str(", minimized");
        }
        if self.focused {
            place.push_str(", active");
        }
        format!("{number} {} {:?} ({place})", self.app, self.title)
    }
}

/// The windows come most recently used first, so a tie goes to the last one used.
pub fn find<'a>(windows: &'a [Window], text: &str) -> Option<&'a Window> {
    let text = text.to_lowercase();
    let app = |w: &&Window| w.app.to_lowercase().contains(&text);
    let title = |w: &&Window| w.title.to_lowercase().contains(&text);
    windows
        .iter()
        .find(app)
        .or_else(|| windows.iter().find(title))
}

#[derive(Default)]
struct Shared {
    client: Option<OwnedUniqueName>,
    waiting: HashMap<u32, oneshot::Sender<String>>,
}

struct Service(Arc<Mutex<Shared>>);

#[zbus::interface(name = "io.github.golem_desktop.golem.Live")]
impl Service {
    fn attach(&self, #[zbus(header)] header: Header<'_>) {
        self.0.lock().unwrap().client = header.sender().map(|n| n.to_owned().into());
    }

    fn detach(&self, #[zbus(header)] header: Header<'_>) {
        let mut s = self.0.lock().unwrap();
        if s.client.as_deref() == header.sender() {
            s.client = None;
        }
    }

    fn reply(&self, id: u32, windows: String, #[zbus(header)] header: Header<'_>) {
        let mut s = self.0.lock().unwrap();
        if s.client.as_deref() == header.sender()
            && let Some(tx) = s.waiting.remove(&id)
        {
            let _ = tx.send(windows);
        }
    }

    #[zbus(signal)]
    async fn request(emitter: &SignalEmitter<'_>, id: u32, op: &str) -> zbus::Result<()>;
}

/// GNOME tells no other program which windows are open, so the Shell extension does.
pub struct Windows {
    bus: zbus::Connection,
    shared: Arc<Mutex<Shared>>,
    next: AtomicU32,
}

impl Windows {
    pub async fn start() -> Result<Self> {
        let shared = Arc::new(Mutex::new(Shared::default()));
        let bus = zbus::connection::Builder::session()
            .serve_at(PATH, Service(shared.clone()))
            .name(format!("{APP_ID}.Live"))
            .build()
            .await?;
        Ok(Windows {
            bus,
            shared,
            next: 0.into(),
        })
    }

    pub async fn list(&self) -> Result<Vec<Window>> {
        self.ask(json!({ "op": "list" })).await
    }

    pub async fn activate(&self, id: u64) -> Result<Vec<Window>> {
        self.ask(json!({ "op": "activate", "id": id })).await
    }

    pub async fn redraw(&self) -> Result<()> {
        self.ask(json!({ "op": "redraw" })).await.map(drop)
    }

    async fn ask(&self, op: serde_json::Value) -> Result<Vec<Window>> {
        // The extension attaches just after the daemon takes its name on the bus.
        for _ in 0..40 {
            if self.shared.lock().unwrap().client.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        {
            let mut s = self.shared.lock().unwrap();
            if s.client.is_none() {
                bail!(
                    "the golem extension is not loaded in GNOME Shell; log out and back in once, \
                     and unlock the session"
                );
            }
            s.waiting.insert(id, tx);
        }
        let emitter = SignalEmitter::new(&self.bus, PATH)?;
        Service::request(&emitter, id, &op.to_string()).await?;
        let answer = tokio::time::timeout(Duration::from_secs(3), rx).await;
        self.shared.lock().unwrap().waiting.remove(&id);
        let answer = answer.context("GNOME Shell did not answer")??;
        Ok(serde_json::from_str(&answer)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(app: &str, title: &str) -> Window {
        Window {
            id: 1,
            app: app.into(),
            title: title.into(),
            workspace: 1,
            focused: false,
            minimized: true,
            rect: [1920, 0, 100, 50],
        }
    }

    #[test]
    fn finds_an_app_before_a_title() {
        let all = [
            window("Terminal", "slack notes"),
            window("Slack", "general"),
            window("Files", "Home"),
        ];
        assert_eq!(find(&all, "SLACK").unwrap().app, "Slack");
        assert_eq!(find(&all, "notes").unwrap().app, "Terminal");
        assert!(find(&all, "firefox").is_none());
    }

    #[test]
    fn describes_a_window() {
        let w = window("Files", "Home");
        assert_eq!(w.centre(), (1970, 25));
        assert_eq!(
            w.line(3, Some(2)),
            r#"3 Files "Home" (screen 2, workspace 1, minimized)"#
        );
        assert!(w.line(3, None).contains("not shared"));
    }
}
