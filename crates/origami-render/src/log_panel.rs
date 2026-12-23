//! 悬浮日志面板组件（契约 02 §6）。
//!
//! 默认悬浮在舞台左下角：无背景色（透明底直接叠在舞台上）、只显示日志文本
//! （可鼠标选中并用 Ctrl+C 复制，不可编辑 / 粘贴）、可拖拽移动、可滚动；
//! 鼠标悬停在面板区域时显示一圈边框作为反馈。
//! 拖动 / 缩放调整结果通过 [`OverlayGeometryTracker`] 产生 xywh 事件供 app 写日志。

use egui::Color32;
use origami_core::types::{LogLevel, LogRecord};

use crate::overlay::{overlay_window_custom, OverlayAnchor, OverlayConfig, UiTheme};

/// 日志面板默认尺寸（逻辑像素宽, 高），想改初始大小直接改这里。
pub(crate) const LOG_PANEL_DEFAULT_SIZE: (f32, f32) = (420.0, 200.0);
/// 日志面板默认位置：相对左下角锚点的偏移（距左边 / 下边，逻辑像素）。
const LOG_PANEL_DEFAULT_POS: (f32, f32) = (20.0, 20.0);
/// 面板文字内边距（逻辑像素）。
const LOG_PANEL_PADDING: f32 = 12.0;
/// 日志面板交互配置：默认允许用户拖拽移动 + 缩放调整 xywh，停靠左下角
/// （应用窗口缩放时保持距左下角偏移不变）。
/// 若不想让用户自己调整，可改成 `OverlayConfig::FIXED` 等。
pub(crate) const LOG_PANEL_CONFIG: OverlayConfig = OverlayConfig::DEFAULT.with_anchor(OverlayAnchor::BottomLeft);

/// 悬浮日志面板组件（一个组件一个文件）。
#[derive(Default)]
pub struct LogPanel;

impl LogPanel {
    pub fn new() -> Self {
        Self
    }

    /// 绘制日志面板：透明底 + 纯文本；悬停时显示边框。
    pub fn show(&mut self, ctx: &egui::Context, entries: &[LogRecord], theme: UiTheme) {
        let size = egui::vec2(LOG_PANEL_DEFAULT_SIZE.0, LOG_PANEL_DEFAULT_SIZE.1);
        // 默认停靠舞台左下角：默认位置表示距左边 / 下边的偏移，由 overlay 层按锚点自动定位。
        let pos = egui::pos2(LOG_PANEL_DEFAULT_POS.0, LOG_PANEL_DEFAULT_POS.1);

        // 无背景色：清空填充 / 阴影 / 描边、无内边距（内边距在内容区里留）。
        overlay_window_custom(
            ctx,
            "log-panel",
            pos,
            size,
            egui::Frame::NONE,
            LOG_PANEL_CONFIG,
            |ui| {
            // 占满面板区域，保证悬停判定、拖拽区域与全局 xywh 记录覆盖整个面板。
            let (rect, _) = ui.allocate_exact_size(ui.available_size(), egui::Sense::hover());
            let hovered = ui.rect_contains_pointer(rect);

            let text_rect = rect.shrink(LOG_PANEL_PADDING);
            ui.scope_builder(egui::UiBuilder::new().max_rect(text_rect), |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        for record in entries {
                            // 只读文本：可鼠标选中后 Ctrl+C 复制，标签不可编辑、不支持粘贴。
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(format_line(record))
                                        .monospace()
                                        .color(level_color(record.level, theme)),
                                )
                                .selectable(true),
                            );
                        }
                    });
            });

            // 仅鼠标悬停在面板上时显示边框，平时完全透明融进舞台。
            if hovered {
                ui.painter().rect_stroke(
                    rect,
                    2,
                    egui::Stroke::new(1.0, border_color(theme)),
                    egui::StrokeKind::Inside,
                );
            }
        });
    }
}

/// 面板单行格式：`[HH:MM][级别][文件名] 消息`（时间截到分钟，其余与日志文件一致）。
fn format_line(record: &LogRecord) -> String {
    let hhmm = record.time.get(0..5).unwrap_or(&record.time);
    format!(
        "[{}][{}][{}] {}",
        hhmm,
        record.level.as_str(),
        record.file,
        record.message
    )
}

fn border_color(theme: UiTheme) -> Color32 {
    match theme {
        UiTheme::White => Color32::from_rgba_unmultiplied(40, 44, 52, 140),
        UiTheme::Black => Color32::from_rgba_unmultiplied(220, 224, 232, 140),
    }
}

fn level_color(level: LogLevel, theme: UiTheme) -> Color32 {
    match (level, theme) {
        (LogLevel::Info, UiTheme::White) => Color32::from_rgb(60, 64, 72),
        (LogLevel::Info, UiTheme::Black) => Color32::from_rgb(200, 204, 212),
        (LogLevel::Warning, UiTheme::White) => Color32::from_rgb(176, 112, 16),
        (LogLevel::Warning, UiTheme::Black) => Color32::from_rgb(232, 184, 72),
        (LogLevel::Error, UiTheme::White) => Color32::from_rgb(190, 48, 48),
        (LogLevel::Error, UiTheme::Black) => Color32::from_rgb(240, 108, 108),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_line_truncates_time_to_minutes() {
        let record = LogRecord {
            time: "21:45:07.312".to_owned(),
            level: LogLevel::Warning,
            file: "xxx.svg".to_owned(),
            message: "clamped to 1".to_owned(),
        };
        assert_eq!(
            format_line(&record),
            "[21:45][warning][xxx.svg] clamped to 1"
        );
    }
}
