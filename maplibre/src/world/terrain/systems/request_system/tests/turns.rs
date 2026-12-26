//! How long the ground of a turning view stays flat when each height tile takes 5 s.
//!
//! The view, its covering and the order of the requests are those of the engine. The server is
//! a model: it answers every request after the same time, and a request that is no longer
//! wanted is given up, as the engine does.

use cgmath::{Deg, Matrix4, Rad, SquareMatrix, Vector3};
use rustc_hash::FxHashSet;

use super::super::{
    append_ordered_into, dem_source, fill_wanted, memo::DemRequestScratch,
    resolve_single_view_tiles, ANCESTOR_ZOOM,
};
use crate::{
    coords::{LatLon, WorldCoords, WorldTileCoords, Zoom},
    io::tile_backpressure::MAX_TILES_IN_FLIGHT,
    projection::ProjectionType,
    render::{
        camera::EyeFrustum,
        view_state::{ExternalAnchor, SymbolUp, ViewState},
        xr::ScenePlacement,
    },
    style::Style,
    tcs::world::World,
    terrain::{dem::dem_tile_coords, DemTile, DemTileComponent, LoadedDem},
    window::PhysicalSize,
};

const STEP_S: f64 = 0.25;
const ANSWER_S: f64 = 5.0;
/// Three rounds of answers for the first view.
const START_S: f64 = 15.0;
const TURN_S: f64 = 60.0;
/// Long enough for a view at rest to get every tile it asks for.
const REST_S: f64 = 60.0;
const METERS_PER_DEGREE: f64 = 111_320.0;

struct Flight {
    name: &'static str,
    from: (f64, f64),
    heading_deg: f64,
    turn_deg_s: f64,
    speed_m_s: f64,
    height_m: f64,
}

const FLIGHTS: [Flight; 3] = [
    Flight {
        name: "right turn",
        from: (47.26, 11.39),
        heading_deg: 90.0,
        turn_deg_s: 3.0,
        speed_m_s: 60.0,
        height_m: 1500.0,
    },
    Flight {
        name: "left turn",
        from: (47.26, 11.39),
        heading_deg: 90.0,
        turn_deg_s: -3.0,
        speed_m_s: 60.0,
        height_m: 1500.0,
    },
    Flight {
        name: "another place, faster and lower",
        from: (40.69, -74.17),
        heading_deg: 30.0,
        turn_deg_s: 6.0,
        speed_m_s: 120.0,
        height_m: 600.0,
    },
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Heights {
    /// Those of the ground in view, and the ancestors for culling.
    InView,
    /// All that the engine asks for.
    Engine,
}

struct Flown {
    /// Tiles in view that miss their heights and have none finer than the ancestors for
    /// culling to stand in, at each step.
    flat: Vec<usize>,
    most_under_way: usize,
    /// Requests under way, and tiles in view without their own heights, once at rest.
    under_way_at_rest: usize,
    unfinished_at_rest: usize,
}

impl Flown {
    /// The longest time without a break that some ground in view was flat, once the first
    /// view had time to load.
    fn longest_flat_s(&self) -> f64 {
        self.flat
            .get((START_S / STEP_S) as usize..)
            .unwrap_or_default()
            .split(|count| *count == 0)
            .map(|run| run.len() as f64 * STEP_S)
            .fold(0.0, f64::max)
    }

    fn flat_tile_seconds(&self) -> f64 {
        self.flat.iter().sum::<usize>() as f64 * STEP_S
    }
}

fn style() -> Style {
    serde_json::from_str(
        r#"{
            "version": 8,
            "projection": { "type": "globe" },
            "sources": {
                "dem": { "type": "raster-dem", "tiles": ["https://dem.example/{z}/{x}/{y}.png"], "tileSize": 256, "maxzoom": 15, "encoding": "terrarium" }
            },
            "layers": [],
            "terrain": { "source": "dem", "exaggeration": 1 }
        }"#,
    )
    .expect("style parses")
}

/// The view straight ahead, a little below the horizon, after `turned_s` of the turn.
fn view_ahead(flight: &Flight, turned_s: f64) -> ViewState {
    let (mut latitude, mut longitude) = flight.from;
    let mut heading = flight.heading_deg;
    let mut flown_s = 0.0;
    while flown_s < turned_s {
        let north = flight.speed_m_s * STEP_S * heading.to_radians().cos();
        let east = flight.speed_m_s * STEP_S * heading.to_radians().sin();
        latitude += north / METERS_PER_DEGREE;
        longitude += east / (METERS_PER_DEGREE * latitude.to_radians().cos());
        heading += flight.turn_deg_s * STEP_S;
        flown_s += STEP_S;
    }
    let position = LatLon::new(latitude, longitude);
    let zoom = Zoom::new(12.0);
    let field_of_view = Rad(1.0);
    let mut view = ViewState::new(
        PhysicalSize::new(1280, 720).expect("size"),
        WorldCoords::from_lat_lon(position, zoom),
        zoom,
        Deg(0.0),
        field_of_view,
    );
    let placement = ScenePlacement {
        anchor: ExternalAnchor {
            position,
            altitude_meters: 0.0,
        },
        world_from_scene: Matrix4::identity(),
        symbol_up: SymbolUp::Ground,
    };
    let eye = Matrix4::from_translation(Vector3::new(0.0, 0.0, flight.height_m))
        * Matrix4::from_angle_z(Deg(-heading))
        * Matrix4::from_angle_x(Deg(85.0));
    let frustum = EyeFrustum::symmetric(field_of_view, 1280.0 / 720.0, 0.05, 1e8);
    let external = placement.view_from(eye, frustum).expect("eye");
    view.set_external_view(external, &ProjectionType::Globe)
        .expect("view");
    view
}

fn has_heights(world: &World, coords: WorldTileCoords) -> bool {
    matches!(
        world.tiles.query::<&DemTileComponent>(coords),
        Some(DemTileComponent::Loaded(_))
    )
}

fn is_flat(world: &World, fine: WorldTileCoords) -> bool {
    if u8::from(fine.z) <= ANCESTOR_ZOOM {
        return false;
    }
    let mut current = Some(fine);
    while let Some(coords) = current.filter(|coords| u8::from(coords.z) > ANCESTOR_ZOOM) {
        if has_heights(world, coords) {
            return false;
        }
        current = coords.get_parent();
    }
    true
}

fn fly(flight: &Flight, asked: Heights) -> Flown {
    let style = style();
    let dem = dem_source(&style).expect("heights");
    let zooms = (dem.minzoom, dem.maxzoom);
    let heights = DemTile::from_image(
        &image::RgbaImage::from_pixel(4, 4, image::Rgba([128, 0, 0, 255])),
        dem.unpack,
    )
    .expect("heights");
    let heights = LoadedDem::new(heights);
    let mut world = World::default();
    let mut scratch = DemRequestScratch::default();
    let mut under_way: Vec<(WorldTileCoords, f64)> = Vec::new();
    let mut flown = Flown {
        flat: Vec::new(),
        most_under_way: 0,
        under_way_at_rest: 0,
        unfinished_at_rest: 0,
    };
    let steps = ((TURN_S + REST_S) / STEP_S) as usize;
    for step in 0..steps {
        let now_s = step as f64 * STEP_S;
        let view = view_ahead(flight, now_s.min(TURN_S));
        for (coords, _) in under_way.extract_if(.., |(_, answer_s)| *answer_s <= now_s) {
            world
                .tiles
                .spawn_mut(coords)
                .expect("valid tile")
                .insert(DemTileComponent::Loaded(heights.clone()));
        }
        resolve_single_view_tiles(&style, &view, &mut world, &dem, &mut scratch)
            .expect("covering")
            .expect("ground in view");
        match asked {
            Heights::Engine => fill_wanted(&world, &mut scratch, &dem, None),
            Heights::InView => {
                scratch.wanted.clear();
                append_ordered_into(
                    scratch.single_view_tiles.iter().copied(),
                    &world.tiles,
                    zooms,
                    (
                        &mut scratch.seen,
                        &mut scratch.fine,
                        &mut scratch.remaining,
                        &mut scratch.wanted,
                    ),
                );
            }
        }
        let wanted: FxHashSet<_> = scratch.wanted.iter().copied().collect();
        under_way.retain(|(coords, _)| wanted.contains(coords));
        for &coords in &scratch.wanted {
            if under_way.len() < MAX_TILES_IN_FLIGHT
                && !has_heights(&world, coords)
                && !under_way.iter().any(|(asked, _)| *asked == coords)
            {
                under_way.push((coords, now_s + ANSWER_S));
            }
        }
        flown.most_under_way = flown.most_under_way.max(under_way.len());
        let fine: FxHashSet<_> = scratch
            .single_view_tiles
            .iter()
            .filter_map(|coords| dem_tile_coords(*coords, zooms.0, zooms.1))
            .collect();
        let flat = fine.iter().filter(|coords| is_flat(&world, **coords));
        flown.flat.push(flat.count());
        flown.under_way_at_rest = under_way.len();
        let unfinished = fine.iter().filter(|coords| !has_heights(&world, **coords));
        flown.unfinished_at_rest = unfinished.count();
    }
    flown
}

#[test]
fn a_turn_uncovers_less_flat_ground_when_heights_are_late() {
    for flight in &FLIGHTS {
        let before = fly(flight, Heights::InView);
        let after = fly(flight, Heights::Engine);
        let numbers = format!(
            "{}: flat without a break {:.1} s before, {:.1} s after; tile seconds {:.0} before, \
             {:.0} after",
            flight.name,
            before.longest_flat_s(),
            after.longest_flat_s(),
            before.flat_tile_seconds(),
            after.flat_tile_seconds(),
        );
        println!("{numbers}");
        assert!(
            after.longest_flat_s() <= before.longest_flat_s(),
            "{numbers}"
        );
        assert!(
            after.flat_tile_seconds() < before.flat_tile_seconds(),
            "{numbers}"
        );
        assert!(after.most_under_way <= MAX_TILES_IN_FLIGHT);
        assert_eq!(after.under_way_at_rest, 0, "{} comes to rest", flight.name);
        assert_eq!(
            after.unfinished_at_rest, 0,
            "{} rests on its own heights",
            flight.name
        );
    }
}
