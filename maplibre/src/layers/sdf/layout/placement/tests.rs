use cgmath::Matrix4;

use super::*;
use crate::{
    coords::{LatLon, WorldCoords, Zoom, ZoomLevel},
    projection::{ProjectionSpecification, ProjectionType},
    render::{
        camera::EyeFrustum,
        projection::projection_data_for_view,
        view_state::{ExternalAnchor, ExternalView, NavigationMode, SymbolUp},
    },
    style::{layer::SymbolPaint, Style},
    window::PhysicalSize,
};

#[test]
fn free_camera_symbols_keep_their_pixel_size_at_nearby_visible_anchors() {
    let style = Style::from_document(crate::style::StyleDocument {
        projection: Some(ProjectionSpecification {
            projection_type: ProjectionType::VerticalPerspective,
        }),
        ..Default::default()
    });
    let mut view = ViewState::new(
        PhysicalSize::new(800, 600).expect("viewport"),
        WorldCoords::from_lat_lon(LatLon::new(0.0, 0.0), Zoom::new(3.0)),
        Zoom::new(3.0),
        cgmath::Deg(0.0),
        cgmath::Deg(36.869_897_645_844_02),
    );
    view.set_max_pitch(cgmath::Deg(85.0));
    view.camera_mut().set_pitch(cgmath::Deg(75.0));
    view.set_globe_orbits_center(true);
    view.set_navigation_mode(
        NavigationMode::FreeGlobe,
        &ProjectionType::VerticalPerspective,
    )
    .expect("free camera");
    let projection = projection_data_for_view(&style, &view).expect("projection");
    assert_eq!(projection.globe_circle[2], 1.0);
    assert_eq!(projection.symbol_turn, 0.0);
    let mut uniforms = SymbolUniforms::new(&SymbolPaint::default(), 3.0, [1, 1]);
    uniforms.icon_layout = [0.0; 4];
    uniforms.placement[1] = 0.0;
    let part = SymbolBounds {
        bounds: [-12.0, -12.0, 12.0, 12.0],
        height: 0.0,
        angle: 0.0,
        text: false,
    };
    let coords = WorldTileCoords {
        x: 0,
        y: 0,
        z: ZoomLevel::new(0),
    };
    let mut visible = 0;
    let mut greatest_depth_ratio = 0.0_f64;
    for y in (1536..3072).step_by(16) {
        let anchor = [2048.0, f64::from(y)];
        let placement = Placement {
            coords,
            anchor,
            elevation: 0.0,
            anchor_clip: None,
            view: &view,
            projection: &projection,
            projector: None,
            uniforms: &uniforms,
        };
        if let Some(bounds) = placement.bounds(&part) {
            if bounds[0] < 0.0 || bounds[2] > 800.0 || bounds[1] < 0.0 || bounds[3] > 600.0 {
                continue;
            }
            let clip = project(coords, anchor, 0.0, &view, &projection).expect("visible anchor");
            greatest_depth_ratio =
                greatest_depth_ratio.max(f64::from(projection.center_clip_w) / clip.w);
            assert!((bounds[2] - bounds[0] - 24.0).abs() < 1e-6);
            assert!((bounds[3] - bounds[1] - 24.0).abs() < 1e-6);
            visible += 1;
        }
    }
    assert!(visible > 2);
    assert!(
        greatest_depth_ratio > 1.2,
        "nearby anchors reproduce depth amplification: {greatest_depth_ratio}"
    );
}

#[test]
fn free_symbol_scale_survives_precise_globe_projection_without_changing_world_up() {
    let style = Style::from_document(crate::style::StyleDocument {
        projection: Some(ProjectionSpecification {
            projection_type: ProjectionType::VerticalPerspective,
        }),
        ..Default::default()
    });
    for zoom in [3.0, 14.0] {
        let mut view = ViewState::new(
            PhysicalSize::new(800, 600).expect("viewport"),
            WorldCoords::from_lat_lon(LatLon::new(0.0, 0.0), Zoom::new(zoom)),
            Zoom::new(zoom),
            cgmath::Deg(0.0),
            cgmath::Deg(36.869_897_645_844_02),
        );
        let normal = projection_data_for_view(&style, &view).expect("normal projection");
        assert_eq!(normal.globe_circle[2], 0.0);
        view.set_navigation_mode(
            NavigationMode::FreeGlobe,
            &ProjectionType::VerticalPerspective,
        )
        .expect("free camera");
        let free = projection_data_for_view(&style, &view).expect("free projection");
        assert_eq!(free.globe_circle[2], 1.0);
        assert_eq!(free.symbol_turn, 0.0);
        view.set_navigation_mode(
            NavigationMode::Constrained,
            &ProjectionType::VerticalPerspective,
        )
        .expect("constrained camera");
        assert_eq!(
            projection_data_for_view(&style, &view)
                .expect("restored projection")
                .globe_circle[2],
            0.0
        );
    }
}

#[test]
fn polar_camera_pan_preserves_globe_label_tile_unit_scale() {
    let style = Style::from_document(crate::style::StyleDocument {
        projection: Some(ProjectionSpecification {
            projection_type: ProjectionType::Globe,
        }),
        ..Default::default()
    });
    let make_view = |center_lat: f64| {
        let zoom = 2.0 + center_lat.to_radians().cos().log2();
        ViewState::new(
            PhysicalSize::new(800, 600).expect("viewport"),
            WorldCoords::from_lat_lon(LatLon::new(center_lat, 60.0), Zoom::new(zoom)),
            Zoom::new(zoom),
            cgmath::Deg(0.0),
            cgmath::Deg(36.869_897_645_844_02),
        )
    };
    let uniforms = SymbolUniforms::new(&SymbolPaint::default(), 2.0, [1, 1]);
    let coords = WorldTileCoords {
        x: 1,
        y: 0,
        z: ZoomLevel::new(1),
    };
    // Anchor near the Arctic Circle (~66.56N).
    let anchor = [2048.0, 2248.0];

    let equator_view = make_view(0.0);
    let equator_proj = projection_data_for_view(&style, &equator_view).expect("equator projection");
    let equator_units = Placement {
        coords,
        anchor,
        elevation: 0.0,
        anchor_clip: None,
        view: &equator_view,
        projection: &equator_proj,
        projector: None,
        uniforms: &uniforms,
    }
    .tile_units();

    for polar_lat in [60.0, 75.0, 84.0] {
        let polar_view = make_view(polar_lat);
        let polar_proj = projection_data_for_view(&style, &polar_view).expect("polar projection");
        let polar_units = Placement {
            coords,
            anchor,
            elevation: 0.0,
            anchor_clip: None,
            view: &polar_view,
            projection: &polar_proj,
            projector: None,
            uniforms: &uniforms,
        }
        .tile_units();
        let ratio = polar_units / equator_units;
        assert!(
            (ratio - 1.0).abs() < 1e-4,
            "polar pan to {polar_lat}N scaled label tile units by {ratio}"
        );
    }
}

#[test]
fn viewport_aligned_bounds_reject_behind_camera_and_past_far_plane_anchors() {
    let style = Style::default();
    let zoom = Zoom::new(14.0);
    let mut view = ViewState::new(
        PhysicalSize::new(800, 600).expect("viewport"),
        WorldCoords::from_lat_lon(LatLon::new(40.7, -74.0), zoom),
        zoom,
        cgmath::Deg(0.0),
        cgmath::Deg(36.869_897_645_844_02),
    );
    view.set_max_pitch(cgmath::Deg(85.0));
    view.camera_mut().set_pitch(cgmath::Deg(68.0));
    let projection = projection_data_for_view(&style, &view).expect("projection");
    let mut uniforms = SymbolUniforms::new(&SymbolPaint::default(), 14.0, [1, 1]);
    uniforms.text_layout = [0.0; 4];
    let part = SymbolBounds {
        bounds: [-10.0, -10.0, 10.0, 10.0],
        height: 0.0,
        angle: 0.0,
        text: true,
    };
    let coords = WorldTileCoords {
        x: 0,
        y: 0,
        z: ZoomLevel::new(14),
    };
    let check_clip = |clip| {
        Placement {
            coords,
            anchor: [2048.0, 2048.0],
            elevation: 0.0,
            anchor_clip: Some((0.0, clip)),
            view: &view,
            projection: &projection,
            projector: None,
            uniforms: &uniforms,
        }
        .bounds(&part)
    };

    assert!(check_clip(cgmath::Vector4::new(0.0, 0.0, 0.5, 1.0)).is_some());
    assert!(check_clip(cgmath::Vector4::new(0.0, 0.0, -0.01, 1.0)).is_none());
    assert!(check_clip(cgmath::Vector4::new(0.0, 0.0, 1.01, 1.0)).is_none());
    assert!(check_clip(cgmath::Vector4::new(0.0, 0.0, 0.5, -1.0)).is_none());
}

/// The turn of a view's symbols is what the projection makes of a post that stands in the
/// middle of the eye's sight, on the flat map and on the globe.
#[test]
fn symbols_stand_the_way_a_post_in_the_middle_of_the_sight_does() {
    let coords = WorldTileCoords {
        x: 4824,
        y: 6160,
        z: ZoomLevel::new(14),
    };
    let middle = |tile: i32| (f64::from(tile) + 0.5) / 2_f64.powi(14);
    let north = std::f64::consts::PI * (1.0 - 2.0 * middle(coords.y));
    let anchor = ExternalAnchor {
        position: LatLon::new(
            north.sinh().atan().to_degrees(),
            middle(coords.x) * 360.0 - 180.0,
        ),
        altitude_meters: 0.0,
    };
    for projection_type in [
        ProjectionType::Mercator,
        ProjectionType::VerticalPerspective,
    ] {
        let style = Style::from_document(crate::style::StyleDocument {
            projection: Some(ProjectionSpecification {
                projection_type: projection_type.clone(),
            }),
            ..Default::default()
        });
        for (tilt, roll) in [20.0, 56.0, 80.0]
            .into_iter()
            .flat_map(|tilt| [-120.0, 0.0, 30.0, 90.0].map(|roll| (tilt, roll)))
        {
            let zoom = Zoom::new(14.0);
            let mut view = ViewState::new(
                PhysicalSize::new(800, 600).expect("viewport"),
                WorldCoords::from_lat_lon(anchor.position, zoom),
                zoom,
                cgmath::Deg(0.0),
                cgmath::Deg(36.869_897_645_844_02),
            );
            let external = ExternalView {
                anchor,
                view: Matrix4::from_angle_z(cgmath::Deg(-roll))
                    * Matrix4::from_translation(cgmath::Vector3::new(0.0, 0.0, -2000.0))
                    * Matrix4::from_angle_x(cgmath::Deg(-tilt)),
                frustum: EyeFrustum::symmetric(cgmath::Rad(1.0), 800.0 / 600.0, 1.0, 1e6),
                symbol_up: SymbolUp::Ground,
            };
            view.set_external_view(external, &projection_type)
                .expect("external view");
            let projection = projection_data_for_view(&style, &view).expect("projection");
            let [foot, top] = [0.0, 100.0].map(|height| {
                let clip = project(coords, [2048.0, 2048.0], height, &view, &projection)
                    .expect("a post in sight");
                [clip.x / clip.w * 800.0, clip.y / clip.w * 600.0]
            });
            let leans = (top[0] - foot[0]).atan2(top[1] - foot[1]);
            assert!(
                (leans - f64::from(projection.symbol_turn)).abs() < 1e-3,
                "a post leans {leans} and symbols {} at {tilt}, {roll} on {projection_type:?}",
                projection.symbol_turn
            );
        }
    }
}
