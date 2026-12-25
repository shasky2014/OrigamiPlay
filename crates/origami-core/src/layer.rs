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

use std::collections::HashMap;

use crate::fk::CreaseEdgeConstraint;
use crate::types::{CreasePattern, FaceLayer, Mat4, Vec3};

/// 折角接近 0 时视为未折，不产生层叠约束（度）。
const ANGLE_EPS: f32 = 1e-3;

/// 由 FK 遍历定向的折痕邻接边与折角求层叠顺序（算法 5）。
///
/// `edges` 为 [`crate::fk::fk_propagate_with_edges`] 返回的全部折痕邻接边，`crease_angles`
/// 为带符号折角（度，正谷负山）。返回 `FaceLayer{ orders, conflicts }`：
/// `orders[face]` 越大越靠上；`conflicts` 为拓扑排序检出的环上的面片对（仅提示，
/// 不阻断渲染）。非树折痕约束可能构成环，保留环检测并将被环阻塞的面片放在末层。
pub(crate) fn solve_layers(
    cp: &CreasePattern,
    crease_angles: &HashMap<i32, f32>,
    edges: &[CreaseEdgeConstraint],
    transforms: &HashMap<i32, Mat4>,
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

    // 有向边 u → v 表示「u 在下、v 在上」（v 应盖住 u）。
    for &(parent, child, crease_id) in edges {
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
            adj[u].push(v);
            indegree[v] += 1;
        }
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
                Vec3 { x: a.0, y: a.1, z: 0.0 },
                Vec3 { x: b.0, y: b.1, z: 0.0 },
                Vec3 { x: c.0, y: c.1, z: 0.0 },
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
                a: Vec3 { x: 0.0, y: 0.0, z: 0.0 },
                b: Vec3 { x: 1.0, y: 0.0, z: 0.0 },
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
        let layer = solve_layers(&cp, &angles, &edges, &identity_transforms(&cp));
        assert!(layer.orders[&1] > layer.orders[&0], "谷折子面片应在父面片之上");
        assert!(layer.conflicts.is_empty());
    }

    #[test]
    fn mountain_fold_puts_parent_above_child() {
        let (cp, angles, edges) = folded_pair(-0.5); // 山折 -90°
        let layer = solve_layers(&cp, &angles, &edges, &identity_transforms(&cp));
        assert!(layer.orders[&0] > layer.orders[&1], "山折父面片应在子面片之上");
        assert!(layer.conflicts.is_empty());
    }

    #[test]
    fn flat_has_no_order_constraint() {
        let (cp, angles, edges) = folded_pair(0.0);
        let layer = solve_layers(&cp, &angles, &edges, &identity_transforms(&cp));
        assert_eq!(layer.orders.len(), 2);
        assert_eq!(layer.orders[&0], layer.orders[&1], "平展共面面片应共享同一层叠序");
        assert!(layer.conflicts.is_empty());
    }

    #[test]
    fn flat_multi_face_all_share_one_order() {
        // 完整展开的平展平面：N 个共面面片无任何上下约束，层叠序必须完全相同，
        // 否则会被深度偏移撕出台阶，表现为完整平面的镂空 / 穿透。
        let faces = (0..8).map(|id| face(id, (0.0, 0.0), (1.0, 0.0), (0.0, 1.0))).collect();
        let cp = CreasePattern {
            faces,
            creases: Vec::new(),
            cuts: Vec::new(),
            decorations: Vec::new(),
            vertex_count: 0,
            n: 0,
        };
        let layer = solve_layers(&cp, &HashMap::new(), &[], &identity_transforms(&cp));
        assert_eq!(layer.orders.len(), 8);
        assert!(layer.orders.values().all(|&o| o == 0));
        assert!(layer.conflicts.is_empty());
    }

    #[test]
    fn layered_order_groups_unconstrained_siblings() {
        // 父面 0 经两条谷折边分别折起子面 1、2：1 与 2 无相互约束，应共享同一层叠序，
        // 且都高于父面；最大序为 1 而非 3（分层而非全序）。
        let cp = CreasePattern {
            faces: (0..3).map(|id| face(id, (0.0, 0.0), (1.0, 0.0), (0.0, 1.0))).collect(),
            creases: Vec::new(),
            cuts: Vec::new(),
            decorations: Vec::new(),
            vertex_count: 0,
            n: 0,
        };
        let angles: HashMap<i32, f32> = [(0, 90.0), (1, 90.0)].into_iter().collect();
        let edges = vec![(0, 1, 0), (0, 2, 1)];
        let layer = solve_layers(&cp, &angles, &edges, &identity_transforms(&cp));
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
            a: Vec3 { x: a.0, y: a.1, z: 0.0 },
            b: Vec3 { x: b.0, y: b.1, z: 0.0 },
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
        let (transforms, edges) =
            crate::fk::fk_propagate_with_edges(&cp, &angles, 0.0, Some(0));
        let layer = solve_layers(&cp, &angles, &edges, &transforms);
        assert!(layer.orders[&0] < layer.orders[&3]);
        assert!(layer.orders[&3] < layer.orders[&2]);
        assert!(layer.orders[&2] < layer.orders[&1]);
        assert!(layer.conflicts.is_empty());
    }

    #[test]
    fn state_at_orders_are_reversible() {
        let (cp, _, _) = folded_pair(0.5);
        let a = crate::state_at(&cp, SolveParams { p: 0.7, thickness: 0.0, base_face: None });
        let b = crate::state_at(&cp, SolveParams { p: 0.7, thickness: 0.0, base_face: None });
        assert_eq!(a.face_orders, b.face_orders);
    }
}
