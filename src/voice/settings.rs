use std::time::Duration;

use gpui::{
    App, AppContext, Application, Bounds, Context, Global, IntoElement, Render, SharedString,
    StyleRefinement, Window, WindowBounds, WindowDecorations, WindowOptions, div, prelude::*, px,
    relative, size,
};
use gpui_component::button::Button;
use gpui_component::setting::{
    NumberFieldOptions, SettingField, SettingGroup, SettingItem, SettingPage, Settings,
};
use gpui_component::{ActiveTheme, Root, Sizable, StyledExt, Theme, TitleBar};
use rust_i18n::t;
use serde_json::Value;

use crate::host::APP_ID;
use crate::voice::config::{Access, Config, Corner, Mode};
use crate::voice::{daemon, i18n, install};

/// Languages of the voice model worth listing, by their own names.
const VOICES: &[(&str, &str)] = &[
    ("de", "Deutsch"),
    ("en", "English"),
    ("es", "Español"),
    ("fr", "Français"),
    ("it", "Italiano"),
    ("nl", "Nederlands"),
    ("pl", "Polski"),
    ("pt", "Português"),
];
const VOICE_COUNT: i32 = 10;

struct Store {
    config: Config,
    /// The daemon's last answer, or None when it is off.
    status: Option<Value>,
    wanted: Option<bool>,
    problem: String,
}

impl Global for Store {}

fn config(cx: &App) -> &Config {
    &cx.global::<Store>().config
}

fn change(cx: &mut App, f: impl FnOnce(&mut Config)) {
    let store = cx.global_mut::<Store>();
    f(&mut store.config);
    store.problem = match store.config.save() {
        Ok(()) => String::new(),
        Err(e) => format!("{e:#}"),
    };
    i18n::apply(&store.config.ui_language);
    send(cx, "reload".into());
    cx.refresh_windows();
}

fn send(cx: &mut App, line: String) {
    cx.background_executor()
        .spawn(async move {
            let _ = daemon::request(&line);
        })
        .detach();
}

/// Reads and writes an enum setting through its name in the config file.
fn choice<T: serde::Serialize + serde::de::DeserializeOwned + 'static>(
    options: Vec<(T, String)>,
    get: fn(&Config) -> &T,
    set: fn(&mut Config, T),
) -> SettingField<SharedString> {
    let name = |v: &T| -> SharedString {
        let v = serde_json::to_value(v).unwrap_or_default();
        v.as_str().unwrap_or_default().to_string().into()
    };
    let options = options
        .into_iter()
        .map(|(v, label)| (name(&v), label.into()))
        .collect();
    SettingField::dropdown(
        options,
        move |cx| name(get(config(cx))),
        move |v, cx| {
            if let Ok(v) = serde_json::from_value(Value::String(v.to_string())) {
                change(cx, |c| set(c, v));
            }
        },
    )
}

fn strings(options: Vec<(String, String)>) -> Vec<(SharedString, SharedString)> {
    options
        .into_iter()
        .map(|(a, b)| (a.into(), b.into()))
        .collect()
}

fn status_text(cx: &App) -> String {
    let store = cx.global::<Store>();
    if !store.problem.is_empty() {
        return store.problem.clone();
    }
    match &store.status {
        Some(s) => s["title"].as_str().unwrap_or_default().to_string(),
        None => t!("state.off").into_owned(),
    }
}

fn shortcut_text(cx: &App) -> String {
    let set = cx.global::<Store>().status.as_ref();
    match set.and_then(|s| s["shortcut"].as_str()) {
        Some(s) if !s.is_empty() => s.to_string(),
        _ => t!("settings.shortcut_none").into_owned(),
    }
}

fn set_enabled(on: bool, cx: &mut App) {
    cx.global_mut::<Store>().wanted = Some(on);
    let overlay = config(cx).overlay;
    let work = cx.background_executor().spawn(async move {
        if on {
            install::enable(overlay)
        } else {
            install::disable()
        }
    });
    cx.spawn(async move |cx| {
        let result = work.await;
        let _ = cx.update(|cx| {
            let store = cx.global_mut::<Store>();
            store.wanted = None;
            store.problem = result.err().map(|e| format!("{e:#}")).unwrap_or_default();
            if !on {
                store.status = None;
            }
            cx.refresh_windows();
        });
    })
    .detach();
}

fn general() -> SettingPage {
    SettingPage::new(t!("settings.general").into_owned())
        .default_open(true)
        .group(
            SettingGroup::new()
                .title(t!("settings.activation").into_owned())
                .item(
                    SettingItem::new(
                        t!("settings.enabled").into_owned(),
                        SettingField::switch(
                            |cx| {
                                let s = cx.global::<Store>();
                                s.wanted.unwrap_or(s.status.is_some())
                            },
                            set_enabled,
                        ),
                    )
                    .description(t!("settings.enabled_help").into_owned()),
                )
                .item(SettingItem::new(
                    t!("settings.status").into_owned(),
                    SettingField::render(|_, _, cx| {
                        div()
                            .max_w(px(320.0))
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(status_text(cx))
                    }),
                ))
                .item(
                    SettingItem::new(
                        t!("settings.mode").into_owned(),
                        choice(
                            vec![
                                (Mode::Hold, t!("settings.mode_hold").into_owned()),
                                (Mode::Toggle, t!("settings.mode_toggle").into_owned()),
                            ],
                            |c| &c.mode,
                            |c, v| c.mode = v,
                        ),
                    )
                    .description(t!("settings.mode_help").into_owned()),
                )
                .item(SettingItem::new(
                    t!("settings.shortcut").into_owned(),
                    SettingField::render(|_, _, cx| {
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(div().text_sm().child(shortcut_text(cx)))
                            .child(
                                Button::new("shortcut")
                                    .small()
                                    .label(t!("settings.shortcut_change").into_owned())
                                    .on_click(|_, _, cx| send(cx, "shortcut".into())),
                            )
                    }),
                )),
        )
        .group(
            SettingGroup::new()
                .title(t!("settings.interface").into_owned())
                .item(SettingItem::new(
                    t!("settings.ui_language").into_owned(),
                    SettingField::dropdown(
                        strings(
                            std::iter::once((
                                "auto".to_string(),
                                t!("settings.ui_language_auto").into_owned(),
                            ))
                            .chain(i18n::available().into_iter().map(|l| {
                                let name = t!("language_name", locale = &l).into_owned();
                                (l, name)
                            }))
                            .collect(),
                        ),
                        |cx| config(cx).ui_language.clone().into(),
                        |v, cx| change(cx, |c| c.ui_language = v.to_string()),
                    ),
                )),
        )
}

fn answers() -> SettingPage {
    SettingPage::new(t!("settings.answers").into_owned())
        .group(
            SettingGroup::new()
                .title(t!("settings.spoken").into_owned())
                .item(SettingItem::new(
                    t!("settings.speak").into_owned(),
                    SettingField::switch(
                        |cx| config(cx).speak,
                        |v, cx| change(cx, |c| c.speak = v),
                    ),
                ))
                .item(
                    SettingItem::new(
                        t!("settings.language").into_owned(),
                        SettingField::dropdown(
                            VOICES
                                .iter()
                                .map(|(a, b)| ((*a).into(), (*b).into()))
                                .collect(),
                            |cx| config(cx).language.clone().into(),
                            |v, cx| change(cx, |c| c.language = v.to_string()),
                        ),
                    )
                    .description(t!("settings.language_help").into_owned()),
                )
                .item(SettingItem::new(
                    t!("settings.voice").into_owned(),
                    SettingField::dropdown(
                        (0..VOICE_COUNT)
                            .map(|n| {
                                let label = t!("settings.voice_n", n = n + 1).into_owned();
                                (n.to_string().into(), label.into())
                            })
                            .collect(),
                        |cx| config(cx).voice.to_string().into(),
                        |v, cx| change(cx, |c| c.voice = v.parse().unwrap_or(0)),
                    ),
                ))
                .item(SettingItem::new(
                    t!("settings.speed").into_owned(),
                    SettingField::number_input(
                        NumberFieldOptions {
                            min: 0.7,
                            max: 1.8,
                            step: 0.05,
                        },
                        |cx| config(cx).speed,
                        |v, cx| change(cx, |c| c.speed = (v * 100.0).round() / 100.0),
                    ),
                ))
                .item(SettingItem::new(
                    t!("settings.listen").into_owned(),
                    SettingField::render(|_, _, _| {
                        Button::new("listen")
                            .small()
                            .label(t!("settings.listen").into_owned())
                            .on_click(|_, _, cx| {
                                let lang = config(cx).language.clone();
                                let s = t!("settings.sample", locale = &lang).into_owned();
                                send(cx, format!("say {s}"));
                            })
                    }),
                )),
        )
        .group(
            SettingGroup::new()
                .title(t!("settings.screen").into_owned())
                .item(
                    SettingItem::new(
                        t!("settings.overlay").into_owned(),
                        SettingField::switch(
                            |cx| config(cx).overlay,
                            |v, cx| change(cx, |c| c.overlay = v),
                        ),
                    )
                    .description(t!("settings.overlay_help").into_owned()),
                )
                .item(SettingItem::new(
                    t!("settings.corner").into_owned(),
                    choice(
                        vec![
                            (Corner::TopLeft, t!("settings.corner_top_left").into_owned()),
                            (Corner::Top, t!("settings.corner_top").into_owned()),
                            (
                                Corner::TopRight,
                                t!("settings.corner_top_right").into_owned(),
                            ),
                        ],
                        |c| &c.corner,
                        |c, v| c.corner = v,
                    ),
                ))
                .item(SettingItem::new(
                    t!("settings.linger").into_owned(),
                    SettingField::number_input(
                        NumberFieldOptions {
                            min: 1.0,
                            max: 120.0,
                            step: 1.0,
                        },
                        |cx| config(cx).linger,
                        |v, cx| change(cx, |c| c.linger = v),
                    ),
                )),
        )
}

fn agent() -> SettingPage {
    SettingPage::new(t!("settings.agent").into_owned()).group(
        SettingGroup::new()
            .title(t!("settings.claude").into_owned())
            .item(
                SettingItem::new(
                    t!("settings.model").into_owned(),
                    SettingField::dropdown(
                        vec![
                            ("haiku".into(), "Haiku".into()),
                            ("sonnet".into(), "Sonnet".into()),
                            ("opus".into(), "Opus".into()),
                            ("".into(), t!("settings.model_default").into_owned().into()),
                        ],
                        |cx| config(cx).model.clone().into(),
                        |v, cx| change(cx, |c| c.model = v.to_string()),
                    ),
                )
                .description(t!("settings.model_help").into_owned()),
            )
            .item(
                SettingItem::new(
                    t!("settings.access").into_owned(),
                    choice(
                        vec![
                            (Access::Chat, t!("settings.access_chat").into_owned()),
                            (Access::Golem, t!("settings.access_golem").into_owned()),
                            (Access::Full, t!("settings.access_full").into_owned()),
                        ],
                        |c| &c.access,
                        |c, v| c.access = v,
                    ),
                )
                .description(t!("settings.access_help").into_owned()),
            )
            .item(
                SettingItem::new(
                    t!("settings.directory").into_owned(),
                    SettingField::input(
                        |cx| config(cx).directory.clone().into(),
                        |v, cx| change(cx, |c| c.directory = v.to_string()),
                    ),
                )
                .description(t!("settings.directory_help").into_owned()),
            ),
    )
}

struct Panel;

impl Render for Panel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .v_flex()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(
                TitleBar::new().child(
                    div()
                        .text_sm()
                        .font_medium()
                        .child(t!("settings.title").into_owned()),
                ),
            )
            .child(
                div().flex_1().min_h_0().overflow_hidden().child(
                    Settings::new("settings")
                        .sidebar_width(px(200.0))
                        // The search field cannot be turned off, is of no use for three pages,
                        // and is only translated into Italian and Chinese.
                        .sidebar_style(&StyleRefinement::default().mt(px(-52.0)).h(relative(1.2)))
                        .pages([general(), answers(), agent()]),
                ),
            )
    }
}

pub fn run(config: Config) {
    i18n::apply(&config.ui_language);
    Application::new()
        .with_assets(gpui_component_assets::Assets)
        .run(move |cx: &mut App| {
            gpui_component::init(cx);
            i18n::apply(&config.ui_language);
            cx.set_global(Store {
                config,
                status: None,
                wanted: None,
                problem: String::new(),
            });
            cx.on_window_closed(|cx| cx.quit()).detach();
            cx.spawn(async move |cx| {
                loop {
                    let status = cx
                        .background_executor()
                        .spawn(async { daemon::request("status").ok() })
                        .await;
                    let alive = cx.update(|cx| {
                        let store = cx.global_mut::<Store>();
                        if store.status != status {
                            store.status = status;
                            cx.refresh_windows();
                        }
                    });
                    if alive.is_err() {
                        break;
                    }
                    cx.background_executor()
                        .timer(Duration::from_millis(700))
                        .await;
                }
            })
            .detach();
            let bounds = Bounds::centered(None, size(px(860.0), px(620.0)), cx);
            let opened = cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    titlebar: Some(TitleBar::title_bar_options()),
                    window_decorations: Some(WindowDecorations::Client),
                    app_id: Some(APP_ID.into()),
                    window_min_size: Some(size(px(640.0), px(420.0))),
                    ..Default::default()
                },
                |window, cx| {
                    window.set_window_title(&t!("settings.title"));
                    Theme::sync_system_appearance(Some(window), cx);
                    // The portal gives the system theme only after the window opens.
                    window
                        .observe_window_appearance(|window, cx| {
                            Theme::sync_system_appearance(Some(window), cx);
                        })
                        .detach();
                    let panel = cx.new(|_| Panel);
                    cx.new(|cx| Root::new(panel, window, cx))
                },
            );
            if let Err(e) = opened {
                eprintln!("{e:#}");
                cx.quit();
            }
            cx.activate(true);
        });
}
