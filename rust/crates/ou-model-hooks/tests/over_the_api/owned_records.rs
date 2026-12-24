//! What belongs to a record follows its owners (#18503): a permission limited to what a team owns
//! adds, changes and deletes a status page's resources, rules and announcements, a host's log
//! sessions and a service's source maps where the team owns the page, the host or the service.

use crate::server::{allow, Caller, Grant, Server, TestResult};
use http::{Method, StatusCode};
use serde_json::{json, Value};
use sqlx::AssertSqlSafe;
use uuid::Uuid;

/// A kind of record that belongs to another one.
struct Kind {
    path: &'static str,
    table: &'static str,
    /// The table of what it belongs to, and what a record names that by.
    parent: &'static str,
    key: &'static str,
    /// The role that writes such records, and the permissions that each allow one write.
    role: &'static str,
    permissions: &'static [&'static str],
    /// The column a change writes, for a kind that can be changed.
    changes: Option<&'static str>,
    is_deleted: bool,
}

const ANNOUNCEMENT: Kind = Kind {
    path: "/status-page-announcement",
    table: "StatusPageAnnouncement",
    parent: "StatusPage",
    key: "statusPages",
    role: "StatusPageMember",
    permissions: &[
        "CreateStatusPageAnnouncement",
        "EditStatusPageAnnouncement",
        "DeleteStatusPageAnnouncement",
    ],
    changes: Some("title"),
    is_deleted: true,
};

const TEMPLATE: Kind = Kind {
    path: "/status-page-announcement-template",
    table: "StatusPageAnnouncementTemplate",
    permissions: &[
        "CreateStatusPageAnnouncementTemplate",
        "EditStatusPageAnnouncementTemplate",
        "DeleteStatusPageAnnouncementTemplate",
    ],
    ..ANNOUNCEMENT
};

const KINDS: [Kind; 7] = [
    Kind {
        path: "/status-page-resource",
        table: "StatusPageResource",
        key: "statusPageId",
        permissions: &[
            "CreateStatusPageResource",
            "EditStatusPageResource",
            "DeleteStatusPageResource",
        ],
        changes: Some("displayName"),
        ..ANNOUNCEMENT
    },
    Kind {
        path: "/status-page-monitor-rule",
        table: "StatusPageMonitorRule",
        key: "statusPageId",
        permissions: &[
            "CreateStatusPageMonitorRule",
            "EditStatusPageMonitorRule",
            "DeleteStatusPageMonitorRule",
        ],
        changes: Some("name"),
        ..ANNOUNCEMENT
    },
    Kind {
        path: "/status-page-monitor-group-rule",
        table: "StatusPageMonitorGroupRule",
        key: "statusPageId",
        permissions: &[
            "CreateStatusPageMonitorGroupRule",
            "EditStatusPageMonitorGroupRule",
            "DeleteStatusPageMonitorGroupRule",
        ],
        changes: Some("name"),
        ..ANNOUNCEMENT
    },
    ANNOUNCEMENT,
    TEMPLATE,
    Kind {
        path: "/host-log-session",
        table: "HostLogSession",
        parent: "Host",
        key: "hostId",
        role: "HostMember",
        permissions: &["EditHost"],
        changes: Some("status"),
        is_deleted: false,
    },
    Kind {
        path: "/telemetry-source-map",
        table: "TelemetrySourceMap",
        parent: "Service",
        key: "serviceId",
        role: "ServiceAdmin",
        permissions: &["CreateTelemetrySourceMap", "DeleteTelemetrySourceMap"],
        changes: None,
        is_deleted: true,
    },
];

struct Scene {
    server: Server,
    /// A project owner.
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

    /// Somebody who reads everything, and holds `permissions` for what their team owns: with the
    /// team.
    async fn member(&self, permissions: &[&str]) -> TestResult<(Caller, String)> {
        let mut grants = vec![allow("Viewer", &[])];
        grants.extend(permissions.iter().map(|permission| Grant {
            is_owned: true,
            ..allow(permission, &[])
        }));
        let team = self.server.team(&grants).await?;
        Ok((self.server.member_of(&team).await?, team))
    }

    /// Something records of `kind` belong to, which `team` owns.
    async fn parent(&self, kind: &Kind, team: Option<&str>) -> TestResult<String> {
        let id = if kind.parent == "Host" {
            let name = Uuid::new_v4().to_string();
            let host = json!({ "name": name, "slug": name, "hostIdentifier": name });
            self.server.row(kind.parent, host).await?
        } else {
            self.server.named(kind.parent).await?
        };
        if let Some(team) = team {
            let key = match kind.parent {
                "Host" => "hostId",
                "Service" => "serviceId",
                _ => "statusPageId",
            };
            let owner = json!({ key: id, "teamId": team });
            let owners = format!("{}OwnerTeam", kind.parent);
            self.server.row(&owners, owner).await?;
        }
        Ok(id)
    }

    /// What a request says to add a record of `kind` to `parents`.
    async fn data(&self, kind: &Kind, parents: &[&str]) -> TestResult<Value> {
        let mut data = match kind.table {
            "StatusPageResource" => json!({
                "displayName": "Checkout",
                "monitorGroupId": self.server.named("MonitorGroup").await?,
            }),
            "StatusPageAnnouncement" => json!({
                "title": "Checkout",
                "description": "Checkout",
                "showAnnouncementAt": "2026-12-01T00:00:00Z",
            }),
            "StatusPageAnnouncementTemplate" => json!({
                "templateName": "Checkout",
                "title": "Checkout",
                "description": "Checkout",
            }),
            "StatusPageMonitorRule" => json!({
                "name": "Checkout",
                "monitorNamePattern": "Checkout",
            }),
            "StatusPageMonitorGroupRule" => json!({
                "name": "Checkout",
                "monitorGroupNamePattern": "Checkout",
            }),
            "HostLogSession" => json!({}),
            "TelemetrySourceMap" => json!({
                "bundlePath": "checkout.js",
                "serviceVersion": "1.0.0",
                "content": r#"{"version":3,"mappings":""}"#,
            }),
            _ => json!({ "name": "Checkout" }),
        };
        data[kind.key] = if kind.key == ANNOUNCEMENT.key {
            json!(parents)
        } else {
            json!(parents.first())
        };
        Ok(data)
    }

    /// `kind`'s rows, deleted ones left out: each ID with what `kind` changes of it.
    async fn stored(&self, kind: &Kind) -> TestResult<Vec<(String, Option<String>)>> {
        let changed = kind.changes.unwrap_or("_id");
        Ok(sqlx::query_as(AssertSqlSafe(format!(
            r#"SELECT _id::text, "{changed}"::text FROM "{}"
               WHERE "deletedAt" IS NULL ORDER BY 1"#,
            kind.table
        )))
        .fetch_all(&self.server.pool)
        .await?)
    }

    /// `caller` adds nothing with `data`: their team owns not all of what it names.
    async fn is_not_added(&self, caller: &Caller, kind: &Kind, data: Value) -> TestResult {
        let before = self.stored(kind).await?;
        let body = json!({ "data": data });
        let (status, answer) = self
            .server
            .ask(caller, Method::POST, kind.path, body)
            .await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
        let said = answer["error"].as_str().unwrap_or_default();
        assert!(said.ends_with("you or your teams own."), "{answer}");
        assert_eq!(self.stored(kind).await?, before);
        Ok(())
    }

    /// Writes `data` to the record `id` as `caller`.
    async fn change(
        &self,
        caller: &Caller,
        kind: &Kind,
        id: &str,
        data: Value,
    ) -> TestResult<(StatusCode, Value)> {
        let path = format!("{}/{id}", kind.path);
        let body = json!({ "data": data });
        self.server.ask(caller, Method::PUT, &path, body).await
    }

    /// The pages an announcement is on.
    async fn pages_of(&self, id: &str) -> TestResult<Vec<String>> {
        let pages = r#"SELECT "statusPageId"::text FROM "AnnouncementStatusPage"
                       WHERE "announcementId" = $1::uuid ORDER BY 1"#;
        Ok(sqlx::query_scalar(pages)
            .bind(id)
            .fetch_all(&self.server.pool)
            .await?)
    }
}

#[tokio::test]
async fn what_belongs_to_a_record_follows_its_owners() -> TestResult {
    let Some(scene) = Scene::new().await? else {
        return Ok(());
    };
    let server = &scene.server;
    for kind in &KINDS {
        for permissions in [&[kind.role][..], kind.permissions] {
            let case = format!("{} {permissions:?}", kind.table);
            let (caller, team) = scene.member(permissions).await?;
            let ours = scene.parent(kind, Some(&team)).await?;
            let other = scene.parent(kind, None).await?;

            let data = scene.data(kind, &[&other]).await?;
            scene.is_not_added(&caller, kind, data.clone()).await?;
            let others = server.create(&scene.owner, kind.path, data).await?;
            let data = scene.data(kind, &[&ours]).await?;
            let own = server.create(&caller, kind.path, data).await?;

            // Whoever reads everything reads both.
            for id in [&own, &others] {
                let path = format!("{}/{id}/get-item", kind.path);
                let body = json!({ "select": { "_id": true } });
                let (status, read) = server.ask(&caller, Method::POST, &path, body).await?;
                assert_eq!((status, &read["_id"]), (StatusCode::OK, &json!(id)));
            }

            if let Some(column) = kind.changes {
                for id in [&own, &others] {
                    let data = json!({ column: "Cancelled" });
                    scene.change(&caller, kind, id, data).await?;
                }
                let rows = scene.stored(kind).await?;
                let changed = |id: &String| {
                    let row = rows.iter().find(|(stored, _)| stored == id);
                    row.is_some_and(|(_, now)| now.as_deref() == Some("Cancelled"))
                };
                assert_eq!((changed(&own), changed(&others)), (true, false), "{case}");
            }
            if kind.is_deleted {
                for id in [&own, &others] {
                    let path = format!("{}/{id}", kind.path);
                    server
                        .ask(&caller, Method::DELETE, &path, json!({}))
                        .await?;
                }
                let rows = scene.stored(kind).await?;
                let is_there = |id: &String| rows.iter().any(|(stored, _)| stored == id);
                assert_eq!((is_there(&own), is_there(&others)), (false, true), "{case}");
            }
        }
    }
    Ok(())
}

#[tokio::test]
async fn an_announcement_goes_on_the_pages_its_writer_owns() -> TestResult {
    let Some(scene) = Scene::new().await? else {
        return Ok(());
    };
    let server = &scene.server;
    let (caller, team) = scene.member(&[ANNOUNCEMENT.role]).await?;
    let ours = scene.parent(&ANNOUNCEMENT, Some(&team)).await?;
    let ours_too = scene.parent(&ANNOUNCEMENT, Some(&team)).await?;
    let other = scene.parent(&ANNOUNCEMENT, None).await?;
    let another = scene.parent(&ANNOUNCEMENT, None).await?;
    let sorted = |pages: &[&String]| {
        let mut pages: Vec<String> = pages.iter().map(ToString::to_string).collect();
        pages.sort();
        pages
    };

    // On several pages at once when all of them are the team's.
    for kind in [&ANNOUNCEMENT, &TEMPLATE] {
        let data = scene.data(kind, &[&ours, &other]).await?;
        scene.is_not_added(&caller, kind, data).await?;
        let data = scene.data(kind, &[&ours, &ours_too]).await?;
        server.create(&caller, kind.path, data).await?;
    }
    // A template may be for no page: it is the project's.
    let (writer, _) = scene.member(TEMPLATE.permissions).await?;
    let data = scene.data(&TEMPLATE, &[]).await?;
    let template = server.create(&writer, TEMPLATE.path, data).await?;
    let data = json!({ "title": "Cancelled" });
    let (status, answer) = scene.change(&writer, &TEMPLATE, &template, data).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let changed = (template, Some("Cancelled".to_string()));
    assert!(scene.stored(&TEMPLATE).await?.contains(&changed));

    // One that is on another page too keeps that page, and goes on no further one.
    let data = scene.data(&ANNOUNCEMENT, &[&ours, &other]).await?;
    let both = server.create(&scene.owner, ANNOUNCEMENT.path, data).await?;
    let data = json!({ "statusPages": [ours, other, another] });
    let (status, answer) = scene.change(&caller, &ANNOUNCEMENT, &both, data).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
    assert_eq!(scene.pages_of(&both).await?, sorted(&[&ours, &other]));
    let data = json!({ "title": "Checkout", "statusPages": [other, ours_too, ours] });
    let (status, answer) = scene.change(&caller, &ANNOUNCEMENT, &both, data).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let pages = sorted(&[&ours, &other, &ours_too]);
    assert_eq!(scene.pages_of(&both).await?, pages);
    Ok(())
}
