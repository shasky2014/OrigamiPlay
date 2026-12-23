//! 内部数据结构（契约 03 §2）。
//!
//! 所有结构不可变语义由使用方约定；`state_at(p)` 只读不写。

use std::collections::HashMap;

/// 三维向量（展开态坐标）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Vec3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

/// 二维向量（展开态，z = 0；切口 / UV 用）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Vec2 {
    pub x: f32,
    pub y: f32,
}

/// 4×4 行主序变换矩阵（面片世界变换）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mat4 {
    pub m: [[f32; 4]; 4],
}

impl Mat4 {
    /// 单位矩阵。
    pub fn identity() -> Self {
        Mat4 {
            m: [
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
                [0.0, 0.0, 0.0, 1.0],
            ],
        }
    }
}

/// 折痕类型（契约 03 §2.1 `Crease.type`）。
///
/// 折角真值来自 `data-steps`；type 仅用于 2D 线色 + Maekawa 校验的 MV 赋值。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CreaseType {
    /// 山折（红 `#ff0000`）
    Mountain,
    /// 谷折（蓝 `#0000ff`）
    Valley,
    /// 自由折痕（品红 `#ff00ff`，折角完全由机构关系决定）
    Free,
}

/// 折痕的一个关键帧（契约 03 §2.1 `Step`）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Step {
    /// 步号 ≥1，同一折痕内严格递增（允许跳号，契约 §1.5-2）。
    pub step_no: i32,
    /// 值域 [-1, 1]；正谷负山 0 不折。超界已 clamp（`E_STEPS_VALUE_CLAMP`）。
    pub value: f32,
    /// 派生字段：= |value| × 180。
    pub angle_deg: f32,
}

/// 折痕（契约 03 §2.1 `Crease`）。
#[derive(Debug, Clone, PartialEq)]
pub struct Crease {
    pub id: i32,
    pub crease_type: CreaseType,
    /// 折痕端点 A（展开态）。
    pub a: Vec3,
    /// 折痕端点 B（展开态）。
    pub b: Vec3,
    /// 按步号升序。
    pub steps: Vec<Step>,
}

/// 三角化后的面片（契约 03 §2.1 `Face`）。
#[derive(Debug, Clone, PartialEq)]
pub struct Face {
    pub id: i32,
    /// 展开态坐标（刚性三角面片）。
    pub vertices: [Vec3; 3],
    /// 该面片边上的折痕（≤3）。
    pub crease_ids: Vec<i32>,
    /// 贴在此面片上的图形。
    pub decor_ids: Vec<i32>,
}

/// 切口（契约 03 §2.1 `Cut`）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cut {
    pub id: i32,
    pub a: Vec2,
    pub b: Vec2,
}

/// 非折痕图形（贴图，契约 03 §2.1 `Decoration`）。
#[derive(Debug, Clone, PartialEq)]
pub struct Decoration {
    pub id: i32,
    /// 所属面片（跨折痕的已被切开）。
    pub face_id: i32,
    /// 贴图坐标（图形局部坐标）。
    pub uv: Vec<Vec2>,
}

/// 折痕图（解析产物，契约 03 §2.1 `CreasePattern`）。
#[derive(Debug, Clone, PartialEq)]
pub struct CreasePattern {
    /// 三角化后的面片。
    pub faces: Vec<Face>,
    /// 全部折痕。
    pub creases: Vec<Crease>,
    /// 切口。
    pub cuts: Vec<Cut>,
    /// 非折痕图形（贴图）。
    pub decorations: Vec<Decoration>,
    /// 顶点数（校验用）。
    pub vertex_count: i32,
    /// 步号轴上界 N = 所有折痕 steps 的最大 step_no（无 step 为 0）。
    pub n: i32,
}

/// 2D 悬浮窗与 3D 折痕线的视觉信息（契约 03 §2.1 `SvgVisual`）。
///
/// 不进入求解；opacity 纯视觉。
#[derive(Debug, Clone, PartialEq)]
pub struct SvgVisual {
    /// SVG viewBox 宽度。
    pub width: f32,
    /// SVG viewBox 高度。
    pub height: f32,
    /// 原始 SVG 文本（2D 悬浮窗按原样重绘）。
    pub raw: String,
    /// 每条线 / 图形的原始 opacity（key = 线 id）。
    pub opacity: HashMap<i32, f32>,
}

/// 某时刻 p 的折叠状态（求值产物，契约 03 §2.2 `FoldState`）。
#[derive(Debug, Clone, PartialEq)]
pub struct FoldState {
    /// 输入回显，[0, N]。
    pub p: f32,
    /// = floor(p)，当前已完成步号。
    pub step_index: i32,
    /// u = p - floor(p)，步内进度 [0,1)。
    pub step_progress: f32,
    /// 每条折痕当前折角（度），覆盖所有折痕。
    pub crease_angles: HashMap<i32, f32>,
    /// 每个面片的世界变换。
    pub face_transforms: HashMap<i32, Mat4>,
    /// 层叠顺序（渲染遮挡用，值越大越靠上）。
    pub face_orders: HashMap<i32, i32>,
    /// 求解输入回显。
    pub thickness: f32,
    /// 求解告警（如自由折痕欠约束、保持锁定角不猜解）；由应用层去重后记日志。
    pub warnings: Vec<String>,
}

/// 层叠顺序（求解产物，契约 03 §2.3 `FaceLayer`）。
#[derive(Debug, Clone, PartialEq)]
pub struct FaceLayer {
    /// 值越大越靠上。
    pub orders: HashMap<i32, i32>,
    /// 检测到的自穿透对（仅提示，不阻断渲染）。
    pub conflicts: Vec<(i32, i32)>,
}

/// 求解输入标量（契约 03 §2.4 `SolveParams`）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SolveParams {
    /// [0, N]，N = `CreasePattern.n`。
    pub p: f32,
    /// ≥0，默认 0（零厚度）；>0 走厚板 hinge offset 模式。
    pub thickness: f32,
    /// 固定底面面片 id：作为 FK 基准面在整个折叠过程中保持不动（贴在 z = 0 地面）；
    /// `None` = 使用默认基准面（含最长边界边的面片）。
    pub base_face: Option<i32>,
}

impl Default for SolveParams {
    fn default() -> Self {
        SolveParams {
            p: 0.0,
            thickness: 0.0,
            base_face: None,
        }
    }
}

/// UI 主题（契约 03 §2.5 `PanelLayout.theme`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Theme {
    #[default]
    Black,
    White,
}

/// 单个悬浮组件的位置 / 尺寸 / 显隐（契约 03 §2.5）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PanelRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub visible: bool,
}

/// 悬浮组件布局 id（契约 03 §2.5 `panelId`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PanelId {
    SvgOverlay,
    GizmoBall,
    PlayBar,
    ParamPanel,
    LogPanel,
}

/// 悬浮组件位置（UI 配置，契约 03 §2.5 `PanelLayout`）。
///
/// 持久化为应用配置目录下的 `layout.json`；仅 view→save 或复位动作时写入。
#[derive(Debug, Clone, PartialEq)]
pub struct PanelLayout {
    /// UI 主题（view 菜单切换），默认 Black；"复位窗口位置"不重置。
    pub theme: Theme,
    /// key = `PanelId`。
    pub panels: HashMap<PanelId, PanelRect>,
}

/// 单个顶点的合法性问题类型（契约 03 §2.7 `ValidationIssue.kind`）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ValidationIssueKind {
    /// Kawasaki 不满足：交替扇形角之和 s1 / s2（度）应均为 180。
    Kawasaki { s1: f32, s2: f32 },
    /// Maekawa 不满足：山折 / 谷折数应满足 |M − V| = 2。
    Maekawa { mountain: i32, valley: i32 },
}

/// 单个顶点的合法性问题（契约 03 §2.7 `ValidationIssue`）。
#[derive(Debug, Clone, PartialEq)]
pub struct ValidationIssue {
    /// 违规顶点（展开态坐标，z = 0）。
    pub vertex: Vec2,
    /// 该顶点关联的折痕 id。
    pub crease_ids: Vec<i32>,
    pub kind: ValidationIssueKind,
}

/// 折痕合法性报告（契约 03 §2.7 `ValidationReport`）。
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ValidationReport {
    /// 空 = 全部通过（只提示，不阻断）。
    pub issues: Vec<ValidationIssue>,
    /// info 级提示（如自由折痕排除 Maekawa 计数）。
    pub notes: Vec<String>,
}

/// 日志级别（契约 03 §2.6 `LogRecord.level`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogLevel {
    Info,
    Warning,
    Error,
}

impl LogLevel {
    /// 面板 / 文件共用的级别字符串。
    pub fn as_str(&self) -> &'static str {
        match self {
            LogLevel::Info => "info",
            LogLevel::Warning => "warning",
            LogLevel::Error => "error",
        }
    }
}

/// 日志记录（落盘与面板共用，契约 03 §2.6 `LogRecord`）。
#[derive(Debug, Clone, PartialEq)]
pub struct LogRecord {
    /// "HH:MM:SS.mmm"，消息产生时刻（毫秒级，同日排序依据）。
    pub time: String,
    pub level: LogLevel,
    /// 触发消息的 SVG 文件名（无文件上下文用 "-"）。
    pub file: String,
    /// 具体内容，定位到折痕 / step。
    pub message: String,
}