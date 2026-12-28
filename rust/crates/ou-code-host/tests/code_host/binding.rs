//! Which project an installation of the GitHub App belongs to, as Node's
//! `GitHubInstallationBinding` reads it.

use ou_code_host::github::binding::{
    assert_installation_bound_to_project, bound_installation_id, is_installation_bound_to_project,
    is_repository_installation_bound, INSTALLATION_NOT_BOUND_MESSAGE,
};
use ou_db_pg::{DbError, PgHookRegistry};
use uuid::Uuid;

use crate::support::{Db, TestResult, OTHER_PROJECT, PROJECT};

#[tokio::test]
async fn an_installation_is_bound_only_to_the_project_that_holds_it() -> TestResult {
    let Some(db) = Db::fresh(PgHookRegistry::new()).await? else {
        return Ok(());
    };
    let empty = Uuid::from_u128(0x3333_3333_3333_4333_8333_3333_3333_3333);
    db.add_project(PROJECT, Some("4242")).await?;
    db.add_project(OTHER_PROJECT, None).await?;
    db.add_project(empty, Some("")).await?;
    let service = &db.service;

    assert_eq!(
        bound_installation_id(service, PROJECT).await?,
        Some("4242".to_string())
    );
    assert_eq!(bound_installation_id(service, OTHER_PROJECT).await?, None);
    assert_eq!(bound_installation_id(service, empty).await?, None);
    assert_eq!(bound_installation_id(service, Uuid::new_v4()).await?, None);

    assert!(is_installation_bound_to_project(service, PROJECT, "4242").await?);
    assert!(!is_installation_bound_to_project(service, PROJECT, "4243").await?);
    assert!(!is_installation_bound_to_project(service, OTHER_PROJECT, "4242").await?);
    assert!(!is_installation_bound_to_project(service, empty, "").await?);

    assert!(is_repository_installation_bound(service, Some(PROJECT), Some("4242")).await?);
    assert!(!is_repository_installation_bound(service, Some(OTHER_PROJECT), Some("4242")).await?);
    assert!(!is_repository_installation_bound(service, None, Some("4242")).await?);
    assert!(!is_repository_installation_bound(service, Some(PROJECT), None).await?);
    assert!(!is_repository_installation_bound(service, Some(empty), Some("")).await?);

    assert_installation_bound_to_project(service, PROJECT, "4242").await?;
    for (project, installation) in [(OTHER_PROJECT, "4242"), (PROJECT, "")] {
        match assert_installation_bound_to_project(service, project, installation).await {
            Err(DbError::BadData(message)) => assert_eq!(message, INSTALLATION_NOT_BOUND_MESSAGE),
            other => return Err(format!("{other:?}").into()),
        }
    }
    assert_eq!(
        INSTALLATION_NOT_BOUND_MESSAGE,
        "This GitHub App installation is not connected to this project. Please connect the repository from Project Settings using the GitHub App."
    );
    Ok(())
}
