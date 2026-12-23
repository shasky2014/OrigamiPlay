//! 帧序列导出（M5）：固定相机 / 固定帧率采样折叠过程，编码 gif 或 mp4（06 TC-E-01~03）。
//!
//! 依赖规则（04 §5.2）：只依赖 `origami-core` + `wgpu` + 纯 Rust 编码库
//! （`gif` / `rusty_h264-encoder` / `mp4e`），不触碰窗口系统 / `origami-app`，
//! 不需要系统安装 ffmpeg。
//!
//! 画面与舞台一致：复用 [`Stage`] 的管线与清屏色，只画 3D 舞台（不含 egui overlay），
//! 相机沿用调用方当前视角且导出全程不变，纵横比由 [`ExportConfig`] 固定。

use std::collections::HashMap;
use std::path::Path;

use origami_core::types::{CreasePattern, SolveParams};

use crate::stage::Stage;

/// 导出分辨率预设（均为 16:9 偶数尺寸，满足 H.264 编码要求）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportResolution {
    /// 640×360（低清，文件最小）。
    P360,
    /// 1280×720（默认，高清）。
    P720,
    /// 1920×1080（全高清，编码较慢）。
    P1080,
    /// 2560×1440（2K，编码最慢、文件最大）。
    P1440,
}

impl Default for ExportResolution {
    fn default() -> Self {
        Self::P720
    }
}

impl ExportResolution {
    /// 全部预设（供 UI 下拉框遍历）。
    pub const ALL: [Self; 4] = [Self::P360, Self::P720, Self::P1080, Self::P1440];

    /// 宽高（像素）。
    pub fn dimensions(self) -> (u32, u32) {
        match self {
            Self::P360 => (640, 360),
            Self::P720 => (1280, 720),
            Self::P1080 => (1920, 1080),
            Self::P1440 => (2560, 1440),
        }
    }

    /// 显示名（如 "1280×720"）。
    pub fn label(self) -> &'static str {
        match self {
            Self::P360 => "640×360",
            Self::P720 => "1280×720",
            Self::P1080 => "1920×1080",
            Self::P1440 => "2560×1440",
        }
    }

    /// 从持久化配置键解析（"p360"/"p720"/"p1080"/"p1440"）。
    pub fn from_key(key: &str) -> Option<Self> {
        match key {
            "p360" => Some(Self::P360),
            "p720" => Some(Self::P720),
            "p1080" => Some(Self::P1080),
            "p1440" => Some(Self::P1440),
            _ => None,
        }
    }

    /// 持久化配置键。
    pub fn key(self) -> &'static str {
        match self {
            Self::P360 => "p360",
            Self::P720 => "p720",
            Self::P1080 => "p1080",
            Self::P1440 => "p1440",
        }
    }
}

/// 导出画幅与节奏配置。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ExportConfig {
    /// 每秒帧数（gif 与 mp4 共用，保证两者内容一致）。
    pub fps: u32,
    /// 每个折叠步持续的秒数。
    pub seconds_per_step: f32,
    /// 动画首尾各插入的静止画面时长（秒），默认 1.0；
    /// 开头停在 `p=0`、结尾停在 `p=N`，避免开始 / 结束过于仓促。
    pub hold_seconds: f32,
    /// 输出宽度（像素）。
    pub width: u32,
    /// 输出高度（像素）。
    pub height: u32,
    /// 清屏色（RGBA，0..1），与舞台主题一致。
    pub clear_color: [f32; 4],
}

impl Default for ExportConfig {
    fn default() -> Self {
        Self::for_resolution(ExportResolution::default(), [0.96, 0.96, 0.97, 1.0])
    }
}

impl ExportConfig {
    /// 按分辨率预设构造导出配置（帧率与每步时长沿用默认值）。
    pub fn for_resolution(resolution: ExportResolution, clear_color: [f32; 4]) -> Self {
        let (width, height) = resolution.dimensions();
        Self {
            fps: 12,
            seconds_per_step: 1.0,
            hold_seconds: 1.0,
            width,
            height,
            clear_color,
        }
    }

    /// 动画本体帧数：每步 `fps * seconds_per_step` 帧 + 末尾一帧，至少 2 帧
    /// （不含首尾静止帧）。
    pub fn frame_count(&self, total_steps: u32) -> usize {
        let per_step = (self.fps as f32 * self.seconds_per_step).round().max(1.0);
        ((total_steps as f32 * per_step).round() as usize + 1).max(2)
    }

    /// 首尾各插入的静止帧数（`fps * hold_seconds`）。
    pub fn hold_frame_count(&self) -> usize {
        (self.fps as f32 * self.hold_seconds.max(0.0)).round() as usize
    }

    /// 实际总帧数 = 前导静止 + 动画本体 + 尾部静止。
    pub fn total_frame_count(&self, total_steps: u32) -> usize {
        let hold = self.hold_frame_count();
        hold + self.frame_count(total_steps) + hold
    }
}

/// 一帧 RGBA 像素（自左上角逐行，`width * height * 4` 字节）。
#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    pub rgba: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// 导出格式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportFormat {
    Gif,
    Mp4,
}

/// 把折叠过程按固定相机 / 固定帧率采样为 RGBA 帧序列。
///
/// 帧序列为三段：**前导静止帧**（`p=0`，时长 `hold_seconds`）→ 动画本体
/// （`p` 从 0 线性推进到 N，含步内插值）→ **尾部静止帧**（`p=N`，时长 `hold_seconds`），
/// 让动画开始 / 结束更从容。每帧重新求 `state_at` 并上传纸面，
/// 因此配色 / 纸厚等参数均反映调用方传入的当前值。
/// 调用方需保证 `stage` 的设备 / 队列与 `device` / `queue` 一致。
pub fn export_frames(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    stage: &mut Stage,
    pattern: &CreasePattern,
    config: &ExportConfig,
    total_steps: u32,
    base_face: Option<i32>,
    thickness: f32,
    front: [f32; 3],
    back: [f32; 3],
    crease_opacity: &HashMap<i32, f32>,
) -> Result<Vec<Frame>, String> {
    let width = config.width.max(1);
    let height = config.height.max(1);
    let hold = config.hold_frame_count();
    let count = config.frame_count(total_steps);
    let mut frames = Vec::with_capacity(config.total_frame_count(total_steps));

    // 把某个 p 采样成一帧（前导 / 动画 / 尾部三段共用）。
    let mut sample = |p: f32, frames: &mut Vec<Frame>| -> Result<(), String> {
        let state = origami_core::state_at(
            pattern,
            SolveParams {
                p,
                thickness,
                base_face,
            },
        );
        stage.update_paper(
            pattern, &state, base_face, thickness, front, back, crease_opacity,
        );
        frames.push(render_offscreen_frame(
            device, queue, stage, width, height, config.clear_color,
        )?);
        Ok(())
    };

    // 前导静止：停在初始 p=0。
    for _ in 0..hold {
        sample(0.0, &mut frames)?;
    }
    // 动画本体：p 从 0 线性推进到 N。
    for i in 0..count {
        let p = if count > 1 {
            i as f32 / (count - 1) as f32 * total_steps as f32
        } else {
            0.0
        };
        sample(p, &mut frames)?;
    }
    // 尾部静止：停在终态 p=N。
    for _ in 0..hold {
        sample(total_steps as f32, &mut frames)?;
    }
    Ok(frames)
}

/// 离屏渲染一帧并读回 RGBA 像素。
fn render_offscreen_frame(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    stage: &Stage,
    width: u32,
    height: u32,
    clear: [f32; 4],
) -> Result<Frame, String> {
    // 颜色格式必须与舞台管线一致，否则 wgpu 校验失败会直接 panic 退出进程。
    let color_format = stage.color_format();
    let color = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("origami-export-color"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: color_format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let color_view = color.create_view(&wgpu::TextureViewDescriptor::default());
    let depth = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("origami-export-depth"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Depth32Float,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let depth_view = depth.create_view(&wgpu::TextureViewDescriptor::default());

    // copy_texture_to_buffer 要求 bytes_per_row 为 256 倍数。
    let bytes_per_row = ((width * 4 + 255) / 256) * 256;
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("origami-export-readback"),
        size: (bytes_per_row * height) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("origami-export-encoder"),
    });
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("origami-export-pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &color_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color {
                        r: clear[0] as f64,
                        g: clear[1] as f64,
                        b: clear[2] as f64,
                        a: clear[3] as f64,
                    }),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &depth_view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        stage.render_with_aspect(&mut pass, width as f32 / height as f32);
    }
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: &color,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &readback,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(bytes_per_row),
                rows_per_image: Some(height),
            },
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    let submission = queue.submit(Some(encoder.finish()));

    let slice = readback.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |result| {
        let _ = tx.send(result);
    });
    let _ = device.poll(wgpu::PollType::Wait {
        submission_index: Some(submission),
        timeout: None,
    });
    match rx.recv_timeout(std::time::Duration::from_secs(30)) {
        Ok(Ok(())) => {}
        Ok(Err(err)) => return Err(format!("导出帧读回失败: {err:?}")),
        Err(err) => return Err(format!("等待导出帧读回超时: {err}")),
    }

    let mapped = slice
        .get_mapped_range()
        .map_err(|e| format!("获取导出帧缓冲失败: {e:?}"))?;
    let row_bytes = (width * 4) as usize;
    let mut rgba = vec![0u8; row_bytes * height as usize];
    // surface 常见 Bgra8UnormSrgb：读回是 BGRA，gif/mp4 需要 RGBA，逐像素交换 R/B。
    let bgra = matches!(
        color_format,
        wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb
    );
    for y in 0..height as usize {
        let src = y * bytes_per_row as usize;
        let dst = y * row_bytes;
        if bgra {
            for x in 0..width as usize {
                let s = src + x * 4;
                let d = dst + x * 4;
                rgba[d] = mapped[s + 2];
                rgba[d + 1] = mapped[s + 1];
                rgba[d + 2] = mapped[s];
                rgba[d + 3] = mapped[s + 3];
            }
        } else {
            rgba[dst..dst + row_bytes].copy_from_slice(&mapped[src..src + row_bytes]);
        }
    }
    drop(mapped);
    readback.unmap();

    Ok(Frame { rgba, width, height })
}

/// 把帧序列编码为 gif（纯 Rust，无外部依赖）。
pub fn encode_gif(frames: &[Frame], path: &Path, fps: u32) -> Result<(), String> {
    let (width, height) = first_frame_size(frames)?;
    let file = std::fs::File::create(path)
        .map_err(|e| format!("创建 gif 文件失败: {e}"))?;
    let mut encoder = gif::Encoder::new(file, width as u16, height as u16, &[])
        .map_err(|e| format!("gif 编码器初始化失败: {e}"))?;
    encoder
        .set_repeat(gif::Repeat::Infinite)
        .map_err(|e| format!("设置 gif 循环失败: {e}"))?;
    let delay = (100.0 / fps.max(1) as f32).round().max(1.0) as u16;
    for frame in frames {
        let mut rgba = frame.rgba.clone();
        let mut gf = gif::Frame::from_rgba_speed(
            frame.width as u16,
            frame.height as u16,
            &mut rgba,
            10,
        );
        gf.delay = delay;
        encoder
            .write_frame(&gf)
            .map_err(|e| format!("写入 gif 帧失败: {e}"))?;
    }
    Ok(())
}

/// 把帧序列编码为 mp4（**纯 Rust，无 ffmpeg 依赖**）。
///
/// 管线：每帧 RGBA → I420 4:2:0 → `rusty_h264-encoder` 编码为 Annex-B H.264 →
/// `mp4e` 封装为标准 MP4（H.264 High profile / yuv420p，通用播放器可播放）。
/// 不调用任何外部命令，不需要系统安装 ffmpeg。
pub fn encode_mp4(frames: &[Frame], path: &Path, fps: u32) -> Result<(), String> {
    use mp4e::{Codec, Mp4e};
    use rusty_h264_encoder::{Encoder, EncoderConfig, Preset};

    let (width, height) = first_frame_size(frames)?;
    let (w, h) = (width as usize, height as usize);
    if w % 2 != 0 || h % 2 != 0 {
        return Err(format!("mp4 要求宽高为偶数，当前 {width}x{height}"));
    }
    if frames.iter().any(|f| f.width != width || f.height != height) {
        return Err("帧序列尺寸不一致，无法编码 mp4".to_string());
    }

    let mut cfg = EncoderConfig::new(w, h);
    cfg.preset = Preset::Fast;
    cfg.gop_size = fps.max(1);
    cfg.framerate = fps.max(1) as f32;
    cfg.bitrate = 1_500_000;
    let mut encoder = Encoder::new(cfg).map_err(|e| format!("H.264 编码器初始化失败: {e:?}"))?;

    let file = std::fs::File::create(path).map_err(|e| format!("创建 mp4 文件失败: {e}"))?;
    let mut writer = std::io::BufWriter::new(file);
    let mut muxer = Mp4e::new(&mut writer);
    muxer.set_video_track(width, height, Codec::AVC);

    let duration_ms = (1000.0 / fps.max(1) as f64).round().max(1.0) as u32;
    for frame in frames {
        let yuv = rgba_to_i420(&frame.rgba, w, h);
        // H.264 码流按帧封装：每帧 = 编码输出 + flush 排空（无 B 帧时即为完整 access unit）。
        let mut access_unit = encoder.encode(&yuv);
        access_unit.extend_from_slice(&encoder.flush());
        if !access_unit.is_empty() {
            muxer
                .encode_video(&access_unit, duration_ms)
                .map_err(|e| format!("写入 mp4 视频帧失败: {e:?}"))?;
        }
    }
    muxer.flush().map_err(|e| format!("完成 mp4 封装失败: {e:?}"))?;
    Ok(())
}

/// RGBA8888 → I420（YUV 4:2:0）平面转换，H.264 编码器的输入格式。
fn rgba_to_i420(rgba: &[u8], w: usize, h: usize) -> rusty_h264_common::YuvFrame {
    use rusty_h264_common::YuvFrame;
    let mut frame = YuvFrame::black(w, h);
    let cw = w / 2;
    for y in 0..h {
        for x in 0..w {
            let i = (y * w + x) * 4;
            let r = rgba[i] as i32;
            let g = rgba[i + 1] as i32;
            let b = rgba[i + 2] as i32;
            let yv = ((77 * r + 150 * g + 29 * b + 128) >> 8) + 16;
            frame.y[y * w + x] = yv.clamp(0, 255) as u8;
            if y % 2 == 0 && x % 2 == 0 {
                let u = ((-43 * r - 85 * g + 128 * b + 128) >> 8) + 128;
                let v = ((128 * r - 107 * g - 21 * b + 128) >> 8) + 128;
                let ci = (y / 2) * cw + (x / 2);
                frame.u[ci] = u.clamp(0, 255) as u8;
                frame.v[ci] = v.clamp(0, 255) as u8;
            }
        }
    }
    frame
}

/// 当前 mp4 导出后端描述（供应用层记日志）。纯 Rust 实现，无外部依赖。
pub fn mp4_backend_info() -> String {
    "纯 Rust H.264 编码（rusty_h264-encoder）+ MP4 封装（mp4e），无需 ffmpeg".to_string()
}

fn first_frame_size(frames: &[Frame]) -> Result<(u32, u32), String> {
    frames
        .first()
        .map(|f| (f.width, f.height))
        .ok_or_else(|| "没有可导出的帧".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_resolution_dimensions_are_even_and_roundtrip() {
        assert_eq!(ExportResolution::default(), ExportResolution::P720);
        for res in ExportResolution::ALL {
            let (w, h) = res.dimensions();
            assert_eq!(w % 2, 0, "宽度须为偶数");
            assert_eq!(h % 2, 0, "高度须为偶数");
            assert_eq!(ExportResolution::from_key(res.key()), Some(res));
            assert!(!res.label().is_empty());
            let cfg = ExportConfig::for_resolution(res, [0.0; 4]);
            assert_eq!((cfg.width, cfg.height), (w, h));
        }
        assert_eq!(ExportResolution::from_key("4k"), None);
    }

    #[test]
    fn export_config_hold_frames_are_one_second_each() {
        let cfg = ExportConfig::default(); // fps=12, hold_seconds=1.0
        assert_eq!(cfg.hold_frame_count(), 12, "首尾各 1s = 12 帧");
        // 4 步动画：本体 4*12+1=49 帧 + 首尾各 12 = 73 帧。
        assert_eq!(cfg.frame_count(4), 49);
        assert_eq!(cfg.total_frame_count(4), 12 + 49 + 12);
        let no_hold = ExportConfig {
            hold_seconds: 0.0,
            ..Default::default()
        };
        assert_eq!(no_hold.hold_frame_count(), 0);
        assert_eq!(no_hold.total_frame_count(4), no_hold.frame_count(4));
    }

    #[test]
    fn export_config_frame_count_scales_with_steps() {
        let cfg = ExportConfig {
            fps: 10,
            seconds_per_step: 1.0,
            ..Default::default()
        };
        assert_eq!(cfg.frame_count(0), 2);
        assert_eq!(cfg.frame_count(1), 11);
        assert_eq!(cfg.frame_count(4), 41);
    }

    #[test]
    fn encode_mp4_produces_valid_file_without_ffmpeg() {
        // 纯 Rust 编码：不依赖系统 ffmpeg，任何环境都应能产出有效 mp4。
        let w = 64usize;
        let h = 64usize;
        let mut frame = Frame {
            rgba: Vec::with_capacity(w * h * 4),
            width: w as u32,
            height: h as u32,
        };
        for y in 0..h {
            for x in 0..w {
                frame.rgba.extend_from_slice(&[(x % 256) as u8, (y % 256) as u8, 128, 255]);
            }
        }
        let path = std::env::temp_dir().join(format!("origami-export-test-{}.mp4", std::process::id()));
        encode_mp4(&[frame.clone(), frame.clone()], &path, 10)
            .unwrap_or_else(|e| panic!("纯 Rust mp4 编码失败: {e}"));
        let bytes = std::fs::read(&path).expect("mp4 文件应存在");
        assert_eq!(&bytes[4..8], b"ftyp", "mp4 应有 ftyp box");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn encode_mp4_rejects_odd_dimensions() {
        let frame = Frame {
            rgba: vec![0; 3 * 3 * 4],
            width: 3,
            height: 3,
        };
        let path = std::env::temp_dir().join(format!("origami-export-odd-{}.mp4", std::process::id()));
        assert!(encode_mp4(&[frame], &path, 10).is_err(), "奇数尺寸应被拒绝");
    }

    #[test]
    fn encode_gif_writes_valid_header() {
        let frame = Frame {
            rgba: vec![255, 0, 0, 255, 255, 0, 0, 255, 255, 0, 0, 255, 255, 0, 0, 255],
            width: 2,
            height: 2,
        };
        let path = std::env::temp_dir().join(format!("origami-export-test-{}.gif", std::process::id()));
        encode_gif(&[frame], &path, 10).expect("gif 编码应成功");
        let bytes = std::fs::read(&path).expect("gif 文件应存在");
        assert_eq!(&bytes[..6], b"GIF89a");
        let _ = std::fs::remove_file(&path);
    }
}
