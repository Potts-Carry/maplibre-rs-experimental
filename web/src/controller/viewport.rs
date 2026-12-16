//! Camera-change observation and cross-projection `project` / `unproject` viewport queries.

use maplibre::coords::LatLon;
use serde::Serialize;
use wasm_bindgen::prelude::*;

use super::{
    flatten,
    options::{read, CameraState, FromJsJson, LngLat},
    rejected, settle, settle_call, with_controller_handle, write_js, MapController,
};
use crate::error::{ArgumentError, JSError};

#[derive(Clone, Copy, Debug)]
struct ScreenPoint([f64; 2]);

impl FromJsJson for ScreenPoint {
    fn from_json_value(value: &serde_json::Value) -> Result<Self, serde_json::Error> {
        if let Some(items) = value.as_array() {
            let [x, y] = items.as_slice() else {
                return Err(serde::de::Error::custom("expected [x, y]"));
            };
            let (Some(x), Some(y)) = (x.as_f64(), y.as_f64()) else {
                return Err(serde::de::Error::custom("expected numeric [x, y]"));
            };
            return Ok(Self([x, y]));
        }
        if let Some(obj) = value.as_object() {
            let x = obj
                .get("x")
                .and_then(serde_json::Value::as_f64)
                .ok_or_else(|| serde::de::Error::custom("missing or invalid `x`"))?;
            let y = obj
                .get("y")
                .and_then(serde_json::Value::as_f64)
                .ok_or_else(|| serde::de::Error::custom("missing or invalid `y`"))?;
            return Ok(Self([x, y]));
        }
        Err(serde::de::Error::custom("expected [x, y] or {x, y}"))
    }
}

#[derive(Serialize)]
struct ScreenPointResult(Option<[f64; 2]>);

#[derive(Serialize)]
struct LngLatResult(Option<[f64; 2]>);

#[wasm_bindgen]
impl MapController {
    /// Subscribes to synchronous post-frame camera updates across every build; passing
    /// `null`/`undefined` detaches the watcher so zero per-frame work runs.
    #[wasm_bindgen(js_name = setCameraListener)]
    pub fn set_camera_listener(&self, callback: Option<js_sys::Function>) {
        self.camera_watcher.borrow_mut().take();
        let Some(callback) = callback else {
            return;
        };

        let mut last_rev: Option<u64> = None;
        let reply = with_controller_handle!(&self.handle, |handle| {
            handle.until(move |map| {
                let Ok(context) = map.context() else {
                    return None;
                };
                let rev = context.camera_revision();
                if last_rev != Some(rev) {
                    last_rev = Some(rev);
                    if let Ok(value) = write_js(&CameraState::of(context)) {
                        drop(callback.call1(&JsValue::NULL, &value));
                    }
                }
                None
            })
        });
        *self.camera_watcher.borrow_mut() = Some(reply);
    }

    /// Projects `[lng, lat]` or `{lng, lat}` into CSS pixels `[x, y]`, or `null` behind the
    /// camera or globe horizon.
    pub fn project(&self, lng_lat: JsValue) -> js_sys::Promise {
        match read::<LngLat>(&lng_lat, "lngLat") {
            Ok(loc) => settle_call!(self, |map| {
                let pt = map.context()?.project_lat_lon(LatLon::from(loc), None);
                Ok::<_, JSError>(ScreenPointResult(pt))
            }),
            Err(error) => rejected(error),
        }
    }

    /// Batch-projects packed `[lng0, lat0, lng1, lat1, ...]` coordinates into packed
    /// `[x0, y0, ...]` `Float64Array`, encoding occluded or sky points as `[NaN, NaN]`.
    #[wasm_bindgen(js_name = projectPoints)]
    pub fn project_points(&self, lng_lats: js_sys::Float64Array) -> js_sys::Promise {
        if self.handle.is_closed() {
            let empty: JsValue = js_sys::Float64Array::new_with_length(0).into();
            return js_sys::Promise::resolve(&empty);
        }
        let raw = lng_lats.to_vec();
        if !raw.len().is_multiple_of(2) {
            return rejected(
                ArgumentError::Invalid {
                    what: "lngLats",
                    source: serde::de::Error::custom("lngLats length must be a multiple of 2"),
                }
                .into(),
            );
        }
        let locs: Vec<LatLon> = raw
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&[lng, lat]| LatLon::new(lat, lng))
            .collect();
        let reply = with_controller_handle!(&self.handle, |handle| {
            handle.call(move |map| {
                let projected = map.context()?.project_lat_lons(&locs, None);
                let mut out = Vec::with_capacity(projected.len() * 2);
                for pt in projected {
                    match pt {
                        Some([x, y]) => {
                            out.push(x);
                            out.push(y);
                        }
                        None => {
                            out.push(f64::NAN);
                            out.push(f64::NAN);
                        }
                    }
                }
                Ok::<_, JSError>(out)
            })
        });
        wasm_bindgen_futures::future_to_promise(async move {
            match flatten(reply).await {
                Ok(out) => Ok(js_sys::Float64Array::from(out.as_slice()).into()),
                Err(JSError::Closed(_)) => Ok(js_sys::Float64Array::new_with_length(0).into()),
                Err(err) => Err(err.into()),
            }
        })
    }

    /// Unprojects CSS pixels `[x, y]` or `{x, y}` onto the ground surface, returning `[lng, lat]`
    /// or `null` when pointing into sky or space.
    pub fn unproject(&self, point: JsValue) -> js_sys::Promise {
        match read::<ScreenPoint>(&point, "point") {
            Ok(ScreenPoint(px)) => settle_call!(self, |map| {
                let coords = map
                    .context()?
                    .unproject_pixel(px)
                    .map(|loc| [loc.longitude, loc.latitude]);
                Ok::<_, JSError>(LngLatResult(coords))
            }),
            Err(error) => rejected(error),
        }
    }
}
