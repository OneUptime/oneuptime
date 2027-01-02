//! Who is limited to very many labels, and records that carry very many: each label is looked up,
//! not compared with every other. The sizes here take a minute and more when they are.

use super::tests::monitors_across_projects;
use super::*;
use crate::create_scope::create_scope;
use crate::grant_ceiling::{assert_can_grant_api_key_permission, may_give_team_permission};
use crate::props::{PermissionScope, UserTenantAccessPermission};
use crate::service::{InMemoryPgExecutor, PgService, PgServiceConfig};
use crate::table_permission::{may_reach_record, MONITOR};
use serde_json::json;
use std::error::Error;
use std::ops::Range;
use std::time::{Duration, Instant};

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const PERSON: &str = "33333333-3333-4333-8333-333333333333";
const MONITOR_ID: &str = "88888888-8888-4888-8888-888888888888";
/// A column of a monitor that nobody reads who may not change the monitor.
const EMAIL_ADDRESS: &str = "incomingEmailCustomLocalPart";
const MANY: usize = 60_000;

fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn labels(numbers: Range<usize>) -> Vec<String> {
    numbers
        .map(|number| format!("00000000-0000-4000-8000-{number:012x}"))
        .collect()
}

fn limited_to(permission: &str, label_ids: Vec<String>) -> UserPermission {
    UserPermission::allow(permission)
        .with_labels(label_ids)
        .with_scope(PermissionScope::Labels)
}

fn member_of(project: &str, permissions: Vec<UserPermission>) -> InteractionProps {
    let mut props = InteractionProps::for_user(PERSON, Some(project));
    props.user_tenant_access_permission.insert(
        project.to_string(),
        UserTenantAccessPermission {
            permissions,
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

/// Fails what compares each of [`MANY`] labels with each of as many others.
struct Stopwatch(Instant);

impl Stopwatch {
    fn start() -> Self {
        Self(Instant::now())
    }

    fn stop(self) {
        let took = self.0.elapsed();
        assert!(took < Duration::from_secs(5), "{took:?}");
    }
}

#[tokio::test]
async fn a_column_read_by_labels_is_kept_from_records_of_many_others() -> Result<(), Box<dyn Error>>
{
    let monitors = find_table("Monitor").ok_or("Monitor")?;
    let id = Uuid::parse_str(MONITOR_ID)?;
    let executor = Arc::new(InMemoryPgExecutor::new());
    let monitor = json!({
        "_id": MONITOR_ID,
        "projectId": PROJECT,
        "name": "Checkout",
        EMAIL_ADDRESS: "checkout",
    });
    executor.seed_row("Monitor", object(monitor));
    // The in-memory database compares each of its own with all before it, so most are granted.
    let granted = 3 * MANY;
    for label in labels(granted..granted + MANY / 3) {
        executor.seed_m2m("MonitorLabel", id, Uuid::parse_str(&label)?);
    }
    let service = PgService::new(executor.clone(), PgServiceConfig::default());
    let reader = member_of(
        PROJECT,
        vec![
            UserPermission::allow("Viewer"),
            limited_to("EditProjectMonitor", labels(0..granted)),
        ],
    );
    let select = object(json!({ "name": true, EMAIL_ADDRESS: true }));

    let watch = Stopwatch::start();
    let read = service.find_one_by_id(monitors, id, Some(&select), &reader);
    let read = read.await?.ok_or("the monitor")?;
    watch.stop();
    assert_eq!(read.get("name"), Some(&json!("Checkout")));
    assert_eq!(read.get(EMAIL_ADDRESS), None);

    let last = labels(granted - 1..granted);
    executor.seed_m2m("MonitorLabel", id, Uuid::parse_str(&last[0])?);
    let read = service.find_one_by_id(monitors, id, Some(&select), &reader);
    let read = read.await?.ok_or("the monitor")?;
    assert_eq!(read.get(EMAIL_ADDRESS), Some(&json!("checkout")));
    Ok(())
}

#[test]
fn a_read_across_projects_gathers_the_labels_of_each_once() -> Result<(), Box<dyn Error>> {
    let monitors = monitors_across_projects()?;
    // Each of these is compared with those gathered before it alone, so it takes more of them.
    let (many, of_each) = (2 * MANY, 500);
    let mut reader = InteractionProps::for_user(PERSON, None::<&str>);
    reader.is_multi_tenant_request = true;
    for number in 0..many / of_each {
        let project = format!("10000000-0000-4000-8000-{number:012x}");
        let permissions = vec![
            UserPermission::allow("Viewer"),
            limited_to(
                "EditProjectMonitor",
                labels(number * of_each..(number + 1) * of_each),
            ),
        ];
        let access = UserTenantAccessPermission {
            permissions,
            is_sso_sign_in_awaited: false,
        };
        reader.user_tenant_access_permission.insert(project, access);
    }
    let select = object(json!({ EMAIL_ADDRESS: true }));

    let watch = Stopwatch::start();
    let read = RbacEngine::new().check_query_permissions(
        &monitors,
        &Map::new(),
        Some(&select),
        None,
        &reader,
        DatabaseRequestType::Read,
        None,
    )?;
    watch.stop();
    let kept_to = read.withholding.columns_kept_to_labels.get(EMAIL_ADDRESS);
    assert_eq!(kept_to.map(Vec::len), Some(many));
    Ok(())
}

#[test]
fn the_labels_that_a_create_is_limited_to_are_gathered_once() -> Result<(), Box<dyn Error>> {
    let monitors = find_table("Monitor").ok_or("Monitor")?;
    let twice = limited_to("CreateProjectMonitor", labels(0..MANY));
    let creator = member_of(PROJECT, vec![twice.clone(), twice]);

    let watch = Stopwatch::start();
    let scope = create_scope(monitors, &creator);
    watch.stop();
    assert_eq!(scope.granted_label_ids, labels(0..MANY));
    Ok(())
}

#[test]
fn a_record_of_many_labels_is_reached_by_the_one_that_is_granted() {
    let editor = member_of(PROJECT, vec![limited_to("ProjectMember", labels(0..MANY))]);
    let update = DatabaseRequestType::Update;

    let watch = Stopwatch::start();
    let others = labels(MANY..2 * MANY);
    assert!(!may_reach_record(&MONITOR, &editor, update, &others));
    let one_of_them = labels(MANY - 1..2 * MANY - 1);
    assert!(may_reach_record(&MONITOR, &editor, update, &one_of_them));
    watch.stop();
}

#[test]
fn a_block_on_many_labels_is_looked_up_in_what_is_handed_on() {
    let permission = "ReadProjectMonitor";
    let mut blocked = UserPermission::block(permission).with_labels(labels(MANY..2 * MANY));
    blocked.scope = Some(PermissionScope::Labels);
    let giver = member_of(PROJECT, vec![UserPermission::allow(permission), blocked]);
    let scope = Some(PermissionScope::Labels);
    let (free, one_blocked) = (labels(0..MANY), labels(1..MANY + 1));

    let watch = Stopwatch::start();
    let may_give =
        |labels: &[String]| may_give_team_permission(&giver, permission, scope, labels, None);
    assert!(may_give(&free));
    assert!(!may_give(&one_blocked));
    let give_key = |labels: &[String]| {
        assert_can_grant_api_key_permission(&giver, PROJECT, permission, labels)
    };
    assert_eq!(give_key(&free), Ok(()));
    assert!(give_key(&one_blocked).is_err());
    watch.stop();
}
