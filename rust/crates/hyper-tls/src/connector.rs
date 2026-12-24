//! Opening a client's connections.

use crate::MaybeHttpsStream;
use hyper::http::uri::Scheme;
use hyper::rt::{Read, Write};
use hyper::Uri;
use hyper_util::rt::TokioIo;
use ou_connect::{one_by_one, BoxError};
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};
use tokio_native_tls::TlsConnector;
use tower::{Service, ServiceExt};

/// Opens the connections of a client: `http` those of TCP, and `tls` makes them ones of TLS.
#[derive(Clone)]
pub struct HttpsConnector<T> {
    http: T,
    tls: TlsConnector,
}

impl<T> From<(T, TlsConnector)> for HttpsConnector<T> {
    fn from((http, tls): (T, TlsConnector)) -> Self {
        Self { http, tls }
    }
}

impl<T: fmt::Debug> fmt::Debug for HttpsConnector<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("HttpsConnector").field(&self.http).finish()
    }
}

impl<T> Service<Uri> for HttpsConnector<T>
where
    T: Service<Uri> + Clone + Send + 'static,
    T::Response: Read + Write + Send + Unpin,
    T::Error: Into<BoxError>,
    T::Future: Send,
{
    type Response = MaybeHttpsStream<T::Response>;
    type Error = BoxError;
    type Future = Pin<Box<dyn Future<Output = Result<Self::Response, BoxError>> + Send>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), BoxError>> {
        self.http.poll_ready(cx).map_err(Into::into)
    }

    fn call(&mut self, to: Uri) -> Self::Future {
        let http = self.http.clone();
        let tls = (to.scheme() == Some(&Scheme::HTTPS)).then(|| self.tls.clone());
        Box::pin(async move {
            let port = to.port_u16().unwrap_or(match tls {
                Some(_) => 443,
                None => 80,
            });
            let target = to.clone();
            let stream = one_by_one(port, move || {
                let opened = http.clone().oneshot(target.clone());
                async { opened.await.map_err(Into::into) }
            })
            .await?;
            let Some(tls) = tls else {
                return Ok(MaybeHttpsStream::Http(stream.into()));
            };
            let host = to.host().unwrap_or_default().trim_matches(['[', ']']);
            let stream = tls.connect(host, TokioIo::new(stream)).await?;
            Ok(MaybeHttpsStream::Https(TokioIo::new(stream)))
        })
    }
}
