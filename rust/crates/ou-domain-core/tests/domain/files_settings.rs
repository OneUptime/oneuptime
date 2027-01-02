//! The file, image and custom-field file routes, the global configuration
//! routes, IP allow-listing, custom field definitions, notification credit,
//! domain verification, ACME challenges and GitHub.

use crate::support::*;
use axum::http::StatusCode;
use chrono::Utc;
use ou_base_api::ProjectAuthState;
use ou_config::EnvSource;
use ou_db_pg::{PermissionScope, PlanType, UserPermission, UserTenantAccessPermission};
use ou_domain_core::custom_domains::DnsLookupAnswer;
use ou_domain_core::files_settings::{
    CLEAR_SAVED_SIGN_IN_SETTINGS_NEEDS_SSO_REQUIRED_MESSAGE, DOMAIN_NOT_CHANGEABLE_MESSAGE,
    SIGN_OUT_WITHOUT_SSO_NEEDS_SSO_REQUIRED_MESSAGE,
};
use ou_domain_core::files_settings::{
    GITHUB_CONNECT_PERMISSION_MESSAGE, PLAN_UNKNOWN_MESSAGE, RECHARGE_CANNOT_BE_PAID_MESSAGE,
    SUBSCRIPTION_UNPAID_MESSAGE,
};
use ou_domain_core::server_config::SendingEnvironment;
use ou_domain_core::{
    master_api_key_hash, AcmeChallengeRecord, CoreDomainConfig, CustomFieldCopier,
    CustomFieldDefinitionEntry, CustomFieldOptionCount, CustomFieldRecordEntry, DomainRecord,
    GlobalConfigState, InMemoryDomainVerifier, ServerAlertDestination, StoredFileRecord,
    UserRecord, UserTotpAuthenticator, UserWebAuthnCredential, BROWSER_BINDING_COOKIE_NAME,
};
use ou_notifications::sms_or_call_auto_recharge::SmsOrCallAutoRecharge;
use ou_notifications::workspace_app_health::{MicrosoftTeamsAppSettings, SlackAppSettings};
use ou_workers::executors::finding_alerts::ServerAlertChannel;
use ou_workers::executors::server_alert_card::problems;
use ou_workers::executors::server_alert_destinations::{
    DestinationKind, DestinationTestResult, ServerAlertDestination as SentDestination,
};
use ou_workers::executors::server_alert_test::{
    ServerAlertTestResult, ServerAlertTests, SERVER_ALERT_TESTS_NOT_SERVED,
};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

const MASTER_ONLY: &str = "Unauthorized: Only master admins can perform this action.";
const SIGN_IN_FIRST: &str = "Authentication required. Please sign in to access this resource.";

/// Node opens the server's products to a master admin and to the master API
/// key, which the command line reads them with
/// (`isAuthorizedMasterAdminOrMasterApiKeyMiddleware`), and to nobody else.
#[tokio::test]
async fn the_server_products_are_read_by_a_master_admin_or_the_master_api_key() -> TestResult {
    let fx = Fixture::new()?;
    let uri = "/api/global-config/server-products";
    for call in [fx.get(uri).by_master(), fx.get(uri).with_master_api_key()] {
        let reply = call.send().await?;
        reply.assert_ok();
        assert_eq!(
            reply.json,
            json!({
                "off": {},
                "switchedOff": [],
                "preset": "everything",
                "source": "starting-value",
                "startingValue": "",
                "startingValueUnknownNames": [],
                "isTelemetryIngestionStopped": false,
                "shouldSuggestStoppingIngestion": false,
                "changedAt": null,
            })
        );
    }

    // No access token (Node's isAuthorizedMasterAdminMiddleware): 401.
    for call in [fx.get(uri), fx.get(uri).with_api_key()] {
        call.send()
            .await?
            .assert_error(StatusCode::UNAUTHORIZED, ACCESS_TOKEN_REQUIRED);
    }
    for call in [
        fx.get(uri).by_owner(),
        fx.get(uri).by_member(),
        fx.get(uri).by_outsider(),
        fx.get(uri).through_read_only_mcp(),
    ] {
        call.send()
            .await?
            .assert_error(StatusCode::UNPROCESSABLE_ENTITY, MASTER_ONLY);
    }
    Ok(())
}

/// What `/global-config/vars` holds on a fresh installation: Node's
/// `GlobalConfigAPI.buildVarsResponse`.
fn fresh_vars() -> Value {
    json!({
        "disableUserProjectCreation": false,
        "disablePushNotifications": false,
        "canSendEmail": true,
        "canSendSmsOrCall": true,
        "canProjectsChooseCallVoice": false,
        "addTeamMembersWithoutInvitation": false,
    })
}

/// Anybody reads the vars, signed in or not, so they hold only the switches
/// the pages follow and whether the server can send (Node's
/// `GlobalConfigAPI.buildVarsResponse`): never the version the server runs,
/// which tells anybody which published security issues it still has, and
/// which Node gives master admins alone.
#[tokio::test]
async fn the_vars_anybody_reads_never_tell_the_servers_version() -> TestResult {
    let fx = Fixture::new()?;
    for call in [
        fx.get("/api/global-config/vars"),
        fx.get("/api/global-config/vars").by_member(),
        fx.get("/api/global-config/vars").by_master(),
    ] {
        let reply = call.send().await?;
        reply.assert_ok();
        assert_eq!(reply.json, fresh_vars());
    }
    Ok(())
}

/// Changes the server's global configuration as its settings pages would.
async fn configure(fx: &Fixture, change: impl FnOnce(&mut GlobalConfigState)) -> TestResult {
    let mut cfg = fx.store.get_global_config().await?;
    change(&mut cfg);
    fx.store.set_global_config(cfg).await?;
    Ok(())
}

/// A fixture for a self-hosted server: billing off.
fn self_hosted() -> Res<Fixture> {
    Fixture::build(
        CoreDomainConfig {
            billing_enabled: false,
            ..CoreDomainConfig::default()
        },
        |_| {},
    )
}

/// The vars follow the master admins' switches, and say no for a channel
/// whose settings are missing.
#[tokio::test]
async fn the_vars_follow_the_servers_switches_and_settings() -> TestResult {
    let fx = Fixture::new()?;
    configure(&fx, |cfg| {
        cfg.disable_user_project_creation = true;
        cfg.disable_push_notifications = true;
        cfg.email_configured = false;
        cfg.twilio_configured = false;
    })
    .await?;
    let reply = fx.get("/api/global-config/vars").send().await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({
            "disableUserProjectCreation": true,
            "disablePushNotifications": true,
            "canSendEmail": false,
            "canSendSmsOrCall": false,
            "canProjectsChooseCallVoice": false,
            "addTeamMembersWithoutInvitation": false,
        })
    );
    Ok(())
}

/// The pages that add people say whether they join at once or are invited (#14611): at once only
/// on a self-hosted server whose master admin has it so, never on OneUptime Cloud, which goes by
/// no such setting.
#[tokio::test]
async fn the_vars_say_whether_people_join_without_an_invitation() -> TestResult {
    for (server, is_on) in [(Fixture::new()?, false), (self_hosted()?, true)] {
        configure(&server, |cfg| {
            cfg.add_team_members_without_invitation = true;
        })
        .await?;
        let reply = server.get("/api/global-config/vars").send().await?;
        reply.assert_ok();
        assert_eq!(reply.json["addTeamMembersWithoutInvitation"], json!(is_on));
    }
    Ok(())
}

/// Projects choose the voice of their calls only on a self-hosted server
/// whose master admin, or whose environment, let them
/// (`ProjectCallVoice.areOffered`): never on OneUptime Cloud, where billing is
/// on.
#[tokio::test]
async fn projects_choose_a_call_voice_only_on_a_self_hosted_server_that_lets_them() -> TestResult {
    let cloud = Fixture::new()?;
    configure(&cloud, |cfg| cfg.let_projects_choose_call_voice = true).await?;
    let reply = cloud.get("/api/global-config/vars").send().await?;
    assert_eq!(reply.json["canProjectsChooseCallVoice"], json!(false));

    let fx = self_hosted()?;
    let reply = fx.get("/api/global-config/vars").send().await?;
    assert_eq!(reply.json, fresh_vars());
    configure(&fx, |cfg| cfg.let_projects_choose_call_voice = true).await?;
    let reply = fx.get("/api/global-config/vars").send().await?;
    assert_eq!(reply.json["canProjectsChooseCallVoice"], json!(true));

    // The environment wins over the switch; neither yes nor no is no (#17546).
    for (said, is_on, may_choose) in [
        ("true", false, true),
        ("false", true, false),
        ("maybe", true, false),
    ] {
        std::env::set_var("GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE", said);
        configure(&fx, |cfg| cfg.let_projects_choose_call_voice = is_on).await?;
        let reply = fx.get("/api/global-config/vars").send().await?;
        let answer = &reply.json["canProjectsChooseCallVoice"];
        assert_eq!(answer, &json!(may_choose), "{said}");
    }
    Ok(())
}

const FILE: &str = "f1000000-0000-4000-8000-000000000001";
const OTHER_FILE: &str = "f1000000-0000-4000-8000-000000000002";
const RECORD: &str = "1c000000-0000-4000-8000-000000000001";

/// What every served file goes out with besides its type and disposition, so
/// that it can never run as a page on OneUptime's origin (Node's
/// `Response.setFileHeaders`).
const SANDBOX: &str = "sandbox; script-src 'none'; object-src 'none'; frame-ancestors 'none'";

/// A public file of `PROJECT` that `OWNER` uploaded, with an access token.
fn public_file(id: &str, name: &str, mime_type: &str) -> StoredFileRecord {
    StoredFileRecord {
        id: id.to_string(),
        project_id: Some(PROJECT.to_string()),
        uploader_user_id: Some(OWNER.to_string()),
        image_access_token: Some(format!("token-{id}")),
        is_public: true,
        is_icon: false,
        name: name.to_string(),
        mime_type: mime_type.to_string(),
        bytes: format!("bytes of {name}").into_bytes(),
        readable_record_project_ids: Vec::new(),
    }
}

/// An incident of `PROJECT` whose file custom field holds `files`.
fn incident_holding(files: &[&str]) -> CustomFieldRecordEntry {
    CustomFieldRecordEntry {
        project_id: PROJECT.to_string(),
        record_kind: "incident".to_string(),
        record_id: RECORD.to_string(),
        allowed_reader_user_ids: None,
        custom_fields_readable: true,
        held_file_ids: files.iter().map(ToString::to_string).collect(),
    }
}

fn custom_field_file(file: &str) -> String {
    format!("/api/custom-field-file/{PROJECT}/incident/{RECORD}/{file}")
}

/// The type, disposition and protections a file was served with.
fn served_as(reply: &Reply) -> [Option<&str>; 5] {
    [
        reply.header("content-type"),
        reply.header("content-disposition"),
        reply.header("x-content-type-options"),
        reply.header("content-security-policy"),
        reply.header("x-frame-options"),
    ]
}

fn protected<'a>(content_type: &'a str, disposition: &'a str) -> [Option<&'a str>; 5] {
    [
        Some(content_type),
        Some(disposition),
        Some("nosniff"),
        Some(SANDBOX),
        Some("DENY"),
    ]
}

/// A stored type is what its uploader said. Only a type Node knows is sent
/// back (`Response.getSafeFileType`), anything else as opaque bytes; and
/// only raster images and browser-playable videos, which carry no script,
/// are shown in the page - an SVG, a PDF or an HTML page downloads instead
/// (`Response.setFileHeaders`). Every file carries nosniff, a sandboxing
/// policy and a refusal to be framed.
#[tokio::test]
async fn an_image_route_shows_only_raster_images_and_videos_in_the_page() -> TestResult {
    let fx = Fixture::new()?;
    for (name, stored_type, served_type, disposition) in [
        ("logo.png", "image/png", "image/png", "inline"),
        ("photo.jpg", " IMAGE/JPEG ", "image/jpeg", "inline"),
        (
            "favicon.ico",
            "image/vnd.microsoft.icon",
            "image/vnd.microsoft.icon",
            "inline",
        ),
        ("demo.mp4", "video/mp4", "video/mp4", "inline"),
        (
            "diagram.svg",
            "image/svg+xml",
            "image/svg+xml",
            "attachment",
        ),
        (
            "report.pdf",
            "application/pdf",
            "application/pdf",
            "attachment",
        ),
        (
            "page.html",
            "text/html",
            "application/octet-stream",
            "attachment",
        ),
        (
            "tool.js",
            "application/javascript",
            "application/octet-stream",
            "attachment",
        ),
        ("blank", "", "application/octet-stream", "attachment"),
    ] {
        fx.store.insert_file(public_file(FILE, name, stored_type));
        for uri in [
            format!("/api/file/image/{FILE}"),
            format!("/api/file/image/access-token/token-{FILE}"),
        ] {
            let reply = fx.get(&uri).send().await?;
            reply.assert_ok();
            let header = format!("{disposition}; filename=\"{name}\"; filename*=UTF-8''{name}");
            assert_eq!(served_as(&reply), protected(served_type, &header), "{name}");
            assert_eq!(reply.bytes, format!("bytes of {name}").into_bytes());
            assert_eq!(reply.header("cache-control"), Some("public, max-age=86400"));
        }
    }
    Ok(())
}

/// A custom field's file always downloads, raster image or not, and is
/// never cached (Node's `CustomFieldFileAPI.download`).
#[tokio::test]
async fn a_custom_fields_file_always_downloads() -> TestResult {
    let fx = Fixture::new()?;
    fx.store
        .insert_custom_field_record(incident_holding(&[FILE, OTHER_FILE]));
    fx.store
        .insert_file(public_file(FILE, "screenshot.png", "image/png"));
    fx.store
        .insert_file(public_file(OTHER_FILE, "notes.html", "text/html"));

    let reply = fx.get(&custom_field_file(FILE)).by_owner().send().await?;
    reply.assert_ok();
    assert_eq!(
        served_as(&reply),
        protected(
            "image/png",
            "attachment; filename=\"screenshot.png\"; filename*=UTF-8''screenshot.png"
        )
    );
    assert_eq!(reply.bytes, b"bytes of screenshot.png".to_vec());
    assert_eq!(
        reply.header("cache-control"),
        Some("no-store, no-cache, must-revalidate")
    );

    let reply = fx
        .get(&custom_field_file(OTHER_FILE))
        .by_owner()
        .send()
        .await?;
    assert_eq!(
        served_as(&reply),
        protected(
            "application/octet-stream",
            "attachment; filename=\"notes.html\"; filename*=UTF-8''notes.html"
        )
    );
    Ok(())
}

/// A file's name goes out twice (RFC 6266, Node's
/// `Response.getContentDisposition`): as ASCII, every other character an
/// underscore, for old clients; and whole, percent-encoded, so a non-Latin
/// name downloads under its own name. Neither can close the quoted string
/// or split the header. A name is cut at 100 UTF-16 units, as JavaScript
/// counts them: a name Node's column holds (100 characters at most) is cut
/// when its characters take two units each. A file with no name is
/// "download".
#[tokio::test]
async fn a_files_name_is_sent_safely_and_whole() -> TestResult {
    let fx = Fixture::new()?;
    fx.store
        .insert_custom_field_record(incident_holding(&[FILE]));
    let long = format!("{}.png", "😀".repeat(52));
    let cut = ("_".repeat(100), "%F0%9F%98%80".repeat(50));
    for (name, header) in [
        (
            "Q3 \"final\" (v2)!.pdf".to_string(),
            "attachment; filename=\"Q3__final___v2__.pdf\"; filename*=UTF-8''Q3%20%22final%22%20%28v2%29%21.pdf".to_string(),
        ),
        (
            "月次レポート.pdf".to_string(),
            "attachment; filename=\"______.pdf\"; filename*=UTF-8''%E6%9C%88%E6%AC%A1%E3%83%AC%E3%83%9D%E3%83%BC%E3%83%88.pdf".to_string(),
        ),
        (
            "it's\r\nSet-Cookie: x=1.txt".to_string(),
            "attachment; filename=\"it_s__Set-Cookie__x_1.txt\"; filename*=UTF-8''it%27s%0D%0ASet-Cookie%3A%20x%3D1.txt".to_string(),
        ),
        (
            "😀 ~.txt".to_string(),
            "attachment; filename=\"____.txt\"; filename*=UTF-8''%F0%9F%98%80%20~.txt".to_string(),
        ),
        (
            "  ".to_string(),
            "attachment; filename=\"download\"; filename*=UTF-8''download".to_string(),
        ),
        (
            long,
            format!("attachment; filename=\"{}\"; filename*=UTF-8''{}", cut.0, cut.1),
        ),
    ] {
        fx.store.insert_file(public_file(FILE, &name, "application/pdf"));
        let reply = fx.get(&custom_field_file(FILE)).by_owner().send().await?;
        reply.assert_ok();
        assert_eq!(reply.header("content-disposition"), Some(header.as_str()), "{name}");
    }
    Ok(())
}

const FILE_NOT_FOUND: &str = "File not found";

/// A file is public only while it is marked public: Node's image routes read
/// `isPublic: true` alone (`FileViewerAccess.findPublicFile` and
/// `findReadableFile`), and an icon is made public when the record that
/// shows it is saved (`FileService.makeRecordFilesPublic`). Being an icon
/// opens a file to nobody.
#[tokio::test]
async fn an_icon_that_is_not_public_is_served_by_neither_image_route() -> TestResult {
    let fx = Fixture::new()?;
    let mut icon = public_file(FILE, "probe.png", "image/png");
    icon.is_public = false;
    icon.is_icon = true;
    fx.store.insert_file(icon);
    for uri in [
        format!("/api/file/image/{FILE}"),
        format!("/api/file/image/access-token/token-{FILE}"),
    ] {
        fx.get(&uri)
            .send()
            .await?
            .assert_error(StatusCode::NOT_FOUND, FILE_NOT_FOUND);
    }
    Ok(())
}

/// A private image of `PROJECT` that `OWNER` uploaded, which a record its
/// members may read shows.
fn private_image(id: &str) -> StoredFileRecord {
    let mut image = public_file(id, "draft.png", "image/png");
    image.is_public = false;
    image.readable_record_project_ids = vec![PROJECT.to_string()];
    image
}

fn image_by_token(id: &str) -> String {
    format!("/api/file/image/access-token/token-{id}")
}

/// A private inline image is for the people who see it in their browser,
/// and Node reads who is asking from their own session alone
/// (`FileViewerAccess.getViewer`, `UserMiddleware.getSessionUser`): an API
/// key, the master API key and an MCP client open no private image,
/// whatever else they may read. A private file goes out for its viewer
/// alone, cached by no one.
#[tokio::test]
async fn a_private_image_is_opened_only_through_a_signed_in_session() -> TestResult {
    let fx = Fixture::new()?;
    fx.store.insert_file(private_image(FILE));
    let uri = image_by_token(FILE);
    for call in [
        fx.get(&uri).by_master(),
        fx.get(&uri).by_owner(),
        fx.get(&uri).by_member(),
    ] {
        let reply = call.send().await?;
        reply.assert_ok();
        assert_eq!(
            served_as(&reply),
            protected(
                "image/png",
                "inline; filename=\"draft.png\"; filename*=UTF-8''draft.png"
            )
        );
        assert_eq!(reply.header("cache-control"), Some("private, no-store"));
        assert_eq!(reply.bytes, b"bytes of draft.png".to_vec());
    }
    for call in [
        fx.get(&uri).with_master_api_key(),
        fx.get(&uri).with_api_key(),
        fx.get(&uri).through_read_only_mcp(),
    ] {
        call.send()
            .await?
            .assert_error(StatusCode::NOT_FOUND, FILE_NOT_FOUND);
    }
    Ok(())
}

/// Of the people signed in, a private image opens for a master admin and
/// for the members of its project as they are now: its uploader, and those
/// who may read a record that shows it (Node's `FileViewerAccess`). What
/// they hold is read from the image's own project, whatever project the
/// request names; everybody else - and anybody whose session cannot be
/// read - is answered as for an image that does not exist.
#[tokio::test]
async fn a_private_image_opens_for_its_uploader_and_the_readers_of_a_record_showing_it(
) -> TestResult {
    let fx = Fixture::new()?;
    let mut unshown = private_image(FILE);
    unshown.readable_record_project_ids.clear();
    fx.store.insert_file(unshown);
    let uri = image_by_token(FILE);

    for call in [
        fx.get(&uri).by_owner(),
        fx.get(&uri).bearer(&fx.owner),
        fx.get(&uri).bearer(&fx.owner).project(UNKNOWN_PROJECT),
        fx.get(&uri).by_master(),
    ] {
        call.send().await?.assert_ok();
    }
    for call in [
        fx.get(&uri),
        fx.get(&uri).by_member(),
        fx.get(&uri).by_outsider(),
        fx.get(&uri).bearer("not-a-session"),
    ] {
        call.send()
            .await?
            .assert_error(StatusCode::NOT_FOUND, FILE_NOT_FOUND);
    }

    // Shown in a record of its project, it opens for that project's members.
    fx.store.insert_file(private_image(FILE));
    for call in [
        fx.get(&uri).by_member(),
        fx.get(&uri).bearer(&fx.member),
        fx.get(&uri).bearer(&fx.member).project(OTHER_PROJECT),
    ] {
        call.send().await?.assert_ok();
    }
    fx.get(&uri)
        .by_outsider()
        .send()
        .await?
        .assert_error(StatusCode::NOT_FOUND, FILE_NOT_FOUND);

    // A record of another project showing it opens nothing.
    let mut elsewhere = private_image(FILE);
    elsewhere.readable_record_project_ids = vec![OTHER_PROJECT.to_string()];
    fx.store.insert_file(elsewhere);
    fx.get(&uri)
        .by_member()
        .send()
        .await?
        .assert_error(StatusCode::NOT_FOUND, FILE_NOT_FOUND);
    Ok(())
}

/// Having uploaded a project's image opens it to nobody who has left the
/// project (Node's `FileOwnership.maySeeFile` asks the project first); an
/// image of no project is its uploader's alone; and an image of a project
/// that cannot be opened - gone, say - is a master admin's alone.
#[tokio::test]
async fn an_uploader_who_left_the_project_no_longer_opens_its_private_image() -> TestResult {
    let fx = Fixture::new()?;
    let mut left_behind = private_image(FILE);
    left_behind.uploader_user_id = Some(OUTSIDER.to_string());
    fx.store.insert_file(left_behind);
    let uri = image_by_token(FILE);
    fx.get(&uri)
        .by_outsider()
        .send()
        .await?
        .assert_error(StatusCode::NOT_FOUND, FILE_NOT_FOUND);

    let mut own = private_image(OTHER_FILE);
    own.project_id = None;
    own.uploader_user_id = Some(OUTSIDER.to_string());
    fx.store.insert_file(own);
    let own_uri = image_by_token(OTHER_FILE);
    fx.get(&own_uri).by_outsider().send().await?.assert_ok();
    fx.get(&own_uri)
        .by_member()
        .send()
        .await?
        .assert_error(StatusCode::NOT_FOUND, FILE_NOT_FOUND);

    let mut orphan = private_image(FILE);
    orphan.project_id = Some(UNKNOWN_PROJECT.to_string());
    orphan.readable_record_project_ids = vec![UNKNOWN_PROJECT.to_string()];
    fx.store.insert_file(orphan);
    fx.get(&uri)
        .by_owner()
        .send()
        .await?
        .assert_error(StatusCode::NOT_FOUND, FILE_NOT_FOUND);
    fx.get(&uri).by_master().send().await?.assert_ok();
    Ok(())
}

const DESTINATIONS: &str = "/api/global-config/server-alerts/destinations";
const SLACK_HOOK: &str = "https://hooks.slack.com/services/T0/B0/XXXX";

fn destination(id: &str, kind: &str, target: &str) -> ServerAlertDestination {
    ServerAlertDestination {
        id: id.to_string(),
        kind: kind.to_string(),
        target: target.to_string(),
        name: String::new(),
        secret: None,
        key: None,
        region: None,
        on_call_policy_id: None,
        added_at: None,
    }
}

async fn destinations(fx: &Fixture) -> Res<Vec<ServerAlertDestination>> {
    Ok(fx
        .store
        .get_global_config()
        .await?
        .server_alert_destinations)
}

/// A destination's address is its credential - a Slack, Teams or Discord
/// webhook carries its secret in its path, others a token in the query or a
/// user and password - so Node never sends one back: a row shows its
/// scheme, host and port, and "/•••" where the rest was left out
/// (`ServerAlertDestinationsUtil.toRow`, `WebhookAddressMask.mask`). The
/// address is kept whole, to send to.
#[tokio::test]
async fn an_alert_destinations_address_is_never_sent_back_whole() -> TestResult {
    let fx = Fixture::new()?;
    let reply = fx
        .post(DESTINATIONS)
        .by_master()
        .json(json!({ "destination": { "kind": "slack", "name": "Ops Slack", "url": SLACK_HOOK } }))
        .send()
        .await?;
    reply.assert_ok();
    // Node answers the destinations, the one added among them.
    assert_eq!(reply.json.get("destination"), None);
    let id = reply.json["destinations"][0]["id"]
        .as_str()
        .ok_or("no destination id")?
        .to_string();
    let row = json!({
        "id": id,
        "kind": "slack",
        "name": "Ops Slack",
        "target": "https://hooks.slack.com/•••",
        "addedAt": "2026-01-01T00:00:00.000Z",
    });
    assert_eq!(reply.json["destinations"], json!([row]));
    let mut expected = destination(&id, "slack", SLACK_HOOK);
    expected.name = "Ops Slack".to_string();
    expected.added_at = Some("2026-01-01T00:00:00.000Z".to_string());
    assert_eq!(destinations(&fx).await?, vec![expected]);

    let reply = fx.get(DESTINATIONS).by_master().send().await?;
    reply.assert_ok();
    assert_eq!(reply.json, json!({ "destinations": [row] }));
    Ok(())
}

/// What a row keeps of each address, as Node's `WebhookAddressMask` tests
/// have it: an address with nothing past its port is kept whole, a default
/// port and the case of the scheme and host as a browser reads them; one
/// that is not a web address with a readable host is the mask alone; and
/// nothing is nothing. PagerDuty and Opsgenie show the events address they
/// are sent to, a project on this server its name, or its id where it cannot
/// be read (`ServerAlertDestinationsUtil.getTarget`,
/// `ServerAlertDestinationStore.toRows`).
#[tokio::test]
async fn a_destination_row_keeps_only_the_scheme_host_and_port_of_its_address() -> TestResult {
    let fx = Fixture::new()?;
    let cases = [
        ("webhook", SLACK_HOOK, "https://hooks.slack.com/•••"),
        (
            "microsoftTeams",
            "https://example.webhook.office.com/webhookb2/abc@def/IncomingWebhook/123/456",
            "https://example.webhook.office.com/•••",
        ),
        (
            "webhook",
            "https://alerts.example.com/in?token=s3cr3t",
            "https://alerts.example.com/•••",
        ),
        (
            "webhook",
            "https://alerts.example.com?token=s3cr3t",
            "https://alerts.example.com/•••",
        ),
        (
            "webhook",
            "https://alerts.example.com/#s3cr3t",
            "https://alerts.example.com/•••",
        ),
        (
            "webhook",
            "https://user:pass@alerts.example.com:8443/in",
            "https://alerts.example.com:8443/•••",
        ),
        (
            "webhook",
            "https://user:pass@alerts.example.com",
            "https://alerts.example.com/•••",
        ),
        (
            "webhook",
            "http://10.0.0.5:8080/hook",
            "http://10.0.0.5:8080/•••",
        ),
        (
            "webhook",
            " https://alerts.example.com ",
            "https://alerts.example.com",
        ),
        (
            "webhook",
            "https://alerts.example.com/?#",
            "https://alerts.example.com",
        ),
        (
            "webhook",
            "HTTPS://Alerts.Example.COM:443/",
            "https://alerts.example.com",
        ),
        (
            "webhook",
            "http://alerts.example.com:80",
            "http://alerts.example.com",
        ),
        (
            "webhook",
            "https://alerts.example.com:",
            "https://alerts.example.com",
        ),
        (
            "webhook",
            "https://hooks.slack.com/•••",
            "https://hooks.slack.com/•••",
        ),
        ("webhook", "not an address s3cr3t", "•••"),
        ("webhook", "javascript:alert(1)", "•••"),
        ("email", "mailto:someone@example.com", "•••"),
        ("webhook", "https://", "•••"),
        ("webhook", "https://bad host/s3cr3t", "•••"),
        ("webhook", "https://alerts.example.com:99999/s3cr3t", "•••"),
        ("webhook", "https://alerts.example.com:+443/s3cr3t", "•••"),
        ("webhook", "•••", "•••"),
        ("webhook", "   ", ""),
        (
            "pagerDuty",
            "R0UTINGKEY",
            "https://events.pagerduty.com/•••",
        ),
        ("opsgenie", "0p5-k3y", "https://api.opsgenie.com/•••"),
        ("projectOnThisServer", PROJECT, "Acme Prod"),
        ("projectOnThisServer", UNKNOWN_PROJECT, UNKNOWN_PROJECT),
    ];
    let seeded: Vec<ServerAlertDestination> = cases
        .iter()
        .enumerate()
        .map(|(i, (kind, target, _))| destination(&format!("d{i}"), kind, target))
        .collect();
    configure(&fx, |cfg| cfg.server_alert_destinations = seeded.clone()).await?;

    let reply = fx.get(DESTINATIONS).by_master().send().await?;
    reply.assert_ok();
    let rows: Vec<Value> = cases
        .iter()
        .enumerate()
        .map(|(i, (kind, _, shown))| {
            json!({
                "id": format!("d{i}"),
                "kind": kind,
                "name": "",
                "target": shown,
                "addedAt": null,
            })
        })
        .collect();
    assert_eq!(reply.json, json!({ "destinations": rows }));
    let stored = destinations(&fx).await?;
    assert_eq!(stored.len(), seeded.len());
    for (got, want) in stored.iter().zip(seeded.iter()) {
        assert_eq!(
            (&got.id, &got.kind, &got.target),
            (&want.id, &want.kind, &want.target)
        );
    }
    Ok(())
}

const END_SESSIONS: &str = "/api/global-config/sessions-without-sso/end";
const CLEAR_SIGN_IN: &str = "/api/global-config/saved-sign-in-settings/clear";

/// Everybody the store holds, by id.
async fn users_by_id(fx: &Fixture) -> Res<Vec<UserRecord>> {
    let mut users = fx.store.list_users().await?;
    users.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(users)
}

async fn user(fx: &Fixture, id: &str) -> Res<UserRecord> {
    fx.store
        .get_user(id)
        .await?
        .ok_or_else(|| "no such user".into())
}

/// Signing out everybody who signed in without SSO, or clearing the
/// passwords and second steps people saved, is refused while the server
/// does not require SSO: they would sign in again with them at once
/// (Node's `GlobalConfigAPI` sessions-without-sso/end and
/// `LocalSignInClearing.clearForEveryoneCoveredBySsoRequirement`). Nothing
/// changes.
#[tokio::test]
async fn nobody_is_signed_out_or_cleared_while_sso_is_not_required() -> TestResult {
    let fx = Fixture::new()?;
    let before = serde_json::to_value(users_by_id(&fx).await?)?;
    fx.post(END_SESSIONS)
        .by_master()
        .send()
        .await?
        .assert_error(
            StatusCode::BAD_REQUEST,
            SIGN_OUT_WITHOUT_SSO_NEEDS_SSO_REQUIRED_MESSAGE,
        );
    fx.post(CLEAR_SIGN_IN)
        .by_master()
        .send()
        .await?
        .assert_error(
            StatusCode::BAD_REQUEST,
            CLEAR_SAVED_SIGN_IN_SETTINGS_NEEDS_SSO_REQUIRED_MESSAGE,
        );
    assert_eq!(serde_json::to_value(users_by_id(&fx).await?)?, before);
    Ok(())
}

/// Once the server requires SSO, a master admin signs out everybody but
/// master admins who signed in without it, and, once they confirmed it's
/// them, clears what everybody but master admins saved to sign in with:
/// password, authenticator app, backup codes and security keys. Somebody
/// with nothing saved is left alone, and so is every master admin.
#[tokio::test]
async fn once_sso_is_required_everybody_but_master_admins_is_signed_out_and_cleared() -> TestResult
{
    let fx = Fixture::new()?;
    configure(&fx, |cfg| cfg.require_sso_for_login = true).await?;
    let mut owner = user(&fx, OWNER).await?;
    owner.password_hash = Some("scrypt-hash".to_string());
    owner.password_salt = Some("salt".to_string());
    owner.enable_two_factor_auth = true;
    owner.totp_authenticators = vec![UserTotpAuthenticator {
        id: "0f000000-0000-4000-8000-0000000000c1".to_string(),
        name: "Phone".to_string(),
        secret: "JBSWY3DPEHPK3PXP".to_string(),
        is_verified: true,
    }];
    owner.backup_code_hashes = vec!["backup-code-hash".to_string()];
    owner.webauthn_credentials = vec![UserWebAuthnCredential {
        id: "0f000000-0000-4000-8000-0000000000b1".to_string(),
        name: "Security key".to_string(),
        created_at_ms: fx.now_ms(),
        credential_id: "Y3JlZGVudGlhbC0x".to_string(),
        public_key: String::new(),
        counter: 0,
        is_passkey: Some(false),
        transports: Vec::new(),
        is_verified: true,
    }];
    owner.sessions_without_sso = 3;
    fx.store.upsert_user(owner).await?;
    let mut member = user(&fx, MEMBER).await?;
    member.password_hash = Some("member-hash".to_string());
    member.password_salt = Some("member-salt".to_string());
    fx.store.upsert_user(member).await?;
    let mut outsider = user(&fx, OUTSIDER).await?;
    outsider.has_local_sign_in = false;
    outsider.sessions_without_sso = 0;
    fx.store.upsert_user(outsider.clone()).await?;
    fx.store.end_user_sessions_without_sso(OUTSIDER).await?;
    let mut master = user(&fx, MASTER).await?;
    master.password_hash = Some("master-hash".to_string());
    master.sessions_without_sso = 2;
    fx.store.upsert_user(master).await?;

    let reply = fx.post(END_SESSIONS).by_master().send().await?;
    reply.assert_ok();
    assert_eq!(reply.json, json!({ "sessionsEnded": 4 }));
    let sessions: Vec<(String, u32)> = users_by_id(&fx)
        .await?
        .into_iter()
        .map(|u| (u.id, u.sessions_without_sso))
        .collect();
    assert_eq!(
        sessions,
        vec![
            (MASTER.to_string(), 2),
            (OWNER.to_string(), 0),
            (MEMBER.to_string(), 0),
            (OUTSIDER.to_string(), 0),
        ]
    );

    // As for one person's settings, it waits until the master admin confirmed it's them.
    let before = serde_json::to_value(users_by_id(&fx).await?)?;
    let refused = fx.post(CLEAR_SIGN_IN).by_master().send().await?;
    refused.assert_error(
        StatusCode::BAD_REQUEST,
        "Confirm it's you before you make this change, then try again.",
    );
    assert_eq!(
        (
            &refused.json["refusalCode"],
            &refused.json["reauthenticationPurpose"]
        ),
        (&json!("reauthentication_required"), &json!("AdminChange"))
    );
    assert_eq!(serde_json::to_value(users_by_id(&fx).await?)?, before);

    fx.confirm_master().await?;
    let master = user(&fx, MASTER).await?;
    let reply = fx.post(CLEAR_SIGN_IN).by_master().send().await?;
    reply.assert_ok();
    assert_eq!(reply.json, json!({ "peopleCleared": 2 }));
    let owner = user(&fx, OWNER).await?;
    assert_eq!(
        (
            owner.has_local_sign_in,
            owner.password_hash,
            owner.password_salt,
            owner.enable_two_factor_auth,
            owner.totp_authenticators.len(),
            owner.backup_code_hashes.len(),
            owner.webauthn_credentials.len(),
        ),
        (false, None, None, false, 0, 0, 0)
    );
    assert!(!user(&fx, MEMBER).await?.has_local_sign_in);
    assert_eq!(
        serde_json::to_value(user(&fx, MASTER).await?)?,
        serde_json::to_value(master)?
    );
    assert_eq!(
        serde_json::to_value(user(&fx, OUTSIDER).await?)?,
        serde_json::to_value(outsider)?
    );
    Ok(())
}

/// An image route answers a token or an id that names no file, or that is
/// no id at all, as it answers a file nobody may see; a private file is
/// never served by its id, whoever asks.
#[tokio::test]
async fn an_image_route_answers_every_miss_as_a_file_that_does_not_exist() -> TestResult {
    let fx = Fixture::new()?;
    fx.store.insert_file(private_image(FILE));
    for call in [
        fx.get("/api/file/image/access-token/%20"),
        fx.get("/api/file/image/access-token/no-such-token"),
        fx.get("/api/file/image/not-an-id"),
        fx.get(&format!("/api/file/image/{OTHER_FILE}")),
        fx.get(&format!("/api/file/image/{FILE}")).by_master(),
        fx.get(&format!("/api/file/image/{FILE}")).by_owner(),
    ] {
        call.send()
            .await?
            .assert_error(StatusCode::NOT_FOUND, FILE_NOT_FOUND);
    }
    let reply = fx
        .get(&format!("/api/file/image/access-token/%20token-{FILE}%20"))
        .by_owner()
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(reply.bytes, b"bytes of draft.png".to_vec());
    Ok(())
}

/// A custom field's file goes to whoever may read its record in its
/// project - a member, a project API key, a master admin - read-only
/// credentials included, since this is a read.
#[tokio::test]
async fn a_custom_fields_file_goes_to_whoever_may_read_its_record() -> TestResult {
    let fx = Fixture::new()?;
    fx.store
        .insert_custom_field_record(incident_holding(&[FILE]));
    let mut file = public_file(FILE, "contract.pdf", "application/pdf");
    file.is_public = false;
    fx.store.insert_file(file);
    let uri = custom_field_file(FILE);
    for call in [
        fx.get(&uri).by_owner(),
        fx.get(&uri).by_member(),
        fx.get(&uri).bearer(&fx.member),
        fx.get(&uri).by_master(),
        fx.get(&uri).with_api_key(),
        fx.get(&uri).with_read_only_api_key(),
        fx.get(&uri).through_read_only_mcp(),
        fx.get(&format!(
            "/api/custom-field-file/{}/incident/{}/{}",
            PROJECT.to_uppercase(),
            RECORD.to_uppercase(),
            FILE.to_uppercase()
        ))
        .by_owner(),
    ] {
        let reply = call.send().await?;
        reply.assert_ok();
        assert_eq!(reply.bytes, b"bytes of contract.pdf".to_vec());
    }
    Ok(())
}

/// Everything else is answered as a file that does not exist, so the route
/// tells nobody which files are there (Node's `CustomFieldFileAPI`): a
/// kind of record that has no custom fields, ids that are not ids, a caller
/// who cannot open the project, a record that is not there or whose custom
/// fields they may not read, a file of the project no file field of the
/// record holds, a file it holds that is gone, and a file of another
/// project - or of none - whatever the record says.
#[tokio::test]
async fn a_custom_fields_file_is_not_found_for_anybody_who_may_not_read_it() -> TestResult {
    let fx = Fixture::new()?;
    let orphan = "f1000000-0000-4000-8000-000000000003";
    let gone = "f1000000-0000-4000-8000-000000000004";
    let unheld = "f1000000-0000-4000-8000-000000000005";
    let held = [FILE, OTHER_FILE, orphan, gone];
    fx.store.insert_custom_field_record(incident_holding(&held));
    fx.store
        .insert_file(public_file(FILE, "contract.pdf", "application/pdf"));
    fx.store
        .insert_file(public_file(unheld, "unheld.pdf", "application/pdf"));
    let mut elsewhere = public_file(OTHER_FILE, "other.pdf", "application/pdf");
    elsewhere.project_id = Some(OTHER_PROJECT.to_string());
    fx.store.insert_file(elsewhere);
    let mut nowhere = public_file(orphan, "orphan.pdf", "application/pdf");
    nowhere.project_id = None;
    fx.store.insert_file(nowhere);
    let held_elsewhere = format!("/api/custom-field-file/{OTHER_PROJECT}/incident/{RECORD}/{FILE}");
    let missing_record = "1c000000-0000-4000-8000-000000000099";
    for call in [
        fx.get(&format!(
            "/api/custom-field-file/{PROJECT}/ticket/{RECORD}/{FILE}"
        ))
        .by_owner(),
        fx.get(&format!(
            "/api/custom-field-file/not-a-project/incident/{RECORD}/{FILE}"
        ))
        .by_owner(),
        fx.get(&format!(
            "/api/custom-field-file/{PROJECT}/incident/not-a-record/{FILE}"
        ))
        .by_owner(),
        fx.get(&format!(
            "/api/custom-field-file/{PROJECT}/incident/{RECORD}/not-a-file"
        ))
        .by_owner(),
        fx.get(&custom_field_file(FILE)),
        fx.get(&custom_field_file(FILE)).bearer("not-a-session"),
        fx.get(&custom_field_file(FILE)).by_outsider(),
        fx.get(&held_elsewhere).by_member(),
        fx.get(&format!(
            "/api/custom-field-file/{UNKNOWN_PROJECT}/incident/{RECORD}/{FILE}"
        ))
        .by_owner(),
        fx.get(&format!(
            "/api/custom-field-file/{PROJECT}/alert/{RECORD}/{FILE}"
        ))
        .by_owner(),
        fx.get(&format!(
            "/api/custom-field-file/{PROJECT}/incident/{missing_record}/{FILE}"
        ))
        .by_owner(),
        fx.get(&custom_field_file(unheld)).by_owner(),
        fx.get(&custom_field_file(gone)).by_owner(),
        fx.get(&custom_field_file(OTHER_FILE)).by_owner(),
        fx.get(&custom_field_file(orphan)).by_owner(),
    ] {
        call.send()
            .await?
            .assert_error(StatusCode::NOT_FOUND, FILE_NOT_FOUND);
    }

    // Held, but the record's custom fields are not the caller's to read.
    let mut unreadable = incident_holding(&[FILE]);
    unreadable.custom_fields_readable = false;
    fx.store.insert_custom_field_record(unreadable);
    fx.get(&custom_field_file(FILE))
        .by_owner()
        .send()
        .await?
        .assert_error(StatusCode::NOT_FOUND, FILE_NOT_FOUND);

    // A record its readers are named on opens for them and master admins.
    let mut restricted = incident_holding(&[FILE]);
    restricted.allowed_reader_user_ids = Some(vec![OWNER.to_uppercase()]);
    fx.store.insert_custom_field_record(restricted);
    fx.get(&custom_field_file(FILE))
        .by_owner()
        .send()
        .await?
        .assert_ok();
    fx.get(&custom_field_file(FILE))
        .by_master()
        .send()
        .await?
        .assert_ok();
    for call in [
        fx.get(&custom_field_file(FILE)).by_member(),
        fx.get(&custom_field_file(FILE)).with_api_key(),
    ] {
        call.send()
            .await?
            .assert_error(StatusCode::NOT_FOUND, FILE_NOT_FOUND);
    }
    Ok(())
}

const ACCESS_TOKEN_REQUIRED: &str = "Unauthorized: Access token is required.";

/// Every server setting a master admin reads or changes with their own
/// session, never with the master API key.
const MASTER_SESSION_ROUTES: &[(&str, &str)] = &[
    ("GET", "/api/global-config/sending-status"),
    ("GET", "/api/global-config/messaging-channel-status"),
    ("GET", "/api/global-config/email-log"),
    ("GET", "/api/global-config/sessions-without-sso"),
    ("POST", END_SESSIONS),
    ("GET", "/api/global-config/saved-sign-in-settings"),
    ("POST", CLEAR_SIGN_IN),
    ("POST", "/api/global-config/setup-checklist/choice"),
    ("POST", "/api/global-config/setup-checklist/hide"),
    (
        "GET",
        "/api/global-config/resolved-record-retention/projects-reached",
    ),
    ("GET", "/api/global-config/twilio-environment"),
    ("GET", "/api/global-config/email-environment"),
    ("GET", "/api/global-config/update-status"),
    ("POST", "/api/global-config/call-and-sms-gateway/test"),
    ("GET", "/api/global-config/server-alerts"),
    ("POST", "/api/global-config/server-alerts/test"),
    ("GET", DESTINATIONS),
    ("POST", DESTINATIONS),
    (
        "POST",
        "/api/global-config/server-alerts/destinations/remove",
    ),
    ("POST", "/api/global-config/server-alerts/destinations/test"),
    ("POST", "/api/global-config/server-products"),
    ("GET", "/api/global-config/master-api-key"),
    ("POST", "/api/global-config/master-api-key"),
];

fn request<'a>(fx: &'a Fixture, method: &str, uri: &str) -> Call<'a> {
    if method == "GET" {
        fx.get(uri)
    } else {
        fx.post(uri).json(json!({}))
    }
}

#[track_caller]
fn assert_refused(reply: &Reply, status: StatusCode, message: &str, route: &str) {
    assert_eq!(
        (reply.status, reply.message()),
        (status, message),
        "{route}"
    );
}

/// The server's settings are a master admin's, read and changed through
/// their own session: anonymous callers are asked to sign in, the master
/// API key is refused as a request without an access token (a static key
/// must not change the server's settings), and everybody else is not a
/// master admin. Nothing changes.
#[tokio::test]
async fn the_server_settings_take_a_master_admins_own_session() -> TestResult {
    let fx = Fixture::new()?;
    let before = serde_json::to_value(fx.store.get_global_config().await?)?;
    for (method, uri) in MASTER_SESSION_ROUTES {
        let route = format!("{method} {uri}");
        for call in [
            request(&fx, method, uri),
            request(&fx, method, uri).with_master_api_key(),
            request(&fx, method, uri).with_api_key(),
        ] {
            let reply = call.send().await?;
            assert_refused(
                &reply,
                StatusCode::UNAUTHORIZED,
                ACCESS_TOKEN_REQUIRED,
                &route,
            );
        }
        for call in [
            request(&fx, method, uri).by_owner(),
            request(&fx, method, uri).by_member(),
            request(&fx, method, uri).by_outsider(),
            request(&fx, method, uri).through_read_only_mcp(),
        ] {
            let reply = call.send().await?;
            assert_refused(
                &reply,
                StatusCode::UNPROCESSABLE_ENTITY,
                MASTER_ONLY,
                &route,
            );
        }
    }
    assert_eq!(
        serde_json::to_value(fx.store.get_global_config().await?)?,
        before
    );
    Ok(())
}

/// The setup checklist is read by a master admin, or by the master API key
/// that `npm run doctor` asks with (Node's
/// `isAuthorizedMasterAdminOrMasterApiKeyMiddleware`).
#[tokio::test]
async fn the_setup_checklist_is_read_by_a_master_admin_or_the_master_api_key() -> TestResult {
    let fx = Fixture::new()?;
    let uri = "/api/global-config/setup-checklist";
    for call in [fx.get(uri).by_master(), fx.get(uri).with_master_api_key()] {
        let reply = call.send().await?;
        reply.assert_ok();
        assert!(reply.json["checks"].is_array());
        assert!(reply.json["openRequired"].is_array());
        assert_eq!(reply.json["isHiddenForReader"], json!(false));
    }
    for call in [fx.get(uri), fx.get(uri).with_api_key()] {
        call.send()
            .await?
            .assert_error(StatusCode::UNAUTHORIZED, ACCESS_TOKEN_REQUIRED);
    }
    fx.get(uri)
        .by_owner()
        .send()
        .await?
        .assert_error(StatusCode::UNPROCESSABLE_ENTITY, MASTER_ONLY);
    Ok(())
}

/// A master admin makes a choice for a check of the checklist, and hides
/// it; both are kept in Node's `serverSetupChoices` shape, and the checklist reads them back.
#[tokio::test]
async fn a_master_admin_makes_setup_choices_and_hides_the_checklist() -> TestResult {
    let fx = Fixture::new()?;
    let choice = "/api/global-config/setup-checklist/choice";
    let reply = fx
        .post(choice)
        .by_master()
        .json(json!({ "check": "backups", "choice": "confirmed" }))
        .send()
        .await?;
    reply.assert_ok();
    let backups = reply.json["checks"]
        .as_array()
        .and_then(|arr| arr.iter().find(|c| c["id"] == "backups"))
        .ok_or("backups check missing")?;
    assert_eq!(backups["status"], "confirmed");
    assert_eq!(backups["isFinished"], true);
    assert_eq!(backups["choice"]["kind"], "confirmed");

    let reply = fx
        .post(choice)
        .by_master()
        .json(json!({ "check": "signups", "choice": "skipped" }))
        .send()
        .await?;
    reply.assert_ok();
    let signups = reply.json["checks"]
        .as_array()
        .and_then(|arr| arr.iter().find(|c| c["id"] == "signups"))
        .ok_or("signups check missing")?;
    assert_eq!(signups["status"], "skipped");
    assert!(!reply.json["openRequired"]
        .as_array()
        .is_some_and(|a| a.iter().any(|v| v == "signups")));

    for (body, message) in [
        (
            json!({ "choice": "confirmed" }),
            "Unknown setup checklist check.",
        ),
        (
            json!({ "check": "unknown-check", "choice": "skipped" }),
            "Unknown setup checklist check.",
        ),
        (
            json!({ "check": "backups", "choice": "skipped" }),
            "This choice cannot be made for this check.",
        ),
        (
            json!({ "check": "email", "choice": "skipped" }),
            "This choice cannot be made for this check.",
        ),
    ] {
        fx.post(choice)
            .by_master()
            .json(body)
            .send()
            .await?
            .assert_error(StatusCode::BAD_REQUEST, message);
    }

    // Undo a choice with null.
    let undo = fx
        .post(choice)
        .by_master()
        .json(json!({ "check": "signups", "choice": null }))
        .send()
        .await?;
    undo.assert_ok();
    assert!(undo.json["openRequired"]
        .as_array()
        .is_some_and(|a| a.iter().any(|v| v == "signups")));

    let hide = "/api/global-config/setup-checklist/hide";
    let reply = fx.post(hide).by_master().send().await?;
    reply.assert_ok();
    assert_eq!(reply.json["isHiddenForReader"], json!(true));
    let reply = fx
        .get("/api/global-config/setup-checklist")
        .by_master()
        .send()
        .await?;
    assert_eq!(reply.json["isHiddenForReader"], json!(true));
    let reply = fx
        .post(hide)
        .by_master()
        .json(json!({ "hidden": false }))
        .send()
        .await?;
    assert_eq!(reply.json["isHiddenForReader"], json!(false));
    Ok(())
}

/// What the sending status says of OneUptime Health's latest check.
async fn sending_health(fx: &Fixture) -> Result<Value, Box<dyn std::error::Error>> {
    let reply = fx
        .get("/api/global-config/sending-status")
        .by_master()
        .send()
        .await?;
    reply.assert_ok();
    Ok(reply.json["health"].clone())
}

/// A master admin's pages count what OneUptime Health found in the Workers'
/// latest check (#12790, Node's `readInstallationHealthCounts`): how many
/// things to fix and to watch, the first to fix, and when it was checked,
/// from the answer the Workers keep - never a check of its own; nothing once
/// that answer is older than 15 minutes.
#[tokio::test]
async fn the_sending_status_counts_what_the_workers_latest_check_found() -> TestResult {
    let fx = Fixture::new()?;
    // None kept.
    assert_eq!(sending_health(&fx).await?, Value::Null);

    let checked_at = |ago: chrono::Duration| {
        let now = chrono::DateTime::from_timestamp_millis(fx.now_ms()).unwrap_or_default();
        (now - ago).to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
    };
    let keep = |checked_at: String| {
        let cache = fx.state.cache.clone();
        async move {
            let answer = json!({
                "checkedAt": checked_at,
                "checked": ["postgres", "queues"],
                "unchecked": [],
                "findings": [
                    { "id": "postgres-connections", "level": "warn", "title": "PostgreSQL is near its connection limit" },
                    { "id": "queue-stuck", "level": "fix", "title": "Background jobs are stuck" },
                    { "id": "disk-low", "level": "fix", "title": "The disk is almost full" },
                    { "id": "update-available", "level": "info", "title": "A newer release is out" },
                ],
            });
            if let Some(cache) = cache {
                ou_admin::stored_answer::store_answer(cache.as_ref(), &answer).await;
            }
        }
    };
    let ten_minutes_ago = checked_at(chrono::Duration::minutes(10));
    keep(ten_minutes_ago.clone()).await;
    assert_eq!(
        sending_health(&fx).await?,
        json!({
            "fixCount": 2,
            "warnCount": 1,
            "worstTitle": "Background jobs are stuck",
            "checkedAt": ten_minutes_ago,
        })
    );

    // Three checks missed - the Workers stopped: nothing to say.
    keep(checked_at(chrono::Duration::minutes(16))).await;
    assert_eq!(sending_health(&fx).await?, Value::Null);
    Ok(())
}

/// The email settings and the Twilio account that environment variables set are shown to master
/// admins in place of the saved ones, so nobody edits what a save would refuse (#17302). What is
/// said of each variable, `server_config` tests.
#[tokio::test]
async fn a_master_admin_is_told_which_settings_environment_variables_set() -> TestResult {
    let env = EnvSource::from_pairs([
        ("GLOBAL_EMAIL_SERVER_TYPE", "postmark"),
        ("GLOBAL_TWILIO_ACCOUNT_SID", "AC0123456789"),
    ]);
    let set = SendingEnvironment::from_env(&env, false);
    let config = CoreDomainConfig {
        sending_environment: set.clone(),
        ..CoreDomainConfig::default()
    };
    let variables = Fixture::build(config, |_| {})?;
    let none = Fixture::new()?;
    for (uri, told) in [
        ("/api/global-config/email-environment", set.email),
        ("/api/global-config/twilio-environment", set.twilio),
    ] {
        let reply = variables.get(uri).by_master().send().await?;
        reply.assert_ok();
        assert_eq!(reply.json["isSetByEnvironment"], json!(true));
        assert_eq!(reply.json, told);

        let reply = none.get(uri).by_master().send().await?;
        reply.assert_ok();
        assert_eq!(reply.json["isSetByEnvironment"], json!(false));
        assert_eq!(reply.json["problems"], json!([]));

        none.get(uri)
            .by_owner()
            .send()
            .await?
            .assert_error(StatusCode::UNPROCESSABLE_ENTITY, MASTER_ONLY);
    }
    Ok(())
}

/// Whether the server's email and Twilio are set up, as the sending
/// status and the channel status tell a master admin, and the email
/// log in Node's `ServerEmailLogAnswer` shape.
#[tokio::test]
async fn a_master_admin_reads_whether_email_and_twilio_are_set_up() -> TestResult {
    let fx = Fixture::new()?;
    let sending = fx
        .get("/api/global-config/sending-status")
        .by_master()
        .send()
        .await?;
    sending.assert_ok();
    assert_eq!(sending.json["emailConfigured"], json!(true));
    assert_eq!(sending.json["twilioConfigured"], json!(true));
    assert_eq!(sending.json["channels"].as_array().map(Vec::len), Some(4));

    let msg = fx
        .get("/api/global-config/messaging-channel-status")
        .by_master()
        .send()
        .await?;
    msg.assert_ok();
    assert_eq!(msg.json["email"], json!(true));
    assert_eq!(msg.json["sms"], json!(true));
    assert_eq!(msg.json["call"], json!(true));
    assert_eq!(msg.json["channels"].as_array().map(Vec::len), Some(2));

    let empty_log = fx
        .get("/api/global-config/email-log")
        .by_master()
        .send()
        .await?;
    empty_log.assert_ok();
    assert_eq!(
        empty_log.json,
        json!({ "entries": [], "hasMore": false, "retentionInDays": 3 })
    );

    let log_id = "e1000000-0000-4000-8000-000000000001";
    let failed_id = "e1000000-0000-4000-8000-000000000002";
    configure(&fx, |cfg| {
        // Nothing set up for email: no set-up of its own, so it cannot send either.
        cfg.email_configured = false;
        cfg.email_set_up_problem =
            Some("SendGrid: the API Key is not set under Settings > Emails.".to_string());
        cfg.twilio_configured = false;
        cfg.email_logs = vec![
            json!({
                "id": log_id,
                "toEmail": "ops@acme.test",
                "subject": "Reset your password",
                "templateType": "ForgotPassword.hbs",
                "status": "Success",
                "projectId": PROJECT,
            }),
            json!({
                "id": failed_id,
                "toEmail": "fail@acme.test",
                "subject": "Verify email",
                "templateType": "SignupWelcomeEmail.hbs",
                "status": "Error",
                "statusMessage": "550 Relay denied",
            }),
        ];
    })
    .await?;

    let sending = fx
        .get("/api/global-config/sending-status")
        .by_master()
        .send()
        .await?;
    sending.assert_ok();
    assert_eq!(sending.json["emailConfigured"], json!(false));
    assert_eq!(sending.json["twilioConfigured"], json!(false));
    let email = &sending.json["channels"][0];
    assert_eq!(email["state"], json!("not-set-up"));
    assert_eq!(
        email["setUpProblem"],
        "SendGrid: the API Key is not set under Settings > Emails."
    );
    assert_eq!(
        email["setUpProblemWords"],
        json!({
            "template": "{{provider}}: the {{field}} is not set under Settings > Emails.",
            "values": { "provider": "SendGrid", "field": "API Key" },
        })
    );

    let logs = fx
        .get("/api/global-config/email-log")
        .by_master()
        .send()
        .await?;
    logs.assert_ok();
    assert_eq!(logs.json["hasMore"], json!(false));
    assert_eq!(logs.json["retentionInDays"], json!(3));
    let entries = logs.json["entries"].as_array().ok_or("entries array")?;
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0]["toEmail"], "ops@acme.test");
    assert_eq!(entries[0]["templateName"], "ForgotPassword");
    assert_eq!(entries[0]["status"], "sent");
    assert_eq!(entries[0]["projectName"], "Acme Prod");
    assert_eq!(entries[1]["status"], "failed");
    assert_eq!(entries[1]["statusMessage"], "550 Relay denied");

    let failed_only = fx
        .get("/api/global-config/email-log?failedOnly=true")
        .by_master()
        .send()
        .await?;
    failed_only.assert_ok();
    assert_eq!(
        failed_only.json["entries"].as_array().map(Vec::len),
        Some(1)
    );
    assert_eq!(failed_only.json["entries"][0]["toEmail"], "fail@acme.test");
    Ok(())
}

/// What the checks of the server's credentials found, as the channel statuses tell a master
/// admin (#12949; Node's `ServerSendingStatusUtil.getStatus` and
/// `ServerSendingStatus.getExtendedChannelStatusFrom`): a refusal fails the channel in the
/// provider's words, a check that could not tell says why and nothing more, a check that passed
/// is never a message that went out, and a send refused is said before a check.
#[tokio::test]
async fn the_channel_statuses_say_what_the_credentials_checks_found() -> TestResult {
    let fx = Fixture::new()?;
    let checked_at = "2026-12-17T09:00:00.000Z";
    let twilio_refused = "Twilio error 20003: Twilio did not accept the account's credentials.";
    let telegram_refused = "Telegram did not accept the bot token: HTTP 401 (Unauthorized).";
    let meta_unchecked = "Meta answered the check with HTTP 500: Meta did not say why.";
    configure(&fx, |cfg| {
        cfg.whatsapp_set_up = true;
        cfg.telegram_set_up = true;
        cfg.server_sending_health = Some(json!({
            "sms": {
                "lastSucceededAt": "2026-12-01T10:00:00.000Z",
                "credentialsCheckedAt": checked_at,
                "credentialsProblem": twilio_refused,
                "credentialsFailingSince": "2026-12-16T09:00:00.000Z",
            },
            "call": { "credentialsCheckedAt": checked_at },
            "email": {
                "failingSince": "2026-12-17T08:00:00.000Z",
                "lastFailure": "535 Authentication failed",
                "credentialsCheckedAt": checked_at,
                "credentialsProblem": "The mail server did not accept the credentials.",
                "credentialsFailingSince": checked_at,
            },
            "whatsapp": {
                "credentialsCheckedAt": checked_at,
                "credentialsUnchecked": meta_unchecked,
            },
            "telegram": {
                "credentialsCheckedAt": checked_at,
                "credentialsProblem": telegram_refused,
                "credentialsFailingSince": "2026-12-17T08:00:00.000Z",
            },
        }));
    })
    .await?;

    let sending = fx
        .get("/api/global-config/sending-status")
        .by_master()
        .send()
        .await?;
    sending.assert_ok();
    let channel = |name: &str| {
        sending.json["channels"]
            .as_array()
            .and_then(|channels| channels.iter().find(|channel| channel["channel"] == name))
            .cloned()
            .unwrap_or_default()
    };
    // Refused when checked, though a send went out before: failing, in Twilio's words.
    let sms = channel("sms");
    assert_eq!(sms["state"], "failing");
    assert_eq!(sms["isCredentialsRefused"], true);
    assert_eq!(sms["failingSince"], "2026-12-16T09:00:00.000Z");
    assert_eq!(sms["lastFailure"], twilio_refused);
    assert_eq!(sms["hasWorked"], true);
    assert_eq!(sms["credentialsCheckedAt"], checked_at);
    assert!(sms.get("credentialsUnchecked").is_none());
    // Taken when checked: nothing has gone out, so it is still untested.
    let call = channel("call");
    assert_eq!(call["state"], "untested");
    assert_eq!(call["hasWorked"], false);
    assert_eq!(call["credentialsCheckedAt"], checked_at);
    assert!(call.get("isCredentialsRefused").is_none());
    // A send refused says more than a check.
    let email = channel("email");
    assert_eq!(email["state"], "failing");
    assert_eq!(email["lastFailure"], "535 Authentication failed");
    assert_eq!(email["failingSince"], "2026-12-17T08:00:00.000Z");
    assert!(email.get("isCredentialsRefused").is_none());

    let messaging = fx
        .get("/api/global-config/messaging-channel-status")
        .by_master()
        .send()
        .await?;
    messaging.assert_ok();
    assert_eq!(
        messaging.json["channels"],
        json!([
            {
                "channel": "whatsapp",
                "state": "untested",
                "lastWorkedAt": null,
                "failingSince": null,
                "lastFailure": null,
                "credentialsCheckedAt": checked_at,
                "credentialsUnchecked": meta_unchecked,
                "isCredentialsRefused": false,
            },
            {
                "channel": "telegram",
                "state": "failing",
                "lastWorkedAt": null,
                "failingSince": "2026-12-17T08:00:00.000Z",
                "lastFailure": telegram_refused,
                "credentialsCheckedAt": checked_at,
                "credentialsUnchecked": null,
                "isCredentialsRefused": true,
            },
        ])
    );

    // A channel not set up says nothing of its checks.
    configure(&fx, |cfg| cfg.telegram_set_up = false).await?;
    let messaging = fx
        .get("/api/global-config/messaging-channel-status")
        .by_master()
        .send()
        .await?;
    let telegram = &messaging.json["channels"][1];
    assert_eq!(telegram["state"], "not-set-up");
    assert_eq!(telegram["credentialsCheckedAt"], Value::Null);
    assert_eq!(telegram["isCredentialsRefused"], false);
    Ok(())
}

/// What the Require SSO card counts (#14038): distinct non-master-admin people
/// signed in without SSO (`{ peopleCount }`), and distinct non-master-admin
/// people who still have any local sign-in setting saved (`{ peopleCount }`).
#[tokio::test]
async fn the_require_sso_card_counts_sessions_and_saved_sign_in_settings() -> TestResult {
    let fx = Fixture::new()?;
    let sessions = "/api/global-config/sessions-without-sso";
    let saved = "/api/global-config/saved-sign-in-settings";
    // Seed real passwords on OWNER, MEMBER, OUTSIDER so Postgres SQL and in-memory agree.
    for uid in [OWNER, MEMBER, OUTSIDER] {
        let mut person = user(&fx, uid).await?;
        person.password_hash = Some("scrypt-hash".to_string());
        person.password_salt = Some("salt".to_string());
        fx.store.upsert_user(person).await?;
    }
    // Fixture seeds 4 users: MASTER (excluded), OWNER, MEMBER, OUTSIDER (each 1 session).
    let reply = fx.get(sessions).by_master().send().await?;
    reply.assert_ok();
    assert_eq!(reply.json, json!({ "peopleCount": 3 }));
    assert_eq!(
        reply.header("cache-control"),
        Some("no-store, no-cache, must-revalidate")
    );
    let reply = fx.get(saved).by_master().send().await?;
    reply.assert_ok();
    assert_eq!(reply.json, json!({ "peopleCount": 3 }));
    assert_eq!(
        reply.header("cache-control"),
        Some("no-store, no-cache, must-revalidate")
    );

    // Multiple sessions on one person still count as 1 distinct person!
    let mut owner = user(&fx, OWNER).await?;
    owner.has_local_sign_in = false;
    owner.password_hash = Some("scrypt-hash".to_string());
    owner.sessions_without_sso = 5;
    fx.store.upsert_user(owner).await?;
    let mut outsider = user(&fx, OUTSIDER).await?;
    outsider.has_local_sign_in = false;
    outsider.password_hash = None;
    outsider.password_salt = None;
    fx.store.upsert_user(outsider).await?;
    fx.store.end_user_sessions_without_sso(OUTSIDER).await?;
    let reply = fx.get(sessions).by_master().send().await?;
    assert_eq!(reply.json, json!({ "peopleCount": 2 }));
    let reply = fx.get(saved).by_master().send().await?;
    assert_eq!(reply.json, json!({ "peopleCount": 2 }));

    // An expired password reset token does not count; a live future one does.
    let mut outsider_expired = user(&fx, OUTSIDER).await?;
    outsider_expired.reset_password_token_hash = Some("expired-reset-hash".to_string());
    outsider_expired.reset_password_expires_at_ms = Some(Utc::now().timestamp_millis() - 3_600_000);
    fx.store.upsert_user(outsider_expired).await?;
    let reply = fx.get(saved).by_master().send().await?;
    assert_eq!(reply.json, json!({ "peopleCount": 2 }));

    let mut outsider_reset = user(&fx, OUTSIDER).await?;
    outsider_reset.reset_password_token_hash = Some("pending-reset-hash".to_string());
    outsider_reset.reset_password_expires_at_ms = Some(Utc::now().timestamp_millis() + 3_600_000);
    fx.store.upsert_user(outsider_reset).await?;
    let reply = fx.get(saved).by_master().send().await?;
    assert_eq!(reply.json, json!({ "peopleCount": 3 }));
    Ok(())
}

/// How many projects keep resolved incidents or alerts a server maximum
/// would clean up, out of all projects, plus Node's `?kind=&maximumInDays=` query.
#[tokio::test]
async fn a_master_admin_counts_the_projects_a_retention_maximum_reaches() -> TestResult {
    let fx = Fixture::new()?;
    let uri = "/api/global-config/resolved-record-retention/projects-reached";
    let reply = fx.get(uri).by_master().send().await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({ "count": 0, "projectsReached": 0, "totalProjects": 2 })
    );
    let mut acme = fx.store.get_project(PROJECT).await?.ok_or("no project")?;
    acme.retention.eligible_incidents = 3;
    acme.retention.incident_days = 0; // Never
    fx.store.upsert_project(acme).await?;
    let reply = fx.get(uri).by_master().send().await?;
    assert_eq!(
        reply.json,
        json!({ "count": 1, "projectsReached": 1, "totalProjects": 2 })
    );
    let mut other = fx
        .store
        .get_project(OTHER_PROJECT)
        .await?
        .ok_or("no project")?;
    other.retention.eligible_alerts = 1;
    other.retention.incident_days = 365;
    fx.store.upsert_project(other).await?;
    let reply = fx.get(uri).by_master().send().await?;
    assert_eq!(
        reply.json,
        json!({ "count": 2, "projectsReached": 2, "totalProjects": 2 })
    );

    // Node's exact query contract: ?kind=Incident&maximumInDays=90 reaches both (0=Never and 365>90).
    let by_max = fx
        .get(&format!("{uri}?kind=Incident&maximumInDays=90"))
        .by_master()
        .send()
        .await?;
    by_max.assert_ok();
    assert_eq!(by_max.json, json!({ "count": 2 }));
    Ok(())
}

/// The update status as nothing was checked: Node's `UpdateStatus` with
/// `state` and `isUpdateCheckDisabled` as given.
fn unchecked_status(state: &str, is_update_check_disabled: bool) -> Value {
    json!({
        "state": state,
        "currentVersion": "18.7.0",
        "isVersionComparable": true,
        "isUpdateCheckDisabled": is_update_check_disabled,
        "latestVersion": null,
        "latestVersionPublishedAt": null,
        "isUpdateAvailable": false,
        "isMajorUpgrade": false,
        "breakingChanges": [],
        "breakingChangeCount": 0,
        "areBreakingChangesKnown": false,
        "newerReleaseSince": null,
        "recommendedVersion": null,
        "advisories": [],
        "latestVersionCheckedAt": null,
        "advisoriesCheckedAt": null,
        "lastCheckAttemptedAt": null,
        "lastCheckFailure": null,
    })
}

/// A master admin hears whether to upgrade (Node's `UpdateStatus`), from
/// what the daily update check stored and the version the server runs: on
/// OneUptime Cloud nothing, before a check `unknown`, and after one the
/// release to take and the advisories that affect this version. Nobody else
/// is told. The licence is not answered here: ou-app answers it as Node
/// does, from the Enterprise module's licensing hook, in both editions.
#[tokio::test]
async fn a_master_admin_hears_whether_to_upgrade() -> TestResult {
    let cloud = Fixture::new()?;
    let reply = cloud
        .get("/api/global-config/update-status")
        .by_master()
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(reply.json, unchecked_status("unknown", false));
    let reply = cloud
        .get("/api/global-config/update-status")
        .by_member()
        .send()
        .await?;
    // Node's NotAuthorizedException.
    assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
    let reply = cloud
        .get("/api/global-config/license")
        .by_master()
        .send()
        .await?;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);

    let disabled = Fixture::build(
        CoreDomainConfig {
            billing_enabled: false,
            update_check_disabled: true,
            ..CoreDomainConfig::default()
        },
        |_| {},
    )?;
    let reply = disabled
        .get("/api/global-config/update-status")
        .by_master()
        .send()
        .await?;
    assert_eq!(reply.json, unchecked_status("unknown", true));

    let fx = self_hosted()?;
    let reply = fx
        .get("/api/global-config/update-status")
        .by_master()
        .send()
        .await?;
    assert_eq!(reply.json, unchecked_status("unknown", false));
    // What the check stores is in PostgreSQL alone.
    let Some(pool) = fx.store.postgres_pool().await? else {
        return Ok(());
    };
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "createdAt", "updatedAt", "version")
           VALUES ($1, NOW(), NOW(), 1)
           ON CONFLICT ("_id") DO NOTHING"#,
    )
    .bind(uuid::Uuid::nil())
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "latestReleaseVersion" = '18.9.0',
               "latestReleasePublishedAt" = '2026-12-01T10:00:00Z',
               "latestReleaseCheckedAt" = '2026-12-15T08:00:00Z',
               "securityAdvisories" = $2,
               "securityAdvisoriesCheckedAt" = '2026-12-15T08:00:00Z',
               "updateCheckLastAttemptAt" = '2026-12-15T08:00:00Z',
               "updateCheckLastFailure" = 'rate-limited'
           WHERE "_id" = $1"#,
    )
    .bind(uuid::Uuid::nil())
    .bind(json!([{
        "ghsaId": "GHSA-aaaa-bbbb-cccc",
        "cveId": null,
        "summary": "A flaw fixed in 18.8.0",
        "severity": "high",
        "url": "https://github.com/OneUptime/oneuptime/security/advisories/GHSA-aaaa-bbbb-cccc",
        "publishedAt": "2026-12-10T00:00:00.000Z",
        "vulnerabilities": [
            {"vulnerableVersionRange": "< 18.8.0", "patchedVersions": "18.8.0"}
        ],
    }]))
    .execute(&pool)
    .await?;
    let reply = fx
        .get("/api/global-config/update-status")
        .by_master()
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(reply.json["state"], json!("security-update"));
    assert_eq!(reply.json["currentVersion"], json!("18.7.0"));
    assert_eq!(reply.json["latestVersion"], json!("18.9.0"));
    assert_eq!(
        reply.json["latestVersionPublishedAt"],
        json!("2026-12-01T10:00:00.000Z")
    );
    assert_eq!(reply.json["isUpdateAvailable"], json!(true));
    assert_eq!(reply.json["recommendedVersion"], json!("18.9.0"));
    assert_eq!(
        reply.json["advisories"][0]["ghsaId"],
        json!("GHSA-aaaa-bbbb-cccc")
    );
    assert_eq!(reply.json["advisories"][0]["fixedIn"], json!("18.8.0"));
    assert_eq!(
        reply.json["latestVersionCheckedAt"],
        json!("2026-12-15T08:00:00.000Z")
    );
    assert_eq!(reply.json["lastCheckFailure"], json!("rate-limited"));
    Ok(())
}

/// Trying the call and SMS gateway validates `to`, refuses when unconfigured,
/// and sends a real signed HTTP test request to a configured gateway.
#[tokio::test]
async fn trying_the_call_and_sms_gateway_takes_a_number() -> TestResult {
    let fx = Fixture::new()?;
    let uri = "/api/global-config/call-and-sms-gateway/test";

    // Unconfigured gateway must refuse honestly instead of returning canned ok: true.
    fx.post(uri)
        .by_master()
        .json(json!({ "to": "+15551230100" }))
        .send()
        .await?
        .assert_error(
            StatusCode::BAD_REQUEST,
            "Call and SMS Gateway is not configured on this server. Save a gateway URL and secret first.",
        );

    for body in [json!({ "to": "  " }), json!({ "to": 15551230100_u64 })] {
        fx.post(uri)
            .by_master()
            .json(body)
            .send()
            .await?
            .assert_error(
                StatusCode::BAD_REQUEST,
                "Destination phone number 'to' is required.",
            );
    }

    // Spin up a real local mock gateway and verify signed delivery.
    let received_event = Arc::new(tokio::sync::Mutex::new(String::new()));
    let received_sig = Arc::new(tokio::sync::Mutex::new(String::new()));
    let ev_clone = Arc::clone(&received_event);
    let sig_clone = Arc::clone(&received_sig);
    let mock_app = axum::Router::new().route(
        "/gateway",
        axum::routing::post(move |headers: axum::http::HeaderMap| {
            let ev = Arc::clone(&ev_clone);
            let sig = Arc::clone(&sig_clone);
            async move {
                if let Some(v) = headers
                    .get("x-oneuptime-event")
                    .and_then(|h| h.to_str().ok())
                {
                    *ev.lock().await = v.to_string();
                }
                if let Some(v) = headers
                    .get("x-oneuptime-signature")
                    .and_then(|h| h.to_str().ok())
                {
                    *sig.lock().await = v.to_string();
                }
                StatusCode::OK
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, mock_app).await;
    });

    let reply = fx
        .post(uri)
        .by_master()
        .json(json!({
            "url": format!("http://{addr}/gateway"),
            "secret": "test-gw-secret",
            "to": "+15551230100",
        }))
        .send()
        .await?;
    server.abort();
    reply.assert_ok();
    assert_eq!(reply.json["ok"], true);
    assert_eq!(reply.json["delivered"], true);
    assert_eq!(reply.json["responseStatusCode"], 200);
    assert_eq!(reply.json["to"], "+15551230100");
    assert_eq!(received_event.lock().await.as_str(), "test");
    assert!(received_sig.lock().await.starts_with("sha256="));
    Ok(())
}

/// The Outage Notifications card's tests, as a stand-in for the server's
/// senders takes them: who asked, and which destination.
#[derive(Debug, Default)]
struct KeptTests {
    requested_by: parking_lot::Mutex<Vec<Option<String>>>,
    tested: parking_lot::Mutex<Vec<SentDestination>>,
}

#[async_trait::async_trait]
impl ServerAlertTests for KeptTests {
    async fn read_answer(&self) -> Value {
        json!({ "reach": { "reachesWhenEmailFails": true }, "told": [] })
    }

    async fn send_test(
        &self,
        requester_email: Option<&str>,
    ) -> Result<Vec<ServerAlertTestResult>, String> {
        self.requested_by
            .lock()
            .push(requester_email.map(str::to_string));
        Ok(vec![
            ServerAlertTestResult {
                channel: ServerAlertChannel::Push,
                took: false,
                said: Some("No master admin has a device push reaches: sign in to the OneUptime app as a master admin.".to_string()),
            },
            ServerAlertTestResult {
                channel: ServerAlertChannel::MasterAdmins,
                took: true,
                said: None,
            },
        ])
    }

    async fn send_destination_test(&self, destination: &SentDestination) -> DestinationTestResult {
        self.tested.lock().push(destination.clone());
        DestinationTestResult {
            took: false,
            said: Some("The receiver answered 500.".to_string()),
        }
    }
}

/// The default world, its Outage Notifications tests taken by `tests`.
fn with_tests(tests: &Arc<KeptTests>) -> Res<Fixture> {
    let tests: Arc<dyn ServerAlertTests> = Arc::clone(tests) as Arc<dyn ServerAlertTests>;
    Fixture::build(CoreDomainConfig::default(), move |state| {
        state.server_alert_tests = tests;
    })
}

/// The Outage Notifications card reads whom its notifications reach and
/// what each subject last told, as the server's senders read them (both
/// `null` where nothing reads the server, never "nobody"); its Send Test
/// answers, way by way, whether each took the test and what was said
/// (`ServerAlertTestAnswer`), the master admins' own email tried on the admin
/// who pressed it - and never says it sent what nothing sent.
#[tokio::test]
async fn the_outage_notifications_card_s_send_test_answers_what_each_way_did() -> TestResult {
    let fx = Fixture::new()?;
    let alerts = "/api/global-config/server-alerts";
    let test = "/api/global-config/server-alerts/test";
    let reply = fx.get(alerts).by_master().send().await?;
    reply.assert_ok();
    assert_eq!(reply.json, json!({ "reach": null, "told": null }));
    fx.post(test)
        .by_master()
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, SERVER_ALERT_TESTS_NOT_SERVED);

    let tests = Arc::new(KeptTests::default());
    let fx = with_tests(&tests)?;
    configure(&fx, |cfg| {
        cfg.server_alert_destinations = vec![
            destination("d1", "slack", SLACK_HOOK),
            destination("d2", "webhook", "https://alerts.example.com/in"),
        ];
    })
    .await?;
    let reply = fx.get(alerts).by_master().send().await?;
    assert_eq!(
        reply.json,
        json!({ "reach": { "reachesWhenEmailFails": true }, "told": [] })
    );
    fx.get(alerts)
        .by_owner()
        .send()
        .await?
        .assert_error(StatusCode::UNPROCESSABLE_ENTITY, MASTER_ONLY);
    fx.post(test)
        .by_owner()
        .send()
        .await?
        .assert_error(StatusCode::UNPROCESSABLE_ENTITY, MASTER_ONLY);
    let reply = fx.post(test).by_master().send().await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({ "results": [
            {
                "channel": "push",
                "took": false,
                "said": "No master admin has a device push reaches: sign in to the OneUptime app as a master admin.",
            },
            { "channel": "masterAdmins", "took": true, "said": null },
        ]})
    );
    assert_eq!(
        *tests.requested_by.lock(),
        vec![Some("master@oneuptime.test".to_string())]
    );
    // The destinations are tested one by one, as Node tests them.
    assert!(tests.tested.lock().is_empty());
    Ok(())
}

/// A destination is kept only once it is checked, as Node's
/// `ServerAlertDestinationStore.add` checked it, and refused in the card's
/// words; it is removed or sent a test by its id; a test answers what the
/// destination said (`{ took, said }`), never that it took what was not
/// sent.
#[tokio::test]
async fn an_alert_destination_is_checked_before_it_is_kept_and_removed_or_tested_by_id(
) -> TestResult {
    let tests = Arc::new(KeptTests::default());
    let fx = with_tests(&tests)?;
    for (body, message) in [
        (
            json!({ "kind": "slack", "url": SLACK_HOOK }),
            problems::KIND,
        ),
        (
            json!({ "destination": { "kind": 3, "url": SLACK_HOOK } }),
            problems::KIND,
        ),
        (
            json!({ "destination": { "kind": "slack", "url": SLACK_HOOK } }),
            problems::NAME,
        ),
        (
            json!({ "destination": { "kind": "slack", "name": "Ops", "url": "https://example.com/services/T0/B0/X" } }),
            problems::SLACK_URL,
        ),
        (
            json!({ "destination": { "kind": "microsoftTeams", "name": "Ops", "url": "https://example.com/webhook" } }),
            problems::TEAMS_URL,
        ),
        (
            json!({ "destination": { "kind": "webhook", "name": "Ops", "url": "https://alerts.example.com/in", "secret": "short" } }),
            problems::SECRET,
        ),
        (
            json!({ "destination": { "kind": "projectOnThisServer", "name": "Ops", "projectId": UNKNOWN_PROJECT } }),
            problems::PROJECT,
        ),
    ] {
        fx.post(DESTINATIONS)
            .by_master()
            .json(body)
            .send()
            .await?
            .assert_error(StatusCode::BAD_REQUEST, message);
    }
    assert!(destinations(&fx).await?.is_empty());

    configure(&fx, |cfg| {
        cfg.server_alert_destinations = vec![
            destination("d1", "slack", SLACK_HOOK),
            destination("d2", "webhook", "https://alerts.example.com/in"),
        ];
    })
    .await?;
    let remove = "/api/global-config/server-alerts/destinations/remove";
    let test = "/api/global-config/server-alerts/destinations/test";
    for route in [remove, test] {
        for body in [json!({}), json!({ "id": 1 }), json!({ "id": " " })] {
            fx.post(route)
                .by_master()
                .json(body)
                .send()
                .await?
                .assert_error(
                    StatusCode::BAD_REQUEST,
                    "Name the alert destination by its id.",
                );
        }
    }
    fx.post(test)
        .by_master()
        .json(json!({ "id": "d9" }))
        .send()
        .await?
        .assert_error(
            StatusCode::BAD_REQUEST,
            "This alert destination was removed.",
        );
    assert!(tests.tested.lock().is_empty());
    let reply = fx
        .post(test)
        .by_master()
        .json(json!({ "id": " d2 " }))
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({ "took": false, "said": "The receiver answered 500." })
    );
    let tested = tests.tested.lock().clone();
    assert_eq!(tested.len(), 1);
    assert_eq!(tested[0].id, "d2");
    assert_eq!(tested[0].kind, DestinationKind::Webhook);
    assert_eq!(tested[0].url, "https://alerts.example.com/in");

    let reply = fx
        .post(remove)
        .by_master()
        .json(json!({ "id": "d9" }))
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(reply.json["removed"], json!(false));
    assert_eq!(reply.json["destinations"].as_array().map(Vec::len), Some(2));
    let reply = fx
        .post(remove)
        .by_master()
        .json(json!({ "id": " d1 " }))
        .send()
        .await?;
    assert_eq!(reply.json["removed"], json!(true));
    assert_eq!(reply.json["destinations"].as_array().map(Vec::len), Some(1));
    assert_eq!(
        destinations(&fx).await?,
        vec![destination(
            "d2",
            "webhook",
            "https://alerts.example.com/in"
        )]
    );
    Ok(())
}

/// A project on this server is kept by its id and shown by its name
/// (`ServerAlertDestinationStore.toRows`), and ten destinations are the
/// most a server keeps.
#[tokio::test]
async fn a_project_on_this_server_is_shown_by_its_name_and_ten_destinations_are_the_most(
) -> TestResult {
    let fx = Fixture::new()?;
    let reply = fx
        .post(DESTINATIONS)
        .by_master()
        .json(json!({ "destination": { "kind": "projectOnThisServer", "name": "Acme on-call", "projectId": PROJECT } }))
        .send()
        .await?;
    reply.assert_ok();
    let rows = reply.json["destinations"]
        .as_array()
        .ok_or("no destinations")?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["kind"], "projectOnThisServer");
    assert_eq!(rows[0]["name"], "Acme on-call");
    assert_eq!(rows[0]["target"], "Acme Prod");
    let kept = destinations(&fx).await?;
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].target, PROJECT);
    let reply = fx.get(DESTINATIONS).by_master().send().await?;
    assert_eq!(reply.json["destinations"][0]["target"], "Acme Prod");

    configure(&fx, |cfg| {
        cfg.server_alert_destinations = (0..10)
            .map(|n| destination(&format!("d{n}"), "webhook", "https://alerts.example.com/in"))
            .collect();
    })
    .await?;
    fx.post(DESTINATIONS)
        .by_master()
        .json(json!({ "destination": { "kind": "webhook", "name": "Ops", "url": "https://alerts.example.com/in", "secret": "0123456789abcdef" } }))
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, problems::TOO_MANY);
    assert_eq!(destinations(&fx).await?.len(), 10);
    Ok(())
}

/// A master admin switches the server's products with Node's `{ product, isOn }`
/// and `{ preset }` bodies, and reads back Node's `ServerProductsAnswer`.
#[tokio::test]
async fn a_master_admin_switches_the_servers_products() -> TestResult {
    let fx = Fixture::new()?;
    let uri = "/api/global-config/server-products";
    let reply = fx
        .post(uri)
        .by_master()
        .json(json!({ "product": "network", "isOn": false }))
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(reply.json["source"], json!("saved"));
    assert_eq!(reply.json["switchedOff"], json!(["network"]));
    assert_eq!(reply.json["off"]["network"], json!("switched-off"));
    assert_eq!(reply.json["preset"], Value::Null);
    assert_eq!(reply.json["changedAt"], json!("2026-01-01T00:00:00.000Z"));

    let preset_reply = fx
        .post(uri)
        .by_master()
        .json(json!({ "preset": "monitoring-and-status-pages" }))
        .send()
        .await?;
    preset_reply.assert_ok();
    assert_eq!(
        preset_reply.json["preset"],
        json!("monitoring-and-status-pages")
    );
    assert_eq!(preset_reply.json["off"]["logs"], json!("switched-off"));
    assert!(preset_reply.json["off"].get("monitors").is_none());
    assert_eq!(
        preset_reply.json["shouldSuggestStoppingIngestion"],
        json!(true)
    );

    let read_back = fx.get(uri).by_master().send().await?;
    read_back.assert_ok();
    assert_eq!(read_back.json, preset_reply.json);

    // Core products cannot be switched off.
    fx.post(uri)
        .by_master()
        .json(json!({ "product": "users", "isOn": false }))
        .send()
        .await?
        .assert_error(
            StatusCode::BAD_REQUEST,
            "Users, Teams and Project Settings are always on: every project needs them to run itself.",
        );
    fx.post(uri)
        .by_master()
        .json(json!({ "preset": "not-a-preset" }))
        .send()
        .await?
        .assert_error(
            StatusCode::BAD_REQUEST,
            "Choose a preset: monitoring-and-status-pages, incident-response or everything.",
        );
    Ok(())
}

/// The master API key is shown once, when it is made, and never again: the
/// server keeps Node's hash of it and its last four characters, no cache may
/// keep the answer, and making it waits for the master admin to confirm it's
/// them. Making another replaces it: the key before stops working at once.
#[tokio::test]
async fn the_master_api_key_is_shown_once_and_the_one_before_stops_working() -> TestResult {
    let fx = Fixture::new()?;
    let uri = "/api/global-config/master-api-key";
    // The key itself makes no key.
    fx.post(uri)
        .with_master_api_key()
        .send()
        .await?
        .assert_error(
            StatusCode::UNAUTHORIZED,
            "Unauthorized: Access token is required.",
        );
    let mut fresh = fx.store.get_global_config().await?;
    fresh.master_api_key_hash = None;
    fresh.master_api_key_hint = Some("abcd".to_string());
    fx.store.set_global_config(fresh).await?;
    let reply = fx.get(uri).by_master().send().await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({ "isSet": false, "isEnabled": true, "createdAt": null, "createdByName": null, "hint": null })
    );
    let refused = fx.post(uri).by_master().send().await?;
    refused.assert_error(
        StatusCode::BAD_REQUEST,
        "Confirm it's you before you make this change, then try again.",
    );
    assert_eq!(refused.json["reauthenticationPurpose"], "AdminChange");

    fx.confirm_master().await?;
    let reply = fx.post(uri).by_master().send().await?;
    reply.assert_ok();
    assert_eq!(reply.header("cache-control"), Some("no-store"));
    let key = reply.json["masterApiKey"]
        .as_str()
        .ok_or("no key")?
        .to_string();
    uuid::Uuid::parse_str(&key)?;
    let hint = key[key.len() - 4..].to_string();
    let state = json!({
        "isSet": true,
        "isEnabled": true,
        "createdAt": "2026-01-01T00:00:00.000Z",
        "createdByName": "Mara Master",
        "hint": hint,
    });
    let mut shown = state.clone();
    shown["masterApiKey"] = json!(key);
    assert_eq!(reply.json, shown);
    let cfg = fx.store.get_global_config().await?;
    assert_eq!(
        cfg.master_api_key_hash,
        Some(master_api_key_hash(
            &key,
            &fx.state.config.encryption_secret
        ))
    );
    assert_eq!(
        cfg.master_api_key_created_by_user_id.as_deref(),
        Some(MASTER)
    );
    assert_eq!(fx.get(uri).by_master().send().await?.json, state);

    // The key before is no key now, though whatever read it before says it is.
    let members = format!("/api/user/{OWNER}/projects");
    fx.post(&members)
        .with_master_api_key()
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, "Invalid API Key");
    // The new one is, once the server reads it.
    fx.resolver
        .set_master_api_key(uuid::Uuid::parse_str(&key)?, Some(MASTER.to_string()));
    fx.post(&members)
        .header("apikey", &key)
        .send()
        .await?
        .assert_ok();

    // A key turned off lets nobody in.
    let mut off = fx.store.get_global_config().await?;
    off.is_master_api_key_enabled = false;
    fx.store.set_global_config(off).await?;
    fx.post(&members)
        .header("apikey", &key)
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, "Invalid API Key");

    // Made by somebody since gone, or with no name: who made it is said as
    // far as it is known.
    let gone = "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee";
    for (maker, name) in [(gone, Value::Null), (OUTSIDER, json!("outsider@else.test"))] {
        let mut cfg = fx.store.get_global_config().await?;
        cfg.master_api_key_created_by_user_id = Some(maker.to_string());
        fx.store.set_global_config(cfg).await?;
        let mut nameless = UserRecord::new(OUTSIDER, "outsider@else.test", " ");
        nameless.name = " ".to_string();
        fx.store.insert_user(nameless);
        let reply = fx.get(uri).by_master().send().await?;
        assert_eq!(reply.json["createdByName"], name);
    }
    Ok(())
}

/// The master API key is the server's in each form Node keeps it in: its
/// hash under the secret now; the key itself, where it is still stored as it
/// was written (in either case, with spaces around it); and, while
/// `ENCRYPTION_SECRET` is rotated, its hash under the secret before. Not its
/// hash under any other secret, nor under the secret before once the
/// rotation is over; and the key presented in capitals is the key.
#[tokio::test]
async fn the_master_api_key_is_read_in_each_form_node_keeps_it_in() -> TestResult {
    let before = ["the", "secret", "before"].join("-");
    let rotating = Fixture::build(
        CoreDomainConfig {
            previous_encryption_secret: Some(before.clone()),
            ..CoreDomainConfig::default()
        },
        |_| {},
    )?;
    let secret = rotating.state.config.encryption_secret.clone();
    let members = format!("/api/user/{OWNER}/projects");
    let capitals = MASTER_API_KEY.to_ascii_uppercase();
    let forms = [
        (master_api_key_hash(MASTER_API_KEY, &secret), true),
        (MASTER_API_KEY.to_string(), true),
        (format!("  {capitals} "), true),
        (master_api_key_hash(MASTER_API_KEY, &before), true),
        (master_api_key_hash(MASTER_API_KEY, "another-secret"), false),
        ("0a000000-0000-4000-8000-0000000000ff".to_string(), false),
        (" ".to_string(), false),
    ];
    for (stored, is_the_key) in forms {
        let mut cfg = rotating.store.get_global_config().await?;
        cfg.master_api_key_hash = Some(stored.clone());
        rotating.store.set_global_config(cfg).await?;
        let reply = rotating.post(&members).with_master_api_key().send().await?;
        if is_the_key {
            reply.assert_ok();
        } else {
            reply.assert_error(StatusCode::BAD_REQUEST, "Invalid API Key");
        }
    }
    let mut cfg = rotating.store.get_global_config().await?;
    cfg.master_api_key_hash = Some(master_api_key_hash(MASTER_API_KEY, &secret));
    rotating.store.set_global_config(cfg).await?;
    rotating
        .post(&members)
        .header("apikey", &capitals)
        .send()
        .await?
        .assert_ok();

    let over = Fixture::new()?;
    let mut cfg = over.store.get_global_config().await?;
    cfg.master_api_key_hash = Some(master_api_key_hash(MASTER_API_KEY, &before));
    over.store.set_global_config(cfg).await?;
    over.post(&members)
        .with_master_api_key()
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, "Invalid API Key");
    Ok(())
}

/// The addresses a firewall lets OneUptime's probes and webhooks in from,
/// for anybody to read, at the root and under `/api` (Node's
/// `IPWhitelistAPI`): the configured list, without blanks.
#[tokio::test]
async fn the_ip_allow_list_is_read_by_anybody_at_the_root_and_under_the_api() -> TestResult {
    let fx = Fixture::new()?;
    for uri in ["/ip-whitelist", "/api/ip-whitelist"] {
        let reply = fx.get(uri).send().await?;
        reply.assert_ok();
        assert_eq!(reply.json, json!({ "ipWhitelist": [] }), "{uri}");
    }
    let config = CoreDomainConfig {
        ip_whitelist_csv: " 203.0.113.7, ,198.51.100.0/24 ,".to_string(),
        ..CoreDomainConfig::default()
    };
    let fx = Fixture::build(config, |_| {})?;
    for uri in ["/ip-whitelist", "/api/ip-whitelist"] {
        let reply = fx.get(uri).send().await?;
        reply.assert_ok();
        assert_eq!(
            reply.json,
            json!({ "ipWhitelist": ["203.0.113.7", "198.51.100.0/24"] }),
            "{uri}"
        );
    }
    Ok(())
}

const FIELD: &str = "cf000000-0000-4000-8000-000000000001";

fn definition(table_path: &str, project: &str) -> CustomFieldDefinitionEntry {
    CustomFieldDefinitionEntry {
        id: FIELD.to_string(),
        project_id: project.to_string(),
        table_path: table_path.to_string(),
        values: vec![
            CustomFieldOptionCount {
                value: "High".to_string(),
                count: 3,
            },
            CustomFieldOptionCount {
                value: "Low".to_string(),
                count: 0,
            },
        ],
        copied_by: vec![CustomFieldCopier {
            resource: "Alert".to_string(),
            field_name: "Priority".to_string(),
        }],
    }
}

fn option_usage(table_path: &str, field: &str) -> String {
    format!("/api{table_path}/{field}/option-usage")
}

/// What a field's option usage answers with the counts `definition` holds.
fn told_usage() -> Value {
    json!({
        "values": [{ "value": "High", "count": 3 }, { "value": "Low", "count": 0 }],
        "copiedBy": [{ "resource": "Alert", "fieldName": "Priority" }],
    })
}

/// What a plain member of the project is refused, by the fields' route:
/// editing the fields of every kind but a security case's, whose fields
/// they may not even read.
const MEMBER_REFUSALS: [(&str, &str); 11] = [
    (
        "/incident-custom-field",
        "You do not have permission to update incident custom fields. Ask a Project Owner or Project Admin to give you one of these permissions: Project Owner, Project Admin, Edit Incident Custom Field.",
    ),
    (
        "/alert-custom-field",
        "You do not have permission to update alert custom fields. Ask a Project Owner or Project Admin to give you one of these permissions: Project Owner, Project Admin, Edit Alert Custom Field.",
    ),
    (
        "/monitor-custom-field",
        "You do not have permission to update monitor custom fields. Ask a Project Owner or Project Admin to give you one of these permissions: Project Owner, Project Admin, Edit Monitor Custom Field.",
    ),
    (
        "/scheduled-maintenance-custom-field",
        "You do not have permission to update scheduled maintenance custom fields. Ask a Project Owner or Project Admin to give you one of these permissions: Project Owner, Project Admin, Edit Scheduled Maintenance Custom Field.",
    ),
    (
        "/status-page-custom-field",
        "You do not have permission to update status page custom fields. Ask a Project Owner or Project Admin to give you one of these permissions: Project Owner, Project Admin, Edit Status Page Custom Field.",
    ),
    (
        "/on-call-duty-policy-custom-field",
        "You do not have permission to update on-call policy custom fields. Ask a Project Owner or Project Admin to give you one of these permissions: Project Owner, Project Admin, Edit On-Call Policy Custom Field.",
    ),
    (
        "/service-custom-field",
        "You do not have permission to update service custom fields. Ask a Project Owner or Project Admin to give you one of these permissions: Project Owner, Project Admin, Settings Admin, Edit Service, Service Admin.",
    ),
    (
        "/inventory-item-custom-field",
        "You do not have permission to update inventory item custom fields. Ask a Project Owner or Project Admin to give you one of these permissions: Project Owner, Project Admin, Edit Inventory Item, Inventory Admin.",
    ),
    (
        "/team-custom-field",
        "You do not have permission to update team custom fields. Ask a Project Owner or Project Admin to give you one of these permissions: Project Owner, Project Admin, Edit Team Custom Field.",
    ),
    (
        "/team-member-custom-field",
        "You do not have permission to update team member custom fields. Ask a Project Owner or Project Admin to give you one of these permissions: Project Owner, Project Admin, Edit Team Member Custom Field.",
    ),
    (
        "/security-case-custom-field",
        "You do not have permission to read security case custom fields. Ask a Project Owner or Project Admin to give you one of these permissions: Project Owner, Project Admin, Security Admin, Security Member, Security Viewer, Read Security Case Custom Field.",
    ),
];

/// A field's option usage is told, with GET or POST, to whoever may edit
/// the project's fields of its kind - its owner, an API key that may, a
/// master admin, the master API key - and refused to who may only read
/// them: a plain member, a Viewer's key, and a credential that cannot
/// write. The counts themselves are checked on PostgreSQL
/// (`tests/custom_field_option_usage_pg.rs`).
#[tokio::test]
async fn a_fields_option_usage_is_told_to_whoever_may_edit_it() -> TestResult {
    let fx = Fixture::new()?;
    for (table_path, member_refusal) in MEMBER_REFUSALS {
        fx.store
            .insert_custom_field_definition(definition(table_path, PROJECT));
        let uri = option_usage(table_path, FIELD);
        for call in [fx.get(&uri).by_owner(), fx.post(&uri).by_owner()] {
            let reply = call.send().await?;
            reply.assert_ok();
            assert_eq!(reply.json, told_usage(), "{table_path}");
        }
        for call in [fx.get(&uri).by_member(), fx.post(&uri).by_member()] {
            call.send()
                .await?
                .assert_error(StatusCode::UNPROCESSABLE_ENTITY, member_refusal);
        }
    }
    let uri = option_usage("/incident-custom-field", &FIELD.to_uppercase());
    for call in [
        fx.get(&uri).by_master(),
        fx.get(&uri).with_master_api_key().project(PROJECT),
        fx.get(&uri).with_api_key(),
    ] {
        let reply = call.send().await?;
        reply.assert_ok();
        assert_eq!(reply.json, told_usage());
    }
    fx.get(&uri)
        .with_viewer_api_key()
        .send()
        .await?
        .assert_error(StatusCode::UNPROCESSABLE_ENTITY, MEMBER_REFUSALS[0].1);
    fx.get(&uri)
        .with_read_only_api_key()
        .send()
        .await?
        .assert_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "This credential is read-only and cannot perform write operations.",
        );
    fx.get(&uri)
        .through_read_only_mcp()
        .send()
        .await?
        .assert_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "This MCP client was connected with read-only access, so it cannot make changes. Connect it again and allow read and write access.",
        );
    Ok(())
}

/// A field's option usage takes a field ID and a project, is refused to
/// whoever may not read the project's fields of its kind, and is not found
/// for a field of another project or of another table.
#[tokio::test]
async fn a_fields_option_usage_is_kept_to_its_own_project_and_table() -> TestResult {
    let fx = Fixture::new()?;
    fx.store
        .insert_custom_field_definition(definition("/incident-custom-field", PROJECT));
    let uri = option_usage("/incident-custom-field", FIELD);
    let long = "x".repeat(81);
    for (field, shown) in [
        ("not-a-field", "not-a-field".to_string()),
        (long.as_str(), format!("{}…", "x".repeat(80))),
    ] {
        fx.get(&option_usage("/incident-custom-field", field))
            .by_owner()
            .send()
            .await?
            .assert_error(
                StatusCode::BAD_REQUEST,
                &format!(
                    r#"Invalid ID format: "{shown}". Expected a valid UUID (e.g., "550e8400-e29b-41d4-a716-446655440000")."#
                ),
            );
    }
    fx.get(&uri)
        .send()
        .await?
        .assert_error(StatusCode::UNAUTHORIZED, SIGN_IN_FIRST);
    fx.get(&uri).bearer(&fx.owner).send().await?.assert_error(
        StatusCode::BAD_REQUEST,
        "Project ID is required. Please pass the project ID in the 'tenantid' header.",
    );
    fx.get(&uri).by_outsider().send().await?.assert_error(
        StatusCode::UNPROCESSABLE_ENTITY,
        "You do not have permission to read incident custom fields. Ask a Project Owner or Project Admin to give you one of these permissions: Project Owner, Project Admin, Project Member, Viewer, Incident Admin, Incident Member, Incident Viewer, Read Incident Custom Field.",
    );
    let not_found = "Custom field not found.";
    for call in [
        fx.get(&option_usage("/alert-custom-field", FIELD))
            .by_owner(),
        fx.get(&option_usage(
            "/incident-custom-field",
            "cf000000-0000-4000-8000-000000000099",
        ))
        .by_owner(),
        fx.get(&option_usage(
            "/incident-custom-field",
            "cf000000-0000-4000-8000-000000000099",
        ))
        .by_member(),
        fx.get(&uri).bearer(&fx.master).project(OTHER_PROJECT),
    ] {
        call.send()
            .await?
            .assert_error(StatusCode::NOT_FOUND, not_found);
    }
    Ok(())
}

const RECHARGE: &str = "/api/notification/recharge";
const NO_RECHARGE_PERMISSION: &str = "User does not have permission to recharge. You need any one of these permissions - ProjectOwner, CanManageProjectBilling";

async fn balance(fx: &Fixture, project: &str) -> Res<i64> {
    Ok(fx
        .store
        .get_project(project)
        .await?
        .ok_or("no project")?
        .sms_or_call_balance_cents)
}

/// The owner of a project, or somebody who manages its billing, asks to
/// add between 20 and 1000 to its SMS and call balance, as Node checks it.
/// Node adds the amount only once the project's card - or its cloud
/// marketplace - has paid it; this server cannot take that payment yet, so
/// every recharge is refused and no balance is given away.
#[tokio::test]
async fn a_recharge_adds_nothing_while_the_server_cannot_take_its_payment() -> TestResult {
    let fx = Fixture::new()?;
    grant(&fx.resolver, MEMBER, PROJECT, &["ManageProjectBilling"]);
    let typed = json!({ "_type": "ObjectID", "value": PROJECT });
    for (call, body) in [
        (
            fx.post(RECHARGE).by_owner(),
            json!({ "amount": 25, "projectId": PROJECT }),
        ),
        (
            fx.post(RECHARGE).by_owner(),
            json!({ "amount": " 1000.75 ", "projectId": typed }),
        ),
        (
            fx.post(RECHARGE).by_member(),
            json!({ "amount": { "_type": "PositiveNumber", "value": 20 }, "projectId": PROJECT }),
        ),
        (
            fx.post(RECHARGE).with_api_key(),
            json!({ "amount": "0x20", "projectId": PROJECT }),
        ),
    ] {
        call.json(body)
            .send()
            .await?
            .assert_error(StatusCode::BAD_REQUEST, RECHARGE_CANNOT_BE_PAID_MESSAGE);
    }
    assert_eq!(balance(&fx, PROJECT).await?, 5000);

    let free = Fixture::build(
        CoreDomainConfig {
            billing_enabled: false,
            ..CoreDomainConfig::default()
        },
        |_| {},
    )?;
    free.post(RECHARGE)
        .by_owner()
        .json(json!({ "amount": 25, "projectId": PROJECT }))
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, "Billing is not enabled");
    Ok(())
}

/// A recharge is refused to anybody who is not a member of the project the
/// body names holding its owner's or billing permission - a master admin
/// included, as Node asks the project's own permissions - for an amount
/// that is not a number from 20 to 1000 as Node reads it (text read by
/// `parseInt`), and for a project that is not named. The balance stays as
/// it was.
#[tokio::test]
async fn a_recharge_is_refused_to_anybody_else_and_for_any_other_amount() -> TestResult {
    let fx = Fixture::new()?;
    let fifty = json!({ "amount": 50, "projectId": PROJECT });
    for (call, status, message) in [
        (
            fx.post(RECHARGE).json(fifty.clone()),
            StatusCode::UNAUTHORIZED,
            SIGN_IN_FIRST,
        ),
        (
            fx.post(RECHARGE)
                .through_read_only_mcp()
                .json(fifty.clone()),
            StatusCode::UNPROCESSABLE_ENTITY,
            "This MCP client was connected with read-only access, so it cannot make changes. Connect it again and allow read and write access.",
        ),
        (
            fx.post(RECHARGE).by_member().json(fifty.clone()),
            StatusCode::BAD_REQUEST,
            NO_RECHARGE_PERMISSION,
        ),
        (
            fx.post(RECHARGE).by_outsider().json(fifty.clone()),
            StatusCode::BAD_REQUEST,
            "Permission for this user not found",
        ),
        (
            fx.post(RECHARGE).by_master().json(fifty.clone()),
            StatusCode::BAD_REQUEST,
            RECHARGE_CANNOT_BE_PAID_MESSAGE,
        ),
        (
            fx.post(RECHARGE)
                .by_owner()
                .json(json!({ "amount": 50, "projectId": OTHER_PROJECT })),
            StatusCode::BAD_REQUEST,
            "Permission for this user not found",
        ),
        (
            fx.post(RECHARGE).by_owner().json(json!({ "amount": 50 })),
            StatusCode::BAD_REQUEST,
            "Invalid projectId",
        ),
        (
            fx.post(RECHARGE)
                .by_owner()
                .json(json!({ "amount": 50, "projectId": "" })),
            StatusCode::BAD_REQUEST,
            "Invalid projectId",
        ),
        (
            fx.post(RECHARGE)
                .by_owner()
                .json(json!({ "amount": 50, "projectId": 7 })),
            StatusCode::BAD_REQUEST,
            "Permission for this user not found",
        ),
        (
            fx.post(RECHARGE)
                .by_owner()
                .json(json!({ "amount": 50, "projectId": ["not", "an", "id"] })),
            StatusCode::BAD_REQUEST,
            "Invalid projectId",
        ),
        (
            fx.post(RECHARGE).by_owner().raw(b"[50]"),
            StatusCode::BAD_REQUEST,
            "Request body must be a JSON object.",
        ),
    ] {
        call.send().await?.assert_error(status, message);
    }
    // A master admin may recharge even without a project billing role (#16560).
    grant(&fx.resolver, MASTER, PROJECT, &["ProjectMember"]);
    fx.post(RECHARGE)
        .by_master()
        .json(fifty.clone())
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, RECHARGE_CANNOT_BE_PAID_MESSAGE);
    for (amount, message) in [
        (json!(null), "Invalid amount"),
        (json!("fifty"), "Invalid amount"),
        (json!(" "), "Invalid amount"),
        (json!("-"), "Invalid amount"),
        (json!("0x"), "Invalid amount"),
        (json!(true), "Invalid amount"),
        (json!(0), "Invalid amount"),
        (json!("-0"), "Invalid amount"),
        (
            json!({ "_type": "Nonsense", "value": 50 }),
            "Invalid amount",
        ),
        (json!({ "_type": "Port", "value": 50 }), "Invalid amount"),
        (json!(-25), "Amount cannot be less than 20"),
        (json!("+19.99"), "Amount cannot be less than 20"),
        (json!(1000.01), "Amount cannot be greater than 1000"),
        (json!("0X3E9"), "Amount cannot be greater than 1000"),
    ] {
        fx.post(RECHARGE)
            .by_owner()
            .json(json!({ "amount": amount, "projectId": PROJECT }))
            .send()
            .await?
            .assert_error(StatusCode::BAD_REQUEST, message);
    }
    assert_eq!(balance(&fx, PROJECT).await?, 5000);
    assert_eq!(balance(&fx, OTHER_PROJECT).await?, 5000);
    Ok(())
}

/// What Auto Recharge of a project's SMS and call balance would do now -
/// Off, Ready or Failed, anything else read as Off - for the project's
/// members, whatever credential they came with, and for master admins
/// (Node's `AutoRechargeStateRequest`). With billing off it does nothing.
#[tokio::test]
async fn a_projects_members_read_what_auto_recharge_would_do() -> TestResult {
    let fx = Fixture::new()?;
    let uri = "/api/notification/auto-recharge-state";
    // Off by default until auto-recharge settings are enabled and positive.
    let initial = fx.get(uri).by_member().send().await?;
    initial.assert_ok();
    assert_eq!(initial.json, json!({ "state": "Off" }));

    let mut project = fx.store.get_project(PROJECT).await?.ok_or("no project")?;
    project.enable_auto_recharge_sms_or_call_balance = true;
    project.auto_recharge_sms_or_call_by_balance_in_usd = 20;
    project.auto_recharge_sms_or_call_when_current_balance_falls_in_usd = 10;
    fx.store.upsert_project(project).await?;

    for call in [
        fx.get(uri).by_member(),
        fx.get(uri).by_master(),
        fx.get(uri).with_api_key(),
    ] {
        let reply = call.send().await?;
        reply.assert_ok();
        assert_eq!(reply.json, json!({ "state": "Ready" }));
    }

    // A charge of Auto Recharge's that failed within the hour.
    let cache = fx.state.cache.as_ref().ok_or("no cache")?;
    let failed_at = SmsOrCallAutoRecharge::failure_key(PROJECT.parse()?);
    cache
        .set(
            &failed_at,
            "2026-12-24T10:00:00.000Z".to_string(),
            Duration::from_secs(3600),
        )
        .await?;
    let failed = fx.get(uri).by_owner().send().await?;
    failed.assert_ok();
    assert_eq!(failed.json, json!({ "state": "Failed" }));

    cache.delete(&failed_at).await?;
    let ready = fx.get(uri).by_owner().send().await?;
    ready.assert_ok();
    assert_eq!(ready.json, json!({ "state": "Ready" }));

    let free = Fixture::build(
        CoreDomainConfig {
            billing_enabled: false,
            ..CoreDomainConfig::default()
        },
        |_| {},
    )?;
    let reply = free.get(uri).by_member().send().await?;
    assert_eq!(
        (reply.status, reply.json),
        (StatusCode::OK, json!({ "state": "Off" }))
    );

    fx.resolver.add_project(ProjectAuthState {
        project_id: UNKNOWN_PROJECT.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    for (call, status, message) in [
        (fx.get(uri), StatusCode::UNAUTHORIZED, SIGN_IN_FIRST),
        (
            fx.get(uri).bearer(&fx.member),
            StatusCode::BAD_REQUEST,
            "Project ID is required",
        ),
        (
            fx.get(uri).by_outsider(),
            StatusCode::BAD_REQUEST,
            "You do not have access to this project",
        ),
        (
            fx.get(uri).bearer(&fx.master).project(UNKNOWN_PROJECT),
            StatusCode::BAD_REQUEST,
            "Project not found",
        ),
    ] {
        call.send().await?.assert_error(status, message);
    }
    // Somebody still to sign in with the project's SSO is no member yet.
    fx.resolver.set_user_tenant_permissions(
        MEMBER,
        PROJECT,
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectMember")],
            is_sso_sign_in_awaited: true,
        },
        Vec::new(),
    );
    fx.get(uri).by_member().send().await?.assert_error(
        StatusCode::BAD_REQUEST,
        "You do not have access to this project",
    );
    Ok(())
}

const APEX: &str = "a0000000-0000-4000-8000-000000000001";

fn apex(id: &str, project: &str) -> DomainRecord {
    DomainRecord {
        id: id.to_string(),
        project_id: project.to_string(),
        domain: "acme.test".to_string(),
        // Node keeps each domain's token unique.
        verification_token: format!("oneuptime-verification-{id}"),
        is_verified: false,
    }
}

/// A project's domain is verified once its TXT record carries the token,
/// answering 200 `{ isVerified, records }` either way (Node's `DomainAPI.check-txt`, #13889).
#[tokio::test]
async fn a_projects_domain_is_verified_by_its_txt_record() -> TestResult {
    let verifier = Arc::new(InMemoryDomainVerifier::default());
    let watched = Arc::clone(&verifier);
    let fx = Fixture::build(CoreDomainConfig::default(), |state| {
        state.domain_verifier = watched;
    })?;
    fx.store.insert_domain(apex(APEX, PROJECT));
    let uri = format!("/api/domain/check-txt/{APEX}");
    let expected_token = format!("oneuptime-verification-{APEX}");
    let no_record = DnsLookupAnswer {
        values: Vec::new(),
        failure: None,
        error_code: None,
    };
    verifier
        .answers
        .write()
        .insert("acme.test".to_string(), no_record);
    let miss = fx.get(&uri).by_owner().send().await?;
    miss.assert_ok();
    assert_eq!(
        miss.json,
        json!({
            "isVerified": false,
            "records": [{
                "type": "TXT",
                "name": "acme.test",
                "expectedValue": expected_token,
                "foundValues": [],
                "outcome": "NotFound",
                "checkedAt": "2026-01-01T00:00:00.000Z",
            }],
        })
    );
    let unverified = fx.store.get_domain(APEX).await?.ok_or("no domain")?;
    assert!(!unverified.is_verified);

    verifier.answers.write().clear();
    grant(&fx.resolver, MEMBER, PROJECT, &["EditProjectDomain"]);
    for call in [
        fx.get(&uri).by_owner(),
        fx.get(&uri).with_api_key(),
        fx.get(&uri).by_master(),
        fx.get(&uri).by_member(),
    ] {
        let reply = call.send().await?;
        reply.assert_ok();
        assert_eq!(
            reply.json,
            json!({
                "isVerified": true,
                "records": [{
                    "type": "TXT",
                    "name": "acme.test",
                    "expectedValue": expected_token,
                    "foundValues": [expected_token],
                    "outcome": "Found",
                    "checkedAt": "2026-01-01T00:00:00.000Z",
                }],
            })
        );
    }
    let verified = fx.store.get_domain(APEX).await?.ok_or("no domain")?;
    assert!(verified.is_verified);
    Ok(())
}

/// A domain under a name reserved for tests is verified without a lookup
/// (Node's `Domain.isTestDomain`).
#[tokio::test]
async fn a_domain_reserved_for_tests_is_verified_without_a_lookup() -> TestResult {
    let fx = Fixture::on_server()?;
    fx.store.insert_domain(apex(APEX, PROJECT));
    let reply = fx
        .get(&format!("/api/domain/check-txt/{APEX}"))
        .by_owner()
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(reply.json["isVerified"], json!(true));
    assert_eq!(reply.json["records"][0]["type"], json!("TXT"));
    assert_eq!(reply.json["records"][0]["outcome"], json!("Found"));
    let verified = fx.store.get_domain(APEX).await?.ok_or("no domain")?;
    assert!(verified.is_verified);
    Ok(())
}

/// Verifying a domain is refused for an id that is no id, to anybody not
/// signed in, without a project, with a read-only credential or without
/// the permission, and alike for a domain that is not there or is another
/// project's.
#[tokio::test]
async fn verifying_a_projects_domain_is_refused_to_anybody_who_may_not() -> TestResult {
    let fx = Fixture::new()?;
    fx.store.insert_domain(apex(APEX, PROJECT));
    let other = "a0000000-0000-4000-8000-000000000002";
    fx.store.insert_domain(apex(other, OTHER_PROJECT));
    let uri = format!("/api/domain/check-txt/{APEX}");
    let refused = "You do not have permission to verify this domain.";
    for (call, status, message) in [
        (
            fx.get("/api/domain/check-txt/not-a-domain").by_owner(),
            StatusCode::BAD_REQUEST,
            "The domain ID is not valid.",
        ),
        (fx.get(&uri), StatusCode::UNAUTHORIZED, SIGN_IN_FIRST),
        (
            fx.get(&uri).bearer(&fx.owner),
            StatusCode::BAD_REQUEST,
            "Project ID is required. Please pass the project ID in the 'tenantid' header.",
        ),
        (
            fx.get(&uri).with_read_only_api_key(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "This credential is read-only and cannot perform write operations.",
        ),
        (
            fx.get(&uri).by_member(),
            StatusCode::UNPROCESSABLE_ENTITY,
            refused,
        ),
        (
            fx.get(&uri).by_outsider(),
            StatusCode::UNPROCESSABLE_ENTITY,
            refused,
        ),
        (
            fx.get(&format!("/api/domain/check-txt/{other}")).by_owner(),
            StatusCode::BAD_REQUEST,
            DOMAIN_NOT_CHANGEABLE_MESSAGE,
        ),
        (
            fx.get("/api/domain/check-txt/a0000000-0000-4000-8000-000000000099")
                .by_owner(),
            StatusCode::BAD_REQUEST,
            DOMAIN_NOT_CHANGEABLE_MESSAGE,
        ),
    ] {
        call.send().await?.assert_error(status, message);
    }
    assert!(
        !fx.store
            .get_domain(APEX)
            .await?
            .ok_or("no domain")?
            .is_verified
    );
    Ok(())
}

/// A certificate authority reads an HTTP-01 challenge's answer as plain
/// text at Node's one path (`AcmeChallengeAPI`), without signing in: nginx
/// sends `/.well-known/acme-challenge/...` there, and no other path of the
/// app answers it.
#[tokio::test]
async fn an_acme_challenge_is_answered_as_plain_text_to_anybody() -> TestResult {
    let fx = Fixture::new()?;
    fx.store.insert_acme_challenge(AcmeChallengeRecord {
        token: "challenge-token".to_string(),
        challenge: "challenge-token.key-authorization".to_string(),
    });
    let reply = fx
        .get("/api/acme-challenge/.well-known/challenge-token")
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(reply.bytes, b"challenge-token.key-authorization".to_vec());
    assert_eq!(
        reply.header("content-type"),
        Some("text/plain; charset=utf-8")
    );
    // The token is looked up as it is sent, spaces and all, as Node's is.
    for path in [
        "/api/acme-challenge/.well-known/other-token",
        "/api/acme-challenge/.well-known/%20challenge-token%20",
    ] {
        fx.get(path)
            .send()
            .await?
            .assert_error(StatusCode::NOT_FOUND, "Challenge not found");
    }
    for path in [
        "/.well-known/acme-challenge/challenge-token",
        "/acme-challenge/.well-known/challenge-token",
        "/api/.well-known/acme-challenge/challenge-token",
    ] {
        let reply = fx.get(path).send().await?;
        assert_eq!(
            (reply.status, reply.bytes.len()),
            (StatusCode::NOT_FOUND, 0),
            "{path}"
        );
    }
    Ok(())
}

const GITHUB_CALLBACK: &str = "/api/github/auth/callback";

/// Extracts the `name=value` cookie pair from a `Set-Cookie` header matching `name`.
fn extract_cookie_pair(reply: &Reply, name: &str) -> Option<String> {
    for val in reply.headers.get_all("set-cookie") {
        let Ok(raw) = val.to_str() else {
            continue;
        };
        let first = raw.split(';').next().unwrap_or_default().trim();
        if first.starts_with(&format!("{name}=")) {
            return Some(first.to_string());
        }
    }
    None
}

/// Extracts an unencoded query parameter value from a URL string.
fn extract_query_param(url: &str, key: &str) -> Option<String> {
    let (_, query) = url.split_once('?')?;
    for pair in query.split('&') {
        let Some((k, v)) = pair.split_once('=') else {
            continue;
        };
        if k == key {
            return Some(v.to_string());
        }
    }
    None
}

/// Asserts a 302 redirect and returns its `Location` header.
#[track_caller]
fn assert_redirect(reply: &Reply) -> &str {
    assert_eq!(reply.status, StatusCode::FOUND, "body: {}", reply.json);
    reply.header("location").unwrap_or_default()
}

/// Starts a GitHub App install flow as `MEMBER` and returns `(state, cookie_header)`.
async fn start_github_install(fx: &Fixture) -> Res<(String, String)> {
    let reply = fx.get("/api/github/install-url").by_member().send().await?;
    reply.assert_ok();
    let set_cookie = reply
        .header("set-cookie")
        .ok_or("missing Set-Cookie on install-url")?;
    assert!(
        set_cookie.contains("HttpOnly") && set_cookie.contains("SameSite=Lax"),
        "expected HttpOnly SameSite=Lax cookie, got {set_cookie}"
    );
    let cookie =
        extract_cookie_pair(&reply, BROWSER_BINDING_COOKIE_NAME).ok_or("missing binding cookie")?;
    let install_url = reply.json["installUrl"]
        .as_str()
        .ok_or("missing installUrl")?;
    assert!(
        install_url.starts_with("https://github.com/apps/oneuptime/installations/new?state="),
        "unexpected installUrl: {install_url}"
    );
    let state = extract_query_param(install_url, "state").ok_or("missing state in installUrl")?;
    Ok((state, cookie))
}

/// Starts a GitHub connect-existing flow as `MEMBER` and returns `(state, cookie_header)`.
async fn start_github_connect_existing(fx: &Fixture) -> Res<(String, String)> {
    let reply = fx
        .get("/api/github/connect-existing-url")
        .by_member()
        .send()
        .await?;
    reply.assert_ok();
    let cookie =
        extract_cookie_pair(&reply, BROWSER_BINDING_COOKIE_NAME).ok_or("missing binding cookie")?;
    let authorize_url = reply.json["authorizeUrl"]
        .as_str()
        .ok_or("missing authorizeUrl")?;
    assert!(
        authorize_url.starts_with(
            "https://github.com/login/oauth/authorize?client_id=test-github-client-id&state="
        ),
        "unexpected authorizeUrl: {authorize_url}"
    );
    let state =
        extract_query_param(authorize_url, "state").ok_or("missing state in authorizeUrl")?;
    Ok((state, cookie))
}

/// GitHub sends a person back here with the installation and OAuth code,
/// bound to the browser cookie that started the flow, spent once within 15
/// minutes, and ALWAYS answered with a 302 redirect (`#13945`).
#[tokio::test]
async fn githubs_sign_in_callback_spends_its_state_and_binds_to_browser_cookie() -> TestResult {
    let fx = Fixture::new()?;

    // Provider-initiated setup_action redirects (no state of ours).
    let update_reply = fx
        .get(&format!("{GITHUB_CALLBACK}?setup_action=update"))
        .send()
        .await?;
    assert_eq!(
        assert_redirect(&update_reply),
        "http://localhost/dashboard/connect-return?provider=github"
    );
    let install_only_reply = fx
        .get(&format!("{GITHUB_CALLBACK}?setup_action=install"))
        .send()
        .await?;
    assert_eq!(
        assert_redirect(&install_only_reply),
        "http://localhost/dashboard/connect-return?provider=github&notice=github-installed"
    );

    // Wrong or missing browser-binding cookie is refused with link-invalid (and burns the state).
    let (state, cookie) = start_github_install(&fx).await?;
    let no_cookie = fx
        .get(&format!(
            "{GITHUB_CALLBACK}?installation_id=10042&code=gh-code&state={state}"
        ))
        .send()
        .await?;
    assert_eq!(
        assert_redirect(&no_cookie),
        "http://localhost/dashboard/connect-return?provider=github&error=link-invalid"
    );
    let burned = fx
        .get(&format!(
            "{GITHUB_CALLBACK}?installation_id=10042&code=gh-code&state={state}"
        ))
        .header("cookie", &cookie)
        .send()
        .await?;
    assert_eq!(
        assert_redirect(&burned),
        "http://localhost/dashboard/connect-return?provider=github&error=link-invalid"
    );

    // Valid browser cookie + state + verified OAuth code connects the installation & redirects,
    // beside a cookie that another app on the same domain set in another language.
    let (state, cookie) = start_github_install(&fx).await?;
    let ok_reply = fx
        .get(&format!(
            "{GITHUB_CALLBACK}?installation_id=10042&code=gh-code&state={state}"
        ))
        .header("cookie", &format!("greeting=Gr\u{fc}\u{df}e; {cookie}"))
        .send()
        .await?;
    assert_eq!(
        assert_redirect(&ok_reply),
        format!("http://localhost/dashboard/{PROJECT}/code?installation_id=10042")
    );
    let project = fx.store.get_project(PROJECT).await?.ok_or("project")?;
    assert_eq!(project.github_app_installation_id.as_deref(), Some("10042"));

    // Replaying the spent state fails with link-invalid.
    let replay = fx
        .get(&format!(
            "{GITHUB_CALLBACK}?installation_id=10042&code=gh-code&state={state}"
        ))
        .header("cookie", &cookie)
        .send()
        .await?;
    assert_eq!(
        assert_redirect(&replay),
        "http://localhost/dashboard/connect-return?provider=github&error=link-invalid"
    );

    // Malformed / missing state -> link-invalid.
    for uri in [
        format!("{GITHUB_CALLBACK}?code=gh-code&state={PROJECT}:install"),
        format!("{GITHUB_CALLBACK}?code=gh-code"),
    ] {
        let reply = fx.get(&uri).header("cookie", &cookie).send().await?;
        assert_eq!(
            assert_redirect(&reply),
            "http://localhost/dashboard/connect-return?provider=github&error=link-invalid"
        );
    }

    // Expired state (15 minutes elapsed) -> link-invalid.
    let (late_state, late_cookie) = start_github_install(&fx).await?;
    fx.advance_ms(15 * 60 * 1000);
    let expired = fx
        .get(&format!(
            "{GITHUB_CALLBACK}?installation_id=10042&code=gh-code&state={late_state}"
        ))
        .header("cookie", &late_cookie)
        .send()
        .await?;
    assert_eq!(
        assert_redirect(&expired),
        "http://localhost/dashboard/connect-return?provider=github&error=link-invalid"
    );

    // Missing installation_id -> github-no-installation; missing code -> github-no-authorization;
    // unverified code -> github-not-verified; provider ?error=access_denied -> cancelled.
    for (qs, expected_error) in [
        ("code=gh-code", "github-no-installation"),
        ("installation_id=10042", "github-no-authorization"),
        ("installation_id=10042&code=%20", "github-no-authorization"),
        (
            "installation_id=10042&code=unverified-code",
            "github-not-verified",
        ),
        ("error=access_denied", "cancelled"),
        ("error=server_error", "could-not-finish"),
    ] {
        let (st, ck) = start_github_install(&fx).await?;
        let reply = fx
            .get(&format!("{GITHUB_CALLBACK}?{qs}&state={st}"))
            .header("cookie", &ck)
            .send()
            .await?;
        assert_eq!(
            assert_redirect(&reply),
            format!("http://localhost/dashboard/{PROJECT}/code?error={expected_error}"),
            "qs={qs}"
        );
    }
    Ok(())
}

/// Whoever started connecting GitHub is asked again when GitHub sends the
/// browser back (`GitHubConnectAccess.assertMayFinish`), redirecting with
/// `no-permission`, `plan-required`, or `could-not-finish` when revoked.
#[tokio::test]
async fn finishing_a_github_connection_asks_whoever_started_it_again() -> TestResult {
    let fx = Fixture::new()?;
    let finish = |state: &str, cookie: &str| {
        fx.get(&format!(
            "{GITHUB_CALLBACK}?installation_id=10042&code=gh-code&state={state}"
        ))
        .header("cookie", cookie)
    };
    let expected_err =
        |code: &str| format!("http://localhost/dashboard/{PROJECT}/code?error={code}");

    let (state, cookie) = start_github_install(&fx).await?;
    grant(&fx.resolver, MEMBER, PROJECT, &["Viewer"]);
    assert_eq!(
        assert_redirect(&finish(&state, &cookie).send().await?),
        expected_err("no-permission")
    );
    grant(&fx.resolver, MEMBER, PROJECT, &["ProjectMember"]);

    let (state, cookie) = start_github_install(&fx).await?;
    grant_rows(
        &fx.resolver,
        MEMBER,
        PROJECT,
        vec![
            UserPermission::allow("ProjectMember"),
            UserPermission::block("ProjectMember"),
        ],
    );
    assert_eq!(
        assert_redirect(&finish(&state, &cookie).send().await?),
        expected_err("no-permission")
    );
    grant(&fx.resolver, MEMBER, PROJECT, &["ProjectMember"]);

    let project =
        |is_blocked: bool, current_plan: Option<PlanType>, unpaid: bool| ProjectAuthState {
            project_id: PROJECT.to_string(),
            is_blocked,
            current_plan,
            is_subscription_unpaid: unpaid,
            requires_sso: false,
        };
    for (now, code) in [
        (project(false, Some(PlanType::Free), false), "plan-required"),
        (
            project(false, Some(PlanType::Growth), true),
            "plan-required",
        ),
        (project(false, None, false), "could-not-finish"),
        (
            project(true, Some(PlanType::Growth), false),
            "no-permission",
        ),
    ] {
        fx.resolver
            .add_project(project(false, Some(PlanType::Growth), false));
        let (state, cookie) = start_github_install(&fx).await?;
        fx.resolver.add_project(now);
        assert_eq!(
            assert_redirect(&finish(&state, &cookie).send().await?),
            expected_err(code)
        );
    }
    fx.resolver
        .add_project(project(false, Some(PlanType::Free), false));

    // A master admin who is a member is held to no plan and holds every permission.
    grant(&fx.resolver, MASTER, PROJECT, &["Viewer"]);
    let master_start = fx.get("/api/github/install-url").by_master().send().await?;
    master_start.assert_ok();
    let master_cookie = extract_cookie_pair(&master_start, BROWSER_BINDING_COOKIE_NAME)
        .ok_or("missing master binding cookie")?;
    let master_state = extract_query_param(
        master_start.json["installUrl"].as_str().unwrap_or_default(),
        "state",
    )
    .ok_or("missing master state")?;
    assert_eq!(
        assert_redirect(&finish(&master_state, &master_cookie).send().await?),
        format!("http://localhost/dashboard/{PROJECT}/code?installation_id=10042")
    );

    // User blocked after starting -> no-permission.
    fx.resolver
        .add_project(project(false, Some(PlanType::Growth), false));
    let (state, cookie) = start_github_install(&fx).await?;
    fx.resolver.block_user(MEMBER);
    assert_eq!(
        assert_redirect(&finish(&state, &cookie).send().await?),
        expected_err("no-permission")
    );
    Ok(())
}

/// Each GitHub connection that is refused or does not finish leaves one line in the server's log:
/// the code the page was told, and why, with GitHub's own error where it gave one (#18630).
#[tokio::test]
async fn a_github_connection_that_is_refused_says_why_in_the_log() -> TestResult {
    let fx = Fixture::new()?;
    let log = ou_testkit::CapturedLog::default();
    let _listening = log.listen();
    let refusals = || -> Vec<String> {
        log.lines()
            .into_iter()
            .filter(|line| line.contains("Connect callback refused"))
            .collect()
    };
    let line = |code: &str, why: &str| {
        format!("INFO Connect callback refused: {why} error_code={code:?} provider=\"github\"")
    };

    let mut told = 0;
    for (is_install, sent_back, code, why) in [
        (
            true,
            "error=access_denied&error_description=The%20user%20has%20denied%20your%20application%20access.",
            "cancelled",
            "The provider answered with an error: access_denied (The user has denied your application access.)",
        ),
        (
            false,
            "error=redirect_uri_mismatch",
            "could-not-finish",
            "The provider answered with an error: redirect_uri_mismatch",
        ),
        (
            true,
            "code=spent-code",
            "github-no-installation",
            "GitHub sent no installation back.",
        ),
        (
            true,
            "setup_action=request&code=spent-code",
            "github-no-installation",
            "GitHub sent no installation back: an owner of the organization has to approve it first.",
        ),
        (
            true,
            "installation_id=10042",
            "github-no-authorization",
            "GitHub sent no authorization code back: \"Request user authorization (OAuth) during installation\" must be on in the GitHub App's settings.",
        ),
        (
            true,
            "installation_id=10042&code=unverified-code",
            "github-not-verified",
            "The GitHub account that came back does not control the installation.",
        ),
        (
            true,
            "installation_id=10042&code=fail-oauth",
            "github-not-verified",
            "Simulated GitHub verification error.",
        ),
        (
            false,
            "code=",
            "could-not-finish",
            "GitHub sent no authorization code back from signing in.",
        ),
        (
            false,
            "code=fail-oauth",
            "could-not-finish",
            "Simulated GitHub OAuth failure.",
        ),
        (
            false,
            "code=no-install",
            "github-no-installation-to-connect",
            "The GitHub account signed in administers no installation of the app.",
        ),
    ] {
        let (state, cookie) = if is_install {
            start_github_install(&fx).await?
        } else {
            start_github_connect_existing(&fx).await?
        };
        let reply = fx
            .get(&format!("{GITHUB_CALLBACK}?{sent_back}&state={state}"))
            .header("cookie", &cookie)
            .send()
            .await?;
        assert_eq!(
            assert_redirect(&reply),
            format!("http://localhost/dashboard/{PROJECT}/code?error={code}")
        );
        told += 1;
        let refusals = refusals();
        assert_eq!(refusals.len(), told, "{refusals:?}");
        assert_eq!(refusals.last(), Some(&line(code, why)));
        for secret in [state.as_str(), "spent-code"] {
            assert!(!refusals.concat().contains(secret), "{refusals:?}");
        }
    }

    // A link that was used up, and somebody who lost the permission meanwhile.
    let (state, cookie) = start_github_install(&fx).await?;
    grant(&fx.resolver, MEMBER, PROJECT, &["Viewer"]);
    let uri = format!("{GITHUB_CALLBACK}?installation_id=10042&code=gh-code&state={state}");
    for code in ["no-permission", "link-invalid"] {
        let reply = fx.get(&uri).header("cookie", &cookie).send().await?;
        assert!(assert_redirect(&reply).ends_with(&format!("error={code}")));
        told += 1;
        let refusals = refusals();
        assert_eq!(refusals.len(), told, "{refusals:?}");
        assert!(
            refusals
                .last()
                .is_some_and(|line| line.contains(&format!("error_code={code:?}"))),
            "{refusals:?}"
        );
    }
    Ok(())
}

/// The start routes enforce `GitHubConnectAccess.assertMayStart` and return
/// browser-bound install/authorize URLs to authorized members.
#[tokio::test]
async fn connecting_github_enforces_access_and_returns_browser_bound_urls() -> TestResult {
    let fx = Fixture::new()?;
    for (uri, field) in [
        ("/api/github/install-url", "installUrl"),
        ("/api/github/connect-existing-url", "authorizeUrl"),
    ] {
        let ok = fx.get(uri).by_member().send().await?;
        ok.assert_ok();
        assert!(ok.json[field]
            .as_str()
            .is_some_and(|u| u.starts_with("https://github.com/")));
        assert!(extract_cookie_pair(&ok, BROWSER_BINDING_COOKIE_NAME).is_some());

        for (call, status, message) in [
            (fx.get(uri), StatusCode::UNAUTHORIZED, SIGN_IN_FIRST),
            (
                fx.get(uri).bearer(&fx.member),
                StatusCode::BAD_REQUEST,
                "Project ID is required",
            ),
            (
                fx.get(uri).by_master(),
                StatusCode::UNPROCESSABLE_ENTITY,
                GITHUB_CONNECT_PERMISSION_MESSAGE,
            ),
            (
                fx.get(uri).with_api_key(),
                StatusCode::UNPROCESSABLE_ENTITY,
                GITHUB_CONNECT_PERMISSION_MESSAGE,
            ),
            (
                fx.get(uri).through_read_only_mcp(),
                StatusCode::UNPROCESSABLE_ENTITY,
                GITHUB_CONNECT_PERMISSION_MESSAGE,
            ),
            (
                fx.get(uri).by_outsider(),
                StatusCode::UNPROCESSABLE_ENTITY,
                GITHUB_CONNECT_PERMISSION_MESSAGE,
            ),
        ] {
            call.send().await?.assert_error(status, message);
        }
    }
    Ok(())
}

/// Adding code repositories takes a role that may create them (no blocking
/// team) and the Growth plan or above (or billing disabled), while a master
/// admin who is a member bypasses plan checks.
#[tokio::test]
async fn connecting_github_takes_a_role_that_adds_code_repositories_on_the_growth_plan(
) -> TestResult {
    let fx = Fixture::new()?;
    let uri = "/api/github/install-url";
    let refused = |reply: Reply| {
        reply.assert_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            GITHUB_CONNECT_PERMISSION_MESSAGE,
        )
    };
    grant(&fx.resolver, MEMBER, PROJECT, &["Viewer"]);
    refused(fx.get(uri).by_member().send().await?);
    grant_rows(
        &fx.resolver,
        MEMBER,
        PROJECT,
        vec![
            UserPermission::allow("CreateCodeRepository"),
            UserPermission::block("ProjectMember"),
        ],
    );
    refused(fx.get(uri).by_member().send().await?);
    // Whoever may add a repository by hand connects GitHub (#18827), Code's own levels too.
    for role in ["CodeViewer", "EditCodeRepository", "NetworkAdmin"] {
        grant(&fx.resolver, MEMBER, PROJECT, &[role]);
        refused(fx.get(uri).by_member().send().await?);
    }
    for role in [
        "ProjectMember",
        "SettingsMember",
        "CodeAdmin",
        "CodeMember",
        "CreateCodeRepository",
    ] {
        grant(&fx.resolver, MEMBER, PROJECT, &[role]);
        fx.get(uri).by_member().send().await?.assert_ok();
    }
    // What is connected carries no label: a permission limited to some adds none of it, and a
    // block for some labels takes nothing away.
    let labels = ["a1a1a1a1-0000-4000-8000-00000000000a"];
    let labelled = UserPermission::allow("CreateCodeRepository").with_labels(labels);
    grant_rows(&fx.resolver, MEMBER, PROJECT, vec![labelled.clone()]);
    fx.get(uri).by_member().send().await?.assert_error(
        StatusCode::UNPROCESSABLE_ENTITY,
        "Repository connections are shared by the whole project, and your permission covers only code repositories with certain labels. Someone whose permission covers every code repository can add or change connections.",
    );
    for beside in [
        UserPermission::allow("CodeMember"),
        UserPermission::allow("CodeMember").with_scope(PermissionScope::Owned),
    ] {
        let block = UserPermission::block("CreateCodeRepository").with_labels(labels);
        grant_rows(
            &fx.resolver,
            MEMBER,
            PROJECT,
            vec![labelled.clone(), beside, block],
        );
        fx.get(uri).by_member().send().await?.assert_ok();
    }
    grant(&fx.resolver, MASTER, PROJECT, &["Viewer"]);
    fx.get(uri).by_master().send().await?.assert_ok();

    let plan = |current_plan: Option<PlanType>, is_subscription_unpaid: bool| ProjectAuthState {
        project_id: PROJECT.to_string(),
        is_blocked: false,
        current_plan,
        is_subscription_unpaid,
        requires_sso: false,
    };
    for (project, status, message) in [
        (
            plan(Some(PlanType::Free), false),
            StatusCode::PAYMENT_REQUIRED,
            "This feature needs the Growth plan or above. Upgrade the project's plan in Project Settings > Billing and Invoices > Billing, then try again.",
        ),
        (
            plan(Some(PlanType::Growth), true),
            StatusCode::PAYMENT_REQUIRED,
            SUBSCRIPTION_UNPAID_MESSAGE,
        ),
        (
            plan(None, false),
            StatusCode::UNPROCESSABLE_ENTITY,
            PLAN_UNKNOWN_MESSAGE,
        ),
    ] {
        fx.resolver.add_project(project);
        fx.get(uri)
            .by_member()
            .send()
            .await?
            .assert_error(status, message);
        // A master admin is held to no plan.
        fx.get(uri).by_master().send().await?.assert_ok();
    }
    fx.resolver.add_project(plan(Some(PlanType::Growth), false));
    fx.get(uri).by_member().send().await?.assert_ok();

    // With billing off, no plan is asked about.
    let free = Fixture::build(
        CoreDomainConfig {
            billing_enabled: false,
            ..CoreDomainConfig::default()
        },
        |_| {},
    )?;
    free.resolver.add_project(plan(Some(PlanType::Free), true));
    free.get(uri).by_member().send().await?.assert_ok();
    Ok(())
}

/// Connecting an existing installation supports zero (error redirect), one
/// (immediate connect), and multiple installations (sent back with the
/// choice's token, a `?choice=` peek via `/api/github/installation-choices`
/// + callback pick) (#13945).
#[tokio::test]
async fn connect_existing_and_installation_choices_follow_browser_bound_flow() -> TestResult {
    let fx = Fixture::new()?;

    // Zero installations -> github-no-installation-to-connect.
    let (state, cookie) = start_github_connect_existing(&fx).await?;
    let zero_reply = fx
        .get(&format!("{GITHUB_CALLBACK}?code=no-install&state={state}"))
        .header("cookie", &cookie)
        .send()
        .await?;
    assert_eq!(
        assert_redirect(&zero_reply),
        format!(
            "http://localhost/dashboard/{PROJECT}/code?error=github-no-installation-to-connect"
        )
    );

    // Single installation -> connects directly.
    let (state, cookie) = start_github_connect_existing(&fx).await?;
    let one_reply = fx
        .get(&format!("{GITHUB_CALLBACK}?code=gh-code&state={state}"))
        .header("cookie", &cookie)
        .send()
        .await?;
    assert_eq!(
        assert_redirect(&one_reply),
        format!("http://localhost/dashboard/{PROJECT}/code?installation_id=10042")
    );

    // Multiple installations -> back to the page, with the choice's token under the name the page
    // reads (#17029) + Set-Cookie.
    let page = include_str!(
        "../../../../../packages/Common/Types/CodeRepository/GitHubInstallationChoice.ts"
    );
    let (_, declared) = page
        .split_once("GITHUB_INSTALLATION_CHOICE_QUERY_PARAM: string =")
        .ok_or("the page's parameter")?;
    let read_by_the_page = declared.split('"').nth(1).ok_or("its name")?;
    let (state, cookie) = start_github_connect_existing(&fx).await?;
    let multi_reply = fx
        .get(&format!(
            "{GITHUB_CALLBACK}?code=multi-install&state={state}"
        ))
        .header("cookie", &cookie)
        .send()
        .await?;
    let loc = assert_redirect(&multi_reply);
    assert!(
        loc.starts_with(&format!(
            "http://localhost/dashboard/{PROJECT}/code?{read_by_the_page}="
        )),
        "unexpected multi-install redirect: {loc}"
    );
    let choice_token = extract_query_param(loc, read_by_the_page).ok_or("missing choice token")?;
    let choice_cookie =
        extract_cookie_pair(&multi_reply, BROWSER_BINDING_COOKIE_NAME).unwrap_or(cookie);

    // Peeking choices works repeatedly for the starter with the matching browser cookie.
    let choices_uri = format!("/api/github/installation-choices?choice={choice_token}");
    for _ in 0..2 {
        let peek = fx
            .get(&choices_uri)
            .by_member()
            .header("cookie", &choice_cookie)
            .send()
            .await?;
        peek.assert_ok();
        assert_eq!(
            peek.json,
            json!({
                "installations": [
                    { "installationId": "10042", "accountLogin": "acme-org", "accountType": "Organization" },
                    { "installationId": "10043", "accountLogin": "beta-org", "accountType": "Organization" },
                ]
            })
        );
    }

    // Another user or missing cookie is refused on installation-choices.
    let expired_msg = "This choice of GitHub installations has expired. Please connect again.";
    fx.get(&choices_uri)
        .by_owner()
        .header("cookie", &choice_cookie)
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, expired_msg);
    fx.get(&choices_uri)
        .by_member()
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, expired_msg);
    for (call, status, message) in [
        (
            fx.get(&choices_uri),
            StatusCode::UNAUTHORIZED,
            SIGN_IN_FIRST,
        ),
        (
            fx.get(&choices_uri).bearer(&fx.outsider),
            StatusCode::BAD_REQUEST,
            "Project ID is required",
        ),
        (
            fx.get(&choices_uri).with_api_key(),
            StatusCode::UNPROCESSABLE_ENTITY,
            GITHUB_CONNECT_PERMISSION_MESSAGE,
        ),
        (
            fx.get(&choices_uri).by_outsider(),
            StatusCode::UNPROCESSABLE_ENTITY,
            GITHUB_CONNECT_PERMISSION_MESSAGE,
        ),
    ] {
        call.send().await?.assert_error(status, message);
    }

    // Picking an installation that was offered binds it and consumes the choice.
    let pick_reply = fx
        .get(&format!(
            "{GITHUB_CALLBACK}?state={choice_token}&installation_id=10043"
        ))
        .header("cookie", &choice_cookie)
        .send()
        .await?;
    assert_eq!(
        assert_redirect(&pick_reply),
        format!("http://localhost/dashboard/{PROJECT}/code?installation_id=10043")
    );
    let project = fx.store.get_project(PROJECT).await?.ok_or("project")?;
    assert_eq!(project.github_app_installation_id.as_deref(), Some("10043"));

    // Choice token is now consumed.
    fx.get(&choices_uri)
        .by_member()
        .header("cookie", &choice_cookie)
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, expired_msg);
    Ok(())
}

/// A server without `GITHUB_APP_NAME` / `GITHUB_APP_CLIENT_ID` configured
/// still enforces authorization first and tells authorized callers what env
/// vars are missing.
#[tokio::test]
async fn an_unconfigured_server_reports_missing_github_app_settings() -> TestResult {
    let fx = Fixture::on_server()?;
    fx.get("/api/github/install-url")
        .by_outsider()
        .send()
        .await?
        .assert_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            GITHUB_CONNECT_PERMISSION_MESSAGE,
        );
    fx.get("/api/github/install-url")
        .by_member()
        .send()
        .await?
        .assert_error(
            StatusCode::BAD_REQUEST,
            "GitHub App is not configured. Please set GITHUB_APP_NAME.",
        );
    fx.get("/api/github/connect-existing-url")
        .by_member()
        .send()
        .await?
        .assert_error(
            StatusCode::BAD_REQUEST,
            "GitHub App is not configured. Please set GITHUB_APP_CLIENT_ID and GITHUB_APP_CLIENT_SECRET.",
        );
    fx.get("/api/github/installation-choices")
        .by_outsider()
        .send()
        .await?
        .assert_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            GITHUB_CONNECT_PERMISSION_MESSAGE,
        );
    fx.get("/api/github/installation-choices")
        .by_member()
        .send()
        .await?
        .assert_error(
            StatusCode::BAD_REQUEST,
            "This choice of GitHub installations has expired. Please connect again.",
        );
    Ok(())
}

const GITHUB_WEBHOOK: &str = "/api/github/webhook";
const WEBHOOK_SECRET: &str = "test-github-webhook-secret";

/// A delivery GitHub signed with the webhook secret is kept with its event,
/// "unknown" when GitHub does not name it, and answers with Node's exact
/// `{ success: true, message: "Webhook received", handled, outcome }` JSON (#14164).
#[tokio::test]
async fn a_signed_github_delivery_is_kept_with_its_event() -> TestResult {
    let fx = Fixture::new()?;
    let payload = br#"{"action":"opened","number":7}"#;
    let signature = ou_http_kit::sign_oneuptime_webhook(WEBHOOK_SECRET, payload);
    let reply = fx
        .post(GITHUB_WEBHOOK)
        .header("x-hub-signature-256", &signature)
        .header("x-github-event", "pull_request")
        .raw(payload)
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({
            "success": true,
            "message": "Webhook received",
            "handled": false,
            "outcome": "code-not-served",
        })
    );
    let reply = fx
        .post(GITHUB_WEBHOOK)
        .header("x-hub-signature-256", &signature)
        .raw(payload)
        .send()
        .await?;
    assert_eq!(
        reply.json,
        json!({
            "success": true,
            "message": "Webhook received",
            "handled": false,
            "outcome": "event-not-interactive",
        })
    );
    let delivery = json!({ "action": "opened", "number": 7 });
    assert_eq!(
        fx.store.github_webhooks(),
        vec![
            ("pull_request".to_string(), delivery.clone()),
            ("unknown".to_string(), delivery),
        ]
    );
    Ok(())
}

/// A delivery is refused with HTTP 400 matching Node's `GitHubAPI.ts` (#13889)
/// without a signature, with one the secret did not make for its body, with
/// a body that is no JSON, or while the server has no webhook secret. None is kept.
#[tokio::test]
async fn an_unsigned_or_forged_github_delivery_is_refused() -> TestResult {
    let fx = Fixture::new()?;
    let payload = br#"{"action":"opened"}"#;
    let signed_other = ou_http_kit::sign_oneuptime_webhook(WEBHOOK_SECRET, b"{}");
    let wrong_secret = ou_http_kit::sign_oneuptime_webhook("not-the-secret", payload);
    let bare_hex =
        ou_http_kit::sign_oneuptime_webhook(WEBHOOK_SECRET, payload).replace("sha256=", "");
    let invalid = "Invalid webhook signature";
    for (call, status, message) in [
        (
            fx.post(GITHUB_WEBHOOK).raw(payload),
            StatusCode::BAD_REQUEST,
            "Missing webhook signature",
        ),
        (
            fx.post(GITHUB_WEBHOOK)
                .header("x-hub-signature-256", &signed_other)
                .raw(payload),
            StatusCode::BAD_REQUEST,
            invalid,
        ),
        (
            fx.post(GITHUB_WEBHOOK)
                .header("x-hub-signature-256", &wrong_secret)
                .raw(payload),
            StatusCode::BAD_REQUEST,
            invalid,
        ),
        (
            fx.post(GITHUB_WEBHOOK)
                .header("x-hub-signature-256", &bare_hex)
                .raw(payload),
            StatusCode::BAD_REQUEST,
            invalid,
        ),
        (
            fx.post(GITHUB_WEBHOOK)
                .header(
                    "x-hub-signature-256",
                    &ou_http_kit::sign_oneuptime_webhook(WEBHOOK_SECRET, b"not json"),
                )
                .raw(b"not json"),
            StatusCode::BAD_REQUEST,
            "Invalid GitHub webhook JSON payload.",
        ),
    ] {
        call.send().await?.assert_error(status, message);
    }
    assert!(fx.store.github_webhooks().is_empty());

    for secret in [None, Some(String::new())] {
        let config = CoreDomainConfig {
            github_webhook_secret: secret,
            ..CoreDomainConfig::default()
        };
        let unset = Fixture::build(config, |_| {})?;
        unset
            .post(GITHUB_WEBHOOK)
            .header(
                "x-hub-signature-256",
                &ou_http_kit::sign_oneuptime_webhook("", payload),
            )
            .raw(payload)
            .send()
            .await?
            .assert_error(StatusCode::BAD_REQUEST, invalid);
        assert!(unset.store.github_webhooks().is_empty());
    }
    Ok(())
}

/// Email, SMS and calls set up, as the fixture seeds them. A read on
/// PostgreSQL says whether the server can send, which a channel refused
/// before it ever sent cannot: written back as it was read, it would clear
/// the channel's settings.
fn set_up(cfg: &mut GlobalConfigState) {
    cfg.email_configured = true;
    cfg.email_set_up_problem = None;
    cfg.twilio_configured = true;
    cfg.sms_set_up_problem = None;
    cfg.call_set_up_problem = None;
}

/// The setup checklist's row of a check, by its id.
fn setup_check(checklist: &Value, id: &str) -> Result<Value, String> {
    checklist["checks"]
        .as_array()
        .and_then(|checks| checks.iter().find(|check| check["id"] == id))
        .cloned()
        .ok_or_else(|| format!("no {id} check in {checklist}"))
}

/// The setup checklist's row of `id`, as a master admin reads it.
async fn checklist_row(fx: &Fixture, id: &str) -> Result<Value, Box<dyn std::error::Error>> {
    let reply = fx
        .get("/api/global-config/setup-checklist")
        .by_master()
        .send()
        .await?;
    reply.assert_ok();
    Ok(setup_check(&reply.json, id)?)
}

/// `ago` before the fixture's clock, as the server dates a backup run.
fn before_now(fx: &Fixture, ago: chrono::Duration) -> String {
    let now = chrono::DateTime::from_timestamp_millis(fx.now_ms()).unwrap_or_default();
    (now - ago).to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// The server setup checklist's Backups step says where the server's backups
/// stand (#12788, Node's `evaluateBackups`): not set up until something backs
/// it up or an admin says so; done, out of date or failing by the last run
/// `npm run backup` told the server of, in OneUptime's words; with how the
/// server was installed and whether scheduled backups can be set up here,
/// so "How to back up" opens steps it can run.
#[tokio::test]
async fn the_setup_checklist_says_how_the_servers_backups_stand() -> TestResult {
    let fx = Fixture::build(
        CoreDomainConfig {
            install_kind: ou_config::setup::InstallKind::DockerCompose,
            ..CoreDomainConfig::default()
        },
        |_| {},
    )?;
    let row = checklist_row(&fx, "backups").await?;
    assert_eq!(row["status"], "not-set-up", "{row}");
    assert_eq!(row["tier"], "recommended");
    assert_eq!(row["isFinished"], false);
    assert_eq!(row["canChoose"], "confirmed");
    assert_eq!(row["choice"], Value::Null);
    assert_eq!(row["hasScheduledBackups"], false);
    assert_eq!(row["installKind"], "docker-compose");
    assert!(row.get("backupMadeBy").is_none());

    // npm run backup told the server it ran an hour ago, and copied it off the server.
    let an_hour_ago = before_now(&fx, chrono::Duration::hours(1));
    configure(&fx, |cfg| {
        cfg.backup_script_last_run = Some(json!({
            "at": an_hour_ago,
            "succeeded": true,
            "sizeInBytes": 4096,
            "offsite": "ok",
        }));
    })
    .await?;
    let row = checklist_row(&fx, "backups").await?;
    assert_eq!(row["status"], "done", "{row}");
    assert_eq!(row["isFinished"], true);
    assert_eq!(row["time"], json!(an_hour_ago));
    assert_eq!(row["reason"], Value::Null);
    assert_eq!(row["backupMadeBy"], "script");
    assert_eq!(row["backupOffsite"], "ok");
    assert_eq!(row["canChoose"], Value::Null);

    // The last run was refused for lack of room: failing, in OneUptime's words.
    configure(&fx, |cfg| {
        cfg.backup_script_last_run = Some(json!({
            "at": an_hour_ago,
            "succeeded": false,
            "refused": "no-room",
        }));
    })
    .await?;
    let row = checklist_row(&fx, "backups").await?;
    assert_eq!(row["status"], "failing", "{row}");
    assert_eq!(row["backupRefused"], "no-room");
    assert!(row["reason"]
        .as_str()
        .is_some_and(|reason| reason.starts_with("There was not enough free disk space")));
    assert_eq!(row["canChoose"], "confirmed");

    // A Kubernetes install's own backups reported a failure: where to look is the cluster.
    configure(&fx, |cfg| {
        cfg.backup_script_last_run = Some(json!({
            "at": an_hour_ago,
            "succeeded": false,
            "source": "kubernetes",
        }));
    })
    .await?;
    let row = checklist_row(&fx, "backups").await?;
    assert_eq!(row["status"], "failing", "{row}");
    assert_eq!(row["backupMadeBy"], "kubernetes");
    assert!(row["reason"]
        .as_str()
        .is_some_and(|reason| reason.contains("kubectl get backups.postgresql.cnpg.io")));

    // Ten days old: out of date.
    let ten_days_ago = before_now(&fx, chrono::Duration::days(10));
    // Reported with the command of a release that ran on Node.js, and not since (#18753).
    for (release, is_changed) in [(Value::Null, json!(true)), (json!("18.8.0"), Value::Null)] {
        configure(&fx, |cfg| {
            cfg.backup_script_last_run = Some(json!({
                "at": ten_days_ago,
                "succeeded": true,
                "source": "kubernetes",
                "release": release,
            }));
        })
        .await?;
        let row = checklist_row(&fx, "backups").await?;
        assert_eq!(row["status"], "stale", "{row}");
        assert_eq!(row["isBackupCommandChanged"], is_changed, "{row}");
    }
    configure(&fx, |cfg| {
        cfg.backup_script_last_run = Some(json!({ "at": ten_days_ago, "succeeded": true }));
    })
    .await?;
    let row = checklist_row(&fx, "backups").await?;
    assert_eq!(row["status"], "stale", "{row}");
    assert_eq!(row["isFinished"], false);
    assert_eq!(row["canChoose"], "confirmed");
    Ok(())
}

/// What restoring the backups proved is said over the step (#12907, Node's
/// `withRestoreChecks`): when a check last passed and how long its restore
/// took, and a backup done on time is out of date once weekly checks have
/// passed none in 30 days, with no "This server is backed up" offered for
/// it. A master admin's word, given after a run, says more than the run;
/// the next run says more than the word.
#[tokio::test]
async fn the_backups_step_says_what_restoring_them_proved_and_what_an_admin_said() -> TestResult {
    let fx = Fixture::new()?;
    let an_hour_ago = before_now(&fx, chrono::Duration::hours(1));
    let checked = |passed_days_ago: i64| {
        json!({
            "at": an_hour_ago,
            "succeeded": true,
            "sizeInBytes": 4096,
            "restoreChecks": {
                "isScheduled": true,
                "firstAt": before_now(&fx, chrono::Duration::days(60)),
                "passed": {
                    "at": before_now(&fx, chrono::Duration::days(passed_days_ago)),
                    "restoreSeconds": 95,
                },
                "notPassed": null,
            },
        })
    };
    let proved = checked(3);
    configure(&fx, |cfg| cfg.backup_script_last_run = Some(proved)).await?;
    let row = checklist_row(&fx, "backups").await?;
    assert_eq!(row["status"], "done", "{row}");
    assert_eq!(
        row["restoreChecks"],
        json!({
            "passedAt": before_now(&fx, chrono::Duration::days(3)),
            "restoreSeconds": 95,
        })
    );
    assert!(row.get("isRestoreUnproven").is_none());

    let unproven = checked(35);
    configure(&fx, |cfg| cfg.backup_script_last_run = Some(unproven)).await?;
    let row = checklist_row(&fx, "backups").await?;
    assert_eq!(row["status"], "stale", "{row}");
    assert_eq!(row["isFinished"], false);
    assert_eq!(row["isRestoreUnproven"], true);
    assert_eq!(row["canChoose"], Value::Null);

    // The last run failed; a master admin says the server is backed up some other way.
    configure(&fx, |cfg| {
        cfg.backup_script_last_run = Some(json!({ "at": an_hour_ago, "succeeded": false }));
    })
    .await?;
    let reply = fx
        .post("/api/global-config/setup-checklist/choice")
        .by_master()
        .json(json!({ "check": "backups", "choice": "confirmed" }))
        .send()
        .await?;
    reply.assert_ok();
    let row = setup_check(&reply.json, "backups")?;
    assert_eq!(row["status"], "confirmed", "{row}");
    assert_eq!(row["isFinished"], true);
    assert_eq!(row["choice"]["kind"], "confirmed");
    // Offered still, to undo it.
    assert_eq!(row["canChoose"], "confirmed");
    assert!(row.get("backupMadeBy").is_none());
    assert_eq!(row["hasScheduledBackups"], false);

    // The next run says more than the word.
    fx.advance_ms(60_000);
    let now = before_now(&fx, chrono::Duration::zero());
    configure(&fx, |cfg| {
        cfg.backup_script_last_run = Some(json!({ "at": now, "succeeded": true }));
    })
    .await?;
    let row = checklist_row(&fx, "backups").await?;
    assert_eq!(row["status"], "done", "{row}");
    assert_eq!(row["choice"], Value::Null);
    assert_eq!(row["backupMadeBy"], "script");
    Ok(())
}

/// The setup checklist's Slack and Microsoft Teams row, as a master admin reads it.
async fn apps_row(fx: &Fixture) -> Result<Value, Box<dyn std::error::Error>> {
    let reply = fx
        .get("/api/global-config/setup-checklist")
        .by_master()
        .send()
        .await?;
    reply.assert_ok();
    Ok(setup_check(&reply.json, "slack-and-microsoft-teams")?)
}

/// The server setup checklist's Slack and Microsoft Teams row says where
/// each app the server runs with stands (#14707, Node's
/// `evaluateWorkspaceApps` over `WorkspaceAppHealthStatus.getStatusesFrom`):
/// not set up while neither is; not checked yet while one set up has not
/// worked with its settings; failing since its first failure while one is
/// refused; done, when one last worked, once each that is set up has. Each
/// app is said under it, as `WorkspaceAppHealthUtil.parseStatuses` reads it.
#[tokio::test]
async fn the_setup_checklist_says_how_the_slack_and_microsoft_teams_apps_fare() -> TestResult {
    let set = |value: &str| Some(value.to_string());
    let slack = SlackAppSettings {
        client_id: set("1234.5678"),
        client_secret: set("slack-client-secret"),
        signing_secret: set("slack-signing-secret"),
        encryption_secret: set("checklist-test-key"),
    };
    let teams = MicrosoftTeamsAppSettings {
        client_id: set("0e5480fd-a9c5-4ad3-9c0b-9f6045318daf"),
        client_secret: set("teams-client-secret"),
        tenant_id: set("11111111-2222-3333-4444-555555555555"),
        cloud: None,
        encryption_secret: set("checklist-test-key"),
    };
    // Neither set up.
    let none = Fixture::new()?;
    let row = apps_row(&none).await?;
    assert_eq!(row["status"], "not-set-up", "{row}");
    assert_eq!(row["tier"], "optional");
    assert_eq!(row["isFinished"], false);
    assert_eq!(row["canChoose"], Value::Null);
    assert_eq!(row["workspaceApps"][0]["app"], "slack");
    assert_eq!(row["workspaceApps"][0]["state"], "not-set-up");
    assert_eq!(row["workspaceApps"][1]["app"], "microsoft-teams");
    assert_eq!(row["workspaceApps"][1]["state"], "not-set-up");

    // Slack set up in part: failing, naming what is not set.
    let part = Fixture::build(
        CoreDomainConfig {
            slack_app: SlackAppSettings {
                signing_secret: None,
                ..slack.clone()
            },
            ..CoreDomainConfig::default()
        },
        |_| {},
    )?;
    let row = apps_row(&part).await?;
    assert_eq!(row["status"], "failing", "{row}");
    assert_eq!(row["time"], Value::Null);
    let failure = &row["workspaceApps"][0]["failures"][0];
    assert_eq!(failure["problem"], "setting-missing");
    assert_eq!(failure["setting"], "SLACK_APP_SIGNING_SECRET");

    // Both set up, nothing learned yet: not checked yet.
    let fx = Fixture::build(
        CoreDomainConfig {
            slack_app: slack.clone(),
            microsoft_teams_app: teams.clone(),
            ..CoreDomainConfig::default()
        },
        |_| {},
    )?;
    let row = apps_row(&fx).await?;
    assert_eq!(row["status"], "untested", "{row}");
    assert_eq!(row["workspaceApps"][0]["state"], "untested");

    // Slack's requests accepted; Entra refuses Teams' expired secret: failing
    // since the refusal, with Entra's code.
    configure(&fx, |cfg| {
        cfg.slack_app_health = Some(json!({
            "signingSecretFingerprint": slack.signing_secret_fingerprint(),
            "lastAcceptedAt": "2026-12-16T10:00:00.000Z",
        }));
        cfg.microsoft_teams_app_health = Some(json!({
            "fingerprint": teams.fingerprint(),
            "lastSignedInAt": "2026-12-14T10:00:00.000Z",
            "failingSince": "2026-12-16T11:00:00.000Z",
            "lastFailedAt": "2026-12-16T12:00:00.000Z",
            "problem": "secret-expired",
            "errorCode": "AADSTS7000222",
        }));
    })
    .await?;
    let row = apps_row(&fx).await?;
    assert_eq!(row["status"], "failing", "{row}");
    assert_eq!(row["time"], "2026-12-16T11:00:00.000Z");
    assert_eq!(row["workspaceApps"][0]["state"], "working");
    assert_eq!(
        row["workspaceApps"][0]["lastWorkedAt"],
        "2026-12-16T10:00:00.000Z"
    );
    let teams_row = &row["workspaceApps"][1];
    assert_eq!(teams_row["state"], "failing");
    assert_eq!(teams_row["failures"][0]["problem"], "secret-expired");
    assert_eq!(teams_row["failures"][0]["code"], "AADSTS7000222");
    assert_eq!(
        teams_row["failures"][0]["since"],
        "2026-12-16T11:00:00.000Z"
    );
    assert!(!row.to_string().contains("secret\""), "{row}");

    // Signed in again: done, when one last worked.
    configure(&fx, |cfg| {
        cfg.microsoft_teams_app_health = Some(json!({
            "fingerprint": teams.fingerprint(),
            "lastSignedInAt": "2026-12-16T13:00:00.000Z",
        }));
    })
    .await?;
    let row = apps_row(&fx).await?;
    assert_eq!(row["status"], "done", "{row}");
    assert_eq!(row["isFinished"], true);
    assert_eq!(row["time"], "2026-12-16T13:00:00.000Z");

    // Learned with another client secret: not checked yet again.
    configure(&fx, |cfg| {
        cfg.microsoft_teams_app_health = Some(json!({
            "fingerprint": "learned-with-another-secret",
            "lastSignedInAt": "2026-12-16T13:00:00.000Z",
        }));
    })
    .await?;
    assert_eq!(apps_row(&fx).await?["status"], "untested");
    Ok(())
}

/// The server setup checklist's email, and SMS and calls, say where those
/// channels stand, as Settings > Emails says it (#15235; Node's
/// `evaluateEmail` and `evaluateSmsAndCalls` over the channels' statuses):
/// set up and untested, working since it last worked, failing with its
/// failure and since when - also when it failed before it ever worked - and
/// what takes each.
#[tokio::test]
async fn the_setup_checklist_says_where_email_sms_and_calls_stand() -> TestResult {
    let fx = Fixture::new()?;
    let read = || async {
        let reply = fx
            .get("/api/global-config/setup-checklist")
            .by_master()
            .send()
            .await?;
        reply.assert_ok();
        Ok::<Value, Box<dyn std::error::Error>>(reply.json)
    };

    // Set up, and nothing sent yet: untested, with what takes it.
    configure(&fx, |cfg| {
        set_up(cfg);
        cfg.email_sent_through = Some("smtp.oneuptime.test".to_string());
        cfg.server_sending_health = None;
    })
    .await?;
    let checklist = read().await?;
    let email = setup_check(&checklist, "email")?;
    assert_eq!(email["status"], "untested", "{email}");
    assert_eq!(email["isFinished"], false);
    assert_eq!(email["time"], Value::Null);
    assert_eq!(email["sentThrough"], "smtp.oneuptime.test");
    assert_eq!(email["reason"], Value::Null);
    assert_eq!(email["tests"], json!(["email"]));
    assert_eq!(email["channels"][0]["channel"], "email");
    assert_eq!(email["channels"][0]["state"], "untested");
    assert_eq!(email["channels"][0]["sentThrough"], "smtp.oneuptime.test");
    assert!(checklist["openRequired"]
        .as_array()
        .is_some_and(|open| open.iter().any(|id| id == "email")));
    let sms = setup_check(&checklist, "sms-and-calls")?;
    assert_eq!(sms["status"], "untested", "{sms}");
    assert_eq!(sms["tests"], json!(["sms", "call"]));
    assert_eq!(sms["canChoose"], Value::Null);
    assert_eq!(sms["channels"][0]["sentThrough"], "Twilio");
    assert_eq!(sms["channels"][1]["channel"], "call");

    // Email worked; SMS worked and calls fail: email is done since it last
    // worked, and SMS and calls fail with the call's failure.
    configure(&fx, |cfg| {
        set_up(cfg);
        cfg.email_sent_through = Some("smtp.oneuptime.test".to_string());
        cfg.server_sending_health = Some(json!({
            "email": { "lastWorkedAt": "2026-12-16T10:00:00.000Z" },
            "sms": { "lastWorkedAt": "2026-12-16T10:00:00.000Z" },
            "call": {
                "lastWorkedAt": "2026-12-15T10:00:00.000Z",
                "failingSince": "2026-12-16T11:00:00.000Z",
                "lastFailure": "Twilio error 21215: Account not authorized to call this number",
            },
        }));
    })
    .await?;
    let checklist = read().await?;
    let email = setup_check(&checklist, "email")?;
    assert_eq!(email["status"], "done", "{email}");
    assert_eq!(email["isFinished"], true);
    assert_eq!(email["time"], "2026-12-16T10:00:00.000Z");
    assert_eq!(email["channels"][0]["state"], "working");
    assert!(!checklist["openRequired"]
        .as_array()
        .is_some_and(|open| open.iter().any(|id| id == "email")));
    let sms = setup_check(&checklist, "sms-and-calls")?;
    assert_eq!(sms["status"], "failing", "{sms}");
    assert_eq!(sms["time"], "2026-12-16T11:00:00.000Z");
    assert_eq!(sms["sentThrough"], "Twilio");
    assert_eq!(
        sms["reason"],
        "Twilio error 21215: Account not authorized to call this number"
    );
    assert_eq!(sms["channels"][0]["state"], "working");
    assert_eq!(sms["channels"][1]["state"], "failing");
    assert_eq!(sms["canChoose"], Value::Null);

    // Email fails: since when, and why.
    configure(&fx, |cfg| {
        set_up(cfg);
        cfg.server_sending_health = Some(json!({
            "email": {
                "lastWorkedAt": "2026-12-15T10:00:00.000Z",
                "failingSince": "2026-12-16T11:00:00.000Z",
                "lastFailure": "535 5.7.8 Authentication credentials invalid",
            },
        }));
    })
    .await?;
    let checklist = read().await?;
    let email = setup_check(&checklist, "email")?;
    assert_eq!(email["status"], "failing", "{email}");
    assert_eq!(email["time"], "2026-12-16T11:00:00.000Z");
    assert_eq!(
        email["reason"],
        "535 5.7.8 Authentication credentials invalid"
    );
    assert_eq!(email["tests"], json!(["email"]));
    assert!(email.get("isCredentialsRefused").is_none());
    assert!(checklist["openRequired"]
        .as_array()
        .is_some_and(|open| open.iter().any(|id| id == "email")));

    // Refused before it ever sent: failing still, never "not set up".
    configure(&fx, |cfg| {
        set_up(cfg);
        cfg.server_sending_health = Some(json!({
            "email": {
                "failingSince": "2026-12-16T11:00:00.000Z",
                "lastFailure": "connect ECONNREFUSED 10.0.0.5:587",
            },
        }));
    })
    .await?;
    let email = setup_check(&read().await?, "email")?;
    assert_eq!(email["status"], "failing", "{email}");
    assert_eq!(email["reason"], "connect ECONNREFUSED 10.0.0.5:587");
    let sending = fx
        .get("/api/global-config/sending-status")
        .by_master()
        .send()
        .await?;
    assert_eq!(sending.json["channels"][0]["state"], "failing");

    // SMS and calls refused before either ever sent: failing, never "not set up".
    configure(&fx, |cfg| {
        set_up(cfg);
        cfg.server_sending_health = Some(json!({
            "sms": {
                "failingSince": "2026-12-16T11:00:00.000Z",
                "lastFailure": "Twilio error 20003: Authentication Error",
            },
            "call": {
                "failingSince": "2026-12-16T11:05:00.000Z",
                "lastFailure": "Twilio error 20003: Authentication Error",
            },
        }));
    })
    .await?;
    let sms = setup_check(&read().await?, "sms-and-calls")?;
    assert_eq!(sms["status"], "failing", "{sms}");
    assert_eq!(sms["time"], "2026-12-16T11:00:00.000Z");
    assert_eq!(sms["reason"], "Twilio error 20003: Authentication Error");
    assert_eq!(sms["tests"], json!(["sms", "call"]));
    let sending = fx
        .get("/api/global-config/sending-status")
        .by_master()
        .send()
        .await?;
    assert_eq!(sending.json["channels"][1]["state"], "failing");
    assert_eq!(sending.json["channels"][2]["state"], "failing");

    // Its credentials refused at their last check: failing since then, and said so.
    configure(&fx, |cfg| {
        set_up(cfg);
        cfg.server_sending_health = Some(json!({
            "email": {
                "lastWorkedAt": "2026-12-15T10:00:00.000Z",
                "credentialsCheckedAt": "2026-12-16T12:00:00.000Z",
                "credentialsFailingSince": "2026-12-16T09:00:00.000Z",
                "credentialsProblem": "The mail server refused the username and password.",
            },
        }));
    })
    .await?;
    let email = setup_check(&read().await?, "email")?;
    assert_eq!(email["status"], "failing", "{email}");
    assert_eq!(email["isCredentialsRefused"], true);
    assert_eq!(email["time"], "2026-12-16T12:00:00.000Z");
    assert_eq!(
        email["reason"],
        "The mail server refused the username and password."
    );

    // Nothing set up: not set up, with why, and nothing to test. (In memory,
    // as PostgreSQL says it: a set-up problem, and nothing that can send.)
    let no_email = "Nothing is set up under Settings > Emails yet.";
    let no_sms = "No Twilio account or SMS gateway is set up under Settings > Call and SMS.";
    let no_calls = "No Twilio account or call gateway is set up under Settings > Call and SMS.";
    configure(&fx, |cfg| {
        cfg.email_configured = false;
        cfg.email_set_up_problem = Some(no_email.to_string());
        cfg.twilio_configured = false;
        cfg.sms_set_up_problem = Some(no_sms.to_string());
        cfg.call_set_up_problem = Some(no_calls.to_string());
        cfg.email_sent_through = None;
        cfg.server_sending_health = None;
    })
    .await?;
    let checklist = read().await?;
    let email = setup_check(&checklist, "email")?;
    assert_eq!(email["status"], "not-set-up", "{email}");
    assert_eq!(email["reason"], no_email);
    let in_words = |sentence: &str| json!({ "template": sentence, "values": {} });
    assert_eq!(email["reasonWords"], in_words(no_email));
    assert_eq!(email["sentThrough"], Value::Null);
    assert_eq!(email["tests"], json!([]));
    let sms = setup_check(&checklist, "sms-and-calls")?;
    assert_eq!(sms["status"], "not-set-up", "{sms}");
    assert_eq!(sms["tests"], json!([]));
    assert_eq!(sms["canChoose"], "skipped");
    assert_eq!(sms["channels"][0]["setUpProblem"], no_sms);
    assert_eq!(sms["channels"][0]["setUpProblemWords"], in_words(no_sms));
    assert_eq!(sms["channels"][1]["setUpProblemWords"], in_words(no_calls));

    // What is wrong with the environment's variables is said by their names, as it is. Over a
    // database they are read as they are, and the tests set none.
    if crate::ON_POSTGRES {
        return Ok(());
    }
    let variables = "The email settings set by environment variables cannot send: \
                     GLOBAL_EMAIL_FROM_EMAIL is not set: every email needs the address it comes from.";
    configure(&fx, |cfg| {
        cfg.email_set_up_problem = Some(variables.to_string());
    })
    .await?;
    let email = setup_check(&read().await?, "email")?;
    assert_eq!(email["reason"], variables);
    assert!(email.get("reasonWords").is_none(), "{email}");
    assert!(
        email["channels"][0].get("setUpProblemWords").is_none(),
        "{email}"
    );
    Ok(())
}
