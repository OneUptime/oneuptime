use super::*;
use crate::pg::pg_err;
use crate::rules::{PrivacyOfNew, PrivacyRules, RuleSubject};
use crate::state::StateDefinition;

/// Runs Node-parity episode grouping against PostgreSQL for a newly created `Incident` or
/// `Alert`, returning `(outcome, suppress_record_notifications)` (`#14089`, `#14419` F7).
///
/// Supports:
/// - full structured `criteria` JSONB + legacy filters (severities, monitors, record labels,
///   monitor labels, title/description/monitor patterns, `monitorType`);
/// - Node's grouping keys (`build_node_raw_grouping_key`, private titles hashed), the services a
///   record is on compared with those of the open episodes ([`resources`]), and the keys earlier
///   versions of this server gave the same groups;
/// - the locks of what it puts together, among all servers ([`RuleLocks`]);
/// - single-episode holding check (`findHoldingEpisodeId`);
/// - disabled time window (`enableTimeWindow = false`) matching open episodes regardless of age;
/// - DB-backed waiting buffer via `groupingWaitKey` when `minimumCount > 1`;
/// - reopen window + member-rate flapping detection;
/// - copying episode labels and on-call policies (the project's own), the default assignee (one
///   of the project's), status-page visibility, severity elevation, templates, and
///   `suppressAlertNotifications`.
///
/// The episode it opens and the records it puts in one are written under its lock, and then
/// announced through `service` as Node's `IncidentEpisodeService.create` and
/// `IncidentEpisodeMemberService.create` made them (`PgService::announce_create`): the audit log,
/// the workflows that start on a create, and the episode's and its members' hooks (its first
/// state, the rule's Episode Owners handed over with it, its "Episode Created by grouping rule"
/// entry, its label, owner and on-call rules, its follow-up job, and one entry of the records
/// added). The roles an incident rule gives on the episode it opens are its caller's to give,
/// through the service, so that the episode's incidents are given them too
/// (`IncidentEpisodeRoleMember`'s hooks).
/// Options governing whether episode grouping may open or reopen an episode
/// (Node's `GroupingOptions` in `Common/Utils/StartingStage.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PgGroupingOptions {
    /// Whether this record may open a new episode or reopen a recently resolved one.
    /// Records created already acknowledged (`StartingStage::Acknowledged`) set this to
    /// `false` so they may join an open episode or wait in a minimum-count buffer, without
    /// opening/reopening an episode that would page its own on-call policies.
    pub may_open_episode: bool,
    /// Whether the record's create goes on after its server stopped: a record that a rule has
    /// put in an episode already is not grouped again.
    pub is_resumed: bool,
}

impl Default for PgGroupingOptions {
    fn default() -> Self {
        Self {
            may_open_episode: true,
            is_resumed: false,
        }
    }
}

pub async fn group_record_in_postgres_with_options(
    service: &PgService,
    pool: &PgPool,
    encryption_secret: &str,
    kind: EpisodeKind,
    project_id: Uuid,
    record_id: Uuid,
) -> Result<(GroupingOutcome, bool), GroupingFailure> {
    group_record_in_postgres_with_grouping_options(
        service,
        pool,
        encryption_secret,
        kind,
        project_id,
        record_id,
        PgGroupingOptions::default(),
    )
    .await
}

/// The key a new episode (or incident) of the group is stored with, and the keys an open one may be
/// stored with: the canonical one first, those of earlier versions last.
pub(crate) fn grouping_keys_of(
    raw_key: &str,
    former_raw_keys: &[String],
    encryption_secret: &str,
    project_id: Uuid,
    title: &str,
    is_private: bool,
) -> (String, Vec<String>) {
    let project_id = project_id.to_string();
    let keys_of = |raw_key: &str| {
        EpisodeGroupingKey::keys_for_record(
            raw_key,
            encryption_secret,
            &project_id,
            title,
            is_private,
        )
    };
    let (store_key, mut match_keys) = keys_of(raw_key);
    for key in former_raw_keys.iter().flat_map(|key| keys_of(key).1) {
        if !match_keys.contains(&key) {
            match_keys.push(key);
        }
    }
    (store_key, match_keys)
}

/// Runs Node-parity episode grouping against PostgreSQL with explicit [`PgGroupingOptions`],
/// returning `(outcome, suppress_record_notifications)` (`#14089`, `#14419` F7, `A4-T2-02`,
/// `A4-T2-06`).
#[allow(clippy::too_many_arguments)]
pub async fn group_record_in_postgres_with_grouping_options(
    service: &PgService,
    pool: &PgPool,
    encryption_secret: &str,
    kind: EpisodeKind,
    project_id: Uuid,
    record_id: Uuid,
    options: PgGroupingOptions,
) -> Result<(GroupingOutcome, bool), GroupingFailure> {
    let meta = PgEpisodeMeta::for_kind(kind);

    // 1. The record's lock before checking single-episode holding, so concurrent grouping of the
    //    same record cannot violate `limit*ToOneEpisode`.
    let mut locks = RuleLocks::take([record_grouping_lock(meta.rec_table, record_id)]).await;

    if options.is_resumed {
        let grouped =
            finish_grouping(service, pool, meta, project_id, record_id, &mut locks).await?;
        if let Some(grouped) = grouped {
            locks.release().await;
            return Ok(grouped);
        }
    }

    if let Some(holding) =
        find_holding_episode_if_limited(pool, meta, project_id, record_id).await?
    {
        locks.release().await;
        return Ok((holding, false));
    }

    // 2. Load enabled rules with all criteria, flags, templates, and join-table relations.
    let rules = load_pg_grouping_rules(pool, kind, project_id).await?;
    if rules.is_empty() {
        locks.release().await;
        return Ok((GroupingOutcome::NoRuleMatched, false));
    }

    // 3. Load full rule subject & extra grouping dimensions for the incoming record.
    let rule_kind = match kind {
        EpisodeKind::Incident => RuleRecordKind::Incident,
        EpisodeKind::Alert => RuleRecordKind::Alert,
    };
    let Some(subject) = load_rule_subject(pool, rule_kind, project_id, record_id).await? else {
        locks.release().await;
        return Ok((GroupingOutcome::NoRuleMatched, false));
    };
    let Some(rec_extra) = load_pg_record_grouping_extra(pool, kind, project_id, record_id).await?
    else {
        locks.release().await;
        return Ok((GroupingOutcome::NoRuleMatched, false));
    };

    // 4. Match first enabled rule by priority ASC.
    let first_match = rules
        .iter()
        .find(|rule| matches_rule(&rule.filter, &subject));
    let Some(rule) = first_match else {
        locks.release().await;
        return Ok((GroupingOutcome::NoRuleMatched, false));
    };

    // 5. Build Node's grouping key + HMAC privacy keys (+ the keys of earlier versions).
    let places = RecordPlaces::read(pool, meta, rule, &subject).await;
    let raw_node_key = build_node_raw_grouping_key(kind, rule, &subject, &rec_extra, &places);
    let former_raw_keys = build_former_grouping_keys(kind, rule, &subject, &rec_extra);
    let (store_key, match_keys) = grouping_keys_of(
        &raw_node_key,
        &former_raw_keys,
        encryption_secret,
        project_id,
        &subject.title,
        rec_extra.is_private,
    );

    // Lock on the canonical Node grouping key (`match_keys.first()`), never on a former one.
    let lock_key = match_keys.first().unwrap_or(&store_key).clone();
    let states = load_state_definitions(pool, meta.state_table, project_id).await?;
    let now = Utc::now();

    // 6. The group's lock (its canonical key), then those of the episodes the record may join or
    //    reopen, so grouping waits for `domain_jobs` auto-resolution, and it for grouping.
    locks
        .take_more(episode_grouping_lock(
            meta.ep_table,
            project_id,
            rule.id,
            &lock_key,
        ))
        .await;

    let window = rule
        .enable_time_window
        .then(|| Duration::minutes(rule.time_window_minutes.max(1)));
    let reopen_cutoff = (rule.enable_reopen_window && rule.reopen_window_minutes > 0)
        .then(|| now - Duration::minutes(rule.reopen_window_minutes));
    let candidate_ids = find_candidate_episode_ids(
        pool,
        meta,
        PgEpisodeCandidateQuery {
            project_id,
            rule_id: rule.id,
            match_keys: &match_keys,
            states: &states,
            window_cutoff: window.map(|window| now - window),
            reopen_cutoff,
            connected_services: &places.connected_services,
        },
    )
    .await?;
    for candidate_ep_id in &candidate_ids {
        locks
            .take_more(episode_membership_lock(meta.ep_table, *candidate_ep_id))
            .await;
    }

    // Whether an episode it opens is private, which it is from the start.
    let privacy_rules = if options.may_open_episode {
        PrivacyRules::read(pool, meta.rules_about_it, project_id, None).await
    } else {
        Ok(None)
    };

    let mut tx = pool.begin().await.map_err(pg_err("grouping"))?;

    // Re-check single-episode holding inside the locked transaction.
    if let Some(holding) =
        find_holding_episode_if_limited_in_tx(&mut tx, meta, project_id, record_id).await?
    {
        let _ = tx.rollback().await;
        locks.release().await;
        return Ok((holding, false));
    }

    // 6a. The open / reopenable episode as it is now that its lock is held (resolved judged by
    //     state order, never raw flag alone).
    let (active_ep, reopen_ep) = read_pg_episode_candidates_in_tx(
        &mut tx,
        meta,
        &candidate_ids,
        &states,
        reopen_cutoff,
        now,
    )
    .await?;

    if let Some(candidate) = active_ep {
        let ep_id = candidate.0;
        let (added, flapping) = attach_candidate_and_eval_flapping_in_tx(
            &mut tx,
            meta,
            CandidateMemberAttach {
                kind,
                project_id,
                record_id,
                rule,
                now,
            },
            candidate,
        )
        .await?;
        let post = queue_members_added_post_in_tx(&mut tx, meta, project_id, ep_id, &added).await?;
        tx.commit().await.map_err(pg_err("grouping"))?;
        locks.release().await;
        announce_members(service, pool, meta, project_id, &added, post).await;
        tell_flapping(service, project_id, ep_id, rule, flapping).await;
        // An episode that could not be raised pages for less than it holds: the record pages for
        // itself then, and its create goes on until the episode is raised.
        if !added.is_empty() {
            raise_to_severity_of(service, pool, meta, (project_id, ep_id), record_id).await?;
        }
        let suppress = rule.suppress_alert_notifications && !added.is_empty();
        return Ok((
            GroupingOutcome::AddedToExistingEpisode {
                episode_id: ep_id.to_string(),
                rule_id: rule.id.to_string(),
            },
            suppress,
        ));
    }

    // 6a.5. No open episode to join and this record may not open or reopen one
    //       (`StartingStage::Acknowledged`, `GroupingOptions.mayOpenEpisode === false`).
    if !options.may_open_episode {
        let outcome =
            handle_cannot_open_episode_in_tx(&mut tx, meta, record_id, rule, &raw_node_key).await?;
        tx.commit().await.map_err(pg_err("grouping"))?;
        locks.release().await;
        return Ok((outcome, false));
    }

    // 6b. Reopen recently resolved matching episode if within reopenWindowMinutes: the record goes
    //     in first, under the lock, and the episode is reopened while the lock stays held, so
    //     no episode is left resolved with an active member or raced by auto-resolve (#13596).
    if let Some(candidate) = reopen_ep {
        let ep_id = candidate.0;
        let (added, flapping) = attach_candidate_and_eval_flapping_in_tx(
            &mut tx,
            meta,
            CandidateMemberAttach {
                kind,
                project_id,
                record_id,
                rule,
                now,
            },
            candidate,
        )
        .await?;

        let post = queue_members_added_post_in_tx(&mut tx, meta, project_id, ep_id, &added).await?;
        tx.commit().await.map_err(pg_err("grouping"))?;
        let created_state_id = states
            .iter()
            .find(|s| s.is_created_state)
            .and_then(|s| Uuid::parse_str(&s.id).ok());
        // Already in it, the record reopens nothing (`addIncidentToEpisode` refused).
        let is_open = match created_state_id {
            Some(created_state_id) if !added.is_empty() => {
                reopen_episode(
                    service,
                    pool,
                    meta,
                    project_id,
                    ep_id,
                    created_state_id,
                    !flapping.is_flapping,
                )
                .await
            }
            _ => false,
        };
        locks.release().await;
        announce_members(service, pool, meta, project_id, &added, post).await;
        tell_flapping(service, project_id, ep_id, rule, flapping).await;
        // Before its policies run again: which of them do follows its severity.
        if !added.is_empty() {
            raise_to_severity_of(service, pool, meta, (project_id, ep_id), record_id).await?;
        }
        // An alert whose episode could not be reopened notifies people itself: the episode is
        // resolved, and nobody hears of it.
        return Ok((
            GroupingOutcome::ReopenedEpisode {
                episode_id: ep_id.to_string(),
                rule_id: rule.id.to_string(),
                is_flapping: flapping.is_flapping,
            },
            rule.suppress_alert_notifications && is_open,
        ));
    }

    // 6c. DB-backed waiting buffer when minimumCount > 1 (`groupingWaitKey`).
    let waiting = collect_pg_waiting_buffer_in_tx(
        &mut tx,
        meta,
        PgWaitingBufferInput {
            project_id,
            record_id,
            rule,
            raw_grouping_key: &raw_node_key,
            former_raw_keys: &former_raw_keys,
            subject: &subject,
            rec_extra: &rec_extra,
            states: &states,
            window,
            now,
            connected_services: &places.connected_services,
        },
    )
    .await?;
    let batch = match waiting {
        PgWaitingBufferResult::Waiting(outcome) => {
            tx.commit().await.map_err(pg_err("grouping"))?;
            locks.release().await;
            // Never suppress individual paging/notifications while an alert waits in the
            // grouping buffer (`AlertGroupingEngineService.ts:1084-1100`, `A4-T2-02`).
            return Ok((outcome, false));
        }
        PgWaitingBufferResult::Ready(batch) => batch,
    };

    // 6d. Allocate episode number & create new episode with all rule settings.
    let input = CreatePgEpisodeInput {
        kind,
        project_id,
        record_id,
        rule,
        store_key: &store_key,
        subject: &subject,
        rec_extra: &rec_extra,
        states: &states,
        batch,
        privacy_rules,
        now,
    };
    let opened = open_episode(service, pool, meta, tx, locks, &raw_node_key, input).await;
    opened.map_err(|error| GroupingFailure::not_opened(rule.name.as_deref(), error))
}

/// Opens an episode for the records of `input`, and ends their grouping: writes what `tx` holds,
/// and gives back `locks`. No episode is there when it fails.
async fn open_episode(
    service: &PgService,
    pool: &PgPool,
    meta: PgEpisodeMeta,
    mut tx: sqlx::Transaction<'_, sqlx::Postgres>,
    locks: RuleLocks,
    raw_node_key: &str,
    input: CreatePgEpisodeInput<'_>,
) -> Result<(GroupingOutcome, bool), DomainError> {
    let CreatePgEpisodeInput {
        kind,
        project_id,
        rule,
        subject,
        rec_extra,
        ..
    } = input;
    let OpenedEpisode {
        id: new_episode_id,
        handed_over,
        privacy,
        added,
        member_count,
    } = create_pg_episode_in_tx(&mut tx, meta, input).await?;

    // As Node's create of the episode: its first state, the rule's Episode Owners, its entry, its
    // label, owner and on-call rules and its channels, through its hooks; then its records. Its
    // follow-up job is queued with it, and goes on with them should this server stop.
    let created_entry = created_by_rule_entry(
        kind,
        rule,
        raw_node_key,
        &subject.title,
        rec_extra.is_private,
    );
    let mut create_by = CreateBy::new(PgRow::new(), InteractionProps::root());
    create_by.misc_data_props = handed_over.misc_data_props(&created_entry);
    privacy.hand_on(&mut create_by.misc_data_props);
    let episode = WorkspaceRecord::new(
        project_id.to_string(),
        meta.ep_type,
        new_episode_id.to_string(),
    );
    let follow_up = record_follow_up::job_of_create(&episode, &create_by, Value::Null);
    if let Some(job) = &follow_up {
        job.queue_on(&mut tx).await.map_err(pg_err("grouping"))?;
    }
    let post =
        queue_members_added_post_in_tx(&mut tx, meta, project_id, new_episode_id, &added).await?;

    tx.commit().await.map_err(pg_err("grouping"))?;
    locks.release().await;

    let is_announced = announce(service, meta.ep_table, new_episode_id, create_by).await;
    if let (false, Some(job)) = (is_announced, &follow_up) {
        // Its on-call policies did not start: its job starts them now.
        if let Err(error) = job.let_go(pool).await {
            tracing::warn!(
                episode_id = %new_episode_id,
                error = %error,
                "what the create of an episode did not come to is done in less than a minute"
            );
        }
    }
    announce_members(service, pool, meta, project_id, &added, post).await;

    Ok((
        GroupingOutcome::CreatedEpisode {
            episode_id: new_episode_id.to_string(),
            rule_id: rule.id.to_string(),
            member_count,
        },
        rule.suppress_alert_notifications,
    ))
}

/// What is left of grouping a record that a rule has put in an episode already, when its create
/// goes on after its server stopped: the episode is raised to its severity and, when it was
/// resolved before the record joined it and still is, reopened. None for a record that no rule has
/// put in one.
async fn finish_grouping(
    service: &PgService,
    pool: &PgPool,
    meta: PgEpisodeMeta,
    project_id: Uuid,
    record_id: Uuid,
    locks: &mut RuleLocks,
) -> Result<Option<(GroupingOutcome, bool)>, DomainError> {
    let joined: Option<(Uuid, Uuid, DateTime<Utc>)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"SELECT m."{ep_col}", m."matchedRuleId", m."addedAt"
           FROM "{member_table}" m
           JOIN "{ep_table}" e ON e."_id" = m."{ep_col}" AND e."deletedAt" IS NULL
           WHERE m."{rec_col}" = $1 AND m."projectId" = $2 AND m."deletedAt" IS NULL
             AND m."matchedRuleId" IS NOT NULL
           ORDER BY m."addedAt" ASC, m."createdAt" ASC
           LIMIT 1"#,
        ep_col = meta.ep_col,
        member_table = meta.member_table,
        ep_table = meta.ep_table,
        rec_col = meta.rec_col,
    )))
    .bind(record_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(pg_err("grouping"))?;
    let Some((ep_id, rule_id, added_at)) = joined else {
        return Ok(None);
    };
    locks
        .take_more(episode_membership_lock(meta.ep_table, ep_id))
        .await;
    let is_flapping = match meta.kind {
        EpisodeKind::Incident => "FALSE",
        EpisodeKind::Alert => r#"COALESCE("isFlapping", FALSE)"#,
    };
    let (state_id, member_count, is_opened_with_it, was_resolved_before, is_flapping): (
        Option<Uuid>,
        i32,
        bool,
        bool,
        bool,
    ) = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"SELECT "{state_col}", COALESCE("{count_col}", 1), "createdAt" = $2,
                  COALESCE("resolvedAt" <= $2, TRUE), {is_flapping}
           FROM "{ep_table}"
           WHERE "_id" = $1"#,
        state_col = meta.ep_state_col,
        count_col = meta.ep_count_col,
        ep_table = meta.ep_table,
    )))
    .bind(ep_id)
    .bind(added_at)
    .fetch_one(pool)
    .await
    .map_err(pg_err("grouping"))?;

    let (episode_id, rule_id) = (ep_id.to_string(), rule_id.to_string());
    let mut is_left_resolved = false;
    let outcome = if is_opened_with_it {
        GroupingOutcome::CreatedEpisode {
            episode_id,
            rule_id,
            member_count: usize::try_from(member_count).unwrap_or(1),
        }
    } else {
        raise_to_severity_of(service, pool, meta, (project_id, ep_id), record_id).await?;
        let states = load_state_definitions(pool, meta.state_table, project_id).await?;
        let is_resolved =
            state_id.is_some_and(|state_id| is_resolved_among(&states, &state_id.to_string()));
        let created_state_id = states
            .iter()
            .find(|state| state.is_created_state)
            .and_then(|state| Uuid::parse_str(&state.id).ok());
        match created_state_id {
            Some(created_state_id) if is_resolved && was_resolved_before => {
                is_left_resolved = !reopen_episode(
                    service,
                    pool,
                    meta,
                    project_id,
                    ep_id,
                    created_state_id,
                    !is_flapping,
                )
                .await;
                GroupingOutcome::ReopenedEpisode {
                    episode_id,
                    rule_id,
                    is_flapping,
                }
            }
            _ => GroupingOutcome::AddedToExistingEpisode {
                episode_id,
                rule_id,
            },
        }
    };
    let suppress = meta.kind == EpisodeKind::Alert
        && !is_left_resolved
        && is_paged_by_episode(pool, project_id, record_id).await?;
    Ok(Some((outcome, suppress)))
}

/// An episode a record may go in: its id, and the templates of its title and description.
type EpisodeCandidate = (Uuid, Option<String>, Option<String>);

struct CandidateMemberAttach<'a> {
    kind: EpisodeKind,
    project_id: Uuid,
    record_id: Uuid,
    rule: &'a PgGroupingRule,
    now: DateTime<Utc>,
}

async fn attach_candidate_and_eval_flapping_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    meta: PgEpisodeMeta,
    input: CandidateMemberAttach<'_>,
    candidate: EpisodeCandidate,
) -> Result<(AddedMembers, EpisodeFlapping), DomainError> {
    let (ep_id, title_tpl, desc_tpl) = candidate;
    let added = attach_members_in_tx(
        tx,
        meta,
        AttachMembersParams {
            project_id: input.project_id,
            episode_id: ep_id,
            record_ids: &[input.record_id],
            title_template: title_tpl.as_deref(),
            desc_template: desc_tpl.as_deref(),
            now: input.now,
            added_by: MembersAddedBy {
                rule_id: input.rule.id,
                are_owners_told: false,
            },
        },
    )
    .await?;
    // An alert episode that flaps, or starts to with this alert, is reopened without telling
    // its owners again (`shouldDampenReopenNotification`).
    let flapping = if input.kind == EpisodeKind::Alert && input.rule.enable_flapping_detection {
        evaluate_pg_alert_flapping_in_tx(tx, ep_id, input.rule, input.now).await?
    } else {
        EpisodeFlapping::default()
    };
    Ok((added, flapping))
}

struct PgGroupingBatch {
    records: Vec<Uuid>,
    severities: Vec<Option<Uuid>>,
    any_private: bool,
    first_title: String,
    first_desc: Option<String>,
}

enum PgWaitingBufferResult {
    Waiting(GroupingOutcome),
    Ready(PgGroupingBatch),
}

struct PgEpisodeCandidateQuery<'a> {
    project_id: Uuid,
    rule_id: Uuid,
    match_keys: &'a [String],
    states: &'a [StateDefinition],
    window_cutoff: Option<DateTime<Utc>>,
    reopen_cutoff: Option<DateTime<Utc>>,
    connected_services: &'a HashSet<Uuid>,
}

/// The states a record or an episode is over in.
fn resolved_state_ids(states: &[StateDefinition]) -> Vec<Uuid> {
    states
        .iter()
        .filter(|state| is_resolved_among(states, &state.id))
        .filter_map(|state| Uuid::parse_str(&state.id).ok())
        .collect()
}

/// The episodes of the rule and the record's group it may go in: the open one that took a record
/// last (`findMatchingActiveEpisode`), and the one resolved last within the reopen window
/// (`findRecentlyResolvedEpisode`). Every record on a service has the same key, so for one of
/// these it is the first of all of them that holds a record on a connected service.
async fn find_candidate_episode_ids(
    pool: &PgPool,
    meta: PgEpisodeMeta,
    query: PgEpisodeCandidateQuery<'_>,
) -> Result<Vec<Uuid>, DomainError> {
    let resolved_state_ids = resolved_state_ids(query.states);
    let is_resolved = format!(
        r#"("resolvedAt" IS NOT NULL OR COALESCE("{}" = ANY($4::uuid[]), FALSE))"#,
        meta.ep_state_col
    );
    let last_activity = format!(r#"COALESCE("{}", "createdAt")"#, meta.ep_last_added_col);
    let resolved_at = format!(r#"COALESCE("resolvedAt", {last_activity})"#);
    let mut searches = vec![(
        format!("NOT {is_resolved}"),
        last_activity,
        query.window_cutoff,
    )];
    if query.reopen_cutoff.is_some() {
        searches.push((is_resolved, resolved_at, query.reopen_cutoff));
    }
    let connected_services: Vec<Uuid> = query.connected_services.iter().copied().collect();
    let holds_a_connected_record = holds_a_record_on(meta, "$6::uuid[]");

    let mut candidates = Vec::with_capacity(searches.len());
    for (condition, moment, cutoff) in searches {
        // The inner select puts the episodes in order, so that the search through their records
        // ends with the first that holds one on a connected service.
        let found: Option<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT episode."_id"
               FROM (
                   SELECT "_id", {moment} AS "moment", "createdAt"
                   FROM "{ep_table}"
                   WHERE "projectId" = $1
                     AND "{rule_col}" = $2
                     AND "groupingKey" = ANY($3::text[])
                     AND "deletedAt" IS NULL
                     AND {condition}
                     AND ($5::timestamptz IS NULL OR {moment} >= $5)
                   ORDER BY {moment} DESC, "createdAt" DESC
               ) episode
               WHERE cardinality($6::uuid[]) = 0 OR {holds_a_connected_record}
               ORDER BY episode."moment" DESC, episode."createdAt" DESC
               LIMIT 1"#,
            ep_table = meta.ep_table,
            rule_col = meta.ep_rule_col,
        )))
        .bind(query.project_id)
        .bind(query.rule_id)
        .bind(query.match_keys)
        .bind(&resolved_state_ids)
        .bind(cutoff)
        .bind(&connected_services)
        .fetch_optional(pool)
        .await
        .map_err(pg_err("grouping"))?;
        candidates.extend(found);
    }
    Ok(candidates)
}

async fn find_holding_episode_if_limited(
    pool: &PgPool,
    meta: PgEpisodeMeta,
    project_id: Uuid,
    record_id: Uuid,
) -> Result<Option<GroupingOutcome>, DomainError> {
    let limit_one: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT COALESCE("{}", FALSE) FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        meta.limit_one_col
    )))
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(pg_err("grouping"))?
    .unwrap_or(false);

    if !limit_one {
        return Ok(None);
    }

    let holding: Option<(Uuid, Option<Uuid>)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"SELECT e."_id", e."{rule_col}"
           FROM "{member_table}" m
           JOIN "{ep_table}" e ON e."_id" = m."{ep_col}" AND e."deletedAt" IS NULL
           WHERE m."{rec_col}" = $1
             AND m."deletedAt" IS NULL
           ORDER BY m."addedAt" ASC, m."createdAt" ASC
           LIMIT 1"#,
        rule_col = meta.ep_rule_col,
        member_table = meta.member_table,
        ep_table = meta.ep_table,
        ep_col = meta.ep_col,
        rec_col = meta.rec_col,
    )))
    .bind(record_id)
    .fetch_optional(pool)
    .await
    .map_err(pg_err("grouping"))?;

    Ok(holding.map(
        |(ep_id, existing_rule_id)| GroupingOutcome::AddedToExistingEpisode {
            episode_id: ep_id.to_string(),
            rule_id: existing_rule_id.map(|u| u.to_string()).unwrap_or_default(),
        },
    ))
}

async fn find_holding_episode_if_limited_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    meta: PgEpisodeMeta,
    project_id: Uuid,
    record_id: Uuid,
) -> Result<Option<GroupingOutcome>, DomainError> {
    let limit_one: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT COALESCE("{}", FALSE) FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        meta.limit_one_col
    )))
    .bind(project_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(pg_err("grouping"))?
    .unwrap_or(false);

    if !limit_one {
        return Ok(None);
    }

    let holding: Option<(Uuid, Option<Uuid>)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"SELECT e."_id", e."{rule_col}"
           FROM "{member_table}" m
           JOIN "{ep_table}" e ON e."_id" = m."{ep_col}" AND e."deletedAt" IS NULL
           WHERE m."{rec_col}" = $1
             AND m."deletedAt" IS NULL
           ORDER BY m."addedAt" ASC, m."createdAt" ASC
           LIMIT 1"#,
        rule_col = meta.ep_rule_col,
        member_table = meta.member_table,
        ep_table = meta.ep_table,
        ep_col = meta.ep_col,
        rec_col = meta.rec_col,
    )))
    .bind(record_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(pg_err("grouping"))?;

    Ok(holding.map(
        |(ep_id, existing_rule_id)| GroupingOutcome::AddedToExistingEpisode {
            episode_id: ep_id.to_string(),
            rule_id: existing_rule_id.map(|u| u.to_string()).unwrap_or_default(),
        },
    ))
}

/// The first of `candidate_ids` that is open, and the first that is resolved and may be reopened.
async fn read_pg_episode_candidates_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    meta: PgEpisodeMeta,
    candidate_ids: &[Uuid],
    states: &[StateDefinition],
    reopen_cutoff: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> Result<(Option<EpisodeCandidate>, Option<EpisodeCandidate>), DomainError> {
    let mut active_ep: Option<EpisodeCandidate> = None;
    let mut reopen_ep: Option<EpisodeCandidate> = None;
    if candidate_ids.is_empty() {
        return Ok((active_ep, reopen_ep));
    }
    let candidates = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT "_id", "{state_col}" AS "stateId",
                  COALESCE("{last_col}", "createdAt") AS "lastActivity",
                  "resolvedAt", "titleTemplate", "descriptionTemplate"
           FROM "{ep_table}"
           WHERE "_id" = ANY($1) AND "deletedAt" IS NULL
           ORDER BY array_position($1, "_id")"#,
        state_col = meta.ep_state_col,
        last_col = meta.ep_last_added_col,
        ep_table = meta.ep_table,
    )))
    .bind(candidate_ids)
    .fetch_all(&mut **tx)
    .await
    .map_err(pg_err("grouping"))?;

    for row in &candidates {
        let ep_id: Uuid = row.try_get("_id").map_err(pg_err("grouping"))?;
        let ep_state_id: Option<Uuid> = row.try_get("stateId").ok().flatten();
        let last_activity: DateTime<Utc> = row.try_get("lastActivity").unwrap_or(now);
        let resolved_at: Option<DateTime<Utc>> = row.try_get("resolvedAt").ok().flatten();
        let title_tpl: Option<String> = row.try_get("titleTemplate").ok().flatten();
        let desc_tpl: Option<String> = row.try_get("descriptionTemplate").ok().flatten();

        let is_resolved = resolved_at.is_some()
            || ep_state_id.is_some_and(|sid| is_resolved_among(states, &sid.to_string()));

        if !is_resolved {
            if active_ep.is_none() {
                active_ep = Some((ep_id, title_tpl, desc_tpl));
            }
        } else if reopen_ep.is_none()
            && reopen_cutoff.is_some_and(|cutoff| resolved_at.unwrap_or(last_activity) >= cutoff)
        {
            reopen_ep = Some((ep_id, title_tpl, desc_tpl));
        }
    }

    Ok((active_ep, reopen_ep))
}

/// A record waiting for its group's episode: its id, title, description, severity, whether it is
/// private, and when it came.
type WaitingRecord = (
    Uuid,
    Option<String>,
    Option<String>,
    Option<Uuid>,
    bool,
    DateTime<Utc>,
);

struct PgWaitingBufferInput<'a> {
    project_id: Uuid,
    record_id: Uuid,
    rule: &'a PgGroupingRule,
    raw_grouping_key: &'a str,
    former_raw_keys: &'a [String],
    subject: &'a RuleSubject,
    rec_extra: &'a PgRecordGroupingExtra,
    states: &'a [StateDefinition],
    /// How long after another a record may come, for a rule that asks.
    window: Option<Duration>,
    now: DateTime<Utc>,
    connected_services: &'a HashSet<Uuid>,
}

/// Handles a record that matched a rule with no open episode to join when
/// `options.may_open_episode == false` (Node `AlertGroupingEngineService.ts:920-927`,
/// `IncidentGroupingEngineService.ts:921-928`): if the rule waits for multiple records,
/// stamp `groupingWaitKey` so a later open record counts it; never open or reopen an episode.
async fn handle_cannot_open_episode_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    meta: PgEpisodeMeta,
    record_id: Uuid,
    rule: &PgGroupingRule,
    raw_grouping_key: &str,
) -> Result<GroupingOutcome, DomainError> {
    let min_count = if rule.enable_minimum_count {
        rule.minimum_count.max(1)
    } else {
        1
    };
    if min_count > 1 {
        let wait_key = EpisodeGroupingKey::wait_key(&rule.id.to_string(), raw_grouping_key);
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "{rec_table}"
               SET "groupingWaitKey" = $2, "updatedAt" = NOW(), "version" = "version" + 1
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            rec_table = meta.rec_table,
        )))
        .bind(record_id)
        .bind(&wait_key)
        .execute(&mut **tx)
        .await
        .map_err(pg_err("grouping"))?;
        return Ok(GroupingOutcome::WaitingForMinimumCount {
            rule_id: rule.id.to_string(),
            buffered_count: 1,
            minimum_count: min_count,
        });
    }
    Ok(GroupingOutcome::NoRuleMatched)
}

async fn collect_pg_waiting_buffer_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    meta: PgEpisodeMeta,
    input: PgWaitingBufferInput<'_>,
) -> Result<PgWaitingBufferResult, DomainError> {
    let PgWaitingBufferInput {
        project_id,
        record_id,
        rule,
        raw_grouping_key,
        former_raw_keys,
        subject,
        rec_extra,
        states,
        window,
        now,
        connected_services,
    } = input;
    let min_count = if rule.enable_minimum_count {
        rule.minimum_count.max(1)
    } else {
        1
    };

    if min_count <= 1 {
        return Ok(PgWaitingBufferResult::Ready(PgGroupingBatch {
            records: vec![record_id],
            severities: vec![rec_extra.severity_id],
            any_private: rec_extra.is_private,
            first_title: subject.title.clone(),
            first_desc: rec_extra.description.clone(),
        }));
    }

    let rule_id = rule.id.to_string();
    let wait_key = EpisodeGroupingKey::wait_key(&rule_id, raw_grouping_key);
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"UPDATE "{rec_table}"
           SET "groupingWaitKey" = $2, "updatedAt" = NOW(), "version" = "version" + 1
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        rec_table = meta.rec_table,
    )))
    .bind(record_id)
    .bind(&wait_key)
    .execute(&mut **tx)
    .await
    .map_err(pg_err("grouping"))?;

    let mut wait_keys = vec![wait_key];
    wait_keys.extend(
        former_raw_keys
            .iter()
            .map(|key| EpisodeGroupingKey::wait_key(&rule_id, key)),
    );
    // The others that wait, the newest first: one that is resolved is over and waits no more.
    let mut waiting_rows: Vec<WaitingRecord> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"SELECT "_id", "title", "description", "{sev_col}", COALESCE("isPrivate", FALSE),
                  "createdAt"
           FROM "{rec_table}"
           WHERE "projectId" = $1
             AND "groupingWaitKey" = ANY($2::text[])
             AND "{ep_col}" IS NULL
             AND "deletedAt" IS NULL
             AND "_id" <> $3
             AND NOT COALESCE("{state_col}" = ANY($4::uuid[]), FALSE)
           ORDER BY "createdAt" DESC, "_id" DESC"#,
        sev_col = meta.sev_col,
        rec_table = meta.rec_table,
        ep_col = meta.ep_col,
        state_col = meta.ep_state_col,
    )))
    .bind(project_id)
    .bind(&wait_keys)
    .bind(record_id)
    .bind(resolved_state_ids(states))
    .fetch_all(&mut **tx)
    .await
    .map_err(pg_err("grouping"))?;
    if !connected_services.is_empty() {
        // Every record on a service waits under the same key: only those on a connected service
        // wait with this one.
        let ids: Vec<Uuid> = waiting_rows.iter().map(|row| row.0).collect();
        let services = read_services_of_records(&mut **tx, meta, project_id, &ids).await?;
        waiting_rows.retain(|(id, ..)| {
            services
                .get(id)
                .is_some_and(|on| !on.is_disjoint(connected_services))
        });
    }
    if let Some(window) = window {
        // Each came within the window of the one after it, the newest within it of this one: a
        // longer gap leaves out all before it.
        let mut next = now;
        let together = waiting_rows.iter().take_while(|(.., came)| {
            let gap = next - *came;
            next = *came;
            gap <= window
        });
        let together = together.count();
        waiting_rows.truncate(together);
    }

    let count = waiting_rows.len() + 1;
    if count < min_count {
        return Ok(PgWaitingBufferResult::Waiting(
            GroupingOutcome::WaitingForMinimumCount {
                rule_id: rule.id.to_string(),
                buffered_count: count,
                minimum_count: min_count,
            },
        ));
    }

    let mut records = Vec::with_capacity(count);
    let mut severities = Vec::with_capacity(count);
    let mut any_private = rec_extra.is_private;
    let mut first_title = subject.title.clone();
    let mut first_desc = rec_extra.description.clone();
    for (idx, (id, title, description, severity_id, is_private, _)) in
        waiting_rows.into_iter().rev().enumerate()
    {
        any_private = any_private || is_private;
        if idx == 0 {
            first_title = title.unwrap_or_else(|| subject.title.clone());
            first_desc = description;
        }
        records.push(id);
        severities.push(severity_id);
    }
    records.push(record_id);
    severities.push(rec_extra.severity_id);

    Ok(PgWaitingBufferResult::Ready(PgGroupingBatch {
        records,
        severities,
        any_private,
        first_title,
        first_desc,
    }))
}

struct CreatePgEpisodeInput<'a> {
    kind: EpisodeKind,
    project_id: Uuid,
    record_id: Uuid,
    rule: &'a PgGroupingRule,
    store_key: &'a str,
    subject: &'a RuleSubject,
    rec_extra: &'a PgRecordGroupingExtra,
    states: &'a [StateDefinition],
    batch: PgGroupingBatch,
    /// The project's privacy rules about its episodes, none when it has none.
    privacy_rules: Result<Option<PrivacyRules>, DomainError>,
    now: DateTime<Utc>,
}

/// An episode as the engine wrote it, and what its create goes on with.
struct OpenedEpisode {
    id: Uuid,
    handed_over: RuleHandOver,
    privacy: PrivacyOfNew,
    /// The records that are in it now.
    added: AddedMembers,
    member_count: usize,
}

async fn create_pg_episode_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    meta: PgEpisodeMeta,
    input: CreatePgEpisodeInput<'_>,
) -> Result<OpenedEpisode, DomainError> {
    let CreatePgEpisodeInput {
        kind,
        project_id,
        record_id,
        rule,
        store_key,
        subject,
        rec_extra,
        states,
        batch,
        privacy_rules,
        now,
    } = input;
    let num_row = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"UPDATE "Project"
           SET "{counter}" = GREATEST(COALESCE("{counter}", 0) + 1, COALESCE("{start_at}", 0))
           WHERE "_id" = $1
           RETURNING "{counter}" AS "counter", "{prefix}" AS "prefix""#,
        counter = meta.counter_col,
        start_at = meta.starts_at_col,
        prefix = meta.prefix_col,
    )))
    .bind(project_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(pg_err("grouping"))?;
    let ep_num: i32 = num_row.try_get("counter").map_err(pg_err("grouping"))?;
    let ep_prefix: Option<String> = num_row
        .try_get::<Option<String>, _>("prefix")
        .ok()
        .flatten()
        .filter(|s| !s.is_empty());
    let ep_num_with_prefix =
        NumberPrefixUtil::format_number(ep_prefix.as_deref(), i64::from(ep_num));

    let created_state_id = states
        .iter()
        .find(|s| s.is_created_state)
        .and_then(|s| Uuid::parse_str(&s.id).ok())
        .ok_or_else(|| DomainError::BadData(meta.no_created_state_message.to_string()))?;

    let highest_sev = highest_severity_in_tx(tx, meta.sev_table, &batch.severities).await?;

    let template_rec = GroupableRecord {
        id: record_id.to_string(),
        project_id: project_id.to_string(),
        kind,
        title: batch.first_title.clone(),
        description: batch.first_desc.clone(),
        is_private: batch.any_private,
        monitor_id: subject.monitors.first().map(|m| m.id.to_string()),
        monitor_name: rec_extra.monitor_name.clone(),
        severity_id: rec_extra.severity_id.map(|u| u.to_string()),
        severity_name: rec_extra.severity_name.clone(),
        label_ids: subject.label_ids.iter().map(Uuid::to_string).collect(),
        service_ids: subject.service_ids.iter().map(Uuid::to_string).collect(),
        affected_resource_id: None,
        series_fingerprint: rec_extra.series_fingerprint.clone(),
        created_at: now,
    };

    let member_count = batch.records.len();
    let (title_template, ep_title) = if batch.any_private {
        (None, format!("Episode {ep_num_with_prefix}"))
    } else if let Some(raw_tpl) = rule
        .episode_title_template
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let prepared = EpisodeTemplateVariables::prepare_template(raw_tpl, &template_rec);
        let rendered = EpisodeTemplateVariables::render_with_count(&prepared, kind, member_count);
        let final_title = if rendered.is_empty() {
            EpisodeTemplateVariables::fit_episode_title(&batch.first_title)
        } else {
            EpisodeTemplateVariables::fit_episode_title(&rendered)
        };
        (Some(prepared), final_title)
    } else {
        (
            None,
            EpisodeTemplateVariables::fit_episode_title(&batch.first_title),
        )
    };

    let (desc_template, ep_desc) = if batch.any_private {
        (None, None)
    } else if let Some(raw_tpl) = rule
        .episode_description_template
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let prepared = EpisodeTemplateVariables::prepare_template(raw_tpl, &template_rec);
        let rendered = EpisodeTemplateVariables::render_with_count(&prepared, kind, member_count);
        (Some(prepared), Some(rendered))
    } else {
        (None, batch.first_desc.clone())
    };

    let new_episode_id = Uuid::new_v4();
    let count_i32 = i32::try_from(member_count).unwrap_or(1);
    let handed_over = RuleHandOver::read(tx, project_id, rule).await?;
    let privacy = if batch.any_private {
        // Private already, it asks none.
        PrivacyOfNew::Rules(Vec::new())
    } else {
        let episode = RuleSubject {
            project_id,
            record_id: new_episode_id,
            title: ep_title.clone(),
            description: ep_desc.clone().unwrap_or_default(),
            severity_id: highest_sev,
            created_by_user_id: None,
            creator_team_ids: HashSet::new(),
            owning_team_ids: HashSet::new(),
            label_ids: handed_over.label_ids.iter().copied().collect(),
            monitors: Vec::new(),
            host_ids: Vec::new(),
            k8s_cluster_ids: Vec::new(),
            docker_host_ids: Vec::new(),
            podman_host_ids: Vec::new(),
            service_ids: Vec::new(),
        };
        let matching = |rules: Option<PrivacyRules>| rules.map(|rules| rules.matching(&episode));
        let names = privacy_rules.map(|rules| matching(rules).unwrap_or_default());
        PrivacyOfNew::of(names, project_id)
    };
    let is_private = batch.any_private || privacy.is_private();

    match kind {
        EpisodeKind::Incident => {
            let visible = rule.show_episode_on_status_page && !batch.any_private;
            let notif_status = if visible { "Pending" } else { "Skipped" };
            sqlx::query(
                r#"INSERT INTO "IncidentEpisode"
                   ("_id", "version", "projectId", "title", "description",
                    "titleTemplate", "descriptionTemplate",
                    "episodeNumber", "episodeNumberWithPrefix",
                    "currentIncidentStateId", "incidentSeverityId",
                    "incidentGroupingRuleId", "groupingKey",
                    "assignedToUserId", "assignedToTeamId",
                    "incidentCount", "lastIncidentAddedAt", "declaredAt",
                    "isManuallyCreated", "isPrivate", "isVisibleOnStatusPage",
                    "shouldStatusPageSubscribersBeNotifiedOnEpisodeCreated",
                    "subscriberNotificationStatusOnEpisodeCreated",
                    "isOwnerNotifiedOfEpisodeCreation", "isOnCallPolicyExecuted",
                    "createdByActorType", "createdAt", "updatedAt")
                   VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12,
                           $13, $14, $15, $16, $16, FALSE, $17, $18, $18, $19,
                           FALSE, FALSE, 'System', $16, $16)"#,
            )
            .bind(new_episode_id)
            .bind(project_id)
            .bind(&ep_title)
            .bind(&ep_desc)
            .bind(&title_template)
            .bind(&desc_template)
            .bind(ep_num)
            .bind(&ep_num_with_prefix)
            .bind(created_state_id)
            .bind(highest_sev)
            .bind(rule.id)
            .bind(store_key)
            .bind(handed_over.assignee_user_id)
            .bind(handed_over.assignee_team_id)
            .bind(count_i32)
            .bind(now)
            .bind(is_private)
            .bind(visible)
            .bind(notif_status)
            .execute(&mut **tx)
            .await
            .map_err(pg_err("grouping"))?;
        }
        EpisodeKind::Alert => {
            sqlx::query(
                r#"INSERT INTO "AlertEpisode"
                   ("_id", "version", "projectId", "title", "description",
                    "titleTemplate", "descriptionTemplate",
                    "episodeNumber", "episodeNumberWithPrefix",
                    "currentAlertStateId", "alertSeverityId",
                    "alertGroupingRuleId", "groupingKey",
                    "assignedToUserId", "assignedToTeamId",
                    "alertCount", "lastAlertAddedAt",
                    "isManuallyCreated", "isPrivate",
                    "isOwnerNotifiedOfEpisodeCreation", "isOnCallPolicyExecuted",
                    "isFlapping", "reopenCount",
                    "createdByActorType", "createdAt", "updatedAt")
                   VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12,
                           $13, $14, $15, $16, FALSE, $17, FALSE, FALSE, FALSE, 0,
                           'System', $16, $16)"#,
            )
            .bind(new_episode_id)
            .bind(project_id)
            .bind(&ep_title)
            .bind(&ep_desc)
            .bind(&title_template)
            .bind(&desc_template)
            .bind(ep_num)
            .bind(&ep_num_with_prefix)
            .bind(created_state_id)
            .bind(highest_sev)
            .bind(rule.id)
            .bind(store_key)
            .bind(handed_over.assignee_user_id)
            .bind(handed_over.assignee_team_id)
            .bind(count_i32)
            .bind(now)
            .bind(is_private)
            .execute(&mut **tx)
            .await
            .map_err(pg_err("grouping"))?;
        }
    }

    // The rule's episode labels and on-call policies, the project's own.
    copy_rule_relations_to_episode_in_tx(tx, kind, new_episode_id, &handed_over).await?;

    // Attach all records & clear groupingWaitKey.
    let added = attach_members_in_tx(
        tx,
        meta,
        AttachMembersParams {
            project_id,
            episode_id: new_episode_id,
            record_ids: &batch.records,
            title_template: title_template.as_deref(),
            desc_template: desc_template.as_deref(),
            now,
            // Its owners are told of the episode, not of each record it opened with.
            added_by: MembersAddedBy {
                rule_id: rule.id,
                are_owners_told: true,
            },
        },
    )
    .await?;

    Ok(OpenedEpisode {
        id: new_episode_id,
        handed_over,
        privacy,
        added,
        member_count,
    })
}

/// Runs Node-parity episode grouping against PostgreSQL for a newly created `Incident` or `Alert`
/// (`#14089`, `#14419` F7).
pub async fn group_record_in_postgres(
    service: &PgService,
    pool: &PgPool,
    encryption_secret: &str,
    kind: EpisodeKind,
    project_id: Uuid,
    record_id: Uuid,
) -> Result<GroupingOutcome, GroupingFailure> {
    let (outcome, _) = group_record_in_postgres_with_options(
        service,
        pool,
        encryption_secret,
        kind,
        project_id,
        record_id,
    )
    .await?;
    Ok(outcome)
}

#[derive(Debug, Clone, Copy)]
pub(super) struct PgEpisodeMeta {
    pub(super) kind: EpisodeKind,
    /// Which of a project's rules are about the episode.
    pub(super) rules_about_it: RuleRecordKind,
    /// The episode as its channels know it.
    pub(super) ep_type: WorkspaceEventType,
    pub(super) ep_table: &'static str,
    pub(super) member_table: &'static str,
    pub(super) rec_table: &'static str,
    pub(super) state_table: &'static str,
    /// What a project is told that has no state its episodes start in.
    pub(super) no_created_state_message: &'static str,
    pub(super) sev_table: &'static str,
    pub(super) ep_timeline_table: &'static str,
    pub(super) ep_col: &'static str,
    pub(super) rec_col: &'static str,
    pub(super) ep_state_col: &'static str,
    pub(super) sev_col: &'static str,
    pub(super) ep_rule_col: &'static str,
    pub(super) ep_count_col: &'static str,
    pub(super) ep_last_added_col: &'static str,
    pub(super) all_resolved_col: &'static str,
    pub(super) limit_one_col: &'static str,
    pub(super) counter_col: &'static str,
    pub(super) starts_at_col: &'static str,
    pub(super) prefix_col: &'static str,
}

impl PgEpisodeMeta {
    pub(super) const fn for_kind(kind: EpisodeKind) -> Self {
        match kind {
            EpisodeKind::Incident => Self {
                kind,
                rules_about_it: RuleRecordKind::IncidentEpisode,
                ep_type: WorkspaceEventType::IncidentEpisode,
                ep_table: "IncidentEpisode",
                member_table: "IncidentEpisodeMember",
                rec_table: "Incident",
                state_table: "IncidentState",
                no_created_state_message: NO_CREATED_INCIDENT_STATE_MESSAGE,
                sev_table: "IncidentSeverity",
                ep_timeline_table: "IncidentEpisodeStateTimeline",
                ep_col: "incidentEpisodeId",
                rec_col: "incidentId",
                ep_state_col: "currentIncidentStateId",
                sev_col: "incidentSeverityId",
                ep_rule_col: "incidentGroupingRuleId",
                ep_count_col: "incidentCount",
                ep_last_added_col: "lastIncidentAddedAt",
                all_resolved_col: "allIncidentsResolvedAt",
                limit_one_col: "limitIncidentsToOneEpisode",
                counter_col: "incidentEpisodeCounter",
                starts_at_col: "incidentEpisodeNumbersStartAt",
                prefix_col: "incidentEpisodeNumberPrefix",
            },
            EpisodeKind::Alert => Self {
                kind,
                rules_about_it: RuleRecordKind::AlertEpisode,
                ep_type: WorkspaceEventType::AlertEpisode,
                ep_table: "AlertEpisode",
                member_table: "AlertEpisodeMember",
                rec_table: "Alert",
                state_table: "AlertState",
                no_created_state_message: NO_CREATED_ALERT_STATE_MESSAGE,
                sev_table: "AlertSeverity",
                ep_timeline_table: "AlertEpisodeStateTimeline",
                ep_col: "alertEpisodeId",
                rec_col: "alertId",
                ep_state_col: "currentAlertStateId",
                sev_col: "alertSeverityId",
                ep_rule_col: "alertGroupingRuleId",
                ep_count_col: "alertCount",
                ep_last_added_col: "lastAlertAddedAt",
                all_resolved_col: "allAlertsResolvedAt",
                limit_one_col: "limitAlertsToOneEpisode",
                counter_col: "alertEpisodeCounter",
                starts_at_col: "alertEpisodeNumbersStartAt",
                prefix_col: "alertEpisodeNumberPrefix",
            },
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct PgGroupingRule {
    pub(super) id: Uuid,
    pub(super) name: Option<String>,
    pub(super) filter: LegacyRuleFilter,
    pub(super) group_by_monitor: bool,
    pub(super) group_by_severity: bool,
    pub(super) group_by_title: bool,
    pub(super) group_by_labels: bool,
    pub(super) group_by_monitor_labels: bool,
    pub(super) group_by_connected_services: bool,
    pub(super) group_by_affected_resource: bool,
    pub(super) group_by_series_fingerprint: bool,
    pub(super) enable_time_window: bool,
    pub(super) time_window_minutes: i64,
    /// The window as the rule stores it, which its episode's entry names.
    pub(super) time_window_minutes_stored: Option<i64>,
    pub(super) enable_minimum_count: bool,
    pub(super) minimum_count: usize,
    pub(super) enable_reopen_window: bool,
    pub(super) reopen_window_minutes: i64,
    pub(super) enable_flapping_detection: bool,
    pub(super) flapping_threshold: usize,
    pub(super) flapping_window_minutes: i64,
    pub(super) flapping_cooldown_minutes: i64,
    pub(super) episode_title_template: Option<String>,
    pub(super) episode_description_template: Option<String>,
    pub(super) default_assign_to_user_id: Option<Uuid>,
    pub(super) default_assign_to_team_id: Option<Uuid>,
    pub(super) suppress_alert_notifications: bool,
    pub(super) show_episode_on_status_page: bool,
    pub(super) episode_label_ids: Vec<Uuid>,
    pub(super) episode_owner_user_ids: Vec<Uuid>,
    pub(super) episode_owner_team_ids: Vec<Uuid>,
    pub(super) on_call_policy_ids: Vec<Uuid>,
}

#[derive(Debug, Clone)]
pub(super) struct PgRecordGroupingExtra {
    pub(super) description: Option<String>,
    pub(super) is_private: bool,
    pub(super) severity_id: Option<Uuid>,
    pub(super) severity_name: Option<String>,
    pub(super) monitor_name: Option<String>,
    pub(super) series_fingerprint: Option<String>,
}
