//! What a project hid of what OneUptime suggests to it (#22148): whoever opens the record a
//! suggestion is about reads what was hidden there, whoever may do as the suggestion says hides it
//! and brings it back, and somebody who cannot open the record is not told that there is one.

use crate::common::{
    api_key_holding, master_api_key_headers, outsider_headers, project_api_key_headers, TestResult,
};
use crate::support::{refused, Caller, Platform};
use axum::http::StatusCode;
use ou_db_pg::{UserPermission, READ_ONLY_CREDENTIAL_MESSAGE};
use serde_json::{json, Map, Value};
use uuid::Uuid;

const NOT_FOUND: &str = "This resource was not found.";
const NOT_REACHED: &str = "Your permissions do not reach this record.";

/// A kind of suggestion.
#[derive(Clone, Copy)]
struct Kind {
    /// What is suggested (`RecommendationType`), and the kind of record that is kept under.
    of: (&'static str, &'static str),
    /// The table of the record it is about; none for what no table of the project holds.
    table: Option<&'static str>,
    /// What somebody holds who only looks at the record.
    looks: &'static str,
    /// What somebody holds who may do as the suggestion says.
    acts: &'static str,
}

macro_rules! monitor {
    ($resource:literal, $table:literal, $looks:literal) => {
        Kind {
            of: ("Monitor", $resource),
            table: Some($table),
            looks: $looks,
            acts: concat!($looks, ",MonitorMember"),
        }
    };
}

/// A monitor recommended for each kind of resource.
const MONITORS: [Kind; 22] = [
    monitor!("Ceph", "CephCluster", "CephViewer"),
    monitor!("CloudApp", "CloudApp", "AppPlatformViewer"),
    monitor!("CloudResource", "CloudResource", "CloudViewer"),
    monitor!("DataPipeline", "DataPipeline", "DataObservabilityViewer"),
    monitor!("DataStore", "DataStore", "DataObservabilityViewer"),
    monitor!("DatabaseServer", "DatabaseServer", "DatabaseViewer"),
    monitor!(
        "DeviceManagementConnection",
        "DeviceManagementConnection",
        "InventoryViewer"
    ),
    monitor!("Docker", "DockerHost", "DockerViewer"),
    monitor!("DockerSwarm", "DockerSwarmCluster", "DockerSwarmViewer"),
    monitor!("Host", "Host", "HostViewer"),
    monitor!("IoTDevice", "IoTFleet", "IoTViewer"),
    monitor!("Kubernetes", "KubernetesCluster", "KubernetesViewer"),
    monitor!("MessageQueue", "MessageQueue", "QueueViewer"),
    monitor!("OpenStack", "OpenStackCloud", "OpenStackViewer"),
    monitor!("Podman", "PodmanHost", "PodmanViewer"),
    monitor!("Proxmox", "ProxmoxCluster", "ProxmoxViewer"),
    monitor!("RumApplication", "RumApplication", "RumViewer"),
    monitor!(
        "ServerlessFunction",
        "ServerlessFunction",
        "ServerlessViewer"
    ),
    monitor!("Service", "Service", "ServiceViewer"),
    monitor!("StorageArray", "StorageArray", "StorageArrayViewer"),
    monitor!("VMware", "VMwareVCenter", "VMwareViewer"),
    monitor!("XcpNg", "XcpNgPool", "XcpNgViewer"),
];

/// A check suggested for a table.
const CHECK: Kind = Kind {
    of: ("DataCheck", "DataAsset"),
    table: Some("DataAsset"),
    looks: "DataObservabilityViewer",
    acts: "DataObservabilityMember",
};

/// A database the project could connect.
const DATABASE: Kind = Kind {
    of: ("DataSource", "Project"),
    table: Some("DataStore"),
    looks: "DataObservabilityMember",
    acts: "DataObservabilityAdmin",
};

const fn finding(table: &'static str, looks: &'static str, acts: &'static str) -> Kind {
    Kind {
        of: ("SetupHealth", table),
        table: Some(table),
        looks,
        acts,
    }
}

/// Setup Health's findings, by the record each is about.
const FINDINGS: [Kind; 32] = [
    finding("Monitor", "MonitorViewer", "MonitorMember"),
    finding("OnCallDutyPolicy", "OnCallViewer", "OnCallMember"),
    finding("OnCallDutyPolicySchedule", "OnCallViewer", "OnCallMember"),
    Kind {
        table: None,
        ..finding("User", "OnCallViewer", "OnCallMember")
    },
    finding("StatusPage", "StatusPageViewer", "StatusPageMember"),
    finding("StatusPageDomain", "StatusPageViewer", "StatusPageMember"),
    finding("Dashboard", "DashboardMember", "DashboardAdmin"),
    finding("DashboardDomain", "DashboardViewer", "DashboardMember"),
    finding("Form", "FormViewer", "FormAdmin"),
    finding("FormDomain", "FormViewer", "FormAdmin"),
    finding(
        "TelemetryIngestionKey",
        "ReadTelemetryIngestionKey",
        "ReadTelemetryIngestionKey,EditTelemetryIngestionKey",
    ),
    Kind {
        table: None,
        ..finding("Project", "ProjectUser", "ReadProject,EditProject")
    },
    finding(
        "ProjectCallSMSConfig",
        "SettingsMember",
        "SettingsViewer,EditProjectCallSMSConfig",
    ),
    Kind {
        table: Some("ProjectSMTPConfig"),
        ..finding(
            "ProjectSmtpConfig",
            "SettingsMember",
            "SettingsViewer,EditProjectSMTPConfig",
        )
    },
    // Only the project's own roles read these.
    finding("WorkspaceProjectAuthToken", "Viewer", "ProjectMember"),
    finding(
        "WorkspaceNotificationRule",
        "SettingsViewer",
        "SettingsMember",
    ),
    finding("Team", "ProjectUser", "ProjectUser,EditProjectTeam"),
    finding(
        "IncidentOwnerRule",
        "IncidentMember",
        "IncidentViewer,EditIncidentOwnerRule",
    ),
    finding(
        "AlertOwnerRule",
        "AlertMember",
        "AlertViewer,EditAlertOwnerRule",
    ),
    finding(
        "IncidentGroupingRule",
        "IncidentMember",
        "IncidentViewer,EditIncidentGroupingRule",
    ),
    finding(
        "AlertGroupingRule",
        "AlertMember",
        "AlertViewer,EditAlertGroupingRule",
    ),
    finding(
        "IncidentEpisodeOwnerRule",
        "IncidentMember",
        "IncidentViewer,EditIncidentEpisodeOwnerRule",
    ),
    finding(
        "AlertEpisodeOwnerRule",
        "AlertMember",
        "AlertViewer,EditAlertEpisodeOwnerRule",
    ),
    finding("Probe", "SettingsViewer", "SettingsMember"),
    finding("Runner", "RunbookMember", "RunbookAdmin"),
    finding("Host", "HostViewer", "HostMember"),
    finding("KubernetesCluster", "KubernetesViewer", "KubernetesMember"),
    finding("DockerHost", "DockerViewer", "DockerMember"),
    finding("CloudConnection", "CloudMember", "CloudAdmin"),
    finding("SecurityEventConnection", "SecurityMember", "SecurityAdmin"),
    finding(
        "SecurityEventDestination",
        "SecurityMember",
        "SecurityAdmin",
    ),
    finding(
        "DataBiConnection",
        "DataObservabilityMember",
        "DataObservabilityAdmin",
    ),
];

/// The monitor recommended for this kind of resource.
fn monitor_for(resource: &str) -> TestResult<Kind> {
    let mut kinds = MONITORS.into_iter();
    Ok(kinds
        .find(|kind| kind.of.1 == resource)
        .ok_or("no such resource")?)
}

/// A dismissal as people know it: the record it is kept under, and the suggestion.
type Place = (String, String);

/// A record of a project, and one suggestion about it.
struct Suggestion {
    kind: Kind,
    project: String,
    record: Uuid,
}

impl Suggestion {
    /// About a new record of `project`, whose columns hold `given` and, where they need something,
    /// anything.
    async fn new(platform: &Platform, kind: Kind, project: &str, given: Value) -> TestResult<Self> {
        let record = match kind.of.1 {
            "Project" if kind.table.is_none() => Uuid::parse_str(project)?,
            _ => Uuid::new_v4(),
        };
        if let Some(table) = kind.table {
            let mut row = json!({ "_id": record, "projectId": project });
            // A custom domain is told of by the page it leads to.
            let page = match table {
                "StatusPageDomain" => Some(("StatusPage", "statusPageId")),
                "DashboardDomain" => Some(("Dashboard", "dashboardId")),
                "FormDomain" => Some(("Form", "formId")),
                _ => None,
            };
            if let Some((pages, page)) = page {
                let id = Uuid::new_v4();
                row[page] = json!(id);
                keep(platform, pages, json!({ "_id": id, "projectId": project })).await?;
            }
            for (column, value) in given.as_object().into_iter().flatten() {
                row[column] = value.clone();
            }
            keep(platform, table, row).await?;
        }
        Ok(Self {
            kind,
            project: project.to_string(),
            record,
        })
    }

    async fn of(platform: &Platform, kind: Kind) -> TestResult<Self> {
        Self::new(platform, kind, platform.project, json!({})).await
    }

    /// The same suggestion about a record that never was.
    fn about_nothing(&self) -> Self {
        Self {
            record: Uuid::new_v4(),
            project: self.project.clone(),
            ..*self
        }
    }

    /// Where its dismissal is: a database to connect is kept under the project, by its own id.
    fn place(&self) -> Place {
        let record = self.record.to_string();
        match self.kind.of.0 {
            "DataSource" => (self.project.clone(), record),
            _ => (record, "cpu-high".to_string()),
        }
    }

    /// What a request says of it.
    fn named(&self) -> Value {
        let ((kind, kept_under), (resource, suggestion)) = (self.kind.of, self.place());
        json!({
            "recommendationType": kind,
            "recommendationId": suggestion,
            "resourceType": kept_under,
            "resourceId": resource,
        })
    }

    async fn read(&self, platform: &Platform, who: &Caller) -> TestResult<(StatusCode, Value)> {
        let (kind, kept_under) = self.kind.of;
        let asked = json!({
            "recommendationType": kind,
            "resourceType": kept_under,
            "resourceIds": [self.place().0],
        });
        platform
            .post_api(who, "/recommendation-dismissal/read", asked)
            .await
    }

    async fn dismiss(&self, platform: &Platform, who: &Caller) -> TestResult<(StatusCode, Value)> {
        platform
            .post_api(who, "/recommendation-dismissal/dismiss", self.named())
            .await
    }

    /// Hides it as somebody who may, and the id its dismissal has.
    async fn dismissed(&self, platform: &Platform, who: &Caller) -> TestResult<Uuid> {
        let (kind, ..) = self.kind.of;
        assert_eq!(
            self.dismiss(platform, who).await?,
            (StatusCode::OK, json!({})),
            "{kind}: {}",
            self.named()
        );
        let (resource, suggestion) = self.place();
        Ok(sqlx::query_scalar(
            r#"SELECT "_id" FROM "RecommendationDismissal"
               WHERE "recommendationType" = $1 AND "resourceId"::text = $2 AND "recommendationId" = $3"#,
        )
        .bind(kind)
        .bind(resource)
        .bind(suggestion)
        .fetch_one(&platform.pool)
        .await?)
    }
}

async fn restore(
    platform: &Platform,
    who: &Caller,
    dismissal: Uuid,
) -> TestResult<(StatusCode, Value)> {
    let asked = json!({ "dismissalId": dismissal });
    platform
        .post_api(who, "/recommendation-dismissal/restore", asked)
        .await
}

/// The answers of somebody a record is not there for.
fn nothing_told() -> (StatusCode, Value) {
    (StatusCode::OK, json!({ "dismissals": [] }))
}
fn not_found() -> (StatusCode, Value) {
    (StatusCode::NOT_FOUND, refused(NOT_FOUND))
}
fn restored(is_restored: bool) -> (StatusCode, Value) {
    (StatusCode::OK, json!({ "isRestored": is_restored }))
}
fn may_not(why: &str) -> (StatusCode, Value) {
    (StatusCode::UNPROCESSABLE_ENTITY, refused(why))
}

/// Somebody who names the project and is not of it.
fn outsider(platform: &Platform) -> Caller {
    let person: &'static str = Box::leak(Uuid::new_v4().to_string().into_boxed_str());
    outsider_headers(person, platform.project)
}

/// Keeps a row of `table`, whatever else its columns need filled in with anything. What it names of
/// other tables is not looked for: only the record itself is read.
async fn keep(platform: &Platform, table: &str, row: Value) -> TestResult {
    let needed: Vec<(String, String, Option<i32>)> = sqlx::query_as(
        "SELECT column_name::text, data_type::text, character_maximum_length::int
         FROM information_schema.columns
         WHERE table_schema = current_schema() AND table_name = $1
           AND is_nullable = 'NO' AND column_default IS NULL",
    )
    .bind(table)
    .fetch_all(&platform.pool)
    .await?;
    let mut full: Map<String, Value> = needed
        .into_iter()
        .map(|(column, holds, most)| {
            let anything = match holds.as_str() {
                "boolean" => json!(false),
                "integer" | "bigint" | "numeric" | "double precision" => json!(1),
                "json" | "jsonb" => json!({}),
                "date" | "timestamp with time zone" => json!("2026-12-30T00:00:00Z"),
                "uuid" => json!(Uuid::new_v4()),
                _ => {
                    let mut text = Uuid::new_v4().to_string();
                    text.truncate(
                        most.and_then(|most| usize::try_from(most).ok())
                            .unwrap_or(36),
                    );
                    json!(text)
                }
            };
            (column, anything)
        })
        .collect();
    full.extend(row.as_object().cloned().unwrap_or_default());
    let columns: Vec<String> = full.keys().map(|column| format!("\"{column}\"")).collect();
    let columns = columns.join(", ");
    let mut write = platform.pool.begin().await?;
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *write)
        .await?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO \"{table}\" ({columns})
         SELECT {columns} FROM jsonb_populate_record(NULL::\"{table}\", $1)"
    )))
    .bind(Value::Object(full))
    .execute(&mut *write)
    .await
    .map_err(|error| format!("{table}: {error}"))?;
    write.commit().await?;
    Ok(())
}

/// Where the dismissals are that a read tells of.
fn told((status, answer): (StatusCode, Value)) -> Vec<Place> {
    assert_eq!(status, StatusCode::OK, "{answer}");
    let word = |dismissal: &Value, name: &str| dismissal[name].as_str().map(str::to_string);
    let dismissals = answer["dismissals"].as_array();
    dismissals
        .into_iter()
        .flatten()
        .filter_map(|of| Some((word(of, "resourceId")?, word(of, "recommendationId")?)))
        .collect()
}

/// How many dismissals are kept.
async fn kept(platform: &Platform) -> TestResult<i64> {
    let kept = sqlx::query_scalar(r#"SELECT count(*) FROM "RecommendationDismissal""#);
    Ok(kept.fetch_one(&platform.pool).await?)
}

/// Checks of each of these kinds of suggestion that its record decides.
async fn the_record_decides(kinds: &[Kind]) -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    // Somebody whose role is about something else, and somebody of no project here.
    let stranger = platform.member("ReadProjectLabel").await?;
    let outsider = outsider(&platform);
    for kind in kinds {
        let name = kind.of;
        let suggestion = Suggestion::of(&platform, *kind).await?;
        let looks = platform.member(kind.looks).await?;
        let acts = platform.member(kind.acts).await?;

        let dismissal = suggestion.dismissed(&platform, &acts).await?;
        for who in [&looks, &acts] {
            let told = told(suggestion.read(&platform, who).await?);
            assert_eq!(told, [suggestion.place()], "{name:?}");
        }

        // Who only looks at the record changes nothing, and is told what that takes.
        for (verb, answer) in [
            ("dismiss", suggestion.dismiss(&platform, &looks).await?),
            ("restore", restore(&platform, &looks, dismissal).await?),
        ] {
            let (status, answer) = answer;
            assert_eq!(
                status,
                StatusCode::UNPROCESSABLE_ENTITY,
                "{name:?}: {answer}"
            );
            let said = answer["error"].as_str().unwrap_or_default();
            let words = format!("You do not have permission to {verb} suggestions. Ask a Project Owner or Project Admin to give you one of these permissions: ");
            assert!(said.starts_with(&words), "{name:?}: {said}");
        }

        // Who does not open it is answered as if there were none. The project itself is no secret
        // to anybody in it.
        let of_the_project = (name != ("SetupHealth", "Project")).then_some(&stranger);
        for who in of_the_project.into_iter().chain([&outsider]) {
            for about in [&suggestion, &suggestion.about_nothing()] {
                let read = about.read(&platform, who).await?;
                assert_eq!(read, nothing_told(), "{name:?}");
                let dismissed = about.dismiss(&platform, who).await?;
                assert_eq!(dismissed, not_found(), "{name:?}");
            }
            for of in [dismissal, Uuid::new_v4()] {
                let answer = restore(&platform, who, of).await?;
                assert_eq!(answer, restored(false), "{name:?}");
            }
        }
        assert_eq!(kept(&platform).await?, 1, "{name:?}");

        for is_restored in [true, false] {
            let answer = restore(&platform, &acts, dismissal).await?;
            assert_eq!(answer, restored(is_restored), "{name:?}");
        }
        assert_eq!(kept(&platform).await?, 0, "{name:?}");
    }
    Ok(())
}

#[tokio::test]
async fn a_recommended_monitor_is_dismissed_by_who_may_create_monitors() -> TestResult {
    the_record_decides(&MONITORS).await
}

#[tokio::test]
async fn a_suggested_check_or_database_is_dismissed_by_who_may_add_it() -> TestResult {
    the_record_decides(&[CHECK, DATABASE]).await
}

#[tokio::test]
async fn a_setup_finding_is_dismissed_by_who_may_change_its_record() -> TestResult {
    the_record_decides(&FINDINGS).await
}

/// The project's own roles, and the permissions about dismissals alone.
#[tokio::test]
async fn whoever_the_table_lets_in_keeps_it() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let viewer = platform.member("Viewer").await?;
    for kind in [monitor_for("Host")?, CHECK, DATABASE] {
        let suggestion = Suggestion::of(&platform, kind).await?;
        for role in ["ProjectOwner", "ProjectAdmin", "ProjectMember"] {
            let who = platform.member(role).await?;
            let dismissal = suggestion.dismissed(&platform, &who).await?;
            for who in [&who, &viewer] {
                let told = told(suggestion.read(&platform, who).await?);
                assert_eq!(told, [suggestion.place()], "{role}");
            }
            let answer = restore(&platform, &who, dismissal).await?;
            assert_eq!(answer, restored(true), "{role}");
        }
    }

    // Somebody who opens hosts, and holds one of the table's permissions by its name.
    let recommended = Suggestion::of(&platform, monitor_for("Host")?).await?;
    let hides = platform
        .member("ReadHost,CreateRecommendationDismissal")
        .await?;
    let brings_back = platform
        .member("ReadHost,ReadRecommendationDismissal,DeleteRecommendationDismissal")
        .await?;
    let takes = "Ask a Project Owner or Project Admin to give you one of these permissions: Project Owner, Project Admin, Project Member, Monitor Admin, Monitor Member, Create Monitor.";
    let dismissal = recommended.dismissed(&platform, &hides).await?;
    assert_eq!(
        restore(&platform, &hides, dismissal).await?,
        may_not(&format!(
            "You do not have permission to restore suggestions. {takes}"
        ))
    );
    assert_eq!(
        recommended.dismiss(&platform, &brings_back).await?,
        may_not(&format!(
            "You do not have permission to dismiss suggestions. {takes}"
        ))
    );
    let answer = restore(&platform, &brings_back, dismissal).await?;
    assert_eq!(answer, restored(true));
    Ok(())
}

/// A role limited to a label opens, and acts on, only what carries it: a table by its database's
/// labels, and a database by its tables.
#[tokio::test]
async fn a_role_limited_to_labels_reaches_only_their_records() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let label = Uuid::new_v4();
    let sales = json!({ "_id": label, "projectId": platform.project, "name": "Sales" });
    keep(&platform, "Label", sales).await?;
    let everywhere: &[String] = &[];
    let labels = [label.to_string()];
    let owner = platform.member("ProjectOwner").await?;
    let host = finding("Host", "HostViewer", "HostMember");
    for (kind, role) in [
        (monitor_for("Host")?, "HostMember"),
        (monitor_for("DataStore")?, "DataObservabilityMember"),
        (host, "HostMember"),
        (CHECK, "DataObservabilityMember"),
        (DATABASE, "DataObservabilityAdmin"),
    ] {
        let name = kind.of;
        let labelled = with_label(&platform, kind, Some(label)).await?;
        let other = with_label(&platform, kind, None).await?;
        let of_other = other.dismissed(&platform, &owner).await?;

        // Who opens only what carries the label is told of nothing else.
        let creates_monitors = ("MonitorMember", everywhere);
        let limited = [(role, &labels[..]), creates_monitors];
        let (limited, _) = platform.member_with(&limited).await?;
        let of_labelled = labelled.dismissed(&platform, &limited).await?;
        for (about, expected) in [(&labelled, vec![labelled.place()]), (&other, Vec::new())] {
            let mut told = told(about.read(&platform, &limited).await?);
            // Every database's are kept in one place.
            if kind.of == DATABASE.of {
                told.retain(|place| *place == about.place());
            }
            assert_eq!(told, expected, "{name:?}");
        }
        let answer = other.dismiss(&platform, &limited).await?;
        assert_eq!(answer, not_found(), "{name:?}");
        let answer = restore(&platform, &limited, of_other).await?;
        assert_eq!(answer, restored(false), "{name:?}");

        // Who looks at every record and acts on the labelled ones changes only those. A monitor is
        // no part of the record it watches.
        let both = [(kind.looks, everywhere), (role, &labels[..])];
        let (both, _) = platform.member_with(&both).await?;
        if kind.of.0 != "Monitor" {
            for answer in [
                other.dismiss(&platform, &both).await?,
                restore(&platform, &both, of_other).await?,
            ] {
                assert_eq!(answer, may_not(NOT_REACHED), "{name:?}");
            }
            let answer = restore(&platform, &both, of_labelled).await?;
            assert_eq!(answer, restored(true), "{name:?}");
        }
        platform
            .run(&[r#"DELETE FROM "RecommendationDismissal""#])
            .await?;
    }
    Ok(())
}

/// A suggestion about a record that carries `label`, or none.
async fn with_label(
    platform: &Platform,
    kind: Kind,
    label: Option<Uuid>,
) -> TestResult<Suggestion> {
    let database = Uuid::new_v4();
    let given = match kind.table {
        Some("DataAsset") => json!({ "dataStoreId": database }),
        _ => json!({}),
    };
    let suggestion = Suggestion::new(platform, kind, platform.project, given).await?;
    let (carried_by, names, carrier) = match kind.table {
        Some("Host") => ("HostLabel", "hostId", suggestion.record),
        Some("DataAsset") => ("DataStoreLabel", "dataStoreId", database),
        _ => ("DataStoreLabel", "dataStoreId", suggestion.record),
    };
    if kind.table == Some("DataStore") {
        let table = json!({ "projectId": platform.project, "dataStoreId": suggestion.record });
        keep(platform, "DataAsset", table).await?;
    }
    if let Some(label) = label {
        keep(
            platform,
            carried_by,
            json!({ names: carrier, "labelId": label }),
        )
        .await?;
    }
    Ok(suggestion)
}

/// Another project's record is no record of this one, whoever asks.
#[tokio::test]
async fn nothing_is_told_or_changed_of_another_project() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let owner = platform.member("ProjectOwner").await?;
    let other = Uuid::new_v4().to_string();
    let kinds = MONITORS.iter().chain([&CHECK, &DATABASE]).chain(&FINDINGS);
    // A person is of no project: who is on call is asked of this one's policies.
    for kind in kinds.filter(|kind| kind.of.1 != "User") {
        let name = kind.of;
        let theirs = Suggestion::new(&platform, *kind, &other, json!({})).await?;
        let (resource, suggestion) = theirs.place();
        let dismissal = Uuid::new_v4();
        let row = json!({
            "_id": dismissal, "projectId": other, "recommendationType": name.0,
            "recommendationId": suggestion, "resourceType": name.1, "resourceId": resource
        });
        keep(&platform, "RecommendationDismissal", row).await?;
        let read = theirs.read(&platform, &owner).await?;
        assert_eq!(read, nothing_told(), "{name:?}");
        let answer = theirs.dismiss(&platform, &owner).await?;
        assert_eq!(answer, not_found(), "{name:?}");
        let answer = restore(&platform, &owner, dismissal).await?;
        assert_eq!(answer, restored(false), "{name:?}");
    }

    // Their database, named as if it were kept here.
    let theirs = Suggestion::new(&platform, DATABASE, &other, json!({})).await?;
    let here = Suggestion {
        project: platform.project.to_string(),
        ..theirs
    };
    assert_eq!(here.dismiss(&platform, &owner).await?, not_found());
    Ok(())
}

/// What a team blocks its people from stays blocked, whatever else they hold.
#[tokio::test]
async fn a_teams_block_is_kept_to() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let recommended = Suggestion::of(&platform, monitor_for("Host")?).await?;
    let check = Suggestion::of(&platform, CHECK).await?;
    let owner = platform.member("ProjectOwner").await?;
    let dismissal = recommended.dismissed(&platform, &owner).await?;

    // Of the record: it is as if there were none.
    let no_hosts = platform.member_with_blocked("ProjectOwner", "ReadHost");
    let no_hosts = no_hosts.await?;
    let read = recommended.read(&platform, &no_hosts).await?;
    assert_eq!(read, nothing_told());
    let answer = recommended.dismiss(&platform, &no_hosts).await?;
    assert_eq!(answer, not_found());
    let answer = restore(&platform, &no_hosts, dismissal).await?;
    assert_eq!(answer, restored(false));

    // Of the dismissals: refused as the table refuses it.
    let blocked = |verb: &str, title: &str| {
        may_not(&format!("You are not authorized to {verb} Recommendation Dismissal because {title} Recommendation Dismissal is in your team's permission block list."))
    };
    let holds = "HostMember,MonitorMember";
    let reads_none = platform.member_with_blocked(holds, "ReadRecommendationDismissal");
    let reads_none = reads_none.await?;
    for answer in [
        recommended.read(&platform, &reads_none).await?,
        recommended.dismiss(&platform, &reads_none).await?,
        restore(&platform, &reads_none, dismissal).await?,
    ] {
        assert_eq!(answer, blocked("read", "Read"));
    }
    let hides_none = platform.member_with_blocked(holds, "CreateRecommendationDismissal");
    let hides_none = hides_none.await?;
    let answer = recommended.dismiss(&platform, &hides_none).await?;
    assert_eq!(answer, blocked("create", "Create"));
    let read = told(recommended.read(&platform, &hides_none).await?);
    assert_eq!(read, [recommended.place()]);
    let brings_none_back = platform.member_with_blocked(holds, "DeleteRecommendationDismissal");
    let brings_none_back = brings_none_back.await?;
    let answer = restore(&platform, &brings_none_back, dismissal).await?;
    assert_eq!(answer, blocked("delete", "Delete"));

    // Of what the suggestion asks for.
    let adds_none = platform.member_with_blocked("DataObservabilityMember", "EditDataAsset");
    let answer = check.dismiss(&platform, &adds_none.await?).await?;
    assert_eq!(answer, may_not("You are not authorized to create Data Check because Edit Data Asset is in your team's permission block list."));
    assert_eq!(kept(&platform).await?, 1);
    Ok(())
}

/// A key of the project is held to what it may as a person is, and a credential that only reads
/// changes nothing.
#[tokio::test]
async fn an_api_key_is_held_to_what_it_may() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let recommended = Suggestion::of(&platform, monitor_for("Host")?).await?;
    let itself = [recommended.place()];
    let key = |permissions: &[&str]| -> Caller {
        let held = permissions.iter().map(|held| UserPermission::allow(*held));
        let id = Uuid::new_v4().to_string();
        api_key_holding(platform.project, &id, held.collect(), false)
    };
    let acts = key(&["ReadHost", "CreateProjectMonitor"]);
    let dismissal = recommended.dismissed(&platform, &acts).await?;
    let made = platform.audit.creates();
    let made = made
        .iter()
        .find(|(event, _)| event.table_name == "RecommendationDismissal")
        .map(|(event, _)| event.actor_type.as_str());
    assert_eq!(made, Some("ApiKey"));

    let looks = key(&["ReadHost"]);
    assert_eq!(told(recommended.read(&platform, &looks).await?), itself);
    let (status, _) = recommended.dismiss(&platform, &looks).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let of_services = key(&["ReadService", "CreateProjectMonitor"]);
    let read = recommended.read(&platform, &of_services).await?;
    assert_eq!(read, nothing_told());
    let answer = recommended.dismiss(&platform, &of_services).await?;
    assert_eq!(answer, not_found());

    // Credentials that only read, though their owner may do everything.
    let read_only = project_api_key_headers(platform.project, true);
    let assistant = platform.read_only_mcp_member("ProjectOwner").await?;
    for who in [&read_only, &assistant] {
        assert_eq!(told(recommended.read(&platform, who).await?), itself);
        for answer in [
            recommended.dismiss(&platform, who).await?,
            restore(&platform, who, dismissal).await?,
        ] {
            assert_eq!(answer, may_not(READ_ONLY_CREDENTIAL_MESSAGE));
        }
    }

    // Nobody.
    for (status, answer) in [
        recommended.read(&platform, &Vec::new()).await?,
        recommended.dismiss(&platform, &Vec::new()).await?,
        restore(&platform, &Vec::new(), dismissal).await?,
    ] {
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{answer}");
    }
    assert_eq!(kept(&platform).await?, 1);

    // The server's own key, which acts as its admin: every project's records are open to it.
    let master = master_api_key_headers(platform.project);
    assert_eq!(told(recommended.read(&platform, &master).await?), itself);
    let answer = restore(&platform, &master, dismissal).await?;
    assert_eq!(answer, restored(true));
    let of_project = Kind {
        table: None,
        ..finding("Project", "ProjectUser", "EditProject")
    };
    for kind in [CHECK, DATABASE, of_project] {
        let suggestion = Suggestion::of(&platform, kind).await?;
        let dismissal = suggestion.dismissed(&platform, &master).await?;
        let read = told(suggestion.read(&platform, &master).await?);
        assert_eq!(read, [suggestion.place()], "{:?}", kind.of);
        let answer = restore(&platform, &master, dismissal).await?;
        assert_eq!(answer, restored(true), "{:?}", kind.of);
    }
    Ok(())
}

/// A dismissal is kept once, with why where somebody said so, and is somebody's own act.
#[tokio::test]
async fn a_dismissal_is_kept_once_with_its_reason() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let first = Suggestion::of(&platform, monitor_for("Kubernetes")?).await?;
    let second = Suggestion::of(&platform, monitor_for("Kubernetes")?).await?;
    let everywhere: &[String] = &[];
    let acts = [
        ("KubernetesViewer", everywhere),
        ("MonitorMember", everywhere),
    ];
    let (acts, person) = platform.member_with(&acts).await?;
    let because = |suggestion: &Suggestion, why: &str| {
        let mut asked = suggestion.named();
        asked["dismissalReason"] = json!(why);
        platform.post_api(&acts, "/recommendation-dismissal/dismiss", asked)
    };
    // Twice at the same moment, and once more later: the first one stays.
    let (one, other) = tokio::join!(
        because(&first, "  We page on this elsewhere. "),
        because(&first, "  We page on this elsewhere. ")
    );
    let done = (StatusCode::OK, json!({}));
    assert_eq!((one?, other?), (done.clone(), done.clone()));
    assert_eq!(because(&first, "Another reason").await?, done);
    assert_eq!(because(&second, "  ").await?, done);

    let looks = platform.member("KubernetesViewer").await?;
    let asked = json!({
        "recommendationType": "Monitor",
        "resourceType": "Kubernetes",
        "resourceIds": [first.record, second.record, Uuid::new_v4()],
    });
    let (_, answer) = platform
        .post_api(&looks, "/recommendation-dismissal/read", asked)
        .await?;
    let read = answer["dismissals"].as_array().cloned().unwrap_or_default();
    let reasons: Vec<(&Value, &Value)> = read
        .iter()
        .map(|dismissal| (&dismissal["resourceId"], &dismissal["dismissalReason"]))
        .collect();
    assert_eq!(
        reasons,
        [
            (&json!(first.record), &json!("We page on this elsewhere.")),
            (&json!(second.record), &Value::Null)
        ]
    );

    let by = sqlx::query_scalar(r#"SELECT "createdByUserId" FROM "RecommendationDismissal""#);
    let by: Vec<Uuid> = by.fetch_all(&platform.pool).await?;
    assert_eq!(by, vec![Uuid::parse_str(person)?; 2]);
    Ok(())
}

#[tokio::test]
async fn a_request_says_what_it_is_about() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let owner = platform.member("ProjectOwner").await?;
    let record = Uuid::new_v4();
    let asked = |resource_type: &str, more: Value| {
        let mut asked = json!({ "recommendationType": "Monitor", "resourceType": resource_type });
        for (name, value) in more.as_object().into_iter().flatten() {
            asked[name] = value.clone();
        }
        asked
    };
    let unknown = "OneUptime suggests nothing of this kind: recommendationType \"Monitor\", resourceType \"Incident\".";
    let suggestion = json!({ "resourceId": record, "recommendationId": "cpu-high" });
    for (path, asked, refusal) in [
        (
            "read",
            asked("Incident", json!({ "resourceIds": [record] })),
            unknown,
        ),
        (
            "read",
            asked("Host", json!({})),
            "Name the records: resourceIds.",
        ),
        ("dismiss", asked("Incident", suggestion), unknown),
        (
            "dismiss",
            asked(
                "Host",
                json!({ "resourceId": record, "recommendationId": " " }),
            ),
            "Name the suggestion: recommendationId.",
        ),
        (
            "dismiss",
            asked(
                "Host",
                json!({ "resourceId": "web-1", "recommendationId": "cpu-high" }),
            ),
            "Name the record: resourceId.",
        ),
        ("restore", json!({}), "Name the dismissal: dismissalId."),
    ] {
        let path = format!("/recommendation-dismissal/{path}");
        let answer = platform.post_api(&owner, &path, asked).await?;
        assert_eq!(
            answer,
            (StatusCode::BAD_REQUEST, refused(refusal)),
            "{path}"
        );
    }

    // An issue of Data Observability is restored by its own route, which knows whether it is over.
    let issue = Uuid::new_v4();
    let row = json!({
        "_id": issue, "projectId": platform.project, "recommendationType": "DataIssue",
        "recommendationId": "Table Late", "resourceType": "DataAsset", "resourceId": record
    });
    keep(&platform, "RecommendationDismissal", row).await?;
    assert_eq!(restore(&platform, &owner, issue).await?, restored(false));
    assert_eq!(kept(&platform).await?, 1);
    Ok(())
}
