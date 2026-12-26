//! A host's two overlay meshes: the map's symbols are drawn over one and under the other.

use super::{count, AssetServer, SymbolMap, GLYPHS, MARKER, SIZE, SPRITE};
use crate::{
    overlay::{OverlayMesh, OverlayPlugin, OverlayVertex},
    style::Style,
};

const WHOLE: [u32; 4] = [0, 0, SIZE, SIZE];
const BLUE: [u8; 3] = [0, 0, 255];

/// One marker of 64 pixels in the middle of a black map.
fn style() -> Style {
    serde_json::from_value(serde_json::json!({
        "version":8,"center":[0,0],"zoom":2,"glyphs":GLYPHS,"sprite":SPRITE,
        "sources":{"spots":{"type":"geojson","data":{"type":"Feature","properties":{},
            "geometry":{"type":"Point","coordinates":[0.0,0.0]}}}},
        "layers":[
            {"id":"background","type":"background","paint":{"background-color":"#000000"}},
            {"id":"marks","type":"symbol","source":"spots",
                "layout":{"icon-image":"marker","icon-size":4,"icon-allow-overlap":true}}
        ]
    }))
    .expect("style")
}

/// Blue over the left half of the map.
fn left_half() -> OverlayMesh {
    let (width, height) = (SIZE as f32 / 2.0, SIZE as f32);
    let corners = [[0.0, 0.0], [width, 0.0], [width, height], [0.0, height]];
    OverlayMesh {
        vertices: corners
            .map(|position| OverlayVertex {
                position,
                depth: 1.0,
                color: [0.0, 0.0, 1.0, 1.0],
            })
            .to_vec(),
        indices: vec![0, 1, 2, 0, 2, 3],
    }
}

#[test]
fn symbols_are_drawn_over_one_mesh_and_under_the_other() {
    crate::headless::map::test_async::run_async(async {
        let overlay = vec![Box::new(OverlayPlugin) as _];
        let server = AssetServer::default();
        let mut map = SymbolMap::with_plugins(style(), server, [SIZE, SIZE], overlay).await;
        let alone = count(&map.settle().await, MARKER, WHOLE).len();
        assert!(alone > 3_000, "{alone} pixels of the marker");
        // Its edge blends with what lies behind it.
        let whole_marker =
            |pixels: &[u8]| count(pixels, MARKER, WHOLE).len().abs_diff(alone) < alone / 20;

        map.map.set_overlay(left_half());
        let pixels = map.settle().await;
        assert!(count(&pixels, BLUE, WHOLE).len() > 100_000);
        assert!(whole_marker(&pixels), "over the first");

        map.map.set_overlay(OverlayMesh::default());
        map.map.set_overlay_above_symbols(left_half());
        let pixels = map.settle().await;
        let left = [0, 0, SIZE / 2, SIZE];
        assert!(count(&pixels, MARKER, left).is_empty(), "covered");
        assert!(count(&pixels, MARKER, WHOLE).len() > alone / 3, "elsewhere");

        map.map.set_overlay_above_symbols(OverlayMesh::default());
        let pixels = map.settle().await;
        assert!(whole_marker(&pixels), "taken away");
    })
}
