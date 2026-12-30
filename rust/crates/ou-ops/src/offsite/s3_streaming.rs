//! Idle-timeout-aware streaming S3 uploader (`#21810`): grows part size dynamically
//! so no object exceeds S3's 10,000-part ceiling, and monitors active byte progress
//! rather than imposing a fixed whole-request timeout so slow links succeed as long
//! as bytes move while stalled connections abort cleanly after `idle_timeout`.

use std::fmt::Write as _;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use chrono::Utc;
use futures::stream;
use object_store::aws::{AmazonS3, AwsCredential};
use object_store::path::Path as ObjectPath;
use ou_http_kit::aws_sigv4::{compute_aws_sigv4, sha256_hex, AwsCanonicalSignInput};
use ou_http_kit::{connecting_within, trusting_process_roots};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use reqwest::redirect::Policy;
use reqwest::{Body, Client, Method};
use tokio::io::AsyncReadExt;
use url::Url;

use super::OffsiteDestination;

/// AWS S3 hard limit on multipart upload parts per object.
pub const S3_MAX_PARTS: u64 = 10_000;
const MEBIBYTE: u64 = 1024 * 1024;
const S3_MAX_PART_SIZE: u64 = 5 * 1024 * MEBIBYTE;
/// Default connect timeout for S3 backup uploads.
pub(super) const S3_CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// Default idle (no-progress) timeout matching rclone / Enterprise BackupStorage (5 minutes).
pub(super) const S3_IDLE_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const STREAM_CHUNK_BYTES: usize = 32 * 1024;
const RETRY_DELAYS_SECS: [u64; 3] = [1, 4, 15];

/// Chooses the part size for a file of `file_size` bytes so the upload never exceeds
/// `max_parts` (10,000 on S3), keeping `min_part_size` whenever the file already fits
/// and rounding larger sizes up to whole MiB boundaries when `min_part_size >= 1 MiB`.
pub fn s3_part_size_for_limit(file_size: u64, min_part_size: usize, max_parts: u64) -> usize {
    let floor = u64::try_from(min_part_size.max(1)).unwrap_or(1);
    let max_parts = max_parts.max(1);
    let needed = file_size.div_ceil(max_parts);
    if needed <= floor {
        return min_part_size.max(1);
    }
    let grown = if floor >= MEBIBYTE {
        needed.div_ceil(MEBIBYTE).saturating_mul(MEBIBYTE)
    } else {
        needed
    };
    usize::try_from(grown.min(S3_MAX_PART_SIZE)).unwrap_or(usize::MAX)
}

/// Chooses the S3 multipart upload part size for `file_size`, keeping `min_part_size`
/// (8 MiB) up to ~78 GiB and growing beyond so no upload exceeds 10,000 parts.
pub fn s3_part_size(file_size: u64, min_part_size: usize) -> usize {
    s3_part_size_for_limit(file_size, min_part_size, S3_MAX_PARTS)
}

/// Tuning parameters for idle-aware streaming S3 uploads (production defaults or fast tests).
#[derive(Debug, Clone, Copy)]
pub(super) struct StreamingUploadOptions {
    pub(super) min_part_size: usize,
    pub(super) max_parts: u64,
    pub(super) connect_timeout: Duration,
    pub(super) idle_timeout: Duration,
    pub(super) retry_delays: [Duration; 3],
    #[cfg(test)]
    pub(super) chunk_delay: Duration,
}

impl Default for StreamingUploadOptions {
    fn default() -> Self {
        Self {
            min_part_size: super::S3_MULTIPART_CHUNK_SIZE,
            max_parts: S3_MAX_PARTS,
            connect_timeout: S3_CONNECT_TIMEOUT,
            idle_timeout: S3_IDLE_TIMEOUT,
            retry_delays: RETRY_DELAYS_SECS.map(Duration::from_secs),
            #[cfg(test)]
            chunk_delay: Duration::ZERO,
        }
    }
}

fn s3_uri_encode(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            encoded.push(char::from(byte));
        } else {
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    encoded
}

fn s3_encode_path(path: &str) -> String {
    let encoded: Vec<String> = path
        .split('/')
        .filter(|seg| !seg.is_empty())
        .map(s3_uri_encode)
        .collect();
    format!("/{}", encoded.join("/"))
}

fn s3_object_url(
    dest: &OffsiteDestination,
    obj_path: &ObjectPath,
) -> Result<(Url, String), String> {
    let OffsiteDestination::S3 {
        bucket,
        region,
        endpoint,
        ..
    } = dest
    else {
        return Err("Destination is not S3.".to_string());
    };
    let key_path = obj_path.as_ref().trim_start_matches('/');
    let raw = match endpoint {
        Some(ep) => format!(
            "{}/{}/{}",
            ep.trim_end_matches('/'),
            s3_uri_encode(bucket),
            key_path
                .split('/')
                .filter(|seg| !seg.is_empty())
                .map(s3_uri_encode)
                .collect::<Vec<_>>()
                .join("/")
        ),
        None => format!(
            "https://{bucket}.s3.{region}.amazonaws.com/{}",
            key_path
                .split('/')
                .filter(|seg| !seg.is_empty())
                .map(s3_uri_encode)
                .collect::<Vec<_>>()
                .join("/")
        ),
    };
    let parsed = Url::parse(&raw).map_err(|err| format!("Invalid S3 URL {raw}: {err}"))?;
    let host = match parsed.port() {
        Some(port) => format!("{}:{port}", parsed.host_str().unwrap_or_default()),
        None => parsed.host_str().unwrap_or_default().to_string(),
    };
    Ok((parsed, host))
}

fn build_streaming_client(connect_timeout: Duration) -> Result<Client, String> {
    // Do NOT set reqwest's `read_timeout`: reqwest starts `read_timeout` when `send()` begins
    // and never resets it while a large upload body streams over a slow link. `send_idle_aware`'s
    // progress watchdog enforces the idle-only timeout across both upload and response (#21810).
    connecting_within(trusting_process_roots(Client::builder()), connect_timeout)
        .redirect(Policy::none())
        .build()
        .map_err(|err| format!("Could not build S3 HTTP client: {err}"))
}

fn extract_xml_tag(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let (_, after) = xml.split_once(open.as_str())?;
    let (value, _) = after.split_once(close.as_str())?;
    Some(value.trim().to_string())
}

#[allow(clippy::too_many_arguments)]
fn signed_headers(
    method: &str,
    host: &str,
    canonical_uri: &str,
    canonical_query: &str,
    payload_sha256: &str,
    extra: &[(&str, &str)],
    cred: Option<&AwsCredential>,
    region: &str,
) -> Result<HeaderMap, String> {
    let mut map = HeaderMap::new();
    for (name, value) in extra {
        let h_name = HeaderName::from_bytes(name.as_bytes())
            .map_err(|err| format!("Invalid header {name}: {err}"))?;
        let h_val = HeaderValue::from_str(value)
            .map_err(|err| format!("Invalid header value for {name}: {err}"))?;
        map.insert(h_name, h_val);
    }
    let sha_val = HeaderValue::from_str(payload_sha256)
        .map_err(|err| format!("Invalid payload hash header: {err}"))?;
    map.insert(HeaderName::from_static("x-amz-content-sha256"), sha_val);

    if let Some(cred) = cred {
        let mut to_sign: Vec<(&str, &str)> = Vec::with_capacity(extra.len() + 1);
        to_sign.extend_from_slice(extra);
        to_sign.push(("x-amz-content-sha256", payload_sha256));
        let sig = compute_aws_sigv4(&AwsCanonicalSignInput {
            method,
            host,
            canonical_uri,
            canonical_query,
            headers: &to_sign,
            payload_sha256,
            access_key_id: &cred.key_id,
            secret_access_key: &cred.secret_key,
            session_token: cred.token.as_deref(),
            region,
            service: "s3",
            now: Utc::now(),
        });
        let date_val = HeaderValue::from_str(&sig.amz_date)
            .map_err(|err| format!("Invalid x-amz-date header: {err}"))?;
        let auth_val = HeaderValue::from_str(&sig.authorization)
            .map_err(|err| format!("Invalid authorization header: {err}"))?;
        map.insert(HeaderName::from_static("x-amz-date"), date_val);
        map.insert(reqwest::header::AUTHORIZATION, auth_val);
        if let Some(token) = cred.token.as_deref().filter(|t| !t.is_empty()) {
            let tok_val = HeaderValue::from_str(token)
                .map_err(|err| format!("Invalid x-amz-security-token header: {err}"))?;
            map.insert(HeaderName::from_static("x-amz-security-token"), tok_val);
        }
    }
    Ok(map)
}

/// Sends a single S3 request whose body streams in `STREAM_CHUNK_BYTES` slices.
/// Aborts only if no bytes move (write or response) for `idle_timeout`, never on a
/// fixed total-request ceiling.
async fn send_idle_aware(
    client: &Client,
    method: Method,
    url: Url,
    headers: HeaderMap,
    payload: Bytes,
    opts: StreamingUploadOptions,
) -> Result<(reqwest::StatusCode, HeaderMap, String), String> {
    let idle_timeout = opts.idle_timeout;
    #[cfg(test)]
    let chunk_delay = opts.chunk_delay;
    let started = Instant::now();
    let last_progress_ms = Arc::new(AtomicU64::new(0));
    let content_len = payload.len();

    let mut req = client.request(method, url).headers(headers);
    if content_len > 0 {
        let len_val = HeaderValue::from_str(&content_len.to_string())
            .map_err(|err| format!("Invalid Content-Length: {err}"))?;
        req = req.header(reqwest::header::CONTENT_LENGTH, len_val);
        let tracker = Arc::clone(&last_progress_ms);
        let body_stream = stream::unfold((payload, 0usize), move |(data, offset)| {
            let tracker = Arc::clone(&tracker);
            async move {
                if offset >= data.len() {
                    return None;
                }
                #[cfg(test)]
                if !chunk_delay.is_zero() {
                    tokio::time::sleep(chunk_delay).await;
                }
                let end = (offset + STREAM_CHUNK_BYTES).min(data.len());
                let chunk = data.slice(offset..end);
                let elapsed = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                tracker.store(elapsed, Ordering::Relaxed);
                Some((Ok::<Bytes, std::io::Error>(chunk), (data, end)))
            }
        });
        req = req.body(Body::wrap_stream(body_stream));
    }

    let idle_ms = u64::try_from(idle_timeout.as_millis())
        .unwrap_or(u64::MAX)
        .max(1);
    let check_every = (idle_timeout / 4).clamp(Duration::from_millis(25), Duration::from_secs(5));
    let progress_watch = Arc::clone(&last_progress_ms);
    let watchdog = async move {
        loop {
            tokio::time::sleep(check_every).await;
            let now_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            let last_ms = progress_watch.load(Ordering::Relaxed);
            if now_ms.saturating_sub(last_ms) >= idle_ms {
                return;
            }
        }
    };

    let request_fut = async {
        let mut resp = req
            .send()
            .await
            .map_err(|err| format!("S3 request failed: {err}"))?;
        let elapsed = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        last_progress_ms.store(elapsed, Ordering::Relaxed);
        let status = resp.status();
        let resp_headers = resp.headers().clone();
        let mut body_bytes = Vec::new();
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|err| format!("Could not read S3 response body: {err}"))?
        {
            let elapsed = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            last_progress_ms.store(elapsed, Ordering::Relaxed);
            body_bytes.extend_from_slice(&chunk);
        }
        let body_text = String::from_utf8_lossy(&body_bytes).into_owned();
        Ok::<_, String>((status, resp_headers, body_text))
    };

    tokio::select! {
        res = request_fut => res,
        () = watchdog => Err(format!(
            "S3 transfer stalled with no progress for {}s",
            idle_timeout.as_secs_f64()
        )),
    }
}

#[allow(clippy::too_many_arguments)]
async fn send_with_retries(
    client: &Client,
    method: Method,
    url: &Url,
    host: &str,
    canonical_uri: &str,
    canonical_query: &str,
    extra: &[(&str, &str)],
    payload: Bytes,
    s3: &AmazonS3,
    region: &str,
    opts: StreamingUploadOptions,
) -> Result<(HeaderMap, String), String> {
    let payload_sha256 = sha256_hex(&payload);
    let mut last_err = String::new();
    for attempt in 0..=opts.retry_delays.len() {
        let cred = s3.credentials().get_credential().await.ok();
        let headers = signed_headers(
            method.as_str(),
            host,
            canonical_uri,
            canonical_query,
            &payload_sha256,
            extra,
            cred.as_deref(),
            region,
        )?;
        match send_idle_aware(
            client,
            method.clone(),
            url.clone(),
            headers,
            payload.clone(),
            opts,
        )
        .await
        {
            Ok((status, resp_headers, body)) if status.is_success() => {
                return Ok((resp_headers, body));
            }
            Ok((status, _, body)) => {
                let code = extract_xml_tag(&body, "Code");
                let msg = extract_xml_tag(&body, "Message");
                let detail = match (code, msg) {
                    (Some(c), Some(m)) => format!("{c}: {m}"),
                    (Some(c), None) => c,
                    (None, Some(m)) => m,
                    (None, None) => body.lines().next().unwrap_or("").to_string(),
                };
                last_err = if detail.is_empty() {
                    format!("S3 returned HTTP {}", status.as_u16())
                } else {
                    format!("S3 returned HTTP {}: {detail}", status.as_u16())
                };
                let retryable =
                    status.is_server_error() || status.as_u16() == 408 || status.as_u16() == 429;
                if !retryable {
                    return Err(last_err);
                }
            }
            Err(err) => {
                last_err = err;
            }
        }
        if let Some(delay) = opts.retry_delays.get(attempt) {
            tokio::time::sleep(*delay).await;
        }
    }
    Err(last_err)
}

/// Uploads `src` to `dest` at `obj_path` using dynamic S3 part sizing (`<= max_parts`)
/// and idle-only timeouts (never aborting slow active transfers).
pub(super) async fn upload_file_to_s3_streaming(
    s3: &AmazonS3,
    dest: &OffsiteDestination,
    obj_path: &ObjectPath,
    src: &Path,
    opts: StreamingUploadOptions,
) -> Result<u64, String> {
    let OffsiteDestination::S3 { region, .. } = dest else {
        return Err("Destination is not S3.".to_string());
    };
    let mut file = tokio::fs::File::open(src)
        .await
        .map_err(|err| format!("could not read {} ({err})", src.display()))?;
    let expected_size = file
        .metadata()
        .await
        .map_err(|err| format!("could not stat {} ({err})", src.display()))?
        .len();
    let part_size = s3_part_size_for_limit(expected_size, opts.min_part_size, opts.max_parts);
    let client = build_streaming_client(opts.connect_timeout)?;
    let (base_url, host) = s3_object_url(dest, obj_path)?;
    let canonical_uri = s3_encode_path(base_url.path());

    // Single-shot PutObject for files fitting within one part.
    if expected_size <= u64::try_from(part_size).unwrap_or(u64::MAX) {
        let mut buf = Vec::with_capacity(usize::try_from(expected_size).unwrap_or(0));
        file.read_to_end(&mut buf)
            .await
            .map_err(|err| format!("could not read {} ({err})", src.display()))?;
        let written = u64::try_from(buf.len()).unwrap_or(u64::MAX);
        send_with_retries(
            &client,
            Method::PUT,
            &base_url,
            &host,
            &canonical_uri,
            "",
            &[],
            Bytes::from(buf),
            s3,
            region,
            opts,
        )
        .await?;
        return Ok(written);
    }

    // 1. InitiateMultipartUpload: POST ?uploads=
    let mut init_url = base_url.clone();
    init_url.set_query(Some("uploads"));
    let (_, init_xml) = send_with_retries(
        &client,
        Method::POST,
        &init_url,
        &host,
        &canonical_uri,
        "uploads=",
        &[],
        Bytes::new(),
        s3,
        region,
        opts,
    )
    .await?;
    let upload_id = extract_xml_tag(&init_xml, "UploadId")
        .filter(|id| !id.is_empty())
        .ok_or_else(|| "S3 CreateMultipartUpload response contained no UploadId".to_string())?;
    let encoded_upload_id = s3_uri_encode(&upload_id);
    let abort_upload_id = encoded_upload_id.clone();

    // Helper closure for aborting the multipart upload on any subsequent failure.
    let abort_upload = |client: Client, base_url: Url, host: String, canonical_uri: String| async move {
        let mut abort_url = base_url;
        abort_url.set_query(Some(&format!("uploadId={abort_upload_id}")));
        let query = format!("uploadId={abort_upload_id}");
        let cred = s3.credentials().get_credential().await.ok();
        let payload_sha = sha256_hex(&[]);
        if let Ok(headers) = signed_headers(
            "DELETE",
            &host,
            &canonical_uri,
            &query,
            &payload_sha,
            &[],
            cred.as_deref(),
            region,
        ) {
            let _ = send_idle_aware(
                &client,
                Method::DELETE,
                abort_url,
                headers,
                Bytes::new(),
                opts,
            )
            .await;
        }
    };

    // 2. Upload parts sequentially while streaming each part with idle monitoring.
    let mut total = 0u64;
    let mut part_number = 0u64;
    let mut completed_parts: Vec<(u64, String)> = Vec::new();
    let mut read_buf = vec![0u8; 64 * 1024];
    let mut part_buf = Vec::with_capacity(part_size);

    let upload_result: Result<(), String> = async {
        loop {
            match file.read(&mut read_buf).await {
                Ok(0) => break,
                Ok(n) => {
                    total = total.saturating_add(u64::try_from(n).unwrap_or(0));
                    let mut offset = 0usize;
                    while offset < n {
                        let space = part_size.saturating_sub(part_buf.len());
                        let take = space.min(n - offset);
                        part_buf.extend_from_slice(&read_buf[offset..offset + take]);
                        offset += take;
                        if part_buf.len() >= part_size {
                            part_number += 1;
                            let chunk =
                                std::mem::replace(&mut part_buf, Vec::with_capacity(part_size));
                            let etag = upload_one_part(
                                &client,
                                &base_url,
                                &host,
                                &canonical_uri,
                                part_number,
                                &encoded_upload_id,
                                Bytes::from(chunk),
                                s3,
                                region,
                                opts,
                            )
                            .await?;
                            completed_parts.push((part_number, etag));
                        }
                    }
                }
                Err(err) => {
                    return Err(format!("could not read {} ({err})", src.display()));
                }
            }
        }
        if !part_buf.is_empty() {
            part_number += 1;
            let etag = upload_one_part(
                &client,
                &base_url,
                &host,
                &canonical_uri,
                part_number,
                &encoded_upload_id,
                Bytes::from(part_buf),
                s3,
                region,
                opts,
            )
            .await?;
            completed_parts.push((part_number, etag));
        }

        // 3. CompleteMultipartUpload: POST ?uploadId=...
        let mut xml = String::from("<CompleteMultipartUpload>");
        for (num, etag) in &completed_parts {
            let clean_etag = etag
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;");
            let _ = write!(
                xml,
                "<Part><PartNumber>{num}</PartNumber><ETag>{clean_etag}</ETag></Part>"
            );
        }
        xml.push_str("</CompleteMultipartUpload>");
        let mut complete_url = base_url.clone();
        let complete_query = format!("uploadId={encoded_upload_id}");
        complete_url.set_query(Some(&complete_query));
        send_with_retries(
            &client,
            Method::POST,
            &complete_url,
            &host,
            &canonical_uri,
            &complete_query,
            &[("content-type", "application/xml")],
            Bytes::from(xml),
            s3,
            region,
            opts,
        )
        .await?;
        Ok(())
    }
    .await;

    if let Err(err) = upload_result {
        abort_upload(client, base_url, host, canonical_uri).await;
        return Err(err);
    }

    Ok(total)
}

#[allow(clippy::too_many_arguments)]
async fn upload_one_part(
    client: &Client,
    base_url: &Url,
    host: &str,
    canonical_uri: &str,
    part_number: u64,
    encoded_upload_id: &str,
    chunk: Bytes,
    s3: &AmazonS3,
    region: &str,
    opts: StreamingUploadOptions,
) -> Result<String, String> {
    let query = format!("partNumber={part_number}&uploadId={encoded_upload_id}");
    let mut part_url = base_url.clone();
    part_url.set_query(Some(&query));
    let (resp_headers, _) = send_with_retries(
        client,
        Method::PUT,
        &part_url,
        host,
        canonical_uri,
        &query,
        &[],
        chunk,
        s3,
        region,
        opts,
    )
    .await?;
    let etag = resp_headers
        .get(reqwest::header::ETAG)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
        .ok_or_else(|| format!("S3 UploadPart {part_number} response missing ETag"))?;
    Ok(etag)
}
