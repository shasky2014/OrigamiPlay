//! 浏览器 3D 渲染（WebGPU）：把桌面 `origami_render::Stage` 直接编进 WASM。
//!
//! - 不依赖窗口系统：surface 从 DOM `<canvas>` 创建（`SurfaceTarget::Canvas`），wgpu 在
//!   wasm32 走 WebGPU 后端（浏览器 `navigator.gpu`），不使用 winit / raw-window-handle 原生窗口；
//! - 渲染管线与桌面 app 完全相同（`Stage` + WGSL 着色器），几何来自共享 `origami-geometry`；
//! - 离屏导出用异步 `map_async` 读回 RGBA（浏览器单线程不能用同步 `device.poll(Wait)`）。

use std::collections::HashMap;

use futures_channel::oneshot;
use origami_core::types::{FoldState, SolveParams};
use serde_json::json;
use wasm_bindgen::prelude::*;
use web_sys::HtmlCanvasElement;

use crate::get_pattern;

/// 白色主题清屏色（与 `origami_render::UiTheme::White::clear_color()` 一致）。
pub const CLEAR_COLOR: [f32; 4] = [0.92, 0.93, 0.95, 1.0];

/// 浏览器 WebGPU 舞台：持有 device/queue/surface 与桌面同款 `Stage`。
#[wasm_bindgen]
pub struct WebStage {
    device: wgpu::Device,
    queue: wgpu::Queue,
    surface: wgpu::Surface<'static>,
    surface_config: wgpu::SurfaceConfiguration,
    stage: origami_render::Stage,
    clear_color: [f32; 4],
}

#[wasm_bindgen]
impl WebStage {
    /// 从 DOM `<canvas>` 创建 WebGPU 舞台（异步，因 adapter/device 请求是 Future）。
    pub async fn new(canvas: HtmlCanvasElement) -> Result<WebStage, JsValue> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let _ = canvas;
            return Err(JsValue::from_str("WebStage 仅在浏览器 wasm32 目标可用"));
        }
        #[cfg(target_arch = "wasm32")]
        {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let surface = instance
            .create_surface(wgpu::SurfaceTarget::Canvas(canvas.clone()))
            .map_err(|e| JsValue::from_str(&format!("创建 WebGPU surface 失败: {e}")))?;

        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                compatible_surface: Some(&surface),
                force_fallback_adapter: false,
                apply_limit_buckets: false,
            })
            .await
            .map_err(|e| JsValue::from_str(&format!("未找到 WebGPU adapter（浏览器需支持 WebGPU）: {e}")))?;

        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("origami-web-device"),
                required_features: wgpu::Features::empty(),
                required_limits: wgpu::Limits::default(),
                experimental_features: wgpu::ExperimentalFeatures::disabled(),
                memory_hints: wgpu::MemoryHints::default(),
                trace: wgpu::Trace::Off,
            })
            .await
            .map_err(|e| JsValue::from_str(&format!("创建 WebGPU device 失败: {e}")))?;

        let caps = surface.get_capabilities(&adapter);
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|f| f.is_srgb())
            .or_else(|| caps.formats.first().copied())
            .ok_or_else(|| JsValue::from_str("surface 未报告纹理格式"))?;
        let width = canvas.width().max(1);
        let height = canvas.height().max(1);
        let surface_config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            color_space: wgpu::SurfaceColorSpace::Auto,
            width,
            height,
            present_mode: caps.present_modes.first().copied().unwrap_or(wgpu::PresentMode::AutoVsync),
            alpha_mode: caps.alpha_modes.first().copied().unwrap_or(wgpu::CompositeAlphaMode::Auto),
            view_formats: vec![],
            desired_maximum_frame_latency: 2,
        };
        surface.configure(&device, &surface_config);

        let mut stage = origami_render::Stage::new(&device, &queue, format);
        stage.set_aspect(width as f32 / height as f32);
        stage.resize(width, height);

        Ok(WebStage {
            device,
            queue,
            surface,
            surface_config,
            stage,
            clear_color: CLEAR_COLOR,
        })
        }
    }

    /// 窗口尺寸变化时重配 surface / 舞台 aspect。
    pub fn resize(&mut self, width: u32, height: u32) {
        let (w, h) = (width.max(1), height.max(1));
        if self.surface_config.width == w && self.surface_config.height == h {
            return;
        }
        self.surface_config.width = w;
        self.surface_config.height = h;
        self.surface.configure(&self.device, &self.surface_config);
        self.stage.resize(w, h);
        self.stage.set_aspect(w as f32 / h as f32);
    }

    /// 切换清屏色（主题）：RGB 数组 0..1 的 JSON 文本。
    pub fn set_clear_color(&mut self, rgb: &str) -> Result<(), JsValue> {
        let v: Vec<f32> = serde_json::from_str(rgb)
            .map_err(|e| JsValue::from_str(&format!("清屏色 JSON 非法: {e}")))?;
        if v.len() != 3 {
            return Err(JsValue::from_str("清屏色须为 [r,g,b]"));
        }
        self.clear_color = [v[0], v[1], v[2], 1.0];
        Ok(())
    }

    /// 上传浏览器光栅化的 SVG 原图作为 3D 纸面纹理（含 `<text>` 等非折痕图形）。
    ///
    /// `pixels` 为 Canvas `getImageData` 的**非预乘** RGBA（长度须 ≥ `width*height*4`），
    /// 内部转为预乘后上传（paper shader 按 `t.rgb + base*(1-t.a)` 合成）；
    /// `viewbox_w` / `viewbox_h` 为 SVG viewBox 宽高，用于 UV `(x/w, 1-y/h)` 归一化，
    /// 须与桌面 `rasterize_svg_texture` 的 viewBox 一致。须在 `render_frame` /
    /// `render_frame_rgba`（内部调用 `update_paper`）之前调用。
    pub fn set_paper_texture(
        &mut self,
        pixels: &[u8],
        width: u32,
        height: u32,
        viewbox_w: f32,
        viewbox_h: f32,
    ) -> Result<(), JsValue> {
        let width = width.max(1);
        let height = height.max(1);
        let needed = (width as usize) * (height as usize) * 4;
        if pixels.len() < needed {
            return Err(JsValue::from_str(&format!(
                "纸面纹理像素不足: 需要 {needed} 字节，实际 {}",
                pixels.len()
            )));
        }
        let mut premul = pixels[..needed].to_vec();
        premultiply_rgba(&mut premul);
        self.stage.set_paper_texture(&origami_render::SvgTexture {
            pixels: premul,
            width,
            height,
            viewbox: (viewbox_w.max(1.0), viewbox_h.max(1.0)),
        });
        Ok(())
    }

    /// 轨道相机：左键拖拽旋转（屏幕位移逻辑像素），与桌面 `Stage::orbit` 一致。
    pub fn orbit(&mut self, dx: f32, dy: f32) {
        self.stage.orbit([dx, dy]);
    }

    /// 滚轮缩放（正值拉近），与桌面 `Stage::zoom` 一致。
    pub fn zoom(&mut self, scroll: f32) {
        self.stage.zoom(scroll);
    }

    /// 舞台缩放倍数（越大越近）。
    pub fn set_zoom_level(&mut self, level: f32) {
        self.stage.set_zoom_level(level);
    }

    pub fn zoom_level(&self) -> f32 {
        self.stage.zoom_level()
    }

    /// 水平面高度（世界单位 z，负值在模型下方；范围 -12..=12）。
    pub fn grid_height(&self) -> f32 {
        self.stage.grid_height()
    }

    /// 调整水平面高度。
    pub fn set_grid_height(&mut self, height: f32) {
        self.stage.set_grid_height(height);
    }

    /// 相机朝向复位，保留缩放（与桌面复位按钮一致）。
    pub fn reset_camera_keep_zoom(&mut self) {
        self.stage.reset_camera_keep_zoom();
    }

    /// 用桌面完全相同的管线渲染一帧到 canvas。
    ///
    /// 参数同 `build_render_mesh`：`front_rgb` / `back_rgb` 为 `[r,g,b]` JSON，
    /// `crease_opacity` 为 `{ "id": 0.5 }` JSON。
    pub fn render_frame(
        &mut self,
        handle: u32,
        p: f32,
        thickness: f32,
        base_face: Option<i32>,
        front_rgb: &str,
        back_rgb: &str,
        crease_opacity: &str,
    ) -> Result<(), JsValue> {
        self.update_paper(handle, p, thickness, base_face, front_rgb, back_rgb, crease_opacity)?;

        let frame = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(f) | wgpu::CurrentSurfaceTexture::Suboptimal(f) => f,
            other => return Err(JsValue::from_str(&format!("获取 surface 纹理失败: {other:?}"))),
        };
        let view = frame.texture.create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("origami-web-encoder"),
        });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("origami-web-stage-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: self.clear_color[0] as f64,
                            g: self.clear_color[1] as f64,
                            b: self.clear_color[2] as f64,
                            a: self.clear_color[3] as f64,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: self.stage.depth_view(),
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
            self.stage.render(&mut pass);
        }
        self.queue.submit(Some(encoder.finish()));
        self.queue.present(frame);
        Ok(())
    }

    /// 离屏渲染一帧并异步读回 RGBA（供 GIF / 视频导出）。
    /// 返回自上而下逐行的 `width * height * 4` 字节。
    pub async fn render_frame_rgba(
        &mut self,
        handle: u32,
        p: f32,
        thickness: f32,
        base_face: Option<i32>,
        front_rgb: &str,
        back_rgb: &str,
        crease_opacity: &str,
        width: u32,
        height: u32,
    ) -> Result<Vec<u8>, JsValue> {
        self.update_paper(handle, p, thickness, base_face, front_rgb, back_rgb, crease_opacity)?;
        let width = width.max(1);
        let height = height.max(1);
        let color_format = self.stage.color_format();

        let color = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("origami-web-export-color"),
            size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: color_format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let color_view = color.create_view(&wgpu::TextureViewDescriptor::default());
        let depth = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("origami-web-export-depth"),
            size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth32Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let depth_view = depth.create_view(&wgpu::TextureViewDescriptor::default());

        let bytes_per_row = ((width * 4 + 255) / 256) * 256;
        let readback = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("origami-web-export-readback"),
            size: (bytes_per_row * height) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });

        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("origami-web-export-encoder"),
        });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("origami-web-export-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &color_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: self.clear_color[0] as f64,
                            g: self.clear_color[1] as f64,
                            b: self.clear_color[2] as f64,
                            a: self.clear_color[3] as f64,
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
            self.stage.render_with_aspect(&mut pass, width as f32 / height as f32);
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
            wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
        );
        self.queue.submit(Some(encoder.finish()));

        let slice = readback.slice(..);
        let (tx, rx) = oneshot::channel();
        slice.map_async(wgpu::MapMode::Read, move |result| {
            let _ = tx.send(result);
        });
        let result = rx
            .await
            .map_err(|_| JsValue::from_str("读回导出帧时通道关闭"))?
            .map_err(|e| JsValue::from_str(&format!("读回导出帧失败: {e:?}")))?;
        let _ = result;

        let mapped = slice
            .get_mapped_range()
            .map_err(|e| JsValue::from_str(&format!("获取导出帧缓冲失败: {e:?}")))?;
        let row_bytes = (width * 4) as usize;
        let mut rgba = vec![0u8; row_bytes * height as usize];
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
        Ok(rgba)
    }
}

impl WebStage {
    /// 更新纸面网格 / 折痕 / 配色（桌面 `Stage::update_paper` 同款参数）。
    fn update_paper(
        &mut self,
        handle: u32,
        p: f32,
        thickness: f32,
        base_face: Option<i32>,
        front_rgb: &str,
        back_rgb: &str,
        crease_opacity: &str,
    ) -> Result<(), JsValue> {
        let pattern = get_pattern(handle)
            .map_err(|e| JsValue::from_str(&format!("无效 handle: {e}")))?;
        let state: FoldState =
            origami_core::state_at(&pattern, SolveParams { p, thickness, base_face });
        let opacity: HashMap<i32, f32> = serde_json::from_str(crease_opacity)
            .map_err(|e| JsValue::from_str(&format!("折痕透明度 JSON 非法: {e}")))?;
        let front = rgb3(front_rgb)?;
        let back = rgb3(back_rgb)?;
        self.stage.update_paper(
            &pattern,
            &state,
            base_face,
            thickness,
            front,
            back,
            &opacity,
        );
        Ok(())
    }
}

fn rgb3(text: &str) -> Result<[f32; 3], JsValue> {
    let v: Vec<f32> = serde_json::from_str(text)
        .map_err(|e| JsValue::from_str(&format!("配色 JSON 非法: {e}")))?;
    if v.len() != 3 {
        return Err(JsValue::from_str("配色须为 [r,g,b]"));
    }
    Ok([v[0], v[1], v[2]])
}

/// Canvas `getImageData` 输出非预乘 RGBA，转为 paper shader 期望的预乘 RGBA。
fn premultiply_rgba(pixels: &mut [u8]) {
    for px in pixels.chunks_exact_mut(4) {
        let a = px[3] as u32;
        px[0] = ((px[0] as u32 * a + 127) / 255) as u8;
        px[1] = ((px[1] as u32 * a + 127) / 255) as u8;
        px[2] = ((px[2] as u32 * a + 127) / 255) as u8;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn premultiply_keeps_opaque_and_scales_alpha() {
        let mut px = vec![255, 128, 0, 255, 255, 128, 0, 128, 255, 128, 0, 0];
        premultiply_rgba(&mut px);
        assert_eq!(&px[0..4], &[255, 128, 0, 255]);
        assert_eq!(&px[4..8], &[128, 64, 0, 128]);
        assert_eq!(&px[8..12], &[0, 0, 0, 0]);
    }
}

/// 检测浏览器 WebGPU 支持（供 UI 提示 / 回退决策）。
#[wasm_bindgen]
pub fn webgpu_supported() -> bool {
    wgpu::Instance::enabled_backend_features().contains(wgpu::Backends::BROWSER_WEBGPU)
}

/// 供 API 核对页展示的舞台常量（JSON）。
#[wasm_bindgen]
pub fn stage_info() -> String {
    json!({
        "clearColor": CLEAR_COLOR,
        "renderer": "wgpu WebGPU (browser navigator.gpu)",
        "surfaceTarget": "DOM HtmlCanvasElement",
        "windowSystem": false,
        "gridHeight": origami_geometry::DEFAULT_GRID_HEIGHT,
        "gridHeightRange": [origami_geometry::MIN_GRID_HEIGHT, origami_geometry::MAX_GRID_HEIGHT],
    })
    .to_string()
}
