//! A record that is created already acknowledged or resolved (Node's `StartingStage`): somebody
//! is on it, or it is over, so none of its on-call policies runs. It lists them all the same,
//! those its project's rules add among them, and its feed names the ones that were not run
//! (`OnCallNotRunOnCreate`).

use super::{RecordOnCallSpec, ScheduledRecordPolicies};
use crate::escalation::TriggeredRecordKind;
use crate::pg::pg_err;
use crate::policy_runs::execute_pending::{PendingRecordKind, RecordLifecycleState};
use crate::rules::load_state_definitions;
use crate::state::{is_acknowledged_among, is_resolved_among, DomainError};
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceRecord};
use ou_db_pg::PgService;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::feed::GRAY_500;
use ou_model_hooks::record_entries::{RecordEntry, RecordFeeds};
use sqlx::PgPool;
use uuid::Uuid;

/// What the entry in the feed opens with, by which a later run finds it
/// (`ON_CALL_NOT_RUN_FEED_TITLE`).
const NO_ONE_WAS_PAGED: &str = "No one was paged.";
/// The type of what a record's feed says of its on-call policies, for every kind of record.
const ON_CALL_POLICY_ENTRY: &str = "OnCallPolicy";

/// Whether a record was acknowledged or resolved already as it was created; `None` for one that
/// started open. It is `now_in` the state it has now, and its timeline begins with the one it was
/// created in.
pub(super) async fn created_handled_as(
    pool: &PgPool,
    spec: RecordOnCallSpec,
    project_id: Uuid,
    record_id: Uuid,
    now_in: RecordLifecycleState,
) -> Result<Option<RecordLifecycleState>, DomainError> {
    let (state, current) = match spec.pending_kind {
        PendingRecordKind::Incident | PendingRecordKind::IncidentEpisode => {
            ("incidentStateId", "currentIncidentStateId")
        }
        PendingRecordKind::Alert | PendingRecordKind::AlertEpisode => {
            ("alertStateId", "currentAlertStateId")
        }
    };
    let left_since: Option<Option<Uuid>> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT NULLIF(created."{state}", record."{current}")
           FROM "{table}StateTimeline" created
           JOIN "{table}" record ON record."_id" = created."{column}"
           WHERE created."{column}" = $1 AND created."deletedAt" IS NULL
           ORDER BY created."createdAt" ASC
           LIMIT 1"#,
        table = spec.record_table,
        column = spec.join_record_col,
    )))
    .bind(record_id)
    .fetch_optional(pool)
    .await
    .map_err(pg_err("record_on_call"))?;
    let Some(state) = left_since.flatten() else {
        return Ok(Some(now_in).filter(|state| *state != RecordLifecycleState::Open));
    };
    let states = load_state_definitions(pool, spec.pending_kind.state_table(), project_id).await?;
    let state = state.to_string();
    Ok(if is_resolved_among(&states, &state) {
        Some(RecordLifecycleState::Resolved)
    } else if is_acknowledged_among(&states, &state) {
        Some(RecordLifecycleState::Acknowledged)
    } else {
        None
    })
}

/// Says in the feed of a record that was created already acknowledged or resolved that nobody
/// was paged, and which policies were not run: once, however often the policies `scheduled` for
/// it are looked for. One that has no policy says nothing, as there was nobody to page. No
/// channel hears of it.
pub(crate) async fn tell_that_no_one_was_paged(
    pool: &PgPool,
    service: &PgService,
    kind: TriggeredRecordKind,
    record: (Uuid, Uuid),
    scheduled: &ScheduledRecordPolicies,
) -> Result<(), DomainError> {
    let handled_as = scheduled.created_handled_as;
    let (Some(state), Some(spec)) = (handled_as, RecordOnCallSpec::for_kind(kind)) else {
        return Ok(());
    };
    let (project_id, record_id) = record;
    let policies = [
        scheduled.responder_policy_ids.as_slice(),
        scheduled.observer_policy_ids.as_slice(),
    ]
    .concat();
    let names = policy_names(pool, project_id, &policies).await?;
    let Some(markdown) = not_run_markdown(spec.pending_kind, state, &names) else {
        return Ok(());
    };
    // Looked for by an earlier run, which may have ended before it wrote the entry.
    if !scheduled.claimed_start && has_on_call_entry(pool, kind, record, NO_ONE_WAS_PAGED).await? {
        return Ok(());
    }
    let event_type = match spec.pending_kind {
        PendingRecordKind::Incident => WorkspaceEventType::Incident,
        PendingRecordKind::Alert => WorkspaceEventType::Alert,
        PendingRecordKind::IncidentEpisode => WorkspaceEventType::IncidentEpisode,
        PendingRecordKind::AlertEpisode => WorkspaceEventType::AlertEpisode,
    };
    let record = WorkspaceRecord::new(project_id.to_string(), event_type, record_id.to_string());
    let entry = RecordEntry::new(ON_CALL_POLICY_ENTRY, markdown.into_string()).color(GRAY_500);
    // On the heap: it is written within the hooks of the record's creation.
    Box::pin(RecordFeeds::default().write_checked(service, &record, entry)).await?;
    Ok(())
}

/// Whether the feed of a record says of its on-call policies what has `words` in it.
pub(super) async fn has_on_call_entry(
    pool: &PgPool,
    kind: TriggeredRecordKind,
    (project_id, record_id): (Uuid, Uuid),
    words: &str,
) -> Result<bool, DomainError> {
    let Some(spec) = RecordOnCallSpec::for_kind(kind) else {
        return Ok(false);
    };
    let column = spec.join_record_col;
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT EXISTS(
               SELECT 1 FROM "{table}Feed"
               WHERE "projectId" = $1 AND "{column}" = $2 AND "{noun}FeedEventType" = $3
                 AND POSITION($4 IN "feedInfoInMarkdown") > 0 AND "deletedAt" IS NULL
           )"#,
        table = spec.record_table,
        noun = column.trim_end_matches("Id"),
    )))
    .bind(project_id)
    .bind(record_id)
    .bind(ON_CALL_POLICY_ENTRY)
    .bind(words)
    .fetch_one(pool)
    .await
    .map_err(pg_err("record_on_call"))
}

/// The names of `policies`, in their order, without those that are gone.
async fn policy_names(
    pool: &PgPool,
    project_id: Uuid,
    policies: &[Uuid],
) -> Result<Vec<String>, DomainError> {
    sqlx::query_scalar(
        r#"SELECT COALESCE(NULLIF(policy."name", ''), 'Unnamed policy')
           FROM UNNEST($2::uuid[]) WITH ORDINALITY AS listed("id", "place")
           JOIN "OnCallDutyPolicy" policy ON policy."_id" = listed."id"
           WHERE policy."projectId" = $1 AND policy."deletedAt" IS NULL
           ORDER BY listed."place" ASC"#,
    )
    .bind(project_id)
    .bind(policies)
    .fetch_all(pool)
    .await
    .map_err(pg_err("record_on_call"))
}

/// The entry for the policies called `names` (`getMarkdown`); `None` when there are none.
fn not_run_markdown(
    kind: PendingRecordKind,
    state: RecordLifecycleState,
    names: &[String],
) -> Option<MarkdownText> {
    let names: Vec<MarkdownText> = names
        .iter()
        .map(|name| FeedMarkdown::template(&["**", "**"], &[MarkdownArg::Text(name)]))
        .collect();
    let (last, others) = names.split_last()?;
    let (policies, were) = if others.is_empty() {
        (last.clone(), ["policy ", " was"])
    } else {
        let others: Vec<MarkdownArg<'_>> = others.iter().map(MarkdownArg::Markdown).collect();
        let listed = FeedMarkdown::template(
            &["", " and ", ""],
            &[
                MarkdownArg::Markdown(&FeedMarkdown::join(&others, ", ")),
                MarkdownArg::Markdown(last),
            ],
        );
        (listed, ["policies ", " were"])
    };
    let noun = match kind {
        PendingRecordKind::Incident => "incident",
        PendingRecordKind::Alert => "alert",
        PendingRecordKind::IncidentEpisode | PendingRecordKind::AlertEpisode => "episode",
    };
    let state = if state == RecordLifecycleState::Resolved {
        "resolved"
    } else {
        "acknowledged"
    };
    let [policy, was] = were;
    let opening = format!(
        "📞 **{NO_ONE_WAS_PAGED}** This {noun} was created already {state}, so its on-call {policy}"
    );
    Some(FeedMarkdown::template(
        &[&opening, &format!("{was} not run.")],
        &[MarkdownArg::Markdown(&policies)],
    ))
}
