use std::os::fd::OwnedFd;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use anyhow::{Result, anyhow};
use pipewire as pw;
use pw::spa;
use pw::spa::param::video::VideoFormat;
use pw::spa::pod::Pod;

pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub stride: usize,
    pub format: VideoFormat,
    pub data: Vec<u8>,
    pub seq: u64,
    pub at: Instant,
}

#[derive(Clone, Default)]
pub struct Latest(Arc<Mutex<Option<Frame>>>);

impl Latest {
    pub fn with<R>(&self, f: impl FnOnce(Option<&Frame>) -> R) -> R {
        f(self.0.lock().unwrap().as_ref())
    }
}

struct State {
    info: spa::param::video::VideoInfoRaw,
    latest: Latest,
    seq: u64,
}

/// `remote` is the connection a portal gives, which only sees the shared screens.
pub fn spawn(node_id: u32, remote: Option<OwnedFd>, max_fps: u32) -> Latest {
    let latest = Latest::default();
    let out = latest.clone();
    std::thread::Builder::new()
        .name("capture".into())
        .spawn(move || {
            if let Err(e) = run(node_id, remote, max_fps, latest) {
                eprintln!("capture: {e:#}");
            }
        })
        .unwrap();
    out
}

fn run(node_id: u32, remote: Option<OwnedFd>, max_fps: u32, latest: Latest) -> Result<()> {
    pw::init();
    let mainloop = pw::main_loop::MainLoopRc::new(None)?;
    let context = pw::context::ContextRc::new(&mainloop, None)?;
    let core = match remote {
        Some(fd) => context.connect_fd_rc(fd, None)?,
        None => context.connect_rc(None)?,
    };

    let stream = pw::stream::StreamBox::new(
        &core,
        "golem-capture",
        pw::properties::properties! {
            *pw::keys::MEDIA_TYPE => "Video",
            *pw::keys::MEDIA_CATEGORY => "Capture",
            *pw::keys::MEDIA_ROLE => "Screen",
        },
    )?;

    let state = State {
        info: Default::default(),
        latest,
        seq: 0,
    };
    let _listener = stream
        .add_local_listener_with_user_data(state)
        .param_changed(|_, st, id, param| {
            let Some(param) = param else { return };
            if id != spa::param::ParamType::Format.as_raw() {
                return;
            }
            if st.info.parse(param).is_ok() {
                let s = st.info.size();
                eprintln!("capture: {}x{} {:?}", s.width, s.height, st.info.format());
            }
        })
        .process(|stream, st| {
            let Some(mut buffer) = stream.dequeue_buffer() else {
                return;
            };
            let datas = buffer.datas_mut();
            let Some(d) = datas.first_mut() else { return };
            let chunk = d.chunk();
            let (offset, size, stride) = (
                chunk.offset() as usize,
                chunk.size() as usize,
                chunk.stride(),
            );
            if size == 0 {
                return;
            }
            let Some(bytes) = d.data() else { return };
            let Some(bytes) = bytes.get(offset..offset + size) else {
                return;
            };
            let s = st.info.size();
            st.seq += 1;
            let mut slot = st.latest.0.lock().unwrap();
            let reuse = slot.take().map(|f| f.data).unwrap_or_default();
            let mut data = reuse;
            data.clear();
            data.extend_from_slice(bytes);
            *slot = Some(Frame {
                width: s.width,
                height: s.height,
                stride: stride.unsigned_abs() as usize,
                format: st.info.format(),
                data,
                seq: st.seq,
                at: Instant::now(),
            });
        })
        .register()?;

    let obj = spa::pod::object!(
        spa::utils::SpaTypes::ObjectParamFormat,
        spa::param::ParamType::EnumFormat,
        spa::pod::property!(
            spa::param::format::FormatProperties::MediaType,
            Id,
            spa::param::format::MediaType::Video
        ),
        spa::pod::property!(
            spa::param::format::FormatProperties::MediaSubtype,
            Id,
            spa::param::format::MediaSubtype::Raw
        ),
        spa::pod::property!(
            spa::param::format::FormatProperties::VideoFormat,
            Choice,
            Enum,
            Id,
            VideoFormat::BGRx,
            VideoFormat::BGRx,
            VideoFormat::BGRA,
            VideoFormat::RGBx,
            VideoFormat::RGBA
        ),
        spa::pod::property!(
            spa::param::format::FormatProperties::VideoSize,
            Choice,
            Range,
            Rectangle,
            spa::utils::Rectangle {
                width: 1920,
                height: 1080
            },
            spa::utils::Rectangle {
                width: 1,
                height: 1
            },
            spa::utils::Rectangle {
                width: 8192,
                height: 8192
            }
        ),
        spa::pod::property!(
            spa::param::format::FormatProperties::VideoFramerate,
            Choice,
            Range,
            Fraction,
            spa::utils::Fraction {
                num: max_fps,
                denom: 1
            },
            spa::utils::Fraction { num: 0, denom: 1 },
            spa::utils::Fraction {
                num: max_fps,
                denom: 1
            }
        ),
    );
    let values = spa::pod::serialize::PodSerializer::serialize(
        std::io::Cursor::new(Vec::new()),
        &spa::pod::Value::Object(obj),
    )
    .map_err(|e| anyhow!("pod: {e:?}"))?
    .0
    .into_inner();
    let mut params = [Pod::from_bytes(&values).ok_or_else(|| anyhow!("pod"))?];

    stream.connect(
        spa::utils::Direction::Input,
        Some(node_id),
        pw::stream::StreamFlags::AUTOCONNECT | pw::stream::StreamFlags::MAP_BUFFERS,
        &mut params,
    )?;
    mainloop.run();
    Ok(())
}

/// `region` is x, y, width, height in frame pixels.
pub fn to_png(f: &Frame, region: Option<[u32; 4]>) -> Result<Vec<u8>> {
    let [x0, y0, w, h] = region.unwrap_or([0, 0, f.width, f.height]);
    let x0 = x0.min(f.width.saturating_sub(1));
    let y0 = y0.min(f.height.saturating_sub(1));
    let (w, h) = (w.min(f.width - x0).max(1), h.min(f.height - y0).max(1));
    let (x0, y0, w, h) = (x0 as usize, y0 as usize, w as usize, h as usize);
    let bgr = matches!(f.format, VideoFormat::BGRx | VideoFormat::BGRA);
    let mut rgb = Vec::with_capacity(w * h * 3);
    for y in y0..y0 + h {
        let row = &f.data[y * f.stride + x0 * 4..y * f.stride + (x0 + w) * 4];
        for px in row.as_chunks::<4>().0 {
            if bgr {
                rgb.extend_from_slice(&[px[2], px[1], px[0]]);
            } else {
                rgb.extend_from_slice(&px[..3]);
            }
        }
    }
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, w as u32, h as u32);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_compression(png::Compression::Fast);
        enc.write_header()?.write_image_data(&rgb)?;
    }
    Ok(out)
}
