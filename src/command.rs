use anyhow::{Result, bail};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Button {
    Left,
    Right,
    Middle,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    Move(f64, f64),
    Click {
        x: f64,
        y: f64,
        button: Button,
        count: u32,
    },
    Drag(f64, f64, f64, f64),
    Scroll {
        x: f64,
        y: f64,
        dx: i32,
        dy: i32,
    },
    Type(String),
    Press(Vec<String>),
    Wait(u64),
    PressElement(usize),
    FocusElement(usize),
    TypeElement(usize, String),
    WaitFor {
        text: String,
        gone: bool,
        timeout: u64,
    },
    WaitIdle(u64),
    Screen(usize),
    Window(WindowRef),
}

#[derive(Debug, Clone, PartialEq)]
pub enum WindowRef {
    /// Its number in the last list.
    Number(usize),
    /// Part of its app's name or of its title.
    Text(String),
}

const WAIT_TIMEOUT: u64 = 15000;

fn quoted_then_ms(s: &str) -> Result<(String, u64)> {
    let (text, ms) = match s.rsplit_once('"') {
        Some((head, tail)) if !tail.trim().is_empty() => {
            (format!("{head}\""), tail.trim().parse()?)
        }
        _ => (s.to_string(), WAIT_TIMEOUT),
    };
    Ok((quoted(&text)?, ms))
}

fn element_ref(s: &str) -> Option<(usize, &str)> {
    let s = s.strip_prefix('#')?;
    let end = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    let n = s[..end].parse().ok()?;
    Some((n, s[end..].trim()))
}

pub fn parse(line: &str) -> Result<Command> {
    let line = line.trim();
    let (verb, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
    let rest = rest.trim();
    let nums = || -> Result<Vec<f64>> {
        rest.split_whitespace()
            .take_while(|t| t.parse::<f64>().is_ok())
            .map(|t| Ok(t.parse::<f64>()?))
            .collect()
    };
    Ok(match verb {
        "move" => match nums()?[..] {
            [x, y] => Command::Move(x, y),
            _ => bail!("move X Y"),
        },
        "click" | "double" | "right" => {
            let n = nums()?;
            let [x, y] = n[..2.min(n.len())] else {
                bail!("{verb} X Y")
            };
            let mut button = if verb == "right" {
                Button::Right
            } else {
                Button::Left
            };
            let mut count = if verb == "double" { 2 } else { 1 };
            for t in rest.split_whitespace().skip(2) {
                match t {
                    "left" => button = Button::Left,
                    "right" => button = Button::Right,
                    "middle" => button = Button::Middle,
                    t if t.starts_with('x') => count = t[1..].parse()?,
                    _ => bail!("unknown click option {t}"),
                }
            }
            Command::Click {
                x,
                y,
                button,
                count,
            }
        }
        "drag" => match nums()?[..] {
            [a, b, c, d] => Command::Drag(a, b, c, d),
            _ => bail!("drag X1 Y1 X2 Y2"),
        },
        "scroll" => match nums()?[..] {
            [x, y, dx, dy] => Command::Scroll {
                x,
                y,
                dx: dx as i32,
                dy: dy as i32,
            },
            _ => bail!("scroll X Y DX DY"),
        },
        "type" => match element_ref(rest) {
            Some((n, text)) => Command::TypeElement(n, quoted(text)?),
            None => Command::Type(quoted(rest)?),
        },
        "focus" => match element_ref(rest) {
            Some((n, "")) => Command::FocusElement(n),
            _ => bail!("focus #N"),
        },
        "press" if rest.starts_with('#') => match element_ref(rest) {
            Some((n, "")) => Command::PressElement(n),
            _ => bail!("press #N"),
        },
        "press" => {
            if rest.is_empty() {
                bail!("press KEY[+KEY]");
            }
            Command::Press(rest.split('+').map(|k| k.trim().to_lowercase()).collect())
        }
        "wait" => Command::Wait(rest.parse()?),
        "wait-for" | "wait-gone" if rest.starts_with('"') => {
            let (text, timeout) = quoted_then_ms(rest)?;
            Command::WaitFor {
                text,
                gone: verb == "wait-gone",
                timeout,
            }
        }
        "wait-for" if rest.split_whitespace().next() == Some("idle") => {
            let ms = rest.split_whitespace().nth(1).map(str::parse).transpose()?;
            Command::WaitIdle(ms.unwrap_or(WAIT_TIMEOUT))
        }
        "wait-for" => bail!("wait-for \"text\" [MS] | wait-for idle [MS]"),
        "wait-gone" => bail!("wait-gone \"text\" [MS]"),
        "screen" => match rest.parse() {
            Ok(n) => Command::Screen(n),
            Err(_) => bail!("screen N"),
        },
        "window" if rest.starts_with('"') => Command::Window(WindowRef::Text(quoted(rest)?)),
        "window" => match rest.parse() {
            Ok(n) => Command::Window(WindowRef::Number(n)),
            Err(_) => bail!("window N | window \"text\""),
        },
        _ => bail!("unknown command {verb:?}"),
    })
}

fn quoted(s: &str) -> Result<String> {
    let Some(inner) = s.strip_prefix('"').and_then(|s| s.strip_suffix('"')) else {
        bail!("expected \"text\"");
    };
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some(o) => out.push(o),
                None => {}
            }
        } else {
            out.push(c);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_grammar() {
        assert_eq!(
            parse("click 10 20").unwrap(),
            Command::Click {
                x: 10.0,
                y: 20.0,
                button: Button::Left,
                count: 1
            }
        );
        assert_eq!(
            parse("click 10 20 right x2").unwrap(),
            Command::Click {
                x: 10.0,
                y: 20.0,
                button: Button::Right,
                count: 2
            }
        );
        assert_eq!(
            parse("type \"a \\\"b\\\"\"").unwrap(),
            Command::Type("a \"b\"".into())
        );
        assert_eq!(
            parse("press ctrl+T").unwrap(),
            Command::Press(vec!["ctrl".into(), "t".into()])
        );
        assert_eq!(
            parse("scroll 5 5 0 -3").unwrap(),
            Command::Scroll {
                x: 5.0,
                y: 5.0,
                dx: 0,
                dy: -3
            }
        );
        assert!(parse("fly 1 2").is_err());
        assert_eq!(parse("press #12").unwrap(), Command::PressElement(12));
        assert_eq!(
            parse("type #3 \"hi\"").unwrap(),
            Command::TypeElement(3, "hi".into())
        );
        assert_eq!(parse("focus #7").unwrap(), Command::FocusElement(7));
        assert_eq!(
            parse("wait-for \"Acheter\"").unwrap(),
            Command::WaitFor {
                text: "Acheter".into(),
                gone: false,
                timeout: 15000
            }
        );
        assert_eq!(
            parse("wait-gone \"Chargement\" 3000").unwrap(),
            Command::WaitFor {
                text: "Chargement".into(),
                gone: true,
                timeout: 3000
            }
        );
        assert_eq!(
            parse("wait-for idle 2000").unwrap(),
            Command::WaitIdle(2000)
        );
        assert!(parse("wait-for Acheter").is_err());
        assert_eq!(parse("screen 2").unwrap(), Command::Screen(2));
        assert_eq!(
            parse("window 3").unwrap(),
            Command::Window(WindowRef::Number(3))
        );
        assert_eq!(
            parse("window \"Slack\"").unwrap(),
            Command::Window(WindowRef::Text("Slack".into()))
        );
        assert!(parse("window Slack").is_err());
    }
}
