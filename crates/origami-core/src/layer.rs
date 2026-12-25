//! 层叠排序（算法 5，`doc/05-核心算法设计.md`）。
//!
//! 基于 FK 遍历定向的全部折痕邻接边与折角符号，求每个面片从下到上的绘制 / 遮挡顺序
//! （`FaceLayer.orders`，值越大越靠上）。纯 CPU，不读 SVG，不依赖窗口 / GPU。
//!
//! 判定依据与 FK 旋转方向严格一致：FK 中 `signed = angle_rad * side_b`，无论
//! 子面片在折痕哪一侧，谷折（angle > 0）都使子面片向父面片 +z 侧抬起、盖在父
//! 面片之上；山折（angle < 0）则沉到父面片之下。于是每条父子折痕边给出一条
//! 确定的上下偏序，**分层**拓扑排序得到层叠序：无上下约束的共面面片共享同一序，
//! 避免把完整平面拆成多个深度层。
//!
//! 共面且相互覆盖的三角面可能来自不同折叠路径，FK 树的折痕约束不能决定它们的
//! 局部顺序；利用此前尚未重合时交叠区域的相对高度恢复层序。

use std::collections::{HashMap, HashSet};

use crate::fk::CreaseEdgeConstraint;
use crate::types::{CreasePattern, FaceLayer, Mat4, Vec3};

/// 折角接近 0 时视为未折，不产生层叠约束（度）。
const ANGLE_EPS: f32 = 1e-3;
const COPLANAR_DISTANCE_EPS: f32 = 1e-2;
const OVERLAP_AREA_EPS: f32 = 1e-2;
const HISTORY_SEPARATION_EPS: f32 = 1e-2;

/// 由 FK 遍历定向的折痕邻接边与折角求层叠顺序（算法 5）。
///
/// `edges` 为 [`crate::fk::fk_propagate_with_edges`] 返回的全部折痕邻接边，`crease_angles`
/// 为带符号折角（度，正谷负山）。`history_transforms` 为此前状态的面片变换，最近状态
/// 在前，用于当前共面且相互覆盖的三角面。返回 `FaceLayer{ orders, conflicts }`：
/// `orders[face]` 越大越靠上；`conflicts` 为拓扑排序检出的环上的面片对（仅提示，
/// 不阻断渲染）。非树折痕约束可能构成环，保留环检测并将被环阻塞的面片放在末层。
pub(crate) fn solve_layers(
    cp: &CreasePattern,
    crease_angles: &HashMap<i32, f32>,
    edges: &[CreaseEdgeConstraint],
    transforms: &HashMap<i32, Mat4>,
    history_transforms: &[HashMap<i32, Mat4>],
) -> FaceLayer {
    let mut ids: Vec<i32> = cp.faces.iter().map(|f| f.id).collect();
    ids.sort_unstable();
    let n = ids.len();
    if n == 0 {
        return FaceLayer {
            orders: HashMap::new(),
            conflicts: Vec::new(),
        };
    }

    // id → 紧凑下标，便于用定长数组做拓扑排序。
    let index: HashMap<i32, usize> = ids.iter().enumerate().map(|(i, &id)| (id, i)).collect();
    let mut indegree = vec![0usize; n];
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    let overlap_constraints = historical_overlap_constraints(cp, transforms, history_transforms);
    let overlap_pairs: HashSet<(i32, i32)> = overlap_constraints
        .iter()
        .map(|&(lower, upper)| ordered_pair(lower, upper))
        .collect();
    let mut graph_edges = HashSet::new();

    // 有向边 u → v 表示「u 在下、v 在上」（v 应盖住 u）。
    for &(parent, child, crease_id) in edges {
        // 对当前有面积重叠的面，历史姿态比局部折角符号更能确定该区域的层序。
        if overlap_pairs.contains(&ordered_pair(parent, child)) {
            continue;
        }
        let angle = crease_angles.get(&crease_id).copied().unwrap_or(0.0);
        if angle.abs() <= ANGLE_EPS {
            continue;
        }
        let collapsed_overlap = (angle.abs() - 180.0).abs() <= ANGLE_EPS
            && folded_triangles_coincide(cp, transforms, parent, child);
        let (low, high) = if collapsed_overlap {
            // 完全折合的零厚度重合面没有真实深度可供 depth buffer 判定；
            // 保留 FK 父面片在上，避免折入的子三角覆盖其宿主面。
            (child, parent)
        } else if angle > 0.0 {
            (parent, child) // 谷折：子面片盖在父面片之上
        } else {
            (child, parent) // 山折：父面片盖在子面片之上
        };
        if let (Some(&u), Some(&v)) = (index.get(&low), index.get(&high)) {
            graph_edges.insert((u, v));
        }
    }
    for (lower, upper) in overlap_constraints {
        if let (Some(&u), Some(&v)) = (index.get(&lower), index.get(&upper)) {
            graph_edges.insert((u, v));
        }
    }
    let mut graph_edges: Vec<_> = graph_edges.into_iter().collect();
    graph_edges.sort_unstable();
    for (u, v) in graph_edges {
        adj[u].push(v);
        indegree[v] += 1;
    }

    // 分层 Kahn 拓扑排序（波次）：同一波次中所有入度为 0 的面片彼此无上下约束，
    // 共享同一个 rank。这样平展 / 无约束的共面面片不会被强行拆成 0..N-1 个深度层，
    // 避免把一张完整平面撕出深度台阶；同时每条「u 在下、v 在上」的边仍满足
    // rank[u] < rank[v]。按紧凑下标升序遍历，保证确定性与 seek 可逆。
    let mut ranks = vec![0i32; n];
    let mut current: Vec<usize> = (0..n).filter(|&i| indegree[i] == 0).collect();
    let mut placed = 0usize;
    let mut rank = 0i32;
    while !current.is_empty() {
        let mut next: Vec<usize> = Vec::new();
        for &u in &current {
            ranks[u] = rank;
            placed += 1;
            for &v in &adj[u] {
                indegree[v] -= 1;
                if indegree[v] == 0 {
                    next.push(v);
                }
            }
        }
        current = next;
        rank += 1;
    }

    // 有环（非树约束互相矛盾 = 潜在自穿透）：记录被环阻塞的边，剩余节点统一放末层。
    let mut conflicts = Vec::new();
    if placed < n {
        for u in 0..n {
            for &v in &adj[u] {
                if indegree[v] > 0 {
                    conflicts.push((ids[u], ids[v]));
                }
            }
        }
        for i in 0..n {
            if indegree[i] > 0 {
                ranks[i] = rank;
            }
        }
    }

    let orders: HashMap<i32, i32> = ids
        .iter()
        .enumerate()
        .map(|(i, &id)| (id, ranks[i]))
        .collect();
    FaceLayer { orders, conflicts }
}

/// Whether the current pose contains coplanar triangles with overlapping area.
pub(crate) fn has_coplanar_overlaps(cp: &CreasePattern, transforms: &HashMap<i32, Mat4>) -> bool {
    let triangles: Vec<_> = cp
        .faces
        .iter()
        .filter_map(|face| {
            transforms
                .get(&face.id)
                .map(|&matrix| face.vertices.map(|point| transform_point(matrix, point)))
        })
        .collect();
    for (i, first) in triangles.iter().enumerate() {
        for second in triangles.iter().skip(i + 1) {
            if coplanar_overlap_center(*first, *second).is_some() {
                return true;
            }
        }
    }
    false
}

/// Add local ordering constraints for every coplanar overlap separated in a prior pose.
fn historical_overlap_constraints(
    cp: &CreasePattern,
    transforms: &HashMap<i32, Mat4>,
    history_transforms: &[HashMap<i32, Mat4>],
) -> Vec<(i32, i32)> {
    let mut constraints = Vec::new();
    for (i, first) in cp.faces.iter().enumerate() {
        let Some(first_transform) = transforms.get(&first.id).copied() else {
            continue;
        };
        let first_points = first
            .vertices
            .map(|point| transform_point(first_transform, point));
        for second in cp.faces.iter().skip(i + 1) {
            let Some(second_transform) = transforms.get(&second.id).copied() else {
                continue;
            };
            let second_points = second
                .vertices
                .map(|point| transform_point(second_transform, point));
            let Some((overlap_center, dropped_axis, normal)) =
                coplanar_overlap_center(first_points, second_points)
            else {
                continue;
            };
            let Some(first_weights) = barycentric_2d(
                overlap_center,
                first_points.map(|point| project_point(point, dropped_axis)),
            ) else {
                continue;
            };
            let Some(second_weights) = barycentric_2d(
                overlap_center,
                second_points.map(|point| project_point(point, dropped_axis)),
            ) else {
                continue;
            };

            for history in history_transforms {
                let (Some(first_history), Some(second_history)) = (
                    history.get(&first.id).copied(),
                    history.get(&second.id).copied(),
                ) else {
                    continue;
                };
                let first_material_point =
                    transform_point(first_history, interpolate(first.vertices, first_weights));
                let second_material_point =
                    transform_point(second_history, interpolate(second.vertices, second_weights));
                let separation = dot(sub(first_material_point, second_material_point), normal);
                if separation.abs() > HISTORY_SEPARATION_EPS {
                    constraints.push(if separation > 0.0 {
                        (second.id, first.id)
                    } else {
                        (first.id, second.id)
                    });
                    break;
                }
            }
        }
    }
    constraints
}

fn canonical_triangle_normal(points: [Vec3; 3]) -> Option<Vec3> {
    let a = points[1];
    let b = points[2];
    let origin = points[0];
    let u = Vec3 {
        x: a.x - origin.x,
        y: a.y - origin.y,
        z: a.z - origin.z,
    };
    let v = Vec3 {
        x: b.x - origin.x,
        y: b.y - origin.y,
        z: b.z - origin.z,
    };
    let mut normal = Vec3 {
        x: u.y * v.z - u.z * v.y,
        y: u.z * v.x - u.x * v.z,
        z: u.x * v.y - u.y * v.x,
    };
    let length = (normal.x * normal.x + normal.y * normal.y + normal.z * normal.z).sqrt();
    if !length.is_finite() || length <= 1e-8 {
        return None;
    }
    normal.x /= length;
    normal.y /= length;
    normal.z /= length;
    let mut dominant = normal.x;
    if normal.y.abs() > dominant.abs() {
        dominant = normal.y;
    }
    if normal.z.abs() > dominant.abs() {
        dominant = normal.z;
    }
    if dominant < 0.0 {
        normal.x = -normal.x;
        normal.y = -normal.y;
        normal.z = -normal.z;
    }
    Some(normal)
}

fn coplanar_overlap_center(first: [Vec3; 3], second: [Vec3; 3]) -> Option<([f32; 2], usize, Vec3)> {
    let normal = canonical_triangle_normal(first)?;
    let second_normal = canonical_triangle_normal(second)?;
    let alignment = dot(normal, second_normal).abs();
    if 1.0 - alignment > 1e-6
        || second
            .iter()
            .any(|&point| dot(sub(point, first[0]), normal).abs() > COPLANAR_DISTANCE_EPS)
    {
        return None;
    }

    let dropped_axis = if normal.x.abs() >= normal.y.abs() && normal.x.abs() >= normal.z.abs() {
        0
    } else if normal.y.abs() >= normal.z.abs() {
        1
    } else {
        2
    };
    let first_2d = first.map(|point| project_point(point, dropped_axis));
    let second_2d = second.map(|point| project_point(point, dropped_axis));
    let intersection = intersect_triangles_2d(first_2d, second_2d);
    (polygon_area(&intersection).abs() > OVERLAP_AREA_EPS)
        .then(|| (polygon_centroid(&intersection), dropped_axis, normal))
}

fn intersect_triangles_2d(subject: [[f32; 2]; 3], clip: [[f32; 2]; 3]) -> Vec<[f32; 2]> {
    let orientation = polygon_area(&clip).signum();
    let mut polygon = subject.to_vec();
    for i in 0..3 {
        let edge_start = clip[i];
        let edge_end = clip[(i + 1) % 3];
        let input = std::mem::take(&mut polygon);
        if input.is_empty() {
            break;
        }
        let mut previous = *input.last().unwrap();
        let mut previous_distance =
            oriented_edge_distance(edge_start, edge_end, previous, orientation);
        for current in input {
            let current_distance =
                oriented_edge_distance(edge_start, edge_end, current, orientation);
            if current_distance >= -COPLANAR_DISTANCE_EPS {
                if previous_distance < -COPLANAR_DISTANCE_EPS {
                    polygon.push(line_intersection(
                        previous,
                        current,
                        previous_distance,
                        current_distance,
                    ));
                }
                polygon.push(current);
            } else if previous_distance >= -COPLANAR_DISTANCE_EPS {
                polygon.push(line_intersection(
                    previous,
                    current,
                    previous_distance,
                    current_distance,
                ));
            }
            previous = current;
            previous_distance = current_distance;
        }
    }
    polygon
}

fn oriented_edge_distance(
    start: [f32; 2],
    end: [f32; 2],
    point: [f32; 2],
    orientation: f32,
) -> f32 {
    orientation
        * ((end[0] - start[0]) * (point[1] - start[1])
            - (end[1] - start[1]) * (point[0] - start[0]))
}

fn line_intersection(
    start: [f32; 2],
    end: [f32; 2],
    start_distance: f32,
    end_distance: f32,
) -> [f32; 2] {
    let t = (start_distance / (start_distance - end_distance)).clamp(0.0, 1.0);
    [
        start[0] + (end[0] - start[0]) * t,
        start[1] + (end[1] - start[1]) * t,
    ]
}

fn polygon_area(polygon: &[[f32; 2]]) -> f32 {
    if polygon.len() < 3 {
        return 0.0;
    }
    (0..polygon.len())
        .map(|i| {
            let a = polygon[i];
            let b = polygon[(i + 1) % polygon.len()];
            a[0] * b[1] - b[0] * a[1]
        })
        .sum::<f32>()
        * 0.5
}

fn polygon_centroid(polygon: &[[f32; 2]]) -> [f32; 2] {
    let area6 = polygon_area(polygon) * 6.0;
    if area6.abs() <= f32::EPSILON {
        let sum = polygon.iter().fold([0.0, 0.0], |sum, point| {
            [sum[0] + point[0], sum[1] + point[1]]
        });
        return [sum[0] / polygon.len() as f32, sum[1] / polygon.len() as f32];
    }
    let mut center = [0.0, 0.0];
    for i in 0..polygon.len() {
        let a = polygon[i];
        let b = polygon[(i + 1) % polygon.len()];
        let cross = a[0] * b[1] - b[0] * a[1];
        center[0] += (a[0] + b[0]) * cross;
        center[1] += (a[1] + b[1]) * cross;
    }
    [center[0] / area6, center[1] / area6]
}

fn project_point(point: Vec3, dropped_axis: usize) -> [f32; 2] {
    match dropped_axis {
        0 => [point.y, point.z],
        1 => [point.x, point.z],
        _ => [point.x, point.y],
    }
}

fn barycentric_2d(point: [f32; 2], triangle: [[f32; 2]; 3]) -> Option<[f32; 3]> {
    let a = triangle[0];
    let b = triangle[1];
    let c = triangle[2];
    let denominator = (b[1] - c[1]) * (a[0] - c[0]) + (c[0] - b[0]) * (a[1] - c[1]);
    if denominator.abs() <= f32::EPSILON {
        return None;
    }
    let first =
        ((b[1] - c[1]) * (point[0] - c[0]) + (c[0] - b[0]) * (point[1] - c[1])) / denominator;
    let second =
        ((c[1] - a[1]) * (point[0] - c[0]) + (a[0] - c[0]) * (point[1] - c[1])) / denominator;
    Some([first, second, 1.0 - first - second])
}

fn interpolate(points: [Vec3; 3], weights: [f32; 3]) -> Vec3 {
    Vec3 {
        x: points[0].x * weights[0] + points[1].x * weights[1] + points[2].x * weights[2],
        y: points[0].y * weights[0] + points[1].y * weights[1] + points[2].y * weights[2],
        z: points[0].z * weights[0] + points[1].z * weights[1] + points[2].z * weights[2],
    }
}

fn dot(a: Vec3, b: Vec3) -> f32 {
    a.x * b.x + a.y * b.y + a.z * b.z
}

fn sub(a: Vec3, b: Vec3) -> Vec3 {
    Vec3 {
        x: a.x - b.x,
        y: a.y - b.y,
        z: a.z - b.z,
    }
}

fn ordered_pair(a: i32, b: i32) -> (i32, i32) {
    if a < b {
        (a, b)
    } else {
        (b, a)
    }
}

/// Whether two folded triangles occupy the same 3D triangle (up to vertex order).
fn folded_triangles_coincide(
    cp: &CreasePattern,
    transforms: &HashMap<i32, Mat4>,
    first: i32,
    second: i32,
) -> bool {
    let (Some(a), Some(b)) = (
        cp.faces.iter().find(|face| face.id == first),
        cp.faces.iter().find(|face| face.id == second),
    ) else {
        return false;
    };
    let (Some(&a_transform), Some(&b_transform)) =
        (transforms.get(&first), transforms.get(&second))
    else {
        return false;
    };
    let a_points = a.vertices.map(|point| transform_point(a_transform, point));
    let b_points = b.vertices.map(|point| transform_point(b_transform, point));
    triangles_coincide(a_points, b_points)
}

fn triangles_coincide(a_points: [Vec3; 3], b_points: [Vec3; 3]) -> bool {
    let mut matched = [false; 3];
    for point in a_points {
        let Some(index) = b_points.iter().enumerate().find_map(|(index, other)| {
            (!matched[index] && points_near(point, *other)).then_some(index)
        }) else {
            return false;
        };
        matched[index] = true;
    }
    true
}

fn points_near(a: Vec3, b: Vec3) -> bool {
    (a.x - b.x).abs() <= ANGLE_EPS
        && (a.y - b.y).abs() <= ANGLE_EPS
        && (a.z - b.z).abs() <= ANGLE_EPS
}

fn transform_point(m: Mat4, p: Vec3) -> Vec3 {
    Vec3 {
        x: m.m[0][0] * p.x + m.m[0][1] * p.y + m.m[0][2] * p.z + m.m[0][3],
        y: m.m[1][0] * p.x + m.m[1][1] * p.y + m.m[1][2] * p.z + m.m[1][3],
        z: m.m[2][0] * p.x + m.m[2][1] * p.y + m.m[2][2] * p.z + m.m[2][3],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{Crease, CreaseType, SolveParams, Vec3};
    use std::collections::HashMap;

    fn face(id: i32, a: (f32, f32), b: (f32, f32), c: (f32, f32)) -> crate::types::Face {
        crate::types::Face {
            id,
            vertices: [
                Vec3 {
                    x: a.0,
                    y: a.1,
                    z: 0.0,
                },
                Vec3 {
                    x: b.0,
                    y: b.1,
                    z: 0.0,
                },
                Vec3 {
                    x: c.0,
                    y: c.1,
                    z: 0.0,
                },
            ],
            crease_ids: Vec::new(),
            decor_ids: Vec::new(),
        }
    }

    fn identity_transforms(cp: &CreasePattern) -> HashMap<i32, Mat4> {
        cp.faces
            .iter()
            .map(|face| (face.id, Mat4::identity()))
            .collect()
    }

    /// 一张纸沿 y=0 谷折对折：下半 (face 0) 为根，上半 (face 1) 翻到上面。
    fn folded_pair(value: f32) -> (CreasePattern, HashMap<i32, f32>, Vec<CreaseEdgeConstraint>) {
        let cp = CreasePattern {
            faces: vec![
                face(0, (0.0, 0.0), (1.0, 0.0), (0.0, -1.0)),
                face(1, (0.0, 0.0), (1.0, 0.0), (0.0, 1.0)),
            ],
            creases: vec![Crease {
                id: 0,
                crease_type: CreaseType::Valley,
                a: Vec3 {
                    x: 0.0,
                    y: 0.0,
                    z: 0.0,
                },
                b: Vec3 {
                    x: 1.0,
                    y: 0.0,
                    z: 0.0,
                },
                steps: vec![crate::types::Step {
                    step_no: 1,
                    value,
                    angle_deg: value.abs() * 180.0,
                }],
            }],
            cuts: Vec::new(),
            decorations: Vec::new(),
            vertex_count: 4,
            n: 1,
        };
        let angles: HashMap<i32, f32> = [(0, value * 180.0)].into_iter().collect();
        let edges = vec![(0, 1, 0)];
        (cp, angles, edges)
    }

    #[test]
    fn valley_fold_puts_child_above_parent() {
        let (cp, angles, edges) = folded_pair(0.5); // 谷折 +90°
        let layer = solve_layers(&cp, &angles, &edges, &identity_transforms(&cp), &[]);
        assert!(
            layer.orders[&1] > layer.orders[&0],
            "谷折子面片应在父面片之上"
        );
        assert!(layer.conflicts.is_empty());
    }

    #[test]
    fn mountain_fold_puts_parent_above_child() {
        let (cp, angles, edges) = folded_pair(-0.5); // 山折 -90°
        let layer = solve_layers(&cp, &angles, &edges, &identity_transforms(&cp), &[]);
        assert!(
            layer.orders[&0] > layer.orders[&1],
            "山折父面片应在子面片之上"
        );
        assert!(layer.conflicts.is_empty());
    }

    #[test]
    fn flat_has_no_order_constraint() {
        let (cp, angles, edges) = folded_pair(0.0);
        let layer = solve_layers(&cp, &angles, &edges, &identity_transforms(&cp), &[]);
        assert_eq!(layer.orders.len(), 2);
        assert_eq!(
            layer.orders[&0], layer.orders[&1],
            "平展共面面片应共享同一层叠序"
        );
        assert!(layer.conflicts.is_empty());
    }

    #[test]
    fn flat_multi_face_all_share_one_order() {
        // 完整展开的平展平面：N 个共面面片无任何上下约束，层叠序必须完全相同，
        // 否则会被深度偏移撕出台阶，表现为完整平面的镂空 / 穿透。
        let faces = (0..8)
            .map(|id| face(id, (0.0, 0.0), (1.0, 0.0), (0.0, 1.0)))
            .collect();
        let cp = CreasePattern {
            faces,
            creases: Vec::new(),
            cuts: Vec::new(),
            decorations: Vec::new(),
            vertex_count: 0,
            n: 0,
        };
        let layer = solve_layers(&cp, &HashMap::new(), &[], &identity_transforms(&cp), &[]);
        assert_eq!(layer.orders.len(), 8);
        assert!(layer.orders.values().all(|&o| o == 0));
        assert!(layer.conflicts.is_empty());
    }

    #[test]
    fn layered_order_groups_unconstrained_siblings() {
        // 父面 0 经两条谷折边分别折起子面 1、2：1 与 2 无相互约束，应共享同一层叠序，
        // 且都高于父面；最大序为 1 而非 3（分层而非全序）。
        let cp = CreasePattern {
            faces: (0..3)
                .map(|id| face(id, (0.0, 0.0), (1.0, 0.0), (0.0, 1.0)))
                .collect(),
            creases: Vec::new(),
            cuts: Vec::new(),
            decorations: Vec::new(),
            vertex_count: 0,
            n: 0,
        };
        let angles: HashMap<i32, f32> = [(0, 90.0), (1, 90.0)].into_iter().collect();
        let edges = vec![(0, 1, 0), (0, 2, 1)];
        let layer = solve_layers(&cp, &angles, &edges, &identity_transforms(&cp), &[]);
        assert_eq!(layer.orders[&1], layer.orders[&2]);
        assert!(layer.orders[&1] > layer.orders[&0]);
        assert_eq!(layer.orders[&1], 1);
        assert!(layer.conflicts.is_empty());
    }

    #[test]
    fn non_tree_crease_constraint_refines_layer_order() {
        // 四个扇形面片围绕中心形成闭环。FK 树约束为 0 < 1 与 0 < 3 < 2；
        // 非树山折边 (1, 2) 进一步要求 2 < 1，整体顺序细化为 0 < 3 < 2 < 1。
        let crease = |id, a: (f32, f32), b: (f32, f32), value: f32| Crease {
            id,
            crease_type: if value > 0.0 {
                CreaseType::Valley
            } else {
                CreaseType::Mountain
            },
            a: Vec3 {
                x: a.0,
                y: a.1,
                z: 0.0,
            },
            b: Vec3 {
                x: b.0,
                y: b.1,
                z: 0.0,
            },
            steps: vec![crate::types::Step {
                step_no: 1,
                value,
                angle_deg: value.abs() * 180.0,
            }],
        };
        let cp = CreasePattern {
            faces: vec![
                face(0, (0.0, 0.0), (1.0, 0.0), (0.0, 1.0)),
                face(1, (0.0, 0.0), (0.0, 1.0), (-1.0, 0.0)),
                face(2, (0.0, 0.0), (-1.0, 0.0), (0.0, -1.0)),
                face(3, (0.0, 0.0), (0.0, -1.0), (1.0, 0.0)),
            ],
            creases: vec![
                crease(0, (0.0, 0.0), (0.0, 1.0), 0.5),
                crease(1, (0.0, 0.0), (-1.0, 0.0), -0.5),
                crease(2, (0.0, 0.0), (0.0, -1.0), 0.5),
                crease(3, (0.0, 0.0), (1.0, 0.0), 0.5),
            ],
            cuts: Vec::new(),
            decorations: Vec::new(),
            vertex_count: 5,
            n: 1,
        };
        let angles: HashMap<i32, f32> = [(0, 90.0), (1, -90.0), (2, 90.0), (3, 90.0)]
            .into_iter()
            .collect();
        let (transforms, edges) = crate::fk::fk_propagate_with_edges(&cp, &angles, 0.0, Some(0));
        let layer = solve_layers(&cp, &angles, &edges, &transforms, &[]);
        assert!(layer.orders[&0] < layer.orders[&3]);
        assert!(layer.orders[&3] < layer.orders[&2]);
        assert!(layer.orders[&2] < layer.orders[&1]);
        assert!(layer.conflicts.is_empty());
    }

    #[test]
    fn historical_order_handles_ten_coincident_faces() {
        let cp = CreasePattern {
            faces: (0..10)
                .map(|id| face(id, (0.0, 0.0), (1.0, 0.0), (0.0, 1.0)))
                .collect(),
            creases: Vec::new(),
            cuts: Vec::new(),
            decorations: Vec::new(),
            vertex_count: 3,
            n: 1,
        };
        let transforms = identity_transforms(&cp);
        let history: HashMap<i32, Mat4> = (0..10)
            .map(|id| {
                let mut transform = Mat4::identity();
                transform.m[2][3] = (9 - id) as f32;
                (id, transform)
            })
            .collect();
        let layer = solve_layers(&cp, &HashMap::new(), &[], &transforms, &[history]);

        for id in 0..9 {
            assert!(layer.orders[&id] > layer.orders[&(id + 1)]);
        }
    }

    #[test]
    fn historical_order_handles_partial_coplanar_overlap() {
        let cp = CreasePattern {
            faces: vec![
                face(0, (0.0, 0.0), (2.0, 0.0), (0.0, 2.0)),
                face(1, (0.0, 0.0), (2.0, 0.0), (2.0, 2.0)),
            ],
            creases: Vec::new(),
            cuts: Vec::new(),
            decorations: Vec::new(),
            vertex_count: 4,
            n: 1,
        };
        let transforms = identity_transforms(&cp);
        let mut first_above_second = Mat4::identity();
        first_above_second.m[2][3] = 1.0;
        let history = [(0, first_above_second), (1, Mat4::identity())]
            .into_iter()
            .collect();
        let angles = [(0, 90.0)].into_iter().collect();
        let layer = solve_layers(&cp, &angles, &[(0, 1, 0)], &transforms, &[history]);

        assert!(has_coplanar_overlaps(&cp, &transforms));
        assert!(layer.orders[&0] > layer.orders[&1]);
        assert!(layer.conflicts.is_empty());
    }

    #[test]
    fn state_at_orders_are_reversible() {
        let (cp, _, _) = folded_pair(0.5);
        let a = crate::state_at(
            &cp,
            SolveParams {
                p: 0.7,
                thickness: 0.0,
                base_face: None,
            },
        );
        let b = crate::state_at(
            &cp,
            SolveParams {
                p: 0.7,
                thickness: 0.0,
                base_face: None,
            },
        );
        assert_eq!(a.face_orders, b.face_orders);
    }
}
