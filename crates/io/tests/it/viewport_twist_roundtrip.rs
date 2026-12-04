//! WHIQ item 30: a layout viewport's view twist (DXF VIEWPORT group 51) is read and saved back, its
//! centre in display coordinates turned by the twist (upstream 212f6cc9, f7494840, 4c61c3c8).

use cadcraft_doc::{Common, Drawing, EntityKind, Space, Viewport};
use cadcraft_geom::{Vec2, Vec3};

#[test]
fn a_twisted_viewport_survives_a_dxf_round_trip() {
    let mut d = Drawing::new_imperial();
    let vp = Viewport {
        center: Vec3::new(5.0, 4.0, 0.0),
        width: 8.0,
        height: 6.0,
        view_center: Vec2::new(250.0, -40.0),
        view_height: 12.0,
        id: 2,
        twist: 30f64.to_radians(),
        ..Viewport::default()
    };
    d.add(&Space::Paper("Layout1".into()), Common::default(), EntityKind::Viewport(vp)).unwrap();
    let text = cadcraft_io::write_dxf(&d);
    let back = cadcraft_io::read(text.as_bytes(), "t.dxf").unwrap();
    let vp = back
        .layouts
        .iter()
        .flat_map(|l| l.entities.iter())
        .find_map(|e| match &e.kind {
            EntityKind::Viewport(v) if v.id == 2 => Some(v.clone()),
            _ => None,
        })
        .expect("the viewport");
    assert!((vp.twist.to_degrees() - 30.0).abs() < 1e-9, "{}", vp.twist.to_degrees());
    assert!((vp.view_center - Vec2::new(250.0, -40.0)).len() < 1e-6, "{:?}", vp.view_center);
}
