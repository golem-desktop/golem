use serde::{Deserialize, Serialize};

use crate::voice::config::Corner;

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum State {
    #[default]
    Loading,
    Ready,
    Listening,
    Transcribing,
    Thinking,
    Working,
    Speaking,
    Error,
}

impl State {
    pub fn label(self) -> String {
        use rust_i18n::t;
        match self {
            State::Loading => t!("state.loading"),
            State::Ready => t!("state.ready"),
            State::Listening => t!("state.listening"),
            State::Transcribing => t!("state.transcribing"),
            State::Thinking => t!("state.thinking"),
            State::Working => t!("state.working"),
            State::Speaking => t!("state.speaking"),
            State::Error => t!("state.error"),
        }
        .into_owned()
    }
}

/// What the overlay draws, sent as one JSON line per change.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct View {
    pub shown: bool,
    pub state: State,
    pub title: String,
    pub heard: String,
    pub answer: String,
    pub level: f32,
    pub corner: Corner,
}
