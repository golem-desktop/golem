use std::sync::{Arc, Mutex};

use anyhow::Result;
use ashpd::desktop::notification::{Notification, NotificationProxy};
use zbus::message::Header;
use zbus::names::OwnedUniqueName;
use zbus::object_server::SignalEmitter;

use crate::voice::daemon::{Event, Events};
use crate::voice::install::APP_ID;
use crate::voice::view::View;

const PATH: &str = "/io/github/golem_desktop/golem";

#[derive(Default)]
struct Shared {
    /// The Shell extension that draws, while it is enabled.
    client: Option<OwnedUniqueName>,
    view: String,
}

struct Service {
    shared: Arc<Mutex<Shared>>,
    events: Events,
}

#[zbus::interface(name = "io.github.golem_desktop.golem.Overlay")]
impl Service {
    fn attach(&self, #[zbus(header)] header: Header<'_>) -> String {
        let mut s = self.shared.lock().unwrap();
        s.client = header.sender().map(|n| n.to_owned().into());
        s.view.clone()
    }

    fn detach(&self, #[zbus(header)] header: Header<'_>) {
        let mut s = self.shared.lock().unwrap();
        if s.client.as_deref() == header.sender() {
            s.client = None;
        }
    }

    fn stop(&self) {
        let _ = self.events.send(Event::Command("stop".into(), None));
    }

    #[zbus(signal)]
    async fn view(emitter: &SignalEmitter<'_>, view: &str) -> zbus::Result<()>;
}

/// GNOME lets no Wayland window place itself above the others, so an extension of the Shell
/// draws the overlay.
pub struct Overlay {
    bus: zbus::Connection,
    shared: Arc<Mutex<Shared>>,
}

impl Overlay {
    pub async fn start(events: Events, view: &View) -> Result<Self> {
        let shared = Arc::new(Mutex::new(Shared {
            client: None,
            view: serde_json::to_string(view)?,
        }));
        let service = Service {
            shared: shared.clone(),
            events,
        };
        let bus = zbus::connection::Builder::session()
            .serve_at(PATH, service)
            .name(APP_ID)
            .build()
            .await?;
        Ok(Overlay { bus, shared })
    }

    pub fn attached(&self) -> bool {
        self.shared.lock().unwrap().client.is_some()
    }

    pub async fn draw(&self, view: &View) -> Result<()> {
        let json = serde_json::to_string(view)?;
        let client = {
            let mut s = self.shared.lock().unwrap();
            s.view.clone_from(&json);
            s.client.clone()
        };
        // Sent to the extension alone: these are private conversations.
        if let Some(client) = client {
            let emitter = SignalEmitter::new(&self.bus, PATH)?.set_destination(client.into());
            Service::view(&emitter, &json).await?;
        }
        Ok(())
    }
}

/// Stands in for the overlay until the Shell has loaded the extension.
pub async fn notify(title: String, body: String) -> Result<()> {
    let n = Notification::new(&title).body(body.as_str());
    NotificationProxy::new()
        .await?
        .add_notification("answer", n)
        .await?;
    Ok(())
}
