//! Cloudflare REST API client, payload parsers, and error classifier.

use super::*;
use crate::security_data_hooks::security_block_rules::Action;
use http::Method;
use ou_security_connectors::cloudflare::blocking::{is_busy_error_message, is_limit_error_message};
use ou_security_connectors::transport::{ConnectorTransport, HttpRequest, HttpResponse};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::Arc;

const MAX_LIST_ITEM_PAGES: usize = 100;

// ============================================================================
// Cloudflare REST Client for Blocking
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CfErrorKind {
    MissingPermission,
    NotFound,
    LimitReached,
    Busy,
    RateLimited,
    BadRequest,
    Other,
}

#[derive(Debug, Clone)]
pub(super) struct CfApiError {
    pub(super) kind: CfErrorKind,
    pub(super) message: String,
}

#[derive(Debug, Clone)]
pub(super) struct CfZone {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) status: String,
    pub(super) plan_legacy_id: String,
}

#[derive(Debug, Clone)]
pub(super) struct CfList {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) description: String,
    pub(super) num_items: usize,
}

#[derive(Debug, Clone)]
pub(super) struct CfListItem {
    pub(super) id: String,
    pub(super) ip: String,
    pub(super) comment: String,
}

#[derive(Debug, Clone)]
pub(super) struct CfRule {
    pub(super) id: String,
    pub(super) r#ref: String,
    pub(super) action: String,
    pub(super) expression: String,
    pub(super) enabled: bool,
}

#[derive(Debug, Clone)]
pub(super) struct CfRuleset {
    pub(super) id: String,
    pub(super) rules: Vec<CfRule>,
}

#[derive(Debug, Clone)]
pub(super) struct CfAccessRule {
    pub(super) id: String,
    pub(super) mode: String,
    pub(super) target: String,
    pub(super) value: String,
    pub(super) notes: String,
}

#[derive(Debug, Clone)]
pub(super) struct CfBulkOperation {
    pub(super) status: String,
    pub(super) error: String,
}

pub(super) struct CloudflareBlockingClient {
    pub(super) base_url: String,
    pub(super) api_token: String,
    pub(super) transport: Arc<dyn ConnectorTransport>,
}

impl std::fmt::Debug for CloudflareBlockingClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CloudflareBlockingClient")
            .field("base_url", &self.base_url)
            .finish_non_exhaustive()
    }
}

impl CloudflareBlockingClient {
    pub(super) fn new(api_token: String, transport: Arc<dyn ConnectorTransport>) -> Self {
        Self {
            base_url: DEFAULT_API_BASE.to_string(),
            api_token,
            transport,
        }
    }

    pub(super) fn account_url(&self, account_id: &str, path: &str) -> String {
        let enc: String = url::form_urlencoded::byte_serialize(account_id.as_bytes()).collect();
        format!("{}/accounts/{enc}{path}", self.base_url)
    }

    pub(super) fn zone_url(&self, zone_id: &str, path: &str) -> String {
        let enc: String = url::form_urlencoded::byte_serialize(zone_id.as_bytes()).collect();
        format!("{}/zones/{enc}{path}", self.base_url)
    }

    pub(super) async fn rest(
        &self,
        method: Method,
        url: String,
        step: &str,
        body: Option<Value>,
    ) -> Result<Value, CfApiError> {
        let mut req = HttpRequest::new(method, url, REQUEST_TIMEOUT)
            .header("Authorization", format!("Bearer {}", self.api_token))
            .header("Accept", "application/json");
        if let Some(b) = body {
            req = req.json(b.to_string());
        }
        let resp = self.transport.send(req).await.map_err(|e| CfApiError {
            kind: CfErrorKind::Other,
            message: format!("{step} did not complete: {e}"),
        })?;
        let parsed: Option<Value> = serde_json::from_str(&resp.body_text).ok();
        if resp.is_success() {
            let Some(json_val) = parsed.filter(Value::is_object) else {
                return Err(CfApiError {
                    kind: CfErrorKind::Other,
                    message: format!("{step} returned an unrecognized response."),
                });
            };
            if json_val.get("success") == Some(&Value::Bool(false)) {
                return Err(classify_cf_error(step, &resp, Some(&json_val)));
            }
            return Ok(json_val);
        }
        Err(classify_cf_error(step, &resp, parsed.as_ref()))
    }

    pub(super) async fn list_zones(&self, account_id: &str) -> Result<Vec<CfZone>, CfApiError> {
        let mut zones = Vec::new();
        let mut page = 1_u64;
        let mut total_pages = 1_u64;
        while page <= total_pages && page <= MAX_ZONE_PAGES {
            let query = url::form_urlencoded::Serializer::new(String::new())
                .append_pair("page", &page.to_string())
                .append_pair("per_page", "50")
                .append_pair("order", "name")
                .append_pair("direction", "asc")
                .append_pair("account.id", account_id)
                .finish();
            let body = self
                .rest(
                    Method::GET,
                    format!("{}/zones?{query}", self.base_url),
                    "Cloudflare zones request",
                    None,
                )
                .await?;
            let Some(arr) = body.get("result").and_then(Value::as_array) else {
                return Err(CfApiError {
                    kind: CfErrorKind::Other,
                    message: "Cloudflare zones request returned an unrecognized response."
                        .to_string(),
                });
            };
            for z in arr {
                let id = z.get("id").and_then(Value::as_str).unwrap_or("").trim();
                let name = z.get("name").and_then(Value::as_str).unwrap_or("").trim();
                if id.is_empty() || name.is_empty() {
                    continue;
                }
                zones.push(CfZone {
                    id: id.to_string(),
                    name: name.to_string(),
                    status: z
                        .get("status")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_lowercase(),
                    plan_legacy_id: z
                        .get("plan")
                        .and_then(|p| p.get("legacy_id"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_lowercase(),
                });
            }
            total_pages = body
                .get("result_info")
                .and_then(|i| i.get("total_pages"))
                .and_then(Value::as_u64)
                .unwrap_or(1)
                .max(1);
            page += 1;
        }
        Ok(zones)
    }

    pub(super) async fn list_lists(&self, account_id: &str) -> Result<Vec<CfList>, CfApiError> {
        let body = self
            .rest(
                Method::GET,
                self.account_url(account_id, "/rules/lists"),
                "Cloudflare lists request",
                None,
            )
            .await?;
        let Some(arr) = body.get("result").and_then(Value::as_array) else {
            return Err(CfApiError {
                kind: CfErrorKind::Other,
                message: "Cloudflare lists request returned an unrecognized response.".to_string(),
            });
        };
        Ok(arr.iter().filter_map(parse_list).collect())
    }

    pub(super) async fn create_list(
        &self,
        account_id: &str,
        name: &str,
        description: &str,
    ) -> Result<CfList, CfApiError> {
        let body = self
            .rest(
                Method::POST,
                self.account_url(account_id, "/rules/lists"),
                "Cloudflare lists request",
                Some(json!({ "name": name, "kind": "ip", "description": description })),
            )
            .await?;
        body.get("result")
            .and_then(parse_list)
            .ok_or_else(|| CfApiError {
                kind: CfErrorKind::Other,
                message: "Cloudflare lists request returned an unrecognized response.".to_string(),
            })
    }

    pub(super) async fn delete_list(
        &self,
        account_id: &str,
        list_id: &str,
    ) -> Result<(), CfApiError> {
        let enc: String = url::form_urlencoded::byte_serialize(list_id.as_bytes()).collect();
        let _ = self
            .rest(
                Method::DELETE,
                self.account_url(account_id, &format!("/rules/lists/{enc}")),
                "Cloudflare lists request",
                None,
            )
            .await?;
        Ok(())
    }

    pub(super) async fn list_list_items(
        &self,
        account_id: &str,
        list_id: &str,
    ) -> Result<(Vec<CfListItem>, bool), CfApiError> {
        let enc: String = url::form_urlencoded::byte_serialize(list_id.as_bytes()).collect();
        let mut items = Vec::new();
        let mut cursor = String::new();
        let mut pages = 0usize;
        let mut seen_cursors: HashSet<String> = HashSet::new();
        loop {
            pages += 1;
            let query = {
                let mut params = url::form_urlencoded::Serializer::new(String::new());
                params.append_pair("per_page", "500");
                if !cursor.is_empty() {
                    params.append_pair("cursor", &cursor);
                }
                params.finish()
            };
            let body = self
                .rest(
                    Method::GET,
                    self.account_url(account_id, &format!("/rules/lists/{enc}/items?{query}")),
                    "Cloudflare list items request",
                    None,
                )
                .await?;
            let Some(arr) = body.get("result").and_then(Value::as_array) else {
                return Err(CfApiError {
                    kind: CfErrorKind::Other,
                    message: "Cloudflare list items request returned an unrecognized response."
                        .to_string(),
                });
            };
            for val in arr {
                let id = val.get("id").and_then(Value::as_str).unwrap_or("").trim();
                let ip = val.get("ip").and_then(Value::as_str).unwrap_or("").trim();
                if id.is_empty() || ip.is_empty() {
                    continue;
                }
                items.push(CfListItem {
                    id: id.to_string(),
                    ip: ip.to_string(),
                    comment: val
                        .get("comment")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                });
            }
            if items.len() >= CLOUDFLARE_MAX_ITEMS_READ {
                items.truncate(CLOUDFLARE_MAX_ITEMS_READ);
                return Ok((items, true));
            }
            let after = body
                .get("result_info")
                .and_then(|i| i.get("cursors"))
                .and_then(|c| c.get("after"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            if after.is_empty() || arr.is_empty() {
                return Ok((items, false));
            }
            if after == cursor
                || pages >= MAX_LIST_ITEM_PAGES
                || !seen_cursors.insert(after.clone())
            {
                return Ok((items, true));
            }
            cursor = after;
        }
    }

    pub(super) async fn add_list_items(
        &self,
        account_id: &str,
        list_id: &str,
        items: &[(String, String)],
    ) -> Result<String, CfApiError> {
        let enc: String = url::form_urlencoded::byte_serialize(list_id.as_bytes()).collect();
        let payload: Vec<Value> = items
            .iter()
            .map(|(ip, comment)| json!({ "ip": ip, "comment": comment }))
            .collect();
        let body = self
            .rest(
                Method::POST,
                self.account_url(account_id, &format!("/rules/lists/{enc}/items")),
                "Cloudflare list items request",
                Some(Value::Array(payload)),
            )
            .await?;
        read_operation_id(&body)
    }

    pub(super) async fn delete_list_items(
        &self,
        account_id: &str,
        list_id: &str,
        item_ids: &[String],
    ) -> Result<String, CfApiError> {
        let enc: String = url::form_urlencoded::byte_serialize(list_id.as_bytes()).collect();
        let payload: Vec<Value> = item_ids.iter().map(|id| json!({ "id": id })).collect();
        let body = self
            .rest(
                Method::DELETE,
                self.account_url(account_id, &format!("/rules/lists/{enc}/items")),
                "Cloudflare list items request",
                Some(json!({ "items": payload })),
            )
            .await?;
        read_operation_id(&body)
    }

    pub(super) async fn get_bulk_operation(
        &self,
        account_id: &str,
        op_id: &str,
    ) -> Result<CfBulkOperation, CfApiError> {
        let enc: String = url::form_urlencoded::byte_serialize(op_id.as_bytes()).collect();
        let body = self
            .rest(
                Method::GET,
                self.account_url(account_id, &format!("/rules/lists/bulk_operations/{enc}")),
                "Cloudflare list items request",
                None,
            )
            .await?;
        let res = body.get("result").and_then(Value::as_object);
        let status = res
            .and_then(|r| r.get("status"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_lowercase();
        if !matches!(
            status.as_str(),
            "pending" | "running" | "completed" | "failed"
        ) {
            return Err(CfApiError {
                kind: CfErrorKind::Other,
                message: "Cloudflare list items request returned an unrecognized response."
                    .to_string(),
            });
        }
        Ok(CfBulkOperation {
            status,
            error: res
                .and_then(|r| r.get("error"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string(),
        })
    }

    pub(super) async fn get_custom_rules_entrypoint(
        &self,
        zone_id: &str,
    ) -> Result<Option<CfRuleset>, CfApiError> {
        match self
            .rest(
                Method::GET,
                self.zone_url(
                    zone_id,
                    &format!("/rulesets/phases/{CUSTOM_RULES_PHASE}/entrypoint"),
                ),
                "Cloudflare custom rules request",
                None,
            )
            .await
        {
            Ok(body) => Ok(Some(parse_ruleset(&body)?)),
            Err(err) if err.kind == CfErrorKind::NotFound => Ok(None),
            Err(err) => Err(err),
        }
    }

    pub(super) async fn create_custom_rules_entrypoint(
        &self,
        zone_id: &str,
        actions: &[Action],
    ) -> Result<CfRuleset, CfApiError> {
        let rules: Vec<Value> = actions.iter().map(|a| rule_input_json(*a, false)).collect();
        let body = self
            .rest(
                Method::POST,
                self.zone_url(zone_id, "/rulesets"),
                "Cloudflare custom rules request",
                Some(json!({
                    "name": "default",
                    "kind": "zone",
                    "phase": CUSTOM_RULES_PHASE,
                    "rules": rules,
                })),
            )
            .await?;
        parse_ruleset(&body)
    }

    pub(super) async fn add_custom_rule(
        &self,
        zone_id: &str,
        ruleset_id: &str,
        action: Action,
    ) -> Result<CfRuleset, CfApiError> {
        let enc: String = url::form_urlencoded::byte_serialize(ruleset_id.as_bytes()).collect();
        let body = self
            .rest(
                Method::POST,
                self.zone_url(zone_id, &format!("/rulesets/{enc}/rules")),
                "Cloudflare custom rules request",
                Some(rule_input_json(action, true)),
            )
            .await?;
        parse_ruleset(&body)
    }

    pub(super) async fn update_custom_rule(
        &self,
        zone_id: &str,
        ruleset_id: &str,
        rule_id: &str,
        action: Action,
    ) -> Result<CfRuleset, CfApiError> {
        let enc_rs: String = url::form_urlencoded::byte_serialize(ruleset_id.as_bytes()).collect();
        let enc_r: String = url::form_urlencoded::byte_serialize(rule_id.as_bytes()).collect();
        let body = self
            .rest(
                Method::PATCH,
                self.zone_url(zone_id, &format!("/rulesets/{enc_rs}/rules/{enc_r}")),
                "Cloudflare custom rules request",
                Some(rule_input_json(action, false)),
            )
            .await?;
        parse_ruleset(&body)
    }

    pub(super) async fn delete_custom_rule(
        &self,
        zone_id: &str,
        ruleset_id: &str,
        rule_id: &str,
    ) -> Result<(), CfApiError> {
        let enc_rs: String = url::form_urlencoded::byte_serialize(ruleset_id.as_bytes()).collect();
        let enc_r: String = url::form_urlencoded::byte_serialize(rule_id.as_bytes()).collect();
        let _ = self
            .rest(
                Method::DELETE,
                self.zone_url(zone_id, &format!("/rulesets/{enc_rs}/rules/{enc_r}")),
                "Cloudflare custom rules request",
                None,
            )
            .await?;
        Ok(())
    }

    pub(super) async fn list_access_rules(
        &self,
        account_id: &str,
        page: u64,
        mode: &str,
    ) -> Result<(Vec<CfAccessRule>, u64), CfApiError> {
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("page", &page.max(1).to_string())
            .append_pair("per_page", "500")
            .append_pair("notes", "OneUptime")
            .append_pair("mode", mode)
            .finish();
        let body = self
            .rest(
                Method::GET,
                self.account_url(account_id, &format!("/firewall/access_rules/rules?{query}")),
                "Cloudflare IP Access Rules request",
                None,
            )
            .await?;
        let Some(arr) = body.get("result").and_then(Value::as_array) else {
            return Err(CfApiError {
                kind: CfErrorKind::Other,
                message: "Cloudflare IP Access Rules request returned an unrecognized response."
                    .to_string(),
            });
        };
        let rules: Vec<CfAccessRule> = arr.iter().filter_map(parse_access_rule).collect();
        let total_pages = body
            .get("result_info")
            .and_then(|i| i.get("total_pages"))
            .and_then(Value::as_u64)
            .unwrap_or(1)
            .max(1);
        Ok((rules, total_pages))
    }

    pub(super) async fn create_access_rule(
        &self,
        account_id: &str,
        mode: &str,
        target: &str,
        value: &str,
        notes: &str,
    ) -> Result<CfAccessRule, CfApiError> {
        let body = self
            .rest(
                Method::POST,
                self.account_url(account_id, "/firewall/access_rules/rules"),
                "Cloudflare IP Access Rules request",
                Some(json!({
                    "mode": mode,
                    "configuration": { "target": target, "value": value },
                    "notes": notes,
                })),
            )
            .await?;
        body.get("result")
            .and_then(parse_access_rule)
            .ok_or_else(|| CfApiError {
                kind: CfErrorKind::Other,
                message: "Cloudflare IP Access Rules request returned an unrecognized response."
                    .to_string(),
            })
    }

    pub(super) async fn delete_access_rule(
        &self,
        account_id: &str,
        rule_id: &str,
    ) -> Result<(), CfApiError> {
        let enc: String = url::form_urlencoded::byte_serialize(rule_id.as_bytes()).collect();
        let _ = self
            .rest(
                Method::DELETE,
                self.account_url(account_id, &format!("/firewall/access_rules/rules/{enc}")),
                "Cloudflare IP Access Rules request",
                None,
            )
            .await?;
        Ok(())
    }
}

pub(super) fn rule_input_json(action: Action, with_position: bool) -> Value {
    let mut obj = json!({
        "ref": block_rule_ref(action),
        "action": block_rule_action(action),
        "expression": block_rule_expression(action),
        "description": RULE_DESCRIPTION,
        "enabled": true,
    });
    if with_position {
        if let Some(m) = obj.as_object_mut() {
            m.insert("position".to_string(), json!({ "index": 1 }));
        }
    }
    obj
}

pub(super) fn parse_list(val: &Value) -> Option<CfList> {
    let obj = val.as_object()?;
    let id = obj.get("id")?.as_str()?.trim().to_string();
    let name = obj.get("name")?.as_str()?.trim().to_string();
    if id.is_empty() || name.is_empty() {
        return None;
    }
    Some(CfList {
        id,
        name,
        description: obj
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        num_items: obj.get("num_items").and_then(Value::as_u64).unwrap_or(0) as usize,
    })
}

pub(super) fn parse_ruleset(body: &Value) -> Result<CfRuleset, CfApiError> {
    let res = body.get("result").and_then(Value::as_object);
    let id = res
        .and_then(|r| r.get("id"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if id.is_empty() {
        return Err(CfApiError {
            kind: CfErrorKind::Other,
            message: "Cloudflare custom rules request returned an unrecognized response."
                .to_string(),
        });
    }
    let rules = res
        .and_then(|r| r.get("rules"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| {
                    let o = v.as_object()?;
                    Some(CfRule {
                        id: o
                            .get("id")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .trim()
                            .to_string(),
                        r#ref: o
                            .get("ref")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .trim()
                            .to_string(),
                        action: o
                            .get("action")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .trim()
                            .to_string(),
                        expression: o
                            .get("expression")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .trim()
                            .to_string(),
                        enabled: o.get("enabled") != Some(&Value::Bool(false)),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(CfRuleset { id, rules })
}

pub(super) fn parse_access_rule(val: &Value) -> Option<CfAccessRule> {
    let obj = val.as_object()?;
    let id = obj.get("id")?.as_str()?.trim().to_string();
    let cfg = obj.get("configuration")?.as_object()?;
    let value = cfg.get("value")?.as_str()?.trim().to_string();
    if id.is_empty() || value.is_empty() {
        return None;
    }
    Some(CfAccessRule {
        id,
        mode: obj
            .get("mode")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_lowercase(),
        target: cfg
            .get("target")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_lowercase(),
        value,
        notes: obj
            .get("notes")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
    })
}

pub(super) fn read_operation_id(body: &Value) -> Result<String, CfApiError> {
    let op = body
        .get("result")
        .and_then(|r| r.get("operation_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    op.ok_or_else(|| CfApiError {
        kind: CfErrorKind::Other,
        message: "Cloudflare list items request returned an unrecognized response.".to_string(),
    })
}

pub(super) fn classify_cf_error(
    step: &str,
    resp: &HttpResponse,
    parsed: Option<&Value>,
) -> CfApiError {
    let errors: Vec<(String, Option<i64>)> = parsed
        .and_then(|v| v.get("errors"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|e| {
                    let msg = e
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    let code = e.get("code").and_then(Value::as_i64);
                    (msg, code)
                })
                .collect()
        })
        .unwrap_or_default();

    let joined = if errors.is_empty() {
        let trimmed = resp.body_text.trim();
        if trimmed.is_empty() || trimmed.starts_with(['<', '{', '[']) {
            String::new()
        } else {
            trimmed
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(300)
                .collect::<String>()
        }
    } else {
        errors
            .iter()
            .filter(|(m, _)| !m.is_empty())
            .map(|(m, c)| match c {
                Some(code) => format!("{m} ({code})"),
                None => m.clone(),
            })
            .collect::<Vec<_>>()
            .join("; ")
    };

    let is_busy = is_busy_error_message(&joined);
    let is_limit = is_limit_error_message(&joined);

    let kind = if resp.status == 429 {
        CfErrorKind::RateLimited
    } else if resp.status == 404 {
        CfErrorKind::NotFound
    } else if resp.status == 403 {
        CfErrorKind::MissingPermission
    } else if is_busy {
        CfErrorKind::Busy
    } else if is_limit {
        CfErrorKind::LimitReached
    } else if resp.status == 400 {
        CfErrorKind::BadRequest
    } else {
        CfErrorKind::Other
    };

    let message = if joined.is_empty() {
        format!("{step} failed (HTTP {}).", resp.status)
    } else {
        format!("{step} failed (HTTP {}): {joined}.", resp.status)
    };

    CfApiError { kind, message }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use ou_security_connectors::transport::TransportError;
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Debug)]
    struct ListItemPaginationTransport {
        calls: AtomicUsize,
        mode: &'static str,
    }

    #[async_trait]
    impl ConnectorTransport for ListItemPaginationTransport {
        async fn send(&self, request: HttpRequest) -> Result<HttpResponse, TransportError> {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            let (result, after) = match self.mode {
                "cycle" => {
                    let next = if request.url.contains("cursor=cur-a") {
                        "cur-b".to_string()
                    } else {
                        "cur-a".to_string()
                    };
                    (
                        json!([{ "id": format!("item-{n}"), "ip": "1.2.3.4", "comment": "OneUptime" }]),
                        next,
                    )
                }
                _ => (json!([{ "missing": true }]), format!("cur-{n}")),
            };
            Ok(HttpResponse::new(
                200,
                json!({
                    "success": true,
                    "result": result,
                    "result_info": { "cursors": { "after": after } }
                })
                .to_string(),
                BTreeMap::new(),
            ))
        }
    }

    #[tokio::test]
    async fn list_list_items_detects_two_cursor_cycle_and_marks_truncated() -> Result<(), String> {
        let transport = Arc::new(ListItemPaginationTransport {
            calls: AtomicUsize::new(0),
            mode: "cycle",
        });
        let client = CloudflareBlockingClient::new("tok".to_string(), transport.clone());
        let (items, truncated) = client
            .list_list_items("acct-1", "list-1")
            .await
            .map_err(|e| e.message)?;
        assert!(truncated);
        assert_eq!(transport.calls.load(Ordering::SeqCst), 3);
        assert_eq!(items.len(), 3);
        Ok(())
    }

    #[test]
    fn classify_cf_error_omits_raw_html_and_unstructured_json() {
        let html_resp = HttpResponse::new(
            502,
            "<!DOCTYPE html><html><body>502 Bad Gateway</body></html>",
            BTreeMap::new(),
        );
        let html_err = classify_cf_error("Cloudflare list items", &html_resp, None);
        assert_eq!(html_err.message, "Cloudflare list items failed (HTTP 502).");

        let json_resp = HttpResponse::new(500, r#"{"success":false}"#, BTreeMap::new());
        let json_val = serde_json::from_str::<Value>(&json_resp.body_text).ok();
        let json_err = classify_cf_error("Cloudflare list items", &json_resp, json_val.as_ref());
        assert_eq!(json_err.message, "Cloudflare list items failed (HTTP 500).");

        let plain_resp = HttpResponse::new(400, "invalid filter", BTreeMap::new());
        let plain_err = classify_cf_error("Cloudflare list items", &plain_resp, None);
        assert_eq!(
            plain_err.message,
            "Cloudflare list items failed (HTTP 400): invalid filter."
        );
    }

    #[tokio::test]
    async fn list_list_items_stops_at_max_pages_when_items_lack_id_or_ip() -> Result<(), String> {
        let transport = Arc::new(ListItemPaginationTransport {
            calls: AtomicUsize::new(0),
            mode: "unbounded_invalid",
        });
        let client = CloudflareBlockingClient::new("tok".to_string(), transport.clone());
        let (items, truncated) = client
            .list_list_items("acct-1", "list-1")
            .await
            .map_err(|e| e.message)?;
        assert!(truncated);
        assert!(items.is_empty());
        assert_eq!(transport.calls.load(Ordering::SeqCst), MAX_LIST_ITEM_PAGES);
        Ok(())
    }
}
