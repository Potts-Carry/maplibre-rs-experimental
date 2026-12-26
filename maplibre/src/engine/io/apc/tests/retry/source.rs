use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};

use image::ImageEncoder;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    task::JoinHandle,
};

#[derive(Clone)]
pub(super) enum Response {
    Status(u16),
    /// A status with a pause in seconds that the server asks for.
    RetryAfter(u16, u64),
    Image,
    Corrupt,
    Bytes(Vec<u8>),
    Disconnect,
}

#[derive(Default)]
pub(super) struct Gate {
    blocked: AtomicBool,
    pub entered: tokio::sync::Notify,
    pub release: tokio::sync::Notify,
}

pub(super) struct Source {
    pub url: String,
    routes: crate::platform::http_client::InProcessRoutes,
    response: Arc<Mutex<Response>>,
    healthy: Arc<Mutex<Response>>,
    requests: Arc<Mutex<Vec<String>>>,
    tasks: [JoinHandle<()>; 2],
    gate: Arc<Gate>,
}

impl Source {
    pub async fn new() -> Self {
        let [listener, healthy_listener] = neighbours().await;
        let url = format!("http://{}", listener.local_addr().expect("address"));
        // A failure of the tile. 429 and 503 are the server's, which is then left alone.
        let response = Arc::new(Mutex::new(Response::Status(500)));
        let healthy = Arc::new(Mutex::new(Response::Image));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let gate = Arc::new(Gate::default());
        let tasks = [listener, healthy_listener].map(|listener| {
            let healthy_reply = healthy.clone();
            let replies = response.clone();
            let observed = requests.clone();
            let worker_gate = gate.clone();
            tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut bytes = [0; 4096];
                let read = stream.read(&mut bytes).await.expect("request headers");
                let request = String::from_utf8_lossy(&bytes[..read]).into_owned();
                observed.lock().expect("request log").push(request.clone());
                if request.contains("/unstable/")
                    && worker_gate.blocked.swap(false, Ordering::SeqCst)
                {
                    worker_gate.entered.notify_one();
                    worker_gate.release.notified().await;
                }
                let response = if request.contains("/healthy/") {
                    healthy_reply.lock().expect("healthy response").clone()
                } else {
                    replies.lock().expect("response").clone()
                };
                if matches!(response, Response::Disconnect) {
                    continue;
                }
                let mut asked = String::new();
                let (status, body) = match response {
                    Response::Status(status) => (status, Vec::new()),
                    Response::RetryAfter(status, seconds) => {
                        asked = format!("Retry-After: {seconds}\r\n");
                        (status, Vec::new())
                    }
                    Response::Image => (200, png()),
                    Response::Corrupt => (200, vec![255]),
                    Response::Bytes(bytes) => (200, bytes),
                    Response::Disconnect => unreachable!(),
                };
                let headers = format!(
                    "HTTP/1.1 {status} test\r\n{asked}Content-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                stream
                    .write_all(headers.as_bytes())
                    .await
                    .expect("response headers");
                stream.write_all(&body).await.expect("response body");
            }
            })
        });
        let handler = Self::make_handler(
            gate.clone(),
            requests.clone(),
            healthy.clone(),
            response.clone(),
        );
        let routes = crate::platform::http_client::InProcessRoutes::new();
        routes.register(healthy_url(&url), handler.clone());
        routes.register(url.clone(), handler);
        Self {
            url,
            routes,
            response,
            healthy,
            requests,
            tasks,
            gate,
        }
    }

    pub fn routes(&self) -> crate::platform::http_client::InProcessRoutes {
        self.routes.clone()
    }

    fn make_handler(
        gate: Arc<Gate>,
        requests: Arc<Mutex<Vec<String>>>,
        healthy: Arc<Mutex<Response>>,
        response: Arc<Mutex<Response>>,
    ) -> crate::platform::http_client::InProcessHandler {
        Arc::new(
            move |url: &str, range: Option<crate::io::source_client::ByteRange>| {
                let gate = gate.clone();
                let requests = requests.clone();
                let healthy = healthy.clone();
                let response = response.clone();
                let url_owned = url.to_owned();

                Box::pin(async move {
                    let request = format!("GET {url_owned} HTTP/1.1\r\n\r\n");
                    requests.lock().expect("request log").push(request.clone());

                    if request.contains("/unstable/") && gate.blocked.swap(false, Ordering::SeqCst)
                    {
                        gate.entered.notify_one();
                        gate.release.notified().await;
                    }

                    let resp = if request.contains("/healthy/") {
                        healthy.lock().expect("healthy response").clone()
                    } else {
                        response.lock().expect("response").clone()
                    };

                    if matches!(resp, Response::Disconnect) {
                        return Err(crate::io::source_client::SourceFetchError::temporary(
                            std::io::Error::new(
                                std::io::ErrorKind::UnexpectedEof,
                                "connection closed before message completed",
                            ),
                        ));
                    }

                    let mut asked = None;
                    let (status, body) = match resp {
                        Response::Status(status) => (status, Vec::new()),
                        Response::RetryAfter(status, seconds) => {
                            asked = Some(std::time::Duration::from_secs(seconds));
                            (status, Vec::new())
                        }
                        Response::Image => (200, png()),
                        Response::Corrupt => (200, vec![255]),
                        Response::Bytes(bytes) => (200, bytes),
                        Response::Disconnect => unreachable!(),
                    };

                    if status == 404 {
                        return Err(crate::io::source_client::SourceFetchError::not_found(
                            &url_owned,
                        ));
                    }

                    if (400..600).contains(&status) {
                        #[derive(Debug, thiserror::Error)]
                        #[error("HTTP status {0}")]
                        struct MockStatusError(u16);

                        return Err(crate::io::source_client::SourceFetchError::http_response(
                            &url_owned,
                            status,
                            MockStatusError(status),
                        )
                        .with_retry_after(asked));
                    }

                    if let Some(range) = range {
                        range.slice(&url_owned, &body).map(<[u8]>::to_vec)
                    } else {
                        Ok(body)
                    }
                })
            },
        )
    }
    pub fn block_unstable(&self) -> Arc<Gate> {
        self.gate.blocked.store(true, Ordering::SeqCst);
        self.gate.clone()
    }
    pub fn set_healthy(&self, response: Response) {
        *self.healthy.lock().expect("healthy response") = response;
    }
    pub fn set(&self, response: Response) {
        *self.response.lock().expect("response") = response;
    }
    /// Whether a request for `path` reached the server.
    pub fn requested(&self, path: &str) -> bool {
        self.requests
            .lock()
            .expect("requests")
            .iter()
            .any(|request| request.contains(path))
    }
    pub fn requests(&self) -> usize {
        self.requests.lock().expect("requests").len()
    }
    /// How many requests for `path` reached the server.
    pub fn requests_for(&self, path: &str) -> usize {
        self.requests
            .lock()
            .expect("requests")
            .iter()
            .filter(|request| request.contains(path))
            .count()
    }
}

impl Drop for Source {
    fn drop(&mut self) {
        self.routes.unregister(&self.url);
        self.routes.unregister(&healthy_url(&self.url));
        for task in &self.tasks {
            task.abort();
        }
    }
}

/// The address of the source that works. It counts as another server, so that it is not left
/// alone together with the unstable one.
pub(super) fn healthy_url(url: &str) -> String {
    let (host, port) = url.rsplit_once(':').expect("a port");
    let port: u16 = port.parse().expect("a port number");
    format!("{host}:{}", port + 1)
}

/// Two servers of this machine at ports next to each other.
async fn neighbours() -> [TcpListener; 2] {
    loop {
        let first = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("local source");
        let port = first.local_addr().expect("address").port();
        let Some(next) = port.checked_add(1) else {
            continue;
        };
        if let Ok(second) = TcpListener::bind(("127.0.0.1", next)).await {
            return [first, second];
        }
    }
}

fn png() -> Vec<u8> {
    let mut bytes = Vec::new();
    image::codecs::png::PngEncoder::new(&mut bytes)
        .write_image(&[128, 100, 0, 255], 1, 1, image::ExtendedColorType::Rgba8)
        .expect("PNG");
    bytes
}
