use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow};
use pipewire as pw;
use pw::spa;
use pw::spa::pod::Pod;

use crate::voice::speech::MIC_RATE;

const TICK: Duration = Duration::from_millis(15);

fn mono_f32(rate: u32) -> Result<Vec<u8>> {
    let mut info = spa::param::audio::AudioInfoRaw::new();
    info.set_format(spa::param::audio::AudioFormat::F32LE);
    info.set_rate(rate);
    info.set_channels(1);
    let mut position = [0; spa::param::audio::MAX_CHANNELS];
    position[0] = spa::sys::SPA_AUDIO_CHANNEL_MONO;
    info.set_position(position);
    Ok(spa::pod::serialize::PodSerializer::serialize(
        std::io::Cursor::new(Vec::new()),
        &spa::pod::Value::Object(spa::pod::Object {
            type_: spa::utils::SpaTypes::ObjectParamFormat.as_raw(),
            id: spa::param::ParamType::EnumFormat.as_raw(),
            properties: info.into(),
        }),
    )
    .map_err(|e| anyhow!("pod: {e:?}"))?
    .0
    .into_inner())
}

/// Runs a PipeWire stream on this thread until `done` says so.
fn stream(
    name: &str,
    direction: spa::utils::Direction,
    rate: u32,
    process: impl Fn(&pw::stream::Stream) + 'static,
    done: impl Fn() -> bool + 'static,
) -> Result<()> {
    pw::init();
    let mainloop = pw::main_loop::MainLoopRc::new(None)?;
    let context = pw::context::ContextRc::new(&mainloop, None)?;
    let core = context.connect_rc(None)?;
    let (category, target) = if direction == spa::utils::Direction::Input {
        ("Capture", "GOLEM_VOICE_MIC")
    } else {
        ("Playback", "GOLEM_VOICE_SPEAKERS")
    };
    let mut properties = pw::properties::properties! {
        *pw::keys::MEDIA_TYPE => "Audio",
        *pw::keys::MEDIA_CATEGORY => category,
        *pw::keys::MEDIA_ROLE => "Communication",
        *pw::keys::NODE_LATENCY => format!("{}/{rate}", rate / 50),
    };
    if let Ok(node) = std::env::var(target) {
        properties.insert(*pw::keys::TARGET_OBJECT, node);
    }
    let stream = pw::stream::StreamBox::new(&core, name, properties)?;
    let _listener = stream
        .add_local_listener_with_user_data(())
        .process(move |s, _| process(s))
        .register()?;
    let format = mono_f32(rate)?;
    let mut params = [Pod::from_bytes(&format).ok_or_else(|| anyhow!("pod"))?];
    stream.connect(
        direction,
        None,
        pw::stream::StreamFlags::AUTOCONNECT | pw::stream::StreamFlags::MAP_BUFFERS,
        &mut params,
    )?;
    let quit = mainloop.clone();
    let timer = mainloop.loop_().add_timer(move |_| {
        if done() {
            quit.quit();
        }
    });
    timer
        .update_timer(Some(TICK), Some(TICK))
        .into_result()
        .map_err(|e| anyhow!("timer: {e}"))?;
    mainloop.run();
    Ok(())
}

pub struct Recorder {
    samples: Arc<Mutex<Vec<f32>>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<Result<()>>>,
    pub since: Instant,
}

impl Recorder {
    pub fn start() -> Self {
        let samples = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let (out, flag) = (samples.clone(), stop.clone());
        let thread = std::thread::spawn(move || {
            stream(
                "golem-voice-mic",
                spa::utils::Direction::Input,
                MIC_RATE,
                move |s| {
                    let Some(mut buffer) = s.dequeue_buffer() else {
                        return;
                    };
                    let Some(d) = buffer.datas_mut().first_mut() else {
                        return;
                    };
                    let (offset, size) = (d.chunk().offset() as usize, d.chunk().size() as usize);
                    if let Some(bytes) = d.data().and_then(|b| b.get(offset..offset + size)) {
                        out.lock().unwrap().extend(
                            bytes
                                .as_chunks::<4>()
                                .0
                                .iter()
                                .map(|b| f32::from_le_bytes(*b)),
                        );
                    }
                },
                move || flag.load(Ordering::Relaxed),
            )
        });
        Recorder {
            samples,
            stop,
            thread: Some(thread),
            since: Instant::now(),
        }
    }

    /// Loudness of the last tenth of a second, from 0 to 1.
    pub fn level(&self) -> f32 {
        let s = self.samples.lock().unwrap();
        level(&s[s.len().saturating_sub(MIC_RATE as usize / 10)..])
    }

    pub async fn finish(mut self) -> Result<Vec<f32>> {
        // People let go of the key on their last syllable.
        tokio::time::sleep(Duration::from_millis(150)).await;
        self.stop.store(true, Ordering::Relaxed);
        self.thread
            .take()
            .unwrap()
            .join()
            .map_err(|_| anyhow!("the microphone thread crashed"))??;
        Ok(std::mem::take(&mut *self.samples.lock().unwrap()))
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// On a decibel scale, as the ear hears it: -55 dB is silence, -15 dB a raised voice.
pub fn level(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let rms = (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt();
    ((20.0 * rms.max(1e-6).log10() + 55.0) / 40.0).clamp(0.0, 1.0)
}

#[derive(Default)]
struct Shared {
    queue: Mutex<VecDeque<f32>>,
    closed: AtomicBool,
    stop: AtomicBool,
}

pub struct Player(Arc<Shared>);

impl Player {
    /// `finished` runs once everything has been heard, or right after a stop.
    pub fn start(rate: u32, finished: impl FnOnce(Result<()>) + Send + 'static) -> Self {
        let shared = Arc::new(Shared::default());
        let (fill, watch) = (shared.clone(), shared.clone());
        std::thread::spawn(move || {
            let drained = std::cell::Cell::new(None::<Instant>);
            finished(stream(
                "golem-voice",
                spa::utils::Direction::Output,
                rate,
                move |s| {
                    let Some(mut buffer) = s.dequeue_buffer() else {
                        return;
                    };
                    let want = buffer.requested() as usize;
                    let Some(d) = buffer.datas_mut().first_mut() else {
                        return;
                    };
                    let mut n = 0;
                    if let Some(bytes) = d.data() {
                        n = bytes.len() / 4;
                        if want > 0 {
                            n = n.min(want);
                        }
                        let mut queue = fill.queue.lock().unwrap();
                        for out in bytes.as_chunks_mut::<4>().0[..n].iter_mut() {
                            *out = queue.pop_front().unwrap_or(0.0).to_le_bytes();
                        }
                    }
                    let chunk = d.chunk_mut();
                    *chunk.offset_mut() = 0;
                    *chunk.stride_mut() = 4;
                    *chunk.size_mut() = (n * 4) as u32;
                },
                move || {
                    if watch.stop.load(Ordering::Relaxed) {
                        return true;
                    }
                    let empty = watch.closed.load(Ordering::Relaxed)
                        && watch.queue.lock().unwrap().is_empty();
                    if !empty {
                        drained.set(None);
                        return false;
                    }
                    // The last buffers are still on their way to the speakers.
                    let since = drained.get().unwrap_or_else(Instant::now);
                    drained.set(Some(since));
                    since.elapsed() > Duration::from_millis(200)
                },
            ));
        });
        Player(shared)
    }

    pub fn push(&self, samples: &[f32]) {
        self.0.queue.lock().unwrap().extend(samples);
    }

    pub fn close(&self) {
        self.0.closed.store(true, Ordering::Relaxed);
    }

    pub fn stop(&self) {
        self.0.stop.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn level_follows_loudness() {
        assert_eq!(level(&[]), 0.0);
        assert_eq!(level(&[0.0; 100]), 0.0);
        assert!(level(&[0.05; 100]) > level(&[0.01; 100]));
        assert_eq!(level(&[1.0; 100]), 1.0);
    }
}
