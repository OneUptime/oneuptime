//! How an OpenStack cloud's data is collected (`OpenStackCloud`'s collection settings), as Node's
//! `OpenStackCloudConnection` holds a write of them, from `OpenStackCloudService`'s create and
//! update - a vCenter's rules (`super::vcenter_connections`), for what a cloud is:
//!
//! - Keystone's address is normalized, and a cloud nobody named is named after it;
//! - a cloud a probe collects has an address, a credential, regions and a probe;
//! - the secret is write-only and bound to where it was entered for, and to the credential it was
//!   entered for: an update that keeps it may not change the address, the probe or the
//!   credential's name, or trust a new certificate, except the very one the probe found at the
//!   saved address ("Trust this certificate" on a failed collection);
//! - switching to the OpenStack agent forgets the secret.
//!
//! What only the server writes - whether a secret is saved, when the credential changed, that the
//! probe should collect with the new settings now - is written once the write is saved, with a
//! line in the cloud's feed saying what changed and who changed it, and the probe is told.
//!
//! That the probe may collect for the project is the check every write of the table gets
//! (`ou_model_hooks::service_references`).

use super::connection_rules::{
    as_text, collect_again, collect_no_more, id_in, is_given, is_true,
    normalize_trimmed_text_field, plan_collection_anew, presented_fingerprint, project_of,
    record_in_feed, refuse, select_of, text, uuid_in, wake, wake_probe_of, words_in,
    write_server_columns, ServerValue, COLLECTION_PROBE_KEYS, NEXT_COLLECTION,
};
use super::openstack_settings::{
    collection_interval, is_endpoint_interface, normalize_auth_url, normalize_fingerprints,
    normalize_options, normalize_regions, read_credential, rebind_refusal, Credential,
    CredentialBinding, CredentialNames, AGENT, CREDENTIAL_REQUIRED_MESSAGE,
    ENDPOINT_INTERFACE_MESSAGE, METHODS, PROBE, SECRET_AGAIN_MESSAGE,
};
use crate::probe_pending_work::feature;
use async_trait::async_trait;
use chrono::Utc;
use ou_cache::CacheBackend;
use ou_db_pg::relation_id;
use ou_db_pg::{
    CarryForward, CreateBy, DbError, HookContext, ModelHooks, OnCreate, OnUpdate, PgRow, UpdateBy,
};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::feed::{FeedTable, BLUE_500, GRAY_500, YELLOW_500};
use ou_model_hooks::js;
use ou_openstack::instance_metrics::InstanceMetricsMode;
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

/// `MAX_OPENSTACK_INSTANCE_METRICS_SELECTIONS`.
const MAX_INSTANCE_METRICS_SELECTIONS: usize = 200;

const SECRET_ONLY_FOR_A_PROBE_MESSAGE: &str = "A credential is only saved for a cloud a probe collects. Set the collection method to Probe, or leave the credential out.";
const PROJECT_MISSING_MESSAGE: &str = "The cloud's project is missing.";

/// `OPENSTACK_CONNECTION_SETTING_COLUMNS`: what a person sets to set up probe collection.
const SETTING_COLUMNS: &[&str] = &[
    "collectionMethod",
    "authUrl",
    "endpointInterface",
    "collectionRegions",
    "credentialKind",
    "applicationCredentialId",
    "keystoneUsername",
    "userDomainName",
    "projectName",
    "projectDomainName",
    "credentialSecret",
    "collectionProbeId",
    "collectionProbe",
    "trustedCertificateFingerprints",
    "collectionIntervalInMinutes",
    "collectionOptions",
];

/// `CREDENTIAL_IDENTITY_COLUMNS`: what names a credential, without its secret. Changing any is
/// another credential.
const IDENTITY_COLUMNS: &[&str] = &[
    "applicationCredentialId",
    "keystoneUsername",
    "userDomainName",
    "projectName",
    "projectDomainName",
];

/// `OPENSTACK_CONNECTION_SAVED_SELECT`: what an update is checked against.
const SAVED_COLUMNS: &[&str] = &[
    "_id",
    "projectId",
    "collectionMethod",
    "authUrl",
    "endpointInterface",
    "credentialKind",
    "applicationCredentialId",
    "keystoneUsername",
    "userDomainName",
    "projectName",
    "projectDomainName",
    "isCredentialSet",
    "collectionProbeId",
    "collectionRegions",
    "collectionOptions",
    "collectionIntervalInMinutes",
    "trustedCertificateFingerprints",
    "presentedCertificate",
];

/// A cloud's feed (`OpenStackCloudFeed`).
pub(super) const CLOUD_FEED: FeedTable = FeedTable {
    table: "OpenStackCloudFeed",
    record_column: "openStackCloudId",
    event_type_column: "openStackCloudFeedEventType",
};
/// `OpenStackCloudFeedEventType.OpenStackCloudUpdated`.
pub(super) const UPDATED_EVENT: &str = "OpenStackCloudUpdated";

/// `OpenStackConnectionChange`: what a write decided for one cloud, to do once it is saved.
#[derive(Debug, Clone, Default)]
struct Change {
    cloud: Option<Uuid>,
    project: Option<String>,
    /// The settings changed in a way the probe must try again.
    is_connection_changed: bool,
    is_credential_changed: bool,
    /// Whether a secret is saved now; `None` when the write left it alone.
    is_credential_set: Option<bool>,
    /// The cloud uses the OpenStack agent now: forget the probe's status.
    is_switched_to_agent: bool,
    feed_lines: Vec<MarkdownText>,
    feed_color: Option<&'static str>,
}

fn is_connection_write(data: &PgRow) -> bool {
    SETTING_COLUMNS
        .iter()
        .any(|column| data.contains_key(*column))
}

/// `readMethod`: the method a write or a saved row names, none for anything else.
fn method_in(row: &PgRow) -> Option<&'static str> {
    let named = text(row, "collectionMethod");
    METHODS
        .iter()
        .find(|method| Some(**method) == named)
        .copied()
}

/// `normalizeOptionalSettings`: what the write sets of the address, the interface, the regions,
/// the fingerprints, the interval, the options and the credential's names, normalized; settings
/// it leaves out are left alone.
fn normalize_settings(data: &mut PgRow) -> Result<(), DbError> {
    if let Some(url) = data.get("authUrl").filter(|value| !value.is_null()) {
        let address = normalize_auth_url(&as_text(url)).map_err(refuse)?;
        data.insert("authUrl".to_string(), Value::String(address.url));
    }
    if data
        .get("endpointInterface")
        .is_some_and(|interface| !is_endpoint_interface(interface))
    {
        return Err(refuse(ENDPOINT_INTERFACE_MESSAGE));
    }
    if let Some(regions) = data.get("collectionRegions") {
        let regions = normalize_regions(Some(regions))?;
        data.insert("collectionRegions".to_string(), json!(regions));
    }
    if let Some(fingerprints) = data.get("trustedCertificateFingerprints") {
        let fingerprints = normalize_fingerprints(Some(fingerprints))?;
        data.insert(
            "trustedCertificateFingerprints".to_string(),
            json!(fingerprints),
        );
    }
    if let Some(interval) = data.get("collectionIntervalInMinutes") {
        let minutes = collection_interval(interval)?;
        data.insert("collectionIntervalInMinutes".to_string(), minutes);
    }
    if let Some(options) = data.get("collectionOptions") {
        let options = normalize_options(options)?;
        data.insert("collectionOptions".to_string(), options);
    }
    // An empty box holds nothing: it is not a name of no characters.
    for column in IDENTITY_COLUMNS {
        normalize_trimmed_text_field(data, column, None)?;
    }
    Ok(())
}

/// `normalizeCredential`: which of the two kinds a write with a secret gives, and every column
/// that names it. Only one kind is ever saved, so moving from one to the other clears what named
/// the old one. A write with no secret keeps what is saved, and the credential rules see to it.
fn normalize_credential(data: &mut PgRow, saved: &PgRow) -> Result<(), DbError> {
    let Some(secret) = text(data, "credentialSecret")
        .filter(|secret| !secret.is_empty())
        .map(str::to_string)
    else {
        return Ok(());
    };
    let credential = read_credential(
        CredentialNames::of_cloud(data),
        CredentialNames::of_cloud(saved),
        &secret,
    )?;
    let mut write = |column: &str, value: Option<String>| {
        data.insert(column.to_string(), value.map_or(Value::Null, Value::String));
    };
    write("credentialKind", Some(credential.kind().to_string()));
    let is_held = |column: &str| !js::is_falsy(saved.get(column));
    match credential {
        Credential::Application { id, .. } => {
            write("applicationCredentialId", Some(id));
            if is_held("keystoneUsername") || is_held("projectName") {
                for column in [
                    "keystoneUsername",
                    "userDomainName",
                    "projectName",
                    "projectDomainName",
                ] {
                    write(column, None);
                }
            }
        }
        Credential::Password {
            username,
            user_domain_name,
            project_name,
            project_domain_name,
            ..
        } => {
            write("keystoneUsername", Some(username));
            write("userDomainName", Some(user_domain_name));
            write("projectName", Some(project_name));
            write("projectDomainName", Some(project_domain_name));
            if is_held("applicationCredentialId") {
                write("applicationCredentialId", None);
            }
        }
    }
    Ok(())
}

/// `requireProbeSettings`: a cloud a probe collects needs an address, a credential - a new
/// secret, or the one saved - at least one region and a probe.
fn require_probe_settings(data: &PgRow, has_saved_secret: bool) -> Result<(), DbError> {
    if js::is_falsy(data.get("authUrl")) {
        return Err(refuse(
            "Enter Keystone's address, such as https://keystone.example.com:5000/v3.",
        ));
    }
    if !is_given(data.get("credentialSecret")) && !has_saved_secret {
        return Err(refuse(CREDENTIAL_REQUIRED_MESSAGE));
    }
    if data
        .get("collectionRegions")
        .and_then(Value::as_array)
        .is_none_or(Vec::is_empty)
    {
        return Err(refuse(
            "Pick the regions to read. The connection test lists the ones the catalog names.",
        ));
    }
    if relation_id::read_consistent(data, COLLECTION_PROBE_KEYS, "Collection Probe")?.is_none() {
        return Err(refuse(
            "Pick the probe that collects this cloud: one in a network that can reach its APIs.",
        ));
    }
    Ok(())
}

fn line(words: &str) -> MarkdownText {
    FeedMarkdown::template(&[words], &[])
}

/// A feed line with one value in it, written as code.
fn line_about(before: &str, value: &str, after: &str) -> MarkdownText {
    let code = FeedMarkdown::code(value);
    FeedMarkdown::template(&[before, after], &[MarkdownArg::Markdown(&code)])
}

/// `prepareCreate`: a new cloud's settings checked and normalized in place, and what to do once
/// it is saved; `None` for one that names no setting at all - one registered by the agent, or by
/// ingest.
fn prepare_create(create_by: &mut CreateBy) -> Result<Option<Change>, DbError> {
    if !is_connection_write(&create_by.data) {
        return Ok(None);
    }
    let project = project_of(&create_by.data, &create_by.props);
    let data = &mut create_by.data;
    let method = method_in(data).unwrap_or(AGENT);
    data.insert(
        "collectionMethod".to_string(),
        Value::String(method.to_string()),
    );
    normalize_settings(data)?;
    if method == AGENT {
        if is_given(data.get("credentialSecret")) {
            return Err(refuse(SECRET_ONLY_FOR_A_PROBE_MESSAGE));
        }
        data.remove("credentialSecret");
        return Ok(Some(Change {
            project,
            is_credential_set: Some(false),
            ..Change::default()
        }));
    }
    normalize_credential(data, &PgRow::new())?;
    require_probe_settings(data, false)?;
    if project.is_none() {
        return Err(refuse(PROJECT_MISSING_MESSAGE));
    }
    relation_id::read_into_id_column(data, COLLECTION_PROBE_KEYS, "Collection Probe")?;
    // A cloud nobody named is named after its address.
    if text(data, "name").is_none_or(|name| js::trim(name).is_empty()) {
        let host = text(data, "authUrl")
            .and_then(|url| normalize_auth_url(url).ok())
            .map(|address| address.host);
        data.insert("name".to_string(), host.map_or(Value::Null, Value::String));
    }
    Ok(Some(Change {
        project,
        is_connection_changed: true,
        is_credential_changed: true,
        is_credential_set: Some(true),
        ..Change::default()
    }))
}

/// `prepareUpdate`, against the saved row the update writes: its settings checked and normalized
/// in place, and what to do once it is saved.
fn prepare_update(update_by: &mut UpdateBy, saved: &PgRow) -> Result<Change, DbError> {
    let project = id_in(saved, "projectId").or_else(|| update_by.props.normalized_tenant_id());
    let update = &mut update_by.data;
    let saved_method = method_in(saved).unwrap_or(AGENT);
    let requested_method = method_in(update);
    if update.contains_key("collectionMethod") && requested_method.is_none() {
        return Err(refuse(format!(
            "Collection method must be one of {}.",
            METHODS.join(", ")
        )));
    }
    let method = requested_method.unwrap_or(saved_method);
    normalize_settings(update)?;
    // An empty secret in an update is "keep the saved one" - the dashboard's edit form sends its
    // empty field - never "clear it".
    let is_secret_given = is_given(update.get("credentialSecret"));
    if !is_secret_given {
        update.remove("credentialSecret");
    }
    let mut change = Change {
        cloud: uuid_in(saved, "_id"),
        project,
        ..Change::default()
    };
    if method == AGENT {
        if is_secret_given {
            return Err(refuse(SECRET_ONLY_FOR_A_PROBE_MESSAGE));
        }
        if saved_method == PROBE {
            // The agent has its own credential, so OneUptime forgets this one.
            update.insert("credentialSecret".to_string(), Value::Null);
            change.is_switched_to_agent = true;
            change.is_credential_set = Some(false);
            change.is_credential_changed = true;
            change.feed_lines.push(line("Its data now comes from the OpenStack agent. The saved credential was deleted, and its probe stopped collecting."));
            change.feed_color = Some(YELLOW_500);
        }
        return Ok(change);
    }
    normalize_credential(update, saved)?;

    // Probe collection, as it will be once the update is saved.
    let mut next = PgRow::new();
    for column in [
        "authUrl",
        "collectionRegions",
        "trustedCertificateFingerprints",
    ] {
        if let Some(value) = update.get(column).or_else(|| saved.get(column)) {
            next.insert(column.to_string(), value.clone());
        }
    }
    if let Some(secret) = update.get("credentialSecret") {
        next.insert("credentialSecret".to_string(), secret.clone());
    }
    let saved_probe = id_in(saved, "collectionProbeId");
    let next_probe = if relation_id::is_present(update, COLLECTION_PROBE_KEYS) {
        relation_id::read_into_id_column(update, COLLECTION_PROBE_KEYS, "Collection Probe")?
    } else {
        saved_probe.clone()
    };
    if let Some(probe) = &next_probe {
        next.insert(
            "collectionProbeId".to_string(),
            Value::String(probe.clone()),
        );
    }
    require_probe_settings(
        &next,
        saved_method == PROBE && is_true(saved, "isCredentialSet"),
    )?;
    if change.project.is_none() {
        return Err(refuse(PROJECT_MISSING_MESSAGE));
    }

    let saved_binding = CredentialBinding::new(
        text(saved, "authUrl"),
        saved_probe.as_deref(),
        saved.get("trustedCertificateFingerprints"),
    );
    let next_binding = CredentialBinding::new(
        text(&next, "authUrl"),
        next_probe.as_deref(),
        next.get("trustedCertificateFingerprints"),
    );
    // An edit form sends every column it shows or hides, and a box nobody typed in, or one
    // emptied again, says the same as the column holding nothing.
    let is_identity_changed = IDENTITY_COLUMNS
        .iter()
        .chain(&["credentialKind"])
        .any(|column| {
            update
                .get(*column)
                .is_some_and(|value| words_in(Some(value)) != words_in(saved.get(*column)))
        });
    if !is_secret_given {
        // A secret belongs to the credential it was entered for: a new name beside the old
        // secret would send that secret somewhere it was never meant for.
        if is_identity_changed {
            return Err(refuse(SECRET_AGAIN_MESSAGE));
        }
        if let Some(refusal) =
            rebind_refusal(&saved_binding, &next_binding, presented_fingerprint(saved))
        {
            return Err(refuse(refusal));
        }
    }

    let is_method_switched = saved_method != PROBE;
    let is_endpoint_changed = saved_binding.endpoint_key != next_binding.endpoint_key;
    let is_probe_changed = saved_binding.probe != next_binding.probe;
    let is_fingerprint_changed = saved_binding.fingerprints != next_binding.fingerprints;
    let differs = |column: &str, when_unset: Value| {
        update.get(column).is_some_and(|value| {
            value
                != saved
                    .get(column)
                    .filter(|saved| !js::is_falsy(Some(saved)))
                    .unwrap_or(&when_unset)
        })
    };
    let is_regions_changed = differs("collectionRegions", json!([]));
    let is_interface_changed = differs("endpointInterface", Value::Null);
    change.is_credential_changed = is_secret_given || is_identity_changed;
    change.is_credential_set = is_secret_given.then_some(true);
    change.is_connection_changed = is_method_switched
        || is_endpoint_changed
        || is_probe_changed
        || is_fingerprint_changed
        || is_regions_changed
        || is_interface_changed
        || change.is_credential_changed;

    let next_url = text(&next, "authUrl").unwrap_or_default();
    let lines = &mut change.feed_lines;
    if is_method_switched {
        lines.push(line_about(
            "A probe now collects it from ",
            next_url,
            ", instead of the OpenStack agent. Stop the agent once the first collection succeeds, or every metric arrives twice.",
        ));
        change.feed_color = Some(BLUE_500);
        return Ok(change);
    }
    if is_endpoint_changed {
        lines.push(line_about("Its address changed to ", next_url, "."));
    }
    if is_probe_changed {
        lines.push(line("Another probe collects it now."));
    }
    if change.is_credential_changed {
        lines.push(line("Its OpenStack credential changed."));
    }
    if is_regions_changed {
        lines.push(line("The regions it reads changed."));
    }
    if is_fingerprint_changed {
        lines.push(match next_binding.fingerprints.len() {
            0 => line("It no longer trusts a certificate of its own: each API's certificate must come from an authority the probe trusts."),
            trusted => FeedMarkdown::template(
                &["The certificates trusted for it changed. It trusts ", " now."],
                &[MarkdownArg::Text(&trusted.to_string())],
            ),
        });
    }
    if differs("collectionOptions", json!({})) {
        lines.push(line("What it collects beyond the defaults changed."));
    }
    if differs("collectionIntervalInMinutes", Value::Null) {
        let minutes = update
            .get("collectionIntervalInMinutes")
            .map(as_text)
            .unwrap_or_default();
        lines.push(FeedMarkdown::template(
            &["It is collected every ", " minutes now."],
            &[MarkdownArg::Text(&minutes)],
        ));
    }
    Ok(change)
}

/// `afterWrite`: once the write is saved, the columns only the server writes and the feed line,
/// as OneUptime - the person's own write already went through their permission checks.
async fn after_write(
    ctx: HookContext<'_>,
    change: Change,
    user: Option<String>,
) -> Result<(), DbError> {
    let Some(cloud) = change.cloud else {
        return Ok(());
    };
    let now = Utc::now();
    let mut values = Vec::new();
    if let Some(is_set) = change.is_credential_set {
        values.push(("isCredentialSet", ServerValue::Bool(is_set)));
    }
    if change.is_credential_changed {
        values.push(("credentialsUpdatedAt", ServerValue::At(now)));
    }
    if change.is_switched_to_agent {
        values.extend(collect_no_more());
    } else if change.is_connection_changed {
        values.extend(collect_again(now));
    }
    let bumps = change.is_connection_changed || change.is_switched_to_agent;
    write_server_columns(
        ctx,
        "OpenStackCloud",
        cloud,
        values,
        bumps.then_some("collectionSettingsVersion"),
    )
    .await?;
    if change.feed_lines.is_empty() {
        return Ok(());
    }
    let opening = line("🔌 Data collection changed.");
    let lines: Vec<MarkdownArg<'_>> = std::iter::once(&opening)
        .chain(&change.feed_lines)
        .map(MarkdownArg::Markdown)
        .collect();
    record_in_feed(
        ctx,
        CLOUD_FEED,
        UPDATED_EVENT,
        cloud,
        change.project,
        (
            change.feed_color.unwrap_or(GRAY_500),
            FeedMarkdown::join(&lines, " ").into_string(),
        ),
        user,
    )
    .await;
    Ok(())
}

/// `cleanNames`: the names chosen, trimmed and each once; none when they are no list of text.
fn clean_names(value: Option<&Value>) -> Option<Vec<String>> {
    let items = match value {
        None | Some(Value::Null) => return Some(Vec::new()),
        Some(Value::Array(items)) => items,
        Some(_) => return None,
    };
    let mut names: Vec<String> = Vec::new();
    for item in items {
        let name = js::trim(item.as_str()?);
        if !name.is_empty() && !names.iter().any(|kept| kept == name) {
            names.push(name.to_string());
        }
    }
    Some(names)
}

/// `normalizeOpenStackInstanceMetricsOptions`: what a cloud chose to keep, in the form ingest
/// reads, or refused: a typo here would otherwise keep every instance's series on a cloud that
/// chose to pay for a few.
fn normalize_instance_metrics_options(value: &Value) -> Result<Value, DbError> {
    let raw = match value {
        Value::Null => {
            let mode = InstanceMetricsMode::default();
            return Ok(json!({ "mode": mode, "projectIds": [], "aggregates": [] }));
        }
        Value::Object(raw) => raw,
        _ => {
            return Err(refuse(
                "The instance metrics options are not in the right form.",
            ))
        }
    };
    let mode = match raw.get("mode") {
        mode if js::is_falsy(mode) => InstanceMetricsMode::default(),
        mode => mode
            .and_then(Value::as_str)
            .and_then(InstanceMetricsMode::of)
            .ok_or_else(|| refuse("Choose automatic, all, selected or off."))?,
    };
    let (Some(projects), Some(aggregates)) = (
        clean_names(raw.get("projectIds")),
        clean_names(raw.get("aggregates")),
    ) else {
        return Err(refuse(
            "Name projects by their IDs and aggregates by their names.",
        ));
    };
    if projects.len() + aggregates.len() > MAX_INSTANCE_METRICS_SELECTIONS {
        return Err(refuse(format!(
            "Choose at most {MAX_INSTANCE_METRICS_SELECTIONS} projects and aggregates. Past that, keep every instance's series or none."
        )));
    }
    Ok(json!({ "mode": mode, "projectIds": projects, "aggregates": aggregates }))
}

/// The hooks of `OpenStackCloud`'s collection settings.
#[derive(Clone, Default)]
pub struct OpenStackCloudHooks {
    cache: Option<Arc<dyn CacheBackend>>,
}

impl std::fmt::Debug for OpenStackCloudHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenStackCloudHooks")
            .field("cache", &self.cache.is_some())
            .finish()
    }
}

impl OpenStackCloudHooks {
    /// The hooks, waking probes through `cache` (the server's Valkey) when there is one.
    pub fn new(cache: Option<Arc<dyn CacheBackend>>) -> Self {
        Self { cache }
    }
}

#[async_trait]
impl ModelHooks for OpenStackCloudHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let carry = match prepare_create(&mut create_by)? {
            Some(change) => CarryForward::new(change),
            None => CarryForward::default(),
        };
        Ok(OnCreate::with_carry_forward(create_by, carry))
    }

    /// The new cloud's own columns, then its probe polls for it within seconds (#12300). The
    /// answer never holds the secret: nothing needs it back.
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        mut created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let Some(mut change) = on_create.carry_forward.take::<Change>() {
            change.cloud = uuid_in(&created, "_id");
            after_write(ctx, change, on_create.create_by.props.user_id.clone()).await?;
        }
        wake(
            self.cache.as_ref(),
            id_in(&created, "collectionProbeId"),
            feature::OPENSTACK_WORK,
        )
        .await;
        created.remove("credentialSecret");
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if let Some(options) = update_by.data.get("instanceMetricsOptions") {
            let options = normalize_instance_metrics_options(options)?;
            update_by
                .data
                .insert("instanceMetricsOptions".to_string(), options);
        }
        if !is_connection_write(&update_by.data) {
            return Ok(OnUpdate::new(update_by));
        }
        let saved = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select_of(SAVED_COLUMNS))
            .await?;
        let change = match saved.as_slice() {
            [] => return Ok(OnUpdate::new(update_by)),
            [saved] => prepare_update(&mut update_by, saved)?,
            _ => {
                return Err(refuse(
                    "Change the collection settings of one cloud at a time.",
                ))
            }
        };
        plan_collection_anew(&mut update_by);
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(change),
        ))
    }

    /// The server's own columns of the cloud the write changed; one made due at once waits on the
    /// probe that collects it now, which is told within seconds.
    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(change) = on_update.carry_forward.take::<Change>() else {
            return Ok(());
        };
        let Some(cloud) = change.cloud.filter(|id| updated_ids.contains(id)) else {
            return Ok(());
        };
        let is_due = change.is_connection_changed && !change.is_switched_to_agent
            || on_update
                .update_by
                .row_write_sql
                .contains_key(NEXT_COLLECTION);
        after_write(ctx, change, on_update.update_by.props.user_id.clone()).await?;
        if is_due {
            // Its probe runs the checks of the cloud that name no probe of their own, too.
            for work in [feature::OPENSTACK_WORK, feature::OPENSTACK_CHECKS] {
                let cache = self.cache.as_ref();
                wake_probe_of(ctx, cache, cloud, "collectionProbeId", work).await?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instance_metrics_options_are_kept_in_the_form_ingest_reads() {
        assert_eq!(
            normalize_instance_metrics_options(&json!({
                "mode": "selected", "projectIds": [" p ", "p", ""], "other": 1
            })),
            Ok(json!({ "mode": "selected", "projectIds": ["p"], "aggregates": [] }))
        );
        for defaults in [Value::Null, json!({}), json!({ "mode": "" })] {
            assert_eq!(
                normalize_instance_metrics_options(&defaults),
                Ok(json!({ "mode": "automatic", "projectIds": [], "aggregates": [] }))
            );
        }
        for (options, refusal) in [
            (
                json!([]),
                "The instance metrics options are not in the right form.",
            ),
            (
                json!({ "mode": "some" }),
                "Choose automatic, all, selected or off.",
            ),
            (
                json!({ "mode": "selected", "aggregates": "gold" }),
                "Name projects by their IDs and aggregates by their names.",
            ),
        ] {
            assert_eq!(
                normalize_instance_metrics_options(&options),
                Err(refuse(refusal)),
                "{options}"
            );
        }
        let many: Vec<String> = (0..201).map(|index| index.to_string()).collect();
        assert!(normalize_instance_metrics_options(&json!({ "projectIds": many })).is_err());

        let md = line_about("Its address changed to ", "https://cloud.example:5000", ".");
        assert!(md.as_str().contains("`https://cloud.example:5000`"));
    }
}
