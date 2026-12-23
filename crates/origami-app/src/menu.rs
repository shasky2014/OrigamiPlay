//! 系统原生菜单栏（muda）：File / View / Help。
//!
//! 菜单是操作系统原生控件（Windows 窗口菜单栏 / macOS 应用菜单 / Linux GTK 菜单），
//! 不再在舞台区里用 egui 画菜单。菜单激活事件经 [`muda::MenuEvent::set_event_handler`]
//! 回调转发为主线程事件 [`AppEvent::Menu`]，由事件循环分发给 `ui::AppUi` 执行。

use muda::{CheckMenuItem, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem, Submenu};
use origami_render::UiTheme;
use winit::event_loop::EventLoopProxy;

use crate::AppEvent;

/// 原生菜单动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuAction {
    ImportSvg,
    ExportGif,
    ExportMp4,
    /// 最近打开历史中的第 `index` 项（按时间倒序，0 为最新）。
    OpenRecent(usize),
    /// 清空最近打开历史。
    ClearRecent,
    ToggleOverlay,
    ToggleGizmo,
    ToggleParam,
    ToggleLog,
    ThemeBlack,
    ThemeWhite,
    SaveLayout,
    About,
    Exit,
}

const ID_IMPORT: &str = "file.import_svg";
const ID_EXPORT_GIF: &str = "file.export_gif";
const ID_EXPORT_MP4: &str = "file.export_mp4";
const ID_RECENT_SUBMENU: &str = "file.recent";
const ID_RECENT_ITEM_PREFIX: &str = "file.recent.item.";
const ID_RECENT_EMPTY: &str = "file.recent.empty";
const ID_CLEAR_RECENT: &str = "file.clear_recent";
const ID_EXIT: &str = "file.exit";
const ID_OVERLAY: &str = "view.original_2d";
const ID_GIZMO: &str = "view.gizmo";
const ID_PARAM: &str = "view.param_panel";
const ID_LOG: &str = "view.log_panel";
const ID_THEME_BLACK: &str = "view.theme_black";
const ID_THEME_WHITE: &str = "view.theme_white";
const ID_SAVE: &str = "view.save";
const ID_ABOUT: &str = "help.about";

/// 原生菜单栏句柄：持有 `Menu`（Drop 时会从窗口移除菜单）与需要同步勾选状态的项。
pub struct AppMenu {
    _menu: Menu,
    show_overlay: CheckMenuItem,
    show_gizmo: CheckMenuItem,
    show_param: CheckMenuItem,
    show_log: CheckMenuItem,
    theme_black: CheckMenuItem,
    theme_white: CheckMenuItem,
    /// File → 最近打开 子菜单（历史变化时重建条目）。
    recent_menu: Submenu,
}

impl AppMenu {
    /// 构建 File / View / Help 菜单并安装到主窗口；`recent_files` 为最近打开历史（倒序）。
    pub fn new(window: &winit::window::Window, recent_files: &[String]) -> Result<Self, String> {
        let import = MenuItem::with_id(ID_IMPORT, "Import SVG…", true, None);
        let export_gif = MenuItem::with_id(ID_EXPORT_GIF, "Export GIF…", true, None);
        let export_mp4 = MenuItem::with_id(ID_EXPORT_MP4, "Export MP4…", true, None);
        let recent_menu = Submenu::with_id(ID_RECENT_SUBMENU, "最近打开", true);
        fill_recent_menu(&recent_menu, recent_files);
        let file_sep = PredefinedMenuItem::separator();
        let exit = MenuItem::with_id(ID_EXIT, "Exit", true, None);
        let file = Submenu::with_items(
            "File",
            true,
            &[
                &import,
                &export_gif,
                &export_mp4,
                &recent_menu,
                &file_sep,
                &exit,
            ],
        )
        .map_err(|e| format!("创建 File 菜单失败: {e}"))?;

        let show_overlay =
            CheckMenuItem::with_id(ID_OVERLAY, "Show original (2D)", true, true, None);
        let show_gizmo = CheckMenuItem::with_id(ID_GIZMO, "球轴", true, true, None);
        let show_param = CheckMenuItem::with_id(ID_PARAM, "参数", true, true, None);
        let theme_black = CheckMenuItem::with_id(ID_THEME_BLACK, "黑", true, false, None);
        let theme_white = CheckMenuItem::with_id(ID_THEME_WHITE, "白", true, true, None);
        let theme = Submenu::with_items("主题配色", true, &[&theme_black, &theme_white])
            .map_err(|e| format!("创建主题配色菜单失败: {e}"))?;
        let show_log = CheckMenuItem::with_id(ID_LOG, "日志", true, true, None);
        let view_sep = PredefinedMenuItem::separator();
        let save = MenuItem::with_id(ID_SAVE, "save", true, None);
        let view = Submenu::with_items(
            "View",
            true,
            &[
                &show_overlay,
                &show_gizmo,
                &show_param,
                &show_log,
                &theme,
                &view_sep,
                &save,
            ],
        )
        .map_err(|e| format!("创建 View 菜单失败: {e}"))?;

        let about = MenuItem::with_id(ID_ABOUT, "About…", true, None);
        let help = Submenu::with_items("Help", true, &[&about])
            .map_err(|e| format!("创建 Help 菜单失败: {e}"))?;

        // macOS：系统全局菜单栏第一个子菜单必须是「应用菜单」（显示为粗体应用名），
        // 放 About / Hide / Quit 等标准项；Windows / Linux 无此菜单。
        #[cfg(target_os = "macos")]
        {
            let app = Submenu::with_items(
                "origami",
                true,
                &[
                    &PredefinedMenuItem::about(None, None),
                    &PredefinedMenuItem::separator(),
                    &PredefinedMenuItem::hide(None),
                    &PredefinedMenuItem::hide_others(None),
                    &PredefinedMenuItem::show_all(None),
                    &PredefinedMenuItem::separator(),
                    &PredefinedMenuItem::quit(None),
                ],
            )
            .map_err(|e| format!("创建应用菜单失败: {e}"))?;
            let menu = Menu::with_items(&[&app, &file, &view, &help])
                .map_err(|e| format!("创建菜单栏失败: {e}"))?;
            install_menu(&menu, window)?;
            return Ok(Self {
                _menu: menu,
                show_overlay,
                show_gizmo,
                show_param,
                show_log,
                theme_black,
                theme_white,
                recent_menu,
            });
        }

        #[cfg(not(target_os = "macos"))]
        let menu = Menu::with_items(&[&file, &view, &help])
            .map_err(|e| format!("创建菜单栏失败: {e}"))?;

        install_menu(&menu, window)?;

        Ok(Self {
            _menu: menu,
            show_overlay,
            show_gizmo,
            show_param,
            show_log,
            theme_black,
            theme_white,
            recent_menu,
        })
    }

    /// 菜单项 id → 动作（未知项返回 `None`）。
    pub fn action_for(&self, id: &MenuId) -> Option<MenuAction> {
        if let Some(rest) = id.0.strip_prefix(ID_RECENT_ITEM_PREFIX) {
            return rest.parse::<usize>().ok().map(MenuAction::OpenRecent);
        }
        if *id == ID_IMPORT {
            Some(MenuAction::ImportSvg)
        } else if *id == ID_EXPORT_GIF {
            Some(MenuAction::ExportGif)
        } else if *id == ID_EXPORT_MP4 {
            Some(MenuAction::ExportMp4)
        } else if *id == ID_CLEAR_RECENT {
            Some(MenuAction::ClearRecent)
        } else if *id == ID_EXIT {
            Some(MenuAction::Exit)
        } else if *id == ID_OVERLAY {
            Some(MenuAction::ToggleOverlay)
        } else if *id == ID_GIZMO {
            Some(MenuAction::ToggleGizmo)
        } else if *id == ID_PARAM {
            Some(MenuAction::ToggleParam)
        } else if *id == ID_LOG {
            Some(MenuAction::ToggleLog)
        } else if *id == ID_THEME_BLACK {
            Some(MenuAction::ThemeBlack)
        } else if *id == ID_THEME_WHITE {
            Some(MenuAction::ThemeWhite)
        } else if *id == ID_SAVE {
            Some(MenuAction::SaveLayout)
        } else if *id == ID_ABOUT {
            Some(MenuAction::About)
        } else {
            None
        }
    }

    /// 用最新最近打开历史重建 File → 最近打开 子菜单。
    pub fn update_recent(&self, recent_files: &[String]) {
        fill_recent_menu(&self.recent_menu, recent_files);
    }

    /// 同步 "Show original (2D)" 的勾选状态。
    pub fn set_overlay_checked(&self, checked: bool) {
        self.show_overlay.set_checked(checked);
    }

    /// 同步 "日志" 面板的勾选状态。
    pub fn set_log_checked(&self, checked: bool) {
        self.show_log.set_checked(checked);
    }

    /// 同步 "参数" 面板的勾选状态。
    pub fn set_param_checked(&self, checked: bool) {
        self.show_param.set_checked(checked);
    }

    /// 同步 "球轴" 悬浮窗的勾选状态。
    pub fn set_gizmo_checked(&self, checked: bool) {
        self.show_gizmo.set_checked(checked);
    }

    /// 同步主题配色子菜单（黑 / 白）的勾选状态。
    pub fn set_theme_checked(&self, theme: UiTheme) {
        self.theme_black.set_checked(theme == UiTheme::Black);
        self.theme_white.set_checked(theme == UiTheme::White);
    }

    /// 注册菜单事件回调：经事件循环 proxy 唤醒主线程处理。
    ///
    /// 进程内只应调用一次（`MenuEvent` 全局回调只能设置一次）。
    pub fn forward_events(proxy: EventLoopProxy<AppEvent>) {
        MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
            let _ = proxy.send_event(AppEvent::Menu(event.id));
        }));
    }
}

/// 重建「最近打开」子菜单：按倒序列出历史路径 + 分隔线 + 「清空历史」；
/// 历史为空时显示禁用的占位项。
fn fill_recent_menu(submenu: &Submenu, recent_files: &[String]) {
    while submenu.remove_at(0).is_some() {}
    if recent_files.is_empty() {
        let empty = MenuItem::with_id(ID_RECENT_EMPTY, "（无最近打开）", false, None);
        let _ = submenu.append(&empty);
        return;
    }
    for (index, path) in recent_files.iter().enumerate() {
        let item = MenuItem::with_id(
            format!("{ID_RECENT_ITEM_PREFIX}{index}"),
            path,
            true,
            None,
        );
        let _ = submenu.append(&item);
    }
    let sep = PredefinedMenuItem::separator();
    let clear = MenuItem::with_id(ID_CLEAR_RECENT, "清空历史", true, None);
    let _ = submenu.append(&sep);
    let _ = submenu.append(&clear);
}

/// 把菜单栏挂到窗口（Windows：`SetMenu`；其它平台后续接入）。
#[cfg(target_os = "windows")]
fn install_menu(menu: &Menu, window: &winit::window::Window) -> Result<(), String> {
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let handle = window
        .window_handle()
        .map_err(|e| format!("获取窗口句柄失败: {e}"))?;
    match handle.as_raw() {
        RawWindowHandle::Win32(hwnd) => {
            // SAFETY: hwnd 来自本进程内仍然存活的 winit 窗口。
            unsafe { menu.init_for_hwnd(hwnd.hwnd.get()) }
                .map_err(|e| format!("安装系统菜单失败: {e}"))
        }
        _ => Err("当前窗口句柄不支持系统菜单".to_owned()),
    }
}

#[cfg(target_os = "macos")]
fn install_menu(menu: &Menu, _window: &winit::window::Window) -> Result<(), String> {
    // macOS 菜单是应用级全局菜单栏（屏幕顶部），不需要窗口句柄：
    // 设置 NSApp 的 mainMenu（winit 默认菜单已在 main.rs 用 with_default_menu(false) 关闭）。
    menu.init_for_nsapp();
    Ok(())
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn install_menu(_menu: &Menu, _window: &winit::window::Window) -> Result<(), String> {
    // TODO: Linux（GTK 菜单，muda `init_for_gtk_window`）后续接入。
    Ok(())
}
