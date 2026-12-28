use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use crate::host::{self, APP_ID};
use crate::voice::config::{config_home, data_home, home};
use rust_i18n::t;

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

/// Where the machine looks for them, which is not where a Flatpak keeps its own files.
fn host_home(var: &str, native: PathBuf, fallback: &str) -> PathBuf {
    if !host::flatpak() {
        return native;
    }
    std::env::var_os(var)
        .filter(|v| !v.is_empty())
        .map_or_else(|| home().join(fallback), PathBuf::from)
}

fn host_data() -> PathBuf {
    host_home("HOST_XDG_DATA_HOME", data_home(), ".local/share")
}

fn host_units() -> PathBuf {
    host_home("HOST_XDG_CONFIG_HOME", config_home(), ".config").join("systemd/user")
}

fn write(path: PathBuf, text: &str) -> Result<()> {
    std::fs::create_dir_all(path.parent().unwrap())?;
    std::fs::write(&path, text).with_context(|| path.display().to_string())
}

fn desktop_path(data: &Path) -> PathBuf {
    data.join("applications").join(format!("{APP_ID}.desktop"))
}

fn icon_path(data: &Path) -> PathBuf {
    data.join("icons/hicolor/scalable/apps")
        .join(format!("{APP_ID}.svg"))
}

fn extension_path(data: &Path) -> PathBuf {
    data.join("gnome-shell/extensions").join(EXTENSION)
}

fn write_desktop(data: &Path, golem: &str) -> Result<()> {
    let comments: String = crate::voice::i18n::available()
        .iter()
        .map(|l| format!("Comment[{l}]={}\n", t!("app.comment", locale = l)))
        .collect();
    let desktop = format!(
        "[Desktop Entry]\nType=Application\nName=Golem Voice\nComment={}\n\
         {comments}Exec={golem} voice\nIcon={APP_ID}\nCategories=Utility;Accessibility;\n",
        t!("app.comment", locale = "en")
    );
    write(desktop_path(data), &desktop)?;
    write(icon_path(data), include_str!("../../assets/icon.svg"))
}

fn write_extension(data: &Path) -> Result<()> {
    for (name, text) in EXTENSION_FILES {
        write(extension_path(data).join(name), text)?;
    }
    Ok(())
}

fn write_unit(units: &Path, golem: &str) -> Result<()> {
    let unit = format!(
        "[Unit]\nDescription=Golem Voice\nPartOf=graphical-session.target\n\
         After=graphical-session.target\n\n[Service]\nExecStart={golem} voice daemon\n\
         Restart=on-failure\nRestartSec=3\n\n[Install]\nWantedBy=graphical-session.target\n"
    );
    write(units.join(UNIT), &unit)
}

/// The same files for a distribution package, under its /usr.
pub fn package(usr: &Path) -> Result<()> {
    write_desktop(&usr.join("share"), "golem")?;
    write_extension(&usr.join("share"))?;
    write_unit(&usr.join("lib/systemd/user"), "/usr/bin/golem")
}

fn packaged() -> bool {
    std::env::current_exe().is_ok_and(|e| e == Path::new("/usr/bin/golem"))
        && desktop_path(Path::new("/usr/share")).exists()
}

/// The portal only gives shortcuts to an app that has a desktop file.
pub fn files() -> Result<()> {
    let (data, units) = (host_data(), host_units());
    if packaged() {
        // Left by a golem that was not packaged, they would hide the package's own.
        let _ = std::fs::remove_file(desktop_path(&data));
        let _ = std::fs::remove_file(icon_path(&data));
        let _ = std::fs::remove_file(units.join(UNIT));
        let _ = std::fs::remove_dir_all(extension_path(&data));
        return Ok(());
    }
    if host::flatpak() {
        // The agent runs on the machine, where the Flatpak adds no `golem` command.
        let wrapper = wrapper_dir().join("golem");
        write(
            wrapper.clone(),
            &format!("#!/bin/sh\nexec {} \"$@\"\n", host::golem().join(" ")),
        )?;
        std::fs::set_permissions(wrapper, std::fs::Permissions::from_mode(0o755))?;
        write_unit(&units, &host::golem().join(" "))?;
    } else {
        let golem = format!("\"{}\"", host::golem()[0]);
        write_desktop(&data, &golem)?;
        write_unit(&units, &golem)?;
    }
    write_extension(&data)
}

pub fn wrapper_dir() -> PathBuf {
    data_home().join("golem/bin")
}

fn run(program: &str, args: &[&str]) -> Result<String> {
    let out = host::program(program)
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
