//! A small reqwest-backed [`gpui::http_client::HttpClient`] for the Android bring-up.
//!
//! GPUI defaults to `NullHttpClient`, which makes every remote image fail. Sonora's artwork
//! loader uses that client, so album covers stay placeholders until this exists.

use std::sync::Arc;
use std::time::Duration;

use futures::AsyncReadExt as _;
use gpui::http_client::http::{HeaderValue, Response};
use gpui::http_client::{AsyncBody, HttpClient, Request, Url};
use tokio::runtime::Runtime;

pub struct AndroidHttpClient {
    client: reqwest13::Client,
    runtime: Arc<Runtime>,
    user_agent: HeaderValue,
}

impl AndroidHttpClient {
    pub fn new() -> anyhow::Result<Self> {
        let runtime = Arc::new(
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_name("sonora-http")
                .enable_all()
                .build()?,
        );
        // Artwork is dozens of handshakes at library load; reqwest's default Android
        // verifier parses a CRL in the Java heap per handshake and GC-thrashes the app.
        // Share music's webpki-roots setup instead.
        let client = music::tls::preconfigure(reqwest13::Client::builder())
            .user_agent("sonora")
            .timeout(Duration::from_secs(30))
            .build()?;
        Ok(Self {
            client,
            runtime,
            user_agent: HeaderValue::from_static("sonora"),
        })
    }
}

impl HttpClient for AndroidHttpClient {
    fn user_agent(&self) -> Option<&HeaderValue> {
        Some(&self.user_agent)
    }

    fn proxy(&self) -> Option<&Url> {
        None
    }

    fn send(
        &self,
        request: Request<AsyncBody>,
    ) -> futures::future::BoxFuture<'static, anyhow::Result<Response<AsyncBody>>> {
        let client = self.client.clone();
        let runtime = self.runtime.clone();

        Box::pin(async move {
            runtime
                .spawn(async move {
                    let (parts, mut body) = request.into_parts();
                    let mut bytes = Vec::new();
                    body.read_to_end(&mut bytes).await?;

                    let incoming = client
                        .request(parts.method, parts.uri.to_string())
                        .headers(parts.headers)
                        .body(bytes)
                        .send()
                        .await
                        .map_err(|error| {
                            log::error!(
                                "android http: request failed: connect={} timeout={} request={}: {error}",
                                error.is_connect(),
                                error.is_timeout(),
                                error.is_request()
                            );
                            let mut source = std::error::Error::source(&error);
                            while let Some(cause) = source {
                                log::error!("android http:   caused by: {cause}");
                                source = cause.source();
                            }
                            anyhow::Error::new(error)
                        })?;
                    let status = incoming.status();
                    let bytes = incoming.bytes().await?;

                    Ok::<_, anyhow::Error>(
                        Response::builder()
                            .status(status)
                            .body(AsyncBody::from(bytes.to_vec()))?,
                    )
                })
                .await?
        })
    }
}
