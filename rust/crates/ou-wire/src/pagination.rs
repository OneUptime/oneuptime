//! Pagination metadata (`ListData`), `LimitMax` constants, and OneUptime HTTP
//! header names/sanitizers matching `BaseAPI.ts` and `Response.ts`.

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Default page limit (`DEFAULT_LIMIT` in `LimitMax.ts`).
pub const DEFAULT_LIMIT: u32 = 10;
/// Maximum items per project query (`LIMIT_PER_PROJECT`).
pub const LIMIT_PER_PROJECT: u32 = 10_000;
/// Maximum page size allowed on `BaseAPI` (`LIMIT_MAX`).
pub const LIMIT_MAX: u32 = 10_000;
/// Sentinel unlimited constant (`LIMIT_INFINITY`).
pub const LIMIT_INFINITY: u32 = 999_999_999;

/// Request header carrying tenant/project ID.
pub const HEADER_TENANT_ID: &str = "tenantid";
/// Request header carrying project API key.
pub const HEADER_API_KEY: &str = "apikey";
/// Request header requesting multi-tenant queries.
pub const HEADER_MULTI_TENANT: &str = "is-multi-tenant-query";
/// Request/response correlation ID header.
pub const HEADER_REQUEST_ID: &str = "X-Request-Id";
/// Response header naming stripped server-owned/retired fields on create.
pub const HEADER_FIELDS_LEFT_OUT: &str = "X-OneUptime-Fields-Left-Out";
/// Response header carrying non-fatal write warnings.
pub const HEADER_WRITE_WARNING: &str = "X-OneUptime-Write-Warning";

/// Pagination validation errors.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum PaginationError {
    /// Limit was zero or exceeded `LIMIT_MAX`.
    #[error("limit must be between 1 and {LIMIT_MAX}, got {0}")]
    InvalidLimit(u32),
}

/// Validated `skip` and `limit` parameters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaginationQuery {
    /// Zero-based offset.
    pub skip: u64,
    /// Page size (`1..=LIMIT_MAX`).
    pub limit: u32,
}

impl PaginationQuery {
    /// Validates `skip` and `limit` (defaulting `skip = 0`, `limit = DEFAULT_LIMIT`).
    pub fn new(skip: Option<u64>, limit: Option<u32>) -> Result<Self, PaginationError> {
        let limit = limit.unwrap_or(DEFAULT_LIMIT);
        if limit == 0 || limit > LIMIT_MAX {
            return Err(PaginationError::InvalidLimit(limit));
        }
        Ok(Self {
            skip: skip.unwrap_or(0),
            limit,
        })
    }
}

/// Exact `ListData.toJSON()` pagination envelope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListData<T> {
    /// Page items.
    pub data: Vec<T>,
    /// Total matching count (or lower bound when `has_more` is set).
    pub count: u64,
    /// Offset of this page.
    pub skip: u64,
    /// Maximum page size requested.
    pub limit: u32,
    /// Present on analytics list endpoints when overfetched by 1.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub has_more: Option<bool>,
    /// Present and `true` only when `countUpTo` capped the total count.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_count_capped: Option<bool>,
}

impl<T> ListData<T> {
    /// Creates a standard `BaseAPI` list response.
    pub fn new(data: Vec<T>, count: u64, skip: u64, limit: u32) -> Self {
        Self {
            data,
            count,
            skip,
            limit,
            has_more: None,
            is_count_capped: None,
        }
    }

    /// Marks `hasMore` (matching `BaseAnalyticsAPI`).
    pub fn with_has_more(mut self, has_more: bool) -> Self {
        self.has_more = Some(has_more);
        self
    }

    /// Marks `isCountCapped = true` only when `capped` is true.
    pub fn with_count_capped(mut self, capped: bool) -> Self {
        self.is_count_capped = if capped { Some(true) } else { None };
        self
    }
}

/// Formats `X-OneUptime-Fields-Left-Out`: unique field names in order joined by `", "`,
/// or `None` when empty.
pub fn format_fields_left_out<'a, I>(fields: I) -> Option<String>
where
    I: IntoIterator<Item = &'a str>,
{
    let mut seen = Vec::new();
    for field in fields {
        let trimmed = field.trim();
        if !trimmed.is_empty() && !seen.contains(&trimmed) {
            seen.push(trimmed);
        }
    }
    if seen.is_empty() {
        None
    } else {
        Some(seen.join(", "))
    }
}

/// What a client tells the person who made a create (`FieldsLeftOut.getNote`): what its
/// `X-OneUptime-Fields-Left-Out` header names, each field once, or `None` when it names none.
pub fn fields_left_out_note(header_value: &str) -> Option<String> {
    let names = format_fields_left_out(header_value.split(','))?;
    Some(match names.rsplit_once(", ") {
        None => format!(
            "OneUptime left out {names}: only OneUptime writes it, so the new record has OneUptime's value."
        ),
        Some((rest, last)) => format!(
            "OneUptime left out {rest} and {last}: only OneUptime writes them, so the new record has OneUptime's values."
        ),
    })
}

/// Sanitizes `X-OneUptime-Write-Warning`: replaces non-printable-ASCII bytes with
/// spaces, collapses whitespace, trims, and truncates to 1,000 bytes.
pub fn sanitize_write_warning(raw: &str) -> Option<String> {
    let mut out = String::with_capacity(raw.len().min(1000));
    let mut prev_space = true;
    for byte in raw.bytes() {
        if (0x21..=0x7E).contains(&byte) {
            out.push(char::from(byte));
            prev_space = false;
        } else if !prev_space {
            out.push(' ');
            prev_space = true;
        }
        if out.len() >= 1000 {
            break;
        }
    }
    let trimmed = out.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Validates an incoming `X-Request-Id` header matching
/// `/^[0-9A-Fa-f]{8}[0-9A-Za-z._:-]{0,120}$/` (max 128 chars, zero regexes).
pub fn is_valid_request_id(candidate: &str) -> bool {
    let bytes = candidate.as_bytes();
    if bytes.len() < 8 || bytes.len() > 128 {
        return false;
    }
    if !bytes[..8].iter().all(u8::is_ascii_hexdigit) {
        return false;
    }
    bytes[8..]
        .iter()
        .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}
