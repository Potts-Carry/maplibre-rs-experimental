//! Gives up on a server that has stopped sending, without cutting off one that is only slow.

use std::time::Duration;

use futures::future::{select, Either};
use js_sys::{Promise, Reflect, Uint8Array};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::{AbortSignal, ReadableStreamDefaultReader, Response};

use super::{invalid_response, rejected, FetchError};
use crate::io::source_client::SourceFetchError;

/// How long a server may send nothing.
pub(super) const USUAL_PATIENCE: Duration = Duration::from_secs(30);

/// What `answer` from `url` comes to, or an error for a retry when it takes longer than
/// `patience`.
pub(super) async fn unless_silent(
    url: &str,
    answer: Promise,
    patience: Duration,
) -> Result<Result<JsValue, JsValue>, SourceFetchError> {
    let millis = u32::try_from(patience.as_millis()).unwrap_or(u32::MAX);
    let timer = AbortSignal::timeout_with_u32(millis);
    // The timer always runs out, so the promise and what waits for it are let go in the end.
    let late = Promise::new(&mut |resolve, _| timer.set_onabort(Some(&resolve)));
    match select(JsFuture::from(answer), JsFuture::from(late)).await {
        Either::Left((answer, _)) => Ok(answer),
        Either::Right(_) => Err(SourceFetchError::temporary(FetchError::Silent {
            url: url.to_owned(),
            silence: patience,
        })),
    }
}

/// The body of `response`, whose server may pause for `patience` between any two pieces.
pub(super) async fn read_body(
    url: &str,
    response: &Response,
    patience: Duration,
) -> Result<Vec<u8>, SourceFetchError> {
    let mut bytes = Vec::new();
    let Some(body) = response.body() else {
        return Ok(bytes);
    };
    let reader: ReadableStreamDefaultReader = body
        .get_reader()
        .dyn_into()
        .map_err(|_| invalid_response("not a stream reader"))?;
    loop {
        let piece = unless_silent(url, reader.read(), patience)
            .await?
            .map_err(|error| SourceFetchError::temporary(FetchError::from(error)))?;
        let done = Reflect::get(&piece, &JsValue::from_str("done")).map_err(rejected)?;
        if done.is_truthy() {
            return Ok(bytes);
        }
        let value = Reflect::get(&piece, &JsValue::from_str("value")).map_err(rejected)?;
        let value: Uint8Array = value
            .dyn_into()
            .map_err(|_| invalid_response("not a piece of a body"))?;
        bytes.extend(value.to_vec());
    }
}
