use anyhow::{Context, Result};
use ashpd::desktop::global_shortcuts::{
    BindShortcutsOptions, ConfigureShortcutsOptions, GlobalShortcuts, NewShortcut,
};
use futures_util::StreamExt;
use tokio::sync::mpsc;

use crate::host::{self, APP_ID};
use rust_i18n::t;

const TALK: &str = "talk";

pub enum Key {
    Bound(String),
    Down,
    Up,
}

/// Follows the push-to-talk key until the portal goes away. Each `reconfigure` message opens
/// GNOME's dialog to pick another key.
pub async fn watch(
    trigger: &str,
    mut reconfigure: mpsc::Receiver<()>,
    on_key: impl Fn(Key),
) -> Result<()> {
    ashpd::register_host_app(APP_ID.try_into()?)
        .await
        .context("the desktop portal does not know this app")?;
    let portal = GlobalShortcuts::new().await?;
    let session = portal.create_session(Default::default()).await?;
    let mut down = std::pin::pin!(portal.receive_activated().await?);
    let mut up = std::pin::pin!(portal.receive_deactivated().await?);
    let mut changed = std::pin::pin!(portal.receive_shortcuts_changed().await?);
    let talk = NewShortcut::new(TALK, t!("app.talk")).preferred_trigger(trigger);
    let bound = portal
        .bind_shortcuts(&session, &[talk], None, BindShortcutsOptions::default())
        .await?
        .response()
        .context("the shortcut was refused")?;
    let label = |s: &[ashpd::desktop::global_shortcuts::Shortcut]| {
        s.iter()
            .find(|s| s.id() == TALK)
            .map(|s| readable(s.trigger_description()))
            .unwrap_or_default()
    };
    on_key(Key::Bound(label(bound.shortcuts())));
    loop {
        tokio::select! {
            Some(_) = down.next() => on_key(Key::Down),
            Some(_) = up.next() => on_key(Key::Up),
            Some(c) = changed.next() => on_key(Key::Bound(label(c.shortcuts()))),
            Some(()) = reconfigure.recv() => {
                let asked = portal
                    .configure_shortcuts(&session, None, ConfigureShortcutsOptions::default())
                    .await;
                if asked.is_err() {
                    // Portals before version 2 leave this to the system settings.
                    let _ = host::program("gnome-control-center")
                        .detached()
                        .args(["applications", APP_ID])
                        .spawn();
                }
            }
            else => anyhow::bail!("the desktop portal closed the shortcut"),
        }
    }
}

/// GNOME describes a trigger as "Press <Control><Alt>space".
fn readable(trigger: &str) -> String {
    let keys = trigger.find('<').map_or(trigger, |i| &trigger[i..]);
    keys.replace("<Control>", "Ctrl+")
        .replace("<Super>", "Super+")
        .replace("<Shift>", "Shift+")
        .replace("<Alt>", "Alt+")
        .replace("+space", "+Space")
}

#[cfg(test)]
mod tests {
    #[test]
    fn triggers_read_like_keys() {
        assert_eq!(
            super::readable("Appuyer sur <Super><Alt>space"),
            "Super+Alt+Space"
        );
        assert_eq!(super::readable("F9"), "F9");
    }
}
