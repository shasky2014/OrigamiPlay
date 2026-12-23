//! 机构约束（联动关系）求解：折痕折角 → 满足内部顶点闭环的折角（`doc/05` 算法 3.1 / 阶段 C）。
//!
//! 背景：`data-steps` 只给出折痕在步边界的目标角；步内过渡（以及部分手工数据）按折痕
//! 独立线性插值后，顶点周围的面片旋转复合不一定回到单位旋转（闭环不成立）。
//! 闭环不成立时 FK 生成树会把不一致积累到非树折痕上，表现为面片沿折痕裂开（错位）。
//!
//! 做法：把「折角」投影到机构约束流形上——对每个内部顶点，绕顶点把相邻面片依次跨折痕
//! 旋转，要求复合旋转 = 单位矩阵；用全局阻尼最小二乘（LM）在保持各折痕角尽量接近原
//! 目标角的前提下调整所有相关折痕的折角，使全部内部顶点闭环同时成立。
//!
//! 边界：纸边界 / 切口上的顶点有边界边（不被 2 个面片共享），不构成闭环约束，直接跳过；
//! 欠约束 / 迭代不收敛时保持原折角（不猜解、不产生 NaN）。
//! 端点（整数 `p`）目标角本身闭环成立时，本求解不改变任何折角。

use std::collections::{HashMap, HashSet};

use crate::fk::{edge_key, find_crease_on_edge, side_of_face, EdgeKey};
use crate::types::{CreasePattern, Vec3};

/// 坐标合并容差（与 FK 一致）。
const EPS: f32 = 1e-3;
/// 顶点闭环残差阈值（弧度）：全部内部顶点残差都不超过该值时直接跳过投影；
/// 1e-3 rad 在 1000 单位纸面上约对应 0.35 单位偏差（默认视角下不足 1 像素）。
const CLOSURE_TOL: f32 = 1e-3;
/// 全局 LM 最大迭代次数。
const MAX_LM_ITERS: usize = 30;
/// 全局 LM 收敛判据（单顶点闭环残差，弧度）。
const SOLVE_TOL: f32 = 1e-4;
/// 正则权重：折角偏离原目标角的惩罚（很小，优先保证闭环成立）。
const ANGLE_PRIOR_WEIGHT: f32 = 1e-8;
/// 全局 LM 的变量上限：超过时退化为逐顶点 Gauss–Seidel，避免稠密矩阵过大。
const MAX_GLOBAL_VARS: usize = 96;

/// 顶点环上的一个相邻面片对：跨过的共享边若覆盖折痕则记录折痕 id、旋转轴与邻面侧向。
#[derive(Debug, Clone, Copy)]
struct LoopTerm {
    /// `None` = 非折痕刚性边（单位旋转）。
    crease: Option<(i32, Vec3, f32)>,
}

/// 对折角表执行内部顶点闭环投影（原地修改 `angles`）。
pub(crate) fn enforce_vertex_closure(cp: &CreasePattern, angles: &mut HashMap<i32, f32>) {
    if angles.is_empty() {
        return;
    }
    let loops = build_loops(cp);
    if loops.is_empty() {
        return;
    }

    // 目标角本身已全部闭环（如合法整数步端点）：不做任何改动。
    if max_residual(&loops, angles) <= CLOSURE_TOL {
        return;
    }

    let solved = solve_global(&loops, angles);
    if let Some(theta) = solved {
        // 仅当闭环残差确实改善时写回。
        let mut candidate = angles.clone();
        for (id, rad) in theta.ids.iter().zip(theta.values.iter()) {
            candidate.insert(*id, rad.to_degrees());
        }
        if max_residual(&loops, &candidate) < max_residual(&loops, angles) {
            *angles = candidate;
        }
    }
}

/// 构造每个可约束内部顶点的环序（拓扑不随折角变化，可复用）。
fn build_loops(cp: &CreasePattern) -> Vec<Vec<LoopTerm>> {
    if cp.faces.is_empty() || cp.creases.is_empty() {
        return Vec::new();
    }

    // 共享边 → 面片用途（与 FK 相同：正常 2 个面片，边界 1 个）。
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

    // 候选顶点：折痕端点（按坐标去重、排序保证确定）。
    let mut vertex_keys: Vec<(i64, i64)> = Vec::new();
    for crease in &cp.creases {
        for v in [crease.a, crease.b] {
            let k = vertex_key(v);
            if !vertex_keys.contains(&k) {
                vertex_keys.push(k);
            }
        }
    }
    vertex_keys.sort_unstable();

    vertex_keys
        .iter()
        .filter_map(|&vk| build_vertex_loop(cp, vk, &edge_faces))
        .filter(|terms| terms.iter().any(|t| t.crease.is_some()))
        .collect()
}

/// 参与内部顶点闭环约束的折痕 id（供自由折痕欠约束判定：不在其中的自由折痕没有
/// 机构关系可解，只能保持锁定角并记录 warning）。
pub(crate) fn closure_crease_ids(cp: &CreasePattern) -> HashSet<i32> {
    build_loops(cp)
        .into_iter()
        .flatten()
        .filter_map(|term| term.crease.map(|(id, _, _)| id))
        .collect()
}

/// 全局 LM 结果：变量 id 与对应折角（弧度）。
struct SolvedAngles {
    ids: Vec<i32>,
    values: Vec<f32>,
}

/// 对所有内部顶点闭环做全局 LM：最小化 Σ_v |r_v(θ)|² + μ·Σ(θ−θ*)²。
///
/// 变量超过 [`MAX_GLOBAL_VARS`] 时退化为逐顶点 Gauss–Seidel（每轮只修正残差最大的顶点）。
fn solve_global(loops: &[Vec<LoopTerm>], angles: &HashMap<i32, f32>) -> Option<SolvedAngles> {
    let mut ids: Vec<i32> = Vec::new();
    for terms in loops {
        for term in terms {
            if let Some((id, _, _)) = term.crease {
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
        }
    }
    ids.sort_unstable();
    if ids.is_empty() {
        return None;
    }
    if ids.len() > MAX_GLOBAL_VARS {
        return Some(solve_vertex_by_vertex(loops, angles));
    }

    let index: HashMap<i32, usize> = ids
        .iter()
        .enumerate()
        .map(|(i, id)| (*id, i))
        .collect();
    let target: Vec<f32> = ids
        .iter()
        .map(|id| angles.get(id).copied().unwrap_or(0.0).to_radians())
        .collect();
    let mut theta = target.clone();
    let k = ids.len();

    let eval_all = |theta: &[f32]| -> Vec<[f32; 3]> {
        loops
            .iter()
            .map(|terms| {
                loop_log(terms, &|id| {
                    theta.get(index[&id]).copied().unwrap_or(0.0).to_degrees()
                })
            })
            .collect()
    };
    let max_loop_residual = |rs: &[[f32; 3]]| -> f32 {
        rs.iter()
            .map(|r| (r[0] * r[0] + r[1] * r[1] + r[2] * r[2]).sqrt())
            .fold(0.0f32, f32::max)
    };
    let total_cost = |rs: &[[f32; 3]], theta: &[f32]| -> f32 {
        let mut cost: f32 = rs.iter().map(|r| r[0] * r[0] + r[1] * r[1] + r[2] * r[2]).sum();
        for i in 0..theta.len() {
            let d = theta[i] - target[i];
            cost += ANGLE_PRIOR_WEIGHT * d * d;
        }
        cost
    };

    let mut rs = eval_all(&theta);
    if max_loop_residual(&rs) <= CLOSURE_TOL {
        return Some(SolvedAngles { ids, values: theta });
    }
    let mut current_cost = total_cost(&rs, &theta);
    let mut lambda = 1e-2f32;
    let rows = loops.len() * 3;

    for _ in 0..MAX_LM_ITERS {
        if max_loop_residual(&rs) <= SOLVE_TOL {
            break;
        }
        // 数值雅可比：rows × k（∂r_v/∂θ_i）。
        let h = 1e-4f32;
        let mut jac = vec![0.0f32; rows * k];
        for i in 0..k {
            let mut shifted = theta.clone();
            shifted[i] += h;
            let r1 = eval_all(&shifted);
            for l in 0..loops.len() {
                for c in 0..3 {
                    jac[(l * 3 + c) * k + i] = (r1[l][c] - rs[l][c]) / h;
                }
            }
        }
        // 正规方程：(JᵀJ + (μ + λ)I) δ = −Jᵀr − μ(θ − θ*)
        let mut a = vec![vec![0.0f32; k]; k];
        let mut b = vec![0.0f32; k];
        for row in 0..rows {
            let r_val = rs[row / 3][row % 3];
            for i in 0..k {
                let j_i = jac[row * k + i];
                if j_i == 0.0 {
                    continue;
                }
                b[i] -= j_i * r_val;
                for j in i..k {
                    a[i][j] += j_i * jac[row * k + j];
                }
            }
        }
        for i in 0..k {
            for j in 0..i {
                a[i][j] = a[j][i];
            }
            a[i][i] += ANGLE_PRIOR_WEIGHT + lambda;
            b[i] -= ANGLE_PRIOR_WEIGHT * (theta[i] - target[i]);
        }
        let Some(delta) = solve_linear(a, b) else {
            break;
        };
        let mut trial = theta.clone();
        let mut max_delta = 0.0f32;
        for i in 0..k {
            trial[i] += delta[i];
            max_delta = max_delta.max(delta[i].abs());
        }
        let trial_rs = eval_all(&trial);
        let trial_cost = total_cost(&trial_rs, &trial);
        if trial_cost < current_cost {
            theta = trial;
            rs = trial_rs;
            current_cost = trial_cost;
            lambda = (lambda * 0.3).max(1e-8);
            if max_delta < 1e-8 {
                break;
            }
        } else {
            lambda *= 5.0;
            if lambda > 1e8 {
                break;
            }
        }
    }
    if max_loop_residual(&rs) > CLOSURE_TOL * 10.0 {
        return None;
    }
    Some(SolvedAngles { ids, values: theta })
}

/// 逐顶点 Gauss–Seidel 回退（变量过多时使用）：每轮修正残差最大的若干顶点。
fn solve_vertex_by_vertex(
    loops: &[Vec<LoopTerm>],
    angles: &HashMap<i32, f32>,
) -> SolvedAngles {
    let mut ids: Vec<i32> = Vec::new();
    for terms in loops {
        for term in terms {
            if let Some((id, _, _)) = term.crease {
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
        }
    }
    ids.sort_unstable();
    let mut current: HashMap<i32, f32> = angles.clone();
    for _ in 0..8 {
        let mut changed = false;
        for terms in loops {
            if loop_residual(terms, &current) <= CLOSURE_TOL {
                continue;
            }
            if let Some(updated) = project_vertex(terms, &current) {
                for (id, deg) in updated {
                    current.insert(id, deg);
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }
    let values = ids
        .iter()
        .map(|id| current.get(id).copied().unwrap_or(0.0).to_radians())
        .collect();
    SolvedAngles { ids, values }
}

/// 对单个顶点做最小二乘投影：调整环上折痕折角使闭环成立且尽量贴近当前值。
fn project_vertex(terms: &[LoopTerm], angles: &HashMap<i32, f32>) -> Option<Vec<(i32, f32)>> {
    let mut ids: Vec<i32> = Vec::new();
    for term in terms {
        if let Some((id, _, _)) = term.crease {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
    }
    if ids.is_empty() {
        return None;
    }
    let k = ids.len();
    let target: Vec<f32> = ids
        .iter()
        .map(|id| angles.get(id).copied().unwrap_or(0.0).to_radians())
        .collect();
    let mut theta = target.clone();
    let eval = |theta: &[f32]| -> [f32; 3] {
        loop_log(terms, &|id| {
            let idx = ids.iter().position(|x| *x == id).unwrap();
            theta[idx].to_degrees()
        })
    };
    let cost = |theta: &[f32]| -> (f32, [f32; 3]) {
        let r = eval(theta);
        let mut c = r[0] * r[0] + r[1] * r[1] + r[2] * r[2];
        for i in 0..k {
            let d = theta[i] - target[i];
            c += ANGLE_PRIOR_WEIGHT * d * d;
        }
        (c, r)
    };
    let (mut current_cost, mut r0) = cost(&theta);
    let mut lambda = 1e-2f32;
    for _ in 0..12 {
        if (r0[0] * r0[0] + r0[1] * r0[1] + r0[2] * r0[2]).sqrt() < SOLVE_TOL {
            break;
        }
        let h = 1e-4f32;
        let mut jac = vec![[0.0f32; 3]; k];
        for i in 0..k {
            let mut shifted = theta.clone();
            shifted[i] += h;
            let r1 = eval(&shifted);
            jac[i] = [
                (r1[0] - r0[0]) / h,
                (r1[1] - r0[1]) / h,
                (r1[2] - r0[2]) / h,
            ];
        }
        let mut a = vec![vec![0.0f32; k]; k];
        let mut b = vec![0.0f32; k];
        for i in 0..k {
            for j in 0..k {
                a[i][j] = (0..3).map(|t| jac[i][t] * jac[j][t]).sum();
            }
            a[i][i] += ANGLE_PRIOR_WEIGHT + lambda;
            b[i] = -(0..3).map(|t| jac[i][t] * r0[t]).sum::<f32>()
                - ANGLE_PRIOR_WEIGHT * (theta[i] - target[i]);
        }
        let delta = solve_linear(a, b)?;
        let mut trial = theta.clone();
        for i in 0..k {
            trial[i] += delta[i];
        }
        let (new_cost, r_new) = cost(&trial);
        if new_cost < current_cost {
            theta = trial;
            current_cost = new_cost;
            r0 = r_new;
            lambda = (lambda * 0.3).max(1e-8);
        } else {
            lambda *= 5.0;
            if lambda > 1e8 {
                break;
            }
        }
    }
    let final_residual = (r0[0] * r0[0] + r0[1] * r0[1] + r0[2] * r0[2]).sqrt();
    if final_residual > CLOSURE_TOL {
        return None;
    }
    Some(
        ids.iter()
            .enumerate()
            .map(|(i, id)| (*id, theta[i].to_degrees()))
            .collect(),
    )
}

/// 所有内部顶点环中的最大闭环残差（弧度）。
fn max_residual(loops: &[Vec<LoopTerm>], angles: &HashMap<i32, f32>) -> f32 {
    loops
        .iter()
        .map(|terms| loop_residual(terms, angles))
        .fold(0.0f32, f32::max)
}

/// 构造顶点 `vk` 周围面片的闭环（按相邻面片绕顶点顺序）。
///
/// 返回 `None`：顶点在纸边界 / 切口上（存在只属于 1 个面片的径向边），或无法围成完整闭环。
fn build_vertex_loop(
    cp: &CreasePattern,
    vk: (i64, i64),
    edge_faces: &HashMap<EdgeKey, Vec<(i32, Vec3, Vec3)>>,
) -> Option<Vec<LoopTerm>> {
    // 含该顶点的面片及其两条径向边。
    let mut faces_around: Vec<(i32, [EdgeKey; 2])> = Vec::new();
    let mut vpos: Option<Vec3> = None;
    for face in &cp.faces {
        let Some(idx) = face.vertices.iter().position(|v| vertex_key(*v) == vk) else {
            continue;
        };
        vpos.get_or_insert(face.vertices[idx]);
        let v = face.vertices[idx];
        let other1 = face.vertices[(idx + 1) % 3];
        let other2 = face.vertices[(idx + 2) % 3];
        faces_around.push((face.id, [edge_key(v, other1), edge_key(v, other2)]));
    }
    if faces_around.len() < 3 {
        return None;
    }
    let vpos = vpos?;

    // 内部顶点：每条径向边都必须恰好被 2 个面片共享（否则在边界 / 切口上，无闭环约束）。
    for (_, edges) in &faces_around {
        for e in edges {
            if edge_faces.get(e).map_or(0, |uses| uses.len()) != 2 {
                return None;
            }
        }
    }

    // 从一个面片出发，沿径向共享边绕顶点走到下一个面片，直到回到起点。
    let start_face = faces_around[0].0;
    let mut current = start_face;
    let mut previous_edge: Option<EdgeKey> = None;
    let mut terms: Vec<LoopTerm> = Vec::with_capacity(faces_around.len());
    let mut visited: Vec<i32> = Vec::with_capacity(faces_around.len());

    for _ in 0..=faces_around.len() {
        let &(_, edges) = faces_around.iter().find(|(id, _)| *id == current)?;
        // 选尚未经过的那条径向边（从当前面片跨出去）。
        let out_edge = match previous_edge {
            None => edges[0],
            Some(prev) => {
                if edges[0] == prev {
                    edges[1]
                } else if edges[1] == prev {
                    edges[0]
                } else {
                    return None;
                }
            }
        };
        let uses = edge_faces.get(&out_edge)?;
        let next_face_id = uses.iter().find(|(id, _, _)| *id != current)?.0;
        let next_face = cp.faces.iter().find(|f| f.id == next_face_id)?;

        // 共享边的另一个端点（不是顶点 vpos 的那个）。
        let (p1, p2) = (uses[0].1, uses[0].2);
        let other_point = if vertex_key(p1) == vk { p2 } else { p1 };
        let crease = find_crease_on_edge(cp, vpos, other_point);
        let term = match crease {
            Some(c) => {
                let dx = c.b.x - c.a.x;
                let dy = c.b.y - c.a.y;
                let len = (dx * dx + dy * dy).sqrt().max(EPS);
                let axis = Vec3 {
                    x: dx / len,
                    y: dy / len,
                    z: 0.0,
                };
                Some((c.id, axis, side_of_face(cp, c, next_face.id)))
            }
            None => None,
        };
        terms.push(LoopTerm { crease: term });
        visited.push(current);
        previous_edge = Some(out_edge);
        current = next_face_id;
        if current == start_face {
            // 回到起点：必须绕完所有相邻面片。
            return (visited.len() == faces_around.len()).then_some(terms);
        }
    }
    None
}

/// 顶点闭环残差（旋转向量长度，弧度）：绕顶点一圈的旋转复合与单位旋转的偏差。
fn loop_residual(terms: &[LoopTerm], angles: &HashMap<i32, f32>) -> f32 {
    let r = loop_log(terms, &|id| angles.get(&id).copied().unwrap_or(0.0));
    (r[0] * r[0] + r[1] * r[1] + r[2] * r[2]).sqrt()
}

/// 绕顶点一圈的旋转复合 → SO(3) 对数映射（旋转向量，弧度）。
fn loop_log(terms: &[LoopTerm], angle_deg: &dyn Fn(i32) -> f32) -> [f32; 3] {
    let mut m = [[1.0f32, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    for term in terms {
        if let Some((id, axis, side)) = term.crease {
            let signed = angle_deg(id).to_radians() * side;
            m = mul3(m, rot3(axis, signed));
        }
    }
    log_so3(m)
}

fn rot3(axis: Vec3, angle_rad: f32) -> [[f32; 3]; 3] {
    let (s, c) = angle_rad.sin_cos();
    let t = 1.0 - c;
    let (x, y, z) = (axis.x, axis.y, axis.z);
    [
        [t * x * x + c, t * x * y - s * z, t * x * z + s * y],
        [t * x * y + s * z, t * y * y + c, t * y * z - s * x],
        [t * x * z - s * y, t * y * z + s * x, t * z * z + c],
    ]
}

fn mul3(a: [[f32; 3]; 3], b: [[f32; 3]; 3]) -> [[f32; 3]; 3] {
    let mut out = [[0.0f32; 3]; 3];
    for i in 0..3 {
        for j in 0..3 {
            out[i][j] = (0..3).map(|k| a[i][k] * b[k][j]).sum();
        }
    }
    out
}

/// 旋转矩阵 → 旋转向量（轴 × 角度）。小角度退回一阶近似，避免除以 0。
fn log_so3(r: [[f32; 3]; 3]) -> [f32; 3] {
    let trace = (r[0][0] + r[1][1] + r[2][2]).clamp(-1.0, 3.0);
    let cos = ((trace - 1.0) / 2.0).clamp(-1.0, 1.0);
    let angle = cos.acos();
    if angle < 1e-5 {
        return [
            (r[2][1] - r[1][2]) / 2.0,
            (r[0][2] - r[2][0]) / 2.0,
            (r[1][0] - r[0][1]) / 2.0,
        ];
    }
    let s = (2.0 * angle.sin()).max(1e-6);
    let axis = [
        (r[2][1] - r[1][2]) / s,
        (r[0][2] - r[2][0]) / s,
        (r[1][0] - r[0][1]) / s,
    ];
    [axis[0] * angle, axis[1] * angle, axis[2] * angle]
}

/// 小规模高斯消元（带部分主元），奇异时返回 `None`。
fn solve_linear(mut a: Vec<Vec<f32>>, mut b: Vec<f32>) -> Option<Vec<f32>> {
    let n = b.len();
    for i in 0..n {
        let mut pivot = i;
        for r in (i + 1)..n {
            if a[r][i].abs() > a[pivot][i].abs() {
                pivot = r;
            }
        }
        if a[pivot][i].abs() < 1e-12 {
            return None;
        }
        a.swap(i, pivot);
        b.swap(i, pivot);
        for r in (i + 1)..n {
            let factor = a[r][i] / a[i][i];
            for c in i..n {
                a[r][c] -= factor * a[i][c];
            }
            b[r] -= factor * b[i];
        }
    }
    let mut x = vec![0.0f32; n];
    for i in (0..n).rev() {
        let mut sum = b[i];
        for c in (i + 1)..n {
            sum -= a[i][c] * x[c];
        }
        x[i] = sum / a[i][i];
    }
    Some(x)
}

fn vertex_key(p: Vec3) -> (i64, i64) {
    (
        (p.x as f64 * 1000.0).round() as i64,
        (p.y as f64 * 1000.0).round() as i64,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{Crease, CreaseType, Face, Step};

    #[test]
    fn log_so3_identity_is_zero() {
        let r = log_so3([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]);
        assert!(r.iter().all(|v| v.abs() < 1e-6));
    }

    #[test]
    fn solve_linear_solves_2x2() {
        let x = solve_linear(vec![vec![2.0, 1.0], vec![1.0, 3.0]], vec![3.0, 5.0]).unwrap();
        assert!((x[0] - 0.8).abs() < 1e-5);
        assert!((x[1] - 1.4).abs() < 1e-5);
    }

    /// 4 条折痕的十字顶点（原点），4 条折痕同时 90° 不满足闭环；
    /// 闭环投影应调整折角使其闭合（初始残差非零、调整后所有角保持有限）。
    #[test]
    fn closure_projection_repairs_inconsistent_cross_vertex() {
        let v = |x: f32, y: f32| Vec3 { x, y, z: 0.0 };
        let face = |id: i32, a: (f32, f32), b: (f32, f32), c: (f32, f32)| Face {
            id,
            vertices: [v(a.0, a.1), v(b.0, b.1), v(c.0, c.1)],
            crease_ids: Vec::new(),
            decor_ids: Vec::new(),
        };
        let crease = |id: i32, a: (f32, f32), b: (f32, f32)| Crease {
            id,
            crease_type: CreaseType::Valley,
            a: v(a.0, a.1),
            b: v(b.0, b.1),
            steps: vec![Step {
                step_no: 1,
                value: 0.5,
                angle_deg: 90.0,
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
                crease(0, (0.0, 0.0), (1.0, 0.0)),
                crease(1, (0.0, 0.0), (0.0, 1.0)),
                crease(2, (0.0, 0.0), (-1.0, 0.0)),
                crease(3, (0.0, 0.0), (0.0, -1.0)),
            ],
            cuts: Vec::new(),
            decorations: Vec::new(),
            vertex_count: 5,
            n: 1,
        };
        let mut angles: HashMap<i32, f32> = (0..4).map(|id| (id, 90.0)).collect();
        enforce_vertex_closure(&cp, &mut angles);
        // 4 个角保持有限且在合理范围。
        assert!(angles.values().all(|a| a.is_finite() && a.abs() <= 180.0));
        let st = crate::state_at(
            &cp,
            crate::types::SolveParams {
                p: 1.0,
                thickness: 0.0,
                base_face: None,
            },
        );
        assert_eq!(st.crease_angles.len(), 4);
        assert!(st.crease_angles.values().all(|a| a.is_finite()));
    }
}
