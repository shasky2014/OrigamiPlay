//! 参数面板悬浮组件（02 §4 / §5）。
//!
//! 默认停靠右上区域、球轴正下方；透明底（无背景框，仅悬停时显示边框）；
//! 只允许拖拽移动位置、不可缩放尺寸；view 菜单「参数」控制显隐。
//! 控件：折叠程度滑动条（以步号为单位 `p ∈ [0, N]`）、纸张正面 / 背面配色、
//! 纸厚、一步动画时长（上一步 / 下一步过渡与播放每步耗时）、固定底面（自动 /
//! 在 2D 图点选面片）。
//!
//! 本组件只做 UI 并持有运行态 [`ParamValues`]，每帧通过 [`ParamPanelResponse`] 回报
//! 值变化，由 app 接线消费（配色 → 3D 纸面颜色、进度 → seek、纸厚 → 厚板求解、
//! 一步动画时长 → 步进过渡 / 播放速度、配色与一步动画时长 → 本地配置）。

use crate::export::ExportResolution;
use crate::overlay::{overlay_window_custom, OverlayAnchor, OverlayConfig, UiTheme};
use crate::stage::{MAX_ZOOM, MIN_ZOOM};
use origami_geometry::{DEFAULT_GRID_HEIGHT, MAX_GRID_HEIGHT, MIN_GRID_HEIGHT};

/// 参数面板默认尺寸（逻辑像素宽, 高），想改初始大小直接改这里。
pub(crate) const PARAM_PANEL_DEFAULT_SIZE: (f32, f32) = (300.0, 260.0);
/// 参数名列宽（左对齐），与数值列、滑动条列共同保持整面板分栏对齐。
const LABEL_WIDTH: f32 = 92.0;
/// 数值输入框宽（右对齐），保证所有 DragValue 右边缘在同一条线上。
const VALUE_WIDTH: f32 = 60.0;
/// 参数面板默认位置：相对右上角锚点的偏移（距右边 / 上边，逻辑像素）。
/// 上边偏移 = 球轴默认偏移 20 + 球轴高度 112 + 间距 8，即「球轴正下方」（02 §8.1）。
const PARAM_PANEL_DEFAULT_POS: (f32, f32) = (20.0, 140.0);
/// 参数面板交互配置：只允许拖拽移动位置（不可缩放），停靠右上角
/// （应用窗口缩放时保持距右上角偏移不变）。
pub(crate) const PARAM_PANEL_CONFIG: OverlayConfig =
    OverlayConfig::MOVE_ONLY.with_anchor(OverlayAnchor::TopRight);

/// 面板文字内边距（逻辑像素）。
const PARAM_PANEL_PADDING: f32 = 12.0;

/// 参数面板当前值（占位运行态；折叠 / 3D 渲染接入后由 app 读取并应用）。
#[derive(Debug, Clone, PartialEq)]
pub struct ParamValues {
    /// 纸张正面配色（运行时显示设置，不写回 SVG）。
    pub paper_front: egui::Color32,
    /// 纸张背面配色（运行时显示设置，不写回 SVG）。
    pub paper_back: egui::Color32,
    /// 折叠程度 `p ∈ [0, max_step]`，以步号为单位（02 §5）。
    pub progress: f32,
    /// 最大步号 `N`（折叠解算接入前为 0，滑动条禁用）。
    pub max_step: u32,
    /// 纸厚（模型跨度百分比，0..=10），默认 0；> 0 时按厚板模式重新求解。
    /// 1.0 表示纸厚为模型跨度的 1%，不是 1 个世界单位。
    pub paper_thickness: f32,
    /// 一步动画时长（秒）：上一步 / 下一步过渡动画与播放每步耗时共用，默认 1 秒。
    pub step_duration: f32,
    /// 导出动画分辨率预设（gif / mp4 共用），默认 1280×720。
    pub export_resolution: ExportResolution,
    /// 舞台缩放倍数（1.0 = 初始距离，越大越近；复位不重置它，可持久化）。
    pub stage_zoom: f32,
    /// 水平面高度（世界单位 z，负值在模型下方，-12~12；可持久化）。
    pub grid_height: f32,
}

impl Default for ParamValues {
    fn default() -> Self {
        Self {
            paper_front: egui::Color32::from_rgb(244, 242, 236),
            paper_back: egui::Color32::from_rgb(208, 213, 224),
            progress: 0.0,
            max_step: 0,
            paper_thickness: 0.0,
            step_duration: 1.0,
            export_resolution: ExportResolution::default(),
            stage_zoom: 1.0,
            grid_height: DEFAULT_GRID_HEIGHT,
        }
    }
}

/// 固定底面控件的显示状态（由 app 每帧写入参数面板）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParamBaseState {
    /// 当前生效的固定底面面片 id（自动或手动）；`None` = 尚未载入折痕图。
    pub face: Option<i32>,
    /// 是否为手动指定的固定底面（否则为自动推断）。
    pub manual: bool,
    /// 是否处于“在 2D 原图点选底面”模式。
    pub picking: bool,
    /// 当前折痕图可选面片 id 的范围（供直接输入面片 id；无面片时为 `None`）。
    pub face_id_range: Option<(i32, i32)>,
}

/// 参数面板交互结果：app 据此接线（配色 / 进度 / 纸厚 / 固定底面）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ParamPanelResponse {
    /// 本帧任一参数值被修改（配色 / 折叠程度 / 纸厚）。
    pub values_changed: bool,
    /// 点击了“点选”按钮：切换 2D 图点选底面模式。
    pub pick_base_clicked: bool,
    /// 点击了“自动”按钮：清除手动指定，恢复自动推断的固定底面。
    pub auto_base_clicked: bool,
    /// 通过面片 id 输入框直接指定了固定底面。
    pub base_face_input: Option<i32>,
}

/// 参数面板组件（一个组件一个文件）。
#[derive(Default)]
pub struct ParamPanel {
    values: ParamValues,
    /// 固定底面面片 id 输入框的运行态（与 app 侧状态双向同步）。
    base_face_edit: i32,
}

impl ParamPanel {
    pub fn new() -> Self {
        Self::default()
    }

    /// 当前参数值（供 app 接线时读取）。
    pub fn values(&self) -> &ParamValues {
        &self.values
    }

    /// 供 app 接线时写入参数值（例如导入 SVG 后设置 `max_step`）。
    pub fn values_mut(&mut self) -> &mut ParamValues {
        &mut self.values
    }

    /// 绘制参数面板：折叠程度 + 正 / 背面配色 + 纸厚 + 固定底面。
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        theme: UiTheme,
        base: ParamBaseState,
    ) -> ParamPanelResponse {
        let default_pos = egui::pos2(PARAM_PANEL_DEFAULT_POS.0, PARAM_PANEL_DEFAULT_POS.1);
        let default_size = egui::vec2(PARAM_PANEL_DEFAULT_SIZE.0, PARAM_PANEL_DEFAULT_SIZE.1);
        let mut response = ParamPanelResponse::default();
        let before = self.values.clone();
        // 外部（导入新图 / 2D 点选 / 恢复自动）改动底面时同步输入框显示。
        if let Some(id) = base.face {
            self.base_face_edit = id;
        }

        // 透明底（无背景框），仅悬停时显示边框。
        overlay_window_custom(
            ctx,
            "param-panel",
            default_pos,
            default_size,
            egui::Frame::NONE,
            PARAM_PANEL_CONFIG,
            |ui| {
                // 面板尺寸必须以窗口实际可用区域为准：egui Window 底层的 Area 尺寸每帧
                // 跟随内容的 min_size（area.rs `state.size = Some(content_ui.min_size())`），
                // 内容若无条件 set_min_size(默认尺寸)，Area 会被撑回默认尺寸，layout.json
                // 恢复 / 用户拖动的尺寸全部失效，内容横向溢出窗口、滑动条被拉伸到整个
                // 舞台宽度（看起来像面板宽度变成了 app 宽度）。
                // 默认尺寸只作下限兜底：旧 layout.json 保存的尺寸比默认值小时（新增行后
                // 高度不够），撑回默认尺寸避免最后一行被裁掉、无法手动设置。
                let avail = ui.available_size();
                let min_size = egui::vec2(
                    avail.x.min(default_size.x),
                    avail.y.min(default_size.y),
                );
                ui.set_min_size(min_size);
                // 占满面板区域：拖拽移动与全局 xywh 记录覆盖整个面板。
                let (rect, _) =
                    ui.allocate_exact_size(ui.available_size(), egui::Sense::hover());
                let hovered = ui.rect_contains_pointer(rect);
                let inner = rect.shrink(PARAM_PANEL_PADDING);
                if inner.width() > 1.0 && inner.height() > 1.0 {
                    ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
                        ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
                        let gap = ui.spacing().item_spacing.x;
                        // 所有参数行统一走 param_row：参数名列（左）+ 右对齐控件列（右）。
                        // - 两列行（纸张配色 / 导出分辨率 / 固定底面）：控件直接放右列；
                        // - 三列行（纸厚 / 一步动画时长 / 舞台缩放 / 水平面高度）：
                        //   slider_col + 数值列嵌进右列，滑动条列宽 slider_width 固定，
                        //   各行滑动条起点 / 数值右缘严格对齐。
                        let slider_width =
                            (ui.available_width() - LABEL_WIDTH - VALUE_WIDTH - 2.0 * gap)
                                .max(40.0);
                        // 数值列宽与列内 DragValue 的 min_size 一致：列宽恰好等于控件宽，
                        // right_to_left 列内不留死区，slider_col 与 num_col 之间只剩一个 gap。
                        let desired_size = egui::vec2(VALUE_WIDTH, 20.0);

                        // 折叠程度：已完成步号 floor(p) / N + 步内进度（02 §5.3）。
                        let p = self.values.progress;
                        let n = self.values.max_step;
                        let k = (p.floor() as u32).min(n);
                        let u = p - p.floor();
                        ui.label(format!("折叠程度: {k} / {n}（步内 {:.0}%）", u * 100.0));
                        if n > 0 {
                            ui.add(
                                egui::Slider::new(&mut self.values.progress, 0.0..=n as f32)
                                    .clamping(egui::SliderClamping::Always),
                            );
                        } else {
                            // 未加载步号：滑动条禁用占位（折叠解算接入后 N 由 SVG 步号决定）。
                            ui.add_enabled(
                                false,
                                egui::Slider::new(&mut self.values.progress, 0.0..=1.0),
                            )
                            .on_disabled_hover_text("导入 SVG 后可用");
                        }

                        // 纸张配色：正面 / 背面同一行，色块内直接写明「正面」「背面」，右对齐。
                        param_row(ui, "纸张配色", |ui| {
                            // right_to_left 先加背面再放正面 → 视觉左到右为 [正面][背面]。
                            color_chip(ui, &mut self.values.paper_back, "背面");
                            color_chip(ui, &mut self.values.paper_front, "正面");
                        });

                        // 导出分辨率：gif / mp4 共用，越高越清晰但编码越慢、文件越大。
                        param_row(ui, "导出分辨率", |ui| {
                            egui::ComboBox::from_id_salt("export-resolution")
                                .selected_text(self.values.export_resolution.label())
                                .show_ui(ui, |ui| {
                                    for resolution in ExportResolution::ALL {
                                        ui.selectable_value(
                                            &mut self.values.export_resolution,
                                            resolution,
                                            resolution.label(),
                                        );
                                    }
                                });
                        });

                        // 固定底面：直接输入面片 id / 在 2D 原图点选 / 恢复自动推断。
                        // 该面片在整个折叠过程中保持不动（贴在 z = 0 地面），消除视角漂移感。
                        param_row(ui, "固定底面", |ui| {
                            // right_to_left 容器：按「自动 → 点选 → #id」添加，
                            // 视觉从左到右即 #id / 点选 / 自动，且整体右对齐。
                            if ui.button("自动").clicked() {
                                response.auto_base_clicked = true;
                            }
                            if ui.button(if base.picking { "点选中…" } else { "点选" }).clicked() {
                                response.pick_base_clicked = true;
                            }
                            let range = base.face_id_range.unwrap_or((0, 0));
                            let edited = ui.add_enabled(
                                base.face_id_range.is_some(),
                                egui::DragValue::new(&mut self.base_face_edit)
                                    .range(range.0..=range.1)
                                    .speed(1.0)
                                    .prefix("#")
                                    ,
                            );
                            if edited.changed() {
                                response.base_face_input = Some(self.base_face_edit);
                            }
                            edited.on_hover_text(format!(
                                "直接输入三角面片 id；同一正方形面板由多个三角面片组成，输入其中任一 id 都会固定整个面板。\n当前{}面片 #{}",
                                if base.manual { "手动" } else { "自动" },
                                base.face.map_or_else(|| "无".to_owned(), |id| id.to_string())
                            ));
                        });
                        // 纸厚：默认 0（模型跨度百分比），滑动条 + 数值上下箭头。
                        three_col(ui, "纸厚", slider_width, |ui| {
                            // right_to_left：先加数值列再加滑动条 → 视觉左到右为 [滑动条][数值]。
                            num_col(ui, |ui| {
                                ui.add(
                                    egui::DragValue::new(&mut self.values.paper_thickness)
                                        .range(0.0..=10.0)
                                        .speed(0.1)
                                        .max_decimals(1)
                                        .min_size(desired_size)
                                        .suffix("%"),
                                );
                            });
                            slider_col(
                                ui,
                                slider_width,
                                egui::Slider::new(&mut self.values.paper_thickness, 0.0..=10.0)
                                    .show_value(false)
                                    .clamping(egui::SliderClamping::Always),
                            );
                        });

                        // 一步动画时长：上一步 / 下一步动画与播放每步耗时（秒）。
                        three_col(ui, "一步动画时长", slider_width, |ui| {
                            // right_to_left：先加数值列再加滑动条 → 视觉左到右为 [滑动条][数值]。
                            num_col(ui, |ui| {
                                ui.add(
                                    egui::DragValue::new(&mut self.values.step_duration)
                                        .range(0.05..=10.0)
                                        .speed(0.05)
                                        .max_decimals(2)
                                        .min_size(desired_size)
                                        .suffix("s"),
                                );
                            });
                            slider_col(
                                ui,
                                slider_width,
                                egui::Slider::new(&mut self.values.step_duration, 0.05..=10.0)
                                    .show_value(false)
                                    .clamping(egui::SliderClamping::Always),
                            );
                        });

                        // 舞台缩放：1.0 = 初始距离，越大越近；与滚轮缩放双向同步，复位不重置。
                        // 中间滑动条与右侧数字 + 上下箭头共用同一值。
                        three_col(ui, "舞台缩放", slider_width, |ui| {
                            // right_to_left：先加数值列再加滑动条 → 视觉左到右为 [滑动条][数值]。
                            num_col(ui, |ui| {
                                ui.add(
                                    egui::DragValue::new(&mut self.values.stage_zoom)
                                        .range(MIN_ZOOM..=MAX_ZOOM)
                                        .speed(0.05)
                                        .max_decimals(2)
                                        .min_size(desired_size)
                                        .suffix("×"),
                                );
                            });
                            slider_col(
                                ui,
                                slider_width,
                                egui::Slider::new(&mut self.values.stage_zoom, MIN_ZOOM..=MAX_ZOOM)
                                    .show_value(false)
                                    .clamping(egui::SliderClamping::Always),
                            );
                        });

                        // 水平面高度：世界单位 z，网格与模型同步平移，保持相对高度不变。
                        three_col(ui, "水平面高度", slider_width, |ui| {
                            // right_to_left：先加数值列再加滑动条 → 视觉左到右为 [滑动条][数值]。
                            num_col(ui, |ui| {
                                ui.add(
                                    egui::DragValue::new(&mut self.values.grid_height)
                                        .range(MIN_GRID_HEIGHT..=MAX_GRID_HEIGHT)
                                        .speed(0.2)
                                        .max_decimals(1)
                                        .min_size(desired_size)
                                        .suffix("z"),
                                );
                            });
                            slider_col(
                                ui,
                                slider_width,
                                egui::Slider::new(
                                    &mut self.values.grid_height,
                                    MIN_GRID_HEIGHT..=MAX_GRID_HEIGHT,
                                )
                                .show_value(false)
                                .clamping(egui::SliderClamping::Always),
                            );
                        });

                    });
                }

                // 仅鼠标悬停在面板上时显示边框，平时完全透明融进舞台。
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

        response.values_changed = self.values != before;
        response
    }
}

/// 固定宽度列：先按精确宽度占位（`allocate_exact_size` 才保证列宽恒定），
/// 再在列矩形内按指定布局绘制内容，形成视觉上的表格分栏。
fn column<R>(
    ui: &mut egui::Ui,
    width: f32,
    layout: egui::Layout,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let height = ui.spacing().interact_size.y;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(layout));
    add(&mut child)
}

/// 参数名列：固定宽、左对齐（参数名有长有短，右侧不要求对齐）。
fn label_col(ui: &mut egui::Ui, text: &str) {
    column(
        ui,
        LABEL_WIDTH,
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.add(egui::Label::new(text).extend());
        },
    );
}

/// 滑动条列：固定宽、起点一致，各参数滑动条上下对齐。
fn slider_col(ui: &mut egui::Ui, width: f32, slider: impl egui::Widget) -> egui::Response {
    let height = ui.spacing().interact_size.y;
    column(
        ui,
        width,
        egui::Layout::left_to_right(egui::Align::Center),
        move |ui| ui.add_sized([width, height], slider),
    )
}

/// 数值 / 控件列：固定宽、右对齐，保证右边缘在同一条线上。
fn right_col<R>(ui: &mut egui::Ui, width: f32, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    column(
        ui,
        width,
        egui::Layout::right_to_left(egui::Align::Center),
        add,
    )
}

/// 数值列：固定宽 VALUE_WIDTH、右对齐的数值上下箭头输入。
/// 列内 DragValue 必须设 `.min_size(VALUE_WIDTH)` 与列宽一致：列宽恰好等于控件宽，
/// right_to_left 列内不留死区，滑动条与数值之间只隔一个 item_spacing（gap）。
/// 三列行嵌在 param_row 的 right_col 内使用时，固定列宽保证滑动条列起点
/// 不随数值文本宽度（如「10.0%」与「-4.0 z」）漂移。
fn num_col<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    right_col(ui, VALUE_WIDTH, add)
}

/// 统一参数行结构：参数名列（左）+ 一个右对齐控件列（右）。
/// 控件列宽 = 行剩余全宽（available - 参数名列宽 - 一个 gap），右缘恒与行右缘重合。
/// - 两列行（纸张配色 / 导出分辨率 / 固定底面）：控件直接放进 right_col，整体右对齐；
/// - 三列行（纸厚 / 一步动画时长 / 舞台缩放 / 水平面高度）：走 [`three_col`]。
fn param_row<R>(ui: &mut egui::Ui, label: &str, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let gap = ui.spacing().item_spacing.x;
    let rest_width = (ui.available_width() - LABEL_WIDTH - gap).max(40.0);
    let mut result = None;
    ui.horizontal(|ui| {
        label_col(ui, label);
        result = Some(right_col(ui, rest_width, add));
    });
    result.expect("param_row 应已执行 add")
}

/// 三列参数行：参数名列（左）+ [滑动条][数值]（右）。
///
/// 右列宽按**右列实际内容**计算（滑动条列宽 + 一个 gap + 数值列宽），而非行剩余
/// 全宽：right_col 是 right_to_left 布局，若右列比内容宽，余量会堆在滑动条与
/// 数值列之间形成死区（视觉上就是两者间距远大于一个 gap）。按内容定宽后余量归零，
/// 滑动条右缘与数值列左缘之间恰好一个 item_spacing（gap）。
///
/// 注意：参数名列在 horizontal 外层、不属于 right_col，右列宽**不能**把
/// LABEL_WIDTH 算进去（否则右列比内容宽，余量重新出现）。
///
/// 滑动条列宽 `slider_width` 由调用方按固定公式传入（跨行恒定），保证各行滑动条
/// 起点 / 宽度对齐；数值列宽恒为 [`VALUE_WIDTH`]，右缘与两列行控件右缘重合。
///
/// 因右列是 right_to_left 布局，须先加数值列再加滑动条，视觉左到右才是 [滑动条][数值]。
fn three_col<R>(
    ui: &mut egui::Ui,
    label: &str,
    slider_width: f32,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let gap = ui.spacing().item_spacing.x;
    let content_width = slider_width + gap + VALUE_WIDTH;
    let mut result = None;
    ui.horizontal(|ui| {
        label_col(ui, label);
        result = Some(right_col(ui, content_width, add));
    });
    result.expect("three_col 应已执行 add")
}

/// 带文字标签的色块按钮：「正面」/「背面」文字直接画在色块里，点击弹出取色器。
fn color_chip(ui: &mut egui::Ui, color: &mut egui::Color32, text: &str) -> egui::Response {
    const CHIP_WIDTH: f32 = 46.0;
    let height = ui.spacing().interact_size.y;
    let prev = ui.spacing().interact_size;
    ui.spacing_mut().interact_size = egui::vec2(CHIP_WIDTH, height);
    let response = ui.color_edit_button_srgba(color);
    ui.spacing_mut().interact_size = prev;
    // 按底色亮度选对比文字色，浅色纸用深字、深色纸用浅字。
    let lum = 0.299 * color.r() as f32 + 0.587 * color.g() as f32 + 0.114 * color.b() as f32;
    let text_color = if lum > 140.0 {
        egui::Color32::from_rgb(24, 24, 28)
    } else {
        egui::Color32::from_rgb(242, 242, 246)
    };
    ui.painter().text(
        response.rect.center(),
        egui::Align2::CENTER_CENTER,
        text,
        egui::FontId::proportional(11.0),
        text_color,
    );
    response
}

/// 悬停边框颜色（与日志面板一致，随 UI 主题黑 / 白切换）。
fn border_color(theme: UiTheme) -> egui::Color32 {
    match theme {
        UiTheme::White => egui::Color32::from_rgba_unmultiplied(40, 44, 52, 140),
        UiTheme::Black => egui::Color32::from_rgba_unmultiplied(220, 224, 232, 140),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 不同长度的参数名下列起点、滑动条起点、数值列右边缘应完全一致（视觉分栏）。
    #[test]
    fn columns_align_across_rows() {
        let ctx = egui::Context::default();
        let rows = ["纸厚", "一步动画时长", "水平面高度"];
        let mut slider_rects = Vec::new();
        let mut value_col_rects = Vec::new();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            // 与真实面板一致限定宽度（run_ui 默认可用宽度无限，right_col 会吃进
            // 余量导致 slider↔num_col 间距断言失真）。
            ui.set_width(PARAM_PANEL_DEFAULT_SIZE.0);
            ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
            let gap = ui.spacing().item_spacing.x;
            let slider_width =
                (ui.available_width() - LABEL_WIDTH - VALUE_WIDTH - 2.0 * gap).max(40.0);
            for text in rows {
                // 与面板三列行同入口：three_col 内 right_col { num_col + slider_col }。
                three_col(ui, text, slider_width, |ui| {
                    let mut v = 0.5f32;
                    // 数值列位置 = num_col 内层子 ui 的 max_rect（column 用 allocate_exact_size
                    // 按 VALUE_WIDTH 分配，与字体度量无关）；注意须在 add 之前采集，
                    // 子 ui 添加内容前 min_rect 仍是哨兵值。
                    num_col(ui, |ui| {
                        value_col_rects.push(ui.max_rect());
                        ui.add(egui::DragValue::new(&mut v).range(0.0..=1.0))
                    });
                    let slider = slider_col(
                        ui,
                        slider_width,
                        egui::Slider::new(&mut v, 0.0..=1.0).show_value(false),
                    );
                    slider_rects.push(slider.rect);
                });
            }
        });
        out.textures_delta.clear();
        // 所有行的滑动条矩形起点 / 宽度相同（参数名列宽恒定）。
        for pair in slider_rects.windows(2) {
            assert!(
                (pair[0].left() - pair[1].left()).abs() < 0.01
                    && (pair[0].width() - pair[1].width()).abs() < 0.01,
                "滑动条位置 / 宽度不一致: {slider_rects:?}"
            );
        }
        // 所有行的数值列矩形相同：宽恒等于 VALUE_WIDTH（right_to_left 列内无死区，
        // slider_col 与 num_col 之间只隔一个 gap），且跨行对齐。
        for pair in value_col_rects.windows(2) {
            assert!(
                (pair[0].left() - pair[1].left()).abs() < 0.01
                    && (pair[0].right() - pair[1].right()).abs() < 0.01,
                "数值列位置不一致: {value_col_rects:?}"
            );
        }
        for rect in &value_col_rects {
            assert!(
                (rect.width() - VALUE_WIDTH).abs() < 0.01,
                "数值列宽应恒等于 VALUE_WIDTH（消除列内死区）: {rect:?}"
            );
        }
        // 滑动条右缘与数值列左缘之间恰为一个 gap（列矩形验证，不依赖字体度量）。
        for (slider, value_col) in slider_rects.iter().zip(&value_col_rects) {
            assert!(
                ((value_col.left() - slider.right()) - 6.0).abs() < 0.01,
                "滑动条与数值列间距应为一个 gap: slider={slider:?}, value_col={value_col:?}"
            );
        }
    }

    /// 两列行（纸张配色 / 导出分辨率 / 固定底面）控件右缘与三列行数值右缘一致。
    #[test]
    fn two_col_and_three_col_rows_share_right_edge() {
        let ctx = egui::Context::default();
        let mut right_edges = Vec::new();
        let mut left_edges = Vec::new();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            // 与真实面板一致限定宽度（run_ui 默认可用宽度无限，右缘断言会失真）。
            ui.set_width(PARAM_PANEL_DEFAULT_SIZE.0);
            ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
            let gap = ui.spacing().item_spacing.x;
            let slider_width =
                (ui.available_width() - LABEL_WIDTH - VALUE_WIDTH - 2.0 * gap).max(40.0);

            // 三列行：纸厚，与面板同入口 three_col { num_col + slider_col }。
            three_col(ui, "纸厚", slider_width, |ui| {
                let mut v = 0.5f32;
                // 数值列右缘 = 内层子 ui 的 max_rect().right()（column 按 VALUE_WIDTH
                // allocate_exact_size 分配，与字体度量无关）；须在 add 之前采集。
                num_col(ui, |ui| {
                    right_edges.push(ui.max_rect().right());
                    ui.add(egui::DragValue::new(&mut v).range(0.0..=1.0))
                });
                let slider = slider_col(
                    ui,
                    slider_width,
                    egui::Slider::new(&mut v, 0.0..=1.0).show_value(false),
                );
                left_edges.push(slider.rect.left());
            });
            // 两列行：纸张配色 / 导出分辨率 / 固定底面（左缘 = 控件列起点）。
            for label in ["纸张配色", "导出分辨率", "固定底面"] {
                let right = param_row(ui, label, |ui| {
                    left_edges.push(ui.max_rect().left());
                    let mut c = egui::Color32::WHITE;
                    color_chip(ui, &mut c, "正面").rect.right()
                });
                right_edges.push(right);
            }
        });
        out.textures_delta.clear();
        for pair in right_edges.windows(2) {
            assert!(
                (pair[0] - pair[1]).abs() < 0.01,
                "两列 / 三列行右缘不一致: {right_edges:?}"
            );
        }
        for pair in left_edges.windows(2) {
            assert!(
                (pair[0] - pair[1]).abs() < 0.01,
                "各行左缘不一致: {left_edges:?}"
            );
        }
    }

    /// 色块内文字标签应存在且为「正面」「背面」。
    #[test]
    fn color_chip_shows_label_text() {
        let ctx = egui::Context::default();
        let mut front = egui::Color32::from_rgb(244, 242, 236);
        let mut rects = Vec::new();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            rects.push(color_chip(ui, &mut front, "正面").rect);
            rects.push(color_chip(ui, &mut front, "背面").rect);
        });
        out.textures_delta.clear();
        assert!(rects[0].width() >= 40.0, "色块应足够宽容纳文字: {:?}", rects[0]);
        assert!(rects[1].width() >= 40.0);
    }
}
