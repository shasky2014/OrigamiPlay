//! 播放控制条悬浮组件（02 §1 / §5.2 / §8.1）。
//!
//! 舞台顶部居中：上一步 / 播放暂停 / 下一步 / 复位；始终显示（不在 view 菜单显隐控制内）。
//! 透明底（无背景框），仅鼠标悬停时显示一圈边框；只允许拖拽移动位置、不可缩放尺寸。
//! 本组件只负责绘制与回报按钮点击，不持有折叠状态；折叠解算完成后由 app
//! 根据 [`PlayBarResponse`] 驱动折叠进度 `p` 并决定播放 / 暂停文案。

use crate::overlay::{overlay_window_custom, OverlayAnchor, OverlayConfig, UiTheme};

/// 播放控制条默认尺寸（逻辑像素宽, 高），想改初始大小直接改这里。
pub(crate) const PLAY_BAR_DEFAULT_SIZE: (f32, f32) = (320.0, 44.0);
/// 播放条默认位置：相对顶部居中锚点的偏移（水平居中，距顶部偏移）。
const PLAY_BAR_DEFAULT_POS: (f32, f32) = (0.0, 8.0);
/// 播放条交互配置：只允许拖拽移动位置（不可缩放），停靠顶部居中
/// （应用窗口缩放时保持水平居中、距顶部偏移不变）。
pub(crate) const PLAY_BAR_CONFIG: OverlayConfig =
    OverlayConfig::MOVE_ONLY.with_anchor(OverlayAnchor::TopCenter);

/// 按钮尺寸（逻辑像素）与按钮间距。
const BUTTON_SIZE: (f32, f32) = (68.0, 28.0);
const BUTTON_GAP: f32 = 6.0;

/// 播放控制条交互结果：app 据此驱动折叠进度（折叠逻辑接入后接线）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PlayBarResponse {
    /// 本帧点击了「上一步」：`p` 跳到当前步起点，已在整数点则减 1，最小 0（02 §5.2）。
    pub prev_clicked: bool,
    /// 本帧点击了「下一步」：`p` 跳到下一步起点，已在整数点则加 1，最大 N（02 §5.2）。
    pub next_clicked: bool,
    /// 本帧点击了「播放 / 暂停」：切换播放状态（播放时 `p` 从当前连续推进到 N 后停止）。
    pub play_pause_clicked: bool,
    /// 本帧点击了「复位」：回到初始状态（`p = 0`、停止播放）；相机视角与手动指定的固定底面保持不变。
    pub reset_clicked: bool,
}

/// 播放控制条组件（一个组件一个文件）。
#[derive(Default)]
pub struct PlayBar;

impl PlayBar {
    pub fn new() -> Self {
        Self
    }

    /// 绘制播放控制条：顶部居中、透明底，四个按钮（上一步 / 播放暂停 / 下一步 / 复位）。
    ///
    /// `playing` 仅决定中间按钮显示「暂停」还是「播放」，播放状态由 app 持有。
    pub fn show(&mut self, ctx: &egui::Context, playing: bool, theme: UiTheme) -> PlayBarResponse {
        let default_pos = egui::pos2(PLAY_BAR_DEFAULT_POS.0, PLAY_BAR_DEFAULT_POS.1);
        let default_size = egui::vec2(PLAY_BAR_DEFAULT_SIZE.0, PLAY_BAR_DEFAULT_SIZE.1);
        let mut response = PlayBarResponse::default();

        // 透明底（无背景框），仅悬停时显示边框。
        overlay_window_custom(
            ctx,
            "play-bar",
            default_pos,
            default_size,
            egui::Frame::NONE,
            PLAY_BAR_CONFIG,
            |ui| {
                // 占满面板区域：拖拽移动与全局 xywh 记录覆盖整条。
                let (rect, _) =
                    ui.allocate_exact_size(ui.available_size(), egui::Sense::hover());
                let hovered = ui.rect_contains_pointer(rect);

                let size = egui::vec2(BUTTON_SIZE.0, BUTTON_SIZE.1);
                let total_width = size.x * 4.0 + BUTTON_GAP * 3.0;
                let x0 = rect.center().x - total_width * 0.5;
                let y0 = rect.center().y - size.y * 0.5;

                let button = |index: usize| {
                    egui::Rect::from_min_size(
                        egui::pos2(x0 + index as f32 * (size.x + BUTTON_GAP), y0),
                        size,
                    )
                };

                response.prev_clicked =
                    ui.put(button(0), egui::Button::new("上一步")).clicked();
                let play_label = if playing { "暂停" } else { "播放" };
                response.play_pause_clicked =
                    ui.put(button(1), egui::Button::new(play_label)).clicked();
                response.next_clicked =
                    ui.put(button(2), egui::Button::new("下一步")).clicked();
                response.reset_clicked = ui
                    .put(button(3), egui::Button::new("复位"))
                    .on_hover_text("恢复初始状态：折叠进度回到 0、停止播放（相机视角、固定底面与舞台缩放保持不变）")
                    .clicked();

                // 仅鼠标悬停在播放条上时显示边框，平时完全透明融进舞台。
                if hovered {
                    ui.painter().rect_stroke(
                        rect,
                        2,
                        egui::Stroke::new(1.0, border_color(theme)),
                        egui::StrokeKind::Inside,
                    );
                }
            },
        );

        response
    }
}

/// 悬停边框颜色（与日志面板一致，随 UI 主题黑 / 白切换）。
fn border_color(theme: UiTheme) -> egui::Color32 {
    match theme {
        UiTheme::White => egui::Color32::from_rgba_unmultiplied(40, 44, 52, 140),
        UiTheme::Black => egui::Color32::from_rgba_unmultiplied(220, 224, 232, 140),
    }
}
