//! The file, image and custom-field file routes, the global configuration
//! routes, IP allow-listing, custom field definitions, notification credit,
//! custom domains, domain verification, ACME challenges and GitHub.

use crate::support::*;
use axum::http::StatusCode;
use ou_base_api::ProjectAuthState;
use ou_db_pg::PlanType;
use ou_domain_core::files_settings::{
    CLEAR_SAVED_SIGN_IN_SETTINGS_NEEDS_SSO_REQUIRED_MESSAGE,
    SIGN_OUT_WITHOUT_SSO_NEEDS_SSO_REQUIRED_MESSAGE,
};
use ou_domain_core::{
    CoreDomainConfig, CoreStore, CustomFieldCopier, CustomFieldDefinitionEntry,
    CustomFieldOptionCount, CustomFieldRecordEntry, GlobalConfigState, ServerAlertDestination,
    StoredFileRecord, UserRecord, UserWebAuthnCredential,
};
use serde_json::{json, Value};

const MASTER_ONLY: &str = "Master administrator access is required.";
const SIGN_IN_FIRST: &str = "Authentication required.";

/// The server's products as a fresh installation has them: every one on.
fn every_product_on() -> Value {
    json!({
        "alerts": true,
        "cloud": true,
        "incidents": true,
        "kubernetes": true,
        "monitors": true,
        "network": true,
        "on-call": true,
        "status-pages": true,
    })
}

/// Node opens the server's products to a master admin and to the master API
/// key, which the command line reads them with
/// (`isAuthorizedMasterAdminOrMasterApiKeyMiddleware`), and to nobody else.
#[tokio::test]
async fn the_server_products_are_read_by_a_master_admin_or_the_master_api_key() -> TestResult {
    let fx = Fixture::new()?;
    let uri = "/api/global-config/server-products";
    for call in [fx.get(uri).as_master(), fx.get(uri).as_master_api_key()] {
        let reply = call.send().await?;
        reply.assert_ok();
        assert_eq!(reply.json, json!({ "products": every_product_on() }));
    }

    fx.get(uri)
        .send()
        .await?
        .assert_error(StatusCode::UNAUTHORIZED, SIGN_IN_FIRST);
    for call in [
        fx.get(uri).as_owner(),
        fx.get(uri).as_member(),
        fx.get(uri).as_outsider(),
        fx.get(uri).as_api_key(),
        fx.get(uri).as_read_only_mcp(),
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
        fx.get("/api/global-config/vars").as_member(),
        fx.get("/api/global-config/vars").as_master(),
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
        })
    );
    Ok(())
}

/// Projects choose the voice of their calls only on a self-hosted server
/// whose master admin let them (`ProjectCallVoice.areOffered`): never on
/// OneUptime Cloud, where billing is on.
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

    let reply = fx.get(&custom_field_file(FILE)).as_owner().send().await?;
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
        .as_owner()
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
/// or split the header. A name is cut at 100 characters, and a file with
/// none is "download".
#[tokio::test]
async fn a_files_name_is_sent_safely_and_whole() -> TestResult {
    let fx = Fixture::new()?;
    fx.store
        .insert_custom_field_record(incident_holding(&[FILE]));
    let long = format!("{}.png", "a".repeat(120));
    let cut = "a".repeat(100);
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
            format!("attachment; filename=\"{cut}\"; filename*=UTF-8''{cut}"),
        ),
    ] {
        fx.store.insert_file(public_file(FILE, &name, "application/pdf"));
        let reply = fx.get(&custom_field_file(FILE)).as_owner().send().await?;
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
        fx.get(&uri).as_master(),
        fx.get(&uri).as_owner(),
        fx.get(&uri).as_member(),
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
        fx.get(&uri).as_master_api_key(),
        fx.get(&uri).as_api_key(),
        fx.get(&uri).as_read_only_mcp(),
    ] {
        call.send()
            .await?
            .assert_error(StatusCode::NOT_FOUND, FILE_NOT_FOUND);
    }
    Ok(())
}

/// Of the people signed in, a private image opens for its uploader, a
/// master admin, and a member of its project who may read a record that
/// shows it; everybody else - and anybody whose session cannot be read - is
/// answered as for an image that does not exist.
#[tokio::test]
async fn a_private_image_opens_for_its_uploader_and_the_readers_of_a_record_showing_it(
) -> TestResult {
    let fx = Fixture::new()?;
    let mut unshown = private_image(FILE);
    unshown.readable_record_project_ids.clear();
    fx.store.insert_file(unshown);
    let uri = image_by_token(FILE);

    fx.get(&uri).as_owner().send().await?.assert_ok();
    fx.get(&uri).bearer(&fx.owner).send().await?.assert_ok();
    fx.get(&uri).as_master().send().await?.assert_ok();
    for call in [
        fx.get(&uri),
        fx.get(&uri).as_member(),
        fx.get(&uri).as_outsider(),
        fx.get(&uri).bearer("not-a-session"),
        fx.get(&uri).bearer(&fx.member).project(UNKNOWN_PROJECT),
    ] {
        call.send()
            .await?
            .assert_error(StatusCode::NOT_FOUND, FILE_NOT_FOUND);
    }

    // Shown in a record of its project, it opens for that project's members,
    // and only through that project.
    fx.store.insert_file(private_image(FILE));
    fx.get(&uri).as_member().send().await?.assert_ok();
    for call in [
        fx.get(&uri).bearer(&fx.member),
        fx.get(&uri).bearer(&fx.member).project(OTHER_PROJECT),
        fx.get(&uri).as_outsider(),
    ] {
        call.send()
            .await?
            .assert_error(StatusCode::NOT_FOUND, FILE_NOT_FOUND);
    }

    // A record of another project showing it opens nothing.
    let mut elsewhere = private_image(FILE);
    elsewhere.readable_record_project_ids = vec![OTHER_PROJECT.to_string()];
    fx.store.insert_file(elsewhere);
    fx.get(&uri)
        .as_member()
        .send()
        .await?
        .assert_error(StatusCode::NOT_FOUND, FILE_NOT_FOUND);
    Ok(())
}

const DESTINATIONS: &str = "/api/global-config/server-alerts/destinations";
const SLACK_HOOK: &str = "https://hooks.slack.com/services/T0/B0/XXXX";

fn destination(id: &str, kind: &str, target: &str) -> ServerAlertDestination {
    ServerAlertDestination {
        id: id.to_string(),
        kind: kind.to_string(),
        target: target.to_string(),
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
        .as_master()
        .json(json!({ "kind": "slack", "target": SLACK_HOOK }))
        .send()
        .await?;
    reply.assert_ok();
    let id = reply.json["destination"]["id"]
        .as_str()
        .ok_or("no destination id")?
        .to_string();
    let row = json!({ "id": id, "kind": "slack", "target": "https://hooks.slack.com/•••" });
    assert_eq!(reply.json, json!({ "destination": row }));
    assert_eq!(
        destinations(&fx).await?,
        vec![destination(&id, "slack", SLACK_HOOK)]
    );

    let reply = fx.get(DESTINATIONS).as_master().send().await?;
    reply.assert_ok();
    assert_eq!(reply.json, json!({ "destinations": [row] }));
    Ok(())
}

/// What a row keeps of each address, as Node's `WebhookAddressMask` tests
/// have it: an address with nothing past its port is kept whole, a default
/// port and the case of the scheme and host as a browser reads them; one
/// that is not a web address with a readable host is the mask alone; and
/// nothing is nothing. PagerDuty and Opsgenie show the events address they
/// are sent to, a project on this server its id
/// (`ServerAlertDestinationsUtil.getTarget`).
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
        ("projectOnThisServer", PROJECT, PROJECT),
    ];
    let seeded: Vec<ServerAlertDestination> = cases
        .iter()
        .enumerate()
        .map(|(i, (kind, target, _))| destination(&format!("d{i}"), kind, target))
        .collect();
    configure(&fx, |cfg| cfg.server_alert_destinations = seeded.clone()).await?;

    let reply = fx.get(DESTINATIONS).as_master().send().await?;
    reply.assert_ok();
    let rows: Vec<Value> = cases
        .iter()
        .enumerate()
        .map(
            |(i, (kind, _, shown))| json!({ "id": format!("d{i}"), "kind": kind, "target": shown }),
        )
        .collect();
    assert_eq!(reply.json, json!({ "destinations": rows }));
    assert_eq!(destinations(&fx).await?, seeded);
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
        .as_master()
        .send()
        .await?
        .assert_error(
            StatusCode::BAD_REQUEST,
            SIGN_OUT_WITHOUT_SSO_NEEDS_SSO_REQUIRED_MESSAGE,
        );
    fx.post(CLEAR_SIGN_IN)
        .as_master()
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
/// master admins who signed in without it, and clears what everybody but
/// master admins saved to sign in with: password, authenticator app,
/// backup codes and security keys. Somebody with nothing saved is left
/// alone, and so is every master admin.
#[tokio::test]
async fn once_sso_is_required_everybody_but_master_admins_is_signed_out_and_cleared() -> TestResult
{
    let fx = Fixture::new()?;
    configure(&fx, |cfg| cfg.require_sso_for_login = true).await?;
    let mut owner = user(&fx, OWNER).await?;
    owner.password_hash = Some("scrypt-hash".to_string());
    owner.password_salt = Some("salt".to_string());
    owner.enable_two_factor_auth = true;
    owner.totp_secret = Some("JBSWY3DPEHPK3PXP".to_string());
    owner.backup_code_hashes = vec!["backup-code-hash".to_string()];
    owner.webauthn_credentials = vec![UserWebAuthnCredential {
        id: "credential-1".to_string(),
        name: "Security key".to_string(),
        created_at_ms: fx.now_ms(),
    }];
    owner.sessions_without_sso = 3;
    fx.store.upsert_user(owner).await?;
    let mut outsider = user(&fx, OUTSIDER).await?;
    outsider.has_local_sign_in = false;
    outsider.sessions_without_sso = 0;
    fx.store.upsert_user(outsider.clone()).await?;
    let mut master = user(&fx, MASTER).await?;
    master.password_hash = Some("master-hash".to_string());
    master.sessions_without_sso = 2;
    fx.store.upsert_user(master.clone()).await?;

    let reply = fx.post(END_SESSIONS).as_master().send().await?;
    reply.assert_ok();
    assert_eq!(reply.json, json!({ "endedSessionCount": 4 }));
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

    let reply = fx.post(CLEAR_SIGN_IN).as_master().send().await?;
    reply.assert_ok();
    assert_eq!(reply.json, json!({ "clearedUserCount": 2 }));
    let owner = user(&fx, OWNER).await?;
    assert_eq!(
        (
            owner.has_local_sign_in,
            owner.password_hash,
            owner.password_salt,
            owner.enable_two_factor_auth,
            owner.totp_secret,
            owner.backup_code_hashes.len(),
            owner.webauthn_credentials.len(),
        ),
        (false, None, None, false, None, 0, 0)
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
        fx.get(&format!("/api/file/image/{FILE}")).as_master(),
        fx.get(&format!("/api/file/image/{FILE}")).as_owner(),
    ] {
        call.send()
            .await?
            .assert_error(StatusCode::NOT_FOUND, FILE_NOT_FOUND);
    }
    let reply = fx
        .get(&format!("/api/file/image/access-token/%20token-{FILE}%20"))
        .as_owner()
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
        fx.get(&uri).as_owner(),
        fx.get(&uri).as_member(),
        fx.get(&uri).bearer(&fx.member),
        fx.get(&uri).as_master(),
        fx.get(&uri).as_api_key(),
        fx.get(&uri).as_read_only_api_key(),
        fx.get(&uri).as_read_only_mcp(),
        fx.get(&format!(
            "/api/custom-field-file/{}/incident/{}/{}",
            PROJECT.to_uppercase(),
            RECORD.to_uppercase(),
            FILE.to_uppercase()
        ))
        .as_owner(),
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
/// fields they may not read, a file no file field of the record holds, and
/// a file of another project - or of none - whatever the record says.
#[tokio::test]
async fn a_custom_fields_file_is_not_found_for_anybody_who_may_not_read_it() -> TestResult {
    let fx = Fixture::new()?;
    let held = [FILE, OTHER_FILE, RECORD];
    fx.store.insert_custom_field_record(incident_holding(&held));
    fx.store
        .insert_file(public_file(FILE, "contract.pdf", "application/pdf"));
    let mut elsewhere = public_file(OTHER_FILE, "other.pdf", "application/pdf");
    elsewhere.project_id = Some(OTHER_PROJECT.to_string());
    fx.store.insert_file(elsewhere);
    let mut nowhere = public_file(RECORD, "orphan.pdf", "application/pdf");
    nowhere.project_id = None;
    fx.store.insert_file(nowhere);
    let held_elsewhere = format!("/api/custom-field-file/{OTHER_PROJECT}/incident/{RECORD}/{FILE}");
    let missing_record = "1c000000-0000-4000-8000-000000000099";
    for call in [
        fx.get(&format!(
            "/api/custom-field-file/{PROJECT}/ticket/{RECORD}/{FILE}"
        ))
        .as_owner(),
        fx.get(&format!(
            "/api/custom-field-file/not-a-project/incident/{RECORD}/{FILE}"
        ))
        .as_owner(),
        fx.get(&format!(
            "/api/custom-field-file/{PROJECT}/incident/not-a-record/{FILE}"
        ))
        .as_owner(),
        fx.get(&format!(
            "/api/custom-field-file/{PROJECT}/incident/{RECORD}/not-a-file"
        ))
        .as_owner(),
        fx.get(&custom_field_file(FILE)),
        fx.get(&custom_field_file(FILE)).bearer("not-a-session"),
        fx.get(&custom_field_file(FILE)).as_outsider(),
        fx.get(&held_elsewhere).as_member(),
        fx.get(&format!(
            "/api/custom-field-file/{UNKNOWN_PROJECT}/incident/{RECORD}/{FILE}"
        ))
        .as_owner(),
        fx.get(&format!(
            "/api/custom-field-file/{PROJECT}/alert/{RECORD}/{FILE}"
        ))
        .as_owner(),
        fx.get(&format!(
            "/api/custom-field-file/{PROJECT}/incident/{missing_record}/{FILE}"
        ))
        .as_owner(),
        fx.get(&custom_field_file("f1000000-0000-4000-8000-000000000099"))
            .as_owner(),
        fx.get(&custom_field_file(OTHER_FILE)).as_owner(),
        fx.get(&custom_field_file(RECORD)).as_owner(),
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
        .as_owner()
        .send()
        .await?
        .assert_error(StatusCode::NOT_FOUND, FILE_NOT_FOUND);

    // A record its readers are named on opens for them and master admins.
    let mut restricted = incident_holding(&[FILE]);
    restricted.allowed_reader_user_ids = Some(vec![OWNER.to_uppercase()]);
    fx.store.insert_custom_field_record(restricted);
    fx.get(&custom_field_file(FILE))
        .as_owner()
        .send()
        .await?
        .assert_ok();
    fx.get(&custom_field_file(FILE))
        .as_master()
        .send()
        .await?
        .assert_ok();
    for call in [
        fx.get(&custom_field_file(FILE)).as_member(),
        fx.get(&custom_field_file(FILE)).as_api_key(),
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
    ("GET", "/api/global-config/license"),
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
        let reply = request(&fx, method, uri).send().await?;
        assert_refused(&reply, StatusCode::UNAUTHORIZED, SIGN_IN_FIRST, &route);
        let reply = request(&fx, method, uri).as_master_api_key().send().await?;
        assert_refused(
            &reply,
            StatusCode::UNAUTHORIZED,
            ACCESS_TOKEN_REQUIRED,
            &route,
        );
        for call in [
            request(&fx, method, uri).as_owner(),
            request(&fx, method, uri).as_member(),
            request(&fx, method, uri).as_outsider(),
            request(&fx, method, uri).as_api_key(),
            request(&fx, method, uri).as_read_only_mcp(),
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
    for call in [fx.get(uri).as_master(), fx.get(uri).as_master_api_key()] {
        let reply = call.send().await?;
        reply.assert_ok();
        assert_eq!(reply.json, json!({ "hidden": false, "choices": {} }));
    }
    fx.get(uri)
        .send()
        .await?
        .assert_error(StatusCode::UNAUTHORIZED, SIGN_IN_FIRST);
    for call in [fx.get(uri).as_owner(), fx.get(uri).as_api_key()] {
        call.send()
            .await?
            .assert_error(StatusCode::UNPROCESSABLE_ENTITY, MASTER_ONLY);
    }
    Ok(())
}

/// A master admin makes a choice for a step of the checklist, and hides
/// it; both are kept, and the checklist reads them back.
#[tokio::test]
async fn a_master_admin_makes_setup_choices_and_hides_the_checklist() -> TestResult {
    let fx = Fixture::new()?;
    let choice = "/api/global-config/setup-checklist/choice";
    let reply = fx
        .post(choice)
        .as_master()
        .json(json!({ "step": "backups", "choice": "backed-up" }))
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(reply.json, json!({ "choices": { "backups": "backed-up" } }));
    let reply = fx
        .post(choice)
        .as_master()
        .json(json!({ "step": "email", "choice": "email-and-push-only" }))
        .send()
        .await?;
    let both = json!({ "backups": "backed-up", "email": "email-and-push-only" });
    assert_eq!(reply.json, json!({ "choices": both }));
    for (body, message) in [
        (json!({ "choice": "backed-up" }), "step is required."),
        (
            json!({ "step": "  ", "choice": "backed-up" }),
            "step is required.",
        ),
        (
            json!({ "step": 7, "choice": "backed-up" }),
            "step is required.",
        ),
        (json!({ "step": "backups" }), "choice is required."),
        (
            json!({ "step": "backups", "choice": null }),
            "choice is required.",
        ),
    ] {
        fx.post(choice)
            .as_master()
            .json(body)
            .send()
            .await?
            .assert_error(StatusCode::BAD_REQUEST, message);
    }

    let hide = "/api/global-config/setup-checklist/hide";
    let reply = fx.post(hide).as_master().send().await?;
    reply.assert_ok();
    assert_eq!(reply.json, json!({ "hidden": true }));
    let cfg = fx.store.get_global_config().await?;
    assert!(cfg.setup_checklist_hidden);
    assert_eq!(serde_json::to_value(&cfg.setup_checklist_choices)?, both);
    let reply = fx
        .get("/api/global-config/setup-checklist")
        .as_master()
        .send()
        .await?;
    assert_eq!(reply.json, json!({ "hidden": true, "choices": both }));
    let reply = fx
        .post(hide)
        .as_master()
        .json(json!({ "hidden": false }))
        .send()
        .await?;
    assert_eq!(reply.json, json!({ "hidden": false }));
    assert!(!fx.store.get_global_config().await?.setup_checklist_hidden);
    Ok(())
}

/// Whether the server's email and Twilio are set up, as the sending
/// status, the channel status and the environment pages tell a master
/// admin, and the email log as it is kept.
#[tokio::test]
async fn a_master_admin_reads_whether_email_and_twilio_are_set_up() -> TestResult {
    let fx = Fixture::new()?;
    let expect = |uri: &'static str, body: Value| (uri, body);
    let set_up = [
        expect(
            "/api/global-config/sending-status",
            json!({ "emailConfigured": true, "twilioConfigured": true }),
        ),
        expect(
            "/api/global-config/messaging-channel-status",
            json!({ "email": true, "sms": true, "call": true }),
        ),
        expect(
            "/api/global-config/twilio-environment",
            json!({ "configured": true }),
        ),
        expect(
            "/api/global-config/email-environment",
            json!({ "configured": true }),
        ),
        expect("/api/global-config/email-log", json!({ "logs": [] })),
    ];
    for (uri, body) in set_up {
        let reply = fx.get(uri).as_master().send().await?;
        reply.assert_ok();
        assert_eq!(reply.json, body, "{uri}");
    }

    let log = json!({ "to": "ops@acme.test", "status": "Sent" });
    configure(&fx, |cfg| {
        cfg.email_configured = false;
        cfg.twilio_configured = false;
        cfg.email_logs = vec![log.clone()];
    })
    .await?;
    let not_set_up = [
        expect(
            "/api/global-config/sending-status",
            json!({ "emailConfigured": false, "twilioConfigured": false }),
        ),
        expect(
            "/api/global-config/messaging-channel-status",
            json!({ "email": false, "sms": false, "call": false }),
        ),
        expect(
            "/api/global-config/twilio-environment",
            json!({ "configured": false }),
        ),
        expect(
            "/api/global-config/email-environment",
            json!({ "configured": false }),
        ),
        expect("/api/global-config/email-log", json!({ "logs": [log] })),
    ];
    for (uri, body) in not_set_up {
        let reply = fx.get(uri).as_master().send().await?;
        assert_eq!(reply.json, body, "{uri}");
    }
    Ok(())
}

/// What the Require SSO card counts: the sessions signed in without SSO,
/// and the people other than master admins who still have a password or
/// other local sign-in saved.
#[tokio::test]
async fn the_require_sso_card_counts_sessions_and_saved_sign_in_settings() -> TestResult {
    let fx = Fixture::new()?;
    let sessions = "/api/global-config/sessions-without-sso";
    let saved = "/api/global-config/saved-sign-in-settings";
    let reply = fx.get(sessions).as_master().send().await?;
    reply.assert_ok();
    assert_eq!(reply.json, json!({ "sessionCount": 4 }));
    let reply = fx.get(saved).as_master().send().await?;
    reply.assert_ok();
    assert_eq!(reply.json, json!({ "clearableUserCount": 3 }));

    let mut owner = user(&fx, OWNER).await?;
    owner.has_local_sign_in = false;
    owner.password_hash = Some("scrypt-hash".to_string());
    owner.sessions_without_sso = 5;
    fx.store.upsert_user(owner).await?;
    let mut outsider = user(&fx, OUTSIDER).await?;
    outsider.has_local_sign_in = false;
    outsider.sessions_without_sso = 0;
    fx.store.upsert_user(outsider).await?;
    let reply = fx.get(sessions).as_master().send().await?;
    assert_eq!(reply.json, json!({ "sessionCount": 7 }));
    let reply = fx.get(saved).as_master().send().await?;
    assert_eq!(reply.json, json!({ "clearableUserCount": 2 }));
    Ok(())
}

/// How many projects keep resolved incidents or alerts a server maximum
/// would clean up, out of all projects.
#[tokio::test]
async fn a_master_admin_counts_the_projects_a_retention_maximum_reaches() -> TestResult {
    let fx = Fixture::new()?;
    let uri = "/api/global-config/resolved-record-retention/projects-reached";
    let reply = fx.get(uri).as_master().send().await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({ "projectsReached": 0, "totalProjects": 2 })
    );
    let mut acme = fx.store.get_project(PROJECT).await?.ok_or("no project")?;
    acme.retention.eligible_incidents = 3;
    fx.store.upsert_project(acme).await?;
    let reply = fx.get(uri).as_master().send().await?;
    assert_eq!(
        reply.json,
        json!({ "projectsReached": 1, "totalProjects": 2 })
    );
    let mut other = fx
        .store
        .get_project(OTHER_PROJECT)
        .await?
        .ok_or("no project")?;
    other.retention.eligible_alerts = 1;
    fx.store.upsert_project(other).await?;
    let reply = fx.get(uri).as_master().send().await?;
    assert_eq!(
        reply.json,
        json!({ "projectsReached": 2, "totalProjects": 2 })
    );
    Ok(())
}

/// What a master admin is told of this installation's version and edition.
#[tokio::test]
async fn a_master_admin_reads_the_version_and_the_edition() -> TestResult {
    let fx = Fixture::new()?;
    let reply = fx
        .get("/api/global-config/update-status")
        .as_master()
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({ "currentVersion": "18.7.0", "upToDate": true })
    );
    let license = "/api/global-config/license";
    let reply = fx.get(license).as_master().send().await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({ "edition": "Enterprise", "active": true })
    );
    fx.resolver.set_enterprise_edition(false);
    let reply = fx.get(license).as_master().send().await?;
    assert_eq!(
        reply.json,
        json!({ "edition": "Community", "active": true })
    );
    Ok(())
}

/// Trying the call and SMS gateway takes a number to try it on.
#[tokio::test]
async fn trying_the_call_and_sms_gateway_takes_a_number() -> TestResult {
    let fx = Fixture::new()?;
    let uri = "/api/global-config/call-and-sms-gateway/test";
    let reply = fx
        .post(uri)
        .as_master()
        .json(json!({ "to": "+15551230100" }))
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(reply.json, json!({ "ok": true, "to": "+15551230100" }));
    for body in [
        json!({}),
        json!({ "to": "  " }),
        json!({ "to": 15551230100_u64 }),
    ] {
        fx.post(uri)
            .as_master()
            .json(body)
            .send()
            .await?
            .assert_error(
                StatusCode::BAD_REQUEST,
                "Destination phone number 'to' is required.",
            );
    }
    Ok(())
}

/// The Outage Notifications card counts the destinations, and a test goes
/// to each of them.
#[tokio::test]
async fn the_outage_notifications_card_counts_and_tests_the_destinations() -> TestResult {
    let fx = Fixture::new()?;
    let alerts = "/api/global-config/server-alerts";
    let test = "/api/global-config/server-alerts/test";
    let reply = fx.get(alerts).as_master().send().await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({ "destinationCount": 0, "enabled": false })
    );
    let reply = fx.post(test).as_master().send().await?;
    reply.assert_ok();
    assert_eq!(reply.json, json!({ "sent": true, "deliveredCount": 0 }));

    configure(&fx, |cfg| {
        cfg.server_alert_destinations = vec![
            destination("d1", "slack", SLACK_HOOK),
            destination("d2", "webhook", "https://alerts.example.com/in"),
        ];
    })
    .await?;
    let reply = fx.get(alerts).as_master().send().await?;
    assert_eq!(
        reply.json,
        json!({ "destinationCount": 2, "enabled": true })
    );
    let reply = fx.post(test).as_master().send().await?;
    assert_eq!(reply.json, json!({ "sent": true, "deliveredCount": 2 }));
    Ok(())
}

/// A destination is added with its kind and where it goes, and removed or
/// sent a test by its id.
#[tokio::test]
async fn an_alert_destination_is_added_with_a_target_and_removed_or_tested_by_id() -> TestResult {
    let fx = Fixture::new()?;
    for (body, message) in [
        (json!({ "target": SLACK_HOOK }), "kind is required."),
        (
            json!({ "kind": 3, "target": SLACK_HOOK }),
            "kind is required.",
        ),
        (json!({ "kind": "slack" }), "target is required."),
        (
            json!({ "kind": "slack", "target": " " }),
            "target is required.",
        ),
    ] {
        fx.post(DESTINATIONS)
            .as_master()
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
    for uri in [remove, test] {
        for body in [json!({}), json!({ "id": 1 })] {
            fx.post(uri)
                .as_master()
                .json(body)
                .send()
                .await?
                .assert_error(StatusCode::BAD_REQUEST, "id is required.");
        }
    }
    fx.post(test)
        .as_master()
        .json(json!({ "id": "d9" }))
        .send()
        .await?
        .assert_error(StatusCode::NOT_FOUND, "Server alert destination not found.");
    let reply = fx
        .post(test)
        .as_master()
        .json(json!({ "id": "d2" }))
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(reply.json, json!({ "sent": true, "id": "d2" }));

    let reply = fx
        .post(remove)
        .as_master()
        .json(json!({ "id": "d9" }))
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(reply.json, json!({ "removed": false, "id": "d9" }));
    let reply = fx
        .post(remove)
        .as_master()
        .json(json!({ "id": "d1" }))
        .send()
        .await?;
    assert_eq!(reply.json, json!({ "removed": true, "id": "d1" }));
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

/// A master admin turns the server's products on and off: only true or
/// false is taken, and the products as they now stand are answered.
#[tokio::test]
async fn a_master_admin_switches_the_servers_products() -> TestResult {
    let fx = Fixture::new()?;
    let uri = "/api/global-config/server-products";
    let reply = fx
        .post(uri)
        .as_master()
        .json(json!({ "products": { "network": false, "kubernetes": "off", "ai": true } }))
        .send()
        .await?;
    reply.assert_ok();
    let mut products = every_product_on();
    products["network"] = json!(false);
    products["ai"] = json!(true);
    assert_eq!(reply.json, json!({ "products": products }));
    assert_eq!(
        serde_json::to_value(fx.store.get_global_config().await?.server_products)?,
        products
    );
    let reply = fx.get(uri).as_master().send().await?;
    assert_eq!(reply.json, json!({ "products": products }));

    for body in [json!({}), json!({ "products": ["network"] })] {
        fx.post(uri)
            .as_master()
            .json(body)
            .send()
            .await?
            .assert_error(StatusCode::BAD_REQUEST, "products object is required.");
    }
    Ok(())
}

/// The master API key is shown once, when it is made, and never again: the
/// server keeps a hash of it and its last four characters, and no cache may
/// keep the answer. Making another replaces it.
#[tokio::test]
async fn the_master_api_key_is_shown_once_and_kept_as_a_hash() -> TestResult {
    let fx = Fixture::new()?;
    let uri = "/api/global-config/master-api-key";
    let reply = fx.get(uri).as_master().send().await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({ "configured": false, "apiKeyHint": null })
    );

    let reply = fx.post(uri).as_master().send().await?;
    reply.assert_ok();
    assert_eq!(reply.header("cache-control"), Some("no-store"));
    let key = reply.json["apiKey"].as_str().ok_or("no key")?.to_string();
    uuid::Uuid::parse_str(&key)?;
    let hint = key[key.len() - 4..].to_string();
    assert_eq!(reply.json, json!({ "apiKey": key, "apiKeyHint": hint }));
    let cfg = fx.store.get_global_config().await?;
    let hash = cfg.master_api_key_hash.ok_or("no hash")?;
    assert_eq!(hash.len(), 64);
    assert!(!hash.contains(&key));
    assert_eq!(cfg.master_api_key_hint.as_deref(), Some(hint.as_str()));
    let reply = fx.get(uri).as_master().send().await?;
    assert_eq!(
        reply.json,
        json!({ "configured": true, "apiKeyHint": hint })
    );

    let reply = fx.post(uri).as_master().send().await?;
    let second = reply.json["apiKey"].as_str().ok_or("no key")?;
    assert_ne!(second, key);
    assert_ne!(
        fx.store.get_global_config().await?.master_api_key_hash,
        Some(hash)
    );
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

/// The custom field tables whose fields tell how often each option is used.
const OPTION_USAGE_TABLES: [&str; 11] = [
    "/incident-custom-field",
    "/alert-custom-field",
    "/monitor-custom-field",
    "/scheduled-maintenance-custom-field",
    "/status-page-custom-field",
    "/on-call-duty-policy-custom-field",
    "/service-custom-field",
    "/inventory-item-custom-field",
    "/team-custom-field",
    "/team-member-custom-field",
    "/security-case-custom-field",
];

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

/// How many records hold each option of a field, and which fields of other
/// resources copy it, asked with GET or POST by whoever may open the
/// field's project - read-only credentials too - and never cached (Node's
/// `CustomFieldDefinitionAPI`).
#[tokio::test]
async fn a_fields_option_usage_is_read_by_whoever_may_open_its_project() -> TestResult {
    let fx = Fixture::new()?;
    let usage = json!({
        "values": [{ "value": "High", "count": 3 }, { "value": "Low", "count": 0 }],
        "copiedBy": [{ "resource": "Alert", "fieldName": "Priority" }],
    });
    for table_path in OPTION_USAGE_TABLES {
        fx.store
            .insert_custom_field_definition(definition(table_path, PROJECT));
        let uri = option_usage(table_path, FIELD);
        for call in [fx.get(&uri).as_owner(), fx.post(&uri).as_member()] {
            let reply = call.send().await?;
            reply.assert_ok();
            assert_eq!(reply.json, usage, "{uri}");
            assert_eq!(
                reply.header("cache-control"),
                Some("no-store, no-cache, must-revalidate")
            );
        }
    }
    let uri = option_usage("/incident-custom-field", &FIELD.to_uppercase());
    for call in [
        fx.get(&uri).as_master(),
        fx.get(&uri).as_master_api_key().project(PROJECT),
        fx.get(&uri).as_api_key(),
        fx.get(&uri).as_read_only_api_key(),
        fx.get(&uri).as_read_only_mcp(),
    ] {
        let reply = call.send().await?;
        reply.assert_ok();
        assert_eq!(reply.json, usage);
    }
    Ok(())
}

/// A field's option usage takes a field id and a project, is refused to
/// whoever may not open the project, and is not found for a field of
/// another project or of another table.
#[tokio::test]
async fn a_fields_option_usage_is_kept_to_its_own_project_and_table() -> TestResult {
    let fx = Fixture::new()?;
    fx.store
        .insert_custom_field_definition(definition("/incident-custom-field", PROJECT));
    let uri = option_usage("/incident-custom-field", FIELD);
    fx.get(&option_usage("/incident-custom-field", "not-a-field"))
        .as_owner()
        .send()
        .await?
        .assert_error(
            StatusCode::BAD_REQUEST,
            "Invalid custom field definition ID.",
        );
    fx.get(&uri)
        .send()
        .await?
        .assert_error(StatusCode::UNAUTHORIZED, SIGN_IN_FIRST);
    fx.get(&uri)
        .bearer(&fx.owner)
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, "Project ID is required.");
    fx.get(&uri).as_outsider().send().await?.assert_error(
        StatusCode::UNPROCESSABLE_ENTITY,
        "You do not have access to this project.",
    );
    let not_found = "Custom field definition not found.";
    for call in [
        fx.get(&option_usage("/alert-custom-field", FIELD))
            .as_owner(),
        fx.get(&option_usage(
            "/incident-custom-field",
            "cf000000-0000-4000-8000-000000000099",
        ))
        .as_owner(),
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

/// The owner of a project, or somebody who manages its billing, adds
/// between 20 and 1000 to its SMS and call balance, signed in themselves;
/// a number or a numeric string is taken, for the project the request
/// names or the one in its body.
#[tokio::test]
async fn a_projects_owner_recharges_its_sms_and_call_balance() -> TestResult {
    let fx = Fixture::new()?;
    let reply = fx
        .post(RECHARGE)
        .as_owner()
        .json(json!({ "amount": 25 }))
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({ "recharged": true, "amount": 25.0, "balanceInCents": 7500 })
    );
    let reply = fx
        .post(RECHARGE)
        .bearer(&fx.owner)
        .json(json!({ "amount": " 1000 ", "projectId": PROJECT }))
        .send()
        .await?;
    assert_eq!(
        reply.json,
        json!({ "recharged": true, "amount": 1000.0, "balanceInCents": 107500 })
    );
    grant(&fx.resolver, MEMBER, PROJECT, &["ManageProjectBilling"]);
    let reply = fx
        .post(RECHARGE)
        .as_member()
        .json(json!({ "amount": 20.5 }))
        .send()
        .await?;
    assert_eq!(
        reply.json,
        json!({ "recharged": true, "amount": 20.5, "balanceInCents": 109550 })
    );
    let reply = fx
        .post(RECHARGE)
        .as_master()
        .json(json!({ "amount": 30, "projectId": OTHER_PROJECT }))
        .send()
        .await?;
    assert_eq!(
        reply.json,
        json!({ "recharged": true, "amount": 30.0, "balanceInCents": 8000 })
    );
    assert_eq!(balance(&fx, PROJECT).await?, 109550);
    Ok(())
}

/// A recharge is refused to anybody but a signed-in person who may manage
/// the project's billing, for an amount that is not a number from 20 to
/// 1000, and for a project that is not named or not there. The balance
/// stays as it was.
#[tokio::test]
async fn a_recharge_is_refused_to_anybody_else_and_for_any_other_amount() -> TestResult {
    let fx = Fixture::new()?;
    let fifty = json!({ "amount": 50 });
    for (call, status, message) in [
        (
            fx.post(RECHARGE).json(fifty.clone()),
            StatusCode::UNAUTHORIZED,
            SIGN_IN_FIRST,
        ),
        (
            fx.post(RECHARGE).as_api_key().json(fifty.clone()),
            StatusCode::UNPROCESSABLE_ENTITY,
            "This endpoint requires a signed-in user session and cannot be called with an API key.",
        ),
        (
            fx.post(RECHARGE).as_read_only_mcp().json(fifty.clone()),
            StatusCode::UNPROCESSABLE_ENTITY,
            "This credential is read-only and cannot perform write operations.",
        ),
        (
            fx.post(RECHARGE).as_member().json(fifty.clone()),
            StatusCode::BAD_REQUEST,
            NO_RECHARGE_PERMISSION,
        ),
        (
            fx.post(RECHARGE).as_outsider().json(fifty.clone()),
            StatusCode::BAD_REQUEST,
            NO_RECHARGE_PERMISSION,
        ),
        (
            fx.post(RECHARGE)
                .as_owner()
                .json(json!({ "amount": 50, "projectId": OTHER_PROJECT })),
            StatusCode::BAD_REQUEST,
            NO_RECHARGE_PERMISSION,
        ),
        (
            fx.post(RECHARGE).bearer(&fx.owner).json(fifty.clone()),
            StatusCode::BAD_REQUEST,
            "Invalid projectId",
        ),
        (
            fx.post(RECHARGE)
                .as_owner()
                .json(json!({ "amount": 50, "projectId": "not-a-project" })),
            StatusCode::BAD_REQUEST,
            "Invalid projectId",
        ),
        (
            fx.post(RECHARGE)
                .as_master()
                .json(json!({ "amount": 50, "projectId": UNKNOWN_PROJECT })),
            StatusCode::NOT_FOUND,
            "Project not found.",
        ),
        (
            fx.post(RECHARGE).as_owner().raw(b"[50]"),
            StatusCode::BAD_REQUEST,
            "Request body must be a JSON object.",
        ),
    ] {
        call.send().await?.assert_error(status, message);
    }
    for (amount, message) in [
        (json!(null), "Invalid amount"),
        (json!("fifty"), "Invalid amount"),
        (json!(true), "Invalid amount"),
        (json!(0), "Invalid amount"),
        (json!(-25), "Invalid amount"),
        (json!(1000.01), "Amount cannot be greater than 1000"),
        (json!("19.99"), "Amount cannot be less than 20"),
    ] {
        fx.post(RECHARGE)
            .as_owner()
            .json(json!({ "amount": amount }))
            .send()
            .await?
            .assert_error(StatusCode::BAD_REQUEST, message);
    }
    assert_eq!(balance(&fx, PROJECT).await?, 5000);
    assert_eq!(balance(&fx, OTHER_PROJECT).await?, 5000);
    Ok(())
}

/// What Auto Recharge of a project's SMS and call balance would do now -
/// Off, Ready or Failed, anything else read as Off - for any signed-in
/// member of the project.
#[tokio::test]
async fn a_projects_members_read_what_auto_recharge_would_do() -> TestResult {
    let fx = Fixture::new()?;
    let uri = "/api/notification/auto-recharge-state";
    for call in [fx.get(uri).as_member(), fx.get(uri).as_master()] {
        let reply = call.send().await?;
        reply.assert_ok();
        assert_eq!(reply.json, json!({ "state": "Ready" }));
    }
    for (stored, read) in [
        ("Failed", "Failed"),
        ("Off", "Off"),
        ("Ready", "Ready"),
        ("Charging", "Off"),
    ] {
        let mut project = fx.store.get_project(PROJECT).await?.ok_or("no project")?;
        project.auto_recharge_state = stored.to_string();
        fx.store.upsert_project(project).await?;
        let reply = fx.get(uri).as_owner().send().await?;
        assert_eq!(reply.json, json!({ "state": read }), "{stored}");
    }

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
            "Project ID is required.",
        ),
        (
            fx.get(uri).as_api_key(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "This endpoint requires a signed-in user session and cannot be called with an API key.",
        ),
        (
            fx.get(uri).as_outsider(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "You are not a member of this project.",
        ),
        (
            fx.get(uri).bearer(&fx.master).project(UNKNOWN_PROJECT),
            StatusCode::NOT_FOUND,
            "Project not found.",
        ),
    ] {
        call.send().await?.assert_error(status, message);
    }
    Ok(())
}
