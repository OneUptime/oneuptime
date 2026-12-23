use super::*;
use crate::pg::pg_err;
use crate::rules::RuleSubject;
use crate::state::StateDefinition;

/// Runs Node-parity episode grouping against PostgreSQL for a newly created `Incident` or
/// `Alert`, returning `(outcome, suppress_record_notifications)` (`#14089`, `#14419` F7).
///
/// Supports:
/// - full structured `criteria` JSONB + legacy filters (severities, monitors, record labels,
///   monitor labels, title/description/monitor patterns, `monitorType`);
/// - Node-compatible grouping keys (omitting absent dimensions, separate record/monitor labels,
///   connected services, affected resource, series fingerprint fallback to monitor, private-title
///   HMAC) plus backward-compatible matching of legacy keys;
/// - cross-replica PostgreSQL advisory locking (`pg_advisory_xact_lock`);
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
}

impl Default for PgGroupingOptions {
    fn default() -> Self {
        Self {
            may_open_episode: true,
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
) -> Result<(GroupingOutcome, bool), DomainError> {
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
) -> Result<(GroupingOutcome, bool), DomainError> {
    let meta = PgEpisodeMeta::for_kind(kind);

    // 1. Acquire Level-0 per-record advisory lock before checking single-episode holding so
    //    concurrent grouping of the same record cannot violate `limit*ToOneEpisode`.
    let mut lock_guard =
        AdvisoryLockGuard::acquire(pool, &[record_grouping_lock_key(meta.rec_table, record_id)])
            .await
            .map_err(pg_err("grouping"))?;

    if let Some(holding) =
        find_holding_episode_if_limited(pool, meta, project_id, record_id).await?
    {
        lock_guard.release().await;
        return Ok((holding, false));
    }

    // 2. Load enabled rules with all criteria, flags, templates, and join-table relations.
    let rules = load_pg_grouping_rules(pool, kind, project_id).await?;
    if rules.is_empty() {
        lock_guard.release().await;
        return Ok((GroupingOutcome::NoRuleMatched, false));
    }

    // 3. Load full rule subject & extra grouping dimensions for the incoming record.
    let rule_kind = match kind {
        EpisodeKind::Incident => RuleRecordKind::Incident,
        EpisodeKind::Alert => RuleRecordKind::Alert,
    };
    let Some(subject) = load_rule_subject(pool, rule_kind, project_id, record_id).await? else {
        lock_guard.release().await;
        return Ok((GroupingOutcome::NoRuleMatched, false));
    };
    let Some(rec_extra) = load_pg_record_grouping_extra(pool, kind, project_id, record_id).await?
    else {
        lock_guard.release().await;
        return Ok((GroupingOutcome::NoRuleMatched, false));
    };

    // 4. Match first enabled rule by priority ASC.
    let mut matched: Option<&PgGroupingRule> = None;
    for rule in &rules {
        if matches_rule(pool, &rule.filter, &subject).await? {
            matched = Some(rule);
            break;
        }
    }
    let Some(rule) = matched else {
        lock_guard.release().await;
        return Ok((GroupingOutcome::NoRuleMatched, false));
    };

    // 5. Build Node-compatible grouping key + HMAC privacy keys (+ legacy compat key).
    let raw_node_key = build_node_raw_grouping_key(kind, rule, &subject, &rec_extra);
    let proj_lower = project_id.to_string().to_ascii_lowercase();
    let (store_key, mut match_keys) = EpisodeGroupingKey::keys_for_record(
        &raw_node_key,
        encryption_secret,
        &proj_lower,
        &subject.title,
        rec_extra.is_private,
    );
    let legacy_raw_key = build_legacy_compat_grouping_key(rule, &subject, &rec_extra);
    let (_, legacy_match_keys) = EpisodeGroupingKey::keys_for_record(
        &legacy_raw_key,
        encryption_secret,
        &proj_lower,
        &subject.title,
        rec_extra.is_private,
    );
    for lk in legacy_match_keys {
        if !match_keys.contains(&lk) {
            match_keys.push(lk);
        }
    }

    // Lock on the canonical Node grouping key (`match_keys.first()`), never the legacy fallback.
    let lock_key = match_keys.first().unwrap_or(&store_key).clone();
    let states = load_state_definitions(pool, meta.state_table, project_id).await?;
    let now = Utc::now();

    // 6. Escalate lock hierarchy: Level 1 (canonical grouping key), then Level 2 (candidate
    //    episode IDs) so grouping strictly serializes with `domain_jobs` auto-resolution.
    lock_guard
        .acquire_more(episode_grouping_lock_key(project_id, rule.id, &lock_key))
        .await
        .map_err(pg_err("grouping"))?;

    for candidate_ep_id in
        peek_candidate_episode_ids(pool, meta, project_id, rule.id, &match_keys).await?
    {
        lock_guard
            .acquire_more(episode_record_lock_key(meta.ep_table, candidate_ep_id))
            .await
            .map_err(pg_err("grouping"))?;
    }

    let mut tx = pool.begin().await.map_err(pg_err("grouping"))?;

    // Re-check single-episode holding inside the locked transaction.
    if let Some(holding) =
        find_holding_episode_if_limited_in_tx(&mut tx, meta, project_id, record_id).await?
    {
        let _ = tx.rollback().await;
        lock_guard.release().await;
        return Ok((holding, false));
    }

    let window_cutoff = rule
        .enable_time_window
        .then(|| now - Duration::minutes(rule.time_window_minutes.max(1)));

    // 6a. Find matching open / reopenable episode (resolved judged by state order, never raw flag alone).
    let (active_ep, reopen_ep) = find_pg_episode_candidates_in_tx(
        &mut tx,
        meta,
        PgEpisodeCandidateQuery {
            project_id,
            rule,
            match_keys: &match_keys,
            states: &states,
            window_cutoff,
            now,
        },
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
                rec_extra: &rec_extra,
                now,
            },
            candidate,
        )
        .await?;
        tx.commit().await.map_err(pg_err("grouping"))?;
        lock_guard.release().await;
        announce_members(service, pool, meta, project_id, ep_id, &added).await;
        tell_flapping(service, project_id, ep_id, rule, flapping).await;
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
        lock_guard.release().await;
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
                rec_extra: &rec_extra,
                now,
            },
            candidate,
        )
        .await?;

        tx.commit().await.map_err(pg_err("grouping"))?;
        let created_state_id = states
            .iter()
            .find(|s| s.is_created_state)
            .and_then(|s| Uuid::parse_str(&s.id).ok());
        // Already in it, the record reopens nothing (`addIncidentToEpisode` refused).
        if let (Some(created_state_id), false) = (created_state_id, added.is_empty()) {
            reopen_episode(
                service,
                pool,
                meta,
                project_id,
                ep_id,
                created_state_id,
                !flapping.is_flapping,
            )
            .await;
        }
        lock_guard.release().await;
        announce_members(service, pool, meta, project_id, ep_id, &added).await;
        tell_flapping(service, project_id, ep_id, rule, flapping).await;
        let suppress = rule.suppress_alert_notifications && !added.is_empty();
        return Ok((
            GroupingOutcome::ReopenedEpisode {
                episode_id: ep_id.to_string(),
                rule_id: rule.id.to_string(),
                is_flapping: flapping.is_flapping,
            },
            suppress,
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
            subject: &subject,
            rec_extra: &rec_extra,
            window_cutoff,
        },
    )
    .await?;
    let batch = match waiting {
        PgWaitingBufferResult::Waiting(outcome) => {
            tx.commit().await.map_err(pg_err("grouping"))?;
            lock_guard.release().await;
            // Never suppress individual paging/notifications while an alert waits in the
            // grouping buffer (`AlertGroupingEngineService.ts:1084-1100`, `A4-T2-02`).
            return Ok((outcome, false));
        }
        PgWaitingBufferResult::Ready(batch) => batch,
    };

    // 6d. Allocate episode number & create new episode with all rule settings.
    let (new_episode_id, handed_over, added, member_count) = create_pg_episode_in_tx(
        &mut tx,
        meta,
        CreatePgEpisodeInput {
            kind,
            project_id,
            record_id,
            rule,
            store_key: &store_key,
            subject: &subject,
            rec_extra: &rec_extra,
            states: &states,
            batch,
            now,
        },
    )
    .await?;

    tx.commit().await.map_err(pg_err("grouping"))?;
    lock_guard.release().await;

    // As Node's create of the episode: its first state, the rule's Episode Owners, its entry, its
    // label, owner and on-call rules and its follow-up job, through its hooks; then its records.
    let created_entry = created_by_rule_entry(
        kind,
        rule,
        &raw_node_key,
        &subject.title,
        rec_extra.is_private,
    );
    let mut create_by = CreateBy::new(PgRow::new(), InteractionProps::root());
    create_by.misc_data_props = handed_over.misc_data_props(&created_entry);
    announce(service, meta.ep_table, new_episode_id, create_by).await;
    announce_members(service, pool, meta, project_id, new_episode_id, &added).await;

    Ok((
        GroupingOutcome::CreatedEpisode {
            episode_id: new_episode_id.to_string(),
            rule_id: rule.id.to_string(),
            member_count,
        },
        rule.suppress_alert_notifications,
    ))
}

type EpisodeCandidate = (Uuid, Option<String>, Option<String>, Option<Uuid>);

struct CandidateMemberAttach<'a> {
    kind: EpisodeKind,
    project_id: Uuid,
    record_id: Uuid,
    rule: &'a PgGroupingRule,
    rec_extra: &'a PgRecordGroupingExtra,
    now: DateTime<Utc>,
}

async fn attach_candidate_and_eval_flapping_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    meta: PgEpisodeMeta,
    input: CandidateMemberAttach<'_>,
    candidate: EpisodeCandidate,
) -> Result<(Vec<Uuid>, EpisodeFlapping), DomainError> {
    let (ep_id, title_tpl, desc_tpl, ep_sev) = candidate;
    let added = attach_members_in_tx(
        tx,
        meta,
        AttachMembersParams {
            project_id: input.project_id,
            episode_id: ep_id,
            record_ids: &[input.record_id],
            record_severities: &[input.rec_extra.severity_id],
            current_ep_sev: ep_sev,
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

async fn peek_candidate_episode_ids(
    pool: &PgPool,
    meta: PgEpisodeMeta,
    project_id: Uuid,
    rule_id: Uuid,
    match_keys: &[String],
) -> Result<Vec<Uuid>, DomainError> {
    let mut ids: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT "_id"
           FROM "{ep_table}"
           WHERE "projectId" = $1
             AND "{rule_col}" = $2
             AND "groupingKey" = ANY($3::text[])
             AND "deletedAt" IS NULL
           ORDER BY "_id" ASC"#,
        ep_table = meta.ep_table,
        rule_col = meta.ep_rule_col,
    )))
    .bind(project_id)
    .bind(rule_id)
    .bind(match_keys)
    .fetch_all(pool)
    .await
    .map_err(pg_err("grouping"))?;
    ids.sort();
    ids.dedup();
    Ok(ids)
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

struct PgEpisodeCandidateQuery<'a> {
    project_id: Uuid,
    rule: &'a PgGroupingRule,
    match_keys: &'a [String],
    states: &'a [StateDefinition],
    window_cutoff: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
}

async fn find_pg_episode_candidates_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    meta: PgEpisodeMeta,
    query: PgEpisodeCandidateQuery<'_>,
) -> Result<(Option<EpisodeCandidate>, Option<EpisodeCandidate>), DomainError> {
    let PgEpisodeCandidateQuery {
        project_id,
        rule,
        match_keys,
        states,
        window_cutoff,
        now,
    } = query;
    let candidates = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT "_id", "{state_col}" AS "stateId",
                  COALESCE("{last_col}", "createdAt") AS "lastActivity",
                  "resolvedAt", "titleTemplate", "descriptionTemplate", "{sev_col}" AS "sevId",
                  COALESCE("isPrivate", FALSE) AS "isPrivate"
           FROM "{ep_table}"
           WHERE "projectId" = $1
             AND "{rule_col}" = $2
             AND "groupingKey" = ANY($3::text[])
             AND "deletedAt" IS NULL
           ORDER BY COALESCE("{last_col}", "createdAt") DESC, "createdAt" DESC"#,
        state_col = meta.ep_state_col,
        last_col = meta.ep_last_added_col,
        sev_col = meta.sev_col,
        ep_table = meta.ep_table,
        rule_col = meta.ep_rule_col,
    )))
    .bind(project_id)
    .bind(rule.id)
    .bind(match_keys)
    .fetch_all(&mut **tx)
    .await
    .map_err(pg_err("grouping"))?;

    let mut active_ep: Option<EpisodeCandidate> = None;
    let mut reopen_ep: Option<EpisodeCandidate> = None;
    let reopen_cutoff = (rule.enable_reopen_window && rule.reopen_window_minutes > 0)
        .then(|| now - Duration::minutes(rule.reopen_window_minutes));

    for row in &candidates {
        let ep_id: Uuid = row.try_get("_id").map_err(pg_err("grouping"))?;
        let ep_state_id: Option<Uuid> = row.try_get("stateId").ok().flatten();
        let last_activity: DateTime<Utc> = row.try_get("lastActivity").unwrap_or(now);
        let resolved_at: Option<DateTime<Utc>> = row.try_get("resolvedAt").ok().flatten();
        let title_tpl: Option<String> = row.try_get("titleTemplate").ok().flatten();
        let desc_tpl: Option<String> = row.try_get("descriptionTemplate").ok().flatten();
        let ep_sev: Option<Uuid> = row.try_get("sevId").ok().flatten();

        let is_resolved = resolved_at.is_some()
            || ep_state_id.is_some_and(|sid| is_resolved_among(states, &sid.to_string()));

        if !is_resolved {
            if window_cutoff.is_none_or(|cutoff| last_activity >= cutoff) && active_ep.is_none() {
                active_ep = Some((ep_id, title_tpl, desc_tpl, ep_sev));
            }
        } else if let Some(rcut) = reopen_cutoff {
            let effective_resolved_at = resolved_at.unwrap_or(last_activity);
            if effective_resolved_at >= rcut && reopen_ep.is_none() {
                reopen_ep = Some((ep_id, title_tpl, desc_tpl, ep_sev));
            }
        }
    }

    Ok((active_ep, reopen_ep))
}

struct PgWaitingBufferInput<'a> {
    project_id: Uuid,
    record_id: Uuid,
    rule: &'a PgGroupingRule,
    raw_grouping_key: &'a str,
    subject: &'a RuleSubject,
    rec_extra: &'a PgRecordGroupingExtra,
    window_cutoff: Option<DateTime<Utc>>,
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
        subject,
        rec_extra,
        window_cutoff,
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

    let waiting_rows = if let Some(cutoff) = window_cutoff {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT "_id", "title", "description", "{sev_col}" AS "sevId",
                      COALESCE("isPrivate", FALSE) AS "isPrivate"
               FROM "{rec_table}"
               WHERE "projectId" = $1
                 AND "groupingWaitKey" = $2
                 AND "{ep_col}" IS NULL
                 AND "deletedAt" IS NULL
                 AND "createdAt" >= $3
               ORDER BY "createdAt" ASC, "_id" ASC"#,
            sev_col = meta.sev_col,
            rec_table = meta.rec_table,
            ep_col = meta.ep_col,
        )))
        .bind(project_id)
        .bind(&wait_key)
        .bind(cutoff)
        .fetch_all(&mut **tx)
        .await
        .map_err(pg_err("grouping"))?
    } else {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT "_id", "title", "description", "{sev_col}" AS "sevId",
                      COALESCE("isPrivate", FALSE) AS "isPrivate"
               FROM "{rec_table}"
               WHERE "projectId" = $1
                 AND "groupingWaitKey" = $2
                 AND "{ep_col}" IS NULL
                 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC, "_id" ASC"#,
            sev_col = meta.sev_col,
            rec_table = meta.rec_table,
            ep_col = meta.ep_col,
        )))
        .bind(project_id)
        .bind(&wait_key)
        .fetch_all(&mut **tx)
        .await
        .map_err(pg_err("grouping"))?
    };

    if waiting_rows.len() < min_count {
        return Ok(PgWaitingBufferResult::Waiting(
            GroupingOutcome::WaitingForMinimumCount {
                rule_id: rule.id.to_string(),
                buffered_count: waiting_rows.len(),
                minimum_count: min_count,
            },
        ));
    }

    let mut records = Vec::with_capacity(waiting_rows.len());
    let mut severities = Vec::with_capacity(waiting_rows.len());
    let mut any_private = rec_extra.is_private;
    let mut first_title = subject.title.clone();
    let mut first_desc = rec_extra.description.clone();
    for (idx, wrow) in waiting_rows.iter().enumerate() {
        let wid: Uuid = wrow.try_get("_id").map_err(pg_err("grouping"))?;
        let wsev: Option<Uuid> = wrow.try_get("sevId").ok().flatten();
        let wpriv: bool = wrow.try_get("isPrivate").unwrap_or(false);
        any_private = any_private || wpriv;
        if idx == 0 {
            first_title = wrow
                .try_get("title")
                .unwrap_or_else(|_| subject.title.clone());
            first_desc = wrow.try_get("description").ok().flatten();
        }
        records.push(wid);
        severities.push(wsev);
    }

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
    now: DateTime<Utc>,
}

async fn create_pg_episode_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    meta: PgEpisodeMeta,
    input: CreatePgEpisodeInput<'_>,
) -> Result<(Uuid, RuleHandOver, Vec<Uuid>, usize), DomainError> {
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
        .ok_or_else(|| {
            DomainError::BadData("Created state not found for this project.".to_string())
        })?;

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
        service_ids: rec_extra
            .connected_service_ids
            .iter()
            .map(Uuid::to_string)
            .collect(),
        affected_resource_id: rec_extra.affected_resource_key.clone(),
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
            .bind(batch.any_private)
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
            .bind(batch.any_private)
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
            record_severities: &batch.severities,
            current_ep_sev: highest_sev,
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

    Ok((new_episode_id, handed_over, added, member_count))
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
) -> Result<GroupingOutcome, DomainError> {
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
    pub(super) ep_table: &'static str,
    pub(super) member_table: &'static str,
    pub(super) rec_table: &'static str,
    pub(super) state_table: &'static str,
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
                ep_table: "IncidentEpisode",
                member_table: "IncidentEpisodeMember",
                rec_table: "Incident",
                state_table: "IncidentState",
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
                ep_table: "AlertEpisode",
                member_table: "AlertEpisodeMember",
                rec_table: "Alert",
                state_table: "AlertState",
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
    pub(super) connected_service_ids: Vec<Uuid>,
    pub(super) affected_resource_key: Option<String>,
}
