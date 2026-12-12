//! The store, state and configuration as other crates use them directly,
//! for the parts no route reaches.

use crate::support::*;
use axum::http::StatusCode;
use ou_domain_core::{CoreDomainConfig, CoreDomainState, CoreStore, VerificationChannelKind};

#[tokio::test]
async fn a_team_is_found_by_its_id_in_any_case() -> TestResult {
    let fx = Fixture::new()?;
    let team = fx
        .store
        .get_team(&OWNERS_TEAM.to_uppercase())
        .await?
        .ok_or("the Owners team is missing")?;
    assert_eq!(
        (
            team.id.as_str(),
            team.project_id.as_str(),
            team.name.as_str()
        ),
        (OWNERS_TEAM, PROJECT, "Owners")
    );
    assert!(team.should_have_at_least_one_member);
    assert!(fx
        .store
        .get_team("0e000000-0000-4000-8000-0000000000ff")
        .await?
        .is_none());
    Ok(())
}

/// Counting a failed guess against a row that does not exist is refused,
/// rather than creating a counter for it.
#[tokio::test]
async fn a_failed_guess_cannot_be_counted_against_a_missing_row() -> TestResult {
    let fx = Fixture::new()?;
    let Err(error) = fx
        .store
        .atomic_record_failed_verification_attempt(
            VerificationChannelKind::Sms,
            "5e000000-0000-4000-8000-0000000000ff",
            5,
        )
        .await
    else {
        return Err("a missing row was counted".into());
    };
    assert_eq!(error.status_code(), StatusCode::NOT_FOUND);
    assert_eq!(error.to_string(), "Channel not found.");
    Ok(())
}

#[test]
fn an_empty_payload_is_an_empty_object() {
    assert!(CoreDomainState::empty_object().is_empty());
}

/// A configuration - or the state holding one - written to a log by
/// mistake shows how the server is set up, never its secrets.
#[test]
fn debug_output_never_shows_the_secrets() -> TestResult {
    let fx = Fixture::new()?;
    let config = CoreDomainConfig::default();
    let secret = config.encryption_secret.clone();
    let webhook_secret = config
        .github_webhook_secret
        .clone()
        .ok_or("the default config has a webhook secret")?;

    let state = format!("{:?}", fx.state);
    assert!(state.starts_with("CoreDomainState {"), "{state}");
    assert!(state.contains("statuspage.oneuptime.test"), "{state}");
    assert!(state.contains("clock"), "{state}");
    for shown in [state, format!("{config:?}")] {
        assert!(!shown.contains(&secret), "{shown}");
        assert!(!shown.contains(&webhook_secret), "{shown}");
        assert!(
            shown.contains("encryption_secret: \"<redacted>\""),
            "{shown}"
        );
        assert!(
            shown.contains("github_webhook_secret: Some(\"<redacted>\")"),
            "{shown}"
        );
        assert!(shown.contains("verification_max_attempts: 5"), "{shown}");
    }

    let without = CoreDomainConfig {
        github_webhook_secret: None,
        ..CoreDomainConfig::default()
    };
    assert!(format!("{without:?}").contains("github_webhook_secret: None"));
    Ok(())
}
