mod agent;
mod audio;
mod config;
mod daemon;
mod guard;
mod i18n;
mod install;
mod models;
mod overlay;
mod settings;
mod shortcut;
mod speech;
mod text;
mod tray;
mod view;

use anyhow::Result;
use clap::Subcommand;
use config::Config;
use rust_i18n::t;

#[derive(Subcommand)]
pub enum Cmd {
    /// Open the settings window (the default).
    Settings,
    /// Turn voice control on, now and at each login.
    On,
    /// Turn voice control off: nothing runs and the microphone stays closed.
    Off,
    /// Print what it is doing.
    Status,
    /// Start listening, or send what was said.
    Toggle,
    /// Cut the answer and the task in progress.
    Stop,
    /// Forget the conversation and start another.
    New,
    /// Ask in writing.
    Ask {
        #[arg(required = true, trailing_var_arg = true)]
        text: Vec<String>,
    },
    /// Read a text aloud.
    Say {
        #[arg(required = true, trailing_var_arg = true)]
        text: Vec<String>,
    },
    #[command(hide = true)]
    Daemon,
    #[command(hide = true)]
    Guard,
    /// Write the files a distribution package puts under /usr.
    #[command(hide = true)]
    Package { usr: std::path::PathBuf },
}

/// What `golem --live` needs on the machine: the portal only answers an app with a desktop file,
/// and the extension lists the windows.
pub fn prepare_live() -> Result<()> {
    install::files()?;
    install::enable_extension()
}

pub fn run(command: Option<Cmd>) -> Result<()> {
    let command = command.unwrap_or(Cmd::Settings);
    if matches!(command, Cmd::Guard) {
        return guard::run();
    }
    let config = Config::load()?;
    i18n::apply(&config.ui_language);
    let one_line = |t: Vec<String>| t.join(" ").replace(['\n', '\r'], " ");
    let line = match command {
        Cmd::Guard => unreachable!(),
        Cmd::Package { usr } => return install::package(&usr),
        Cmd::Settings => {
            install::files()?;
            settings::run(config);
            return Ok(());
        }
        Cmd::On => {
            install::enable(config.overlay)?;
            if config.overlay && !install::extension_loaded() {
                println!("{}", t!("hint.relogin"));
            }
            return Ok(());
        }
        Cmd::Off => return install::disable(),
        Cmd::Daemon => return tokio::runtime::Runtime::new()?.block_on(daemon::serve()),
        Cmd::Status => "status".into(),
        Cmd::Toggle => "toggle".into(),
        Cmd::Stop => "stop".into(),
        Cmd::New => "new".into(),
        Cmd::Ask { text } => format!("ask {}", one_line(text)),
        Cmd::Say { text } => format!("say {}", one_line(text)),
    };
    println!("{:#}", daemon::request(&line)?);
    Ok(())
}
