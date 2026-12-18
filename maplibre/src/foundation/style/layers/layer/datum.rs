//! Vertical reference datums and shell part selectors for 3D extrusions and elevated lines.

use super::{FillExtrusionPaint, LinePaint, StyleProperty};

/// Subset of an extruded prism's shell emitted by a `fill-extrusion` feature, allowing multi-tier
/// 3D volumes (such as stepped architectural terraces or elevated zones) to be sliced into
/// watertight manifold exteriors without internal coplanar walls or duplicate horizontal caps.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ExtrusionPart {
    /// Complete prism: roof cap, walls, and (when translucent with `base > 0`) bottom floor cap.
    #[default]
    Full,
    /// Vertical perimeter and hole walls only, with no roof or floor cap.
    Walls,
    /// Top roof cap at `fill-extrusion-height` only (`+Up` outward normal).
    Roof,
    /// Bottom floor cap at `fill-extrusion-base` only (`-Up` outward normal).
    Floor,
}

impl ExtrusionPart {
    /// Parses a `fill-extrusion-part` string; unrecognized values default to [`Self::Full`].
    pub fn from_extrusion_str(value: &str) -> Self {
        let trimmed = value.trim();
        if trimmed.eq_ignore_ascii_case("walls") || trimmed.eq_ignore_ascii_case("wall") {
            Self::Walls
        } else if trimmed.eq_ignore_ascii_case("roof")
            || trimmed.eq_ignore_ascii_case("top")
            || trimmed.eq_ignore_ascii_case("ceiling")
        {
            Self::Roof
        } else if trimmed.eq_ignore_ascii_case("floor")
            || trimmed.eq_ignore_ascii_case("bottom")
            || trimmed.eq_ignore_ascii_case("base")
        {
            Self::Floor
        } else {
            Self::Full
        }
    }
}

/// Vertical reference surface from which a height, base or line elevation is measured.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ElevationDatum {
    /// Measured above the terrain sample at the middle of the polygon's footprint, keeping
    /// buildings level across sloped ground.
    #[default]
    CentroidAgl,
    /// Measured above mean sea level (ellipsoid/orthometric zero), unaffected by terrain height.
    Msl,
    /// Measured above the terrain surface under each individual vertex (`agl` / `sfc`).
    VertexAgl,
}

impl ElevationDatum {
    /// Returns a valid local terrain clearance at the GPU's 1/16 metre height precision.
    pub(crate) fn min_agl(
        self,
        prop: Option<&StyleProperty<f32>>,
        properties: &crate::style::expression::FeatureProperties,
        zoom: f64,
    ) -> Option<f32> {
        if self != Self::Msl {
            return None;
        }
        prop?
            .evaluate_for(properties, zoom)
            .filter(|m| (0.0..=32766.0).contains(m))
            .map(|m| (m * 16.0).round() / 16.0)
    }

    /// Parses a `fill-extrusion-base-datum` or `fill-extrusion-height-datum` value; defaults to
    /// [`Self::CentroidAgl`] for standard building behavior.
    pub fn from_extrusion_str(value: &str) -> Self {
        let trimmed = value.trim();
        if trimmed.eq_ignore_ascii_case("msl")
            || trimmed.eq_ignore_ascii_case("amsl")
            || trimmed.eq_ignore_ascii_case("sea")
        {
            Self::Msl
        } else if trimmed.eq_ignore_ascii_case("agl")
            || trimmed.eq_ignore_ascii_case("sfc")
            || trimmed.eq_ignore_ascii_case("surface")
            || trimmed.eq_ignore_ascii_case("terrain")
        {
            Self::VertexAgl
        } else {
            Self::CentroidAgl
        }
    }

    /// Parses a `line-elevation-datum` value; defaults to [`Self::Msl`] when `line-elevation` is
    /// present so elevated contour and volume rims sit at fixed altitude unless `"agl"` is set.
    pub fn from_line_str(value: &str) -> Self {
        let trimmed = value.trim();
        if trimmed.eq_ignore_ascii_case("agl")
            || trimmed.eq_ignore_ascii_case("sfc")
            || trimmed.eq_ignore_ascii_case("surface")
            || trimmed.eq_ignore_ascii_case("terrain")
        {
            Self::VertexAgl
        } else if trimmed.eq_ignore_ascii_case("centroid-agl")
            || trimmed.eq_ignore_ascii_case("footprint")
        {
            Self::CentroidAgl
        } else {
            Self::Msl
        }
    }

    /// Compact 0..=2 code where `0` is [`Self::CentroidAgl`].
    pub const fn code(self) -> u8 {
        match self {
            Self::CentroidAgl => 0,
            Self::Msl => 1,
            Self::VertexAgl => 2,
        }
    }

    /// Restores a datum from [`Self::code`].
    pub const fn from_code(code: u8) -> Self {
        match code {
            1 => Self::Msl,
            2 => Self::VertexAgl,
            _ => Self::CentroidAgl,
        }
    }

    /// Packs `(base_datum, height_datum)` into `0..=8`, with `(CentroidAgl, CentroidAgl) == 0`.
    pub const fn pack_pair(base: Self, height: Self) -> u8 {
        base.code() * 3 + height.code()
    }

    /// Unpacks [`Self::pack_pair`] back into `(base_datum, height_datum)`.
    pub const fn unpack_pair(pair: u8) -> (Self, Self) {
        (Self::from_code(pair / 3), Self::from_code(pair % 3))
    }
}

fn property_may_be_vertex_agl(
    property: Option<&StyleProperty<String>>,
    parse: fn(&str) -> ElevationDatum,
) -> bool {
    match property {
        None | Some(StyleProperty::Unsupported(_)) => false,
        Some(StyleProperty::Constant(value)) => parse(value) == ElevationDatum::VertexAgl,
        Some(StyleProperty::Expression(_)) => true,
    }
}

/// Optional face shading for untextured translucent extrusions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum TranslucentProfile {
    /// Fade walls continuously towards an open top.
    FadeTop,
    /// Emphasize the outward facing underside with a world-anchored square grid.
    UndersideGrid,
    /// Emphasize the outward facing underside with a world-anchored honeycomb hex mesh.
    UndersideHex,
    /// Emphasize the outward facing underside with sparse hex-lattice micro-dots.
    UndersideDots,
    /// Emphasize the outward facing underside with avionics crosshair ticks.
    UndersideCross,
    /// Emphasize the outward facing underside with distance-adaptive LOD fine hex lines and center dots.
    UndersideSoftHex,
    /// Integrate a bounded interior through a triangulated upward-facing mask.
    Density,
    /// Integrate an open column whose density decreases with height.
    OpenDensity,
}

impl TranslucentProfile {
    pub(super) fn parse_str(value: &str) -> Option<Self> {
        match value {
            "fade-top" => Some(Self::FadeTop),
            "underside-grid" => Some(Self::UndersideGrid),
            "underside-hex" => Some(Self::UndersideHex),
            "underside-dots" => Some(Self::UndersideDots),
            "underside-cross" => Some(Self::UndersideCross),
            "underside-soft-hex" => Some(Self::UndersideSoftHex),
            "density" => Some(Self::Density),
            "open-density" => Some(Self::OpenDensity),
            _ => None,
        }
    }
}

/// Optional side-wall shading for closed-top translucent extrusions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum TranslucentWallProfile {
    /// Standard uniform translucent fill on vertical side walls.
    Flat,
    /// Highlight top/bottom collar bands while hollowing out wall centers.
    EdgeBand,
    /// Render horizontal `500 ft` / `1,000 ft` MSL altitude contour lines across walls.
    AltitudeTicks,
    /// Render evenly spaced vertical glass-like ribs along wall segments.
    VerticalRibs,
    /// Render distance-adaptive LOD fine hex lines and center dots across walls.
    SoftHex,
}

impl TranslucentWallProfile {
    pub(super) fn parse_str(value: &str) -> Option<Self> {
        match value {
            "flat" => Some(Self::Flat),
            "edge-band" => Some(Self::EdgeBand),
            "altitude-ticks" => Some(Self::AltitudeTicks),
            "vertical-ribs" => Some(Self::VerticalRibs),
            "soft-hex" => Some(Self::SoftHex),
            _ => None,
        }
    }
}

impl FillExtrusionPaint {
    pub(crate) fn is_interior_mask(&self) -> bool {
        matches!(
            self.fill_extrusion_translucent_profile,
            Some(TranslucentProfile::Density | TranslucentProfile::OpenDensity)
        )
    }

    // Light RGB is independent of the opacity mode in its fourth component.
    // Packs `base_mode + 16.0 * wall_mode` for closed-top translucent layers.
    pub(crate) fn opacity_mode(&self) -> f32 {
        if self.fill_extrusion_translucent == Some(true) {
            let base = match self.fill_extrusion_translucent_profile {
                Some(TranslucentProfile::FadeTop) => 2.0,
                Some(TranslucentProfile::UndersideGrid) => 3.0,
                Some(TranslucentProfile::UndersideHex) => 4.0,
                Some(TranslucentProfile::Density) => 5.0,
                Some(TranslucentProfile::OpenDensity) => 6.0,
                Some(TranslucentProfile::UndersideDots) => 7.0,
                Some(TranslucentProfile::UndersideCross) => 8.0,
                Some(TranslucentProfile::UndersideSoftHex) => 9.0,
                None => 1.0,
            };
            let allow_wall = !matches!(
                self.fill_extrusion_translucent_profile,
                Some(
                    TranslucentProfile::FadeTop
                        | TranslucentProfile::Density
                        | TranslucentProfile::OpenDensity
                )
            );
            let wall = if allow_wall {
                match self.fill_extrusion_wall_profile {
                    None | Some(TranslucentWallProfile::Flat) => 0.0,
                    Some(TranslucentWallProfile::EdgeBand) => 1.0,
                    Some(TranslucentWallProfile::AltitudeTicks) => 2.0,
                    Some(TranslucentWallProfile::VerticalRibs) => 3.0,
                    Some(TranslucentWallProfile::SoftHex) => 4.0,
                }
            } else {
                0.0
            };
            return base + 16.0 * wall;
        }
        f32::from(!self.has_per_feature_opacity())
    }

    /// Whether any feature in this extrusion layer may evaluate its base or height datum to
    /// [`ElevationDatum::VertexAgl`], requiring per-tile mesh subdivision over sloped terrain.
    pub fn may_use_vertex_agl(&self) -> bool {
        self.fill_extrusion_base_min_agl.is_some()
            || self.fill_extrusion_height_min_agl.is_some()
            || property_may_be_vertex_agl(
                self.fill_extrusion_base_datum.as_ref(),
                ElevationDatum::from_extrusion_str,
            )
            || property_may_be_vertex_agl(
                self.fill_extrusion_height_datum.as_ref(),
                ElevationDatum::from_extrusion_str,
            )
    }

    /// Evaluated wall/ground ambient occlusion intensity in `0.0..=1.0`; defaults to `0.0`.
    pub fn ambient_occlusion_intensity_at(&self, zoom: f64) -> f32 {
        self.fill_extrusion_ambient_occlusion_intensity
            .as_ref()
            .and_then(|prop| prop.evaluate_at_zoom(zoom))
            .filter(|v| v.is_finite())
            .unwrap_or(0.0)
            .clamp(0.0, 1.0)
    }

    /// Evaluated ambient occlusion radius in metres; defaults to `3.0`.
    /// Prefers `fill-extrusion-ambient-occlusion-wall-radius` when set.
    pub fn ambient_occlusion_radius_at(&self, zoom: f64) -> f32 {
        self.fill_extrusion_ambient_occlusion_wall_radius
            .as_ref()
            .and_then(|prop| prop.evaluate_at_zoom(zoom))
            .filter(|v| v.is_finite())
            .or_else(|| {
                self.fill_extrusion_ambient_occlusion_radius
                    .as_ref()
                    .and_then(|prop| prop.evaluate_at_zoom(zoom))
                    .filter(|v| v.is_finite())
            })
            .unwrap_or(3.0)
            .max(0.0)
    }

    /// Smooth wall ambient occlusion multiplier matching `fill_extrusion.fragment.wgsl`.
    pub fn ambient_occlusion_wall_factor(
        height_above_base: f32,
        ao_intensity: f32,
        ao_radius: f32,
    ) -> f32 {
        if !ao_intensity.is_finite() || !ao_radius.is_finite() || ao_radius <= 0.0 {
            return 1.0;
        }
        let intensity = ao_intensity.clamp(0.0, 1.0);
        if intensity <= 0.0 {
            return 1.0;
        }
        let h = if height_above_base.is_finite() {
            height_above_base.max(0.0)
        } else {
            0.0
        };
        let u = (h / ao_radius).clamp(0.0, 1.0);
        let smooth = u * u * (3.0 - 2.0 * u);
        let dark = 1.0 - 0.5 * intensity;
        dark + (1.0 - dark) * smooth
    }
}

impl LinePaint {
    /// Whether any feature in this elevated line layer may evaluate its datum to
    /// [`ElevationDatum::VertexAgl`], requiring segment subdivision over sloped terrain.
    pub fn may_use_vertex_agl(&self) -> bool {
        self.line_elevation.is_some()
            && (self.line_elevation_min_agl.is_some()
                || property_may_be_vertex_agl(
                    self.line_elevation_datum.as_ref(),
                    ElevationDatum::from_line_str,
                ))
    }
}

#[cfg(test)]
mod ao_tests {
    use super::FillExtrusionPaint;
    use crate::style::layer::{LayerPaint, StyleLayer};

    #[test]
    fn fill_extrusion_ao_defaults_and_json_roundtrip() -> Result<(), Box<dyn std::error::Error>> {
        let default_paint = FillExtrusionPaint::default();
        assert_eq!(default_paint.ambient_occlusion_intensity_at(14.0), 0.0);
        assert_eq!(default_paint.ambient_occlusion_radius_at(14.0), 3.0);

        let layer_json = serde_json::json!({
            "id": "buildings",
            "type": "fill-extrusion",
            "source": "osm",
            "paint": {
                "fill-extrusion-color": "#cccccc",
                "fill-extrusion-height": 24,
                "fill-extrusion-ambient-occlusion-intensity": 0.6,
                "fill-extrusion-ambient-occlusion-radius": 4.5,
                "fill-extrusion-ambient-occlusion-wall-radius": 6.0
            }
        });
        let layer: StyleLayer = serde_json::from_value(layer_json)?;
        let Some(LayerPaint::FillExtrusion(ref paint)) = layer.paint else {
            return Err("expected fill-extrusion paint".into());
        };
        assert!((paint.ambient_occlusion_intensity_at(15.0) - 0.6).abs() < 1e-5);
        assert!((paint.ambient_occlusion_radius_at(15.0) - 6.0).abs() < 1e-5);

        let serialized = serde_json::to_value(&layer)?;
        let paint_obj = serialized
            .get("paint")
            .and_then(serde_json::Value::as_object);
        assert!(paint_obj.is_some());
        if let Some(obj) = paint_obj {
            assert!(obj.contains_key("fill-extrusion-ambient-occlusion-intensity"));
            assert!(obj.contains_key("fill-extrusion-ambient-occlusion-radius"));
            assert!(obj.contains_key("fill-extrusion-ambient-occlusion-wall-radius"));
        }
        Ok(())
    }

    #[test]
    fn fill_extrusion_ao_wall_factor_smooth_band() {
        assert_eq!(
            FillExtrusionPaint::ambient_occlusion_wall_factor(0.0, 0.0, 3.0),
            1.0
        );
        let at_base = FillExtrusionPaint::ambient_occlusion_wall_factor(0.0, 0.8, 4.0);
        assert!((at_base - 0.6).abs() < 1e-5);
        let mid = FillExtrusionPaint::ambient_occlusion_wall_factor(2.0, 0.8, 4.0);
        assert!((mid - 0.8).abs() < 1e-5);
        let above = FillExtrusionPaint::ambient_occlusion_wall_factor(4.0, 0.8, 4.0);
        assert!((above - 1.0).abs() < 1e-5);
        let high = FillExtrusionPaint::ambient_occlusion_wall_factor(25.0, 0.8, 4.0);
        assert!((high - 1.0).abs() < 1e-5);
        assert_eq!(
            FillExtrusionPaint::ambient_occlusion_wall_factor(0.0, 0.8, 0.0),
            1.0
        );
        assert_eq!(
            FillExtrusionPaint::ambient_occlusion_wall_factor(0.0, f32::NAN, 4.0),
            1.0
        );
    }

    #[test]
    fn translucent_and_wall_profiles_parse_and_encode_orthogonally()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::style::layer::{TranslucentProfile, TranslucentWallProfile};
        let layer_json = serde_json::json!({
            "id": "airspace",
            "type": "fill-extrusion",
            "source": "volumes",
            "paint": {
                "fill-extrusion-translucent": true,
                "fill-extrusion-translucent-profile": "underside-soft-hex",
                "fill-extrusion-wall-profile": "soft-hex"
            }
        });
        let layer: StyleLayer = serde_json::from_value(layer_json)?;
        let Some(LayerPaint::FillExtrusion(ref paint)) = layer.paint else {
            return Err("expected fill-extrusion paint".into());
        };
        assert_eq!(
            paint.fill_extrusion_translucent_profile,
            Some(TranslucentProfile::UndersideSoftHex)
        );
        assert_eq!(
            paint.fill_extrusion_wall_profile,
            Some(TranslucentWallProfile::SoftHex)
        );
        assert_eq!(paint.opacity_mode(), 9.0 + 16.0 * 4.0);
        Ok(())
    }
}
