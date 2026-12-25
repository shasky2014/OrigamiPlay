use origami_core::{state_at, types::SolveParams};

#[test]
fn cube_step_two_keeps_folded_triangle_behind_outer_face() {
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

    assert!(
        state.face_orders[&14] > state.face_orders[&13],
        "the folded-in triangle #13 must remain behind outer triangle #14; orders: {:?}",
        state.face_orders
    );
}
