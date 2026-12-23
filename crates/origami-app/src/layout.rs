//! 本地配置持久化：应用配置目录 `layout.json`（02 §8.3，契约 03 §2.5）。
//!
//! - 布局（`theme` + `panels`）：仅用户点击 view → save 时手动写盘；
//! - 参数面板纸张配色（`paperFront` / `paperBack`）与最近打开历史（`recentFiles`）：
//!   改动后自动写盘，写盘时只替换对应字段，不覆盖未手动保存的布局改动；
//! - 启动时读取：无文件 / JSON 损坏回退默认布局，由 app 记 info 日志；
//! - 仅持久化用户可调整的悬浮组件（见 [`is_persisted`]）：固定位置的球轴
//!   （`OverlayConfig::FIXED`）不写入、读取时也忽略；`playBar` / `paramPanel` 已接入。

use std::collections::HashMap;
use std::path::PathBuf;

use egui::Color32;
use origami_core::types::{PanelId, PanelLayout, PanelRect, Theme};

use crate::log::config_dir;

/// 布局文件名（位于应用配置目录）。
const LAYOUT_FILE: &str = "layout.json";
/// 最近打开历史最多保留条数。
pub const MAX_RECENT: usize = 10;
/// 配置键：纸张正面配色（`#rrggbb` 或 `#rrggbbaa`）。
const KEY_PAPER_FRONT: &str = "paperFront";
/// 配置键：纸张背面配色（`#rrggbb` 或 `#rrggbbaa`）。
const KEY_PAPER_BACK: &str = "paperBack";
/// 配置键：最近打开的 SVG 路径列表（按时间倒序，最新在前）。
const KEY_RECENT_FILES: &str = "recentFiles";
/// 配置键：一步动画时长（秒，参数面板可调）。
const KEY_STEP_DURATION: &str = "stepDuration";
/// 配置键：导出动画分辨率预设（p360 / p720 / p1080 / p1440）。
const KEY_EXPORT_RESOLUTION: &str = "exportResolution";
/// 配置键：舞台缩放倍数（1.0 = 初始距离，越大越近；复位不重置）。
const KEY_STAGE_ZOOM: &str = "stageZoom";
/// 配置键：水平面高度（世界单位 z，负值在模型下方）。
const KEY_GRID_HEIGHT: &str = "gridHeight";

/// `layout.json` 中布局之外的应用设置：参数面板配色 / 一步动画时长 + 最近打开历史。
#[derive(Debug, Clone, PartialEq)]
pub struct AppSettings {
    /// 纸张正面配色（参数面板）。
    pub paper_front: Color32,
    /// 纸张背面配色（参数面板）。
    pub paper_back: Color32,
    /// 一步动画时长（秒，上一步 / 下一步动画与播放每步耗时）。
    pub step_duration: f32,
    /// 导出动画分辨率预设（gif / mp4 共用）。
    pub export_resolution: origami_render::ExportResolution,
    /// 舞台缩放倍数（1.0 = 初始距离，越大越近）。
    pub stage_zoom: f32,
    /// 水平面高度（世界单位 z，负值在模型下方）。
    pub grid_height: f32,
    /// 最近打开的 SVG 路径（倒序，最新在前）。
    pub recent_files: Vec<String>,
}

impl Default for AppSettings {
    fn default() -> Self {
        let defaults = origami_render::ParamValues::default();
        Self {
            paper_front: defaults.paper_front,
            paper_back: defaults.paper_back,
            step_duration: defaults.step_duration,
            export_resolution: defaults.export_resolution,
            stage_zoom: defaults.stage_zoom,
            grid_height: defaults.grid_height,
            recent_files: Vec::new(),
        }
    }
}

/// layout.json 中 panel key ↔ `PanelId`（顺序与 02 §8.3 示例一致）。
const PANEL_KEYS: [(&str, PanelId); 5] = [
    ("svgOverlay", PanelId::SvgOverlay),
    ("gizmoBall", PanelId::GizmoBall),
    ("playBar", PanelId::PlayBar),
    ("paramPanel", PanelId::ParamPanel),
    ("logPanel", PanelId::LogPanel),
];

/// `PanelId` → 对应的 overlay id（`origami_render` 中组件使用的 id）。
pub fn overlay_id(panel: PanelId) -> Option<&'static str> {
    match panel {
        PanelId::SvgOverlay => Some("original-2d"),
        PanelId::GizmoBall => Some("gizmo-ball"),
        PanelId::PlayBar => Some("play-bar"),
        PanelId::ParamPanel => Some("param-panel"),
        PanelId::LogPanel => Some("log-panel"),
    }
}

/// 该 panel 是否参与 `layout.json` 持久化（写盘与启动恢复）。
///
/// 规则统一取自组件自己的 `OverlayConfig`（见 `origami_render::overlay_config`）：
/// 只有用户可调整的悬浮组件（可拖拽移动或可缩放尺寸）才记忆位置 / 尺寸 / 显隐；
/// 固定位置的组件（如 `OverlayConfig::FIXED` 的球轴）不写入，读取时也忽略。
pub fn is_persisted(panel: PanelId) -> bool {
    overlay_id(panel).is_some_and(|id| origami_render::overlay_config(id).is_user_adjustable())
}

/// `PanelId` → layout.json 中的 key。
fn panel_key(panel: PanelId) -> &'static str {
    PANEL_KEYS
        .iter()
        .find(|(_, id)| *id == panel)
        .map(|(key, _)| *key)
        .unwrap_or("unknown")
}

/// layout.json 路径（解析不到应用配置目录时为 `None`）。
pub fn layout_path() -> Option<PathBuf> {
    config_dir().map(|dir| dir.join(LAYOUT_FILE))
}

/// 启动读取结果。
#[derive(Debug)]
pub enum LoadOutcome {
    /// 成功解析出布局与本地设置（配色 / 最近打开历史）。
    Loaded(PanelLayout, AppSettings),
    /// 文件不存在（首次运行）。
    Missing,
    /// 文件存在但内容非法（JSON 损坏 / 字段类型不对 / 解析不到配置目录）。
    Corrupt(String),
}

/// 从应用配置目录读取 `layout.json`。
pub fn load() -> LoadOutcome {
    let Some(path) = layout_path() else {
        return LoadOutcome::Corrupt("无法确定应用配置目录".to_owned());
    };
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return LoadOutcome::Missing,
        Err(e) => return LoadOutcome::Corrupt(format!("读取 {} 失败: {e}", path.display())),
    };
    match parse_config(&text) {
        Ok((layout, settings)) => LoadOutcome::Loaded(layout, settings),
        Err(e) => LoadOutcome::Corrupt(e),
    }
}

/// 启动时只读取最近打开历史（无文件 / 损坏 / 无该字段时为空列表），供构建 File 菜单。
pub fn load_recent_files() -> Vec<String> {
    match load() {
        LoadOutcome::Loaded(_, settings) => settings.recent_files,
        _ => Vec::new(),
    }
}

/// 写入 `layout.json`（覆盖写，`view → save` 手动触发；同时写入当前配色与最近打开历史）。
pub fn save(layout: &PanelLayout, settings: &AppSettings) -> Result<PathBuf, String> {
    let text = serialize_config(layout, settings);
    write_config_text(&text)
}

/// 仅更新 `layout.json` 中的参数面板设置（配色 + 一步动画时长），
/// 保留布局 / 主题 / 最近打开历史。
pub fn save_param_settings(
    front: Color32,
    back: Color32,
    step_duration: f32,
    export_resolution: origami_render::ExportResolution,
    stage_zoom: f32,
    grid_height: f32,
) -> Result<PathBuf, String> {
    update_partial(|root| {
        root.insert(
            KEY_PAPER_FRONT.to_owned(),
            serde_json::Value::String(color_to_hex(front)),
        );
        root.insert(
            KEY_PAPER_BACK.to_owned(),
            serde_json::Value::String(color_to_hex(back)),
        );
        root.insert(
            KEY_STEP_DURATION.to_owned(),
            serde_json::json!(step_duration),
        );
        root.insert(
            KEY_EXPORT_RESOLUTION.to_owned(),
            serde_json::Value::String(export_resolution.key().to_owned()),
        );
        root.insert(
            KEY_STAGE_ZOOM.to_owned(),
            serde_json::json!(stage_zoom),
        );
        root.insert(
            KEY_GRID_HEIGHT.to_owned(),
            serde_json::json!(grid_height),
        );
    })
}

/// 仅更新 `layout.json` 中的最近打开历史（保留布局 / 主题 / 配色）。
pub fn save_recent_files(recent: &[String]) -> Result<PathBuf, String> {
    update_partial(|root| {
        root.insert(
            KEY_RECENT_FILES.to_owned(),
            serde_json::json!(recent.iter().take(MAX_RECENT).collect::<Vec<_>>()),
        );
    })
}

/// 把完整配置文本写入 `layout.json`（必要时创建配置目录）。
fn write_config_text(text: &str) -> Result<PathBuf, String> {
    let path = layout_path().ok_or_else(|| "无法确定应用配置目录".to_owned())?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)
            .map_err(|e| format!("创建目录 {} 失败: {e}", dir.display()))?;
    }
    std::fs::write(&path, text).map_err(|e| format!("写入 {} 失败: {e}", path.display()))?;
    Ok(path)
}

/// 读取现有配置根对象（无文件 / 损坏时从空对象开始），只改指定字段后写盘。
fn update_partial(update: impl FnOnce(&mut serde_json::Map<String, serde_json::Value>)) -> Result<PathBuf, String> {
    let path = layout_path().ok_or_else(|| "无法确定应用配置目录".to_owned())?;
    let mut root = std::fs::read_to_string(&path)
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_default();
    update(&mut root);
    let value = serde_json::Value::Object(root);
    let text = serde_json::to_string_pretty(&value).unwrap_or_else(|_| value.to_string());
    write_config_text(&text)
}

/// 序列化为 02 §8.3 约定的 JSON 文本：布局（`theme` + `panels`）+ 本地设置
/// （`paperFront` / `paperBack` / `recentFiles`）。
pub fn serialize_config(layout: &PanelLayout, settings: &AppSettings) -> String {
    let mut panels = serde_json::Map::new();
    for (panel, rect) in &layout.panels {
        // 固定位置的组件（如球轴）不写盘。
        if !is_persisted(*panel) {
            continue;
        }
        panels.insert(
            panel_key(*panel).to_owned(),
            serde_json::json!({
                "x": rect.x.round() as i64,
                "y": rect.y.round() as i64,
                "w": rect.w.round() as i64,
                "h": rect.h.round() as i64,
                "visible": rect.visible,
            }),
        );
    }
    let root = serde_json::json!({
        "theme": match layout.theme {
            Theme::Black => "black",
            Theme::White => "white",
        },
        "paperFront": color_to_hex(settings.paper_front),
        "paperBack": color_to_hex(settings.paper_back),
        "stepDuration": settings.step_duration,
        "exportResolution": settings.export_resolution.key(),
        "gridHeight": settings.grid_height,
        "stageZoom": settings.stage_zoom,
        "recentFiles": settings.recent_files,
        "panels": panels,
    });
    // Map / Value 序列化不会失败，这里退回紧凑字符串兜底。
    serde_json::to_string_pretty(&root).unwrap_or_else(|_| root.to_string())
}

/// 仅序列化布局部分（配色 / 最近打开历史取默认值）；测试辅助。
#[cfg(test)]
pub fn serialize(layout: &PanelLayout) -> String {
    serialize_config(layout, &AppSettings::default())
}

/// 仅解析布局部分（忽略配色 / 最近打开历史）；测试辅助。
#[cfg(test)]
pub fn parse(text: &str) -> Result<PanelLayout, String> {
    parse_config(text).map(|(layout, _)| layout)
}

/// 解析完整配置文本：布局 + 本地设置（配色 / 最近打开历史）。
/// 缺失的字段沿用默认值；字段存在但类型 / 取值非法视为损坏。
pub fn parse_config(text: &str) -> Result<(PanelLayout, AppSettings), String> {
    let value: serde_json::Value =
        serde_json::from_str(text).map_err(|e| format!("JSON 解析失败: {e}"))?;
    let root = value.as_object().ok_or_else(|| "根节点不是对象".to_owned())?;

    let theme = match root.get("theme").and_then(|v| v.as_str()) {
        Some("black") => Theme::Black,
        Some("white") => Theme::White,
        Some(other) => return Err(format!("未知主题: {other}")),
        None => Theme::default(),
    };

    let mut settings = AppSettings::default();
    if let Some(v) = root.get(KEY_PAPER_FRONT) {
        let text = v
            .as_str()
            .ok_or_else(|| format!("{KEY_PAPER_FRONT} 不是字符串"))?;
        settings.paper_front = parse_hex_color(text)
            .ok_or_else(|| format!("{KEY_PAPER_FRONT} 颜色非法: {text}"))?;
    }
    if let Some(v) = root.get(KEY_PAPER_BACK) {
        let text = v
            .as_str()
            .ok_or_else(|| format!("{KEY_PAPER_BACK} 不是字符串"))?;
        settings.paper_back = parse_hex_color(text)
            .ok_or_else(|| format!("{KEY_PAPER_BACK} 颜色非法: {text}"))?;
    }
    if let Some(v) = root.get(KEY_STEP_DURATION) {
        let seconds = v
            .as_f64()
            .ok_or_else(|| format!("{KEY_STEP_DURATION} 不是数字"))? as f32;
        if !seconds.is_finite() || seconds <= 0.0 {
            return Err(format!("{KEY_STEP_DURATION} 非法: {seconds}"));
        }
        settings.step_duration = seconds;
    }
    if let Some(v) = root.get(KEY_EXPORT_RESOLUTION) {
        let key = v
            .as_str()
            .ok_or_else(|| format!("{KEY_EXPORT_RESOLUTION} 不是字符串"))?;
        settings.export_resolution = origami_render::ExportResolution::from_key(key)
            .ok_or_else(|| format!("{KEY_EXPORT_RESOLUTION} 非法: {key}"))?;
    }
    if let Some(v) = root.get(KEY_STAGE_ZOOM) {
        let zoom = v
            .as_f64()
            .ok_or_else(|| format!("{KEY_STAGE_ZOOM} 不是数字"))? as f32;
        if !zoom.is_finite() || zoom < origami_render::MIN_ZOOM || zoom > origami_render::MAX_ZOOM {
            return Err(format!("{KEY_STAGE_ZOOM} 非法: {zoom}"));
        }
        settings.stage_zoom = zoom;
    }
    if let Some(v) = root.get(KEY_GRID_HEIGHT) {
        let height = v
            .as_f64()
            .ok_or_else(|| format!("{KEY_GRID_HEIGHT} 不是数字"))? as f32;
        if !height.is_finite()
            || height < origami_render::MIN_GRID_HEIGHT
            || height > origami_render::MAX_GRID_HEIGHT
        {
            return Err(format!("{KEY_GRID_HEIGHT} 非法: {height}"));
        }
        settings.grid_height = height;
    }
    if let Some(v) = root.get(KEY_RECENT_FILES) {
        let entries = v
            .as_array()
            .ok_or_else(|| format!("{KEY_RECENT_FILES} 不是数组"))?;
        for entry in entries {
            let path = entry
                .as_str()
                .ok_or_else(|| format!("{KEY_RECENT_FILES} 元素不是字符串"))?;
            settings.recent_files.push(path.to_owned());
        }
        settings.recent_files.truncate(MAX_RECENT);
    }

    let mut panels = HashMap::new();
    if let Some(panels_value) = root.get("panels") {
        let panels_obj = panels_value
            .as_object()
            .ok_or_else(|| "panels 不是对象".to_owned())?;
        for (key, panel) in PANEL_KEYS {
            // 固定位置的组件（如球轴）不恢复：旧文件里带着也忽略（未知 / 忽略 key 均不报错）。
            if !is_persisted(panel) {
                continue;
            }
            let Some(entry) = panels_obj.get(key) else {
                continue;
            };
            let entry = entry
                .as_object()
                .ok_or_else(|| format!("{key} 不是对象"))?;
            let num = |field: &str| -> Result<f32, String> {
                entry
                    .get(field)
                    .and_then(|v| v.as_f64())
                    .map(|v| v as f32)
                    .ok_or_else(|| format!("{key}.{field} 缺失或不是数字"))
            };
            let visible = entry
                .get("visible")
                .and_then(|v| v.as_bool())
                .ok_or_else(|| format!("{key}.visible 缺失或不是布尔"))?;
            panels.insert(
                panel,
                PanelRect {
                    x: num("x")?,
                    y: num("y")?,
                    w: num("w")?,
                    h: num("h")?,
                    visible,
                },
            );
        }
    }
    Ok((PanelLayout { theme, panels }, settings))
}

/// `Color32` → `#rrggbb`（不透明）或 `#rrggbbaa`（含透明度）十六进制文本。
pub fn color_to_hex(color: Color32) -> String {
    let [r, g, b, a] = color.to_srgba_unmultiplied();
    if a == 255 {
        format!("#{r:02x}{g:02x}{b:02x}")
    } else {
        format!("#{r:02x}{g:02x}{b:02x}{a:02x}")
    }
}

/// 解析 `#rrggbb` / `#rrggbbaa`（不区分大小写），非法返回 `None`。
pub fn parse_hex_color(text: &str) -> Option<Color32> {
    let hex = text.strip_prefix('#')?;
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let byte = |range: std::ops::Range<usize>| u8::from_str_radix(&hex[range], 16).ok();
    match hex.len() {
        6 => Some(Color32::from_rgb(
            byte(0..2)?,
            byte(2..4)?,
            byte(4..6)?,
        )),
        8 => Some(Color32::from_rgba_unmultiplied(
            byte(0..2)?,
            byte(2..4)?,
            byte(4..6)?,
            byte(6..8)?,
        )),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serialize_parse_round_trip() {
        let mut panels = HashMap::new();
        panels.insert(
            PanelId::SvgOverlay,
            PanelRect {
                x: 12.0,
                y: 40.0,
                w: 480.0,
                h: 360.0,
                visible: true,
            },
        );
        panels.insert(
            PanelId::LogPanel,
            PanelRect {
                x: 20.0,
                y: 700.0,
                w: 420.0,
                h: 200.0,
                visible: false,
            },
        );
        let layout = PanelLayout {
            theme: Theme::White,
            panels,
        };
        let text = serialize(&layout);
        assert!(text.contains("\"theme\": \"white\""), "{text}");
        assert!(text.contains("\"svgOverlay\""), "{text}");
        assert!(text.contains("\"visible\": false"), "{text}");

        let parsed = parse(&text).expect("解析自己序列化的 JSON 应成功");
        assert_eq!(parsed.theme, Theme::White);
        assert_eq!(parsed.panels.len(), 2);
        let log = parsed.panels.get(&PanelId::LogPanel).unwrap();
        assert_eq!(log.x, 20.0);
        assert_eq!(log.h, 200.0);
        assert!(!log.visible);
    }

    #[test]
    fn parse_tolerates_missing_panels_and_ignores_unknown_keys() {
        let layout = parse(r#"{"theme":"black","panels":{"unknown":{"x":1}}}"#).unwrap();
        assert_eq!(layout.theme, Theme::Black);
        assert!(layout.panels.is_empty());

        // theme / panels 缺失：theme 取契约默认（black），panels 为空。
        let layout = parse("{}").unwrap();
        assert_eq!(layout.theme, Theme::Black);
        assert!(layout.panels.is_empty());
    }

    #[test]
    fn parse_rejects_corrupt_json_and_bad_fields() {
        assert!(parse("{ not json").is_err());
        assert!(parse("[]").is_err());
        assert!(parse(r#"{"theme":"blue"}"#).is_err());
        // 缺字段 / 类型不对均视为损坏。
        assert!(parse(r#"{"panels":{"paramPanel":{"x":1,"y":2,"w":3,"h":4}}}"#).is_err());
        assert!(parse(r#"{"panels":{"paramPanel":{"x":1,"y":2,"w":3,"h":4,"visible":"yes"}}}"#).is_err());
        assert!(parse(r#"{"panels":{"paramPanel":{"x":"a","y":2,"w":3,"h":4,"visible":true}}}"#).is_err());
    }

    #[test]
    fn fixed_panels_are_not_persisted() {
        // 球轴位置固定（OverlayConfig::FIXED），不参与布局持久化；其余可调整组件照常持久化。
        assert!(!is_persisted(PanelId::GizmoBall));
        assert!(is_persisted(PanelId::SvgOverlay));
        assert!(is_persisted(PanelId::PlayBar));
        assert!(is_persisted(PanelId::ParamPanel));
        assert!(is_persisted(PanelId::LogPanel));

        // 序列化：即使 map 里有球轴也不写入 layout.json。
        let mut panels = HashMap::new();
        panels.insert(
            PanelId::SvgOverlay,
            PanelRect {
                x: 1.0,
                y: 2.0,
                w: 3.0,
                h: 4.0,
                visible: true,
            },
        );
        panels.insert(
            PanelId::GizmoBall,
            PanelRect {
                x: 5.0,
                y: 6.0,
                w: 7.0,
                h: 8.0,
                visible: true,
            },
        );
        let text = serialize(&PanelLayout {
            theme: Theme::Black,
            panels,
        });
        assert!(text.contains("svgOverlay"), "{text}");
        assert!(!text.contains("gizmoBall"), "{text}");

        // 读取旧文件：gizmoBall 被忽略（即使字段非法也不报错），其它 panel 正常解析。
        let parsed = parse(
            r#"{"panels":{"gizmoBall":{"x":1,"y":2,"w":3,"h":4,"visible":true},"svgOverlay":{"x":10,"y":20,"w":120,"h":120,"visible":true}}}"#,
        )
        .unwrap();
        assert!(!parsed.panels.contains_key(&PanelId::GizmoBall));
        assert_eq!(parsed.panels.get(&PanelId::SvgOverlay).unwrap().x, 10.0);
        assert!(parse(r#"{"panels":{"gizmoBall":{"bad":true}}}"#).is_ok());
    }

    #[test]
    fn parse_accepts_decimal_numbers() {
        let layout = parse(
            r#"{"theme":"white","panels":{"paramPanel":{"x":10.5,"y":20.0,"w":260.0,"h":140.0,"visible":true}}}"#,
        )
        .unwrap();
        let panel = layout.panels.get(&PanelId::ParamPanel).unwrap();
        assert_eq!(panel.x, 10.5);
        assert!(panel.visible);
    }

    #[test]
    fn overlay_id_maps_all_panels() {
        assert_eq!(overlay_id(PanelId::SvgOverlay), Some("original-2d"));
        assert_eq!(overlay_id(PanelId::GizmoBall), Some("gizmo-ball"));
        assert_eq!(overlay_id(PanelId::PlayBar), Some("play-bar"));
        assert_eq!(overlay_id(PanelId::ParamPanel), Some("param-panel"));
        assert_eq!(overlay_id(PanelId::LogPanel), Some("log-panel"));
    }

    #[test]
    fn config_round_trip_persists_colors_and_recent() {
        let layout = PanelLayout {
            theme: Theme::White,
            panels: HashMap::new(),
        };
        let settings = AppSettings {
            paper_front: Color32::from_rgb(1, 2, 3),
            paper_back: Color32::from_rgba_unmultiplied(10, 20, 30, 128),
            step_duration: 0.75,
            export_resolution: origami_render::ExportResolution::P1080,
            stage_zoom: 1.6,
            grid_height: -5.5,
            recent_files: vec!["C:\\a.svg".to_owned(), "/b/c.svg".to_owned()],
        };
        let text = serialize_config(&layout, &settings);
        assert!(text.contains("\"paperFront\": \"#010203\""), "{text}");
        assert!(text.contains("\"paperBack\": \"#0a141e80\""), "{text}");
        assert!(text.contains("\"stepDuration\": 0.75"), "{text}");
        assert!(text.contains("\"exportResolution\": \"p1080\""), "{text}");
        assert!(text.contains("\"stageZoom\": 1.6"), "{text}");
        assert!(text.contains("\"gridHeight\": -5.5"), "{text}");
        assert!(text.contains("\"recentFiles\""), "{text}");

        let (parsed_layout, parsed_settings) = parse_config(&text).unwrap();
        assert_eq!(parsed_layout.theme, Theme::White);
        assert_eq!(parsed_settings.paper_front, settings.paper_front);
        assert_eq!(
            parsed_settings.paper_back.to_srgba_unmultiplied(),
            settings.paper_back.to_srgba_unmultiplied()
        );
        assert_eq!(parsed_settings.step_duration, settings.step_duration);
        assert_eq!(parsed_settings.export_resolution, settings.export_resolution);
        assert_eq!(parsed_settings.stage_zoom, settings.stage_zoom);
        assert_eq!(parsed_settings.grid_height, settings.grid_height);
        assert_eq!(parsed_settings.recent_files, settings.recent_files);
    }

    #[test]
    fn config_defaults_when_new_fields_missing() {
        let (layout, settings) = parse_config(r#"{"theme":"black","panels":{}}"#).unwrap();
        assert_eq!(layout.theme, Theme::Black);
        assert_eq!(settings, AppSettings::default());
    }

    #[test]
    fn config_rejects_bad_colors_and_recent() {
        assert!(parse_config(r#"{"paperFront":"red"}"#).is_err());
        assert!(parse_config(r#"{"paperFront":123}"#).is_err());
        assert!(parse_config(r##"{"paperBack":"#fff"}"##).is_err());
        assert!(parse_config(r#"{"stepDuration":"fast"}"#).is_err());
        assert!(parse_config(r#"{"stepDuration":0}"#).is_err());
        assert!(parse_config(r#"{"stepDuration":-1.0}"#).is_err());
        assert!(parse_config(r#"{"exportResolution":"4k"}"#).is_err());
        assert!(parse_config(r#"{"exportResolution":720}"#).is_err());
        assert!(parse_config(r#"{"stageZoom":"big"}"#).is_err());
        assert!(parse_config(r#"{"stageZoom":0}"#).is_err());
        assert!(parse_config(r##"{"stageZoom":99}"##).is_err());
        assert!(parse_config(r#"{"recentFiles":"a.svg"}"#).is_err());
        assert!(parse_config(r#"{"recentFiles":[1]}"#).is_err());

        // 超过上限的历史读取时截断。
        let long: Vec<String> = (0..15).map(|i| format!("{i}.svg")).collect();
        let text = serde_json::json!({ "recentFiles": long }).to_string();
        let (_, settings) = parse_config(&text).unwrap();
        assert_eq!(settings.recent_files.len(), MAX_RECENT);
    }

    #[test]
    fn hex_color_parsing_and_formatting() {
        let opaque = Color32::from_rgb(244, 242, 236);
        assert_eq!(color_to_hex(opaque), "#f4f2ec");
        assert_eq!(parse_hex_color("#F4F2EC"), Some(opaque));
        assert_eq!(parse_hex_color("f4f2ec"), None);
        assert_eq!(parse_hex_color("#fff"), None);

        let translucent = Color32::from_rgba_unmultiplied(10, 20, 30, 128);
        let hex = color_to_hex(translucent);
        assert_eq!(hex, "#0a141e80");
        let parsed = parse_hex_color(&hex).unwrap();
        assert_eq!(
            parsed.to_srgba_unmultiplied(),
            translucent.to_srgba_unmultiplied()
        );
    }
}
