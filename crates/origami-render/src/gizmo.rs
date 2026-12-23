//! 球轴悬浮窗组件（02 §2 / §7.2 / §8.1）。
//!
//! 固定在舞台右上角：透明圆形底内用 X / Y / Z 三轴在屏幕平面的投影显示当前相机朝向
//! （类似坐标轴 / view cube），随相机旋转实时更新；圆内只给透明底色、无外部方框；
//! 方框内右上角放一个「↺」复位图标，把相机朝向恢复到默认视角（保留用户缩放）。
//! 只显示相机状态，不驱动折叠、不改变几何。

use egui::{Color32, FontId, Rect, Sense, Stroke, Vec2};

use crate::overlay::{overlay_window_custom, OverlayAnchor, OverlayConfig, UiTheme};
use crate::stage::OrbitCamera;

/// 球轴悬浮窗默认尺寸（逻辑像素宽, 高）。想改初始大小直接改这里。
pub(crate) const GIZMO_DEFAULT_SIZE: (f32, f32) = (112.0, 112.0);
/// 球轴默认位置：相对右上角锚点的偏移（距右边 / 上边，逻辑像素）。
const GIZMO_DEFAULT_POS: (f32, f32) = (40.0, 24.0);
/// 球轴交互配置：位置固定（不可拖拽 / 不可缩放），锚定右上角，
/// 应用窗口缩放时保持距右上角偏移不变。
pub(crate) const GIZMO_CONFIG: OverlayConfig = OverlayConfig::FIXED.with_anchor(OverlayAnchor::TopRight);

/// 复位图标按钮位置：相对球轴方框右上角的偏移（距右边 / 上边，逻辑像素）。
/// 想调整复位图标位置直接改这里（球轴本身位置 / 大小见上面 `GIZMO_DEFAULT_*`）。
const RESET_BUTTON_OFFSET: (f32, f32) = (-2.0, 88.0);
/// 复位图标按钮边长（逻辑像素，正方形，↺ 字符画在这个区域内）。
const RESET_BUTTON_SIZE: f32 = 24.0;

/// 球轴 X / Y / Z 轴颜色（红 / 绿 / 蓝，与舞台网格坐标轴配色一致）与标签。
const AXIS_COLORS: [Color32; 3] = [
    Color32::from_rgb(200, 84, 84),
    Color32::from_rgb(84, 176, 108),
    Color32::from_rgb(88, 124, 224),
];
const AXIS_LABELS: [&str; 3] = ["X", "Y", "Z"];
/// 世界坐标三轴方向（+x 右、+y 向屏幕内、+z 上）。
const AXIS_DIRS: [[f32; 3]; 3] = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

/// 球轴交互结果：app 据此执行相机复位并写日志。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GizmoResponse {
    /// 本帧点击了「复位」按钮。
    pub reset_clicked: bool,
}

/// 球轴悬浮窗组件（一个组件一个文件）。
#[derive(Default)]
pub struct Gizmo;

impl Gizmo {
    pub fn new() -> Self {
        Self
    }

    /// 绘制球轴：右上角固定，圆内透明底色 + 三轴投影，方框内右上角放复位图标。
    /// 显隐由调用方（view 菜单「球轴」）决定，相机状态只读。
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        camera: &OrbitCamera,
        theme: UiTheme,
    ) -> GizmoResponse {
        let default_pos = egui::pos2(GIZMO_DEFAULT_POS.0, GIZMO_DEFAULT_POS.1);
        let default_size = egui::vec2(GIZMO_DEFAULT_SIZE.0, GIZMO_DEFAULT_SIZE.1);
        let mut reset_clicked = false;
        // 无外部方框：透明 Frame + 固定配置（02 需求：只要圆内透明底色，不要方框）。
        overlay_window_custom(
            ctx,
            "gizmo-ball",
            default_pos,
            default_size,
            egui::Frame::NONE,
            GIZMO_CONFIG,
            |ui| {
                // 占满面板区域：透明圆形底 + 三轴投影 + 右上角复位图标。
                let (rect, _) = ui.allocate_exact_size(ui.available_size(), Sense::hover());
                paint_gizmo(ui, rect, camera, theme);

                // 复位图标按钮：位于球轴方框内，绑定右上角（位置见 RESET_BUTTON_OFFSET）。
                let side = RESET_BUTTON_SIZE;
                let button_rect = Rect::from_min_size(
                    egui::pos2(
                        rect.max.x - RESET_BUTTON_OFFSET.0 - side,
                        rect.min.y + RESET_BUTTON_OFFSET.1,
                    ),
                    egui::vec2(side, side),
                );
                if button_rect.width() > 0.0 && button_rect.height() > 0.0 {
                    reset_clicked = reset_icon_button(ui, button_rect, theme);
                }
            },
        );
        GizmoResponse { reset_clicked }
    }
}

/// 复位图标字符（02 需求：用 ↺ 字符）。
const RESET_ICON: &str = "↺";

/// 绘制并响应复位图标按钮（左上角圆箭头字符 ↺），返回本帧是否被点击。
/// 悬停 / 按下时只高亮图标字体颜色，不画圆形底纹。
fn reset_icon_button(ui: &mut egui::Ui, rect: Rect, theme: UiTheme) -> bool {
    let response = ui.interact(rect, egui::Id::unique("origami-gizmo-reset"), Sense::click());
    let painter = ui.painter_at(rect);
    let hovered = response.hovered() || response.is_pointer_button_down_on();
    let color = if hovered {
        icon_hover_color(theme)
    } else {
        icon_color(theme)
    };
    let icon_size = (rect.width().min(rect.height()) * 0.9).max(8.0);
    painter.text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        RESET_ICON,
        FontId::proportional(icon_size),
        color,
    );
    response.clicked()
}

/// 在 `rect` 内绘制球轴：透明圆形底 + 把世界 +X / +Y / +Z 方向按相机基投影到屏幕平面。
fn paint_gizmo(ui: &egui::Ui, rect: Rect, camera: &OrbitCamera, theme: UiTheme) {
    if rect.width() <= 0.0 || rect.height() <= 0.0 {
        return;
    }
    let painter = ui.painter_at(rect);
    let center = rect.center();
    let radius = (rect.width().min(rect.height()) * 0.5 - 4.0).max(10.0);
    let ring = ring_color(theme);

    // 圆内透明底色 + 细圆环；不画外部方框。
    painter.circle_filled(center, radius, disc_color(theme));
    painter.circle_stroke(center, radius, Stroke::new(1.0, ring));

    let basis = camera.basis();
    // 轴长留出圆环余量，避免末端标签压到圆环 / 复位按钮。
    let axis_len = (radius - 14.0).max(8.0);
    // 按视图深度从远到近绘制：远离相机的轴先画，靠近的盖在上面。
    let mut order = [0usize, 1, 2];
    order.sort_by(|&a, &b| {
        basis
            .depth(AXIS_DIRS[a])
            .partial_cmp(&basis.depth(AXIS_DIRS[b]))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    for i in order {
        let screen_dir = basis.project_dir(AXIS_DIRS[i]);
        let end = center + Vec2::new(screen_dir[0], screen_dir[1]) * axis_len;
        let color = AXIS_COLORS[i];
        painter.line_segment([center, end], Stroke::new(2.0, color));
        painter.circle_filled(end, 8.0, color);
        painter.text(
            end,
            egui::Align2::CENTER_CENTER,
            AXIS_LABELS[i],
            FontId::proportional(11.0),
            Color32::WHITE,
        );
    }
    // 中心圆点。
    painter.circle_filled(center, 3.0, ring);
}

/// 圆形透明底色（随 UI 主题黑 / 白切换，透出下方舞台）。
fn disc_color(theme: UiTheme) -> Color32 {
    match theme {
        UiTheme::White => Color32::from_rgba_unmultiplied(250, 251, 253, 140),
        UiTheme::Black => Color32::from_rgba_unmultiplied(24, 26, 32, 150),
    }
}

/// 球轴外圈 / 中心点颜色（随 UI 主题黑 / 白切换，与日志面板边框一致）。
fn ring_color(theme: UiTheme) -> Color32 {
    match theme {
        UiTheme::White => Color32::from_rgba_unmultiplied(40, 44, 52, 140),
        UiTheme::Black => Color32::from_rgba_unmultiplied(220, 224, 232, 140),
    }
}

/// 复位图标颜色（随 UI 主题黑 / 白切换）。
fn icon_color(theme: UiTheme) -> Color32 {
    match theme {
        UiTheme::White => Color32::from_rgb(60, 64, 72),
        UiTheme::Black => Color32::from_rgb(210, 214, 222),
    }
}

/// 复位图标悬停 / 按下时的高亮字体颜色（比常态更亮的蓝色系）。
fn icon_hover_color(theme: UiTheme) -> Color32 {
    match theme {
        UiTheme::White => Color32::from_rgb(30, 104, 214),
        UiTheme::Black => Color32::from_rgb(120, 176, 255),
    }
}
