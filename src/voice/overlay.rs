use std::io::{BufRead, Write};
use std::time::Duration;

use anyhow::{Context as _, Result};
use futures_util::StreamExt;
use gpui::{
    Animation, AnimationExt, AnyWindowHandle, App, AppContext, Application, Bounds, Context,
    Entity, IntoElement, MouseButton, Pixels, Render, Rgba, Window, WindowBackgroundAppearance,
    WindowBounds, WindowKind, WindowOptions, div, point, prelude::*, px, rgb, rgba, size,
};

use crate::voice::config::Corner;
use crate::voice::view::{State, View};

const WIDTH: f32 = 420.0;
const MARGIN: f32 = 16.0;
/// Below GNOME's top bar and the buttons of a maximised window.
const TOP: f32 = 88.0;
const MAX_LINES: usize = 12;

struct Card {
    view: View,
}

fn accent(state: State) -> Rgba {
    match state {
        State::Listening => rgb(0xf43f5e),
        State::Speaking => rgb(0x34d399),
        State::Error => rgb(0xfbbf24),
        State::Ready => rgb(0x94a3b8),
        _ => rgb(0x22d3ee),
    }
}

/// The end of a long text is what is being said now.
fn tail(text: &str, lines: usize, columns: usize) -> (String, usize) {
    let text = text.trim();
    let count = |s: &str| -> usize {
        s.lines()
            .map(|l| l.chars().count().div_ceil(columns).max(1))
            .sum()
    };
    let total = count(text);
    if total <= lines {
        return (text.to_string(), total);
    }
    let skip = text.chars().count().saturating_sub(lines * columns);
    let mut s: String = text.chars().skip(skip.max(1)).collect();
    while count(&s) > lines {
        let cut = s.find([' ', '\n']).map_or(s.len(), |i| i + 1);
        s.drain(..cut);
    }
    let s = s
        .split_once(char::is_whitespace)
        .map_or(s.as_str(), |(_, r)| r);
    let s = format!("… {s}");
    let n = count(&s);
    (s, n)
}

fn height(v: &View) -> f32 {
    let title = tail(&v.title, 3, 42).1.max(1) as f32 * 20.0;
    let heard = match tail(&v.heard, 2, 50).1 {
        _ if v.heard.is_empty() => 0.0,
        n => n as f32 * 18.0 + 8.0,
    };
    let answer = match tail(&v.answer, MAX_LINES, 46).1 {
        _ if v.answer.is_empty() => 0.0,
        n => n as f32 * 22.0 + 8.0,
    };
    title + heard + answer + 28.0
}

fn bars(level: f32) -> impl IntoElement {
    let shape = [0.45, 0.75, 1.0, 0.75, 0.45];
    div()
        .flex()
        .items_center()
        .gap(px(3.0))
        .h(px(20.0))
        .children(shape.map(|k| {
            div()
                .w(px(3.0))
                .h(px(4.0 + 16.0 * level * k))
                .rounded_full()
                .bg(accent(State::Listening))
        }))
}

impl Render for Card {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let v = &self.view;
        let color = accent(v.state);
        let quiet = matches!(v.state, State::Ready | State::Error);
        let dot = div().size(px(9.0)).rounded_full().bg(color);
        let mark = if v.state == State::Listening {
            bars(v.level).into_any_element()
        } else if quiet {
            dot.into_any_element()
        } else {
            dot.with_animation(
                "pulse",
                Animation::new(Duration::from_millis(1100)).repeat(),
                |d, t| d.opacity(0.35 + 0.65 * (t * std::f32::consts::TAU).cos().abs()),
            )
            .into_any_element()
        };
        div()
            .size_full()
            .font_family("Ubuntu Sans")
            .on_mouse_down(MouseButton::Left, |_, _, _| {
                println!("stop");
                let _ = std::io::stdout().flush();
            })
            .child(
                div()
                    .size_full()
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .px(px(16.0))
                    .py(px(13.0))
                    .rounded(px(16.0))
                    .bg(rgba(0x0f172af2))
                    .border_1()
                    .border_color(rgba(0xffffff1f))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .text_size(px(14.0))
                            .line_height(px(20.0))
                            .text_color(rgb(0xe2e8f0))
                            .child(div().flex_none().child(mark))
                            .child(div().flex_1().min_w_0().child(tail(&v.title, 3, 42).0)),
                    )
                    .when(!v.heard.is_empty(), |d| {
                        d.child(
                            div()
                                .text_size(px(13.0))
                                .line_height(px(18.0))
                                .text_color(rgb(0x94a3b8))
                                .child(tail(&v.heard, 2, 50).0),
                        )
                    })
                    .when(!v.answer.is_empty(), |d| {
                        d.child(
                            div()
                                .text_size(px(15.0))
                                .line_height(px(22.0))
                                .text_color(rgb(0xf8fafc))
                                .child(tail(&v.answer, MAX_LINES, 46).0),
                        )
                    }),
            )
    }
}

/// GPUI only knows the X11 screen, which spans every monitor.
fn primary_monitor(screen: Bounds<Pixels>) -> Result<Bounds<Pixels>> {
    use x11rb::connection::Connection;
    use x11rb::protocol::randr::ConnectionExt;
    let (x, n) = x11rb::connect(None)?;
    let root = &x.setup().roots[n];
    let scale = f32::from(root.width_in_pixels) / f32::from(screen.size.width);
    let monitors = x.randr_get_monitors(root.root, true)?.reply()?.monitors;
    let m = monitors
        .iter()
        .find(|m| m.primary)
        .or(monitors.first())
        .context("no monitor")?;
    let logical = |v: f32| px(v / scale);
    Ok(Bounds {
        origin: point(logical(m.x.into()), logical(m.y.into())),
        size: size(logical(m.width.into()), logical(m.height.into())),
    })
}

fn place(v: &View, cx: &App) -> Bounds<Pixels> {
    let screen = cx.primary_display().map(|d| d.bounds()).unwrap_or_default();
    let area = primary_monitor(screen).unwrap_or(screen);
    let left = match v.corner {
        Corner::TopLeft => px(MARGIN),
        Corner::Top => (area.size.width - px(WIDTH)) / 2.0,
        Corner::TopRight => area.size.width - px(WIDTH + MARGIN),
    };
    Bounds {
        origin: area.origin + point(left, px(TOP)),
        size: size(px(WIDTH), px(height(v))),
    }
}

fn open(v: &View, cx: &mut App) -> Result<(AnyWindowHandle, Entity<Card>)> {
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(place(v, cx))),
        titlebar: None,
        window_background: WindowBackgroundAppearance::Transparent,
        focus: false,
        kind: WindowKind::PopUp,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        ..Default::default()
    };
    let view = v.clone();
    let mut card = None;
    let handle = cx.open_window(options, |_, cx| {
        let e = cx.new(|_| Card { view });
        card = Some(e.clone());
        e
    })?;
    Ok((handle.into(), card.unwrap()))
}

/// Draws the views read from stdin; a click asks the daemon to stop, on stdout.
pub fn run() {
    let (tx, mut views) = futures_channel::mpsc::unbounded();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            if let Ok(v) = serde_json::from_str::<View>(&line)
                && tx.unbounded_send(v).is_err()
            {
                break;
            }
        }
        std::process::exit(0);
    });
    Application::new().run(move |cx: &mut App| {
        cx.spawn(async move |cx| {
            let mut window: Option<(AnyWindowHandle, Entity<Card>, Corner)> = None;
            while let Some(v) = views.next().await {
                if !v.shown {
                    continue;
                }
                // Closed only once the next one is open: without a window GPUI quits.
                let old = window.take_if(|w| w.2 != v.corner);
                match &window {
                    Some((w, card, _)) => {
                        let _ = w.update(cx, |_, w, cx| {
                            let wanted = size(px(WIDTH), px(height(&v)));
                            if w.bounds().size != wanted {
                                w.resize(wanted);
                            }
                            card.update(cx, |c, cx| {
                                c.view = v;
                                cx.notify();
                            });
                        });
                    }
                    None => match cx.update(|cx| open(&v, cx)) {
                        Ok(Ok((w, card))) => window = Some((w, card, v.corner)),
                        Ok(Err(e)) => eprintln!("overlay: {e:#}"),
                        Err(_) => break,
                    },
                }
                if let Some((w, ..)) = old {
                    let _ = w.update(cx, |_, w, _| w.remove_window());
                }
            }
        })
        .detach();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_text_keeps_its_end() {
        assert_eq!(tail("court", 2, 10), ("court".into(), 1));
        let long = "mot ".repeat(100) + "fin";
        let (s, n) = tail(&long, 3, 20);
        assert!(s.starts_with("… mot") && s.ends_with("fin"));
        assert!(n <= 4);
    }
}
