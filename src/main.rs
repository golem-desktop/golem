mod atspi;
mod capture;
mod command;
mod daemon;
mod desktop;
mod host;
mod human;
mod input;
mod live;
mod mutter;
mod remote;
mod voice;

use std::io::Read;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use daemon::Request;

rust_i18n::i18n!("locales", fallback = "en");

const COMMANDS: &str = "\
Commands for `golem act` (coordinates are screenshot pixels):
  click X Y [left|right|middle] [xN]   double X Y   right X Y   move X Y
  drag X1 Y1 X2 Y2   scroll X Y DX DY (notches, DY > 0 scrolls down)
  type \"text\"   press KEY[+KEY...] (ctrl, shift, alt, super, enter, tab, esc, f5, a...)   wait MS
  press #N (run the element's action)   focus #N   type #N \"text\" (replace the field's text)
  wait-for \"text\" [MS]   wait-gone \"text\" [MS]
      until a visible element of the active app has (or no longer has) that text in its name
      or value; MS defaults to 15000, and the elements seen last become the #N targets
  wait-for idle [MS]   until the screen stops repainting for 300 ms
  window N|\"text\"   screen N   (with --live) bring a window to the front; choose a screen
`golem act --human` moves, clicks and types at a person's pace.";

/// A hidden GNOME desktop that an agent drives from the command line.
#[derive(Parser)]
#[command(version, after_help = COMMANDS)]
struct Cli {
    /// Size of the hidden desktop when this call starts it.
    #[arg(long, global = true, default_value = "1280x800", value_parser = parse_size)]
    size: (u32, u32),
    /// Drive your own desktop instead of the hidden one. GNOME asks for your permission once.
    #[arg(long, global = true)]
    live: bool,
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Start the hidden desktop.
    Up,
    /// Stop the hidden desktop and every app running in it.
    Down,
    /// Show the size of the hidden desktop and how many frames it has sent.
    Status,
    /// Launch an app inside the hidden desktop.
    Run {
        #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
        argv: Vec<String>,
    },
    /// Save a screenshot, or a crop of it, and print its path.
    Shot {
        #[arg(num_args = 4, value_names = ["X", "Y", "W", "H"])]
        region: Option<Vec<u32>>,
    },
    /// Run commands, wait for the screen to settle, and print a screenshot path.
    Act {
        /// Skip the screenshot.
        #[arg(long)]
        no_shot: bool,
        /// Move, click and type at a person's pace, for sites that score how the mouse moves.
        #[arg(long, env = "GOLEM_HUMAN")]
        human: bool,
        /// Commands, one per argument or several per line; `-` reads them from stdin.
        #[arg(required = true, allow_hyphen_values = true)]
        commands: Vec<String>,
    },
    /// List the buttons, fields, links and text of the active app as numbered elements.
    Elements {
        /// Part of the name of the app to list instead of the active one.
        app: Option<String>,
        /// Add elements scrolled out of view.
        #[arg(long)]
        hidden: bool,
        /// List every node of the tree.
        #[arg(long)]
        all: bool,
    },
    /// List the windows of your own desktop, with --live.
    Windows,
    /// Print the environment that puts a program in the hidden desktop.
    Env,
    /// Talk to Claude Code: hold a key, speak, and hear or read the answer.
    Voice {
        #[command(subcommand)]
        command: Option<voice::Cmd>,
    },
    #[command(hide = true)]
    Daemon,
}

pub fn state_dir() -> PathBuf {
    let base = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/state")
        });
    let dir = base.join("golem");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn parse_size(s: &str) -> Result<(u32, u32)> {
    let (w, h) = s.split_once('x').context("size is WxH")?;
    Ok((w.parse()?, h.parse()?))
}

fn main() {
    let cli = Cli::parse();
    // The settings window runs GPUI's own loop, outside Tokio.
    let result = match cli.command {
        Cmd::Voice { command } => voice::run(command),
        _ => tokio::runtime::Runtime::new()
            .map_err(Into::into)
            .and_then(|rt| rt.block_on(run(cli))),
    };
    if let Err(e) = result {
        eprintln!("golem: {e:#}");
        std::process::exit(1);
    }
}

async fn run(cli: Cli) -> Result<()> {
    let (width, height) = cli.size;
    let live = cli.live;
    if live && std::env::var_os("GOLEM_NO_LIVE").is_some() {
        bail!("this agent may only use the hidden desktop");
    }
    match cli.command {
        Cmd::Daemon if live => return daemon::serve_live().await,
        Cmd::Daemon => return daemon::serve(width, height).await,
        Cmd::Down => {
            let stopped = daemon::request(live, &Request::Down).await.is_ok();
            println!("{}", if stopped { "stopped" } else { "not running" });
            return Ok(());
        }
        _ => {}
    }

    if live && !live::remembered() {
        eprintln!("GNOME asks once for permission: answer its dialog on your screen");
    }
    if daemon::ensure_running(live, width, height).await? {
        eprintln!(
            "{}",
            if live {
                "connected to your desktop"
            } else {
                "hidden desktop started"
            }
        );
    }

    match cli.command {
        Cmd::Up | Cmd::Status => {
            let v = daemon::request(live, &Request::Status).await?;
            for (i, s) in v["screens"].as_array().into_iter().flatten().enumerate() {
                let size = format!("{}x{}, {} frames", s["width"], s["height"], s["frames"]);
                match (live, s["current"].as_bool() == Some(true)) {
                    (false, _) => println!("{size}"),
                    (true, true) => println!("screen {}: {size}, current", i + 1),
                    (true, false) => println!("screen {}: {size}", i + 1),
                }
            }
        }
        Cmd::Windows => {
            let v = daemon::request(live, &Request::Windows).await?;
            for l in v["windows"].as_array().into_iter().flatten() {
                println!("{}", l.as_str().unwrap_or_default());
            }
        }
        Cmd::Env => {
            let v = daemon::request(live, &Request::Env).await?;
            for (k, val) in v["env"].as_object().into_iter().flatten() {
                println!(
                    "export {k}={}",
                    shell_quote(val.as_str().unwrap_or_default())
                );
            }
        }
        Cmd::Run { argv } => {
            let v = daemon::request(live, &Request::Run { argv }).await?;
            match v["pid"].as_u64() {
                Some(pid) => println!("started pid {pid}"),
                None => println!("started"),
            }
        }
        Cmd::Elements { app, hidden, all } => {
            let v = daemon::request(live, &Request::Elements { app, all, hidden }).await?;
            println!("{} ({} ms)", v["app"].as_str().unwrap_or_default(), v["ms"]);
            for l in v["elements"].as_array().into_iter().flatten() {
                println!("{}", l.as_str().unwrap_or_default());
            }
        }
        Cmd::Shot { region } => {
            let region = region.map(|r| [r[0], r[1], r[2], r[3]]);
            let v = daemon::request(live, &Request::Shot { region }).await?;
            println!("{}", v["shot"].as_str().unwrap_or_default());
        }
        Cmd::Act {
            no_shot,
            human,
            mut commands,
        } => {
            if commands.iter().any(|c| c == "-") {
                let mut s = String::new();
                std::io::stdin().read_to_string(&mut s)?;
                commands.retain(|c| c != "-");
                commands.push(s);
            }
            let v = daemon::request(
                live,
                &Request::Act {
                    lines: commands,
                    shot: !no_shot,
                    human,
                },
            )
            .await?;
            let done = v["done"].as_array().cloned().unwrap_or_default();
            for d in done
                .iter()
                .filter_map(|d| d.as_str())
                .filter(|d| d.contains(" -> "))
            {
                println!("{d}");
            }
            let n = done.len();
            if no_shot {
                println!("{n} done in {} ms", v["act_ms"]);
            } else {
                println!(
                    "{n} done in {} ms; screen {} (settled after {} ms)\n{}",
                    v["act_ms"],
                    if v["changed"].as_bool() == Some(true) {
                        "changed"
                    } else {
                        "unchanged"
                    },
                    v["settle_ms"],
                    v["shot"].as_str().unwrap_or_default()
                );
            }
        }
        Cmd::Down | Cmd::Daemon | Cmd::Voice { .. } => unreachable!(),
    }
    Ok(())
}

fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_is_consistent() {
        use clap::CommandFactory;
        Cli::command().debug_assert();
    }

    #[test]
    fn act_keeps_dashes() {
        let cli = Cli::try_parse_from(["golem", "act", "--no-shot", "press ctrl+l", "-"]).unwrap();
        let Cmd::Act {
            no_shot,
            human,
            commands,
        } = cli.command
        else {
            panic!()
        };
        assert!(no_shot);
        assert!(!human);
        assert_eq!(commands, ["press ctrl+l", "-"]);
    }

    #[test]
    fn sizes() {
        assert_eq!(parse_size("1920x1080").unwrap(), (1920, 1080));
        assert!(parse_size("1920").is_err());
    }
}
