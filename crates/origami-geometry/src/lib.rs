//! 共享渲染几何（纯 Rust，无 GPU / 窗口依赖）：把 `CreasePattern` + `FoldState`
//! 转成 GPU 顶点数组（位置 + 法向 / 位置 + RGBA），供 `origami-render`（wgpu 桌面舞台）
//! 与 `origami-wasm`（WebGL 浏览器舞台）共用同一套几何，保证两端 3D 渲染一致。
//!
//! 顶点布局与 `origami-render::paper` 一致：
//! - 纸面：位置 vec3f @0 + 法向 vec3f @1 + 层叠序 f32 @2，步长 7 个 f32；
//! - 折痕 / 装饰线：位置 vec3f @0 + RGBA vec4f @1 + 法向 vec3f @2 + 层叠序 f32 @3，步长 11 个 f32；
//! - 网格地面：位置 vec3f @0 + 颜色 vec3f @1，步长 6 个 f32。
//!
//! 层叠序来自 `FoldState.face_orders`（算法 5），着色器据此对 NDC 深度做微小偏移；
//! 偏移方向随观察纸张的正 / 背面翻转，使零厚度重叠层从两侧都按实际层序遮挡。
//! 真实深度差仍主导不重叠面片的遮挡。
//!
//! 绕序统一为“展开态法向 +z 指向纸张正面”，正 / 背面颜色与光照由着色器按
//! 法向与视线方向判定（不依赖投影绕序）。

use std::collections::HashMap;

use origami_core::types::{Crease, CreasePattern, CreaseType, FoldState};

/// 纸张折叠后归一化到的场景跨度（最长边），匹配舞台网格与初始相机视野。
pub const MODEL_SPAN: f32 = 8.0;

/// 折痕线颜色（与 SVG 约定一致：红 = 山折、蓝 = 谷折、品红 = 自由折痕）。
pub const MOUNTAIN_COLOR: [f32; 3] = [0.90, 0.16, 0.16];
pub const VALLEY_COLOR: [f32; 3] = [0.16, 0.32, 0.90];
pub const FREE_COLOR: [f32; 3] = [0.86, 0.20, 0.86];

/// 非折痕图形（装饰线）颜色：深灰，alpha 取 SVG 原 opacity。
pub const DECORATION_COLOR: [f32; 3] = [0.15, 0.15, 0.18];

/// 水平面高度范围（世界单位，相对模型中心 z=0；负值为模型下方）。
pub const MIN_GRID_HEIGHT: f32 = -12.0;
pub const MAX_GRID_HEIGHT: f32 = 12.0;
/// 水平面默认高度：模型跨度 8，下移半个跨度让物体位于水平面之上。
pub const DEFAULT_GRID_HEIGHT: f32 = -4.0;

/// 网格地面参数与配色（与桌面舞台一致）。
pub const GRID_HALF: i32 = 10;
pub const GRID_STEP: f32 = 1.0;
pub const GRID_COLOR: [f32; 3] = [0.30, 0.30, 0.36];
pub const AXIS_X_COLOR: [f32; 3] = [0.72, 0.32, 0.32];
pub const AXIS_Y_COLOR: [f32; 3] = [0.32, 0.68, 0.38];

/// 纸面漫反射光照方向（世界空间，与桌面 `stage::LIGHT_DIR` 一致）。
pub const LIGHT_DIR: [f32; 3] = [0.35, -0.55, 0.76];

/// 初始相机位置：从 -y 一侧略俯视原点（与桌面 `stage::INITIAL_EYE` 一致）。
pub const INITIAL_EYE: [f32; 3] = [0.0, -9.0, 5.0];

/// 纸张默认正 / 背面配色（RGB，0..1，与桌面 `Stage::new` 一致）。
pub const DEFAULT_PAPER_FRONT: [f32; 3] = [0.96, 0.95, 0.93];
pub const DEFAULT_PAPER_BACK: [f32; 3] = [0.82, 0.84, 0.88];

/// 模型归一化变换：把 SVG 逻辑坐标（如 0..1000）平移到原点并等比缩放到 [`MODEL_SPAN`]。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ModelTransform {
    center: [f32; 2],
    scale: f32,
}

impl ModelTransform {
    /// 由折痕图面片（无面片时退回折痕端点）的包围盒计算归一化变换。
    /// `base_face` 指定时以固定底面面片的展开态质心作为归一化中心。
    pub fn from_pattern_with_base(cp: &CreasePattern, base_face: Option<i32>) -> Self {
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
                for p in [crease.a, crease.b] {
                    min[0] = min[0].min(p.x);
                    min[1] = min[1].min(p.y);
                    max[0] = max[0].max(p.x);
                    max[1] = max[1].max(p.y);
                }
            }
        }
        if !min[0].is_finite() {
            return Self {
                center: [0.0, 0.0],
                scale: 1.0,
            };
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
        Self {
            center,
            scale: MODEL_SPAN / span,
        }
    }

    /// 归一化点（平移 + 等比缩放，z 以 0 为中心同步缩放）。
    pub fn apply(&self, p: [f32; 3]) -> [f32; 3] {
        [
            (p[0] - self.center[0]) * self.scale,
            (p[1] - self.center[1]) * self.scale,
            p[2] * self.scale,
        ]
    }
}

/// 折痕图归一化到场景跨度 [`MODEL_SPAN`] 的缩放系数（世界单位 / 展开图纸坐标单位）。
pub fn model_scale(cp: &CreasePattern, base_face: Option<i32>) -> f32 {
    ModelTransform::from_pattern_with_base(cp, base_face).scale
}

/// 把参数面板的纸厚（模型跨度百分比，0..=10）换算成核心 FK 使用的展开图纸坐标单位。
pub fn thickness_paper_units(ui_percent: f32, scale: f32) -> f32 {
    ui_percent.max(0.0) * 0.01 * MODEL_SPAN / scale.max(1e-6)
}

/// 面片层叠序（算法 5，`FoldState.face_orders`），缺省 0。
fn layer_of(state: &FoldState, face_id: i32) -> f32 {
    state.face_orders.get(&face_id).copied().unwrap_or(0) as f32
}

/// 构建纸面顶点数组（每顶点 7 个 f32：位置 xyz + 法向 xyz + 层叠序），输出经 `norm` 归一化。
pub fn build_paper_mesh(cp: &CreasePattern, state: &FoldState, norm: &ModelTransform) -> Vec<f32> {
    let mut verts: Vec<f32> = Vec::with_capacity(cp.faces.len() * 3 * 7);
    for face in &cp.faces {
        let a = [face.vertices[0].x, face.vertices[0].y, face.vertices[0].z];
        let mut b = [face.vertices[1].x, face.vertices[1].y, face.vertices[1].z];
        let mut c = [face.vertices[2].x, face.vertices[2].y, face.vertices[2].z];
        // 展开态绕序统一：法向 +z 指向正面（纸面正面为 +z 侧）。
        if cross(sub(b, a), sub(c, a))[2] < 0.0 {
            std::mem::swap(&mut b, &mut c);
        }
        let transform = state.face_transforms.get(&face.id).copied();
        let ta = norm.apply(apply(transform, a));
        let tb = norm.apply(apply(transform, b));
        let tc = norm.apply(apply(transform, c));
        let mut n = normalize(cross(sub(tb, ta), sub(tc, ta)));
        if !n.iter().all(|v| v.is_finite()) || n == [0.0, 0.0, 0.0] {
            n = [0.0, 0.0, 1.0];
        }
        let layer = layer_of(state, face.id);
        for p in [ta, tb, tc] {
            verts.extend_from_slice(&p);
            verts.extend_from_slice(&n);
            verts.push(layer);
        }
    }
    verts
}

/// 构建纸面 UV 顶点数组（每顶点 2 个 f32：u, v），与 [`build_paper_mesh`] 顶点一一对应。
///
/// `viewbox` 为 SVG viewBox 宽高（逻辑坐标范围 `[0, w] × [0, h]`，y 向上）。
/// 纹理由 resvg 按 viewBox 等比光栅化，第 0 行对应 SVG 顶部（逻辑 y = h），
/// 因此 `u = x / w`、`v = 1 - y / h`。绕序交换与 `build_paper_mesh` 保持一致，
/// 保证 UV 与顶点位置严格配对。
pub fn build_paper_uv(cp: &CreasePattern, viewbox: (f32, f32)) -> Vec<f32> {
    let (w, h) = (viewbox.0.max(1e-6), viewbox.1.max(1e-6));
    let mut uvs: Vec<f32> = Vec::with_capacity(cp.faces.len() * 3 * 2);
    for face in &cp.faces {
        let a = [face.vertices[0].x, face.vertices[0].y];
        let mut b = [face.vertices[1].x, face.vertices[1].y];
        let mut c = [face.vertices[2].x, face.vertices[2].y];
        // 与 build_paper_mesh 相同的绕序判断（展开态法向 +z 指向正面）。
        let cross_z = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
        if cross_z < 0.0 {
            std::mem::swap(&mut b, &mut c);
        }
        for p in [a, b, c] {
            uvs.push(p[0] / w);
            uvs.push(1.0 - p[1] / h);
        }
    }
    uvs
}

/// 构建折痕线顶点数组（每顶点 11 个 f32：位置 xyz + RGBA + 法向 xyz + 层叠序）。
pub fn build_crease_lines(
    cp: &CreasePattern,
    state: &FoldState,
    opacity: &HashMap<i32, f32>,
    norm: &ModelTransform,
) -> Vec<f32> {
    let mut verts: Vec<f32> = Vec::with_capacity(cp.creases.len() * 2 * 11);
    for crease in &cp.creases {
        let Some(face_id) = adjacent_face(cp, crease) else {
            continue;
        };
        let Some(face) = cp.faces.iter().find(|face| face.id == face_id) else {
            continue;
        };
        let layer = layer_of(state, face_id);
        let transform = state.face_transforms.get(&face_id).copied();
        let normal = transformed_face_normal(face, transform, norm);
        let a = norm.apply(apply(transform, [crease.a.x, crease.a.y, crease.a.z]));
        let b = norm.apply(apply(transform, [crease.b.x, crease.b.y, crease.b.z]));
        let color = match crease.crease_type {
            CreaseType::Mountain => MOUNTAIN_COLOR,
            CreaseType::Valley => VALLEY_COLOR,
            CreaseType::Free => FREE_COLOR,
        };
        let alpha = opacity.get(&crease.id).copied().unwrap_or(1.0);
        for p in [a, b] {
            verts.extend_from_slice(&[
                p[0], p[1], p[2], color[0], color[1], color[2], alpha, normal[0], normal[1],
                normal[2], layer,
            ]);
        }
    }
    verts
}

/// 为有厚度的折痕补「铰链体积」面片（顶点布局同纸面：位置 + 法向）。
pub fn build_hinge_faces(
    cp: &CreasePattern,
    state: &FoldState,
    norm: &ModelTransform,
    thickness: f32,
) -> Vec<f32> {
    if thickness <= 0.0 {
        return Vec::new();
    }
    let mut verts = Vec::new();
    for crease in &cp.creases {
        let a = [crease.a.x, crease.a.y, 0.0];
        let b = [crease.b.x, crease.b.y, 0.0];
        let mut owners = Vec::new();
        for face in &cp.faces {
            let touches = (0..3).any(|k| {
                let p = [face.vertices[k].x, face.vertices[k].y, 0.0];
                let q = [
                    face.vertices[(k + 1) % 3].x,
                    face.vertices[(k + 1) % 3].y,
                    0.0,
                ];
                point_segment_distance((p[0], p[1]), (a[0], a[1]), (b[0], b[1])) <= 1e-3
                    && point_segment_distance((q[0], q[1]), (a[0], a[1]), (b[0], b[1])) <= 1e-3
            });
            if touches {
                owners.push(face.id);
            }
        }
        if owners.len() < 2 {
            continue;
        }
        let (Some(m0), Some(m1)) = (
            state.face_transforms.get(&owners[0]).copied(),
            state.face_transforms.get(&owners[1]).copied(),
        ) else {
            continue;
        };
        let p0 = norm.apply(apply(Some(m0), a));
        let p1 = norm.apply(apply(Some(m0), b));
        let q0 = norm.apply(apply(Some(m1), a));
        let q1 = norm.apply(apply(Some(m1), b));
        let gap = sub(q0, p0);
        let gap_len = (gap[0] * gap[0] + gap[1] * gap[1] + gap[2] * gap[2]).sqrt();
        if gap_len <= 1e-5 {
            continue;
        }
        let mut n = normalize(cross(sub(p1, p0), gap));
        if !n.iter().all(|v| v.is_finite()) || n == [0.0, 0.0, 0.0] {
            n = [0.0, 0.0, 1.0];
        }
        // 铰链面取两侧面片中较大的层叠序，使其随上层一起遮挡。
        let layer = layer_of(state, owners[0]).max(layer_of(state, owners[1]));
        for p in [p0, p1, q1, p0, q1, q0] {
            verts.extend_from_slice(&p);
            verts.extend_from_slice(&n);
            verts.push(layer);
        }
    }
    verts
}

/// 构建非折痕图形（装饰线）顶点数组，布局与折痕线相同（位置 xyz + RGBA + 法向 xyz + 层叠序）。
/// 每条装饰线段按三角面片裁剪，跨折痕的线段被切成若干子段，各自使用所属面片的 FK 变换。
pub fn build_decoration_lines(
    cp: &CreasePattern,
    state: &FoldState,
    opacity: &HashMap<i32, f32>,
    norm: &ModelTransform,
) -> Vec<f32> {
    let mut verts = Vec::new();
    for decor in &cp.decorations {
        if decor.uv.len() < 2 {
            continue;
        }
        let p = [decor.uv[0].x, decor.uv[0].y];
        let q = [decor.uv[1].x, decor.uv[1].y];
        let alpha = opacity.get(&decor.id).copied().unwrap_or(1.0);
        for face in &cp.faces {
            let tri = [
                [face.vertices[0].x, face.vertices[0].y],
                [face.vertices[1].x, face.vertices[1].y],
                [face.vertices[2].x, face.vertices[2].y],
            ];
            let Some((a, b)) = clip_segment_to_triangle(p, q, tri) else {
                continue;
            };
            let layer = layer_of(state, face.id);
            let transform = state.face_transforms.get(&face.id).copied();
            let normal = transformed_face_normal(face, transform, norm);
            let pa = norm.apply(apply(transform, [a[0], a[1], 0.01]));
            let pb = norm.apply(apply(transform, [b[0], b[1], 0.01]));
            for point in [pa, pb] {
                verts.extend_from_slice(&[
                    point[0],
                    point[1],
                    point[2],
                    DECORATION_COLOR[0],
                    DECORATION_COLOR[1],
                    DECORATION_COLOR[2],
                    alpha,
                    normal[0],
                    normal[1],
                    normal[2],
                    layer,
                ]);
            }
        }
    }
    verts
}

/// 构建网格地面顶点（LineList，每条线 2 顶点：位置 xyz + 颜色 rgb）。
///
/// `height` 为水平面世界高度（z），默认用 [`DEFAULT_GRID_HEIGHT`]；
/// 允许的区间为 [`MIN_GRID_HEIGHT`]..[`MAX_GRID_HEIGHT`]。
pub fn build_grid_at_height(height: f32) -> Vec<f32> {
    let z = height.clamp(MIN_GRID_HEIGHT, MAX_GRID_HEIGHT);
    let half = GRID_HALF as f32 * GRID_STEP;
    let mut verts = Vec::with_capacity(((2 * GRID_HALF + 1) as usize) * 4 * 6);
    for i in -GRID_HALF..=GRID_HALF {
        let c = i as f32 * GRID_STEP;
        let color = if i == 0 { AXIS_X_COLOR } else { GRID_COLOR };
        verts.extend_from_slice(&[-half, c, z, color[0], color[1], color[2]]);
        verts.extend_from_slice(&[half, c, z, color[0], color[1], color[2]]);
        let color = if i == 0 { AXIS_Y_COLOR } else { GRID_COLOR };
        verts.extend_from_slice(&[c, -half, z, color[0], color[1], color[2]]);
        verts.extend_from_slice(&[c, half, z, color[0], color[1], color[2]]);
    }
    verts
}

/// 以默认高度构建网格地面（兼容旧调用）。
pub fn build_grid() -> Vec<f32> {
    build_grid_at_height(DEFAULT_GRID_HEIGHT)
}

fn clip_segment_to_triangle(
    p: [f32; 2],
    q: [f32; 2],
    tri: [[f32; 2]; 3],
) -> Option<([f32; 2], [f32; 2])> {
    let cross2 = |a: [f32; 2], b: [f32; 2]| a[0] * b[1] - a[1] * b[0];
    let mut t = tri;
    let area2 = cross2(
        [t[1][0] - t[0][0], t[1][1] - t[0][1]],
        [t[2][0] - t[0][0], t[2][1] - t[0][1]],
    );
    if area2 < 0.0 {
        t.swap(1, 2);
    }
    let d = [q[0] - p[0], q[1] - p[1]];
    let (mut t_min, mut t_max) = (0.0f32, 1.0f32);
    for k in 0..3 {
        let a = t[k];
        let b = t[(k + 1) % 3];
        let e = [b[0] - a[0], b[1] - a[1]];
        let c = cross2(e, [p[0] - a[0], p[1] - a[1]]);
        let v = cross2(e, d);
        if v.abs() <= 1e-7 {
            if c < -1e-4 {
                return None;
            }
            continue;
        }
        let tc = -c / v;
        if v > 0.0 {
            t_min = t_min.max(tc);
        } else {
            t_max = t_max.min(tc);
        }
    }
    if t_min > t_max {
        return None;
    }
    let at = |s: f32| [p[0] + d[0] * s, p[1] + d[1] * s];
    Some((at(t_min), at(t_max)))
}

fn transformed_face_normal(
    face: &origami_core::types::Face,
    transform: Option<origami_core::types::Mat4>,
    norm: &ModelTransform,
) -> [f32; 3] {
    let points = face
        .vertices
        .map(|vertex| norm.apply(apply(transform, [vertex.x, vertex.y, vertex.z])));
    let mut normal = normalize(cross(sub(points[1], points[0]), sub(points[2], points[0])));
    if !normal.iter().all(|value| value.is_finite()) || normal == [0.0, 0.0, 0.0] {
        normal = [0.0, 0.0, 1.0];
    }
    normal
}

fn adjacent_face(cp: &CreasePattern, crease: &Crease) -> Option<i32> {
    let a = (crease.a.x, crease.a.y);
    let b = (crease.b.x, crease.b.y);
    let eps = 1e-3;
    cp.faces.iter().find_map(|face| {
        let touches = (0..3).any(|k| {
            let p = (face.vertices[k].x, face.vertices[k].y);
            let q = (face.vertices[(k + 1) % 3].x, face.vertices[(k + 1) % 3].y);
            point_segment_distance(p, a, b) <= eps && point_segment_distance(q, a, b) <= eps
        });
        touches.then_some(face.id)
    })
}

fn point_segment_distance(p: (f32, f32), a: (f32, f32), b: (f32, f32)) -> f32 {
    let ab = (b.0 - a.0, b.1 - a.1);
    let ap = (p.0 - a.0, p.1 - a.1);
    let len2 = ab.0 * ab.0 + ab.1 * ab.1;
    if len2 <= f32::EPSILON {
        return ((p.0 - a.0).powi(2) + (p.1 - a.1).powi(2)).sqrt();
    }
    let t = ((ap.0 * ab.0 + ap.1 * ab.1) / len2).clamp(0.0, 1.0);
    let proj = (a.0 + ab.0 * t, a.1 + ab.1 * t);
    ((p.0 - proj.0).powi(2) + (p.1 - proj.1).powi(2)).sqrt()
}

fn apply(m: Option<origami_core::types::Mat4>, p: [f32; 3]) -> [f32; 3] {
    let Some(m) = m else {
        return p;
    };
    [
        m.m[0][0] * p[0] + m.m[0][1] * p[1] + m.m[0][2] * p[2] + m.m[0][3],
        m.m[1][0] * p[0] + m.m[1][1] * p[1] + m.m[1][2] * p[2] + m.m[1][3],
        m.m[2][0] * p[0] + m.m[2][1] * p[1] + m.m[2][2] * p[2] + m.m[2][3],
    ]
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn normalize(v: [f32; 3]) -> [f32; 3] {
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if len > 1e-6 {
        [v[0] / len, v[1] / len, v[2] / len]
    } else {
        [0.0, 0.0, 1.0]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use origami_core::types::{Crease, CreasePattern, CreaseType, Face, FoldState, Vec3};

    fn square_pattern() -> CreasePattern {
        // 100×100 正方形，中间一条谷折把纸分成两半（4 个三角面片）。
        CreasePattern {
            faces: vec![
                Face {
                    id: 0,
                    vertices: [
                        Vec3 {
                            x: 0.0,
                            y: 0.0,
                            z: 0.0,
                        },
                        Vec3 {
                            x: 50.0,
                            y: 0.0,
                            z: 0.0,
                        },
                        Vec3 {
                            x: 0.0,
                            y: 100.0,
                            z: 0.0,
                        },
                    ],
                    crease_ids: vec![],
                    decor_ids: vec![],
                },
                Face {
                    id: 1,
                    vertices: [
                        Vec3 {
                            x: 50.0,
                            y: 0.0,
                            z: 0.0,
                        },
                        Vec3 {
                            x: 100.0,
                            y: 0.0,
                            z: 0.0,
                        },
                        Vec3 {
                            x: 100.0,
                            y: 100.0,
                            z: 0.0,
                        },
                    ],
                    crease_ids: vec![],
                    decor_ids: vec![],
                },
            ],
            creases: vec![Crease {
                id: 0,
                crease_type: CreaseType::Valley,
                a: Vec3 {
                    x: 50.0,
                    y: 0.0,
                    z: 0.0,
                },
                b: Vec3 {
                    x: 50.0,
                    y: 100.0,
                    z: 0.0,
                },
                steps: vec![],
            }],
            cuts: vec![],
            decorations: vec![],
            vertex_count: 6,
            n: 0,
        }
    }

    #[test]
    fn paper_uv_matches_paper_mesh_vertices_and_range() {
        let cp = square_pattern();
        let state = FoldState {
            p: 0.0,
            step_index: 0,
            step_progress: 0.0,
            crease_angles: Default::default(),
            face_transforms: Default::default(),
            face_orders: Default::default(),
            thickness: 0.0,
            warnings: vec![],
        };
        let norm = ModelTransform::from_pattern_with_base(&cp, None);
        let mesh = build_paper_mesh(&cp, &state, &norm);
        let uvs = build_paper_uv(&cp, (100.0, 100.0));
        assert_eq!(mesh.len() / 7 * 2, uvs.len(), "UV 数量须与纸面顶点一一对应");
        assert_eq!(uvs.len(), 12);
        // face 0 顶点 (0,0),(50,0),(0,100) 绕序不变 → uv (0,1),(0.5,1),(0,0)
        assert_eq!(&uvs[0..6], &[0.0, 1.0, 0.5, 1.0, 0.0, 0.0]);
        for uv in &uvs {
            assert!((0.0..=1.0).contains(uv), "UV 应在 [0,1]: {uv}");
        }
    }

    #[test]
    fn paper_mesh_carries_face_order() {
        let cp = square_pattern();
        let mut face_orders = std::collections::HashMap::new();
        face_orders.insert(0, 3);
        face_orders.insert(1, 7);
        let state = FoldState {
            p: 0.0,
            step_index: 0,
            step_progress: 0.0,
            crease_angles: Default::default(),
            face_transforms: Default::default(),
            face_orders,
            thickness: 0.0,
            warnings: vec![],
        };
        let norm = ModelTransform::from_pattern_with_base(&cp, None);
        let mesh = build_paper_mesh(&cp, &state, &norm);
        assert_eq!(mesh.len(), 2 * 3 * 7, "纸面 7 floats/顶点");
        // 每面片 3 顶点，第 7 个 float 为层叠序。
        assert_eq!(&mesh[6..7], &[3.0]);
        assert_eq!(&mesh[13..14], &[3.0]);
        assert_eq!(&mesh[20..21], &[3.0]);
        assert_eq!(&mesh[27..28], &[7.0]);
    }
}
