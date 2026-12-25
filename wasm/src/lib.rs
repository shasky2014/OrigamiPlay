//! WASM 打包层（M6）：把 `origami-core` / `origami-svg` / `origami-render` 的 API 暴露给 Web。
//!
//! 依赖规则（04 §5.2 / TC-L-05）：不依赖 `origami-app` / 窗口系统（winit / raw-window-handle）。
//! 浏览器 3D 渲染通过 [`WebStage`] 直接复用桌面 `origami_render::Stage`（wgpu 在 wasm32 走
//! WebGPU 后端，surface 从 DOM `<canvas>` 创建，不依赖窗口系统）。
//! 求解 API 的返回值为 JSON 字符串，JS 端 `JSON.parse` 后使用；避免引入 serde-wasm-bindgen。
//!
//! 公开 API：
//! - [`parse_svg`]：解析 SVG → `handle` + `CreasePattern` + `SvgVisual` + warnings；
//! - [`parse_steps`]：解析 `data-steps` 字符串 → steps + warnings；
//! - [`state_at`]：求 `p` 时刻的 `FoldState`（纯函数，同一 p 两次结果一致）；
//! - [`build_scene`]：求 `p` 时刻的 3D 几何摘要（面片三角形 + 折痕线）；
//! - [`build_render_mesh`]：桌面舞台同款 GPU 顶点缓冲（网格 + 纸面法向 + 折痕 / 装饰线 + 光照 / 配色），
//!   由共享 `origami-geometry` 生成，保证 Web 与桌面 3D 渲染一致；
//! - [`validate`]：折痕合法性校验（Maekawa / Kawasaki，只提示不阻断）；
//! - [`default_base_face`]：自动推断固定底面面片 id；
//! - [`WebStage`] / [`webgpu_supported`] / [`stage_info`]：浏览器 WebGPU 舞台与渲染能力。
//!
//! `handle` 是本模块内解析结果的句柄，供后续 `state_at` / `build_scene` 复用整图，
//! 免去每次序列化整张折痕图。

use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use origami_core::types::{CreasePattern, FoldState, Mat4, SolveParams, Vec2, Vec3};
use origami_svg::ParseIssue;
use serde_json::{json, Value};
use wasm_bindgen::prelude::*;

mod webgpu;
pub use webgpu::{stage_info, webgpu_supported, WebStage};

/// 归一化目标跨度（与 `origami-render::MODEL_SPAN` 一致）。
const MODEL_SPAN: f32 = 8.0;

thread_local! {
    /// 解析后的折痕图缓存：JS 用 handle 引用，避免反复传整图 JSON。
    static PATTERNS: RefCell<HashMap<u32, CreasePattern>> = RefCell::new(HashMap::new());
    static NEXT_HANDLE: Cell<u32> = Cell::new(1);
}

/// 解析 SVG 折痕图。
///
/// 返回 JSON：`{ handle, pattern, visual, warnings }`。
/// 错误为 `"错误码: 说明"` 字符串（契约 03 §1.4）。
#[wasm_bindgen]
pub fn parse_svg(svg: &str) -> Result<String, String> {
    let report = origami_svg::parse_svg(svg.as_bytes())
        .map_err(|e| format!("{}: {}", e.code.code(), e.message))?;
    let (pattern, visual) = report.value;
    let handle = NEXT_HANDLE.with(|counter| {
        let id = counter.get();
        counter.set(id + 1);
        id
    });
    let pattern_value = pattern_json(&pattern);
    PATTERNS.with(|patterns| {
        patterns.borrow_mut().insert(handle, pattern);
    });
    let warnings: Vec<Value> = report.warnings.iter().map(issue_json).collect();
    Ok(json!({
        "handle": handle,
        "pattern": pattern_value,
        "visual": {
            "width": visual.width,
            "height": visual.height,
            "opacity": visual.opacity,
        },
        "warnings": warnings,
    })
    .to_string())
}

/// 解析单条 `data-steps` 字符串（语法 `1:0.5,4:-0.5`）。
///
/// 返回 JSON：`{ steps: [{ stepNo, value, angleDeg }], warnings: [...] }`。
#[wasm_bindgen]
pub fn parse_steps(text: &str) -> Result<String, String> {
    let report = origami_svg::parse_steps(text)
        .map_err(|e| format!("{}: {}", e.code.code(), e.message))?;
    let steps: Vec<Value> = report
        .value
        .iter()
        .map(|s| json!({ "stepNo": s.step_no, "value": s.value, "angleDeg": s.angle_deg }))
        .collect();
    let warnings: Vec<Value> = report.warnings.iter().map(issue_json).collect();
    Ok(json!({ "steps": steps, "warnings": warnings }).to_string())
}

/// 求 `p` 时刻的折叠状态（契约 03 §2.2）。
///
/// `handle` 来自 [`parse_svg`]；`thickness` 为展开图纸坐标单位；
/// `base_face` 为固定底面面片 id（`null` = 自动推断）。
/// 返回 JSON：与 `FoldState` 字段一一对应（map 以 `[key, value]` 数组表示）。
#[wasm_bindgen]
pub fn state_at(
    handle: u32,
    p: f32,
    thickness: f32,
    base_face: Option<i32>,
) -> Result<String, String> {
    let pattern = get_pattern(handle)?;
    let state = origami_core::state_at(&pattern, SolveParams { p, thickness, base_face });
    Ok(state_json(&state).to_string())
}

/// 校验折痕合法性（契约 03 §2.7 / §3.2 `validate_vertex`）。
///
/// 只检查关联射线 ≥ 2 的折痕顶点：内部顶点查 Kawasaki + Maekawa，边界顶点只查
/// Maekawa，自由折痕排除计数记 `notes`；只提示不阻断。
/// 返回 JSON：`{ issues: [...], notes: [...] }`，`issues` 为空即全部通过。
#[wasm_bindgen]
pub fn validate(handle: u32) -> Result<String, String> {
    let pattern = get_pattern(handle)?;
    let report = origami_core::validate_vertex(&pattern);
    let issues: Vec<Value> = report
        .issues
        .iter()
        .map(|issue| {
            let kind = match issue.kind {
                origami_core::types::ValidationIssueKind::Kawasaki { s1, s2 } => {
                    json!({ "type": "kawasaki", "s1": s1, "s2": s2 })
                }
                origami_core::types::ValidationIssueKind::Maekawa { mountain, valley } => {
                    json!({ "type": "maekawa", "mountain": mountain, "valley": valley })
                }
            };
            json!({
                "vertex": [issue.vertex.x, issue.vertex.y],
                "creaseIds": issue.crease_ids,
                "kind": kind,
            })
        })
        .collect();
    Ok(json!({ "issues": issues, "notes": report.notes }).to_string())
}

/// 自动推断固定底面面片 id（契约 §3.2 `default_base_face`）。
///
/// 返回面片 id 字符串；无面片时返回 `null`。等价于 `state_at` / `build_scene`
/// 传 `base_face = null` 时内部使用的固定底面，便于 UI 预先显示 / 手动覆盖。
#[wasm_bindgen]
pub fn default_base_face(handle: u32) -> Result<String, String> {
    let pattern = get_pattern(handle)?;
    Ok(serde_json::to_string(
        &origami_core::default_base_face(&pattern),
    )
    .map_err(|e| e.to_string())?)
}

/// 求 `p` 时刻的 3D 几何，供 WebGL 绘制（与桌面舞台同一套归一化与 FK 变换）。
///
/// 返回 JSON：`{ triangles, creases, span }`。
/// - `triangles`：`[{ faceId, points: [[x,y,z];3], order }]`；
/// - `creases`：`[{ id, a: [x,y,z], b: [x,y,z] }]`；
/// - `span`：归一化后的模型跨度（8）。
#[wasm_bindgen]
pub fn build_scene(
    handle: u32,
    p: f32,
    thickness: f32,
    base_face: Option<i32>,
) -> Result<String, String> {
    let pattern = get_pattern(handle)?;
    let state = origami_core::state_at(&pattern, SolveParams { p, thickness, base_face });
    let (center, scale) = normalize(&pattern, base_face);

    let triangles: Vec<Value> = pattern
        .faces
        .iter()
        .map(|face| {
            let transform = state.face_transforms.get(&face.id);
            let points: Vec<Value> = face
                .vertices
                .iter()
                .map(|v| {
                    let world = apply(transform, [v.x, v.y, v.z]);
                    json!([
                        (world[0] - center[0]) * scale,
                        (world[1] - center[1]) * scale,
                        world[2] * scale,
                    ])
                })
                .collect();
            json!({
                "faceId": face.id,
                "points": points,
                "order": state.face_orders.get(&face.id).copied().unwrap_or(0),
            })
        })
        .collect();

    let creases: Vec<Value> = pattern
        .creases
        .iter()
        .map(|crease| {
            let transform = pattern
                .faces
                .iter()
                .find(|face| face.crease_ids.contains(&crease.id))
                .and_then(|face| state.face_transforms.get(&face.id));
            let a = apply(transform, [crease.a.x, crease.a.y, crease.a.z]);
            let b = apply(transform, [crease.b.x, crease.b.y, crease.b.z]);
            json!({
                "id": crease.id,
                "a": [(a[0] - center[0]) * scale, (a[1] - center[1]) * scale, a[2] * scale],
                "b": [(b[0] - center[0]) * scale, (b[1] - center[1]) * scale, b[2] * scale],
            })
        })
        .collect();

    Ok(json!({ "triangles": triangles, "creases": creases, "span": MODEL_SPAN }).to_string())
}

/// 求 `p` 时刻与桌面舞台完全一致的 GPU 顶点数据，供 WebGL 按同名着色器渲染。
///
/// 与 [`build_scene`] 同用 `origami-geometry` 的归一化与 FK 变换，额外输出：
/// - `grid`：网格地面顶点（位置 xyz + 颜色 rgb，6 floats/顶点，LineList）；
/// - `paper`：纸面 + 铰链体积面（位置 xyz + 法向 xyz，6 floats/顶点，TriangleList）；
/// - `lines`：折痕线 + 装饰线（位置 xyz + RGBA，7 floats/顶点，LineList）；
/// - `front` / `back` / `light` / `eye` / `span`：着色器 uniform 与相机初始位。
///
/// `thickness` 为展开图纸坐标单位（与 `state_at` / `build_scene` 一致）；
/// `front_rgb` / `back_rgb` 为 `[r,g,b]`（0..1）JSON 文本；
/// `crease_opacity` 为 `{ "折痕或装饰id": 0.5, ... }` JSON 对象文本。
#[wasm_bindgen]
pub fn build_render_mesh(
    handle: u32,
    p: f32,
    thickness: f32,
    base_face: Option<i32>,
    front_rgb: &str,
    back_rgb: &str,
    crease_opacity: &str,
) -> Result<String, String> {
    use origami_geometry as geom;

    let pattern = get_pattern(handle)?;
    let state = origami_core::state_at(&pattern, SolveParams { p, thickness, base_face });
    let norm = geom::ModelTransform::from_pattern_with_base(&pattern, base_face);

    let opacity: HashMap<i32, f32> = serde_json::from_str(crease_opacity)
        .map_err(|e| format!("折痕透明度 JSON 非法: {e}"))?;
    let front: [f32; 3] = parse_rgb(front_rgb)?;
    let back: [f32; 3] = parse_rgb(back_rgb)?;

    let mut paper = geom::build_paper_mesh(&pattern, &state, &norm);
    paper.extend(geom::build_hinge_faces(&pattern, &state, &norm, thickness));

    let mut lines = geom::build_crease_lines(&pattern, &state, &opacity, &norm);
    lines.extend(geom::build_decoration_lines(&pattern, &state, &opacity, &norm));

    Ok(json!({
        "grid": geom::build_grid(),
        "paper": paper,
        "lines": lines,
        "front": front,
        "back": back,
        "light": geom::LIGHT_DIR,
        "eye": geom::INITIAL_EYE,
        "span": geom::MODEL_SPAN,
    })
    .to_string())
}

fn parse_rgb(text: &str) -> Result<[f32; 3], String> {
    let v: Vec<f32> =
        serde_json::from_str(text).map_err(|e| format!("配色 JSON 非法: {e}"))?;
    if v.len() != 3 {
        return Err("配色须为 [r,g,b] 三元素".to_string());
    }
    Ok([v[0], v[1], v[2]])
}

fn get_pattern(handle: u32) -> Result<CreasePattern, String> {
    PATTERNS
        .with(|patterns| patterns.borrow().get(&handle).cloned())
        .ok_or_else(|| format!("无效的折痕图 handle: {handle}"))
}

fn issue_json(issue: &ParseIssue) -> Value {
    json!({ "code": issue.code.code(), "message": issue.message })
}

fn vec3_json(v: &Vec3) -> Value {
    json!([v.x, v.y, v.z])
}

fn vec2_json(v: &Vec2) -> Value {
    json!([v.x, v.y])
}

fn mat4_json(m: &Mat4) -> Value {
    json!(m.m)
}

fn pattern_json(cp: &CreasePattern) -> Value {
    json!({
        "faces": cp.faces.iter().map(|face| json!({
            "id": face.id,
            "vertices": face.vertices.iter().map(vec3_json).collect::<Vec<_>>(),
            "creaseIds": face.crease_ids,
            "decorIds": face.decor_ids,
        })).collect::<Vec<_>>(),
        "creases": cp.creases.iter().map(|crease| json!({
            "id": crease.id,
            "type": format!("{:?}", crease.crease_type),
            "a": vec3_json(&crease.a),
            "b": vec3_json(&crease.b),
            "steps": crease.steps.iter().map(|step| json!({
                "stepNo": step.step_no,
                "value": step.value,
                "angleDeg": step.angle_deg,
            })).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
        "cuts": cp.cuts.iter().map(|cut| json!({
            "id": cut.id, "a": vec2_json(&cut.a), "b": vec2_json(&cut.b),
        })).collect::<Vec<_>>(),
        "decorations": cp.decorations.iter().map(|d| json!({
            "id": d.id,
            "faceId": d.face_id,
            "uv": d.uv.iter().map(vec2_json).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
        "vertexCount": cp.vertex_count,
        "n": cp.n,
    })
}

fn state_json(state: &FoldState) -> Value {
    let mut angles: Vec<Value> = state
        .crease_angles
        .iter()
        .map(|(id, angle)| json!([id, angle]))
        .collect();
    angles.sort_by_key(|v| v[0].as_i64().unwrap_or(0));
    let mut transforms: Vec<Value> = state
        .face_transforms
        .iter()
        .map(|(id, m)| json!({ "faceId": id, "m": mat4_json(m) }))
        .collect();
    transforms.sort_by_key(|v| v["faceId"].as_i64().unwrap_or(0));
    let mut orders: Vec<Value> = state
        .face_orders
        .iter()
        .map(|(id, order)| json!([id, order]))
        .collect();
    orders.sort_by_key(|v| v[0].as_i64().unwrap_or(0));
    json!({
        "p": state.p,
        "stepIndex": state.step_index,
        "stepProgress": state.step_progress,
        "creaseAngles": angles,
        "faceTransforms": transforms,
        "faceOrders": orders,
        "thickness": state.thickness,
        "warnings": state.warnings,
    })
}

/// 用行主序 4×4 矩阵变换点（与 `origami-render::paper::apply` 一致）。
fn apply(m: Option<&Mat4>, p: [f32; 3]) -> [f32; 3] {
    let Some(m) = m else {
        return p;
    };
    [
        m.m[0][0] * p[0] + m.m[0][1] * p[1] + m.m[0][2] * p[2] + m.m[0][3],
        m.m[1][0] * p[0] + m.m[1][1] * p[1] + m.m[1][2] * p[2] + m.m[1][3],
        m.m[2][0] * p[0] + m.m[2][1] * p[1] + m.m[2][2] * p[2] + m.m[2][3],
    ]
}

/// 归一化中心（fixed base 质心或整图包围盒中心）与缩放系数。
fn normalize(cp: &CreasePattern, base_face: Option<i32>) -> ([f32; 2], f32) {
    let mut min = [f32::INFINITY; 2];
    let mut max = [f32::NEG_INFINITY; 2];
    for face in &cp.faces {
        for v in &face.vertices {
            min[0] = min[0].min(v.x);
            min[1] = min[1].min(v.y);
            max[0] = max[0].max(v.x);
            max[1] = max[1].max(v.y);
        }
    }
    if !min[0].is_finite() {
        for crease in &cp.creases {
            for point in [crease.a, crease.b] {
                min[0] = min[0].min(point.x);
                min[1] = min[1].min(point.y);
                max[0] = max[0].max(point.x);
                max[1] = max[1].max(point.y);
            }
        }
    }
    if !min[0].is_finite() {
        return ([0.0, 0.0], 1.0);
    }
    let span = (max[0] - min[0]).max(max[1] - min[1]).max(1e-3);
    let center = base_face
        .and_then(|id| cp.faces.iter().find(|face| face.id == id))
        .map(|face| {
            [
                (face.vertices[0].x + face.vertices[1].x + face.vertices[2].x) / 3.0,
                (face.vertices[0].y + face.vertices[1].y + face.vertices[2].y) / 3.0,
            ]
        })
        .unwrap_or([(min[0] + max[0]) * 0.5, (min[1] + max[1]) * 0.5]);
    (center, MODEL_SPAN / span)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SQUARE: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100">
        <rect x="0" y="0" width="100" height="100" fill="none" stroke="#000000"/>
        <line x1="0" y1="50" x2="100" y2="50" stroke="#ff0000" data-steps="1:0.5"/>
        <line x1="50" y1="0" x2="50" y2="100" stroke="#0000ff" data-steps="2:-0.5"/>
    </svg>"##;

    #[test]
    fn parse_svg_returns_handle_and_pattern() {
        let json = parse_svg(SQUARE).expect("合法 SVG 应解析成功");
        let value: Value = serde_json::from_str(&json).unwrap();
        assert!(value["handle"].as_u64().unwrap() > 0);
        assert_eq!(value["pattern"]["n"], 2);
        assert!(value["pattern"]["faces"].as_array().unwrap().len() >= 2);
        assert!(value["visual"]["opacity"].is_object());
    }

    #[test]
    fn validate_and_default_base_face_apis() {
        let parsed: Value = serde_json::from_str(&parse_svg(SQUARE).unwrap()).unwrap();
        let handle = parsed["handle"].as_u64().unwrap() as u32;

        let report: Value = serde_json::from_str(&validate(handle).unwrap()).unwrap();
        assert!(report["issues"].is_array());
        assert!(report["notes"].is_array());

        let base: Value = serde_json::from_str(&default_base_face(handle).unwrap()).unwrap();
        assert!(base.is_number() || base.is_null(), "应为面片 id 或 null");
    }

    #[test]
    fn state_at_is_pure_for_same_p() {
        let parsed: Value = serde_json::from_str(&parse_svg(SQUARE).unwrap()).unwrap();
        let handle = parsed["handle"].as_u64().unwrap() as u32;
        let a = state_at(handle, 1.5, 0.0, None).unwrap();
        let b = state_at(handle, 1.5, 0.0, None).unwrap();
        assert_eq!(a, b, "同一 p 两次求值应逐字段一致");
        let state: Value = serde_json::from_str(&a).unwrap();
        assert_eq!(state["p"], 1.5);
        assert_eq!(state["stepIndex"], 1);
        assert!(state["creaseAngles"].is_array());
    }

    #[test]
    fn build_scene_returns_triangles_in_model_span() {
        let parsed: Value = serde_json::from_str(&parse_svg(SQUARE).unwrap()).unwrap();
        let handle = parsed["handle"].as_u64().unwrap() as u32;
        let scene: Value = serde_json::from_str(&build_scene(handle, 0.0, 0.0, None).unwrap()).unwrap();
        assert_eq!(scene["span"], MODEL_SPAN);
        let triangles = scene["triangles"].as_array().unwrap();
        assert!(!triangles.is_empty());
        assert_eq!(triangles[0]["points"].as_array().unwrap().len(), 3);
        assert!(scene["creases"].is_array());
    }

    #[test]
    fn build_render_mesh_matches_desktop_vertex_layout() {
        let parsed: Value = serde_json::from_str(&parse_svg(SQUARE).unwrap()).unwrap();
        let handle = parsed["handle"].as_u64().unwrap() as u32;
        let mesh: Value = serde_json::from_str(
            &build_render_mesh(
                handle,
                0.5,
                0.0,
                None,
                "[0.96,0.95,0.93]",
                "[0.82,0.84,0.88]",
                "{}",
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(mesh["paper"].as_array().unwrap().len() % 7, 0, "纸面 7 floats/顶点");
        assert_eq!(mesh["grid"].as_array().unwrap().len() % 6, 0, "网格 6 floats/顶点");
        assert_eq!(mesh["lines"].as_array().unwrap().len() % 11, 0, "折痕/装饰 11 floats/顶点");
        assert!(!mesh["paper"].as_array().unwrap().is_empty());
        assert_eq!(mesh["span"], MODEL_SPAN);
        assert_eq!(mesh["light"].as_array().unwrap().len(), 3);
        assert_eq!(mesh["eye"].as_array().unwrap().len(), 3);
        assert!(build_render_mesh(handle, 0.0, 0.0, None, "bad", "[0,0,0]", "{}").is_err());
    }

    #[test]
    fn parse_steps_reports_clamp_warning() {
        let json = parse_steps("1:1.5").unwrap();
        let value: Value = serde_json::from_str(&json).unwrap();
        assert_eq!(value["steps"][0]["value"], 1.0);
        assert!(!value["warnings"].as_array().unwrap().is_empty());
    }
}
