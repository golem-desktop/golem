use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use anyhow::Context;

pub const APP_ID: &str = "io.github.golem_desktop.golem";

pub fn flatpak() -> bool {
    static INSIDE: OnceLock<bool> = OnceLock::new();
    *INSIDE.get_or_init(|| Path::new("/.flatpak-info").exists())
}

/// A program of the machine: GNOME Shell, Claude Code and the user's apps are not in the Flatpak.
pub struct Host {
    program: String,
    dir: Option<PathBuf>,
    set: Vec<(String, String)>,
    unset: Vec<&'static str>,
    detached: bool,
}

pub fn program(name: &str) -> Host {
    Host {
        program: name.into(),
        dir: None,
        set: Vec::new(),
        unset: Vec::new(),
        detached: false,
    }
}

impl Host {
    pub fn dir(mut self, dir: PathBuf) -> Self {
        self.dir = Some(dir);
        self
    }

    pub fn env(mut self, key: &str, value: impl Into<String>) -> Self {
        self.set.push((key.into(), value.into()));
        self
    }

    pub fn unset(mut self, key: &'static str) -> Self {
        self.unset.push(key);
        self
    }

    /// Lets it outlive golem.
    pub fn detached(mut self) -> Self {
        self.detached = true;
        self
    }

    pub fn args<S: AsRef<OsStr>>(self, args: impl IntoIterator<Item = S>) -> Command {
        let mut c = if flatpak() {
            self.spawner()
        } else {
            let mut c = Command::new(&self.program);
            for k in &self.unset {
                c.env_remove(k);
            }
            if let Some(d) = &self.dir {
                c.current_dir(d);
            }
            c.envs(self.set);
            c
        };
        c.args(args);
        c
    }

    fn spawner(&self) -> Command {
        let mut c = Command::new("flatpak-spawn");
        c.arg("--host");
        if !self.detached {
            c.arg("--watch-bus");
        }
        // The current directory of the sandbox may not exist on the machine.
        let dir = self.dir.clone().unwrap_or_else(|| "/".into());
        c.arg(format!("--directory={}", dir.display()));
        c.arg("env");
        for k in &self.unset {
            c.args(["-u", k]);
        }
        c.args(self.set.iter().map(|(k, v)| format!("{k}={v}")));
        c.arg(&self.program);
        c
    }
}

/// How the machine starts golem again.
pub fn golem() -> Vec<String> {
    if flatpak() {
        return ["flatpak", "run", "--die-with-parent", APP_ID]
            .map(String::from)
            .to_vec();
    }
    let exe = std::env::current_exe().unwrap_or_else(|_| "golem".into());
    vec![exe.display().to_string()]
}

/// Tells the portal which app golem is.
pub async fn register() -> anyhow::Result<()> {
    let mut tries = 0;
    loop {
        match ashpd::register_host_app(APP_ID.try_into()?).await {
            // The portal takes a moment to notice a desktop file written just before.
            Err(_) if tries < 20 => tries += 1,
            r => return r.context("the desktop portal does not know this app"),
        }
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    }
}

/// Shared with the machine, unlike the rest of a Flatpak's runtime directory. The variable gives
/// tests a desktop of their own.
pub fn runtime_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("GOLEM_RUNTIME_DIR") {
        return d.into();
    }
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("golem")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sandbox_goes_through_flatpak_spawn() {
        let c = program("gnome-shell")
            .unset("DISPLAY")
            .env("A", "b c")
            .spawner();
        let args: Vec<_> = c.get_args().map(|a| a.to_str().unwrap()).collect();
        let want = [
            "--host",
            "--watch-bus",
            "--directory=/",
            "env",
            "-u",
            "DISPLAY",
            "A=b c",
            "gnome-shell",
        ];
        assert_eq!(args, want);
    }
}
