//! origami-app 应用层 UI 编排：菜单动作处理 / 状态 / About 对话框 / 悬浮组件接入 / 日志入口。
//!
//! 具体组件逻辑放在 `origami-render`（如 [`origami_render::SvgOverlay`] /
//! [`origami_render::LogPanel`] / [`origami_render::overlay_window`]），
//! 菜单用系统原生菜单（见 `menu` 模块），本模块只做状态持有、菜单动作分发与日志记录。

use std::collections::HashSet;

use winit::event_loop::EventLoopProxy;

use origami_render::{OverlayRect, UiTheme};

use crate::layout::{self, LoadOutcome};
use crate::log::Logger;
use crate::menu::{AppMenu, MenuAction};
use crate::AppEvent;

/// 加载 UI 字体 fallback（跨平台，不写死某台机器的字体路径）：
///
/// 1. 优先加载**内置字体**：发布时把开源字体（如 Noto Sans SC + 符号字体）放进
///    程序同级 `fonts/` 目录（开发期放 `crates/origami-app/assets/fonts/`），
///    Windows / macOS / Linux 显示完全一致，不依赖系统装了什么字体；
/// 2. 没有内置字体时用 `fontdb` 枚举系统已安装字体，按各平台常见字体族名查找
///    （Windows 微软雅黑 / macOS 苹方 / Linux Noto Sans CJK），再补符号字体
///    （Segoe UI Symbol / Apple Symbols / Noto Sans Symbols），补 `↺` 等字形；
/// 3. 都找不到时退回 egui 默认字体（不崩溃，只是中文 / 符号可能缺字形并打印提示）。
pub fn install_ui_fonts(ctx: &egui::Context) {
    if load_bundled_fonts(ctx) {
        return;
    }
    let mut db = fontdb::Database::new();
    db.load_system_fonts();
    let loaded_cjk = load_system_font(ctx, &db, CJK_FONT_FAMILIES, "cjk");
    let loaded_symbols = load_system_font(ctx, &db, SYMBOL_FONT_FAMILIES, "symbols");
    if !loaded_cjk {
        eprintln!(
            "origami: 未找到系统中文文字体，界面中文可能显示为方框；可安装中文语言包或在程序旁 fonts/ 目录放置开源中文字体"
        );
    }
    if !loaded_symbols {
        eprintln!(
            "origami: 未找到系统符号字体，↺ 等图标可能显示为方框；可在程序旁 fonts/ 目录放置符号字体"
        );
    }
}

/// 各平台常见中文字体族名（按优先级依次尝试）。
#[cfg(target_os = "windows")]
const CJK_FONT_FAMILIES: &[&str] = &[
    "Microsoft YaHei",
    "Microsoft YaHei UI",
    "SimHei",
    "DengXian",
    "SimSun",
];
#[cfg(target_os = "macos")]
const CJK_FONT_FAMILIES: &[&str] = &[
    "PingFang SC",
    "Hiragino Sans GB",
    "STHeiti",
    "Heiti SC",
    "Songti SC",
    "Arial Unicode MS",
];
#[cfg(not(any(target_os = "windows", target_os = "macos")))]
const CJK_FONT_FAMILIES: &[&str] = &[
    "Noto Sans CJK SC",
    "Noto Sans SC",
    "Source Han Sans SC",
    "WenQuanYi Micro Hei",
    "WenQuanYi Zen Hei",
    "Droid Sans Fallback",
];

/// 各平台含 `↺`（U+21BA）等符号的字体族名。
#[cfg(target_os = "windows")]
const SYMBOL_FONT_FAMILIES: &[&str] = &["Segoe UI Symbol"];
#[cfg(target_os = "macos")]
const SYMBOL_FONT_FAMILIES: &[&str] = &["Apple Symbols", "Arial Unicode MS"];
#[cfg(not(any(target_os = "windows", target_os = "macos")))]
const SYMBOL_FONT_FAMILIES: &[&str] = &[
    "Noto Sans Symbols",
    "Noto Sans Symbols 2",
    "DejaVu Sans",
    "FreeSerif",
];

/// 按字体族名从系统字体库里挑第一个存在的字体，追加到 egui fallback。
fn load_system_font(
    ctx: &egui::Context,
    db: &fontdb::Database,
    families: &[&str],
    name: &str,
) -> bool {
    let names: Vec<fontdb::Family<'_>> = families
        .iter()
        .copied()
        .map(fontdb::Family::Name)
        .collect();
    let query = fontdb::Query {
        families: &names,
        ..fontdb::Query::default()
    };
    let Some(id) = db.query(&query) else {
        return false;
    };
    db.with_face_data(id, |data, index| {
        add_fallback_font(ctx, name, data.to_vec(), index);
    })
    .is_some()
}

/// 加载内置字体目录 `fonts/` 里的所有 ttf / otf / ttc / otc：
/// 优先程序同级目录（发布时随程序分发），其次开发期仓库 `assets/fonts/`。
fn load_bundled_fonts(ctx: &egui::Context) -> bool {
    let mut dirs = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            dirs.push(dir.join("fonts"));
        }
    }
    dirs.push(std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets/fonts"));
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut loaded = false;
        for entry in entries.flatten() {
            let path = entry.path();
            let is_font = path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| {
                    matches!(
                        e.to_ascii_lowercase().as_str(),
                        "ttf" | "otf" | "ttc" | "otc"
                    )
                });
            if !is_font {
                continue;
            }
            let Ok(bytes) = std::fs::read(&path) else {
                continue;
            };
            let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("font");
            add_fallback_font(ctx, &format!("bundled-{stem}"), bytes, 0);
            loaded = true;
        }
        if loaded {
            return true;
        }
    }
    false
}

/// 把一份字体文件按最低优先级追加到 egui 比例 / 等宽字族的 fallback 末尾。
fn add_fallback_font(ctx: &egui::Context, name: &str, bytes: Vec<u8>, index: u32) {
    let data = egui::FontData::from_blob(std::sync::Arc::new(bytes), index);
    let families = vec![
        egui::InsertFontFamily {
            family: egui::FontFamily::Proportional,
            priority: egui::FontPriority::Lowest,
        },
        egui::InsertFontFamily {
            family: egui::FontFamily::Monospace,
            priority: egui::FontPriority::Lowest,
        },
    ];
    ctx.add_font(egui::FontInsert::new(name, data, families));
}

/// app 层 UI 状态：显隐开关 + 主题 + 各悬浮组件 + 日志。
pub struct AppUi {
    pub show_overlay: bool,
    pub show_gizmo: bool,
    /// 参数面板显隐（view 菜单「参数」）。
    pub show_param: bool,
    pub show_log: bool,
    pub show_about: bool,
    /// UI 主题（黑 / 白），当前默认白色主题。
    pub theme: UiTheme,
    pub status: String,
    /// 2D SVG 原图悬浮窗组件（渲染逻辑在 origami-render）。
    svg_overlay: origami_render::SvgOverlay,
    /// 球轴悬浮窗组件（相机朝向 + 复位按钮）。
    gizmo: origami_render::Gizmo,
    /// 播放控制条组件（顶部居中，始终显示；折叠逻辑接入前只回报点击）。
    play_bar: origami_render::PlayBar,
    /// 播放控制条的播放 / 暂停状态（播放时 `p` 连续推进到 N 后自动停止）。
    playing: bool,
    /// 上一步 / 下一步过渡动画的目标 step 边界（`None` = 当前没有步进动画）。
    step_target: Option<f32>,
    /// 参数面板组件（折叠程度 / 纸张配色 / 纸厚 / 一步动画时长）。
    param_panel: origami_render::ParamPanel,
    /// 最近打开的 SVG 路径（倒序，最新在前；File → 最近打开 菜单与本地配置共用）。
    recent_files: Vec<String>,
    /// 已写入本地配置的纸张配色（正 / 背），用于检测参数面板配色变化。
    saved_paper_colors: (egui::Color32, egui::Color32),
    /// 已写入本地配置的一步动画时长（秒），用于检测参数面板设置变化。
    saved_step_duration: f32,
    /// 已写入本地配置的导出分辨率，用于检测参数面板设置变化。
    saved_export_resolution: origami_render::ExportResolution,
    /// 已写入本地配置的舞台缩放，用于检测参数面板设置变化。
    saved_stage_zoom: f32,
    /// 已写入本地配置的水平面高度，用于检测参数面板设置变化。
    saved_grid_height: f32,
    /// 参数面板设置待写盘时刻（取色器拖动 / 改数值时逐帧变化，静默片刻后再落盘）。
    param_save_pending: Option<std::time::Instant>,
    /// 当前导入的折痕图（供 3D 舞台按参数求 FoldState 并渲染折叠纸面）。
    pattern: Option<origami_core::types::CreasePattern>,
    /// 待上传到 3D 舞台的 SVG 原始字节（导入时记录，draw 拿到 stage 后光栅化为纸面纹理）。
    pending_paper_texture: Option<Vec<u8>>,
    /// 导入时自动推断的固定底面面片 id（终态支撑面；整段动画保持不变）。
    base_face_auto: Option<i32>,
    /// 用户在 2D 原图点选的固定底面面片 id（`None` = 用自动推断结果）。
    base_face_manual: Option<i32>,
    /// 是否处于“在 2D 图点选固定底面”模式。
    base_pick_mode: bool,
    /// 已记录的求解 warning（按文本去重，避免播放时逐帧刷屏；换图时清空）。
    logged_solve_warnings: HashSet<String>,
    /// 上次已记日志的纸厚（仅用于确认厚度输入已接到 `state_at` 重算）。
    logged_thickness: f32,
    /// 上次提交给 3D 舞台的纸张参数快照；未变化时不重复求值 / 上传网格。
    paper_key: Option<PaperKey>,
    /// SVG 原始折痕描边不透明度（3D 折痕线渲染用；无记录按 1.0）。
    crease_opacity: std::collections::HashMap<i32, f32>,
    /// 悬浮日志面板组件（渲染逻辑在 origami-render）。
    log_panel: origami_render::LogPanel,
    /// 是否正在用左键拖拽旋转舞台相机（02 §2）。
    camera_dragging: bool,
    /// 启动从 layout.json 读到的组件几何，待首帧绘制前按锚点换算应用。
    pending_restore: Vec<(&'static str, OverlayRect)>,
    /// 日志（内存记录供面板显示 + 按天滚动落盘）。
    log: Logger,
}

impl Default for AppUi {
    fn default() -> Self {
        let param_defaults = origami_render::ParamValues::default();
        AppUi {
            show_overlay: true,
            show_gizmo: true,
            show_param: true,
            show_log: true,
            show_about: false,
            theme: UiTheme::White,
            status: String::new(),
            svg_overlay: origami_render::SvgOverlay::new(),
            gizmo: origami_render::Gizmo::new(),
            play_bar: origami_render::PlayBar::new(),
            playing: false,
            step_target: None,
            param_panel: origami_render::ParamPanel::new(),
            recent_files: Vec::new(),
            saved_paper_colors: (param_defaults.paper_front, param_defaults.paper_back),
            saved_step_duration: param_defaults.step_duration,
            saved_export_resolution: param_defaults.export_resolution,
            saved_stage_zoom: param_defaults.stage_zoom,
            saved_grid_height: param_defaults.grid_height,
            param_save_pending: None,
            pattern: None,
            pending_paper_texture: None,
            base_face_auto: None,
            base_face_manual: None,
            base_pick_mode: false,
            logged_solve_warnings: HashSet::new(),
            logged_thickness: 0.0,
            paper_key: None,
            crease_opacity: std::collections::HashMap::new(),
            log_panel: origami_render::LogPanel::new(),
            camera_dragging: false,
            pending_restore: Vec::new(),
            log: Logger::new(),
        }
    }
}

impl AppUi {
    /// 把当前主题应用到 egui 界面风格（窗口 / 对话框 / 悬浮框配色）。
    pub fn apply_theme(&self, ctx: &egui::Context) {
        self.theme.apply_egui(ctx);
    }

    /// 启动初始化布局：读取应用配置目录的 `layout.json`（02 §8.3），
    /// 恢复主题 / 显隐并把几何暂存到 `pending_restore`（首帧绘制前应用）。
    /// 无文件 / 损坏时用默认布局，并记一条 info 日志。
    pub fn init_layout(&mut self, ctx: &egui::Context, menu: Option<&AppMenu>) {
        match layout::load() {
            LoadOutcome::Loaded(layout_data, settings) => {
                self.apply_layout(&layout_data, menu, ctx);
                self.apply_settings(&settings, menu);
                self.log.info("已加载 layout.json");
            }
            LoadOutcome::Missing => {
                self.apply_theme(ctx);
                self.sync_menu_checks(menu);
                self.refresh_recent_menu(menu);
                self.log.info("未找到 layout.json，使用默认布局");
            }
            LoadOutcome::Corrupt(err) => {
                self.apply_theme(ctx);
                self.sync_menu_checks(menu);
                self.refresh_recent_menu(menu);
                self.log
                    .info(format!("layout.json 解析失败，使用默认布局: {err}"));
            }
        }
    }

    /// 恢复本地配置中的参数面板配色 / 一步动画时长与最近打开历史
    /// （并同步 File → 最近打开 子菜单）。
    fn apply_settings(&mut self, settings: &layout::AppSettings, menu: Option<&AppMenu>) {
        let values = self.param_panel.values_mut();
        values.paper_front = settings.paper_front;
        values.paper_back = settings.paper_back;
        values.step_duration = settings.step_duration;
        values.export_resolution = settings.export_resolution;
        values.stage_zoom = settings.stage_zoom;
        values.grid_height = settings.grid_height;
        self.saved_paper_colors = (settings.paper_front, settings.paper_back);
        self.saved_step_duration = settings.step_duration;
        self.saved_export_resolution = settings.export_resolution;
        self.saved_stage_zoom = settings.stage_zoom;
        self.saved_grid_height = settings.grid_height;
        self.recent_files = settings.recent_files.clone();
        self.recent_files.truncate(layout::MAX_RECENT);
        self.refresh_recent_menu(menu);
    }

    /// 用当前最近打开历史重建 File → 最近打开 子菜单。
    fn refresh_recent_menu(&self, menu: Option<&AppMenu>) {
        if let Some(menu) = menu {
            menu.update_recent(&self.recent_files);
        }
    }

    /// 把菜单勾选状态同步为当前 UI 状态（主题 / 各组件显隐）。
    fn sync_menu_checks(&self, menu: Option<&AppMenu>) {
        if let Some(menu) = menu {
            menu.set_theme_checked(self.theme);
            menu.set_overlay_checked(self.show_overlay);
            menu.set_gizmo_checked(self.show_gizmo);
            menu.set_param_checked(self.show_param);
            menu.set_log_checked(self.show_log);
        }
    }

    /// 应用读到的布局：恢复主题 / 各组件显隐，并暂存几何待首帧绘制前换算为锚点偏移。
    fn apply_layout(&mut self, layout_data: &origami_core::types::PanelLayout, menu: Option<&AppMenu>, ctx: &egui::Context) {
        self.theme = match layout_data.theme {
            origami_core::types::Theme::Black => UiTheme::Black,
            origami_core::types::Theme::White => UiTheme::White,
        };
        self.theme.apply_egui(ctx);
        self.pending_restore.clear();
        for (panel, rect) in &layout_data.panels {
            if !layout::is_persisted(*panel) {
                continue;
            }
            let Some(overlay_id) = layout::overlay_id(*panel) else {
                continue;
            };
            match panel {
                origami_core::types::PanelId::SvgOverlay => self.show_overlay = rect.visible,
                // 球轴位置固定，不参与布局持久化（见 layout::is_persisted）。
                origami_core::types::PanelId::GizmoBall => {}
                origami_core::types::PanelId::ParamPanel => self.show_param = rect.visible,
                // 播放控制条始终显示（02 §7.2：不在显隐控制内），忽略保存的 visible。
                origami_core::types::PanelId::PlayBar => {}
                origami_core::types::PanelId::LogPanel => self.show_log = rect.visible,
            }
            // MOVE_ONLY 的面板（如参数面板）不允许用户缩放，尺寸由代码控制：
            // 恢复布局时忽略 layout.json 中的 w, h，始终使用默认尺寸。
            let config = origami_render::overlay_config(overlay_id);
            let (w, h) = if !config.resizable {
                origami_render::overlay_default_size(overlay_id).unwrap_or((rect.w, rect.h))
            } else {
                (rect.w, rect.h)
            };
            self.pending_restore.push((
                overlay_id,
                OverlayRect {
                    x: rect.x,
                    y: rect.y,
                    w,
                    h,
                },
            ));
        }
        self.sync_menu_checks(menu);
    }

    /// View → save：把当前各悬浮组件的位置 / 尺寸 / 显隐与主题写入 `layout.json`
    /// （02 §7.2 / §8.3，唯一手动保存入口；成功后记 info 日志）。
    fn save_layout(&mut self, ctx: &egui::Context) {
        use origami_core::types::{PanelId, PanelLayout, PanelRect, Theme};

        let mut panel_layout = PanelLayout {
            theme: match self.theme {
                UiTheme::Black => Theme::Black,
                UiTheme::White => Theme::White,
            },
            panels: std::collections::HashMap::new(),
        };
        for panel in [
            PanelId::SvgOverlay,
            PanelId::GizmoBall,
            PanelId::PlayBar,
            PanelId::ParamPanel,
            PanelId::LogPanel,
        ] {
            // 固定位置的组件（如球轴）不写入 layout.json（见 layout::is_persisted）。
            if !layout::is_persisted(panel) {
                continue;
            }
            let Some(overlay_id) = layout::overlay_id(panel) else {
                continue;
            };
            let Some(rect) = origami_render::overlay_rect(ctx, overlay_id) else {
                continue;
            };
            let visible = match panel {
                PanelId::SvgOverlay => self.show_overlay,
                PanelId::GizmoBall => self.show_gizmo,
                PanelId::ParamPanel => self.show_param,
                PanelId::PlayBar => true,
                PanelId::LogPanel => self.show_log,
            };
            // MOVE_ONLY 的面板（如参数面板）不允许用户缩放，尺寸由代码控制：
            // 保存时写入默认尺寸（而不是实际尺寸，虽然实际尺寸也是默认尺寸）。
            let config = origami_render::overlay_config(overlay_id);
            let (w, h) = if !config.resizable {
                origami_render::overlay_default_size(overlay_id).unwrap_or((rect.w, rect.h))
            } else {
                (rect.w, rect.h)
            };
            panel_layout.panels.insert(
                panel,
                PanelRect {
                    x: rect.x,
                    y: rect.y,
                    w,
                    h,
                    visible,
                },
            );
        }
        // 同时写入参数面板设置（配色 / 一步动画时长）与最近打开历史（与布局共用 layout.json）。
        let values = self.param_panel.values();
        let settings = layout::AppSettings {
            paper_front: values.paper_front,
            paper_back: values.paper_back,
            step_duration: values.step_duration,
            export_resolution: values.export_resolution,
            stage_zoom: values.stage_zoom,
            grid_height: values.grid_height,
            recent_files: self.recent_files.clone(),
        };
        match layout::save(&panel_layout, &settings) {
            Ok(path) => {
                self.saved_paper_colors = (settings.paper_front, settings.paper_back);
                self.saved_step_duration = settings.step_duration;
                self.saved_export_resolution = settings.export_resolution;
                self.saved_stage_zoom = settings.stage_zoom;
                self.saved_grid_height = settings.grid_height;
                self.param_save_pending = None;
                self.status = format!("已保存布局: {}", path.display());
                self.log
                    .info(format!("layout 保存成功: {}", path.display()));
            }
            Err(e) => {
                self.status = format!("布局保存失败: {e}");
                self.log.error(format!("layout 保存失败: {e}"));
            }
        }
    }

    /// 日志文件所在目录（供启动时记录路径）。
    pub fn log_dir(&self) -> Option<&std::path::Path> {
        self.log.logs_dir()
    }

    pub fn log_info(&mut self, message: impl Into<String>) {
        self.log.info(message);
    }

    pub fn log_warn(&mut self, message: impl Into<String>) {
        self.log.warn(message);
    }

    pub fn log_error(&mut self, message: impl Into<String>) {
        self.log.error(message);
    }

    /// 当前生效的固定底面面片 id（手动指定优先，否则用导入时自动推断的支撑面）。
    fn resolved_base_face(&self) -> Option<i32> {
        self.base_face_manual.or(self.base_face_auto)
    }

    /// 载入 SVG：先解析校验（记录解析错误 / 告警），再交给 2D 悬浮窗光栅化显示。
    pub fn load_svg(
        &mut self,
        ctx: &egui::Context,
        svg: Vec<u8>,
        label: &str,
        menu: Option<&AppMenu>,
    ) -> Result<(), String> {
        let file_name = std::path::Path::new(label)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(label)
            .to_owned();
        self.log.set_current_file(&file_name);
        self.log.info(format!("导入 SVG: {label}"));

        let mut validation_issue_count = 0usize;
        let parsed = match origami_svg::parse_svg(&svg) {
            Ok(report) => {
                for warning in &report.warnings {
                    self.log
                        .warn(format!("{}: {}", warning.code.code(), warning.message));
                }
                // 合法性校验（算法 2）：只提示不阻断，issues → warning，notes → info。
                let validation = origami_core::validate_vertex(&report.value.0);
                validation_issue_count = validation.issues.len();
                for note in &validation.notes {
                    self.log.info(note.clone());
                }
                for issue in &validation.issues {
                    self.log.warn(issue.message());
                }
                Some(report.value)
            }
            Err(issue) => {
                self.log
                    .error(format!("{}: {}", issue.code.code(), issue.message));
                None
            }
        };
        let crease_count = parsed.as_ref().map(|(cp, _)| cp.creases.len()).unwrap_or(0);
        let face_count = parsed.as_ref().map(|(cp, _)| cp.faces.len()).unwrap_or(0);

        // 3D 纸面纹理用：整张 SVG（含文字）光栅化后按 UV 贴到折叠纸面。
        self.pending_paper_texture = Some(svg.clone());

        match self.svg_overlay.set_svg(ctx, svg) {
            Ok(()) => {
                if let Some((pattern, visual)) = parsed {
                    // 参数面板：步号上界 N 来自解析结果（折叠解算接入前仅更新上限并把进度归零）。
                    self.param_panel.values_mut().max_step = pattern.n.max(0) as u32;
                    self.param_panel.values_mut().progress = 0.0;
                    // 新文件的步号轴变了，取消进行中的步进动画。
                    self.step_target = None;
                    // 2D 悬浮窗 hover 折痕 steps 列表（02 §3）。
                    self.svg_overlay.set_creases(
                        visual.width,
                        visual.height,
                        pattern.creases.clone(),
                        visual.opacity.clone(),
                    );
                    // 自动固定底：只在导入时按终态支撑面推断一次，之后整段动画不变。
                    let auto_base = origami_core::default_base_face(&pattern);
                    self.base_face_auto = auto_base;
                    self.base_face_manual = None;
                    self.base_pick_mode = false;
                    self.logged_solve_warnings.clear();
                    self.svg_overlay.set_faces(&pattern);
                    match auto_base {
                        Some(id) => self.log.info(format!(
                            "固定底面: 自动选择面片 #{id}（折叠过程中保持不动，可在参数面板点选改底）"
                        )),
                        None => self.log.warn("固定底面: 折痕图无面片，跳过自动推断"),
                    }
                    // 保存折痕图与折痕 opacity 供 3D 舞台求 FoldState 并渲染纸面 + 折痕线。
                    self.crease_opacity = visual.opacity;
                    self.pattern = Some(pattern);
                    self.paper_key = None;
                }
                self.status = format!("已加载 {label}");
                let legality_hint = if validation_issue_count > 0 {
                    format!("，合法性提示 {validation_issue_count} 处")
                } else {
                    String::new()
                };
                self.log.info(format!(
                    "导入成功: {file_name}（{crease_count} 条折痕，{face_count} 个面片{legality_hint}）"
                ));
                self.record_recent(label, menu);
                Ok(())
            }
            Err(e) => {
                self.status = format!("SVG 渲染失败: {e}");
                self.log.error(format!("SVG 渲染失败: {e}"));
                Err(e)
            }
        }
    }

    /// 记录最近打开的 SVG：置顶去重、截断上限，同步 File 菜单并写入本地配置。
    fn record_recent(&mut self, label: &str, menu: Option<&AppMenu>) {
        self.recent_files.retain(|path| path != label);
        self.recent_files.insert(0, label.to_owned());
        self.recent_files.truncate(layout::MAX_RECENT);
        self.refresh_recent_menu(menu);
        if let Err(e) = layout::save_recent_files(&self.recent_files) {
            self.log.warn(format!("最近打开历史保存失败: {e}"));
        }
    }

    /// 处理系统原生菜单动作；返回 `true` 表示请求退出应用。
    pub fn on_menu_action(
        &mut self,
        action: MenuAction,
        proxy: &EventLoopProxy<AppEvent>,
        menu: Option<&AppMenu>,
        ctx: &egui::Context,
    ) -> bool {
        match action {
            MenuAction::ImportSvg => {
                self.log.info("菜单: File → Import SVG…");
                self.start_import_svg(proxy.clone());
            }
            MenuAction::ExportGif => {
                self.start_export(origami_render::ExportFormat::Gif, proxy.clone());
            }
            MenuAction::ExportMp4 => {
                self.start_export(origami_render::ExportFormat::Mp4, proxy.clone());
            }
            MenuAction::OpenRecent(index) => {
                let Some(path) = self.recent_files.get(index).cloned() else {
                    return false;
                };
                self.log.info(format!("菜单: File → 最近打开 → {path}"));
                match std::fs::read(&path) {
                    Ok(svg) => {
                        let _ = self.load_svg(ctx, svg, &path, menu);
                    }
                    Err(e) => {
                        self.status = format!("读取 {path} 失败: {e}");
                        self.log.error(format!("读取 {} 失败: {e}", path));
                    }
                }
            }
            MenuAction::ClearRecent => {
                self.log.info("菜单: File → 清空历史");
                self.recent_files.clear();
                self.refresh_recent_menu(menu);
                match layout::save_recent_files(&self.recent_files) {
                    Ok(_) => {
                        self.status = "已清空最近打开历史".to_owned();
                    }
                    Err(e) => {
                        self.status = format!("清空最近打开历史失败: {e}");
                        self.log
                            .error(format!("最近打开历史保存失败: {e}"));
                    }
                }
            }
            MenuAction::ToggleOverlay => {
                self.show_overlay = !self.show_overlay;
                if let Some(menu) = menu {
                    menu.set_overlay_checked(self.show_overlay);
                }
                self.status = format!("2D overlay: {}", self.show_overlay);
                self.log
                    .info(format!("2D overlay: {}", if self.show_overlay { "显示" } else { "隐藏" }));
            }
            MenuAction::ToggleGizmo => {
                self.show_gizmo = !self.show_gizmo;
                if let Some(menu) = menu {
                    menu.set_gizmo_checked(self.show_gizmo);
                }
                self.status = format!("球轴: {}", self.show_gizmo);
                self.log
                    .info(format!("球轴: {}", if self.show_gizmo { "显示" } else { "隐藏" }));
            }
            MenuAction::ToggleParam => {
                self.show_param = !self.show_param;
                if let Some(menu) = menu {
                    menu.set_param_checked(self.show_param);
                }
                self.status = format!("参数面板: {}", self.show_param);
                self.log.info(format!(
                    "参数面板: {}",
                    if self.show_param { "显示" } else { "隐藏" }
                ));
            }
            MenuAction::ToggleLog => {
                self.show_log = !self.show_log;
                if let Some(menu) = menu {
                    menu.set_log_checked(self.show_log);
                }
                self.status = format!("日志面板: {}", self.show_log);
                self.log
                    .info(format!("日志面板: {}", if self.show_log { "显示" } else { "隐藏" }));
            }
            MenuAction::ThemeBlack => self.switch_theme(UiTheme::Black, menu, ctx),
            MenuAction::ThemeWhite => self.switch_theme(UiTheme::White, menu, ctx),
            MenuAction::SaveLayout => {
                self.log.info("菜单: View → save");
                self.save_layout(ctx);
            }
            MenuAction::About => {
                self.show_about = true;
                self.log.info("打开 About 对话框");
            }
            MenuAction::Exit => {
                self.log.info("菜单: Exit，退出应用");
                return true;
            }
        }
        false
    }

    /// 切换 UI 主题：同步 egui 视觉风格、2D 悬浮窗配色与原生菜单勾选状态。
    fn switch_theme(&mut self, theme: UiTheme, menu: Option<&AppMenu>, ctx: &egui::Context) {
        self.theme = theme;
        self.theme.apply_egui(ctx);
        if let Some(menu) = menu {
            menu.set_theme_checked(theme);
        }
        let label = match theme {
            UiTheme::White => "白",
            UiTheme::Black => "黑",
        };
        self.status = format!("主题: {label}");
        self.log.info(format!("主题切换: {label}"));
    }

    /// File → Import SVG…：后台线程打开文件对话框，选完经 proxy 发回主线程加载。
    fn start_import_svg(&mut self, proxy: EventLoopProxy<AppEvent>) {
        self.status = "打开文件对话框…".to_owned();
        std::thread::spawn(move || {
            if let Some(path) = rfd::FileDialog::new()
                .set_title("导入 SVG 折痕图")
                .add_filter("SVG", &["svg"])
                .pick_file()
            {
                let _ = proxy.send_event(AppEvent::OpenSvg(path));
            }
        });
    }

    /// File → 导出 gif / mp4：后台线程选保存路径，选完发回主线程执行渲染与编码
    /// （wgpu 设备 / 队列只在主线程使用，避免跨线程同步）。
    fn start_export(&mut self, format: origami_render::ExportFormat, proxy: EventLoopProxy<AppEvent>) {
        if self.pattern.is_none() {
            self.status = "请先导入 SVG 再导出".to_owned();
            self.log.warn("导出: 尚未导入 SVG");
            return;
        }
        let label = match format {
            origami_render::ExportFormat::Gif => "导出 GIF",
            origami_render::ExportFormat::Mp4 => "导出 MP4",
        };
        self.status = format!("{label}: 选择保存路径…");
        self.log.info(format!("菜单: File → {label}"));
        std::thread::spawn(move || {
            let path = match format {
                origami_render::ExportFormat::Gif => rfd::FileDialog::new()
                    .set_title("导出 GIF 动画")
                    .add_filter("GIF", &["gif"])
                    .save_file(),
                origami_render::ExportFormat::Mp4 => rfd::FileDialog::new()
                    .set_title("导出 MP4 视频")
                    .add_filter("MP4", &["mp4"])
                    .save_file(),
            };
            if let Some(path) = path {
                let _ = proxy.send_event(AppEvent::ExportFrame(format, path));
            }
        });
    }

    /// 按当前相机 / 配色 / 纸厚把折叠过程导出为 gif 或 mp4（M5-T4，TC-E-01~03）。
    pub fn export_animation(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        stage: &mut origami_render::Stage,
        format: origami_render::ExportFormat,
        path: &std::path::Path,
    ) -> Result<String, String> {
        let pattern = self
            .pattern
            .as_ref()
            .ok_or_else(|| "尚未导入 SVG".to_string())?
            .clone();
        let values = self.param_panel.values().clone();
        let total_steps = values.max_step;
        if total_steps == 0 {
            return Err("当前 SVG 没有 data-steps，无法导出折叠动画".to_string());
        }
        let base_face = self.resolved_base_face();
        let scale = origami_render::model_scale(&pattern, base_face);
        let thickness = origami_render::thickness_paper_units(values.paper_thickness, scale);
        let front = color_to_rgb(values.paper_front);
        let back = color_to_rgb(values.paper_back);
        let config = origami_render::ExportConfig::for_resolution(
            values.export_resolution,
            self.theme.clear_color(),
        );
        self.log.info(format!(
            "开始导出：{} 步、{} fps、{:.1}s/步、{}x{}、纸厚 {}%、首尾各静止 {:.1}s（共 {} 帧）",
            total_steps,
            config.fps,
            config.seconds_per_step,
            config.width,
            config.height,
            values.paper_thickness,
            config.hold_seconds,
            config.total_frame_count(total_steps)
        ));
        if format == origami_render::ExportFormat::Mp4 {
            self.log.info(format!("mp4 后端: {}", origami_render::mp4_backend_info()));
        }
        let frames = match origami_render::export_frames(
            device,
            queue,
            stage,
            &pattern,
            &config,
            total_steps,
            base_face,
            thickness,
            front,
            back,
            &self.crease_opacity,
        ) {
            Ok(frames) => frames,
            Err(err) => {
                // 导出中途失败也要把舞台恢复到当前进度，避免停留在采样帧。
                self.paper_key = None;
                return Err(err);
            }
        };
        match format {
            origami_render::ExportFormat::Gif => {
                origami_render::encode_gif(&frames, path, config.fps)?;
            }
            origami_render::ExportFormat::Mp4 => {
                origami_render::encode_mp4(&frames, path, config.fps)?;
            }
        }
        // 导出过程改写了 stage 的纸面缓冲；下一帧按当前 p 重新上传即可恢复显示。
        self.paper_key = None;
        Ok(format!("导出完成: {}（{} 帧）", path.display(), frames.len()))
    }

    /// 把本帧键盘操作（按键 / 复制剪切粘贴事件）记到日志，便于排查复制等交互是否到达 egui。
    fn log_key_events(&mut self, ctx: &egui::Context) {
        let events: Vec<String> = ctx.input(|i| {
            i.events
                .iter()
                .filter_map(|event| match event {
                    egui::Event::Copy => Some("键盘: 复制事件 (Copy)".to_owned()),
                    egui::Event::Cut => Some("键盘: 剪切事件 (Cut)".to_owned()),
                    egui::Event::Paste(text) => {
                        Some(format!("键盘: 粘贴事件 (Paste)，剪贴板 {} 字符", text.chars().count()))
                    }
                    egui::Event::PasteImage(_) => Some("键盘: 粘贴图片事件 (PasteImage)".to_owned()),
                    egui::Event::Key {
                        key,
                        pressed: true,
                        modifiers,
                        ..
                    } => Some(format!("键盘: {}{}", modifier_prefix(modifiers), key.name())),
                    _ => None,
                })
                .collect()
        });
        for line in events {
            self.log.info(line);
        }
    }

    /// 相机交互（02 §2 / §8.2）：在舞台空白处左键拖拽旋转、滚轮缩放；
    /// 指针位于悬浮组件之上时由组件优先处理，不触发相机操作。
    fn handle_camera_input(&mut self, ctx: &egui::Context, stage: &mut origami_render::Stage) {
        let (primary_pressed, primary_down, delta, pointer_pos, scroll) = ctx.input(|i| {
            (
                i.pointer.primary_pressed(),
                i.pointer.primary_down(),
                i.pointer.delta(),
                i.pointer.interact_pos(),
                i.smooth_scroll_delta.y,
            )
        });

        // 左键按下：只有按在舞台空白处（不在任何悬浮组件上）才开始旋转；
        // 拖拽一旦开始，直到松开为止持续生效（经过组件上方也不中断）。
        if primary_pressed
            && !self.camera_dragging
            && pointer_pos.is_some_and(|pos| !pointer_over_overlay(ctx, pos))
        {
            self.camera_dragging = true;
        }
        if self.camera_dragging {
            if primary_down {
                if delta != egui::Vec2::ZERO {
                    stage.orbit([delta.x, delta.y]);
                    ctx.request_repaint();
                }
            } else {
                self.camera_dragging = false;
            }
        }

        // 滚轮缩放：只在舞台空白处生效（悬浮组件上的滚动留给组件自己，如日志面板）。
        if scroll != 0.0 && pointer_pos.is_some_and(|pos| !pointer_over_overlay(ctx, pos)) {
            stage.zoom(scroll);
            // 反向同步到参数面板（保持 UI 显示当前缩放，并随配置持久化）。
            self.param_panel.values_mut().stage_zoom = stage.zoom_level();
            ctx.request_repaint();
        }
    }

    /// 绘制悬浮组件与 About 对话框（菜单已改为系统原生菜单，不再在舞台区绘制）。
    pub fn draw(&mut self, ctx: &egui::Context, stage: &mut origami_render::Stage) {
        // 启动恢复 layout.json：必须在任何悬浮窗首次渲染之前应用，
        // 此时 egui 还没记住窗口位置 / 尺寸，首帧即可按保存布局显示。
        if !self.pending_restore.is_empty() {
            for (overlay_id, rect) in self.pending_restore.drain(..) {
                origami_render::set_overlay_rect(ctx, overlay_id, rect);
            }
        }

        // 记录本帧键盘操作（组合键 / 复制粘贴），便于排查复制等交互是否到达 egui。
        self.log_key_events(ctx);

        // 舞台缩放：参数面板值是唯一数据源（启动恢复 / DragValue 改动都从这里来）。
        // 每帧比对，不一致时应用到相机；滚轮改动在 handle_camera_input 里反向回写。
        let panel_zoom = self.param_panel.values().stage_zoom;
        if (panel_zoom - stage.zoom_level()).abs() > 1e-3 {
            stage.set_zoom_level(panel_zoom);
        }

        // 水平面高度：参数面板值是唯一数据源，每帧比对并应用到舞台网格。
        let panel_grid_height = self.param_panel.values().grid_height;
        if (panel_grid_height - stage.grid_height()).abs() > 1e-3 {
            stage.set_grid_height(panel_grid_height);
        }

        // 新导入 SVG：光栅化整图（含文字）并上传 3D 纸面纹理，必须在 update_paper 之前完成。
        if let Some(svg) = self.pending_paper_texture.take() {
            match origami_render::rasterize_svg_texture(&svg) {
                Ok(tex) => {
                    stage.set_paper_texture(&tex);
                    self.paper_key = None; // 强制下一帧重建含 UV 的纸面网格
                }
                Err(e) => self.log.error(format!("3D 纸面纹理生成失败: {e}")),
            }
        }

        // 新一帧的悬浮窗命中记录：把上一帧绘制的悬浮窗矩形轮换为判定基准。
        origami_render::begin_overlay_hit_frame(ctx);
        // 相机交互先于悬浮窗绘制（按上一帧悬浮窗矩形判断指针是否在组件上）。
        self.handle_camera_input(ctx, stage);

        // 左上角 2D 悬浮窗：默认尺寸 / 位置在组件文件
        // origami-render/src/svg_overlay.rs 顶部常量里调整；
        // 之后用户拖拽缩放的尺寸由 egui 记住。
        if self.show_overlay {
            // 当前步（1-based）= floor(p)+1；p = N 或未加载步号时没有进行中的步。
            let current_step = {
                let values = self.param_panel.values();
                if values.max_step > 0 {
                    let next = values.progress.floor() as i32 + 1;
                    (next <= values.max_step as i32).then_some(next)
                } else {
                    None
                }
            };
            self.svg_overlay.set_current_step(current_step);
            self.svg_overlay
                .set_base_state(self.resolved_base_face(), self.base_pick_mode);
            let svg_response = self.svg_overlay.show(ctx, self.theme);
            if let Some(id) = svg_response.picked_face {
                self.base_face_manual = Some(id);
                self.base_pick_mode = false;
                self.status = format!("已指定固定底面: 面片 #{id}");
                self.log.info(format!(
                    "固定底面: 手动指定面片 #{id}（整段折叠动画保持不动）"
                ));
                ctx.request_repaint();
            }
            if let Some(err) = self.svg_overlay.take_error() {
                self.status = format!("SVG 渲染失败: {err}");
                self.log.error(format!("SVG 重光栅化失败: {err}"));
            }
        }

        // 右上角球轴悬浮窗：显示当前相机朝向 + 复位按钮（view 菜单「球轴」控制显隐）。
        if self.show_gizmo {
            let response = self.gizmo.show(ctx, stage.camera(), self.theme);
            if response.reset_clicked {
                // 球轴复位图标：恢复默认朝向与目标点，保留用户当前缩放。
                stage.reset_camera_keep_zoom();
                self.status = "相机已复位".to_owned();
                self.log.info("相机复位: 球轴图标恢复默认朝向（保留舞台缩放）");
                ctx.request_repaint();
            }
        }

        // 顶部居中播放控制条（02 §7.2：始终显示，不在 view 菜单显隐控制内）。
        let play_action = self.play_bar.show(ctx, self.playing, self.theme);
        if play_action.prev_clicked {
            let n = self.param_panel.values().max_step as f32;
            let before = self.param_panel.values().progress;
            // 步进动画进行中再点：以上一次的目标刻度为基准继续跳。
            let base = self.step_target.unwrap_or(before);
            let target = prev_step(base, n);
            self.playing = false;
            self.log.info(format!("上一步: p {before:.2} → {target:.0}"));
            // 不直接跳变：记录目标，由下方过渡动画逐步移动到目标 step 边界。
            self.step_target = ((target - before).abs() > STEP_EPS).then_some(target);
            ctx.request_repaint();
        }
        if play_action.next_clicked {
            let n = self.param_panel.values().max_step as f32;
            let before = self.param_panel.values().progress;
            let base = self.step_target.unwrap_or(before);
            let target = next_step(base, n);
            self.playing = false;
            self.log.info(format!("下一步: p {before:.2} → {target:.0}"));
            self.step_target = ((target - before).abs() > STEP_EPS).then_some(target);
            ctx.request_repaint();
        }
        if play_action.play_pause_clicked {
            let n = self.param_panel.values().max_step;
            // 播放与步进动画互斥：点播放先取消进行中的一步过渡。
            self.step_target = None;
            if self.playing {
                // 暂停：停住当前 p（02 §5.2）。
                self.playing = false;
                let p = self.param_panel.values().progress;
                self.log.info(format!("播放: 暂停（p = {p:.2}）"));
            } else if n == 0 {
                self.log.warn("播放: 当前没有可播放的步号（请先导入 SVG）");
            } else {
                // 已在终点再点播放 → 从 0 重新开始。
                if self.param_panel.values().progress >= n as f32 {
                    self.param_panel.values_mut().progress = 0.0;
                }
                self.playing = true;
                let p = self.param_panel.values().progress;
                self.log.info(format!("播放: 从 p = {p:.2} 开始"));
            }
            ctx.request_repaint();
        }
        if play_action.reset_clicked {
            // 恢复初始状态：折叠进度回到 0、停止播放 / 步进过渡。
            // 相机保持当前视角与缩放（复位不再恢复默认旋转视角）；
            // 手动指定的固定底面（含正在进行的点选模式）保持不变：它是用户选的观察基准，
            // 不属于播放状态；纸张配色 / 纸厚等用户设置同样保持不变。
            self.playing = false;
            self.step_target = None;
            self.param_panel.values_mut().progress = 0.0;
            self.status = "已恢复到初始状态".to_owned();
            self.log.info("复位: 折叠进度回到 0、停止播放（相机视角、固定底面与舞台缩放保持不变）");
            ctx.request_repaint();
        }

        // 一步动画时长（秒，参数面板可调）：步进过渡与播放推进共用。
        let step_duration = self.param_panel.values().step_duration;

        // 播放推进：每步耗时 = 一步动画时长，p 线性增长到 N 后自动停止；
        // 每帧由 state_at(p) 纯函数求值，不逐帧累加折叠状态（02 §5.2）。
        if self.playing {
            let dt = ctx.input(|i| i.stable_dt).min(0.1);
            let n = self.param_panel.values().max_step as f32;
            if n <= 0.0 {
                self.playing = false;
            } else {
                let values = self.param_panel.values_mut();
                let next = advance_play(values.progress, n, dt, step_duration);
                values.progress = next;
                if next >= n {
                    self.playing = false;
                    self.log.info(format!("播放: 到达终点 p = {n:.0}，自动停止"));
                }
            }
            ctx.request_repaint();
        }

        // 上一步 / 下一步过渡动画：从当前 p 平滑移动到目标 step 边界（不跳过动画），
        // 每步耗时 = 参数面板的「一步动画时长」。
        if !self.playing {
            if let Some(target) = self.step_target {
                let dt = ctx.input(|i| i.stable_dt).min(0.1);
                let before = self.param_panel.values().progress;
                let next = advance_toward(before, target, dt, step_duration);
                if next == target {
                    self.param_panel.values_mut().progress = target;
                    self.step_target = None;
                } else {
                    self.param_panel.values_mut().progress = next;
                    ctx.request_repaint();
                }
            }
        }

        // 右上区域参数面板（球轴正下方，view 菜单「参数」控制显隐）。
        if self.show_param {
            let progress_before_panel = self.param_panel.values().progress;
            let face_id_range = self.pattern.as_ref().and_then(|pattern| {
                Some((
                    pattern.faces.iter().map(|face| face.id).min()?,
                    pattern.faces.iter().map(|face| face.id).max()?,
                ))
            });
            let base_state = origami_render::ParamBaseState {
                face: self.resolved_base_face(),
                manual: self.base_face_manual.is_some(),
                picking: self.base_pick_mode,
                face_id_range,
            };
            let param = self.param_panel.show(ctx, self.theme, base_state);
            // 配色 / 进度 / 纸厚 / 一步动画时长变化时由下方纸面同步逻辑消费。
            let _ = param.values_changed;
            if param.pick_base_clicked {
                if self.pattern.is_some() {
                    self.base_pick_mode = !self.base_pick_mode;
                    self.status = if self.base_pick_mode {
                        "在 2D 原图点选固定底面".to_owned()
                    } else {
                        "已取消点选固定底面".to_owned()
                    };
                    self.log.info(format!("固定底面: {}", self.status));
                } else {
                    self.log.warn("固定底面: 请先导入 SVG");
                }
                ctx.request_repaint();
            }
            if let Some(id) = param.base_face_input {
                self.base_face_manual = Some(id);
                self.base_pick_mode = false;
                self.status = format!("已指定固定底面: 面片 #{id}");
                self.log.info(format!(
                    "固定底面: 手动输入面片 #{id}（整段折叠动画保持不动）"
                ));
                ctx.request_repaint();
            }
            if param.auto_base_clicked {
                self.base_face_manual = None;
                self.base_pick_mode = false;
                self.status = "固定底面: 自动推断".to_owned();
                self.log.info(format!(
                    "固定底面: 恢复自动推断（面片 #{}）",
                    self.base_face_auto
                        .map_or_else(|| "无".to_owned(), |id| id.to_string())
                ));
                ctx.request_repaint();
            }
            // 用户拖动折叠程度滑动条：以用户 seek 为准，取消进行中的步进过渡动画。
            if self.param_panel.values().progress != progress_before_panel {
                self.step_target = None;
            }
        }

        // 参数面板设置（配色 / 一步动画时长）变化：静默片刻后写入本地配置 layout.json。
        {
            let values = self.param_panel.values();
            let thickness = values.paper_thickness;
            if (thickness - self.logged_thickness).abs() > 1e-6 {
                self.logged_thickness = thickness;
                self.log.info(format!(
                    "纸厚: 模型跨度的 {thickness:.1}%（已提交 state_at 重算面片变换）"
                ));
            }
            let colors = (values.paper_front, values.paper_back);
            let duration = values.step_duration;
            let resolution = values.export_resolution;
            let stage_zoom = values.stage_zoom;
            let grid_height = values.grid_height;
            if colors != self.saved_paper_colors
                || duration != self.saved_step_duration
                || resolution != self.saved_export_resolution
                || (stage_zoom - self.saved_stage_zoom).abs() > 1e-4
                || (grid_height - self.saved_grid_height).abs() > 1e-4
            {
                self.saved_paper_colors = colors;
                self.saved_step_duration = duration;
                self.saved_export_resolution = resolution;
                self.saved_stage_zoom = stage_zoom;
                self.saved_grid_height = grid_height;
                self.param_save_pending = Some(std::time::Instant::now());
            }
        }
        if let Some(since) = self.param_save_pending {
            if since.elapsed() >= COLOR_SAVE_DEBOUNCE {
                self.param_save_pending = None;
                let (front, back) = self.saved_paper_colors;
                let duration = self.saved_step_duration;
                let resolution = self.saved_export_resolution;
                let stage_zoom = self.saved_stage_zoom;
                let grid_height = self.saved_grid_height;
                match layout::save_param_settings(
                    front,
                    back,
                    duration,
                    resolution,
                    stage_zoom,
                    grid_height,
                ) {
                    Ok(_) => self.log.info(format!(
                        "参数面板设置已保存到本地配置: 正面 {} / 背面 {} / 一步动画 {duration:.2} s / 导出 {} / 舞台缩放 {stage_zoom:.2}× / 水平面高度 {grid_height:.1} z",
                        layout::color_to_hex(front),
                        layout::color_to_hex(back),
                        resolution.label(),
                    )),
                    Err(e) => self.log.error(format!("参数面板设置保存失败: {e}")),
                }
            } else {
                ctx.request_repaint_after(COLOR_SAVE_DEBOUNCE - since.elapsed());
            }
        }

        // 3D 舞台纸面：按参数面板的折叠进度 / 纸厚求 FoldState，更新面片变换与配色。
        if let Some(pattern) = &self.pattern {
            let base_face = self.resolved_base_face();
            let key = PaperKey::from_values(self.param_panel.values(), base_face);
            if self.paper_key != Some(key) {
                let values = self.param_panel.values();
                // UI 纸厚是模型跨度百分比（1% = 0.08 世界单位）；核心 FK 在展开图纸
                // 坐标里做 hinge offset，统一由 render 层换算，避免单位混乱导致缝隙过大。
                let scale = origami_render::model_scale(pattern, base_face);
                let thickness = origami_render::thickness_paper_units(values.paper_thickness, scale);
                let state = origami_core::state_at(
                    pattern,
                    origami_core::types::SolveParams {
                        p: values.progress,
                        thickness,
                        base_face,
                    },
                );
                // 求解告警按文本去重：同一欠约束折痕在播放过程中只记一次，避免刷屏。
                for warning in &state.warnings {
                    if self.logged_solve_warnings.insert(warning.clone()) {
                        self.log.warn(warning.clone());
                    }
                }
                let front = color_to_rgb(values.paper_front);
                let back = color_to_rgb(values.paper_back);
                stage.update_paper(
                    pattern,
                    &state,
                    base_face,
                    thickness,
                    front,
                    back,
                    &self.crease_opacity,
                );
                self.paper_key = Some(key);
                ctx.request_repaint();
            }
        }

        // 左下角悬浮日志面板（隐藏后新消息仍在后台累积）。
        if self.show_log {
            self.log_panel.show(ctx, self.log.entries(), self.theme);
        }

        // 所有 overlay 的拖动 / 缩放调整结果（xywh）由 overlay 公共层统一跟踪，
        // 这里一次性取出并写日志（新增悬浮组件无需再单独接日志）。
        let geometry_events = origami_render::drain_overlay_geometry_events(ctx);
        if !geometry_events.is_empty() {
            for (id, geometry) in geometry_events {
                let name = origami_render::overlay_display_name(&id);
                self.log
                    .info(format!("{name}调整: {}", geometry.format_xywh()));
            }
            // 刚写入的日志需要下一帧才显示到日志面板。
            ctx.request_repaint();
        }

        // About 对话框。
        if self.show_about {
            egui::Window::new("About origami")
                .collapsible(false)
                .resizable(false)
                .show(ctx, |ui| {
                    ui.label("origami — SVG 折纸 3D 查看器");
                    ui.label("M0 骨架：3D 舞台 + 2D 悬浮窗 + 菜单");
                    if ui.button("Close").clicked() {
                        self.show_about = false;
                    }
                });
        }
    }
}

/// 参数面板设置写盘去抖：取色器拖动 / 数值编辑时值逐帧变化，静止这么久后才写入本地配置。
const COLOR_SAVE_DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(400);

/// 一步动画最短时长下限（防御非法 / 极小值导致速度为无穷大）。
const MIN_STEP_DURATION: f32 = 0.01;

/// 朝向目标线性移动一帧：`dt` 秒内移动 `dt / step_duration` 个步号单位，
/// 不越过目标（用于上一步 / 下一步过渡动画）。
fn advance_toward(progress: f32, target: f32, dt: f32, step_duration: f32) -> f32 {
    let step = dt.max(0.0) / step_duration.max(MIN_STEP_DURATION);
    if progress < target {
        (progress + step).min(target)
    } else if progress > target {
        (progress - step).max(target)
    } else {
        progress
    }
}

/// 播放推进一帧：每步耗时 = `step_duration` 秒，`progress` 向 `max_step` 线性前进并钳制。
fn advance_play(progress: f32, max_step: f32, dt: f32, step_duration: f32) -> f32 {
    let n = max_step.max(0.0);
    advance_toward(progress.clamp(0.0, n), n, dt, step_duration).clamp(0.0, n)
}

/// 步进整点判定容差（避免浮点误差把 2.0000001 当成非整数）。
const STEP_EPS: f32 = 1e-4;

/// 上一步（02 §5.2）：`p` 跳到当前步起点整数刻度（向下取整）；若已在整数点则减 1；
/// 最小停 `0`。
fn prev_step(progress: f32, max_step: f32) -> f32 {
    let n = max_step.max(0.0);
    let p = progress.clamp(0.0, n);
    if p <= STEP_EPS {
        return 0.0;
    }
    let floor = p.floor();
    let target = if (p - floor).abs() <= STEP_EPS {
        floor - 1.0
    } else {
        floor
    };
    target.clamp(0.0, n)
}

/// 下一步（02 §5.2）：`p` 跳到下一步起点整数刻度（向上取整）；若已在整数点则加 1；
/// 最大停 `max_step`。
fn next_step(progress: f32, max_step: f32) -> f32 {
    let n = max_step.max(0.0);
    let p = progress.clamp(0.0, n);
    let ceil = p.ceil();
    let target = if (ceil - p).abs() <= STEP_EPS {
        ceil + 1.0
    } else {
        ceil
    };
    target.clamp(0.0, n)
}

/// 纸张渲染参数快照：折叠进度 / 纸厚 / 正背面配色 / 固定底面任一变化才重新求值并上传网格。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PaperKey {
    progress_bits: u32,
    thickness_bits: u32,
    base_face: Option<i32>,
    front: [u8; 4],
    back: [u8; 4],
}

impl PaperKey {
    fn from_values(values: &origami_render::ParamValues, base_face: Option<i32>) -> Self {
        let front = values.paper_front;
        let back = values.paper_back;
        Self {
            progress_bits: values.progress.to_bits(),
            thickness_bits: values.paper_thickness.to_bits(),
            base_face,
            front: [front.r(), front.g(), front.b(), front.a()],
            back: [back.r(), back.g(), back.b(), back.a()],
        }
    }
}

/// sRGB 颜色（0..255）→ 着色器 RGB（0..1）。
fn color_to_rgb(color: egui::Color32) -> [f32; 3] {
    [
        color.r() as f32 / 255.0,
        color.g() as f32 / 255.0,
        color.b() as f32 / 255.0,
    ]
}

/// 修饰键前缀文本（macOS 的 command 输出 Cmd，其它平台输出 Ctrl）。
fn modifier_prefix(modifiers: &egui::Modifiers) -> String {
    let mut prefix = String::new();
    if modifiers.mac_cmd || (cfg!(target_os = "macos") && modifiers.command) {
        prefix.push_str("Cmd+");
    } else if modifiers.ctrl || modifiers.command {
        prefix.push_str("Ctrl+");
    }
    if modifiers.alt {
        prefix.push_str("Alt+");
    }
    if modifiers.shift {
        prefix.push_str("Shift+");
    }
    prefix
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn advance_play_moves_at_fixed_speed() {
        // 一步 1 秒：dt = 0.25s → 前进 0.25。
        assert!((advance_play(0.0, 4.0, 0.25, 1.0) - 0.25).abs() < 1e-5);
        assert!((advance_play(1.5, 4.0, 0.5, 1.0) - 2.0).abs() < 1e-5);
        // 一步 0.5 秒：dt = 0.25s → 前进 0.5。
        assert!((advance_play(0.0, 4.0, 0.25, 0.5) - 0.5).abs() < 1e-5);
    }

    #[test]
    fn advance_play_clamps_at_end() {
        // 到达 N 后不再前进（由调用方检测 >= N 自动停止）。
        assert_eq!(advance_play(3.9, 4.0, 0.5, 1.0), 4.0);
        assert_eq!(advance_play(4.0, 4.0, 0.5, 1.0), 4.0);
    }

    #[test]
    fn advance_play_handles_zero_steps_and_negative_dt() {
        assert_eq!(advance_play(0.5, 0.0, 0.5, 1.0), 0.0);
        assert_eq!(advance_play(1.0, 4.0, -1.0, 1.0), 1.0);
    }

    #[test]
    fn advance_toward_animates_both_directions_and_stops_at_target() {
        // 一步 1 秒，dt = 0.25s：3.0 → 4.0 前进 0.25；4.0 → 3.0 后退 0.25。
        assert!((advance_toward(3.0, 4.0, 0.25, 1.0) - 3.25).abs() < 1e-5);
        assert!((advance_toward(4.0, 3.0, 0.25, 1.0) - 3.75).abs() < 1e-5);
        // 剩余距离小于本帧步长：停在目标，不越过。
        assert_eq!(advance_toward(3.9, 4.0, 0.25, 1.0), 4.0);
        assert_eq!(advance_toward(3.1, 3.0, 0.25, 1.0), 3.0);
        // 已在目标 / 非法时长不产生异常移动。
        assert_eq!(advance_toward(2.0, 2.0, 0.25, 1.0), 2.0);
        assert!(advance_toward(0.0, 1.0, 0.25, 0.0).is_finite());
    }

    #[test]
    fn prev_step_jumps_to_step_start_or_previous_integer() {
        // 非整数：跳到当前步起点（floor）。
        assert_eq!(prev_step(2.5, 4.0), 2.0);
        assert_eq!(prev_step(0.7, 4.0), 0.0);
        // 整数点：减 1。
        assert_eq!(prev_step(2.0, 4.0), 1.0);
        // 钳制：最小停在 0；小数误差按整数处理。
        assert_eq!(prev_step(0.0, 4.0), 0.0);
        assert_eq!(prev_step(-3.0, 4.0), 0.0);
        assert_eq!(prev_step(2.00001, 4.0), 1.0);
    }

    #[test]
    fn next_step_jumps_to_next_boundary_and_clamps_at_n() {
        // 非整数：跳到下一步起点（ceil）。
        assert_eq!(next_step(2.5, 4.0), 3.0);
        assert_eq!(next_step(0.5, 4.0), 1.0);
        // 整数点：加 1。
        assert_eq!(next_step(0.0, 4.0), 1.0);
        assert_eq!(next_step(2.0, 4.0), 3.0);
        // 到头停在 N；小数误差按整数处理。
        assert_eq!(next_step(4.0, 4.0), 4.0);
        assert_eq!(next_step(3.99999, 4.0), 4.0);
        assert_eq!(next_step(3.9999, 4.0), 4.0);
        // 无步号时停 0。
        assert_eq!(next_step(0.0, 0.0), 0.0);
    }
}

/// 指针是否位于悬浮组件（overlay）之上：悬浮窗都在背景层之外的独立 layer，
/// 在组件区域内的操作应优先交给组件（02 §8.2），不触发舞台相机操作。
///
/// 除 egui 的 layer 命中外，还用 `overlay_hit` 检查上一帧悬浮窗的实际矩形
/// （含缩放手柄外扩的边角热区）：按下落在窗口外侧紧贴边角处时 egui 仍在缩放悬浮窗，
/// 但 `layer_id_at` 命中不到窗口，只靠 layer 判定会导致缩放悬浮窗同时旋转舞台。
fn pointer_over_overlay(ctx: &egui::Context, pos: egui::Pos2) -> bool {
    origami_render::overlay_hit(ctx, pos)
        || ctx
            .layer_id_at(pos)
            .is_some_and(|layer| layer.order != egui::Order::Background)
}
