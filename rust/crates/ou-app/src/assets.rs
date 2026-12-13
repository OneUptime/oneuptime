//! `/oneuptime-assets`: the browser assets every server-rendered page loads,
//! as Node's `mountVendorAssets` (Common/Server/Utils/VendorAssets.ts)
//! serves them for every role - the vendored fonts, highlighter and
//! Tailwind runtime, the brand's images under `/brand`, and the docs' and
//! blog's mermaid under `/mermaid` - and a plain 404 for anything else
//! under the prefix, never a page.

use std::path::PathBuf;
use std::sync::Arc;

use axum::extract::State;
use axum::http::header::CONTENT_TYPE;
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;

use crate::frontend::files;

/// The prefix the assets are served under (Node's `VendorAssetsRoute`).
pub const VENDOR_ASSETS_ROUTE: &str = "/oneuptime-assets";

/// A vendored asset, kept for a year (Node's `VENDOR_ASSET_CACHE_CONTROL`).
pub const VENDOR_ASSET_CACHE_CONTROL: &str = "public, max-age=31536000";

/// A brand image or mermaid's entry, kept for an hour (Node's `REVALIDATE_CACHE_CONTROL`).
pub const REVALIDATE_CACHE_CONTROL: &str = "public, max-age=3600";

/// Where the assets are: Node's `Common/Server/Static/Vendor`,
/// `Common/Server/Static/Brand` and `Common/build/mermaid-browser`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VendorAssets {
    vendor: PathBuf,
    brand: PathBuf,
    mermaid: PathBuf,
}

impl VendorAssets {
    /// The assets of the Common package at `common`.
    pub fn new(common: PathBuf) -> Self {
        Self {
            vendor: common.join("Server").join("Static").join("Vendor"),
            brand: common.join("Server").join("Static").join("Brand"),
            mermaid: common.join("build").join("mermaid-browser"),
        }
    }

    /// The `/oneuptime-assets` router.
    pub fn into_router(self) -> Router {
        Router::new()
            .route(VENDOR_ASSETS_ROUTE, get(not_found))
            .route(&format!("{VENDOR_ASSETS_ROUTE}/{{*path}}"), get(asset))
            .with_state(Arc::new(self))
    }
}

/// How long a vendored asset may be kept (Node's `setVendorAssetHeaders`):
/// the content-hashed Inter and Vazirmatn subsets for good, the rest a year.
pub fn vendor_cache_control(relative: &str) -> &'static str {
    let path = format!("/{}", relative.trim_start_matches('/'));
    let hashed = |directory: &str, prefix: &str, name_ok: fn(&str) -> bool| {
        path.rsplit_once(&format!("/fonts/{directory}/"))
            .and_then(|(_, file)| file.strip_prefix(prefix))
            .and_then(|file| file.strip_suffix(".woff2"))
            .and_then(|file| file.rsplit_once('.'))
            .is_some_and(|(name, hash)| {
                name_ok(name)
                    && hash.len() == 10
                    && hash
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            })
    };
    let inter = hashed("inter", "inter-", |name| {
        !name.is_empty() && name.bytes().all(|b| b.is_ascii_lowercase() || b == b'-')
    });
    let arabic = hashed("vazirmatn", "vazirmatn-arabic", str::is_empty);
    if inter || arabic {
        files::IMMUTABLE_CACHE_CONTROL
    } else {
        VENDOR_ASSET_CACHE_CONTROL
    }
}

/// Whether `relative` is a file of mermaid's build: its entry or a chunk
/// (`/^(?:chunks\/)?[A-Za-z0-9_-][A-Za-z0-9._-]*\.mjs$/`).
pub fn is_mermaid_file(relative: &str) -> bool {
    let name = relative.strip_prefix("chunks/").unwrap_or(relative);
    let Some(stem) = name.strip_suffix(".mjs") else {
        return false;
    };
    let mut bytes = stem.bytes();
    bytes
        .next()
        .is_some_and(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn mermaid_cache_control(relative: &str) -> &'static str {
    if relative.starts_with("chunks/") {
        VENDOR_ASSET_CACHE_CONTROL
    } else {
        REVALIDATE_CACHE_CONTROL
    }
}

async fn asset(State(assets): State<Arc<VendorAssets>>, uri: Uri, request: HeaderMap) -> Response {
    let relative = uri
        .path()
        .strip_prefix(VENDOR_ASSETS_ROUTE)
        .unwrap_or_default()
        .trim_start_matches('/');
    if let Some(response) =
        files::serve(&assets.vendor, relative, &request, vendor_cache_control).await
    {
        return response;
    }
    if let Some(brand) = relative.strip_prefix("brand/") {
        if let Some(response) =
            files::serve(&assets.brand, brand, &request, |_| REVALIDATE_CACHE_CONTROL).await
        {
            return response;
        }
    }
    if let Some(mermaid) = relative
        .strip_prefix("mermaid/")
        .filter(|mermaid| is_mermaid_file(mermaid))
    {
        if let Some(response) =
            files::serve(&assets.mermaid, mermaid, &request, mermaid_cache_control).await
        {
            return response;
        }
    }
    not_found().await
}

/// Node's last word on the prefix: `res.status(404).send("Not found")`.
async fn not_found() -> Response {
    (
        StatusCode::NOT_FOUND,
        [(
            CONTENT_TYPE,
            HeaderValue::from_static("text/html; charset=utf-8"),
        )],
        "Not found",
    )
        .into_response()
}
