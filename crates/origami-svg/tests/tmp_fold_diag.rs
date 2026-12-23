use origami_core::types::{Crease, CreasePattern, CreaseType, Face, Mat4, SolveParams, Step, Vec3};
use std::collections::HashMap;

fn v3(x: f32, y: f32) -> Vec3 {
    Vec3 { x, y, z: 0.0 }
}

fn face(id: i32, a: (f32, f32), b: (f32, f32), c: (f32, f32)) -> Face {
    Face {
        id,
        vertices: [v3(a.0, a.1), v3(b.0, b.1), v3(c.0, c.1)],
        crease_ids: Vec::new(),
        decor_ids: Vec::new(),
    }
}

fn crease(id: i32, ct: CreaseType, a: (f32, f32), b: (f32, f32), val: f32) -> Crease {
    Crease {
        id,
        crease_type: ct,
        a: v3(a.0, a.1),
        b: v3(b.0, b.1),
        steps: vec![Step { step_no: 1, value: val, angle_deg: val.abs() * 180.0 }],
    }
}

fn tp(m: &Mat4, v: Vec3) -> Vec3 {
    Vec3 {
        x: m.m[0][0] * v.x + m.m[0][1] * v.y + m.m[0][2] * v.z + m.m[0][3],
        y: m.m[1][0] * v.x + m.m[1][1] * v.y + m.m[1][2] * v.z + m.m[1][3],
        z: m.m[2][0] * v.x + m.m[2][1] * v.y + m.m[2][2] * v.z + m.m[2][3],
    }
}

/// 4 个正方形面板围成的十字顶点（原点），4 条折痕沿 ±x / ±y。
fn cross_pattern(angles: [f32; 4]) -> CreasePattern {
    // 面板：右上 (0,0)-(1,0)-(1,1)/(0,0)-(1,1)-(0,1)；左上；左下；右下
    let faces = vec![
        face(0, (0.0, 0.0), (1.0, 0.0), (1.0, 1.0)),
        face(1, (0.0, 0.0), (1.0, 1.0), (0.0, 1.0)),
        face(2, (0.0, 0.0), (0.0, 1.0), (-1.0, 1.0)),
        face(3, (0.0, 0.0), (-1.0, 1.0), (-1.0, 0.0)),
        face(4, (0.0, 0.0), (-1.0, 0.0), (-1.0, -1.0)),
        face(5, (0.0, 0.0), (-1.0, -1.0), (0.0, -1.0)),
        face(6, (0.0, 0.0), (0.0, -1.0), (1.0, -1.0)),
        face(7, (0.0, 0.0), (1.0, -1.0), (1.0, 0.0)),
    ];
    // 折痕：+x, +y, -x, -y（都为 valley/正角或按传入符号）
    let creases = vec![
        crease(0, CreaseType::Valley, (0.0, 0.0), (1.0, 0.0), angles[0] / 180.0),
        crease(1, CreaseType::Valley, (0.0, 0.0), (0.0, 1.0), angles[1] / 180.0),
        crease(2, CreaseType::Valley, (0.0, 0.0), (-1.0, 0.0), angles[2] / 180.0),
        crease(3, CreaseType::Valley, (0.0, 0.0), (0.0, -1.0), angles[3] / 180.0),
    ];
    CreasePattern {
        faces,
        creases,
        cuts: Vec::new(),
        decorations: Vec::new(),
        vertex_count: 9,
        n: 1,
    }
}

#[test]
fn diag_cross() {
    for angles in [
        [90.0, 90.0, 90.0, 90.0],
        [90.0, 180.0, 90.0, 90.0],
        [180.0, 90.0, 90.0, 90.0],
        [90.0, -90.0, 90.0, 90.0],
    ] {
        let cp = cross_pattern(angles);
        let st = origami_core::state_at(
            &cp,
            SolveParams {
                p: 1.0,
                thickness: 0.0,
                base_face: None,
            },
        );
        // 检查所有面片绕原点的相邻边是否在折叠后重合：原点邻边端点 (1,0),(0,1),(-1,0),(0,-1)
        // 面板面片法向（按面片两个边向量叉积），比较每个折痕两侧面片实际夹角。
        let normal = |id: i32| -> Vec3 {
            // 用面片局部坐标经变换后的两个边向量
            let f = match id {
                0 => (v3(0.0, 0.0), v3(1.0, 0.0), v3(1.0, 1.0)),
                1 => (v3(0.0, 0.0), v3(1.0, 1.0), v3(0.0, 1.0)),
                2 => (v3(0.0, 0.0), v3(0.0, 1.0), v3(-1.0, 1.0)),
                3 => (v3(0.0, 0.0), v3(-1.0, 1.0), v3(-1.0, 0.0)),
                4 => (v3(0.0, 0.0), v3(-1.0, 0.0), v3(-1.0, -1.0)),
                5 => (v3(0.0, 0.0), v3(-1.0, -1.0), v3(0.0, -1.0)),
                6 => (v3(0.0, 0.0), v3(0.0, -1.0), v3(1.0, -1.0)),
                _ => (v3(0.0, 0.0), v3(1.0, -1.0), v3(1.0, 0.0)),
            };
            let m = &st.face_transforms[&id];
            let a = tp(m, f.0);
            let b = tp(m, f.1);
            let c = tp(m, f.2);
            let u = (b.x - a.x, b.y - a.y, b.z - a.z);
            let w = (c.x - a.x, c.y - a.y, c.z - a.z);
            let n = (u.1 * w.2 - u.2 * w.1, u.2 * w.0 - u.0 * w.2, u.0 * w.1 - u.1 * w.0);
            let len = (n.0 * n.0 + n.1 * n.1 + n.2 * n.2).sqrt().max(1e-9);
            Vec3 { x: n.0 / len, y: n.1 / len, z: n.2 / len }
        };
        // 折痕 0 (+x)：两侧面片 face0 / face7；折痕 1 (+y)：face1 / face2；
        // 折痕 2 (-x)：face3 / face4；折痕 3 (-y)：face5 / face6。
        let pairs = [(0, 7), (1, 2), (3, 4), (5, 6)];
        let mut implied = [0.0f32; 4];
        for (i, &(a_id, b_id)) in pairs.iter().enumerate() {
            let n1 = normal(a_id);
            let n2 = normal(b_id);
            let dot = (n1.x * n2.x + n1.y * n2.y + n1.z * n2.z).clamp(-1.0, 1.0);
            implied[i] = dot.acos().to_degrees();
        }
        println!("angles={angles:?} implied={:?}", implied);
        let _ = HashMap::<i32, i32>::new();
    }
}
