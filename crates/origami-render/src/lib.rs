//! origami-render：把 `FoldState` 渲染为像素（契约 03 §3.3）。
//!
//! 依赖规则（04 §5.2）：只允许依赖 `origami-core` + wgpu（+ `resvg` 光栅化 + `egui` 纯 UI），
//! 禁止依赖 `origami-app` / 窗口系统。M6 需可编译 `wasm32`（WebGPU 后端）。
//!
//! 模块按组件拆分，一个组件一个文件：
//! - `stage.rs`：3D 舞台（轨道相机 + 网格地面）；
//! - `overlay.rs`：通用 overlay 基础设施（悬浮框 / 棋盘格 / 2D 坐标映射）；
//! - `svg_overlay.rs`：2D SVG 原图悬浮窗组件（`SvgOverlay` + `render_svg`）；
//! - `gizmo.rs`：球轴悬浮窗组件（相机朝向 + 复位按钮）；
//! - `play_bar.rs`：播放控制条悬浮组件（上一步 / 播放暂停 / 下一步）；
//! - `param_panel.rs`：参数面板悬浮组件（折叠程度 / 纸张配色 / 纸厚 / 复位窗口位置）；
//! - `log_panel.rs`：悬浮日志面板组件。

mod export;
mod gizmo;
mod log_panel;
mod overlay;
mod paper;
mod param_panel;
mod play_bar;
mod stage;
mod svg_overlay;

pub use export::{
    encode_gif, encode_mp4, export_frames, mp4_backend_info, ExportConfig, ExportFormat,
    ExportResolution, Frame,
};
pub use gizmo::{Gizmo, GizmoResponse};
pub use log_panel::LogPanel;
pub use paper::{model_scale, thickness_paper_units, MODEL_SPAN};
pub use overlay::{
    begin_overlay_hit_frame, drain_overlay_geometry_events, overlay_config, overlay_default_anchor,
    overlay_default_size, overlay_display_name, overlay_hit, overlay_rect, overlay_window,
    overlay_window_custom, overlay_window_with_config, overlay_window_with_frame,
    paint_checkerboard, set_overlay_rect, OverlayAnchor, OverlayConfig, OverlayPalette,
    OverlayRect, UiTheme, View2d, DEFAULT_CHECKERBOARD_CELL,
};
pub use param_panel::{ParamBaseState, ParamPanel, ParamPanelResponse, ParamValues};
pub use play_bar::{PlayBar, PlayBarResponse};
pub use origami_geometry::{
    build_grid_at_height, DEFAULT_GRID_HEIGHT, MAX_GRID_HEIGHT, MIN_GRID_HEIGHT,
};
pub use stage::{CameraBasis, OrbitCamera, Stage, MAX_ZOOM, MIN_ZOOM};
pub use svg_overlay::{
    rasterize_svg_texture, render_svg, RgbaImage, SvgOverlay, SvgOverlayResponse, SvgTexture,
};
