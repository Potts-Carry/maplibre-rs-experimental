//! The connections behind the native transport, and how long a silent server may hold one.

use std::{sync::LazyLock, time::Duration};

use reqwest::{Client, ClientBuilder};

const USER_AGENT: &str = concat!(
    "maplibre-rs/",
    env!("CARGO_PKG_VERSION"),
    " (+https://github.com/maplibre/maplibre-rs)"
);

/// How long a server may keep a request waiting.
#[derive(Clone, Copy)]
pub(super) struct Patience {
    /// Until the connection stands.
    pub connect: Duration,
    /// Without a byte of the answer. Every byte starts it anew, so a slow answer is not cut off.
    pub silence: Duration,
}

impl Patience {
    const USUAL: Self = Self {
        connect: Duration::from_secs(10),
        silence: Duration::from_secs(30),
    };
}

/// The clients that requests go out by.
#[derive(Clone)]
pub(super) struct Connections {
    /// For whole bodies.
    pub direct: Client,
    /// For byte ranges, such as those of PMTiles archives. They must count uncompressed bytes,
    /// so this one does not ask for gzip.
    pub range: Client,
}

static SHARED: LazyLock<Connections> = LazyLock::new(|| Connections::new(Patience::USUAL));

impl Connections {
    /// The ones every transport of the process uses.
    pub fn shared() -> Self {
        SHARED.clone()
    }

    pub fn new(patience: Patience) -> Self {
        Self {
            direct: client(patience, |builder| builder),
            range: client(patience, ClientBuilder::no_gzip),
        }
    }
}

fn client(patience: Patience, adjust: fn(ClientBuilder) -> ClientBuilder) -> Client {
    // Public tile servers such as OpenStreetMap reject requests without a User-Agent.
    let builder = Client::builder()
        .user_agent(USER_AGENT)
        .connect_timeout(patience.connect)
        .read_timeout(patience.silence);
    match adjust(builder).build() {
        Ok(client) => client,
        Err(error) => {
            tracing::warn!(%error, "cannot build the HTTP client with its settings");
            Client::new()
        }
    }
}
