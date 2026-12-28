use std::sync::Arc;

use anyhow::Result;

use crate::live::Portal;
use crate::mutter::Mutter;

/// Where the pointer and keyboard events of one screen go.
pub enum Remote {
    Mutter(Mutter),
    Portal(Arc<Portal>, u32),
}

impl Remote {
    pub async fn motion(&self, x: f64, y: f64) -> Result<()> {
        match self {
            Remote::Mutter(m) => m.motion(x, y).await,
            Remote::Portal(p, stream) => p.motion(*stream, x, y).await,
        }
    }

    pub async fn button(&self, button: i32, pressed: bool) -> Result<()> {
        match self {
            Remote::Mutter(m) => m.button(button, pressed).await,
            Remote::Portal(p, _) => p.button(button, pressed).await,
        }
    }

    pub async fn axis_discrete(&self, horizontal: bool, steps: i32) -> Result<()> {
        match self {
            Remote::Mutter(m) => m.axis_discrete(horizontal, steps).await,
            Remote::Portal(p, _) => p.axis_discrete(horizontal, steps).await,
        }
    }

    pub async fn keysym(&self, sym: u32, pressed: bool) -> Result<()> {
        match self {
            Remote::Mutter(m) => m.keysym(sym, pressed).await,
            Remote::Portal(p, _) => p.keysym(sym, pressed).await,
        }
    }
}
