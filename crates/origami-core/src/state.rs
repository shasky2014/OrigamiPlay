//! `state_at(p)` 步求解（算法 3，`doc/05`；契约 03 §2.2 / §3.2）。
//!
//! 纯函数：给定 `CreasePattern` + `SolveParams{p, thickness}` 求该时刻的 `FoldState`，
//! 不逐帧累加、不抛错。M2-T1 求主动折痕的折角（阶段 A / B）；M2-T2 接入 FK 传播
//! （阶段 D，算法 4）；阶段 C：内部顶点闭环投影（联动关系约束，`kinematics` 模块）；
//! 层叠排序（D 的后半）待 M3-T2 后续接入。

use std::collections::HashMap;

use crate::types::{Crease, CreasePattern, CreaseType, FoldState, SolveParams, Step};

/// 求时刻 `params.p` 的折叠状态（契约 03 §3.2 `state_at`）。
pub fn state_at(cp: &CreasePattern, params: SolveParams) -> FoldState {
    let n = cp.n.max(0);
    // p 越界 → clamp 到 [0, N]；非有限输入按 0 处理（纯函数不抛错）。
    let raw_p = if params.p.is_finite() { params.p } else { 0.0 };
    let p = raw_p.clamp(0.0, n as f32);
    let k = p.floor() as i32;
    let u = p - k as f32;

    // 阶段 A / B：逐折痕求主动折痕的当前折角（未出现在任何 step 的折痕保持 0）。
    let crease_angles = crease_angles_at(cp, k, u, n);

    // 阶段 D：FK 传播（算法 4）→ 每个面片的世界变换与全部折痕邻接边；`base_face` 为固定底面时以它为根。
    let (face_transforms, crease_edges) =
        crate::fk::fk_propagate_with_edges(cp, &crease_angles, params.thickness, params.base_face);
    let layer_history = if crate::layer::has_coincident_triangles(cp, &face_transforms) {
        layer_history_transforms(cp, p, params.thickness, params.base_face)
    } else {
        Vec::new()
    };
    // 层叠排序（算法 5）：按全部折痕邻接边的折角符号求从下到上的遮挡顺序。
    let face_layer = crate::layer::solve_layers(
        cp,
        &crease_angles,
        &crease_edges,
        &face_transforms,
        &layer_history,
    );
    let face_orders = face_layer.orders;

    FoldState {
        p,
        step_index: k,
        step_progress: u,
        crease_angles,
        face_transforms,
        face_orders,
        thickness: params.thickness,
        warnings: driven_crease_warnings(cp),
    }
}

/// 自由折痕（品红，未给 `data-steps`）若不在任何内部顶点闭环里，就没有机构关系可解：
/// 保持锁定角 0° 并产出 warning（不猜解）。参与闭环的自由折痕由算法 3.1 联动求解，
/// 不告警。
fn driven_crease_warnings(cp: &CreasePattern) -> Vec<String> {
    let constrained = crate::kinematics::closure_crease_ids(cp);
    cp.creases
        .iter()
        .filter(|crease| {
            crease.crease_type == CreaseType::Free
                && crease.steps.is_empty()
                && !constrained.contains(&crease.id)
        })
        .map(|crease| format!("自由折痕 #{} 欠约束：保持 0°（不猜解）", crease.id))
        .collect()
}

/// 计算终态 `p = N` 下最适合作为固定底面的面片 id（自动固定底）。
///
/// 返回的 id 应在导入折痕图时计算一次，之后作为 [`SolveParams::base_face`] 传入
/// `state_at` 并在整段折叠动画中保持不变；无面片时返回 `None`。
pub fn default_base_face(cp: &CreasePattern) -> Option<i32> {
    if cp.faces.is_empty() {
        return None;
    }
    let n = cp.n.max(0);
    let crease_angles = crease_angles_at(cp, n, 0.0, n);
    crate::fk::support_base_face(cp, &crease_angles)
}

/// 阶段 A / B + C：求时刻 `k + u`（总步数 `n`）下所有折痕的当前折角（度）。
fn crease_angles_at(cp: &CreasePattern, k: i32, u: f32, n: i32) -> HashMap<i32, f32> {
    let mut crease_angles: HashMap<i32, f32> = HashMap::with_capacity(cp.creases.len());
    for crease in &cp.creases {
        crease_angles.insert(crease.id, active_crease_angle(crease, k, u, n));
    }

    // 阶段 C：内部顶点闭环投影（联动关系）——步内过渡按折痕独立线性插值后，
    // 若顶点周围折角不能满足刚性闭环，则在保持尽量贴近目标角的前提下调整相邻折痕折角，
    // 避免 FK 非树折痕处面片裂开；目标角本身闭环（如整数步终点）时不做任何改动。
    crate::kinematics::enforce_vertex_closure(cp, &mut crease_angles);
    crease_angles
}

/// Earlier fold poses used to recover local stack order when several faces coincide exactly.
fn layer_history_transforms(
    cp: &CreasePattern,
    p: f32,
    thickness: f32,
    base_face: Option<i32>,
) -> Vec<HashMap<i32, crate::types::Mat4>> {
    const SAMPLE_EPS: f32 = 1e-3;

    let mut sample_points = Vec::new();
    let immediate = (p - SAMPLE_EPS).max(0.0);
    if immediate < p {
        sample_points.push(immediate);
    }
    for step in (1..=p.floor() as i32).rev() {
        let sample = step as f32 - SAMPLE_EPS;
        if sample >= 0.0 && sample < p && !sample_points.contains(&sample) {
            sample_points.push(sample);
        }
    }

    sample_points
        .into_iter()
        .map(|sample_p| {
            let k = sample_p.floor() as i32;
            let u = sample_p - k as f32;
            let crease_angles = crease_angles_at(cp, k, u, cp.n.max(0));
            crate::fk::fk_propagate(cp, &crease_angles, thickness, base_face)
        })
        .collect()
}

/// 单条折痕的当前折角（度，带符号：正 = 谷折方向、负 = 山折方向）。
///
/// 阶段 A：完整执行前 `k` 步（累积所有 `step_no <= k` 的 `value × 180°`）；
/// 阶段 B：`k < N` 时第 `k+1` 步按 `u` 从基准角线性插值到目标角。
fn active_crease_angle(crease: &Crease, k: i32, u: f32, n: i32) -> f32 {
    let mut base = 0.0f32;
    for step in &crease.steps {
        if step.step_no <= k {
            base += signed_angle_deg(step);
        }
    }
    if k < n {
        if let Some(step) = step_at(crease, k + 1) {
            let target = base + signed_angle_deg(step);
            // u = 0（整数 p）时结果即 base，恰为第 k 步完成态。
            return base + (target - base) * u;
        }
    }
    base
}

/// 取折痕在某步号的 step（`steps` 按步号升序，契约 03 §2.1）。
fn step_at(crease: &Crease, step_no: i32) -> Option<&Step> {
    crease.steps.iter().find(|step| step.step_no == step_no)
}

/// 带符号目标角（度）＝ `value × 180`（正谷负山，0 不折）。
fn signed_angle_deg(step: &Step) -> f32 {
    step.value * 180.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{CreaseType, Mat4, Vec3};

    fn crease(id: i32, steps: &[(i32, f32)]) -> Crease {
        Crease {
            id,
            crease_type: CreaseType::Mountain,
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
            steps: steps
                .iter()
                .map(|&(step_no, value)| Step {
                    step_no,
                    value,
                    angle_deg: value.abs() * 180.0,
                })
                .collect(),
        }
    }

    /// N = 4 的折痕图：折痕 0 在 step 1 谷 90°、step 4 回折 -90°；折痕 1 无 step。
    fn pattern_n4() -> CreasePattern {
        CreasePattern {
            faces: Vec::new(),
            creases: vec![crease(0, &[(1, 0.5), (4, -0.5)]), crease(1, &[])],
            cuts: Vec::new(),
            decorations: Vec::new(),
            vertex_count: 0,
            n: 4,
        }
    }

    fn params(p: f32) -> SolveParams {
        SolveParams {
            p,
            thickness: 0.0,
            base_face: None,
        }
    }

    #[test]
    fn tc_s01_p_zero_fully_flat() {
        let cp = pattern_n4();
        let state = state_at(&cp, params(0.0));
        assert_eq!(state.p, 0.0);
        assert_eq!(state.step_index, 0);
        assert_eq!(state.step_progress, 0.0);
        // 所有折痕折角 0°。
        assert_eq!(state.crease_angles.len(), 2);
        assert!(state.crease_angles.values().all(|&a| a == 0.0));
    }

    #[test]
    fn tc_s02_integer_p_lands_on_step_boundary() {
        let cp = pattern_n4();
        let state = state_at(&cp, params(2.0));
        assert_eq!(state.p, 2.0);
        assert_eq!(state.step_index, 2);
        assert_eq!(state.step_progress, 0.0);
        // 前 2 步折完：折痕 0 在 step 1 折到 +90°，step 4 尚未开始。
        assert_eq!(state.crease_angles[&0], 90.0);
        // 无 step 的折痕保持 0。
        assert_eq!(state.crease_angles[&1], 0.0);
    }

    #[test]
    fn tc_s03_fractional_p_interpolates_current_step() {
        let cp = pattern_n4();
        let state = state_at(&cp, params(0.1));
        assert_eq!(state.step_index, 0);
        assert!((state.p - 0.1).abs() < 1e-6);
        assert!((state.step_progress - 0.1).abs() < 1e-5);
        // 第 1 步进行中 10%：0 → 90° 的 10% = 9°。
        assert!((state.crease_angles[&0] - 9.0).abs() < 1e-3);
        assert_eq!(state.crease_angles[&1], 0.0);
    }

    #[test]
    fn tc_s04_seek_is_strictly_reversible() {
        // TC-S-04：seek 到 p=2.37，拖走再拖回，两次 FoldState 必须逐字段一致。
        let cp = pattern_n4();
        let first = state_at(&cp, params(2.37));
        let second = state_at(&cp, params(2.37));
        assert_eq!(first, second);

        let away = state_at(&cp, params(4.0));
        assert_ne!(away.crease_angles, first.crease_angles);
        let back = state_at(&cp, params(2.37));
        assert_eq!(first, back);
    }

    #[test]
    fn tc_s09_free_crease_underconstrained_warns_and_keeps_zero() {
        // TC-S-09：自由折痕没有 data-steps、也不参与任何内部顶点闭环 → 欠约束，
        // 保持 0° 不猜解，并产出一条 warning。
        let face = |id: i32, a: (f32, f32), b: (f32, f32), c: (f32, f32)| crate::types::Face {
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
        };
        let cp = CreasePattern {
            faces: vec![
                face(0, (0.0, 0.0), (1.0, 0.0), (0.0, 1.0)),
                face(1, (0.0, 0.0), (1.0, 0.0), (1.0, 1.0)),
            ],
            creases: vec![Crease {
                id: 7,
                crease_type: CreaseType::Free,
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
                steps: Vec::new(),
            }],
            cuts: Vec::new(),
            decorations: Vec::new(),
            vertex_count: 4,
            n: 1,
        };
        let state = state_at(&cp, params(1.0));
        assert_eq!(state.crease_angles[&7], 0.0);
        assert_eq!(state.warnings.len(), 1);
        assert!(state.warnings[0].contains("#7"));
        assert!(state.warnings[0].contains("欠约束"));
    }

    #[test]
    fn active_crease_has_no_solve_warning() {
        let cp = pattern_n4();
        let state = state_at(&cp, params(2.0));
        assert!(state.warnings.is_empty());
    }

    #[test]
    fn tc_s10_thickness_changes_hinge_position_not_angles() {
        // TC-S-10：厚度是求解输入，改变铰链位置 / 面片变换，但不改变折角。
        let face = |id: i32, a: (f32, f32), b: (f32, f32), c: (f32, f32)| crate::types::Face {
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
        };
        let cp = CreasePattern {
            faces: vec![
                face(0, (0.0, 0.0), (1.0, 0.0), (5.0, -10.0)),
                face(1, (0.0, 0.0), (0.0, 1.0), (1.0, 0.0)),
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
                steps: vec![Step {
                    step_no: 1,
                    value: 1.0,
                    angle_deg: 180.0,
                }],
            }],
            cuts: Vec::new(),
            decorations: Vec::new(),
            vertex_count: 4,
            n: 1,
        };
        let thin = state_at(
            &cp,
            SolveParams {
                p: 1.0,
                thickness: 0.0,
                base_face: Some(0),
            },
        );
        let thick = state_at(
            &cp,
            SolveParams {
                p: 1.0,
                thickness: 2.0,
                base_face: Some(0),
            },
        );
        assert_eq!(thin.crease_angles, thick.crease_angles);
        assert_ne!(thin.face_transforms, thick.face_transforms);
        let z_of = |state: &crate::types::FoldState| {
            let m = state.face_transforms[&1];
            m.m[2][0] * 0.0 + m.m[2][1] * 1.0 + m.m[2][2] * 0.0 + m.m[2][3]
        };
        assert!((z_of(&thin) - 0.0).abs() < 1e-3);
        assert!((z_of(&thick) - 2.0).abs() < 1e-3);
    }

    #[test]
    fn step4_accumulates_and_reverses() {
        // TC-S-07：同一折痕在 step 1 折起、step 4 反向回折，按累加规则回到 0°；
        // 未参与本步的折痕保持已锁定角（由累计 base 隐式表达，无需逐帧状态）。
        let cp = pattern_n4();
        // p = 3.5：前 3 步完成（+90°），第 4 步进行 50% → 目标 90 - 90 = 0°，插值 45°。
        let state = state_at(&cp, params(3.5));
        assert_eq!(state.step_index, 3);
        assert!((state.step_progress - 0.5).abs() < 1e-5);
        assert!((state.crease_angles[&0] - 45.0).abs() < 1e-3);
        // p = 4（全部折完）：累加 90 + (-90) = 0°。
        let done = state_at(&cp, params(4.0));
        assert_eq!(done.step_index, 4);
        assert_eq!(done.step_progress, 0.0);
        assert!((done.crease_angles[&0] - 0.0).abs() < 1e-3);
    }

    #[test]
    fn p_is_clamped_to_zero_and_n() {
        let cp = pattern_n4();
        let below = state_at(&cp, params(-5.0));
        assert_eq!(below.p, 0.0);
        assert_eq!(below.step_index, 0);
        assert_eq!(below.crease_angles[&0], 0.0);

        let above = state_at(&cp, params(99.0));
        assert_eq!(above.p, 4.0);
        assert_eq!(above.step_index, 4);
        assert_eq!(above.step_progress, 0.0);
    }

    #[test]
    fn skipped_step_numbers_are_not_interpolated() {
        // 跳号：1:0.5, 5:-0.5 → N = 5；step 2~4 折痕保持 step1 完成态。
        let cp = CreasePattern {
            faces: Vec::new(),
            creases: vec![crease(0, &[(1, 0.5), (5, -0.5)])],
            cuts: Vec::new(),
            decorations: Vec::new(),
            vertex_count: 0,
            n: 5,
        };
        let state = state_at(&cp, params(3.0));
        assert_eq!(state.step_index, 3);
        assert!((state.crease_angles[&0] - 90.0).abs() < 1e-3);
        // p = 4.5：第 5 步进行 50% → 90 → 0 的 50% = 45°。
        let moving = state_at(&cp, params(4.5));
        assert!((moving.crease_angles[&0] - 45.0).abs() < 1e-3);
    }

    #[test]
    fn negative_value_is_mountain_direction() {
        let cp = CreasePattern {
            faces: Vec::new(),
            creases: vec![crease(0, &[(1, -1.0)])],
            cuts: Vec::new(),
            decorations: Vec::new(),
            vertex_count: 0,
            n: 1,
        };
        let state = state_at(&cp, params(1.0));
        assert!((state.crease_angles[&0] + 180.0).abs() < 1e-3);
    }

    #[test]
    fn base_face_stays_identity_across_progress() {
        // 指定固定底面后，整个折叠过程中该面片始终保持单位变换（贴在 z = 0 地面）。
        let cp = CreasePattern {
            faces: vec![
                crate::types::Face {
                    id: 0,
                    vertices: [
                        Vec3 {
                            x: 0.0,
                            y: 0.0,
                            z: 0.0,
                        },
                        Vec3 {
                            x: 1.0,
                            y: 0.0,
                            z: 0.0,
                        },
                        Vec3 {
                            x: 5.0,
                            y: -10.0,
                            z: 0.0,
                        },
                    ],
                    crease_ids: Vec::new(),
                    decor_ids: Vec::new(),
                },
                crate::types::Face {
                    id: 1,
                    vertices: [
                        Vec3 {
                            x: 0.0,
                            y: 0.0,
                            z: 0.0,
                        },
                        Vec3 {
                            x: 0.0,
                            y: 1.0,
                            z: 0.0,
                        },
                        Vec3 {
                            x: 1.0,
                            y: 0.0,
                            z: 0.0,
                        },
                    ],
                    crease_ids: Vec::new(),
                    decor_ids: Vec::new(),
                },
            ],
            creases: vec![crease(0, &[(1, 0.5)])],
            cuts: Vec::new(),
            decorations: Vec::new(),
            vertex_count: 4,
            n: 1,
        };
        for p in [0.0, 0.25, 0.5, 1.0] {
            let state = state_at(
                &cp,
                SolveParams {
                    p,
                    thickness: 0.0,
                    base_face: Some(1),
                },
            );
            assert_eq!(state.face_transforms[&1], Mat4::identity(), "p = {p}");
        }
    }

    #[test]
    fn non_finite_p_falls_back_to_zero() {
        let cp = pattern_n4();
        let state = state_at(&cp, params(f32::NAN));
        assert_eq!(state.p, 0.0);
        assert_eq!(state.step_index, 0);
        assert_eq!(state.crease_angles[&0], 0.0);
    }

    #[test]
    fn face_transforms_and_orders_cover_all_faces() {
        let cp = CreasePattern {
            faces: vec![
                crate::types::Face {
                    id: 0,
                    vertices: [
                        Vec3 {
                            x: 0.0,
                            y: 0.0,
                            z: 0.0,
                        },
                        Vec3 {
                            x: 1.0,
                            y: 0.0,
                            z: 0.0,
                        },
                        Vec3 {
                            x: 0.0,
                            y: 1.0,
                            z: 0.0,
                        },
                    ],
                    crease_ids: Vec::new(),
                    decor_ids: Vec::new(),
                },
                crate::types::Face {
                    id: 1,
                    vertices: [
                        Vec3 {
                            x: 1.0,
                            y: 0.0,
                            z: 0.0,
                        },
                        Vec3 {
                            x: 1.0,
                            y: 1.0,
                            z: 0.0,
                        },
                        Vec3 {
                            x: 0.0,
                            y: 1.0,
                            z: 0.0,
                        },
                    ],
                    crease_ids: Vec::new(),
                    decor_ids: Vec::new(),
                },
            ],
            creases: Vec::new(),
            cuts: Vec::new(),
            decorations: Vec::new(),
            vertex_count: 4,
            n: 0,
        };
        let state = state_at(&cp, params(1.0));
        assert_eq!(state.p, 0.0);
        assert_eq!(state.face_transforms.len(), 2);
        assert_eq!(state.face_transforms[&1], Mat4::identity());
        assert_eq!(
            state.face_orders[&0], state.face_orders[&1],
            "无约束共面面片共享同一层叠序"
        );
    }
}
