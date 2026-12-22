//! Microsoft Dataverse Web API v9.2 and read-only TDS SQL endpoint table-health collector
//! (`DataverseApi.ts` and `DataverseCatalog` in `TableHealthCollector.ts`).

use super::egress::{
    execute_checks_and_freshness, read_count_json, resolve_and_pin_host, stringify_json,
    CheckQueryRunner, CollectCtx, GuardedHttpClient,
};
use super::sql_server::tiberius_row;
use super::*;
use async_trait::async_trait;
use http::Method;
use ou_database_agent::work::DatabaseAgentColumn;
use ou_http_kit::SsrfPolicy;
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};

const DATAVERSE_SCHEMA: &str = "dbo";
const WEB_API_PATH: &str = "/api/data/v9.2";
const DATAVERSE_REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
const DATAVERSE_SQL_PORTS: [u16; 2] = [1433, 5558];
const TABLES_PER_COUNT: usize = 50;
const TABLES_PER_COLUMN_READ: usize = 20;
const MAX_LIST_PAGES: usize = 100;
const MAX_COLUMN_NAME_LEN: usize = 240;

const DATAVERSE_CORE_TABLES: [&str; 14] = [
    "account",
    "contact",
    "lead",
    "opportunity",
    "quote",
    "salesorder",
    "invoice",
    "product",
    "incident",
    "email",
    "phonecall",
    "appointment",
    "task",
    "annotation",
];

const URI_COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')');

/// Parsed Microsoft Dataverse connection (`DataverseConnection`).
#[derive(Clone)]
pub struct DataverseConnection {
    /// Environment host (e.g., `contoso.crm.dynamics.com`).
    pub host: String,
    /// Optional Entra ID tenant GUID/domain (auto-discovered via 401 challenge when omitted).
    pub tenant_id: Option<String>,
    /// App registration client ID.
    pub client_id: String,
    /// App registration client secret.
    pub client_secret: String,
    /// Additional logical table names explicitly watched.
    pub tables: Vec<String>,
    /// Optional explicit TDS SQL endpoint port (defaults to trying 1433 then 5558).
    pub sql_port: Option<u16>,
}

impl std::fmt::Debug for DataverseConnection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DataverseConnection")
            .field("host", &self.host)
            .field("tenant_id", &self.tenant_id)
            .field("client_id", &self.client_id)
            .field("tables", &self.tables)
            .field("sql_port", &self.sql_port)
            .finish_non_exhaustive()
    }
}

/// Maps a Dataverse environment host suffix to its Entra ID login authority.
pub(super) fn get_dataverse_authority(host: &str) -> Option<&'static str> {
    let lower = host.trim().to_ascii_lowercase();
    let (org, rest) = lower.split_once('.')?;
    if org.is_empty()
        || org.len() > 63
        || !org
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        || org.starts_with('-')
        || org.ends_with('-')
    {
        return None;
    }
    if rest == "dynamics.com" || rest.starts_with("crm") && rest.ends_with(".dynamics.com") {
        return Some("login.microsoftonline.com");
    }
    if rest.ends_with(".microsoftdynamics.us") || rest.ends_with(".appsplatform.us") {
        return Some("login.microsoftonline.us");
    }
    if rest.ends_with(".dynamics.cn") {
        return Some("login.partner.microsoftonline.cn");
    }
    None
}

fn read_host(value: &str) -> String {
    let trimmed = value.trim();
    if trimmed.contains("://") {
        Url::parse(trimmed)
            .ok()
            .and_then(|u| u.host_str().map(str::to_string))
            .unwrap_or_default()
            .to_ascii_lowercase()
    } else {
        trimmed
            .trim_end_matches('/')
            .split('/')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase()
    }
}

/// Parses a Dataverse JSON or `;`-delimited connection string (`readDataverseConnection`).
pub fn read_dataverse_connection(value: &str) -> Result<DataverseConnection, String> {
    let trimmed = value.trim();
    let raw: Map<String, Value> = if trimmed.starts_with('{') {
        serde_json::from_str::<Value>(trimmed)
            .ok()
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default()
    } else {
        let mut pairs = Map::new();
        for part in trimmed.split(';') {
            if let Some((k, v)) = part.split_once('=') {
                pairs.insert(
                    k.trim().to_ascii_lowercase(),
                    Value::String(v.trim().to_string()),
                );
            }
        }
        pairs
    };
    let pick = |keys: &[&str]| -> Option<&Value> {
        for key in keys {
            if let Some(v) = raw.get(*key).or_else(|| raw.get(&key.to_ascii_lowercase())) {
                return Some(v);
            }
        }
        None
    };
    let pick_str = |keys: &[&str]| -> String {
        pick(keys)
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default()
            .to_string()
    };

    let host = read_host(&pick_str(&["host", "url", "environmentUrl", "server"]));
    if get_dataverse_authority(&host).is_none() {
        return Err(
            "The Dataverse connection needs a valid Dataverse environment host (e.g. org.crm.dynamics.com)."
                .to_string(),
        );
    }
    let client_id = pick_str(&["clientId", "applicationId", "appId"]);
    let client_secret = pick_str(&["clientSecret", "secret"]);
    if client_id.is_empty() || client_secret.is_empty() {
        return Err("The Dataverse connection needs clientId and clientSecret.".to_string());
    }
    let tenant_id = Some(pick_str(&["tenantId", "tenant"])).filter(|s| !s.is_empty());
    let sql_port = pick(&["sqlPort", "port"]).and_then(|v| {
        v.as_u64()
            .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
            .and_then(|p| u16::try_from(p).ok())
            .filter(|&p| p > 0)
    });
    let tables: Vec<String> = match pick(&["tables"]) {
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(|v| v.as_str().map(|s| s.trim().to_ascii_lowercase()))
            .filter(|s| !s.is_empty())
            .collect(),
        Some(Value::String(s)) => s
            .split(',')
            .map(|t| t.trim().to_ascii_lowercase())
            .filter(|t| !t.is_empty())
            .collect(),
        _ => Vec::new(),
    };
    Ok(DataverseConnection {
        host,
        tenant_id,
        client_id,
        client_secret,
        tables,
        sql_port,
    })
}

fn extract_tenant_from_challenge(challenge: &str) -> Option<String> {
    let lower = challenge.to_ascii_lowercase();
    let idx = lower.find("authorization_uri=")?;
    let rest = &challenge[idx + "authorization_uri=".len()..];
    let uri = rest.trim_start_matches('"').split(['"', ',', ' ']).next()?;
    let parsed = Url::parse(uri).ok()?;
    let seg = parsed.path_segments()?.next()?.trim();
    (!seg.is_empty() && seg.len() <= 128).then(|| seg.to_string())
}

/// Safely inlines `@p1`, `@p2`, ... SQL parameters as `N'...'` Unicode literals for the
/// Dataverse read-only TDS SQL endpoint (`inlineDataverseSqlParameters`).
pub(super) fn inline_dataverse_sql_parameters(
    sql: &str,
    params: &[String],
) -> Result<String, String> {
    if params.is_empty() {
        return Ok(sql.to_string());
    }
    let mut out = String::with_capacity(sql.len() + params.len() * 16);
    let chars: Vec<char> = sql.chars().collect();
    let mut i = 0usize;
    let mut in_single = false;
    while i < chars.len() {
        let ch = chars[i];
        if ch == '\'' {
            in_single = !in_single;
            out.push(ch);
            i += 1;
            continue;
        }
        if !in_single && ch == '@' && chars.get(i + 1) == Some(&'p') {
            let mut j = i + 2;
            while j < chars.len() && chars[j].is_ascii_digit() {
                j += 1;
            }
            if j > i + 2
                && !chars
                    .get(j)
                    .is_some_and(|c| c.is_ascii_alphanumeric() || *c == '_')
            {
                let num_str: String = chars[i + 2..j].iter().collect();
                let idx = num_str
                    .parse::<usize>()
                    .ok()
                    .and_then(|n| n.checked_sub(1))
                    .ok_or_else(|| format!("Invalid Dataverse SQL parameter @{num_str}."))?;
                let val = params
                    .get(idx)
                    .ok_or_else(|| format!("Missing Dataverse SQL parameter @p{num_str}."))?;
                out.push_str("N'");
                out.push_str(&val.replace('\'', "''"));
                out.push('\'');
                i = j;
                continue;
            }
        }
        out.push(ch);
        i += 1;
    }
    Ok(out)
}

#[derive(Debug, Clone)]
struct DataverseTable {
    logical_name: String,
    entity_set_name: String,
}

struct DataverseApiClient {
    connection: DataverseConnection,
    env_base_url: String,
    token_base_url: String,
    http: GuardedHttpClient,
    policy: SsrfPolicy,
    tenant_id: Option<String>,
    access_token: Option<(String, i64)>,
}

impl DataverseApiClient {
    fn new(
        connection: DataverseConnection,
        env_base_url: String,
        token_base_url: String,
        trusted_cas: &TrustedCas,
        policy: &SsrfPolicy,
    ) -> Self {
        let tenant_id = connection.tenant_id.clone();
        Self {
            connection,
            env_base_url: env_base_url.trim_end_matches('/').to_string(),
            token_base_url: token_base_url.trim_end_matches('/').to_string(),
            http: GuardedHttpClient::new(trusted_cas, policy, DATAVERSE_REQUEST_TIMEOUT),
            policy: policy.clone(),
            tenant_id,
            access_token: None,
        }
    }

    async fn get_tenant_id(&mut self) -> Result<String, String> {
        if let Some(tid) = &self.tenant_id {
            return Ok(tid.clone());
        }
        let url = format!("{}{WEB_API_PATH}/", self.env_base_url);
        let resp = self
            .http
            .send(
                Method::GET,
                &url,
                &[("Accept".to_string(), "application/json".to_string())],
                None,
                None,
            )
            .await
            .map_err(|e| format!("Dataverse tenant discovery failed: {e}"))?;
        if let Some(ch) = resp.header("www-authenticate") {
            if let Some(tid) = extract_tenant_from_challenge(ch) {
                self.tenant_id = Some(tid.clone());
                return Ok(tid);
            }
        }
        Err("Dataverse did not return a tenant ID in WWW-Authenticate; provide tenantId on the connection.".to_string())
    }

    async fn access_token(&mut self) -> Result<String, String> {
        let now_ms = Utc::now().timestamp_millis();
        if let Some((tok, exp_ms)) = &self.access_token {
            if *exp_ms - 60_000 > now_ms {
                return Ok(tok.clone());
            }
        }
        let tenant = self.get_tenant_id().await?;
        let token_url = format!(
            "{}/{}/oauth2/v2.0/token",
            self.token_base_url,
            utf8_percent_encode(&tenant, URI_COMPONENT)
        );
        let scope = format!("https://{}/.default", self.connection.host);
        let form = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("grant_type", "client_credentials")
            .append_pair("client_id", &self.connection.client_id)
            .append_pair("client_secret", &self.connection.client_secret)
            .append_pair("scope", &scope)
            .finish();
        let headers = vec![
            (
                "Content-Type".to_string(),
                "application/x-www-form-urlencoded".to_string(),
            ),
            ("Accept".to_string(), "application/json".to_string()),
        ];
        let resp = self
            .http
            .send(
                Method::POST,
                &token_url,
                &headers,
                Some(form.into_bytes()),
                None,
            )
            .await
            .map_err(|e| format!("Dataverse Entra ID sign-in failed: {e}"))?;
        if resp.status >= 400 {
            return Err(format!(
                "Dataverse Entra ID sign-in returned HTTP {}: {}",
                resp.status,
                utf16_prefix(&resp.body_text, 200)
            ));
        }
        let parsed: Value = serde_json::from_str(&resp.body_text)
            .map_err(|_| "Entra ID OAuth2 response was not valid JSON.".to_string())?;
        let tok = parsed
            .get("access_token")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .ok_or_else(|| "Entra ID OAuth2 response contained no access_token.".to_string())?
            .to_string();
        let expires_in = parsed
            .get("expires_in")
            .and_then(Value::as_i64)
            .filter(|s| *s > 0)
            .unwrap_or(3600);
        self.access_token = Some((tok.clone(), now_ms + expires_in * 1000));
        Ok(tok)
    }

    async fn get_odata(
        &mut self,
        url: &str,
        operation: &str,
    ) -> Result<Map<String, Value>, String> {
        let tok = self.access_token().await?;
        let headers = vec![
            ("Authorization".to_string(), format!("Bearer {tok}")),
            ("OData-MaxVersion".to_string(), "4.0".to_string()),
            ("OData-Version".to_string(), "4.0".to_string()),
        ];
        let resp = self
            .http
            .send_json(Method::GET, url, &headers, None, None)
            .await
            .map_err(|e| format!("Dataverse could not be reached while {operation}: {e}"))?;
        if (300..400).contains(&resp.status) {
            return Err(format!(
                "Dataverse returned HTTP {} redirect while {operation}; redirects are not followed.",
                resp.status
            ));
        }
        let parsed = serde_json::from_str::<Value>(&resp.body_text)
            .ok()
            .and_then(|v| v.as_object().cloned());
        if resp.status >= 400 {
            let msg = parsed
                .as_ref()
                .and_then(|o| o.get("error"))
                .and_then(|e| e.get("message"))
                .and_then(Value::as_str)
                .unwrap_or(&resp.body_text);
            return Err(format!(
                "Dataverse returned HTTP {} while {operation}: {msg}",
                resp.status
            ));
        }
        parsed.ok_or_else(|| {
            format!(
                "Dataverse returned non-JSON body (HTTP {}) while {operation}.",
                resp.status
            )
        })
    }

    async fn list_entities(&mut self) -> Result<Vec<Value>, String> {
        let select = "LogicalName,EntitySetName,TableType,IsCustomEntity,IsIntersect,IsPrivate,IsLogicalEntity";
        let mut next_url = format!(
            "{}{WEB_API_PATH}/EntityDefinitions?$select={select}",
            self.env_base_url
        );
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for _ in 0..MAX_LIST_PAGES {
            if !seen.insert(next_url.clone()) {
                break;
            }
            let body = self
                .get_odata(&next_url, "listing Dataverse tables")
                .await?;
            if let Some(arr) = body.get("value").and_then(Value::as_array) {
                out.extend(arr.iter().cloned());
            }
            match body
                .get("@odata.nextLink")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|u| !u.is_empty())
            {
                Some(link) => next_url = link.to_string(),
                None => break,
            }
        }
        Ok(out)
    }

    async fn read_counts(&mut self, tables: &[DataverseTable]) -> HashMap<String, u64> {
        let mut counts = HashMap::new();
        for chunk in tables.chunks(TABLES_PER_COUNT) {
            let names: Vec<String> = chunk.iter().map(|t| t.logical_name.clone()).collect();
            let encoded: String = utf8_percent_encode(
                &serde_json::to_string(&names).unwrap_or_default(),
                URI_COMPONENT,
            )
            .to_string();
            let url = format!(
                "{}{WEB_API_PATH}/RetrieveTotalRecordCount(EntityNames=@names)?@names={encoded}",
                self.env_base_url
            );
            if let Ok(body) = self.get_odata(&url, "reading Dataverse row counts").await {
                if let Some(pairs) = body
                    .get("EntityRecordCountCollection")
                    .and_then(|c| c.get("Keys"))
                    .and_then(Value::as_array)
                    .zip(
                        body.get("EntityRecordCountCollection")
                            .and_then(|c| c.get("Values"))
                            .and_then(Value::as_array),
                    )
                {
                    for (k, v) in pairs.0.iter().zip(pairs.1.iter()) {
                        if let (Some(name), Some(cnt)) = (k.as_str(), read_count_json(Some(v))) {
                            counts.insert(name.to_ascii_lowercase(), cnt);
                        }
                    }
                }
            }
        }
        counts
    }

    async fn read_newest_change_seconds(
        &mut self,
        table: &DataverseTable,
        now: DateTime<Utc>,
    ) -> Option<u64> {
        for field in ["modifiedon", "createdon"] {
            let url = format!(
                "{}{WEB_API_PATH}/{}?$select={field}&$orderby={field}%20desc&$top=1",
                self.env_base_url,
                utf8_percent_encode(&table.entity_set_name, URI_COMPONENT)
            );
            if let Ok(body) = self.get_odata(&url, "reading newest Dataverse row").await {
                let first_val = body
                    .get("value")
                    .and_then(Value::as_array)
                    .and_then(|arr| arr.first())
                    .and_then(|row| row.get(field));
                if let Some(ts_text) = first_val.and_then(Value::as_str) {
                    return read_freshness_age(&Cell::Text(ts_text.to_string()), now);
                }
                return None;
            }
        }
        None
    }

    async fn read_columns(
        &mut self,
        tables: &[DataverseTable],
        max_columns: usize,
    ) -> Vec<ColumnRow> {
        let mut columns = Vec::new();
        for chunk in tables.chunks(TABLES_PER_COLUMN_READ) {
            if columns.len() >= max_columns {
                break;
            }
            let filter: String = chunk
                .iter()
                .map(|t| format!("LogicalName eq '{}'", t.logical_name.replace('\'', "''")))
                .collect::<Vec<_>>()
                .join(" or ");
            let url = format!(
                "{}{WEB_API_PATH}/EntityDefinitions?$select=LogicalName&$filter={}&$expand=Attributes($select=LogicalName,AttributeType,AttributeOf,IsValidForRead,RequiredLevel,ColumnNumber)",
                self.env_base_url,
                utf8_percent_encode(&filter, URI_COMPONENT)
            );
            if let Ok(body) = self.get_odata(&url, "reading Dataverse columns").await {
                for entity in body
                    .get("value")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    let table_name =
                        stringify_json(entity.get("LogicalName"), MAX_IDENTIFIER_LENGTH)
                            .to_ascii_lowercase();
                    if table_name.is_empty() {
                        continue;
                    }
                    let attrs = entity
                        .get("Attributes")
                        .and_then(Value::as_array)
                        .map(Vec::as_slice)
                        .unwrap_or(&[]);
                    for (idx, attr) in attrs.iter().enumerate() {
                        if columns.len() >= max_columns {
                            break;
                        }
                        if attr.get("IsValidForRead") == Some(&Value::Bool(false))
                            || attr
                                .get("AttributeOf")
                                .and_then(Value::as_str)
                                .is_some_and(|s| !s.is_empty())
                        {
                            continue;
                        }
                        let col_name = stringify_json(attr.get("LogicalName"), MAX_COLUMN_NAME_LEN)
                            .to_ascii_lowercase();
                        if col_name.is_empty() {
                            continue;
                        }
                        let data_type =
                            stringify_json(attr.get("AttributeType"), 80).to_ascii_lowercase();
                        let required = attr
                            .get("RequiredLevel")
                            .and_then(|r| r.get("Value"))
                            .and_then(Value::as_str)
                            .is_some_and(|v| {
                                v.eq_ignore_ascii_case("ApplicationRequired")
                                    || v.eq_ignore_ascii_case("SystemRequired")
                            });
                        let pos =
                            read_count_json(attr.get("ColumnNumber")).unwrap_or((idx + 1) as u64);
                        columns.push(ColumnRow {
                            schema: DATAVERSE_SCHEMA.to_string(),
                            table: table_name.clone(),
                            column: DatabaseAgentColumn {
                                name: col_name,
                                data_type,
                                is_nullable: !required,
                                position: pos.max(1),
                            },
                        });
                    }
                }
            }
        }
        columns
    }

    async fn query_tds(&mut self, sql: &str, params: &[String]) -> Result<Vec<Row>, String> {
        let statement = inline_dataverse_sql_parameters(sql, params)?;
        let token = self.access_token().await?;
        let host = self.connection.host.clone();
        let ports: Vec<u16> = match self.connection.sql_port {
            Some(p) => vec![p],
            None => DATAVERSE_SQL_PORTS.to_vec(),
        };
        let pinned_ips = resolve_and_pin_host(&host, ports[0], &self.policy).await?;
        let pinned_ip = *pinned_ips
            .first()
            .ok_or_else(|| format!("Dataverse host {host} resolved to no IP addresses."))?;

        let mut last_err = String::new();
        for port in ports {
            let mut cfg = TdsConfig::new();
            cfg.host(&host);
            cfg.port(port);
            cfg.application_name(APPLICATION_NAME);
            cfg.authentication(AuthMethod::aad_token(&token));
            cfg.encryption(EncryptionLevel::Required);

            let connect_res = tokio::time::timeout(CONNECT_TIMEOUT, async {
                let tcp = TcpStream::connect((pinned_ip, port))
                    .await
                    .map_err(|e| e.to_string())?;
                let _ = tcp.set_nodelay(true);
                TdsClient::connect(cfg, tcp.compat_write())
                    .await
                    .map_err(|e| e.to_string())
            })
            .await;

            match connect_res {
                Ok(Ok(mut client)) => {
                    let rows_res = tokio::time::timeout(STATEMENT_TIMEOUT, async {
                        let rows = client
                            .simple_query(statement.clone())
                            .await
                            .map_err(|e| e.to_string())?
                            .into_first_result()
                            .await
                            .map_err(|e| e.to_string())?;
                        Ok::<Vec<Row>, String>(rows.iter().map(tiberius_row).collect())
                    })
                    .await;
                    let _ = tokio::time::timeout(Duration::from_secs(3), client.close()).await;
                    return match rows_res {
                        Ok(res) => res,
                        Err(_) => Err("Dataverse SQL statement timed out.".to_string()),
                    };
                }
                Ok(Err(e)) => last_err = e,
                Err(_) => last_err = "Connecting to Dataverse SQL endpoint timed out.".to_string(),
            }
        }
        Err(format!("Dataverse SQL endpoint error: {last_err}"))
    }
}

#[async_trait]
impl CheckQueryRunner for DataverseApiClient {
    async fn run_check_query(
        &mut self,
        sql: &str,
        params: &[String],
        _max_bytes_scanned: Option<u64>,
    ) -> Result<Vec<Row>, String> {
        self.query_tds(sql, params).await
    }
}

fn select_watched_tables(definitions: &[Value], extra_named: &[String]) -> Vec<DataverseTable> {
    let named_set: HashSet<String> = extra_named.iter().map(|s| s.to_ascii_lowercase()).collect();
    let mut selected = Vec::new();
    let mut seen = HashSet::new();
    for def in definitions {
        let logical =
            stringify_json(def.get("LogicalName"), MAX_IDENTIFIER_LENGTH).to_ascii_lowercase();
        let entity_set = stringify_json(def.get("EntitySetName"), MAX_IDENTIFIER_LENGTH);
        if logical.is_empty()
            || entity_set.is_empty()
            || def.get("IsPrivate") == Some(&Value::Bool(true))
            || def.get("IsLogicalEntity") == Some(&Value::Bool(true))
            || def.get("IsIntersect") == Some(&Value::Bool(true))
        {
            continue;
        }
        let is_core = DATAVERSE_CORE_TABLES.contains(&logical.as_str());
        let is_custom = def.get("IsCustomEntity") == Some(&Value::Bool(true));
        if (is_core || is_custom || named_set.contains(&logical)) && seen.insert(logical.clone()) {
            selected.push(DataverseTable {
                logical_name: logical,
                entity_set_name: entity_set,
            });
        }
    }
    selected
}

pub(super) async fn collect_dataverse(ctx: &CollectCtx<'_>) -> Result<TableHealthSnapshot, String> {
    let connection = read_dataverse_connection(ctx.connection_string)?;
    let authority = get_dataverse_authority(&connection.host)
        .ok_or_else(|| "Unsupported Dataverse environment host.".to_string())?;
    let env_base = format!("https://{}", connection.host);
    let token_base = format!("https://{authority}");
    collect_dataverse_at(connection, env_base, token_base, ctx).await
}

#[cfg(test)]
pub(super) async fn collect_dataverse_with_endpoints(
    connection_string: &str,
    env_base_url: &str,
    token_base_url: &str,
    work: &DataObservabilityProbeStoreWork,
    trusted_cas: &TrustedCas,
    policy: &SsrfPolicy,
) -> Result<TableHealthSnapshot, String> {
    let secrets = connection_secrets(connection_string);
    let connection = read_dataverse_connection(connection_string)?;
    let ctx = CollectCtx {
        connection_string,
        work,
        secrets: &secrets,
        trusted_cas,
        policy,
    };
    collect_dataverse_at(
        connection,
        env_base_url.to_string(),
        token_base_url.to_string(),
        &ctx,
    )
    .await
}

async fn collect_dataverse_at(
    connection: DataverseConnection,
    env_base_url: String,
    token_base_url: String,
    ctx: &CollectCtx<'_>,
) -> Result<TableHealthSnapshot, String> {
    let CollectCtx {
        connection_string,
        work,
        secrets,
        trusted_cas,
        policy,
    } = *ctx;
    let extra_named = connection.tables.clone();
    let mut api = DataverseApiClient::new(
        connection,
        env_base_url,
        token_base_url,
        trusted_cas,
        policy,
    );
    let collected_at = Utc::now();
    let excluded = read_exclusions(&work.exclusions);
    let defs = api.list_entities().await?;
    let watched: Vec<DataverseTable> = select_watched_tables(&defs, &extra_named)
        .into_iter()
        .filter(|t| !is_table_excluded(DATAVERSE_SCHEMA, &t.logical_name, &excluded))
        .take(work.max_tables)
        .collect();

    let counts = api.read_counts(&watched).await;
    let columns = api.read_columns(&watched, work.max_columns).await;
    let mut tables = Vec::with_capacity(watched.len());
    for table in &watched {
        let change_secs = api.read_newest_change_seconds(table, collected_at).await;
        tables.push(RawTable {
            schema: DATAVERSE_SCHEMA.to_string(),
            name: table.logical_name.clone(),
            kind: asset_kind::TABLE.to_string(),
            estimated_rows: counts.get(&table.logical_name).copied(),
            size_in_bytes: None,
            write_count: None,
            seconds_since_change: change_secs,
            read_count: None,
            seconds_since_read: None,
            columns: None,
            is_change_time_from_data: Some(true),
        });
    }

    let (extra_warnings, check_results, freshness_ages) =
        execute_checks_and_freshness(work, secrets, collected_at, &mut api).await;

    let catalog = CatalogRead {
        tables,
        columns,
        warnings: Vec::new(),
        seconds_since_stats_reset: None,
    };
    Ok(finalize_snapshot(SnapshotInputs {
        engine: "dataverse",
        connection_string,
        collected_at,
        catalog,
        lineage: None,
        check_results,
        freshness_ages: &freshness_ages,
        extra_warnings,
        work,
        secrets,
    }))
}
