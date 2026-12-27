//! The live reads of an Azure subscription (Node's `LiveRead/AzureLiveRead.ts`), signed in as
//! the connection's app registration (Monitoring Reader, which may read every resource and its
//! logs):
//!
//! - `describe`: an Azure Resource Manager GET of the resource with a fixed api-version for each
//!   kind the catalog knows (and a virtual machine's instance view); any other resource through
//!   Azure Resource Graph. Only the fields named here are read into the answer - never an app's
//!   settings or connection strings, a VM's custom data or a container's environment.
//! - `recent-events`: Resource Health's current availability of the resource, and the Activity
//!   Log entries that name it.
//! - `quota-usage`: the Compute usages of the resource's location.
//! - `read-logs`: a resource-centric Log Analytics query: the resource's own log lines in
//!   whichever workspace its diagnostic settings send them to.
//!
//! Every value put into a query - the resource's id in Resource Graph's KQL and the Activity
//! Log's OData filter, the `--filter` text in Log Analytics' KQL - comes from the
//! catalog-checked command, and is escaped for its language anyway.

use super::format::{
    count_entries, format_number, live_entries, live_header, live_text, live_time,
    live_time_of_millis, live_usage, slice_whole, utf16_len, LiveReadText,
    LIVE_READ_MAX_LOG_LINE_LENGTH,
};
use super::{called, LiveReadFailure, LiveReadTarget, NotFoundRecogniser};
use crate::cloud_costs::records::{ReadBudget, ReadError};
use crate::cloud_reads::azure_inventory::kql_string_literal;
use crate::cloud_savings::cloud::{
    answer_to, scrub, Answer, CloudError, ConnectionSettings, URI_COMPONENT,
};
use crate::cloud_savings::clouds::Clouds;
use crate::cloud_shared::{number_of, read_text};
use chrono::{DateTime, SecondsFormat, Utc};
use ou_resource_policy::cloud_catalog::{
    get_cloud_integer_flag, get_cloud_resource_kind, CloudParamValue, CloudProvider,
    CLOUD_DEFAULT_EVENT_HOURS, CLOUD_DEFAULT_LOG_MINUTES, CLOUD_DEFAULT_ROW_LIMIT,
};
use percent_encoding::utf8_percent_encode;
use serde_json::{json, Map, Value};
use std::sync::LazyLock;

pub const AZURE_LIVE_READ_SETUP_HINT: &str = "Run the Azure connection's setup command again: it gives its app the Monitoring Reader role, which allows every read OneUptime AI's live reads make.";
const PROVIDER_TITLE: &str = "Azure";
const LOG_ANALYTICS_TITLE: &str = "Azure Log Analytics";
const RESOURCE_HEALTH_API_VERSION: &str = "2022-10-01";
const ACTIVITY_LOG_API_VERSION: &str = "2015-04-01";
const COMPUTE_USAGES_API_VERSION: &str = "2024-07-01";
const RESOURCE_GRAPH_API_VERSION: &str = "2022-10-01";
const RESOURCE_GRAPH_PAGE_SIZE: u32 = 1000;
const RESOURCE_GRAPH_MAX_PAGES: usize = 20;
/// The fields of an Activity Log entry read: never its claims, request or response.
const ACTIVITY_LOG_FIELDS: &str =
    "eventTimestamp,operationName,status,subStatus,caller,level,category,eventDataId,resourceId";
const MAX_ACTIVITY_PAGES: usize = 3;
const MAX_TAGS: usize = 20;
const MAX_ITEMS: usize = 20;
const HOUR_MS: i64 = 60 * 60 * 1000;

/// The columns a log row's words are looked for in, most telling first.
const LOG_MESSAGE_COLUMNS: &[&str] = &[
    "Message",
    "message",
    "msg_s",
    "Log_s",
    "log_s",
    "Log",
    "ResultDescription",
    "RenderedDescription",
    "Description",
    "SyslogMessage",
    "LogMessage",
    "Msg",
];

/// Columns every table has that say nothing about what happened.
const LOG_NOISE_COLUMNS: &[&str] = &[
    "TimeGenerated",
    "TenantId",
    "SourceSystem",
    "Type",
    "$table",
    "_ResourceId",
    "_SubscriptionId",
    "_BilledSize",
    "_IsBillable",
    "_ItemId",
    "_TimeReceived",
    "_Internal_WorkspaceResourceId",
    "MG",
    "ManagementGroupName",
    "ResourceId",
    "SubscriptionId",
];

/// A kind the catalog knows, read at a fixed api-version, with the fields its answer shows
/// (dotted paths into the ARM answer) (`AzureDescribeSpec`).
struct DescribeSpec {
    api_version: &'static str,
    permission: &'static str,
    facts: &'static [(&'static str, &'static str)],
}

/// `AZURE_DESCRIBE_SPECS`.
fn describe_spec(kind: &str) -> Option<&'static DescribeSpec> {
    static APP_SERVICE: DescribeSpec = DescribeSpec {
        api_version: "2023-12-01",
        permission: "Microsoft.Web/sites/read",
        facts: &[
            ("state", "properties.state"),
            ("enabled", "properties.enabled"),
            ("availability", "properties.availabilityState"),
            ("usage", "properties.usageState"),
            ("default host name", "properties.defaultHostName"),
            ("plan", "properties.serverFarmId"),
            ("HTTPS only", "properties.httpsOnly"),
            ("last modified", "properties.lastModifiedTimeUtc"),
        ],
    };
    static APP_SERVICE_PLAN: DescribeSpec = DescribeSpec {
        api_version: "2023-12-01",
        permission: "Microsoft.Web/serverfarms/read",
        facts: &[
            ("status", "properties.status"),
            ("workers", "properties.numberOfWorkers"),
            ("maximum workers", "properties.maximumNumberOfWorkers"),
            ("apps", "properties.numberOfSites"),
            ("provisioning", "properties.provisioningState"),
            ("elastic scale", "properties.elasticScaleEnabled"),
            (
                "maximum elastic workers",
                "properties.maximumElasticWorkerCount",
            ),
            ("zone redundant", "properties.zoneRedundant"),
            ("Linux", "properties.reserved"),
        ],
    };
    static CONTAINER_APP: DescribeSpec = DescribeSpec {
        api_version: "2024-03-01",
        permission: "Microsoft.App/containerApps/read",
        facts: &[
            ("provisioning", "properties.provisioningState"),
            ("running status", "properties.runningStatus"),
            ("latest revision", "properties.latestRevisionName"),
            (
                "latest ready revision",
                "properties.latestReadyRevisionName",
            ),
            (
                "revision mode",
                "properties.configuration.activeRevisionsMode",
            ),
            ("ingress FQDN", "properties.configuration.ingress.fqdn"),
            ("environment", "properties.environmentId"),
            ("workload profile", "properties.workloadProfileName"),
        ],
    };
    static VIRTUAL_MACHINE: DescribeSpec = DescribeSpec {
        api_version: "2024-07-01",
        permission: "Microsoft.Compute/virtualMachines/read",
        facts: &[
            ("size", "properties.hardwareProfile.vmSize"),
            ("provisioning", "properties.provisioningState"),
            ("OS", "properties.storageProfile.osDisk.osType"),
            ("priority", "properties.priority"),
            ("eviction policy", "properties.evictionPolicy"),
            ("created", "properties.timeCreated"),
        ],
    };
    static VM_SCALE_SET: DescribeSpec = DescribeSpec {
        api_version: "2024-07-01",
        permission: "Microsoft.Compute/virtualMachineScaleSets/read",
        facts: &[
            ("provisioning", "properties.provisioningState"),
            ("upgrade policy", "properties.upgradePolicy.mode"),
            ("orchestration mode", "properties.orchestrationMode"),
            (
                "automatic repairs",
                "properties.automaticRepairsPolicy.enabled",
            ),
            ("overprovision", "properties.overprovision"),
            ("created", "properties.timeCreated"),
        ],
    };
    static POSTGRESQL_FLEXIBLE_SERVER: DescribeSpec = DescribeSpec {
        api_version: "2022-12-01",
        permission: "Microsoft.DBforPostgreSQL/flexibleServers/read",
        facts: &[
            ("state", "properties.state"),
            ("version", "properties.version"),
            ("FQDN", "properties.fullyQualifiedDomainName"),
            ("storage (GB)", "properties.storage.storageSizeGB"),
            ("high availability", "properties.highAvailability.mode"),
            (
                "high availability state",
                "properties.highAvailability.state",
            ),
            (
                "standby zone",
                "properties.highAvailability.standbyAvailabilityZone",
            ),
            ("availability zone", "properties.availabilityZone"),
            ("replication role", "properties.replicationRole"),
            ("replicas allowed", "properties.replicaCapacity"),
            (
                "backup retention (days)",
                "properties.backup.backupRetentionDays",
            ),
            (
                "public network access",
                "properties.network.publicNetworkAccess",
            ),
        ],
    };
    static MYSQL_FLEXIBLE_SERVER: DescribeSpec = DescribeSpec {
        api_version: "2023-12-30",
        permission: "Microsoft.DBforMySQL/flexibleServers/read",
        facts: &[
            ("state", "properties.state"),
            ("version", "properties.version"),
            ("FQDN", "properties.fullyQualifiedDomainName"),
            ("storage (GB)", "properties.storage.storageSizeGB"),
            ("storage IOPS", "properties.storage.iops"),
            ("storage auto-grow", "properties.storage.autoGrow"),
            ("high availability", "properties.highAvailability.mode"),
            (
                "high availability state",
                "properties.highAvailability.state",
            ),
            (
                "standby zone",
                "properties.highAvailability.standbyAvailabilityZone",
            ),
            ("availability zone", "properties.availabilityZone"),
            ("replication role", "properties.replicationRole"),
            (
                "public network access",
                "properties.network.publicNetworkAccess",
            ),
        ],
    };
    static SQL_FAILOVER_GROUP: DescribeSpec = DescribeSpec {
        api_version: "2021-11-01",
        permission: "Microsoft.Sql/servers/failoverGroups/read",
        facts: &[
            ("replication role", "properties.replicationRole"),
            ("replication state", "properties.replicationState"),
            (
                "read-write failover policy",
                "properties.readWriteEndpoint.failoverPolicy",
            ),
            (
                "read-write grace period (minutes)",
                "properties.readWriteEndpoint.failoverWithDataLossGracePeriodMinutes",
            ),
            (
                "read-only failover policy",
                "properties.readOnlyEndpoint.failoverPolicy",
            ),
        ],
    };
    match kind {
        "app-service" => Some(&APP_SERVICE),
        "app-service-plan" => Some(&APP_SERVICE_PLAN),
        "container-app" => Some(&CONTAINER_APP),
        "virtual-machine" => Some(&VIRTUAL_MACHINE),
        "vm-scale-set" => Some(&VM_SCALE_SET),
        "postgresql-flexible-server" => Some(&POSTGRESQL_FLEXIBLE_SERVER),
        "mysql-flexible-server" => Some(&MYSQL_FLEXIBLE_SERVER),
        "sql-failover-group" => Some(&SQL_FAILOVER_GROUP),
        _ => None,
    }
}

/// `toODataString`: an OData string literal: single quotes, a quote written twice.
pub fn to_odata_string(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

/// `buildAzureLogQuery`: the Log Analytics query of a read-logs: the filter one string literal,
/// whatever it holds - a quote, a line break - and the minutes and the row limit whole numbers.
pub fn build_azure_log_query(filter: &str, minutes: u32, limit: u32) -> String {
    let source = if filter.is_empty() {
        "union *".to_string()
    } else {
        format!("search {}", kql_string_literal(filter))
    };
    format!(
        "{source} | where TimeGenerated > ago({}m) | top {} by TimeGenerated desc",
        minutes.max(1),
        limit.max(1)
    )
}

static EMPTY_OBJECT: LazyLock<Map<String, Value>> = LazyLock::new(Map::new);

/// `readObject`: an object off ARM's JSON; an empty one for anything else.
fn object(value: Option<&Value>) -> &Map<String, Value> {
    value.and_then(Value::as_object).unwrap_or(&EMPTY_OBJECT)
}

/// `readArray`: a list off ARM's JSON; an empty one for anything else.
fn array(value: Option<&Value>) -> &[Value] {
    value.and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

/// `readCloudPath`: the value at a dotted path into objects.
fn at_path<'a>(source: Option<&'a Value>, path: &str) -> Option<&'a Value> {
    let mut current = source;
    for part in path.split('.') {
        current = current.and_then(Value::as_object)?.get(part);
    }
    current
}

/// `plain`: a plain value off ARM's JSON as text; "" for an object or a list.
fn plain(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) => number
            .as_f64()
            .filter(|n| n.is_finite())
            .map(format_number)
            .unwrap_or_default(),
        Some(Value::Bool(flag)) => if *flag { "yes" } else { "no" }.to_string(),
        _ => String::new(),
    }
}

/// `Date.parse`, as epoch milliseconds.
fn parse_time(text: &str) -> Option<i64> {
    crate::product_feedback::rules::parse_js_date(text.trim())
}

/// JavaScript's `<` on strings: by UTF-16 code units.
fn js_compare(a: &str, b: &str) -> std::cmp::Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

fn is_guid(text: &str) -> bool {
    let groups: Vec<&str> = text.split('-').collect();
    groups.len() == 5
        && groups
            .iter()
            .zip([8usize, 4, 4, 4, 12])
            .all(|(group, length)| {
                group.len() == length && group.bytes().all(|byte| byte.is_ascii_hexdigit())
            })
}

/// `LOCATION_REGEX`: `^[a-z0-9]{2,40}$`.
fn is_location(text: &str) -> bool {
    (2..=40).contains(&text.len())
        && text
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
}

/// The host and port of a URL, for "only on the management host".
fn host_of(url: &str) -> Option<String> {
    let parsed = reqwest::Url::parse(url).ok()?;
    Some(format!(
        "{}:{}",
        parsed.host_str().unwrap_or_default(),
        parsed.port_or_known_default().unwrap_or_default()
    ))
}

/// `notFoundIn`: what a 404 means for a read of `what`.
fn not_found_in(what: String) -> impl Fn(&CloudError) -> Option<String> + Send + Sync {
    move |error: &CloudError| {
        (error.status == Some(404)).then(|| {
            format!(
                "Azure has no {what}: it may have been deleted or moved since OneUptime listed it."
            )
        })
    }
}

/// `explainExpiredAzureSecret`, on a read's failure.
fn explained(error: ReadError) -> ReadError {
    match error {
        ReadError::Cloud(error) => {
            ReadError::Cloud(crate::cloud_costs::azure::explain_expired_secret(error))
        }
        other => other,
    }
}

/// One read of an Azure subscription.
struct AzureLiveRead<'a> {
    clouds: &'a Clouds,
    settings: &'a ConnectionSettings,
    target: &'a LiveReadTarget,
    budget: &'a ReadBudget,
    at: DateTime<Utc>,
    us_government: bool,
    /// Every token signed in for this read: redacted from what it says.
    tokens: Vec<String>,
    notes: Vec<String>,
}

/// One live read of the command's resource: the text the model reads.
pub async fn read(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    target: &LiveReadTarget,
    budget: &ReadBudget,
    at: DateTime<Utc>,
    secrets: &mut Vec<String>,
) -> Result<String, LiveReadFailure> {
    let mut reader = AzureLiveRead {
        clouds,
        settings,
        target,
        budget,
        at,
        us_government: settings.is_azure_government()?,
        tokens: Vec::new(),
        notes: Vec::new(),
    };
    let answer = match target.command.operation.name {
        "describe" => reader.describe().await,
        "recent-events" => reader.recent_events().await,
        "quota-usage" => reader.quota_usage().await,
        "read-logs" => reader.read_logs().await,
        other => Err(LiveReadFailure::Refused(format!(
            "cloud {other} is not one of the reads OneUptime makes on Azure."
        ))),
    };
    secrets.append(&mut reader.tokens);
    answer
}

impl AzureLiveRead<'_> {
    fn id(&self) -> &str {
        &self.target.resource.id
    }

    fn kind(&self) -> Option<&'static str> {
        self.target.resource.kind
    }

    fn kind_name(&self) -> &'static str {
        get_cloud_resource_kind(CloudProvider::Azure, self.kind())
            .map_or("resource", |kind| kind.display_name)
    }

    fn integer_flag(&self, name: &str, fallback: u32) -> u32 {
        get_cloud_integer_flag(&self.target.command, name).unwrap_or(fallback)
    }

    fn text_flag(&self, name: &str) -> String {
        match self.target.command.flags.get(name) {
            Some(CloudParamValue::Word(word)) => word.clone(),
            _ => String::new(),
        }
    }

    fn management(&self) -> String {
        self.clouds.endpoints.azure_management(self.us_government)
    }

    fn subscription_id(&self) -> Result<String, LiveReadFailure> {
        let subscription = self.target.account_id.trim().to_string();
        if !is_guid(&subscription) {
            return Err(LiveReadFailure::Refused(
                "The subscription ID must be a GUID such as 00000000-0000-0000-0000-000000000000."
                    .to_string(),
            ));
        }
        Ok(subscription)
    }

    fn secrets(&self) -> Vec<String> {
        let mut secrets: Vec<String> = self.tokens.clone();
        let secret = self.settings.secret_text("clientSecret");
        if !secret.is_empty() {
            secrets.push(secret);
        }
        secrets
    }

    /// A token of the app for `scope`: Resource Manager's, or Log Analytics'.
    async fn token(&mut self, scope: Option<&str>) -> Result<String, ReadError> {
        let token = match scope {
            None => {
                crate::cloud_savings::azure::sign_in(self.clouds, self.settings, self.us_government)
                    .await
            }
            Some(scope) => {
                crate::cloud_savings::azure::sign_in_for(
                    self.clouds,
                    self.settings,
                    self.us_government,
                    scope,
                )
                .await
            }
        }
        .map_err(|error| {
            ReadError::Cloud(crate::cloud_costs::azure::explain_expired_secret(error))
        })?;
        if !self.tokens.contains(&token) {
            self.tokens.push(token.clone());
        }
        Ok(token)
    }

    /// One call, from the read's budget, asked again while Azure answers "not now"
    /// (`withCloudRetries`); its answer must be a JSON object.
    async fn send(
        &mut self,
        title: &str,
        scope: Option<&str>,
        url: &str,
        body: Option<&Value>,
        step: &str,
    ) -> Result<Value, ReadError> {
        let mut attempt = 0u32;
        loop {
            attempt += 1;
            self.budget.spend()?;
            let token = self.token(scope).await?;
            let request = match body {
                Some(body) => self
                    .clouds
                    .http
                    .post(url)
                    .header(reqwest::header::CONTENT_TYPE, "application/json")
                    .body(body.to_string()),
                None => self.clouds.http.get(url),
            };
            let request = request
                .bearer_auth(&token)
                .header(reqwest::header::ACCEPT, "application/json");
            let Answer {
                status,
                headers,
                text,
            } = answer_to(request)
                .await
                .map_err(|error| CloudError::unreachable(title, step, &error))?;
            let retry_after = headers
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.trim().parse::<u64>().ok())
                .map(std::time::Duration::from_secs);
            if (200..300).contains(&status) {
                return match serde_json::from_str::<Value>(&text) {
                    Ok(value) if value.is_object() => Ok(value),
                    _ => Err(CloudError::from_status(
                        format!(
                            "{title} {step} returned a response that is not a JSON object (HTTP {status})."
                        ),
                        status,
                        String::new(),
                    )
                    .into()),
                };
            }
            if matches!(status, 429 | 502 | 503 | 504 | 529) && attempt < self.clouds.attempts {
                self.clouds.pause_as_asked(attempt, retry_after).await;
                continue;
            }
            let said = serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|body| {
                    body.get("error")
                        .and_then(|error| error.get("message"))
                        .and_then(Value::as_str)
                        .map(str::to_string)
                })
                .unwrap_or_default();
            let secrets = self.secrets();
            let secrets: Vec<&str> = secrets.iter().map(String::as_str).collect();
            return Err(explained(
                CloudError::from_status(
                    scrub(
                        &format!("{title} {step} failed with HTTP {status}: {said}"),
                        &secrets,
                    ),
                    status,
                    scrub(&text, &secrets),
                )
                .into(),
            ));
        }
    }

    /// An ARM GET (`get`): a refused permission names `permission`, a 404 `not_found`'s words.
    async fn get(
        &mut self,
        url: &str,
        step: &str,
        permission: &str,
        not_found: NotFoundRecogniser<'_>,
    ) -> Result<Value, LiveReadFailure> {
        let result = self.send(PROVIDER_TITLE, None, url, None, step).await;
        called(permission, not_found, result)
    }

    /// An ARM GET of the resource itself, or of a path under it (`getResource`).
    async fn get_resource(
        &mut self,
        suffix: &str,
        api_version: &str,
        step: &str,
        permission: &str,
    ) -> Result<Value, LiveReadFailure> {
        let url = format!(
            "{}{}{suffix}?api-version={}",
            self.management(),
            self.id(),
            utf8_percent_encode(api_version, URI_COMPONENT)
        );
        let not_found = not_found_in(format!(
            "{} {}",
            self.kind_name(),
            live_text(self.id(), 300, false)
        ));
        self.get(&url, step, permission, Some(&not_found)).await
    }

    /// The resource's row in Azure Resource Graph, or `None` when Resource Graph has none
    /// (`readResourceGraphRow`).
    async fn read_resource_graph_row(
        &mut self,
    ) -> Result<Option<Map<String, Value>>, LiveReadFailure> {
        let subscription = self.subscription_id()?;
        let query = format!(
            "Resources | where id =~ {} | project id, name, type, location, kind, sku, tags, provisioningState=properties.provisioningState",
            kql_string_literal(self.id())
        );
        let url = format!(
            "{}/providers/Microsoft.ResourceGraph/resources?api-version={RESOURCE_GRAPH_API_VERSION}",
            self.management()
        );
        let mut rows: Vec<Map<String, Value>> = Vec::new();
        let mut skip_token = String::new();
        for _ in 0..RESOURCE_GRAPH_MAX_PAGES {
            let mut options =
                json!({ "$top": RESOURCE_GRAPH_PAGE_SIZE, "resultFormat": "objectArray" });
            if !skip_token.is_empty() {
                options["$skipToken"] = Value::from(skip_token.as_str());
            }
            let body =
                json!({ "subscriptions": [subscription], "query": query, "options": options });
            let result = self
                .send(
                    PROVIDER_TITLE,
                    None,
                    &url,
                    Some(&body),
                    "resource graph query",
                )
                .await;
            let answer = called("Microsoft.ResourceGraph/resources/read", None, result)?;
            rows.extend(
                array(answer.get("data"))
                    .iter()
                    .map(|row| object(Some(row)).clone()),
            );
            let next = read_text(answer.get("$skipToken"));
            if next.is_empty() || next == skip_token {
                break;
            }
            skip_token = next;
        }
        let id = self.id().to_lowercase();
        Ok(rows
            .into_iter()
            .find(|row| read_text(row.get("id")).to_lowercase() == id))
    }

    fn header(&self, calls: &[&str], subject: &str) -> LiveReadText {
        LiveReadText::new(live_header("Azure", &self.at, calls, subject))
    }

    fn finish(&self, mut text: LiveReadText) -> String {
        for note in &self.notes {
            text.note(note);
        }
        text.text()
    }

    // ---- describe ---------------------------------------------------------------------------

    async fn describe(&mut self) -> Result<String, LiveReadFailure> {
        let Some(spec) = self.kind().and_then(describe_spec) else {
            return self.describe_from_resource_graph().await;
        };
        let answer = self
            .get_resource("", spec.api_version, "resource request", spec.permission)
            .await?;
        let mut calls = vec![format!(
            "Azure Resource Manager GET (api-version {})",
            spec.api_version
        )];
        let instance_view = if self.kind() == Some("virtual-machine") {
            let read = self
                .get_resource(
                    "/instanceView",
                    spec.api_version,
                    "instance view request",
                    "Microsoft.Compute/virtualMachines/instanceView/read",
                )
                .await;
            self.optional_part("The VM's instance view", read)?
        } else {
            None
        };
        if instance_view.is_some() {
            calls.push("instanceView".to_string());
        }
        let call_names: Vec<&str> = calls.iter().map(String::as_str).collect();
        let mut text = self.header(&call_names, &format!("{} {}", self.kind_name(), self.id()));
        let answer = Some(&answer);
        text.fact_value("name", at_path(answer, "name"));
        text.fact_value("type", at_path(answer, "type"));
        text.fact_value("location", at_path(answer, "location"));
        text.fact_value("kind", at_path(answer, "kind"));
        text.fact("resource group", self.target.resource.part("resourceGroup"));
        text.fact("SKU", &sku(at_path(answer, "sku")));
        text.fact(
            "zones",
            &array(at_path(answer, "zones"))
                .iter()
                .map(|zone| plain(Some(zone)))
                .collect::<Vec<_>>()
                .join(", "),
        );
        for (label, path) in spec.facts {
            text.fact(label, &plain(at_path(answer, path)));
        }
        self.describe_kind(&mut text, answer);
        if let Some(view) = &instance_view {
            describe_instance_view(&mut text, view);
        }
        text.list(
            "tags",
            &live_entries(Some(object(at_path(answer, "tags"))), MAX_TAGS),
            Some(count_entries(at_path(answer, "tags"))),
            None,
            None,
        );
        Ok(self.finish(text))
    }

    /// `readOptionalPart`: a part of a read the rest does not depend on - its value, or, when
    /// the connection may not make the call, the budget ran out or the cloud failed, `None` and
    /// a note saying why.
    fn optional_part(
        &mut self,
        what: &str,
        read: Result<Value, LiveReadFailure>,
    ) -> Result<Option<Value>, LiveReadFailure> {
        match read {
            Ok(value) => Ok(Some(value)),
            Err(LiveReadFailure::BudgetSpent) => {
                self.notes.push(format!(
                    "{what} not read: the read reached its request limit first."
                ));
                Ok(None)
            }
            Err(LiveReadFailure::Permission { permission, .. }) => {
                self.notes.push(format!(
                    "{what} not read: the connection may not call {}. {AZURE_LIVE_READ_SETUP_HINT}",
                    permission.as_deref().unwrap_or("the API it needs")
                ));
                Ok(None)
            }
            Err(LiveReadFailure::Cloud(error)) => {
                self.notes
                    .push(format!("{what} not read: {}", error.message));
                Ok(None)
            }
            Err(other) => Err(other),
        }
    }

    /// What a kind shows beyond its plain fields: lists, and values made of several fields
    /// (`describeKind`).
    fn describe_kind(&self, text: &mut LiveReadText, answer: Option<&Value>) {
        match self.kind() {
            Some("app-service") => {
                let swap = object(at_path(answer, "properties.slotSwapStatus"));
                let source = plain(swap.get("sourceSlotName"));
                text.fact(
                    "last slot swap",
                    &if source.is_empty() {
                        String::new()
                    } else {
                        format!(
                            "{source} to {} at {}",
                            plain(swap.get("destinationSlotName")),
                            live_time(&plain(swap.get("timestampUtc")), false)
                        )
                    },
                );
                let names: Vec<String> = array(at_path(answer, "properties.hostNames"))
                    .iter()
                    .take(MAX_ITEMS)
                    .map(|name| plain(Some(name)))
                    .collect();
                text.list("host names", &names, None, None, None);
            }
            Some("container-app") => {
                let scale = object(at_path(answer, "properties.template.scale"));
                let (min, max) = (
                    plain(scale.get("minReplicas")),
                    plain(scale.get("maxReplicas")),
                );
                text.fact(
                    "replicas",
                    &if min.is_empty() && max.is_empty() {
                        String::new()
                    } else {
                        format!(
                            "{} to {}",
                            if min.is_empty() { "0" } else { &min },
                            if max.is_empty() { "?" } else { &max }
                        )
                    },
                );
                let traffic: Vec<String> =
                    array(at_path(answer, "properties.configuration.ingress.traffic"))
                        .iter()
                        .take(MAX_ITEMS)
                        .map(|raw| {
                            let route = object(Some(raw));
                            let named = plain(route.get("revisionName"));
                            let revision = if !named.is_empty() {
                                named
                            } else if route.get("latestRevision") == Some(&Value::Bool(true)) {
                                "the latest revision".to_string()
                            } else {
                                String::new()
                            };
                            let weight = plain(route.get("weight"));
                            let label = plain(route.get("label"));
                            format!(
                                "{}% to {}{}",
                                if weight.is_empty() { "0" } else { &weight },
                                if revision.is_empty() {
                                    "a revision"
                                } else {
                                    &revision
                                },
                                if label.is_empty() {
                                    String::new()
                                } else {
                                    format!(" (label {label})")
                                }
                            )
                        })
                        .collect();
                text.list("traffic", &traffic, None, None, None);
                // A container's name, image and size: never its environment, which can hold
                // secrets.
                let containers: Vec<String> =
                    array(at_path(answer, "properties.template.containers"))
                        .iter()
                        .take(MAX_ITEMS)
                        .map(|raw| {
                            let container = object(Some(raw));
                            let resources = object(container.get("resources"));
                            let (cpu, memory) =
                                (plain(resources.get("cpu")), plain(resources.get("memory")));
                            format!(
                                "{}: {}{}{}",
                                plain(container.get("name")),
                                plain(container.get("image")),
                                if cpu.is_empty() {
                                    String::new()
                                } else {
                                    format!(", {cpu} CPU")
                                },
                                if memory.is_empty() {
                                    String::new()
                                } else {
                                    format!(", {memory}")
                                }
                            )
                        })
                        .collect();
                text.list("containers", &containers, None, None, None);
            }
            Some("virtual-machine") => {
                let image = object(at_path(answer, "properties.storageProfile.imageReference"));
                text.fact(
                    "image",
                    &["publisher", "offer", "sku", "version"]
                        .iter()
                        .map(|part| plain(image.get(*part)))
                        .filter(|part| !part.is_empty())
                        .collect::<Vec<_>>()
                        .join(" "),
                );
            }
            Some("sql-failover-group") => {
                let partners: Vec<String> = array(at_path(answer, "properties.partnerServers"))
                    .iter()
                    .take(MAX_ITEMS)
                    .map(|raw| {
                        let partner = object(Some(raw));
                        let location = plain(partner.get("location"));
                        format!(
                            "{}{}: {}",
                            plain(partner.get("id")),
                            if location.is_empty() {
                                String::new()
                            } else {
                                format!(" ({location})")
                            },
                            plain(partner.get("replicationRole"))
                        )
                    })
                    .collect();
                text.list("partner servers", &partners, None, None, None);
                let databases = array(at_path(answer, "properties.databases"));
                let names: Vec<String> = databases
                    .iter()
                    .take(MAX_ITEMS)
                    .map(|database| {
                        let id = plain(Some(database));
                        id.rsplit('/').next().unwrap_or_default().to_string()
                    })
                    .collect();
                text.list("databases", &names, Some(databases.len()), None, None);
            }
            _ => {}
        }
    }

    async fn describe_from_resource_graph(&mut self) -> Result<String, LiveReadFailure> {
        let Some(row) = self.read_resource_graph_row().await? else {
            return Err(LiveReadFailure::NotFound(format!(
                "Azure Resource Graph has no resource {} in subscription {}: it may have been deleted or moved since OneUptime listed it.",
                live_text(self.id(), 300, false),
                self.target.account_id
            )));
        };
        let mut text = self.header(
            &["Azure Resource Graph"],
            &format!("{} {}", self.kind_name(), self.id()),
        );
        text.fact_value("name", row.get("name"));
        text.fact_value("type", row.get("type"));
        text.fact_value("location", row.get("location"));
        text.fact_value("kind", row.get("kind"));
        text.fact("resource group", self.target.resource.part("resourceGroup"));
        text.fact("SKU", &sku(row.get("sku")));
        text.fact("provisioning", &plain(row.get("provisioningState")));
        text.list(
            "tags",
            &live_entries(Some(object(row.get("tags"))), MAX_TAGS),
            Some(count_entries(row.get("tags"))),
            None,
            None,
        );
        Ok(self.finish(text))
    }

    // ---- recent-events ----------------------------------------------------------------------

    async fn recent_events(&mut self) -> Result<String, LiveReadFailure> {
        let hours = self.integer_flag("hours", CLOUD_DEFAULT_EVENT_HOURS);
        let limit = self.integer_flag("limit", CLOUD_DEFAULT_ROW_LIMIT);
        let start_ms = self.at.timestamp_millis() - i64::from(hours) * HOUR_MS;
        let span = format!(
            "in the last {hours} hour{}",
            if hours == 1 { "" } else { "s" }
        );
        let health = self.read_resource_health().await?;
        let events = self.read_activity_log(start_ms, limit).await?;
        let calls: &[&str] = if health.is_some() {
            &[
                "Resource Health availabilityStatuses/current",
                "Activity Log",
            ]
        } else {
            &["Activity Log"]
        };
        let mut text = self.header(
            calls,
            &format!(
                "what happened to {} {} {span}, newest first",
                self.kind_name(),
                self.id()
            ),
        );
        if let Some(health) = &health {
            let properties = object(health.get("properties"));
            let occurred = plain(properties.get("occuredTime"));
            let since = live_time(
                &if occurred.is_empty() {
                    plain(properties.get("occurredTime"))
                } else {
                    occurred
                },
                false,
            );
            let reason = plain(properties.get("reasonType"));
            let state = plain(properties.get("availabilityState"));
            let summary = plain(properties.get("summary"));
            text.fact(
                "resource health",
                &format!(
                    "{}{}{}{}",
                    if state.is_empty() { "Unknown" } else { &state },
                    if summary.is_empty() {
                        String::new()
                    } else {
                        format!(" - {summary}")
                    },
                    if reason.is_empty() {
                        String::new()
                    } else {
                        format!(" ({reason})")
                    },
                    if since.is_empty() {
                        String::new()
                    } else {
                        format!(", since {since}")
                    }
                ),
            );
            text.fact_value("health detail", properties.get("detailedStatus"));
            let resolved = object(properties.get("recentlyResolved"));
            let unavailable = plain(resolved.get("unavailableSummary"));
            let from = plain(resolved.get("unavailableOccuredTime"));
            let to = plain(resolved.get("resolvedTime"));
            text.fact(
                "recently resolved",
                &if unavailable.is_empty() {
                    String::new()
                } else {
                    format!(
                        "{unavailable}{}{}",
                        if from.is_empty() {
                            String::new()
                        } else {
                            format!(", from {}", live_time(&from, false))
                        },
                        if to.is_empty() {
                            String::new()
                        } else {
                            format!(" to {}", live_time(&to, false))
                        }
                    )
                },
            );
            let actions: Vec<String> = array(properties.get("recommendedActions"))
                .iter()
                .take(3)
                .map(|raw| plain(object(Some(raw)).get("action")))
                .collect();
            text.list("recommended actions", &actions, None, None, None);
        }
        text.list(
            "activity log",
            &events,
            None,
            Some(&format!("none {span}")),
            None,
        );
        Ok(self.finish(text))
    }

    /// The resource's current availability, or `None` (with a note) when Resource Health
    /// reports nothing for this kind of resource (`readResourceHealth`).
    async fn read_resource_health(&mut self) -> Result<Option<Value>, LiveReadFailure> {
        let url = format!(
            "{}{}/providers/Microsoft.ResourceHealth/availabilityStatuses/current?api-version={RESOURCE_HEALTH_API_VERSION}",
            self.management(),
            self.id()
        );
        match self
            .get(
                &url,
                "resource health request",
                "Microsoft.ResourceHealth/availabilityStatuses/read",
                None,
            )
            .await
        {
            Ok(health) => Ok(Some(health)),
            Err(LiveReadFailure::Cloud(error))
                if matches!(error.status, Some(400 | 404 | 409 | 422)) =>
            {
                self.notes
                    .push("Resource Health reports nothing for this kind of resource.".to_string());
                Ok(None)
            }
            Err(other) => Err(other),
        }
    }

    /// The Activity Log entries that name the resource since `start_ms`, newest first
    /// (`readActivityLog`).
    async fn read_activity_log(
        &mut self,
        start_ms: i64,
        limit: u32,
    ) -> Result<Vec<String>, LiveReadFailure> {
        let iso = |ms: i64| {
            DateTime::<Utc>::from_timestamp_millis(ms)
                .map(|at| at.to_rfc3339_opts(SecondsFormat::Millis, true))
                .unwrap_or_default()
        };
        let filter = format!(
            "eventTimestamp ge '{}' and eventTimestamp le '{}' and resourceUri eq {}",
            iso(start_ms),
            iso(self.at.timestamp_millis()),
            to_odata_string(self.id())
        );
        let management = self.management();
        let management_host = host_of(&management);
        let mut url = format!(
            "{management}/subscriptions/{}/providers/Microsoft.Insights/eventtypes/management/values?api-version={ACTIVITY_LOG_API_VERSION}&%24filter={}&%24select={}",
            utf8_percent_encode(&self.subscription_id()?, URI_COMPONENT),
            utf8_percent_encode(&filter, URI_COMPONENT),
            utf8_percent_encode(ACTIVITY_LOG_FIELDS, URI_COMPONENT)
        );
        let limit = usize::try_from(limit).unwrap_or(usize::MAX);
        let mut entries: Vec<(i64, String)> = Vec::new();
        for _ in 0..MAX_ACTIVITY_PAGES {
            if entries.len() >= limit {
                break;
            }
            let answer = self
                .get(
                    &url,
                    "activity log request",
                    "Microsoft.Insights/eventtypes/values/read",
                    None,
                )
                .await?;
            for raw in array(answer.get("value")) {
                let entry = object(Some(raw));
                let Some(time_ms) = parse_time(&plain(entry.get("eventTimestamp"))) else {
                    continue;
                };
                let operation = object(entry.get("operationName"));
                let name = plain(operation.get("value"));
                let localized = plain(operation.get("localizedValue"));
                let shown = if localized.is_empty() {
                    name.clone()
                } else {
                    localized
                };
                let status_of = object(entry.get("status"));
                let localized_status = plain(status_of.get("localizedValue"));
                let status = if localized_status.is_empty() {
                    plain(status_of.get("value"))
                } else {
                    localized_status
                };
                let sub_status = plain(object(entry.get("subStatus")).get("localizedValue"));
                let caller = plain(entry.get("caller"));
                let level = plain(entry.get("level"));
                let category = plain(object(entry.get("category")).get("value"));
                entries.push((
                    time_ms,
                    format!(
                        "{} {shown}{}{}{}{}{}{}",
                        live_time_of_millis(time_ms, false),
                        if !name.is_empty() && name != shown {
                            format!(" ({name})")
                        } else {
                            String::new()
                        },
                        if status.is_empty() {
                            String::new()
                        } else {
                            format!(": {status}")
                        },
                        if sub_status.is_empty() {
                            String::new()
                        } else {
                            format!(" ({sub_status})")
                        },
                        if caller.is_empty() {
                            String::new()
                        } else {
                            format!(" by {caller}")
                        },
                        if !level.is_empty() && level != "Informational" {
                            format!(" [{level}]")
                        } else {
                            String::new()
                        },
                        if !category.is_empty() && category != "Administrative" {
                            format!(" [{category}]")
                        } else {
                            String::new()
                        }
                    ),
                ));
            }
            let next = read_text(answer.get("nextLink"));
            // A link elsewhere is never followed with the token.
            if next.is_empty() || next == url || host_of(&next) != management_host {
                break;
            }
            url = next;
        }
        entries.sort_by_key(|entry| std::cmp::Reverse(entry.0));
        Ok(entries
            .into_iter()
            .take(limit)
            .map(|(_, text)| text)
            .collect())
    }

    // ---- quota-usage ------------------------------------------------------------------------

    /// "eastus" from the inventory row, or from the resource itself (`readLocation`).
    async fn read_location(&mut self) -> Result<String, LiveReadFailure> {
        let normalize = |value: &str| value.to_lowercase().replace(' ', "");
        let from_inventory = normalize(
            self.target
                .inventory
                .as_ref()
                .map_or("", |row| row.region.as_str()),
        );
        if is_location(&from_inventory) {
            return Ok(from_inventory);
        }
        let location = match self.kind().and_then(describe_spec) {
            Some(spec) => {
                let answer = self
                    .get_resource("", spec.api_version, "resource request", spec.permission)
                    .await?;
                normalize(&plain(answer.get("location")))
            }
            None => normalize(&plain(
                self.read_resource_graph_row()
                    .await?
                    .as_ref()
                    .and_then(|row| row.get("location")),
            )),
        };
        if !is_location(&location) {
            return Err(LiveReadFailure::Refused(format!(
                "{} is not in one Azure location, and cloud quota-usage reads the Compute usages of one location.",
                live_text(self.id(), 300, false)
            )));
        }
        Ok(location)
    }

    async fn quota_usage(&mut self) -> Result<String, LiveReadFailure> {
        let limit = usize::try_from(self.integer_flag("limit", CLOUD_DEFAULT_ROW_LIMIT))
            .unwrap_or(usize::MAX);
        let location = self.read_location().await?;
        let url = format!(
            "{}/subscriptions/{}/providers/Microsoft.Compute/locations/{location}/usages?api-version={COMPUTE_USAGES_API_VERSION}",
            self.management(),
            utf8_percent_encode(&self.subscription_id()?, URI_COMPONENT)
        );
        let answer = self
            .get(
                &url,
                "compute usages request",
                "Microsoft.Compute/locations/usages/read",
                None,
            )
            .await?;
        let mut usages: Vec<(String, f64, String)> = array(answer.get("value"))
            .iter()
            .map(|raw| {
                let usage = object(Some(raw));
                let name = object(usage.get("name"));
                let used = number_of(usage.get("currentValue")).unwrap_or(0.0);
                let cap = number_of(usage.get("limit")).unwrap_or(0.0);
                let value = plain(name.get("value"));
                let localized = plain(name.get("localizedValue"));
                let shown = if localized.is_empty() {
                    value.clone()
                } else {
                    localized
                };
                let unit = plain(usage.get("unit"));
                let text = format!(
                    "{shown}{}: {}",
                    if !value.is_empty() && value != shown {
                        format!(" ({value})")
                    } else {
                        String::new()
                    },
                    live_usage(
                        used,
                        cap,
                        Some(if unit == "Count" { "" } else { unit.as_str() })
                    )
                );
                (shown, if cap > 0.0 { used / cap } else { -1.0 }, text)
            })
            .filter(|(name, _, _)| !name.is_empty())
            .collect();
        usages.sort_by(|a, b| {
            b.1.partial_cmp(&a.1)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| js_compare(&a.0, &b.0))
        });
        let mut text = self.header(
            &["Compute usages"],
            &format!(
                "the Compute usages of {location} in subscription {}, for {} {}, highest usage first",
                self.target.account_id,
                self.kind_name(),
                self.id()
            ),
        );
        let shown: Vec<String> = usages
            .iter()
            .take(limit)
            .map(|(_, _, text)| text.clone())
            .collect();
        text.list(
            "usages",
            &shown,
            Some(usages.len()),
            Some(&format!("none listed for {location}")),
            None,
        );
        Ok(self.finish(text))
    }

    // ---- read-logs --------------------------------------------------------------------------

    /// One Log Analytics query of the resource: its result's tables (`queryLogAnalytics`).
    async fn query_log_analytics(
        &mut self,
        query: &str,
        minutes: u32,
    ) -> Result<Value, LiveReadFailure> {
        let base = self
            .clouds
            .endpoints
            .azure_log_analytics(self.us_government);
        let scope = format!(
            "{}/.default",
            if self.us_government {
                "https://api.loganalytics.us"
            } else {
                "https://api.loganalytics.io"
            }
        );
        let url = format!("{base}/v1{}/query", self.id());
        let body = json!({ "query": query, "timespan": format!("PT{minutes}M") });
        let result = self
            .send(
                LOG_ANALYTICS_TITLE,
                Some(&scope),
                &url,
                Some(&body),
                "log query",
            )
            .await;
        let not_found = not_found_in(format!(
            "{} {} in Log Analytics",
            self.kind_name(),
            live_text(self.id(), 300, false)
        ));
        called("Microsoft.Insights/logs/*/read", Some(&not_found), result)
    }

    async fn read_logs(&mut self) -> Result<String, LiveReadFailure> {
        let minutes = self.integer_flag("minutes", CLOUD_DEFAULT_LOG_MINUTES);
        let limit = self.integer_flag("limit", CLOUD_DEFAULT_ROW_LIMIT);
        let filter = self.text_flag("filter");
        let query = build_azure_log_query(&filter, minutes, limit);
        let answer = self.query_log_analytics(&query, minutes).await?;
        let mut lines: Vec<(Option<i64>, String)> = Vec::new();
        for raw_table in array(answer.get("tables")) {
            let table = object(Some(raw_table));
            let columns: Vec<String> = array(table.get("columns"))
                .iter()
                .map(|column| read_text(object(Some(column)).get("name")))
                .collect();
            for row in array(table.get("rows")) {
                if let Value::Array(row) = row {
                    lines.push(log_line(&columns, row));
                }
            }
        }
        lines.sort_by_key(|line| std::cmp::Reverse(line.0.unwrap_or(0)));
        let span = format!(
            "the last {minutes} minute{}",
            if minutes == 1 { "" } else { "s" }
        );
        let mut text = self.header(
            &["Log Analytics query"],
            &format!(
                "log lines of {} {}, {span}{}, newest first",
                self.kind_name(),
                self.id(),
                if filter.is_empty() {
                    String::new()
                } else {
                    format!(", containing \"{filter}\"")
                }
            ),
        );
        let shown: Vec<String> = lines
            .iter()
            .take(usize::try_from(limit).unwrap_or(usize::MAX))
            .map(|(_, text)| text.clone())
            .collect();
        text.list(
            "lines",
            &shown,
            None,
            Some(&format!(
                "none in {span}{}. A resource's logs reach Log Analytics only when a diagnostic setting sends them to a workspace",
                if filter.is_empty() {
                    String::new()
                } else {
                    format!(" containing \"{filter}\"")
                }
            )),
            Some(LIVE_READ_MAX_LOG_LINE_LENGTH + 200),
        );
        text.line(format!("query: {query}"));
        Ok(self.finish(text))
    }
}

/// "P1v3 (PremiumV3), capacity 3" from ARM's sku object (`sku`).
fn sku(value: Option<&Value>) -> String {
    let sku = object(value);
    let name = plain(sku.get("name"));
    if name.is_empty() {
        return String::new();
    }
    let tier = plain(sku.get("tier"));
    let capacity = plain(sku.get("capacity"));
    format!(
        "{name}{}{}",
        if !tier.is_empty() && tier != name {
            format!(" ({tier})")
        } else {
            String::new()
        },
        if capacity.is_empty() {
            String::new()
        } else {
            format!(", capacity {capacity}")
        }
    )
}

/// A VM's instance view: its statuses, its agent, its health and its OS
/// (`describeInstanceView`).
fn describe_instance_view(text: &mut LiveReadText, view: &Value) {
    let view = Some(view);
    let statuses: Vec<String> = array(at_path(view, "statuses"))
        .iter()
        .take(MAX_ITEMS)
        .map(|raw| {
            let status = object(Some(raw));
            let time = live_time(&plain(status.get("time")), false);
            let display = plain(status.get("displayStatus"));
            let level = plain(status.get("level"));
            let message = plain(status.get("message"));
            format!(
                "{}{}{}{}",
                if display.is_empty() {
                    plain(status.get("code"))
                } else {
                    display
                },
                if !level.is_empty() && level != "Info" {
                    format!(" [{level}]")
                } else {
                    String::new()
                },
                if time.is_empty() {
                    String::new()
                } else {
                    format!(" at {time}")
                },
                if message.is_empty() {
                    String::new()
                } else {
                    format!(": {message}")
                }
            )
        })
        .collect();
    text.list("statuses", &statuses, None, None, None);
    let agent = object(at_path(view, "vmAgent"));
    let agent_status = array(agent.get("statuses"))
        .iter()
        .map(|raw| plain(object(Some(raw)).get("displayStatus")))
        .filter(|status| !status.is_empty())
        .collect::<Vec<_>>()
        .join(", ");
    let version = plain(agent.get("vmAgentVersion"));
    text.fact(
        "VM agent",
        &if version.is_empty() {
            agent_status
        } else if agent_status.is_empty() {
            version
        } else {
            format!("{version}, {agent_status}")
        },
    );
    text.fact(
        "health",
        &plain(at_path(view, "vmHealth.status.displayStatus")),
    );
    text.fact(
        "OS",
        format!(
            "{} {}",
            plain(at_path(view, "osName")),
            plain(at_path(view, "osVersion"))
        )
        .trim(),
    );
}

/// One row of a log query as a line: its time, its table and what it says (`logLine`).
fn log_line(columns: &[String], row: &[Value]) -> (Option<i64>, String) {
    let value_of = |name: &str| {
        columns
            .iter()
            .position(|column| column == name)
            .map(|index| plain(row.get(index)))
            .unwrap_or_default()
    };
    let time_ms = parse_time(&value_of("TimeGenerated"));
    let table = {
        let table = value_of("$table");
        if table.is_empty() {
            value_of("Type")
        } else {
            table
        }
    };
    let message = LOG_MESSAGE_COLUMNS
        .iter()
        .map(|name| value_of(name))
        .find(|value| !value.is_empty())
        .unwrap_or_default();
    let mut others: Vec<String> = Vec::new();
    for (index, name) in columns.iter().enumerate() {
        if others.len() >= 8 {
            break;
        }
        let value = plain(row.get(index));
        if name.is_empty()
            || value.is_empty()
            || LOG_NOISE_COLUMNS.contains(&name.as_str())
            || LOG_MESSAGE_COLUMNS.contains(&name.as_str())
        {
            continue;
        }
        others.push(format!(
            "{name}={}",
            if utf16_len(&value) > 200 {
                format!("{}…", slice_whole(&value, 200))
            } else {
                value
            }
        ));
    }
    let said = if message.is_empty() {
        others.join(" ")
    } else if others.is_empty() {
        message
    } else {
        format!(
            "{message} | {}",
            others.iter().take(4).cloned().collect::<Vec<_>>().join(" ")
        )
    };
    (
        time_ms,
        format!(
            "{}{} {}",
            time_ms.map_or_else(String::new, |ms| live_time_of_millis(ms, true)),
            if table.is_empty() {
                String::new()
            } else {
                format!(" [{table}]")
            },
            live_text(&said, LIVE_READ_MAX_LOG_LINE_LENGTH, true)
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::super::InventoryRow;
    use super::*;
    use crate::cloud_savings::aws::AwsKeys;
    use axum::extract::{OriginalUri, Path};
    use axum::http::StatusCode;
    use axum::routing::any;
    use axum::Router;
    use ou_resource_policy::cloud_catalog::parse_cloud_command;
    use ou_resource_policy::tokenize_resource_command;
    use std::time::Duration;
    use tokio::net::TcpListener;
    use uuid::Uuid;

    fn azure_target(cmd: &str, inventory: Option<InventoryRow>) -> Result<LiveReadTarget, String> {
        let tokens = tokenize_resource_command(cmd).map_err(|e| format!("tokenize: {e:?}"))?;
        let parsed = parse_cloud_command(CloudProvider::Azure, &tokens)
            .map_err(|e| format!("parse {cmd}: {e:?}"))?;
        let resource = parsed
            .resource
            .clone()
            .ok_or_else(|| format!("missing resource in {cmd}"))?;
        Ok(LiveReadTarget {
            command: parsed,
            resource,
            account_id: "11111111-2222-3333-4444-555555555555".to_string(),
            inventory,
        })
    }

    #[test]
    fn values_are_put_into_odata_and_kql_as_literals_of_their_own() {
        assert_eq!(to_odata_string("it's"), "'it''s'");
        assert_eq!(
            build_azure_log_query("", 0, 0),
            "union * | where TimeGenerated > ago(1m) | top 1 by TimeGenerated desc"
        );
        assert_eq!(
            build_azure_log_query("a'b\nc", 30, 50),
            "search 'a\\'b\\nc' | where TimeGenerated > ago(30m) | top 50 by TimeGenerated desc"
        );
    }

    #[test]
    fn a_log_row_reads_as_its_time_table_message_and_telling_columns() {
        let columns: Vec<String> = ["TimeGenerated", "Type", "Message", "Level", "_ItemId"]
            .iter()
            .map(|name| (*name).to_string())
            .collect();
        let row = vec![
            json!("2026-12-19T01:58:30.250Z"),
            json!("AppServiceConsoleLogs"),
            json!("connection refused"),
            json!("Error"),
            json!("abc"),
        ];
        assert_eq!(
            log_line(&columns, &row),
            (
                parse_time("2026-12-19T01:58:30.250Z"),
                "2026-12-19T01:58:30.250Z [AppServiceConsoleLogs] connection refused | Level=Error"
                    .to_string()
            )
        );
        assert_eq!(
            sku(Some(
                &json!({"name": "P1v3", "tier": "PremiumV3", "capacity": 3})
            )),
            "P1v3 (PremiumV3), capacity 3"
        );
        assert_eq!(
            sku(Some(&json!({"name": "Standard", "tier": "Standard"}))),
            "Standard"
        );
        assert_eq!(plain(Some(&json!(true))), "yes");
    }

    #[tokio::test]
    async fn azure_live_reads_cover_describes_resource_graph_events_quotas_and_logs(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let app = Router::new()
            .route(
                "/azure-login/{*rest}",
                any(|| async {
                    (
                        StatusCode::OK,
                        json!({"access_token": "az-live-tok", "expires_in": 3600}).to_string(),
                    )
                }),
            )
            .route(
                "/azure-logs/{*rest}",
                any(|| async {
                    (
                        StatusCode::OK,
                        json!({
                            "tables": [{
                                "columns": [
                                    {"name": "TimeGenerated"},
                                    {"name": "$table"},
                                    {"name": "Message"},
                                    {"name": "Level"}
                                ],
                                "rows": [[
                                    "2026-11-16T11:59:00.000Z",
                                    "ContainerAppConsoleLogs_CL",
                                    "upstream request timed out",
                                    "Error"
                                ]]
                            }]
                        })
                        .to_string(),
                    )
                }),
            )
            .route(
                "/azure/{*rest}",
                any(|Path(rest): Path<String>, OriginalUri(uri): OriginalUri| async move {
                    let q = uri.query().unwrap_or("");
                    if rest.contains("Microsoft.ResourceGraph/resources") {
                        return (
                            StatusCode::OK,
                            json!({
                                "data": [{
                                    "id": "/subscriptions/11111111-2222-3333-4444-555555555555/resourceGroups/rg/providers/Microsoft.Storage/storageAccounts/storage-acct",
                                    "name": "storage-acct",
                                    "type": "microsoft.storage/storageaccounts",
                                    "location": "eastus",
                                    "kind": "StorageV2",
                                    "sku": {"name": "Standard_LRS", "tier": "Standard"},
                                    "provisioningState": "Succeeded",
                                    "tags": {"env": "prod"}
                                }]
                            })
                            .to_string(),
                        );
                    }
                    if rest.contains("availabilityStatuses/current") {
                        if rest.contains("no-health") {
                            return (StatusCode::NOT_FOUND, json!({"error": {"code": "NotFound"}}).to_string());
                        }
                        return (
                            StatusCode::OK,
                            json!({
                                "properties": {
                                    "availabilityState": "Degraded",
                                    "summary": "Platform maintenance",
                                    "reasonType": "Planned",
                                    "occuredTime": "2026-11-16T11:00:00Z",
                                    "detailedStatus": "Host rebooting",
                                    "recentlyResolved": {
                                        "unavailableSummary": "Brief blip",
                                        "unavailableOccuredTime": "2026-11-16T10:00:00Z",
                                        "resolvedTime": "2026-11-16T10:05:00Z"
                                    },
                                    "recommendedActions": [{"action": "Check app health"}]
                                }
                            })
                            .to_string(),
                        );
                    }
                    if rest.contains("Microsoft.Insights/eventtypes/management/values") {
                        return (
                            StatusCode::OK,
                            json!({
                                "value": [{
                                    "eventTimestamp": "2026-11-16T11:30:00Z",
                                    "operationName": {"value": "Microsoft.Web/sites/restart/action", "localizedValue": "Restart Web App"},
                                    "status": {"value": "Succeeded", "localizedValue": "Succeeded"},
                                    "subStatus": {"localizedValue": "OK"},
                                    "caller": "ops@acme.test",
                                    "level": "Warning",
                                    "category": {"value": "ServiceHealth"}
                                }]
                            })
                            .to_string(),
                        );
                    }
                    if rest.contains("Microsoft.Compute/locations/") && rest.contains("/usages") {
                        return (
                            StatusCode::OK,
                            json!({
                                "value": [
                                    {"name": {"value": "cores", "localizedValue": "Total Regional vCPUs"}, "currentValue": 80, "limit": 100, "unit": "Count"},
                                    {"name": {"value": "standardDSv3Family", "localizedValue": "Standard DSv3 Family vCPUs"}, "currentValue": 4, "limit": 100, "unit": "Count"}
                                ]
                            })
                            .to_string(),
                        );
                    }
                    if rest.ends_with("/instanceView") {
                        return (
                            StatusCode::OK,
                            json!({
                                "statuses": [{"code": "PowerState/running", "displayStatus": "VM running", "level": "Warning", "time": "2026-11-16T10:00:00Z", "message": "Running"}],
                                "vmAgent": {"vmAgentVersion": "2.9.0", "statuses": [{"displayStatus": "Ready"}]},
                                "vmHealth": {"status": {"displayStatus": "Healthy"}},
                                "osName": "Ubuntu",
                                "osVersion": "22.04"
                            })
                            .to_string(),
                        );
                    }
                    if rest.contains("Microsoft.Web/sites/") {
                        return (
                            StatusCode::OK,
                            json!({
                                "name": "shop-api",
                                "location": "eastus",
                                "kind": "app,linux",
                                "sku": {"name": "P1v3", "tier": "PremiumV3", "capacity": 2},
                                "properties": {
                                    "state": "Running",
                                    "enabled": true,
                                    "availabilityState": "Normal",
                                    "defaultHostName": "shop-api.azurewebsites.net",
                                    "httpsOnly": true,
                                    "slotSwapStatus": {"sourceSlotName": "staging", "destinationSlotName": "production", "timestampUtc": "2026-11-16T09:00:00Z"},
                                    "hostNames": ["shop-api.azurewebsites.net", "api.acme.test"]
                                },
                                "tags": {"env": "prod"}
                            })
                            .to_string(),
                        );
                    }
                    if rest.contains("Microsoft.App/containerApps/") {
                        return (
                            StatusCode::OK,
                            json!({
                                "name": "worker-ca",
                                "location": "eastus",
                                "properties": {
                                    "provisioningState": "Succeeded",
                                    "runningStatus": "Running",
                                    "latestRevisionName": "worker-ca--rev2",
                                    "configuration": {
                                        "activeRevisionsMode": "Multiple",
                                        "ingress": {
                                            "fqdn": "worker.eastus.azurecontainerapps.io",
                                            "traffic": [
                                                {"revisionName": "worker-ca--rev2", "weight": 80, "label": "prod"},
                                                {"latestRevision": true, "weight": 20}
                                            ]
                                        }
                                    },
                                    "template": {
                                        "scale": {"minReplicas": 1, "maxReplicas": 10},
                                        "containers": [{"name": "worker", "image": "ghcr.io/acme/worker:1.2", "resources": {"cpu": 0.5, "memory": "1Gi"}}]
                                    }
                                }
                            })
                            .to_string(),
                        );
                    }
                    if rest.contains("Microsoft.Compute/virtualMachines/") {
                        return (
                            StatusCode::OK,
                            json!({
                                "name": "web-vm-1",
                                "location": "eastus",
                                "properties": {
                                    "hardwareProfile": {"vmSize": "Standard_D4s_v5"},
                                    "provisioningState": "Succeeded",
                                    "storageProfile": {
                                        "osDisk": {"osType": "Linux"},
                                        "imageReference": {"publisher": "Canonical", "offer": "ubuntu", "sku": "22_04", "version": "latest"}
                                    }
                                }
                            })
                            .to_string(),
                        );
                    }
                    if rest.contains("Microsoft.Sql/servers/") && rest.contains("/failoverGroups/") {
                        return (
                            StatusCode::OK,
                            json!({
                                "name": "orders-fg",
                                "location": "eastus",
                                "properties": {
                                    "replicationRole": "Primary",
                                    "replicationState": "CATCH_UP",
                                    "partnerServers": [{"id": "/subscriptions/11111111-2222-3333-4444-555555555555/resourceGroups/rg/providers/Microsoft.Sql/servers/dr", "location": "westus", "replicationRole": "Secondary"}],
                                    "databases": ["/subscriptions/11111111-2222-3333-4444-555555555555/resourceGroups/rg/providers/Microsoft.Sql/servers/pri/databases/orders"]
                                }
                            })
                            .to_string(),
                        );
                    }
                    (StatusCode::NOT_FOUND, format!("unmatched azure {rest}?{q}"))
                }),
            );

        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let clouds = Clouds::local(
            &format!("http://{addr}"),
            AwsKeys {
                access_key_id: "AKIA".to_string(),
                secret_access_key: "SECRET".to_string(),
                session_token: None,
            },
        )?;
        let mut config = Map::new();
        config.insert(
            "tenantId".to_string(),
            json!("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee"),
        );
        config.insert("clientId".to_string(), json!("client-id-1"));
        let mut secrets = Map::new();
        secrets.insert("clientSecret".to_string(), json!("client-secret-1"));
        let settings = ConnectionSettings {
            project_id: Uuid::new_v4(),
            connection_id: Uuid::new_v4(),
            provider: "azure".to_string(),
            config,
            secrets,
        };
        let at = DateTime::parse_from_rfc3339("2026-11-16T12:00:00Z")?.with_timezone(&Utc);
        let budget = || ReadBudget::new(30, Duration::from_secs(20));
        let sub = "11111111-2222-3333-4444-555555555555";
        let mut collected_secrets = Vec::new();
        let ok = |r: Result<String, LiveReadFailure>| r.map_err(|e| format!("{e:?}"));

        // 1. Describe App Service, Container App, VM (+ instance view), SQL Failover Group, Resource Graph fallback
        let app_id = format!(
            "/subscriptions/{sub}/resourceGroups/rg/providers/Microsoft.Web/sites/shop-api"
        );
        let app_out = ok(read(
            &clouds,
            &settings,
            &azure_target(&format!("cloud describe {app_id}"), None)?,
            &budget(),
            at,
            &mut collected_secrets,
        )
        .await)?;
        assert!(
            app_out.contains("last slot swap: staging to production"),
            "{app_out}"
        );
        assert!(app_out.contains("api.acme.test"), "{app_out}");
        assert!(collected_secrets.iter().any(|s| s == "az-live-tok"));

        let ca_id = format!("/subscriptions/{sub}/resourceGroups/rg/providers/Microsoft.App/containerApps/worker-ca");
        let ca_out = ok(read(
            &clouds,
            &settings,
            &azure_target(&format!("cloud describe {ca_id}"), None)?,
            &budget(),
            at,
            &mut collected_secrets,
        )
        .await)?;
        assert!(ca_out.contains("replicas: 1 to 10"), "{ca_out}");
        assert!(
            ca_out.contains("80% to worker-ca--rev2 (label prod)"),
            "{ca_out}"
        );

        let vm_id = format!("/subscriptions/{sub}/resourceGroups/rg/providers/Microsoft.Compute/virtualMachines/web-vm-1");
        let vm_out = ok(read(
            &clouds,
            &settings,
            &azure_target(&format!("cloud describe {vm_id}"), None)?,
            &budget(),
            at,
            &mut collected_secrets,
        )
        .await)?;
        assert!(vm_out.contains("VM running"), "{vm_out}");
        assert!(vm_out.contains("Ubuntu 22.04"), "{vm_out}");

        let fg_id = format!("/subscriptions/{sub}/resourceGroups/rg/providers/Microsoft.Sql/servers/pri/failoverGroups/orders-fg");
        let fg_out = ok(read(
            &clouds,
            &settings,
            &azure_target(&format!("cloud describe {fg_id}"), None)?,
            &budget(),
            at,
            &mut collected_secrets,
        )
        .await)?;
        assert!(fg_out.contains("partner servers"), "{fg_out}");
        assert!(fg_out.contains("orders"), "{fg_out}");

        let sa_id = format!("/subscriptions/{sub}/resourceGroups/rg/providers/Microsoft.Storage/storageAccounts/storage-acct");
        let sa_out = ok(read(
            &clouds,
            &settings,
            &azure_target(&format!("cloud describe {sa_id}"), None)?,
            &budget(),
            at,
            &mut collected_secrets,
        )
        .await)?;
        assert!(sa_out.contains("Azure Resource Graph"), "{sa_out}");
        assert!(sa_out.contains("Standard_LRS"), "{sa_out}");

        // 2. recent-events (with Resource Health + Activity Log, and 404 Resource Health fallback)
        let ev_out = ok(read(
            &clouds,
            &settings,
            &azure_target(&format!("cloud recent-events {app_id} --hours 6"), None)?,
            &budget(),
            at,
            &mut collected_secrets,
        )
        .await)?;
        assert!(
            ev_out.contains("Degraded - Platform maintenance"),
            "{ev_out}"
        );
        assert!(ev_out.contains("Restart Web App"), "{ev_out}");

        let no_health_id = format!(
            "/subscriptions/{sub}/resourceGroups/rg/providers/Microsoft.Web/sites/no-health"
        );
        let ev_no_health = ok(read(
            &clouds,
            &settings,
            &azure_target(&format!("cloud recent-events {no_health_id}"), None)?,
            &budget(),
            at,
            &mut collected_secrets,
        )
        .await)?;
        assert!(
            ev_no_health.contains("Resource Health reports nothing"),
            "{ev_no_health}"
        );

        // 3. quota-usage (reads location from resource ARM GET when inventory missing)
        let quota_out = ok(read(
            &clouds,
            &settings,
            &azure_target(&format!("cloud quota-usage {vm_id} --limit 5"), None)?,
            &budget(),
            at,
            &mut collected_secrets,
        )
        .await)?;
        assert!(quota_out.contains("Total Regional vCPUs"), "{quota_out}");

        // 4. read-logs (Log Analytics query)
        let logs_out = ok(read(
            &clouds,
            &settings,
            &azure_target(
                &format!("cloud read-logs {ca_id} --minutes 15 --limit 10 --filter timed"),
                None,
            )?,
            &budget(),
            at,
            &mut collected_secrets,
        )
        .await)?;
        assert!(
            logs_out.contains("upstream request timed out"),
            "{logs_out}"
        );
        assert!(
            logs_out.contains("ContainerAppConsoleLogs_CL"),
            "{logs_out}"
        );

        Ok(())
    }

    #[tokio::test]
    async fn azure_live_reads_coverage_push_specs_retries_pagination_and_edge_cases(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Pure helpers: describe_spec all arms, plain/number_of/sku/log_line/is_guid/is_location/host_of
        for kind in [
            "app-service",
            "app-service-plan",
            "container-app",
            "virtual-machine",
            "vm-scale-set",
            "postgresql-flexible-server",
            "mysql-flexible-server",
            "sql-failover-group",
        ] {
            assert!(describe_spec(kind).is_some());
        }
        assert!(describe_spec("unknown").is_none());
        assert_eq!(plain(Some(&json!(true))), "yes");
        assert_eq!(plain(Some(&json!(false))), "no");
        assert_eq!(plain(Some(&json!(42.5))), "42.5");
        assert_eq!(plain(Some(&json!({}))), "");
        assert_eq!(number_of(Some(&json!("12.5"))), Some(12.5));
        assert_eq!(number_of(Some(&json!(""))), None);
        assert_eq!(
            sku(Some(&json!({"name": "Basic", "tier": "Basic"}))),
            "Basic"
        );
        assert_eq!(sku(None), "");
        assert!(is_guid("11111111-2222-3333-4444-555555555555"));
        assert!(!is_guid("not-a-guid"));
        assert!(is_location("eastus2"));
        assert!(!is_location("East US"));
        assert!(host_of("https://management.azure.com/foo").is_some());
        assert!(host_of("not a url").is_none());

        // log_line: no message column, long >200 char extra column, Type fallback when $table empty
        let cols = vec![
            "TimeGenerated".into(),
            "Type".into(),
            "LongAttr".into(),
            "Extra".into(),
        ];
        let row = vec![
            json!("2026-11-16T11:00:00Z"),
            json!("AppTraces"),
            json!("z".repeat(250)),
            json!("ok"),
        ];
        let (ts, line) = log_line(&cols, &row);
        assert!(ts.is_some());
        assert!(line.contains("[AppTraces]"));
        assert!(line.contains("…"));

        // Local mock covering:
        // - 429 Retry-After retry -> 200 OK
        // - non-JSON-object 200 response error
        // - Resource Graph empty row (NotFound) and location lookup for unknown kind
        // - Activity log pagination (same-host nextLink followed, foreign nextLink stopped)
        // - 403 permission error + 404 not-found on Log Analytics
        let sub = "11111111-2222-3333-4444-555555555555";
        let retry_hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let retry_hits_srv = std::sync::Arc::clone(&retry_hits);

        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let base = format!("http://{addr}");
        let page2_url = format!("{base}/azure/activity_page_2");

        let app = Router::new()
            .route(
                "/azure-login/{*rest}",
                any(|| async {
                    (
                        StatusCode::OK,
                        json!({"access_token": "az-tok-edge", "expires_in": 3600}).to_string(),
                    )
                }),
            )
            .route(
                "/azure-logs/{*rest}",
                any(|Path(rest): Path<String>| async move {
                    if rest.contains("missing-la") {
                        return (
                            StatusCode::NOT_FOUND,
                            json!({"error": {"message": "workspace missing"}}).to_string(),
                        );
                    }
                    (StatusCode::OK, json!({"tables": []}).to_string())
                }),
            )
            .route(
                "/azure/{*rest}",
                any(move |Path(rest): Path<String>, body: axum::body::Bytes| {
                    let retry_hits_srv = std::sync::Arc::clone(&retry_hits_srv);
                    let p2 = page2_url.clone();
                    async move {
                        if rest.contains("ResourceGraph/resources") {
                            let body_s = String::from_utf8_lossy(&body);
                            if body_s.contains("gone-acct") {
                                return (StatusCode::OK, json!({"data": []}).to_string());
                            }
                            if body_s.contains("global-acct") {
                                return (
                                    StatusCode::OK,
                                    json!({"data": [{
                                        "id": format!("/subscriptions/{sub}/resourceGroups/rg/providers/Microsoft.Storage/storageAccounts/global-acct"),
                                        "name": "g",
                                        "location": "global!"
                                    }]}).to_string(),
                                );
                            }
                            return (
                                StatusCode::OK,
                                json!({"data": [{
                                    "id": format!("/subscriptions/{sub}/resourceGroups/rg/providers/Microsoft.Storage/storageAccounts/ok-acct"),
                                    "name": "ok",
                                    "location": "westus2"
                                }]}).to_string(),
                            );
                        }
                        if rest.contains("bad-json-vm") {
                            return (StatusCode::OK, "[1,2,3]".to_string());
                        }
                        if rest.contains("denied-vm") {
                            return (
                                StatusCode::FORBIDDEN,
                                json!({"error": {"message": "AuthorizationFailed az-tok-edge"}})
                                    .to_string(),
                            );
                        }
                        if rest.contains("retry-vm") {
                            if retry_hits_srv.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                                return (StatusCode::TOO_MANY_REQUESTS, String::new());
                            }
                            if rest.ends_with("/instanceView") {
                                return (StatusCode::OK, json!({"statuses": []}).to_string());
                            }
                            return (
                                StatusCode::OK,
                                json!({"name": "retry-vm", "location": "eastus", "properties": {}})
                                    .to_string(),
                            );
                        }
                        if rest.contains("availabilityStatuses/current") {
                            return (StatusCode::NOT_FOUND, String::new());
                        }
                        if rest == "activity_page_2" {
                            return (
                                StatusCode::OK,
                                json!({
                                    "value": [{
                                        "eventTimestamp": "2026-11-16T11:10:00Z",
                                        "operationName": {"value": "op2"},
                                        "status": {"value": "Failed"}
                                    }],
                                    "nextLink": "https://evil.other.example/steal"
                                })
                                .to_string(),
                            );
                        }
                        if rest.contains("eventtypes/management/values") {
                            return (
                                StatusCode::OK,
                                json!({
                                    "value": [{
                                        "eventTimestamp": "2026-11-16T11:20:00Z",
                                        "operationName": {"value": "op1"},
                                        "status": {"value": "Succeeded"}
                                    }],
                                    "nextLink": p2
                                })
                                .to_string(),
                            );
                        }
                        if rest.contains("Microsoft.Compute/locations/") && rest.contains("/usages") {
                            return (StatusCode::OK, json!({"value": []}).to_string());
                        }
                        (StatusCode::NOT_FOUND, String::new())
                    }
                }),
            );
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let clouds = Clouds::local(
            &base,
            AwsKeys {
                access_key_id: "AKIA".into(),
                secret_access_key: "SECRET".into(),
                session_token: None,
            },
        )?;
        let settings = ConnectionSettings {
            project_id: Uuid::new_v4(),
            connection_id: Uuid::new_v4(),
            provider: "azure".into(),
            config: Map::from_iter([
                (
                    "tenantId".into(),
                    json!("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee"),
                ),
                ("clientId".into(), json!("client-id-1")),
            ]),
            secrets: Map::from_iter([("clientSecret".into(), json!("client-secret-1"))]),
        };
        let at = DateTime::parse_from_rfc3339("2026-11-16T12:00:00Z")?.with_timezone(&Utc);
        let budget = || ReadBudget::new(30, Duration::from_secs(20));
        let mut secs = Vec::new();

        // 1. 429 retry succeeds on describe
        let retry_vm = format!("/subscriptions/{sub}/resourceGroups/rg/providers/Microsoft.Compute/virtualMachines/retry-vm");
        let r_ok = read(
            &clouds,
            &settings,
            &azure_target(&format!("cloud describe {retry_vm}"), None)?,
            &budget(),
            at,
            &mut secs,
        )
        .await;
        assert!(r_ok.is_ok());

        // 2. Non-object JSON 200 -> error
        let bad_vm = format!("/subscriptions/{sub}/resourceGroups/rg/providers/Microsoft.Compute/virtualMachines/bad-json-vm");
        assert!(read(
            &clouds,
            &settings,
            &azure_target(&format!("cloud describe {bad_vm}"), None)?,
            &budget(),
            at,
            &mut secs
        )
        .await
        .is_err());

        // 3. 403 permission error
        let denied_vm = format!("/subscriptions/{sub}/resourceGroups/rg/providers/Microsoft.Compute/virtualMachines/denied-vm");
        assert!(read(
            &clouds,
            &settings,
            &azure_target(&format!("cloud describe {denied_vm}"), None)?,
            &budget(),
            at,
            &mut secs
        )
        .await
        .is_err());

        // 4. Resource Graph empty -> NotFound
        let gone_sa = format!("/subscriptions/{sub}/resourceGroups/rg/providers/Microsoft.Storage/storageAccounts/gone-acct");
        assert!(matches!(
            read(
                &clouds,
                &settings,
                &azure_target(&format!("cloud describe {gone_sa}"), None)?,
                &budget(),
                at,
                &mut secs
            )
            .await,
            Err(LiveReadFailure::NotFound(_))
        ));

        // 5. Activity log pagination across 2 pages stopping at foreign nextLink
        let ev = read(
            &clouds,
            &settings,
            &azure_target(&format!("cloud recent-events {retry_vm} --hours 1"), None)?,
            &budget(),
            at,
            &mut secs,
        )
        .await
        .map_err(|e| format!("{e:?}"))?;
        assert!(ev.contains("op1") && ev.contains("op2"));

        // 6. quota-usage via Resource Graph location (valid westus2 vs invalid global!)
        let ok_sa = format!("/subscriptions/{sub}/resourceGroups/rg/providers/Microsoft.Storage/storageAccounts/ok-acct");
        let q_ok = read(
            &clouds,
            &settings,
            &azure_target(&format!("cloud quota-usage {ok_sa}"), None)?,
            &budget(),
            at,
            &mut secs,
        )
        .await
        .map_err(|e| format!("{e:?}"))?;
        assert!(q_ok.contains("westus2"));

        let global_sa = format!("/subscriptions/{sub}/resourceGroups/rg/providers/Microsoft.Storage/storageAccounts/global-acct");
        assert!(matches!(
            read(
                &clouds,
                &settings,
                &azure_target(&format!("cloud quota-usage {global_sa}"), None)?,
                &budget(),
                at,
                &mut secs
            )
            .await,
            Err(LiveReadFailure::Refused(_))
        ));

        // 7. read-logs empty result & 404 NotFound
        let empty_logs = read(
            &clouds,
            &settings,
            &azure_target(&format!("cloud read-logs {retry_vm} --minutes 1"), None)?,
            &budget(),
            at,
            &mut secs,
        )
        .await
        .map_err(|e| format!("{e:?}"))?;
        assert!(empty_logs.contains("none in the last 1 minute"));

        let missing_la = format!("/subscriptions/{sub}/resourceGroups/rg/providers/Microsoft.Compute/virtualMachines/missing-la");
        assert!(matches!(
            read(
                &clouds,
                &settings,
                &azure_target(&format!("cloud read-logs {missing_la}"), None)?,
                &budget(),
                at,
                &mut secs
            )
            .await,
            Err(LiveReadFailure::NotFound(_))
        ));

        // js_compare orders by UTF-16 code units (surrogate pair U+10000 < U+E000 in UTF-16)
        assert_eq!(js_compare("alpha", "beta"), std::cmp::Ordering::Less);
        assert_eq!(
            js_compare("\u{10000}", "\u{E000}"),
            std::cmp::Ordering::Less
        );
        assert_eq!(js_compare("same", "same"), std::cmp::Ordering::Equal);

        srv.abort();
        Ok(())
    }
}
