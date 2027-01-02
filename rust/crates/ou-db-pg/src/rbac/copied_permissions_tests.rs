//! How often a read copies what its caller holds, which may be very many permissions, each of
//! them with very many labels.

use super::*;
use crate::props::{PermissionScope, UserTenantAccessPermission, ROWS_COPIED};
use crate::query::compile_capped_count;
use crate::service::{InMemoryPgExecutor, PgService, PgServiceConfig};
use serde_json::json;
use std::error::Error;
use std::sync::Arc;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const PERSON: &str = "33333333-3333-4333-8333-333333333333";
const TEAM: &str = "55555555-5555-4555-8555-555555555555";
const LABEL: &str = "77777777-7777-4777-8777-777777777777";
const ACCOUNT: &str = "88888888-8888-4888-8888-888888888888";

fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

/// A member of each of `projects`, by `held` there.
fn member_of(projects: &[String], held: &[UserPermission]) -> InteractionProps {
    let mut props = InteractionProps::for_user(PERSON, None::<&str>);
    for project in projects {
        props.user_tenant_access_permission.insert(
            project.clone(),
            UserTenantAccessPermission {
                permissions: held.to_vec(),
                is_sso_sign_in_awaited: false,
            },
        );
    }
    props
}

fn member(held: &[UserPermission]) -> InteractionProps {
    let mut props = member_of(&[PROJECT.to_string()], held);
    props.tenant_id = Some(PROJECT.to_string());
    props
}

/// The permission rows that `asked` copies, and what it comes to.
fn copied<T>(asked: impl FnOnce() -> Result<T, DbError>) -> Result<(usize, T), DbError> {
    let before = ROWS_COPIED.get();
    let answer = asked()?;
    Ok((ROWS_COPIED.get() - before, answer))
}

/// The columns of `target` that `is_taken` takes alone, each with the rows copied for it.
fn each_alone(
    target: &PgTableDescriptor,
    is_taken: impl Fn(&str) -> Result<usize, DbError>,
) -> Vec<(&'static str, usize)> {
    let names = target.columns().iter().map(|column| column.name);
    names
        .filter_map(|name| Some((name, is_taken(name).ok()?)))
        .collect()
}

#[test]
fn a_filter_by_many_related_columns_copies_no_more_than_one_by_a_single_one(
) -> Result<(), Box<dyn Error>> {
    let rbac = RbacEngine::new();
    let by_label = UserPermission::allow("ProjectMember").with_labels([LABEL]);
    let owned = UserPermission::allow("ProjectMember")
        .with_scope(PermissionScope::Owned)
        .with_team(TEAM, None::<String>);
    let filled_in = json!({ "_type": "NotNull" });
    for (table, relation) in [("CloudBudget", "cloudAccount"), ("Incident", "monitors")] {
        let table = find_table(table).ok_or(table)?;
        let related = find_relation(table, relation).and_then(target_table_of);
        let related = related.ok_or(relation)?;
        for held in [&by_label, &owned] {
            let reader = member(&vec![held.clone(); 5]);
            let read = |filter: Map<String, Value>| {
                let filter = object(json!({ relation: filter }));
                let op = DatabaseRequestType::Read;
                let asked =
                    rbac.check_query_permissions(table, &filter, None, None, &reader, op, None)?;
                compile_capped_count(table, &asked.branches, None, &reader, false)
            };
            let one = |name: &str| {
                let asked = copied(|| read(object(json!({ name: filled_in }))))?;
                Ok(asked.0)
            };
            let alone = each_alone(related, one);
            assert!(alone.len() > 15, "{relation}: {alone:?}");
            let most = alone.iter().map(|(_, rows)| *rows).max();

            let all = alone.iter().map(|(name, _)| (*name).to_string());
            let all = Map::from_iter(all.zip(std::iter::repeat(filled_in.clone())));
            let (rows, _) = copied(|| read(all))?;

            assert!(Some(rows) <= most, "{relation}: {rows} rows, not {most:?}");
        }
    }
    Ok(())
}

#[test]
fn an_order_by_many_related_columns_copies_no_more_than_one_by_a_single_one(
) -> Result<(), Box<dyn Error>> {
    let rbac = RbacEngine::new();
    let table = find_table("IncidentFeed").ok_or("IncidentFeed")?;
    let incident = find_table("Incident").ok_or("Incident")?;
    let severity = find_relation(incident, "incidentSeverity").and_then(target_table_of);
    let severity = severity.ok_or("incidentSeverity")?;
    let reader = member(&vec![UserPermission::allow("ProjectMember"); 5]);
    let check = |order: Map<String, Value>| {
        let order = object(json!({ "incident": { "incidentSeverity": order } }));
        let (all, op) = (Map::new(), DatabaseRequestType::Read);
        let order = Some(&order);
        copied(|| rbac.check_query_permissions(table, &all, None, order, &reader, op, None))
            .map(|(rows, _)| rows)
    };
    let alone = each_alone(severity, |name| check(object(json!({ name: "ASC" }))));
    assert!(alone.len() > 5, "{alone:?}");
    let most = alone.iter().map(|(_, rows)| *rows).max();

    let all = alone
        .iter()
        .map(|(name, _)| ((*name).to_string(), json!("ASC")));
    let rows = check(all.collect())?;

    assert!(Some(rows) <= most, "{rows} rows, not {most:?}");
    Ok(())
}

#[tokio::test]
async fn a_list_of_many_related_columns_copies_no_more_than_one_of_a_single_one(
) -> Result<(), Box<dyn Error>> {
    let table = find_table("CloudBudget").ok_or("CloudBudget")?;
    let account = find_table("CloudAccount").ok_or("CloudAccount")?;
    let held_to_their_own_read = account
        .columns()
        .iter()
        .filter(|column| is_held_to_its_own_read(column));
    let names: Vec<&str> = held_to_their_own_read.map(|column| column.name).collect();
    assert!(names.len() > 1, "{names:?}");
    let service = PgService::new(
        Arc::new(InMemoryPgExecutor::new()),
        PgServiceConfig::default(),
    );
    let by_label = UserPermission::allow("ProjectMember").with_labels([LABEL]);
    let reader = member(&vec![by_label; 5]);
    let mut copied = Vec::new();
    for names in [&names[..1], &names[..]] {
        let columns: Map<String, Value> = names
            .iter()
            .map(|name| ((*name).to_string(), json!(true)))
            .collect();
        let select = object(json!({ "cloudAccount": columns }));
        let mut rows = vec![object(json!({ "cloudAccount": { "_id": ACCOUNT } }))];
        let before = ROWS_COPIED.get();
        service
            .withhold_related_columns(table, Some(&select), &reader, &mut rows)
            .await?;
        copied.push(ROWS_COPIED.get() - before);
    }
    assert_eq!(copied[0], copied[1], "{names:?}");
    Ok(())
}

/// Who is in ten times as many projects holds ten times as much: a read across them copies that
/// as often, and not once for each of them.
#[test]
fn a_read_across_projects_copies_what_is_held_in_all_of_them_no_more_often_for_more_of_them(
) -> Result<(), Box<dyn Error>> {
    let rbac = RbacEngine::new();
    let table = find_table("Incident").ok_or("Incident")?;
    let filter = object(json!({ "monitors": { "description": { "_type": "NotNull" } } }));
    let held = vec![UserPermission::allow("ProjectMember"); 5];
    let read_across = |projects: usize| {
        let id = |number: usize| format!("00000000-0000-4000-8000-{number:012}");
        let projects: Vec<String> = (0..projects).map(id).collect();
        let mut reader = member_of(&projects, &held);
        reader.is_multi_tenant_request = true;
        copied(|| {
            let op = DatabaseRequestType::Read;
            let asked =
                rbac.check_query_permissions(table, &filter, None, None, &reader, op, None)?;
            compile_capped_count(table, &asked.branches, None, &reader, false)?;
            Ok(asked.branches.len())
        })
    };
    let (few, of_few) = read_across(3)?;
    let (many, of_many) = read_across(30)?;
    assert_eq!((of_few, of_many), (3, 30));
    assert_eq!(many, 10 * few);
    Ok(())
}
