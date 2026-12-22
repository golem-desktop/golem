use std::process::Stdio;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};

use crate::host;

/// Services the hidden session may start on demand. Leaving out online accounts, Evolution,
/// file indexing and the keyring keeps it light and keeps it off the user's own accounts.
const SERVICES: &[&str] = &[
    "ca.desrt.dconf",
    "org.a11y.Bus",
    "org.freedesktop.IBus",
    "org.freedesktop.portal.IBus",
    "org.freedesktop.portal.Desktop",
    "org.freedesktop.impl.portal.desktop.gnome",
    "org.freedesktop.impl.portal.desktop.gtk",
    "org.freedesktop.impl.portal.PermissionStore",
    "org.gnome.Shell.Notifications",
];

fn bus_config() -> Result<std::path::PathBuf> {
    let dir = crate::state_dir().join("dbus-services");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir)?;
    for name in SERVICES {
        let src =
            std::path::Path::new("/usr/share/dbus-1/services").join(format!("{name}.service"));
        // A Flatpak does not see the services of the machine; the bus skips the missing ones.
        if src.exists() || host::flatpak() {
            std::os::unix::fs::symlink(&src, dir.join(format!("{name}.service")))?;
        }
    }
    let conf = crate::state_dir().join("bus.conf");
    std::fs::write(
        &conf,
        format!(
            r#"<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <keep_umask/>
  <listen>unix:path={}/bus</listen>
  <auth>EXTERNAL</auth>
  <servicedir>{}</servicedir>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
"#,
            host::runtime_dir().display(),
            dir.display()
        ),
    )?;
    Ok(conf)
}

/// A GNOME Shell with no physical screen, on its own D-Bus session bus.
pub struct Desktop {
    pub bus: String,
    pub wayland: String,
    pub width: u32,
    pub height: u32,
    _dbus: Child,
    _shell: Child,
}

impl Desktop {
    pub async fn start(width: u32, height: u32) -> Result<Self> {
        let config = bus_config()?;
        let config = format!("--config-file={}", config.display());
        let args = [&config, "--nofork", "--nopidfile", "--print-address=1"];
        let mut dbus = Command::from(host::program("dbus-daemon").args(args))
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .context("dbus-daemon")?;
        let mut out = BufReader::new(dbus.stdout.take().unwrap()).lines();
        let bus = out
            .next_line()
            .await?
            .context("dbus-daemon gave no address")?;

        let wayland = format!("golem-{}", std::process::id());
        let log = std::fs::File::create(crate::state_dir().join("shell.log"))?;
        let shell = host::program("gnome-shell")
            .env("DBUS_SESSION_BUS_ADDRESS", &bus)
            .env("XDG_SESSION_TYPE", "wayland")
            .unset("DISPLAY")
            .unset("WAYLAND_DISPLAY")
            .args([
                "--headless",
                "--wayland",
                "--no-x11",
                "--wayland-display",
                &wayland,
                "--virtual-monitor",
                &format!("{width}x{height}"),
            ]);
        let shell = Command::from(shell)
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log)
            .kill_on_drop(true)
            .spawn()
            .context("gnome-shell")?;

        let desktop = Desktop {
            bus,
            wayland,
            width,
            height,
            _dbus: dbus,
            _shell: shell,
        };
        desktop.wait_for_mutter().await?;
        Ok(desktop)
    }

    async fn wait_for_mutter(&self) -> Result<()> {
        let conn = self.connect().await?;
        let dbus = zbus::fdo::DBusProxy::new(&conn).await?;
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            let rd = dbus
                .name_has_owner("org.gnome.Mutter.RemoteDesktop".try_into()?)
                .await?;
            let sc = dbus
                .name_has_owner("org.gnome.Mutter.ScreenCast".try_into()?)
                .await?;
            if rd && sc {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        bail!(
            "gnome-shell did not come up, see {}",
            crate::state_dir().join("shell.log").display()
        )
    }

    pub async fn connect(&self) -> Result<zbus::Connection> {
        Ok(zbus::connection::Builder::address(self.bus.as_str())
            .build()
            .await?)
    }

    /// Environment that puts a program inside this desktop.
    pub fn env(&self) -> Vec<(&'static str, String)> {
        vec![
            ("DBUS_SESSION_BUS_ADDRESS", self.bus.clone()),
            ("WAYLAND_DISPLAY", self.wayland.clone()),
            ("XDG_SESSION_TYPE", "wayland".into()),
            ("GDK_BACKEND", "wayland".into()),
            ("QT_QPA_PLATFORM", "wayland".into()),
            ("MOZ_ENABLE_WAYLAND", "1".into()),
            ("ELECTRON_OZONE_PLATFORM_HINT", "wayland".into()),
            ("NO_AT_BRIDGE", "0".into()),
            // Firefox, Qt and Chromium/Electron only build their accessibility tree when asked to.
            ("GNOME_ACCESSIBILITY", "1".into()),
            ("QT_LINUX_ACCESSIBILITY_ALWAYS_ON", "1".into()),
            ("ACCESSIBILITY_ENABLED", "1".into()),
        ]
    }
}
