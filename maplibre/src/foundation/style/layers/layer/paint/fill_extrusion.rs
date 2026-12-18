//! Paint properties for 3D extruded polygons (`fill-extrusion`).

use csscolorparser::Color;
use serde::{Deserialize, Serialize};

use super::super::{StyleProperty, TranslateAnchor};

/// Extruded polygon appearance; heights are in metres above the ground.
#[derive(Serialize, Deserialize, Debug, Clone, Default)]
pub struct FillExtrusionPaint {
    /// Colour of the walls and roof, per feature where data driven.
    #[serde(rename = "fill-extrusion-color")]
    #[serde(
        default,
        deserialize_with = "StyleProperty::<Color>::deserialize_color_or_none"
    )]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fill_extrusion_color: Option<StyleProperty<Color>>,
    /// Name of the image the walls and roof repeat instead of a colour, as written.
    #[serde(rename = "fill-extrusion-pattern", default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fill_extrusion_pattern: Option<serde_json::Value>,
    /// Opacity of the whole layer at the view zoom.
    #[serde(rename = "fill-extrusion-opacity")]
    #[serde(
        default,
        deserialize_with = "StyleProperty::<f32>::deserialize_f32_or_none"
    )]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fill_extrusion_opacity: Option<StyleProperty<f32>>,
    /// Height of the roof above the ground, per feature where data driven.
    #[serde(rename = "fill-extrusion-height")]
    #[serde(
        default,
        deserialize_with = "StyleProperty::<f32>::deserialize_f32_or_none"
    )]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fill_extrusion_height: Option<StyleProperty<f32>>,
    /// Height of the bottom of the walls above the ground, per feature where data driven.
    #[serde(rename = "fill-extrusion-base")]
    #[serde(
        default,
        deserialize_with = "StyleProperty::<f32>::deserialize_f32_or_none"
    )]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fill_extrusion_base: Option<StyleProperty<f32>>,
    /// Whether the walls darken towards their base; defaults to on.
    #[serde(rename = "fill-extrusion-vertical-gradient", default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fill_extrusion_vertical_gradient: Option<bool>,
    /// Renders extrusions as closed translucent 3D volumes (with floor caps, per-feature opacity,
    /// and depth-tested back/front shells without writing depth) so nested volumes remain visible.
    #[serde(rename = "fill-extrusion-translucent", default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fill_extrusion_translucent: Option<bool>,
    /// Optional wall fade or volumetric density mode for translucent shells.
    #[serde(
        rename = "fill-extrusion-translucent-profile",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub fill_extrusion_translucent_profile: Option<super::super::TranslucentProfile>,
    /// Pattern or SDF image repeated across outward-facing floor caps of translucent shells.
    #[serde(rename = "fill-extrusion-floor-pattern", default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fill_extrusion_floor_pattern: Option<serde_json::Value>,
    /// World-anchored cell repeat counts `[cells_x, cells_y]` for `fill-extrusion-floor-pattern`.
    #[serde(
        rename = "fill-extrusion-floor-pattern-cells",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub fill_extrusion_floor_pattern_cells: Option<[f32; 2]>,
    /// Adaptive multi-octave LOD parameters `[target_px, max_octaves]` for `fill-extrusion-floor-pattern`.
    #[serde(
        rename = "fill-extrusion-floor-pattern-lod",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub fill_extrusion_floor_pattern_lod: Option<[f32; 2]>,
    /// Shading response `[base_gain, pattern_gain, highlight_tint, max_alpha]` for `fill-extrusion-floor-pattern`.
    #[serde(
        rename = "fill-extrusion-floor-pattern-style",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub fill_extrusion_floor_pattern_style: Option<[f32; 4]>,
    /// Pattern or SDF image repeated across side walls of closed translucent shells.
    #[serde(rename = "fill-extrusion-wall-pattern", default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fill_extrusion_wall_pattern: Option<serde_json::Value>,
    /// Coordinate scaling `[horizontal_world_cells, vertical_period_m]` for `fill-extrusion-wall-pattern`.
    #[serde(
        rename = "fill-extrusion-wall-pattern-cells",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub fill_extrusion_wall_pattern_cells: Option<[f32; 2]>,
    /// Adaptive multi-octave LOD parameters `[target_px, max_octaves]` for `fill-extrusion-wall-pattern`.
    #[serde(
        rename = "fill-extrusion-wall-pattern-lod",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub fill_extrusion_wall_pattern_lod: Option<[f32; 2]>,
    /// Shading response `[base_gain, pattern_gain, highlight_tint, max_alpha]` for `fill-extrusion-wall-pattern`.
    #[serde(
        rename = "fill-extrusion-wall-pattern-style",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub fill_extrusion_wall_pattern_style: Option<[f32; 4]>,
    /// Vertical datum of `fill-extrusion-base`: `"centroid-agl"` (default), `"msl"`, or `"agl"`.
    #[serde(
        rename = "fill-extrusion-base-datum",
        default,
        deserialize_with = "StyleProperty::<String>::deserialize_or_none",
        skip_serializing_if = "Option::is_none"
    )]
    pub fill_extrusion_base_datum: Option<StyleProperty<String>>,
    /// Minimum clearance above local terrain in metres for a fixed MSL wall base. Negative disables it.
    #[serde(
        rename = "fill-extrusion-base-min-agl",
        default,
        deserialize_with = "StyleProperty::<f32>::deserialize_f32_or_none",
        skip_serializing_if = "Option::is_none"
    )]
    pub fill_extrusion_base_min_agl: Option<StyleProperty<f32>>,
    /// Vertical datum of `fill-extrusion-height`: `"centroid-agl"` (default), `"msl"`, or `"agl"`.
    #[serde(
        rename = "fill-extrusion-height-datum",
        default,
        deserialize_with = "StyleProperty::<String>::deserialize_or_none",
        skip_serializing_if = "Option::is_none"
    )]
    pub fill_extrusion_height_datum: Option<StyleProperty<String>>,
    /// Minimum clearance above local terrain in metres for a fixed MSL roof. Negative disables it.
    #[serde(
        rename = "fill-extrusion-height-min-agl",
        default,
        deserialize_with = "StyleProperty::<f32>::deserialize_f32_or_none",
        skip_serializing_if = "Option::is_none"
    )]
    pub fill_extrusion_height_min_agl: Option<StyleProperty<f32>>,
    /// Shell component emitted per feature: `"full"` (default), `"walls"`, `"roof"`, or `"floor"`.
    #[serde(
        rename = "fill-extrusion-part",
        default,
        deserialize_with = "StyleProperty::<String>::deserialize_or_none",
        skip_serializing_if = "Option::is_none"
    )]
    pub fill_extrusion_part: Option<StyleProperty<String>>,
    /// Corner rounding radius in metres (or tile-scaled extrusion units) before extruding walls
    /// and roof; `0` keeps sharp polygon corners.
    #[serde(
        rename = "fill-extrusion-rounded-corner-distance",
        default,
        deserialize_with = "StyleProperty::<f32>::deserialize_f32_or_none",
        skip_serializing_if = "Option::is_none"
    )]
    pub fill_extrusion_rounded_corner_distance: Option<StyleProperty<f32>>,
    /// Translation in screen pixels before conversion to tile units.
    #[serde(
        rename = "fill-extrusion-translate",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub fill_extrusion_translate: Option<crate::style::translation::Translation>,
    /// Coordinate frame for `fill_extrusion_translate`.
    #[serde(rename = "fill-extrusion-translate-anchor", default)]
    pub fill_extrusion_translate_anchor: TranslateAnchor,
    /// Strength of wall/ground ambient occlusion in `0.0..=1.0`; `0.0` disables AO.
    #[serde(
        rename = "fill-extrusion-ambient-occlusion-intensity",
        default,
        deserialize_with = "StyleProperty::<f32>::deserialize_f32_or_none",
        skip_serializing_if = "Option::is_none"
    )]
    pub fill_extrusion_ambient_occlusion_intensity: Option<StyleProperty<f32>>,
    /// Ambient occlusion radius in metres; defaults to `3.0`.
    #[serde(
        rename = "fill-extrusion-ambient-occlusion-radius",
        default,
        deserialize_with = "StyleProperty::<f32>::deserialize_f32_or_none",
        skip_serializing_if = "Option::is_none"
    )]
    pub fill_extrusion_ambient_occlusion_radius: Option<StyleProperty<f32>>,
    /// Wall ambient occlusion radius in metres; overrides `fill-extrusion-ambient-occlusion-radius`.
    #[serde(
        rename = "fill-extrusion-ambient-occlusion-wall-radius",
        default,
        deserialize_with = "StyleProperty::<f32>::deserialize_f32_or_none",
        skip_serializing_if = "Option::is_none"
    )]
    pub fill_extrusion_ambient_occlusion_wall_radius: Option<StyleProperty<f32>>,
}
