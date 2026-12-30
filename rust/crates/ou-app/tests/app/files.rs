//! The static files' rules: cache headers, content types, the encodings a
//! browser takes, the paths a request may name, and the vendor assets.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::http::{HeaderMap, HeaderValue, Method};
use ou_app::assets::{
    is_mermaid_file, vendor_cache_control, VendorAssets, REVALIDATE_CACHE_CONTROL,
    VENDOR_ASSET_CACHE_CONTROL,
};
use ou_app::frontend::files::{
    accepted_encodings, content_type, frontend_cache_control, http_date, requested_file, serve,
    IMMUTABLE_CACHE_CONTROL, REVALIDATED_CACHE_CONTROL,
};

use crate::support::{get, request, send, write, TestResult};

#[test]
fn frontend_files_are_kept_as_node_keeps_them() {
    for (path, expected) in [
        ("dist/Index-ABCD1234.js", IMMUTABLE_CACHE_CONTROL),
        ("/dist/chunk-0123ABCD.css", IMMUTABLE_CACHE_CONTROL),
        ("dist/Index.js", REVALIDATED_CACHE_CONTROL),
        ("dist/noextension", REVALIDATED_CACHE_CONTROL),
        ("dist/Index-abcd1234.js", REVALIDATED_CACHE_CONTROL),
        ("dist/-ABCD1234.js", REVALIDATED_CACHE_CONTROL),
        ("dist/Index-ABC.js", REVALIDATED_CACHE_CONTROL),
        ("dist/Index-ABCD1234.txt", REVALIDATED_CACHE_CONTROL),
        ("assets/js/tailwind-3.4.5.js", IMMUTABLE_CACHE_CONTROL),
        ("assets/js/tailwind-.js", REVALIDATED_CACHE_CONTROL),
        ("assets/js/tailwind-x.js", REVALIDATED_CACHE_CONTROL),
        ("assets/fonts/inter.woff2", IMMUTABLE_CACHE_CONTROL),
        ("assets/fonts/.woff2", REVALIDATED_CACHE_CONTROL),
        ("assets/img/logo.png", REVALIDATED_CACHE_CONTROL),
        ("manifest.json", REVALIDATED_CACHE_CONTROL),
    ] {
        assert_eq!(frontend_cache_control(path), expected, "{path}");
    }
}

#[test]
fn content_types_follow_the_extension() {
    for (file, expected) in [
        ("a.js", "application/javascript; charset=UTF-8"),
        ("a.mjs", "application/javascript; charset=UTF-8"),
        ("a.css", "text/css; charset=UTF-8"),
        ("a.json", "application/json; charset=UTF-8"),
        ("a.map", "application/json; charset=UTF-8"),
        ("a.webmanifest", "application/manifest+json"),
        ("a.HTML", "text/html; charset=UTF-8"),
        ("a.htm", "text/html; charset=UTF-8"),
        ("a.txt", "text/plain; charset=UTF-8"),
        ("a.xml", "application/xml"),
        ("a.svg", "image/svg+xml"),
        ("a.png", "image/png"),
        ("a.jpg", "image/jpeg"),
        ("a.jpeg", "image/jpeg"),
        ("a.gif", "image/gif"),
        ("a.webp", "image/webp"),
        ("a.ico", "image/x-icon"),
        ("a.woff", "font/woff"),
        ("a.woff2", "font/woff2"),
        ("a.ttf", "font/ttf"),
        ("a.otf", "font/otf"),
        ("a.eot", "application/vnd.ms-fontobject"),
        ("a.wasm", "application/wasm"),
        ("a.mp4", "video/mp4"),
        ("a.mp3", "audio/mpeg"),
        ("a.pdf", "application/pdf"),
        ("a.bin", "application/octet-stream"),
        ("noextension", "application/octet-stream"),
    ] {
        assert_eq!(content_type(std::path::Path::new(file)), expected, "{file}");
    }
}

#[test]
fn encodings_are_taken_in_the_browser_s_order() {
    let none: Vec<&str> = Vec::new();
    assert_eq!(accepted_encodings(None), none);
    assert_eq!(accepted_encodings(Some("gzip, br")), vec!["br", "gzip"]);
    assert_eq!(
        accepted_encodings(Some("br;q=0.5, gzip;q=0.8")),
        vec!["gzip", "br"]
    );
    assert_eq!(accepted_encodings(Some("x-gzip")), vec!["gzip"]);
    assert_eq!(accepted_encodings(Some("*;q=0.3")), vec!["br", "gzip"]);
    assert_eq!(accepted_encodings(Some("identity;q=1, br;q=0.5")), none);
    assert_eq!(accepted_encodings(Some(" , ,gzip")), vec!["gzip"]);
    assert_eq!(accepted_encodings(Some("gzip;q=abc")), none);
    assert_eq!(accepted_encodings(Some("gzip;q=inf")), none);
    assert_eq!(
        accepted_encodings(Some("gzip;q=0.1, gzip;q=0.9, br;q=0.5")),
        vec!["gzip", "br"]
    );
    assert_eq!(accepted_encodings(Some("br;level")), vec!["br"]);
}

#[test]
fn a_request_names_a_file_only_inside_its_folder() {
    let root = std::path::Path::new("/srv");
    assert_eq!(requested_file(root, "%FF"), None);
    assert_eq!(requested_file(root, "a%00b"), None);
    assert_eq!(requested_file(root, "dir/"), None);
    assert_eq!(requested_file(root, "dir\\"), None);
    assert_eq!(requested_file(root, ""), None);
    assert_eq!(requested_file(root, ".env"), None);
    assert_eq!(requested_file(root, "a/../b"), None);
    assert_eq!(
        requested_file(root, "/a//b%20c.js"),
        Some(root.join("a").join("b c.js"))
    );
    assert_eq!(http_date(UNIX_EPOCH), "Thu, 01 Jan 1970 00:00:00 GMT");
}

fn headers(pairs: &[(&'static str, &str)]) -> TestResult<HeaderMap> {
    let mut map = HeaderMap::new();
    for (name, value) in pairs {
        map.insert(*name, HeaderValue::from_str(value)?);
    }
    Ok(map)
}

fn header<'a>(response: &'a axum::response::Response, name: &str) -> &'a str {
    response
        .headers()
        .get(name)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
}

#[tokio::test]
async fn files_are_sent_precompressed_and_revalidated() -> TestResult {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    write(root, "a.js", "plain")?;
    write(root, "a.js.br", "brotli")?;
    write(root, "a.js.gz", "gzip")?;
    write(root, "old.css", "plain")?;
    write(root, "old.css.br", "brotli")?;
    write(root, "logo.png", "png")?;
    write(root, "logo.png.br", "brotli")?;
    write(root, "folder/inner.txt", "inner")?;
    let past = SystemTime::now() - Duration::from_secs(3600);
    std::fs::File::options()
        .write(true)
        .open(root.join("old.css.br"))?
        .set_modified(past)?;
    let cache = |_: &str| "test-cache";

    let none = serve(root, "missing.js", &HeaderMap::new(), cache).await;
    assert!(none.is_none());
    assert!(serve(root, "folder", &HeaderMap::new(), cache)
        .await
        .is_none());

    let Some(brotli) = serve(
        root,
        "a.js",
        &headers(&[("accept-encoding", "br, gzip")])?,
        cache,
    )
    .await
    else {
        return Err("a.js is there".into());
    };
    assert_eq!(header(&brotli, "content-encoding"), "br");
    assert_eq!(header(&brotli, "vary"), "Accept-Encoding");
    assert_eq!(header(&brotli, "cache-control"), "test-cache");
    assert_eq!(
        header(&brotli, "content-type"),
        "application/javascript; charset=UTF-8"
    );
    let etag = header(&brotli, "etag").to_string();
    let modified = header(&brotli, "last-modified").to_string();

    let Some(gzip) = serve(
        root,
        "a.js",
        &headers(&[("accept-encoding", "gzip")])?,
        cache,
    )
    .await
    else {
        return Err("a.js is there".into());
    };
    assert_eq!(header(&gzip, "content-encoding"), "gzip");

    let Some(plain) = serve(root, "a.js", &HeaderMap::new(), cache).await else {
        return Err("a.js is there".into());
    };
    assert_eq!(header(&plain, "content-encoding"), "");
    assert_eq!(header(&plain, "vary"), "Accept-Encoding");

    let Some(stale_copy) = serve(
        root,
        "old.css",
        &headers(&[("accept-encoding", "br")])?,
        cache,
    )
    .await
    else {
        return Err("old.css is there".into());
    };
    assert_eq!(header(&stale_copy, "content-encoding"), "");
    assert_eq!(header(&stale_copy, "vary"), "");

    let Some(image) = serve(
        root,
        "logo.png",
        &headers(&[("accept-encoding", "br")])?,
        cache,
    )
    .await
    else {
        return Err("logo.png is there".into());
    };
    assert_eq!(header(&image, "content-encoding"), "");

    let br = [("accept-encoding", "br")];
    for (extra, status) in [
        (vec![("if-none-match", etag.as_str())], 304),
        (vec![("if-none-match", "*")], 304),
        (vec![("if-none-match", "\"other\"")], 200),
        (
            vec![
                ("if-none-match", etag.as_str()),
                ("cache-control", "no-cache"),
            ],
            200,
        ),
        (vec![("if-modified-since", modified.as_str())], 304),
        (
            vec![("if-modified-since", "Thu, 01 Jan 1970 00:00:00 GMT")],
            200,
        ),
        (
            vec![("if-modified-since", "Wed, 31 Dec 1969 23:00:00 GMT")],
            200,
        ),
        (vec![("if-modified-since", "yesterday")], 200),
    ] {
        let mut pairs = br.to_vec();
        pairs.extend(extra.iter().copied());
        let Some(answer) = serve(root, "a.js", &headers(&pairs)?, cache).await else {
            return Err("a.js is there".into());
        };
        assert_eq!(answer.status().as_u16(), status, "{extra:?}");
    }
    Ok(())
}

#[test]
fn vendor_assets_are_kept_as_node_keeps_them() {
    for (path, expected) in [
        (
            "fonts/inter/inter-latin.0123456789.woff2",
            ou_app::frontend::files::IMMUTABLE_CACHE_CONTROL,
        ),
        (
            "/fonts/inter/inter-latin-ext.abcdef0123.woff2",
            ou_app::frontend::files::IMMUTABLE_CACHE_CONTROL,
        ),
        (
            "fonts/inter/inter-Latin.0123456789.woff2",
            VENDOR_ASSET_CACHE_CONTROL,
        ),
        (
            "fonts/inter/inter-.0123456789.woff2",
            VENDOR_ASSET_CACHE_CONTROL,
        ),
        (
            "fonts/inter/inter-latin.012345678.woff2",
            VENDOR_ASSET_CACHE_CONTROL,
        ),
        (
            "fonts/inter/inter-latin.012345678Z.woff2",
            VENDOR_ASSET_CACHE_CONTROL,
        ),
        ("fonts/inter/inter-latin.woff2", VENDOR_ASSET_CACHE_CONTROL),
        (
            "fonts/vazirmatn/vazirmatn-arabic.0123456789.woff2",
            ou_app::frontend::files::IMMUTABLE_CACHE_CONTROL,
        ),
        (
            "fonts/vazirmatn/vazirmatn-arabicx.0123456789.woff2",
            VENDOR_ASSET_CACHE_CONTROL,
        ),
        ("highlight/highlight.min.js", VENDOR_ASSET_CACHE_CONTROL),
    ] {
        assert_eq!(vendor_cache_control(path), expected, "{path}");
    }
    for (path, expected) in [
        ("mermaid.esm.min.mjs", true),
        ("chunks/flow-ABC.mjs", true),
        ("-a.mjs", true),
        ("_x.y-z.mjs", true),
        (".mjs", false),
        (".a.mjs", false),
        ("a.js", false),
        ("a/b.mjs", false),
    ] {
        assert_eq!(is_mermaid_file(path), expected, "{path}");
    }
}

#[tokio::test]
async fn vendor_assets_are_served_at_node_s_paths() -> TestResult {
    let dir = crate::support::image()?;
    let router = VendorAssets::new(dir.path().join("Common")).into_router();
    let root = get(&router, "/oneuptime-assets", &[]).await?;
    assert_eq!(root.status, 404);
    assert_eq!(root.header("content-type"), "text/html; charset=utf-8");
    let font = get(
        &router,
        "/oneuptime-assets/fonts/inter/inter-latin.0123456789.woff2",
        &[],
    )
    .await?;
    assert_eq!(font.status, 200);
    assert_eq!(font.header("cache-control"), IMMUTABLE_CACHE_CONTROL);
    let script = get(&router, "/oneuptime-assets/highlight/highlight.min.js", &[]).await?;
    assert_eq!(script.header("cache-control"), VENDOR_ASSET_CACHE_CONTROL);
    let brand = get(&router, "/oneuptime-assets/brand/logo.svg", &[]).await?;
    assert_eq!(
        (brand.status.as_u16(), brand.header("cache-control")),
        (200, REVALIDATE_CACHE_CONTROL)
    );
    let no_brand = get(&router, "/oneuptime-assets/brand/missing.svg", &[]).await?;
    assert_eq!(no_brand.status, 404);
    let entry = get(
        &router,
        "/oneuptime-assets/mermaid/mermaid.esm.min.mjs",
        &[],
    )
    .await?;
    assert_eq!(
        (entry.status.as_u16(), entry.header("cache-control")),
        (200, REVALIDATE_CACHE_CONTROL)
    );
    let chunk = get(
        &router,
        "/oneuptime-assets/mermaid/chunks/flow-ABC.mjs",
        &[],
    )
    .await?;
    assert_eq!(
        (chunk.status.as_u16(), chunk.header("cache-control")),
        (200, VENDOR_ASSET_CACHE_CONTROL)
    );
    let no_chunk = get(&router, "/oneuptime-assets/mermaid/chunks/missing.mjs", &[]).await?;
    assert_eq!(no_chunk.status, 404);
    let not_mermaid = get(&router, "/oneuptime-assets/mermaid/notes.txt", &[]).await?;
    assert_eq!(not_mermaid.status, 404);
    let head = send(
        &router,
        request(Method::HEAD, "/oneuptime-assets/brand/logo.svg", &[])?,
    )
    .await?;
    assert_eq!(head.status, 200);
    Ok(())
}
