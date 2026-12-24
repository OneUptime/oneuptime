use super::*;

/// Validates and deduplicates a step's `doNotSyncFields` array (`MonitorTemplateSyncFieldUtil.parse`).
pub fn parse_do_not_sync_fields(
    value: Option<&Value>,
    monitor_type: Option<&str>,
) -> Result<Option<Vec<String>>, DomainError> {
    let Some(raw) = value else {
        return Ok(None);
    };
    let Some(items) = raw.as_array() else {
        return Err(DomainError::BadData(
            "Do not sync fields must be an array of supported field names.".to_string(),
        ));
    };

    let mut allowed: HashSet<&'static str> = HashSet::new();
    match monitor_type {
        Some(mt) => {
            allowed.extend(allowed_sync_fields_for_monitor_type(mt));
        }
        None => {
            for mt in ALL_MONITOR_TYPES_WITH_SYNC_FIELDS {
                allowed.extend(allowed_sync_fields_for_monitor_type(mt));
            }
        }
    }

    let mut out = Vec::with_capacity(items.len());
    let mut seen = HashSet::with_capacity(items.len());
    for item in items {
        let Some(path) = item.as_str() else {
            return Err(DomainError::BadData(
                "Do not sync fields must be an array of supported field names.".to_string(),
            ));
        };
        if !allowed.contains(path) {
            return Err(DomainError::BadData(format!(
                "Unsupported do not sync field: {}.",
                refused_value(path)
            )));
        }
        if seen.insert(path) {
            out.push(path.to_string());
        }
    }
    Ok(Some(out))
}

/// Expands a validated sync field key into the exact step property paths it protects
/// (`MonitorTemplateSyncFieldUtil.getPaths`).
pub fn get_sync_field_paths(field: &str) -> Result<Vec<String>, DomainError> {
    let probe = Value::Array(vec![Value::String(field.to_string())]);
    parse_do_not_sync_fields(Some(&probe), None)?;

    match field {
        "requestBody" => Ok(vec![
            "requestBody".to_string(),
            "requestBodyFormat".to_string(),
        ]),
        "tlsClientAuthentication" => Ok(vec![
            "tlsClientCertificate".to_string(),
            "tlsClientKey".to_string(),
            "tlsClientKeyPassphrase".to_string(),
        ]),
        "dnsMonitor.resolver" => Ok(vec![
            "dnsMonitor.hostname".to_string(),
            "dnsMonitor.port".to_string(),
        ]),
        "sqlMonitor.connection" | "databaseMonitor.connection" => {
            let prefix = field.split('.').next().unwrap_or(field);
            Ok([
                "databaseType",
                "host",
                "port",
                "databaseName",
                "username",
                "password",
                "useWindowsIntegratedAuthentication",
                "useSsl",
                "rejectUnauthorizedSsl",
            ]
            .iter()
            .map(|key| format!("{prefix}.{key}"))
            .collect())
        }
        "externalStatusPageMonitor.components" => Ok(vec![
            "externalStatusPageMonitor.componentGroupName".to_string(),
            "externalStatusPageMonitor.componentNames".to_string(),
            "externalStatusPageMonitor.componentName".to_string(),
        ]),
        "kubernetesMonitor.resources" => Ok(vec![
            "kubernetesMonitor.resourceScope".to_string(),
            "kubernetesMonitor.resourceFilters".to_string(),
        ]),
        "storageArrayMonitor.arrayIdentifier" => Ok(vec![
            "storageArrayMonitor.arrayIdentifier".to_string(),
            "storageArrayMonitor.storageSystem".to_string(),
        ]),
        _ => Ok(vec![field.to_string()]),
    }
}

/// Returns whether any step inside `steps` configures one or more `doNotSyncFields`
/// (`MonitorTemplateSyncUtil.hasExcludedFields`).
pub fn has_excluded_sync_fields(steps: Option<&Value>) -> Result<bool, DomainError> {
    let Some(container) = steps.and_then(unwrap_step_container) else {
        return Ok(false);
    };
    let Some(arr) = container
        .get("monitorStepsInstanceArray")
        .and_then(Value::as_array)
    else {
        return Ok(false);
    };
    for step in arr {
        let Some(step_data) = unwrap_step_container(step) else {
            continue;
        };
        if let Some(fields) = parse_do_not_sync_fields(step_data.get("doNotSyncFields"), None)? {
            if !fields.is_empty() {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// Validates every step's `doNotSyncFields` in `steps` against `monitor_type`
/// (`MonitorTemplateService.validateSyncFields`).
pub fn validate_monitor_steps_sync_fields(
    steps: Option<&Value>,
    monitor_type: Option<&str>,
) -> Result<(), DomainError> {
    let Some(container) = steps.and_then(unwrap_step_container) else {
        return Ok(());
    };
    let Some(arr) = container
        .get("monitorStepsInstanceArray")
        .and_then(Value::as_array)
    else {
        return Ok(());
    };
    let effective_type = monitor_type.map(str::trim).filter(|s| !s.is_empty());
    for step in arr {
        let Some(step_data) = unwrap_step_container(step) else {
            continue;
        };
        let fields = parse_do_not_sync_fields(step_data.get("doNotSyncFields"), effective_type)?;
        if fields.as_ref().is_some_and(|list| !list.is_empty()) && effective_type.is_none() {
            return Err(DomainError::BadData(
                SYNC_SETTINGS_WITHOUT_TYPE_REFUSAL.to_string(),
            ));
        }
    }
    Ok(())
}

pub(super) fn preserve_path(
    target: &mut Map<String, Value>,
    source: &Map<String, Value>,
    path: &[&str],
) {
    let Some(&key) = path.first() else {
        return;
    };
    if path.len() == 1 {
        if let Some(val) = source.get(key) {
            target.insert(key.to_string(), val.clone());
        } else {
            target.remove(key);
        }
        return;
    }

    let source_child = source.get(key).and_then(Value::as_object);
    let target_is_object = target.get(key).is_some_and(Value::is_object);
    if !target_is_object {
        if source_child.is_none() {
            return;
        }
        target.insert(key.to_string(), Value::Object(Map::new()));
    }

    let empty = Map::new();
    let src_map = source_child.unwrap_or(&empty);
    if let Some(target_child) = target.get_mut(key).and_then(Value::as_object_mut) {
        preserve_path(target_child, src_map, &path[1..]);
    }
}

/// Builds synced `monitorSteps` from `template_monitor_steps`, preserving every field path
/// listed in each step's `doNotSyncFields` from the matching step of `current_monitor_steps`
/// (`MonitorTemplateSyncUtil.buildSyncedMonitorSteps`).
pub fn build_synced_monitor_steps(
    template_monitor_steps: Option<&Value>,
    current_monitor_steps: Option<&Value>,
    monitor_type: &str,
) -> Result<Value, DomainError> {
    let Some(template_val) = template_monitor_steps else {
        return Err(DomainError::BadData(
            "Monitor template steps are required to sync criteria.".to_string(),
        ));
    };
    let Some(template_container) = unwrap_step_container(template_val) else {
        return Err(DomainError::BadData(
            "Monitor template steps are required to sync criteria.".to_string(),
        ));
    };
    let Some(template_steps) = template_container
        .get("monitorStepsInstanceArray")
        .and_then(Value::as_array)
    else {
        return Err(DomainError::BadData(
            "Monitor template steps are required to sync criteria.".to_string(),
        ));
    };

    let empty_current: Vec<Value> = Vec::new();
    let current_steps: &[Value] = current_monitor_steps
        .and_then(unwrap_step_container)
        .and_then(|c| c.get("monitorStepsInstanceArray"))
        .and_then(Value::as_array)
        .map_or(&empty_current, Vec::as_slice);

    let mut result = template_val.clone();
    let Some(result_steps) = unwrap_step_container_mut(&mut result)
        .and_then(|c| c.get_mut("monitorStepsInstanceArray"))
        .and_then(Value::as_array_mut)
    else {
        return Err(DomainError::BadData(
            "Monitor template steps are required to sync criteria.".to_string(),
        ));
    };

    for (index, step_val) in result_steps.iter_mut().enumerate() {
        let Some(step_data) = unwrap_step_container_mut(step_val) else {
            continue;
        };
        let excluded_fields =
            parse_do_not_sync_fields(step_data.get("doNotSyncFields"), Some(monitor_type))?
                .unwrap_or_default();

        // Template policy only: never persisted onto individual monitor steps.
        step_data.remove("doNotSyncFields");
        if excluded_fields.is_empty() {
            continue;
        }

        let Some(template_step) = template_steps.get(index) else {
            return Err(DomainError::BadData(STEP_MATCH_FAILED_REFUSAL.to_string()));
        };
        let tid = step_id(template_step).filter(|id| !id.trim().is_empty());
        let has_unique_template_id = tid.is_some_and(|id| {
            template_steps
                .iter()
                .filter(|candidate| step_id(candidate) == Some(id))
                .count()
                == 1
        });

        let matches: Vec<&Value> = current_steps
            .iter()
            .filter(|current| tid.is_some() && step_id(current) == tid)
            .collect();
        let matching_step: Option<&Value> = if matches.len() == 1 {
            Some(matches[0])
        } else if matches.is_empty() && template_steps.len() == 1 && current_steps.len() == 1 {
            current_steps.first()
        } else {
            None
        };

        let matching_has_id = matching_step
            .and_then(step_id)
            .is_some_and(|id| !id.trim().is_empty());
        let Some(matching_data) = matching_step.and_then(unwrap_step_container) else {
            return Err(DomainError::BadData(STEP_MATCH_FAILED_REFUSAL.to_string()));
        };
        if !has_unique_template_id || !matching_has_id {
            return Err(DomainError::BadData(STEP_MATCH_FAILED_REFUSAL.to_string()));
        }

        for field in &excluded_fields {
            for path in get_sync_field_paths(field)? {
                let segments: Vec<&str> = path.split('.').collect();
                preserve_path(step_data, matching_data, &segments);
            }
        }
    }

    Ok(result)
}

pub(super) fn strip_do_not_sync_fields_from_steps(steps: &Value) -> Value {
    let mut cloned = steps.clone();
    if let Some(arr) = unwrap_step_container_mut(&mut cloned)
        .and_then(|c| c.get_mut("monitorStepsInstanceArray"))
        .and_then(Value::as_array_mut)
    {
        for step in arr {
            if let Some(step_data) = unwrap_step_container_mut(step) {
                step_data.remove("doNotSyncFields");
            }
        }
    }
    cloned
}

/// Extracts a trimmed non-empty string from a plain string or `{ value: "..." }` wrapper.
pub(crate) fn read_id_string(val: &Value) -> Option<&str> {
    val.as_str()
        .or_else(|| val.get("value").and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// Deep-clones Network Device template steps and binds every step's
/// `networkDeviceMonitor.networkDeviceId` to `network_device_id`
/// (`NetworkDeviceMonitorTemplateUtil.rebindMonitorSteps`).
pub fn rebind_network_device_monitor_steps(
    monitor_steps: Option<&Value>,
    network_device_id: &str,
) -> Result<Value, DomainError> {
    let trimmed_id = network_device_id.trim();
    if trimmed_id.is_empty() {
        return Err(DomainError::BadData(
            "Network Device ID is required to bind monitor template steps.".to_string(),
        ));
    }

    let Some(steps_val) = monitor_steps else {
        return Err(DomainError::BadData(
            "Monitor template monitor steps are required.".to_string(),
        ));
    };

    let mut cloned = strip_do_not_sync_fields_from_steps(steps_val);
    let Some(steps_arr) = unwrap_step_container_mut(&mut cloned)
        .and_then(|c| c.get_mut("monitorStepsInstanceArray"))
        .and_then(Value::as_array_mut)
    else {
        return Err(DomainError::BadData(
            "Monitor template monitor steps are required.".to_string(),
        ));
    };

    if steps_arr.is_empty() {
        return Err(DomainError::BadData(
            "Monitor template monitor steps are required.".to_string(),
        ));
    }

    for step in steps_arr {
        let Some(ndm) = unwrap_step_container_mut(step)
            .and_then(|s| s.get_mut("networkDeviceMonitor"))
            .and_then(Value::as_object_mut)
        else {
            return Err(DomainError::BadData(
                "Monitor template contains a Network Device step without Network Device configuration."
                    .to_string(),
            ));
        };
        ndm.insert(
            "networkDeviceId".to_string(),
            Value::String(trimmed_id.to_string()),
        );
    }

    Ok(cloned)
}

/// Clones template steps for a linked Network Device monitor while retaining its
/// instance-specific `networkDeviceId` binding (`NetworkDeviceMonitorTemplateUtil.buildSyncedMonitorSteps`).
pub fn build_synced_network_device_monitor_steps(
    template_monitor_steps: Option<&Value>,
    current_monitor_steps: Option<&Value>,
    fallback_network_device_id: Option<&str>,
) -> Result<Value, DomainError> {
    let mut current_device_ids: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    if let Some(arr) = current_monitor_steps
        .and_then(unwrap_step_container)
        .and_then(|c| c.get("monitorStepsInstanceArray"))
        .and_then(Value::as_array)
    {
        for step in arr {
            if let Some(id) = unwrap_step_container(step)
                .and_then(|s| s.get("networkDeviceMonitor"))
                .and_then(|n| n.get("networkDeviceId"))
                .and_then(read_id_string)
            {
                if seen.insert(id.to_string()) {
                    current_device_ids.push(id.to_string());
                }
            }
        }
    }

    if current_device_ids.len() > 1 {
        return Err(DomainError::BadData(
            "Linked Network Device monitor must have exactly one distinct Network Device binding."
                .to_string(),
        ));
    }

    let preserved_id = current_device_ids
        .into_iter()
        .next()
        .or_else(|| {
            fallback_network_device_id
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        })
        .unwrap_or_default();

    if preserved_id.is_empty() {
        return Err(DomainError::BadData(
            "Linked Network Device monitor has no Network Device binding to preserve.".to_string(),
        ));
    }

    rebind_network_device_monitor_steps(template_monitor_steps, &preserved_id)
}

/// Parts of a URL cut verbatim around its host (`DeviceUrlParts` in `DeviceUrlTarget.ts`),
/// preserving template variables like `{{monitorSecrets.ApiKey}}` without URL re-encoding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceUrlParts {
    /// Lowercased scheme (`http` or `https`).
    pub scheme: String,
    /// Optional `user[:pass]@` verbatim.
    pub user_info: String,
    /// Host verbatim (IPv6 literals keep brackets).
    pub host: String,
    /// Optional `:port` verbatim.
    pub port: String,
    /// Path, query, and fragment verbatim.
    pub rest: String,
}

pub(super) fn contains_template_variable(text: &str) -> bool {
    text.contains("{{") || text.contains("}}")
}

/// Cuts a URL around its host without re-encoding (`DeviceUrlTarget.readParts`).
pub fn read_device_url_parts(raw: &str) -> Option<DeviceUrlParts> {
    let trimmed = raw.trim();
    let scheme_end = trimmed.find("://")?;
    let scheme_raw = &trimmed[..scheme_end];
    let mut chars = scheme_raw.chars();
    let first = chars.next()?;
    if !first.is_ascii_alphabetic()
        || !chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
    {
        return None;
    }

    let after_scheme = &trimmed[scheme_end + 3..];
    let rest_idx = after_scheme
        .find(['/', '?', '#'])
        .unwrap_or(after_scheme.len());
    let authority = &after_scheme[..rest_idx];
    let rest = &after_scheme[rest_idx..];

    let (user_info, host_and_port) = match authority.rfind('@') {
        Some(at) => (&authority[..=at], &authority[at + 1..]),
        None => ("", authority),
    };

    let (host, port) = if host_and_port.starts_with('[') {
        match host_and_port.find(']') {
            Some(closing) => (&host_and_port[..=closing], &host_and_port[closing + 1..]),
            None => (host_and_port, ""),
        }
    } else if let Some(colon) = host_and_port.find(':') {
        (&host_and_port[..colon], &host_and_port[colon..])
    } else {
        (host_and_port, "")
    };

    Some(DeviceUrlParts {
        scheme: scheme_raw.to_ascii_lowercase(),
        user_info: user_info.to_string(),
        host: host.to_string(),
        port: port.to_string(),
        rest: rest.to_string(),
    })
}

/// Validates a template URL whose host will be replaced by each device's address
/// (`DeviceUrlTarget.assertTemplateUrl`).
pub fn assert_device_template_url(url: &str) -> Result<DeviceUrlParts, DomainError> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return Err(DomainError::BadData(URL_TEMPLATE_NEEDS_URL.to_string()));
    }
    let Some(parts) = read_device_url_parts(trimmed) else {
        return Err(DomainError::BadData(
            URL_TEMPLATE_NEEDS_WEB_SCHEME.to_string(),
        ));
    };
    if parts.scheme != "http" && parts.scheme != "https" {
        return Err(DomainError::BadData(
            URL_TEMPLATE_NEEDS_WEB_SCHEME.to_string(),
        ));
    }
    if contains_template_variable(&parts.host) {
        return Err(DomainError::BadData(
            URL_TEMPLATE_HOST_IS_VARIABLE.to_string(),
        ));
    }
    if parts.host.is_empty() || parts.host == "[]" {
        return Err(DomainError::BadData(URL_TEMPLATE_NEEDS_HOST.to_string()));
    }
    if !parts.port.is_empty() {
        let digits = parts.port.strip_prefix(':').unwrap_or("");
        if digits.is_empty() || digits.len() > 5 || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return Err(DomainError::BadData(
                URL_TEMPLATE_PORT_NOT_A_NUMBER.to_string(),
            ));
        }
    }
    Ok(parts)
}

/// The refusal for a template with no steps (`DEVICE_TEMPLATE_HAS_NO_STEPS`).
pub const DEVICE_TEMPLATE_HAS_NO_STEPS: &str = "This monitor template has no steps, so a monitor made from it would check nothing. Add a step to the template, then pick it again.";
/// The refusal for a Port template with a step that names no port.
pub const PORT_TEMPLATE_NEEDS_PORTS: &str = "Every step of a Port monitor template must name the port it checks. Add the port to the template, then pick it again.";

/// The steps of a monitor, or of a template, as they are stored.
pub(crate) fn steps_of(monitor_steps: Option<&Value>) -> &[Value] {
    monitor_steps
        .and_then(unwrap_step_container)
        .and_then(|steps| steps.get("monitorStepsInstanceArray"))
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
}

/// The port a step asks on, when it names one.
pub(crate) fn read_step_port(step: &Value) -> Option<i64> {
    let port = unwrap_step_container(step)?.get("monitorDestinationPort")?;
    port.as_i64()
        .or_else(|| port.get("value").and_then(Value::as_i64))
        .filter(|port| *port > 0)
}

/// What a template must have before a rule may give each device a monitor from it, said when the
/// rule is saved rather than by every monitor the rule then fails to make: a Network Device
/// template's steps each read a device (`NetworkDeviceMonitorTemplateUtil.validateMonitorSteps`);
/// any other's has a step to check each device with, in a Port template the port each step asks
/// on, and in a Website, API or SSL Certificate template a URL in every step whose host each
/// device's address can take (`DeviceMonitorTemplateUtil.assertDeviceTemplateSteps`).
pub fn assert_device_template_steps(
    monitor_type: &str,
    monitor_steps: Option<&Value>,
) -> Result<(), DomainError> {
    let refuse = |message: &str| Err(DomainError::BadData(message.to_string()));
    let steps = steps_of(monitor_steps);
    if monitor_type == "Network Device" {
        if steps.is_empty() {
            return refuse("Monitor template monitor steps are required.");
        }
        let reads_a_device = |step: &Value| {
            unwrap_step_container(step)
                .and_then(|step| step.get("networkDeviceMonitor"))
                .is_some_and(Value::is_object)
        };
        if !steps.iter().all(reads_a_device) {
            return refuse("Monitor template contains a Network Device step without Network Device configuration.");
        }
        return Ok(());
    }
    if steps.is_empty() {
        return refuse(DEVICE_TEMPLATE_HAS_NO_STEPS);
    }
    if monitor_type == "Port" && steps.iter().any(|step| read_step_port(step).is_none()) {
        return refuse(PORT_TEMPLATE_NEEDS_PORTS);
    }
    if is_device_url_monitor_type(monitor_type) {
        for step in steps {
            assert_device_template_url(&read_step_url_text(step).unwrap_or_default())?;
        }
    }
    Ok(())
}

/// Extracts the host portion of a device address (`DeviceWebUiUtil.getHost`).
pub(super) fn extract_device_host(address: &str) -> String {
    let host = address.trim();
    if host.starts_with('[') {
        return match host.find(']') {
            Some(closing) if closing > 1 => host[1..closing].to_string(),
            _ => String::new(),
        };
    }
    if host.find(':') != host.rfind(':') {
        return host.to_string();
    }
    match host.find(':') {
        Some(colon) => host[..colon].to_string(),
        None => host.to_string(),
    }
}

/// Validates a host suitable for a URL authority (`DeviceUrlTarget.toUrlHost`).
pub(super) fn device_address_to_url_host(address: &str) -> Result<String, DomainError> {
    let host = extract_device_host(address);
    if host.is_empty() {
        return Err(DomainError::BadData(
            "This device has no address, so a monitor cannot check it.".to_string(),
        ));
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(match ip {
            IpAddr::V4(_) => host,
            IpAddr::V6(_) => format!("[{host}]"),
        });
    }
    let valid_hostname = !host.starts_with('.')
        && !host.ends_with('.')
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_'))
        && host.split('.').all(|label| !label.is_empty());
    if !valid_hostname {
        return Err(DomainError::BadData(
            DEVICE_ADDRESS_NOT_A_URL_HOST.to_string(),
        ));
    }
    Ok(host)
}

/// Replaces only the host in `template_url` with `address`, preserving scheme, userinfo,
/// port, path, query, and fragment verbatim (`DeviceUrlTarget.buildDeviceUrl`).
pub fn build_device_url(template_url: &str, address: &str) -> Result<String, DomainError> {
    let parts = assert_device_template_url(template_url)?;
    let url_host = device_address_to_url_host(address)?;
    Ok(format!(
        "{}://{}{}{}{}",
        parts.scheme, parts.user_info, url_host, parts.port, parts.rest
    ))
}

/// Reads the host from a URL (without IPv6 brackets) (`DeviceUrlTarget.readHost`).
pub fn read_device_url_host(url: &str) -> Option<String> {
    let parts = read_device_url_parts(url)?;
    if parts.host.is_empty() || contains_template_variable(&parts.host) {
        return None;
    }
    let stripped = parts
        .host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(&parts.host);
    if stripped.is_empty() {
        None
    } else {
        Some(stripped.to_string())
    }
}

/// Reads a step's `monitorDestination` as a URL string if it represents a URL.
pub(crate) fn read_step_url_text(step: &Value) -> Option<String> {
    let dest = unwrap_step_container(step)?.get("monitorDestination")?;
    if let Some(s) = dest.as_str() {
        let trimmed = s.trim();
        if read_device_url_parts(trimmed).is_some() {
            return Some(trimmed.to_string());
        }
        return None;
    }
    let obj = dest.as_object()?;
    let is_url_type = obj
        .get("_type")
        .and_then(Value::as_str)
        .is_some_and(|t| t == "URL");
    if let Some(s) = obj.get("value").and_then(Value::as_str) {
        let trimmed = s.trim();
        if is_url_type || read_device_url_parts(trimmed).is_some() {
            return Some(trimmed.to_string());
        }
    }
    None
}

/// Writes `new_url` into a step's `monitorDestination`, keeping `{ "_type": "URL", "value": ... }`
/// shape if the original step destination was a tagged object.
pub(super) fn write_step_url_text(step_data: &mut Map<String, Value>, new_url: String) {
    let keep_tagged_wrapper = step_data
        .get("monitorDestination")
        .and_then(Value::as_object)
        .is_some();
    if keep_tagged_wrapper {
        step_data.insert(
            "monitorDestination".to_string(),
            json!({ "_type": "URL", "value": new_url }),
        );
    } else {
        step_data.insert("monitorDestination".to_string(), Value::String(new_url));
    }
}

/// Returns `true` if a `monitorDestination` JSON value is non-empty.
pub(crate) fn is_non_empty_destination(dest: &Value) -> bool {
    match dest {
        Value::String(s) => !s.trim().is_empty(),
        Value::Object(obj) => {
            obj.get("value")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty())
                || obj
                    .get("hostname")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.trim().is_empty())
        }
        _ => false,
    }
}

/// Syncs template steps onto a device-provisioned target monitor (Ping, IP, Port, NTP,
/// Website, API, SSL Certificate) while keeping the monitor's own device address or URL host
/// (`DeviceMonitorTemplateUtil.keepTargetAddress`).
pub fn keep_device_target_address(
    template_monitor_steps: Option<&Value>,
    current_monitor_steps: Option<&Value>,
    monitor_type: Option<&str>,
) -> Result<Value, DomainError> {
    let empty_steps: Vec<Value> = Vec::new();
    let template_steps_slice: &[Value] = template_monitor_steps
        .and_then(unwrap_step_container)
        .and_then(|c| c.get("monitorStepsInstanceArray"))
        .and_then(Value::as_array)
        .map_or(&empty_steps, Vec::as_slice);
    let current_steps_slice: &[Value] = current_monitor_steps
        .and_then(unwrap_step_container)
        .and_then(|c| c.get("monitorStepsInstanceArray"))
        .and_then(Value::as_array)
        .map_or(&empty_steps, Vec::as_slice);

    let checks_urls = match monitor_type.map(str::trim).filter(|s| !s.is_empty()) {
        Some(mt) => is_device_url_monitor_type(mt),
        None => template_steps_slice
            .iter()
            .find_map(read_step_url_text)
            .is_some(),
    };

    if checks_urls {
        let host = current_steps_slice
            .iter()
            .find_map(|step| read_step_url_text(step).and_then(|u| read_device_url_host(&u)));
        let Some(host) = host else {
            return Err(DomainError::BadData(
                "This monitor was made for a network device but its URL names no host, so a sync cannot tell which device to keep checking. Set its URL's host to the device's address, then sync again."
                    .to_string(),
            ));
        };

        let Some(tpl_val) = template_monitor_steps else {
            return Err(DomainError::BadData(
                "Monitor template monitor steps are required.".to_string(),
            ));
        };
        if template_steps_slice.is_empty() {
            return Err(DomainError::BadData(
                "Monitor template monitor steps are required.".to_string(),
            ));
        }
        let mut cloned = strip_do_not_sync_fields_from_steps(tpl_val);
        if let Some(arr) = unwrap_step_container_mut(&mut cloned)
            .and_then(|c| c.get_mut("monitorStepsInstanceArray"))
            .and_then(Value::as_array_mut)
        {
            for step in arr {
                let tpl_url = read_step_url_text(step).unwrap_or_default();
                let new_url = build_device_url(&tpl_url, &host)?;
                if let Some(step_data) = unwrap_step_container_mut(step) {
                    write_step_url_text(step_data, new_url);
                }
            }
        }
        return Ok(cloned);
    }

    let destination = current_steps_slice.iter().find_map(|step| {
        unwrap_step_container(step)
            .and_then(|s| s.get("monitorDestination"))
            .filter(|d| is_non_empty_destination(d))
            .cloned()
    });
    let Some(destination) = destination else {
        return Err(DomainError::BadData(
            "This monitor was made for a network device but checks no address, so a sync cannot tell which address to keep. Set its destination to the device's address, then sync again."
                .to_string(),
        ));
    };

    let Some(tpl_val) = template_monitor_steps else {
        return Err(DomainError::BadData(
            "Monitor template monitor steps are required.".to_string(),
        ));
    };
    if template_steps_slice.is_empty() {
        return Err(DomainError::BadData(
            "Monitor template monitor steps are required.".to_string(),
        ));
    }
    let mut cloned = strip_do_not_sync_fields_from_steps(tpl_val);
    if let Some(arr) = unwrap_step_container_mut(&mut cloned)
        .and_then(|c| c.get_mut("monitorStepsInstanceArray"))
        .and_then(Value::as_array_mut)
    {
        for step in arr {
            if let Some(step_data) = unwrap_step_container_mut(step) {
                step_data.insert("monitorDestination".to_string(), destination.clone());
            }
        }
    }
    Ok(cloned)
}

/// `IP_MONITOR_NEEDS_IP_ADDRESS`.
pub const IP_MONITOR_NEEDS_IP_ADDRESS: &str = "An IP monitor checks an IP address, and this device's address is a name. Use a Ping template for it.";

/// A template's steps checking `address`, for a monitor of one of the types that check a
/// device's address (`DeviceMonitorTemplateUtil.retargetMonitorSteps`): the address is the
/// destination of every step, or the host of every step's URL.
pub fn retarget_device_monitor_steps(
    monitor_steps: Option<&Value>,
    monitor_type: &str,
    address: &str,
) -> Result<Value, DomainError> {
    let refuse = |message: &str| Err(DomainError::BadData(message.to_string()));
    let (Some(steps), false) = (monitor_steps, steps_of(monitor_steps).is_empty()) else {
        return refuse("Monitor template monitor steps are required.");
    };
    let checks_urls = is_device_url_monitor_type(monitor_type);
    let address = address.trim();
    let is_ip = address.parse::<IpAddr>().is_ok();
    if !checks_urls {
        if address.is_empty() {
            return refuse("This device has no address, so a monitor cannot check it.");
        }
        if monitor_type.trim() == "IP" && !is_ip {
            return refuse(IP_MONITOR_NEEDS_IP_ADDRESS);
        }
        if !is_ip && !ou_notifications::node_url::is_valid_hostname(address) {
            return refuse(&format!("Hostname \"{address}\" is not in valid format."));
        }
    }
    let mut cloned = strip_do_not_sync_fields_from_steps(steps);
    let cloned_steps = unwrap_step_container_mut(&mut cloned)
        .and_then(|container| container.get_mut("monitorStepsInstanceArray"))
        .and_then(Value::as_array_mut);
    for step in cloned_steps.into_iter().flatten() {
        let url = if checks_urls {
            let template_url = read_step_url_text(step).unwrap_or_default();
            Some(build_device_url(&template_url, address)?)
        } else {
            None
        };
        let Some(step) = unwrap_step_container_mut(step) else {
            continue;
        };
        match url {
            Some(url) => write_step_url_text(step, url),
            None => {
                let kind = if is_ip { "IP" } else { "Hostname" };
                step.insert(
                    "monitorDestination".to_string(),
                    json!({ "_type": kind, "value": address }),
                );
            }
        }
    }
    Ok(cloned)
}

/// Returns `true` when a custom field value is considered blank and should not overwrite
/// an existing monitor value during template sync (`MonitorTemplateCustomFieldUtil.isBlank`).
/// `false` and `0` are real defaults and return `false`.
pub fn is_blank_custom_field_value(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(s) => s.trim().is_empty(),
        Value::Array(arr) => arr.is_empty(),
        Value::Bool(_) | Value::Number(_) | Value::Object(_) => false,
    }
}

/// Extracts only non-blank default entries from a template's `customFields` bag
/// (`MonitorTemplateCustomFieldUtil.getDefaults`).
pub fn template_custom_field_defaults(
    template_custom_fields: Option<&Value>,
) -> Map<String, Value> {
    let Some(obj) = template_custom_fields.and_then(Value::as_object) else {
        return Map::new();
    };
    let mut out = Map::new();
    for (k, v) in obj {
        if !is_blank_custom_field_value(v) {
            out.insert(k.clone(), v.clone());
        }
    }
    out
}

/// Returns `true` if `template_custom_fields` carries at least one non-blank default
/// (`MonitorTemplateCustomFieldUtil.hasDefaults`).
pub fn has_template_custom_field_defaults(template_custom_fields: Option<&Value>) -> bool {
    !template_custom_field_defaults(template_custom_fields).is_empty()
}

/// Overlays non-blank defaults from `template_custom_fields` onto `monitor_custom_fields`,
/// preserving any keys the monitor already holds that the template does not default
/// (`MonitorTemplateCustomFieldUtil.applyDefaults`).
pub fn overlay_template_custom_fields(
    monitor_custom_fields: Option<&Value>,
    template_custom_fields: Option<&Value>,
) -> Option<Value> {
    let defaults = template_custom_field_defaults(template_custom_fields);
    if defaults.is_empty() {
        return monitor_custom_fields.cloned();
    }
    let mut merged = monitor_custom_fields
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    for (k, v) in defaults {
        merged.insert(k, v);
    }
    Some(Value::Object(merged))
}

/// Returns `true` if any step in `monitor_steps` holds at least one criteria instance
/// (`MonitorCriteriaClear.hasCriteria`).
pub fn has_monitor_criteria(monitor_steps: Option<&Value>) -> bool {
    monitor_steps
        .and_then(unwrap_step_container)
        .and_then(|c| c.get("monitorStepsInstanceArray"))
        .and_then(Value::as_array)
        .is_some_and(|steps| {
            steps.iter().any(|step| {
                unwrap_step_container(step)
                    .and_then(|s| s.get("monitorCriteria"))
                    .and_then(unwrap_step_container)
                    .and_then(|mc| mc.get("monitorCriteriaInstanceArray"))
                    .and_then(Value::as_array)
                    .is_some_and(|arr| !arr.is_empty())
            })
        })
}

/// Clones `monitor_steps` and clears every step's `monitorCriteriaInstanceArray`, leaving
/// step destinations, request settings, and default status untouched (`MonitorCriteriaClear.clearCriteria`).
pub fn clear_monitor_criteria(monitor_steps: &Value) -> Value {
    let mut cloned = monitor_steps.clone();
    if let Some(arr) = unwrap_step_container_mut(&mut cloned)
        .and_then(|c| c.get_mut("monitorStepsInstanceArray"))
        .and_then(Value::as_array_mut)
    {
        for step in arr {
            if let Some(step_data) = unwrap_step_container_mut(step) {
                if let Some(mc_val) = step_data.get_mut("monitorCriteria") {
                    if let Some(mc_data) = unwrap_step_container_mut(mc_val) {
                        mc_data.insert(
                            "monitorCriteriaInstanceArray".to_string(),
                            Value::Array(Vec::new()),
                        );
                        continue;
                    }
                }
                step_data.insert(
                    "monitorCriteria".to_string(),
                    json!({
                        "_type": "MonitorCriteria",
                        "value": {
                            "monitorCriteriaInstanceArray": []
                        }
                    }),
                );
            }
        }
    }
    cloned
}

/// Why a monitor's criteria were replaced (`CriteriaReplacedBecause` in `MonitorCriteriaReplaced.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CriteriaReplacedBecause {
    /// Linked to a template whose criteria replaced the monitor's.
    LinkedToTemplate,
    /// Unlinked from its template with `clearTemplateSettings: true`.
    ClearedOnUnlink,
    /// Synced from its template which no longer carries the criteria.
    SyncedFromTemplate,
    /// Direct criteria edit outside a template operation.
    CriteriaChanged,
}

/// Auto-resolving incident and alert template IDs keyed by criteria ID
/// (`MonitorAutoResolveTemplateIds` in `MonitorAutoResolveTemplates.ts`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AutoResolveTemplateIds {
    /// `criteriaId -> [incidentTemplateId (may be empty string if template had no id)]`.
    pub incidents: HashMap<String, Vec<String>>,
    /// `criteriaId -> [alertTemplateId (may be empty string if template had no id)]`.
    pub alerts: HashMap<String, Vec<String>>,
    /// For `of_templates_removed`: criteria IDs whose remaining incident template list is empty,
    /// used when matching open incidents that carry no `createdIncidentTemplateId`.
    pub incidents_naming_no_template: Option<HashMap<String, Vec<String>>>,
}

impl AutoResolveTemplateIds {
    /// Returns `true` if there are neither incident nor alert templates to resolve.
    pub fn is_empty(&self) -> bool {
        self.incidents.is_empty() && self.alerts.is_empty()
    }

    /// Returns `true` if an open incident with `(created_criteria_id, created_incident_template_id)`
    /// would have been auto-resolved by these templates (`MonitorIncident.isAutoResolveConfiguredForIncident`).
    pub fn matches_incident(
        &self,
        created_criteria_id: Option<&str>,
        created_incident_template_id: Option<&str>,
    ) -> bool {
        let Some(cid) = created_criteria_id.map(str::trim).filter(|s| !s.is_empty()) else {
            return false;
        };
        let tid = created_incident_template_id
            .map(str::trim)
            .filter(|s| !s.is_empty());
        match tid {
            Some(template_id) => self.incidents.get(cid).is_some_and(|list| {
                list.iter()
                    .any(|id| !id.is_empty() && id.eq_ignore_ascii_case(template_id))
            }),
            None => {
                let map = self
                    .incidents_naming_no_template
                    .as_ref()
                    .unwrap_or(&self.incidents);
                map.get(cid).is_some_and(|list| !list.is_empty())
            }
        }
    }

    /// Returns `true` if an open alert with `created_criteria_id` would have been auto-resolved
    /// by these templates (`MonitorAlert.isAutoResolveConfiguredForAlert`).
    pub fn matches_alert(&self, created_criteria_id: Option<&str>) -> bool {
        let Some(cid) = created_criteria_id.map(str::trim).filter(|s| !s.is_empty()) else {
            return false;
        };
        self.alerts.get(cid).is_some_and(|list| !list.is_empty())
    }
}

#[derive(Default)]
pub(super) struct CriteriaTemplatePresence {
    pub(super) incident_ids: HashSet<String>,
    pub(super) has_incidents: bool,
    pub(super) has_alerts: bool,
}

pub(super) fn criteria_instances_from_steps(steps: Option<&Value>) -> Vec<&Map<String, Value>> {
    let mut out = Vec::new();
    let Some(steps_arr) = steps
        .and_then(unwrap_step_container)
        .and_then(|c| c.get("monitorStepsInstanceArray"))
        .and_then(Value::as_array)
    else {
        return out;
    };
    for step in steps_arr {
        if let Some(criteria_arr) = unwrap_step_container(step)
            .and_then(|s| s.get("monitorCriteria"))
            .and_then(unwrap_step_container)
            .and_then(|mc| mc.get("monitorCriteriaInstanceArray"))
            .and_then(Value::as_array)
        {
            for inst in criteria_arr {
                if let Some(inst_data) = unwrap_step_container(inst) {
                    out.push(inst_data);
                }
            }
        }
    }
    out
}

pub(super) fn templates_by_criteria(
    steps: Option<&Value>,
) -> HashMap<String, CriteriaTemplatePresence> {
    let mut by_criteria: HashMap<String, CriteriaTemplatePresence> = HashMap::new();
    for inst in criteria_instances_from_steps(steps) {
        let Some(cid) = inst.get("id").and_then(read_id_string) else {
            continue;
        };
        let entry = by_criteria.entry(cid.to_string()).or_default();
        if let Some(incidents) = inst.get("incidents").and_then(Value::as_array) {
            for inc in incidents {
                if let Some(inc_obj) = inc.as_object() {
                    entry.has_incidents = true;
                    if let Some(tid) = inc_obj.get("id").and_then(read_id_string) {
                        entry.incident_ids.insert(tid.to_string());
                    }
                }
            }
        }
        if let Some(alerts) = inst.get("alerts").and_then(Value::as_array) {
            for alert in alerts {
                if alert.is_object() {
                    entry.has_alerts = true;
                }
            }
        }
    }
    by_criteria
}

/// Extracts all auto-resolving incident and alert template IDs from `monitor_steps`
/// (`MonitorAutoResolveTemplates.fromMonitorSteps`).
pub fn extract_auto_resolve_templates(monitor_steps: Option<&Value>) -> AutoResolveTemplateIds {
    let mut out = AutoResolveTemplateIds::default();
    for inst in criteria_instances_from_steps(monitor_steps) {
        let Some(cid) = inst.get("id").and_then(read_id_string) else {
            continue;
        };
        if let Some(incidents) = inst.get("incidents").and_then(Value::as_array) {
            for inc in incidents {
                let Some(inc_obj) = inc.as_object() else {
                    continue;
                };
                if !inc_obj
                    .get("autoResolveIncident")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                {
                    continue;
                }
                let tid = inc_obj
                    .get("id")
                    .and_then(read_id_string)
                    .unwrap_or_default()
                    .to_string();
                out.incidents.entry(cid.to_string()).or_default().push(tid);
            }
        }
        if let Some(alerts) = inst.get("alerts").and_then(Value::as_array) {
            for alert in alerts {
                let Some(alert_obj) = alert.as_object() else {
                    continue;
                };
                if !alert_obj
                    .get("autoResolveAlert")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                {
                    continue;
                }
                let tid = alert_obj
                    .get("id")
                    .and_then(read_id_string)
                    .unwrap_or_default()
                    .to_string();
                out.alerts.entry(cid.to_string()).or_default().push(tid);
            }
        }
    }
    out
}

/// Returns auto-resolve templates from criteria present in `before` whose criteria IDs were
/// removed in `after` (`MonitorAutoResolveTemplates.ofCriteriaRemoved`).
pub fn auto_resolve_templates_of_criteria_removed(
    before: Option<&Value>,
    after: Option<&Value>,
) -> AutoResolveTemplateIds {
    let kept = templates_by_criteria(after);
    let before_map = extract_auto_resolve_templates(before);
    let mut removed = AutoResolveTemplateIds::default();

    for (cid, tids) in before_map.incidents {
        if !kept.contains_key(&cid) {
            removed.incidents.insert(cid, tids);
        }
    }
    for (cid, tids) in before_map.alerts {
        if !kept.contains_key(&cid) {
            removed.alerts.insert(cid, tids);
        }
    }
    removed
}

/// Returns auto-resolve templates from criteria kept in `after` whose incident/alert templates
/// were removed from those criteria (`MonitorAutoResolveTemplates.ofTemplatesRemoved`).
pub fn auto_resolve_templates_of_templates_removed(
    before: Option<&Value>,
    after: Option<&Value>,
) -> AutoResolveTemplateIds {
    let kept = templates_by_criteria(after);
    let before_map = extract_auto_resolve_templates(before);
    let mut removed = AutoResolveTemplateIds {
        incidents: HashMap::new(),
        alerts: HashMap::new(),
        incidents_naming_no_template: Some(HashMap::new()),
    };

    for (cid, tids) in before_map.incidents {
        let Some(presence) = kept.get(&cid) else {
            continue;
        };
        let gone: Vec<String> = tids
            .iter()
            .filter(|tid| {
                if tid.is_empty() {
                    !presence.has_incidents
                } else {
                    !presence.incident_ids.contains(tid.as_str())
                }
            })
            .cloned()
            .collect();
        if !gone.is_empty() {
            removed.incidents.insert(cid.clone(), gone);
        }
        if !presence.has_incidents {
            if let Some(no_tpl) = removed.incidents_naming_no_template.as_mut() {
                no_tpl.insert(cid, tids);
            }
        }
    }

    for (cid, tids) in before_map.alerts {
        if let Some(presence) = kept.get(&cid) {
            if !presence.has_alerts {
                removed.alerts.insert(cid, tids);
            }
        }
    }

    removed
}

/// Formats the timeline root-cause Markdown for an incident or alert resolved when a
/// template operation removes its opening criteria or template (`MonitorCriteriaReplaced.getRootCause`).
pub fn criteria_replaced_root_cause(
    is_incident: bool,
    because: CriteriaReplacedBecause,
    monitor_name: &str,
    template_name: &str,
    is_criteria_kept: bool,
) -> String {
    let noun = if is_incident { "incident" } else { "alert" };
    if is_criteria_kept {
        match because {
            CriteriaReplacedBecause::SyncedFromTemplate => {
                return format!(
                    "The criteria of the template **{template_name}** were synced to the monitor **{monitor_name}**, and the template took this {noun} out of the criteria that opened it. This {noun} was set to resolve on its own once the monitor recovered, and nothing can resolve it now that its criteria no longer has it, so it was resolved now. If the problem is still there and the monitor's criteria still check for it, they open a new {noun}."
                );
            }
            CriteriaReplacedBecause::CriteriaChanged => {
                return format!(
                    "The criteria of the monitor **{monitor_name}** were changed, and this {noun} was taken out of the criteria that opened it. This {noun} was set to resolve on its own once the monitor recovered, and nothing can resolve it now that its criteria no longer has it, so it was resolved now. If the problem is still there and the monitor's criteria still check for it, they open a new {noun}."
                );
            }
            CriteriaReplacedBecause::LinkedToTemplate
            | CriteriaReplacedBecause::ClearedOnUnlink => {}
        }
    }

    match because {
        CriteriaReplacedBecause::LinkedToTemplate => format!(
            "The monitor **{monitor_name}** was linked to the template **{template_name}**, and its criteria replaced the ones that opened this {noun}. This {noun} was set to resolve on its own once the monitor recovered, and nothing can resolve it now that those criteria are gone, so it was resolved now. If the problem is still there, the monitor's new criteria open a new {noun}."
        ),
        CriteriaReplacedBecause::ClearedOnUnlink => format!(
            "The monitor **{monitor_name}** was unlinked from the template **{template_name}**, and the template's criteria were cleared from it. This {noun} was set to resolve on its own once the monitor recovered, and nothing can resolve it now that those criteria are gone, so it was resolved now."
        ),
        CriteriaReplacedBecause::SyncedFromTemplate => format!(
            "The criteria of the template **{template_name}** were synced to the monitor **{monitor_name}**, and the template no longer has the criteria that opened this {noun}. This {noun} was set to resolve on its own once the monitor recovered, and nothing can resolve it now that those criteria are gone, so it was resolved now. If the problem is still there and the monitor's criteria still check for it, they open a new {noun}."
        ),
        CriteriaReplacedBecause::CriteriaChanged => format!(
            "The criteria of the monitor **{monitor_name}** were changed, and the ones that opened this {noun} were removed. This {noun} was set to resolve on its own once the monitor recovered, and nothing can resolve it now that those criteria are gone, so it was resolved now. If the problem is still there and the monitor's criteria still check for it, they open a new {noun}."
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn do_not_sync_fields_and_path_expansion_cover_all_types_and_refusals() {
        assert_eq!(parse_do_not_sync_fields(None, None).ok(), Some(None));
        assert!(parse_do_not_sync_fields(Some(&json!("not-array")), None).is_err());
        assert!(parse_do_not_sync_fields(Some(&json!([123])), None).is_err());
        assert!(parse_do_not_sync_fields(Some(&json!(["noSuchField"])), Some("API")).is_err());

        let parsed = parse_do_not_sync_fields(
            Some(&json!([
                "requestBody",
                "requestBody",
                "tlsClientAuthentication"
            ])),
            Some("API"),
        )
        .ok()
        .flatten();
        assert_eq!(
            parsed,
            Some(vec![
                "requestBody".to_string(),
                "tlsClientAuthentication".to_string()
            ])
        );

        assert_eq!(
            get_sync_field_paths("requestBody").ok(),
            Some(vec![
                "requestBody".to_string(),
                "requestBodyFormat".to_string()
            ])
        );
        assert_eq!(
            get_sync_field_paths("tlsClientAuthentication")
                .ok()
                .map(|v| v.len()),
            Some(3)
        );
        assert_eq!(
            get_sync_field_paths("dnsMonitor.resolver").ok(),
            Some(vec![
                "dnsMonitor.hostname".to_string(),
                "dnsMonitor.port".to_string()
            ])
        );
        assert_eq!(
            get_sync_field_paths("sqlMonitor.connection")
                .ok()
                .map(|v| v.len()),
            Some(9)
        );
        assert_eq!(
            get_sync_field_paths("databaseMonitor.connection")
                .ok()
                .map(|v| v.len()),
            Some(9)
        );
        assert_eq!(
            get_sync_field_paths("externalStatusPageMonitor.components")
                .ok()
                .map(|v| v.len()),
            Some(3)
        );
        assert_eq!(
            get_sync_field_paths("kubernetesMonitor.resources")
                .ok()
                .map(|v| v.len()),
            Some(2)
        );
        assert_eq!(
            get_sync_field_paths("storageArrayMonitor.arrayIdentifier")
                .ok()
                .map(|v| v.len()),
            Some(2)
        );
        assert_eq!(
            get_sync_field_paths("monitorDestination").ok(),
            Some(vec!["monitorDestination".to_string()])
        );
        assert!(get_sync_field_paths("totallyUnknownField").is_err());

        let steps_with_excluded = json!({
            "monitorStepsInstanceArray": [
                { "id": "s1", "doNotSyncFields": ["requestBody"] }
            ]
        });
        assert_eq!(has_excluded_sync_fields(None).ok(), Some(false));
        assert_eq!(has_excluded_sync_fields(Some(&json!({}))).ok(), Some(false));
        assert_eq!(
            has_excluded_sync_fields(Some(&steps_with_excluded)).ok(),
            Some(true)
        );
        assert!(validate_monitor_steps_sync_fields(Some(&steps_with_excluded), None).is_err());
        assert!(
            validate_monitor_steps_sync_fields(Some(&steps_with_excluded), Some("API")).is_ok()
        );
    }

    #[test]
    fn build_synced_monitor_steps_and_network_device_steps_handle_all_branches() {
        assert!(build_synced_monitor_steps(None, None, "API").is_err());
        assert!(build_synced_monitor_steps(Some(&json!({})), None, "API").is_err());

        // Single step matching + nested path preservation (dnsMonitor.resolver for DNS, requestBody for API)
        let tpl = json!({
            "monitorStepsInstanceArray": [{
                "id": "step-1",
                "doNotSyncFields": ["dnsMonitor.resolver"],
                "dnsMonitor": { "hostname": "tpl-dns", "port": 53, "query": "example.com" }
            }]
        });
        let cur = json!({
            "monitorStepsInstanceArray": [{
                "id": "step-1",
                "dnsMonitor": { "hostname": "1.1.1.1", "port": 5353 }
            }]
        });
        let synced = build_synced_monitor_steps(Some(&tpl), Some(&cur), "DNS").ok();
        let synced_val = synced.unwrap_or_default();
        let s0 = &synced_val["monitorStepsInstanceArray"][0];
        assert!(s0.get("doNotSyncFields").is_none());
        assert_eq!(s0["dnsMonitor"]["hostname"], json!("1.1.1.1"));
        assert_eq!(s0["dnsMonitor"]["port"], json!(5353));
        assert_eq!(s0["dnsMonitor"]["query"], json!("example.com"));

        let api_tpl = json!({
            "monitorStepsInstanceArray": [{
                "id": "step-api",
                "doNotSyncFields": ["requestBody"],
                "requestBody": "tpl-body",
                "requestBodyFormat": "JSON"
            }]
        });
        let api_cur = json!({
            "monitorStepsInstanceArray": [{
                "id": "step-api",
                "requestBody": "custom-body"
            }]
        });
        let api_synced = build_synced_monitor_steps(Some(&api_tpl), Some(&api_cur), "API")
            .ok()
            .unwrap_or_default();
        let as0 = &api_synced["monitorStepsInstanceArray"][0];
        assert_eq!(as0["requestBody"], json!("custom-body"));
        assert!(as0.get("requestBodyFormat").is_none());

        // Duplicate template step ID -> STEP_MATCH_FAILED_REFUSAL
        let dup_tpl = json!({
            "monitorStepsInstanceArray": [
                { "id": "dup", "doNotSyncFields": ["requestBody"] },
                { "id": "dup", "doNotSyncFields": ["requestBody"] }
            ]
        });
        assert!(build_synced_monitor_steps(Some(&dup_tpl), Some(&cur), "API").is_err());

        // Current missing step ID -> STEP_MATCH_FAILED_REFUSAL
        let cur_no_id = json!({
            "monitorStepsInstanceArray": [{ "requestBody": "x" }]
        });
        assert!(build_synced_monitor_steps(Some(&tpl), Some(&cur_no_id), "DNS").is_err());

        // Network Device rebind & sync errors and success
        assert!(rebind_network_device_monitor_steps(None, "dev-1").is_err());
        assert!(rebind_network_device_monitor_steps(Some(&json!({})), "   ").is_err());
        assert!(rebind_network_device_monitor_steps(
            Some(&json!({ "monitorStepsInstanceArray": [] })),
            "dev-1"
        )
        .is_err());
        assert!(rebind_network_device_monitor_steps(
            Some(&json!({ "monitorStepsInstanceArray": [{}] })),
            "dev-1"
        )
        .is_err());

        let nd_tpl = json!({
            "monitorStepsInstanceArray": [{
                "doNotSyncFields": ["monitorDestination"],
                "networkDeviceMonitor": { "networkDeviceId": "old" }
            }]
        });
        let rebound = rebind_network_device_monitor_steps(Some(&nd_tpl), "dev-42").ok();
        assert_eq!(
            rebound.as_ref().map(
                |v| &v["monitorStepsInstanceArray"][0]["networkDeviceMonitor"]["networkDeviceId"]
            ),
            Some(&json!("dev-42"))
        );

        let cur_two_devs = json!({
            "monitorStepsInstanceArray": [
                { "networkDeviceMonitor": { "networkDeviceId": "d1" } },
                { "networkDeviceMonitor": { "networkDeviceId": { "value": "d2" } } }
            ]
        });
        assert!(build_synced_network_device_monitor_steps(
            Some(&nd_tpl),
            Some(&cur_two_devs),
            None
        )
        .is_err());
        assert!(build_synced_network_device_monitor_steps(Some(&nd_tpl), None, None).is_err());
        let with_fallback =
            build_synced_network_device_monitor_steps(Some(&nd_tpl), None, Some("fallback-dev"))
                .ok();
        assert_eq!(
            with_fallback.as_ref().map(
                |v| &v["monitorStepsInstanceArray"][0]["networkDeviceMonitor"]["networkDeviceId"]
            ),
            Some(&json!("fallback-dev"))
        );
    }

    #[test]
    fn device_urls_retarget_custom_fields_and_auto_resolve_cover_edge_cases() {
        assert!(read_device_url_parts("1invalid://host").is_none());
        assert!(assert_device_template_url("").is_err());
        assert!(assert_device_template_url("ftp://host/x").is_err());
        assert!(assert_device_template_url("https://{{var}}/x").is_err());
        assert!(assert_device_template_url("https://[]/x").is_err());
        assert!(assert_device_template_url("https://host:abc/x").is_err());
        assert!(assert_device_template_url("https://user:pass@[::1]:8443/p?k={{v}}#f").is_ok());

        assert_eq!(
            build_device_url("https://u:p@tpl.local:8443/api?x={{s}}#h", "2001:db8::1").ok(),
            Some("https://u:p@[2001:db8::1]:8443/api?x={{s}}#h".to_string())
        );
        assert_eq!(
            build_device_url("http://tpl.local/health", "[2001:db8::2]:8080").ok(),
            Some("http://[2001:db8::2]/health".to_string())
        );
        assert_eq!(
            build_device_url("http://tpl.local/health", "router-1.corp:9090").ok(),
            Some("http://router-1.corp/health".to_string())
        );
        assert!(build_device_url("http://tpl.local/health", "   ").is_err());
        assert!(build_device_url("http://tpl.local/health", ".bad..host").is_err());
        assert_eq!(
            read_device_url_host("https://[::1]:443/a"),
            Some("::1".to_string())
        );
        assert_eq!(read_device_url_host("https://{{host}}/a"), None);

        // assert_device_template_steps across Network Device, Port, Website
        assert!(assert_device_template_steps("Network Device", None).is_err());
        assert!(assert_device_template_steps(
            "Network Device",
            Some(&json!({ "monitorStepsInstanceArray": [{}] }))
        )
        .is_err());
        assert!(assert_device_template_steps("Ping", None).is_err());
        assert!(assert_device_template_steps(
            "Port",
            Some(&json!({ "monitorStepsInstanceArray": [{}] }))
        )
        .is_err());
        assert!(assert_device_template_steps(
            "Port",
            Some(&json!({ "monitorStepsInstanceArray": [{ "monitorDestinationPort": { "value": 443 } }] }))
        ).is_ok());
        assert!(assert_device_template_steps(
            "Website",
            Some(&json!({ "monitorStepsInstanceArray": [{ "monitorDestination": "https://example.com/ok" }] }))
        ).is_ok());

        // keep_device_target_address (URL and non-URL) + retarget_device_monitor_steps
        let url_tpl = json!({
            "monitorStepsInstanceArray": [{
                "monitorDestination": { "_type": "URL", "value": "https://tpl.local:8443/status" }
            }]
        });
        let url_cur = json!({
            "monitorStepsInstanceArray": [{
                "monitorDestination": "https://10.0.0.9:8443/status"
            }]
        });
        let kept_url =
            keep_device_target_address(Some(&url_tpl), Some(&url_cur), Some("Website")).ok();
        assert_eq!(
            kept_url
                .as_ref()
                .map(|v| &v["monitorStepsInstanceArray"][0]["monitorDestination"]["value"]),
            Some(&json!("https://10.0.0.9:8443/status"))
        );
        assert!(keep_device_target_address(Some(&url_tpl), None, Some("Website")).is_err());
        assert!(keep_device_target_address(None, Some(&url_cur), Some("Website")).is_err());

        let ip_tpl = json!({ "monitorStepsInstanceArray": [{ "monitorDestination": "1.2.3.4" }] });
        let ip_cur = json!({ "monitorStepsInstanceArray": [{ "monitorDestination": { "hostname": "sw-1.lan" } }] });
        assert!(keep_device_target_address(Some(&ip_tpl), Some(&ip_cur), Some("Ping")).is_ok());
        assert!(keep_device_target_address(Some(&ip_tpl), None, Some("Ping")).is_err());

        assert!(retarget_device_monitor_steps(None, "Ping", "10.0.0.1").is_err());
        assert!(retarget_device_monitor_steps(Some(&ip_tpl), "Ping", "   ").is_err());
        assert!(retarget_device_monitor_steps(Some(&ip_tpl), "IP", "router.example.com").is_err());
        assert!(retarget_device_monitor_steps(Some(&ip_tpl), "Ping", "not a valid host!").is_err());
        let retargeted = retarget_device_monitor_steps(Some(&ip_tpl), "IP", "10.0.0.5").ok();
        assert_eq!(
            retargeted
                .as_ref()
                .map(|v| &v["monitorStepsInstanceArray"][0]["monitorDestination"]["_type"]),
            Some(&json!("IP"))
        );
        assert!(retarget_device_monitor_steps(Some(&url_tpl), "API", "10.0.0.6").is_ok());

        // Custom fields & criteria clearing
        assert!(is_blank_custom_field_value(&Value::Null));
        assert!(is_blank_custom_field_value(&json!("   ")));
        assert!(is_blank_custom_field_value(&json!([])));
        assert!(!is_blank_custom_field_value(&json!(false)));
        assert!(!is_blank_custom_field_value(&json!(0)));
        let tpl_cf = json!({ "blank": " ", "keep": "yes", "zero": 0 });
        assert!(has_template_custom_field_defaults(Some(&tpl_cf)));
        let overlaid =
            overlay_template_custom_fields(Some(&json!({ "existing": 1 })), Some(&tpl_cf));
        assert_eq!(
            overlaid,
            Some(json!({ "existing": 1, "keep": "yes", "zero": 0 }))
        );
        assert_eq!(
            overlay_template_custom_fields(Some(&json!({ "a": 1 })), Some(&json!({ "b": "" }))),
            Some(json!({ "a": 1 }))
        );

        let before = json!({
            "monitorStepsInstanceArray": [{
                "monitorCriteria": {
                    "monitorCriteriaInstanceArray": [
                        {
                            "id": "crit-gone",
                            "incidents": [{ "id": "inc-1", "autoResolveIncident": true }],
                            "alerts": [{ "id": "al-1", "autoResolveAlert": true }]
                        },
                        {
                            "id": "crit-kept",
                            "incidents": [
                                { "id": "inc-removed", "autoResolveIncident": true },
                                { "id": "", "autoResolveIncident": true }
                            ],
                            "alerts": [{ "id": "al-removed", "autoResolveAlert": true }]
                        }
                    ]
                }
            }]
        });
        let after = json!({
            "monitorStepsInstanceArray": [{
                "monitorCriteria": {
                    "monitorCriteriaInstanceArray": [
                        { "id": "crit-kept", "incidents": [], "alerts": [] }
                    ]
                }
            }]
        });
        assert!(has_monitor_criteria(Some(&before)));
        let cleared = clear_monitor_criteria(&before);
        assert!(!has_monitor_criteria(Some(&cleared)));

        let rem_c = auto_resolve_templates_of_criteria_removed(Some(&before), Some(&after));
        assert!(rem_c.matches_incident(Some("crit-gone"), Some("inc-1")));
        assert!(rem_c.matches_incident(Some("crit-gone"), None));
        assert!(!rem_c.matches_incident(None, Some("inc-1")));
        assert!(rem_c.matches_alert(Some("crit-gone")));
        assert!(!rem_c.matches_alert(None));

        let rem_t = auto_resolve_templates_of_templates_removed(Some(&before), Some(&after));
        assert!(rem_t.matches_incident(Some("crit-kept"), Some("inc-removed")));
        assert!(rem_t.matches_incident(Some("crit-kept"), None));
        assert!(rem_t.matches_alert(Some("crit-kept")));

        for because in [
            CriteriaReplacedBecause::LinkedToTemplate,
            CriteriaReplacedBecause::ClearedOnUnlink,
            CriteriaReplacedBecause::SyncedFromTemplate,
            CriteriaReplacedBecause::CriteriaChanged,
        ] {
            for kept in [false, true] {
                for is_inc in [true, false] {
                    let msg = criteria_replaced_root_cause(is_inc, because, "Mon", "Tpl", kept);
                    assert!(msg.contains("Mon"));
                }
            }
        }
    }

    #[test]
    fn template_sync_coverage_push_preserve_retarget_and_edge_cases() {
        // 1. preserve_path edge cases (empty path, missing nested child, remove missing leaf)
        let mut target = Map::from_iter([("a".into(), json!(1))]);
        let source = Map::from_iter([("b".into(), json!({"c": 2}))]);
        preserve_path(&mut target, &source, &[]);
        preserve_path(&mut target, &source, &["missing", "leaf"]);
        preserve_path(&mut target, &source, &["b", "c"]);
        assert_eq!(target["b"]["c"], json!(2));
        preserve_path(&mut target, &source, &["a"]);
        assert!(!target.contains_key("a"));

        // 2. build_synced_monitor_steps error paths & single-step fallback
        assert!(build_synced_monitor_steps(None, None, "Website").is_err());
        assert!(build_synced_monitor_steps(Some(&json!(42)), None, "Website").is_err());
        assert!(build_synced_monitor_steps(Some(&json!({})), None, "Website").is_err());
        let tpl_steps = json!({
            "monitorStepsInstanceArray": [{
                "id": "s1",
                "monitorDestination": "https://tpl.example/health",
                "doNotSyncFields": ["monitorDestination"]
            }]
        });
        let cur_steps = json!({
            "monitorStepsInstanceArray": [{
                "id": "s2",
                "monitorDestination": "https://cur.example/health"
            }]
        });
        let synced = build_synced_monitor_steps(Some(&tpl_steps), Some(&cur_steps), "Website");
        assert!(synced.is_ok());
        // Duplicate step ids or empty current -> STEP_MATCH_FAILED_REFUSAL
        assert!(build_synced_monitor_steps(
            Some(&tpl_steps),
            Some(&json!({"monitorStepsInstanceArray": []})),
            "Website"
        )
        .is_err());

        // 3. read_step_url_text, is_non_empty_destination, keep_device_target_address (URL & non-URL + errors)
        assert!(read_step_url_text(&json!({"monitorDestination": "not-a-url"})).is_none());
        assert_eq!(
            read_step_url_text(
                &json!({"monitorDestination": {"_type": "URL", "value": "https://a.example/x"}})
            )
            .as_deref(),
            Some("https://a.example/x")
        );
        assert!(!is_non_empty_destination(&json!(123)));
        assert!(is_non_empty_destination(&json!({"hostname": "sw-1.local"})));

        let tpl_url_steps = json!({
            "monitorStepsInstanceArray": [{
                "monitorDestination": {"_type": "URL", "value": "https://template.example:8443/status"}
            }]
        });
        let cur_url_steps = json!({
            "monitorStepsInstanceArray": [{
                "monitorDestination": "https://10.0.0.5:8443/old"
            }]
        });
        assert!(
            keep_device_target_address(Some(&tpl_url_steps), Some(&cur_url_steps), None).is_ok()
        );
        assert!(keep_device_target_address(
            Some(&tpl_url_steps),
            Some(&json!({"monitorStepsInstanceArray": []})),
            Some("Website")
        )
        .is_err());
        assert!(keep_device_target_address(None, Some(&cur_url_steps), Some("Website")).is_err());
        assert!(keep_device_target_address(
            Some(&json!({"monitorStepsInstanceArray": []})),
            Some(&cur_url_steps),
            Some("Website")
        )
        .is_err());

        let tpl_ping = json!({
            "monitorStepsInstanceArray": [{"monitorDestination": "1.1.1.1"}]
        });
        let cur_ping = json!({
            "monitorStepsInstanceArray": [{"monitorDestination": {"_type": "IP", "value": "10.0.0.9"}}]
        });
        assert!(keep_device_target_address(Some(&tpl_ping), Some(&cur_ping), Some("Ping")).is_ok());
        assert!(keep_device_target_address(
            Some(&tpl_ping),
            Some(&json!({"monitorStepsInstanceArray": []})),
            Some("Ping")
        )
        .is_err());
        assert!(keep_device_target_address(None, Some(&cur_ping), Some("Ping")).is_err());
        assert!(keep_device_target_address(
            Some(&json!({"monitorStepsInstanceArray": []})),
            Some(&cur_ping),
            Some("Ping")
        )
        .is_err());

        // 4. retarget_device_monitor_steps & clear_monitor_criteria (missing monitorCriteria branch) & custom field helpers
        assert!(retarget_device_monitor_steps(None, "Ping", "10.0.0.1").is_err());
        assert!(retarget_device_monitor_steps(Some(&tpl_ping), "Ping", "  ").is_err());
        assert!(
            retarget_device_monitor_steps(Some(&tpl_ping), "IP", "router.example.com").is_err()
        );
        assert!(retarget_device_monitor_steps(Some(&tpl_ping), "Ping", "bad host!!").is_err());
        assert!(retarget_device_monitor_steps(Some(&tpl_ping), "Ping", "10.0.0.1").is_ok());
        assert!(
            retarget_device_monitor_steps(Some(&tpl_ping), "Ping", "router.example.com").is_ok()
        );
        assert!(retarget_device_monitor_steps(
            Some(&tpl_url_steps),
            "Website",
            "router.example.com"
        )
        .is_ok());

        let cleared_missing = clear_monitor_criteria(&json!({
            "monitorStepsInstanceArray": [{"id": "s1"}]
        }));
        assert!(!has_monitor_criteria(Some(&cleared_missing)));
        assert!(is_blank_custom_field_value(&Value::Null));
        assert!(is_blank_custom_field_value(&json!("  ")));
        assert!(is_blank_custom_field_value(&json!([])));
        assert!(!is_blank_custom_field_value(&json!(false)));
        assert!(!is_blank_custom_field_value(&json!(0)));
        assert!(!has_template_custom_field_defaults(None));
        assert!(overlay_template_custom_fields(Some(&json!({"a": 1})), None).is_some());
        let merged = overlay_template_custom_fields(
            Some(&json!({"a": 1})),
            Some(&json!({"b": "ok", "blank": " "})),
        );
        assert_eq!(merged.as_ref().and_then(|v| v.get("b")), Some(&json!("ok")));
    }
}
