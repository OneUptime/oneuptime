//! What belongs to a record follows its owners (#18503, #18600): a permission limited to what a
//! team owns adds, changes and deletes a status page's resources, rules and announcements, a
//! host's log sessions, a service's source maps, a cloud's budgets and what is attached to a
//! network device where the team owns the page, the host, the service, the cloud or the device. A
//! link between two devices or two sites belongs to both.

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
    /// Whether a request adds one: the others are OneUptime's to add.
    is_added: bool,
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
    is_added: true,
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

const DEVICE_LINK: Kind = Kind {
    path: "/network-device-link",
    table: "NetworkDeviceLink",
    parent: "NetworkDevice",
    key: "fromDeviceId",
    role: "NetworkMember",
    permissions: &[
        "CreateNetworkDeviceLink",
        "EditNetworkDeviceLink",
        "DeleteNetworkDeviceLink",
    ],
    is_added: true,
    changes: Some("name"),
    is_deleted: true,
};

const SITE_LINK: Kind = Kind {
    path: "/network-site-link",
    table: "NetworkSiteLink",
    parent: "NetworkSite",
    key: "fromSiteId",
    permissions: &[
        "CreateNetworkSiteLink",
        "EditNetworkSiteLink",
        "DeleteNetworkSiteLink",
    ],
    ..DEVICE_LINK
};

const KINDS: [Kind; 9] = [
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
        is_added: true,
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
        is_added: true,
        changes: None,
        is_deleted: true,
    },
    Kind {
        path: "/openstack-budget",
        table: "OpenStackBudget",
        parent: "OpenStackCloud",
        key: "openStackCloudId",
        role: "OpenStackMember",
        permissions: &[
            "CreateOpenStackCloud",
            "EditOpenStackCloud",
            "DeleteOpenStackCloud",
        ],
        is_added: true,
        changes: Some("name"),
        is_deleted: true,
    },
    Kind {
        path: "/network-endpoint",
        table: "NetworkEndpoint",
        key: "attachedNetworkDeviceId",
        permissions: &["EditNetworkEndpoint", "DeleteNetworkEndpoint"],
        is_added: false,
        changes: Some("classification"),
        ..DEVICE_LINK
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
        // What a host and a network device are known by on the network, beside a name.
        let known_by = match kind.parent {
            "Host" => Some("hostIdentifier"),
            "NetworkDevice" => Some("hostname"),
            _ => None,
        };
        let id = if let Some(known_by) = known_by {
            let name = Uuid::new_v4().to_string();
            let known = json!({ "name": name, "slug": name, known_by: name });
            self.server.row(kind.parent, known).await?
        } else {
            self.server.named(kind.parent).await?
        };
        if let Some(team) = team {
            self.own(kind, &id, team).await?;
        }
        Ok(id)
    }

    /// Makes `team` an owner of `parent`, something records of `kind` belong to.
    async fn own(&self, kind: &Kind, parent: &str, team: &str) -> TestResult {
        let key = match kind.parent {
            "Host" => "hostId",
            "NetworkDevice" => "networkDeviceId",
            "NetworkSite" => "networkSiteId",
            "OpenStackCloud" => "openStackCloudId",
            "Service" => "serviceId",
            _ => "statusPageId",
        };
        let owner = json!({ key: parent, "teamId": team });
        let owners = format!("{}OwnerTeam", kind.parent);
        self.server.row(&owners, owner).await?;
        Ok(())
    }

    /// The records of `kind` that somebody lists whose team owns `parent`, and whose one
    /// permission is `kind`'s role for what the team owns.
    async fn listed_by_an_owner_of(&self, kind: &Kind, parent: &str) -> TestResult<Vec<String>> {
        let role = Grant {
            is_owned: true,
            ..allow(kind.role, &[])
        };
        let team = self.server.team(&[role]).await?;
        self.own(kind, parent, &team).await?;
        let reader = self.server.member_of(&team).await?;
        let path = format!("{}/get-list", kind.path);
        let asked = json!({ "query": {}, "select": { "_id": true }, "sort": {} });
        let (status, answer) = self.server.ask(&reader, Method::POST, &path, asked).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let rows = answer["data"].as_array().ok_or("no list")?;
        let ids = rows.iter().filter_map(|row| row["_id"].as_str());
        Ok(ids.map(str::to_string).collect())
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
            "NetworkEndpoint" => json!({ "macAddress": Uuid::new_v4().to_string() }),
            "OpenStackBudget" => json!({ "name": "Checkout", "monthlyAmount": 100 }),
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

            let of_ours = scene.data(kind, &[&ours]).await?;
            let of_other = scene.data(kind, &[&other]).await?;
            let (own, others) = if kind.is_added {
                scene.is_not_added(&caller, kind, of_other.clone()).await?;
                let others = server.create(&scene.owner, kind.path, of_other).await?;
                (server.create(&caller, kind.path, of_ours).await?, others)
            } else {
                let others = server.row(kind.table, of_other).await?;
                (server.row(kind.table, of_ours).await?, others)
            };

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

#[tokio::test]
async fn a_link_belongs_to_whoever_owns_one_of_its_ends() -> TestResult {
    let Some(scene) = Scene::new().await? else {
        return Ok(());
    };
    let server = &scene.server;
    for (kind, to) in [(&DEVICE_LINK, "toDeviceId"), (&SITE_LINK, "toSiteId")] {
        for permissions in [&[kind.role][..], kind.permissions] {
            let case = format!("{} {permissions:?}", kind.table);
            let (caller, team) = scene.member(permissions).await?;
            let ours = scene.parent(kind, Some(&team)).await?;
            let other = scene.parent(kind, None).await?;
            let another = scene.parent(kind, None).await?;
            let link =
                |ends: [&str; 2]| json!({ "name": "Uplink", kind.key: ends[0], to: ends[1] });

            // Drawn from or to one of the team's own.
            let others = link([&other, &another]);
            scene.is_not_added(&caller, kind, others.clone()).await?;
            let others = server.create(&scene.owner, kind.path, others).await?;
            let from_ours = link([&ours, &other]);
            let from_ours = server.create(&caller, kind.path, from_ours).await?;
            let to_ours = link([&other, &ours]);
            let to_ours = server.create(&caller, kind.path, to_ours).await?;

            // Listed there too. Whoever reads sites reads all of them, with the links between.
            let listed = scene.listed_by_an_owner_of(kind, &ours).await?;
            let is_listed = [&others, &from_ours, &to_ours].map(|id| listed.contains(id));
            let sites = kind.parent == "NetworkSite";
            assert_eq!(is_listed, [sites, true, true], "{case}");

            // Changed as long as one of its ends is the team's.
            let moved = || json!({ to: another, "name": "Moved" });
            scene.change(&caller, kind, &others, moved()).await?;
            for (id, expected) in [
                (&from_ours, StatusCode::OK),
                (&to_ours, StatusCode::UNPROCESSABLE_ENTITY),
            ] {
                let (status, answer) = scene.change(&caller, kind, id, moved()).await?;
                assert_eq!(status, expected, "{case} {answer}");
            }
            let turned = json!({ kind.key: another, to: ours, "name": "Turned" });
            let (status, answer) = scene.change(&caller, kind, &from_ours, turned).await?;
            assert_eq!(status, StatusCode::OK, "{case} {answer}");
            let now = scene.stored(kind).await?;
            let name_of = |id: &String| {
                let row = now.iter().find(|(stored, _)| stored == id);
                row.and_then(|(_, name)| name.as_deref())
            };
            let names = [&others, &from_ours, &to_ours].map(name_of);
            assert_eq!(
                names,
                [Some("Uplink"), Some("Turned"), Some("Uplink")],
                "{case}"
            );

            for id in [&others, &from_ours, &to_ours] {
                let path = format!("{}/{id}", kind.path);
                server
                    .ask(&caller, Method::DELETE, &path, json!({}))
                    .await?;
            }
            let left = scene.stored(kind).await?;
            let is_left = |id: &String| left.iter().any(|(stored, _)| stored == id);
            let is_left = [&others, &from_ours, &to_ours].map(is_left);
            assert_eq!(is_left, [true, false, false], "{case}");
        }
    }
    Ok(())
}
