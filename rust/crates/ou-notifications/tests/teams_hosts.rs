//! Microsoft Teams clouds and the host guards every request passes: the
//! four-cloud table, Bot Framework `serviceUrl`s, Graph `@odata.nextLink`s,
//! incoming webhook URLs, and how a refusal is classified.

use ou_notifications::teams::{
    is_valid_teams_incoming_webhook_url, validate_graph_next_link, MicrosoftTeamsCloud,
    MicrosoftTeamsServiceUrl, TeamsError, MICROSOFT_TEAMS_CLOUD_TABLE,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn cloud_name_is_read_whatever_its_case_and_separators() -> TestResult {
    let cases = [
        (None, MicrosoftTeamsCloud::Commercial),
        (Some("  "), MicrosoftTeamsCloud::Commercial),
        (Some("Worldwide"), MicrosoftTeamsCloud::Commercial),
        (Some("GCC_Moderate"), MicrosoftTeamsCloud::Gcc),
        (Some("gcc-high"), MicrosoftTeamsCloud::GccHigh),
        (Some("GCCH"), MicrosoftTeamsCloud::GccHigh),
        (Some("gcc dod"), MicrosoftTeamsCloud::DoD),
    ];
    for (name, cloud) in cases {
        assert_eq!(MicrosoftTeamsCloud::parse(name)?, cloud, "{name:?}");
    }
    let unknown = MicrosoftTeamsCloud::parse(Some(" mars "));
    assert!(
        matches!(unknown, Err(TeamsError::InvalidCloud(ref name)) if name == "mars"),
        "{unknown:?}"
    );
    Ok(())
}

#[test]
fn each_cloud_has_its_own_hosts() {
    assert_eq!(
        MICROSOFT_TEAMS_CLOUD_TABLE.map(|hosts| hosts.cloud),
        [
            MicrosoftTeamsCloud::Commercial,
            MicrosoftTeamsCloud::Gcc,
            MicrosoftTeamsCloud::GccHigh,
            MicrosoftTeamsCloud::DoD,
        ]
    );
    for hosts in MICROSOFT_TEAMS_CLOUD_TABLE {
        assert_eq!(hosts.cloud.hosts(), hosts);
    }
    let gcc = MicrosoftTeamsCloud::Gcc.hosts();
    assert_eq!(
        gcc.default_service_url,
        "https://smba.infra.gcc.teams.microsoft.com/teams"
    );
    assert_eq!(gcc.graph_origin, "https://graph.microsoft.com");
    assert_eq!(
        MicrosoftTeamsCloud::DoD.hosts().graph_origin,
        "https://dod-graph.microsoft.us"
    );
}

#[test]
fn service_url_must_be_https_on_a_teams_host() {
    for trusted in [
        "https://smba.trafficmanager.net/teams/",
        "https://SMBA.trafficmanager.net/amer/",
        "https://smba.infra.gcc.teams.microsoft.com/teams",
        "https://smba.infra.gov.teams.microsoft.us/teams",
        "https://europe.botapi.skype.com/",
    ] {
        assert!(MicrosoftTeamsServiceUrl::is_trusted(trusted), "{trusted}");
    }
    for refused in [
        "",
        "   ",
        "not a url",
        "http://smba.trafficmanager.net/teams/",
        "https://smba.trafficmanager.net:8443/teams/",
        "https://user:pw@smba.trafficmanager.net/teams/",
        "https://teams.microsoft.com.evil.example/",
        "https://evil.example/",
    ] {
        assert!(!MicrosoftTeamsServiceUrl::is_trusted(refused), "{refused}");
    }
}

#[test]
fn stored_service_url_resolves_to_itself_or_the_clouds_default() -> TestResult {
    assert_eq!(
        MicrosoftTeamsServiceUrl::resolve(None, MicrosoftTeamsCloud::Gcc)?,
        "https://smba.infra.gcc.teams.microsoft.com/teams"
    );
    assert_eq!(
        MicrosoftTeamsServiceUrl::resolve(Some("  "), MicrosoftTeamsCloud::DoD)?,
        "https://smba.infra.dod.teams.microsoft.us/teams"
    );
    assert_eq!(
        MicrosoftTeamsServiceUrl::resolve(
            Some(" https://smba.trafficmanager.net/emea/ "),
            MicrosoftTeamsCloud::Commercial
        )?,
        "https://smba.trafficmanager.net/emea/"
    );
    let refused = MicrosoftTeamsServiceUrl::resolve(
        Some("https://evil.example/"),
        MicrosoftTeamsCloud::Commercial,
    );
    assert!(
        matches!(refused, Err(TeamsError::UntrustedServiceUrl(ref url)) if url == "https://evil.example/"),
        "{refused:?}"
    );
    Ok(())
}

#[test]
fn graph_next_link_must_stay_on_the_clouds_own_graph_host() -> TestResult {
    let page = validate_graph_next_link(
        "https://graph.microsoft.us/v1.0/teams?$skiptoken=2",
        MicrosoftTeamsCloud::GccHigh,
    )?;
    assert_eq!(page.query(), Some("$skiptoken=2"));
    assert!(validate_graph_next_link(
        "https://dod-graph.microsoft.us/v1.0/teams",
        MicrosoftTeamsCloud::DoD
    )
    .is_ok());

    // A GCC High Graph token never goes to the commercial Graph, nor anywhere else.
    for (link, cloud) in [
        (
            "https://graph.microsoft.com/v1.0/teams",
            MicrosoftTeamsCloud::GccHigh,
        ),
        (
            "https://graph.microsoft.us/v1.0/teams",
            MicrosoftTeamsCloud::Commercial,
        ),
        ("not a url", MicrosoftTeamsCloud::Commercial),
        (
            "http://graph.microsoft.com/v1.0/teams",
            MicrosoftTeamsCloud::Commercial,
        ),
        (
            "https://graph.microsoft.com:8443/v1.0/teams",
            MicrosoftTeamsCloud::Commercial,
        ),
        (
            "https://user:pw@graph.microsoft.com/v1.0/teams",
            MicrosoftTeamsCloud::Commercial,
        ),
    ] {
        let refused = validate_graph_next_link(link, cloud);
        assert!(
            matches!(refused, Err(TeamsError::UntrustedGraphNextLink(ref l)) if l == link),
            "{link} {cloud:?}"
        );
    }
    Ok(())
}

#[test]
fn incoming_webhook_url_must_be_https_on_an_allowlisted_domain() {
    for allowed in [
        "https://contoso.webhook.office.com/webhookb2/abc",
        "https://office.com/webhook",
        "https://outlook.office365.com/webhook/abc",
        "https://prod-01.westus.logic.azure.com/workflows/abc",
        "https://default.environment.api.powerplatform.com/flows/abc",
        "https://contoso.webhook.office.com./webhookb2/abc",
    ] {
        assert!(is_valid_teams_incoming_webhook_url(allowed), "{allowed}");
    }
    for refused in [
        "not a url",
        "http://contoso.webhook.office.com/webhookb2/abc",
        "https://contoso.webhook.office.com:8443/webhookb2/abc",
        "https://user:pw@contoso.webhook.office.com/webhookb2/abc",
        "https://evil-office.com/webhook",
        "https://office.com.evil.example/webhook",
    ] {
        assert!(!is_valid_teams_incoming_webhook_url(refused), "{refused}");
    }
}

#[test]
fn too_large_and_image_refusals_are_told_apart() {
    let api = |status_code: u16, code: Option<&str>| TeamsError::Api {
        status_code,
        code: code.map(str::to_owned),
        message: String::new(),
    };
    assert!(api(413, None).is_message_too_large());
    assert!(api(400, Some("MessageSizeTooBig")).is_message_too_large());
    assert!(!api(400, Some("BadArgument")).is_message_too_large());
    assert!(!TeamsError::Transport("reset".to_owned()).is_message_too_large());

    assert!(api(400, None).may_be_refused_for_images());
    assert!(api(413, None).may_be_refused_for_images());
    assert!(!api(403, None).may_be_refused_for_images());
}
