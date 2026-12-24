//! How words stand in the picture of a host's eye that rolls about its line of sight.
use cgmath::{Deg, Matrix4, Rad, SquareMatrix, Vector3, Vector4};

use super::*;
use crate::{
    coords::LatLon,
    projection::{ProjectionSpecification, ProjectionType},
    render::{
        camera::EyeFrustum,
        view_state::{ExternalAnchor, SymbolUp},
        xr::{EyeTarget, ScenePlacement, XrEye, XrFrame},
    },
};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// The place of the fixture's word.
const WORD: ExternalAnchor = ExternalAnchor {
    position: LatLon {
        latitude: -0.043_945_308_19,
        longitude: 0.043_945_312_5,
    },
    altitude_meters: 1200.0,
};

/// The picture of an eye half a kilometre from `place`, which stays in the middle: first
/// tilted by `tilt` from straight down, then rolled by `roll`, both in degrees.
fn seen(
    map: &mut HeadlessMap,
    place: ExternalAnchor,
    [tilt, roll]: [f64; 2],
) -> TestResult<Vec<u8>> {
    show(
        map,
        place,
        Matrix4::from_angle_x(Deg(tilt))
            * Matrix4::from_translation(Vector3::new(0.0, 0.0, 500.0))
            * Matrix4::from_angle_z(Deg(roll)),
    )
}

/// The picture of `eye`, given in metres east, north and up of `place`.
fn show(map: &mut HeadlessMap, place: ExternalAnchor, eye: Matrix4<f64>) -> TestResult<Vec<u8>> {
    map.run_xr_frame(XrFrame {
        opaque_environment: true,
        timestamp: std::time::Duration::ZERO,
        placement: ScenePlacement {
            anchor: place,
            world_from_scene: Matrix4::identity(),
            symbol_up: SymbolUp::Ground,
        },
        eyes: vec![XrEye {
            world_from_eye: eye,
            frustum: EyeFrustum::symmetric(Rad(1.4), 1.0, 0.05, 1e8),
            target: EyeTarget::default(),
        }],
        request_overscan: 1.0,
        prefetch: None,
    })?;
    Ok(read_blocking(map))
}

/// Where the picture shows the colour of the words.
fn word_pixels(pixels: &[u8]) -> Vec<[usize; 2]> {
    let side = SIZE as usize;
    pixels
        .as_chunks::<4>()
        .0
        .iter()
        .enumerate()
        .filter(|(_, [r, g, b, _])| *r > 150 && *g < 100 && *b < 100)
        .map(|(index, _)| [index % side, index / side])
        .collect()
}

/// The share of the words' pixels that `rolled` does not have where `level` has them after
/// `quarters` quarter turns clockwise, as an eye sees the ground that rolls the other way.
fn moved_against_the_ground(level: &[u8], rolled: &[u8], quarters: usize) -> f64 {
    let last = SIZE as usize - 1;
    let turned = (0..quarters).fold(word_pixels(level), |pixels, _| {
        pixels.into_iter().map(|[x, y]| [last - y, x]).collect()
    });
    let rolled: std::collections::BTreeSet<_> = word_pixels(rolled).into_iter().collect();
    assert!(turned.len() > 70, "no word: {} pixels", turned.len());
    let missing = turned.iter().filter(|at| !rolled.contains(*at)).count();
    missing as f64 / turned.len() as f64
}

/// How far a word leans clockwise, in degrees between -90 and 90: the long axis of its
/// pixels.
fn lean(word: &[[usize; 2]]) -> f64 {
    let count = word.len() as f64;
    let mean = |axis: usize| word.iter().map(|at| at[axis] as f64).sum::<f64>() / count;
    let middle = [mean(0), mean(1)];
    let spread = |a: usize, b: usize| {
        word.iter()
            .map(|at| (at[a] as f64 - middle[a]) * (at[b] as f64 - middle[b]))
            .sum::<f64>()
    };
    (0.5 * (2.0 * spread(0, 1)).atan2(spread(0, 0) - spread(1, 1))).to_degrees()
}

fn on(mut style: Style, projection_type: ProjectionType) -> Style {
    style.projection = Some(ProjectionSpecification { projection_type });
    style
}

const PROJECTIONS: [fn() -> ProjectionType; 2] = [
    || ProjectionType::Mercator,
    || ProjectionType::VerticalPerspective,
];

/// Rolling the head turns the picture of the ground, and the words with it.
#[test]
fn a_word_keeps_its_place_on_the_ground_when_a_tilted_eye_rolls() -> TestResult {
    futures::executor::block_on(async {
        for projection in PROJECTIONS {
            let style = on(style(0.0, "ground"), projection());
            let layers = layers(&style);
            let mut map = fixture_map(style, layers, 1).await;
            let mut moved = Vec::new();
            for tilt in [20.0, 45.0, 54.0, 56.0, 70.0] {
                let level = seen(&mut map, WORD, [tilt, 0.0])?;
                let rolled = seen(&mut map, WORD, [tilt, 90.0])?;
                moved.push((tilt, moved_against_the_ground(&level, &rolled, 1)));
            }
            assert!(
                moved.iter().all(|(_, share)| *share < 0.1),
                "tilt and share of the word that moved on {:?}: {moved:?}",
                projection()
            );
        }
        Ok(())
    })
}

/// Between the straight-down view, where a word stands along the screen, and the tilted one,
/// where it stands along the ground, it turns little by little.
#[test]
fn a_word_turns_little_by_little_as_a_rolled_eye_tilts() -> TestResult {
    futures::executor::block_on(async {
        for projection in PROJECTIONS {
            let style = on(style(0.0, "ground"), projection());
            let layers = layers(&style);
            let mut map = fixture_map(style, layers, 1).await;
            let mut leans = Vec::new();
            for tilt in (0..=80).step_by(2) {
                let picture = seen(&mut map, WORD, [f64::from(tilt), 60.0])?;
                leans.push(lean(&word_pixels(&picture)));
            }
            let steps = leans.iter().zip(leans.iter().skip(1));
            let widest = steps.map(|(a, b)| (b - a).abs()).fold(0.0, f64::max);
            // Nine degrees for two of tilt, and the pixels of the word's edge.
            assert!(
                widest < 11.0,
                "{widest} in one step on {:?}: {leans:?}",
                projection()
            );
            let turned = leans
                .last()
                .zip(leans.first())
                .map(|(end, start)| end - start);
            assert!(
                turned.is_some_and(|turned| (turned - 60.0).abs() < 4.0),
                "turned by {turned:?} in all on {:?}",
                projection()
            );
        }
        Ok(())
    })
}

/// Every word of a picture stands alike, those in its corners too: with the screen straight
/// down, and with the ground once the eye is tilted. None leans away from the place under
/// the eye.
#[test]
fn all_words_of_a_picture_stand_alike() -> TestResult {
    futures::executor::block_on(async {
        for projection in PROJECTIONS {
            let mut upright = None;
            for (tilt, roll) in [0.0, 5.0, 45.0, 80.0]
                .into_iter()
                .flat_map(|tilt| [0.0, 30.0, 60.0, 90.0].map(|roll| (tilt, roll)))
            {
                let picture = picture_with_words_all_over(projection(), [tilt, roll]).await?;
                let leans: Vec<_> = words_apart(&word_pixels(&picture))
                    .iter()
                    .map(|word| lean(word))
                    .collect();
                assert!(leans.len() > 2, "{leans:?} at {tilt}, {roll}");
                let upright = *upright.get_or_insert(leans[0]);
                let turn = match tilt {
                    0.0 => 0.0,
                    // Between the two the first word tells it for the others.
                    5.0 => leans[0] - upright,
                    _ => roll,
                };
                assert!(
                    leans.iter().all(|lean| apart(*lean, upright + turn) < 3.0),
                    "{leans:?} at a tilt of {tilt} and a roll of {roll} on {:?}, {} expected",
                    projection(),
                    upright + turn
                );
            }
        }
        Ok(())
    })
}

/// The angle between two axes, in degrees.
fn apart(a: f64, b: f64) -> f64 {
    let turned = (a - b).rem_euclid(180.0);
    turned.min(180.0 - turned)
}

/// The picture of an eye half a kilometre up, with words in its middle, along its edges and
/// in its corners wherever it shows ground.
async fn picture_with_words_all_over(
    projection: ProjectionType,
    [tilt, roll]: [f64; 2],
) -> TestResult<Vec<u8>> {
    const HEIGHT: f64 = 500.0;
    let mut style = on(style(0.0, "ground"), projection);
    if let Some(LayerPaint::Symbol(paint)) = style
        .layers
        .get_mut(2)
        .and_then(|layer| layer.paint.as_mut())
    {
        paint.properties.remove("icon-image");
    }
    let eye = Matrix4::from_angle_x(Deg(tilt)) * Matrix4::from_angle_z(Deg(roll));
    // A tile of zoom 12 at the equator is 9.8 km wide.
    let units_per_metre = 4096.0 / 9_784.0;
    let places: Vec<_> = [-0.65, 0.0, 0.65]
        .into_iter()
        .flat_map(|x| [-0.7, 0.0, 0.7].map(|y| eye * Vector4::new(x, y, -1.0, 0.0)))
        .filter(|sight| sight.z < -0.15)
        .map(|sight| [sight.x, -sight.y].map(|part| part * HEIGHT / -sight.z))
        .map(|at| at.map(|metres| 2048.0 + metres * units_per_metre))
        .collect();
    let layers = layers_at(&style, atlas(), &places);
    let mut map = fixture_map(style, layers, 1).await;
    show(
        &mut map,
        WORD,
        Matrix4::from_translation(Vector3::new(0.0, 0.0, HEIGHT)) * eye,
    )
}

/// The pixels of each word, told apart by the room between them, which is wider than that
/// between the letters of one.
fn words_apart(pixels: &[[usize; 2]]) -> Vec<Vec<[usize; 2]>> {
    let mut words: Vec<Vec<[usize; 2]>> = Vec::new();
    for at in pixels {
        let near = |word: &Vec<[usize; 2]>| {
            word.iter()
                .any(|other| other[0].abs_diff(at[0]) + other[1].abs_diff(at[1]) < 14)
        };
        let (joined, others): (Vec<_>, Vec<_>) = words.into_iter().partition(near);
        let mut word: Vec<_> = joined.into_iter().flatten().collect();
        word.push(*at);
        words = others;
        words.push(word);
    }
    words
}

/// The name of a road reads from left to right for a reader who stands on the ground, not for
/// one whose head is upside down.
#[test]
fn a_road_name_does_not_turn_round_when_the_eye_does() -> TestResult {
    futures::executor::block_on(async {
        // The middle of the road.
        let place = ExternalAnchor {
            position: LatLon::new(-0.021_457_671, 0.043_988_227),
            altitude_meters: 0.0,
        };
        // Letters that lie on the ground are seen smaller, and from the side.
        for (rotation, pitch, size) in [
            ("map", "map", 200),
            ("map", "viewport", 48),
            ("viewport", "viewport", 48),
            ("viewport-glyph", "viewport", 48),
        ] {
            let style = line_labels::line_style(serde_json::json!({
                "text-rotation-alignment": rotation, "text-pitch-alignment": pitch,
                "text-size": size
            }));
            let road = [[100.0, 1000.0], [4000.0, 1000.0]];
            let mut map = line_labels::line_map(style, &road).await?;
            for tilt in [30.0, 60.0] {
                let level = seen(&mut map, place, [tilt, 0.0])?;
                let over = seen(&mut map, place, [tilt, 180.0])?;
                let moved = moved_against_the_ground(&level, &over, 2);
                assert!(
                    moved < 0.1,
                    "{moved} of the name moved, aligned to {rotation} and {pitch}, at {tilt}"
                );
            }
        }
        Ok(())
    })
}
