//! An object storage of the test's own: an S3 API (path style) and Azure Blob Storage's, over one
//! set of files. It serves what backups ask of either - whole files, multipart uploads, listings
//! a page at a time, sizes, deletes - and refuses what it is told to. Included by the test files
//! that need it (`#[path]`), so not every file uses every helper.
#![allow(dead_code)]

use axum::body::Bytes;
use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Router;
use parking_lot::Mutex;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

/// An answer in place of the storage's own.
#[derive(Debug, Clone)]
pub struct Refusal {
    /// The requests it answers: `METHOD key?query`, up to and including this.
    pub to: String,
    /// How many more of them.
    pub times: usize,
    /// Its status.
    pub status: u16,
    /// Its headers.
    pub headers: Vec<(&'static str, String)>,
    /// Its body.
    pub body: String,
}

#[derive(Debug, Default)]
struct Held {
    objects: BTreeMap<String, Vec<u8>>,
    uploads: HashMap<String, BTreeMap<String, Vec<u8>>>,
    refusals: Vec<Refusal>,
    requests: Vec<String>,
    page: usize,
}

/// The storage. Its clones share its files.
#[derive(Debug, Clone, Default)]
pub struct ObjectStorage {
    held: Arc<Mutex<Held>>,
    /// Its address.
    pub endpoint: String,
}

impl ObjectStorage {
    /// Starts it, with listings of `page` files.
    pub async fn start(page: usize) -> std::io::Result<Self> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let storage = Self {
            held: Arc::new(Mutex::new(Held {
                page,
                ..Held::default()
            })),
            endpoint: format!("http://{}", listener.local_addr()?),
        };
        let app = Router::new()
            .route("/{bucket}", axum::routing::any(answer_bucket))
            .route("/{bucket}/{*key}", axum::routing::any(answer_key))
            // A part of an upload is larger than what axum takes by itself.
            .layer(axum::extract::DefaultBodyLimit::disable())
            .with_state(storage.clone());
        tokio::spawn(async move { axum::serve(listener, app).await });
        Ok(storage)
    }

    /// Every file's key.
    pub fn keys(&self) -> Vec<String> {
        self.held.lock().objects.keys().cloned().collect()
    }

    /// A file.
    pub fn read(&self, key: &str) -> Option<Vec<u8>> {
        self.held.lock().objects.get(key).cloned()
    }

    /// Puts a file there.
    pub fn write(&self, key: &str, body: impl Into<Vec<u8>>) {
        self.held
            .lock()
            .objects
            .insert(key.to_string(), body.into());
    }

    /// Takes a file away.
    pub fn remove(&self, key: &str) {
        self.held.lock().objects.remove(key);
    }

    /// What was asked since this was last called: `METHOD key?query`.
    pub fn take_requests(&self) -> Vec<String> {
        std::mem::take(&mut self.held.lock().requests)
    }

    /// Uploads started and neither finished nor abandoned.
    pub fn unfinished_uploads(&self) -> usize {
        self.held.lock().uploads.len()
    }

    /// Answers the next `times` requests that start with `to` with an S3 or Azure error.
    pub fn refuse(&self, to: &str, times: usize, status: u16, code: &str) {
        self.answer(Refusal {
            to: to.to_string(),
            times,
            status,
            headers: Vec::new(),
            body: format!("<Error><Code>{code}</Code><Message>No: {code}.</Message></Error>"),
        });
    }

    /// Answers as `refusal` says, before the storage's own answers.
    pub fn answer(&self, refusal: Refusal) {
        self.held.lock().refusals.push(refusal);
    }
}

fn query_of(raw: Option<String>) -> HashMap<String, String> {
    url::form_urlencoded::parse(raw.unwrap_or_default().as_bytes())
        .into_owned()
        .collect()
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;")
}

impl Held {
    /// The refusal of `request`, if one is due.
    fn refusal(&mut self, request: &str) -> Option<Response> {
        let refusal = self
            .refusals
            .iter_mut()
            .find(|refusal| refusal.times > 0 && request.starts_with(&refusal.to))?;
        refusal.times -= 1;
        let mut response = (
            StatusCode::from_u16(refusal.status).ok()?,
            refusal.body.clone(),
        )
            .into_response();
        for (name, value) in &refusal.headers {
            response.headers_mut().insert(*name, value.parse().ok()?);
        }
        Some(response)
    }

    fn list(&self, query: &HashMap<String, String>) -> String {
        let is_azure = query.contains_key("comp");
        let text = |name: &str| query.get(name).cloned().unwrap_or_default();
        let (prefix, marker) = (text("prefix"), text("marker"));
        let mut matching = self
            .objects
            .iter()
            .filter(|(key, _)| key.starts_with(&prefix) && **key > marker);
        let page: Vec<_> = matching.by_ref().take(self.page).collect();
        let is_truncated = matching.next().is_some();
        let last = page.last().map(|(key, _)| escape(key)).unwrap_or_default();
        let entries: String = page
            .iter()
            .map(|(key, body)| {
                let (key, size) = (escape(key), body.len());
                if is_azure {
                    format!("<Blob><Name>{key}</Name><Properties><Content-Length>{size}</Content-Length></Properties></Blob>")
                } else {
                    format!("<Contents><Key>{key}</Key><Size>{size}</Size></Contents>")
                }
            })
            .collect();
        match (is_azure, is_truncated) {
            (true, true) => format!("<EnumerationResults><Blobs>{entries}</Blobs><NextMarker>{last}</NextMarker></EnumerationResults>"),
            (true, false) => format!("<EnumerationResults><Blobs>{entries}</Blobs><NextMarker></NextMarker></EnumerationResults>"),
            // Without a delimiter S3 names no next marker: the last key is it.
            (false, _) => format!("<ListBucketResult><IsTruncated>{is_truncated}</IsTruncated>{entries}</ListBucketResult>"),
        }
    }

    /// The parts an upload is finished with, in the order its list names them.
    fn finish(&mut self, upload: &str, list: &str, tag: &str) -> Vec<u8> {
        let parts = self.uploads.remove(upload).unwrap_or_default();
        list.split(&format!("<{tag}>"))
            .skip(1)
            .filter_map(|rest| rest.split('<').next())
            .filter_map(|token| parts.get(&token.replace("&quot;", "\"")))
            .flatten()
            .copied()
            .collect()
    }
}

async fn answer_bucket(
    State(storage): State<ObjectStorage>,
    method: Method,
    RawQuery(raw): RawQuery,
) -> Response {
    let mut held = storage.held.lock();
    let request = format!("{method} ?{}", raw.clone().unwrap_or_default());
    held.requests.push(request.clone());
    match held.refusal(&request) {
        Some(refusal) => refusal,
        None => held.list(&query_of(raw)).into_response(),
    }
}

async fn answer_key(
    State(storage): State<ObjectStorage>,
    method: Method,
    Path((_, key)): Path<(String, String)>,
    RawQuery(raw): RawQuery,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let mut held = storage.held.lock();
    let request = match &raw {
        Some(query) => format!("{method} {key}?{query}"),
        None => format!("{method} {key}"),
    };
    held.requests.push(request.clone());
    if let Some(refusal) = held.refusal(&request) {
        return refusal;
    }
    let query = query_of(raw);
    let asked = |name: &str| query.get(name).map(String::as_str);
    let is_azure = headers.contains_key("x-ms-version");
    match (method.as_str(), asked("uploadId"), asked("comp")) {
        ("POST", None, _) => {
            let id = format!("upload-{}", held.uploads.len() + 1);
            held.uploads.insert(id.clone(), BTreeMap::new());
            format!("<InitiateMultipartUploadResult><UploadId>{id}</UploadId></InitiateMultipartUploadResult>").into_response()
        }
        ("PUT", Some(id), _) => {
            let etag = format!("\"part-{}\"", asked("partNumber").unwrap_or_default());
            if let Some(parts) = held.uploads.get_mut(id) {
                parts.insert(etag.clone(), body.to_vec());
            }
            ([("etag", etag)], "").into_response()
        }
        ("POST", Some(id), _) => {
            let whole = held.finish(id, &String::from_utf8_lossy(&body), "ETag");
            held.objects.insert(key, whole);
            "<CompleteMultipartUploadResult/>".into_response()
        }
        ("DELETE", Some(id), _) => {
            held.uploads.remove(id);
            StatusCode::NO_CONTENT.into_response()
        }
        ("PUT", _, Some("block")) => {
            let block = asked("blockid").unwrap_or_default().to_string();
            held.uploads
                .entry(key)
                .or_default()
                .insert(block, body.to_vec());
            StatusCode::CREATED.into_response()
        }
        ("PUT", _, Some("blocklist")) => {
            let whole = held.finish(&key, &String::from_utf8_lossy(&body), "Latest");
            held.objects.insert(key, whole);
            StatusCode::CREATED.into_response()
        }
        ("PUT", _, _) => {
            held.objects.insert(key, body.to_vec());
            StatusCode::CREATED.into_response()
        }
        ("DELETE", _, _) => match held.objects.remove(&key) {
            // S3 answers the same whether or not it was there; Azure does not.
            None if is_azure => StatusCode::NOT_FOUND.into_response(),
            _ => StatusCode::NO_CONTENT.into_response(),
        },
        // axum answers a HEAD as a GET, without its body.
        _ => match held.objects.get(&key) {
            Some(body) => body.clone().into_response(),
            None => (
                StatusCode::NOT_FOUND,
                "<Error><Code>NoSuchKey</Code></Error>",
            )
                .into_response(),
        },
    }
}
