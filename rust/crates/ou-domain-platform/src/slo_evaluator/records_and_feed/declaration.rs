//! SLO alert/incident record declarations, feed notifications, and record opening/closing.

use super::*;

/// What a fired source's records say (`SloRecordDeclaration`).
#[derive(Debug)]
pub(in super::super) struct SloRecordDeclaration {
    /// Why the records exist, in the evaluation's own words: never templated.
    pub(in super::super) root_cause: String,
    /// The template variables, which the raised items quote too.
    pub(in super::super) variables: SloTemplateVariables,
    pub(in super::super) alert: SloRecordCopy,
    pub(in super::super) incident: SloRecordCopy,
}

impl SloRecordDeclaration {
    pub(in super::super) fn copy(&self, output: SloOutput) -> &SloRecordCopy {
        match output {
            SloOutput::Alert => &self.alert,
            SloOutput::Incident => &self.incident,
        }
    }
}

/// A tier as `{{policyTier}}` and its siblings read it (`toPolicyTierTemplateValues`).
pub(in super::super) fn template_policy_tier(tier: &FullPolicyTier) -> SloTemplatePolicyTier<'_> {
    SloTemplatePolicyTier {
        name: &tier.record.name,
        threshold_percentage: tier.record.threshold_percentage,
        what_we_do: &tier.record.what_we_do,
    }
}

/// A burn rate rule's records (`buildBurnRateDeclaration`): its templates rendered with the
/// SLO and the burn that made it fire, or the built-in words - a request SLO's say requests.
pub(in super::super) fn build_burn_rate_declaration(
    ctx: &RecordContext<'_>,
    rule: &FullBurnRateRule,
    long_burn: f64,
    short_burn: f64,
) -> SloRecordDeclaration {
    let burn = SloTemplateBurnRate {
        rule_name: &rule.name,
        threshold: rule.burn_rate_threshold,
        long_window_burn_rate: long_burn,
        short_window_burn_rate: short_burn,
        long_window_in_minutes: rule.long_window_minutes,
        short_window_in_minutes: rule.short_window_minutes,
    };
    let variables = SloTemplateVariables::new(&ctx.template, Some(&burn));
    let is_request_sli = ctx.is_request_sli();
    let built_in = SloBuiltInTemplates::burn_rate(is_request_sli);
    let render = |settings: &OutputSettings| {
        SloRecordCopy::render(
            settings.title_template.as_deref(),
            burn_rate_description_template(
                settings.description_template.as_deref(),
                is_request_sli,
            ),
            settings.remediation_notes_template.as_deref(),
            &built_in,
            &variables,
        )
    };
    let alert = render(&rule.outputs.alert);
    let incident = render(&rule.outputs.incident);
    let root_cause = FeedMarkdown::template(
        &[
            "Error budget burn rate breached the \"",
            "\" rule of SLO \"",
            "\".",
        ],
        &[
            MarkdownArg::Text(&rule.name),
            MarkdownArg::Text(ctx.slo_name),
        ],
    );
    SloRecordDeclaration {
        root_cause: said_with_service_hours(ctx, root_cause),
        variables,
        alert,
        incident,
    }
}

/// A tier's records (`buildPolicyTierDeclaration`): its templates rendered with the SLO, its
/// budget and the tier, or the built-in policy tier words.
pub(in super::super) fn build_policy_tier_declaration(
    ctx: &RecordContext<'_>,
    tier: &FullPolicyTier,
) -> SloRecordDeclaration {
    // The tier raising the records is the tier the SLO is in.
    let template = SloTemplateContext {
        policy_tier: Some(template_policy_tier(tier)),
        ..ctx.template.clone()
    };
    let variables = SloTemplateVariables::new(&template, None);
    let built_in = SloBuiltInTemplates::POLICY_TIER;
    let render = |settings: &OutputSettings| {
        SloRecordCopy::render(
            settings.title_template.as_deref(),
            settings.description_template.as_deref(),
            settings.remediation_notes_template.as_deref(),
            &built_in,
            &variables,
        )
    };
    let alert = render(&tier.outputs.alert);
    let incident = render(&tier.outputs.incident);
    let threshold = format_policy_tier_threshold(Some(tier.record.threshold_percentage));
    let root_cause = FeedMarkdown::template(
        &[
            "The error budget left of SLO \"",
            "\" is at or below ",
            ", the \"",
            "\" tier of its error budget policy.",
        ],
        &[
            MarkdownArg::Text(ctx.slo_name),
            MarkdownArg::Text(&threshold),
            MarkdownArg::Text(&tier.record.name),
        ],
    );
    SloRecordDeclaration {
        root_cause: said_with_service_hours(ctx, root_cause),
        variables,
        alert,
        incident,
    }
}

/// Why a record was raised, and that only service hours count when the SLO has any: its burn rate
/// and its budget are theirs.
fn said_with_service_hours(ctx: &RecordContext<'_>, root_cause: MarkdownText) -> String {
    let Some(timezone) = ctx.template.service_hours_timezone else {
        return root_cause.into_string();
    };
    let measured = FeedMarkdown::template(
        &["It is measured during service hours (", ")."],
        &[MarkdownArg::Text(timezone)],
    );
    let said = [&root_cause, &measured].map(MarkdownArg::Markdown);
    FeedMarkdown::join(&said, " ").into_string()
}

/// The numbers a raised item quotes, the ones the record carries
/// (`getBurnRateFeedMeasurementLines`, `getPolicyTierFeedMeasurementLines`). SLO data, so a
/// private record's item shows them too.
pub(in super::super) fn feed_measurement_lines(
    kind: SourceKind,
    variables: &SloTemplateVariables,
) -> Vec<MarkdownText> {
    let budget = FeedMarkdown::template(
        &["**Error budget remaining:** ", "% (", ")"],
        &[
            MarkdownArg::Text(&variables.error_budget_remaining_percentage),
            MarkdownArg::Text(&variables.error_budget_remaining),
        ],
    );
    match kind {
        SourceKind::BurnRateRule => vec![
            FeedMarkdown::template(
                &["**Burn rate over the last ", " minutes:** ", "x"],
                &[
                    MarkdownArg::Text(&variables.long_window_in_minutes),
                    MarkdownArg::Text(&variables.long_window_burn_rate),
                ],
            ),
            FeedMarkdown::template(
                &["**Burn rate over the last ", " minutes:** ", "x"],
                &[
                    MarkdownArg::Text(&variables.short_window_in_minutes),
                    MarkdownArg::Text(&variables.short_window_burn_rate),
                ],
            ),
            FeedMarkdown::template(
                &["**Threshold:** ", "x"],
                &[MarkdownArg::Text(&variables.burn_rate_threshold)],
            ),
            budget,
        ],
        SourceKind::PolicyTier => vec![
            budget,
            FeedMarkdown::template(
                &[
                    "**Tier applies while:** the error budget left is at or below ",
                    "%",
                ],
                &[MarkdownArg::Text(
                    &variables.policy_tier_threshold_percentage,
                )],
            ),
        ],
    }
}

/// A raised record on the SLO's feed (`postSloRecordRaisedFeedItem`): "Burn rate rule X
/// raised [Alert #12](...)", with its title and the numbers it carries. A private record's
/// item says only that the source raised a private one, and the numbers: every project
/// member reads the SLO's feed, and only the record's owners and the project's admins may
/// read the record.
pub(in super::super) async fn post_record_raised(
    ctx: &RecordContext<'_>,
    source: &RecordSource<'_>,
    output: SloOutput,
    record_id: Option<Uuid>,
    record_number: Option<&str>,
    is_private: bool,
    declaration: &SloRecordDeclaration,
) {
    let is_alert = output == SloOutput::Alert;
    let measurement_lines = feed_measurement_lines(source.kind, &declaration.variables);
    let (feed_info, first_line) = if is_private {
        (
            FeedMarkdown::template(
                &["", " **", "** ", "."],
                &[
                    MarkdownArg::Text(source.feed_noun),
                    MarkdownArg::Text(source.name),
                    MarkdownArg::Text(if is_alert {
                        "raised a private alert"
                    } else {
                        "declared a private incident"
                    }),
                ],
            ),
            FeedMarkdown::template(
                &[
                    "**Visibility:** Private - only its owners and Project Admins can see this ",
                    ".",
                ],
                &[MarkdownArg::Text(output.noun())],
            ),
        )
    } else {
        let label = match record_number {
            Some(number) => format!("{} {number}", if is_alert { "Alert" } else { "Incident" }),
            None => (if is_alert { "an alert" } else { "an incident" }).to_string(),
        };
        let reference = match record_id {
            Some(id) => {
                let link = ctx.dashboard_url.add_route(&format!(
                    "/{}/{}/{id}",
                    ctx.project_id,
                    output.route()
                ));
                FeedMarkdown::link(MarkdownArg::Text(&label), &link)
            }
            None => text(&label),
        };
        (
            FeedMarkdown::template(
                &["", " **", "** ", " ", "."],
                &[
                    MarkdownArg::Text(source.feed_noun),
                    MarkdownArg::Text(source.name),
                    MarkdownArg::Text(if is_alert { "raised" } else { "declared" }),
                    MarkdownArg::Markdown(&reference),
                ],
            ),
            FeedMarkdown::template(
                &["**Title:** ", ""],
                &[MarkdownArg::Text(&declaration.copy(output).title)],
            ),
        )
    };
    let mut lines: Vec<MarkdownArg<'_>> = vec![MarkdownArg::Markdown(&first_line)];
    lines.extend(measurement_lines.iter().map(MarkdownArg::from));
    let more = FeedMarkdown::bullet_list(&lines, None);
    post_slo_feed_item(
        &ctx.deps.service,
        SloFeedItemInput {
            project_id: ctx.project_id,
            slo_id: ctx.slo_id,
            event_type: source.raised_event(output),
            display_color: RED_500,
            feed_info_in_markdown: feed_info.into_string(),
            more_information_in_markdown: more.into_string(),
            posted_at: ctx.now,
        },
    )
    .await;
}

/// A resolved record on the SLO's feed (`postSloRecordResolvedFeedItem`), posted once its
/// resolve stamp is written; one closed by hand while auto-resolve is off says so.
pub(in super::super) async fn post_record_resolved(
    ctx: &RecordContext<'_>,
    source: &RecordSource<'_>,
    output: SloOutput,
    by_hand: bool,
    root_cause: &MarkdownText,
) {
    let record = output.noun();
    let created_verb = if output == SloOutput::Alert {
        "raised"
    } else {
        "declared"
    };
    let (feed_info, more) = if by_hand {
        (
            FeedMarkdown::template(
                &["The ", " ", " by ", " **", "** was resolved by hand. ", ""],
                &[
                    MarkdownArg::Text(record),
                    MarkdownArg::Text(created_verb),
                    MarkdownArg::Text(source.noun),
                    MarkdownArg::Text(source.name),
                    MarkdownArg::Text(source.resolved_by_hand_follow_up),
                ],
            ),
            FeedMarkdown::template(
                &[
                    "Auto-resolve is off for this ",
                    "'s ",
                    ", so it stayed open until someone resolved it.",
                ],
                &[
                    MarkdownArg::Text(source.short_noun),
                    MarkdownArg::Text(record),
                ],
            ),
        )
    } else {
        (
            FeedMarkdown::template(
                &["The ", " ", " by ", " **", "** was resolved."],
                &[
                    MarkdownArg::Text(record),
                    MarkdownArg::Text(created_verb),
                    MarkdownArg::Text(source.noun),
                    MarkdownArg::Text(source.name),
                ],
            ),
            FeedMarkdown::template(&["**Reason:** ", ""], &[MarkdownArg::Markdown(root_cause)]),
        )
    };
    post_slo_feed_item(
        &ctx.deps.service,
        SloFeedItemInput {
            project_id: ctx.project_id,
            slo_id: ctx.slo_id,
            event_type: source.resolved_event(output),
            display_color: GREEN_500,
            feed_info_in_markdown: feed_info.into_string(),
            more_information_in_markdown: more.into_string(),
            posted_at: ctx.now,
        },
    )
    .await;
}

/// Closes whichever of the source's outputs is open (`resolveSloRecordOutputs`), each from
/// its own lifecycle stamps: both are tried, those that closed are stamped in one write and
/// then posted, and the first failure is the answer. With `honour_auto_resolve` (a measured
/// recovery) an output whose auto-resolve is off is left open, and only noticed once
/// someone closed it. Says how many closed.
pub(in super::super) async fn resolve_source_outputs(
    ctx: &RecordContext<'_>,
    source: &RecordSource<'_>,
    root_cause: &MarkdownText,
    honour_auto_resolve: bool,
) -> Result<u64, String> {
    // Each output that closed, and whether by hand.
    let mut closed: Vec<(SloOutput, bool)> = Vec::new();
    let mut first_error = None;
    for output in SloOutput::BOTH {
        if !source.lifecycle.is_open(output) {
            continue;
        }
        match close_output(ctx, source, output, root_cause, honour_auto_resolve).await {
            Ok(Some(by_hand)) => closed.push((output, by_hand)),
            Ok(None) => {}
            Err(err) => {
                first_error.get_or_insert(err);
            }
        }
    }
    if !closed.is_empty() {
        let columns: Vec<&str> = closed
            .iter()
            .map(|(output, _)| output.resolved_column())
            .collect();
        stamp_source(ctx, source, &columns).await?;
        // Posted once the stamp is written: a stamp that fails leaves the output to close
        // again on the next evaluation, which must not post it twice.
        for (output, by_hand) in &closed {
            post_record_resolved(ctx, source, *output, *by_hand, root_cause).await;
        }
    }
    first_error.map_or(Ok(closed.len() as u64), Err)
}

/// One output of [`resolve_source_outputs`] (`closeSloRecordOutput`): `Some(true)` once
/// someone closed it by hand while its auto-resolve is off, `Some(false)` once resolved
/// here, `None` while it must stay open.
pub(in super::super) async fn close_output(
    ctx: &RecordContext<'_>,
    source: &RecordSource<'_>,
    output: SloOutput,
    root_cause: &MarkdownText,
    honour_auto_resolve: bool,
) -> Result<Option<bool>, String> {
    if honour_auto_resolve && !source.auto_resolves(output) {
        let still_open = find_open_slo_record(
            SloRecordsDb::of(ctx.deps),
            output,
            ctx.project_id,
            &source.fingerprint,
        )
        .await?
        .is_some();
        return Ok((!still_open).then_some(true));
    }
    resolve_open_slo_records(
        SloRecordsDb::of(ctx.deps),
        output,
        ctx.project_id,
        &source.fingerprint,
        root_cause.as_str(),
        &format!("SLO {} {}", source.noun, source.id),
    )
    .await?;
    Ok(Some(false))
}

/// The source fired (`fireSloRecordSource`): each output it raises that is not open yet,
/// and not within its re-fire suppression, is created - or an open one adopted - and those
/// that opened are stamped in one write, even when the other failed, whose failure is then
/// the answer. Scheduled maintenance of a monitor of the SLO holds creation back.
pub(in super::super) async fn fire_source(
    ctx: &RecordContext<'_>,
    source: &RecordSource<'_>,
    declaration: &SloRecordDeclaration,
) -> Result<u64, String> {
    let wants =
        |output: SloOutput| source.should_create(output) && !source.lifecycle.is_open(output);
    if !SloOutput::BOTH.into_iter().any(wants) {
        return Ok(0);
    }
    if is_any_slo_monitor_under_ongoing_maintenance(ctx).await? {
        tracing::debug!(
            slo_id = %ctx.slo_id,
            project_id = %ctx.project_id,
            "Slo:EvaluateSlos - Skipping {} {}: a monitor of this SLO is under an active scheduled maintenance window.",
            source.noun,
            source.id
        );
        return Ok(0);
    }
    // The SLO's owners, read once for both outputs and only when one asks for them.
    let mut slo_owners: Option<Vec<Uuid>> = None;
    let mut opened: Vec<&str> = Vec::new();
    let mut created = 0;
    let mut first_error = None;
    for output in SloOutput::BOTH {
        if !wants(output) {
            continue;
        }
        if is_within_refire_suppression(
            ctx.now,
            source.lifecycle.last_resolved_at(output),
            source.refire_suppression_minutes,
        ) {
            tracing::debug!(
                slo_id = %ctx.slo_id,
                project_id = %ctx.project_id,
                "Slo:EvaluateSlos - Skipping the {noun} of {} {}: within the {}-minute re-fire suppression window after the last {noun} resolve.",
                source.noun,
                source.id,
                source.refire_suppression_minutes,
                noun = output.noun()
            );
            continue;
        }
        match open_slo_record(ctx, source, output, declaration, &mut slo_owners).await {
            Ok(SloRecordOpen::Created) => {
                opened.push(output.created_column());
                created += 1;
            }
            Ok(SloRecordOpen::Adopted) => opened.push(output.created_column()),
            Ok(SloRecordOpen::NotCreated) => {}
            Err(err) => {
                first_error.get_or_insert(err);
            }
        }
    }
    if !opened.is_empty() {
        stamp_source(ctx, source, &opened).await?;
    }
    first_error.map_or(Ok(created), Err)
}

/// What asking for an SLO record found.
pub(in super::super) enum SloRecordOpen {
    /// One was created.
    Created,
    /// One with the fingerprint was open already, which a previous evaluation created and
    /// did not record: it is adopted rather than created twice.
    Adopted,
    /// None was created: creation is switched off, or the project has no severity for it.
    NotCreated,
}

/// Raises `output` of the source (`createSloRecordAlert`, `declareSloRecordIncident`) through
/// the records' service, as OneUptime itself: with the declaration's words, the source's
/// severity (else the project's first that is not archived), its privacy, the on-call
/// policies and labels of its that the project still has, its owners - and the SLO's, when
/// it asks - and the SLO as the record's resource, never the SLO's monitors (a resolve
/// would give them back their status). An incident is shown on no status page and tells
/// no subscriber. An open record it had not recorded is adopted instead.
pub(in super::super) async fn open_slo_record(
    ctx: &RecordContext<'_>,
    source: &RecordSource<'_>,
    output: SloOutput,
    declaration: &SloRecordDeclaration,
    slo_owners: &mut Option<Vec<Uuid>>,
) -> Result<SloRecordOpen, String> {
    let deps = ctx.deps;
    let noun = output.noun();
    let label = source.label();
    let is_alert = output == SloOutput::Alert;
    if find_open_slo_record(
        SloRecordsDb::of(deps),
        output,
        ctx.project_id,
        &source.fingerprint,
    )
    .await?
    .is_some()
    {
        tracing::debug!(
            slo_id = %ctx.slo_id,
            project_id = %ctx.project_id,
            "Slo:EvaluateSlos - {label} already has an open {noun} that it had not recorded; adopting it instead of {} a duplicate.",
            if is_alert { "creating" } else { "declaring" }
        );
        return Ok(SloRecordOpen::Adopted);
    }
    if !deps.env.opens_automatically(output.kind().into()) {
        tracing::debug!(
            slo_id = %ctx.slo_id,
            project_id = %ctx.project_id,
            "Slo:EvaluateSlos - Skipping the {noun} of {} {}: automatic {noun} creation is disabled by environment configuration.",
            source.noun,
            source.id
        );
        return Ok(SloRecordOpen::NotCreated);
    }
    let settings = source.outputs.of(output);
    let severity_id = match settings.severity_id {
        Some(severity_id) => Some(severity_id),
        None => default_severity(deps, output, ctx.project_id).await?,
    };
    let Some(severity_id) = severity_id else {
        tracing::error!(
            slo_id = %ctx.slo_id,
            project_id = %ctx.project_id,
            "Slo:EvaluateSlos - Cannot {} the {noun} of {} {}: project has no {noun} severity.",
            if is_alert { "create" } else { "declare" },
            source.noun,
            source.id
        );
        return Ok(SloRecordOpen::NotCreated);
    };
    let copy = declaration.copy(output);
    let lists = load_output_lists(&deps.pool, source, output).await?;

    let mut data = Map::new();
    data.insert("projectId".to_string(), json!(ctx.project_id.to_string()));
    data.insert("title".to_string(), json!(copy.title));
    data.insert("description".to_string(), json!(copy.description));
    data.insert("rootCause".to_string(), json!(declaration.root_cause));
    data.insert(
        output.severity_column().to_string(),
        json!(severity_id.to_string()),
    );
    data.insert("seriesFingerprint".to_string(), json!(source.fingerprint));
    data.insert("isCreatedAutomatically".to_string(), json!(true));
    if output == SloOutput::Incident {
        // An engineering signal about the error budget: both default to true on the model.
        data.insert("isVisibleOnStatusPage".to_string(), json!(false));
        data.insert(
            "shouldStatusPageSubscribersBeNotifiedOnIncidentCreated".to_string(),
            json!(false),
        );
    }
    if let Some(notes) = &copy.remediation_notes {
        data.insert("remediationNotes".to_string(), json!(notes));
    }
    if settings.is_private {
        data.insert("isPrivate".to_string(), json!(true));
    }
    let on_call_policies = usable_in_project(
        ctx,
        &label,
        output,
        &lists.on_call_policies,
        "OnCallDutyPolicy",
        "on-call policy",
    )
    .await?;
    data.insert(
        "onCallDutyPolicies".to_string(),
        json!(uuid_texts(&on_call_policies)),
    );
    let labels = usable_in_project(ctx, &label, output, &lists.labels, "Label", "label").await?;
    if !labels.is_empty() {
        data.insert("labels".to_string(), json!(uuid_texts(&labels)));
    }
    data.insert(
        "serviceLevelObjectives".to_string(),
        json!([ctx.slo_id.to_string()]),
    );

    let mut create = CreateBy::new(data, InteractionProps::root());
    create.misc_data_props = record_owners(ctx, source, output, &lists, slo_owners).await;
    let created = deps
        .service
        .create_with(record_table(output.kind().table())?, create)
        .await
        .map_err(|err| {
            format!(
                "Failed to create the {noun} of {} {}: {err}",
                source.noun, source.id
            )
        })?;

    // The record exists from here on: nothing below may fail, so it is stamped.
    let record = &created.record;
    let record_id = record
        .get("_id")
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id).ok());
    let (number_with_prefix_column, number_column) = output.number_columns();
    // "ALT-12" when the project numbers with a prefix, "#12" otherwise (`formatRecordNumber`).
    let record_number = record
        .get(number_with_prefix_column)
        .and_then(Value::as_str)
        .filter(|number| !number.is_empty())
        .map(str::to_string)
        .or_else(|| {
            record
                .get(number_column)
                .and_then(Value::as_i64)
                .map(|number| format!("#{number}"))
        });
    // The source's switch, or a create hook that made it private.
    let is_private = settings.is_private || record.get("isPrivate") == Some(&Value::Bool(true));
    post_record_raised(
        ctx,
        source,
        output,
        record_id,
        record_number.as_deref(),
        is_private,
        declaration,
    )
    .await;
    Ok(SloRecordOpen::Created)
}

/// The project's first severity of `output` that is not archived: a default OneUptime
/// picks itself is never an archived one.
pub(in super::super) async fn default_severity(
    deps: &ExecutorDeps,
    output: SloOutput,
    project_id: Uuid,
) -> Result<Option<Uuid>, String> {
    let sql = format!(
        r#"SELECT "_id" FROM "{}"
           WHERE "projectId" = $1 AND "isArchived" = false AND "deletedAt" IS NULL
           ORDER BY "order" ASC, "createdAt" ASC, "_id" ASC LIMIT 1"#,
        output.severity_table()
    );
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(project_id)
        .fetch_optional(&deps.pool)
        .await
        .map_err(|err| format!("Failed to read the {}: {err}", output.severity_table()))
}

/// What one output's lists hold.
#[derive(Debug, Default)]
pub(in super::super) struct OutputListIds {
    pub(in super::super) on_call_policies: Vec<Uuid>,
    pub(in super::super) labels: Vec<Uuid>,
    pub(in super::super) owner_users: Vec<Uuid>,
    pub(in super::super) owner_teams: Vec<Uuid>,
}

/// The on-call policies, labels and owners the source sets for `output`, read only when it
/// raises one.
pub(in super::super) async fn load_output_lists(
    pool: &PgPool,
    source: &RecordSource<'_>,
    output: SloOutput,
) -> Result<OutputListIds, String> {
    let tables = source.kind.list_tables(output);
    let column = source.kind.source_column();
    Ok(OutputListIds {
        on_call_policies: read_join_ids(
            pool,
            tables.on_call_policies,
            column,
            "onCallDutyPolicyId",
            source.id,
        )
        .await?,
        labels: read_join_ids(pool, tables.labels, column, "labelId", source.id).await?,
        owner_users: read_join_ids(pool, tables.owner_users, column, "userId", source.id).await?,
        owner_teams: read_join_ids(pool, tables.owner_teams, column, "teamId", source.id).await?,
    })
}

/// The `target` ids `join_table` holds for `source_id`.
pub(in super::super) async fn read_join_ids(
    pool: &PgPool,
    join_table: &str,
    source_column: &str,
    target: &str,
    source_id: Uuid,
) -> Result<Vec<Uuid>, String> {
    let sql = format!(
        r#"SELECT "{target}" FROM "{join_table}" WHERE "{source_column}" = $1 ORDER BY "{target}" ASC"#
    );
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(source_id)
        .fetch_all(pool)
        .await
        .map_err(|err| format!("Failed to read {join_table} of {source_id}: {err}"))
}

/// Of `ids`, each once, those `table_name` holds in the project; the rest are named in an
/// error and left out (`getRecordsUsableInProject`): the records' service refuses a record
/// of another project, and a refused create would stop the source raising anything.
pub(in super::super) async fn usable_in_project(
    ctx: &RecordContext<'_>,
    label: &str,
    output: SloOutput,
    ids: &[Uuid],
    table_name: &str,
    model: &str,
) -> Result<Vec<Uuid>, String> {
    let mut seen = HashSet::new();
    let unique: Vec<Uuid> = ids.iter().copied().filter(|id| seen.insert(*id)).collect();
    if unique.is_empty() {
        return Ok(unique);
    }
    let sql = format!(
        r#"SELECT "_id" FROM "{table_name}"
           WHERE "_id" = ANY($1) AND "projectId" = $2 AND "deletedAt" IS NULL"#
    );
    let found: HashSet<Uuid> = sqlx::query_scalar::<_, Uuid>(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(&unique)
        .bind(ctx.project_id)
        .fetch_all(&ctx.deps.pool)
        .await
        .map_err(|err| format!("Failed to read the {table_name} rows {label} names: {err}"))?
        .into_iter()
        .collect();
    let (usable, dropped): (Vec<Uuid>, Vec<Uuid>) =
        unique.into_iter().partition(|id| found.contains(id));
    if !dropped.is_empty() {
        let dropped: Vec<String> = uuid_texts(&dropped);
        tracing::error!(
            slo_id = %ctx.slo_id,
            project_id = %ctx.project_id,
            "Slo:EvaluateSlos - {label} references {model} {}, which does not exist in this project. Creating the {} without it.",
            dropped.join(", "),
            output.noun()
        );
    }
    Ok(usable)
}

pub(in super::super) fn uuid_texts(ids: &[Uuid]) -> Vec<String> {
    ids.iter().map(Uuid::to_string).collect()
}

/// The owners `output` is created with (`getSloRecordOwners`), as its create hands them over
/// (`HandedOverOwners.toMiscDataProps`), notified: the source's own and, when it asks, the
/// SLO's. A user who is a member of a team being added is left out - the team covers them,
/// and its members would be told twice. Never fails: a read that fails costs the
/// de-duplication, or the SLO's owners, never the record.
pub(in super::super) async fn record_owners(
    ctx: &RecordContext<'_>,
    source: &RecordSource<'_>,
    output: SloOutput,
    lists: &OutputListIds,
    slo_owners: &mut Option<Vec<Uuid>>,
) -> Map<String, Value> {
    if source.outputs.add_slo_owners && slo_owners.is_none() {
        *slo_owners = Some(load_slo_owner_users(ctx).await);
    }
    let slo_owner_ids: &[Uuid] = match slo_owners.as_deref() {
        Some(ids) if source.outputs.add_slo_owners => ids,
        _ => &[],
    };
    let mut seen = HashSet::new();
    let mut users: Vec<Uuid> = lists
        .owner_users
        .iter()
        .chain(slo_owner_ids)
        .copied()
        .filter(|id| seen.insert(*id))
        .collect();
    let mut seen = HashSet::new();
    let teams: Vec<Uuid> = lists
        .owner_teams
        .iter()
        .copied()
        .filter(|id| seen.insert(*id))
        .collect();
    if !users.is_empty() && !teams.is_empty() {
        match team_member_ids(&ctx.deps.pool, &teams).await {
            Ok(covered) => users.retain(|id| !covered.contains(id)),
            Err(err) => tracing::error!(
                slo_id = %ctx.slo_id,
                project_id = %ctx.project_id,
                "Slo:EvaluateSlos - Could not de-duplicate the owners of the {} {} {} is creating; handing them over as requested: {err}",
                output.noun(),
                source.noun,
                source.id
            ),
        }
    }
    let mut misc = Map::new();
    if users.is_empty() && teams.is_empty() {
        return misc;
    }
    let ids = |ids: &[Uuid]| {
        Value::Array(
            ids.iter()
                .map(|id| json!({"_type": "ObjectID", "value": id.to_string()}))
                .collect(),
        )
    };
    misc.insert("ownerUsers".to_string(), ids(&users));
    misc.insert("ownerTeams".to_string(), ids(&teams));
    misc.insert("notifyOwners".to_string(), Value::Bool(true));
    misc
}

/// The SLO's owners - its owner users and its owner teams' members, who are members of the
/// project (`ServiceLevelObjectiveService.findOwners`). A read that fails is logged and
/// reads as none: the source's own owners are still added.
pub(in super::super) async fn load_slo_owner_users(ctx: &RecordContext<'_>) -> Vec<Uuid> {
    match resolve_resource_owners(
        &ctx.deps.pool,
        ctx.project_id,
        "ServiceLevelObjectiveOwnerUser",
        "ServiceLevelObjectiveOwnerTeam",
        "serviceLevelObjectiveId",
        ctx.slo_id,
        false,
    )
    .await
    {
        Ok((owners, _)) => owners,
        Err(err) => {
            tracing::error!(
                slo_id = %ctx.slo_id,
                project_id = %ctx.project_id,
                "Slo:EvaluateSlos - Could not load the owners of SLO {} to add to its burn rate alerts and incidents: {err}",
                ctx.slo_id
            );
            Vec::new()
        }
    }
}

/// The members of `teams` (`TeamMemberService.getUsersInTeams`).
pub(in super::super) async fn team_member_ids(
    pool: &PgPool,
    teams: &[Uuid],
) -> Result<HashSet<Uuid>, sqlx::Error> {
    Ok(sqlx::query_scalar::<_, Uuid>(
        r#"SELECT DISTINCT "userId" FROM "TeamMember"
           WHERE "teamId" = ANY($1) AND "userId" IS NOT NULL AND "deletedAt" IS NULL"#,
    )
    .bind(teams)
    .fetch_all(pool)
    .await?
    .into_iter()
    .collect())
}
