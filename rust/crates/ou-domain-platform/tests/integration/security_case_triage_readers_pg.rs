//! Everyone who may see a security case reads its triage, so OneUptime AI reads for a triage only
//! what every one of them may read, over PostgreSQL with a language model that answers from a
//! script (Node's `SecurityCaseTriageReadsForItsReaders` and
//! `SecurityCaseAIContextPendingInviteeNames` tests, #9612, #9632).

use crate::security_case_triage_pg::ai_project;
use ou_db_pg::testing::fresh_pool;
use ou_domain_platform::security_case_ingest::SecurityDetectionSignal;
use ou_domain_platform::security_signals::entities::SecurityEntity;
use ou_domain_platform::testing::security_case_ai_project::{
    prompt_text, AiProject, Answer, TestResult,
};
use serde_json::{json, Value};
use uuid::Uuid;

const TRIAGE: &str = "Investigation";
/// The address of the host that a label sets apart.
const SET_APART_ADDRESS: &str = "198.51.100.20";

/// What the shop has around its case: of each kind one record everybody reads, and one that
/// carries the label of the payments team.
struct Around {
    label: Uuid,
    /// Who is on the security team, and may see the project's cases.
    analyst: Uuid,
    /// The incident the case declared. It carries the label too.
    declared: Uuid,
}

impl Around {
    async fn of(shop: &AiProject) -> TestResult<Self> {
        let around = Self {
            label: Uuid::new_v4(),
            analyst: Uuid::new_v4(),
            declared: Uuid::new_v4(),
        };
        let Self {
            label,
            analyst,
            declared,
        } = &around;
        let project = shop.id;
        let of_shop = project.simple();
        run(
            shop,
            format!(
                r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug")
                   VALUES ('{analyst}', 1, 'Ana', 'ana@example.com', 'ana-{of_shop}'),
                          (gen_random_uuid(), 1, 'Their Own Name', 'invited@example.com', 'invited-{of_shop}');
                   INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
                   VALUES ('{label}', 1, '{project}', 'payments', 'payments', '#0000ff');
                   INSERT INTO "Host" ("_id", "version", "projectId", "name", "slug", "hostIdentifier", "hostIpAddresses")
                   VALUES (gen_random_uuid(), 1, '{project}', 'Web shop', 'web-{of_shop}', 'web-1.example.com', '198.51.100.10'),
                          (gen_random_uuid(), 1, '{project}', 'Payroll database', 'payroll-{of_shop}', 'db-7.example.com', '{SET_APART_ADDRESS}');
                   INSERT INTO "HostLabel" ("hostId", "labelId")
                   SELECT "_id", '{label}' FROM "Host" WHERE "projectId" = '{project}' AND "name" = 'Payroll database';
                   INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority")
                   VALUES (gen_random_uuid(), 1, '{project}', 'Operational', 'operational-{of_shop}', '#22c55e', 1);
                   INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId")
                   SELECT gen_random_uuid(), 1, '{project}', names.name, lower(names.name) || '-{of_shop}', 'Manual', s."_id"
                   FROM "MonitorStatus" s, (VALUES ('checkout-api'), ('payroll-api')) names(name)
                   WHERE s."projectId" = '{project}';
                   INSERT INTO "MonitorLabel" ("monitorId", "labelId")
                   SELECT "_id", '{label}' FROM "Monitor" WHERE "projectId" = '{project}' AND "name" = 'payroll-api';
                   INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState")
                   VALUES (gen_random_uuid(), 1, '{project}', 'Investigating', 'investigating-{of_shop}', '#ef4444', 1, true);
                   INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
                   VALUES (gen_random_uuid(), 1, '{project}', 'Sev1', 'sev1-{of_shop}', '#ef4444', 1);
                   INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId")
                   SELECT ids.id::uuid, 1, '{project}', ids.title, ids.id || '-{of_shop}', st."_id", se."_id"
                   FROM "IncidentState" st, "IncidentSeverity" se,
                        (VALUES ('{declared}', 'Sign-ins under attack'),
                                ('{open}', 'Web shop is slow'),
                                ('{set_apart}', 'Salaries do not add up')) ids(id, title)
                   WHERE st."projectId" = '{project}' AND se."projectId" = '{project}';
                   INSERT INTO "IncidentLabel" ("incidentId", "labelId")
                   VALUES ('{declared}', '{label}'), ('{set_apart}', '{label}');
                   INSERT INTO "IncidentHost" ("incidentId", "hostId")
                   SELECT i.id::uuid, h."_id" FROM "Host" h, (VALUES ('{open}'), ('{set_apart}')) i(id)
                   WHERE h."projectId" = '{project}' AND h."name" = 'Web shop';"#,
                open = Uuid::new_v4(),
                set_apart = Uuid::new_v4(),
            ),
        )
        .await?;
        // The analyst sees every case; the project sets nothing apart from her.
        around
            .add_team(shop, "Security", &[("ReadSecurityCase", false)])
            .await?;
        around.puts_on_team(shop, "Security", *analyst).await?;
        Ok(around)
    }

    /// A team that holds `permissions`: each for everything, or only for what carries the label.
    async fn add_team(
        &self,
        shop: &AiProject,
        name: &str,
        permissions: &[(&str, bool)],
    ) -> TestResult {
        let (project, label) = (shop.id, self.label);
        let team = Uuid::new_v4();
        run(
            shop,
            format!(
                r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
                   VALUES ('{team}', 1, '{project}', '{name}', '{team}')"#
            ),
        )
        .await?;
        for (permission, only_labelled) in permissions {
            let row = Uuid::new_v4();
            run(
                shop,
                format!(
                    r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission", "scope", "isBlockPermission")
                       VALUES ('{row}', 1, '{project}', '{team}', '{permission}', 'All', false);
                       INSERT INTO "TeamPermissionLabel" ("teamPermissionId", "labelId")
                       SELECT '{row}', '{label}' WHERE {only_labelled}"#
                ),
            )
            .await?;
        }
        Ok(())
    }

    async fn puts_on_team(&self, shop: &AiProject, team: &str, person: Uuid) -> TestResult {
        let project = shop.id;
        run(
            shop,
            format!(
                r#"INSERT INTO "TeamMember" ("version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
                   SELECT 1, '{project}', "_id", '{person}', true FROM "Team"
                   WHERE "projectId" = '{project}' AND "name" = '{team}'"#
            ),
        )
        .await
    }

    /// The payments team reads the project only for its label, and the analyst is on it.
    async fn narrows_the_analyst(&self, shop: &AiProject) -> TestResult {
        self.add_team(shop, "Payments", &[("ProjectMember", true)])
            .await?;
        self.puts_on_team(shop, "Payments", self.analyst).await
    }

    /// A case about both hosts' addresses that declared the incident.
    async fn opens_a_case(&self, shop: &AiProject) -> TestResult<Uuid> {
        let case = shop
            .detect(SecurityDetectionSignal {
                title: "Failed sign-ins".to_string(),
                severity: "High".to_string(),
                fingerprint: "failed-sign-ins".to_string(),
                entities: vec![
                    SecurityEntity::new("Host", "web-1.example.com"),
                    SecurityEntity::new("IP Address", SET_APART_ADDRESS),
                ],
                ..shop.signal()
            })
            .await?;
        let declared = self.declared;
        run(
            shop,
            format!(
                r#"UPDATE "SecurityCase" SET "incidentId" = '{declared}' WHERE "_id" = '{case}'"#
            ),
        )
        .await?;
        Ok(case)
    }
}

async fn run(shop: &AiProject, sql: String) -> TestResult {
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
        .execute(&shop.pool)
        .await?;
    Ok(())
}

/// What a triage of `case` was told: its first message, and what looking for the project's
/// monitors and incidents answered.
async fn told_to_a_triage(shop: &AiProject, case: Uuid) -> TestResult<(String, String)> {
    let before = shop.model.asked().len();
    let report =
        "**Summary**\nThe team's own scanner.\n\nVerdict: benign\nPriority: low\nPlaybook: none";
    shop.triage(
        case,
        [
            Answer::Calls("query_monitors", json!({})),
            Answer::Calls("query_incidents", json!({})),
            Answer::Writes(report.to_string()),
        ],
    )
    .await?;
    assert_eq!(shop.case(case).await?["aiVerdict"], "Likely Benign");
    let asked = shop.model.asked();
    let [first, .., last] = &asked[before..] else {
        return Err("the triage asked the model less than twice".into());
    };
    let first = first.messages[1].content.clone();
    let answers = prompt_text(last).replace(&first, "");
    Ok((first, answers))
}

/// Whether `text` holds each of `expected`, and none of `kept_away`.
fn assert_told(text: &str, expected: &[&str], kept_away: &[&str]) {
    for name in expected {
        assert!(text.contains(name), "{name} is not in: {text}");
    }
    for name in kept_away {
        assert!(!text.contains(name), "{name} is in: {text}");
    }
}

#[tokio::test]
async fn a_triage_reads_and_names_only_what_everyone_who_may_see_its_case_may_read() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let shop = ai_project(&pool).await?;
    let around = Around::of(&shop).await?;
    around.narrows_the_analyst(&shop).await?;
    let case = around.opens_a_case(&shop).await?;

    let (first, answers) = told_to_a_triage(&shop, case).await?;
    assert_told(
        &first,
        &[
            r#"this project's host "Web shop""#,
            "Web shop is slow",
            // The case names the incident it declared to everyone who opens it, its label or not.
            "Sign-ins under attack",
            // An address the case itself carries is the case's, whoever holds it.
            SET_APART_ADDRESS,
        ],
        &["Payroll database", "db-7.example.com", "Salaries"],
    );
    assert_told(
        &answers,
        &["checkout-api", "Web shop is slow", "Sign-ins under attack"],
        &["payroll-api", "Salaries"],
    );

    // Private, the incident it declared is its owners' alone.
    run(
        &shop,
        format!(
            r#"UPDATE "Incident" SET "isPrivate" = true WHERE "_id" = '{}'"#,
            around.declared
        ),
    )
    .await?;
    let again = shop
        .detect(SecurityDetectionSignal {
            title: "Password spray".to_string(),
            severity: "High".to_string(),
            fingerprint: "password-spray".to_string(),
            ..shop.signal()
        })
        .await?;
    run(
        &shop,
        format!(
            r#"UPDATE "SecurityCase" SET "incidentId" = '{}' WHERE "_id" = '{again}'"#,
            around.declared
        ),
    )
    .await?;
    let (first, answers) = told_to_a_triage(&shop, again).await?;
    assert_told(&first, &["Password spray"], &["Sign-ins under attack"]);
    assert_told(&answers, &["checkout-api"], &["Sign-ins under attack"]);
    Ok(())
}

#[tokio::test]
async fn only_what_narrows_somebody_who_may_see_the_case_narrows_its_triage() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let shop = ai_project(&pool).await?;
    let around = Around::of(&shop).await?;
    // Nobody who reads cases is on the payments team: what it reads apart is no reader's.
    around
        .add_team(&shop, "Payments", &[("ProjectMember", true)])
        .await?;
    let case = around.opens_a_case(&shop).await?;
    let (first, answers) = told_to_a_triage(&shop, case).await?;
    assert_told(&first, &["Web shop", "Payroll database"], &[]);
    assert_told(&answers, &["checkout-api", "payroll-api", "Salaries"], &[]);

    // Once the analyst joins it, it is.
    around
        .puts_on_team(&shop, "Payments", around.analyst)
        .await?;
    let other = shop
        .open_case("Password spray", "High", SET_APART_ADDRESS)
        .await?;
    let (first, answers) = told_to_a_triage(&shop, other).await?;
    assert_told(&first, &[SET_APART_ADDRESS], &["Payroll database"]);
    assert_told(&answers, &["checkout-api"], &["payroll-api", "Salaries"]);
    Ok(())
}

#[tokio::test]
async fn a_triage_reads_nothing_until_it_knows_who_reads_it_and_is_tried_again() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let shop = ai_project(&pool).await?;
    let around = Around::of(&shop).await?;
    around.narrows_the_analyst(&shop).await?;
    let case = around.opens_a_case(&shop).await?;
    let away = |from: &str, to: &str| format!(r#"ALTER TABLE "{from}" RENAME TO "{to}""#);
    run(
        &shop,
        away("TeamPermissionLabel", "TeamPermissionLabelAway"),
    )
    .await?;
    shop.triage(case, []).await?;
    let runs = shop.runs(case, TRIAGE).await?;
    assert_eq!(runs[0]["status"], "Queued", "{runs:?}");
    assert!(shop.model.asked().is_empty());
    assert_eq!(shop.case(case).await?["aiVerdict"], Value::Null);

    run(
        &shop,
        away("TeamPermissionLabelAway", "TeamPermissionLabel"),
    )
    .await?;
    let (first, _) = told_to_a_triage(&shop, case).await?;
    assert_told(&first, &["Web shop"], &["Payroll database"]);
    Ok(())
}

#[tokio::test]
async fn a_triage_names_somebody_who_is_only_invited_by_the_name_typed_for_them() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let shop = ai_project(&pool).await?;
    let around = Around::of(&shop).await?;
    let project = shop.id;
    run(
        &shop,
        format!(
            r#"INSERT INTO "TeamMember" ("version", "projectId", "teamId", "userId", "hasAcceptedInvitation", "inviteeName", "inviteeEmail")
               SELECT 1, '{project}', t."_id", u."_id", false, 'Bob from support', u."email"
               FROM "Team" t, "User" u
               WHERE t."projectId" = '{project}' AND u."email" = 'invited@example.com';
               INSERT INTO "HostOwnerUser" ("version", "projectId", "hostId", "userId")
               SELECT 1, '{project}', h."_id", u."_id" FROM "Host" h, "User" u
               WHERE h."projectId" = '{project}' AND h."name" = 'Web shop'
                 AND u."email" IN ('invited@example.com', 'ana@example.com');"#
        ),
    )
    .await?;
    let case = around.opens_a_case(&shop).await?;
    run(
        &shop,
        format!(
            r#"INSERT INTO "SecurityCaseNote" ("version", "projectId", "securityCaseId", "note", "createdByUserId")
               SELECT 1, '{project}', '{case}', 'Looks like the scanner.', "_id" FROM "User"
               WHERE "email" = 'invited@example.com'"#
        ),
    )
    .await?;
    let (first, _) = told_to_a_triage(&shop, case).await?;
    assert_told(
        &first,
        &["Bob from support", "Ana", "Looks like the scanner."],
        &["Their Own Name", "invited@example.com", "ana@example.com"],
    );
    Ok(())
}
