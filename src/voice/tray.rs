use ksni::TrayMethods;
use ksni::menu::StandardItem;
use rust_i18n::t;
use tokio::sync::mpsc::UnboundedSender;

use crate::host;
use crate::voice::daemon::Event;
use crate::voice::install;
use crate::voice::view::State;

pub struct Tray {
    events: UnboundedSender<Event>,
    state: State,
    title: String,
}

impl Tray {
    pub async fn start(events: UnboundedSender<Event>) -> Option<ksni::Handle<Tray>> {
        let tray = Tray {
            events,
            state: State::Loading,
            title: State::Loading.label(),
        };
        tray.assume_sni_available(true)
            // A sandbox may not own the name the protocol asks for.
            .disable_dbus_name(host::flatpak())
            .spawn()
            .await
            .inspect_err(|e| eprintln!("tray: {e}"))
            .ok()
    }

    pub fn set(&mut self, state: State, title: String) {
        self.state = state;
        self.title = title;
    }

    fn command(&self, c: &str) {
        let _ = self.events.send(Event::Command(c.into(), None));
    }
}

impl ksni::Tray for Tray {
    const MENU_ON_ACTIVATE: bool = true;

    fn id(&self) -> String {
        "golem-voice".into()
    }

    fn title(&self) -> String {
        format!("Golem Voice: {}", self.title)
    }

    fn icon_name(&self) -> String {
        match self.state {
            State::Listening => "media-record-symbolic",
            State::Speaking => "audio-speakers-symbolic",
            State::Transcribing | State::Thinking | State::Working | State::Loading => {
                "content-loading-symbolic"
            }
            State::Error => "dialog-warning-symbolic",
            State::Ready => "audio-input-microphone-symbolic",
        }
        .into()
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        let item = |label: String, command: &'static str| {
            StandardItem {
                label,
                activate: Box::new(move |t: &mut Self| t.command(command)),
                ..Default::default()
            }
            .into()
        };
        let talk = if self.state == State::Listening {
            t!("tray.send")
        } else {
            t!("tray.talk")
        };
        vec![
            StandardItem {
                label: self.title.clone(),
                enabled: false,
                ..Default::default()
            }
            .into(),
            ksni::MenuItem::Separator,
            item(talk.into_owned(), "toggle"),
            item(t!("tray.stop").into_owned(), "stop"),
            item(t!("tray.new").into_owned(), "new"),
            ksni::MenuItem::Separator,
            StandardItem {
                label: t!("tray.settings").into_owned(),
                activate: Box::new(|_| {
                    let exe = std::env::current_exe().unwrap_or_else(|_| "golem".into());
                    let _ = tokio::process::Command::new(exe).arg("voice").spawn();
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: t!("tray.disable").into_owned(),
                activate: Box::new(|t: &mut Self| {
                    if install::disable().is_err() {
                        t.command("quit");
                    }
                }),
                ..Default::default()
            }
            .into(),
        ]
    }
}
