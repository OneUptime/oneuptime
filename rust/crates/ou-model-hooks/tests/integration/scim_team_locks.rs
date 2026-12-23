//! The teams of a project whose SCIM Push Groups is on are its identity provider's to add and
//! remove - while SCIM works on the server (Node's `TeamService` and `EditionEnforcement`).

use ou_db_pg::enterprise_features::{CommunityEditionFeatures, EnterpriseFeatures};
use ou_db_pg::{
    DbError, EditionWriteGate, InteractionProps, PgService, PgServiceConfig, RbacEngine,
    SqlxPgExecutor,
};
use ou_model_hooks::scim_team_locks::identity_provider_owns_teams;
use serde_json::{json, Map, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use super::support::{refusal, TestResult, World};

const CREATE_REFUSED: &str = "Cannot create teams while SCIM Push Groups is enabled for this project. Disable Push Groups to manage teams from OneUptime.";
const DELETE_REFUSED: &str = "Cannot delete teams while SCIM Push Groups is enabled for this project. Disable Push Groups to manage teams from OneUptime.";

/// A license that covers SCIM, or stopped to.
#[derive(Debug)]
struct License(AtomicBool);

impl EnterpriseFeatures for License {
    fn is_feature_active(&self, feature: &str) -> bool {
        feature == "scim" && self.0.load(Ordering::SeqCst)
    }
}

/// An edition gate that lets `ProjectSCIM` be written, or not.
#[derive(Debug)]
struct Gate(bool);

impl EditionWriteGate for Gate {
    fn check_table_write(&self, table_name: &str) -> Result<(), DbError> {
        if table_name == "ProjectSCIM" && self.0 {
            Ok(())
        } else {
            Err(DbError::PaymentRequired("Not in this edition.".to_string()))
        }
    }

    fn check_column_writes(&self, _: &str, _: &Map<String, Value>) -> Result<(), DbError> {
        Ok(())
    }
}

async fn turn_push_groups_on(world: &World) -> TestResult {
    let scim = json!({"name": "Okta", "bearerToken": "token", "enablePushGroups": true});
    world.insert("ProjectSCIM", scim).await?;
    Ok(())
}

#[tokio::test]
async fn teams_are_locked_only_while_scim_works() -> TestResult {
    let license = Arc::new(License(AtomicBool::new(true)));
    let features = license.clone();
    let world = World::with(|deps| deps.with_enterprise_features(features)).await?;
    let world = ou_testkit::or_skip!(world);
    let (owner, root) = (world.as_owner(), InteractionProps::root());
    let team = |name: &str| json!({"name": name, "projectId": world.project});

    // Without Push Groups the project manages its own teams.
    let first = world.create("Team", team("First"), &owner).await?;
    let second = world.create("Team", team("Second"), &owner).await?;

    turn_push_groups_on(&world).await?;
    let created = world.create("Team", team("Third"), &owner).await;
    assert_eq!(refusal(created), CREATE_REFUSED);
    let deleted = world.delete("Team", &[first, second], &owner).await;
    assert_eq!(refusal(deleted), DELETE_REFUSED);
    let kept = world.stored("Team", "name", &[first, second]).await?;
    assert_eq!(kept, [json!("First"), json!("Second")]);
    // The identity provider's own writes come as OneUptime's.
    let pushed = world.create("Team", team("Pushed"), &root).await?;

    // The license stops covering SCIM: the identity provider reaches nothing, so people do.
    license.0.store(false, Ordering::SeqCst);
    let third = world.create("Team", team("Third"), &owner).await?;
    let deleted = world.delete("Team", &[first, pushed], &owner).await?;
    assert_eq!(deleted, 2);

    // Renewed, the locks are back, without a restart.
    license.0.store(true, Ordering::SeqCst);
    let deleted = world.delete("Team", &[third], &owner).await;
    assert_eq!(refusal(deleted), DELETE_REFUSED);
    Ok(())
}

#[tokio::test]
async fn a_lock_left_from_the_enterprise_edition_holds_nobody_back() -> TestResult {
    let community = Arc::new(CommunityEditionFeatures);
    let world = World::with(|deps| deps.with_enterprise_features(community)).await?;
    let world = ou_testkit::or_skip!(world);
    turn_push_groups_on(&world).await?;
    let owner = world.as_owner();
    let team = json!({"name": "Ours", "projectId": world.project});
    let team = world.create("Team", team, &owner).await?;
    assert_eq!(world.delete("Team", &[team], &owner).await?, 1);
    Ok(())
}

#[tokio::test]
async fn the_edition_gate_answers_where_no_features_were_handed_over() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    turn_push_groups_on(&world).await?;
    let project = world.project.to_string();
    let another = world.add_project("Another").await?.to_string();
    for (gate, locked) in [(None, true), (Some(true), true), (Some(false), false)] {
        let mut rbac = RbacEngine::new();
        if let Some(allows) = gate {
            rbac = rbac.with_edition_gate(Arc::new(Gate(allows)));
        }
        let config = PgServiceConfig {
            rbac,
            ..PgServiceConfig::default()
        };
        let executor = SqlxPgExecutor::new(world.pool.clone(), None);
        let service = PgService::new(Arc::new(executor), config);
        let owned = identity_provider_owns_teams(&service, None, &project).await?;
        assert_eq!(owned, locked, "{gate:?}");
        // The license's own answer comes first.
        let community: &dyn EnterpriseFeatures = &CommunityEditionFeatures;
        let owned = identity_provider_owns_teams(&service, Some(community), &project).await?;
        assert!(!owned, "{gate:?}");
        // Another project's setting is another project's.
        assert!(!identity_provider_owns_teams(&service, None, &another).await?);
    }
    Ok(())
}
