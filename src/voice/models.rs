use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use tokio::process::Command;

use crate::voice::config::data_home;

pub struct Model {
    pub name: &'static str,
    url: &'static str,
    sha256: &'static str,
    megabytes: u64,
}

pub const EARS: Model = Model {
    name: "sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8",
    url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8.tar.bz2",
    sha256: "a2bc508667e1016024d4a335627c1f3d866a0b9e70a2279fed299b18e756e3d1",
    megabytes: 488,
};

pub const MOUTH: Model = Model {
    name: "sherpa-onnx-supertonic-3-tts-int8-2026-05-11",
    url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/tts-models/sherpa-onnx-supertonic-3-tts-int8-2026-05-11.tar.bz2",
    sha256: "82fa96f91c4ef8abaae3a14a3f4153facf88bed821d1f7331cec2700f432c427",
    megabytes: 128,
};

fn root() -> PathBuf {
    data_home().join("golem/models")
}

impl Model {
    pub fn dir(&self) -> PathBuf {
        root().join(self.name)
    }

    pub fn present(&self) -> bool {
        self.dir().is_dir()
    }

    pub async fn fetch(&self, progress: impl Fn(u64)) -> Result<()> {
        let tmp = root().join("download");
        std::fs::create_dir_all(&tmp)?;
        let archive = tmp.join(format!("{}.tar.bz2", self.name));
        let mut curl = Command::new("curl")
            .args(["-fsSL", "--retry", "3", "-C", "-", "-o"])
            .arg(&archive)
            .arg(self.url)
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .context("curl")?;
        let status = loop {
            tokio::select! {
                s = curl.wait() => break s?,
                _ = tokio::time::sleep(Duration::from_millis(500)) => {
                    let done = std::fs::metadata(&archive).map_or(0, |m| m.len() / 1_000_000);
                    progress((done * 100 / self.megabytes).min(99));
                }
            }
        };
        if !status.success() {
            bail!("could not download {}", self.name);
        }
        let sum = Command::new("sha256sum").arg(&archive).output().await?;
        if !String::from_utf8_lossy(&sum.stdout).starts_with(self.sha256) {
            std::fs::remove_file(&archive)?;
            bail!("{} was corrupted, try again", self.name);
        }
        let status = Command::new("tar")
            .arg("xjf")
            .arg(&archive)
            .arg("-C")
            .arg(&tmp)
            .status()
            .await
            .context("tar")?;
        if !status.success() {
            bail!("could not unpack {}", self.name);
        }
        std::fs::rename(tmp.join(self.name), self.dir())?;
        std::fs::remove_file(&archive)?;
        Ok(())
    }
}
