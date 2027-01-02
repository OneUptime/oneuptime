//! A record that names a parent and a part of it names a part of that very parent (#18094): a
//! person in a layer the on-call schedule of the layer, a status page's resource a group of the
//! page, and an attempt of an incoming call a rule of the policy. Whom an escalation rule pages
//! is in `on_call_policies`.

use crate::server::{allow, Caller, Grant, Server, TestResult};
use http::{Method, StatusCode};
use serde_json::{json, Value};
use sqlx::AssertSqlSafe;
use uuid::Uuid;

/// A record that names a parent and a part of it.
struct Kind {
    path: &'static str,
    table: &'static str,
    /// Its relations naming the two: each has an ID column.
    parent: &'static str,
    part: &'static str,
    /// What a write is told whose part is another parent's.
    refusal: &'static str,
    /// The role, and the one permission, that add it to the parents they reach; none for what
    /// only owners and admins add.
    grants: Option<[&'static str; 2]>,
    /// The parent's tables of its labels and of its owners.
    labels: &'static str,
    owners: &'static str,
}

const IN_A_LAYER: Kind = Kind {
    path: "/on-call-duty-schedule-layer-user",
    table: "OnCallDutyPolicyScheduleLayerUser",
    parent: "onCallDutyPolicySchedule",
    part: "onCallDutyPolicyScheduleLayer",
    refusal: "The layer is not available in this on-call schedule.",
    grants: Some(["OnCallMember", "CreateOnCallDutyPolicyScheduleLayer"]),
    labels: "OnCallDutyPolicyScheduleLabel",
    owners: "OnCallDutyPolicyScheduleOwnerTeam",
};

const ON_A_PAGE: Kind = Kind {
    path: "/status-page-resource",
    table: "StatusPageResource",
    parent: "statusPage",
    part: "statusPageGroup",
    refusal: "The group this resource is put in belongs to a different status page. Pick a group on the status page the resource is on.",
    grants: Some(["StatusPageMember", "CreateStatusPageResource"]),
    labels: "StatusPageLabel",
    owners: "StatusPageOwnerTeam",
};

const AN_ATTEMPT: Kind = Kind {
    path: "/incoming-call-log-item",
    table: "IncomingCallLogItem",
    parent: "incomingCallPolicy",
    part: "incomingCallPolicyEscalationRule",
    refusal: "The escalation rule is not available in this incoming call policy.",
    grants: None,
    labels: "IncomingCallPolicyLabel",
    owners: "IncomingCallPolicyOwnerTeam",
};

const KINDS: [&Kind; 3] = [&IN_A_LAYER, &ON_A_PAGE, &AN_ATTEMPT];

/// A parent and its one part, with what else a record of the kind names of it.
struct Parent {
    id: String,
    part: String,
    /// The call of an incoming call policy.
    call: Option<String>,
}

/// A record as it is stored: its ID, its parent and its part.
type Stored = (String, String, Option<String>);

fn new_id() -> String {
    Uuid::new_v4().to_string()
}

struct Scene {
    server: Server,
    owner: Caller,
}

impl Scene {
    async fn new() -> TestResult<Option<Self>> {
        let Some(server) = Server::start().await? else {
            return Ok(None);
        };
        let team = server.team(&[allow("ProjectOwner", &[])]).await?;
        let owner = server.member_of(&team).await?;
        Ok(Some(Self { server, owner }))
    }

    async fn parent(&self, kind: &Kind) -> TestResult<Parent> {
        let name = new_id();
        let of = |id: &str| json!({ format!("{}Id", kind.parent): id, "order": 1, "name": name });
        let (parents, parts) = match kind.parent {
            "onCallDutyPolicySchedule" => {
                ("OnCallDutyPolicySchedule", "OnCallDutyPolicyScheduleLayer")
            }
            "statusPage" => ("StatusPage", "StatusPageGroup"),
            _ => ("IncomingCallPolicy", "IncomingCallPolicyEscalationRule"),
        };
        let id = self.server.named(parents).await?;
        let mut part = of(&id);
        let mut call = None;
        match parts {
            "OnCallDutyPolicyScheduleLayer" => {
                part["startsAt"] = json!("2026-12-01T00:00:00Z");
                part["handOffTime"] = json!("2026-12-08T00:00:00Z");
            }
            "StatusPageGroup" => part["slug"] = json!(name),
            "IncomingCallPolicyEscalationRule" => {
                let row = json!({ "incomingCallPolicyId": id });
                call = Some(self.server.row("IncomingCallLog", row).await?);
            }
            _ => {}
        }
        let part = self.server.row(parts, part).await?;
        Ok(Parent { id, part, call })
    }

    /// `parent` carries `label`.
    async fn labels(&self, kind: &Kind, parent: &Parent, label: &str) -> TestResult {
        sqlx::query(AssertSqlSafe(format!(
            r#"INSERT INTO "{}" ("{}Id", "labelId") VALUES ($1::uuid, $2::uuid)"#,
            kind.labels, kind.parent
        )))
        .bind(&parent.id)
        .bind(label)
        .execute(&self.server.pool)
        .await?;
        Ok(())
    }

    /// What a request says to add a record of `kind` to `parent`, with `part`, by their IDs.
    async fn data(&self, kind: &Kind, parent: &Parent, part: &str) -> TestResult<Value> {
        let mut data = match kind.table {
            "OnCallDutyPolicyScheduleLayerUser" => json!({ "userId": self.owner.id }),
            "StatusPageResource" => json!({
                "displayName": "Checkout",
                "monitorGroupId": self.server.named("MonitorGroup").await?,
            }),
            _ => json!({ "incomingCallLogId": parent.call }),
        };
        data[format!("{}Id", kind.parent)] = json!(parent.id);
        data[format!("{}Id", kind.part)] = json!(part);
        Ok(data)
    }

    async fn stored(&self, kind: &Kind) -> TestResult<Vec<Stored>> {
        Ok(sqlx::query_as(AssertSqlSafe(format!(
            r#"SELECT _id::text, "{}Id"::text, "{}Id"::text FROM "{}" ORDER BY 1"#,
            kind.parent, kind.part, kind.table
        )))
        .fetch_all(&self.server.pool)
        .await?)
    }

    /// What `caller` is answered to `data`, of which nothing is stored.
    async fn not_added(
        &self,
        caller: &Caller,
        kind: &Kind,
        data: &Value,
    ) -> TestResult<(StatusCode, Value)> {
        let before = self.stored(kind).await?;
        let body = json!({ "data": data });
        let answer = self
            .server
            .ask(caller, Method::POST, kind.path, body)
            .await?;
        assert_eq!(self.stored(kind).await?, before, "{data} {answer:?}");
        Ok(answer)
    }

    /// `caller` is refused `data` for a part of another parent.
    async fn is_refused(&self, caller: &Caller, kind: &Kind, data: Value) -> TestResult {
        let answer = self.not_added(caller, kind, &data).await?;
        let refused = json!({ "error": kind.refusal });
        assert_eq!(
            answer,
            (StatusCode::UNPROCESSABLE_ENTITY, refused),
            "{data}"
        );
        Ok(())
    }

    /// `caller`, who may not read `part`, is answered as if it was not there.
    async fn is_not_there(
        &self,
        caller: &Caller,
        kind: &Kind,
        data: Value,
        part: &str,
    ) -> TestResult {
        let (status, answer) = self.not_added(caller, kind, &data).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{} {answer}", kind.path);
        let words = answer["error"].as_str().ok_or("no words")?;
        assert!(words.contains("not in this project"), "{words}");
        assert!(words.contains(part), "{words}");
        Ok(())
    }

    /// `caller` adds `data` to `parent`, with its part when `has_part`.
    async fn adds(
        &self,
        caller: &Caller,
        kind: &Kind,
        data: Value,
        parent: &Parent,
        has_part: bool,
    ) -> TestResult {
        let id = self.server.create(caller, kind.path, data).await?;
        let part = has_part.then(|| parent.part.clone());
        let stored = (id, parent.id.clone(), part);
        assert!(self.stored(kind).await?.contains(&stored), "{stored:?}");
        Ok(())
    }

    /// A program whose API key has `permissions`.
    async fn program(&self, permissions: &[&str]) -> TestResult<Caller> {
        let data = json!({ "name": new_id(), "expiresAt": "2100-01-01T00:00:00Z" });
        let body = json!({ "data": data });
        let (status, made) = self
            .server
            .ask(&self.owner, Method::POST, "/api-key", body)
            .await?;
        assert_eq!(status, StatusCode::OK, "{made}");
        let id = made["_id"].as_str().ok_or("no id")?;
        for permission in permissions {
            let granted = json!({
                "apiKeyId": id, "permission": permission, "isBlockPermission": false,
            });
            let path = "/api-key-permission";
            self.server.create(&self.owner, path, granted).await?;
        }
        let key = made["apiKey"]["value"].as_str().ok_or("no key")?;
        Ok(Caller::with_key(id, key))
    }

    /// Changes the resource `id` as `caller`.
    async fn changes(
        &self,
        caller: &Caller,
        id: &str,
        data: Value,
    ) -> TestResult<(StatusCode, Value)> {
        let path = format!("{}/{id}", ON_A_PAGE.path);
        let body = json!({ "data": data });
        self.server.ask(caller, Method::PUT, &path, body).await
    }
}

#[tokio::test]
async fn a_record_is_added_with_a_part_of_the_parent_it_names() -> TestResult {
    let Some(scene) = Scene::new().await? else {
        return Ok(());
    };
    let program = scene.program(&["ProjectAdmin"]).await?;
    for kind in KINDS {
        for caller in [&scene.owner, &program] {
            let (parent, other) = (scene.parent(kind).await?, scene.parent(kind).await?);
            let (parent_id, part_id) = (format!("{}Id", kind.parent), format!("{}Id", kind.part));
            // Another parent's part, by its ID and as a record.
            let data = scene.data(kind, &parent, &other.part).await?;
            scene.is_refused(caller, kind, data).await?;
            let mut data = scene.data(kind, &parent, &other.part).await?;
            for (column, relation) in [(&parent_id, kind.parent), (&part_id, kind.part)] {
                data[relation] = json!({ "_id": data[column] });
                data.as_object_mut().ok_or("no object")?.remove(column);
            }
            scene.is_refused(caller, kind, data).await?;

            // Its own, in any case; and none, where a record needs none.
            let data = scene.data(kind, &parent, &parent.part).await?;
            scene.adds(caller, kind, data, &parent, true).await?;
            let data = scene
                .data(kind, &parent, &parent.part.to_uppercase())
                .await?;
            scene.adds(caller, kind, data, &parent, true).await?;
            if kind.table != IN_A_LAYER.table {
                let mut data = scene.data(kind, &parent, &parent.part).await?;
                data[part_id] = Value::Null;
                scene.adds(caller, kind, data, &parent, false).await?;
            }
        }
    }

    // An attempt is of the policy whose number took the call, whatever it names.
    let (called, other) = (
        scene.parent(&AN_ATTEMPT).await?,
        scene.parent(&AN_ATTEMPT).await?,
    );
    let mut data = scene.data(&AN_ATTEMPT, &called, &called.part).await?;
    data["incomingCallPolicyId"] = json!(other.id);
    let owner = &scene.owner;
    scene.adds(owner, &AN_ATTEMPT, data, &called, true).await?;
    let mut data = scene.data(&AN_ATTEMPT, &called, &other.part).await?;
    data["incomingCallPolicyId"] = json!(other.id);
    scene.is_refused(owner, &AN_ATTEMPT, data).await
}

/// An ID that holds a second one is the one its value says, which is stored, whatever type the
/// request or its `data` says it is.
#[tokio::test]
async fn a_part_is_the_one_the_value_of_its_id_says() -> TestResult {
    let Some(scene) = Scene::new().await? else {
        return Ok(());
    };
    let program = scene.program(&["ProjectAdmin"]).await?;
    let types = [None, Some("MonitorSteps"), Some("Recurring")];
    for kind in KINDS {
        let (parent, other) = (scene.parent(kind).await?, scene.parent(kind).await?);
        let refused = json!({ "error": kind.refusal });
        for caller in [&scene.owner, &program] {
            for (body_is, data_is) in types.iter().flat_map(|body| types.map(|data| (body, data))) {
                for relation in [format!("{}Id", kind.part), kind.part.to_string()] {
                    let mut data = scene.data(kind, &parent, &parent.part).await?;
                    data.as_object_mut()
                        .ok_or("no object")?
                        .remove(&format!("{}Id", kind.part));
                    data[&relation] = json!({
                        "_type": "ObjectID", "_id": parent.part, "value": other.part,
                    });
                    if let Some(data_is) = data_is {
                        data["_type"] = json!(data_is);
                    }
                    let mut body = json!({ "data": data });
                    if let Some(body_is) = body_is {
                        body["_type"] = json!(body_is);
                    }
                    let before = scene.stored(kind).await?;
                    let answer = scene
                        .server
                        .ask(caller, Method::POST, kind.path, body.clone())
                        .await?;
                    assert_eq!(scene.stored(kind).await?, before, "{body} {answer:?}");
                    assert_eq!(
                        answer,
                        (StatusCode::UNPROCESSABLE_ENTITY, refused.clone()),
                        "{body}"
                    );
                }
            }
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_grant_reaches_the_parts_of_the_parents_it_reaches() -> TestResult {
    let Some(scene) = Scene::new().await? else {
        return Ok(());
    };
    let server = &scene.server;
    let label = new_id();
    let color = json!({ "name": label, "slug": label, "color": "#000000" });
    let label = scene.server.row("Label", color).await?;
    let labelled: &[&str] = &[&label];
    for (kind, grants) in KINDS.iter().filter_map(|kind| Some((*kind, kind.grants?))) {
        for permission in grants {
            // Limited to a label, to what they own, and to all but those with a label.
            for limit in ["label", "owned", "block"] {
                let limited = match limit {
                    "label" => vec![allow(permission, labelled)],
                    "owned" => vec![Grant {
                        is_owned: true,
                        ..allow(permission, &[])
                    }],
                    _ => {
                        let is_block = true;
                        let blocked = allow(permission, labelled);
                        let blocked = Grant {
                            is_block,
                            ..blocked
                        };
                        vec![allow(grants[0], &[]), blocked]
                    }
                };
                let mut all = vec![allow("Viewer", &[])];
                all.extend(limited);
                let team = server.team(&all).await?;
                let caller = server.member_of(&team).await?;
                let (reached, other) = (scene.parent(kind).await?, scene.parent(kind).await?);
                match limit {
                    "label" => scene.labels(kind, &reached, &label).await?,
                    "owned" => {
                        let mut owner = json!({ "teamId": team });
                        owner[format!("{}Id", kind.parent)] = json!(reached.id);
                        scene.server.row(kind.owners, owner).await?;
                    }
                    _ => scene.labels(kind, &other, &label).await?,
                }

                let data = scene.data(kind, &other, &other.part).await?;
                scene.not_added(&caller, kind, &data).await?;
                let data = scene.data(kind, &reached, &other.part).await?;
                // Who is kept from the other parent as a whole does not read its part either.
                if limit == "block" && permission == grants[0] {
                    let part = &other.part;
                    scene.is_not_there(&caller, kind, data, part).await?;
                } else {
                    scene.is_refused(&caller, kind, data).await?;
                }
                let data = scene.data(kind, &reached, &reached.part).await?;
                scene.adds(&caller, kind, data, &reached, true).await?;
            }
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_resource_is_moved_to_the_groups_of_its_page() -> TestResult {
    let Some(scene) = Scene::new().await? else {
        return Ok(());
    };
    let owner = &scene.owner;
    let (page, other) = (
        scene.parent(&ON_A_PAGE).await?,
        scene.parent(&ON_A_PAGE).await?,
    );
    let mut data = scene.data(&ON_A_PAGE, &page, &page.part).await?;
    data["statusPageGroupId"] = Value::Null;
    let id = scene.server.create(owner, ON_A_PAGE.path, data).await?;
    let group = || async {
        let stored = scene.stored(&ON_A_PAGE).await?;
        let of_resource = stored.into_iter().find(|(stored, ..)| *stored == id);
        TestResult::Ok(of_resource.ok_or("no resource")?.2)
    };
    let refused = (
        StatusCode::UNPROCESSABLE_ENTITY,
        json!({ "error": ON_A_PAGE.refusal }),
    );
    let program = scene.program(&["Viewer", "EditStatusPageResource"]).await?;
    for caller in [owner, &program] {
        for data in [
            json!({ "statusPageGroupId": other.part }),
            json!({ "statusPageGroup": { "_id": other.part }, "displayName": "Payments" }),
        ] {
            let answer = scene.changes(caller, &id, data.clone()).await?;
            assert_eq!(answer, refused, "{data}");
            assert_eq!(group().await?, None);
        }
        let own = json!({ "statusPageGroup": { "_id": page.part } });
        let (status, answer) = scene.changes(caller, &id, own).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(group().await?, Some(page.part.clone()));

        // One that is in another page's group already is changed otherwise, saved as it is, and
        // taken out - and then it does not go back.
        let theirs = Some(other.part.clone());
        sqlx::query(r#"UPDATE "StatusPageResource" SET "statusPageGroupId" = $2::uuid WHERE "_id" = $1::uuid"#)
            .bind(&id)
            .bind(&theirs)
            .execute(&scene.server.pool)
            .await?;
        for (data, left) in [
            (json!({ "displayName": "Payments" }), &theirs),
            (
                json!({ "displayName": "Search", "statusPageGroupId": other.part.to_uppercase() }),
                &theirs,
            ),
            (json!({ "statusPageGroupId": null }), &None),
        ] {
            let (status, answer) = scene.changes(caller, &id, data.clone()).await?;
            assert_eq!(status, StatusCode::OK, "{data} {answer}");
            assert_eq!(group().await?, *left, "{data}");
        }
        let back = json!({ "statusPageGroupId": other.part });
        assert_eq!(scene.changes(caller, &id, back).await?, refused);
    }
    Ok(())
}
