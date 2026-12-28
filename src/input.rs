use std::sync::Mutex;
use std::time::Duration;

use anyhow::{Result, bail};

use crate::command::{Button, Command};
use crate::human::{self, Rng};
use crate::remote::Remote;

const BTN_LEFT: i32 = 0x110;
const BTN_RIGHT: i32 = 0x111;
const BTN_MIDDLE: i32 = 0x112;
const SHIFT: u32 = 0xffe1;

pub struct Input {
    remote: Remote,
    /// Stream size in compositor logical pixels, which absolute motion expects.
    logical: (f64, f64),
    /// Last pointer position, where a human-paced move starts from.
    pos: Mutex<(f64, f64)>,
    rng: Mutex<Rng>,
}

impl Input {
    pub fn new(remote: Remote, logical: (f64, f64), pos: (f64, f64)) -> Self {
        Input {
            remote,
            logical,
            pos: Mutex::new(pos),
            rng: Mutex::new(Rng::seeded()),
        }
    }

    /// `frame` is the size of the image the coordinates were read from.
    pub async fn run(&self, cmd: &Command, frame: (u32, u32), human: bool) -> Result<()> {
        if human {
            return self.run_human(cmd, frame).await;
        }
        let sx = self.logical.0 / frame.0 as f64;
        let sy = self.logical.1 / frame.1 as f64;
        match cmd {
            Command::Move(x, y) => self.motion(x * sx, y * sy).await?,
            Command::Click {
                x,
                y,
                button,
                count,
            } => {
                self.motion(x * sx, y * sy).await?;
                let b = match button {
                    Button::Left => BTN_LEFT,
                    Button::Right => BTN_RIGHT,
                    Button::Middle => BTN_MIDDLE,
                };
                for _ in 0..*count {
                    self.button(b, true).await?;
                    self.button(b, false).await?;
                }
            }
            Command::Drag(x1, y1, x2, y2) => {
                self.motion(x1 * sx, y1 * sy).await?;
                self.button(BTN_LEFT, true).await?;
                let steps = 12;
                for i in 1..=steps {
                    let t = i as f64 / steps as f64;
                    self.motion((x1 + (x2 - x1) * t) * sx, (y1 + (y2 - y1) * t) * sy)
                        .await?;
                    tokio::time::sleep(Duration::from_millis(8)).await;
                }
                self.button(BTN_LEFT, false).await?;
            }
            Command::Scroll { x, y, dx, dy } => {
                self.motion(x * sx, y * sy).await?;
                if *dy != 0 {
                    self.axis(false, *dy).await?;
                }
                if *dx != 0 {
                    self.axis(true, *dx).await?;
                }
            }
            Command::Type(text) => {
                for c in text.chars() {
                    let sym = char_keysym(c);
                    self.key(sym, true).await?;
                    self.key(sym, false).await?;
                }
            }
            Command::Press(keys) => {
                let syms = keys
                    .iter()
                    .map(|k| name_keysym(k))
                    .collect::<Result<Vec<_>>>()?;
                for &s in &syms {
                    self.key(s, true).await?;
                }
                for &s in syms.iter().rev() {
                    self.key(s, false).await?;
                }
            }
            Command::Wait(ms) => tokio::time::sleep(Duration::from_millis(*ms)).await,
            Command::PressElement(_)
            | Command::FocusElement(_)
            | Command::TypeElement(..)
            | Command::WaitFor { .. }
            | Command::WaitIdle(_)
            | Command::Screen(_)
            | Command::Window(_) => {
                bail!("not an input command")
            }
        }
        Ok(())
    }

    /// Same commands at a person's pace: curved moves, held buttons and keys, uneven typing.
    async fn run_human(&self, cmd: &Command, frame: (u32, u32)) -> Result<()> {
        let sx = self.logical.0 / frame.0 as f64;
        let sy = self.logical.1 / frame.1 as f64;
        match cmd {
            Command::Move(x, y) => self.glide(x * sx, y * sy).await?,
            Command::Click {
                x,
                y,
                button,
                count,
            } => {
                let (dx, dy) = {
                    let mut r = self.rng.lock().unwrap();
                    (r.around(2.0), r.around(2.0))
                };
                self.glide(x * sx + dx, y * sy + dy).await?;
                let b = match button {
                    Button::Left => BTN_LEFT,
                    Button::Right => BTN_RIGHT,
                    Button::Middle => BTN_MIDDLE,
                };
                self.pause(40, 120).await;
                for i in 0..*count {
                    if i > 0 {
                        self.pause(70, 140).await;
                    }
                    self.button(b, true).await?;
                    self.pause(50, 110).await;
                    self.button(b, false).await?;
                }
            }
            Command::Drag(x1, y1, x2, y2) => {
                self.glide(x1 * sx, y1 * sy).await?;
                self.pause(60, 150).await;
                self.button(BTN_LEFT, true).await?;
                self.pause(80, 180).await;
                self.glide(x2 * sx, y2 * sy).await?;
                self.pause(60, 150).await;
                self.button(BTN_LEFT, false).await?;
            }
            Command::Scroll { x, y, dx, dy } => {
                self.glide(x * sx, y * sy).await?;
                self.pause(40, 120).await;
                for (horizontal, steps) in [(false, *dy), (true, *dx)] {
                    for _ in 0..steps.unsigned_abs() {
                        self.axis(horizontal, steps.signum()).await?;
                        self.pause(30, 90).await;
                    }
                }
            }
            Command::Type(text) => {
                for c in text.chars() {
                    let sym = char_keysym(c);
                    // Mutter adds Shift itself, but in the same instant as the letter.
                    let shift = c.is_uppercase();
                    if shift {
                        self.key(SHIFT, true).await?;
                        self.pause(40, 100).await;
                    }
                    self.key(sym, true).await?;
                    self.pause(25, 70).await;
                    self.key(sym, false).await?;
                    if shift {
                        self.pause(10, 40).await;
                        self.key(SHIFT, false).await?;
                    }
                    let gap = human::key_gap(&mut self.rng.lock().unwrap(), c);
                    tokio::time::sleep(Duration::from_millis(gap)).await;
                }
            }
            Command::Press(keys) => {
                let syms = keys
                    .iter()
                    .map(|k| name_keysym(k))
                    .collect::<Result<Vec<_>>>()?;
                for &s in &syms {
                    self.key(s, true).await?;
                    self.pause(30, 70).await;
                }
                self.pause(20, 60).await;
                for &s in syms.iter().rev() {
                    self.key(s, false).await?;
                    self.pause(15, 45).await;
                }
            }
            other => return Box::pin(self.run(other, frame, false)).await,
        }
        Ok(())
    }

    pub async fn centre(&self) -> Result<()> {
        self.motion(self.logical.0 / 2.0, self.logical.1 / 2.0)
            .await
    }

    async fn glide(&self, x: f64, y: f64) -> Result<()> {
        let from = *self.pos.lock().unwrap();
        let pts = human::path(&mut self.rng.lock().unwrap(), from, (x, y));
        for ((x, y), wait) in pts {
            self.motion(x, y).await?;
            tokio::time::sleep(Duration::from_millis(wait)).await;
        }
        Ok(())
    }

    async fn pause(&self, lo: u64, hi: u64) {
        let ms = self.rng.lock().unwrap().ms(lo, hi);
        tokio::time::sleep(Duration::from_millis(ms)).await;
    }

    async fn motion(&self, x: f64, y: f64) -> Result<()> {
        let x = x.clamp(0.0, self.logical.0 - 1.0);
        let y = y.clamp(0.0, self.logical.1 - 1.0);
        *self.pos.lock().unwrap() = (x, y);
        self.remote.motion(x, y).await
    }

    async fn button(&self, b: i32, pressed: bool) -> Result<()> {
        self.remote.button(b, pressed).await
    }

    async fn axis(&self, horizontal: bool, steps: i32) -> Result<()> {
        self.remote.axis_discrete(horizontal, steps).await
    }

    async fn key(&self, sym: u32, pressed: bool) -> Result<()> {
        self.remote.keysym(sym, pressed).await
    }
}

fn char_keysym(c: char) -> u32 {
    match c {
        '\n' => 0xff0d,
        '\t' => 0xff09,
        c if (' '..='~').contains(&c) => c as u32,
        c if ('\u{a0}'..='\u{ff}').contains(&c) => c as u32,
        // Mutter looks these up in the layout under their older names only.
        '€' => 0x20ac,
        'Œ' => 0x13bc,
        'œ' => 0x13bd,
        'Ÿ' => 0x13be,
        c => 0x0100_0000 + c as u32,
    }
}

fn name_keysym(name: &str) -> Result<u32> {
    Ok(match name {
        "ctrl" | "control" => 0xffe3,
        "shift" => 0xffe1,
        "alt" => 0xffe9,
        "altgr" => 0xfe03,
        "super" | "cmd" | "meta" | "win" => 0xffeb,
        "enter" | "return" => 0xff0d,
        "tab" => 0xff09,
        "esc" | "escape" => 0xff1b,
        "backspace" => 0xff08,
        "delete" | "del" => 0xffff,
        "insert" => 0xff63,
        "space" => 0x20,
        "home" => 0xff50,
        "end" => 0xff57,
        "pageup" => 0xff55,
        "pagedown" => 0xff56,
        "left" => 0xff51,
        "up" => 0xff52,
        "right" => 0xff53,
        "down" => 0xff54,
        f if f.len() >= 2
            && f.starts_with('f')
            && f[1..].parse::<u8>().is_ok_and(|n| (1..=24).contains(&n)) =>
        {
            0xffbe + f[1..].parse::<u32>()? - 1
        }
        k if k.chars().count() == 1 => char_keysym(k.chars().next().unwrap()),
        k => bail!("unknown key {k:?}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keysyms() {
        assert_eq!(char_keysym('a'), 0x61);
        assert_eq!(char_keysym('\n'), 0xff0d);
        assert_eq!(char_keysym('é'), 0xe9);
        assert_eq!(char_keysym('€'), 0x20ac);
        assert_eq!(char_keysym('→'), 0x0100_2192);
        assert_eq!(name_keysym("ctrl").unwrap(), 0xffe3);
        assert_eq!(name_keysym("f5").unwrap(), 0xffc2);
        assert_eq!(name_keysym("T").unwrap(), 0x54);
        assert!(name_keysym("hyper").is_err());
    }
}
