//! How words stand in the two pictures of a map that hangs in front of a viewer.
use super::*;
use crate::{
    coords::LatLon,
    projection::{ProjectionSpecification, ProjectionType},
    render::{
        view_state::{ExternalAnchor, SymbolUp},
        xr::{
            near_map::{face_up, Eye, Pose, OPENING},
            EyeTarget, XrEye, XrFrame,
        },
    },
};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// The place of the fixture's symbol, which stays in the middle of the pictures.
const SYMBOL: ExternalAnchor = ExternalAnchor {
    position: LatLon {
        latitude: -0.043_945_308_19,
        longitude: 0.043_945_312_5,
    },
    altitude_meters: 1200.0,
};

/// The pictures of `eyes`, drawn in one frame, each into its own texture.
fn pictures(
    map: &mut HeadlessMap,
    pose: Pose,
    eyes: &[Eye],
    symbol_up: SymbolUp,
) -> TestResult<Vec<Vec<u8>>> {
    let format = map.head_texture().ok_or("no texture")?.format();
    let targets: Vec<_> = eyes
        .iter()
        .map(|_| {
            map.device().create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width: SIZE,
                    height: SIZE,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            })
        })
        .collect();
    map.run_xr_frame(XrFrame {
        opaque_environment: true,
        timestamp: std::time::Duration::ZERO,
        placement: pose.placement(SYMBOL, 3000.0, symbol_up),
        eyes: eyes
            .iter()
            .zip(&targets)
            .map(|(eye, target)| XrEye {
                world_from_eye: eye.world_from_eye,
                frustum: eye.frustum,
                target: EyeTarget {
                    color: Some(target.create_view(&Default::default())),
                    depth: None,
                },
            })
            .collect(),
        request_overscan: 1.0,
        prefetch: None,
    })?;
    targets
        .iter()
        .map(|target| {
            Ok(crate::headless::map::readback::read_blocking(
                map,
                target,
                wgpu::TextureAspect::All,
            )?)
        })
        .collect()
}

/// The way from the word to the icon beside it, clockwise from the picture's right in
/// degrees: unlike the word's axis it tells upright from upside down.
fn word_to_icon(picture: &[u8]) -> TestResult<f64> {
    let middle = |is_mine: fn(&[u8; 4]) -> bool| -> TestResult<[f64; 2]> {
        let mine: Vec<_> = picture
            .as_chunks::<4>()
            .0
            .iter()
            .enumerate()
            .filter(|(_, pixel)| is_mine(pixel))
            .map(|(index, _)| [index % SIZE as usize, index / SIZE as usize])
            .collect();
        if mine.len() < 70 {
            return Err(format!("only {} pixels", mine.len()).into());
        }
        let mean =
            |axis: usize| mine.iter().map(|at| at[axis] as f64).sum::<f64>() / mine.len() as f64;
        Ok([mean(0), mean(1)])
    };
    let word = middle(|[r, g, b, _]| *r > 150 && *g < 100 && *b < 100)?;
    let icon = middle(|[r, g, b, _]| *g > 150 && *r < 100 && *b < 100)?;
    Ok((icon[1] - word[1]).atan2(icon[0] - word[0]).to_degrees())
}

#[test]
fn the_words_of_a_near_map_are_drawn_like_a_line_to_its_top() -> TestResult {
    futures::executor::block_on(async {
        for projection_type in [
            ProjectionType::Mercator,
            ProjectionType::VerticalPerspective,
        ] {
            let mut style = style(0.0, "ground");
            style.projection = Some(ProjectionSpecification {
                projection_type: projection_type.clone(),
            });
            let layers = layers(&style);
            let mut map = fixture_map(style, layers, 1).await;
            // The symbol as it is drawn when it stands along the picture's own up.
            let eyes = OPENING.eyes();
            let along_picture = eyes[0].world_from_eye.y.truncate();
            let level = pictures(
                &mut map,
                OPENING,
                &eyes[..1],
                SymbolUp::Toward(along_picture),
            )?;
            let level = word_to_icon(&level[0])?;
            for pose in [
                OPENING,
                Pose {
                    moved: [0.0, 0.1],
                    ..OPENING
                },
                Pose {
                    moved: [0.1, 0.0],
                    ..OPENING
                },
                Pose {
                    tilt: -10.0,
                    ..OPENING
                },
                Pose {
                    twist: 90.0,
                    ..OPENING
                },
                Pose {
                    tilt: 30.0,
                    roll: 20.0,
                    ..OPENING
                },
                Pose {
                    tilt: 45.0,
                    roll: -20.0,
                    at_map: false,
                    ..OPENING
                },
            ] {
                let eyes = pose.eyes();
                let pictures = pictures(&mut map, pose, &eyes, SymbolUp::Toward(face_up()))?;
                for (picture, eye) in pictures.iter().zip(&eyes) {
                    let turned = word_to_icon(picture)? - level;
                    let line = eye.line(face_up());
                    let apart = (turned - line + 180.0).rem_euclid(360.0) - 180.0;
                    assert!(
                        apart.abs() < 1.5,
                        "turned by {turned}, a line by {line}, {pose:?} on {projection_type:?}"
                    );
                }
            }
        }
        Ok(())
    })
}
