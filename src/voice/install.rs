use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::voice::config::{config_home, data_home};
use rust_i18n::t;

pub const APP_ID: &str = "io.github.golem_desktop.golem";
const UNIT: &str = "golem-voice.service";
const EXTENSION: &str = "golem@golem-desktop.github.io";
const EXTENSION_FILES: [(&str, &str); 3] = [
    (
        "metadata.json",
        include_str!("../../extension/metadata.json"),
    ),
    ("extension.js", include_str!("../../extension/extension.js")),
    (
        "stylesheet.css",
        include_str!("../../extension/stylesheet.css"),
    ),
];

/// The portal only gives shortcuts to an app that has a desktop file.
pub fn files() -> Result<()> {
    let exe = std::env::current_exe()?;
    let exe = exe.display();
    let comments: String = crate::voice::i18n::available()
        .iter()
        .map(|l| format!("Comment[{l}]={}\n", t!("app.comment", locale = l)))
        .collect();
    let apps = data_home().join("applications");
    std::fs::create_dir_all(&apps)?;
    std::fs::write(
        apps.join(format!("{APP_ID}.desktop")),
        format!(
            "[Desktop Entry]\nType=Application\nName=Golem Voice\nComment={}\n\
             {comments}Exec=\"{exe}\" voice\nIcon={APP_ID}\nCategories=Utility;Accessibility;\n",
            t!("app.comment", locale = "en")
        ),
    )?;
    let icons = data_home().join("icons/hicolor/scalable/apps");
    std::fs::create_dir_all(&icons)?;
    std::fs::write(
        icons.join(format!("{APP_ID}.svg")),
        include_str!("../../assets/icon.svg"),
    )?;
    let extension = data_home().join("gnome-shell/extensions").join(EXTENSION);
    std::fs::create_dir_all(&extension)?;
    for (name, text) in EXTENSION_FILES {
        std::fs::write(extension.join(name), text)?;
    }
    let units = config_home().join("systemd/user");
    std::fs::create_dir_all(&units)?;
    std::fs::write(
        units.join(UNIT),
        format!(
            "[Unit]\nDescription=Golem Voice\nPartOf=graphical-session.target\n\
             After=graphical-session.target\n\n[Service]\nExecStart=\"{exe}\" voice daemon\n\
             Restart=on-failure\nRestartSec=3\n\n[Install]\nWantedBy=graphical-session.target\n"
        ),
    )?;
    Ok(())
}

fn run(program: &str, args: &[&str]) -> Result<String> {
    let out = Command::new(program)
        .args(args)
        .output()
        .with_context(|| program.to_string())?;
    if !out.status.success() {
        bail!("{program}: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// `gnome-extensions enable` refuses an extension the running Shell has not scanned yet. The
/// setting works for both: at once if the Shell knows it, otherwise at the next login.
fn set_extension(on: bool) -> Result<()> {
    const KEY: [&str; 2] = ["org.gnome.shell", "enabled-extensions"];
    let old = run("gsettings", &["get", KEY[0], KEY[1]])?;
    let new = with_extension(&old, on);
    if new != old {
        run("gsettings", &["set", KEY[0], KEY[1], &new])?;
    }
    Ok(())
}

fn with_extension(list: &str, on: bool) -> String {
    let ours = format!("'{EXTENSION}'");
    let mut items: Vec<&str> = list
        .trim_start_matches("@as ")
        .trim_matches(['[', ']'])
        .split(',')
        .map(str::trim)
        .filter(|i| !i.is_empty())
        .collect();
    if items.contains(&ours.as_str()) == on {
        return list.to_string();
    }
    items.retain(|i| *i != ours);
    if on {
        items.push(&ours);
    }
    if items.is_empty() {
        return "@as []".into();
    }
    format!("[{}]", items.join(", "))
}

pub fn enable_extension() -> Result<()> {
    set_extension(true)
}

/// A Shell on Wayland only finds new extensions when it starts.
pub fn extension_loaded() -> bool {
    run("gnome-extensions", &["info", EXTENSION]).is_ok()
}

pub fn enable(overlay: bool) -> Result<()> {
    files()?;
    if overlay {
        enable_extension()?;
    }
    run("systemctl", &["--user", "daemon-reload"])?;
    run("systemctl", &["--user", "enable", UNIT])?;
    run("systemctl", &["--user", "restart", UNIT]).map(drop)
}

pub fn disable() -> Result<()> {
    set_extension(false)?;
    run("systemctl", &["--user", "disable", "--now", UNIT]).map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extension_list_keeps_the_others() {
        let both = format!("['a@b', '{EXTENSION}']");
        assert_eq!(with_extension("['a@b']", true), both);
        assert_eq!(with_extension(&both, true), both);
        assert_eq!(with_extension(&both, false), "['a@b']");
        assert_eq!(with_extension("@as []", true), format!("['{EXTENSION}']"));
        assert_eq!(with_extension(&format!("['{EXTENSION}']"), false), "@as []");
    }
}
