//! OpenStack URL validation, multipart report splitting, placement, CloudKitty, RBD, and JSON helpers.

use super::*;

// =========================================================================
// Auth URL & Catalog URL validation (`OpenStackAuthUrl.ts`)
// =========================================================================

/// Normalized Keystone base URL (`OpenStackAddress`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenStackAddress {
    /// Canonical HTTPS URL without trailing slash or `/v3`.
    pub url: String,
    /// Lowercase hostname (unbracketed IPv6).
    pub host: String,
    pub port: u16,
    /// Leading path prefix before `/v3` (e.g. `"/identity"` or `""`).
    pub path_prefix: String,
}

/// Refusal reason returned by `get_catalog_url_refusal`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogUrlRefusal {
    pub code: &'static str,
    pub message: String,
}

/// Checks whether a host literal is loopback, link-local, metadata, or reserved
/// (`VMwareVCenterAddress.isForbiddenHost`).
pub fn is_forbidden_host_literal(host: &str) -> bool {
    let lower = host
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase();
    if lower.is_empty()
        || lower == "localhost"
        || lower.ends_with(".localhost")
        || lower == "localhost.localdomain"
        || lower == "metadata.google.internal"
    {
        return true;
    }
    if let Ok(ip) = lower.parse::<IpAddr>() {
        return is_forbidden_vcenter_ip(ip);
    }
    false
}

/// Normalizes and validates a Keystone Auth URL (`OpenStackAuthUrl.normalize`).
pub fn normalize_openstack_auth_url(raw: &str) -> Result<OpenStackAddress, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(
            "Enter Keystone's HTTPS address, such as https://keystone.example.com:5000."
                .to_string(),
        );
    }
    if trimmed.len() > 2048 {
        return Err("That address is too long.".to_string());
    }
    if trimmed.chars().any(char::is_whitespace) {
        return Err("That address contains whitespace.".to_string());
    }

    let with_scheme = if trimmed.contains("://") {
        trimmed.to_string()
    } else {
        format!("https://{trimmed}")
    };

    let parsed = Url::parse(&with_scheme).map_err(|_| {
        "That is not a valid address. Enter Keystone's HTTPS URL, such as https://keystone.example.com:5000."
            .to_string()
    })?;

    if parsed.scheme() == "http" {
        return Err(
            "Keystone must use HTTPS so credentials are not sent in the clear. Use https://, or the OpenStack agent if this cloud has no TLS."
                .to_string(),
        );
    }
    if parsed.scheme() != "https" {
        return Err("Keystone's address must start with https://.".to_string());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(
            "Leave credentials out of Keystone's address; enter them in the fields below."
                .to_string(),
        );
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err("Keystone's address cannot include a query or fragment.".to_string());
    }

    let host_raw = parsed
        .host_str()
        .ok_or_else(|| "Keystone's address has no host name.".to_string())?;
    let host = host_raw
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase();
    if host.is_empty() {
        return Err("Keystone's address has no host name.".to_string());
    }
    if is_forbidden_host_literal(&host) {
        return Err(format!(
            "The probe does not connect to {host}: loopback, link-local, cloud metadata and other reserved addresses are not allowed."
        ));
    }

    let port = parsed.port().unwrap_or(443);
    if port == 0 {
        return Err("Keystone's port must be between 1 and 65535.".to_string());
    }

    // Strip trailing slashes and a trailing `/v3` (or `/v3/...`) segment.
    let mut path = parsed.path().trim_end_matches('/').to_string();
    if let Some(idx) = path.find("/v3") {
        let after = &path[idx + 3..];
        if after.is_empty() || after.starts_with('/') {
            path.truncate(idx);
        }
    }
    let path_prefix = path.trim_end_matches('/').to_string();

    let formatted_host = if host.contains(':') {
        format!("[{host}]")
    } else {
        host.clone()
    };
    let port_part = if port == 443 {
        String::new()
    } else {
        format!(":{port}")
    };
    let url = format!("https://{formatted_host}{port_part}{path_prefix}");

    Ok(OpenStackAddress {
        url,
        host,
        port,
        path_prefix,
    })
}

/// Validates a service URL returned in Keystone's catalog (`OpenStackAuthUrl.getCatalogUrlRefusal`).
pub fn get_catalog_url_refusal(raw: &str) -> Option<CatalogUrlRefusal> {
    let trimmed = raw.trim();
    let parsed = match Url::parse(trimmed) {
        Ok(u) => u,
        Err(_) => {
            return Some(CatalogUrlRefusal {
                code: "invalid",
                message: format!("The catalog's URL \"{trimmed}\" is not a valid address."),
            });
        }
    };

    if parsed.scheme() == "http" {
        return Some(CatalogUrlRefusal {
            code: "insecure",
            message: format!(
                "The catalog gives plain HTTP ({trimmed}), and the probe will not send a token in the clear. Turn on TLS for this endpoint, pick an interface that uses HTTPS, or use the OpenStack agent."
            ),
        });
    }
    if parsed.scheme() != "https" {
        return Some(CatalogUrlRefusal {
            code: "invalid",
            message: format!("The catalog's URL \"{trimmed}\" does not use HTTPS."),
        });
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Some(CatalogUrlRefusal {
            code: "invalid",
            message: "The catalog's URL contains credentials, which the probe will not send."
                .to_string(),
        });
    }
    let host = parsed
        .host_str()
        .unwrap_or_default()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase();
    if host.is_empty() {
        return Some(CatalogUrlRefusal {
            code: "invalid",
            message: format!("The catalog's URL \"{trimmed}\" has no host name."),
        });
    }
    if is_forbidden_host_literal(&host) {
        return Some(CatalogUrlRefusal {
            code: "forbidden",
            message: format!(
                "The probe does not connect to {host}: it is a loopback, link-local, cloud metadata or other reserved address."
            ),
        });
    }
    None
}

// =========================================================================
// Multipart report splitting (`OpenStackReportParts.ts`)
// =========================================================================

/// Measures the exact UTF-8 byte length of serialized JSON `resourceMetrics`.
pub fn get_openstack_metrics_size_in_bytes(resource_metrics: &[Value]) -> usize {
    serde_json::to_vec(resource_metrics)
        .map(|v| v.len())
        .unwrap_or(0)
}

/// Splits an `OpenStackCollectionReport` into one or more parts each within
/// `max_bytes_per_part` (48 MiB default), putting `summary` and `resourceLogs`
/// on part 0 only (`splitOpenStackCollectionReport` in `OpenStackReportParts.ts`).
pub fn split_openstack_collection_report(
    report: OpenStackCollectionReport,
    max_bytes_per_part: usize,
) -> Vec<OpenStackCollectionReport> {
    let Some(resource_metrics) = report.resource_metrics.as_ref() else {
        return vec![report];
    };
    if resource_metrics.is_empty()
        || get_openstack_metrics_size_in_bytes(resource_metrics) <= max_bytes_per_part
    {
        return vec![report];
    }

    let mut chunks: Vec<Vec<Value>> = Vec::new();
    let mut current: Vec<Value> = Vec::new();
    let mut current_bytes: usize = 2; // "[]"

    for resource in resource_metrics {
        let single_bytes = serde_json::to_vec(resource).map(|v| v.len()).unwrap_or(0);
        if single_bytes + 2 <= max_bytes_per_part {
            if !current.is_empty() && current_bytes + 1 + single_bytes > max_bytes_per_part {
                chunks.push(std::mem::take(&mut current));
                current_bytes = 2;
            }
            if !current.is_empty() {
                current_bytes += 1;
            }
            current.push(resource.clone());
            current_bytes += single_bytes;
            continue;
        }

        // Single resource exceeds `max_bytes_per_part`: split its datapoints across multiple
        // copies of the same resource/scope envelope.
        if !current.is_empty() {
            chunks.push(std::mem::take(&mut current));
            current_bytes = 2;
        }
        let split_resources = split_single_resource(resource, max_bytes_per_part);
        for part in split_resources {
            chunks.push(vec![part]);
        }
    }

    if !current.is_empty() {
        chunks.push(current);
    }

    if chunks.is_empty() {
        return vec![report];
    }

    let mut parts = Vec::with_capacity(chunks.len());
    for (idx, chunk) in chunks.into_iter().enumerate() {
        if idx == 0 {
            parts.push(OpenStackCollectionReport {
                open_stack_cloud_id: report.open_stack_cloud_id.clone(),
                settings_version: report.settings_version,
                collected_at: report.collected_at.clone(),
                status: report.status.clone(),
                error_code: report.error_code,
                error_message: report.error_message.clone(),
                presented_certificate: report.presented_certificate.clone(),
                summary: report.summary.clone(),
                resource_metrics: Some(chunk),
                resource_logs: report.resource_logs.clone(),
                duration_in_ms: report.duration_in_ms,
            });
        } else {
            parts.push(OpenStackCollectionReport {
                open_stack_cloud_id: report.open_stack_cloud_id.clone(),
                settings_version: report.settings_version,
                collected_at: report.collected_at.clone(),
                status: report.status.clone(),
                error_code: report.error_code,
                error_message: report.error_message.clone(),
                presented_certificate: None,
                summary: None,
                resource_metrics: Some(chunk),
                resource_logs: None,
                duration_in_ms: report.duration_in_ms,
            });
        }
    }
    parts
}

pub(super) fn split_single_resource(resource: &Value, max_bytes: usize) -> Vec<Value> {
    let Some(obj) = resource.as_object() else {
        return vec![resource.clone()];
    };
    let Some(scope_metrics) = obj.get("scopeMetrics").and_then(Value::as_array) else {
        return vec![resource.clone()];
    };
    let Some(first_scope) = scope_metrics.first().and_then(Value::as_object) else {
        return vec![resource.clone()];
    };
    let Some(metrics) = first_scope.get("metrics").and_then(Value::as_array) else {
        return vec![resource.clone()];
    };

    let resource_header = obj
        .get("resource")
        .cloned()
        .unwrap_or_else(|| serde_json::json!({ "attributes": [] }));
    let scope_header = first_scope
        .get("scope")
        .cloned()
        .unwrap_or_else(|| serde_json::json!({}));

    let wrap = |slice: Vec<Value>| -> Value {
        serde_json::json!({
            "resource": resource_header,
            "scopeMetrics": [{
                "scope": scope_header,
                "metrics": slice,
            }]
        })
    };

    let envelope_overhead = serde_json::to_vec(&wrap(Vec::new()))
        .map(|v| v.len())
        .unwrap_or(256)
        + 64;
    let budget = max_bytes.saturating_sub(envelope_overhead).max(1024);

    let mut out: Vec<Value> = Vec::new();
    let mut cur_metrics: Vec<Value> = Vec::new();
    let mut cur_bytes: usize = 0;

    for metric in metrics {
        let m_bytes = serde_json::to_vec(metric).map(|v| v.len()).unwrap_or(0);
        if m_bytes <= budget {
            if !cur_metrics.is_empty() && cur_bytes + 1 + m_bytes > budget {
                out.push(wrap(std::mem::take(&mut cur_metrics)));
                cur_bytes = 0;
            }
            cur_metrics.push(metric.clone());
            cur_bytes += m_bytes + 1;
            continue;
        }

        // Split a single metric's `gauge.dataPoints` across chunks.
        if !cur_metrics.is_empty() {
            out.push(wrap(std::mem::take(&mut cur_metrics)));
            cur_bytes = 0;
        }
        let Some(m_obj) = metric.as_object() else {
            out.push(wrap(vec![metric.clone()]));
            continue;
        };
        let Some(dps) = m_obj
            .get("gauge")
            .and_then(Value::as_object)
            .and_then(|g| g.get("dataPoints"))
            .and_then(Value::as_array)
        else {
            out.push(wrap(vec![metric.clone()]));
            continue;
        };

        let mut dp_chunk: Vec<Value> = Vec::new();
        let mut dp_bytes: usize = 0;
        let dp_budget = budget.saturating_sub(256).max(1024);

        for dp in dps {
            let b = serde_json::to_vec(dp).map(|v| v.len()).unwrap_or(0);
            if !dp_chunk.is_empty() && dp_bytes + 1 + b > dp_budget {
                let mut clone_m = m_obj.clone();
                clone_m.insert(
                    "gauge".to_string(),
                    serde_json::json!({ "dataPoints": std::mem::take(&mut dp_chunk) }),
                );
                out.push(wrap(vec![Value::Object(clone_m)]));
                dp_bytes = 0;
            }
            dp_chunk.push(dp.clone());
            dp_bytes += b + 1;
        }
        if !dp_chunk.is_empty() {
            let mut clone_m = m_obj.clone();
            clone_m.insert(
                "gauge".to_string(),
                serde_json::json!({ "dataPoints": dp_chunk }),
            );
            out.push(wrap(vec![Value::Object(clone_m)]));
        }
    }

    if !cur_metrics.is_empty() {
        out.push(wrap(cur_metrics));
    }

    if out.is_empty() {
        vec![resource.clone()]
    } else {
        out
    }
}

// =========================================================================
// Lifecycle check naming (`OpenStackCheckName.ts`) & OSProfiler signing
// =========================================================================

/// Twelve lowercase hex characters of SHA-256 of the check ID (`getOpenStackCheckKey`).
pub fn get_openstack_check_key(check_id: &str) -> String {
    let digest = Sha256::digest(check_id.to_ascii_lowercase().as_bytes());
    hex::encode(digest)[..OPENSTACK_CHECK_KEY_LENGTH].to_string()
}

pub fn is_openstack_check_key(value: &str) -> bool {
    value.len() == OPENSTACK_CHECK_KEY_LENGTH
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// UTC stamp `YYYYMMDDHHMMSS` (`getOpenStackCheckStamp`).
pub fn get_openstack_check_stamp(at_ms: i64) -> String {
    let dt = DateTime::<Utc>::from_timestamp_millis(at_ms).unwrap_or_else(Utc::now);
    dt.format("%Y%m%d%H%M%S").to_string()
}

/// Builds a run ID `<stamp>-<random>` (`buildOpenStackCheckRunId`).
pub fn build_openstack_check_run_id(started_at_ms: i64, random_hex: &str) -> String {
    format!("{}-{random_hex}", get_openstack_check_stamp(started_at_ms))
}

/// Parsed lifecycle check resource name (`ParsedOpenStackCheckName`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedOpenStackCheckName {
    pub check_key: String,
    pub run_id: String,
    pub started_at_ms: i64,
    pub part: String,
}

/// Strictly parses `oneuptime-check-<12hex>-<YYYYMMDDHHMMSS>-<6hex>-<part>` (`parseOpenStackCheckName`).
pub fn parse_openstack_check_name(name: &str) -> Option<ParsedOpenStackCheckName> {
    const MAX_NAME_LEN: usize = OPENSTACK_CHECK_NAME_PREFIX.len() + 12 + 1 + 14 + 1 + 6 + 1 + 6;
    if name.len() > MAX_NAME_LEN || !name.starts_with(OPENSTACK_CHECK_NAME_PREFIX) {
        return None;
    }
    let rest = &name[OPENSTACK_CHECK_NAME_PREFIX.len()..];
    let mut pieces = rest.split('-');
    let check_key = pieces.next()?;
    let stamp = pieces.next()?;
    let random = pieces.next()?;
    let part = pieces.next()?;
    if pieces.next().is_some() {
        return None;
    }
    if !is_openstack_check_key(check_key) {
        return None;
    }
    if random.len() != 6
        || !random
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return None;
    }
    if !matches!(part, "server" | "volume" | "sg" | "fip") {
        return None;
    }
    if stamp.len() != 14 || !stamp.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let year: i32 = stamp[0..4].parse().ok()?;
    let month: u32 = stamp[4..6].parse().ok()?;
    let day: u32 = stamp[6..8].parse().ok()?;
    let hour: u32 = stamp[8..10].parse().ok()?;
    let minute: u32 = stamp[10..12].parse().ok()?;
    let second: u32 = stamp[12..14].parse().ok()?;
    let dt = Utc
        .with_ymd_and_hms(year, month, day, hour, minute, second)
        .single()?;

    Some(ParsedOpenStackCheckName {
        check_key: check_key.to_string(),
        run_id: format!("{stamp}-{random}"),
        started_at_ms: dt.timestamp_millis(),
        part: part.to_string(),
    })
}

/// Builds and round-trip validates a lifecycle check resource name (`buildOpenStackCheckName`).
pub fn build_openstack_check_name(
    check_key: &str,
    run_id: &str,
    part: &str,
) -> Result<String, String> {
    let name = format!("{OPENSTACK_CHECK_NAME_PREFIX}{check_key}-{run_id}-{part}");
    if parse_openstack_check_name(&name).is_none() {
        return Err(format!(
            "\"{name}\" is not a name the lifecycle check can read back."
        ));
    }
    Ok(name)
}

/// Lifecycle run time budget in ms (`getOpenStackLifecycleRunBudgetInMs`).
pub fn get_openstack_lifecycle_run_budget_in_ms(interval_in_minutes: u64) -> u64 {
    let minutes = interval_in_minutes.max(MIN_OPENSTACK_LIFECYCLE_CHECK_INTERVAL_IN_MINUTES);
    let max_run_ms: u64 = 40 * 60_000;
    ((minutes * 60_000 * 9) / 10).min(max_run_ms)
}

/// Janitor minimum age before deleting a check-owned resource (`getOpenStackJanitorAgeInMs`).
pub fn get_openstack_janitor_age_in_ms(interval_in_minutes: u64) -> u64 {
    interval_in_minutes.max(MIN_OPENSTACK_LIFECYCLE_CHECK_INTERVAL_IN_MINUTES) * 2 * 60_000
}

/// Signs an HTTP request for OSProfiler (`getOpenStackTraceHeaders` in `OpenStackTraceSigning.ts`).
pub fn get_openstack_trace_headers(hmac_key: &str, trace_id: &str) -> BTreeMap<String, String> {
    let payload = format!(r#"{{"base_id":"{trace_id}","parent_id":"{trace_id}"}}"#);
    let info = URL_SAFE.encode(payload.as_bytes());
    let mut mac = match HmacSha1::new_from_slice(hmac_key.as_bytes()) {
        Ok(m) => m,
        Err(_) => return BTreeMap::new(),
    };
    mac.update(info.as_bytes());
    let sig = hex::encode(mac.finalize().into_bytes());
    let mut headers = BTreeMap::new();
    headers.insert(OSPROFILER_TRACE_INFO_HEADER.to_string(), info);
    headers.insert(OSPROFILER_TRACE_HMAC_HEADER.to_string(), sig);
    headers
}

/// Converts a dashed UUID to an OTLP 32-char lowercase hex trace ID (`readOpenStackTraceId`).
pub fn read_openstack_trace_id(uuid: &str) -> Option<String> {
    let stripped: String = uuid.chars().filter(|c| *c != '-').collect();
    if stripped.len() == 32 && stripped.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(stripped.to_ascii_lowercase())
    } else {
        None
    }
}

// =========================================================================
// Capacity, Flavor Request, CloudKitty & RBD helpers
// =========================================================================

pub const OPENSTACK_COMPUTE_STATUS_DISABLED_TRAIT: &str = "COMPUTE_STATUS_DISABLED";

/// What Nova asks Placement for one instance of a flavor (`OpenStackFlavorRequest`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OpenStackFlavorRequest {
    pub resources: BTreeMap<String, u64>,
    pub required_traits: Vec<String>,
    pub forbidden_traits: Vec<String>,
}

pub(super) fn is_group_prefix(prefix: &str, word: &str) -> bool {
    prefix.starts_with(word)
        && prefix[word.len()..]
            .bytes()
            .all(|b| b == b'_' || b == b'-' || b.is_ascii_alphanumeric())
}

pub(super) fn json_to_u64(v: Option<&Value>) -> Option<u64> {
    match v? {
        Value::Number(n) => n.as_u64().or_else(|| {
            n.as_f64()
                .filter(|f| f.is_finite() && *f >= 0.0)
                .map(|f| f as u64)
        }),
        Value::String(s) => s.trim().parse::<u64>().ok(),
        _ => None,
    }
}

/// Computes `OpenStackFlavorRequest` matching `getOpenStackFlavorRequest` in `OpenStackCapacity.ts`.
pub fn get_openstack_flavor_request(
    vcpus: Option<f64>,
    ram_mib: Option<f64>,
    disk_gib: Option<f64>,
    ephemeral_gib: Option<f64>,
    swap_mib: Option<f64>,
    extra_specs: &Map<String, Value>,
) -> OpenStackFlavorRequest {
    let vcpus_val = vcpus.unwrap_or(0.0).max(0.0) as u64;
    let is_pinned = extra_specs.get("hw:cpu_policy").and_then(Value::as_str) == Some("dedicated");
    let mut resources: BTreeMap<String, u64> = BTreeMap::new();
    let cpu_key = if is_pinned { "PCPU" } else { "VCPU" };
    let mut cpu_count = vcpus_val;
    if is_pinned
        && extra_specs
            .get("hw:emulator_threads_policy")
            .and_then(Value::as_str)
            == Some("isolate")
    {
        cpu_count = cpu_count.saturating_add(1);
    }
    resources.insert(cpu_key.to_string(), cpu_count);
    resources.insert(
        "MEMORY_MB".to_string(),
        ram_mib.unwrap_or(0.0).max(0.0) as u64,
    );
    let swap_gib = (swap_mib.unwrap_or(0.0).max(0.0) / 1024.0).ceil() as u64;
    let total_disk = disk_gib.unwrap_or(0.0).max(0.0) as u64
        + ephemeral_gib.unwrap_or(0.0).max(0.0) as u64
        + swap_gib;
    resources.insert("DISK_GB".to_string(), total_disk);

    let mut required_traits: BTreeSet<String> = BTreeSet::new();
    let mut forbidden_traits: BTreeSet<String> = BTreeSet::new();
    match extra_specs
        .get("hw:cpu_thread_policy")
        .and_then(Value::as_str)
    {
        Some("isolate") => {
            forbidden_traits.insert("HW_CPU_HYPERTHREADING".to_string());
        }
        Some("require") => {
            required_traits.insert("HW_CPU_HYPERTHREADING".to_string());
        }
        _ => {}
    }

    // Apply unnumbered `resources:<class>` replacements first, then add numbered request groups
    // (`resources1:<class>`, `resources_gpu:<class>`, ...) so `serde_json::Map`'s alphabetical
    // BTreeMap ordering (`'1' < ':'`) cannot cause `resources:<class>` to overwrite a numbered
    // group that was visited earlier.
    let mut numbered_resource_additions: BTreeMap<String, u64> = BTreeMap::new();

    for (key, value) in extra_specs {
        let Some((prefix, name)) = key.split_once(':') else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        if is_group_prefix(prefix, "resources") {
            if let Some(amount) = json_to_u64(Some(value)) {
                if prefix == "resources" {
                    resources.insert(name.to_string(), amount);
                } else {
                    let prev = numbered_resource_additions.get(name).copied().unwrap_or(0);
                    numbered_resource_additions
                        .insert(name.to_string(), prev.saturating_add(amount));
                }
            }
        } else if is_group_prefix(prefix, "trait") {
            match value.as_str() {
                Some("required") => {
                    required_traits.insert(name.to_string());
                }
                Some("forbidden") => {
                    forbidden_traits.insert(name.to_string());
                }
                _ => {}
            }
        }
    }

    for (name, amount) in numbered_resource_additions {
        let prev = resources.get(&name).copied().unwrap_or(0);
        resources.insert(name, prev.saturating_add(amount));
    }

    resources.retain(|_, v| *v > 0);

    OpenStackFlavorRequest {
        resources,
        required_traits: required_traits.into_iter().collect(),
        forbidden_traits: forbidden_traits.into_iter().collect(),
    }
}

/// Formats sorted `CLASS:AMOUNT,...` query string (`toOpenStackResourcesQuery`).
pub fn to_openstack_resources_query(resources: &BTreeMap<String, u64>) -> String {
    resources
        .iter()
        .filter(|(_, v)| **v > 0)
        .map(|(k, v)| format!("{k}:{v}"))
        .collect::<Vec<_>>()
        .join(",")
}

/// Builds `GET /allocation_candidates` query parameters (`getOpenStackCandidatesQuery`).
pub fn get_openstack_candidates_query(
    request: &OpenStackFlavorRequest,
) -> BTreeMap<String, String> {
    let mut required = request.required_traits.clone();
    for t in &request.forbidden_traits {
        required.push(format!("!{t}"));
    }
    required.push(format!("!{OPENSTACK_COMPUTE_STATUS_DISABLED_TRAIT}"));
    let mut query = BTreeMap::new();
    query.insert(
        "resources".to_string(),
        to_openstack_resources_query(&request.resources),
    );
    query.insert("required".to_string(), required.join(","));
    query
}

/// Short hostname (`getOpenStackShortHostName`).
pub fn get_openstack_short_host_name(host_name: &str) -> String {
    let name = host_name.trim();
    if name.parse::<IpAddr>().is_ok() || name.contains(':') {
        return name.to_string();
    }
    match name.find('.') {
        Some(dot) if dot > 0 => name[..dot].to_string(),
        _ => name.to_string(),
    }
}

/// Host state for capacity calculation (`getOpenStackCapacityHostState`).
pub fn get_openstack_capacity_host_state(
    status: Option<&str>,
    admin_state: Option<&str>,
) -> &'static str {
    if matches!(admin_state, Some("disabled" | "down")) {
        return "disabled";
    }
    if matches!(status, Some("down" | "stopped")) {
        return "lost";
    }
    "up"
}

#[derive(Debug, Clone)]
pub struct OpenStackCandidateFit {
    pub root_provider_uuid: String,
    pub fit: u64,
}

#[derive(Debug, Clone)]
pub struct OpenStackCandidateHost {
    pub name: String,
    pub zone: Option<String>,
    pub aggregates: Vec<String>,
    pub state: &'static str,
}

#[derive(Debug, Clone, Default)]
pub struct OpenStackPlacementAnswer {
    pub fits: u64,
    pub hosts_with_room: u64,
    pub is_capped: bool,
    pub by_zone: BTreeMap<String, u64>,
    pub by_aggregate: BTreeMap<String, u64>,
}

/// Parses `GET /allocation_candidates` (`readOpenStackAllocationCandidates`).
pub fn read_openstack_allocation_candidates(
    body: &Map<String, Value>,
) -> Vec<OpenStackCandidateFit> {
    let Some(requests) = body.get("allocation_requests").and_then(Value::as_array) else {
        return Vec::new();
    };
    let summaries = body.get("provider_summaries").and_then(Value::as_object);

    let mut best: BTreeMap<String, u64> = BTreeMap::new();
    for request in requests {
        let Some(allocations) = request.get("allocations").and_then(Value::as_object) else {
            continue;
        };
        let mut fit: Option<u64> = None;
        let mut root: Option<String> = None;
        let mut is_compute_root = false;

        for (provider_uuid, alloc_val) in allocations {
            let summary = summaries
                .and_then(|s| s.get(provider_uuid))
                .and_then(Value::as_object);
            let held = summary
                .and_then(|s| s.get("resources"))
                .and_then(Value::as_object);
            let asked = alloc_val.get("resources").and_then(Value::as_object);
            let provider_root = summary
                .and_then(|s| s.get("root_provider_uuid"))
                .and_then(Value::as_str)
                .unwrap_or(provider_uuid.as_str())
                .to_string();

            let Some(asked_map) = asked else {
                continue;
            };
            for (resource_class, amount_val) in asked_map {
                let Some(amount) = json_to_f64(Some(amount_val)).filter(|a| *a > 0.0) else {
                    continue;
                };
                let reading = held
                    .and_then(|h| h.get(resource_class))
                    .and_then(Value::as_object);
                let Some(capacity) = reading.and_then(|r| json_to_f64(r.get("capacity"))) else {
                    continue;
                };
                let used = reading
                    .and_then(|r| json_to_f64(r.get("used")))
                    .unwrap_or(0.0);
                let count = ((capacity - used).max(0.0) / amount).floor() as u64;
                fit = Some(match fit {
                    Some(prev) => prev.min(count),
                    None => count,
                });

                let is_compute = matches!(resource_class.as_str(), "VCPU" | "PCPU" | "MEMORY_MB");
                if root.is_none() || (is_compute && !is_compute_root) {
                    root = Some(provider_root.clone());
                    is_compute_root = is_compute;
                }
            }
        }

        if let (Some(root_uuid), Some(f)) = (root, fit) {
            let entry = best.entry(root_uuid).or_insert(0);
            if f > *entry {
                *entry = f;
            }
        }
    }

    best.into_iter()
        .map(|(root_provider_uuid, fit)| OpenStackCandidateFit {
            root_provider_uuid,
            fit,
        })
        .collect()
}

/// Aggregates candidate fits across zones and aggregates (`getOpenStackPlacementAnswer`).
pub fn get_openstack_placement_answer(
    candidates: &[OpenStackCandidateFit],
    provider_names: &HashMap<String, String>,
    hosts_by_short_name: &HashMap<String, OpenStackCandidateHost>,
    candidate_limit: usize,
    request_count: usize,
) -> OpenStackPlacementAnswer {
    let mut answer = OpenStackPlacementAnswer {
        fits: 0,
        hosts_with_room: 0,
        is_capped: request_count >= candidate_limit,
        by_zone: BTreeMap::new(),
        by_aggregate: BTreeMap::new(),
    };

    for candidate in candidates {
        let host = provider_names
            .get(&candidate.root_provider_uuid)
            .and_then(|name| hosts_by_short_name.get(&get_openstack_short_host_name(name)));

        if let Some(h) = host {
            if h.state != "up" {
                continue;
            }
        }

        answer.fits = answer.fits.saturating_add(candidate.fit);
        if candidate.fit > 0 {
            answer.hosts_with_room = answer.hosts_with_room.saturating_add(1);
        }

        let zone = host.and_then(|h| h.zone.clone()).unwrap_or_default();
        *answer.by_zone.entry(zone).or_insert(0) += candidate.fit;

        if let Some(h) = host {
            for agg in &h.aggregates {
                *answer.by_aggregate.entry(agg.clone()).or_insert(0) += candidate.fit;
            }
        }
    }
    answer
}

/// Checks whether a Cinder storage protocol is Ceph RBD (`isOpenStackRbdProtocol`).
pub fn is_openstack_rbd_protocol(protocol: Option<&str>) -> bool {
    matches!(
        protocol
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
            .as_str(),
        "ceph" | "rbd"
    )
}

/// Parsed RBD location `<cluster>:<conf>:<fsid>:<user>:<pool>` (`parseOpenStackRbdLocation`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenStackRbdLocation {
    pub cluster_name: Option<String>,
    pub fsid: String,
    pub pool_name: Option<String>,
}

pub fn parse_openstack_rbd_location(location_info: Option<&str>) -> Option<OpenStackRbdLocation> {
    let parts: Vec<&str> = location_info?.split(':').collect();
    if parts.len() != 5 {
        return None;
    }
    let cluster_name = parts[0].trim();
    let fsid = parts[2].trim().to_ascii_lowercase();
    let pool_name = parts[4].trim();
    if uuid::Uuid::parse_str(&fsid).is_err() {
        return None;
    }
    Some(OpenStackRbdLocation {
        cluster_name: (!cluster_name.is_empty()).then(|| cluster_name.to_string()),
        fsid,
        pool_name: (!pool_name.is_empty()).then(|| pool_name.to_string()),
    })
}

/// CloudKitty rating period (`OpenStackCloudKittyPeriod`).
#[derive(Debug, Clone)]
pub struct CloudKittyPeriod {
    pub month: String,
    pub begin: String,
    pub end: String,
}

#[derive(Debug, Clone)]
pub struct CloudKittyRow {
    pub project_id: String,
    pub rate: f64,
}

#[derive(Debug, Clone)]
pub struct CloudKittyPage {
    pub rows: Vec<CloudKittyRow>,
    pub total: Option<usize>,
}

/// This month and last month in UTC (`getOpenStackCloudKittyPeriods`).
pub fn get_cloudkitty_periods(now_ms: i64) -> [CloudKittyPeriod; 2] {
    let dt = DateTime::<Utc>::from_timestamp_millis(now_ms).unwrap_or_else(Utc::now);
    let make = |months_back: i32| -> CloudKittyPeriod {
        let total_months = dt.year() * 12 + (dt.month() as i32 - 1) - months_back;
        let y0 = total_months.div_euclid(12);
        let m0 = (total_months.rem_euclid(12) + 1) as u32;
        let next_months = total_months + 1;
        let y1 = next_months.div_euclid(12);
        let m1 = (next_months.rem_euclid(12) + 1) as u32;
        CloudKittyPeriod {
            month: format!("{y0:04}-{m0:02}"),
            begin: format!("{y0:04}-{m0:02}-01T00:00:00"),
            end: format!("{y1:04}-{m1:02}-01T00:00:00"),
        }
    };
    [make(0), make(1)]
}

pub(super) fn push_cloudkitty_row(
    rows: &mut Vec<CloudKittyRow>,
    project_id: Option<&Value>,
    rate: Option<&Value>,
) {
    let Some(id) = project_id
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && s.len() <= 100 && *s != "ALL")
    else {
        return;
    };
    let Some(amount) = json_to_f64(rate).filter(|v| *v > 0.0) else {
        return;
    };
    rows.push(CloudKittyRow {
        project_id: id.to_string(),
        rate: amount,
    });
}

/// Parses CloudKitty `/v2/summary` (`readOpenStackCloudKittySummary`).
pub fn read_cloudkitty_summary(body: &Map<String, Value>) -> CloudKittyPage {
    let mut rows = Vec::new();
    let total = json_to_f64(body.get("total")).map(|v| v.max(0.0) as usize);
    let Some(results) = body.get("results").and_then(Value::as_array) else {
        return CloudKittyPage {
            rows,
            total: Some(total.unwrap_or(0)),
        };
    };
    let columns = body.get("columns").and_then(Value::as_array);
    let rate_at = columns.and_then(|c| c.iter().position(|v| v.as_str() == Some("rate")));
    let project_at = columns.and_then(|c| c.iter().position(|v| v.as_str() == Some("project_id")));

    for entry in results {
        if let Some(arr) = entry.as_array() {
            if let (Some(p_idx), Some(r_idx)) = (project_at, rate_at) {
                push_cloudkitty_row(&mut rows, arr.get(p_idx), arr.get(r_idx));
            }
        } else if let Some(obj) = entry.as_object() {
            push_cloudkitty_row(&mut rows, obj.get("project_id"), obj.get("rate"));
        }
    }
    CloudKittyPage {
        total: Some(total.unwrap_or(rows.len())),
        rows,
    }
}

/// Parses CloudKitty `/v1/report/summary` (`readOpenStackCloudKittyReport`).
pub fn read_cloudkitty_report(body: &Map<String, Value>) -> CloudKittyPage {
    let mut rows = Vec::new();
    if let Some(summary) = body.get("summary").and_then(Value::as_array) {
        for entry in summary {
            if let Some(obj) = entry.as_object() {
                push_cloudkitty_row(&mut rows, obj.get("tenant_id"), obj.get("rate"));
            }
        }
    }
    CloudKittyPage { rows, total: None }
}

/// Sums CloudKitty rows per project (`addOpenStackCloudKittyRows`).
pub fn add_cloudkitty_rows(rows: &[CloudKittyRow]) -> BTreeMap<String, f64> {
    let mut totals = BTreeMap::new();
    for row in rows {
        *totals.entry(row.project_id.clone()).or_insert(0.0) += row.rate;
    }
    totals
}

// =========================================================================
// Shared JSON helpers
// =========================================================================

pub fn json_to_text(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => n.as_f64().filter(|f| f.is_finite()).map(|_| n.to_string()),
        _ => None,
    }
}

pub fn json_to_non_empty_text(value: Option<&Value>) -> Option<String> {
    let s = json_to_text(value)?;
    if s.trim().is_empty() {
        None
    } else {
        Some(s)
    }
}

pub fn json_to_f64(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(n) => n.as_f64().filter(|f| f.is_finite()),
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                trimmed.parse::<f64>().ok().filter(|f| f.is_finite())
            }
        }
        _ => None,
    }
}

pub fn json_to_strings(value: Option<&Value>) -> Vec<String> {
    let Some(arr) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    arr.iter().filter_map(|v| json_to_text(Some(v))).collect()
}

pub fn read_string_id(raw: &Value, keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Some(val) = raw.get(*key) {
            if let Some(s) = val
                .as_str()
                .or_else(|| val.get("value").and_then(Value::as_str))
            {
                let trimmed = s.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_string());
                }
            }
        }
    }
    None
}

pub(super) fn read_string_array(value: Option<&Value>) -> Vec<String> {
    let Some(arr) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|v| v.as_str().map(str::trim).filter(|s| !s.is_empty()))
        .map(ToString::to_string)
        .collect()
}

pub(super) fn read_fingerprints(value: Option<&Value>) -> Vec<String> {
    read_string_array(value)
        .into_iter()
        .filter_map(|fp| normalize_certificate_fingerprint(&fp))
        .collect()
}

pub(super) fn normalize_endpoint_interface(raw: Option<&str>) -> String {
    match raw.map(str::trim) {
        Some("public" | "internal" | "admin") => raw.unwrap_or_default().trim().to_string(),
        _ => DEFAULT_OPENSTACK_ENDPOINT_INTERFACE.to_string(),
    }
}

/// Parses an ISO/UTC timestamp (adding `Z` when no zone is present, as Nova/Cinder emit).
pub fn parse_openstack_utc_ms(raw: Option<&str>) -> Option<i64> {
    let text = raw?.trim();
    if text.is_empty() {
        return None;
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(text) {
        return Some(dt.timestamp_millis());
    }
    let has_zone = text.ends_with('Z')
        || text.get(10..).is_some_and(|rest| rest.contains('+'))
        || text.get(11..).is_some_and(|rest| rest.contains('-'));
    let normalized = if has_zone {
        text.to_string()
    } else {
        format!("{text}Z")
    };
    if let Ok(dt) = DateTime::parse_from_rfc3339(&normalized) {
        return Some(dt.timestamp_millis());
    }
    // Try space separator (`2026-11-04 12:33:57.000000`).
    let with_t = normalized.replace(' ', "T");
    DateTime::parse_from_rfc3339(&with_t)
        .ok()
        .map(|dt| dt.timestamp_millis())
}

#[cfg(test)]
mod helper_coverage_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn openstack_helpers_cover_urls_splitting_checks_capacity_rbd_cloudkitty_and_json() {
        // 1. Forbidden host literals + auth URL normalization + catalog URL refusals
        for h in [
            "",
            "localhost",
            "sub.localhost",
            "localhost.localdomain",
            "metadata.google.internal",
            "[::1]",
            "127.0.0.1",
            "169.254.169.254",
        ] {
            assert!(is_forbidden_host_literal(h), "expected forbidden: {h}");
        }
        assert!(!is_forbidden_host_literal("keystone.example.com"));
        assert!(!is_forbidden_host_literal("10.1.2.3"));

        assert!(normalize_openstack_auth_url("").is_err());
        assert!(normalize_openstack_auth_url(&"a".repeat(2049)).is_err());
        assert!(normalize_openstack_auth_url("https://a b.com").is_err());
        assert!(normalize_openstack_auth_url("https://[::1").is_err());
        assert!(normalize_openstack_auth_url("http://keystone.example.com:5000").is_err());
        assert!(normalize_openstack_auth_url("ftp://keystone.example.com").is_err());
        assert!(normalize_openstack_auth_url("https://u:p@keystone.example.com").is_err());
        assert!(normalize_openstack_auth_url("https://keystone.example.com?q=1").is_err());
        assert!(normalize_openstack_auth_url("https://keystone.example.com#frag").is_err());
        assert!(normalize_openstack_auth_url("https://localhost:5000").is_err());
        assert!(normalize_openstack_auth_url("https://keystone.example.com:0").is_err());
        let addr_bare =
            normalize_openstack_auth_url("keystone.example.com/identity/v3/auth/tokens");
        assert!(addr_bare.is_ok());
        if let Ok(a) = addr_bare {
            assert_eq!(a.url, "https://keystone.example.com/identity");
            assert_eq!(a.port, 443);
            assert_eq!(a.path_prefix, "/identity");
        }
        let addr_v6 = normalize_openstack_auth_url("https://[2001:db8::1]:5000/v30/");
        assert!(addr_v6.is_ok());
        if let Ok(a) = addr_v6 {
            assert_eq!(a.url, "https://[2001:db8::1]:5000/v30");
            assert_eq!(a.host, "2001:db8::1");
            assert_eq!(a.port, 5000);
        }

        assert_eq!(
            get_catalog_url_refusal("not a url").map(|r| r.code),
            Some("invalid")
        );
        assert_eq!(
            get_catalog_url_refusal("http://nova.example.com/v2.1").map(|r| r.code),
            Some("insecure")
        );
        assert_eq!(
            get_catalog_url_refusal("ftp://nova.example.com/v2.1").map(|r| r.code),
            Some("invalid")
        );
        assert_eq!(
            get_catalog_url_refusal("https://u:p@nova.example.com/v2.1").map(|r| r.code),
            Some("invalid")
        );
        assert_eq!(
            get_catalog_url_refusal("https://127.0.0.1:8774/v2.1").map(|r| r.code),
            Some("forbidden")
        );
        assert!(get_catalog_url_refusal("https://nova.example.com:8774/v2.1").is_none());

        // 2. Multipart report splitting & split_single_resource edge arms
        let base_report = |rm: Option<Vec<Value>>| OpenStackCollectionReport {
            open_stack_cloud_id: "c1".into(),
            settings_version: 2,
            collected_at: "2026-01-01T00:00:00Z".into(),
            status: "Succeeded".into(),
            error_code: None,
            error_message: None,
            presented_certificate: None,
            summary: None,
            resource_metrics: rm,
            resource_logs: Some(vec![json!({"log": 1})]),
            duration_in_ms: 10,
        };
        assert_eq!(
            split_openstack_collection_report(base_report(None), 100).len(),
            1
        );
        assert_eq!(
            split_openstack_collection_report(base_report(Some(vec![])), 100).len(),
            1
        );
        // Multi-resource split: 2 resources each > half budget
        let small_res = |n: usize| {
            json!({
                "resource": {"attributes": [{"key": "n", "value": {"stringValue": format!("{n}")}}]},
                "scopeMetrics": [{"scope": {"name": "s"}, "metrics": [{"name": "m", "gauge": {"dataPoints": [{"asInt": 1}]}}]}]
            })
        };
        let r_size = get_openstack_metrics_size_in_bytes(&[small_res(1)]);
        let multi = split_openstack_collection_report(
            base_report(Some(vec![small_res(1), small_res(2), small_res(3)])),
            r_size + 10,
        );
        assert!(multi.len() >= 2);
        assert!(multi[0].resource_logs.is_some());
        assert!(multi[1].resource_logs.is_none());

        // Single huge resource split across metrics & across gauge.dataPoints + degenerate shapes!
        assert_eq!(split_single_resource(&json!(42), 100).len(), 1);
        assert_eq!(split_single_resource(&json!({}), 100).len(), 1);
        assert_eq!(
            split_single_resource(&json!({"scopeMetrics": []}), 100).len(),
            1
        );
        assert_eq!(
            split_single_resource(&json!({"scopeMetrics": [{}]}), 100).len(),
            1
        );
        assert_eq!(
            split_single_resource(&json!({"scopeMetrics": [{"metrics": []}]}), 100).len(),
            1
        );
        let big_dps: Vec<Value> = (0..30)
            .map(|i| json!({"asInt": i, "attributes": [{"key": "pad", "value": {"stringValue": "x".repeat(80)}}]}))
            .collect();
        let big_res = json!({
            "resource": {"attributes": []},
            "scopeMetrics": [{
                "scope": {"name": "os"},
                "metrics": [
                    {"name": "m1", "gauge": {"dataPoints": [{"asInt": 1, "pad": "a".repeat(600)}]}},
                    {"name": "m2", "gauge": {"dataPoints": [{"asInt": 2, "pad": "b".repeat(600)}]}},
                    "not-an-object-metric",
                    {"name": "non_gauge", "sum": {"dataPoints": [{"asInt": 3, "pad": "c".repeat(1200)}]}},
                    {"name": "huge_gauge", "gauge": {"dataPoints": big_dps}}
                ]
            }]
        });
        let split_big =
            split_openstack_collection_report(base_report(Some(vec![small_res(0), big_res])), 1200);
        assert!(split_big.len() >= 4);

        // 3. Check naming, budgets, janitor age, OSProfiler signing
        let key = get_openstack_check_key("Check-ABC");
        assert!(is_openstack_check_key(&key));
        assert!(!is_openstack_check_key("short"));
        assert!(!is_openstack_check_key("zzzzzzzzzzzz"));
        let run_id = build_openstack_check_run_id(1_700_000_000_000, "a1b2c3");
        for part in ["server", "volume", "sg", "fip"] {
            let built = build_openstack_check_name(&key, &run_id, part);
            assert!(built.is_ok());
            if let Ok(name) = built {
                let parsed = parse_openstack_check_name(&name);
                assert!(parsed.is_some());
            }
        }
        assert!(build_openstack_check_name("bad", &run_id, "server").is_err());
        for bad in [
            "wrong-prefix",
            &format!("{OPENSTACK_CHECK_NAME_PREFIX}{key}-{run_id}-server-extra"),
            &format!("{OPENSTACK_CHECK_NAME_PREFIX}zzzzzzzzzzzz-{run_id}-server"),
            &format!("{OPENSTACK_CHECK_NAME_PREFIX}{key}-20260101000000-ZZZZZZ-server"),
            &format!("{OPENSTACK_CHECK_NAME_PREFIX}{key}-20260101000000-a1b2c3-disk"),
            &format!("{OPENSTACK_CHECK_NAME_PREFIX}{key}-20260101-a1b2c3-server"),
            &format!("{OPENSTACK_CHECK_NAME_PREFIX}{key}-20260230000000-a1b2c3-server"),
            &format!("{}{}", OPENSTACK_CHECK_NAME_PREFIX, "a".repeat(80)),
        ] {
            assert!(
                parse_openstack_check_name(bad).is_none(),
                "expected None for {bad}"
            );
        }
        assert_eq!(
            get_openstack_lifecycle_run_budget_in_ms(1),
            MIN_OPENSTACK_LIFECYCLE_CHECK_INTERVAL_IN_MINUTES * 60_000 * 9 / 10
        );
        assert_eq!(get_openstack_lifecycle_run_budget_in_ms(120), 40 * 60_000);
        assert_eq!(
            get_openstack_janitor_age_in_ms(1),
            MIN_OPENSTACK_LIFECYCLE_CHECK_INTERVAL_IN_MINUTES * 2 * 60_000
        );
        let trace_hdrs =
            get_openstack_trace_headers("secret", "11111111-2222-3333-4444-555555555555");
        assert!(trace_hdrs.contains_key(OSPROFILER_TRACE_INFO_HEADER));
        assert!(trace_hdrs.contains_key(OSPROFILER_TRACE_HMAC_HEADER));
        assert_eq!(
            read_openstack_trace_id("11111111-2222-3333-4444-555555555555").as_deref(),
            Some("11111111222233334444555555555555")
        );
        assert!(read_openstack_trace_id("not-a-uuid").is_none());

        // 4. Flavor request, Placement candidates, capacity host state, short host name
        assert_eq!(json_to_u64(Some(&json!(3.9))), Some(3));
        assert_eq!(json_to_u64(Some(&json!(" 42 "))), Some(42));
        assert_eq!(json_to_u64(Some(&json!(true))), None);
        let mut specs = Map::new();
        specs.insert("hw:cpu_policy".into(), json!("dedicated"));
        specs.insert("hw:emulator_threads_policy".into(), json!("isolate"));
        specs.insert("hw:cpu_thread_policy".into(), json!("isolate"));
        specs.insert("resources:CUSTOM_GPU".into(), json!(1));
        specs.insert("resources1:CUSTOM_GPU".into(), json!("2"));
        specs.insert("trait:CUSTOM_SSD".into(), json!("required"));
        specs.insert("trait2:CUSTOM_OLD".into(), json!("forbidden"));
        specs.insert("trait:CUSTOM_OTHER".into(), json!("optional"));
        specs.insert("no_colon".into(), json!("x"));
        specs.insert("resources:".into(), json!(5));
        let req = get_openstack_flavor_request(
            Some(4.0),
            Some(8192.0),
            Some(20.0),
            Some(10.0),
            Some(512.0),
            &specs,
        );
        assert_eq!(req.resources.get("PCPU"), Some(&5));
        assert_eq!(req.resources.get("DISK_GB"), Some(&31));
        assert_eq!(req.resources.get("CUSTOM_GPU"), Some(&3));
        assert!(req
            .forbidden_traits
            .contains(&"HW_CPU_HYPERTHREADING".to_string()));
        assert!(req.required_traits.contains(&"CUSTOM_SSD".to_string()));
        let q = get_openstack_candidates_query(&req);
        assert!(q.get("resources").is_some_and(|s| s.contains("PCPU:5")));
        assert!(q
            .get("required")
            .is_some_and(|s| s.contains("!COMPUTE_STATUS_DISABLED")));

        let mut specs_req = Map::new();
        specs_req.insert("hw:cpu_thread_policy".into(), json!("require"));
        let req2 = get_openstack_flavor_request(Some(0.0), None, None, None, None, &specs_req);
        assert!(req2.resources.is_empty());
        assert!(req2
            .required_traits
            .contains(&"HW_CPU_HYPERTHREADING".to_string()));

        assert_eq!(
            get_openstack_short_host_name("compute-01.example.com"),
            "compute-01"
        );
        assert_eq!(get_openstack_short_host_name("10.0.0.1"), "10.0.0.1");
        assert_eq!(get_openstack_short_host_name("2001:db8::1"), "2001:db8::1");
        assert_eq!(get_openstack_short_host_name(".leading"), ".leading");
        assert_eq!(
            get_openstack_capacity_host_state(Some("up"), Some("disabled")),
            "disabled"
        );
        assert_eq!(
            get_openstack_capacity_host_state(Some("down"), Some("enabled")),
            "lost"
        );
        assert_eq!(
            get_openstack_capacity_host_state(Some("up"), Some("enabled")),
            "up"
        );

        assert!(read_openstack_allocation_candidates(&Map::new()).is_empty());
        let cand_body = json!({
            "allocation_requests": [
                {"no_allocs": true},
                {"allocations": {
                    "rp-disk": {"resources": {"DISK_GB": 10}},
                    "rp-cpu": {"resources": {"VCPU": 2, "ZERO": 0, "NOCAP": 1}},
                    "rp-empty": {}
                }},
                {"allocations": {
                    "rp-cpu": {"resources": {"VCPU": 2}}
                }}
            ],
            "provider_summaries": {
                "rp-disk": {"root_provider_uuid": "root-1", "resources": {"DISK_GB": {"capacity": 100, "used": 20}}},
                "rp-cpu": {"root_provider_uuid": "root-1", "resources": {"VCPU": {"capacity": 16, "used": 4}}}
            }
        });
        let fits =
            read_openstack_allocation_candidates(cand_body.as_object().unwrap_or(&Map::new()));
        assert_eq!(fits.len(), 1);
        assert_eq!(fits[0].fit, 6);
        let pnames = HashMap::from([
            ("root-1".to_string(), "c1.example.com".to_string()),
            ("root-dis".to_string(), "c2.example.com".to_string()),
        ]);
        let hosts = HashMap::from([
            (
                "c1".to_string(),
                OpenStackCandidateHost {
                    name: "c1".into(),
                    zone: Some("az1".into()),
                    aggregates: vec!["agg1".into()],
                    state: "up",
                },
            ),
            (
                "c2".to_string(),
                OpenStackCandidateHost {
                    name: "c2".into(),
                    zone: Some("az2".into()),
                    aggregates: vec![],
                    state: "disabled",
                },
            ),
        ]);
        let ans = get_openstack_placement_answer(
            &[
                fits[0].clone(),
                OpenStackCandidateFit {
                    root_provider_uuid: "root-dis".into(),
                    fit: 10,
                },
            ],
            &pnames,
            &hosts,
            2,
            2,
        );
        assert!(ans.is_capped);
        assert_eq!(ans.fits, 6);
        assert_eq!(ans.hosts_with_room, 1);
        assert_eq!(ans.by_zone.get("az1"), Some(&6));
        assert_eq!(ans.by_aggregate.get("agg1"), Some(&6));

        // 5. RBD + CloudKitty + JSON/UTC helpers
        assert!(is_openstack_rbd_protocol(Some("Ceph")));
        assert!(is_openstack_rbd_protocol(Some("rbd")));
        assert!(!is_openstack_rbd_protocol(Some("iscsi")));
        assert!(parse_openstack_rbd_location(Some("too:few")).is_none());
        assert!(parse_openstack_rbd_location(Some("c:conf:not-a-uuid:u:pool")).is_none());
        let rbd = parse_openstack_rbd_location(Some(
            "ceph:/etc/ceph.conf:11111111-2222-3333-4444-555555555555:cinder:volumes",
        ));
        assert_eq!(
            rbd,
            Some(OpenStackRbdLocation {
                cluster_name: Some("ceph".into()),
                fsid: "11111111-2222-3333-4444-555555555555".into(),
                pool_name: Some("volumes".into()),
            })
        );
        // January 15 2026 -> previous month wraps to 2025-12!
        let jan_ms = Utc
            .with_ymd_and_hms(2026, 1, 15, 0, 0, 0)
            .single()
            .map(|d| d.timestamp_millis())
            .unwrap_or(0);
        let periods = get_cloudkitty_periods(jan_ms);
        assert_eq!(periods[0].month, "2026-01");
        assert_eq!(periods[1].month, "2025-12");

        assert_eq!(read_cloudkitty_summary(&Map::new()).rows.len(), 0);
        let ck_sum = json!({
            "total": 4,
            "columns": ["project_id", "rate"],
            "results": [
                ["p1", 12.5],
                ["ALL", 99.0],
                ["p2", 0.0],
                {"project_id": "p1", "rate": "2.5"}
            ]
        });
        let page = read_cloudkitty_summary(ck_sum.as_object().unwrap_or(&Map::new()));
        assert_eq!(page.rows.len(), 2);
        let ck_rep = read_cloudkitty_report(
            json!({"summary": [{"tenant_id": "p2", "rate": 5.0}]})
                .as_object()
                .unwrap_or(&Map::new()),
        );
        let mut all_rows = page.rows;
        all_rows.extend(ck_rep.rows);
        let totals = add_cloudkitty_rows(&all_rows);
        assert_eq!(totals.get("p1"), Some(&15.0));
        assert_eq!(totals.get("p2"), Some(&5.0));

        assert_eq!(json_to_text(Some(&json!(42))).as_deref(), Some("42"));
        assert!(json_to_text(Some(&json!(true))).is_none());
        assert!(json_to_non_empty_text(Some(&json!("   "))).is_none());
        assert_eq!(json_to_f64(Some(&json!(" 3.5 "))), Some(3.5));
        assert!(json_to_f64(Some(&json!(""))).is_none());
        assert!(json_to_f64(Some(&json!(false))).is_none());
        assert_eq!(
            json_to_strings(Some(&json!(["a", 1, true]))),
            vec!["a", "1"]
        );
        assert!(json_to_strings(None).is_empty());
        assert_eq!(
            read_string_id(&json!({"a": " ", "b": {"value": " id-2 "}}), &["a", "b"]).as_deref(),
            Some("id-2")
        );
        assert!(read_string_id(&json!({}), &["a"]).is_none());
        assert_eq!(read_string_array(Some(&json!([" x ", "", 5]))), vec!["x"]);
        assert!(read_string_array(None).is_empty());
        let fps = read_fingerprints(Some(&json!(["aa".repeat(32), "bad"])));
        assert_eq!(fps.len(), 1);
        assert_eq!(normalize_endpoint_interface(Some("internal")), "internal");
        assert_eq!(
            normalize_endpoint_interface(Some("weird")),
            DEFAULT_OPENSTACK_ENDPOINT_INTERFACE
        );
        assert!(parse_openstack_utc_ms(None).is_none());
        assert!(parse_openstack_utc_ms(Some("  ")).is_none());
        assert!(parse_openstack_utc_ms(Some("2026-11-04T12:33:57Z")).is_some());
        assert!(parse_openstack_utc_ms(Some("2026-11-04T12:33:57")).is_some());
        assert!(parse_openstack_utc_ms(Some("2026-11-04 12:33:57.000000")).is_some());
        assert!(parse_openstack_utc_ms(Some("2026-11-04T12:33:57+02:00")).is_some());
        assert!(parse_openstack_utc_ms(Some("not-a-date")).is_none());
    }
}
