//! Servers that take a connection and then stop, or almost stop, sending.

use std::time::Duration;

use tokio::{net::TcpStream, time};

use super::*;
use crate::platform::http_client::connections::Patience;

const SILENCE: Duration = Duration::from_secs(1);
/// Far more than any request here may take.
const TOO_LONG: Duration = Duration::from_secs(20);
const HEAD: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\nConnection: close\r\n\r\n";

fn impatient(cache: Option<PathBuf>) -> ReqwestHttpClient {
    ReqwestHttpClient {
        connections: Connections::new(Patience {
            connect: TOO_LONG,
            silence: SILENCE,
        }),
        ..ReqwestHttpClient::new(cache)
    }
}

/// Accepts connections one by one and lets `answer` have each, with the request already read.
async fn serve<F>(answer: fn(TcpStream) -> F) -> String
where
    F: Future<Output = ()> + Send + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("a port");
    let url = format!("http://{}/tile", listener.local_addr().expect("address"));
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut request = [0; 4096];
            if matches!(stream.read(&mut request).await, Ok(read) if read > 0) {
                tokio::spawn(answer(stream));
            }
        }
    });
    url
}

async fn says_nothing(stream: TcpStream) {
    std::future::pending::<()>().await;
    drop(stream);
}

async fn stops_halfway(mut stream: TcpStream) {
    drop(stream.write_all(HEAD).await);
    drop(stream.write_all(b"abc").await);
    says_nothing(stream).await;
}

/// Takes longer than [`SILENCE`] in all, but never pauses for as long.
async fn dawdles(mut stream: TcpStream) {
    drop(stream.write_all(HEAD).await);
    let mut pauses = time::interval(SILENCE / 4);
    for byte in b"abcdef" {
        pauses.tick().await;
        drop(stream.write_all(&[*byte]).await);
    }
}

fn requests(url: &str) -> [HttpRequest; 3] {
    let request = || HttpRequest::new(url, ResourceKind::Tile);
    let volatile = request().with_cache_policy(CachePolicy::Volatile);
    let range = ByteRange {
        offset: 0,
        length: 6,
    };
    [request(), volatile, request().with_range(range)]
}

#[tokio::test]
async fn a_server_that_stops_answering_fails_the_request_for_a_retry() {
    let cache_dir = std::env::temp_dir().join(format!(
        "maplibre-silent-server-test-{}",
        std::process::id()
    ));
    for url in [serve(says_nothing).await, serve(stops_halfway).await] {
        for cache in [None, Some(cache_dir.clone())] {
            let client = impatient(cache);
            for request in requests(&url) {
                let answer = time::timeout(TOO_LONG, client.fetch_request(&request)).await;
                let error = answer
                    .expect("the request ends")
                    .expect_err("no whole answer");
                assert!(error.is_retryable(), "{}", error.describe());
            }
        }
    }
    drop(std::fs::remove_dir_all(&cache_dir));
}

#[tokio::test]
async fn a_slow_server_that_keeps_sending_is_heard_out() {
    let url = serve(dawdles).await;
    let client = impatient(None);
    for request in requests(&url) {
        let body = client.fetch_request(&request).await;
        assert_eq!(body.expect("the whole answer"), b"abcdef");
    }
}
