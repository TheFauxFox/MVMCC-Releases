//! Reading HTTP bodies with a size cap.

/// The one way the app builds an HTTP client: same user agent, a timeout for the whole
/// request.
pub fn client(timeout: std::time::Duration) -> Result<reqwest::Client, reqwest::Error> {
    reqwest::Client::builder()
        .user_agent(concat!("MVMCC/", env!("CARGO_PKG_VERSION")))
        .timeout(timeout)
        .build()
}

/// Why a body wasn't read.
#[derive(Debug)]
pub enum BodyError {
    /// Longer than the cap, by its `Content-Length` or by what arrived.
    TooLarge,
    /// The connection failed part way.
    Interrupted(reqwest::Error),
}

impl std::fmt::Display for BodyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TooLarge => f.write_str("larger than expected"),
            Self::Interrupted(err) => write!(f, "download interrupted ({err})"),
        }
    }
}

/// The body, read a chunk at a time, so a server that sends no length (or lies about it)
/// can't make us hold more than `max` bytes.
pub async fn read_capped(
    mut response: reqwest::Response,
    max: usize,
) -> Result<Vec<u8>, BodyError> {
    if response.content_length().is_some_and(|n| n > max as u64) {
        return Err(BodyError::TooLarge);
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(BodyError::Interrupted)? {
        if body.len() + chunk.len() > max {
            return Err(BodyError::TooLarge);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    /// Serves `body` once per connection; chunked (no length) when `chunked`.
    async fn serve(body: Vec<u8>, chunked: bool) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let body = body.clone();
                tokio::spawn(async move {
                    let mut request = vec![0; 4096];
                    let _ = stream.read(&mut request).await;
                    if chunked {
                        let head = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
                        let _ = stream.write_all(head.as_bytes()).await;
                        for part in body.chunks(1000) {
                            let size = format!("{:x}\r\n", part.len());
                            let _ = stream.write_all(size.as_bytes()).await;
                            let _ = stream.write_all(part).await;
                            let _ = stream.write_all(b"\r\n").await;
                        }
                        let _ = stream.write_all(b"0\r\n\r\n").await;
                    } else {
                        let head = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = stream.write_all(head.as_bytes()).await;
                        let _ = stream.write_all(&body).await;
                    }
                });
            }
        });
        url
    }

    async fn read(url: &str, max: usize) -> Result<Vec<u8>, BodyError> {
        let response = reqwest::get(url).await.unwrap();
        read_capped(response, max).await
    }

    #[tokio::test]
    async fn bodies_within_the_cap_are_read_whole() {
        for chunked in [false, true] {
            let url = serve(vec![7; 5000], chunked).await;
            assert_eq!(read(&url, 5000).await.unwrap(), vec![7; 5000]);
        }
    }

    #[tokio::test]
    async fn bodies_past_the_cap_are_refused_with_or_without_a_length() {
        for chunked in [false, true] {
            let url = serve(vec![7; 5001], chunked).await;
            assert!(
                matches!(read(&url, 5000).await, Err(BodyError::TooLarge)),
                "chunked {chunked}"
            );
        }
    }
}
