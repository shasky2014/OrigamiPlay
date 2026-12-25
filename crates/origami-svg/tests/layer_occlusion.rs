use origami_core::{
    state_at,
    types::{FoldState, SolveParams, Vec3},
};

fn transformed_vertices(
    cp: &origami_core::types::CreasePattern,
    state: &FoldState,
    id: i32,
) -> [Vec3; 3] {
    let face = cp.faces.iter().find(|face| face.id == id).unwrap();
    let m = state.face_transforms[&id];
    face.vertices.map(|p| Vec3 {
        x: m.m[0][0] * p.x + m.m[0][1] * p.y + m.m[0][2] * p.z + m.m[0][3],
        y: m.m[1][0] * p.x + m.m[1][1] * p.y + m.m[1][2] * p.z + m.m[1][3],
        z: m.m[2][0] * p.x + m.m[2][1] * p.y + m.m[2][2] * p.z + m.m[2][3],
    })
}

fn same_triangle(a: [Vec3; 3], b: [Vec3; 3]) -> bool {
    let mut matched = [false; 3];
    for point in a {
        let Some(index) = b.iter().enumerate().find_map(|(index, other)| {
            (!matched[index]
                && (point.x - other.x).abs() < 1e-3
                && (point.y - other.y).abs() < 1e-3
                && (point.z - other.z).abs() < 1e-3)
                .then_some(index)
        }) else {
            return false;
        };
        matched[index] = true;
    }
    true
}

#[test]
fn cube_step_two_orders_all_three_coincident_triangles() {
    let (cp, _) = origami_svg::parse_svg(include_bytes!("../../../demos/cube_01.svg"))
        .expect("cube_01.svg should parse")
        .value;
    let state = state_at(
        &cp,
        SolveParams {
            p: 2.0,
            thickness: 0.0,
            base_face: Some(31),
        },
    );
    let triangles = [12, 13, 14].map(|id| transformed_vertices(&cp, &state, id));
    assert!(same_triangle(triangles[0], triangles[1]));
    assert!(same_triangle(triangles[0], triangles[2]));

    assert!(
        state.face_orders[&12] > state.face_orders[&13]
            && state.face_orders[&13] > state.face_orders[&14],
        "the coincident faces need a consistent three-layer order; orders: {:?}",
        state.face_orders
    );
}
