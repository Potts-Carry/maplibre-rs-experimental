#![allow(clippy::expect_used)]

use super::{insert, ASKED_FIRST, ZOOM};
use crate::{
    coords::{WorldTileCoords, ZoomLevel},
    tcs::world::World,
    terrain::{DemTile, DemTileComponent, LoadedDem},
};

/// The source has heights up to this zoom, and a view tile takes those one level coarser.
const MAX_ZOOM: u8 = 12;

fn tile(x: i32, y: i32, z: u8) -> WorldTileCoords {
    WorldTileCoords::from((x, y, ZoomLevel::new(z)))
}

/// A view from low over the ground of 29/51 on zoom 7 to the horizon.
fn to_the_horizon() -> [WorldTileCoords; 2] {
    [tile(1888, 3296, 13), tile(60, 104, 8)]
}

fn insert_around(
    world: &World,
    view: &[WorldTileCoords],
    minzoom: u8,
    wanted: &mut Vec<WorldTileCoords>,
) {
    insert(
        view.iter().copied(),
        &world.tiles,
        (minzoom, MAX_ZOOM),
        wanted,
    );
}

fn surroundings(view: &[WorldTileCoords], minzoom: u8) -> Vec<WorldTileCoords> {
    let mut wanted = Vec::new();
    insert_around(&World::default(), view, minzoom, &mut wanted);
    wanted
}

/// Tiles that are asked for ahead of the ones in question.
fn nearer(count: usize) -> Vec<WorldTileCoords> {
    (0..).map(|x| tile(x, 0, 12)).take(count).collect()
}

#[test]
fn a_view_to_the_horizon_wants_the_ground_on_every_side() {
    let mut wanted = surroundings(&to_the_horizon(), 0);
    assert_eq!(wanted.first(), Some(&tile(29, 51, ZOOM)));
    wanted.sort_by_key(|coords| (coords.x, coords.y));
    let around: Vec<_> = (28..=30)
        .flat_map(|x| (50..=52).map(move |y| tile(x, y, ZOOM)))
        .collect();
    assert_eq!(wanted, around);
}

#[test]
fn the_surroundings_cross_the_date_line_but_no_pole() {
    let mut wanted = surroundings(&[tile(0, 0, 13), tile(0, 0, 8)], 0);
    wanted.sort_by_key(|coords| (coords.x, coords.y));
    let around: Vec<_> = [0, 1, 127]
        .into_iter()
        .flat_map(|x| [0, 1].map(|y| tile(x, y, ZOOM)))
        .collect();
    assert_eq!(wanted, around);
}

#[test]
fn a_view_from_above_wants_no_more_than_before() {
    assert!(surroundings(&[tile(1888, 3296, 13), tile(1889, 3296, 13)], 0).is_empty());
    assert!(surroundings(&[tile(60, 104, 8), tile(3, 6, 4)], 0).is_empty());
}

#[test]
fn a_source_without_coarse_heights_has_no_surroundings() {
    assert!(surroundings(&to_the_horizon(), ZOOM).is_empty());
}

#[test]
fn coarse_heights_go_ahead_of_several_tiles_that_wait_for_their_turn() {
    let mut world = World::default();
    let heights = DemTile::from_image(
        &image::RgbaImage::from_pixel(4, 4, image::Rgba([128, 0, 0, 255])),
        [256.0, 1.0, 1.0 / 256.0, 32_768.0],
    )
    .expect("heights");
    world
        .tiles
        .spawn_mut(tile(3, 0, 12))
        .expect("valid tile")
        .insert(DemTileComponent::Loaded(LoadedDem::new(heights)));
    let mut wanted = nearer(ASKED_FIRST + 1);
    wanted.extend([tile(944, 1648, 12), tile(946, 1650, 12)]);
    insert_around(&world, &to_the_horizon(), 0, &mut wanted);
    assert_eq!(
        wanted.get(ASKED_FIRST + 1),
        Some(&tile(29, 51, ZOOM)),
        "a tile that has arrived takes no place"
    );
    assert_eq!(wanted.get(ASKED_FIRST + 2), Some(&tile(944, 1648, 12)));
    assert_eq!(wanted.len(), ASKED_FIRST + 3 + 9);
}

#[test]
fn coarse_heights_go_last_when_the_fine_ones_are_asked_for_already() {
    let mut wanted = vec![tile(944, 1648, 12), tile(946, 1650, 12)];
    wanted.extend(nearer(20));
    insert_around(&World::default(), &to_the_horizon(), 0, &mut wanted);
    assert_eq!(wanted.get(22), Some(&tile(29, 51, ZOOM)));
}
