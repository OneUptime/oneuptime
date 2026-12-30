//! Unisphere for PowerMax HTTP client, pagination, and error classification.

use super::*;

#[derive(Debug)]
pub(super) enum UnisphereError {
    Http {
        status: u16,
        path: String,
        server_message: String,
    },
    NotRestApi(String),
    Transport(StorageArrayTransportError),
    Collection(ClassifiedStorageArrayError),
}

impl UnisphereError {
    pub(super) fn is_status(&self, statuses: &[u16]) -> bool {
        matches!(self, Self::Http { status, .. } if statuses.contains(status))
    }

    pub(super) fn is_fatal(&self) -> bool {
        match self {
            Self::Http { status, .. } => *status == 401,
            Self::NotRestApi(_) => false,
            Self::Transport(_) | Self::Collection(_) => true,
        }
    }

    pub(super) fn describe(&self) -> String {
        match self {
            Self::Http {
                status,
                server_message,
                ..
            } => {
                if server_message.is_empty() {
                    format!("HTTP {status}")
                } else {
                    server_message.clone()
                }
            }
            Self::NotRestApi(msg) => msg.clone(),
            Self::Transport(err) => format!("{err:?}"),
            Self::Collection(err) => err.message.clone(),
        }
    }

    pub(super) fn classify(
        self,
        address: Option<&StorageArrayAddress>,
        raw_address: &str,
        username: &str,
    ) -> ClassifiedStorageArrayError {
        let host = address.map(|a| a.host.as_str()).unwrap_or(raw_address);
        let port = address
            .map(|a| a.port)
            .unwrap_or(POWERMAX_ADDRESS_SHAPE.default_port);
        let where_str = format!("{host}:{port}");
        match self {
            Self::Collection(err) => err,
            Self::Http {
                status,
                path,
                server_message,
            } => {
                if status == 401 {
                    ClassifiedStorageArrayError::new(
                        StorageArrayCollectionErrorCode::InvalidLogin,
                        format!(
                            "Unisphere at {where_str} refused the login for {username}: the user name or password is wrong, or the account is locked."
                        ),
                    )
                } else if status == 403 {
                    let clean_path = path.split('?').next().unwrap_or(&path);
                    ClassifiedStorageArrayError::new(
                        StorageArrayCollectionErrorCode::MissingRole,
                        format!(
                            "{username} may not read what Unisphere was asked ({clean_path}). Give the user the Monitor role (and PerfMonitor for performance)."
                        ),
                    )
                } else {
                    let detail = if server_message.is_empty() {
                        format!("HTTP {status}")
                    } else {
                        server_message
                    };
                    ClassifiedStorageArrayError::new(
                        StorageArrayCollectionErrorCode::ApiError,
                        format!("Unisphere at {where_str} answered with an error: {detail}"),
                    )
                }
            }
            Self::NotRestApi(msg) => ClassifiedStorageArrayError::new(
                StorageArrayCollectionErrorCode::NotManagementServer,
                format!("{msg} Enter the address and port you open Unisphere for PowerMax at."),
            ),
            Self::Transport(err) => classify_transport_error(
                err,
                StorageArrayErrorContext {
                    host,
                    port,
                    username,
                    server_name: SERVER_SHORT_NAME,
                },
            ),
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct UnisphereVersion {
    pub(super) version: String,
    pub(super) api_version: String,
    pub(super) supported_api_versions: Vec<String>,
}

#[derive(Debug, Clone)]
pub(super) struct UnispherePage {
    pub(super) items: Vec<JsonObj>,
    pub(super) total: usize,
    pub(super) is_truncated: bool,
}

#[derive(Debug, Clone)]
pub(super) struct UnispherePerfInstance {
    pub(super) id: String,
    pub(super) metrics: HashMap<String, f64>,
    pub(super) timestamp_ms: Option<i64>,
}

#[derive(Debug, Clone)]
pub(super) struct UnisphereTimedPoint {
    pub(super) timestamp_ms: i64,
    pub(super) metrics: HashMap<String, f64>,
}

fn to_query_string(pairs: &[(&str, String)]) -> String {
    let mut parts = Vec::new();
    for (key, value) in pairs {
        if value.is_empty() {
            continue;
        }
        let encoded_val = encode_uri_component(value)
            .replace("%2C", ",")
            .replace("%3B", ";")
            .replace("%28", "(")
            .replace("%29", ")");
        parts.push(format!("{}={encoded_val}", encode_uri_component(key)));
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!("?{}", parts.join("&"))
    }
}

fn is_api_version_digits(s: &str) -> bool {
    (2..=3).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit())
}

pub fn read_api_version_number(value: &str) -> Option<u32> {
    let text = value.trim();
    if text.is_empty() {
        return None;
    }
    if is_api_version_digits(text) {
        return text.parse::<u32>().ok();
    }
    let stripped = if text.as_bytes().first().is_some_and(u8::is_ascii_alphabetic) {
        &text[1..]
    } else {
        text
    };
    let mut parts = stripped.split('.');
    let major = parts.next()?;
    let minor = parts.next()?;
    if major.is_empty()
        || minor.is_empty()
        || !major.bytes().all(|b| b.is_ascii_digit())
        || !minor.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    format!("{major}{minor}").parse::<u32>().ok()
}

pub(super) struct UnisphereClient {
    transport: Arc<dyn StorageArrayTransport>,
    authorization: String,
    user_agent: String,
    api_version: String,
}

impl UnisphereClient {
    pub(super) fn new(
        transport: Arc<dyn StorageArrayTransport>,
        username: &str,
        password: &str,
        scope_version: &str,
    ) -> Self {
        let auth = format!(
            "Basic {}",
            STANDARD.encode(format!("{username}:{password}").as_bytes())
        );
        Self {
            transport,
            authorization: auth,
            user_agent: storage_array_user_agent(scope_version),
            api_version: "101".to_string(),
        }
    }

    pub(super) fn set_api_version(&mut self, ver: u32) {
        self.api_version = ver.to_string();
    }

    pub(super) fn api_version_num(&self) -> u32 {
        self.api_version.parse::<u32>().unwrap_or(0)
    }

    pub(super) fn headers(&self, has_body: bool) -> BTreeMap<String, String> {
        let mut h = BTreeMap::new();
        h.insert("Authorization".to_string(), self.authorization.clone());
        h.insert("Accept".to_string(), "application/json".to_string());
        h.insert("User-Agent".to_string(), self.user_agent.clone());
        h.insert(
            "Application-Type".to_string(),
            UNISPHERE_APPLICATION_TYPE.to_string(),
        );
        if has_body {
            h.insert("Content-Type".to_string(), "application/json".to_string());
        }
        h
    }

    pub(super) fn parse(
        path: &str,
        resp: StorageArrayHttpResponse,
    ) -> Result<Value, UnisphereError> {
        let body = resp.body;
        if !(200..=299).contains(&resp.status) {
            let mut server_message = String::new();
            if let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(&body) {
                if let Some(msg) = json_to_text(obj.get("message")) {
                    server_message = msg;
                }
            }
            return Err(UnisphereError::Http {
                status: resp.status,
                path: path.to_string(),
                server_message: server_message.chars().take(300).collect(),
            });
        }
        if body.trim().is_empty() {
            return Ok(Value::Object(Map::new()));
        }
        serde_json::from_str(&body).map_err(|_| {
            let clean = path.split('?').next().unwrap_or(path);
            UnisphereError::NotRestApi(format!(
                "{clean} did not answer as Unisphere's REST API: its answer is not JSON."
            ))
        })
    }

    pub(super) async fn get(&self, path: &str) -> Result<Value, UnisphereError> {
        let resp = self
            .transport
            .send(StorageArrayHttpRequest {
                method: "GET".to_string(),
                path: path.to_string(),
                headers: self.headers(false),
                body: None,
            })
            .await
            .map_err(UnisphereError::Transport)?;
        Self::parse(path, resp)
    }

    pub(super) async fn post(&self, path: &str, body: &Value) -> Result<Value, UnisphereError> {
        let resp = self
            .transport
            .send(StorageArrayHttpRequest {
                method: "POST".to_string(),
                path: path.to_string(),
                headers: self.headers(true),
                body: Some(body.to_string()),
            })
            .await
            .map_err(UnisphereError::Transport)?;
        Self::parse(path, resp)
    }

    pub(super) fn classic(&self, suffix: &str) -> String {
        format!("{UNISPHERE_REST_BASE}/{}{suffix}", self.api_version)
    }

    pub(super) fn as_obj(val: Value) -> JsonObj {
        match val {
            Value::Object(map) => map,
            _ => Map::new(),
        }
    }

    pub(super) fn text_list(val: Option<&Value>) -> Vec<String> {
        val.and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| json_to_text(Some(v)))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    }

    pub(super) async fn get_version(&self) -> Result<UnisphereVersion, UnisphereError> {
        let path = format!("{UNISPHERE_REST_BASE}/version");
        let val = self.get(&path).await?;
        let obj = match val {
            Value::Object(m) => m,
            _ => {
                return Err(UnisphereError::NotRestApi(format!(
                    "{path} did not answer as Unisphere's REST API: it names no version."
                )));
            }
        };
        let Some(version) = json_to_text(obj.get("version")) else {
            return Err(UnisphereError::NotRestApi(format!(
                "{path} did not answer as Unisphere's REST API: it names no version."
            )));
        };
        let api_version = json_to_text(obj.get("api_version")).unwrap_or_else(|| {
            read_api_version_number(&version)
                .map(|n| n.to_string())
                .unwrap_or_default()
        });
        let supported: Vec<String> = Self::text_list(obj.get("supported_api_versions"))
            .into_iter()
            .filter(|s| is_api_version_digits(s))
            .collect();
        let supported_api_versions = if supported.is_empty() {
            vec![api_version.clone()]
        } else {
            supported
        };
        Ok(UnisphereVersion {
            version,
            api_version,
            supported_api_versions,
        })
    }

    pub(super) async fn list_array_ids(&self) -> Result<Vec<String>, UnisphereError> {
        let obj = Self::as_obj(self.get(&self.classic("/system/symmetrix")).await?);
        let list = obj.get("symmetrixId").or_else(|| obj.get("symmetrixIds"));
        Ok(Self::text_list(list))
    }

    pub(super) async fn get_system_array(&self, sym_id: &str) -> Result<JsonObj, UnisphereError> {
        let path = self.classic(&format!(
            "/system/symmetrix/{}",
            encode_uri_component(sym_id)
        ));
        Ok(Self::as_obj(self.get(&path).await?))
    }

    pub(super) async fn get_provisioning_array(
        &self,
        sym_id: &str,
    ) -> Result<JsonObj, UnisphereError> {
        let path = self.classic(&format!(
            "/sloprovisioning/symmetrix/{}",
            encode_uri_component(sym_id)
        ));
        Ok(Self::as_obj(self.get(&path).await?))
    }

    pub(super) async fn get_health(&self, sym_id: &str) -> Result<JsonObj, UnisphereError> {
        let path = self.classic(&format!(
            "/system/symmetrix/{}/health",
            encode_uri_component(sym_id)
        ));
        Ok(Self::as_obj(self.get(&path).await?))
    }

    pub(super) async fn list_srp_ids(&self, sym_id: &str) -> Result<Vec<String>, UnisphereError> {
        let path = self.classic(&format!(
            "/sloprovisioning/symmetrix/{}/srp",
            encode_uri_component(sym_id)
        ));
        let obj = Self::as_obj(self.get(&path).await?);
        Ok(Self::text_list(obj.get("srpId")))
    }

    pub(super) async fn get_srp(
        &self,
        sym_id: &str,
        srp_id: &str,
    ) -> Result<JsonObj, UnisphereError> {
        let path = self.classic(&format!(
            "/sloprovisioning/symmetrix/{}/srp/{}",
            encode_uri_component(sym_id),
            encode_uri_component(srp_id)
        ));
        Ok(Self::as_obj(self.get(&path).await?))
    }

    pub(super) async fn list_open_alert_ids(
        &self,
        sym_id: &str,
        severity: &str,
    ) -> Result<Vec<String>, UnisphereError> {
        let qs = to_query_string(&[
            ("acknowledged", "false".to_string()),
            ("severity", severity.to_string()),
        ]);
        let path = format!(
            "{}{qs}",
            self.classic(&format!(
                "/system/symmetrix/{}/alert",
                encode_uri_component(sym_id)
            ))
        );
        let obj = Self::as_obj(self.get(&path).await?);
        Ok(Self::text_list(obj.get("alertId")))
    }

    pub(super) async fn get_alert(
        &self,
        sym_id: &str,
        alert_id: &str,
    ) -> Result<JsonObj, UnisphereError> {
        let path = self.classic(&format!(
            "/system/symmetrix/{}/alert/{}",
            encode_uri_component(sym_id),
            encode_uri_component(alert_id)
        ));
        Ok(Self::as_obj(self.get(&path).await?))
    }

    pub(super) async fn list_director_ids(
        &self,
        sym_id: &str,
    ) -> Result<Vec<String>, UnisphereError> {
        let path = self.classic(&format!(
            "/system/symmetrix/{}/director",
            encode_uri_component(sym_id)
        ));
        let obj = Self::as_obj(self.get(&path).await?);
        Ok(Self::text_list(obj.get("directorId")))
    }

    pub(super) async fn get_director(
        &self,
        sym_id: &str,
        director_id: &str,
    ) -> Result<JsonObj, UnisphereError> {
        let path = self.classic(&format!(
            "/system/symmetrix/{}/director/{}",
            encode_uri_component(sym_id),
            encode_uri_component(director_id)
        ));
        Ok(Self::as_obj(self.get(&path).await?))
    }

    pub(super) async fn get_registration_details(
        &self,
        sym_id: &str,
    ) -> Result<Option<JsonObj>, UnisphereError> {
        let path = format!(
            "{UNISPHERE_REST_BASE}/performance/Array/registrationdetails/{}",
            encode_uri_component(sym_id)
        );
        let obj = Self::as_obj(self.get(&path).await?);
        Ok(obj
            .get("registrationDetailsInfo")
            .and_then(Value::as_array)
            .and_then(|arr| arr.first())
            .and_then(Value::as_object)
            .cloned())
    }

    pub(super) async fn list_performance_categories(
        &self,
        sym_id: &str,
    ) -> Result<Vec<String>, UnisphereError> {
        let path = format!(
            "{UNISPHERE_ENHANCED_BASE}/systems/{}/performance-categories",
            encode_uri_component(sym_id)
        );
        let obj = Self::as_obj(self.get(&path).await?);
        let list = obj
            .get("performance_categories")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|e| {
                        e.as_object()
                            .and_then(|m| json_to_text(m.get("id")))
                            .or_else(|| json_to_text(Some(e)))
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(list)
    }

    pub(super) async fn get_performance_category(
        &self,
        sym_id: &str,
        category: &str,
    ) -> Result<Vec<UnispherePerfInstance>, UnisphereError> {
        let path = format!(
            "{UNISPHERE_ENHANCED_BASE}/systems/{}/performance-categories/{}",
            encode_uri_component(sym_id),
            encode_uri_component(category)
        );
        let obj = Self::as_obj(self.get(&path).await?);
        let mut result = Vec::new();
        for inst in obj
            .get("metric_instances")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let Some(inst_obj) = inst.as_object() else {
                continue;
            };
            let Some(id) = json_to_text(inst_obj.get("id")) else {
                continue;
            };
            let mut newest: Option<&JsonObj> = None;
            let mut newest_time: i64 = -1;
            for sample in inst_obj
                .get("metrics")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let Some(s_obj) = sample.as_object() else {
                    continue;
                };
                let t = json_to_f64(s_obj.get("timestamp")).unwrap_or(0.0) as i64;
                if t >= newest_time {
                    newest_time = t;
                    newest = Some(s_obj);
                }
            }
            let Some(newest_obj) = newest else {
                continue;
            };
            let mut metrics = HashMap::new();
            for (k, v) in newest_obj {
                if k == "timestamp" {
                    continue;
                }
                if let Some(n) = json_to_f64(Some(v)) {
                    metrics.insert(k.clone(), n);
                }
            }
            result.push(UnispherePerfInstance {
                id,
                metrics,
                timestamp_ms: (newest_time > 0).then_some(newest_time),
            });
        }
        Ok(result)
    }

    pub(super) async fn list_realtime_metrics(
        &self,
        sym_id: &str,
        category: &str,
    ) -> Result<Vec<String>, UnisphereError> {
        let path = format!(
            "{UNISPHERE_REST_BASE}/performance/realtime/help/{}/{}/metrics",
            encode_uri_component(sym_id),
            encode_uri_component(category)
        );
        let obj = Self::as_obj(self.get(&path).await?);
        Ok(Self::text_list(obj.get("metricName")))
    }

    pub(super) fn read_points(val: Option<&Value>) -> Vec<UnisphereTimedPoint> {
        let mut points = Vec::new();
        for sample in val.and_then(Value::as_array).into_iter().flatten() {
            let Some(obj) = sample.as_object() else {
                continue;
            };
            let Some(ts) = json_to_f64(obj.get("timestamp")).filter(|t| *t > 0.0) else {
                continue;
            };
            let mut metrics = HashMap::new();
            for (k, v) in obj {
                if k == "timestamp" {
                    continue;
                }
                if let Some(n) = json_to_f64(Some(v)) {
                    metrics.insert(k.clone(), n);
                }
            }
            points.push(UnisphereTimedPoint {
                timestamp_ms: ts as i64,
                metrics,
            });
        }
        points.sort_by_key(|p| p.timestamp_ms);
        points
    }

    pub(super) async fn get_realtime_sg_metrics(
        &self,
        sym_id: &str,
        sg_id: &str,
        start_ms: i64,
        end_ms: i64,
        metrics: &[String],
    ) -> Result<Vec<UnisphereTimedPoint>, UnisphereError> {
        let path = format!("{UNISPHERE_REST_BASE}/performance/realtime/metrics");
        let body = self
            .post(
                &path,
                &json!({
                    "symmetrixId": sym_id,
                    "category": "StorageGroups",
                    "instanceId": sg_id,
                    "metrics": metrics,
                    "startDate": start_ms,
                    "endDate": end_ms,
                }),
            )
            .await?;
        let results = body.get("resultList").and_then(|r| r.get("result"));
        Ok(Self::read_points(results))
    }

    pub(super) async fn get_volume_metrics(
        &self,
        sym_id: &str,
        sg_ids: &[String],
        start_ms: i64,
        end_ms: i64,
        metrics: &[&str],
    ) -> Result<Vec<(String, Vec<UnisphereTimedPoint>)>, UnisphereError> {
        let path = format!("{UNISPHERE_REST_BASE}/performance/Volume/metrics");
        let body = self
            .post(
                &path,
                &json!({
                    "systemId": sym_id,
                    "commaSeparatedStorageGroupList": sg_ids.join(","),
                    "startDate": start_ms,
                    "endDate": end_ms,
                    "dataFormat": "Average",
                    "metrics": metrics,
                }),
            )
            .await?;
        let mut out = Vec::new();
        for entry in body
            .get("resultList")
            .and_then(|r| r.get("result"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let Some(obj) = entry.as_object() else {
                continue;
            };
            let Some(vol_id) = json_to_text(obj.get("volumeId")) else {
                continue;
            };
            out.push((vol_id, Self::read_points(obj.get("volumeResult"))));
        }
        Ok(out)
    }

    pub(super) async fn list_enhanced(
        &self,
        sym_id: &str,
        object_type: &str,
        select: &[&str],
        filter: Option<&[&str]>,
        page_size: usize,
        max_items: usize,
    ) -> Result<UnispherePage, UnisphereError> {
        let can_page = self.api_version_num() >= UNISPHERE_API_VERSION_WITH_HARDWARE;
        let base = format!(
            "{UNISPHERE_ENHANCED_BASE}/systems/{}/{object_type}",
            encode_uri_component(sym_id)
        );
        let list_key = object_type.replace('-', "_");
        let mut base_query: Vec<(&str, String)> = vec![("select", select.join(","))];
        if let Some(f) = filter {
            if !f.is_empty() {
                base_query.push(("filter", f.join(",")));
            }
        }
        if can_page {
            base_query.push(("limit", page_size.to_string()));
            base_query.push(("expiration_delay_secs", "60".to_string()));
        }

        let mut items: Vec<JsonObj> = Vec::new();
        let mut total: Option<usize> = None;
        let mut path = format!("{base}{}", to_query_string(&base_query));
        let mut pages = 0usize;

        loop {
            pages += 1;
            let obj = Self::as_obj(self.get(&path).await?);
            let list_val = obj
                .get(&list_key)
                .or_else(|| obj.get("results"))
                .or_else(|| {
                    obj.iter()
                        .find(|(k, v)| k.as_str() != "paging" && v.is_array())
                        .map(|(_, v)| v)
                });
            for entry in list_val.and_then(Value::as_array).into_iter().flatten() {
                if let Some(m) = entry.as_object() {
                    items.push(m.clone());
                }
            }

            let paging = obj.get("paging").and_then(Value::as_object);
            if let Some(p) = paging {
                if let Some(t) = json_to_f64(p.get("total_instances")).filter(|n| *n >= 0.0) {
                    total = Some(t as usize);
                }
            }

            if items.len() >= max_items {
                items.truncate(max_items);
                let total_out = total.unwrap_or(items.len());
                return Ok(UnispherePage {
                    items,
                    total: total_out,
                    is_truncated: true,
                });
            }

            let resume_token = paging.and_then(|p| json_to_text(p.get("resume_token")));
            let remaining = paging.and_then(|p| json_to_f64(p.get("remaining_instances")));
            if !can_page || resume_token.is_none() || remaining == Some(0.0) || pages > 1_000 {
                break;
            }

            let next = paging.and_then(|p| json_to_text(p.get("next")));
            if let Some(n) = next.as_ref().filter(|n| n.starts_with("/rest/")) {
                path = format!("/univmax{n}");
            } else if let Some(n) = next.filter(|n| n.starts_with("/univmax/")) {
                path = n;
            } else if let Some(tok) = resume_token {
                let mut next_q = base_query.clone();
                next_q.push(("resume_token", tok));
                path = format!("{base}{}", to_query_string(&next_q));
            } else {
                break;
            }
        }

        let total_out = total.unwrap_or(0).max(items.len());
        Ok(UnispherePage {
            items,
            total: total_out,
            is_truncated: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unisphere_error_classify_describe_and_fatal_cover_every_variant() {
        let addr = StorageArrayAddress {
            url: "https://uni.lab:8443".into(),
            host: "uni.lab".into(),
            port: 8443,
            is_ip_address: false,
        };

        let e_col = UnisphereError::Collection(ClassifiedStorageArrayError::new(
            StorageArrayCollectionErrorCode::NoArrays,
            "none",
        ));
        assert_eq!(e_col.describe(), "none");
        assert!(e_col.is_fatal());
        assert_eq!(
            e_col.classify(Some(&addr), "uni.lab", "ops").code,
            StorageArrayCollectionErrorCode::NoArrays
        );

        let e_401 = UnisphereError::Http {
            status: 401,
            path: "/v1/systems".into(),
            server_message: "bad".into(),
        };
        assert!(e_401.is_fatal());
        assert!(e_401.is_status(&[401]));
        assert_eq!(
            e_401.classify(Some(&addr), "uni.lab", "ops").code,
            StorageArrayCollectionErrorCode::InvalidLogin
        );

        let e_403 = UnisphereError::Http {
            status: 403,
            path: "/v1/systems?select=id".into(),
            server_message: "denied".into(),
        };
        assert!(!e_403.is_fatal());
        let c403 = e_403.classify(Some(&addr), "uni.lab", "ops");
        assert_eq!(c403.code, StorageArrayCollectionErrorCode::MissingRole);
        assert!(c403.message.contains("/v1/systems"));

        let e_500 = UnisphereError::Http {
            status: 500,
            path: "/v1/systems".into(),
            server_message: "boom".into(),
        };
        assert_eq!(
            e_500.classify(Some(&addr), "uni.lab", "ops").code,
            StorageArrayCollectionErrorCode::ApiError
        );

        let e_502 = UnisphereError::Http {
            status: 502,
            path: "/v1/systems".into(),
            server_message: String::new(),
        };
        assert!(e_502
            .classify(None, "uni.lab", "ops")
            .message
            .contains("HTTP 502"));

        let e_not = UnisphereError::NotRestApi("html page".into());
        assert!(!e_not.is_fatal());
        assert_eq!(
            e_not.classify(Some(&addr), "uni.lab", "ops").code,
            StorageArrayCollectionErrorCode::NotManagementServer
        );

        let e_tr =
            UnisphereError::Transport(StorageArrayTransportError::RequestTimedOut("slow".into()));
        assert!(e_tr.is_fatal());
        assert_eq!(
            e_tr.classify(Some(&addr), "uni.lab", "ops").code,
            StorageArrayCollectionErrorCode::TimedOut
        );
    }
}
