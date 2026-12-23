//! 折痕合法性校验（算法 2，`doc/05`）：Maekawa / Kawasaki 必要条件。
//!
//! 契约 03 §2.7 `ValidationReport` / §3.2 `validate_vertex`：只提示不阻断。
//! 校验对象是折痕顶点（关联射线 ≥ 2）：内部顶点查 Kawasaki + Maekawa，
//! 边界顶点只查 Maekawa；自由折痕不参与 Maekawa 计数并记 note。

use crate::types::{
    CreasePattern, CreaseType, ValidationIssue, ValidationIssueKind, ValidationReport, Vec2,
};

/// 顶点合并 / 点在线段上的坐标容差。
const COORD_EPS: f32 = 1e-3;
/// 角度比较容差（度）。
const ANGLE_EPS_DEG: f32 = 0.1;
/// 内部顶点周围面片内角之和为 360°；与之相差超过该值即视为边界顶点。
const INTERIOR_SUM_EPS_DEG: f32 = 1.0;

/// 顶点处的一条射线：来自哪条折痕、折痕类型、方向角（度，`[0, 360)`）。
struct Ray {
    crease_id: i32,
    crease_type: CreaseType,
    angle_deg: f32,
}

/// 校验折痕图的所有折痕顶点（契约 03 §3.2 `validate_vertex`）。
pub fn validate_vertex(cp: &CreasePattern) -> ValidationReport {
    let mut report = ValidationReport::default();

    for v in crease_vertices(cp) {
        let rays = incident_rays(cp, v);
        // 孤立端点 / 悬空折痕：不是折叠顶点，不校验。
        if rays.len() < 2 {
            continue;
        }

        let mut crease_ids: Vec<i32> = Vec::new();
        for ray in &rays {
            if !crease_ids.contains(&ray.crease_id) {
                crease_ids.push(ray.crease_id);
            }
        }

        if is_interior_vertex(cp, v) {
            let (s1, s2) = alternating_sector_sums(&rays);
            if (s1 - 180.0).abs() > ANGLE_EPS_DEG || (s2 - 180.0).abs() > ANGLE_EPS_DEG {
                report.issues.push(ValidationIssue {
                    vertex: v,
                    crease_ids: crease_ids.clone(),
                    kind: ValidationIssueKind::Kawasaki { s1, s2 },
                });
            }
        }

        let mut mountain = 0i32;
        let mut valley = 0i32;
        let mut has_free = false;
        for ray in &rays {
            match ray.crease_type {
                CreaseType::Mountain => mountain += 1,
                CreaseType::Valley => valley += 1,
                CreaseType::Free => has_free = true,
            }
        }
        if has_free {
            report.notes.push(format!(
                "顶点 ({:.1}, {:.1}) 含自由折痕，Maekawa 计数已排除",
                v.x, v.y
            ));
        }
        if (mountain - valley).abs() != 2 {
            report.issues.push(ValidationIssue {
                vertex: v,
                crease_ids,
                kind: ValidationIssueKind::Maekawa { mountain, valley },
            });
        }
    }

    report
}

impl ValidationIssue {
    /// 日志面板 / 文件用的中文描述（定位到顶点 + 关联折痕）。
    pub fn message(&self) -> String {
        let ids = if self.crease_ids.is_empty() {
            String::new()
        } else {
            let list: Vec<String> = self
                .crease_ids
                .iter()
                .map(|id| format!("#{id}"))
                .collect();
            format!("，折痕 {}", list.join("/"))
        };
        match self.kind {
            ValidationIssueKind::Kawasaki { s1, s2 } => format!(
                "顶点 ({:.1}, {:.1}) Kawasaki 不满足：交替角和 s1={:.1}° s2={:.1}°（应为 180°）{ids}，可能无解",
                self.vertex.x, self.vertex.y, s1, s2
            ),
            ValidationIssueKind::Maekawa { mountain, valley } => format!(
                "顶点 ({:.1}, {:.1}) Maekawa 不满足：山折 {mountain} / 谷折 {valley}（应满足 |M−V|=2）{ids}，可能无解",
                self.vertex.x, self.vertex.y
            ),
        }
    }
}

/// 所有折痕端点（按 `COORD_EPS` 去重，保持出现顺序）。
fn crease_vertices(cp: &CreasePattern) -> Vec<Vec2> {
    let mut vertices: Vec<Vec2> = Vec::new();
    for crease in &cp.creases {
        for p in [
            Vec2 {
                x: crease.a.x,
                y: crease.a.y,
            },
            Vec2 {
                x: crease.b.x,
                y: crease.b.y,
            },
        ] {
            if !vertices.iter().any(|v| dist(*v, p) <= COORD_EPS) {
                vertices.push(p);
            }
        }
    }
    vertices
}

/// 顶点处的全部关联射线：端点在顶点计入 1 条，折痕穿过顶点计入 2 条。
fn incident_rays(cp: &CreasePattern, v: Vec2) -> Vec<Ray> {
    let mut rays: Vec<Ray> = Vec::new();
    for crease in &cp.creases {
        let a = Vec2 {
            x: crease.a.x,
            y: crease.a.y,
        };
        let b = Vec2 {
            x: crease.b.x,
            y: crease.b.y,
        };
        if dist(a, b) <= COORD_EPS {
            continue;
        }
        let at_a = dist(v, a) <= COORD_EPS;
        let at_b = dist(v, b) <= COORD_EPS;
        if at_a && at_b {
            continue;
        }
        if at_a {
            rays.push(ray(crease.id, crease.crease_type, direction_deg(v, b)));
        } else if at_b {
            rays.push(ray(crease.id, crease.crease_type, direction_deg(v, a)));
        } else if point_segment_distance(v, a, b) <= COORD_EPS {
            rays.push(ray(crease.id, crease.crease_type, direction_deg(v, a)));
            rays.push(ray(crease.id, crease.crease_type, direction_deg(v, b)));
        }
    }
    rays
}

fn ray(crease_id: i32, crease_type: CreaseType, angle_deg: f32) -> Ray {
    Ray {
        crease_id,
        crease_type,
        angle_deg: normalize_deg(angle_deg),
    }
}

/// 内部顶点：周围面片在该顶点的内角之和 ≈ 360°（边界顶点 < 360°）。
fn is_interior_vertex(cp: &CreasePattern, v: Vec2) -> bool {
    let mut sum = 0.0f32;
    for face in &cp.faces {
        for i in 0..3 {
            let p = Vec2 {
                x: face.vertices[i].x,
                y: face.vertices[i].y,
            };
            if dist(p, v) > COORD_EPS {
                continue;
            }
            let q = Vec2 {
                x: face.vertices[(i + 1) % 3].x,
                y: face.vertices[(i + 1) % 3].y,
            };
            let r = Vec2 {
                x: face.vertices[(i + 2) % 3].x,
                y: face.vertices[(i + 2) % 3].y,
            };
            let u = (q.x - v.x, q.y - v.y);
            let w = (r.x - v.x, r.y - v.y);
            let cross = u.0 * w.1 - u.1 * w.0;
            let dot = u.0 * w.0 + u.1 * w.1;
            sum += cross.abs().atan2(dot).to_degrees();
        }
    }
    (sum - 360.0).abs() <= INTERIOR_SUM_EPS_DEG
}

/// 绕顶点按方向角排序后，相邻扇形角交替求和 `(s1, s2)`。
fn alternating_sector_sums(rays: &[Ray]) -> (f32, f32) {
    let mut angles: Vec<f32> = rays.iter().map(|r| r.angle_deg).collect();
    angles.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let n = angles.len();
    let mut s1 = 0.0f32;
    let mut s2 = 0.0f32;
    for i in 0..n {
        let next = if i + 1 < n {
            angles[i + 1]
        } else {
            angles[0] + 360.0
        };
        let gap = next - angles[i];
        if i % 2 == 0 {
            s1 += gap;
        } else {
            s2 += gap;
        }
    }
    (s1, s2)
}

fn direction_deg(from: Vec2, to: Vec2) -> f32 {
    (to.y - from.y).atan2(to.x - from.x).to_degrees()
}

fn normalize_deg(deg: f32) -> f32 {
    let d = deg.rem_euclid(360.0);
    if d >= 360.0 {
        0.0
    } else {
        d
    }
}

fn dist(a: Vec2, b: Vec2) -> f32 {
    ((a.x - b.x).powi(2) + (a.y - b.y).powi(2)).sqrt()
}

fn point_segment_distance(p: Vec2, a: Vec2, b: Vec2) -> f32 {
    let ab = (b.x - a.x, b.y - a.y);
    let ap = (p.x - a.x, p.y - a.y);
    let len2 = ab.0 * ab.0 + ab.1 * ab.1;
    if len2 <= f32::EPSILON {
        return dist(p, a);
    }
    let t = ((ap.0 * ab.0 + ap.1 * ab.1) / len2).clamp(0.0, 1.0);
    let proj = Vec2 {
        x: a.x + ab.0 * t,
        y: a.y + ab.1 * t,
    };
    dist(p, proj)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{Crease, Face, Step, Vec3};

    fn face(id: i32, a: (f32, f32), b: (f32, f32), c: (f32, f32)) -> Face {
        Face {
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

    fn crease(id: i32, crease_type: CreaseType, a: (f32, f32), b: (f32, f32)) -> Crease {
        Crease {
            id,
            crease_type,
            a: Vec3 { x: a.0, y: a.1, z: 0.0 },
            b: Vec3 { x: b.0, y: b.1, z: 0.0 },
            steps: vec![Step {
                step_no: 1,
                value: 0.5,
                angle_deg: 90.0,
            }],
        }
    }

    /// 围绕原点铺满 360° 的 8 个三角面片（原点为内部顶点）。
    fn full_plane_faces() -> Vec<Face> {
        let pts = [
            (1.0, 0.0),
            (1.0, 1.0),
            (0.0, 1.0),
            (-1.0, 1.0),
            (-1.0, 0.0),
            (-1.0, -1.0),
            (0.0, -1.0),
            (1.0, -1.0),
        ];
        pts.iter()
            .enumerate()
            .map(|(i, p)| face(i as i32, (0.0, 0.0), *p, pts[(i + 1) % pts.len()]))
            .collect()
    }

    fn pattern(creases: Vec<Crease>, faces: Vec<Face>) -> CreasePattern {
        CreasePattern {
            faces,
            creases,
            cuts: Vec::new(),
            decorations: Vec::new(),
            vertex_count: 0,
            n: 1,
        }
    }

    fn cross(a: CreaseType, b: CreaseType, c: CreaseType, d: CreaseType) -> CreasePattern {
        pattern(
            vec![
                crease(0, a, (0.0, 0.0), (1.0, 0.0)),
                crease(1, b, (0.0, 0.0), (0.0, 1.0)),
                crease(2, c, (0.0, 0.0), (-1.0, 0.0)),
                crease(3, d, (0.0, 0.0), (0.0, -1.0)),
            ],
            full_plane_faces(),
        )
    }

    #[test]
    fn flat_foldable_cross_passes() {
        let cp = cross(
            CreaseType::Mountain,
            CreaseType::Mountain,
            CreaseType::Mountain,
            CreaseType::Valley,
        );
        let report = validate_vertex(&cp);
        assert!(report.issues.is_empty(), "issues = {:?}", report.issues);
        assert!(report.notes.is_empty());
    }

    #[test]
    fn maekawa_violation_reported() {
        let cp = cross(
            CreaseType::Mountain,
            CreaseType::Valley,
            CreaseType::Mountain,
            CreaseType::Valley,
        );
        let report = validate_vertex(&cp);
        assert_eq!(report.issues.len(), 1);
        let issue = &report.issues[0];
        assert_eq!(issue.vertex, Vec2 { x: 0.0, y: 0.0 });
        assert_eq!(issue.crease_ids, vec![0, 1, 2, 3]);
        assert_eq!(
            issue.kind,
            ValidationIssueKind::Maekawa {
                mountain: 2,
                valley: 2
            }
        );
        assert!(issue.message().contains("Maekawa"));
        assert!(issue.message().contains("可能无解"));
    }

    #[test]
    fn kawasaki_violation_reported() {
        // 方向 0° / 60° / 180° / 240°：山 3 谷 1 满足 Maekawa，但交替角和 120° / 240°。
        let cp = pattern(
            vec![
                crease(0, CreaseType::Mountain, (0.0, 0.0), (1.0, 0.0)),
                crease(
                    1,
                    CreaseType::Valley,
                    (0.0, 0.0),
                    (60.0f32.to_radians().cos(), 60.0f32.to_radians().sin()),
                ),
                crease(2, CreaseType::Mountain, (0.0, 0.0), (-1.0, 0.0)),
                crease(
                    3,
                    CreaseType::Mountain,
                    (0.0, 0.0),
                    (240.0f32.to_radians().cos(), 240.0f32.to_radians().sin()),
                ),
            ],
            full_plane_faces(),
        );
        let report = validate_vertex(&cp);
        assert_eq!(report.issues.len(), 1, "issues = {:?}", report.issues);
        match report.issues[0].kind {
            ValidationIssueKind::Kawasaki { s1, s2 } => {
                assert!((s1 - 120.0).abs() < 1e-2, "s1 = {s1}");
                assert!((s2 - 240.0).abs() < 1e-2, "s2 = {s2}");
            }
            other => panic!("unexpected kind: {other:?}"),
        }
    }

    #[test]
    fn free_crease_excluded_from_maekawa_with_note() {
        let cp = cross(
            CreaseType::Mountain,
            CreaseType::Mountain,
            CreaseType::Free,
            CreaseType::Free,
        );
        let report = validate_vertex(&cp);
        assert!(report.issues.is_empty(), "issues = {:?}", report.issues);
        assert_eq!(report.notes.len(), 1);
        assert!(report.notes[0].contains("自由折痕"));
    }

    #[test]
    fn boundary_vertex_skips_kawasaki() {
        // 上半平面（原点处内角和 180°）：0° 山 + 90° 山 → Kawasaki 不查，Maekawa |2-0|=2 通过。
        let faces = vec![
            face(0, (0.0, 0.0), (1.0, 0.0), (1.0, 1.0)),
            face(1, (0.0, 0.0), (1.0, 1.0), (-1.0, 1.0)),
            face(2, (0.0, 0.0), (-1.0, 1.0), (-1.0, 0.0)),
        ];
        let cp = pattern(
            vec![
                crease(0, CreaseType::Mountain, (0.0, 0.0), (1.0, 0.0)),
                crease(1, CreaseType::Mountain, (0.0, 0.0), (0.0, 1.0)),
            ],
            faces,
        );
        let report = validate_vertex(&cp);
        assert!(report.issues.is_empty(), "issues = {:?}", report.issues);
    }

    #[test]
    fn single_ray_vertices_are_ignored() {
        // 只有一条折痕的端点不构成折叠顶点，不报 Maekawa。
        let cp = pattern(
            vec![crease(0, CreaseType::Mountain, (0.0, 0.0), (1.0, 0.0))],
            Vec::new(),
        );
        let report = validate_vertex(&cp);
        assert!(report.issues.is_empty());
        assert!(report.notes.is_empty());
    }

    #[test]
    fn crease_passing_through_vertex_counts_two_rays() {
        // 横折痕穿过原点（2 条射线）+ 竖折痕穿过原点（2 条射线）→ 十字，2 山 2 谷违反 Maekawa。
        let cp = pattern(
            vec![
                crease(0, CreaseType::Mountain, (-1.0, 0.0), (1.0, 0.0)),
                crease(1, CreaseType::Valley, (0.0, -1.0), (0.0, 1.0)),
                // 让原点成为另一条折痕的端点，从而进入候选人顶点集合。
                crease(2, CreaseType::Mountain, (0.0, 0.0), (-1.0, 0.0)),
            ],
            full_plane_faces(),
        );
        let report = validate_vertex(&cp);
        // 原点：折痕 #0 穿过（2 条射线）、#1 穿过（2 条射线）、#2 端点（1 条射线）。
        assert!(
            report
                .issues
                .iter()
                .any(|i| i.vertex == Vec2 { x: 0.0, y: 0.0 }
                    && matches!(i.kind, ValidationIssueKind::Maekawa { .. })),
            "issues = {:?}",
            report.issues
        );
    }
}
