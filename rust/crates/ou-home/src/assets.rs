//! Product icon SVG sprite compiler, compiled Tailwind stylesheet serving,
//! content-versioned static assets, `.well-known/*` documents (Nostr NIP-05,
//! Microsoft Entra publisher association), IndexNow batch notifier, and `robots.txt`.

use crate::templates::{encode_uri_component, TemplateEngine};
use axum::body::Body;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use ou_http_kit::content_negotiation::accepted_encodings_from_headers;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::{Component, Path, PathBuf};
use std::pin::Pin;
use std::sync::LazyLock;
use std::time::{Duration, SystemTime};

/// Length of the content hash embedded in versioned asset filenames and `?v=` params.
pub const HASH_LENGTH: usize = 12;

/// One-year immutable cache header for hashed/versioned static assets.
pub const STATIC_FILE_CACHE_CONTROL: &str = "public,max-age=31536000,immutable";

/// Cache header when a `?v=` query does not match the current file version.
pub const STALE_STATIC_FILE_CACHE_CONTROL: &str = "public, max-age=0";

/// Cache header for the current build's Tailwind CSS and icon sprite.
pub const THIS_BUILD_CACHE_CONTROL: &str = "public, max-age=31536000, immutable";

/// Cache header for versioned vendor assets (`/oneuptime-assets/*`, 1 year).
pub const VENDOR_ASSET_CACHE_CONTROL: &str = "public, max-age=31536000";

/// Cache header for content-hashed font subsets under `/oneuptime-assets/fonts/*`.
pub const IMMUTABLE_VENDOR_CACHE_CONTROL: &str = "public, max-age=31536000, immutable";

/// Cache header for revalidating brand images and mermaid entry (`/oneuptime-assets/brand/*`, `mermaid.mjs`).
pub const REVALIDATE_ASSET_CACHE_CONTROL: &str = "public, max-age=3600";

// ============================================================================
// Product Icon Sprite (`Utils/ProductIconSprite.ts`)
// ============================================================================

/// Compiled SVG sprite combining all `Partials/icons/*.html.j2` templates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProductIconSprite {
    /// Filename (`product-icons.<12-hex>.svg`).
    pub file_name: String,
    /// Public URL path (`/img/product-icons.<12-hex>.svg`).
    pub href: String,
    /// Full `<svg><defs>...</defs></svg>\n` markup.
    pub svg: String,
}

/// Strips HTML comments iteratively (preventing split-comment reassembly like `<!<!-- a -->-- b -->`).
pub fn strip_html_comments(input: &str) -> String {
    let mut rest = input.to_string();
    let mut search_from = 0usize;
    while let Some(rel_open) = rest[search_from..].find("<!--") {
        let open = search_from + rel_open;
        if let Some(rel_close) = rest[open + 4..].find("-->") {
            let close = open + 4 + rel_close + 3;
            rest.replace_range(open..close, "");
            search_from = open.saturating_sub(3);
            while search_from > 0 && !rest.is_char_boundary(search_from) {
                search_from -= 1;
            }
        } else {
            rest.truncate(open);
            break;
        }
    }
    rest
}

/// Collapses ASCII whitespace strictly between `>` and `<` (equivalent to `/>\s+</g -> "><"`).
fn collapse_inter_tag_whitespace(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'>' {
            out.push('>');
            i += 1;
            let ws_start = i;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < bytes.len() && bytes[i] == b'<' {
                // drop whitespace between tags
            } else {
                out.push_str(&input[ws_start..i]);
            }
        } else {
            let ch = input[i..].chars().next().unwrap_or('\0');
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

/// Extracts the inner drawing inside a rendered `<svg>...</svg>` icon partial.
pub fn extract_icon_drawing(rendered: &str) -> Result<String, String> {
    let open = rendered
        .find("<svg")
        .ok_or_else(|| "An icon partial has to draw one <svg>".to_string())?;
    let open_end = rendered[open..]
        .find('>')
        .map(|rel| open + rel)
        .ok_or_else(|| "An icon partial has to draw one <svg>".to_string())?;
    let close = rendered
        .rfind("</svg>")
        .ok_or_else(|| "An icon partial has to draw one <svg>".to_string())?;
    if close < open_end {
        return Err("An icon partial has to draw one <svg>".to_string());
    }
    let without_comments = strip_html_comments(&rendered[open_end + 1..close]);
    Ok(collapse_inter_tag_whitespace(&without_comments)
        .trim()
        .to_string())
}

/// Checks whether `path` matches `/img/product-icons.<12-hex>.svg`.
pub fn is_product_icon_sprite_path(path: &str) -> bool {
    let Some(rest) = path.strip_prefix("/img/product-icons.") else {
        return false;
    };
    let Some(hash) = rest.strip_suffix(".svg") else {
        return false;
    };
    is_lower_hex_hash(hash)
}

fn is_lower_hex_hash(s: &str) -> bool {
    s.len() == HASH_LENGTH
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Builds the product icon SVG sprite from all `Partials/icons/*.html.j2` templates.
pub fn build_product_icon_sprite(engine: &TemplateEngine) -> Result<ProductIconSprite, String> {
    let mut icon_templates = engine.template_names_with_prefix("Partials/icons/");
    icon_templates.sort_unstable();

    let empty = json!({});
    let mut groups = String::new();
    for tmpl_name in icon_templates {
        let icon_id = tmpl_name
            .strip_prefix("Partials/icons/")
            .and_then(|s| s.strip_suffix(".html.j2"))
            .unwrap_or(tmpl_name);
        let rendered = engine
            .render(tmpl_name, &empty)
            .map_err(|e| e.to_string())?;
        let drawing = extract_icon_drawing(&rendered)?;
        groups.push_str(&format!("<g id=\"{icon_id}\">{drawing}</g>"));
    }

    let svg = format!("<svg xmlns=\"http://www.w3.org/2000/svg\"><defs>{groups}</defs></svg>\n");
    let hash = sha256_prefix_12(svg.as_bytes());
    let file_name = format!("product-icons.{hash}.svg");
    let href = format!("/img/{file_name}");
    Ok(ProductIconSprite {
        file_name,
        href,
        svg,
    })
}

/// Serves `/img/product-icons.<hash>.svg` with rolling-deploy cache headers.
pub fn serve_product_icon_sprite(sprite: &ProductIconSprite, req_path: &str) -> Response {
    let cache = if req_path == sprite.href {
        THIS_BUILD_CACHE_CONTROL
    } else {
        "no-store"
    };
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "image/svg+xml; charset=utf-8"),
            (header::CACHE_CONTROL, cache),
        ],
        sprite.svg.clone(),
    )
        .into_response()
}

// ============================================================================
// Tailwind Stylesheet (`Utils/TailwindStylesheet.ts`)
// ============================================================================

/// Discovered precompiled Tailwind stylesheet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TailwindStylesheet {
    pub file_name: String,
    pub file_path: PathBuf,
    pub href: String,
}

/// Computes `tailwind.<12-hex>.css` for `css`.
#[cfg(test)]
pub fn tailwind_stylesheet_file_name(css: &str) -> String {
    format!("tailwind.{}.css", sha256_prefix_12(css.as_bytes()))
}

/// Checks whether a filename matches `tailwind.<12-hex>.css`.
pub fn is_tailwind_filename(name: &str) -> bool {
    name.strip_prefix("tailwind.")
        .and_then(|s| s.strip_suffix(".css"))
        .is_some_and(is_lower_hex_hash)
}

/// Checks whether a request path matches `/css/tailwind.<12-hex>.css`.
pub fn is_tailwind_route_path(path: &str) -> bool {
    path.strip_prefix("/css/").is_some_and(is_tailwind_filename)
}

/// Finds the single compiled `tailwind.<12-hex>.css` in `directory` (or `None` if 0 or >1).
pub fn find_tailwind_stylesheet(directory: &Path) -> Option<TailwindStylesheet> {
    let entries = std::fs::read_dir(directory).ok()?;
    let mut matches: Vec<String> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().to_string();
            is_tailwind_filename(&name).then_some(name)
        })
        .collect();
    if matches.len() != 1 {
        return None;
    }
    let file_name = matches.remove(0);
    Some(TailwindStylesheet {
        file_path: directory.join(&file_name),
        href: format!("/css/{file_name}"),
        file_name,
    })
}

/// Serves the compiled Tailwind stylesheet with `.br`/`.gz`/raw precompressed lookup.
pub fn serve_tailwind_stylesheet(
    sheet: &TailwindStylesheet,
    req_path: &str,
    headers: &HeaderMap,
) -> Option<Response> {
    let cache = if req_path == sheet.href {
        THIS_BUILD_CACHE_CONTROL
    } else {
        "no-store"
    };
    serve_precompressed_file(&sheet.file_path, "text/css; charset=utf-8", cache, headers)
}

// ============================================================================
// Content-Versioned Static Assets (`Utils/StaticAssets.ts`)
// ============================================================================

#[derive(Debug, Clone)]
struct CachedVersion {
    mtime: Option<SystemTime>,
    size: u64,
    version: String,
}

/// Thread-safe content-versioning cache and static asset server for `packages/Home/Static`.
#[derive(Debug, Default)]
pub struct StaticAssets {
    root: Option<PathBuf>,
    versions: RwLock<HashMap<PathBuf, CachedVersion>>,
}

/// Versioned asset paths injected into `/books`.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BookPageAssets {
    pub css: String,
    pub core_js: String,
    pub reader_js: String,
    pub page_js: String,
}

impl StaticAssets {
    /// Creates a `StaticAssets` manager rooted at `root` (when available on disk).
    pub fn new(root: Option<PathBuf>) -> Self {
        Self {
            root: root.and_then(|p| p.canonicalize().ok().or(Some(p))),
            versions: RwLock::new(HashMap::new()),
        }
    }

    /// Computes or retrieves the cached 12-hex SHA-256 content version of `file_path`.
    pub fn version_of_file(&self, file_path: &Path) -> Option<String> {
        let meta = std::fs::metadata(file_path).ok()?;
        let mtime = meta.modified().ok();
        let size = meta.len();
        {
            let guard = self.versions.read();
            if let Some(cached) = guard.get(file_path) {
                if cached.mtime == mtime && cached.size == size {
                    return Some(cached.version.clone());
                }
            }
        }
        let bytes = std::fs::read(file_path).ok()?;
        let version = sha256_prefix_12(&bytes);
        self.versions.write().insert(
            file_path.to_path_buf(),
            CachedVersion {
                mtime,
                size,
                version: version.clone(),
            },
        );
        Some(version)
    }

    /// Resolves a relative URL path safely inside `root`, rejecting traversal, NULs, and dotfiles.
    pub fn resolve_under_root(&self, req_path: &str) -> Option<PathBuf> {
        let root = self.root.as_ref()?;
        resolve_safe_file(root, req_path)
    }

    /// Returns `<asset_path>?v=<12-hex>` when the file exists under `root`, else `<asset_path>`.
    pub fn versioned_path(&self, asset_path: &str) -> String {
        self.resolve_under_root(asset_path)
            .and_then(|file_path| self.version_of_file(&file_path))
            .map_or_else(
                || asset_path.to_string(),
                |ver| format!("{asset_path}?v={ver}"),
            )
    }

    /// Returns the appropriate `Cache-Control` header for a static file request.
    pub fn cache_control_for(&self, file_path: &Path, version_query: Option<&str>) -> &'static str {
        let Some(query_ver) = version_query else {
            return STATIC_FILE_CACHE_CONTROL;
        };
        match self.version_of_file(file_path) {
            Some(actual) if actual == query_ver => STATIC_FILE_CACHE_CONTROL,
            _ => STALE_STATIC_FILE_CACHE_CONTROL,
        }
    }

    /// Returns versioned asset URLs for `/books`.
    pub fn book_page_assets(&self) -> BookPageAssets {
        BookPageAssets {
            css: self.versioned_path("/css/books.css"),
            core_js: self.versioned_path("/js/book-reader-core.js"),
            reader_js: self.versioned_path("/js/book-reader.js"),
            page_js: self.versioned_path("/js/books.js"),
        }
    }

    /// Attempts to serve a static file from `root` (with `.br`/`.gz` precompression support).
    pub fn try_serve(
        &self,
        req_path: &str,
        version_query: Option<&str>,
        headers: &HeaderMap,
    ) -> Option<Response> {
        let file_path = self.resolve_under_root(req_path)?;
        let cache = self.cache_control_for(&file_path, version_query);
        let mime = content_type_for_path(&file_path);
        serve_precompressed_file(&file_path, mime, cache, headers)
    }
}

/// Serves `file_path`, choosing the highest-priority `.br`/`.gz` sidecar file
/// accepted by RFC 9110 `Accept-Encoding` q-weights (honoring `q=0` refusals).
pub fn serve_precompressed_file(
    file_path: &Path,
    content_type: &str,
    cache_control: &str,
    headers: &HeaderMap,
) -> Option<Response> {
    let mut encoding: Option<&'static str> = None;
    let mut chosen_path = file_path.to_path_buf();

    let parent_canon = file_path.parent().and_then(|dir| dir.canonicalize().ok());
    for candidate in accepted_encodings_from_headers(headers) {
        let sidecar = PathBuf::from(format!("{}{}", file_path.display(), candidate.suffix()));
        let sidecar_safe = sidecar.is_file()
            && parent_canon.as_ref().is_some_and(|dir| {
                sidecar
                    .canonicalize()
                    .ok()
                    .is_some_and(|canon| canon.starts_with(dir))
            });
        if sidecar_safe {
            chosen_path = sidecar;
            encoding = Some(candidate.as_str());
            break;
        }
    }

    let bytes = std::fs::read(&chosen_path).ok()?;
    let mut builder = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::CACHE_CONTROL, cache_control)
        .header(header::VARY, "Accept-Encoding");
    if let Some(enc) = encoding {
        builder = builder.header(header::CONTENT_ENCODING, enc);
    }
    builder.body(Body::from(bytes)).ok()
}

/// Lightweight deterministic MIME table covering all static assets under `packages/Home/Static`.
pub fn content_type_for_path(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some("html" | "htm") => "text/html; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("js" | "mjs") => "application/javascript; charset=utf-8",
        Some("json") => "application/json; charset=utf-8",
        Some("svg") => "image/svg+xml; charset=utf-8",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("avif") => "image/avif",
        Some("gif") => "image/gif",
        Some("ico") => "image/x-icon",
        Some("woff2") => "font/woff2",
        Some("woff") => "font/woff",
        Some("ttf") => "font/ttf",
        Some("xml") => "application/xml; charset=utf-8",
        Some("txt") => "text/plain; charset=utf-8",
        Some("yml" | "yaml") => "text/yaml; charset=utf-8",
        Some("sh") => "text/plain; charset=utf-8",
        Some("pdf") => "application/pdf",
        Some("mp4") => "video/mp4",
        Some("webm") => "video/webm",
        _ => "application/octet-stream",
    }
}

// ============================================================================
// Shared Vendor, Brand & Mermaid Browser Assets (`Common/Server/Utils/VendorAssets.ts`)
// ============================================================================

/// Validates a path relative to the mermaid browser build directory:
/// `^(?:chunks/)?[A-Za-z0-9_-][A-Za-z0-9._-]*\.mjs$` (`Common/UI/esbuild-mermaid.js`).
pub fn is_mermaid_browser_file(relative_path: &str) -> bool {
    let file_part = relative_path
        .strip_prefix("chunks/")
        .unwrap_or(relative_path);
    let Some(stem) = file_part.strip_suffix(".mjs") else {
        return false;
    };
    let mut bytes = stem.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    let first_ok = first.is_ascii_alphanumeric() || first == b'_' || first == b'-';
    first_ok && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_' || b == b'-')
}

/// Checks whether a vendor asset relative path is a content-hashed Inter or Vazirmatn font subset.
pub fn is_immutable_vendor_font(relative_path: &str) -> bool {
    let Some(without_ext) = relative_path.strip_suffix(".woff2") else {
        return false;
    };
    let Some((prefix, hash)) = without_ext.rsplit_once('.') else {
        return false;
    };
    let hash_ok = hash.len() == 10
        && hash
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    if !hash_ok {
        return false;
    }
    if let Some(subset) = prefix.strip_prefix("fonts/inter/inter-") {
        !subset.is_empty() && subset.bytes().all(|b| b.is_ascii_lowercase() || b == b'-')
    } else {
        prefix == "fonts/vazirmatn/vazirmatn-arabic"
    }
}

/// Resolves a safe relative path under `root`, rejecting traversal, NULs, dotfiles, and non-files.
fn resolve_safe_file(root: &Path, relative_path: &str) -> Option<PathBuf> {
    let rel = relative_path.trim_start_matches('/');
    if rel.is_empty() || rel.contains('\0') {
        return None;
    }
    let mut candidate = root.to_path_buf();
    for comp in Path::new(rel).components() {
        match comp {
            Component::Normal(part) => {
                let name = part.to_str()?;
                if name.starts_with('.') {
                    return None;
                }
                candidate.push(part);
            }
            _ => return None,
        }
    }
    if !candidate.is_file() {
        return None;
    }
    let canon_root = root.canonicalize().ok()?;
    let canon_candidate = candidate.canonicalize().ok()?;
    if !canon_candidate.starts_with(&canon_root) {
        return None;
    }
    Some(canon_candidate)
}

/// Serves `/oneuptime-assets/*`, `/oneuptime-assets/brand/*`, and `/oneuptime-assets/mermaid/*`
/// with exact cache-control and `.br`/`.gz` precompression parity with `VendorAssets.ts`.
#[derive(Debug, Default, Clone)]
pub struct VendorAssets {
    pub vendor_dir: Option<PathBuf>,
    pub brand_dir: Option<PathBuf>,
    pub mermaid_dir: Option<PathBuf>,
}

impl VendorAssets {
    /// Creates a `VendorAssets` resolver for optional vendor, brand, and mermaid directories.
    pub fn new(
        vendor_dir: Option<PathBuf>,
        brand_dir: Option<PathBuf>,
        mermaid_dir: Option<PathBuf>,
    ) -> Self {
        Self {
            vendor_dir: vendor_dir.and_then(|p| p.canonicalize().ok().or(Some(p))),
            brand_dir: brand_dir.and_then(|p| p.canonicalize().ok().or(Some(p))),
            mermaid_dir: mermaid_dir.and_then(|p| p.canonicalize().ok().or(Some(p))),
        }
    }

    /// Serves a request under `/oneuptime-assets/{rest}`, always terminating with 404 on miss
    /// (an unconfigured directory, an unsafe or missing path, or an unreadable file).
    pub fn serve(&self, rest: &str, headers: &HeaderMap) -> Response {
        let rel = rest.trim_start_matches('/');
        let (root, file_rel, cache) = if let Some(brand_rel) = rel.strip_prefix("brand/") {
            (
                self.brand_dir.as_deref(),
                brand_rel,
                REVALIDATE_ASSET_CACHE_CONTROL,
            )
        } else if let Some(mermaid_rel) = rel.strip_prefix("mermaid/") {
            let cache = if mermaid_rel.starts_with("chunks/") {
                VENDOR_ASSET_CACHE_CONTROL
            } else {
                REVALIDATE_ASSET_CACHE_CONTROL
            };
            let root = self
                .mermaid_dir
                .as_deref()
                .filter(|_| is_mermaid_browser_file(mermaid_rel));
            (root, mermaid_rel, cache)
        } else if is_immutable_vendor_font(rel) {
            (
                self.vendor_dir.as_deref(),
                rel,
                IMMUTABLE_VENDOR_CACHE_CONTROL,
            )
        } else {
            (self.vendor_dir.as_deref(), rel, VENDOR_ASSET_CACHE_CONTROL)
        };
        root.and_then(|root| resolve_safe_file(root, file_rel))
            .and_then(|file_path| {
                serve_precompressed_file(
                    &file_path,
                    content_type_for_path(&file_path),
                    cache,
                    headers,
                )
            })
            .unwrap_or_else(vendor_not_found)
    }
}

/// Unconditional plain-text 404 terminating `/oneuptime-assets/*` misses (never falls through to HTML).
pub fn vendor_not_found() -> Response {
    (
        StatusCode::NOT_FOUND,
        [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
        "Not found",
    )
        .into_response()
}

/// Computes the first 12 lowercase hex chars of SHA-256 of `data`.
pub fn sha256_prefix_12(data: &[u8]) -> String {
    let digest = Sha256::digest(data);
    hex::encode(digest)[..HASH_LENGTH].to_string()
}

// ============================================================================
// Nostr NIP-05 (`Utils/Nostr.ts`)
// ============================================================================

/// The OneUptime Nostr account public key in NIP-19 Bech32 form.
pub const NOSTR_ROOT_NPUB: &str = "npub1kggtaw83q0mctlwvh854xdu3wjmen8tmq9cx9l030x2ylay6wk8qy2f2e6";
/// Reserved NIP-05 root name.
pub const NOSTR_ROOT_NAME: &str = "_";
/// Canonical marketing host for Nostr NIP-05.
pub const NOSTR_CANONICAL_HOST: &str = "oneuptime.com";

const BECH32_CHARSET: &[u8] = b"qpzry9x8gf2tvdw0s3jn54khce6mua7l";
const BECH32_GEN: [u32; 5] = [
    0x3b6a_57b2,
    0x2650_8e6d,
    0x1ea1_19fa,
    0x3d42_33dd,
    0x2a14_62b3,
];

fn bech32_polymod(values: &[u8]) -> u32 {
    let mut chk: u32 = 1;
    for &v in values {
        let top = chk >> 25;
        chk = ((chk & 0x01ff_ffff) << 5) ^ u32::from(v);
        for (i, &gen_poly) in BECH32_GEN.iter().enumerate() {
            if ((top >> i) & 1) != 0 {
                chk ^= gen_poly;
            }
        }
    }
    chk
}

fn bech32_hrp_expand(hrp: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(hrp.len() * 2 + 1);
    for b in hrp.bytes() {
        out.push(b >> 5);
    }
    out.push(0);
    for b in hrp.bytes() {
        out.push(b & 31);
    }
    out
}

fn five_bit_words_to_bytes(words: &[u8]) -> Result<Vec<u8>, String> {
    let mut acc: u32 = 0;
    let mut bits: u32 = 0;
    let mut bytes = Vec::with_capacity((words.len() * 5) / 8);
    for &w in words {
        acc = (acc << 5) | u32::from(w);
        bits += 5;
        while bits >= 8 {
            bits -= 8;
            bytes.push(((acc >> bits) & 0xff) as u8);
        }
    }
    if bits >= 5 || ((acc << (8 - bits)) & 0xff) != 0 {
        return Err("Invalid npub: non-zero padding".to_string());
    }
    Ok(bytes)
}

/// Decodes a NIP-19 `npub1...` Bech32 public key into a 64-char lowercase hex key.
pub fn npub_to_public_key_hex(npub: &str) -> Result<String, String> {
    if npub != npub.to_ascii_lowercase() {
        return Err("Invalid npub: mixed or upper case".to_string());
    }
    let sep = npub
        .rfind('1')
        .ok_or_else(|| "Invalid npub: no separator".to_string())?;
    let hrp = &npub[..sep];
    if hrp != "npub" {
        return Err(format!("Invalid npub: expected npub prefix, got {hrp}"));
    }
    let mut words = Vec::with_capacity(npub.len() - sep - 1);
    for b in npub[sep + 1..].bytes() {
        let pos = BECH32_CHARSET
            .iter()
            .position(|&c| c == b)
            .ok_or_else(|| format!("Invalid npub: bad character {}", b as char))?;
        words.push(pos as u8);
    }
    if words.len() <= 6 {
        return Err("Invalid npub: too short".to_string());
    }
    let mut check_input = bech32_hrp_expand(hrp);
    check_input.extend_from_slice(&words);
    if bech32_polymod(&check_input) != 1 {
        return Err("Invalid npub: bad checksum".to_string());
    }
    let bytes = five_bit_words_to_bytes(&words[..words.len() - 6])?;
    if bytes.len() != 32 {
        return Err(format!(
            "Invalid npub: expected 32 bytes, got {}",
            bytes.len()
        ));
    }
    Ok(hex::encode(bytes))
}

/// [`NOSTR_ROOT_NPUB`] decoded once (`NostrRootPublicKeyHex`): the npub stays the single
/// source of truth, and the tests pin that it decodes.
static NOSTR_ROOT_PUBLIC_KEY_HEX: LazyLock<Option<String>> =
    LazyLock::new(|| npub_to_public_key_hex(NOSTR_ROOT_NPUB).ok());

/// Builds the `/.well-known/nostr.json` NIP-05 document.
pub fn generate_nostr_well_known(host: &str, requested_name: Option<&str>) -> Value {
    if host != NOSTR_CANONICAL_HOST {
        return json!({ "names": {} });
    }
    match (requested_name, NOSTR_ROOT_PUBLIC_KEY_HEX.as_deref()) {
        (None | Some("" | NOSTR_ROOT_NAME), Some(pubkey_hex)) => {
            json!({ "names": { NOSTR_ROOT_NAME: pubkey_hex } })
        }
        _ => json!({ "names": {} }),
    }
}

// ============================================================================
// Microsoft Entra Publisher Verification (`Utils/MicrosoftIdentityAssociation.ts`)
// ============================================================================

/// Canonical marketing host for Microsoft Entra publisher verification.
pub const MICROSOFT_IDENTITY_ASSOCIATION_HOST: &str = "oneuptime.com";

/// Public Entra application IDs published by OneUptime.
pub const MICROSOFT_APP_IDS: &[&str] = &[
    "0e5480fd-a9c5-4ad3-9c0b-9f6045318daf",
    "b7805806-13a4-4ecd-bdfc-8d91944b5a46",
    "bd563347-5ddd-4581-b0b8-5b67253c1b63",
];

/// Builds `/.well-known/microsoft-identity-association[.json]`.
pub fn generate_microsoft_identity_association(host: &str) -> Value {
    if host != MICROSOFT_IDENTITY_ASSOCIATION_HOST {
        return json!({ "associatedApplications": [] });
    }
    let apps: Vec<Value> = MICROSOFT_APP_IDS
        .iter()
        .map(|id| json!({ "applicationId": id }))
        .collect();
    json!({ "associatedApplications": apps })
}

// ============================================================================
// IndexNow (`Utils/IndexNow.ts`)
// ============================================================================

/// Public IndexNow verification key served at `/f1116b8541f25b1e65e888216f990bbf.txt`.
pub const INDEXNOW_KEY: &str = "f1116b8541f25b1e65e888216f990bbf";
/// Verification key route path.
pub const INDEXNOW_KEY_PATH: &str = "/f1116b8541f25b1e65e888216f990bbf.txt";
/// IndexNow submission endpoint.
pub const INDEXNOW_ENDPOINT: &str = "https://api.indexnow.org/indexnow";
/// Maximum URLs accepted per IndexNow batch request.
pub const INDEXNOW_MAX_URLS_PER_REQUEST: usize = 10_000;
/// Only `oneuptime.com` emits IndexNow notices.
pub const INDEXNOW_HOST: &str = "oneuptime.com";

/// IndexNow batch submission payload.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct IndexNowRequest {
    pub host: String,
    pub key: String,
    pub key_location: String,
    pub url_list: Vec<String>,
}

/// Extracts unique blog post folder names touched by `changed_files` (`posts/<post>/<file>`).
pub fn get_posts_in_changed_files(changed_files: &[String]) -> Vec<String> {
    let mut posts = Vec::new();
    let mut seen = HashSet::new();
    for file in changed_files {
        if let Some(rest) = file.strip_prefix("posts/") {
            if let Some((post, tail)) = rest.split_once('/') {
                if !post.is_empty() && !tail.is_empty() && seen.insert(post.to_string()) {
                    posts.push(post.to_string());
                }
            }
        }
    }
    posts
}

/// Converts post folder names into canonical HTTPS post URLs.
pub fn get_post_page_urls(host: &str, posts: &[String]) -> Vec<String> {
    posts
        .iter()
        .map(|post| {
            format!(
                "https://{host}/blog/post/{}/view",
                encode_uri_component(post)
            )
        })
        .collect()
}

/// Splits `urls` into IndexNow batch requests of at most `max_per_batch` URLs.
pub fn get_indexnow_requests_with_limit(
    host: &str,
    urls: &[String],
    max_per_batch: usize,
) -> Vec<IndexNowRequest> {
    let chunk_size = max_per_batch.max(1);
    urls.chunks(chunk_size)
        .map(|chunk| IndexNowRequest {
            host: host.to_string(),
            key: INDEXNOW_KEY.to_string(),
            key_location: format!("https://{host}{INDEXNOW_KEY_PATH}"),
            url_list: chunk.to_vec(),
        })
        .collect()
}

/// Splits `urls` into IndexNow batch requests of at most 10,000 URLs.
pub fn get_indexnow_requests(host: &str, urls: &[String]) -> Vec<IndexNowRequest> {
    get_indexnow_requests_with_limit(host, urls, INDEXNOW_MAX_URLS_PER_REQUEST)
}

/// Boxed async sender for IndexNow requests (injectable in tests).
pub type IndexNowSender = Box<
    dyn Fn(IndexNowRequest) -> Pin<Box<dyn Future<Output = Result<u16, String>> + Send>>
        + Send
        + Sync,
>;

fn map_asset_err<E: std::fmt::Display>(err: E) -> String {
    err.to_string()
}

/// Sends one IndexNow batch request via `reqwest` to `endpoint`.
pub async fn send_indexnow_http(endpoint: &str, request: &IndexNowRequest) -> Result<u16, String> {
    let client = ou_http_kit::trusting_process_roots(reqwest::Client::builder())
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(map_asset_err)?;
    let resp = client
        .post(endpoint)
        .header(header::CONTENT_TYPE, "application/json; charset=utf-8")
        .header(
            header::USER_AGENT,
            "OneUptime-Home (+https://oneuptime.com/blog)",
        )
        .json(request)
        .send()
        .await
        .map_err(map_asset_err)?;
    Ok(resp.status().as_u16())
}

/// Notifies IndexNow about blog posts touched by `changed_files` when `host == "oneuptime.com"`.
/// Returns total number of URLs accepted (HTTP 200 or 202).
pub async fn notify_indexnow_of_changed_posts(
    host: &str,
    changed_files: &[String],
    sender: Option<&IndexNowSender>,
) -> usize {
    notify_indexnow_to_endpoint(INDEXNOW_ENDPOINT, host, changed_files, sender).await
}

/// Notifies IndexNow at `endpoint` (separated for local HTTP endpoint testing).
pub async fn notify_indexnow_to_endpoint(
    endpoint: &str,
    host: &str,
    changed_files: &[String],
    sender: Option<&IndexNowSender>,
) -> usize {
    if host != INDEXNOW_HOST {
        return 0;
    }
    let posts = get_posts_in_changed_files(changed_files);
    if posts.is_empty() {
        return 0;
    }
    let urls = get_post_page_urls(host, &posts);
    let mut accepted = 0usize;
    for req in get_indexnow_requests(host, &urls) {
        let count = req.url_list.len();
        let res = match sender {
            Some(f) => f(req).await,
            None => send_indexnow_http(endpoint, &req).await,
        };
        match res {
            Ok(200 | 202) => accepted += count,
            Ok(status) => {
                tracing::warn!("IndexNow answered {status} for {count} blog posts");
            }
            Err(err) => {
                tracing::warn!("IndexNow send failed for {count} blog posts: {err}");
            }
        }
    }
    accepted
}

// ============================================================================
// robots.txt (`Routes.ts`)
// ============================================================================

/// Non-HTML internal, API, webhook, ingest, and search endpoints disallowed in `robots.txt`.
const ROBOTS_DISALLOW_PATHS: &[&str] = &[
    "/api/",
    "/status-page-api/",
    "/otlp/",
    "/telemetry/",
    "/security-events/",
    "/identity/",
    "/dsyms/",
    "/source-maps/",
    "/workflow/",
    "/runbook/webhook/",
    "/docs/feedback",
    "/docs/search/",
    "/docs/search-index/",
    "/reference/search-index/",
    "/cdn-cgi/",
];

/// Generates dynamic `robots.txt`, disallowing crawling off `oneuptime.com`.
pub fn generate_robots_txt(host: &str, home_url: &str) -> String {
    if host != "oneuptime.com" {
        return "User-agent: *\nDisallow: /\n# Disallowed because host is not oneuptime.com\n"
            .to_string();
    }
    let base = home_url.trim_end_matches('/');
    let disallow_rules = ROBOTS_DISALLOW_PATHS
        .iter()
        .map(|path| format!("Disallow: {path}\n"))
        .collect::<String>();
    format!(
        "# LLM-friendly content index: {base}/llms.txt\n\
         \n\
         # AI / LLM crawlers are welcome.\n\
         User-agent: GPTBot\n\
         User-agent: ChatGPT-User\n\
         User-agent: OAI-SearchBot\n\
         User-agent: ClaudeBot\n\
         User-agent: Claude-Web\n\
         User-agent: anthropic-ai\n\
         User-agent: PerplexityBot\n\
         User-agent: Google-Extended\n\
         User-agent: cohere-ai\n\
         User-agent: meta-externalagent\n\
         Allow: /\n\
         Allow: /api/openapi\n\
         {disallow_rules}\
         \n\
         User-agent: *\n\
         Allow: /\n\
         Allow: /api/openapi\n\
         {disallow_rules}\
         \n\
         Sitemap: {base}/sitemap.xml\n"
    )
}

/// Sets standard `Cache-Control` + open CORS headers used by AI & `.well-known` endpoints.
pub fn apply_public_cors_headers(headers: &mut HeaderMap, max_age_secs: u64) {
    // A formatted integer is always a valid header value; the fallback only satisfies the type.
    let cache_val = HeaderValue::from_str(&format!("public, max-age={max_age_secs}"))
        .unwrap_or(HeaderValue::from_static("public, max-age=600"));
    headers.insert(header::CACHE_CONTROL, cache_val);
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        HeaderValue::from_static("*"),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::joined;
    use tempfile::tempdir;

    #[test]
    fn post_page_urls_encode_post_names_as_encode_uri_component_does() {
        // Utils/IndexNow.ts: `/blog/post/${encodeURIComponent(post)}/view`.
        assert_eq!(
            get_post_page_urls(
                "oneuptime.com",
                &["2026-01-03-what's-new-(beta)!".to_string()]
            ),
            ["https://oneuptime.com/blog/post/2026-01-03-what's-new-(beta)!/view"]
        );
    }

    #[test]
    fn icon_sprite_compiles_all_embedded_icons_and_strips_comments(
    ) -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(
            strip_html_comments("a<!-- b -->c<!<!-- x -->-- y -->d<!-- unclosed"),
            "acd"
        );
        assert!(extract_icon_drawing("<div>no svg</div>").is_err());
        assert!(extract_icon_drawing("<svg>ok").is_err());
        assert_eq!(
            extract_icon_drawing("<svg viewBox=\"0 0 24 24\">\n  <!-- comment -->\n  <path d=\"M0 0\"/>\n  <circle/>\n</svg>")?,
            "<path d=\"M0 0\"/><circle/>"
        );

        let engine = crate::templates::tests::test_engine()?;
        let sprite = build_product_icon_sprite(&engine)?;
        assert!(is_product_icon_sprite_path(&sprite.href));
        assert!(!is_product_icon_sprite_path("/img/other.svg"));
        assert!(!is_product_icon_sprite_path(
            "/img/product-icons.UPPERCASE123.svg"
        ));
        assert!(sprite
            .svg
            .starts_with("<svg xmlns=\"http://www.w3.org/2000/svg\"><defs>"));
        assert!(sprite.svg.contains("<g id=\"monitoring\">"));

        let own = serve_product_icon_sprite(&sprite, &sprite.href);
        assert_eq!(
            own.headers()
                .get(header::CACHE_CONTROL)
                .and_then(|v| v.to_str().ok()),
            Some(THIS_BUILD_CACHE_CONTROL)
        );
        let stale = serve_product_icon_sprite(&sprite, "/img/product-icons.000000000000.svg");
        assert_eq!(
            stale
                .headers()
                .get(header::CACHE_CONTROL)
                .and_then(|v| v.to_str().ok()),
            Some("no-store")
        );
        Ok(())
    }

    #[test]
    fn tailwind_and_static_assets_handle_versioning_and_precompression(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempdir()?;
        let css = "body{color:#111}";
        let name = tailwind_stylesheet_file_name(css);
        assert!(is_tailwind_filename(&name));
        assert!(is_tailwind_route_path(&format!("/css/{name}")));
        assert!(!is_tailwind_route_path("/css/books.css"));

        // Empty dir -> None
        assert!(find_tailwind_stylesheet(dir.path()).is_none());

        let css_path = dir.path().join(&name);
        std::fs::write(&css_path, css)?;
        std::fs::write(format!("{}.br", css_path.display()), b"fake-br")?;
        std::fs::write(format!("{}.gz", css_path.display()), b"fake-gz")?;

        let sheet = find_tailwind_stylesheet(dir.path()).ok_or("expected stylesheet")?;
        let mut br_hdrs = HeaderMap::new();
        br_hdrs.insert(
            header::ACCEPT_ENCODING,
            HeaderValue::from_static("gzip, br"),
        );
        let br_resp = serve_tailwind_stylesheet(&sheet, &sheet.href, &br_hdrs)
            .ok_or("expected br response")?;
        assert_eq!(
            br_resp
                .headers()
                .get(header::CONTENT_ENCODING)
                .and_then(|v| v.to_str().ok()),
            Some("br")
        );
        assert_eq!(
            br_resp
                .headers()
                .get(header::CACHE_CONTROL)
                .and_then(|v| v.to_str().ok()),
            Some(THIS_BUILD_CACHE_CONTROL)
        );

        let mut gz_hdrs = HeaderMap::new();
        gz_hdrs.insert(header::ACCEPT_ENCODING, HeaderValue::from_static("gzip"));
        let gz_resp = serve_tailwind_stylesheet(&sheet, "/css/tailwind.000000000000.css", &gz_hdrs)
            .ok_or("expected gz response")?;
        assert_eq!(
            gz_resp
                .headers()
                .get(header::CONTENT_ENCODING)
                .and_then(|v| v.to_str().ok()),
            Some("gzip")
        );
        assert_eq!(
            gz_resp
                .headers()
                .get(header::CACHE_CONTROL)
                .and_then(|v| v.to_str().ok()),
            Some("no-store")
        );

        // Two stylesheets -> None (ambiguous)
        std::fs::write(dir.path().join("tailwind.111111111111.css"), "x")?;
        assert!(find_tailwind_stylesheet(dir.path()).is_none());

        // StaticAssets versioning & traversal prevention
        let static_dir = tempdir()?;
        std::fs::create_dir_all(static_dir.path().join("js"))?;
        let script = static_dir.path().join("js/nav.js");
        std::fs::write(&script, "console.log(1);")?;

        let assets = StaticAssets::new(Some(static_dir.path().to_path_buf()));
        let versioned = assets.versioned_path("/js/nav.js");
        assert!(versioned.starts_with("/js/nav.js?v="));
        // Second call hits cache
        assert_eq!(assets.versioned_path("/js/nav.js"), versioned);
        // Missing & traversal paths return plain
        assert_eq!(assets.versioned_path("/js/missing.js"), "/js/missing.js");
        assert_eq!(assets.versioned_path("/../etc/passwd"), "/../etc/passwd");
        assert!(assets.resolve_under_root("/").is_none());

        let ver = versioned.split("?v=").nth(1).unwrap_or("");
        assert_eq!(
            assets.cache_control_for(&script, None),
            STATIC_FILE_CACHE_CONTROL
        );
        assert_eq!(
            assets.cache_control_for(&script, Some(ver)),
            STATIC_FILE_CACHE_CONTROL
        );
        assert_eq!(
            assets.cache_control_for(&script, Some("wrong")),
            STALE_STATIC_FILE_CACHE_CONTROL
        );
        assert!(assets
            .try_serve("/js/nav.js", Some(ver), &HeaderMap::new())
            .is_some());

        let book_assets = assets.book_page_assets();
        assert_eq!(book_assets.css, "/css/books.css");

        // MIME types
        assert_eq!(
            content_type_for_path(Path::new("a.html")),
            "text/html; charset=utf-8"
        );
        assert_eq!(
            content_type_for_path(Path::new("a.svg")),
            "image/svg+xml; charset=utf-8"
        );
        assert_eq!(content_type_for_path(Path::new("a.png")), "image/png");
        assert_eq!(content_type_for_path(Path::new("a.jpg")), "image/jpeg");
        assert_eq!(content_type_for_path(Path::new("a.webp")), "image/webp");
        assert_eq!(content_type_for_path(Path::new("a.gif")), "image/gif");
        assert_eq!(content_type_for_path(Path::new("a.ico")), "image/x-icon");
        assert_eq!(content_type_for_path(Path::new("a.woff2")), "font/woff2");
        assert_eq!(content_type_for_path(Path::new("a.woff")), "font/woff");
        assert_eq!(content_type_for_path(Path::new("a.ttf")), "font/ttf");
        assert_eq!(
            content_type_for_path(Path::new("a.xml")),
            "application/xml; charset=utf-8"
        );
        assert_eq!(
            content_type_for_path(Path::new("a.txt")),
            "text/plain; charset=utf-8"
        );
        assert_eq!(
            content_type_for_path(Path::new("a.yml")),
            "text/yaml; charset=utf-8"
        );
        assert_eq!(
            content_type_for_path(Path::new("a.sh")),
            "text/plain; charset=utf-8"
        );
        assert_eq!(content_type_for_path(Path::new("a.pdf")), "application/pdf");
        assert_eq!(content_type_for_path(Path::new("a.mp4")), "video/mp4");
        assert_eq!(content_type_for_path(Path::new("a.webm")), "video/webm");
        assert_eq!(
            content_type_for_path(Path::new("a.json")),
            "application/json; charset=utf-8"
        );
        assert_eq!(
            content_type_for_path(Path::new("a.unknown")),
            "application/octet-stream"
        );
        Ok(())
    }

    #[test]
    fn nostr_microsoft_and_robots_match_spec() -> Result<(), Box<dyn std::error::Error>> {
        let hex_key = npub_to_public_key_hex(NOSTR_ROOT_NPUB)?;
        assert_eq!(hex_key.len(), 64);
        assert!(npub_to_public_key_hex("NPUB1abc").is_err());
        assert!(npub_to_public_key_hex("noseparator").is_err());
        assert!(npub_to_public_key_hex("nsec1qqqqqqq").is_err());
        assert!(npub_to_public_key_hex("npub1b!d").is_err());
        assert!(npub_to_public_key_hex("npub1qqqqq").is_err());
        assert!(npub_to_public_key_hex("npub1qqqqqqqq").is_err());

        let ok = generate_nostr_well_known("oneuptime.com", Some("_"));
        assert_eq!(ok["names"]["_"], hex_key);
        let all = generate_nostr_well_known("oneuptime.com", None);
        assert_eq!(all["names"]["_"], hex_key);
        assert_eq!(
            generate_nostr_well_known("oneuptime.com", Some("other")),
            json!({ "names": {} })
        );
        assert_eq!(
            generate_nostr_well_known("selfhosted.example", Some("_")),
            json!({ "names": {} })
        );

        let ms_ok = generate_microsoft_identity_association("oneuptime.com");
        assert_eq!(
            ms_ok["associatedApplications"].as_array().map(Vec::len),
            Some(3)
        );
        let ms_other = generate_microsoft_identity_association("selfhosted.example");
        assert_eq!(
            ms_other["associatedApplications"].as_array().map(Vec::len),
            Some(0)
        );

        let prod_robots = generate_robots_txt("oneuptime.com", "https://oneuptime.com");
        assert!(prod_robots.contains("Allow: /api/openapi"));
        assert!(prod_robots.contains("Sitemap: https://oneuptime.com/sitemap.xml"));
        for path in ROBOTS_DISALLOW_PATHS {
            let directive = format!("Disallow: {path}\n");
            assert_eq!(
                prod_robots.matches(&directive).count(),
                2,
                "expected {path} disallowed for both AI crawlers and *"
            );
        }
        let staging_robots = generate_robots_txt("staging.example", "https://staging.example");
        assert!(staging_robots.contains("Disallow: /"));
        assert!(!staging_robots.contains("Allow: /"));
        Ok(())
    }

    #[tokio::test]
    async fn indexnow_batches_and_notifies_only_canonical_host(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let files = vec![
            "README.md".to_string(),
            "posts/2026-01-01-first/README.md".to_string(),
            "posts/2026-01-01-first/img.png".to_string(),
            "posts/2026-01-02-second/README.md".to_string(),
        ];
        let posts = get_posts_in_changed_files(&files);
        assert_eq!(posts, vec!["2026-01-01-first", "2026-01-02-second"]);

        let urls = get_post_page_urls("oneuptime.com", &posts);
        assert_eq!(
            urls[0],
            "https://oneuptime.com/blog/post/2026-01-01-first/view"
        );
        assert_eq!(
            get_indexnow_requests_with_limit("oneuptime.com", &urls, 1).len(),
            2
        );

        // Non-canonical host sends nothing
        let ok_sender: IndexNowSender = Box::new(|_req| Box::pin(async { Ok(202) }));
        assert_eq!(
            notify_indexnow_of_changed_posts("staging.local", &files, Some(&ok_sender)).await,
            0
        );
        // Empty post diff sends nothing
        assert_eq!(
            notify_indexnow_of_changed_posts(
                "oneuptime.com",
                &["README.md".into()],
                Some(&ok_sender)
            )
            .await,
            0
        );
        // Canonical host accepts 202
        assert_eq!(
            notify_indexnow_of_changed_posts("oneuptime.com", &files, Some(&ok_sender)).await,
            2
        );
        // Non-200/202 and error responses return 0 without failing
        let err_status_sender: IndexNowSender = Box::new(|_req| Box::pin(async { Ok(429) }));
        assert_eq!(
            notify_indexnow_of_changed_posts("oneuptime.com", &files, Some(&err_status_sender))
                .await,
            0
        );
        let net_err_sender: IndexNowSender =
            Box::new(|_req| Box::pin(async { Err("timeout".to_string()) }));
        assert_eq!(
            notify_indexnow_of_changed_posts("oneuptime.com", &files, Some(&net_err_sender)).await,
            0
        );

        // Live local mock HTTP IndexNow endpoint (with graceful shutdown & None sender path)
        let app = axum::Router::new().route(
            "/indexnow",
            axum::routing::post(|| async { StatusCode::ACCEPTED }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(async move {
                    let _ = rx.await;
                })
                .await;
        });
        let ep = format!("http://{addr}/indexnow");
        let req = get_indexnow_requests("oneuptime.com", &urls).remove(0);
        let status = send_indexnow_http(&ep, &req).await;
        assert_eq!(status.ok(), Some(202));
        assert_eq!(
            notify_indexnow_to_endpoint(&ep, "oneuptime.com", &files, None).await,
            2
        );
        assert!(send_indexnow_http("http://127.0.0.1:1/indexnow", &req)
            .await
            .is_err());
        let _ = tx.send(());
        joined(srv).await?;

        // Additional edge branches: short npub (wrong byte length), duplicate post in changed files,
        // asset version cache invalidation on file edit, missing static asset, missing .br/.gz fallback
        assert!(extract_icon_drawing("<svg unclosed").is_err());
        assert!(extract_icon_drawing("</svg><svg>").is_err());
        assert!(!is_product_icon_sprite_path(
            "/img/product-icons.1234567890ab.png"
        ));
        assert_eq!(
            content_type_for_path(Path::new("style.css")),
            "text/css; charset=utf-8"
        );
        assert!(five_bit_words_to_bytes(&[1, 1]).is_err());
        assert!(five_bit_words_to_bytes(&[0, 0]).is_ok());
        assert_eq!(
            get_posts_in_changed_files(&["posts/p1/README.md".into(), "posts/p1/img.png".into(),]),
            vec!["p1".to_string()]
        );
        // Valid bech32 npub with 1 byte (fails 32-byte length check)
        let short_npub = {
            let mut words = vec![0u8, 0u8]; // 10 bits -> 1 byte
            let mut chk_vals = vec![3, 3, 3, 3, 0, 14, 16, 21, 2]; // hrp_expand("npub")
            chk_vals.extend_from_slice(&words);
            chk_vals.extend_from_slice(&[0u8; 6]);
            let pm = bech32_polymod(&chk_vals) ^ 1;
            for i in 0..6 {
                words.push(((pm >> (5 * (5 - i))) & 31) as u8);
            }
            const ALPH: &[u8] = b"qpzry9x8gf2tvdw0s3jn54khce6mua7l";
            let data: String = words
                .iter()
                .map(|&w| char::from(ALPH[w as usize]))
                .collect();
            format!("npub1{data}")
        };
        assert!(npub_to_public_key_hex(&short_npub).is_err());

        let t = tempfile::tempdir()?;
        let f = t.path().join("app.js");
        std::fs::write(&f, b"console.log(1);")?;
        let store = StaticAssets::new(Some(t.path().to_path_buf()));
        let v1 = store.version_of_file(&f);
        std::fs::write(&f, b"console.log(123456);")?;
        let v2 = store.version_of_file(&f);
        assert_ne!(v1, v2);
        assert_eq!(store.versioned_path("/missing.js"), "/missing.js");
        let mut hdrs = HeaderMap::new();
        hdrs.insert(
            header::ACCEPT_ENCODING,
            HeaderValue::from_static("br, gzip"),
        );
        let resp = serve_precompressed_file(&f, "application/javascript", "public", &hdrs);
        assert!(resp.is_some());
        Ok(())
    }

    #[test]
    fn vendor_brand_and_mermaid_assets_match_vendor_assets_ts_rules(
    ) -> Result<(), Box<dyn std::error::Error>> {
        assert!(is_mermaid_browser_file("mermaid.mjs"));
        assert!(is_mermaid_browser_file("chunks/flowDiagram-ABC12345.mjs"));
        assert!(!is_mermaid_browser_file("mermaid.js"));
        assert!(!is_mermaid_browser_file(".hidden.mjs"));
        assert!(!is_mermaid_browser_file("chunks/nested/a.mjs"));
        assert!(!is_mermaid_browser_file("../escape.mjs"));
        assert!(!is_mermaid_browser_file(".mjs"));

        assert!(is_immutable_vendor_font(
            "fonts/inter/inter-latin.0123456789.woff2"
        ));
        assert!(is_immutable_vendor_font(
            "fonts/vazirmatn/vazirmatn-arabic.abcdef0123.woff2"
        ));
        assert!(!is_immutable_vendor_font(
            "fonts/inter/inter-latin.short.woff2"
        ));
        assert!(!is_immutable_vendor_font(
            "fonts/inter/inter-.0123456789.woff2"
        ));
        assert!(!is_immutable_vendor_font("highlight/atom.css"));
        assert!(!is_immutable_vendor_font(
            "fonts/other/foo.0123456789.woff2"
        ));
        assert!(!is_immutable_vendor_font("noext.woff2"));

        let root = tempfile::tempdir()?;
        let vendor = root.path().join("Vendor");
        let brand = root.path().join("Brand");
        let mermaid = root.path().join("mermaid-browser");
        std::fs::create_dir_all(vendor.join("fonts/inter"))?;
        std::fs::create_dir_all(&brand)?;
        std::fs::create_dir_all(mermaid.join("chunks"))?;
        std::fs::write(vendor.join("app.css"), b"body{}")?;
        std::fs::write(vendor.join("app.css.br"), b"BR")?;
        std::fs::write(
            vendor.join("fonts/inter/inter-latin.0123456789.woff2"),
            b"WOFF2",
        )?;
        std::fs::write(brand.join("oneuptime-logo.svg"), b"<svg/>")?;
        std::fs::write(mermaid.join("mermaid.mjs"), b"export default 1;")?;
        std::fs::write(
            mermaid.join("chunks/flow-ABCD1234.mjs"),
            b"export const x = 2;",
        )?;

        let assets = VendorAssets::new(Some(vendor), Some(brand), Some(mermaid));
        let mut br_hdrs = HeaderMap::new();
        br_hdrs.insert(header::ACCEPT_ENCODING, HeaderValue::from_static("br"));

        let css_resp = assets.serve("app.css", &br_hdrs);
        assert_eq!(css_resp.status(), StatusCode::OK);
        assert_eq!(
            css_resp
                .headers()
                .get(header::CONTENT_ENCODING)
                .and_then(|v| v.to_str().ok()),
            Some("br")
        );
        assert_eq!(
            css_resp
                .headers()
                .get(header::CACHE_CONTROL)
                .and_then(|v| v.to_str().ok()),
            Some(VENDOR_ASSET_CACHE_CONTROL)
        );

        let font_resp = assets.serve(
            "fonts/inter/inter-latin.0123456789.woff2",
            &HeaderMap::new(),
        );
        assert_eq!(font_resp.status(), StatusCode::OK);
        assert_eq!(
            font_resp
                .headers()
                .get(header::CACHE_CONTROL)
                .and_then(|v| v.to_str().ok()),
            Some(IMMUTABLE_VENDOR_CACHE_CONTROL)
        );

        let brand_resp = assets.serve("brand/oneuptime-logo.svg", &HeaderMap::new());
        assert_eq!(brand_resp.status(), StatusCode::OK);
        assert_eq!(
            brand_resp
                .headers()
                .get(header::CACHE_CONTROL)
                .and_then(|v| v.to_str().ok()),
            Some(REVALIDATE_ASSET_CACHE_CONTROL)
        );

        let mermaid_entry = assets.serve("mermaid/mermaid.mjs", &HeaderMap::new());
        assert_eq!(mermaid_entry.status(), StatusCode::OK);
        assert_eq!(
            mermaid_entry
                .headers()
                .get(header::CACHE_CONTROL)
                .and_then(|v| v.to_str().ok()),
            Some(REVALIDATE_ASSET_CACHE_CONTROL)
        );

        let mermaid_chunk = assets.serve("mermaid/chunks/flow-ABCD1234.mjs", &HeaderMap::new());
        assert_eq!(mermaid_chunk.status(), StatusCode::OK);
        assert_eq!(
            mermaid_chunk
                .headers()
                .get(header::CACHE_CONTROL)
                .and_then(|v| v.to_str().ok()),
            Some(VENDOR_ASSET_CACHE_CONTROL)
        );

        // Misses and invalid paths always terminate with 404
        for bad in [
            "",
            "missing.js",
            "../secret",
            "brand/missing.svg",
            "mermaid/not-allowed.js",
            "mermaid/missing.mjs",
        ] {
            assert_eq!(
                assets.serve(bad, &HeaderMap::new()).status(),
                StatusCode::NOT_FOUND
            );
        }
        Ok(())
    }

    #[test]
    fn vendor_assets_without_configured_directories_answer_404() {
        let assets = VendorAssets::new(None, None, None);
        for path in [
            "brand/oneuptime-logo.svg",
            "mermaid/mermaid.mjs",
            "app.css",
            "fonts/inter/inter-latin.0123456789.woff2",
        ] {
            let resp = assets.serve(path, &HeaderMap::new());
            assert_eq!(resp.status(), StatusCode::NOT_FOUND, "{path}");
        }
    }

    #[test]
    fn icon_sprite_build_fails_when_the_engine_lacks_icon_templates(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (static_url, tag_path) = crate::templates::tests::test_resolvers();
        let bare = TemplateEngine::compile_from_pairs(&[], static_url, tag_path)?;
        let err = build_product_icon_sprite(&bare)
            .err()
            .ok_or("sprite built without icon templates")?;
        assert!(err.contains("Partials/icons/"), "{err}");
        Ok(())
    }

    #[test]
    fn changed_files_directly_under_posts_name_no_post() {
        assert!(get_posts_in_changed_files(&["posts/README.md".into()]).is_empty());
    }

    #[tokio::test]
    async fn static_and_vendor_resolvers_block_dotfiles_and_honor_rfc9110_accept_encoding(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        std::fs::create_dir_all(dir.path().join(".git"))?;
        std::fs::create_dir_all(dir.path().join("css"))?;
        std::fs::write(dir.path().join(".env"), b"SECRET=1")?;
        std::fs::write(dir.path().join(".git/config"), b"[core]")?;
        std::fs::write(dir.path().join("css/.DS_Store"), b"hidden")?;
        let app_js = dir.path().join("app.js");
        std::fs::write(&app_js, b"raw-identity-bytes")?;
        std::fs::write(dir.path().join("app.js.br"), b"brotli-bytes")?;
        std::fs::write(dir.path().join("app.js.gz"), b"gzip-bytes")?;

        let static_assets = StaticAssets::new(Some(dir.path().to_path_buf()));
        let vendor_assets = VendorAssets::new(Some(dir.path().to_path_buf()), None, None);
        for blocked in ["/.env", "/.git/config", "/css/.DS_Store", "/app.js\0.txt"] {
            assert!(
                static_assets.resolve_under_root(blocked).is_none(),
                "static resolver allowed {blocked}"
            );
            assert!(
                static_assets
                    .try_serve(blocked, None, &HeaderMap::new())
                    .is_none(),
                "static try_serve allowed {blocked}"
            );
            assert_eq!(
                vendor_assets
                    .serve(blocked.trim_start_matches('/'), &HeaderMap::new())
                    .status(),
                StatusCode::NOT_FOUND,
                "vendor serve allowed {blocked}"
            );
        }

        // RFC 9110 q=0 refusals and substring non-matches return uncompressed identity bytes.
        for refused in ["br;q=0, gzip;q=0", "br;q=0, identity", "x-breeze"] {
            let mut hdrs = HeaderMap::new();
            hdrs.insert(header::ACCEPT_ENCODING, HeaderValue::from_str(refused)?);
            let resp = serve_precompressed_file(
                &app_js,
                "application/javascript; charset=utf-8",
                STATIC_FILE_CACHE_CONTROL,
                &hdrs,
            )
            .ok_or("expected identity response")?;
            assert!(
                resp.headers().get(header::CONTENT_ENCODING).is_none(),
                "unexpected encoding for {refused}"
            );
            let body = http_body_util::BodyExt::collect(resp.into_body())
                .await?
                .to_bytes();
            assert_eq!(&body[..], b"raw-identity-bytes", "header={refused}");
        }

        // Higher q-weight selects gzip over br even when `.br` exists.
        let mut prefer_gzip = HeaderMap::new();
        prefer_gzip.insert(
            header::ACCEPT_ENCODING,
            HeaderValue::from_static("gzip;q=0.8, br;q=0.5"),
        );
        let resp = serve_precompressed_file(
            &app_js,
            "application/javascript; charset=utf-8",
            STATIC_FILE_CACHE_CONTROL,
            &prefer_gzip,
        )
        .ok_or("expected gzip response")?;
        assert_eq!(
            resp.headers()
                .get(header::CONTENT_ENCODING)
                .and_then(|v| v.to_str().ok()),
            Some("gzip")
        );
        let body = http_body_util::BodyExt::collect(resp.into_body())
            .await?
            .to_bytes();
        assert_eq!(&body[..], b"gzip-bytes");
        Ok(())
    }

    #[test]
    fn strip_html_comments_handles_multibyte_utf8_before_comment() {
        assert_eq!(
            strip_html_comments("a\u{2014}<!-- hidden -->b"),
            "a\u{2014}b"
        );
        assert_eq!(strip_html_comments("\u{1F680}<!-- x -->ok"), "\u{1F680}ok");
        assert_eq!(
            strip_html_comments("\u{00E9}<!<!-- nested -->-- outer -->done"),
            "\u{00E9}done"
        );
    }

    #[cfg(unix)]
    #[test]
    fn resolve_safe_file_rejects_symlinks_outside_root() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().join("static");
        std::fs::create_dir_all(&root)?;
        let outside = dir.path().join("secret.txt");
        std::fs::write(&outside, "secret")?;
        std::os::unix::fs::symlink(&outside, root.join("escape.txt"))?;

        let assets = StaticAssets::new(Some(root));
        assert!(assets.resolve_under_root("/escape.txt").is_none());
        Ok(())
    }
}
