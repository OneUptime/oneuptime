//! An on-call policy's escalation rules, and the people, teams and schedules a rule pages, are
//! added by whoever may change that very policy, whatever their grants are limited to; and
//! whoever goes on a rule names the policy the rule is of (#17969, Node's
//! `OnCallDutyPolicyChildService`).

use crate::server::{allow, Caller, Grant, Server, TestResult};
use http::{Method, StatusCode};
use serde_json::{json, Value};
use uuid::Uuid;

const OF_ANOTHER_POLICY: &str = "The escalation rule is not available in this on-call policy.";

/// Something that goes on an on-call policy.
struct Part {
    path: &'static str,
    /// The permission to add it, and nothing else.
    permission: &'static str,
    /// The field naming whom a rule pages: none for a rule.
    paged: Option<&'static str>,
}

const PARTS: [Part; 4] = [
    Part {
        path: "/on-call-duty-policy-escalation-rule",
        permission: "CreateProjectOnCallDutyPolicyEscalationRule",
        paged: None,
    },
    Part {
        path: "/on-call-duty-policy-escalation-rule-user",
        permission: "CreateProjectOnCallDutyPolicyEscalationRuleUser",
        paged: Some("userId"),
    },
    Part {
        path: "/on-call-duty-policy-escalation-rule-team",
        permission: "CreateProjectOnCallDutyPolicyEscalationRuleTeam",
        paged: Some("teamId"),
    },
    Part {
        path: "/on-call-duty-policy-escalation-rule-schedule",
        permission: "CreateProjectOnCallDutyPolicyEscalationRuleSchedule",
        paged: Some("onCallDutyPolicyScheduleId"),
    },
];

/// The project's parts of every kind, each with its policy, its rule and its creator.
const STORED: &str = r#"
    SELECT _id::text, "onCallDutyPolicyId"::text, _id::text, "createdByUserId"::text
    FROM "OnCallDutyPolicyEscalationRule" WHERE "projectId" = $1::uuid
    UNION ALL
    SELECT _id::text, "onCallDutyPolicyId"::text, "onCallDutyPolicyEscalationRuleId"::text, "createdByUserId"::text
    FROM "OnCallDutyPolicyEscalationRuleUser" WHERE "projectId" = $1::uuid
    UNION ALL
    SELECT _id::text, "onCallDutyPolicyId"::text, "onCallDutyPolicyEscalationRuleId"::text, "createdByUserId"::text
    FROM "OnCallDutyPolicyEscalationRuleTeam" WHERE "projectId" = $1::uuid
    UNION ALL
    SELECT _id::text, "onCallDutyPolicyId"::text, "onCallDutyPolicyEscalationRuleId"::text, "createdByUserId"::text
    FROM "OnCallDutyPolicyEscalationRuleSchedule" WHERE "projectId" = $1::uuid
    ORDER BY 1"#;

/// A stored part: its id, its policy, its rule and its creator.
type Stored = (String, String, String, Option<String>);

/// An on-call policy and its one escalation rule.
struct Policy {
    id: String,
    rule: String,
}

fn new_id() -> String {
    Uuid::new_v4().to_string()
}

/// A project, and whom its rules may page.
struct Scene {
    server: Server,
    owner: Caller,
    team: String,
    schedule: String,
}

impl Scene {
    async fn new() -> TestResult<Option<Self>> {
        let Some(server) = Server::start().await? else {
            return Ok(None);
        };
        let team = server.team(&[allow("ProjectOwner", &[])]).await?;
        let owner = server.member_of(&team).await?;
        let schedule = new_id();
        server
            .run(
                r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", "version", "projectId", "name", "slug") VALUES ($1::uuid, 1, $2::uuid, $1, $1)"#,
                &[&schedule, &server.project],
            )
            .await?;
        Ok(Some(Self {
            server,
            owner,
            team,
            schedule,
        }))
    }

    async fn label(&self) -> TestResult<String> {
        let label = new_id();
        self.server
            .run(
                r##"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color") VALUES ($1::uuid, 1, $2::uuid, $1, $1, '#000000')"##,
                &[&label, &self.server.project],
            )
            .await?;
        Ok(label)
    }

    /// A project none of the callers is in.
    async fn another_project(&self) -> TestResult<String> {
        let project = new_id();
        self.server
            .run(
                r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1::uuid, 1, $1, $1)"#,
                &[&project],
            )
            .await?;
        Ok(project)
    }

    async fn policy_of(&self, project: &str, labels: &[&str]) -> TestResult<Policy> {
        let (id, rule) = (new_id(), new_id());
        self.server
            .run(
                r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug") VALUES ($1::uuid, 1, $2::uuid, $1, $1)"#,
                &[&id, project],
            )
            .await?;
        self.server
            .run(
                r#"INSERT INTO "OnCallDutyPolicyEscalationRule" ("_id", "version", "projectId", "onCallDutyPolicyId", "name", "order") VALUES ($1::uuid, 1, $2::uuid, $3::uuid, 'Level 1', 1)"#,
                &[&rule, project, &id],
            )
            .await?;
        for label in labels {
            self.server
                .run(
                    r#"INSERT INTO "OnCallDutyPolicyLabel" ("onCallDutyPolicyId", "labelId") VALUES ($1::uuid, $2::uuid)"#,
                    &[&id, label],
                )
                .await?;
        }
        Ok(Policy { id, rule })
    }

    /// A policy of the project that carries `labels`.
    async fn policy(&self, labels: &[&str]) -> TestResult<Policy> {
        self.policy_of(&self.server.project, labels).await
    }

    /// Somebody in one team, which has `grants`.
    async fn somebody(&self, grants: &[Grant<'_>]) -> TestResult<Caller> {
        let team = self.server.team(grants).await?;
        self.server.member_of(&team).await
    }

    /// A program whose API key reads the project and has `grant`.
    async fn program(&self, grant: &Grant<'_>) -> TestResult<Caller> {
        let data = json!({ "name": new_id(), "expiresAt": "2100-01-01T00:00:00Z" });
        let (status, made) = self
            .server
            .ask(
                &self.owner,
                Method::POST,
                "/api-key",
                json!({ "data": data }),
            )
            .await?;
        assert_eq!(status, StatusCode::OK, "{made}");
        let id = made["_id"].as_str().ok_or("no id")?;
        for grant in [&allow("Viewer", &[]), grant] {
            let labels: Vec<Value> = grant.labels.iter().map(|id| json!({ "_id": id })).collect();
            let permission = json!({
                "apiKeyId": id, "permission": grant.permission, "labels": labels,
                "isBlockPermission": grant.is_block,
            });
            let path = "/api-key-permission";
            self.server.create(&self.owner, path, permission).await?;
        }
        let key = made["apiKey"]["value"].as_str().ok_or("no key")?;
        Ok(Caller::with_key(id, key))
    }

    /// What a request says of `part` itself: a rule's name and place, or whom a rule pages.
    fn itself(&self, part: &Part) -> Value {
        let Some(paged) = part.paged else {
            return json!({ "name": "Level 2", "order": 2 });
        };
        let whom = match paged {
            "userId" => &self.owner.id,
            "teamId" => &self.team,
            _ => &self.schedule,
        };
        json!({ paged: whom })
    }

    /// `part` of `policy`, and - what a rule pages - on `rule`, by their IDs.
    fn data(&self, part: &Part, policy: &str, rule: &str) -> Value {
        let mut data = self.itself(part);
        data["onCallDutyPolicyId"] = json!(policy);
        if part.paged.is_some() {
            data["onCallDutyPolicyEscalationRuleId"] = json!(rule);
        }
        data
    }

    /// The same, by the records themselves.
    fn data_by_records(&self, part: &Part, policy: &str, rule: &str) -> Value {
        let mut data = self.itself(part);
        data["onCallDutyPolicy"] = json!({ "_id": policy });
        if part.paged.is_some() {
            data["onCallDutyPolicyEscalationRule"] = json!({ "_id": rule });
        }
        data
    }

    async fn stored(&self) -> TestResult<Vec<Stored>> {
        let rows = sqlx::query_as(STORED).bind(&self.server.project);
        Ok(rows.fetch_all(&self.server.pool).await?)
    }

    /// `caller` is refused `data` for `part`, and nothing is stored: the status and the reason.
    async fn refused(
        &self,
        caller: &Caller,
        part: &Part,
        data: Value,
    ) -> TestResult<(StatusCode, String)> {
        let before = self.stored().await?;
        let body = json!({ "data": data });
        let (status, answer) = self
            .server
            .ask(caller, Method::POST, part.path, body)
            .await?;
        assert_ne!(status, StatusCode::OK, "{} {data} {answer}", part.path);
        assert_eq!(self.stored().await?, before, "{} {data}", part.path);
        let reason = answer["error"].as_str().ok_or("no reason")?;
        Ok((status, reason.to_string()))
    }

    /// `caller` adds `data` for `part` to `policy`, which is stored on it, and - what a rule
    /// pages - on its rule: who it says created it.
    async fn added(
        &self,
        caller: &Caller,
        part: &Part,
        policy: &Policy,
        data: Value,
    ) -> TestResult<Option<String>> {
        let sent = format!("{} {data}", part.path);
        let id = self.server.create(caller, part.path, data).await?;
        assert!(!sent.contains(&id), "{sent}");
        let stored = self.stored().await?;
        let (_, on, rule, creator) = stored
            .into_iter()
            .find(|(stored, ..)| *stored == id)
            .ok_or("not stored")?;
        assert_eq!(on, policy.id, "{sent}");
        if part.paged.is_some() {
            assert_eq!(rule, policy.rule, "{sent}");
        }
        Ok(creator)
    }

    /// `caller` adds `part` to `reached`, and not to `other`: neither by naming it, nor by naming
    /// its rule beside the policy they may change.
    async fn reaches_only(
        &self,
        caller: &Caller,
        part: &Part,
        reached: &Policy,
        other: &Policy,
    ) -> TestResult {
        let data = self.data(part, &other.id, &other.rule);
        let (status, reason) = self.refused(caller, part, data).await?;
        let refused = StatusCode::UNPROCESSABLE_ENTITY;
        assert_eq!(status, refused, "{} {reason}", part.path);
        if part.paged.is_some() {
            let data = self.data(part, &reached.id, &other.rule);
            let refusal = self.refused(caller, part, data).await?;
            assert_eq!(refusal, (refused, OF_ANOTHER_POLICY.to_string()));
        }
        let data = self.data(part, &reached.id, &reached.rule);
        self.added(caller, part, reached, data).await?;
        Ok(())
    }
}

#[tokio::test]
async fn a_grant_adds_to_the_policies_it_reaches() -> TestResult {
    let Some(scene) = Scene::new().await? else {
        return Ok(());
    };
    let label = scene.label().await?;
    let labelled: &[&str] = &[&label];
    let reads = || allow("Viewer", &[]);
    for part in &PARTS {
        // Limited to a label: a role, and the permission to add this part alone.
        for permission in ["OnCallMember", part.permission] {
            let caller = scene
                .somebody(&[reads(), allow(permission, labelled)])
                .await?;
            let (reached, other) = (scene.policy(labelled).await?, scene.policy(&[]).await?);
            scene.reaches_only(&caller, part, &reached, &other).await?;
        }

        // Limited to what they own.
        for permission in ["OnCallMember", part.permission] {
            let owned = Grant {
                is_owned: true,
                ..allow(permission, &[])
            };
            let team = scene.server.team(&[reads(), owned]).await?;
            let caller = scene.server.member_of(&team).await?;
            let (reached, other) = (scene.policy(&[]).await?, scene.policy(&[]).await?);
            scene
                .server
                .run(
                    r#"INSERT INTO "OnCallDutyPolicyOwnerTeam" ("_id", "version", "projectId", "onCallDutyPolicyId", "teamId") VALUES ($1::uuid, 1, $2::uuid, $3::uuid, $4::uuid)"#,
                    &[&new_id(), &scene.server.project, &reached.id, &team],
                )
                .await?;
            scene.reaches_only(&caller, part, &reached, &other).await?;
        }

        // All policies but those with a label.
        let blocked = |permission| Grant {
            is_block: true,
            ..allow(permission, labelled)
        };
        let caller = scene
            .somebody(&[allow("OnCallMember", &[]), blocked(part.permission)])
            .await?;
        let (reached, other) = (scene.policy(&[]).await?, scene.policy(labelled).await?);
        scene.reaches_only(&caller, part, &reached, &other).await?;

        // A program, with an API key limited to a label.
        for permission in ["OnCallMember", part.permission] {
            let caller = scene.program(&allow(permission, labelled)).await?;
            let (reached, other) = (scene.policy(labelled).await?, scene.policy(&[]).await?);
            scene.reaches_only(&caller, part, &reached, &other).await?;
        }
    }
    Ok(())
}

#[tokio::test]
async fn whoever_goes_on_a_rule_names_the_policy_it_is_of() -> TestResult {
    let Some(scene) = Scene::new().await? else {
        return Ok(());
    };
    let theirs = scene
        .policy_of(&scene.another_project().await?, &[])
        .await?;
    let (policy, other) = (scene.policy(&[]).await?, scene.policy(&[]).await?);
    let owner = &scene.owner;
    for part in PARTS.iter().filter(|part| part.paged.is_some()) {
        // Another policy's rule, by its ID and as a record.
        for data in [
            scene.data(part, &policy.id, &other.rule),
            scene.data_by_records(part, &policy.id, &other.rule),
        ] {
            let (status, reason) = scene.refused(owner, part, data).await?;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{reason}");
            assert_eq!(reason, OF_ANOTHER_POLICY);
        }
        // A rule there is not, and another project's, with its policy and without.
        for (policy, rule) in [
            (&policy.id, &new_id()),
            (&policy.id, &theirs.rule),
            (&theirs.id, &theirs.rule),
        ] {
            let data = scene.data(part, policy, rule);
            scene.refused(owner, part, data).await?;
        }
        // A policy, or a rule, named twice and not as one record.
        for (field, record) in [
            ("onCallDutyPolicy", &other.id),
            ("onCallDutyPolicyEscalationRule", &other.rule),
        ] {
            for value in [
                json!({ "_id": record }),
                json!(record),
                json!({ "_id": "invalid" }),
                json!({ "name": "Level 1" }),
                json!("invalid"),
                json!(""),
                json!(42),
                json!(true),
                json!({}),
                json!([]),
            ] {
                let mut data = scene.data(part, &policy.id, &policy.rule);
                data[field] = value;
                let sent = data.to_string();
                let (status, reason) = scene.refused(owner, part, data).await?;
                assert_eq!(status, StatusCode::BAD_REQUEST, "{sent} {reason}");
            }
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_policy_and_its_rule_are_named_by_their_ids_or_as_records() -> TestResult {
    let Some(scene) = Scene::new().await? else {
        return Ok(());
    };
    let owner = &scene.owner;
    for part in &PARTS {
        let policy = scene.policy(&[]).await?;
        let data = scene.data_by_records(part, &policy.id, &policy.rule);
        scene.added(owner, part, &policy, data).await?;

        // Both at once, the second in other letters.
        let policy = scene.policy(&[]).await?;
        let mut data = scene.data(part, &policy.id, &policy.rule);
        let in_capitals = [&policy.id, &policy.rule].map(|id| id.to_uppercase());
        let records = scene.data_by_records(part, &in_capitals[0], &in_capitals[1]);
        for name in ["onCallDutyPolicy", "onCallDutyPolicyEscalationRule"] {
            if let Some(record) = records.get(name) {
                data[name] = record.clone();
            }
        }
        scene.added(owner, part, &policy, data).await?;

        // A clear beside an ID disagrees with it (#21317, Node's `assertRelationNamesAgree`).
        let policy = scene.policy(&[]).await?;
        let mut data = scene.data(part, &policy.id, &policy.rule);
        data["onCallDutyPolicy"] = Value::Null;
        let (status, reason) = scene.refused(owner, part, data).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{} {reason}", part.path);
        assert!(
            reason.contains("onCallDutyPolicyId and onCallDutyPolicy"),
            "{} {reason}",
            part.path
        );
    }
    Ok(())
}

#[tokio::test]
async fn whoever_may_change_a_policy_adds_to_it() -> TestResult {
    let Some(scene) = Scene::new().await? else {
        return Ok(());
    };
    let label = scene.label().await?;
    let labelled: &[&str] = &[&label];
    for part in &PARTS {
        let roles = [
            "ProjectOwner",
            "ProjectAdmin",
            "ProjectMember",
            "OnCallAdmin",
            "OnCallMember",
        ];
        let mut may: Vec<Vec<Grant<'_>>> = roles
            .map(|role| vec![allow(role, &[])])
            .into_iter()
            .collect();
        may.extend([
            // The permission to add this part alone, and a read of what it names.
            vec![
                allow(part.permission, &[]),
                allow("ReadProjectOnCallDutyPolicy", &[]),
                allow("ReadProjectOnCallDutyPolicySchedule", &[]),
            ],
            // A grant limited to a label limits no other, and an admin has more than they own.
            vec![allow("OnCallMember", &[]), allow("Viewer", labelled)],
            vec![Grant {
                is_owned: true,
                ..allow("ProjectAdmin", labelled)
            }],
        ]);
        for grants in may {
            let caller = scene.somebody(&grants).await?;
            let policy = scene.policy(&[]).await?;
            // A copy of what somebody else added is a new one, by whoever adds it.
            let mut data = scene.data(part, &policy.id, &policy.rule);
            data["createdByUserId"] = json!(scene.owner.id);
            data["createdByUser"] = json!({ "_id": scene.owner.id });
            data["_id"] = json!(policy.rule);
            let creator = scene.added(&caller, part, &policy, data).await?;
            assert_eq!(creator, Some(caller.id), "{}", grants[0].permission);
        }
        let policy = scene.policy(&[]).await?;
        let mut data = scene.data(part, &policy.id, &policy.rule);
        data["projectId"] = json!(scene.server.project);
        let admin = scene.server.person(true).await?;
        scene.added(&admin, part, &policy, data).await?;
    }
    Ok(())
}

#[tokio::test]
async fn whoever_may_not_change_a_policy_adds_nothing_to_it() -> TestResult {
    let Some(scene) = Scene::new().await? else {
        return Ok(());
    };
    let policy = scene.policy(&[]).await?;
    let theirs = scene.another_project().await?;
    let theirs = scene.policy_of(&theirs, &[]).await?;
    for part in &PARTS {
        let blocked = |permission| Grant {
            is_block: true,
            ..allow(permission, &[])
        };
        for grants in [
            // They read it, are kept from it, or do not read it.
            vec![allow("Viewer", &[])],
            vec![allow("OnCallMember", &[]), blocked("OnCallMember")],
            vec![allow("OnCallMember", &[]), blocked(part.permission)],
            vec![allow(part.permission, &[])],
        ] {
            let caller = scene.somebody(&grants).await?;
            let data = scene.data(part, &policy.id, &policy.rule);
            let (status, reason) = scene.refused(&caller, part, data).await?;
            let refused = StatusCode::UNPROCESSABLE_ENTITY;
            assert_eq!(status, refused, "{} {reason}", part.path);
        }
        // On another project's policy, and on none.
        for (field, value) in [
            ("onCallDutyPolicyId", json!(theirs.id)),
            ("onCallDutyPolicyId", Value::Null),
            ("onCallDutyPolicyId", json!("")),
        ] {
            let mut data = scene.data(part, &policy.id, &policy.rule);
            data[field] = value;
            scene.refused(&scene.owner, part, data).await?;
        }
    }
    Ok(())
}
