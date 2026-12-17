//! How a vCenter's data is collected (`VMwareVCenter`'s collection settings, OneUptime issue
//! #4647), as Node's `VMwareVCenterConnection` holds a write of them, from
//! `VMwareVCenterService`'s create and update:
//!
//! - the address is normalized, and a vCenter nobody named is named after it;
//! - a vCenter a probe collects has an address, a user name, a password and a probe;
//! - the password is write-only and bound to where it was entered for: an update that keeps it
//!   may not change the address or the probe, or trust another certificate, except the very one
//!   the probe found at the saved address ("Trust this certificate" on a failed collection);
//! - switching to the VMware agent forgets the password.
//!
//! What only the server writes - whether a password is saved, when the credentials changed, that
//! the probe should collect with the new settings now - is written once the write is saved, with
//! a line in the vCenter's feed saying what changed and who changed it, and the probe is told.
//!
//! That the probe may collect for the project is the check every write of the table gets
//! (`ou_model_hooks::service_references`).

use super::connection_rules::{
    as_text, collect_again, collect_no_more, fingerprint_setting, id_in, interval_setting,
    is_given, is_true, presented_fingerprint, project_of, record_in_feed, refuse, select_of, text,
    uuid_in, wake, wake_probe_of, write_server_columns, ServerValue, COLLECTION_PROBE_KEYS,
};
use super::vmware_connection_tests::{
    normalize_vcenter_address, vcenter_binding, vcenter_rebind_refusal, MAX_VMWARE_PASSWORD_LENGTH,
    MAX_VMWARE_USERNAME_LENGTH,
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
use serde_json::{Map, Value};
use std::sync::Arc;
use uuid::Uuid;

/// `VMwareCollectionMethod.Agent`: the VMware agent sends the data.
const AGENT: &str = "Agent";
/// `VMwareCollectionMethod.Probe`: a probe logs in to vCenter and reads it.
const PROBE: &str = "Probe";
const METHODS: &[&str] = &[AGENT, PROBE];

/// `MIN_` and `MAX_VMWARE_COLLECTION_INTERVAL_IN_MINUTES`.
const INTERVAL_BOUNDS: (i64, i64) = (1, 60);
const INTERVAL_MESSAGE: &str = "Collect every 1 to 60 minutes, in whole minutes.";

const PASSWORD_ONLY_FOR_A_PROBE_MESSAGE: &str = "A password is only saved for a vCenter a probe collects. Set the collection method to Probe, or leave the password out.";
const PROJECT_MISSING_MESSAGE: &str = "The vCenter's project is missing.";

/// `VMWARE_CONNECTION_SETTING_COLUMNS`: what a person sets to set up probe collection.
const SETTING_COLUMNS: &[&str] = &[
    "collectionMethod",
    "vcenterUrl",
    "vcenterUsername",
    "vcenterPassword",
    "collectionProbeId",
    "collectionProbe",
    "trustedCertificateFingerprint",
    "collectionIntervalInMinutes",
];

/// `VMWARE_CONNECTION_SAVED_SELECT`: what an update is checked against.
const SAVED_COLUMNS: &[&str] = &[
    "_id",
    "projectId",
    "collectionMethod",
    "vcenterUrl",
    "vcenterUsername",
    "isVCenterPasswordSet",
    "collectionProbeId",
    "trustedCertificateFingerprint",
    "presentedCertificate",
];

/// A vCenter's feed (`VMwareVCenterFeed`).
const VCENTER_FEED: FeedTable = FeedTable {
    table: "VMwareVCenterFeed",
    record_column: "vmwareVCenterId",
    event_type_column: "vmwareVCenterFeedEventType",
};
const UPDATED_EVENT: &str = "VMwareVCenterUpdated";

/// `VMwareConnectionChange`: what a write decided for one vCenter, to do once it is saved.
#[derive(Debug, Clone, Default)]
struct Change {
    vcenter: Option<Uuid>,
    project: Option<String>,
    /// The settings changed in a way the probe must try again.
    is_connection_changed: bool,
    /// The user name or the password changed.
    is_credential_changed: bool,
    /// Whether a password is saved now; `None` when the write left it alone.
    is_password_set: Option<bool>,
    /// The vCenter uses the VMware agent now: forget the probe's status.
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
fn method_in(row: &Map<String, Value>) -> Option<&'static str> {
    let named = text(row, "collectionMethod");
    METHODS
        .iter()
        .find(|method| Some(**method) == named)
        .copied()
}

/// `normalizeOptionalSettings`: what the write sets of the address, user name, password,
/// fingerprint and interval, normalized; settings it leaves out are left alone.
fn normalize_settings(data: &mut PgRow) -> Result<(), DbError> {
    if let Some(url) = data.get("vcenterUrl").filter(|value| !value.is_null()) {
        let address = normalize_vcenter_address(&as_text(url)).map_err(refuse)?;
        data.insert("vcenterUrl".to_string(), Value::String(address.url));
    }
    if let Some(username) = data.get("vcenterUsername").filter(|value| !value.is_null()) {
        let username = js::trim(&as_text(username)).to_string();
        if js::length(&username) > MAX_VMWARE_USERNAME_LENGTH {
            return Err(refuse(format!(
                "The vCenter user name may be at most {MAX_VMWARE_USERNAME_LENGTH} characters."
            )));
        }
        let username = Some(username).filter(|username| !username.is_empty());
        data.insert(
            "vcenterUsername".to_string(),
            username.map_or(Value::Null, Value::String),
        );
    }
    if text(data, "vcenterPassword")
        .is_some_and(|password| js::length(password) > MAX_VMWARE_PASSWORD_LENGTH)
    {
        return Err(refuse(format!(
            "The vCenter password may be at most {MAX_VMWARE_PASSWORD_LENGTH} characters."
        )));
    }
    if let Some(raw) = data.get("trustedCertificateFingerprint") {
        let fingerprint = fingerprint_setting(raw)?;
        data.insert("trustedCertificateFingerprint".to_string(), fingerprint);
    }
    if let Some(raw) = data.get("collectionIntervalInMinutes") {
        let minutes = interval_setting(raw, INTERVAL_BOUNDS, INTERVAL_MESSAGE)?;
        data.insert("collectionIntervalInMinutes".to_string(), minutes);
    }
    Ok(())
}

/// `requireProbeSettings`: a vCenter a probe collects needs an address, a user name, a password -
/// a new one, or the one saved - and a probe.
fn require_probe_settings(data: &PgRow, has_saved_password: bool) -> Result<(), DbError> {
    if js::is_falsy(data.get("vcenterUrl")) {
        return Err(refuse(
            "Enter vCenter's address, such as https://vcsa.example.com.",
        ));
    }
    if js::is_falsy(data.get("vcenterUsername")) {
        return Err(refuse(
            "Enter the vCenter user name, such as oneuptime@vsphere.local.",
        ));
    }
    if !is_given(data.get("vcenterPassword")) && !has_saved_password {
        return Err(refuse("Enter the vCenter password."));
    }
    if relation_id::read_consistent(data, COLLECTION_PROBE_KEYS, "Collection Probe")?.is_none() {
        return Err(refuse("Pick the probe that collects this vCenter: one in a network that can reach vCenter on TCP 443."));
    }
    Ok(())
}

/// A feed line with one value in it, written as code.
fn line_about(before: &str, value: &str, after: &str) -> MarkdownText {
    let code = FeedMarkdown::code(value);
    FeedMarkdown::template(&[before, after], &[MarkdownArg::Markdown(&code)])
}

fn line(words: &str) -> MarkdownText {
    FeedMarkdown::template(&[words], &[])
}

/// `prepareCreate`: a new vCenter's settings checked and normalized in place, and what to do once
/// it is saved; `None` for one that names no setting at all - one registered for the agent, or by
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
        if is_given(data.get("vcenterPassword")) {
            return Err(refuse(PASSWORD_ONLY_FOR_A_PROBE_MESSAGE));
        }
        data.remove("vcenterPassword");
        return Ok(Some(Change {
            project,
            is_password_set: Some(false),
            ..Change::default()
        }));
    }
    require_probe_settings(data, false)?;
    if project.is_none() {
        return Err(refuse(PROJECT_MISSING_MESSAGE));
    }
    relation_id::read_into_id_column(data, COLLECTION_PROBE_KEYS, "Collection Probe")?;
    // A vCenter nobody named is named after its address.
    if text(data, "name").is_none_or(|name| js::trim(name).is_empty()) {
        let host = text(data, "vcenterUrl")
            .and_then(|url| normalize_vcenter_address(url).ok())
            .map(|address| address.host);
        data.insert(
            "name".to_string(),
            host.map_or(Value::Null, Value::String),
        );
    }
    Ok(Some(Change {
        project,
        is_connection_changed: true,
        is_credential_changed: true,
        is_password_set: Some(true),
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
    // An empty password in an update is "keep the saved one" - the dashboard's edit form sends
    // its empty field - never "clear it".
    let is_password_given = is_given(update.get("vcenterPassword"));
    if !is_password_given {
        update.remove("vcenterPassword");
    }
    let mut change = Change {
        vcenter: uuid_in(saved, "_id"),
        project,
        ..Change::default()
    };
    if method == AGENT {
        if is_password_given {
            return Err(refuse(PASSWORD_ONLY_FOR_A_PROBE_MESSAGE));
        }
        if saved_method == PROBE {
            // The agent has its own credentials: OneUptime forgets this one.
            update.insert("vcenterPassword".to_string(), Value::Null);
            change.is_switched_to_agent = true;
            change.is_password_set = Some(false);
            change.is_credential_changed = true;
            change.feed_lines.push(line("Its data now comes from the VMware agent. The saved vCenter password was deleted, and its probe stopped collecting."));
            change.feed_color = Some(YELLOW_500);
        }
        return Ok(change);
    }

    // Probe collection, as it will be once the update is saved.
    let mut next = PgRow::new();
    for column in [
        "vcenterUrl",
        "vcenterUsername",
        "trustedCertificateFingerprint",
    ] {
        if let Some(value) = update.get(column).or_else(|| saved.get(column)) {
            next.insert(column.to_string(), value.clone());
        }
    }
    if let Some(password) = update.get("vcenterPassword") {
        next.insert("vcenterPassword".to_string(), password.clone());
    }
    let saved_probe = id_in(saved, "collectionProbeId");
    let next_probe = if relation_id::is_present(update, COLLECTION_PROBE_KEYS) {
        relation_id::read_into_id_column(update, COLLECTION_PROBE_KEYS, "Collection Probe")?
    } else {
        saved_probe.clone()
    };
    if let Some(probe) = &next_probe {
        next.insert("collectionProbeId".to_string(), Value::String(probe.clone()));
    }
    require_probe_settings(
        &next,
        saved_method == PROBE && is_true(saved, "isVCenterPasswordSet"),
    )?;
    if change.project.is_none() {
        return Err(refuse(PROJECT_MISSING_MESSAGE));
    }

    let saved_binding = vcenter_binding(
        text(saved, "vcenterUrl"),
        saved_probe.as_deref(),
        text(saved, "trustedCertificateFingerprint"),
    );
    let next_binding = vcenter_binding(
        text(&next, "vcenterUrl"),
        next_probe.as_deref(),
        text(&next, "trustedCertificateFingerprint"),
    );
    if !is_password_given {
        if let Some(refusal) =
            vcenter_rebind_refusal(&saved_binding, &next_binding, presented_fingerprint(saved))
        {
            return Err(refuse(refusal));
        }
    }

    let is_method_switched = saved_method != PROBE;
    let is_endpoint_changed = saved_binding.endpoint_key != next_binding.endpoint_key;
    let is_probe_changed = saved_binding.probe != next_binding.probe;
    let is_fingerprint_changed = saved_binding.fingerprint != next_binding.fingerprint;
    let is_username_changed = update
        .get("vcenterUsername")
        .is_some_and(|username| Some(username) != saved.get("vcenterUsername"));
    change.is_credential_changed = is_password_given || is_username_changed;
    change.is_password_set = is_password_given.then_some(true);
    change.is_connection_changed = is_method_switched
        || is_endpoint_changed
        || is_probe_changed
        || is_fingerprint_changed
        || change.is_credential_changed;

    let next_url = text(&next, "vcenterUrl").unwrap_or_default();
    let lines = &mut change.feed_lines;
    if is_method_switched {
        lines.push(line_about(
            "A probe now collects it from ",
            next_url,
            ", instead of the VMware agent. Stop the agent once the first collection succeeds: from then on OneUptime leaves out what the agent still sends for this vCenter, and says so here once a day while it does.",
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
    if is_username_changed {
        let username = text(&next, "vcenterUsername").unwrap_or_default();
        lines.push(line_about(
            "Its vCenter account changed to ",
            username,
            ".",
        ));
    } else if is_password_given {
        lines.push(line("Its vCenter password changed."));
    }
    if is_fingerprint_changed {
        lines.push(match &next_binding.fingerprint {
            Some(fingerprint) => line_about(
                "The certificate with SHA-256 fingerprint ",
                fingerprint,
                " is trusted for it now.",
            ),
            None => line("It no longer trusts a certificate of its own: vCenter's certificate must come from an authority the probe trusts."),
        });
    }
    if let Some(minutes) = update.get("collectionIntervalInMinutes") {
        let minutes = as_text(minutes);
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
    let Some(vcenter) = change.vcenter else {
        return Ok(());
    };
    let now = Utc::now();
    let mut values = Vec::new();
    if let Some(is_set) = change.is_password_set {
        values.push(("isVCenterPasswordSet", ServerValue::Bool(is_set)));
    }
    if change.is_credential_changed {
        values.push(("vcenterCredentialsUpdatedAt", ServerValue::At(now)));
    }
    if change.is_switched_to_agent {
        values.extend(collect_no_more());
    } else if change.is_connection_changed {
        values.extend(collect_again(now));
    }
    let bumps = change.is_connection_changed || change.is_switched_to_agent;
    write_server_columns(
        ctx,
        "VMwareVCenter",
        vcenter,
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
        VCENTER_FEED,
        UPDATED_EVENT,
        vcenter,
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

/// The hooks of `VMwareVCenter`'s collection settings.
#[derive(Clone, Default)]
pub struct VCenterConnectionHooks {
    cache: Option<Arc<dyn CacheBackend>>,
}

impl std::fmt::Debug for VCenterConnectionHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VCenterConnectionHooks")
            .field("cache", &self.cache.is_some())
            .finish()
    }
}

impl VCenterConnectionHooks {
    /// The hooks, waking probes through `cache` (the server's Valkey) when there is one.
    pub fn new(cache: Option<Arc<dyn CacheBackend>>) -> Self {
        Self { cache }
    }
}

#[async_trait]
impl ModelHooks for VCenterConnectionHooks {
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

    /// The new vCenter's own columns, then its probe polls for it within seconds (#12300). The
    /// answer never holds the password: nothing needs it back.
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        mut created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let Some(mut change) = on_create.carry_forward.take::<Change>() {
            change.vcenter = uuid_in(&created, "_id");
            after_write(ctx, change, on_create.create_by.props.user_id.clone()).await?;
        }
        wake(
            self.cache.as_ref(),
            id_in(&created, "collectionProbeId"),
            feature::VMWARE,
        )
        .await;
        created.remove("vcenterPassword");
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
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
                    "Change the collection settings of one vCenter at a time.",
                ))
            }
        };
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(change),
        ))
    }

    /// The server's own columns of the vCenter the write changed; one made due at once waits on
    /// the probe that collects it now, which is told within seconds.
    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(change) = on_update.carry_forward.take::<Change>() else {
            return Ok(());
        };
        let Some(vcenter) = change.vcenter.filter(|id| updated_ids.contains(id)) else {
            return Ok(());
        };
        let is_due = change.is_connection_changed && !change.is_switched_to_agent;
        after_write(ctx, change, on_update.update_by.props.user_id.clone()).await?;
        if is_due {
            wake_probe_of(
                ctx,
                self.cache.as_ref(),
                vcenter,
                "collectionProbeId",
                feature::VMWARE,
            )
            .await?;
        }
        Ok(())
    }
}
