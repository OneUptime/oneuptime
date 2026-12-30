//! Google Cloud configuration and IAM access reader for Data Security (Node's
//! `Server/Utils/DataSecurity/Cloud/Gcp/GcpDataSecurityReader.ts` at `9d77202ce4e`).

use super::super::access::{level, AccessEntry, UnreadAccess};
use super::super::discovery::CloudStoreRead;
use super::super::kinds::kind;
use super::{
    add_posture_warning, found_or_unknown, is_valid_gcp_project_id, keep_entries,
    normalize_cloud_tags, note_read_in_part, principal_type, set_fact, set_string_list,
    unique_in_order, CloudDataSecurityReadResult, COPIES_REGION_UNREAD, DEFAULT_MAX_DURATION_SECS,
    DEFAULT_MAX_REQUESTS, MAX_STORE_WARNINGS,
};
use chrono::{DateTime, SecondsFormat, Utc};
use ou_domain_core::cloud_costs::records::{
    organization_limit_warning, ReadBudget, CLOUD_MAX_ORGANIZATION_ACCOUNTS,
};
use ou_domain_core::cloud_savings::cloud::{
    CloudError, ConnectionSettings, FailureKind, URI_COMPONENT,
};
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_domain_core::cloud_savings::gcp::{
    classify_gcp_error, read_key, search_gcp_projects, send_gcp_json, sign_in_with_scope,
};
use percent_encoding::utf8_percent_encode;
use reqwest::Method;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::time::Duration;

const CLOUD_PLATFORM_READ_SCOPE: &str = "https://www.googleapis.com/auth/cloud-platform.read-only";
const CLOUD_ASSET_SERVICE: &str = "cloudasset.googleapis.com";

const BUCKET_TYPE: &str = "storage.googleapis.com/Bucket";
const SQL_INSTANCE_TYPE: &str = "sqladmin.googleapis.com/Instance";
const DATASET_TYPE: &str = "bigquery.googleapis.com/Dataset";
const PROJECT_TYPE: &str = "cloudresourcemanager.googleapis.com/Project";

const GCP_DATA_STORE_ASSET_TYPES: &[&str] = &[BUCKET_TYPE, SQL_INSTANCE_TYPE, DATASET_TYPE];
const GCP_DATA_STORE_POLICY_ASSET_TYPES: &[&str] = &[BUCKET_TYPE, DATASET_TYPE, PROJECT_TYPE];

const ASSET_PAGE_SIZE: usize = 1000;
const ASSET_MAX_PAGES: usize = 20;
const MAX_WARNING_PLACES: usize = 5;

const SERVICE_ACCOUNT_DOMAIN: &str = "gserviceaccount.com";
const IAM_SERVICE_ACCOUNT_SUFFIX: &str = ".iam.gserviceaccount.com";
const APP_ENGINE_SERVICE_ACCOUNT_DOMAIN: &str = "appspot.gserviceaccount.com";

#[derive(Clone, Copy)]
struct GcpDataRole {
    level: &'static str,
    reads: bool,
    writes: bool,
}

const READS: GcpDataRole = GcpDataRole {
    level: level::READ,
    reads: true,
    writes: false,
};
const WRITES_ONLY: GcpDataRole = GcpDataRole {
    level: level::WRITE,
    reads: false,
    writes: true,
};
const READS_AND_WRITES: GcpDataRole = GcpDataRole {
    level: level::WRITE,
    reads: true,
    writes: true,
};
const ADMINISTERS: GcpDataRole = GcpDataRole {
    level: level::ADMIN,
    reads: true,
    writes: true,
};

fn bucket_role(role: &str) -> Option<GcpDataRole> {
    match role {
        "roles/storage.objectViewer"
        | "roles/storage.legacyObjectReader"
        | "roles/storage.legacyBucketReader" => Some(READS),
        "roles/storage.objectCreator" => Some(WRITES_ONLY),
        "roles/storage.objectUser"
        | "roles/storage.objectAdmin"
        | "roles/storage.legacyBucketWriter"
        | "roles/storage.legacyObjectOwner"
        | "roles/editor" => Some(READS_AND_WRITES),
        "roles/storage.legacyBucketOwner" | "roles/storage.admin" | "roles/owner" => {
            Some(ADMINISTERS)
        }
        _ => None,
    }
}

fn sql_role(role: &str) -> Option<GcpDataRole> {
    match role {
        "roles/cloudsql.client" | "roles/cloudsql.instanceUser" => Some(READS),
        "roles/cloudsql.editor" | "roles/editor" => Some(READS_AND_WRITES),
        "roles/cloudsql.admin" | "roles/owner" => Some(ADMINISTERS),
        _ => None,
    }
}

fn dataset_role(role: &str) -> Option<GcpDataRole> {
    match role {
        "roles/bigquery.dataViewer" | "roles/bigquery.filteredDataViewer" | "READER" => Some(READS),
        "roles/bigquery.dataEditor" | "WRITER" | "roles/editor" => Some(READS_AND_WRITES),
        "roles/bigquery.dataOwner" | "roles/bigquery.admin" | "OWNER" | "roles/owner" => {
            Some(ADMINISTERS)
        }
        _ => None,
    }
}

#[derive(Clone, Copy)]
struct GcpReadApi {
    key: &'static str,
    what: &'static str,
    role: &'static str,
    service: &'static str,
    service_title: &'static str,
}

const PROJECTS_API: GcpReadApi = GcpReadApi {
    key: "projects",
    what: "projects",
    role: "Browser (roles/browser)",
    service: "cloudresourcemanager.googleapis.com",
    service_title: "Cloud Resource Manager",
};
const RESOURCES_API: GcpReadApi = GcpReadApi {
    key: "resources",
    what: "data stores",
    role: "Cloud Asset Viewer (roles/cloudasset.viewer)",
    service: CLOUD_ASSET_SERVICE,
    service_title: "Cloud Asset",
};
const POLICIES_API: GcpReadApi = GcpReadApi {
    key: "iam-policies",
    what: "IAM policies",
    role: "Cloud Asset Viewer (roles/cloudasset.viewer)",
    service: CLOUD_ASSET_SERVICE,
    service_title: "Cloud Asset",
};

/// Options controlling one Google Cloud Data Security configuration read.
#[derive(Debug)]
pub struct GcpDataSecurityReadOptions<'a> {
    /// Connected GCP project IDs for this OneUptime project.
    pub connected_project_ids: Vec<String>,
    /// Clock timestamp for `readAt`.
    pub now: DateTime<Utc>,
    /// Shared request/time budget (also tracks `requestsMade`).
    pub budget: Option<&'a ReadBudget>,
}

struct GcpBinding {
    role: String,
    members: Vec<String>,
    conditional: bool,
}

struct GcpPolicies {
    by_asset: HashMap<String, Vec<GcpBinding>>,
    /// The project's own; none when the listing did not name it.
    project: Option<Vec<GcpBinding>>,
    complete: bool,
}

impl GcpPolicies {
    /// What the asset's own policy grants; none when it was not read. A whole listing leaves out
    /// only what has no policy.
    fn of_asset(&self, name: &str) -> Option<&[GcpBinding]> {
        self.by_asset
            .get(name)
            .map(Vec::as_slice)
            .or_else(|| self.complete.then_some(&[][..]))
    }

    /// What the project's policy grants; none when it was not read.
    fn of_project(&self) -> Option<&[GcpBinding]> {
        self.project
            .as_deref()
            .or_else(|| self.complete.then_some(&[][..]))
    }
}

/// What could not be read of who has access to a store.
struct Missing {
    /// How what it grants begins to be named ([`AccessEntry::granted_via`]).
    granted_via: &'static [&'static str],
    /// What was not read, in words.
    what: &'static str,
}

const NO_OWN_POLICY: Missing = Missing {
    granted_via: &["IAM: "],
    what: "its IAM policy was not read",
};
const NO_PROJECT_POLICY: Missing = Missing {
    granted_via: &["Project IAM: "],
    what: "the project's IAM policy was not read",
};
const NO_DATASET_ACCESS: Missing = Missing {
    granted_via: &["Dataset access: ", "IAM: "],
    what: "neither its access list nor its IAM policy was read",
};

struct GcpMember {
    principal: String,
    principal_name: Option<String>,
    principal_type: &'static str,
    is_public: bool,
    project: Option<String>,
}

#[derive(Default)]
struct GcpAccessTally {
    entries: Vec<AccessEntry>,
    external: Vec<String>,
    public_reads: Vec<String>,
    public_writes: Vec<String>,
}

#[derive(Debug)]
enum CallErr {
    Cloud(CloudError),
    BudgetSpent,
}

enum Attempted<T> {
    Ok(T),
    Failed,
}

fn text_at(val: Option<&Value>) -> String {
    val.and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

fn flag_at(val: Option<&Value>) -> Option<bool> {
    match val {
        Some(Value::Bool(b)) => Some(*b),
        Some(Value::String(s)) if s == "true" => Some(true),
        Some(Value::String(s)) if s == "false" => Some(false),
        _ => None,
    }
}

fn number_or_null(val: Option<&Value>) -> Option<f64> {
    match val {
        Some(Value::Number(n)) => n.as_f64().filter(|v| v.is_finite()),
        Some(Value::String(s)) if !s.trim().is_empty() => {
            s.trim().parse::<f64>().ok().filter(|v| v.is_finite())
        }
        _ => None,
    }
}

fn tail(value: &str) -> String {
    value.rsplit('/').next().unwrap_or(value).to_string()
}

fn is_all_addresses_cidr(value: &str) -> bool {
    matches!(value.trim(), "0.0.0.0/0" | "::/0")
}

/// Whether `email` belongs to `gserviceaccount.com` or a subdomain under it.
pub fn is_service_account_email(email: &str) -> bool {
    let Some(at) = email.rfind('@') else {
        return false;
    };
    if at < 1 {
        return false;
    }
    let domain = email[at + 1..].to_lowercase();
    domain == SERVICE_ACCOUNT_DOMAIN || domain.ends_with(&format!(".{SERVICE_ACCOUNT_DOMAIN}"))
}

fn describe_places(places: &[String]) -> String {
    let named = places
        .iter()
        .take(MAX_WARNING_PLACES)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    let more = places.len().saturating_sub(MAX_WARNING_PLACES);
    if more > 0 {
        format!("{named} and {more} more")
    } else {
        named
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum GcpIssueKind {
    Refused,
    Disabled,
    Failed,
}

struct GcpIssueRecord {
    api: GcpReadApi,
    places: Vec<String>,
    kind: GcpIssueKind,
    reason: String,
}

#[derive(Default)]
struct GcpReadIssues {
    order: Vec<&'static str>,
    by_api: HashMap<&'static str, GcpIssueRecord>,
    budget_spent: bool,
}

impl GcpReadIssues {
    fn record(&mut self, api: GcpReadApi, place: &str, err: &CloudError) {
        if let Some(existing) = self.by_api.get_mut(api.key) {
            if !existing.places.iter().any(|p| p == place) {
                existing.places.push(place.to_string());
            }
            return;
        }
        let kind = if err.kind == FailureKind::Settings && err.status == Some(403) {
            GcpIssueKind::Disabled
        } else if err.kind == FailureKind::Permission {
            GcpIssueKind::Refused
        } else {
            GcpIssueKind::Failed
        };
        self.order.push(api.key);
        self.by_api.insert(
            api.key,
            GcpIssueRecord {
                api,
                places: vec![place.to_string()],
                kind,
                reason: err.message.clone(),
            },
        );
    }

    fn get_warnings(&self) -> Vec<String> {
        let mut out = Vec::new();
        for key in &self.order {
            let Some(entry) = self.by_api.get(key) else {
                continue;
            };
            let places = describe_places(&entry.places);
            match entry.kind {
                GcpIssueKind::Refused => out.push(format!(
                    "The service account may not read the {} of {places}: give it the {} role.",
                    entry.api.what, entry.api.role
                )),
                GcpIssueKind::Disabled => {
                    let suffix = if entry.places.len() > 1 {
                        " (and the same for each of the others)"
                    } else {
                        ""
                    };
                    out.push(format!(
                        "The {} API is turned off in {places}, so the {} there were not read. Turn it on: gcloud services enable {} --project {}{suffix}",
                        entry.api.service_title, entry.api.what, entry.api.service, entry.places[0]
                    ));
                }
                GcpIssueKind::Failed => out.push(format!(
                    "Could not read the {} of {places}: {}",
                    entry.api.what, entry.reason
                )),
            }
        }
        out
    }
}

async fn attempt<T, F, Fut>(
    issues: &mut GcpReadIssues,
    api: GcpReadApi,
    place: &str,
    call: F,
) -> Result<Attempted<T>, CloudError>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<T, CallErr>>,
{
    match call().await {
        Ok(val) => Ok(Attempted::Ok(val)),
        Err(CallErr::BudgetSpent) => {
            issues.budget_spent = true;
            Ok(Attempted::Failed)
        }
        Err(CallErr::Cloud(err)) => {
            if err.kind == FailureKind::Authentication {
                return Err(err);
            }
            issues.record(api, place, &err);
            Ok(Attempted::Failed)
        }
    }
}

async fn list_assets(
    clouds: &Clouds,
    token: &str,
    budget: &ReadBudget,
    project_id: &str,
    content_type: &str,
    asset_types: &[&str],
) -> Result<(Vec<Map<String, Value>>, bool), CallErr> {
    if !is_valid_gcp_project_id(project_id) {
        return Err(CallErr::Cloud(CloudError::settings(
            "Project ID must be a valid Google Cloud project ID.",
        )));
    }
    let mut assets = Vec::new();
    let mut page_token = String::new();
    let base = clouds.endpoints.gcp_asset();
    let encoded_project = utf8_percent_encode(project_id, URI_COMPONENT);
    let step = if content_type == "RESOURCE" {
        "assets request"
    } else {
        "IAM policies request"
    };

    for _ in 0..ASSET_MAX_PAGES {
        if !budget.take() {
            return Err(CallErr::BudgetSpent);
        }
        let mut params = vec![format!("contentType={content_type}")];
        for atype in asset_types {
            params.push(format!(
                "assetTypes={}",
                utf8_percent_encode(atype, URI_COMPONENT)
            ));
        }
        params.push(format!("pageSize={ASSET_PAGE_SIZE}"));
        if !page_token.is_empty() {
            params.push(format!(
                "pageToken={}",
                utf8_percent_encode(&page_token, URI_COMPONENT)
            ));
        }
        let url = format!(
            "{base}/projects/{encoded_project}/assets?{}",
            params.join("&")
        );
        let resp = send_gcp_json(
            clouds,
            token,
            Method::GET,
            &url,
            None,
            step,
            CLOUD_ASSET_SERVICE,
            true,
        )
        .await
        .map_err(|err| CallErr::Cloud(classify_gcp_error(err, CLOUD_ASSET_SERVICE)))?;

        if let Some(arr) = resp.get("assets").and_then(Value::as_array) {
            for raw in arr {
                if let Some(obj) = raw.as_object() {
                    assets.push(obj.clone());
                }
            }
        }
        let next = text_at(resp.get("nextPageToken"));
        if next.is_empty() || next == page_token {
            return Ok((assets, true));
        }
        page_token = next;
    }

    Ok((assets, false))
}

fn read_bindings(policy: Option<&Map<String, Value>>) -> Vec<GcpBinding> {
    let mut bindings = Vec::new();
    let Some(arr) = policy
        .and_then(|p| p.get("bindings"))
        .and_then(Value::as_array)
    else {
        return bindings;
    };
    for raw in arr {
        let Some(binding) = raw.as_object() else {
            continue;
        };
        let role = text_at(binding.get("role"));
        let members: Vec<String> = binding
            .get("members")
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .map(|m| text_at(Some(m)))
                    .filter(|m| !m.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        if !role.is_empty() && !members.is_empty() {
            let conditional = binding
                .get("condition")
                .and_then(Value::as_object)
                .is_some_and(|c| !c.is_empty());
            bindings.push(GcpBinding {
                role,
                members,
                conditional,
            });
        }
    }
    bindings
}

fn index_policies(assets: Vec<Map<String, Value>>, complete: bool) -> GcpPolicies {
    let mut by_asset: HashMap<String, Vec<GcpBinding>> = HashMap::new();
    let mut project: Option<Vec<GcpBinding>> = None;
    for asset in assets {
        let bindings = read_bindings(asset.get("iamPolicy").and_then(Value::as_object));
        if text_at(asset.get("assetType")) == PROJECT_TYPE {
            project.get_or_insert_with(Vec::new).extend(bindings);
        } else {
            let name = text_at(asset.get("name"));
            by_asset.entry(name).or_default().extend(bindings);
        }
    }
    GcpPolicies {
        by_asset,
        project,
        complete,
    }
}

fn is_service_agent_local(local: &str) -> bool {
    let rest = local.strip_prefix("service-").unwrap_or(local);
    rest.as_bytes().first().is_some_and(u8::is_ascii_digit)
}

fn service_account_project(email: &str) -> Option<String> {
    let at = email.rfind('@')?;
    if at == 0 {
        return None;
    }
    let local = &email[..at];
    let domain = email[at + 1..].to_lowercase();
    if is_service_agent_local(local) {
        return None;
    }
    if let Some(project) = domain.strip_suffix(IAM_SERVICE_ACCOUNT_SUFFIX) {
        if !project.is_empty() && !project.starts_with("gcp-sa-") {
            return Some(project.to_string());
        }
        return None;
    }
    if domain == APP_ENGINE_SERVICE_ACCOUNT_DOMAIN {
        return Some(local.to_lowercase());
    }
    None
}

fn read_member(member: &str) -> Option<GcpMember> {
    let value = member.trim();
    if value.is_empty() || value.starts_with("deleted:") {
        return None;
    }
    if value == "allUsers" {
        return Some(GcpMember {
            principal: value.to_string(),
            principal_name: Some("Anyone on the internet".to_string()),
            principal_type: principal_type::PUBLIC,
            is_public: true,
            project: None,
        });
    }
    if value == "allAuthenticatedUsers" {
        return Some(GcpMember {
            principal: value.to_string(),
            principal_name: Some("Anyone with a Google account".to_string()),
            principal_type: principal_type::PUBLIC,
            is_public: true,
            project: None,
        });
    }

    let (prefix, rest) = match value.find(':') {
        Some(idx) if idx > 0 => (&value[..idx], &value[idx + 1..]),
        _ => ("", value),
    };
    Some(match prefix {
        "user" => GcpMember {
            principal: value.to_string(),
            principal_name: Some(rest.to_string()),
            principal_type: principal_type::USER,
            is_public: false,
            project: None,
        },
        "group" | "domain" => GcpMember {
            principal: value.to_string(),
            principal_name: Some(rest.to_string()),
            principal_type: principal_type::GROUP,
            is_public: false,
            project: None,
        },
        "serviceAccount" => GcpMember {
            principal: value.to_string(),
            principal_name: Some(rest.to_string()),
            principal_type: principal_type::SERVICE_ACCOUNT,
            is_public: false,
            project: service_account_project(rest),
        },
        "projectOwner" | "projectEditor" | "projectViewer" => GcpMember {
            principal: value.to_string(),
            principal_name: Some(rest.to_string()),
            principal_type: principal_type::ROLE,
            is_public: false,
            project: Some(rest.to_lowercase()),
        },
        "principal" => GcpMember {
            principal: value.to_string(),
            principal_name: None,
            principal_type: principal_type::USER,
            is_public: false,
            project: None,
        },
        "principalSet" => GcpMember {
            principal: value.to_string(),
            principal_name: None,
            principal_type: principal_type::GROUP,
            is_public: false,
            project: None,
        },
        _ => GcpMember {
            principal: value.to_string(),
            principal_name: None,
            principal_type: principal_type::SERVICE,
            is_public: false,
            project: None,
        },
    })
}

fn add_grant(
    tally: &mut GcpAccessTally,
    member: GcpMember,
    role: GcpDataRole,
    role_name: &str,
    granted_via: String,
    ours: &HashSet<String>,
    public_allowed: bool,
) {
    if member.is_public {
        if !public_allowed {
            return;
        }
        if role.reads {
            tally
                .public_reads
                .push(format!("{} has {role_name}", member.principal));
        }
        if role.writes {
            tally
                .public_writes
                .push(format!("{} has {role_name}", member.principal));
        }
    }
    let external = !member.is_public
        && member
            .project
            .as_deref()
            .is_some_and(|p| !ours.contains(&p.to_lowercase()));
    if external {
        if let Some(ref p) = member.project {
            tally.external.push(p.clone());
        }
    }
    tally.entries.push(AccessEntry {
        principal: member.principal,
        principal_name: member.principal_name,
        principal_type: member.principal_type.to_string(),
        access_level: role.level.to_string(),
        granted_via,
        is_external: member.is_public || external,
        is_public: member.is_public,
        last_used_at: None,
        is_unused: false,
    });
}

fn add_bindings(
    tally: &mut GcpAccessTally,
    bindings: &[GcpBinding],
    role_fn: fn(&str) -> Option<GcpDataRole>,
    via: &str,
    ours: &HashSet<String>,
    public_allowed: bool,
) {
    for binding in bindings {
        let Some(role) = role_fn(&binding.role) else {
            continue;
        };
        for raw in &binding.members {
            let Some(member) = read_member(raw) else {
                continue;
            };
            add_grant(
                tally,
                member,
                role,
                &binding.role,
                format!(
                    "{via}: {}{}",
                    binding.role,
                    if binding.conditional {
                        " (conditional)"
                    } else {
                        ""
                    }
                ),
                ours,
                public_allowed,
            );
        }
    }
}

fn dataset_access_member(entry: &Map<String, Value>, project_id: &str) -> Option<GcpMember> {
    let user = text_at(entry.get("userByEmail"));
    if !user.is_empty() {
        return read_member(&if is_service_account_email(&user) {
            format!("serviceAccount:{user}")
        } else {
            format!("user:{user}")
        });
    }
    let group = text_at(entry.get("groupByEmail"));
    if !group.is_empty() {
        return read_member(&format!("group:{group}"));
    }
    let domain = text_at(entry.get("domain"));
    if !domain.is_empty() {
        return read_member(&format!("domain:{domain}"));
    }
    match text_at(entry.get("specialGroup")).as_str() {
        "allAuthenticatedUsers" => return read_member("allAuthenticatedUsers"),
        "projectOwners" => return read_member(&format!("projectOwner:{project_id}")),
        "projectWriters" => return read_member(&format!("projectEditor:{project_id}")),
        "projectReaders" => return read_member(&format!("projectViewer:{project_id}")),
        _ => {}
    }
    let iam_member = text_at(entry.get("iamMember"));
    if !iam_member.is_empty() {
        return read_member(&iam_member);
    }
    let view = entry.get("view").and_then(Value::as_object);
    let routine = entry.get("routine").and_then(Value::as_object);
    let dataset = entry
        .get("dataset")
        .and_then(Value::as_object)
        .and_then(|d| d.get("dataset"))
        .and_then(Value::as_object);

    let (kind_str, ref_obj, name) = if view.is_some_and(|v| !text_at(v.get("projectId")).is_empty())
    {
        let v = view?;
        ("view", v, text_at(v.get("tableId")))
    } else if routine.is_some_and(|r| !text_at(r.get("projectId")).is_empty()) {
        let r = routine?;
        ("routine", r, text_at(r.get("routineId")))
    } else if dataset.is_some_and(|d| !text_at(d.get("projectId")).is_empty()) {
        let d = dataset?;
        ("dataset", d, String::new())
    } else {
        return None;
    };

    let ref_proj = text_at(ref_obj.get("projectId"));
    let parts: Vec<String> = [ref_proj.clone(), text_at(ref_obj.get("datasetId")), name]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect();
    Some(GcpMember {
        principal: format!("{kind_str}:{}", parts.join(".")),
        principal_name: None,
        principal_type: principal_type::SERVICE,
        is_public: false,
        project: Some(ref_proj.to_lowercase()),
    })
}

/// Says on a store who has access to it: whom `tally` found, and nobody from outside only when
/// nothing is `missing`. Returns the entries of whom it found, one for each `key_of`, and what
/// was not read.
fn say_who_has_access(
    posture: &mut Map<String, Value>,
    tally: GcpAccessTally,
    missing: &[Missing],
    key_of: impl Fn(&AccessEntry) -> String,
) -> (Vec<AccessEntry>, UnreadAccess) {
    set_string_list(
        posture,
        "sharedWithExternal",
        found_or_unknown(unique_in_order(tally.external), missing.is_empty()),
    );
    let mut unread = UnreadAccess::default();
    for part in missing {
        unread.add(part.granted_via);
        let line = format!("Could not read who has access to it: {}.", part.what);
        add_posture_warning(posture, line, Some(MAX_STORE_WARNINGS));
    }

    (keep_entries(posture, tally.entries, key_of), unread)
}

fn public_reason(tally: &GcpAccessTally) -> Option<String> {
    let reasons = unique_in_order(
        tally
            .public_reads
            .iter()
            .chain(tally.public_writes.iter())
            .cloned(),
    );
    (!reasons.is_empty()).then(|| format!("{}.", reasons.join("; ")))
}

fn public_fact(grants: &[String], read: bool) -> Option<bool> {
    if !grants.is_empty() {
        Some(true)
    } else if read {
        Some(false)
    } else {
        None
    }
}

fn bucket_replication_regions(bucket: &Map<String, Value>) -> Vec<String> {
    let placed: Vec<String> = bucket
        .get("customPlacementConfig")
        .and_then(Value::as_object)
        .and_then(|c| c.get("dataLocations"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|l| text_at(Some(l)).to_lowercase())
                .filter(|l| !l.is_empty())
                .collect()
        })
        .unwrap_or_default();
    if !placed.is_empty() {
        return placed;
    }
    let location = text_at(bucket.get("location")).to_lowercase();
    let loc_type = text_at(bucket.get("locationType")).to_lowercase();
    match location.as_str() {
        "nam4" => return vec!["us-central1".to_string(), "us-east1".to_string()],
        "eur4" => return vec!["europe-north1".to_string(), "europe-west4".to_string()],
        "asia1" => return vec!["asia-northeast1".to_string(), "asia-northeast2".to_string()],
        _ => {}
    }
    if !location.is_empty() && (loc_type == "multi-region" || loc_type == "dual-region") {
        vec![location]
    } else {
        Vec::new()
    }
}

fn add_bucket_acls(
    tally: &mut GcpAccessTally,
    bucket: &Map<String, Value>,
    ours: &HashSet<String>,
) {
    for (field, label) in [
        ("acl", "Bucket ACL"),
        ("defaultObjectAcl", "Default object ACL"),
    ] {
        let Some(arr) = bucket.get(field).and_then(Value::as_array) else {
            continue;
        };
        for raw in arr {
            let Some(entry) = raw.as_object() else {
                continue;
            };
            let entity = text_at(entry.get("entity"));
            let role_name = text_at(entry.get("role")).to_uppercase();
            if entity != "allUsers" && entity != "allAuthenticatedUsers" {
                continue;
            }
            let Some(role) = dataset_role(&role_name) else {
                continue;
            };
            let Some(member) = read_member(&entity) else {
                continue;
            };
            add_grant(
                tally,
                member,
                role,
                &format!("{role_name} in its {}", label.to_lowercase()),
                format!("{label}: {role_name}"),
                ours,
                true,
            );
        }
    }
}

fn bucket_store(
    asset: &Map<String, Value>,
    project_id: &str,
    read_at: &str,
    policies: Option<&GcpPolicies>,
    ours: &HashSet<String>,
) -> CloudStoreRead {
    let empty = Map::new();
    let resource = asset
        .get("resource")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let bucket = resource
        .get("data")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let iam_cfg = bucket
        .get("iamConfiguration")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let prevents_public =
        text_at(iam_cfg.get("publicAccessPrevention")).eq_ignore_ascii_case("enforced");
    let uniform = iam_cfg
        .get("uniformBucketLevelAccess")
        .and_then(Value::as_object)
        .and_then(|u| flag_at(u.get("enabled")))
        == Some(true)
        || iam_cfg
            .get("bucketPolicyOnly")
            .and_then(Value::as_object)
            .and_then(|b| flag_at(b.get("enabled")))
            == Some(true);

    let asset_name = text_at(asset.get("name"));
    let mut tally = GcpAccessTally::default();
    let mut missing = Vec::new();
    if let Some(own) = policies.and_then(|p| p.of_asset(&asset_name)) {
        add_bindings(&mut tally, own, bucket_role, "IAM", ours, !prevents_public);
    } else {
        missing.push(NO_OWN_POLICY);
    }
    if let Some(project) = policies.and_then(GcpPolicies::of_project) {
        add_bindings(
            &mut tally,
            project,
            bucket_role,
            "Project IAM",
            ours,
            !prevents_public,
        );
    } else {
        missing.push(NO_PROJECT_POLICY);
    }
    if !uniform && !prevents_public {
        add_bucket_acls(&mut tally, bucket, ours);
    }

    let mut posture = Map::new();
    posture.insert("readAt".to_string(), Value::String(read_at.to_string()));
    set_fact(
        &mut posture,
        "publicRead",
        if prevents_public {
            Some(false)
        } else {
            public_fact(&tally.public_reads, missing.is_empty())
        },
    );
    set_fact(
        &mut posture,
        "publicWrite",
        if prevents_public {
            Some(false)
        } else {
            public_fact(&tally.public_writes, missing.is_empty())
        },
    );
    if let Some(reason) = public_reason(&tally) {
        posture.insert("publicReason".to_string(), Value::String(reason));
    }
    set_fact(&mut posture, "blockPublicAccess", Some(prevents_public));
    set_fact(&mut posture, "uniformAccess", Some(uniform));
    set_fact(
        &mut posture,
        "customerManagedKey",
        Some(
            !bucket
                .get("encryption")
                .and_then(Value::as_object)
                .map(|e| text_at(e.get("defaultKmsKeyName")))
                .unwrap_or_default()
                .is_empty(),
        ),
    );
    set_fact(
        &mut posture,
        "versioning",
        Some(
            bucket
                .get("versioning")
                .and_then(Value::as_object)
                .and_then(|v| flag_at(v.get("enabled")))
                == Some(true),
        ),
    );
    let soft_delete_secs = bucket
        .get("softDeletePolicy")
        .and_then(Value::as_object)
        .and_then(|s| number_or_null(s.get("retentionDurationSeconds")))
        .unwrap_or(0.0);
    set_fact(&mut posture, "softDelete", Some(soft_delete_secs > 0.0));
    set_fact(
        &mut posture,
        "accessLogging",
        Some(
            !bucket
                .get("logging")
                .and_then(Value::as_object)
                .map(|l| text_at(l.get("logBucket")))
                .unwrap_or_default()
                .is_empty(),
        ),
    );
    set_string_list(
        &mut posture,
        "replicationRegions",
        Some(bucket_replication_regions(bucket)),
    );
    let (access, unread_access) =
        say_who_has_access(&mut posture, tally, &missing, AccessEntry::key);

    let name = {
        let n = text_at(bucket.get("name"));
        if n.is_empty() {
            tail(&asset_name)
        } else {
            n
        }
    };
    let region = {
        let loc = text_at(bucket.get("location"));
        let raw = if loc.is_empty() {
            text_at(resource.get("location"))
        } else {
            loc
        };
        raw.to_lowercase()
    };

    CloudStoreRead {
        kind: kind::GCP_STORAGE_BUCKET,
        provider_resource_id: asset_name,
        name,
        account_number: project_id.to_string(),
        region: (!region.is_empty()).then_some(region),
        tags: Some(normalize_cloud_tags(bucket.get("labels"))),
        posture,
        access,
        unread_access,
        size_in_bytes: None,
        object_count: None,
    }
}

fn sql_backup_retention_days(backup: &Map<String, Value>) -> Option<f64> {
    let settings = backup
        .get("backupRetentionSettings")
        .and_then(Value::as_object)?;
    let unit = {
        let u = text_at(settings.get("retentionUnit")).to_uppercase();
        if u.is_empty() {
            "COUNT".to_string()
        } else {
            u
        }
    };
    if unit == "COUNT" {
        number_or_null(settings.get("retainedBackups"))
    } else {
        None
    }
}

fn sql_instance_store(
    asset: &Map<String, Value>,
    project_id: &str,
    read_at: &str,
    policies: Option<&GcpPolicies>,
    ours: &HashSet<String>,
    regions: &HashMap<String, String>,
) -> CloudStoreRead {
    let empty = Map::new();
    let resource = asset
        .get("resource")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let instance = resource
        .get("data")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let settings = instance
        .get("settings")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let ip = settings
        .get("ipConfiguration")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let backup = settings
        .get("backupConfiguration")
        .and_then(Value::as_object)
        .unwrap_or(&empty);

    let public_ip = flag_at(ip.get("ipv4Enabled")) == Some(true);
    let ssl_mode = text_at(ip.get("sslMode")).to_uppercase();
    let backups = flag_at(backup.get("enabled")) == Some(true);
    let region = {
        let r = text_at(instance.get("region"));
        let raw = if r.is_empty() {
            text_at(resource.get("location"))
        } else {
            r
        };
        raw.to_lowercase()
    };
    let retention = sql_backup_retention_days(backup);
    let mut tally = GcpAccessTally::default();
    let mut missing = Vec::new();
    if let Some(project) = policies.and_then(GcpPolicies::of_project) {
        add_bindings(&mut tally, project, sql_role, "Project IAM", ours, true);
    } else {
        missing.push(NO_PROJECT_POLICY);
    }

    let mut replica_regions = Vec::new();
    let mut is_every_region_known = true;
    for replica in instance
        .get("replicaNames")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let name = text_at(Some(replica));
        let listed = match name.rsplit_once(':') {
            // Only this project's instances are listed.
            Some((project, _)) if project != project_id => None,
            Some((_, own)) => regions.get(&own.to_lowercase()),
            None => regions.get(&name.to_lowercase()),
        };
        match listed.filter(|other| !other.is_empty()) {
            Some(other) if *other == region => {}
            Some(other) => replica_regions.push(other.clone()),
            None => is_every_region_known = false,
        }
    }

    let open_all = public_ip
        && ip
            .get("authorizedNetworks")
            .and_then(Value::as_array)
            .is_some_and(|arr| {
                arr.iter().any(|net| {
                    net.as_object()
                        .is_some_and(|o| is_all_addresses_cidr(&text_at(o.get("value"))))
                })
            });
    let transit_enforced = if !ssl_mode.is_empty() {
        ssl_mode == "ENCRYPTED_ONLY" || ssl_mode == "TRUSTED_CLIENT_CERTIFICATE_REQUIRED"
    } else {
        flag_at(ip.get("requireSsl")) == Some(true)
    };
    let pitr = backups
        && (flag_at(backup.get("pointInTimeRecoveryEnabled")) == Some(true)
            || flag_at(backup.get("binaryLogEnabled")) == Some(true));

    let mut posture = Map::new();
    posture.insert("readAt".to_string(), Value::String(read_at.to_string()));
    set_fact(&mut posture, "publicNetworkAccess", Some(public_ip));
    set_fact(&mut posture, "openToAllAddresses", Some(open_all));
    set_fact(
        &mut posture,
        "encryptionInTransitEnforced",
        Some(transit_enforced),
    );
    set_fact(&mut posture, "backupsEnabled", Some(backups));
    set_fact(&mut posture, "pointInTimeRecovery", Some(pitr));
    set_fact(
        &mut posture,
        "deletionProtection",
        Some(flag_at(settings.get("deletionProtectionEnabled")) == Some(true)),
    );
    set_fact(
        &mut posture,
        "customerManagedKey",
        Some(
            !instance
                .get("diskEncryptionConfiguration")
                .and_then(Value::as_object)
                .map(|d| text_at(d.get("kmsKeyName")))
                .unwrap_or_default()
                .is_empty(),
        ),
    );
    set_string_list(
        &mut posture,
        "replicationRegions",
        Some(unique_in_order(replica_regions)),
    );
    let (access, unread_access) =
        say_who_has_access(&mut posture, tally, &missing, AccessEntry::key);
    if !is_every_region_known {
        note_read_in_part(&mut posture, "replicationRegions");
        let line = COPIES_REGION_UNREAD.to_string();
        add_posture_warning(&mut posture, line, Some(MAX_STORE_WARNINGS));
    }
    if backups {
        if let Some(days) = retention {
            if days.fract() == 0.0 && days.abs() < 1e15 {
                posture.insert("backupRetentionDays".to_string(), json!(days as i64));
            } else {
                posture.insert("backupRetentionDays".to_string(), json!(days));
            }
        }
    }

    let asset_name = text_at(asset.get("name"));
    let name = {
        let n = text_at(instance.get("name"));
        if n.is_empty() {
            tail(&asset_name)
        } else {
            n
        }
    };
    CloudStoreRead {
        kind: kind::GCP_CLOUDSQL_INSTANCE,
        provider_resource_id: asset_name,
        name,
        account_number: project_id.to_string(),
        region: (!region.is_empty()).then_some(region),
        tags: Some(normalize_cloud_tags(settings.get("userLabels"))),
        posture,
        access,
        unread_access,
        size_in_bytes: None,
        object_count: None,
    }
}

fn dataset_store(
    asset: &Map<String, Value>,
    project_id: &str,
    read_at: &str,
    policies: Option<&GcpPolicies>,
    ours: &HashSet<String>,
) -> CloudStoreRead {
    let empty = Map::new();
    let resource = asset
        .get("resource")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let dataset = resource
        .get("data")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let reference = dataset
        .get("datasetReference")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let dataset_project = {
        let p = text_at(reference.get("projectId"));
        if p.is_empty() {
            project_id.to_string()
        } else {
            p
        }
    };
    let location = {
        let loc = text_at(dataset.get("location"));
        let raw = if loc.is_empty() {
            text_at(resource.get("location"))
        } else {
            loc
        };
        raw.to_lowercase()
    };
    let access_list = dataset.get("access").and_then(Value::as_array);
    let asset_name = text_at(asset.get("name"));
    let own = policies.and_then(|p| p.of_asset(&asset_name));

    let mut tally = GcpAccessTally::default();
    let mut missing = Vec::new();
    if let Some(list) = access_list {
        for raw in list {
            let Some(entry) = raw.as_object() else {
                continue;
            };
            let role_name = {
                let r = text_at(entry.get("role"));
                if r.is_empty() {
                    "READER".to_string()
                } else {
                    r
                }
            };
            let role = dataset_role(&role_name).or_else(|| dataset_role(&role_name.to_uppercase()));
            let member = dataset_access_member(entry, &dataset_project);
            if let (Some(role), Some(member)) = (role, member) {
                add_grant(
                    &mut tally,
                    member,
                    role,
                    &role_name,
                    format!("Dataset access: {role_name}"),
                    ours,
                    true,
                );
            }
        }
    }
    // Its access list and its IAM policy hold the same: either says who has access to it.
    if let Some(own_bindings) = own {
        add_bindings(&mut tally, own_bindings, dataset_role, "IAM", ours, true);
    } else if access_list.is_none() {
        missing.push(NO_DATASET_ACCESS);
    }
    if let Some(project) = policies.and_then(GcpPolicies::of_project) {
        add_bindings(&mut tally, project, dataset_role, "Project IAM", ours, true);
    } else {
        missing.push(NO_PROJECT_POLICY);
    }

    let known = missing.is_empty();
    let mut posture = Map::new();
    posture.insert("readAt".to_string(), Value::String(read_at.to_string()));
    set_fact(
        &mut posture,
        "publicRead",
        public_fact(&tally.public_reads, known),
    );
    set_fact(
        &mut posture,
        "publicWrite",
        public_fact(&tally.public_writes, known),
    );
    if let Some(reason) = public_reason(&tally) {
        posture.insert("publicReason".to_string(), Value::String(reason));
    }
    set_fact(
        &mut posture,
        "customerManagedKey",
        Some(
            !dataset
                .get("defaultEncryptionConfiguration")
                .and_then(Value::as_object)
                .map(|e| text_at(e.get("kmsKeyName")))
                .unwrap_or_default()
                .is_empty(),
        ),
    );
    let repl = if matches!(location.as_str(), "us" | "eu") {
        vec![location.clone()]
    } else {
        Vec::new()
    };
    set_string_list(&mut posture, "replicationRegions", Some(repl));
    let (access, unread_access) = say_who_has_access(&mut posture, tally, &missing, |entry| {
        format!("{}|{}", entry.principal, entry.access_level)
    });

    let name = {
        let n = text_at(reference.get("datasetId"));
        if n.is_empty() {
            tail(&asset_name)
        } else {
            n
        }
    };
    CloudStoreRead {
        kind: kind::GCP_BIGQUERY_DATASET,
        provider_resource_id: asset_name,
        name,
        account_number: project_id.to_string(),
        region: (!location.is_empty()).then_some(location),
        tags: Some(normalize_cloud_tags(dataset.get("labels"))),
        posture,
        access,
        unread_access,
        size_in_bytes: None,
        object_count: None,
    }
}

fn build_project_stores(
    assets: &[Map<String, Value>],
    project_id: &str,
    read_at: &str,
    policies: Option<&GcpPolicies>,
    ours: &HashSet<String>,
) -> Vec<CloudStoreRead> {
    let mut regions: HashMap<String, String> = HashMap::new();
    for asset in assets {
        if text_at(asset.get("assetType")) == SQL_INSTANCE_TYPE {
            let resource = asset.get("resource").and_then(Value::as_object);
            let instance = resource
                .and_then(|r| r.get("data"))
                .and_then(Value::as_object);
            let name = {
                let n = instance.map(|i| text_at(i.get("name"))).unwrap_or_default();
                if n.is_empty() {
                    tail(&text_at(asset.get("name")))
                } else {
                    n
                }
            };
            let region = {
                let r = instance
                    .map(|i| text_at(i.get("region")))
                    .unwrap_or_default();
                if r.is_empty() {
                    resource
                        .map(|res| text_at(res.get("location")))
                        .unwrap_or_default()
                } else {
                    r
                }
            };
            regions.insert(name.to_lowercase(), region.to_lowercase());
        }
    }

    let mut stores = Vec::new();
    for asset in assets {
        match text_at(asset.get("assetType")).as_str() {
            BUCKET_TYPE => stores.push(bucket_store(asset, project_id, read_at, policies, ours)),
            SQL_INSTANCE_TYPE => stores.push(sql_instance_store(
                asset, project_id, read_at, policies, ours, &regions,
            )),
            DATASET_TYPE => stores.push(dataset_store(asset, project_id, read_at, policies, ours)),
            _ => {}
        }
    }
    stores
}

fn configured_projects(settings: &ConnectionSettings, fallback_project: &str) -> Vec<String> {
    let mut projects = Vec::new();
    match settings.config.get("projectIds") {
        Some(Value::Array(arr)) => {
            for v in arr {
                let s = text_at(Some(v));
                if !s.is_empty() {
                    projects.push(s);
                }
            }
        }
        Some(Value::String(s)) => {
            for part in s.split(|c: char| c == ',' || c.is_whitespace()) {
                let t = part.trim();
                if !t.is_empty() {
                    projects.push(t.to_string());
                }
            }
        }
        _ => {}
    }
    if projects.is_empty() {
        let single = settings.config_text("projectId");
        if !single.is_empty() {
            projects.push(single);
        } else if !fallback_project.is_empty() {
            projects.push(fallback_project.to_string());
        }
    }
    unique_in_order(projects)
}

/// Reads every data store of a Google Cloud connection's projects for Data Security
/// (`readGcpDataSecurity`).
pub async fn read_gcp_data_security(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    options: GcpDataSecurityReadOptions<'_>,
) -> Result<CloudDataSecurityReadResult, CloudError> {
    let key = read_key(settings)?;
    let default_budget = ReadBudget::new(
        DEFAULT_MAX_REQUESTS,
        Duration::from_secs(DEFAULT_MAX_DURATION_SECS),
    );
    let budget = options.budget.unwrap_or(&default_budget);
    let token = sign_in_with_scope(clouds, settings, &key, CLOUD_PLATFORM_READ_SCOPE).await?;

    let read_at = options.now.to_rfc3339_opts(SecondsFormat::Millis, true);
    let mut issues = GcpReadIssues::default();
    let mut warnings = Vec::new();
    let mut complete = true;

    let is_org = settings.config_text("readScope") == "organization";
    let fallback_projects = configured_projects(settings, &key.project_id);
    let mut project_ids = fallback_projects.clone();

    if is_org {
        let searched = attempt(&mut issues, PROJECTS_API, "the organization", || async {
            if !budget.take() {
                return Err(CallErr::BudgetSpent);
            }
            search_gcp_projects(clouds, &token)
                .await
                .map_err(|err| CallErr::Cloud(classify_gcp_error(err, PROJECTS_API.service)))
        })
        .await?;
        match searched {
            Attempted::Ok(found) => {
                if let Some(too_many) = organization_limit_warning(found.len(), "projects") {
                    warnings.push(too_many);
                    complete = false;
                }
                project_ids = found
                    .into_iter()
                    .take(CLOUD_MAX_ORGANIZATION_ACCOUNTS)
                    .map(|(id, _)| id)
                    .collect();
            }
            Attempted::Failed => {
                complete = false;
            }
        }
    }

    let ours: HashSet<String> = options
        .connected_project_ids
        .into_iter()
        .chain(project_ids.iter().cloned())
        .map(|p| p.trim().to_lowercase())
        .collect();

    let mut stores = Vec::new();
    let mut busy = Vec::new();

    for project_id in &project_ids {
        if issues.budget_spent {
            complete = false;
            break;
        }
        let resources = attempt(&mut issues, RESOURCES_API, project_id, || {
            list_assets(
                clouds,
                &token,
                budget,
                project_id,
                "RESOURCE",
                GCP_DATA_STORE_ASSET_TYPES,
            )
        })
        .await?;

        let (assets, assets_complete) = match resources {
            Attempted::Ok(v) => v,
            Attempted::Failed => {
                complete = false;
                continue;
            }
        };
        if !assets_complete {
            complete = false;
            busy.push(project_id.clone());
        }
        if assets.is_empty() {
            continue;
        }

        let policies_res = attempt(&mut issues, POLICIES_API, project_id, || {
            list_assets(
                clouds,
                &token,
                budget,
                project_id,
                "IAM_POLICY",
                GCP_DATA_STORE_POLICY_ASSET_TYPES,
            )
        })
        .await?;

        let policies = match policies_res {
            Attempted::Ok((p_assets, p_complete)) => Some(index_policies(p_assets, p_complete)),
            Attempted::Failed => None,
        };

        stores.extend(build_project_stores(
            &assets,
            project_id,
            &read_at,
            policies.as_ref(),
            &ours,
        ));
    }

    if !busy.is_empty() {
        warnings.push(format!(
            "{} have more data stores than one read lists: the rest are read next time.",
            describe_places(&busy)
        ));
    }
    if issues.budget_spent {
        complete = false;
        warnings.push(
            "This read reached its limit: the projects it did not get to are read next time."
                .to_string(),
        );
    }
    warnings.extend(issues.get_warnings());

    Ok(CloudDataSecurityReadResult {
        stores,
        warnings,
        complete,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use aws_lc_rs::encoding::{AsDer, Pkcs8V1Der};
    use aws_lc_rs::rsa::{KeySize, PrivateDecryptingKey};
    use axum::body::Body;
    use axum::extract::{Path, Query, State};
    use axum::http::StatusCode;
    use axum::response::{IntoResponse, Response};
    use axum::routing::{get, post};
    use axum::Router;
    use base64::Engine as _;
    use ou_domain_core::cloud_savings::aws::AwsKeys;
    use std::sync::{Arc, Mutex};
    use tokio::net::TcpListener;

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

    fn test_aws_keys() -> AwsKeys {
        AwsKeys {
            access_key_id: "K".to_string(),
            secret_access_key: "S".to_string(),
            session_token: None,
        }
    }

    fn conn_settings(config: Value, secrets: Value) -> ConnectionSettings {
        ConnectionSettings {
            project_id: uuid::Uuid::new_v4(),
            connection_id: uuid::Uuid::new_v4(),
            provider: "gcp".to_string(),
            config: config.as_object().cloned().unwrap_or_default(),
            secrets: secrets.as_object().cloned().unwrap_or_default(),
        }
    }

    fn make_sa_json(project_id: &str) -> TestResult<String> {
        let key =
            PrivateDecryptingKey::generate(KeySize::Rsa2048).map_err(|e| format!("rsa: {e:?}"))?;
        let der: Pkcs8V1Der<'static> = key.as_der().map_err(|e| format!("der: {e:?}"))?;
        let body = base64::engine::general_purpose::STANDARD.encode(der.as_ref());
        let pem = format!("-----BEGIN PRIVATE KEY-----\n{body}\n-----END PRIVATE KEY-----\n");
        Ok(json!({
            "type": "service_account",
            "project_id": project_id,
            "private_key_id": "k1",
            "client_email": "reader@my-proj.iam.gserviceaccount.com",
            "private_key": pem,
            "token_uri": "https://oauth2.googleapis.com/token"
        })
        .to_string())
    }

    #[test]
    fn recognizes_google_service_account_emails_without_domain_spoofing() {
        assert!(is_service_account_email(
            "app@my-proj.iam.gserviceaccount.com"
        ));
        assert!(is_service_account_email("app@gserviceaccount.com"));
        assert!(!is_service_account_email("app@evilgserviceaccount.com"));
        assert!(!is_service_account_email("alice@acme-corp.io"));
        assert!(!is_service_account_email("@gserviceaccount.com"));
        assert!(!is_service_account_email("no-at-sign"));
    }

    #[test]
    fn extracts_service_account_project_excluding_google_agents() {
        assert_eq!(
            service_account_project("writer@other-proj.iam.gserviceaccount.com").as_deref(),
            Some("other-proj")
        );
        assert_eq!(
            service_account_project("my-app@appspot.gserviceaccount.com").as_deref(),
            Some("my-app")
        );
        assert_eq!(
            service_account_project("service-123456@gcp-sa-storage.iam.gserviceaccount.com"),
            None
        );
        assert_eq!(
            service_account_project("123456-compute@developer.gserviceaccount.com"),
            None
        );
        assert_eq!(service_account_project("@bad"), None);
        assert_eq!(
            service_account_project("x@gcp-sa-foo.iam.gserviceaccount.com"),
            None
        );
        assert_eq!(service_account_project("x@example.com"), None);
    }

    #[test]
    fn pure_gcp_helpers_cover_roles_members_issues_replication_and_store_builders() {
        // Roles
        assert!(bucket_role("roles/storage.objectViewer").is_some_and(|r| r.reads && !r.writes));
        assert!(bucket_role("roles/storage.objectCreator").is_some_and(|r| !r.reads && r.writes));
        assert!(bucket_role("roles/storage.objectAdmin").is_some_and(|r| r.reads && r.writes));
        assert!(bucket_role("roles/storage.admin").is_some_and(|r| r.level == level::ADMIN));
        assert!(bucket_role("roles/unknown").is_none());

        assert!(sql_role("roles/cloudsql.client").is_some_and(|r| r.reads && !r.writes));
        assert!(sql_role("roles/cloudsql.editor").is_some_and(|r| r.reads && r.writes));
        assert!(sql_role("roles/cloudsql.admin").is_some_and(|r| r.level == level::ADMIN));
        assert!(sql_role("roles/unknown").is_none());

        assert!(dataset_role("READER").is_some_and(|r| r.reads && !r.writes));
        assert!(dataset_role("WRITER").is_some_and(|r| r.reads && r.writes));
        assert!(dataset_role("OWNER").is_some_and(|r| r.level == level::ADMIN));
        assert!(dataset_role("NOPE").is_none());

        // Basic parsers & describe_places
        assert_eq!(flag_at(Some(&json!(true))), Some(true));
        assert_eq!(flag_at(Some(&json!("true"))), Some(true));
        assert_eq!(flag_at(Some(&json!("false"))), Some(false));
        assert_eq!(flag_at(Some(&json!(1))), None);
        assert_eq!(number_or_null(Some(&json!(7))), Some(7.0));
        assert_eq!(number_or_null(Some(&json!("12.5"))), Some(12.5));
        assert_eq!(number_or_null(Some(&json!(""))), None);
        assert!(is_all_addresses_cidr("0.0.0.0/0"));
        assert!(is_all_addresses_cidr("::/0"));
        assert!(!is_all_addresses_cidr("10.0.0.0/8"));

        let many: Vec<String> = (1..=7).map(|i| format!("p{i}")).collect();
        assert_eq!(describe_places(&many), "p1, p2, p3, p4, p5 and 2 more");

        // GcpReadIssues: Refused, Disabled (multi-place), Failed
        let mut issues = GcpReadIssues::default();
        issues.record(
            PROJECTS_API,
            "org-1",
            &CloudError {
                kind: FailureKind::Permission,
                status: Some(403),
                message: "denied".to_string(),
                body: String::new(),
            },
        );
        issues.record(
            RESOURCES_API,
            "proj-a",
            &CloudError {
                kind: FailureKind::Settings,
                status: Some(403),
                message: "disabled".to_string(),
                body: String::new(),
            },
        );
        issues.record(
            RESOURCES_API,
            "proj-b",
            &CloudError {
                kind: FailureKind::Settings,
                status: Some(403),
                message: "disabled".to_string(),
                body: String::new(),
            },
        );
        issues.record(
            POLICIES_API,
            "proj-a",
            &CloudError {
                kind: FailureKind::Unavailable,
                status: Some(500),
                message: "boom".to_string(),
                body: String::new(),
            },
        );
        let warns = issues.get_warnings();
        assert_eq!(warns.len(), 3);
        assert!(warns[0].contains("roles/browser"));
        assert!(warns[1].contains("and the same for each of the others"));
        assert!(warns[2].contains("boom"));

        // read_member variants
        assert!(read_member("").is_none());
        assert!(read_member("deleted:user:a@b.com").is_none());
        assert!(read_member("allUsers").is_some_and(|m| m.is_public));
        assert!(read_member("allAuthenticatedUsers").is_some_and(|m| m.is_public));
        assert_eq!(
            read_member("user:a@b.com").map(|m| m.principal_type),
            Some(principal_type::USER)
        );
        assert_eq!(
            read_member("group:g@b.com").map(|m| m.principal_type),
            Some(principal_type::GROUP)
        );
        assert_eq!(
            read_member("domain:b.com").map(|m| m.principal_type),
            Some(principal_type::GROUP)
        );
        assert_eq!(
            read_member("serviceAccount:s@ext.iam.gserviceaccount.com").and_then(|m| m.project),
            Some("ext".to_string())
        );
        assert_eq!(
            read_member("projectOwner:p1").map(|m| m.principal_type),
            Some(principal_type::ROLE)
        );
        assert_eq!(
            read_member("principal://iam.googleapis.com/x").map(|m| m.principal_type),
            Some(principal_type::USER)
        );
        assert_eq!(
            read_member("principalSet://iam.googleapis.com/x").map(|m| m.principal_type),
            Some(principal_type::GROUP)
        );
        assert_eq!(
            read_member("custom-service").map(|m| m.principal_type),
            Some(principal_type::SERVICE)
        );

        // dataset_access_member variants
        for (entry_val, expected_prefix) in [
            (
                json!({"userByEmail": "sa@ext.iam.gserviceaccount.com"}),
                "serviceAccount:",
            ),
            (json!({"userByEmail": "alice@acme.io"}), "user:"),
            (json!({"groupByEmail": "devs@acme.io"}), "group:"),
            (json!({"domain": "acme.io"}), "domain:"),
            (
                json!({"specialGroup": "allAuthenticatedUsers"}),
                "allAuthenticatedUsers",
            ),
            (json!({"specialGroup": "projectOwners"}), "projectOwner:"),
            (json!({"specialGroup": "projectWriters"}), "projectEditor:"),
            (json!({"specialGroup": "projectReaders"}), "projectViewer:"),
            (json!({"iamMember": "user:bob@acme.io"}), "user:"),
            (
                json!({"view": {"projectId": "ext-p", "datasetId": "ds", "tableId": "t1"}}),
                "view:",
            ),
            (
                json!({"routine": {"projectId": "ext-p", "datasetId": "ds", "routineId": "r1"}}),
                "routine:",
            ),
            (
                json!({"dataset": {"dataset": {"projectId": "ext-p", "datasetId": "ds"}}}),
                "dataset:",
            ),
        ] {
            let obj = entry_val.as_object().cloned().unwrap_or_default();
            let member = dataset_access_member(&obj, "my-proj");
            assert!(
                member
                    .as_ref()
                    .is_some_and(|m| m.principal.starts_with(expected_prefix)),
                "expected {expected_prefix} for {entry_val}"
            );
        }
        assert!(dataset_access_member(&Map::new(), "my-proj").is_none());

        // bucket_replication_regions
        let custom = json!({"customPlacementConfig": {"dataLocations": ["US-EAST1", "US-WEST1"]}})
            .as_object()
            .cloned()
            .unwrap_or_default();
        assert_eq!(
            bucket_replication_regions(&custom),
            vec!["us-east1", "us-west1"]
        );
        for (loc, loc_type, expected) in [
            ("nam4", "dual-region", vec!["us-central1", "us-east1"]),
            ("eur4", "dual-region", vec!["europe-north1", "europe-west4"]),
            (
                "asia1",
                "dual-region",
                vec!["asia-northeast1", "asia-northeast2"],
            ),
            ("US", "multi-region", vec!["us"]),
            ("us-central1", "region", vec![]),
        ] {
            let m = json!({"location": loc, "locationType": loc_type})
                .as_object()
                .cloned()
                .unwrap_or_default();
            assert_eq!(bucket_replication_regions(&m), expected);
        }

        // configured_projects: array, csv string, single projectId, fallback
        assert_eq!(
            configured_projects(
                &conn_settings(json!({"projectIds": ["p1", "p2", "p1"]}), json!({})),
                "fb"
            ),
            vec!["p1", "p2"]
        );
        assert_eq!(
            configured_projects(
                &conn_settings(json!({"projectIds": "p3, p4"}), json!({})),
                "fb"
            ),
            vec!["p3", "p4"]
        );
        assert_eq!(
            configured_projects(&conn_settings(json!({"projectId": "p5"}), json!({})), "fb"),
            vec!["p5"]
        );
        assert_eq!(
            configured_projects(&conn_settings(json!({}), json!({})), "fb"),
            vec!["fb"]
        );

        // Build stores without policies -> readWarnings populated; and with ACLs + replicas + datasets
        let ours: HashSet<String> = ["my-proj".to_string()].into_iter().collect();
        let assets = vec![
            json!({
                "assetType": BUCKET_TYPE,
                "name": "//storage.googleapis.com/bkt-open",
                "resource": {
                    "location": "US",
                    "data": {
                        "locationType": "multi-region",
                        "iamConfiguration": {
                            "publicAccessPrevention": "inherited",
                            "bucketPolicyOnly": {"enabled": false}
                        },
                        "acl": [{"entity": "allUsers", "role": "READER"}],
                        "defaultObjectAcl": [{"entity": "allAuthenticatedUsers", "role": "WRITER"}],
                        "softDeletePolicy": {"retentionDurationSeconds": "604800"},
                        "logging": {"logBucket": "audit-logs"},
                        "versioning": {"enabled": true},
                        "encryption": {"defaultKmsKeyName": "projects/my-proj/locations/us/keyRings/r/cryptoKeys/k"}
                    }
                }
            })
            .as_object()
            .cloned()
            .unwrap_or_default(),
            json!({
                "assetType": SQL_INSTANCE_TYPE,
                "name": "//sqladmin.googleapis.com/projects/my-proj/instances/primary-db",
                "resource": {
                    "location": "us-central1",
                    "data": {
                        "replicaNames": ["my-proj:rep-east", "other-proj:skip", "rep-east"],
                        "settings": {
                            "ipConfiguration": {
                                "ipv4Enabled": true,
                                "authorizedNetworks": [{"value": "0.0.0.0/0"}],
                                "requireSsl": true
                            },
                            "backupConfiguration": {
                                "enabled": true,
                                "binaryLogEnabled": true,
                                "backupRetentionSettings": {"retentionUnit": "COUNT", "retainedBackups": "7.5"}
                            },
                            "deletionProtectionEnabled": true
                        }
                    }
                }
            })
            .as_object()
            .cloned()
            .unwrap_or_default(),
            json!({
                "assetType": SQL_INSTANCE_TYPE,
                "name": "//sqladmin.googleapis.com/projects/my-proj/instances/rep-east",
                "resource": {
                    "location": "us-east1",
                    "data": {
                        "settings": {
                            "ipConfiguration": {"ipv4Enabled": false, "sslMode": "ENCRYPTED_ONLY"},
                            "backupConfiguration": {
                                "enabled": true,
                                "backupRetentionSettings": {"retentionUnit": "DAYS", "retainedBackups": 7}
                            }
                        }
                    }
                }
            })
            .as_object()
            .cloned()
            .unwrap_or_default(),
            json!({
                "assetType": DATASET_TYPE,
                "name": "//bigquery.googleapis.com/projects/my-proj/datasets/analytics",
                "resource": {
                    "location": "EU",
                    "data": {}
                }
            })
            .as_object()
            .cloned()
            .unwrap_or_default(),
        ];

        let no_pol =
            build_project_stores(&assets, "my-proj", "2026-12-20T00:00:00.000Z", None, &ours);
        assert_eq!(no_pol.len(), 4);
        assert_eq!(no_pol[0].posture.get("publicRead"), Some(&json!(true)));
        assert_eq!(no_pol[0].posture.get("publicWrite"), Some(&json!(true)));
        assert!(no_pol[0].posture.get("readWarnings").is_some());
        assert_eq!(
            no_pol[1].posture.get("openToAllAddresses"),
            Some(&json!(true))
        );
        assert_eq!(
            no_pol[1].posture.get("backupRetentionDays"),
            Some(&json!(7.5))
        );
        assert_eq!(
            no_pol[1].posture.get("replicationRegions"),
            Some(&json!(["us-east1"]))
        );
        assert!(no_pol[1].posture.get("readWarnings").is_some());
        // Nobody could say whom its policies let in, nor where its copy in another project is.
        assert_eq!(
            no_pol[1].posture.get("sharedWithExternal"),
            Some(&Value::Null)
        );
        assert!(!no_pol[1].unread_access.granted_via.is_empty());
        assert_eq!(
            no_pol[1].posture.get("factsReadInPart"),
            Some(&json!(["replicationRegions"]))
        );
        assert_eq!(
            no_pol[2].posture.get("encryptionInTransitEnforced"),
            Some(&json!(true))
        );
        assert!(no_pol[3].posture.get("readWarnings").is_some());
        assert_eq!(
            no_pol[3].posture.get("replicationRegions"),
            Some(&json!(["eu"]))
        );
    }

    /// An answer whose connection ends after its first words.
    fn half_an_answer() -> Response {
        let words = futures::stream::unfold(0, |said| async move {
            if said == 0 {
                return Some((Ok(r#"{"assets": ["#), 1));
            }
            // What was said is on its way by then.
            tokio::time::sleep(Duration::from_millis(50)).await;
            (said == 1).then(|| (Err(std::io::Error::other("the connection ends")), 2))
        });
        Body::from_stream(words).into_response()
    }

    #[tokio::test]
    async fn read_gcp_data_security_covers_org_search_pagination_policies_warnings_and_budget(
    ) -> TestResult {
        #[derive(Default)]
        struct GcpMock {
            org_status: u16,
            policy_status: u16,
            assets_status: u16,
        }
        let st = Arc::new(Mutex::new(GcpMock {
            org_status: 200,
            policy_status: 200,
            assets_status: 200,
        }));
        let app = Router::new()
            .route(
                "/gcp-token",
                post(|| async { (StatusCode::OK, r#"{"access_token":"tok","expires_in":3600}"#) }),
            )
            .route(
                "/gcp-resource-manager/projects:search",
                get(|State(st): State<Arc<Mutex<GcpMock>>>| async move {
                    let code = st.lock().map(|g| g.org_status).unwrap_or(500);
                    if code != 200 {
                        return (
                            StatusCode::from_u16(code).unwrap_or(StatusCode::FORBIDDEN),
                            r#"{"error":{"code":403,"message":"denied","status":"PERMISSION_DENIED"}}"#,
                        )
                            .into_response();
                    }
                    (
                        StatusCode::OK,
                        json!({"projects": [
                            {"projectId": "proj-one", "displayName": "One", "state": "ACTIVE"},
                            {"projectId": "proj-empty", "displayName": "Empty", "state": "ACTIVE"}
                        ]})
                        .to_string(),
                    )
                        .into_response()
                }),
            )
            .route(
                "/gcp-asset/projects/{project}/assets",
                get(
                    |Path(project): Path<String>,
                     Query(q): Query<HashMap<String, String>>,
                     State(st): State<Arc<Mutex<GcpMock>>>| async move {
                        let ctype = q.get("contentType").map(String::as_str).unwrap_or("");
                        let (a_code, p_code) = st
                            .lock()
                            .map(|g| (g.assets_status, g.policy_status))
                            .unwrap_or((500, 500));
                        let status = if ctype == "RESOURCE" { a_code } else { p_code };
                        if status == 0 {
                            return half_an_answer();
                        }
                        if ctype == "RESOURCE" {
                            if a_code != 200 {
                                return (
                                    StatusCode::from_u16(a_code).unwrap_or(StatusCode::FORBIDDEN),
                                    r#"{"error":{"code":403,"message":"Cloud Asset API has not been used","status":"PERMISSION_DENIED","details":[{"@type":"type.googleapis.com/google.rpc.ErrorInfo","reason":"SERVICE_DISABLED"}]}}"#,
                                )
                                    .into_response();
                            }
                            if project == "proj-empty" {
                                return (StatusCode::OK, json!({"assets": []}).to_string()).into_response();
                            }
                            if q.get("pageToken").map(String::as_str) == Some("p2") {
                                return (
                                    StatusCode::OK,
                                    json!({
                                        "assets": [{
                                            "assetType": DATASET_TYPE,
                                            "name": "//bigquery.googleapis.com/projects/proj-one/datasets/sales",
                                            "resource": {
                                                "location": "US",
                                                "data": {
                                                    "datasetReference": {"projectId": "proj-one", "datasetId": "sales"},
                                                    "access": [
                                                        {"role": "READER", "specialGroup": "allAuthenticatedUsers"},
                                                        {"userByEmail": "sa@ext-proj.iam.gserviceaccount.com"}
                                                    ]
                                                }
                                            }
                                        }]
                                    })
                                    .to_string(),
                                )
                                    .into_response();
                            }
                            return (
                                StatusCode::OK,
                                json!({
                                    "assets": [
                                        {
                                            "assetType": BUCKET_TYPE,
                                            "name": "//storage.googleapis.com/bkt-one",
                                            "resource": {
                                                "location": "us-central1",
                                                "data": {
                                                    "name": "bkt-one",
                                                    "location": "us-central1",
                                                    "iamConfiguration": {"publicAccessPrevention": "enforced", "uniformBucketLevelAccess": {"enabled": true}}
                                                }
                                            }
                                        },
                                        {
                                            "assetType": SQL_INSTANCE_TYPE,
                                            "name": "//sqladmin.googleapis.com/projects/proj-one/instances/db1",
                                            "resource": {"location": "us-central1", "data": {"name": "db1", "region": "us-central1", "settings": {"backupConfiguration": {"enabled": true, "pointInTimeRecoveryEnabled": true, "backupRetentionSettings": {"retainedBackups": 14}}}}}
                                        }
                                    ],
                                    "nextPageToken": "p2"
                                })
                                .to_string(),
                            )
                                .into_response();
                        }
                        if p_code != 200 {
                            return (
                                StatusCode::from_u16(p_code).unwrap_or(StatusCode::FORBIDDEN),
                                r#"{"error":{"code":403,"message":"denied","status":"PERMISSION_DENIED"}}"#,
                            )
                                .into_response();
                        }
                        (
                            StatusCode::OK,
                            json!({
                                "assets": [
                                    {
                                        "assetType": PROJECT_TYPE,
                                        "name": "//cloudresourcemanager.googleapis.com/projects/proj-one",
                                        "iamPolicy": {
                                            "bindings": [{
                                                "role": "roles/storage.objectViewer",
                                                "members": ["allUsers", "serviceAccount:ext@external-p.iam.gserviceaccount.com"],
                                                "condition": {"expression": "true"}
                                            }]
                                        }
                                    },
                                    {
                                        "assetType": BUCKET_TYPE,
                                        "name": "//storage.googleapis.com/bkt-one",
                                        "iamPolicy": {
                                            "bindings": [{"role": "roles/storage.objectAdmin", "members": ["user:alice@acme.io"]}]
                                        }
                                    }
                                ]
                            })
                            .to_string(),
                        )
                            .into_response()
                    },
                ),
            )
            .with_state(Arc::clone(&st));

        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let clouds = Clouds::local(&format!("http://{addr}"), test_aws_keys())?;
        let sa = make_sa_json("proj-one")?;

        // 1. Organization scope full read with pagination + policies + empty project
        let org_settings = conn_settings(
            json!({"readScope": "organization"}),
            json!({"serviceAccountKey": sa}),
        );
        let res = read_gcp_data_security(
            &clouds,
            &org_settings,
            GcpDataSecurityReadOptions {
                connected_project_ids: vec!["proj-one".to_string()],
                now: Utc::now(),
                budget: None,
            },
        )
        .await
        .map_err(|e| format!("{e:?}"))?;
        assert!(res.complete);
        assert_eq!(res.stores.len(), 3);
        assert_eq!(res.stores[0].posture.get("publicRead"), Some(&json!(false)));
        assert_eq!(res.stores[2].posture.get("publicRead"), Some(&json!(true)));

        // 2. Policy failure & invalid project ID & org failure
        {
            let mut g = st.lock().map_err(|_| "lock")?;
            g.policy_status = 403;
            g.org_status = 403;
        }
        let res_fail_org = read_gcp_data_security(
            &clouds,
            &org_settings,
            GcpDataSecurityReadOptions {
                connected_project_ids: vec![],
                now: Utc::now(),
                budget: None,
            },
        )
        .await
        .map_err(|e| format!("{e:?}"))?;
        assert!(!res_fail_org.complete);
        assert!(!res_fail_org.warnings.is_empty());

        let bad_proj_settings = conn_settings(
            json!({"projectIds": ["INVALID_PROJ!", "proj-one"]}),
            json!({"serviceAccountKey": make_sa_json("proj-one")?}),
        );
        let res_bad = read_gcp_data_security(
            &clouds,
            &bad_proj_settings,
            GcpDataSecurityReadOptions {
                connected_project_ids: vec![],
                now: Utc::now(),
                budget: None,
            },
        )
        .await
        .map_err(|e| format!("{e:?}"))?;
        assert!(!res_bad.complete);
        assert!(!res_bad.warnings.is_empty());

        // 3. An answer that breaks off is not an empty one: no store is gone, and nobody is known
        // to be let in by nothing.
        let named = conn_settings(
            json!({"projectIds": ["proj-one"]}),
            json!({"serviceAccountKey": make_sa_json("proj-one")?}),
        );
        for (assets_status, policy_status, stores) in [(0, 200, 0), (200, 0, 3)] {
            {
                let mut g = st.lock().map_err(|_| "lock")?;
                g.assets_status = assets_status;
                g.policy_status = policy_status;
            }
            let options = GcpDataSecurityReadOptions {
                connected_project_ids: vec![],
                now: Utc::now(),
                budget: None,
            };
            let read = read_gcp_data_security(&clouds, &named, options)
                .await
                .map_err(|e| format!("{e:?}"))?;
            assert_eq!(read.stores.len(), stores);
            assert_eq!(read.complete, assets_status != 0);
            let told = read.warnings.join(" ");
            assert!(told.contains("the connection broke off"), "{told}");
            let bucket = read.stores.first();
            assert!(bucket.is_none_or(|bucket| !bucket.unread_access.granted_via.is_empty()));
        }

        // 4. Exhausted budget
        let tiny_budget = ReadBudget::new(0, Duration::from_secs(60));
        let res_budget = read_gcp_data_security(
            &clouds,
            &org_settings,
            GcpDataSecurityReadOptions {
                connected_project_ids: vec![],
                now: Utc::now(),
                budget: Some(&tiny_budget),
            },
        )
        .await
        .map_err(|e| format!("{e:?}"))?;
        assert!(!res_budget.complete);
        assert!(res_budget
            .warnings
            .iter()
            .any(|w| w.contains("reached its limit")));

        server.abort();
        Ok(())
    }
}
