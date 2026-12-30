//! Telling people about a new resource without a required tag (Node's `CloudTagNotifier`).
//!
//! Who is told, per resource: who created it, when its account's change log names a member of
//! the project; its owners - the users and the members of the teams that own it; with nobody of
//! those, the project's owners, so someone answers for a resource nobody owns. Each only when
//! they may read the project's cloud resources: an email names the resource, its account and
//! its tags. Emails are English, as every owner email is; one an hour lists everything new for
//! its reader, or - a project's choice - one for each resource.
//!
//! An alert, when the project asks for one: one for each account a run found new resources in,
//! to the on-call policies it names, at its severity (the project's least severe when it names
//! none), never twice for one account and hour (its fingerprint). While the server opens no alert
//! by itself, it is held back, and what is still untagged then is in the next notice's alert once
//! the server opens them again.
//!
//! The watcher writes down what people are owed ([`NewResources`]); its job tells them. A resource
//! counts as told once nobody waits to hear of it any more.

use super::catalog::{provider_label, type_display_name};
use super::coverage::read_rules;
use super::rules::{read_tags, rules_for_account, Problem, Rule};
use super::suggestions::{read_missing_list, Missing};
use super::watcher::{setting_of, Setting};
use crate::cloud_budgets::alerts::{create_alert, open_alert, severity_id, NewAlert};
use async_trait::async_trait;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_base_api::pg_auth::props_of_person_in_project;
use ou_code_host::declared_code::managed_as_code;
use ou_config::automatic_records::AutomaticRecord;
use ou_db_pg::find_table;
use ou_markdown::SafeHtml;
use ou_model_hooks::cloud_cost_report::{holds_any_of, is_project_member};
use ou_model_hooks::js;
use ou_model_hooks::required_tags::normalize_cloud_tag_key;
use ou_workers::catalog::JobDomain;
use ou_workers::cron::HandlerError;
use ou_workers::executors::support::{describe, failed};
use ou_workers::owed_notices::{simple_message, Notice as NoticeToTell, Telling};
use ou_workers::ExecutorDeps;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::postgres::PgRow;
use sqlx::{PgExecutor, PgPool, Row};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// The most resources one email lists; the rest are on Cloud > Tags
/// (`CLOUD_TAG_EMAIL_MAX_RESOURCES`).
pub const EMAIL_MAX_RESOURCES: usize = 25;

/// The most rows of a read with no other bound (`LIMIT_MAX`).
const LIMIT_MAX: i64 = 10_000;

/// `NO_BREAK_SPACE`.
const NO_BREAK_SPACE: char = '\u{a0}';

/// What the email and the alert say of one resource (`CloudTagNotice`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    /// Its finding.
    pub finding_id: Uuid,
    /// Its resource.
    pub resource_id: Uuid,
    /// Its name, else its id in its cloud.
    pub resource_name: String,
    /// Its cloud.
    pub provider: String,
    /// Its type.
    pub resource_type: String,
    /// Its account's `CloudAccount` row.
    pub account_row_id: Option<Uuid>,
    /// Its account's name.
    pub account_name: String,
    /// Who created it, as its change log says.
    pub creator_actor: Option<String>,
    /// The member of the project who created it.
    pub creator_user_id: Option<Uuid>,
    /// What it lacks.
    pub missing: Vec<Missing>,
    /// The code that declares it, when its tags say.
    pub declared_code: Option<String>,
}

impl Notice {
    fn of_row(row: &PgRow) -> Result<Self, sqlx::Error> {
        let text = |column: &str| {
            let text = row.try_get::<Option<String>, _>(column);
            text.map(Option::unwrap_or_default)
        };
        // `one`, or `other` when it is empty.
        let either = |one: &str, other: &str| -> Result<String, sqlx::Error> {
            let one = text(one)?;
            let named = if one.is_empty() { text(other)? } else { one };
            Ok(js::trim(&named).to_string())
        };
        let missing: Option<Value> = row.try_get("missingTags")?;
        let tags: Option<Value> = row.try_get("cloudTags")?;
        let creator_actor: Option<String> = row.try_get("creatorActor")?;
        Ok(Self {
            finding_id: row.try_get("_id")?,
            resource_id: row.try_get("cloudResourceId")?,
            resource_name: either("name", "providerResourceId")?,
            provider: text("cloudProvider")?,
            resource_type: text("cloudResourceType")?,
            account_row_id: row.try_get("cloudAccountId")?,
            account_name: either("accountName", "accountId")?,
            creator_actor: creator_actor.filter(|actor| !actor.is_empty()),
            creator_user_id: row.try_get("creatorUserId")?,
            missing: read_missing_list(missing.as_ref()),
            declared_code: managed_as_code(read_tags(tags.as_ref())),
        })
    }
}

/// A person told, with the resources told to them (`CloudTagRecipient`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Recipient {
    /// Their user.
    user_id: Uuid,
    /// Their address.
    email: String,
    /// What they are told of.
    notices: Vec<Notice>,
}

/// The members of a project who may be told, and those of whom that could not be read.
#[derive(Debug, Default)]
struct Members {
    /// Each with their address.
    tellable: Vec<(Uuid, String)>,
    unknown: Vec<Uuid>,
}

/// New resources without their tags of which people are to hear: those that one run of the
/// watcher found due.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct NewResources {
    /// Their project.
    pub(super) project_id: Uuid,
    /// Their findings.
    pub(super) findings: Vec<Uuid>,
    /// Findings that people heard of by a notice before, and whose alert was held back
    /// ([`HELD_BACK`]). It is raised with the others'.
    #[serde(default)]
    pub(super) held_back: Vec<Uuid>,
    /// Whether each is emailed by itself.
    pub(super) is_one_each: bool,
    /// When the run found them due.
    pub(super) at: DateTime<Utc>,
}

/// A finding of which nobody is told yet, and that no notice tells of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Untold {
    /// The finding.
    pub(super) id: Uuid,
    /// Who created its resource, as its change log says.
    pub(super) creator_actor: Option<String>,
    /// When it was found.
    pub(super) found_at: DateTime<Utc>,
}

/// How it is kept that a notice tells of a finding, so that no second one does: as the reader
/// [`A_NOTICE`] of this name, which ends with the finding's id.
const FINDING: &str = "cloud-tag-finding:";

/// The reader of a [`FINDING`] that a notice tells of.
const A_NOTICE: &str = "notice";

/// The reader of a [`FINDING`] whose alert is still to be raised, as the server opened none by
/// itself when its notice was told.
const HELD_BACK: &str = "held-back-alert";

/// The first `limit` open findings of a project that no notice tells of yet.
pub(super) async fn untold_findings(
    pool: &PgPool,
    project_id: Uuid,
    limit: i64,
) -> Result<Vec<Untold>, sqlx::Error> {
    let rows: Vec<(Uuid, Option<String>, DateTime<Utc>)> = sqlx::query_as(
        r#"SELECT f."_id", f."creatorActor", f."foundAt"
           FROM "CloudTagFinding" f
           JOIN "CloudResource" r ON r."_id" = f."cloudResourceId" AND r."deletedAt" IS NULL
           WHERE f."projectId" = $1 AND f."resolvedAt" IS NULL AND f."notifiedAt" IS NULL
             AND f."deletedAt" IS NULL
             AND NOT EXISTS (SELECT 1 FROM "ou_notice_readers" n
                             WHERE n."notice" = $3 || f."_id"::text AND n."reader" = $4)
           ORDER BY f."foundAt" ASC, f."_id" ASC
           LIMIT $2"#,
    )
    .bind(project_id)
    .bind(limit)
    .bind(FINDING)
    .bind(A_NOTICE)
    .fetch_all(pool)
    .await?;
    let untold = rows
        .into_iter()
        .map(|(id, creator_actor, found_at)| Untold {
            id,
            creator_actor,
            found_at,
        });
    Ok(untold.collect())
}

/// The first `limit` open findings of a project whose alert was held back.
pub(super) async fn held_back_findings(
    pool: &PgPool,
    project_id: Uuid,
    limit: i64,
) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT f."_id" FROM "CloudTagFinding" f
           JOIN "ou_notice_readers" n
             ON n."notice" = $3 || f."_id"::text AND n."reader" = $4
           WHERE f."projectId" = $1 AND f."resolvedAt" IS NULL AND f."deletedAt" IS NULL
           ORDER BY f."foundAt" ASC, f."_id" ASC
           LIMIT $2"#,
    )
    .bind(project_id)
    .bind(limit)
    .bind(FINDING)
    .bind(HELD_BACK)
    .fetch_all(pool)
    .await
}

/// Notes `reader` of each of the findings.
async fn note_reader(
    executor: impl PgExecutor<'_>,
    findings: &[Uuid],
    reader: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "ou_notice_readers" ("notice", "reader")
           SELECT $2 || finding::text, $3 FROM unnest($1::uuid[]) AS finding
           ON CONFLICT DO NOTHING"#,
    )
    .bind(findings)
    .bind(FINDING)
    .bind(reader)
    .execute(executor)
    .await
    .map(drop)
}

/// Notes that the alert of these findings is held back no longer.
async fn let_alerts_go(
    executor: impl PgExecutor<'_>,
    findings: &[Uuid],
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"DELETE FROM "ou_notice_readers" WHERE "reader" = $3 AND "notice" IN
               (SELECT $2 || finding::text FROM unnest($1::uuid[]) AS finding)"#,
    )
    .bind(findings)
    .bind(FINDING)
    .bind(HELD_BACK)
    .execute(executor)
    .await
    .map(drop)
}

impl NewResources {
    /// Writes down that people are owed this notice, and with it that no other tells of its
    /// findings.
    pub(super) async fn write_down(&self, pool: &PgPool) -> Result<(), sqlx::Error> {
        let mut transaction = pool.begin().await?;
        note_reader(&mut *transaction, &self.findings, A_NOTICE).await?;
        let_alerts_go(&mut *transaction, &self.held_back).await?;
        let at = self.at.timestamp_millis();
        self.owed(format!("cloud-tags:{}:{at}", self.project_id))
            .write_on(&mut transaction)
            .await?;
        transaction.commit().await
    }

    /// What there is to say of its findings, those whose alert was held back too: of those that
    /// are open still, and whose resource is there.
    async fn read_open(&self, pool: &PgPool) -> Result<Vec<Notice>, sqlx::Error> {
        let rows = sqlx::query(
            r#"SELECT f."_id", f."cloudResourceId", f."cloudAccountId", f."missingTags",
                      f."creatorActor", f."creatorUserId", r."name", r."cloudProvider",
                      r."cloudResourceType", r."providerResourceId", r."cloudTags",
                      a."name" AS "accountName", a."accountId"
               FROM "CloudTagFinding" f
               JOIN "CloudResource" r ON r."_id" = f."cloudResourceId" AND r."deletedAt" IS NULL
               LEFT JOIN "CloudAccount" a ON a."_id" = f."cloudAccountId"
                    AND a."projectId" = f."projectId" AND a."deletedAt" IS NULL
               WHERE f."projectId" = $1 AND f."_id" = ANY($2) AND f."resolvedAt" IS NULL
                 AND f."deletedAt" IS NULL
               ORDER BY f."foundAt" ASC, f."_id" ASC"#,
        )
        .bind(self.project_id)
        .bind([self.findings.as_slice(), self.held_back.as_slice()].concat())
        .fetch_all(pool)
        .await?;
        rows.iter().map(Notice::of_row).collect()
    }

    /// Emails who created each resource and who owns it, in one email or one a resource.
    async fn email(
        &self,
        deps: &ExecutorDeps,
        notices: &[Notice],
        rules: &[Rule],
        telling: &mut Telling<'_>,
    ) -> Result<(), HandlerError> {
        let link = tags_link(
            &format!("{}/dashboard", deps.public_base_url()),
            self.project_id,
        );
        let told = recipients(&deps.pool, self.project_id, notices, telling)
            .await
            .map_err(failed)?;
        for person in told {
            let in_one = if self.is_one_each {
                1
            } else {
                person.notices.len()
            };
            for notices in person.notices.chunks(in_one.max(1)) {
                let html = email_html(notices, Some(&link), rules);
                let email = simple_message(&email_subject(notices), &html);
                let of_one = notices.first().filter(|_| self.is_one_each);
                let what = of_one.map_or_else(String::new, |only| format!(":{}", only.finding_id));
                telling
                    .email_person_one(self.project_id, person.user_id, &what, &person.email, email)
                    .await;
            }
        }
        Ok(())
    }

    /// `raiseAlerts`: one alert for each account of these resources.
    async fn raise_alerts(
        &self,
        deps: &ExecutorDeps,
        setting: &Setting,
        notices: Vec<Notice>,
        telling: &mut Telling<'_>,
    ) -> Result<(), HandlerError> {
        let policies = read_policies(&deps.pool, setting.id)
            .await
            .map_err(failed)?;
        let mut by_account: BTreeMap<String, Vec<Notice>> = BTreeMap::new();
        for notice in notices {
            let account = notice
                .account_row_id
                .map_or_else(|| "none".to_string(), |id| id.to_string());
            by_account.entry(account).or_default().push(notice);
        }
        for (account, notices) in by_account {
            let alert = AccountAlert {
                project_id: self.project_id,
                words: alert_words(&notices),
                severity_id: setting.alert_severity_id,
                fingerprint: alert_fingerprint(&account, self.at),
                on_call_policy_ids: policies.clone(),
            };
            let raise = alert.raise(deps.clone());
            telling.tell(&format!("alert:{account}"), raise).await;
        }
        Ok(())
    }

    /// Notes that people were told of these.
    async fn note_told(&self, pool: &PgPool, notices: &[Uuid]) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"UPDATE "CloudTagFinding" SET "notifiedAt" = now(), "updatedAt" = now()
               WHERE "projectId" = $1 AND "_id" = ANY($2) AND "notifiedAt" IS NULL"#,
        )
        .bind(self.project_id)
        .bind(notices)
        .execute(pool)
        .await
        .map(|_| ())
    }
}

/// The alert of an account's new resources.
struct AccountAlert {
    project_id: Uuid,
    /// Its title and its description.
    words: (String, String),
    /// The severity that the project names, else its least severe.
    severity_id: Option<Uuid>,
    fingerprint: String,
    on_call_policy_ids: Vec<Uuid>,
}

impl AccountAlert {
    /// Raises it, unless one of its fingerprint is open already.
    async fn raise(self, deps: ExecutorDeps) -> Result<(), String> {
        let (pool, project_id) = (&deps.pool, self.project_id);
        let severity_id = severity_id(pool, project_id, self.severity_id)
            .await
            .map_err(describe)?
            .ok_or("the project has no alert severity")?;
        let open = open_alert(pool, project_id, &self.fingerprint).await;
        if open.map_err(describe)?.is_some() {
            return Ok(());
        }
        let (title, description) = self.words;
        let alert = NewAlert {
            project_id,
            title,
            description,
            root_cause: None,
            severity_id,
            fingerprint: self.fingerprint,
            on_call_policy_ids: self.on_call_policy_ids,
            owner_user_ids: Vec::new(),
            owner_teams_ids: Vec::new(),
            open_stack_cloud_ids: Vec::new(),
            label_ids: Vec::new(),
        };
        create_alert(&deps, &alert).await.map_err(describe)?;
        Ok(())
    }
}

#[async_trait]
impl NoticeToTell for NewResources {
    const JOB: &'static str = "Cloud:TellOfNewResources";
    const DOMAIN: JobDomain = JobDomain::Cloud;

    /// By email, and by an alert per account when the project asks for one. A resource that was
    /// tagged by now, or that needs no tag any more, is left out. While the server opens no alert
    /// by itself, the alert is held back for a later notice.
    async fn tell(
        &self,
        deps: &ExecutorDeps,
        telling: &mut Telling<'_>,
    ) -> Result<(), HandlerError> {
        let pool = &deps.pool;
        let rules = read_rules(pool, self.project_id).await.map_err(failed)?;
        let notices = self.read_open(pool).await.map_err(failed)?;
        if rules.is_empty() || notices.is_empty() {
            return Ok(());
        }
        let findings: Vec<Uuid> = notices.iter().map(|notice| notice.finding_id).collect();
        let setting = setting_of(pool, self.project_id).await.map_err(failed)?;
        let mut done = Ok(());
        if setting.notify_people {
            let is_news = |notice: &&Notice| !self.held_back.contains(&notice.finding_id);
            let news: Vec<Notice> = notices.iter().filter(is_news).cloned().collect();
            done = self.email(deps, &news, &rules, telling).await;
        }
        if setting.raise_alert {
            let raised = if deps.env.opens_automatically(AutomaticRecord::Alert) {
                let_alerts_go(pool, &findings).await.map_err(failed)?;
                self.raise_alerts(deps, &setting, notices, telling).await
            } else {
                let held_back = note_reader(pool, &findings, HELD_BACK).await;
                held_back.map_err(failed)
            };
            done = done.and(raised);
        }
        done?;
        let is_told = if setting.notify_people {
            telling.people_told().await? > 0
        } else {
            telling.has_told_somebody().await?
        };
        if is_told && telling.is_over() {
            self.note_told(pool, &findings).await.map_err(failed)?;
        }
        Ok(())
    }
}

/// The on-call policies a project's alert pages.
async fn read_policies(pool: &PgPool, setting_id: Uuid) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT j."onCallDutyPolicyId" FROM "CloudTagSettingOnCallDutyPolicy" j
           JOIN "OnCallDutyPolicy" p ON p."_id" = j."onCallDutyPolicyId" AND p."deletedAt" IS NULL
           WHERE j."cloudTagSettingId" = $1
           ORDER BY j."onCallDutyPolicyId""#,
    )
    .bind(setting_id)
    .fetch_all(pool)
    .await
}

fn count(value: usize, one: &str, other: &str) -> String {
    format!(
        "{value}{NO_BREAK_SPACE}{}",
        if value == 1 { one } else { other }
    )
}

/// `describeCloudTagResource`: what a resource is, in a line - "web-4 (EC2 Instance, AWS
/// account prod)".
pub fn describe_resource(notice: &Notice) -> String {
    let named = type_display_name(&notice.provider, &notice.resource_type);
    let resource_type = if named.is_empty() {
        notice.resource_type.clone()
    } else {
        named
    };
    let place = if notice.account_name.is_empty() {
        provider_label(&notice.provider)
    } else {
        format!(
            "{} account {}",
            provider_label(&notice.provider),
            notice.account_name
        )
    };
    format!("{} ({resource_type}, {place})", notice.resource_name)
}

/// `describeCloudTagMissing`: what a resource lacks, in a line - "team, suggested: payments
/// (from its owner team, Payments); env".
pub fn describe_missing(missing: &[Missing]) -> String {
    missing
        .iter()
        .map(|item| {
            let what = match (&item.problem, &item.value) {
                (Problem::NotAllowed, Some(value)) => {
                    format!("{} (has \"{value}\", which is not allowed)", item.key)
                }
                _ => item.key.clone(),
            };
            match &item.suggestion {
                None => what,
                Some(suggestion) => format!(
                    "{what}, suggested: {} (from {}{})",
                    suggestion.value,
                    suggestion.source.words(),
                    suggestion
                        .detail
                        .as_ref()
                        .map(|detail| format!(", {detail}"))
                        .unwrap_or_default()
                ),
            }
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// `getCloudTagEmailSubject`: the one resource the email names, or how many.
pub fn email_subject(notices: &[Notice]) -> String {
    match notices {
        [only] => format!(
            "A new cloud resource is missing required tags: {}",
            only.resource_name
        ),
        _ => format!(
            "{} missing required tags",
            count(
                notices.len(),
                "new cloud resource is",
                "new cloud resources are"
            )
        ),
    }
}

/// `getCloudTagPurposes`: what each tag the resources lack is for, as the project described
/// it, a line each - the rule each resource's account requires, once for each key and purpose.
pub fn purposes(notices: &[Notice], rules: &[Rule]) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for notice in notices {
        let account = notice.account_row_id.map(|id| id.to_string());
        let account_rules = rules_for_account(rules, account.as_deref());
        for item in &notice.missing {
            let rule = account_rules.iter().find(|candidate| {
                normalize_cloud_tag_key(&candidate.key) == normalize_cloud_tag_key(&item.key)
            });
            let purpose = rule
                .and_then(|rule| rule.description.as_deref())
                .map(js::trim)
                .unwrap_or_default();
            let line = format!(
                "{}: {purpose}",
                rule.map_or(item.key.as_str(), |rule| rule.key.as_str())
            );
            if !purpose.is_empty() && !lines.contains(&line) {
                lines.push(line);
            }
        }
    }
    lines
}

/// `getCloudTagEmailHtml`: the email's body, every value escaped.
pub fn email_html(notices: &[Notice], tags_link: Option<&str>, rules: &[Rule]) -> SafeHtml {
    let shown: Vec<&Notice> = notices.iter().take(EMAIL_MAX_RESOURCES).collect();
    let mut paragraphs = vec![SafeHtml::new().text(if notices.len() == 1 {
        "This cloud resource was created without the tags your project requires. Tag it, or the code that declares it, so what it costs is counted for the right team."
    } else {
        "These cloud resources were created without the tags your project requires. Tag each one, or the code that declares it, so what they cost is counted for the right team."
    })];
    for notice in &shown {
        let mut lines = vec![SafeHtml::new()
            .lit("<b>")
            .text(&describe_resource(notice))
            .lit("</b>")];
        if let Some(actor) = notice
            .creator_actor
            .as_deref()
            .filter(|actor| !actor.is_empty())
        {
            lines.push(SafeHtml::new().text(&format!("Created by {actor}.")));
        }
        lines.push(
            SafeHtml::new().text(&format!("Missing: {}.", describe_missing(&notice.missing))),
        );
        match notice
            .declared_code
            .as_deref()
            .filter(|code| !code.is_empty())
        {
            Some(code) => lines.push(SafeHtml::new().text(&format!(
                "Declared by {code}: add the tags there, or the next deploy takes them off again."
            ))),
            None => {
                for command in notice
                    .missing
                    .iter()
                    .filter_map(|item| item.command.as_deref())
                {
                    lines.push(
                        SafeHtml::new()
                            .text("To tag it:")
                            .lit(" <code>")
                            .text(command)
                            .lit("</code>"),
                    );
                }
            }
        }
        paragraphs.push(SafeHtml::join(&lines, " <br/> "));
    }
    if notices.len() > shown.len() {
        paragraphs.push(SafeHtml::new().text(&format!(
            "And {}.",
            count(notices.len() - shown.len(), "more", "more")
        )));
    }
    let shown_notices: Vec<Notice> = shown.iter().map(|notice| (*notice).clone()).collect();
    let purposes = purposes(&shown_notices, rules);
    if !purposes.is_empty() {
        let mut lines = vec![SafeHtml::new().text("What the tags are for:")];
        lines.extend(purposes.iter().map(|line| SafeHtml::new().text(line)));
        paragraphs.push(SafeHtml::join(&lines, " <br/> "));
    }
    if let Some(link) = tags_link {
        paragraphs.push(
            SafeHtml::new()
                .text("Every resource without its tags is on Cloud, Tags:")
                .lit(" <br/> ")
                .link(link, link),
        );
    }
    SafeHtml::join(&paragraphs, " <br/><br/> ")
}

/// `readOwners`: the users and the members of the teams that own each resource.
async fn read_owners(
    pool: &PgPool,
    project_id: Uuid,
    resource_ids: &[Uuid],
) -> Result<BTreeMap<Uuid, Vec<Uuid>>, sqlx::Error> {
    let mut owners: BTreeMap<Uuid, Vec<Uuid>> = BTreeMap::new();
    if resource_ids.is_empty() {
        return Ok(owners);
    }
    let mut add = |resource: Uuid, user: Uuid| {
        let users = owners.entry(resource).or_default();
        if !users.contains(&user) {
            users.push(user);
        }
    };
    let users: Vec<(Option<Uuid>, Option<Uuid>)> = sqlx::query_as(
        r#"SELECT "cloudResourceId", "userId" FROM "CloudResourceOwnerUser"
           WHERE "projectId" = $1 AND "cloudResourceId" = ANY($2) AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC, "_id" ASC
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(resource_ids)
    .bind(LIMIT_MAX)
    .fetch_all(pool)
    .await?;
    for (resource, user) in users {
        if let (Some(resource), Some(user)) = (resource, user) {
            add(resource, user);
        }
    }
    let members: Vec<(Option<Uuid>, Option<Uuid>)> = sqlx::query_as(
        r#"SELECT o."cloudResourceId", m."userId"
           FROM "CloudResourceOwnerTeam" o
           JOIN "TeamMember" m ON m."teamId" = o."teamId" AND m."projectId" = $1
                AND m."hasAcceptedInvitation" = TRUE AND m."deletedAt" IS NULL
           WHERE o."projectId" = $1 AND o."cloudResourceId" = ANY($2) AND o."deletedAt" IS NULL
           ORDER BY o."createdAt" ASC, o."_id" ASC, m."createdAt" ASC, m."_id" ASC
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(resource_ids)
    .bind(LIMIT_MAX)
    .fetch_all(pool)
    .await?;
    for (resource, user) in members {
        if let (Some(resource), Some(user)) = (resource, user) {
            add(resource, user);
        }
    }
    Ok(owners)
}

/// `readTellable`: the members who may be told - on the project, holding one of `must_hold`
/// (any, with none), and able to read its cloud resources - their addresses by user, in the
/// order the project's members are read. The next run asks again about those of whom it could not
/// be read what they may do.
async fn read_tellable(
    pool: &PgPool,
    project_id: Uuid,
    user_ids: Option<&[Uuid]>,
    must_hold: Option<&[&str]>,
    telling: &mut Telling<'_>,
) -> Result<Members, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT m."userId", u."email"
           FROM "TeamMember" m
           JOIN "User" u ON u."_id" = m."userId" AND u."deletedAt" IS NULL
           WHERE m."projectId" = $1 AND m."hasAcceptedInvitation" = TRUE AND m."deletedAt" IS NULL
             AND ($2::uuid[] IS NULL OR m."userId" = ANY($2))
           ORDER BY m."createdAt" ASC, m."_id" ASC
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(user_ids)
    .bind(LIMIT_MAX)
    .fetch_all(pool)
    .await?;
    let readers: &[&str] = find_table("CloudResource")
        .map(|table| table.read_permissions())
        .unwrap_or_default();
    let project = project_id.to_string();
    let mut members = Members::default();
    for row in rows {
        let Some(user_id) = row.try_get::<Option<Uuid>, _>("userId")? else {
            continue;
        };
        let email = row
            .try_get::<Option<String>, _>("email")?
            .map(|email| js::trim(&email).to_string())
            .unwrap_or_default();
        let is_known = members.tellable.iter().any(|(seen, _)| *seen == user_id);
        if email.is_empty() || is_known || members.unknown.contains(&user_id) {
            continue;
        }
        let props = match props_of_person_in_project(pool, &user_id.to_string(), &project).await {
            Ok(props) => props,
            Err(error) => {
                telling.ask_again_about(
                    user_id,
                    format!("what they may read could not be found out: {error}"),
                );
                members.unknown.push(user_id);
                continue;
            }
        };
        if is_project_member(&props, &project)
            && holds_any_of(&props, &project, readers)
            && must_hold.is_none_or(|must_hold| holds_any_of(&props, &project, must_hold))
        {
            members.tellable.push((user_id, email));
        }
    }
    Ok(members)
}

/// `getRecipients`: who is told of each resource, and what - its creator and owners who may
/// read the project's cloud resources, else the project's owners.
async fn recipients(
    pool: &PgPool,
    project_id: Uuid,
    notices: &[Notice],
    telling: &mut Telling<'_>,
) -> Result<Vec<Recipient>, sqlx::Error> {
    let resource_ids: Vec<Uuid> = notices.iter().map(|notice| notice.resource_id).collect();
    let owners = read_owners(pool, project_id, &resource_ids).await?;
    let mut wanted: Vec<(Uuid, Vec<Uuid>)> = Vec::with_capacity(notices.len());
    let mut everyone: BTreeSet<Uuid> = BTreeSet::new();
    for notice in notices {
        let mut users = owners.get(&notice.resource_id).cloned().unwrap_or_default();
        if let Some(creator) = notice.creator_user_id {
            if !users.contains(&creator) {
                users.push(creator);
            }
        }
        everyone.extend(users.iter().copied());
        wanted.push((notice.finding_id, users));
    }
    let everyone: Vec<Uuid> = everyone.into_iter().collect();
    let members = if everyone.is_empty() {
        Members::default()
    } else {
        read_tellable(pool, project_id, Some(everyone.as_slice()), None, telling).await?
    };
    let mut project_owners: Option<Vec<(Uuid, String)>> = None;
    let mut by_user: Vec<Recipient> = Vec::new();
    for notice in notices {
        let answer_for_it = wanted
            .iter()
            .find(|(finding, _)| *finding == notice.finding_id)
            .map(|(_, users)| users.clone())
            .unwrap_or_default();
        let users: Vec<Uuid> = answer_for_it
            .iter()
            .filter(|user| members.tellable.iter().any(|(id, _)| id == *user))
            .copied()
            .collect();
        let is_unknown = |user: &Uuid| members.unknown.contains(user);
        if users.is_empty() && answer_for_it.iter().any(is_unknown) {
            // The next run says whether they can be told.
            continue;
        }
        let (users, emails): (Vec<Uuid>, &[(Uuid, String)]) = if users.is_empty() {
            // Nobody who made or owns it can be told: the project's owners are.
            if project_owners.is_none() {
                let holds = Some(["ProjectOwner"].as_slice());
                let owners = read_tellable(pool, project_id, None, holds, telling).await?;
                project_owners = Some(owners.tellable);
            }
            let owners = project_owners.as_deref().unwrap_or_default();
            (owners.iter().map(|(id, _)| *id).collect(), owners)
        } else {
            (users, &members.tellable)
        };
        for user in users {
            let Some((_, email)) = emails.iter().find(|(id, _)| *id == user) else {
                continue;
            };
            match by_user
                .iter_mut()
                .find(|recipient| recipient.user_id == user)
            {
                Some(recipient) => recipient.notices.push(notice.clone()),
                None => by_user.push(Recipient {
                    user_id: user,
                    email: email.clone(),
                    notices: vec![notice.clone()],
                }),
            }
        }
    }
    Ok(by_user)
}

/// `getTagsLink`: Cloud > Tags of the project.
fn tags_link(dashboard_url: &str, project_id: Uuid) -> String {
    format!(
        "{}/{project_id}/cloud/tags",
        dashboard_url.trim_end_matches('/')
    )
}

/// `getAlertFingerprint`: an account's alert for an hour, never raised twice -
/// `cloud-required-tags:<account>:2026-11-24T10`.
pub fn alert_fingerprint(account_row_id: &str, now: DateTime<Utc>) -> String {
    let hour: String = now
        .to_rfc3339_opts(SecondsFormat::Millis, true)
        .chars()
        .take(13)
        .collect();
    format!("cloud-required-tags:{account_row_id}:{hour}")
}

/// The alert's title and description for one account's notices.
pub fn alert_words(notices: &[Notice]) -> (String, String) {
    let title = match notices {
        [only] => format!(
            "A new cloud resource is missing required tags: {}",
            only.resource_name
        ),
        _ => {
            let account = notices
                .first()
                .map(|notice| notice.account_name.as_str())
                .unwrap_or_default();
            format!(
                "{} missing required tags{}",
                count(
                    notices.len(),
                    "new cloud resource is",
                    "new cloud resources are"
                ),
                if account.is_empty() {
                    String::new()
                } else {
                    format!(" in {account}")
                }
            )
        }
    };
    let description = notices
        .iter()
        .take(EMAIL_MAX_RESOURCES)
        .map(|notice| {
            format!(
                "- {}{}: missing {}.",
                describe_resource(notice),
                notice
                    .creator_actor
                    .as_deref()
                    .filter(|actor| !actor.is_empty())
                    .map(|actor| format!(", created by {actor}"))
                    .unwrap_or_default(),
                describe_missing(&notice.missing)
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    (title, description)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloud_tags::rules::{Suggestion, SuggestionSource};
    use ou_cache::LocalCacheBackend;
    use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
    use ou_notifications::test_mail::TestMail;
    use ou_workers::catalog::DomainExecutorRegistry;
    use ou_workers::owed_notices::register_notice;
    use ou_workers::testing::{run_owed_notices, seed, seed_project};
    use serde_json::json;
    use std::sync::Arc;

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

    const SUBJECT: &str = "A new cloud resource is missing required tags: web-1";

    /// The project Acme of Ada and Ben, which requires the tag team, and a resource without it
    /// that nobody owns: the two are owed a notice of it, as the watcher writes it down.
    struct World {
        pool: PgPool,
        mail: TestMail,
        jobs: DomainExecutorRegistry,
        project: Uuid,
        finding: Uuid,
    }

    impl World {
        async fn over(pool: PgPool) -> TestResult<Self> {
            let (project, _) = seed_project(&pool, &["ada", "ben"]).await?;
            let tag = json!({ "tagKey": "team" });
            seed(&pool, project, "CloudRequiredTag", tag).await?;
            let resource = json!({
                "name": "web-1", "cloudProvider": "aws",
                "cloudResourceType": "AWS::EC2::Instance", "cloudTags": {},
            });
            let resource = seed(&pool, project, "CloudResource", resource).await?;
            let finding = json!({
                "cloudResourceId": resource, "foundAt": Utc::now(),
                "missingTags": [{ "key": "team", "problem": "missing" }],
            });
            let finding = seed(&pool, project, "CloudTagFinding", finding).await?;

            let mail = TestMail::default();
            let service = Arc::new(PgService::new(
                Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
                PgServiceConfig::default(),
            ));
            let cache = Arc::new(LocalCacheBackend::new(100));
            let deps = ExecutorDeps::new(pool.clone(), Arc::clone(&service), cache)
                .with_mail_service(mail.service(service));
            let mut jobs = DomainExecutorRegistry::ported_only();
            register_notice::<NewResources>(&mut jobs, &deps);

            let untold = untold_findings(&pool, project, 10).await?;
            assert_eq!(
                untold.iter().map(|one| one.id).collect::<Vec<_>>(),
                [finding]
            );
            let owed = NewResources {
                project_id: project,
                findings: vec![finding],
                held_back: Vec::new(),
                is_one_each: false,
                at: Utc::now(),
            };
            owed.write_down(&pool).await?;
            // No second notice tells of it, whatever becomes of the first.
            assert!(untold_findings(&pool, project, 10).await?.is_empty());
            Ok(Self {
                pool,
                mail,
                jobs,
                project,
                finding,
            })
        }

        /// Runs the notice, as long as it is owed: what it failed with.
        async fn tell(&self) -> TestResult<Vec<String>> {
            Ok(run_owed_notices(&self.jobs, &self.pool).await?)
        }

        /// Whether the finding counts as told.
        async fn is_told(&self) -> TestResult<bool> {
            let told = sqlx::query_scalar(
                r#"SELECT "notifiedAt" IS NOT NULL FROM "CloudTagFinding" WHERE "_id" = $1"#,
            );
            Ok(told.bind(self.finding).fetch_one(&self.pool).await?)
        }
    }

    fn emails(to: &[&str]) -> Vec<(String, String)> {
        let email = |name: &&str| (format!("{name}@example.com"), SUBJECT.to_string());
        to.iter().map(email).collect()
    }

    #[tokio::test]
    async fn whoever_could_not_be_told_of_a_new_resource_is_told_by_the_next_run() -> TestResult {
        let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let world = World::over(pool).await?;

        // What they may read cannot be found out: nobody is left out for it.
        let rename = |from: &str, to: &str| {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"ALTER TABLE "{from}" RENAME TO "{to}""#
            )))
        };
        rename("TeamPermission", "TeamPermissionAway")
            .execute(&world.pool)
            .await?;
        assert_eq!(world.tell().await?.len(), 1);
        assert!(world.mail.taken().is_empty());
        rename("TeamPermissionAway", "TeamPermission")
            .execute(&world.pool)
            .await?;

        // Ada's address refuses the email: Ben has his, and the resource does not count as told.
        world.mail.refuse_address("ada@example.com");
        assert_eq!(world.tell().await?.len(), 1);
        assert_eq!(world.mail.taken(), emails(&["ben"]));
        assert!(!world.is_told().await?);

        world.mail.take_every_address();
        assert!(world.tell().await?.is_empty());
        assert_eq!(world.mail.taken(), emails(&["ben", "ada"]));
        assert!(world.is_told().await?);
        assert!(world.tell().await?.is_empty());
        assert_eq!(world.mail.taken().len(), 2);
        Ok(())
    }

    #[tokio::test]
    async fn nobody_is_told_of_a_resource_that_was_tagged_in_the_meantime() -> TestResult {
        let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let world = World::over(pool).await?;
        world.mail.refuse(2);
        assert_eq!(world.tell().await?.len(), 1);
        sqlx::query(r#"UPDATE "CloudTagFinding" SET "resolvedAt" = now() WHERE "projectId" = $1"#)
            .bind(world.project)
            .execute(&world.pool)
            .await?;
        assert!(world.tell().await?.is_empty());
        assert!(world.mail.taken().is_empty());
        assert!(!world.is_told().await?);
        Ok(())
    }

    fn notice(name: &str, missing: Vec<Missing>) -> Notice {
        Notice {
            finding_id: Uuid::new_v4(),
            resource_id: Uuid::new_v4(),
            resource_name: name.to_string(),
            provider: "aws".to_string(),
            resource_type: "AWS::EC2::Instance".to_string(),
            account_row_id: None,
            account_name: "prod".to_string(),
            creator_actor: Some("alice@example.com".to_string()),
            creator_user_id: None,
            missing,
            declared_code: None,
        }
    }

    fn missing_team() -> Missing {
        Missing {
            key: "team".to_string(),
            problem: Problem::Missing,
            value: None,
            suggestion: Some(Suggestion {
                key: "team".to_string(),
                value: "payments".to_string(),
                source: SuggestionSource::OwnerTeam,
                detail: Some("Payments".to_string()),
                count: None,
            }),
            command: Some(
                "aws resourcegroupstaggingapi tag-resources --tags team=payments".to_string(),
            ),
        }
    }

    #[test]
    fn an_email_names_each_resource_what_it_lacks_and_how_to_tag_it() {
        let env = Missing {
            key: "env".to_string(),
            problem: Problem::NotAllowed,
            value: Some("<qa>".to_string()),
            suggestion: None,
            command: None,
        };
        let one = notice("web-4", vec![missing_team(), env]);
        assert_eq!(
            describe_resource(&one),
            "web-4 (EC2 Instance, AWS account prod)"
        );
        assert_eq!(
            describe_missing(&one.missing),
            "team, suggested: payments (from its owner team, Payments); env (has \"<qa>\", which is not allowed)"
        );
        assert_eq!(
            email_subject(std::slice::from_ref(&one)),
            "A new cloud resource is missing required tags: web-4"
        );
        let rules = vec![Rule {
            id: "1".to_string(),
            key: "Team".to_string(),
            allowed_values: Vec::new(),
            cloud_account_id: None,
            description: Some(" Who pays for it. ".to_string()),
        }];
        let html = email_html(
            std::slice::from_ref(&one),
            Some("https://oneuptime.example.com/dashboard/p/cloud/tags"),
            &rules,
        );
        assert!(
            html.starts_with("This cloud resource was created without the tags"),
            "{html}"
        );
        assert!(
            html.contains("<b>web-4 (EC2 Instance, AWS account prod)</b>"),
            "{html}"
        );
        assert!(html.contains("Created by alice@example.com."), "{html}");
        assert!(html.contains("&quot;&lt;qa&gt;&quot;"), "{html}");
        assert!(html.contains("To tag it: <code>aws resourcegroupstaggingapi tag-resources --tags team=payments</code>"), "{html}");
        assert!(
            html.contains("What the tags are for: <br/> Team: Who pays for it."),
            "{html}"
        );
        assert!(html.ends_with("<a href=\"https://oneuptime.example.com/dashboard/p/cloud/tags\">https://oneuptime.example.com/dashboard/p/cloud/tags</a>"), "{html}");
        let many: Vec<Notice> = (0..27)
            .map(|n| notice(&format!("web-{n}"), vec![missing_team()]))
            .collect();
        assert_eq!(
            email_subject(&many),
            "27\u{a0}new cloud resources are missing required tags"
        );
        let html = email_html(&many, None, &[]);
        assert!(html.contains("And 2\u{a0}more."), "{html}");
        assert!(
            html.starts_with("These cloud resources were created"),
            "{html}"
        );
        let mut declared = notice("stack-1", vec![missing_team()]);
        declared.declared_code = Some("CloudFormation stack \"web\"".to_string());
        let html = email_html(&[declared], None, &[]);
        assert!(
            html.contains("Declared by CloudFormation stack &quot;web&quot;: add the tags there"),
            "{html}"
        );
        assert!(!html.contains("To tag it:"), "{html}");
    }

    #[test]
    fn an_alert_is_known_by_its_account_and_hour() {
        let now = DateTime::parse_from_rfc3339("2026-11-24T10:42:00Z")
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default();
        assert_eq!(
            alert_fingerprint("acc", now),
            "cloud-required-tags:acc:2026-11-24T10"
        );
        let (title, description) = alert_words(&[
            notice("web-1", vec![missing_team()]),
            notice("web-2", vec![missing_team()]),
        ]);
        assert_eq!(
            title,
            "2\u{a0}new cloud resources are missing required tags in prod"
        );
        assert_eq!(
            description.lines().next(),
            Some("- web-1 (EC2 Instance, AWS account prod), created by alice@example.com: missing team, suggested: payments (from its owner team, Payments).")
        );
        assert_eq!(
            tags_link("https://x/dashboard/", Uuid::nil()),
            format!("https://x/dashboard/{}/cloud/tags", Uuid::nil())
        );
    }
}
