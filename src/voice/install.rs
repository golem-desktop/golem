use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::voice::config::{config_home, data_home};
use rust_i18n::t;

pub const APP_ID: &str = "io.github.golem_desktop.GolemVoice";
const UNIT: &str = "golem-voice.service";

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

fn systemctl(args: &[&str]) -> Result<()> {
    let out = Command::new("systemctl")
        .arg("--user")
        .args(args)
        .output()
        .context("systemctl")?;
    if !out.status.success() {
        bail!("{}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(())
}

pub fn enable() -> Result<()> {
    files()?;
    systemctl(&["daemon-reload"])?;
    systemctl(&["enable", UNIT])?;
    systemctl(&["restart", UNIT])
}

pub fn disable() -> Result<()> {
    systemctl(&["disable", "--now", UNIT])
}
