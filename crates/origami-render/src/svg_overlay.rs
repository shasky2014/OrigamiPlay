//! 2D SVG 原图悬浮窗组件（契约 03 §3.3 `render_2d_overlay` / §1.6）。
//!
//! - [`render_svg`]：resvg（usvg 解析 + tiny-skia 光栅化）把 SVG 原图渲染为 RGBA 像素，
//!   并对结果做细线加粗（膨胀 + alpha 增益），避免细描边缩到悬浮窗后在棋盘格上看不清；
//! - [`SvgOverlay`]：悬浮窗组件本体，负责保存 SVG、按显示区物理像素动态光栅化纹理
//!   （1:1 对齐保持线条清晰）、棋盘格底 + 边框、按 [`View2d`] 等比居中绘制。
//!
//! 通用悬浮框 / 棋盘格 / 坐标映射在 `overlay` 模块；app 层只负责显隐、默认位置 / 尺寸
//! 与错误上报。坐标约定见 01「坐标约定」。

use std::collections::HashMap;
use std::sync::LazyLock;

use origami_core::types::{Crease, CreasePattern, CreaseType};
use resvg::usvg::{FontdbResolver, Options, Resolvers, Tree};
use tiny_skia::Pixmap;

use crate::overlay::{
    overlay_window_with_config, paint_checkerboard, OverlayAnchor, OverlayConfig, UiTheme, View2d,
};

/// 2D SVG 悬浮窗（整个 overlay 框体）的默认尺寸（逻辑像素宽, 高）。
/// 想改初始大小直接改这里。
pub(crate) const SVG_OVERLAY_DEFAULT_SIZE: (f32, f32) = (120.0, 120.0);
/// 2D SVG 悬浮窗默认位置：相对左上角锚点的偏移（距左边 / 上边，逻辑像素）。
const SVG_OVERLAY_DEFAULT_POS: (f32, f32) = (20.0, 20.0);

/// 2D SVG 悬浮窗交互配置：默认允许用户拖拽移动 + 缩放调整 xywh，停靠左上角
/// （应用窗口缩放时保持距左上角偏移不变）。
/// 若不想让用户自己调整，可改成 `OverlayConfig::FIXED`（完全固定）或
/// `OverlayConfig::MOVE_ONLY` / `OverlayConfig::RESIZE_ONLY`。
pub(crate) const SVG_OVERLAY_CONFIG: OverlayConfig = OverlayConfig::DEFAULT.with_anchor(OverlayAnchor::TopLeft);

/// 2D 悬浮窗光栅化纹理的最大边长（像素），避免极端缩放下纹理过大。
const MAX_RASTER_EDGE: u32 = 4096;

/// 3D 纸面纹理最长边（像素），兼顾清晰度与显存 / wasm32 兼容性。
const TEXTURE_MAX_EDGE: f32 = 1024.0;

/// 2D 悬浮窗棋盘格格子边长（逻辑像素）：在默认尺寸（`SVG_OVERLAY_DEFAULT_SIZE`）下的值，
/// 窗口缩放时格子按短边等比缩放，改这里调整格子相对大小。
const CHECKERBOARD_CELL: f32 = 12.0;

/// SVG 内容与棋盘格边缘之间的边框（内边距，逻辑像素）。
/// 先铺满棋盘格，再缩进该边框绘制 SVG，避免 SVG 边缘与棋盘格边缘重合。
const SVG_MARGIN: f32 = 12.0;

/// 光栅化后的 RGBA 图像（premultiplied alpha）。
#[derive(Debug)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    /// RGBA 字节，长度 = width * height * 4。
    pub pixels: Vec<u8>,
}

/// 细线加粗：膨胀半径（物理像素）。细线每侧外扩 1px（线宽约 +2px）。
const LINE_THICKEN_RADIUS_PX: u32 = 1;
/// 细线加粗：alpha 增益。SVG 按 viewBox 缩到悬浮窗后，细描边往往不足 1px，
/// 抗锯齿会摊薄覆盖率（如 0.2px 的线峰值 alpha 只有约 40），
/// 膨胀后按该倍数提亮，让线条在棋盘格上清晰可见。
const LINE_ALPHA_GAIN: f32 = 8.0;
/// 实心填充判定阈值（premultiplied alpha）：alpha 达到该值的像素视为文字 / 填充，
/// 不做增益，避免彩色填充被 ×8 洗白；只增益低 alpha 的细线抗锯齿像素。
const SOLID_ALPHA_THRESHOLD: u8 = 128;

/// 系统字体解析：resvg 默认 `Resolvers::default()` 的 `font` 是 `NoFonts`，
/// 会把 SVG 里的 `<text>` 直接丢弃。挂一个懒加载系统字体的解析器，
/// 让 2D 悬浮窗按原 SVG 显示文字。用 fontdb 的 `fs` feature 而非
/// resvg 的 `system-fonts`（后者拉 fontconfig，会破坏 wasm32 编译）。
static FONT_RESOLVER: LazyLock<FontdbResolver> = LazyLock::new(|| {
    FontdbResolver::new(|| {
        let mut db = fontdb::Database::new();
        db.load_system_fonts();
        db
    })
});

/// 把 SVG 字节流光栅化为指定尺寸的 RGBA 图像。
///
/// 等比缩放并居中（contain），避免原 SVG 被非等比拉伸变形。
/// 输出保持 SVG 的 alpha 通道（原 opacity 由 resvg 自动应用），
/// 棋盘格背景由 [`SvgOverlay`] 在纹理下方绘制（契约 §1.3）。
/// 光栅化后做细线加粗（[`thicken_lines`]），使原图细描边在小尺寸悬浮窗中仍清晰。
pub fn render_svg(svg: &[u8], width: u32, height: u32) -> Result<RgbaImage, String> {
    if width == 0 || height == 0 {
        return Err("目标尺寸不能为 0".to_owned());
    }

    let resolvers = Resolvers {
        font: &*FONT_RESOLVER,
        ..Resolvers::default()
    };
    let tree = Tree::from_data(svg, &Options::default(), &resolvers)
        .map_err(|e| format!("SVG 解析失败: {e}"))?;

    let mut pixmap = Pixmap::new(width, height)
        .ok_or_else(|| format!("分配 {width}x{height} 像素缓冲失败"))?;
    let size = tree.size();
    let scale = (width as f32 / size.width()).min(height as f32 / size.height());
    let tx = (width as f32 - size.width() * scale) * 0.5;
    let ty = (height as f32 - size.height() * scale) * 0.5;
    let transform = tiny_skia::Transform::from_row(scale, 0.0, 0.0, scale, tx, ty);
    resvg::render(&tree, transform, &mut pixmap.as_mut());

    let mut pixels = pixmap.data().to_vec();
    thicken_lines(&mut pixels, width, height);

    Ok(RgbaImage {
        width,
        height,
        pixels,
    })
}

/// 3D 纸面纹理：把整张 SVG（含 `<text>` 等非折痕图形）按 viewBox 等比光栅化为
/// premultiplied RGBA，直接铺满纹理，UV `(x/w, 1 - y/h)` 与 [`crate::Stage::set_paper_texture`] 对齐。
pub struct SvgTexture {
    /// premultiplied RGBA 字节（tiny-skia 原生格式）。
    pub pixels: Vec<u8>,
    pub width: u32,
    pub height: u32,
    /// SVG viewBox 宽高（逻辑坐标），用于 UV 归一化。
    pub viewbox: (f32, f32),
}

/// 光栅化 SVG 为 3D 纸面纹理（不做细线加粗，保留原图颜色与文字）。
/// 最长边固定为 [`TEXTURE_MAX_EDGE`]，按 viewBox 宽高比等比缩放并铺满纹理。
pub fn rasterize_svg_texture(svg: &[u8]) -> Result<SvgTexture, String> {
    let resolvers = Resolvers {
        font: &*FONT_RESOLVER,
        ..Resolvers::default()
    };
    let tree = Tree::from_data(svg, &Options::default(), &resolvers)
        .map_err(|e| format!("SVG 解析失败: {e}"))?;
    let size = tree.size();
    let (vb_w, vb_h) = (size.width().max(1.0), size.height().max(1.0));
    let scale = TEXTURE_MAX_EDGE as f32 / vb_w.max(vb_h);
    let width = (vb_w * scale).round().max(1.0) as u32;
    let height = (vb_h * scale).round().max(1.0) as u32;
    let mut pixmap =
        Pixmap::new(width, height).ok_or_else(|| format!("分配 {width}x{height} 纹理失败"))?;
    let transform = tiny_skia::Transform::from_scale(scale, scale);
    resvg::render(&tree, transform, &mut pixmap.as_mut());
    Ok(SvgTexture {
        pixels: pixmap.data().to_vec(),
        width,
        height,
        viewbox: (vb_w, vb_h),
    })
}

/// 细线加粗：对 premultiplied RGBA 像素做可分离的 alpha 最大值膨胀
/// （横 → 纵两遍，半径 [`LINE_THICKEN_RADIUS_PX`]），并乘以 [`LINE_ALPHA_GAIN`]。
///
/// 膨胀时整像素取窗口内 alpha 最大者的原色 + alpha（不做通道混合，避免串色），
/// 再统一提亮四个通道（保持 premultiplied 关系）。
fn thicken_lines(pixels: &mut [u8], width: u32, height: u32) {
    let (w, h) = (width as usize, height as usize);
    let r = LINE_THICKEN_RADIUS_PX as usize;
    if r == 0 || w == 0 || h == 0 || pixels.len() != w * h * 4 {
        return;
    }
    let src = pixels.to_vec();
    let mut pass_x = vec![0u8; src.len()];
    // 横向：每行取 [x-r, x+r] 内 alpha 最大的像素。
    for y in 0..h {
        for x in 0..w {
            let x0 = x.saturating_sub(r);
            let x1 = (x + r).min(w - 1);
            let mut best = y * w + x;
            for xx in x0..=x1 {
                let idx = y * w + xx;
                if src[idx * 4 + 3] > src[best * 4 + 3] {
                    best = idx;
                }
            }
            let dst = (y * w + x) * 4;
            pass_x[dst..dst + 4].copy_from_slice(&src[best * 4..best * 4 + 4]);
        }
    }
    // 纵向：每列取 [y-r, y+r] 内 alpha 最大的像素，并施以 alpha 增益。
    for y in 0..h {
        for x in 0..w {
            let y0 = y.saturating_sub(r);
            let y1 = (y + r).min(h - 1);
            let mut best = y * w + x;
            for yy in y0..=y1 {
                let idx = yy * w + x;
                if pass_x[idx * 4 + 3] > pass_x[best * 4 + 3] {
                    best = idx;
                }
            }
            let dst = (y * w + x) * 4;
            // 仅增益低 alpha 的细线抗锯齿像素；实心填充 / 文字保持原色与原透明度。
            // 四通道同乘 gain，premultiplied 关系 RGB ≤ alpha 与色相都不变。
            let gain = if pass_x[best * 4 + 3] < SOLID_ALPHA_THRESHOLD {
                LINE_ALPHA_GAIN
            } else {
                1.0
            };
            for c in 0..4 {
                let v = (pass_x[best * 4 + c] as f32 * gain).round();
                pixels[dst + c] = v.min(255.0) as u8;
            }
        }
    }
}

/// 可点选的三角面片（展开态 SVG 逻辑坐标）。折痕图内部一律三角化，
/// 视觉上的一个正方形面板 = 两个共享非折痕边的三角面片。
#[derive(Clone, Copy)]
struct PickFace {
    id: i32,
    vertices: [[f32; 2]; 3],
}

/// 同一面板：经非折痕共享边连成一体的三角面片集合（刚体一起运动）。
#[derive(Clone)]
struct PickPanel {
    face_ids: Vec<i32>,
    faces: Vec<PickFace>,
}

type EdgeKey = ((i64, i64), (i64, i64));

/// 由折痕图分组出视觉面板：折痕两侧是不同面板，非折痕共享边两侧属于同一面板。
fn build_pick_panels(cp: &CreasePattern) -> Vec<PickPanel> {
    let faces: Vec<PickFace> = cp
        .faces
        .iter()
        .map(|face| PickFace {
            id: face.id,
            vertices: [
                [face.vertices[0].x, face.vertices[0].y],
                [face.vertices[1].x, face.vertices[1].y],
                [face.vertices[2].x, face.vertices[2].y],
            ],
        })
        .collect();

    let mut edges: HashMap<EdgeKey, Vec<(usize, [f32; 2], [f32; 2])>> = HashMap::new();
    for (i, face) in faces.iter().enumerate() {
        for k in 0..3 {
            let p = face.vertices[k];
            let q = face.vertices[(k + 1) % 3];
            edges.entry(edge_key(p, q)).or_default().push((i, p, q));
        }
    }

    let mut parent: Vec<usize> = (0..faces.len()).collect();
    for uses in edges.values() {
        if uses.len() != 2 || crease_covers_edge(cp, uses[0].1, uses[0].2) {
            continue;
        }
        let a = find_group(&mut parent, uses[0].0);
        let b = find_group(&mut parent, uses[1].0);
        if a != b {
            parent[b] = a;
        }
    }

    let mut panels: HashMap<usize, PickPanel> = HashMap::new();
    for (i, face) in faces.into_iter().enumerate() {
        let root = find_group(&mut parent, i);
        let panel = panels.entry(root).or_insert_with(|| PickPanel {
            face_ids: Vec::new(),
            faces: Vec::new(),
        });
        panel.face_ids.push(face.id);
        panel.faces.push(face);
    }
    panels.into_values().collect()
}

fn find_group(parent: &mut [usize], mut x: usize) -> usize {
    while parent[x] != x {
        parent[x] = parent[parent[x]];
        x = parent[x];
    }
    x
}

fn edge_key(p: [f32; 2], q: [f32; 2]) -> EdgeKey {
    let quant = |v: f32| (v * 1000.0).round() as i64;
    let (a, b) = ((quant(p[0]), quant(p[1])), (quant(q[0]), quant(q[1])));
    if a <= b { (a, b) } else { (b, a) }
}

fn crease_covers_edge(cp: &CreasePattern, p: [f32; 2], q: [f32; 2]) -> bool {
    const EPS: f32 = 1e-3;
    cp.creases.iter().any(|crease| {
        let a = [crease.a.x, crease.a.y];
        let b = [crease.b.x, crease.b.y];
        point_segment_distance2(p, a, b) <= EPS && point_segment_distance2(q, a, b) <= EPS
    })
}

fn point_segment_distance2(p: [f32; 2], a: [f32; 2], b: [f32; 2]) -> f32 {
    let ab = [b[0] - a[0], b[1] - a[1]];
    let ap = [p[0] - a[0], p[1] - a[1]];
    let len2 = ab[0] * ab[0] + ab[1] * ab[1];
    if len2 <= f32::EPSILON {
        return ((p[0] - a[0]).powi(2) + (p[1] - a[1]).powi(2)).sqrt();
    }
    let t = ((ap[0] * ab[0] + ap[1] * ab[1]) / len2).clamp(0.0, 1.0);
    let proj = [a[0] + ab[0] * t, a[1] + ab[1] * t];
    ((p[0] - proj[0]).powi(2) + (p[1] - proj[1]).powi(2)).sqrt()
}

/// 2D 悬浮窗交互结果：点选固定底面时回报被点中的面片 id。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SvgOverlayResponse {
    pub picked_face: Option<i32>,
}

/// 2D SVG 原图悬浮窗组件（契约 03 §3.3 `render_2d_overlay`）。
///
/// 负责：保存 SVG 字节流、按显示区物理像素动态光栅化纹理（1:1 对齐保持线条清晰）、
/// 棋盘格底 + 边框、按 [`View2d`] 等比居中绘制；占位提示也由本组件绘制。
/// app 层只负责决定显隐、提供默认位置 / 尺寸并把错误信息写入状态 / 日志。
pub struct SvgOverlay {
    /// SVG 源字节（悬浮窗尺寸变化时按显示像素重新光栅化）。
    svg: Option<Vec<u8>>,
    /// 当前 SVG 纹理。
    texture: Option<egui::TextureHandle>,
    /// 当前纹理光栅化的像素尺寸。
    raster_size: [u32; 2],
    /// 最近一次重光栅化失败信息，供 app 轮询上报。
    error: Option<String>,
    /// SVG 逻辑尺寸（viewBox 宽高，2D 逻辑坐标 y 向上，范围 `[0, w] × [0, h]`）。
    svg_size: Option<(f32, f32)>,
    /// 当前 SVG 解析出的折痕列表（hover steps 列表用，02 §3）。
    creases: Vec<Crease>,
    /// 每条折痕的原始 opacity（hover 列表展示用，key = 折痕 id）。
    crease_opacity: HashMap<i32, f32>,
    /// 当前步号（1-based；`None` 表示没有进行中的步），用于 hover 列表标注主动 / 从动。
    current_step: Option<i32>,
    /// 视觉面板列表（展开态 SVG 逻辑坐标），供固定底面点选 / 整面板高亮。
    panels: Vec<PickPanel>,
    /// 当前固定底面面片 id（自动或手动），在 2D 图上描边高亮。
    base_face: Option<i32>,
    /// 是否处于“点选固定底面”模式（此时单击面片回报 id，不拖动悬浮窗）。
    picking_base: bool,
}

impl Default for SvgOverlay {
    fn default() -> Self {
        Self {
            svg: None,
            texture: None,
            raster_size: [0, 0],
            error: None,
            svg_size: None,
            creases: Vec::new(),
            crease_opacity: HashMap::new(),
            current_step: None,
            panels: Vec::new(),
            base_face: None,
            picking_base: false,
        }
    }
}

impl SvgOverlay {
    pub fn new() -> Self {
        Self::default()
    }

    /// 是否已载入 SVG。
    pub fn is_loaded(&self) -> bool {
        self.svg.is_some()
    }

    /// 载入 SVG 字节流：立即校验并生成初始纹理（480x360，下一帧按实际显示尺寸重采样）。
    ///
    /// 失败时保留原有内容不变，返回错误信息。
    pub fn set_svg(&mut self, ctx: &egui::Context, svg: Vec<u8>) -> Result<(), String> {
        let image = render_svg(&svg, 480, 360)?;
        let color = egui::ColorImage::from_rgba_premultiplied(
            [image.width as usize, image.height as usize],
            &image.pixels,
        );
        match &mut self.texture {
            Some(texture) => texture.set(color, egui::TextureOptions::LINEAR),
            None => {
                self.texture = Some(ctx.load_texture(
                    "svg-original",
                    color,
                    egui::TextureOptions::LINEAR,
                ));
            }
        }
        self.svg = Some(svg);
        self.raster_size = [480, 360];
        self.error = None;
        // 新 SVG 尚未附带解析结果（随后由 app 调用 set_creases 写入）。
        self.svg_size = None;
        self.creases.clear();
        self.crease_opacity.clear();
        self.current_step = None;
        self.panels.clear();
        Ok(())
    }

    /// 设置固定底面点选 / 高亮所需的视觉面板（按非折痕共享边把三角面片并成面板）。
    pub fn set_faces(&mut self, cp: &CreasePattern) {
        self.panels = build_pick_panels(cp);
    }

    /// 设置固定底面显示状态与点选模式（app 每帧从自身状态同步）。
    pub fn set_base_state(&mut self, base_face: Option<i32>, picking: bool) {
        self.base_face = base_face;
        self.picking_base = picking;
    }

    /// 设置 hover 折痕 steps 列表所需的数据（`origami-svg` 解析产物）。
    ///
    /// `width` / `height` 为 SVG viewBox 尺寸（逻辑坐标 y 向上）；`creases` 为折痕列表；
    /// `opacity` 为折痕 id → 原始 opacity。
    pub fn set_creases(
        &mut self,
        width: f32,
        height: f32,
        creases: Vec<Crease>,
        opacity: HashMap<i32, f32>,
    ) {
        self.svg_size = (width > 0.0 && height > 0.0).then_some((width, height));
        self.creases = creases;
        self.crease_opacity = opacity;
    }

    /// 设置当前步号（1-based；`None` 表示没有进行中的步），用于 hover 列表标注主动 / 从动。
    pub fn set_current_step(&mut self, step: Option<i32>) {
        self.current_step = step;
    }

    /// 取出最近一次重光栅化失败信息（无错误返回 `None`）。
    pub fn take_error(&mut self) -> Option<String> {
        self.error.take()
    }

    /// 绘制 2D 悬浮窗（显隐由调用方决定）。默认位置 / 尺寸取本文件顶部常量，
    /// 棋盘格 / 提示文字颜色随 UI 主题（黑 / 白）切换。
    ///
    /// 绘制顺序：先铺满棋盘格，再留出一圈边框（内边距）后把 SVG 等比居中画在中间，
    /// 避免 SVG 的边缘和棋盘格边缘贴在一起。
    pub fn show(&mut self, ctx: &egui::Context, theme: UiTheme) -> SvgOverlayResponse {
        let default_pos = egui::pos2(SVG_OVERLAY_DEFAULT_POS.0, SVG_OVERLAY_DEFAULT_POS.1);
        let default_size =
            egui::vec2(SVG_OVERLAY_DEFAULT_SIZE.0, SVG_OVERLAY_DEFAULT_SIZE.1);
        let palette = theme.overlay_palette();
        let mut tooltip: Option<(egui::Pos2, Vec<HoverLine>)> = None;
        let mut picked_face = None;
        overlay_window_with_config(
            ctx,
            "original-2d",
            default_pos,
            default_size,
            SVG_OVERLAY_CONFIG,
            |ui| {
            // 显式占满内容区：拖拽缩放窗口时内容区随之变化，不会被内容撑开或塌缩。
            // 点选底面模式下用 click 感知接管点击（此时悬浮窗不再被内容拖拽移动）。
            let sense = if self.picking_base {
                egui::Sense::click()
            } else {
                egui::Sense::hover()
            };
            let (rect, click_response) = ui.allocate_exact_size(ui.available_size(), sense);
            // 棋盘格铺满整个内容区；格子边长随 overlay 短边等比缩放（默认尺寸下为 CHECKERBOARD_CELL）。
            let short_side = rect.width().min(rect.height());
            let reference_side = SVG_OVERLAY_DEFAULT_SIZE.0.min(SVG_OVERLAY_DEFAULT_SIZE.1);
            let cell = (CHECKERBOARD_CELL * (short_side / reference_side)).max(2.0);
            paint_checkerboard(ui, rect, &palette, cell);
            let margin = SVG_MARGIN
                .min(rect.width() * 0.25)
                .min(rect.height() * 0.25);
            let content = rect.shrink(margin);
            // 按内容区物理像素重采样 SVG 纹理（缩放窗口时自动更新），保持线条清晰。
            if self.svg.is_some() {
                let target = target_raster_size(content, ctx.pixels_per_point());
                if self.raster_size != target {
                    if let Err(e) = self.rasterize(ctx, target[0], target[1]) {
                        self.error = Some(e);
                    }
                }
            }
            if let Some(texture) = &self.texture {
                let [tw, th] = texture.resolution();
                let view = View2d::fit(
                    (content.min.x, content.min.y),
                    (content.width(), content.height()),
                    (tw as f32, th as f32),
                );
                let ((min_x, min_y), (w, h)) = view.content_rect();
                let image_rect = egui::Rect::from_min_size(
                    egui::pos2(min_x, min_y),
                    egui::vec2(w, h),
                );
                // 纹理行 0 为 SVG 顶部（逻辑 y 最大），与 y 向上的逻辑坐标一致，按原样直立绘制。
                let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
                ui.painter()
                    .image(texture.id(), image_rect, uv, egui::Color32::WHITE);
            } else {
                ui.painter().text(
                    content.center(),
                    egui::Align2::CENTER_CENTER,
                    "未加载 SVG",
                    egui::FontId::proportional(16.0),
                    palette.placeholder_text,
                );
            }

            // 固定底面高亮：描出整个视觉面板的外轮廓（通常是正方形），而不是只描
            // 折痕图内部的一个三角面片。底面对应三角面片所属面板由非折痕共享边合并得到。
            if let (Some(size), Some(id)) = (self.svg_size, self.base_face) {
                if let Some(panel) = self
                    .panels
                    .iter()
                    .find(|panel| panel.face_ids.contains(&id))
                {
                    let mut edges: HashMap<EdgeKey, (usize, [f32; 2], [f32; 2])> = HashMap::new();
                    for face in &panel.faces {
                        for k in 0..3 {
                            let p = face.vertices[k];
                            let q = face.vertices[(k + 1) % 3];
                            let entry = edges.entry(edge_key(p, q)).or_insert((0, p, q));
                            entry.0 += 1;
                        }
                    }
                    let stroke = egui::Stroke::new(2.5, egui::Color32::from_rgb(255, 152, 38));
                    for (_, (count, p, q)) in edges {
                        if count != 1 {
                            continue; // 面板内部三角面片的公共边不描
                        }
                        let a = logical_to_display((p[0], p[1]), size, content);
                        let b = logical_to_display((q[0], q[1]), size, content);
                        ui.painter().line_segment([a, b], stroke);
                    }
                }
            }

            // hover 折痕：指针在 2D 内容区内时找最近折痕，生成 steps 列表浮层数据
            // （02 §3 hover 折痕显示 steps 列表；浮层在窗口外单独用 Area 绘制，避免被小窗口裁剪）。
            if let (Some(size), Some(pointer)) = (self.svg_size, ui.ctx().pointer_interact_pos()) {
                if content.contains(pointer) && !self.creases.is_empty() {
                    if let Some(idx) = nearest_crease_index(size, content, pointer, &self.creases) {
                        let crease = &self.creases[idx];
                        let opacity = self.crease_opacity.get(&crease.id).copied().unwrap_or(1.0);
                        tooltip = Some((
                            pointer,
                            build_hover_lines(crease, opacity, self.current_step),
                        ));
                    }
                }
            }

            // 点选固定底面：单击 2D 图上的面片（显示坐标 → SVG 逻辑坐标 → 三角形命中）。
            // 同时接受 widget 点击与原始指针点击：悬浮窗的 movable 父窗口可能抢先消费
            // 交互 id，导致 widget 的 `clicked()` 不触发。
            let (raw_clicked, raw_pos) = ui.input(|i| {
                (i.pointer.primary_clicked(), i.pointer.latest_pos())
            });
            if self.picking_base && (click_response.clicked() || raw_clicked) {
                let pos = click_response
                    .interact_pointer_pos()
                    .or(raw_pos)
                    .unwrap_or(egui::Pos2::ZERO);
                if content.contains(pos) {
                    if let Some(size) = self.svg_size {
                        if let Some(logical) = display_to_logical(pos, size, content) {
                            picked_face = self
                                .panels
                                .iter()
                                .flat_map(|panel| panel.faces.iter())
                                .find(|face| point_in_triangle(logical, face.vertices))
                                .map(|face| face.id);
                        }
                    }
                }
            }
        });
        if let Some((pointer, lines)) = tooltip {
            draw_crease_tooltip(ctx, pointer, &lines, theme);
        }
        SvgOverlayResponse { picked_face }
    }

    /// 按目标物理像素尺寸重新光栅化并原地更新纹理。
    fn rasterize(
        &mut self,
        ctx: &egui::Context,
        width: u32,
        height: u32,
    ) -> Result<(), String> {
        let Some(svg) = self.svg.as_deref() else {
            return Ok(());
        };
        let image = render_svg(svg, width, height)?;
        let color = egui::ColorImage::from_rgba_premultiplied(
            [image.width as usize, image.height as usize],
            &image.pixels,
        );
        match &mut self.texture {
            Some(texture) => texture.set(color, egui::TextureOptions::LINEAR),
            None => {
                self.texture = Some(ctx.load_texture(
                    "svg-original",
                    color,
                    egui::TextureOptions::LINEAR,
                ));
            }
        }
        self.raster_size = [width, height];
        Ok(())
    }
}

/// 计算显示区对应的光栅化像素尺寸（按物理像素取整，过大时等比缩到上限内）。
fn target_raster_size(rect: egui::Rect, pixels_per_point: f32) -> [u32; 2] {
    let mut w = (rect.width() * pixels_per_point).round().max(1.0);
    let mut h = (rect.height() * pixels_per_point).round().max(1.0);
    let max_side = w.max(h);
    if max_side > MAX_RASTER_EDGE as f32 {
        let k = MAX_RASTER_EDGE as f32 / max_side;
        w *= k;
        h *= k;
    }
    [w.round().max(1.0) as u32, h.round().max(1.0) as u32]
}

/// hover 折痕判定容差（逻辑像素，距折痕线段的最近距离）。
const HOVER_TOLERANCE_PX: f32 = 7.0;

/// hover 浮层的一行文字。
struct HoverLine {
    text: String,
    color: egui::Color32,
}

/// SVG 逻辑坐标（y 向上，原点在 viewBox 左下角）→ 悬浮窗显示坐标的映射参数：
/// 返回 `(scale, origin)`，`origin` 为逻辑 `(0, 最大 y)`（SVG 左上角）对应的显示位置。
/// 与 `render_svg` 的等比居中（contain）一致。
fn display_mapping(size: (f32, f32), content: egui::Rect) -> (f32, egui::Pos2) {
    let (sw, sh) = size;
    if sw <= 0.0 || sh <= 0.0 || content.width() <= 0.0 || content.height() <= 0.0 {
        return (1.0, content.min);
    }
    let scale = (content.width() / sw).min(content.height() / sh);
    let origin = egui::pos2(
        content.center().x - sw * scale * 0.5,
        content.center().y - sh * scale * 0.5,
    );
    (scale, origin)
}

/// SVG 逻辑坐标 → 显示坐标。
fn logical_to_display(p: (f32, f32), size: (f32, f32), content: egui::Rect) -> egui::Pos2 {
    let (scale, origin) = display_mapping(size, content);
    egui::pos2(
        origin.x + p.0 * scale,
        origin.y + (size.1 - p.1) * scale,
    )
}

/// SVG 悬浮窗显示坐标 → SVG 逻辑坐标（[`logical_to_display`] 的逆映射）。
fn display_to_logical(p: egui::Pos2, size: (f32, f32), content: egui::Rect) -> Option<(f32, f32)> {
    let (scale, origin) = display_mapping(size, content);
    if scale <= 0.0 {
        return None;
    }
    Some((
        (p.x - origin.x) / scale,
        size.1 - (p.y - origin.y) / scale,
    ))
}

/// 点是否落在展开态三角形面片内（含边界）。
fn point_in_triangle(p: (f32, f32), t: [[f32; 2]; 3]) -> bool {
    let cross = |a: [f32; 2], b: [f32; 2], c: [f32; 2]| {
        (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
    };
    let p = [p.0, p.1];
    let d0 = cross(t[0], t[1], p);
    let d1 = cross(t[1], t[2], p);
    let d2 = cross(t[2], t[0], p);
    (d0 >= 0.0 && d1 >= 0.0 && d2 >= 0.0) || (d0 <= 0.0 && d1 <= 0.0 && d2 <= 0.0)
}

/// 找离指针最近的折痕（距离 ≤ [`HOVER_TOLERANCE_PX`]，取最近者）。
fn nearest_crease_index(
    size: (f32, f32),
    content: egui::Rect,
    pointer: egui::Pos2,
    creases: &[Crease],
) -> Option<usize> {
    let mut best: Option<(usize, f32)> = None;
    for (i, crease) in creases.iter().enumerate() {
        let a = logical_to_display((crease.a.x, crease.a.y), size, content);
        let b = logical_to_display((crease.b.x, crease.b.y), size, content);
        let d = point_to_segment_distance(pointer, a, b);
        if d <= HOVER_TOLERANCE_PX && best.map_or(true, |(_, bd)| d < bd) {
            best = Some((i, d));
        }
    }
    best.map(|(i, _)| i)
}

/// 点到线段（显示坐标，逻辑像素）的距离。
fn point_to_segment_distance(p: egui::Pos2, a: egui::Pos2, b: egui::Pos2) -> f32 {
    let ab = b - a;
    let len2 = ab.x * ab.x + ab.y * ab.y;
    if len2 <= f32::EPSILON {
        return (p - a).length();
    }
    let ap = p - a;
    let t = ((ap.x * ab.x + ap.y * ab.y) / len2).clamp(0.0, 1.0);
    let proj = egui::pos2(a.x + ab.x * t, a.y + ab.y * t);
    (p - proj).length()
}

/// 构造 hover 浮层内容：折痕标题 + 每条 step（步号 / 带符号目标角 / `|值|×180°` / 主动从动角色）。
fn build_hover_lines(crease: &Crease, opacity: f32, current_step: Option<i32>) -> Vec<HoverLine> {
    let header_color = egui::Color32::from_rgb(255, 255, 255);
    let body_color = egui::Color32::from_rgb(214, 218, 226);
    let kind = match crease.crease_type {
        CreaseType::Mountain => "山折",
        CreaseType::Valley => "谷折",
        CreaseType::Free => "自由折痕",
    };
    let mut lines = vec![HoverLine {
        text: format!("折痕 #{} · {} · opacity {:.2}", crease.id, kind, opacity),
        color: header_color,
    }];
    if crease.steps.is_empty() {
        lines.push(HoverLine {
            text: "无 data-steps（保持不折）".to_owned(),
            color: body_color,
        });
        return lines;
    }
    for step in &crease.steps {
        // 角色：当前步（1-based，floor(p)+1）中该折痕是否在本步 data-steps 里。
        let role = if current_step == Some(step.step_no) {
            "主动"
        } else {
            "从动"
        };
        // 符号方向：正 = 谷折，负 = 山折，0 = 该步不折（契约 §1.2）。
        let fold_dir = if step.value > 0.0 {
            "谷"
        } else if step.value < 0.0 {
            "山"
        } else {
            "不折"
        };
        lines.push(HoverLine {
            text: format!(
                "步 {}: 目标角 {:+.2}（{}）· 角度 {:.0}° · {}",
                step.step_no, step.value, fold_dir, step.angle_deg, role
            ),
            color: body_color,
        });
    }
    lines
}

/// 绘制 hover steps 浮层（独立 Tooltip 层，位置跟随指针，由 egui 自动约束在屏幕内）。
fn draw_crease_tooltip(
    ctx: &egui::Context,
    pointer: egui::Pos2,
    lines: &[HoverLine],
    theme: UiTheme,
) {
    let anchor = pointer + egui::vec2(14.0, 14.0);
    let border = match theme {
        UiTheme::White => egui::Color32::from_rgba_unmultiplied(40, 44, 52, 160),
        UiTheme::Black => egui::Color32::from_rgba_unmultiplied(220, 224, 232, 160),
    };
    egui::Area::new(egui::Id::unique("origami-crease-steps-tooltip"))
        .order(egui::Order::Tooltip)
        .fixed_pos(anchor)
        .interactable(false)
        .show(ctx, |ui| {
            egui::Frame::NONE
                .fill(egui::Color32::from_rgba_unmultiplied(26, 28, 34, 235))
                .stroke(egui::Stroke::new(1.0, border))
                .corner_radius(4)
                .inner_margin(egui::Margin::same(6))
                .show(ui, |ui| {
                    ui.set_max_width(420.0);
                    for line in lines {
                        ui.label(
                            egui::RichText::new(&line.text)
                                .size(13.0)
                                .color(line.color),
                        );
                    }
                });
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rasterize_svg_texture_renders_text() {
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1000 1000">
            <text x="500" y="500" text-anchor="middle" font-family="Arial, Helvetica, sans-serif"
                font-size="200" font-weight="bold" fill="#ff8800">ORIGAMI</text>
        </svg>"##;
        let tex = rasterize_svg_texture(svg).unwrap();
        assert_eq!(tex.viewbox, (1000.0, 1000.0));
        assert_eq!(tex.width, TEXTURE_MAX_EDGE as u32);
        assert_eq!(tex.height, TEXTURE_MAX_EDGE as u32);
        assert_eq!(tex.pixels.len(), (tex.width * tex.height * 4) as usize);
        // 文字应产生非空 alpha 像素（系统字体已加载）。
        let opaque = tex.pixels.chunks_exact(4).filter(|p| p[3] > 0).count();
        assert!(opaque > 0, "文字应光栅化为非空像素");
    }

    #[test]
    fn render_simple_svg() {
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10">
            <rect x="0" y="0" width="10" height="10" fill="#ff0000"/>
        </svg>"##;
        let img = render_svg(svg, 20, 20).unwrap();
        assert_eq!(img.width, 20);
        assert_eq!(img.height, 20);
        assert_eq!(img.pixels.len(), 20 * 20 * 4);
        // 中心像素应为红色（premultiplied，alpha=255）。
        let idx = (10 * 20 + 10) * 4;
        assert_eq!(img.pixels[idx], 255);
        assert_eq!(img.pixels[idx + 1], 0);
        assert_eq!(img.pixels[idx + 2], 0);
        assert_eq!(img.pixels[idx + 3], 255);
    }

    #[test]
    fn render_svg_keeps_solid_fill_color() {
        // 非纯色实心填充（含文字）不应被细线增益洗白：#ff8800 乘 8 会变黄/白，
        // 修复后应保留原色（允许 1px 膨胀带来的边缘影响，取内部像素）。
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100">
            <rect x="10" y="10" width="80" height="80" fill="#ff8800" opacity="0.9"/>
            <text x="50" y="60" text-anchor="middle" font-family="Arial, sans-serif"
                font-size="30" fill="#22aa66">OK</text>
        </svg>"##;
        let img = render_svg(svg, 200, 200).unwrap();
        // 矩形内部靠近角落（避开文字）的像素：#ff8800 × 0.9 premultiplied ≈ (230,122,0,230)。
        let idx = (40 * 200 + 40) * 4;
        let (r, g, b, a) = (
            img.pixels[idx],
            img.pixels[idx + 1],
            img.pixels[idx + 2],
            img.pixels[idx + 3],
        );
        assert!((r as i32 - 230).abs() <= 3, "红色通道应保留橙色，实际 {r}");
        assert!((g as i32 - 122).abs() <= 3, "绿色通道应保留橙色，实际 {g}");
        assert_eq!(b, 0, "蓝色通道应为 0");
        assert!((a as i32 - 230).abs() <= 3, "alpha 应保持 0.9，实际 {a}");
    }

    #[test]
    fn render_transparent_background() {
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10">
            <circle cx="5" cy="5" r="2" fill="#0000ff"/>
        </svg>"##;
        let img = render_svg(svg, 10, 10).unwrap();
        // 角落透明（alpha=0）。
        assert_eq!(img.pixels[3], 0);
    }

    #[test]
    fn invalid_svg() {
        let err = render_svg(b"not an svg", 10, 10).unwrap_err();
        assert!(err.contains("SVG 解析失败"));
    }

    #[test]
    fn zero_size_rejected() {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"/>"#;
        assert!(render_svg(svg, 0, 10).is_err());
    }

    #[test]
    fn render_svg_keeps_aspect_ratio() {
        // 20x10 的红色矩形渲染到 40x40：等比缩放后为 40x20，上下各留 10px 透明；
        // 细线加粗（膨胀半径 1px）后上下边界各外扩 1px。
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 10">
            <rect x="0" y="0" width="20" height="10" fill="#ff0000"/>
        </svg>"##;
        let img = render_svg(svg, 40, 40).unwrap();
        let alpha = |x: usize, y: usize| img.pixels[(y * 40 + x) * 4 + 3];
        assert_eq!(alpha(20, 0), 0);
        assert_eq!(alpha(20, 8), 0);
        assert_eq!(alpha(20, 9), 255);
        assert_eq!(alpha(20, 30), 255);
        assert_eq!(alpha(20, 31), 0);
        assert_eq!(alpha(20, 39), 0);
    }

    #[test]
    fn render_svg_thickens_thin_lines() {
        // 1000 viewBox 里 stroke-width=2 的横线缩到 100px 只有 0.2px 宽，
        // 加粗后应变成约 3px 宽且中心不透明度明显提高。
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1000 1000">
            <line x1="0" y1="500" x2="1000" y2="500" stroke="#ff0000" stroke-width="2"/>
        </svg>"##;
        let img = render_svg(svg, 100, 100).unwrap();
        let alpha = |x: usize, y: usize| img.pixels[(y * 100 + x) * 4 + 3];
        let covered_rows = (0..100).filter(|&y| alpha(50, y) > 0).count();
        assert!(covered_rows >= 3, "加粗后应覆盖至少 3 行，实际 {covered_rows}");
        let center_row = (0..100)
            .max_by_key(|&y| alpha(50, y))
            .expect("应能找到最大 alpha 行");
        assert!(
            alpha(50, center_row) >= 128,
            "细线加粗后中心 alpha 应足够高，实际 {}",
            alpha(50, center_row)
        );
        // 线条两侧远处仍保持透明。
        assert_eq!(alpha(50, 0), 0);
        assert_eq!(alpha(50, 99), 0);
        // 颜色保持红色（premultiplied：绿 / 蓝仍为 0）。
        let idx = (center_row * 100 + 50) * 4;
        assert_eq!(img.pixels[idx + 1], 0);
        assert_eq!(img.pixels[idx + 2], 0);
        assert!(img.pixels[idx] > 0);
    }

    #[test]
    fn hover_nearest_crease_and_steps_lines() {
        use origami_core::types::{Step, Vec3};

        let content = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(200.0, 200.0));
        let size = (100.0, 100.0);
        let make = |id: i32, a: (f32, f32), b: (f32, f32), steps: Vec<Step>| Crease {
            id,
            crease_type: CreaseType::Mountain,
            a: Vec3 { x: a.0, y: a.1, z: 0.0 },
            b: Vec3 { x: b.0, y: b.1, z: 0.0 },
            steps,
        };
        let creases = vec![
            make(
                0,
                (0.0, 50.0),
                (100.0, 50.0),
                vec![
                    Step {
                        step_no: 1,
                        value: 0.5,
                        angle_deg: 90.0,
                    },
                    Step {
                        step_no: 3,
                        value: -0.25,
                        angle_deg: 45.0,
                    },
                ],
            ),
            make(1, (50.0, 0.0), (50.0, 100.0), Vec::new()),
        ];
        // 逻辑坐标 y 向上 → 显示坐标 y 向下：横折痕 y=50 在显示 y=100。
        assert_eq!(
            nearest_crease_index(size, content, egui::pos2(40.0, 103.0), &creases),
            Some(0)
        );
        // 竖折痕 x=50 → 显示 x=100。
        assert_eq!(
            nearest_crease_index(size, content, egui::pos2(102.0, 20.0), &creases),
            Some(1)
        );
        // 远离所有折痕 → 无命中。
        assert_eq!(
            nearest_crease_index(size, content, egui::pos2(170.0, 170.0), &creases),
            None
        );

        let lines = build_hover_lines(&creases[0], 0.5, Some(1));
        assert!(lines[0].text.contains("折痕 #0"));
        assert!(lines[0].text.contains("山折"));
        assert!(lines[0].text.contains("opacity 0.50"));
        // 步 1 是当前步 → 主动；带符号目标角 + 角度值。
        assert!(lines[1].text.contains("步 1"));
        assert!(lines[1].text.contains("+0.50"));
        assert!(lines[1].text.contains("90°"));
        assert!(lines[1].text.contains("主动"));
        // 步 3 不是当前步 → 从动；负值 = 山折。
        assert!(lines[2].text.contains("步 3"));
        assert!(lines[2].text.contains("-0.25"));
        assert!(lines[2].text.contains("45°"));
        assert!(lines[2].text.contains("从动"));

        let empty = build_hover_lines(&creases[1], 1.0, Some(1));
        assert!(empty[1].text.contains("无 data-steps"));
    }

    #[test]
    fn display_to_logical_inverts_display_mapping_and_picks_face() {
        let content = egui::Rect::from_min_size(egui::pos2(10.0, 20.0), egui::vec2(200.0, 100.0));
        let size = (100.0, 100.0);
        let logical = (25.0, 75.0);
        let display = logical_to_display(logical, size, content);
        let back = display_to_logical(display, size, content).unwrap();
        assert!((back.0 - logical.0).abs() < 1e-3 && (back.1 - logical.1).abs() < 1e-3);

        let triangle = [[0.0, 0.0], [100.0, 0.0], [0.0, 100.0]];
        assert!(point_in_triangle((10.0, 10.0), triangle));
        assert!(point_in_triangle((0.0, 0.0), triangle));
        assert!(!point_in_triangle((80.0, 80.0), triangle));
    }

    #[test]
    fn build_pick_panels_merges_non_crease_triangles_and_splits_on_crease() {
        use origami_core::types::{Face, Vec3};

        let v = |x: f32, y: f32| Vec3 { x, y, z: 0.0 };
        let face = |id: i32, a: (f32, f32), b: (f32, f32), c: (f32, f32)| Face {
            id,
            vertices: [v(a.0, a.1), v(b.0, b.1), v(c.0, c.1)],
            crease_ids: Vec::new(),
            decor_ids: Vec::new(),
        };
        // 两个三角形共享斜边 (1,0)-(0,1)，拼成视觉上的一个正方形面板。
        let faces = vec![
            face(0, (0.0, 0.0), (1.0, 0.0), (0.0, 1.0)),
            face(1, (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)),
        ];
        let pattern = |creases: Vec<Crease>| CreasePattern {
            faces: faces.clone(),
            creases,
            cuts: Vec::new(),
            decorations: Vec::new(),
            vertex_count: 4,
            n: 0,
        };

        let panels = build_pick_panels(&pattern(Vec::new()));
        assert_eq!(panels.len(), 1);
        assert_eq!(panels[0].face_ids, vec![0, 1]);

        let crease = Crease {
            id: 0,
            crease_type: CreaseType::Valley,
            a: v(1.0, 0.0),
            b: v(0.0, 1.0),
            steps: Vec::new(),
        };
        let panels = build_pick_panels(&pattern(vec![crease]));
        assert_eq!(panels.len(), 2);
    }
}
