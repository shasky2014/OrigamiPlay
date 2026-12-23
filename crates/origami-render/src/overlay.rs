//! 通用 overlay 基础设施（契约 03 §3.3 / §1.6）。
//!
//! 本模块只放与具体内容无关的通用工具，具体悬浮组件一个组件一个文件
//! （如 `svg_overlay.rs` 的 [`crate::SvgOverlay`]，后续球轴 / 参数面板 / 日志面板 /
//! 播放条各自独立成文件），组件内部复用这里的工具：
//!
//! - [`View2d`]：2D 逻辑坐标 ↔ 显示坐标映射（等比居中 contain）；
//! - [`overlay_window`]：通用 egui 悬浮框（无标题栏、可拖拽移动、可拖边角缩放）；
//! - [`paint_checkerboard`]：透明底棋盘格（无边框线，配色随 [`UiTheme`] 切换）。
//!
//! 依赖规则（04 §5.2）：允许依赖 `egui`（纯 UI 布局 / 绘制，不含窗口系统集成），
//! 禁止依赖 `origami-app` / winit 等窗口系统。
//!
//! 坐标约定（01「坐标约定」）：2D 逻辑坐标 +x 向右、+y 向上，原点在 viewBox 左下角；
//! 显示坐标（像素 / egui）+x 向右、+y 向下。

/// 2D 视图变换：把 2D 逻辑坐标（+x 向右、+y 向上，原点在左下角）
/// 映射到显示矩形（显示坐标 +x 向右、+y 向下，原点在显示矩形左上角）。
///
/// 等比缩放并居中（contain），保证内容不变形。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct View2d {
    /// 显示矩形左上角（显示坐标）。
    origin: (f32, f32),
    /// 逻辑内容尺寸（如 SVG viewBox 宽高）。
    content: (f32, f32),
    /// 逻辑单位 → 显示像素的等比缩放。
    scale: f32,
    /// 逻辑内容左上角在显示矩形内的留白偏移（像素）。
    offset: (f32, f32),
}

impl View2d {
    /// 把逻辑尺寸 `content` 等比居中适配进显示矩形 `[origin, origin + dst_size]`。
    pub fn fit(origin: (f32, f32), dst_size: (f32, f32), content: (f32, f32)) -> Self {
        let cw = content.0.max(1e-6);
        let ch = content.1.max(1e-6);
        let scale = (dst_size.0 / cw).min(dst_size.1 / ch).max(0.0);
        let offset = (
            (dst_size.0 - cw * scale) * 0.5,
            (dst_size.1 - ch * scale) * 0.5,
        );
        Self {
            origin,
            content,
            scale,
            offset,
        }
    }

    /// 逻辑坐标（y 向上）→ 显示坐标（y 向下）。
    pub fn logical_to_screen(&self, p: (f32, f32)) -> (f32, f32) {
        (
            self.origin.0 + self.offset.0 + p.0 * self.scale,
            self.origin.1 + self.offset.1 + (self.content.1 - p.1) * self.scale,
        )
    }

    /// 显示坐标（y 向下）→ 逻辑坐标（y 向上）。
    pub fn screen_to_logical(&self, s: (f32, f32)) -> (f32, f32) {
        let inv = 1.0 / self.scale.max(1e-6);
        (
            (s.0 - self.origin.0 - self.offset.0) * inv,
            self.content.1 - (s.1 - self.origin.1 - self.offset.1) * inv,
        )
    }

    /// 逻辑内容在显示矩形内的绘制区域：(左上角显示坐标, 尺寸)。
    pub fn content_rect(&self) -> ((f32, f32), (f32, f32)) {
        (
            (self.origin.0 + self.offset.0, self.origin.1 + self.offset.1),
            (self.content.0 * self.scale, self.content.1 * self.scale),
        )
    }
}

/// 悬浮窗停靠锚点：应用窗口尺寸变化时，悬浮窗相对舞台的哪个角保持固定。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlayAnchor {
    /// 固定左上角（默认）：距左边 / 上边保持偏移。
    TopLeft,
    /// 固定右上角：距右边 / 上边保持偏移。
    TopRight,
    /// 固定顶部居中：水平方向以窗口中心为基准，竖直方向距顶部保持偏移。
    TopCenter,
    /// 固定左下角：距左边 / 下边保持偏移。
    BottomLeft,
    /// 固定右下角：距右边 / 下边保持偏移。
    BottomRight,
}

impl Default for OverlayAnchor {
    fn default() -> Self {
        Self::TopLeft
    }
}

impl OverlayAnchor {
    /// 由舞台区域、相对锚点的偏移量、悬浮窗尺寸计算实际位置。
    pub fn position(self, stage: egui::Rect, offset: egui::Vec2, size: egui::Vec2) -> egui::Pos2 {
        let x = match self {
            Self::TopLeft | Self::BottomLeft => stage.left() + offset.x,
            Self::TopRight | Self::BottomRight => stage.right() - offset.x - size.x,
            Self::TopCenter => stage.center().x - size.x * 0.5 + offset.x,
        };
        let y = match self {
            Self::TopLeft | Self::TopRight | Self::TopCenter => stage.top() + offset.y,
            Self::BottomLeft | Self::BottomRight => stage.bottom() - offset.y - size.y,
        };
        egui::pos2(x, y)
    }

    /// 由当前悬浮窗矩形反算它相对锚点的偏移量（用于保留用户拖动后的位置）。
    pub fn offset_of(self, stage: egui::Rect, rect: egui::Rect) -> egui::Vec2 {
        let dx = match self {
            Self::TopLeft | Self::BottomLeft => rect.min.x - stage.left(),
            Self::TopRight | Self::BottomRight => stage.right() - rect.max.x,
            Self::TopCenter => rect.center().x - stage.center().x,
        };
        let dy = match self {
            Self::TopLeft | Self::TopRight | Self::TopCenter => rect.min.y - stage.top(),
            Self::BottomLeft | Self::BottomRight => stage.bottom() - rect.max.y,
        };
        egui::vec2(dx, dy)
    }
}

/// 悬浮窗交互配置：控制用户能否调整该 overlay 的 xywh，以及停靠锚点。
///
/// 组件在自己文件顶部放一个配置常量即可：
/// - [`OverlayConfig::DEFAULT`]：可拖拽移动 + 可拖边角缩放（用户可自由调整 xywh）；
/// - [`OverlayConfig::FIXED`]：完全固定位置与尺寸（如不允许用户调整的组件）；
/// - [`OverlayConfig::MOVE_ONLY`]：只允许拖拽移动，尺寸固定；
/// - [`OverlayConfig::RESIZE_ONLY`]：只允许缩放，位置固定；
/// - 用 [`OverlayConfig::with_anchor`] 指定停靠角（左上 / 右上 / 左下 / 右下），
///   应用窗口缩放时悬浮窗会跟随该角保持偏移固定。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OverlayConfig {
    /// 是否允许用户拖拽移动（false 时位置固定）。
    pub movable: bool,
    /// 是否允许用户拖动边角缩放（false 时尺寸固定）。
    pub resizable: bool,
    /// 停靠锚点：应用窗口变化时相对舞台哪个角保持固定。
    pub anchor: OverlayAnchor,
}

impl OverlayConfig {
    /// 可拖拽移动 + 可缩放（默认，用户可调整 xywh）。
    pub const DEFAULT: Self = Self {
        movable: true,
        resizable: true,
        anchor: OverlayAnchor::TopLeft,
    };
    /// 完全固定：不可拖拽、不可缩放。
    pub const FIXED: Self = Self {
        movable: false,
        resizable: false,
        anchor: OverlayAnchor::TopLeft,
    };
    /// 仅可拖拽移动，尺寸固定。
    pub const MOVE_ONLY: Self = Self {
        movable: true,
        resizable: false,
        anchor: OverlayAnchor::TopLeft,
    };
    /// 仅可缩放，位置固定。
    pub const RESIZE_ONLY: Self = Self {
        movable: false,
        resizable: true,
        anchor: OverlayAnchor::TopLeft,
    };

    /// 指定停靠锚点（如 `OverlayConfig::DEFAULT.with_anchor(OverlayAnchor::BottomLeft)`）。
    pub const fn with_anchor(mut self, anchor: OverlayAnchor) -> Self {
        self.anchor = anchor;
        self
    }

    /// 用户是否可调整该悬浮窗（可拖拽移动或可缩放尺寸）。
    /// 不可调整的固定组件（如 `OverlayConfig::FIXED` 的球轴）不参与布局持久化。
    pub const fn is_user_adjustable(&self) -> bool {
        self.movable || self.resizable
    }
}

impl Default for OverlayConfig {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// 默认悬浮框样式（主题描边 / 无内边距，内容贴边铺满）。
fn default_overlay_frame(ctx: &egui::Context) -> egui::Frame {
    let style = ctx.global_style();
    egui::Frame::window(&style)
        .inner_margin(0.0)
        .corner_radius(0)
        .stroke(egui::Stroke::NONE)
}

/// 通用悬浮窗（overlay）：无标题栏、无折叠箭头的浮动框，可拖拽整体移动、可拖边角缩放。
///
/// 所有 overlay 组件（2D 悬浮窗 / 球轴 / 参数面板 / 日志面板 / 播放条）统一复用它；
/// 内容由调用方通过 `add_contents` 填充，边框由内容自己画，内容直接贴边铺满。
/// 这是默认配置（[`OverlayConfig::DEFAULT`]）的快捷入口。
pub fn overlay_window<R>(
    ctx: &egui::Context,
    id: &str,
    default_pos: egui::Pos2,
    default_size: egui::Vec2,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> Option<egui::InnerResponse<Option<R>>> {
    overlay_window_custom(
        ctx,
        id,
        default_pos,
        default_size,
        default_overlay_frame(ctx),
        OverlayConfig::DEFAULT,
        add_contents,
    )
}

/// 同 [`overlay_window`]，但可指定交互配置（例如禁止用户拖拽 / 缩放）。
pub fn overlay_window_with_config<R>(
    ctx: &egui::Context,
    id: &str,
    default_pos: egui::Pos2,
    default_size: egui::Vec2,
    config: OverlayConfig,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> Option<egui::InnerResponse<Option<R>>> {
    overlay_window_custom(
        ctx,
        id,
        default_pos,
        default_size,
        default_overlay_frame(ctx),
        config,
        add_contents,
    )
}

/// 同 [`overlay_window`]，但允许自定义 `frame`（例如透明底直接叠在舞台上），使用默认交互配置。
pub fn overlay_window_with_frame<R>(
    ctx: &egui::Context,
    id: &str,
    default_pos: egui::Pos2,
    default_size: egui::Vec2,
    frame: egui::Frame,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> Option<egui::InnerResponse<Option<R>>> {
    overlay_window_custom(
        ctx,
        id,
        default_pos,
        default_size,
        frame,
        OverlayConfig::DEFAULT,
        add_contents,
    )
}

/// 悬浮窗锚定状态：相对锚点的偏移量 + 悬浮窗尺寸。
///
/// 偏移量是持久化保存的，只在用户拖动 / 缩放或内容自动改变尺寸时更新；
/// 应用窗口缩放（`stage` 变化）时偏移量保持不变，悬浮窗因此跟随锚点移动。
/// 注意：不能每帧用「上一帧矩形 - 当前 stage」反算偏移量，那样会把窗口缩放量
/// 吸收进偏移量里，表现成悬浮窗固定在绝对坐标、不随窗口缩放移动。
#[derive(Debug, Clone, Copy, PartialEq)]
struct OverlayAnchorState {
    offset: egui::Vec2,
    size: egui::Vec2,
}

impl OverlayAnchorState {
    /// 展示一帧后，根据本帧实际矩形决定下一帧使用的锚定状态；
    /// 返回 `(下一帧状态, 本帧是否用户正在拖动 / 缩放该悬浮窗)`。
    ///
    /// - `pointer_down == false` 且位置尺寸与目标一致：用户未调整，保持原偏移量；
    /// - `pointer_down == false` 但尺寸变了：内容自动撑大 / 缩小，保留偏移量、
    ///   更新尺寸，下一帧按新尺寸重新停靠锚点（不算用户调整）；
    /// - `pointer_down == true` 且与目标不一致：用户正在拖动 / 缩放，
    ///   按实际矩形反算偏移量与尺寸，保留用户调整后的结果（算用户调整）。
    ///
    /// 应用窗口缩放导致的锚点移动不算用户调整：此时按新舞台算出的目标矩形与
    /// 实际矩形一致（不会偏离目标），不会进入 `pointer_down` 分支。
    fn after_show(
        self,
        anchor: OverlayAnchor,
        stage: egui::Rect,
        actual: egui::Rect,
        pointer_down: bool,
    ) -> (Self, bool) {
        let target = egui::Rect::from_min_size(
            anchor.position(stage, self.offset, self.size),
            self.size,
        );
        let moved = (actual.min - target.min).length() > 0.5;
        let resized = (actual.size() - self.size).length() > 0.5;
        if !moved && !resized {
            return (self, false);
        }
        if pointer_down {
            (
                Self {
                    offset: anchor.offset_of(stage, actual),
                    size: actual.size(),
                },
                true,
            )
        } else if resized {
            (
                Self {
                    offset: self.offset,
                    size: actual.size(),
                },
                false,
            )
        } else {
            (self, false)
        }
    }
}

/// 最底层的通用悬浮窗：自定义 `frame` + 交互配置。
///
/// 所有经由此处创建的悬浮窗都会自动跟踪几何变化（拖动 / 缩放后的 xywh），
/// 通过 [`drain_overlay_geometry_events`] 统一取出写日志。
pub fn overlay_window_custom<R>(
    ctx: &egui::Context,
    id: &str,
    default_pos: egui::Pos2,
    default_size: egui::Vec2,
    frame: egui::Frame,
    config: OverlayConfig,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> Option<egui::InnerResponse<Option<R>>> {
    let area_id = egui::Id::unique(("origami-overlay", id));
    let stage = ctx.content_rect();
    // 停靠锚点定位：`default_pos` 表示相对锚点的偏移量（上下 / 左右边距）。
    // 偏移量持久化在 egui 数据里，每帧按当前舞台区域重新计算目标位置：
    // 应用窗口尺寸变化时偏移量不变，悬浮窗自动跟随锚点角移动；
    // 用户拖动 / 缩放后才更新偏移量（见 [`OverlayAnchorState::after_show`]）。
    let state_id = area_id.with("anchor-state");
    let state = ctx
        .data(|d| d.get_temp::<OverlayAnchorState>(state_id))
        .unwrap_or(OverlayAnchorState {
            offset: egui::vec2(default_pos.x, default_pos.y),
            size: default_size,
        });
    let target_pos = config.anchor.position(stage, state.offset, state.size);
    let pointer_down = ctx.input(|i| i.pointer.any_down());

    let mut content_rect = None;
    let response = egui::Window::new(id)
        .id(area_id)
        .title_bar(false)
        .movable(config.movable)
        .resizable(config.resizable)
        .collapsible(false)
        .default_pos(target_pos)
        .current_pos(target_pos)
        // 首次显示（egui 尚未记住尺寸）用锚定状态里的尺寸：启动恢复 layout.json 后
        // 首帧直接按保存的尺寸创建窗口。
        .default_size(state.size)
        .frame(frame)
        .show(ctx, |ui| {
            let out = add_contents(ui);
            content_rect = Some(ui.min_rect());
            out
        });

    if let Some(inner) = &response {
        let (next, user_adjusted) =
            state.after_show(config.anchor, stage, inner.response.rect, pointer_down);
        if next != state {
            ctx.data_mut(|d| d.insert_temp(state_id, next));
        }
        // 统一记录该悬浮窗本帧的内容区域几何（所有 overlay 组件自动生效）。
        // 只有用户拖动 / 缩放悬浮窗本身才计入"调整"事件；
        // 应用窗口缩放带动锚点跟随、内容自动尺寸变化不算调整，不写日志。
        if let Some(rect) = content_rect {
            track_overlay_geometry(ctx, id, rect, user_adjusted);
        }
        // 记录本帧悬浮窗外框，供相机交互判定指针是否在悬浮组件上（含缩放抓取边角）。
        register_overlay_hit_region(ctx, inner.response.rect, config.resizable);
    }
    response
}

/// 悬浮窗命中区域：相机交互判定"指针在悬浮组件上"用。
#[derive(Debug, Clone, Copy)]
struct OverlayHitRegion {
    /// 悬浮窗本体外框（最近一帧实际绘制的矩形）。
    outer: egui::Rect,
    /// 是否可缩放（可缩放时 egui 在窗口外侧额外扩展了缩放抓取热区）。
    resizable: bool,
}

/// 当前帧 / 上一帧的悬浮窗命中区域，按帧轮换（存放在 egui 临时数据里）。
#[derive(Debug, Default, Clone)]
struct OverlayHitRegions {
    last_frame: Vec<OverlayHitRegion>,
    this_frame: Vec<OverlayHitRegion>,
}

fn overlay_hit_regions_id() -> egui::Id {
    egui::Id::unique("origami-overlay-hit-regions")
}

/// 开始新一帧的悬浮窗命中记录：把上一帧结果轮换为 `last_frame` 并清空当前帧。
///
/// 相机交互在悬浮窗绘制之前判定，读取的是上一帧实际绘制的矩形；
/// 隐藏的悬浮窗不再登记，下一帧自动从命中集合里消失。
pub fn begin_overlay_hit_frame(ctx: &egui::Context) {
    ctx.data_mut(|d| {
        let state = d.get_temp_mut_or_default::<OverlayHitRegions>(overlay_hit_regions_id());
        state.last_frame = std::mem::take(&mut state.this_frame);
    });
}

/// 登记当前帧某个悬浮窗的命中区域（由 [`overlay_window_custom`] 每帧绘制后调用）。
fn register_overlay_hit_region(ctx: &egui::Context, outer: egui::Rect, resizable: bool) {
    ctx.data_mut(|d| {
        let state = d.get_temp_mut_or_default::<OverlayHitRegions>(overlay_hit_regions_id());
        state.this_frame.push(OverlayHitRegion { outer, resizable });
    });
}

/// 指针是否落在某个悬浮窗上（上一帧实际矩形 + egui 缩放抓取热区）。
///
/// egui 的 `Window` 缩放手柄热区比窗口本体大（边 / 角外扩），按下落在窗口外侧
/// 紧贴边角的位置仍会开始缩放悬浮窗；此时 `Context::layer_id_at` 命中不到窗口，
/// 这里按相同几何把抓取边角也算作"在悬浮组件上"，避免缩放悬浮窗时同时旋转舞台。
pub fn overlay_hit(ctx: &egui::Context, pos: egui::Pos2) -> bool {
    let regions = ctx.data(|d| d.get_temp::<OverlayHitRegions>(overlay_hit_regions_id()));
    let Some(regions) = regions else {
        return false;
    };
    let (side, corner) = {
        let style = ctx.global_style();
        let interaction = &style.interaction;
        (
            interaction.resize_grab_radius_side,
            interaction.resize_grab_radius_corner,
        )
    };
    regions
        .last_frame
        .iter()
        .any(|region| region_contains(region, pos, side, corner))
}

/// 单个悬浮窗的命中判定：本体矩形外，可缩放时再包含侧边外扩（`side`）与四角方块热区（`corner`）。
fn region_contains(region: &OverlayHitRegion, pos: egui::Pos2, side: f32, corner: f32) -> bool {
    if region.outer.contains(pos) {
        return true;
    }
    if !region.resizable {
        return false;
    }
    if region.outer.expand(side).contains(pos) {
        return true;
    }
    if corner <= 0.0 {
        return false;
    }
    let corner_size = egui::vec2(2.0 * corner, 2.0 * corner);
    [
        region.outer.left_top(),
        region.outer.right_top(),
        region.outer.left_bottom(),
        region.outer.right_bottom(),
    ]
    .into_iter()
    .any(|center| egui::Rect::from_center_size(center, corner_size).contains(pos))
}

/// 悬浮窗几何（显示坐标，逻辑像素）：左上角 `(x, y)` + 宽高 `(w, h)`。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OverlayRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl OverlayRect {
    /// 由 egui 矩形转换。
    pub fn from_egui(rect: egui::Rect) -> Self {
        Self {
            x: rect.min.x,
            y: rect.min.y,
            w: rect.width(),
            h: rect.height(),
        }
    }

    /// 日志用统一格式：`x=.. y=.. w=.. h=..`（取整到逻辑像素）。
    pub fn format_xywh(&self) -> String {
        format!(
            "x={:.0} y={:.0} w={:.0} h={:.0}",
            self.x.round(),
            self.y.round(),
            self.w.round(),
            self.h.round()
        )
    }

    /// 转为 egui 矩形（显示坐标逻辑像素）。
    pub fn to_egui(&self) -> egui::Rect {
        egui::Rect::from_min_size(egui::pos2(self.x, self.y), egui::vec2(self.w, self.h))
    }
}

/// overlay id → 该组件的交互配置（直接引用各组件自己的 `*_CONFIG` 常量，
/// 改配置只需改组件文件）。未知 id 返回 `OverlayConfig::FIXED`。
pub fn overlay_config(id: &str) -> OverlayConfig {
    match id {
        "original-2d" => crate::svg_overlay::SVG_OVERLAY_CONFIG,
        "gizmo-ball" => crate::gizmo::GIZMO_CONFIG,
        "play-bar" => crate::play_bar::PLAY_BAR_CONFIG,
        "param-panel" => crate::param_panel::PARAM_PANEL_CONFIG,
        "log-panel" => crate::log_panel::LOG_PANEL_CONFIG,
        _ => OverlayConfig::FIXED,
    }
}

/// overlay id → 该组件默认停靠锚点（启动恢复 `layout.json` 布局时，把保存的绝对矩形
/// 换算回相对锚点偏移）。直接取自 [`overlay_config`]。
pub fn overlay_default_anchor(id: &str) -> OverlayAnchor {
    overlay_config(id).anchor
}

/// overlay id → 该组件的默认尺寸（逻辑像素宽, 高）。
///
/// 用于 `MOVE_ONLY` 的面板：恢复布局时忽略 `layout.json` 中的 `w, h`，
/// 始终使用代码中的默认尺寸（这些面板不允许用户缩放，尺寸由代码控制）。
/// 未知 id 返回 `None`。
pub fn overlay_default_size(id: &str) -> Option<(f32, f32)> {
    match id {
        "original-2d" => Some(crate::svg_overlay::SVG_OVERLAY_DEFAULT_SIZE),
        "gizmo-ball" => Some(crate::gizmo::GIZMO_DEFAULT_SIZE),
        "play-bar" => Some(crate::play_bar::PLAY_BAR_DEFAULT_SIZE),
        "param-panel" => Some(crate::param_panel::PARAM_PANEL_DEFAULT_SIZE),
        "log-panel" => Some(crate::log_panel::LOG_PANEL_DEFAULT_SIZE),
        _ => None,
    }
}

/// 取某个 overlay 当前的布局矩形（显示坐标逻辑像素，`x/y/w/h`）：
/// 优先最近一帧实际渲染出的几何；若悬浮窗处于隐藏状态（未渲染），则按已保存的
/// 锚定状态与当前舞台区域推算。供 view → save 写 `layout.json` 使用。
pub fn overlay_rect(ctx: &egui::Context, id: &str) -> Option<OverlayRect> {
    let tracked = ctx.data(|data| {
        data.get_temp::<OverlayGeometryLogState>(overlay_geometry_state_id())?
            .trackers
            .get(id)?
            .last
    });
    if tracked.is_some() {
        return tracked;
    }
    let area_id = egui::Id::unique(("origami-overlay", id));
    let state = ctx.data(|d| d.get_temp::<OverlayAnchorState>(area_id.with("anchor-state")))?;
    let anchor = overlay_default_anchor(id);
    let stage = ctx.content_rect();
    let pos = anchor.position(stage, state.offset, state.size);
    Some(OverlayRect {
        x: pos.x,
        y: pos.y,
        w: state.size.x,
        h: state.size.y,
    })
}

/// 用保存的绝对矩形（显示坐标逻辑像素）设置某个 overlay 的位置与尺寸：
/// 启动恢复 `layout.json` 时调用（须在任何 overlay 首次显示之前、`ctx.content_rect()`
/// 有效之后）。按该 overlay 的锚点把绝对矩形换算回相对偏移量，之后照常按锚点停靠、
/// 应用窗口缩放时跟随锚点移动。
pub fn set_overlay_rect(ctx: &egui::Context, id: &str, rect: OverlayRect) {
    let area_id = egui::Id::unique(("origami-overlay", id));
    let anchor = overlay_default_anchor(id);
    let stage = ctx.content_rect();
    let actual = rect.to_egui();
    let state = OverlayAnchorState {
        offset: anchor.offset_of(stage, actual),
        size: actual.size(),
    };
    ctx.data_mut(|d| d.insert_temp(area_id.with("anchor-state"), state));
}

/// 单个 overlay 的几何跟踪状态（内部使用）。
#[derive(Debug, Default, Clone)]
struct OverlayTracker {
    last: Option<OverlayRect>,
    pending: Option<OverlayRect>,
}

/// 所有 overlay 共用的几何日志状态，存放在 egui 临时数据里（按 overlay id 分别跟踪）。
#[derive(Debug, Default, Clone)]
struct OverlayGeometryLogState {
    trackers: std::collections::BTreeMap<String, OverlayTracker>,
    events: Vec<(String, OverlayRect)>,
}

fn overlay_geometry_state_id() -> egui::Id {
    egui::Id::unique("origami-overlay-geometry-log")
}

/// 更新某个 overlay 的几何：只有用户拖动 / 缩放悬浮窗本身才产生一次 xywh 变化事件
/// （拖动过程中只暂存，等鼠标松开且几何稳定后产生）；首帧只初始化基准，不产生事件。
///
/// `user_adjusted` 表示本帧悬浮窗矩形变化是否来自用户对它的拖动 / 缩放；
/// 应用窗口缩放带动锚点跟随产生的矩形变化会静默同步基准，不写调整日志。
fn track_overlay_geometry(ctx: &egui::Context, id: &str, rect: egui::Rect, user_adjusted: bool) {
    let current = OverlayRect::from_egui(rect);
    let pointer_down = ctx.input(|i| i.pointer.any_down());
    ctx.data_mut(|data| {
        let state = data.get_temp_mut_or_default::<OverlayGeometryLogState>(
            overlay_geometry_state_id(),
        );
        let tracker = state.trackers.entry(id.to_owned()).or_default();
        match tracker.last {
            None => tracker.last = Some(current),
            Some(last) if last != current => {
                if user_adjusted {
                    // 用户正在拖动 / 缩放：只暂存，等松手稳定后再产生一次事件。
                    tracker.pending = Some(current);
                } else if tracker.pending == Some(current) && !pointer_down {
                    // 拖动 / 缩放松手后的稳定帧：产生一次 xywh 变化事件。
                    tracker.last = Some(current);
                    tracker.pending = None;
                    state.events.push((id.to_owned(), current));
                } else if tracker.pending.is_some() {
                    // 拖动过程中的中间帧（指针未动 / 仍在按住）：继续暂存。
                    tracker.pending = Some(current);
                } else {
                    // 非用户调整（应用窗口缩放带动锚点跟随等）：静默更新基准，不写日志。
                    tracker.last = Some(current);
                }
            }
            _ => {}
        }
    });
}

/// 取出自上次调用以来所有 overlay 的几何调整事件：`(overlay id, xywh)`。
///
/// app 层每帧调用一次即可覆盖所有悬浮窗（2D SVG 悬浮窗、日志面板及后续组件），
/// 无需各组件自己维护跟踪状态。
pub fn drain_overlay_geometry_events(ctx: &egui::Context) -> Vec<(String, OverlayRect)> {
    ctx.data_mut(|data| {
        let state = data.get_temp_mut_or_default::<OverlayGeometryLogState>(
            overlay_geometry_state_id(),
        );
        std::mem::take(&mut state.events)
    })
}

/// overlay id → 日志中的显示名称（新增 overlay 组件时在这里登记名称）。
pub fn overlay_display_name(id: &str) -> &str {
    match id {
        "original-2d" => "2D SVG 悬浮窗",
        "gizmo-ball" => "球轴",
        "play-bar" => "播放控制条",
        "param-panel" => "参数面板",
        "log-panel" => "日志面板",
        other => other,
    }
}

/// 在给定矩形绘制棋盘格背景（契约 03 §1.3：SVG 透明区域显示棋盘格）。
///
/// - `palette`：颜色（随 UI 主题黑 / 白切换）；
/// - `cell`：格子边长（逻辑像素），由组件传入以便调整默认大小。
///
/// 不额外画边框线，棋盘格直接铺到边缘（黑 / 白主题都不需要边框颜色）。
pub fn paint_checkerboard(
    ui: &egui::Ui,
    rect: egui::Rect,
    palette: &OverlayPalette,
    cell: f32,
) {
    let cell = cell.max(1.0);
    let mut y = rect.min.y;
    let mut row = 0usize;
    while y < rect.max.y {
        let h = (rect.max.y - y).min(cell);
        let mut x = rect.min.x;
        let mut col = 0usize;
        while x < rect.max.x {
            let w = (rect.max.x - x).min(cell);
            let color = if (row + col) % 2 == 0 {
                palette.checker_light
            } else {
                palette.checker_dark
            };
            ui.painter().rect_filled(
                egui::Rect::from_min_max(
                    egui::pos2(x, y),
                    egui::pos2(x + w, y + h),
                ),
                0,
                color,
            );
            x += w;
            col += 1;
        }
        y += h;
        row += 1;
    }
}

/// 棋盘格默认格子边长（逻辑像素），供需要默认值的调用方复用。
pub const DEFAULT_CHECKERBOARD_CELL: f32 = 12.0;

/// UI 主题（02 §7.2：黑 / 白）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UiTheme {
    /// 白色主题（浅色界面）。
    #[default]
    White,
    /// 黑色主题（深色界面）。
    Black,
}

/// overlay 组件配色（随 UI 主题切换）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OverlayPalette {
    /// 棋盘格亮格。
    pub checker_light: egui::Color32,
    /// 棋盘格暗格。
    pub checker_dark: egui::Color32,
    /// 占位提示文字。
    pub placeholder_text: egui::Color32,
}

impl UiTheme {
    /// 应用到 egui 视觉风格（窗口 / 对话框 / 悬浮框等界面元素配色）。
    pub fn apply_egui(self, ctx: &egui::Context) {
        let visuals = match self {
            UiTheme::White => egui::Visuals::light(),
            UiTheme::Black => egui::Visuals::dark(),
        };
        ctx.set_visuals(visuals);
    }

    /// 3D 舞台清屏色（RGBA）。
    pub fn clear_color(self) -> [f32; 4] {
        match self {
            UiTheme::White => [0.92, 0.93, 0.95, 1.0],
            UiTheme::Black => [0.10, 0.10, 0.12, 1.0],
        }
    }

    /// overlay 配色：
    /// - 白主题：浅灰白棋盘格，干净不压色，黑 / 蓝 / 红等线色清晰；
    /// - 黑主题：中性亮灰棋盘格（比早期 176/142 更轻，不在深色舞台上"发重"）。
    pub fn overlay_palette(self) -> OverlayPalette {
        match self {
            UiTheme::White => OverlayPalette {
                checker_light: egui::Color32::from_rgb(246, 247, 249),
                checker_dark: egui::Color32::from_rgb(228, 230, 234),
                placeholder_text: egui::Color32::from_rgb(110, 114, 124),
            },
            UiTheme::Black => OverlayPalette {
                checker_light: egui::Color32::from_rgb(208, 212, 220),
                checker_dark: egui::Color32::from_rgb(186, 190, 199),
                placeholder_text: egui::Color32::from_gray(160),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn view2d_maps_logical_y_up() {
        // 1000x1000 逻辑内容适配进 480x360 显示矩形：scale = 0.36，左右各留 60px。
        let view = View2d::fit((0.0, 0.0), (480.0, 360.0), (1000.0, 1000.0));
        let ((min_x, min_y), (w, h)) = view.content_rect();
        assert!((min_x - 60.0).abs() < 1e-3);
        assert!(min_y.abs() < 1e-3);
        assert!((w - 360.0).abs() < 1e-3);
        assert!((h - 360.0).abs() < 1e-3);

        // 逻辑原点（左下角）→ 显示区域左下角；逻辑 y 增大 → 显示 y 减小（向上）。
        let bottom_left = view.logical_to_screen((0.0, 0.0));
        let top_right = view.logical_to_screen((1000.0, 1000.0));
        assert!((bottom_left.0 - 60.0).abs() < 1e-3);
        assert!((bottom_left.1 - 360.0).abs() < 1e-3);
        assert!((top_right.0 - 420.0).abs() < 1e-3);
        assert!(top_right.1.abs() < 1e-3);

        // 逆变换往返一致。
        let (lx, ly) = view.screen_to_logical((240.0, 180.0));
        assert!((lx - 500.0).abs() < 1e-3);
        assert!((ly - 500.0).abs() < 1e-3);
    }

    #[test]
    fn overlay_anchor_keeps_corner_offset_on_stage_resize() {
        let size = egui::vec2(100.0, 50.0);
        let offset = egui::vec2(12.0, 16.0);

        // 左下角锚点：窗口变大后仍距左边 12、距下边 16。
        let small = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        let large = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1280.0, 800.0));
        let pos_small = OverlayAnchor::BottomLeft.position(small, offset, size);
        assert_eq!(pos_small, egui::pos2(12.0, 600.0 - 16.0 - 50.0));
        let pos_large = OverlayAnchor::BottomLeft.position(large, offset, size);
        assert_eq!(pos_large, egui::pos2(12.0, 800.0 - 16.0 - 50.0));

        // 右下角锚点 + 反算偏移量往返一致。
        let target = OverlayAnchor::BottomRight.position(large, offset, size);
        let rect = egui::Rect::from_min_size(target, size);
        assert_eq!(rect.size(), size);
        let back = OverlayAnchor::BottomRight.offset_of(large, rect);
        assert!((back.x - offset.x).abs() < 1e-3 && (back.y - offset.y).abs() < 1e-3);
    }

    #[test]
    fn overlay_anchor_state_follows_stage_resize_keeps_user_drag() {
        let anchor = OverlayAnchor::BottomLeft;
        let state = OverlayAnchorState {
            offset: egui::vec2(12.0, 12.0),
            size: egui::vec2(420.0, 200.0),
        };
        let small = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        let large = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1280.0, 800.0));

        // 窗口放大：按新舞台算出目标位置，本帧矩形 = 目标矩形，未拖动 →
        // 状态不变，且不算用户调整（不写调整日志）。
        let target_large = anchor.position(large, state.offset, state.size);
        let rect_large = egui::Rect::from_min_size(target_large, state.size);
        let (next, adjusted) = state.after_show(anchor, large, rect_large, false);
        assert_eq!(next, state, "窗口缩放不应改写偏移量");
        assert!(!adjusted, "窗口缩放不应记为用户调整");
        // 下一帧按同一偏移量重新定位，左下角间距保持不变。
        assert_eq!(target_large, egui::pos2(12.0, 800.0 - 12.0 - 200.0));

        // 用户拖动（指针按下 + 矩形偏离目标）→ 更新偏移量，保留用户位置，算用户调整。
        let dragged = rect_large.translate(egui::vec2(40.0, -50.0));
        let (next, adjusted) = state.after_show(anchor, large, dragged, true);
        assert!(adjusted);
        assert_eq!(next.size, state.size);
        let relaid = egui::Rect::from_min_size(
            anchor.position(large, next.offset, next.size),
            next.size,
        );
        assert!((relaid.min - dragged.min).length() < 1.0);

        // 小窗口下的旧矩形不应污染偏移量（未按下指针且位置未相对目标漂移）。
        let small_target = anchor.position(small, state.offset, state.size);
        let small_rect = egui::Rect::from_min_size(small_target, state.size);
        let (next, adjusted) = state.after_show(anchor, small, small_rect, false);
        assert_eq!(next, state);
        assert!(!adjusted);
    }

    #[test]
    fn overlay_anchor_top_center_keeps_horizontal_center() {
        let size = egui::vec2(320.0, 44.0);
        let offset = egui::vec2(0.0, 8.0);
        let stage = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        let wide = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1280.0, 800.0));

        // 800 宽舞台：320 宽播放条水平居中（x = 240），距顶部 8。
        let pos = OverlayAnchor::TopCenter.position(stage, offset, size);
        assert_eq!(pos, egui::pos2(240.0, 8.0));
        // 反算偏移往返一致。
        let rect = egui::Rect::from_min_size(pos, size);
        let back = OverlayAnchor::TopCenter.offset_of(stage, rect);
        assert!((back.x - offset.x).abs() < 1e-3 && (back.y - offset.y).abs() < 1e-3);
        // 窗口变宽：水平方向仍居中（x = 480），距顶部不变。
        let pos_wide = OverlayAnchor::TopCenter.position(wide, offset, size);
        assert_eq!(pos_wide, egui::pos2(480.0, 8.0));
    }

    #[test]
    fn overlay_hit_includes_resize_grab_margins() {        let outer = egui::Rect::from_min_size(egui::pos2(100.0, 100.0), egui::vec2(120.0, 120.0));
        let resizable = OverlayHitRegion { outer, resizable: true };
        let fixed = OverlayHitRegion { outer, resizable: false };
        let side = 3.0;
        let corner = 10.0;

        // 本体矩形内命中。
        assert!(region_contains(&resizable, egui::pos2(150.0, 150.0), side, corner));
        // 侧边外侧 2px（窗口本体外、缩放边热区内）也命中，避免缩放同时转舞台。
        assert!(region_contains(&resizable, egui::pos2(98.0, 160.0), side, corner));
        // 角外侧：egui 角热区是以角点为心、边长 2*corner 的方块，斜向外 7px 仍命中。
        assert!(region_contains(&resizable, egui::pos2(93.0, 93.0), side, corner));
        // 远离窗口的空白处不命中。
        assert!(!region_contains(&resizable, egui::pos2(80.0, 160.0), side, corner));
        assert!(!region_contains(&resizable, egui::pos2(50.0, 50.0), side, corner));
        // 不可缩放（FIXED）的悬浮窗不扩展热区：本体外即不命中。
        assert!(region_contains(&fixed, egui::pos2(150.0, 150.0), side, corner));
        assert!(!region_contains(&fixed, egui::pos2(98.0, 160.0), side, corner));
        assert!(!region_contains(&fixed, egui::pos2(93.0, 93.0), side, corner));
    }
}
