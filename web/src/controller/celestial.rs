//! Celestial lighting, twilight band, solar/lunar discs, and starfield commands.

use maplibre::celestial::{
    AngularRadius, Disc, EcefDirection, Star, TwilightBand, VisibleFraction,
};
use serde_json::Value;
use wasm_bindgen::prelude::*;

use super::{
    flatten,
    options::{read, FromJsJson},
    rejected, settle, settle_call, with_controller_handle, MapController,
};
use crate::error::{ArgumentError, JSError};

/// Packed stride in `f32` elements per star: `[ecef_x, ecef_y, ecef_z, v_mag, r, g, b]`.
const STAR_STRIDE_F32: usize = 7;

#[derive(Clone, Copy, Debug)]
struct SunPatch {
    direction: EcefDirection,
    angular_radius: Option<AngularRadius>,
}

#[derive(Clone, Copy, Debug, Default)]
struct SkyPatch {
    sun: Option<Option<SunPatch>>,
    moon: Option<Option<Disc>>,
    twilight: Option<TwilightBand>,
    atmosphere: Option<bool>,
    sun_visible_fraction: Option<VisibleFraction>,
}

fn parse_direction(value: &Value, what: &str) -> Result<EcefDirection, serde_json::Error> {
    let Some(items) = value.as_array() else {
        return Err(serde::de::Error::custom(format!(
            "{what}: expected [x, y, z]"
        )));
    };
    let [x, y, z] = items.as_slice() else {
        return Err(serde::de::Error::custom(format!(
            "{what}: expected 3 coordinates"
        )));
    };
    let (Some(x), Some(y), Some(z)) = (x.as_f64(), y.as_f64(), z.as_f64()) else {
        return Err(serde::de::Error::custom(format!(
            "{what}: expected finite numbers"
        )));
    };
    EcefDirection::new(x, y, z).map_err(|err| serde::de::Error::custom(err.to_string()))
}

fn parse_sun_patch(value: &Value) -> Result<Option<SunPatch>, serde_json::Error> {
    if value.is_null() {
        return Ok(None);
    }
    let Some(obj) = value.as_object() else {
        return Err(serde::de::Error::custom("sun: expected object or null"));
    };
    let dir_val = obj
        .get("direction")
        .ok_or_else(|| serde::de::Error::custom("sun.direction is required"))?;
    let direction = parse_direction(dir_val, "sun.direction")?;
    let angular_radius = match obj.get("angularRadiusDeg") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let deg = v
                .as_f64()
                .ok_or_else(|| serde::de::Error::custom("sun.angularRadiusDeg: expected number"))?;
            Some(AngularRadius::new(deg).map_err(|err| serde::de::Error::custom(err.to_string()))?)
        }
    };
    Ok(Some(SunPatch {
        direction,
        angular_radius,
    }))
}

fn parse_moon_patch(value: &Value) -> Result<Option<Disc>, serde_json::Error> {
    if value.is_null() {
        return Ok(None);
    }
    let Some(obj) = value.as_object() else {
        return Err(serde::de::Error::custom("moon: expected object or null"));
    };
    let dir_val = obj
        .get("direction")
        .ok_or_else(|| serde::de::Error::custom("moon.direction is required"))?;
    let direction = parse_direction(dir_val, "moon.direction")?;
    let deg = obj
        .get("angularRadiusDeg")
        .and_then(Value::as_f64)
        .ok_or_else(|| serde::de::Error::custom("moon.angularRadiusDeg: expected number"))?;
    Disc::new(direction, deg)
        .map(Some)
        .map_err(|err| serde::de::Error::custom(err.to_string()))
}

fn parse_twilight(value: &Value) -> Result<TwilightBand, serde_json::Error> {
    let Some(obj) = value.as_object() else {
        return Err(serde::de::Error::custom("twilight: expected object"));
    };
    let night_end = match obj.get("nightEndDeg") {
        None | Some(Value::Null) => -6.0,
        Some(v) => v
            .as_f64()
            .ok_or_else(|| serde::de::Error::custom("twilight.nightEndDeg: expected number"))?,
    };
    let day_start = match obj.get("dayStartDeg") {
        None | Some(Value::Null) => 2.0,
        Some(v) => v
            .as_f64()
            .ok_or_else(|| serde::de::Error::custom("twilight.dayStartDeg: expected number"))?,
    };
    let brightness = obj
        .get("nightBrightness")
        .and_then(Value::as_f64)
        .ok_or_else(|| serde::de::Error::custom("twilight.nightBrightness: expected number"))?;
    TwilightBand::new(night_end, day_start, brightness as f32)
        .map_err(|err| serde::de::Error::custom(err.to_string()))
}

impl FromJsJson for SkyPatch {
    fn from_json_value(value: &Value) -> Result<Self, serde_json::Error> {
        let Some(obj) = value.as_object() else {
            return Err(serde::de::Error::custom("sky options: expected object"));
        };
        let sun = obj.get("sun").map(parse_sun_patch).transpose()?;
        let moon = obj.get("moon").map(parse_moon_patch).transpose()?;
        let twilight = obj
            .get("twilight")
            .filter(|v| !v.is_null())
            .map(parse_twilight)
            .transpose()?;
        let atmosphere = obj
            .get("atmosphere")
            .filter(|v| !v.is_null())
            .map(|v| {
                v.as_bool()
                    .ok_or_else(|| serde::de::Error::custom("atmosphere: expected boolean"))
            })
            .transpose()?;
        let sun_visible_fraction = obj
            .get("sunVisibleFraction")
            .filter(|v| !v.is_null())
            .map(|v| {
                let f = v.as_f64().ok_or_else(|| {
                    serde::de::Error::custom("sunVisibleFraction: expected number")
                })?;
                VisibleFraction::new(f as f32)
                    .map_err(|err| serde::de::Error::custom(err.to_string()))
            })
            .transpose()?;
        Ok(Self {
            sun,
            moon,
            twilight,
            atmosphere,
            sun_visible_fraction,
        })
    }
}

fn apply_sky_patch(context: &mut maplibre::context::MapContext, patch: SkyPatch) {
    if let Some(sun) = patch.sun {
        match sun {
            Some(sun) => {
                context.set_sun_direction(Some(sun.direction));
                context.set_sun_angular_radius(sun.angular_radius);
            }
            None => {
                context.set_sun_direction(None);
                context.set_sun_angular_radius(None);
            }
        }
    }
    if let Some(moon) = patch.moon {
        context.set_moon_disc(moon);
    }
    if let Some(twilight) = patch.twilight {
        context.set_twilight_band(twilight);
    }
    if let Some(atmosphere) = patch.atmosphere {
        context.set_atmosphere(atmosphere);
    }
    if let Some(fraction) = patch.sun_visible_fraction {
        context.set_sun_visible_fraction(fraction);
    }
}

#[wasm_bindgen]
impl MapController {
    /// Updates globe Sun direction/angular radius, Moon disc, twilight band, atmosphere flag,
    /// and solar eclipse visible fraction atomically in Earth-centred Earth-fixed axes.
    #[wasm_bindgen(js_name = setSky)]
    pub fn set_sky(&self, options: JsValue) -> js_sys::Promise {
        match read::<SkyPatch>(&options, "sky options") {
            Ok(patch) => settle_call!(self, |map| {
                apply_sky_patch(map.context_mut()?, patch);
                Ok::<_, JSError>(())
            }),
            Err(error) => rejected(error),
        }
    }

    /// Replaces the celestial starfield drawn behind the globe from packed stride-7 `f32`
    /// instances `[ecef_x, ecef_y, ecef_z, v_mag, r, g, b]`; `r < 0` selects default white.
    #[wasm_bindgen(js_name = setStars)]
    pub fn set_stars(&self, packed: js_sys::Float32Array) -> js_sys::Promise {
        let raw = packed.to_vec();
        if !raw.len().is_multiple_of(STAR_STRIDE_F32) {
            return rejected(
                ArgumentError::Invalid {
                    what: "stars",
                    source: serde::de::Error::custom(
                        "packed star array length must be a multiple of 7",
                    ),
                }
                .into(),
            );
        }
        let mut stars = Vec::with_capacity(raw.len() / STAR_STRIDE_F32);
        for &[ex, ey, ez, v_mag, r, g, b] in raw.as_chunks::<STAR_STRIDE_F32>().0 {
            let Ok(dir) = EcefDirection::new(f64::from(ex), f64::from(ey), f64::from(ez)) else {
                continue;
            };
            let color = (r >= 0.0).then_some([r, g, b]);
            if let Ok(star) = Star::new(dir, v_mag, color) {
                stars.push(star);
            }
        }
        settle_call!(self, |map| {
            map.context_mut()?.set_stars(stars);
            Ok::<_, JSError>(())
        })
    }
}
