//! What the rules of every connection a probe collects share - a vCenter's, a storage array's, an
//! XCP-ng pool's, an OpenStack cloud's, a host's - as Node's `<Kind>ConnectionRules` apply them:
//! how a write's settings are read, the binding that keeps a saved secret where it was entered
//! for, and the columns only the server writes, written once a write is saved.
//!
//! A saved secret is write-only: nobody can read it back, whoever may edit the connection
//! included. So it is bound to the address, the probe and the certificate it was entered for
//! ([`SecretBinding`]), and a write that moves any of them asks for it again ([`what_moved`]) -
//! except one that trusts exactly the certificate the probe found at the saved address ("Trust
//! this certificate" on a failed collection).

use super::vmware_connection_tests::normalize_fingerprint;
use crate::probe_pending_work;
use chrono::{DateTime, Utc};
use ou_cache::CacheBackend;
use ou_db_pg::relation_id;
use ou_db_pg::{find_table, DbError, HookContext, InteractionProps, PgRow};
use ou_model_hooks::feed::{create_feed_item, FeedItem, FeedTable};
use ou_model_hooks::js;
use serde_json::{json, Map, Value};
use sqlx::{Postgres, QueryBuilder};
use std::sync::Arc;
use uuid::Uuid;

/// The keys a connection names the probe that collects it under.
pub(super) const COLLECTION_PROBE_KEYS: &[&str] = &["collectionProbeId", "collectionProbe"];

/// The status a connection waits under until its probe has tried its settings
/// (`<Kind>CollectionStatus.Pending`).
pub(super) const PENDING: &str = "Pending";

const FINGERPRINT_MESSAGE: &str = "The trusted certificate fingerprint must be a SHA-256 fingerprint: 64 hexadecimal characters, such as AB:CD:EF:... .";

/// A write refused in `message`'s words.
pub(super) fn refuse(message: impl Into<String>) -> DbError {
    DbError::BadData(message.into())
}

/// OneUptime itself, its reads and writes running no hooks.
pub(super) fn root_no_hooks() -> InteractionProps {
    let mut props = InteractionProps::root();
    props.ignore_hooks = true;
    props
}

/// The select that reads `columns`.
pub(super) fn select_of(columns: &[&str]) -> Map<String, Value> {
    columns
        .iter()
        .map(|column| ((*column).to_string(), Value::Bool(true)))
        .collect()
}

/// The text `row` holds under `key`.
pub(super) fn text<'a>(row: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    row.get(key).and_then(Value::as_str)
}

/// `String(value)`, for a value a write sets.
pub(super) fn as_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => js::to_string(other),
    }
}

/// Whether a write gives a secret: text, and not the empty field an edit form sends for "keep
/// the saved one".
pub(super) fn is_given(value: Option<&Value>) -> bool {
    value
        .and_then(Value::as_str)
        .is_some_and(|text| !text.is_empty())
}

/// Whether `row` says `column` is true.
pub(super) fn is_true(row: &Map<String, Value>, column: &str) -> bool {
    row.get(column) == Some(&Value::Bool(true))
}

/// The id `row` holds under `column`.
pub(super) fn id_in(row: &Map<String, Value>, column: &str) -> Option<String> {
    row.get(column).and_then(relation_id::read)
}

/// The id `row` holds under `column`, as a UUID.
pub(super) fn uuid_in(row: &Map<String, Value>, column: &str) -> Option<Uuid> {
    id_in(row, column).and_then(|id| Uuid::parse_str(id.trim()).ok())
}

/// The project a write is made in: the one it names, else the request's.
pub(super) fn project_of(
    data: &Map<String, Value>,
    props: &InteractionProps,
) -> Option<String> {
    id_in(data, "projectId").or_else(|| props.normalized_tenant_id())
}

/// The trusted certificate a write sets, in its one spelling: blank is none, anything else a
/// SHA-256 fingerprint.
pub(super) fn fingerprint_setting(raw: &Value) -> Result<Value, DbError> {
    match raw {
        Value::Null => Ok(Value::Null),
        Value::String(text) if js::trim(text).is_empty() => Ok(Value::Null),
        raw => normalize_fingerprint(&as_text(raw))
            .map(Value::String)
            .ok_or_else(|| refuse(FINGERPRINT_MESSAGE)),
    }
}

/// The interval a write sets, a whole number of minutes from `min` to `max` whether sent as a
/// number or as text, or `refusal`.
pub(super) fn interval_setting(
    raw: &Value,
    (min, max): (i64, i64),
    refusal: &str,
) -> Result<Value, DbError> {
    let minutes = match raw {
        Value::String(text) => Some(js::string_to_number(text)),
        Value::Number(number) => number.as_f64(),
        _ => None,
    };
    minutes
        .filter(|minutes| {
            minutes.fract() == 0.0 && *minutes >= min as f64 && *minutes <= max as f64
        })
        .map(|minutes| json!(minutes as i64))
        .ok_or_else(|| refuse(refusal))
}

/// The fingerprint of the certificate the probe found at the saved address.
pub(super) fn presented_fingerprint(row: &PgRow) -> Option<&str> {
    row.get("presentedCertificate")
        .and_then(|certificate| certificate.get("fingerprint256"))
        .and_then(Value::as_str)
}

/// Where a saved secret may be sent (`<Kind>SecretBinding`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SecretBinding {
    /// `host:port` of the address, none for one that is not an address.
    pub(super) endpoint_key: Option<String>,
    /// The probe, in lower case.
    pub(super) probe: Option<String>,
    /// The trusted certificate, in its one spelling.
    pub(super) fingerprint: Option<String>,
}

impl SecretBinding {
    /// The binding of a connection to `endpoint_key`, through `probe`, trusting `fingerprint`.
    pub(super) fn new(
        endpoint_key: Option<String>,
        probe: Option<&str>,
        fingerprint: Option<&str>,
    ) -> Self {
        Self {
            endpoint_key,
            probe: probe
                .filter(|probe| !probe.is_empty())
                .map(str::to_lowercase),
            fingerprint: fingerprint.and_then(normalize_fingerprint),
        }
    }
}

/// What of a binding moved, so a saved secret is asked for again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Moved {
    /// The address: a secret sent there would be handed to another server.
    Address,
    /// The probe: a secret sent through it would be handed to another probe.
    Probe,
    /// The trusted certificate, to another one.
    Certificate,
}

/// What `next` moves of `saved` that a saved secret may not follow (`getRebindRefusal`), or
/// `None` when it stays where it was entered for. Trusting exactly the certificate `presented`
/// at the saved address, through the saved probe, moves nothing: it is not one an editor chose.
/// Going back to trusting no certificate of its own is stricter, so it moves nothing either.
pub(super) fn what_moved(
    saved: &SecretBinding,
    next: &SecretBinding,
    presented: Option<&str>,
) -> Option<Moved> {
    if saved.endpoint_key != next.endpoint_key {
        return Some(Moved::Address);
    }
    if saved.probe != next.probe {
        return Some(Moved::Probe);
    }
    if next.fingerprint.is_none()
        || next.fingerprint == saved.fingerprint
        || next.fingerprint == presented.and_then(normalize_fingerprint)
    {
        return None;
    }
    Some(Moved::Certificate)
}

/// Reads the one row of `table_name` that `query` names, as OneUptime, with its secrets.
pub(super) async fn read_one(
    ctx: HookContext<'_>,
    table_name: &'static str,
    query: Value,
    columns: &[&str],
) -> Result<Option<PgRow>, DbError> {
    let table = find_table(table_name)
        .ok_or_else(|| DbError::Database(format!("{table_name} table metadata missing.")))?;
    let found = ctx
        .service
        .find_by(
            table,
            query.as_object().cloned().unwrap_or_default(),
            Some(&select_of(columns)),
            None,
            0,
            1,
            &root_no_hooks(),
            false,
        )
        .await?;
    Ok(found.rows.into_iter().next())
}

/// A value the server writes into a column of its own.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum ServerValue {
    Null,
    Bool(bool),
    Text(String),
    Json(Value),
    At(DateTime<Utc>),
}

impl ServerValue {
    /// `Pending`.
    pub(super) fn pending() -> Self {
        Self::Text(PENDING.to_string())
    }
}

/// Writes the columns only the server writes of the row `id`, as OneUptime and running no hooks
/// (`updateColumnsByIdWithoutHooks`), adding one to `bump` in the same statement when it is named
/// (`atomicAddToColumnsByIdWithoutHooks`): the settings version a probe's report is held to, so
/// one made with the old settings cannot land over the new ones. Nothing is written when there is
/// nothing to write.
pub(super) async fn write_server_columns(
    ctx: HookContext<'_>,
    table: &'static str,
    id: Uuid,
    values: Vec<(&'static str, ServerValue)>,
    bump: Option<&'static str>,
) -> Result<(), DbError> {
    if values.is_empty() && bump.is_none() {
        return Ok(());
    }
    let pool = ctx.service.primary_pool().ok_or_else(|| {
        DbError::Database(format!(
            "The server's own columns of {table} are kept in PostgreSQL, which this server has none of."
        ))
    })?;
    let mut statement: QueryBuilder<Postgres> =
        QueryBuilder::new(format!(r#"UPDATE "{table}" SET "#));
    let mut is_first = true;
    let mut next = |statement: &mut QueryBuilder<Postgres>, column: &str| {
        if !std::mem::take(&mut is_first) {
            statement.push(", ");
        }
        statement.push(format!(r#""{column}" = "#));
    };
    for (column, value) in values {
        next(&mut statement, column);
        match value {
            ServerValue::Null => {
                statement.push("NULL");
            }
            ServerValue::Bool(value) => {
                statement.push_bind(value);
            }
            ServerValue::Text(value) => {
                statement.push_bind(value);
            }
            ServerValue::Json(value) => {
                statement.push_bind(sqlx::types::Json(value));
            }
            ServerValue::At(value) => {
                statement.push_bind(value);
            }
        }
    }
    if let Some(column) = bump {
        next(&mut statement, column);
        statement.push(format!(r#"COALESCE("{column}", 0) + 1"#));
    }
    statement.push(r#" WHERE "_id" = "#);
    statement.push_bind(id);
    statement.build().execute(pool).await.map_err(|error| {
        tracing::error!(%table, %id, %error, "Could not record what a saved write decided.");
        DbError::Database(error.to_string())
    })?;
    Ok(())
}

/// The server's own columns of a connection its probe has to try again: waiting, with no error,
/// and due now rather than an interval from now.
pub(super) fn collect_again(now: DateTime<Utc>) -> Vec<(&'static str, ServerValue)> {
    vec![
        ("collectionStatus", ServerValue::pending()),
        ("collectionErrorCode", ServerValue::Null),
        ("collectionError", ServerValue::Null),
        ("presentedCertificate", ServerValue::Null),
        ("nextCollectionAt", ServerValue::At(now)),
    ]
}

/// The server's own columns of a connection no probe collects any more.
pub(super) fn collect_no_more() -> Vec<(&'static str, ServerValue)> {
    vec![
        ("collectionStatus", ServerValue::Null),
        ("collectionErrorCode", ServerValue::Null),
        ("collectionError", ServerValue::Null),
        ("presentedCertificate", ServerValue::Null),
        ("nextCollectionAt", ServerValue::Null),
    ]
}

/// Tells `probe` that `feature` has work for it, so it polls within seconds rather than at its
/// fallback poll (#12300). Nothing to tell without a probe, or without a cache to tell it by.
pub(super) async fn wake(
    cache: Option<&Arc<dyn CacheBackend>>,
    probe: Option<String>,
    feature: &str,
) {
    if let (Some(cache), Some(probe)) = (cache, probe) {
        probe_pending_work::mark_pending(cache.as_ref(), &probe, feature).await;
    }
}

/// Tells the probe the row `id` names under `column` now that `feature` has work for it: one a
/// connection was moved to may hold no hint of it at all (#12511).
pub(super) async fn wake_probe_of(
    ctx: HookContext<'_>,
    cache: Option<&Arc<dyn CacheBackend>>,
    id: Uuid,
    column: &'static str,
    feature: &str,
) -> Result<(), DbError> {
    if cache.is_none() {
        return Ok(());
    }
    let query = json!({ "_id": id.to_string() });
    let row = read_one(ctx, ctx.table.table_name, query, &["_id", column]).await?;
    wake(cache, row.and_then(|row| id_in(&row, column)), feature).await;
    Ok(())
}

/// Writes the line of a resource's feed that says what of its connection changed, and who
/// changed it. A line not written fails no write.
pub(super) async fn record_in_feed(
    ctx: HookContext<'_>,
    feed: FeedTable,
    event_type: &str,
    record: Uuid,
    project: Option<String>,
    (color, markdown): (&str, String),
    user: Option<String>,
) {
    let Some(project) = project else {
        return;
    };
    create_feed_item(
        ctx.service,
        feed,
        FeedItem {
            record_id: record.to_string(),
            project_id: project,
            event_type: event_type.to_string(),
            feed_info_in_markdown: markdown,
            display_color: Some(color.to_string()),
            user_id: user,
            ..FeedItem::default()
        },
    )
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn binding(endpoint: &str, probe: &str, fingerprint: Option<&str>) -> SecretBinding {
        SecretBinding::new(Some(endpoint.to_string()), Some(probe), fingerprint)
    }

    #[test]
    fn a_secret_stays_where_it_was_entered_for() {
        let (first, second) = ("AB".repeat(32), "CD".repeat(32));
        let saved = binding("a:443", "P", Some(&first));
        assert_eq!(what_moved(&saved, &saved, None), None);
        assert_eq!(
            what_moved(&saved, &binding("b:443", "p", Some(&first)), Some(&first)),
            Some(Moved::Address)
        );
        assert_eq!(
            what_moved(&saved, &binding("a:443", "q", Some(&first)), Some(&first)),
            Some(Moved::Probe)
        );
        let trusting_another = binding("a:443", "p", Some(&second));
        assert_eq!(
            what_moved(&saved, &trusting_another, None),
            Some(Moved::Certificate)
        );
        // The certificate the probe found there is not one an editor chose.
        assert_eq!(
            what_moved(&saved, &trusting_another, Some(&second.to_lowercase())),
            None
        );
        // Trusting none of its own any more is stricter.
        assert_eq!(what_moved(&saved, &binding("a:443", "p", None), None), None);
    }

    #[test]
    fn an_interval_is_read_as_a_number_or_as_text() {
        let read = |raw: Value| interval_setting(&raw, (1, 60), "Every 1 to 60 minutes.");
        assert_eq!(read(json!(5)), Ok(json!(5)));
        assert_eq!(read(json!("15")), Ok(json!(15)));
        for raw in [json!(0), json!(61), json!(2.5), json!("often"), Value::Null] {
            assert_eq!(read(raw.clone()), Err(refuse("Every 1 to 60 minutes.")), "{raw}");
        }
    }

    #[test]
    fn a_blank_fingerprint_is_none_and_anything_else_a_sha_256() {
        assert_eq!(fingerprint_setting(&Value::Null), Ok(Value::Null));
        assert_eq!(fingerprint_setting(&json!("  ")), Ok(Value::Null));
        assert_eq!(
            fingerprint_setting(&json!("ab".repeat(32))),
            Ok(json!(vec!["AB"; 32].join(":")))
        );
        assert_eq!(
            fingerprint_setting(&json!("ab")),
            Err(refuse(FINGERPRINT_MESSAGE))
        );
    }
}
