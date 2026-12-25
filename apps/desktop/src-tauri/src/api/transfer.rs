//! Time limits for requests that carry file content. Their duration grows with
//! the file and shrinks with the line, so there is no total limit, only one on
//! silence.

use anyhow::{anyhow, Result};
use futures_util::{Stream, StreamExt as _};
use reqwest::{Client, RequestBuilder, Response};
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::time::Instant;

/// Total limit of every request that carries no file content.
pub(super) const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

/// Longest silence inside a transfer. Below the 60 s after which Windows gives
/// up on a hydration request that makes no progress.
const IDLE_TIMEOUT: Duration = Duration::from_secs(45);

/// Longest wait for the answer to an upload once the last piece is handed to
/// the transport: the socket buffer still has to drain, and the server then
/// rebuilds, hashes and commits the file.
const SETTLE_TIMEOUT: Duration = Duration::from_secs(300);

#[derive(Clone)]
pub(crate) struct Transfer {
    /// reqwest's `read_timeout` restarts with every piece of the response body.
    pub download: Client,
    /// Without it: until the response headers arrive, `read_timeout` runs from
    /// the start of the request and would cut off every longer upload.
    pub upload:   Client,
    idle:         Duration,
    settle:       Duration,
}

impl Default for Transfer {
    fn default() -> Self {
        Self::new(IDLE_TIMEOUT, SETTLE_TIMEOUT)
    }
}

impl Transfer {
    pub fn new(idle: Duration, settle: Duration) -> Self {
        let builder = || Client::builder().connect_timeout(Duration::from_secs(10));
        Self {
            download: builder().read_timeout(idle).build().expect("failed to build reqwest client"),
            upload:   builder().build().expect("failed to build reqwest client"),
            idle,
            settle,
        }
    }

    /// Send `req`, built on [`Transfer::upload`], with the `len` bytes of
    /// `pieces` as its body and read the response with `answer`. Fails when the
    /// transport takes no piece for the idle limit, or the answer is not read
    /// within the settle limit after the last one.
    pub async fn send_upload<S, T, F, Fut>(
        &self,
        req:    RequestBuilder,
        len:    u64,
        pieces: S,
        answer: F,
    ) -> Result<T>
    where
        S:   Stream<Item = std::io::Result<bytes::Bytes>> + Send + 'static,
        F:   FnOnce(Response) -> Fut,
        Fut: Future<Output = Result<T>>,
    {
        // When the last piece was taken, and how many bytes so far.
        let progress = Arc::new(Mutex::new((Instant::now(), 0u64)));
        let seen     = progress.clone();
        let body     = reqwest::Body::wrap_stream(pieces.inspect(move |piece| {
            if let Ok(piece) = piece {
                let mut seen = seen.lock().unwrap();
                *seen = (Instant::now(), seen.1 + piece.len() as u64);
            }
        }));
        let request = async {
            let res = req.header(reqwest::header::CONTENT_LENGTH, len).body(body).send().await?;
            answer(res).await
        };
        let stalled = async {
            loop {
                let (last, sent) = *progress.lock().unwrap();
                let limit = if sent >= len { self.settle } else { self.idle };
                if last.elapsed() >= limit {
                    return anyhow!("upload stalled: no progress for {limit:?} after {sent} of {len} bytes");
                }
                // Not past the idle limit: the last piece may go out meanwhile.
                tokio::time::sleep_until(last + limit).await;
            }
        };
        tokio::select! {
            result = request => result,
            error  = stalled => Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{ApiClient, ApiSnapshot, TransferStats};
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::{TcpListener, TcpStream};

    const fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    /// A server that runs `serve` on the first connection.
    async fn serve_one<F, Fut>(serve: F) -> String
    where
        F:   FnOnce(TcpStream) -> Fut + Send + 'static,
        Fut: Future<Output = ()> + Send,
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { serve(listener.accept().await.unwrap().0).await });
        url
    }

    fn client(url: String, request: Duration, idle: Duration) -> ApiClient {
        let mut c = ApiClient::with_limits(
            url, Arc::new(TransferStats::default()), request, Transfer::new(idle, ms(5_000)),
        );
        c.set_token("t");
        c
    }

    /// Sends ten bytes, `pause` apart, or stops after `stall_after` of them.
    async fn trickle(mut s: TcpStream, pause: Duration, stall_after: usize) {
        let _ = s.read(&mut [0; 4096]).await;
        s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\n").await.unwrap();
        for i in 0..10 {
            if i == stall_after {
                std::future::pending::<()>().await;
            }
            tokio::time::sleep(pause).await;
            s.write_all(b"x").await.unwrap();
        }
        tokio::time::sleep(ms(1_000)).await;
    }

    async fn download(api: &ApiClient) -> Result<u64> {
        let stream = api.download_stream("r1", "/a", false, None).await?;
        stream.drain_to(&mut Vec::new()).await
    }

    #[tokio::test]
    async fn a_slow_but_steady_download_outlives_the_request_timeout() {
        let url = serve_one(|s| trickle(s, ms(100), 10)).await;
        let got = download(&client(url, ms(500), ms(400))).await;
        assert_eq!(got.expect("the body kept coming"), 10);
    }

    #[tokio::test]
    async fn a_download_that_goes_silent_fails() {
        let url = serve_one(|s| trickle(s, ms(10), 3)).await;
        let api = client(url, ms(60_000), ms(300));
        let got = tokio::time::timeout(ms(5_000), download(&api)).await;
        assert!(got.expect("still waiting for a silent server").is_err());
    }

    const UPLOAD: usize = 32 << 20;

    /// Takes an upload 256 KiB per `pause` and answers it.
    async fn take_slowly(mut s: TcpStream, pause: Duration) {
        let mut buf = vec![0; 256 << 10];
        let mut got = 0;
        while got < UPLOAD {
            match s.read_exact(&mut buf[..(256 << 10).min(UPLOAD - got)]).await {
                Ok(n) => got += n,
                Err(_) => return,
            }
            tokio::time::sleep(pause).await;
        }
        let _ = s.read(&mut buf).await;
        s.write_all(b"HTTP/1.1 204 No Content\r\n\r\n").await.unwrap();
        tokio::time::sleep(ms(1_000)).await;
    }

    async fn upload(api: &ApiSnapshot) -> Result<()> {
        api.upload_chunk("r1", "u1", 0, bytes::Bytes::from(vec![0; UPLOAD])).await
    }

    #[tokio::test]
    async fn a_slow_but_steady_upload_outlives_the_request_timeout() {
        let url = serve_one(|s| take_slowly(s, ms(15))).await;
        let api = client(url, ms(500), ms(1_000)).snapshot().unwrap();
        let started = Instant::now();
        upload(&api).await.expect("the server kept taking");
        assert!(started.elapsed() > ms(1_000), "too fast to prove anything");
    }

    #[tokio::test]
    async fn an_upload_nobody_takes_fails() {
        let url = serve_one(|s| async move {
            let _open = s;
            std::future::pending::<()>().await;
        }).await;
        let api = client(url, ms(60_000), ms(300)).snapshot().unwrap();
        let got = tokio::time::timeout(ms(5_000), upload(&api)).await;
        let error = got.expect("still waiting for a silent server").unwrap_err();
        assert!(error.to_string().contains("upload stalled"), "{error:#}");
    }
}
