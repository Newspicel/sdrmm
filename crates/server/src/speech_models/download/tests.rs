use std::sync::{Arc, Mutex};

use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

use super::*;

const NO_PAUSE: Retry = Retry {
    attempts: 3,
    pause: Duration::ZERO,
};

fn body() -> Vec<u8> {
    (0..=255u8).cycle().take(10_000).collect()
}

fn artifact(body: &[u8]) -> ModelArtifact {
    ModelArtifact {
        bytes: body.len() as u64,
        sha256: hex(&Sha256::digest(body)).leak(),
    }
}

/// A file server for one body. Connection `n` stops at byte `cuts[n]` when there is one;
/// every request's `Range` start is kept in order.
struct Server {
    url: String,
    ranges: Arc<Mutex<Vec<Option<u64>>>>,
}

async fn serve(body: Vec<u8>, ranges_honoured: bool, cuts: Vec<usize>) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/model", listener.local_addr().unwrap());
    let ranges = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&ranges);
    tokio::spawn(async move {
        for connection in 0..usize::MAX {
            let (mut socket, _) = listener.accept().await.unwrap();
            let range = read_range(&mut socket).await;
            seen.lock().unwrap().push(range);
            let start = if ranges_honoured {
                range.unwrap_or(0)
            } else {
                0
            };
            let end = cuts.get(connection).copied().unwrap_or(body.len());
            reply(&mut socket, &body, start as usize, end).await;
        }
    });
    Server { url, ranges }
}

async fn read_range(socket: &mut TcpStream) -> Option<u64> {
    let mut request = Vec::new();
    let mut buffer = [0; 1024];
    while !request.windows(4).any(|window| window == b"\r\n\r\n") {
        let read = socket.read(&mut buffer).await.unwrap();
        request.extend_from_slice(&buffer[..read]);
    }
    String::from_utf8(request)
        .unwrap()
        .lines()
        .find_map(|line| {
            line.to_ascii_lowercase()
                .strip_prefix("range: bytes=")?
                .strip_suffix('-')?
                .parse()
                .ok()
        })
}

async fn reply(socket: &mut TcpStream, body: &[u8], start: usize, end: usize) {
    let length = body.len() - start;
    let head = if start > 0 {
        format!(
            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {start}-{}/{}\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n",
            body.len() - 1,
            body.len()
        )
    } else {
        format!("HTTP/1.1 200 OK\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n")
    };
    socket.write_all(head.as_bytes()).await.unwrap();
    socket
        .write_all(&body[start..end.max(start)])
        .await
        .unwrap();
    socket.shutdown().await.unwrap();
}

async fn fetch(
    server: &Server,
    partial: &Path,
    artifact: ModelArtifact,
    retry: &Retry,
) -> (Result<(), String>, u64) {
    let client = Client::builder().no_proxy().build().unwrap();
    let download = Download {
        client: &client,
        url: &server.url,
        partial,
        artifact,
    };
    let mut last = 0;
    let outcome = download.run(retry, |received| last = received).await;
    (outcome, last)
}

#[tokio::test]
async fn a_broken_download_resumes_where_it_stopped() {
    let body = body();
    let server = serve(body.clone(), true, vec![4_000]).await;
    let dir = tempfile::tempdir().unwrap();
    let partial = dir.path().join("model.part");
    let (outcome, last) = fetch(&server, &partial, artifact(&body), &NO_PAUSE).await;
    assert_eq!(outcome, Ok(()));
    assert_eq!(last, body.len() as u64);
    assert_eq!(std::fs::read(&partial).unwrap(), body);
    assert_eq!(*server.ranges.lock().unwrap(), [None, Some(4_000)]);
}

#[tokio::test]
async fn a_partial_from_an_earlier_run_asks_only_for_the_rest() {
    let body = body();
    let server = serve(body.clone(), true, vec![]).await;
    let dir = tempfile::tempdir().unwrap();
    let partial = dir.path().join("model.part");
    std::fs::write(&partial, &body[..3_000]).unwrap();
    let (outcome, _) = fetch(&server, &partial, artifact(&body), &NO_PAUSE).await;
    assert_eq!(outcome, Ok(()));
    assert_eq!(std::fs::read(&partial).unwrap(), body);
    assert_eq!(*server.ranges.lock().unwrap(), [Some(3_000)]);
}

#[tokio::test]
async fn a_server_without_ranges_starts_over() {
    let body = body();
    let server = serve(body.clone(), false, vec![]).await;
    let dir = tempfile::tempdir().unwrap();
    let partial = dir.path().join("model.part");
    std::fs::write(&partial, &body[..3_000]).unwrap();
    let (outcome, _) = fetch(&server, &partial, artifact(&body), &NO_PAUSE).await;
    assert_eq!(outcome, Ok(()));
    assert_eq!(std::fs::read(&partial).unwrap(), body);
}

#[tokio::test]
async fn a_partial_that_does_not_match_is_thrown_away() {
    let body = body();
    let server = serve(body.clone(), true, vec![]).await;
    let dir = tempfile::tempdir().unwrap();
    let partial = dir.path().join("model.part");
    std::fs::write(&partial, vec![7; 3_000]).unwrap();
    let (outcome, _) = fetch(&server, &partial, artifact(&body), &NO_PAUSE).await;
    assert_eq!(outcome, Err("download does not match its checksum".into()));
    assert!(!partial.exists());
}

#[tokio::test]
async fn the_last_broken_try_keeps_its_bytes_for_the_next_download() {
    let body = body();
    let server = serve(body.clone(), true, vec![4_000, 4_000]).await;
    let dir = tempfile::tempdir().unwrap();
    let partial = dir.path().join("model.part");
    let retry = Retry {
        attempts: 2,
        pause: Duration::ZERO,
    };
    let (outcome, last) = fetch(&server, &partial, artifact(&body), &retry).await;
    assert!(outcome.is_err());
    assert_eq!(last, 4_000);
    assert_eq!(std::fs::read(&partial).unwrap(), body[..4_000]);
}
