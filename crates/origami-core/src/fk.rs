//! FK 传播（算法 4，`doc/05`）：折角 → 面片世界变换。
//!
//! 契约 03 §2.2：`FoldState.faceTransforms` 为每个 `Face` 的世界 `Mat4`。
//! 做法：以基准面为根做 BFS；相邻面片共享边若落在某条折痕上，则绕该折痕旋转
//! `angle[crease.id]`（谷折正角 → 两侧面片都向 +z 抬起，旋转方向按邻面所在侧取符号）；
//! 共享边不是折痕则刚性跟随（同一变换）。基准面可由调用方指定（固定底面：整段动画
//! 保持同一面片作为根、贴在 z = 0 展开位姿不动）；未指定时取含最长边界边的面片。
//! 不连通组件各自选最小 id 未访问面片为基准面。厚度 > 0 时启用算法 6 的 hinge
//! offset：铰链轴沿父面片展开法向（局部 +z）按折角方向偏移 `±t/2`，使折叠后的
//! 两层纸外表面相切而不是互相穿透；`t = 0` 走零厚度分支。

use std::collections::{HashMap, HashSet, VecDeque};

use crate::types::{Crease, CreasePattern, Face, Mat4, Vec3};

/// 坐标合并 / 共线判断容差。
const EPS: f32 = 1e-3;

/// 终态支撑面判定时，最低高度并列的容差（并列时取更靠近展开图中心的面片）。
const SUPPORT_TIE_EPS: f32 = 1e-4;

pub(crate) type EdgeKey = ((i64, i64), (i64, i64));

/// 面片邻接边：`to` 是通过共享边相邻的面片；若共享边覆盖了折痕，记录折痕与
/// 邻面相对折痕方向 `a→b` 的侧向（`+1` 左、`-1` 右）。
struct Adj {
    to: i32,
    crease: Option<(i32, f32)>,
}

/// 共享边 → 用到的面片（正常 2 个，边界 1 个）。
fn build_edge_faces(cp: &CreasePattern) -> HashMap<EdgeKey, Vec<(i32, Vec3, Vec3)>> {
    let mut edge_faces: HashMap<EdgeKey, Vec<(i32, Vec3, Vec3)>> = HashMap::new();
    for face in &cp.faces {
        for k in 0..3 {
            let p = face.vertices[k];
            let q = face.vertices[(k + 1) % 3];
            edge_faces
                .entry(edge_key(p, q))
                .or_default()
                .push((face.id, p, q));
        }
    }
    edge_faces
}

/// 构造面片邻接表（含折痕 / 非折痕共享边）：按面片顺序遍历，保证邻接顺序确定。
fn build_adjacency(
    cp: &CreasePattern,
    edge_faces: &HashMap<EdgeKey, Vec<(i32, Vec3, Vec3)>>,
) -> HashMap<i32, Vec<Adj>> {
    let mut adj: HashMap<i32, Vec<Adj>> = HashMap::new();
    for face in &cp.faces {
        for k in 0..3 {
            let p = face.vertices[k];
            let q = face.vertices[(k + 1) % 3];
            let Some(uses) = edge_faces.get(&edge_key(p, q)) else {
                continue;
            };
            if uses.len() < 2 {
                continue;
            }
            let crease = find_crease_on_edge(cp, p, q);
            for &(to, _, _) in uses {
                if to == face.id {
                    continue;
                }
                let info = crease.map(|c| (c.id, side_of_face(cp, c, to)));
                adj.entry(face.id).or_default().push(Adj { to, crease: info });
            }
        }
    }
    adj
}

/// 面片间折痕层叠约束：`(first_face, second_face, crease_id)`。
/// 方向按 FK 遍历深度确定，也包含未被传播树选中的非树折痕邻接。
pub(crate) type CreaseEdgeConstraint = (i32, i32, i32);

/// 从折痕图与折角求每个面片的世界变换（未访问 / 无面片时返回空表）。
///
/// `base_face` 为固定底面面片 id：命中时以它为根（该面片保持单位变换、贴在展开
/// 位姿的 z = 0 平面上不动）；`None` 或 id 不存在时退回默认基准面（含最长边界边
/// 的面片）。整个折叠动画期间应保持同一个 `base_face`，否则画面会因更换根而整体
/// 刚体转动。
pub(crate) fn fk_propagate(
    cp: &CreasePattern,
    crease_angles: &HashMap<i32, f32>,
    thickness: f32,
    base_face: Option<i32>,
) -> HashMap<i32, Mat4> {
    fk_propagate_with_edges(cp, crease_angles, thickness, base_face).0
}

/// 同 [`fk_propagate`]，额外返回所有折痕邻接边供层叠排序使用。
pub(crate) fn fk_propagate_with_edges(
    cp: &CreasePattern,
    crease_angles: &HashMap<i32, f32>,
    thickness: f32,
    base_face: Option<i32>,
) -> (HashMap<i32, Mat4>, Vec<CreaseEdgeConstraint>) {
    let mut transforms: HashMap<i32, Mat4> = HashMap::new();
    if cp.faces.is_empty() {
        return (transforms, Vec::new());
    }

    let edge_faces = build_edge_faces(cp);
    let adj = build_adjacency(cp, &edge_faces);

    // 基准面：显式指定（固定底面，id 必须存在）> 默认（含最长边界边的面片）> 第一个面片。
    let seed = base_face
        .filter(|id| cp.faces.iter().any(|face| face.id == *id))
        .or_else(|| seed_face(cp, &edge_faces))
        .unwrap_or(cp.faces[0].id);

    // BFS：先按基准面传播，再对未连通组件各自以最小 id 未访问面片为基准面。
    let mut face_ids: Vec<i32> = cp.faces.iter().map(|f| f.id).collect();
    face_ids.sort_unstable();
    let mut queue: VecDeque<i32> = VecDeque::new();
    transforms.insert(seed, Mat4::identity());
    queue.push_back(seed);
    let mut cursor = 0usize;

    loop {
        while let Some(a) = queue.pop_front() {
            let m_a = transforms[&a];
            let Some(neighbors) = adj.get(&a) else {
                continue;
            };
            for edge in neighbors {
                if transforms.contains_key(&edge.to) {
                    continue;
                }
                let m_b = match edge.crease {
                    Some((crease_id, side_b))
                        if crease_angles.get(&crease_id).copied().unwrap_or(0.0).abs() > 0.0 =>
                    {
                        let angle = crease_angles[&crease_id];
                        match cp.creases.iter().find(|c| c.id == crease_id) {
                            Some(c) => {
                                let axis = normalize(Vec3 {
                                    x: c.b.x - c.a.x,
                                    y: c.b.y - c.a.y,
                                    z: 0.0,
                                });
                                let pivot = Vec3 {
                                    x: c.a.x,
                                    y: c.a.y,
                                    z: 0.0,
                                };
                                // 邻面相对折痕方向 a→b 的侧向决定旋转符号：
                                // 谷折（正角）时两侧面片都向 +z 抬起。
                                let signed = angle.to_radians() * side_b;
                                let rot = thick_hinge_rotation(
                                    axis,
                                    pivot,
                                    signed,
                                    thickness,
                                    angle.signum(),
                                );
                                mat4_mul(m_a, rot)
                            }
                            None => m_a,
                        }
                    }
                    // 非折痕共享边，或折角为 0：刚性跟随。
                    _ => m_a,
                };
                transforms.insert(edge.to, m_b);
                queue.push_back(edge.to);
            }
        }

        // 队列耗尽：找下一个未访问面片作为新组件的基准面。
        let mut next_root = None;
        while cursor < face_ids.len() {
            let id = face_ids[cursor];
            cursor += 1;
            if !transforms.contains_key(&id) {
                next_root = Some(id);
                break;
            }
        }
        match next_root {
            Some(root) => {
                transforms.insert(root, Mat4::identity());
                queue.push_back(root);
            }
            None => break,
        }
    }

    let edges = crease_adjacency_constraints(&adj, &face_ids, seed);
    (transforms, edges)
}

/// Orient every crease adjacency consistently with FK's breadth-first traversal.
fn crease_adjacency_constraints(
    adj: &HashMap<i32, Vec<Adj>>,
    face_ids: &[i32],
    seed: i32,
) -> Vec<CreaseEdgeConstraint> {
    let mut depths = HashMap::new();
    let mut edge_set = HashSet::new();
    let mut queue = VecDeque::new();
    depths.insert(seed, 0usize);
    queue.push_back(seed);
    let mut cursor = 0;

    loop {
        while let Some(face) = queue.pop_front() {
            let Some(neighbors) = adj.get(&face) else {
                continue;
            };
            for edge in neighbors {
                if !depths.contains_key(&edge.to) {
                    depths.insert(edge.to, depths[&face] + 1);
                    queue.push_back(edge.to);
                }
                if let Some((crease_id, _)) = edge.crease {
                    let (first, second) = if depths[&face] < depths[&edge.to]
                        || (depths[&face] == depths[&edge.to] && face < edge.to)
                    {
                        (face, edge.to)
                    } else {
                        (edge.to, face)
                    };
                    edge_set.insert((first, second, crease_id));
                }
            }
        }

        let mut next_root = None;
        while cursor < face_ids.len() {
            let id = face_ids[cursor];
            cursor += 1;
            if !depths.contains_key(&id) {
                next_root = Some(id);
                break;
            }
        }
        let Some(root) = next_root else {
            break;
        };
        depths.insert(root, 0usize);
        queue.push_back(root);
    }

    let mut edges: Vec<CreaseEdgeConstraint> = edge_set.into_iter().collect();
    edges.sort_unstable();
    edges
}

/// 计算终态下最适合作为固定底面的面片 id（自动固定底）。
///
/// 做法：先用默认基准面求一次 FK，再对主连通分量内每个候选面片做 re-root
/// （`M'[x] = inv(M[候选]) * M[x]`，数学上等价于以该面片为基准面重新传播），统计
/// 所有顶点相对候选面片所在平面的最低 z；取最低 z 最大者（模型尽量整体位于该面
/// 之上、不穿到地面以下）。最低 z 并列时取展开图质心更靠近整图中心的面片，保证
/// 结果稳定（如立方体任一表面作底都成立时优先取展开图中心附近的面）。
///
/// 返回的 id 应在加载时计算一次并在整段动画中复用（不要每帧重算）。
pub(crate) fn support_base_face(
    cp: &CreasePattern,
    crease_angles: &HashMap<i32, f32>,
) -> Option<i32> {
    if cp.faces.is_empty() {
        return None;
    }
    let transforms = fk_propagate(cp, crease_angles, 0.0, None);
    let edge_faces = build_edge_faces(cp);
    let adj = build_adjacency(cp, &edge_faces);
    let seed = seed_face(cp, &edge_faces).unwrap_or(cp.faces[0].id);
    let component = reachable_faces(seed, &adj);
    let center = pattern_center(cp);

    // (面片 id, 最低 z, 面片质心到整图中心距离平方)
    let mut best: Option<(i32, f32, f32)> = None;
    for face in &cp.faces {
        if !component.contains(&face.id) {
            continue;
        }
        let Some(&m_base) = transforms.get(&face.id) else {
            continue;
        };
        let inv = invert_rigid(m_base);
        let mut min_z = f32::INFINITY;
        for other in &cp.faces {
            if !component.contains(&other.id) {
                continue;
            }
            let Some(&m_other) = transforms.get(&other.id) else {
                continue;
            };
            let rel = mat4_mul(inv, m_other);
            for v in &other.vertices {
                min_z = min_z.min(transform_point(rel, *v).z);
            }
        }
        let centroid = face_centroid(face);
        let dist2 =
            (centroid[0] - center[0]).powi(2) + (centroid[1] - center[1]).powi(2);
        let better = match best {
            None => true,
            Some((_, best_z, best_d2)) => {
                min_z > best_z + SUPPORT_TIE_EPS
                    || ((min_z - best_z).abs() <= SUPPORT_TIE_EPS && dist2 < best_d2)
            }
        };
        if better {
            best = Some((face.id, min_z, dist2));
        }
    }
    best.map(|(id, _, _)| id)
}

/// 从 `seed` 出发经共享边可达的面片 id（同一张纸连通分量）。
fn reachable_faces(seed: i32, adj: &HashMap<i32, Vec<Adj>>) -> Vec<i32> {
    let mut seen = vec![seed];
    let mut queue = VecDeque::from([seed]);
    while let Some(a) = queue.pop_front() {
        let Some(neighbors) = adj.get(&a) else {
            continue;
        };
        for edge in neighbors {
            if !seen.contains(&edge.to) {
                seen.push(edge.to);
                queue.push_back(edge.to);
            }
        }
    }
    seen
}

/// 展开态面片质心（xy）。
fn face_centroid(face: &Face) -> [f32; 2] {
    [
        (face.vertices[0].x + face.vertices[1].x + face.vertices[2].x) / 3.0,
        (face.vertices[0].y + face.vertices[1].y + face.vertices[2].y) / 3.0,
    ]
}

/// 展开图面片包围盒中心（xy；无面片时退回原点，与渲染归一化中心一致）。
fn pattern_center(cp: &CreasePattern) -> [f32; 2] {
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
    if min[0].is_finite() && max[0].is_finite() {
        [(min[0] + max[0]) * 0.5, (min[1] + max[1]) * 0.5]
    } else {
        [0.0, 0.0]
    }
}

/// 刚体变换求逆：旋转部分转置、平移部分取 `-R^T t`（FK 变换只含旋转与平移）。
fn invert_rigid(m: Mat4) -> Mat4 {
    let mut out = [[0.0f32; 4]; 4];
    for r in 0..3 {
        for c in 0..3 {
            out[r][c] = m.m[c][r];
        }
    }
    let (tx, ty, tz) = (m.m[0][3], m.m[1][3], m.m[2][3]);
    for r in 0..3 {
        out[r][3] = -(out[r][0] * tx + out[r][1] * ty + out[r][2] * tz);
    }
    out[3][3] = 1.0;
    Mat4 { m: out }
}

/// 行主序 4×4 矩阵变换点。
fn transform_point(m: Mat4, p: Vec3) -> Vec3 {
    Vec3 {
        x: m.m[0][0] * p.x + m.m[0][1] * p.y + m.m[0][2] * p.z + m.m[0][3],
        y: m.m[1][0] * p.x + m.m[1][1] * p.y + m.m[1][2] * p.z + m.m[1][3],
        z: m.m[2][0] * p.x + m.m[2][1] * p.y + m.m[2][2] * p.z + m.m[2][3],
    }
}

/// 含最长边界边的面片 id（边界边 = 只被 1 个面片使用的边）。
///
/// 按面片列表顺序遍历、长度严格更大才替换，保证同长度时基准面唯一确定。
fn seed_face(
    cp: &CreasePattern,
    edge_faces: &HashMap<EdgeKey, Vec<(i32, Vec3, Vec3)>>,
) -> Option<i32> {
    let mut best: Option<(f32, i32)> = None;
    for face in &cp.faces {
        for k in 0..3 {
            let p = face.vertices[k];
            let q = face.vertices[(k + 1) % 3];
            let is_boundary = edge_faces
                .get(&edge_key(p, q))
                .is_some_and(|uses| uses.len() == 1);
            if !is_boundary {
                continue;
            }
            let len = dist2(p, q);
            if best.map_or(true, |(best_len, _)| len > best_len) {
                best = Some((len, face.id));
            }
        }
    }
    best.map(|(_, id)| id)
}

/// 共享边 `p-q` 是否落在某条折痕上；返回该折痕（多条覆盖时取第一条）。
pub(crate) fn find_crease_on_edge<'a>(cp: &'a CreasePattern, p: Vec3, q: Vec3) -> Option<&'a Crease> {
    cp.creases.iter().find(|c| {
        let a = (c.a.x, c.a.y);
        let b = (c.b.x, c.b.y);
        let length = ((b.0 - a.0).powi(2) + (b.1 - a.1).powi(2)).sqrt();
        if length <= EPS {
            return false;
        }
        point_segment_distance((p.x, p.y), a, b) <= EPS
            && point_segment_distance((q.x, q.y), a, b) <= EPS
    })
}

/// 面片相对折痕方向 `a→b` 的侧向：`+1` 左侧，`-1` 右侧（质心不在线上）。
pub(crate) fn side_of_face(cp: &CreasePattern, crease: &Crease, face_id: i32) -> f32 {
    let Some(face) = cp.faces.iter().find(|f| f.id == face_id) else {
        return 1.0;
    };
    let cx = (face.vertices[0].x + face.vertices[1].x + face.vertices[2].x) / 3.0;
    let cy = (face.vertices[0].y + face.vertices[1].y + face.vertices[2].y) / 3.0;
    let cross = (crease.b.x - crease.a.x) * (cy - crease.a.y)
        - (crease.b.y - crease.a.y) * (cx - crease.a.x);
    if cross >= 0.0 {
        1.0
    } else {
        -1.0
    }
}

/// 算法 6（厚度 hinge offset）：厚度 `t > 0` 时，铰链轴不再落在折痕中面上，
/// 而是沿父面片展开法向（局部 +z）按折角方向偏移 `sign(θ)·t/2`。
/// θ = ±180° 平折时两层纸的中面相距 `t`，上下表面恰相切；`t = 0` 或 θ = 0
/// 退回零厚度旋转。偏移在父面片局部坐标系中施加，随后随父变换一起进入世界空间。
///
/// `fold_sign` 是折痕自身的带符号折角方向（谷折 +1 / 山折 -1），**不是**邻面相对
/// 折痕方向的侧向符号：后者只决定旋转方向，若用它决定偏置方向，父子面片调换时
/// 偏置会翻到反面、多层折叠时互相抵消，表现为「设置厚度没效果」。
fn thick_hinge_rotation(
    axis: Vec3,
    pivot: Vec3,
    signed: f32,
    thickness: f32,
    fold_sign: f32,
) -> Mat4 {
    if thickness <= 0.0 || signed.abs() <= f32::EPSILON {
        return rotation_about_line(axis, pivot, signed);
    }
    let offset = fold_sign.signum() * thickness * 0.5;
    rotation_about_line(
        axis,
        Vec3 {
            x: pivot.x,
            y: pivot.y,
            z: pivot.z + offset,
        },
        signed,
    )
}

/// 绕通过 `pivot`、方向为 `axis`（已归一化）的直线旋转 `angle_rad`（右手定则）。
fn rotation_about_line(axis: Vec3, pivot: Vec3, angle_rad: f32) -> Mat4 {
    let (s, c) = angle_rad.sin_cos();
    let t = 1.0 - c;
    let (x, y, z) = (axis.x, axis.y, axis.z);
    let r00 = t * x * x + c;
    let r01 = t * x * y - s * z;
    let r02 = t * x * z + s * y;
    let r10 = t * x * y + s * z;
    let r11 = t * y * y + c;
    let r12 = t * y * z - s * x;
    let r20 = t * x * z - s * y;
    let r21 = t * y * z + s * x;
    let r22 = t * z * z + c;
    let tx = pivot.x - (r00 * pivot.x + r01 * pivot.y + r02 * pivot.z);
    let ty = pivot.y - (r10 * pivot.x + r11 * pivot.y + r12 * pivot.z);
    let tz = pivot.z - (r20 * pivot.x + r21 * pivot.y + r22 * pivot.z);
    Mat4 {
        m: [
            [r00, r01, r02, tx],
            [r10, r11, r12, ty],
            [r20, r21, r22, tz],
            [0.0, 0.0, 0.0, 1.0],
        ],
    }
}

/// 行主序 4×4 矩阵乘法 `a * b`。
fn mat4_mul(a: Mat4, b: Mat4) -> Mat4 {
    let mut out = [[0.0f32; 4]; 4];
    for i in 0..4 {
        for j in 0..4 {
            out[i][j] = (0..4).map(|k| a.m[i][k] * b.m[k][j]).sum();
        }
    }
    Mat4 { m: out }
}

pub(crate) fn edge_key(p: Vec3, q: Vec3) -> EdgeKey {
    let kp = (quant(p.x), quant(p.y));
    let kq = (quant(q.x), quant(q.y));
    if kp <= kq {
        (kp, kq)
    } else {
        (kq, kp)
    }
}

fn quant(v: f32) -> i64 {
    (v as f64 * 1000.0).round() as i64
}

fn dist2(p: Vec3, q: Vec3) -> f32 {
    ((p.x - q.x).powi(2) + (p.y - q.y).powi(2)).sqrt()
}

fn normalize(v: Vec3) -> Vec3 {
    let len = (v.x * v.x + v.y * v.y + v.z * v.z).sqrt();
    if len <= f32::EPSILON {
        Vec3 {
            x: 1.0,
            y: 0.0,
            z: 0.0,
        }
    } else {
        Vec3 {
            x: v.x / len,
            y: v.y / len,
            z: v.z / len,
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{CreaseType, Face, Step};

    fn v(x: f32, y: f32) -> Vec3 {
        Vec3 { x, y, z: 0.0 }
    }

    fn face(id: i32, a: (f32, f32), b: (f32, f32), c: (f32, f32)) -> Face {
        Face {
            id,
            vertices: [v(a.0, a.1), v(b.0, b.1), v(c.0, c.1)],
            crease_ids: Vec::new(),
            decor_ids: Vec::new(),
        }
    }

    fn crease(id: i32, a: (f32, f32), b: (f32, f32)) -> Crease {
        Crease {
            id,
            crease_type: CreaseType::Valley,
            a: v(a.0, a.1),
            b: v(b.0, b.1),
            steps: vec![Step {
                step_no: 1,
                value: 0.5,
                angle_deg: 90.0,
            }],
        }
    }

    fn apply(m: Mat4, p: Vec3) -> Vec3 {
        Vec3 {
            x: m.m[0][0] * p.x + m.m[0][1] * p.y + m.m[0][2] * p.z + m.m[0][3],
            y: m.m[1][0] * p.x + m.m[1][1] * p.y + m.m[1][2] * p.z + m.m[1][3],
            z: m.m[2][0] * p.x + m.m[2][1] * p.y + m.m[2][2] * p.z + m.m[2][3],
        }
    }

    fn assert_near(a: Vec3, b: Vec3) {
        assert!(
            (a.x - b.x).abs() < 1e-3 && (a.y - b.y).abs() < 1e-3 && (a.z - b.z).abs() < 1e-3,
            "expected {b:?}, got {a:?}"
        );
    }

    #[test]
    fn two_faces_fold_around_shared_crease() {
        // A 在折痕下方（右侧，较大 → 基准面）；B 在上方（左侧）。
        // 折痕 a=(0,0)→b=(1,0)，谷折 +90°：B 的 (0,1,0) 抬到 +z。
        let cp = CreasePattern {
            faces: vec![
                face(0, (0.0, 0.0), (1.0, 0.0), (5.0, -10.0)),
                face(1, (0.0, 0.0), (0.0, 1.0), (1.0, 0.0)),
            ],
            creases: vec![crease(0, (0.0, 0.0), (1.0, 0.0))],
            cuts: Vec::new(),
            decorations: Vec::new(),
            vertex_count: 4,
            n: 1,
        };
        let mut angles = HashMap::new();
        angles.insert(0, 90.0f32);
        let transforms = fk_propagate(&cp, &angles, 0.0, None);
        assert_eq!(transforms.len(), 2);
        // 基准面 A 保持单位变换。
        assert_eq!(transforms[&0], Mat4::identity());
        // B 绕 x 轴旋转 +90°：(0,1,0) → (0,0,1)，折痕上的点 (1,0,0) 不动。
        let mb = transforms[&1];
        assert_near(apply(mb, v(0.0, 1.0)), Vec3 { x: 0.0, y: 0.0, z: 1.0 });
        assert_near(apply(mb, v(1.0, 0.0)), Vec3 { x: 1.0, y: 0.0, z: 0.0 });
        assert_near(apply(mb, v(0.0, 0.0)), Vec3 { x: 0.0, y: 0.0, z: 0.0 });
    }

    #[test]
    fn zero_angle_keeps_face_flat() {
        let cp = CreasePattern {
            faces: vec![
                face(0, (0.0, 0.0), (1.0, 0.0), (5.0, -10.0)),
                face(1, (0.0, 0.0), (0.0, 1.0), (1.0, 0.0)),
            ],
            creases: vec![crease(0, (0.0, 0.0), (1.0, 0.0))],
            cuts: Vec::new(),
            decorations: Vec::new(),
            vertex_count: 4,
            n: 0,
        };
        let mut angles = HashMap::new();
        angles.insert(0, 0.0f32);
        let transforms = fk_propagate(&cp, &angles, 0.0, None);
        assert_eq!(transforms[&0], Mat4::identity());
        assert_eq!(transforms[&1], Mat4::identity());
    }

    #[test]
    fn non_crease_shared_edge_follows_rigidly() {
        // 左半面板拆成 2 个三角面片（内部斜边非折痕），右半面板也拆成 2 个；
        // 中间竖线 x=0.5 是折痕，谷折 +90° → 右半面板整体抬起，左半保持展开。
        let cp = CreasePattern {
            faces: vec![
                face(0, (0.0, 0.0), (0.5, 0.0), (0.5, 1.0)),
                face(1, (0.0, 0.0), (0.5, 1.0), (0.0, 1.0)),
                face(2, (0.5, 0.0), (1.0, 0.0), (1.0, 1.0)),
                face(3, (0.5, 0.0), (1.0, 1.0), (0.5, 1.0)),
            ],
            creases: vec![crease(0, (0.5, 0.0), (0.5, 1.0))],
            cuts: Vec::new(),
            decorations: Vec::new(),
            vertex_count: 6,
            n: 1,
        };
        let mut angles = HashMap::new();
        angles.insert(0, 90.0f32);
        let transforms = fk_propagate(&cp, &angles, 0.0, None);
        assert_eq!(transforms.len(), 4);
        // 左半（含内部斜边邻接的 face 1）保持单位变换。
        assert_eq!(transforms[&0], Mat4::identity());
        assert_eq!(transforms[&1], Mat4::identity());
        // 右半整体绕竖直折痕旋转：绕 +y 轴（折痕方向 (0.5,0)→(0.5,1)）且右侧面 → -90°；
        // (1,0,0) 相对轴心 (0.5,0,0) 的偏移 (0.5,0,0) → (0,0,0.5)，最终 (0.5,0,0.5)。
        assert_near(
            apply(transforms[&2], v(1.0, 0.0)),
            Vec3 { x: 0.5, y: 0.0, z: 0.5 },
        );
        // face 3 与 face 2 共享非折痕斜边 → 同一变换。
        assert_near(
            apply(transforms[&3], v(1.0, 1.0)),
            apply(transforms[&2], v(1.0, 1.0)),
        );
    }

    #[test]
    fn disconnected_components_use_own_seed() {
        // 两个不相连的三角面片（无共享边、无折痕）：各自单位变换。
        let cp = CreasePattern {
            faces: vec![
                face(0, (0.0, 0.0), (1.0, 0.0), (0.0, 1.0)),
                face(1, (10.0, 0.0), (11.0, 0.0), (10.0, 1.0)),
            ],
            creases: Vec::new(),
            cuts: Vec::new(),
            decorations: Vec::new(),
            vertex_count: 6,
            n: 0,
        };
        let transforms = fk_propagate(&cp, &HashMap::new(), 0.0, None);
        assert_eq!(transforms.len(), 2);
        assert_eq!(transforms[&0], Mat4::identity());
        assert_eq!(transforms[&1], Mat4::identity());
    }

    #[test]
    fn crease_edges_include_non_tree_adjacencies() {
        // 四个三角面片围绕中心形成闭环；FK 传播树只能选三条径向折痕，
        // 层叠排序还必须收到闭环中的第四条非树折痕。
        let cp = CreasePattern {
            faces: vec![
                face(0, (0.0, 0.0), (1.0, 0.0), (0.0, 1.0)),
                face(1, (0.0, 0.0), (0.0, 1.0), (-1.0, 0.0)),
                face(2, (0.0, 0.0), (-1.0, 0.0), (0.0, -1.0)),
                face(3, (0.0, 0.0), (0.0, -1.0), (1.0, 0.0)),
            ],
            creases: vec![
                crease(0, (0.0, 0.0), (0.0, 1.0)),
                crease(1, (0.0, 0.0), (-1.0, 0.0)),
                crease(2, (0.0, 0.0), (0.0, -1.0)),
                crease(3, (0.0, 0.0), (1.0, 0.0)),
            ],
            cuts: Vec::new(),
            decorations: Vec::new(),
            vertex_count: 5,
            n: 1,
        };
        let angles: HashMap<i32, f32> = (0..4).map(|id| (id, 90.0)).collect();
        let (_, edges) = fk_propagate_with_edges(&cp, &angles, 0.0, None);
        assert_eq!(edges.len(), 4);
        let mut crease_ids: Vec<_> = edges.iter().map(|edge| edge.2).collect();
        crease_ids.sort_unstable();
        assert_eq!(crease_ids, vec![0, 1, 2, 3]);
    }

    #[test]
    fn explicit_base_face_stays_fixed_root() {
        let cp = CreasePattern {
            faces: vec![
                face(0, (0.0, 0.0), (1.0, 0.0), (5.0, -10.0)),
                face(1, (0.0, 0.0), (0.0, 1.0), (1.0, 0.0)),
            ],
            creases: vec![crease(0, (0.0, 0.0), (1.0, 0.0))],
            cuts: Vec::new(),
            decorations: Vec::new(),
            vertex_count: 4,
            n: 1,
        };
        let mut angles = HashMap::new();
        angles.insert(0, 90.0f32);

        // 指定面片 1 作固定底：它在世界空间始终贴着展开位姿的 z = 0 平面不动。
        let transforms = fk_propagate(&cp, &angles, 0.0, Some(1));
        assert_eq!(transforms[&1], Mat4::identity());
        assert_near(
            apply(transforms[&0], v(0.0, -1.0)),
            Vec3 { x: 0.0, y: 0.0, z: 1.0 },
        );
        assert_near(
            apply(transforms[&0], v(1.0, 0.0)),
            Vec3 { x: 1.0, y: 0.0, z: 0.0 },
        );

        // 非法 id 退回默认基准面，不改变既有行为。
        let fallback = fk_propagate(&cp, &angles, 0.0, Some(999));
        assert_eq!(fallback[&0], Mat4::identity());
    }

    #[test]
    fn thickness_offsets_hinge_and_folded_face() {
        // TC-S-10：谷折 ±180° 平折时，厚度 t 使两层纸中面相距 t（上下表面相切）。
        let cp = CreasePattern {
            faces: vec![
                face(0, (0.0, 0.0), (1.0, 0.0), (5.0, -10.0)),
                face(1, (0.0, 0.0), (0.0, 1.0), (1.0, 0.0)),
            ],
            creases: vec![crease(0, (0.0, 0.0), (1.0, 0.0))],
            cuts: Vec::new(),
            decorations: Vec::new(),
            vertex_count: 4,
            n: 1,
        };

        let mut angles = HashMap::new();
        angles.insert(0, 180.0f32);
        let zero = fk_propagate(&cp, &angles, 0.0, Some(0));
        assert_near(apply(zero[&1], v(0.0, 1.0)), Vec3 { x: 0.0, y: -1.0, z: 0.0 });
        let thick = fk_propagate(&cp, &angles, 1.0, Some(0));
        assert_near(apply(thick[&1], v(0.0, 1.0)), Vec3 { x: 0.0, y: -1.0, z: 1.0 });

        angles.insert(0, -180.0f32);
        let mountain = fk_propagate(&cp, &angles, 1.0, Some(0));
        assert_near(
            apply(mountain[&1], v(0.0, 1.0)),
            Vec3 { x: 0.0, y: -1.0, z: -1.0 },
        );
    }

    #[test]
    fn thickness_offset_uses_fold_direction_not_child_side() {
        // 父子面片调换时，谷折的铰链仍应偏到父面片法向 +t/2（子面片折到 z=+t），
        // 不能因为邻面侧向符号翻转而把偏置翻到 -t/2。
        let cp = CreasePattern {
            faces: vec![
                face(0, (0.0, 0.0), (1.0, 0.0), (5.0, -10.0)),
                face(1, (0.0, 0.0), (0.0, 1.0), (1.0, 0.0)),
            ],
            creases: vec![crease(0, (0.0, 0.0), (1.0, 0.0))],
            cuts: Vec::new(),
            decorations: Vec::new(),
            vertex_count: 4,
            n: 1,
        };
        let mut angles = HashMap::new();
        angles.insert(0, 180.0f32);

        // 以折线上方的面片 1 为根，子面片在折线下方（side_b = -1）。
        let transforms = fk_propagate(&cp, &angles, 1.0, Some(1));
        assert_eq!(transforms[&1], Mat4::identity());
        assert_near(
            apply(transforms[&0], v(0.0, -1.0)),
            Vec3 { x: 0.0, y: 1.0, z: 1.0 },
        );
    }

    #[test]
    fn support_base_face_prefers_ground_support_over_default_seed() {
        // 三面折钩：默认基准面（最长边界边的面片 2）折完会有顶点落到地面以下；
        // 面片 0 / 1 作底时全部顶点在 z ≥ 0，自动固定底应选面片 0。
        let cp = CreasePattern {
            faces: vec![
                face(0, (0.0, 0.0), (4.0, 0.0), (0.0, 1.0)),
                face(1, (0.0, 0.0), (4.0, 0.0), (0.0, -1.0)),
                face(2, (0.0, 0.0), (0.0, -1.0), (-10.0, 0.0)),
            ],
            creases: vec![
                crease(0, (0.0, 0.0), (4.0, 0.0)),
                Crease {
                    id: 1,
                    crease_type: CreaseType::Valley,
                    a: v(0.0, 0.0),
                    b: v(0.0, -1.0),
                    steps: vec![Step {
                        step_no: 1,
                        value: 2.0 / 3.0,
                        angle_deg: 120.0,
                    }],
                },
            ],
            cuts: Vec::new(),
            decorations: Vec::new(),
            vertex_count: 7,
            n: 1,
        };
        let mut angles = HashMap::new();
        angles.insert(0, 90.0f32);
        angles.insert(1, 120.0f32);

        assert_eq!(support_base_face(&cp, &angles), Some(0));
        let transforms = fk_propagate(&cp, &angles, 0.0, Some(0));
        assert_eq!(transforms[&0], Mat4::identity());
        for face in &cp.faces {
            for vertex in &face.vertices {
                assert!(
                    apply(transforms[&face.id], *vertex).z >= -1e-3,
                    "固定底面下所有顶点应在地面以上"
                );
            }
        }
    }
}
