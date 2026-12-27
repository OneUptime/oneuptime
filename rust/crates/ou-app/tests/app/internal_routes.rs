//! The routes only OneUptime's own services call are behind the check of the installation's
//! cluster key, all of them: each takes that key in its header, and nothing else opens it.

use ou_app::AppServer;
use tempfile::TempDir;

use crate::cluster_key::{answered_amiss, internal_routes, wrong_keys_are_counted_together};
use crate::support::{compose, image, mounted, Services, TestResult};

/// Every route behind the check. Which there are is asked of the server: a route that takes
/// the key is written down here, and one of these that is not found has lost the check.
const INTERNAL_ROUTES: [&str; 34] = [
    "POST /api/admin/health/address-check",
    "POST /api/admin/health/backup-run",
    "POST /api/admin/health/doctor",
    "POST /api/admin/health/host-checks",
    "POST /api/admin/health/support-bundle",
    "POST /api/ingress/certificates",
    "POST /api/microsoft-teams/send",
    "POST /api/microsoft-teams/webhook",
    "POST /api/notification/call-and-sms-gateway/send",
    "POST /api/notification/call-and-sms-gateway/test",
    "POST /api/notification/call/make-call",
    "POST /api/notification/call/twiml",
    "POST /api/notification/email/send",
    "POST /api/notification/phone-number/internal/release",
    "POST /api/notification/sms/send",
    "POST /api/notification/telegram/send",
    "POST /api/notification/webhook/send",
    "POST /api/notification/whatsapp/send",
    "POST /api/slack/send",
    "POST /call-and-sms-gateway/send",
    "POST /call-and-sms-gateway/test",
    "POST /call/make-call",
    "POST /call/twiml",
    "POST /email/send",
    "POST /phone-number/internal/release",
    "POST /sms/send",
    "POST /telegram/send",
    "POST /telemetry-writer/handoff",
    "POST /telemetry-writer/insert",
    "POST /webhook/send",
    "POST /whatsapp/send",
    "POST /workflow/incoming-email/deliver",
    "POST /workflow/model/{projectId}/{modelId}/{eventType}",
    "POST /workflow/update/{workflowId}",
];

/// An `ONEUPTIME_SECRET` an installation chose, and as its services send it.
const SECRET: &str = "an installation's own/secret+";
const SECRET_AS_SENT: &str = "an%20installation's%20own%2Fsecret%2B";

/// The key the tokens are signed with, and the cluster key an installation without a secret
/// of its own derives from it, printed by Node's `crypto.createHmac`.
const ENCRYPTION_SECRET: &str = concat!("internal-routes-", "encryption-secret");
const DERIVED: &str = "29d7ec0dd0c0145789efee5c35a51bcf0af5a367cfb0226c173033a1e1c79419";

/// A server on datastores of its own, its routes mounted.
struct Installation {
    server: AppServer,
    _services: Services,
    _files: TempDir,
}

/// An installation whose `ONEUPTIME_SECRET` is `secret`; `None` without the test datastores.
async fn installation(secret: &str) -> TestResult<Option<Installation>> {
    let Some(services) = Services::start().await? else {
        return Ok(None);
    };
    let files = image()?;
    let env = services.env(&[
        ("HOST", "localhost"),
        ("ONEUPTIME_SECRET", secret),
        ("ENCRYPTION_SECRET", ENCRYPTION_SECRET),
    ]);
    let server = compose(&env, files.path(), Vec::new()).await?;
    mounted(&server).await?;
    Ok(Some(Installation {
        server,
        _services: services,
        _files: files,
    }))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_internal_route_takes_the_installations_own_key_and_no_other() -> TestResult {
    let Some(installation) = installation(SECRET).await? else {
        return Ok(());
    };
    let AppServer { router, routes } = &installation.server;
    let found = internal_routes(router, routes).await?;
    assert_eq!(found, INTERNAL_ROUTES);

    let amiss = answered_amiss(router, &INTERNAL_ROUTES, SECRET_AS_SENT, DERIVED).await?;
    assert_eq!(amiss, Vec::<String>::new());
    wrong_keys_are_counted_together(router, &INTERNAL_ROUTES, SECRET_AS_SENT).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_installation_without_a_secret_of_its_own_takes_its_derived_key() -> TestResult {
    let Some(installation) = installation("please-change-this-to-random-value").await? else {
        return Ok(());
    };
    let router = &installation.server.router;
    let amiss = answered_amiss(router, &INTERNAL_ROUTES, DERIVED, SECRET_AS_SENT).await?;
    assert_eq!(amiss, Vec::<String>::new());
    Ok(())
}
