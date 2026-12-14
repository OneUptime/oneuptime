//! The Enterprise Edition's module as the server takes it
//! ([`ou_app::enterprise::EnterpriseModule`]): Node's `ee/Server/Index.ts`,
//! which `packages/App/Utils/EnterpriseLoader.ts` hands the App, adapted
//! from this crate's [`crate::EnterpriseServerModule`] assembly.
//!
//! What it gives the server today:
//!
//! - `init`: each of Node's 16 areas ([`ENTERPRISE_AREAS`]) in Node's order,
//!   fault-isolated as Node's `runForEveryArea` is: one area failing never
//!   stops the others, and the failures are reported together, in Node's
//!   words ([`init_outcome`]). The SessionLength area reads the session
//!   lengths; no other area has anything to ready yet, and each gets its
//!   `init` (the License area's license snapshot, the WhiteLabel and
//!   HelpAndSupport areas' settings) as it is ported onto Node's tables.
//! - the billing provider: Stripe ([`StripeBillingProvider`]) on a server
//!   with billing (`BILLING_ENABLED`, exactly `true`), with
//!   `BILLING_PRIVATE_KEY`, built once, as Node's `getBillingProvider` is.
//! - its routers, each where Node mounts it, every one reported with what it
//!   lacks ([`ENTERPRISE_ROUTERS`]): this crate keeps each area's state in
//!   memory, not in Node's tables, and the server never serves from an
//!   in-memory store. The routers Node mounts only on a server with billing
//!   (the license server's and the cloud marketplaces') are reported there only.
//! - the session lengths, wired as Node's loader wires them: read where Node
//!   keeps them (the zero `GlobalConfig` row, [`PgSessionLengthStore`]) and
//!   held as Node's provider holds them ([`SessionLengthProvider`]): one
//!   provider per process, which the SessionLength area reads at `init`, and
//!   the one source the server hands its identity routes and its session
//!   checks.
//! - the hooks of the models it extends: `EnterpriseLicense`'s, as Node's
//!   `EnterpriseLicenseService` has them ([`crate::license_hooks`]).
//! - no worker jobs yet: the server's background jobs report each
//!   Enterprise job as unported, and neither schedule nor take it.
//!
//! Every other answer (branding, help and support, the audit log recorder)
//! is the Community Edition's until its area is ported.

use std::fmt;
use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use ou_app::enterprise::{
    EnterpriseContext, EnterpriseError, EnterpriseModule, EnterpriseMount, EnterpriseRouter,
};
use ou_auth::session_length::SessionLengthSource;
use ou_billing::BillingProvider;
use ou_config::EnvSource;
use ou_db_pg::{HookRegistryError, PgHookRegistry};

use crate::billing::StripeBillingProvider;
use crate::session_length::{PgSessionLengthStore, SessionLengthArea, SessionLengthProvider};
use crate::{EnterpriseAreaHook, EnterpriseAreaRunner, FaultIsolatedReport, ENTERPRISE_AREAS};

/// The module's name (Node's `ENTERPRISE_SERVER_MODULE_NAME`).
pub const ENTERPRISE_SERVER_MODULE_NAME: &str = "oneuptime-enterprise";

/// The marker a binary carries when the module is in it, as each Enterprise
/// UI plugin's bundle carries `ONEUPTIME_EE_DASHBOARD_PLUGIN_v1`: the image
/// checks (`Scripts/GHA/check_app_image_edition.sh`) look for it in the
/// binary of each edition's image. The module prints it with itself
/// ([`OneUptimeEnterprise`]'s `Debug`), which every binary that hands the
/// module over keeps.
pub const SERVER_MODULE_SENTINEL: &str = "ONEUPTIME_EE_SERVER_MODULE_v1";

/// Whether the server runs with billing: `BILLING_ENABLED`, exactly `true`
/// (Node's `IsBillingEnabled`, `parseBooleanEnvVar` with `isExact`).
pub fn is_billing_enabled(env: &EnvSource) -> bool {
    env.parse_switch("BILLING_ENABLED", false, true, &mut Vec::new())
}

/// What every router lacks that keeps its area's state in memory.
const IN_MEMORY: &str = "a PostgreSQL store: ou-ee keeps this area's state in memory, not in Node's tables, and the server never serves from an in-memory store";

/// A router of Node's Enterprise module, where Node mounts it, and what it
/// lacks before the server can mount it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EnterpriseRouterSpec {
    /// Node's area.
    pub area: &'static str,
    /// Where Node mounts it.
    pub mount: EnterpriseMount,
    /// The router and its paths, as the server's report names it.
    pub name: &'static str,
    /// What it lacks.
    pub lacks: &'static str,
    /// Whether Node mounts it only on a server with billing.
    pub billing_only: bool,
}

/// Node's Enterprise routers, in Node's order (`ENTERPRISE_AREAS`, which is
/// also its mount order).
pub const ENTERPRISE_ROUTERS: &[EnterpriseRouterSpec] = &[
    EnterpriseRouterSpec {
        area: "Identity",
        mount: EnterpriseMount::Identity,
        name: "ou-ee SCIM 2.0 (Node's Identity area: /scim/v2/:projectScimId/..., /status-page-scim/v2/:statusPageScimId/..., /scim/oauth/token)",
        lacks: "a PostgreSQL store: ou-ee keeps SCIM's users, groups and connections in memory, not in Node's ProjectSCIM and StatusPageSCIM tables, and its status-page SCIM has no Schemas, ResourceTypes or Bulk",
        billing_only: false,
    },
    EnterpriseRouterSpec {
        area: "Identity",
        mount: EnterpriseMount::Api,
        name: "ou-ee SCIM OAuth client secrets (Node's Identity area: /api/project-scim/..., /api/status-page-scim/...)",
        lacks: IN_MEMORY,
        billing_only: false,
    },
    EnterpriseRouterSpec {
        area: "License",
        mount: EnterpriseMount::Api,
        name: "ou-ee license client (Node's License area: /api/global-config/license, /api/global-config/license/refresh)",
        lacks: "a PostgreSQL store: ou-ee reads the license from memory (InMemoryLicenseInputsLoader), not from Node's GlobalConfig",
        billing_only: false,
    },
    EnterpriseRouterSpec {
        area: "TeamCompliance",
        mount: EnterpriseMount::Api,
        name: "ou-ee team compliance (Node's TeamCompliance area: /api/team/compliance-status/:teamId)",
        lacks: "a PostgreSQL store: ou-ee checks teams held in memory, not Node's Team and TeamMember tables",
        billing_only: false,
    },
    EnterpriseRouterSpec {
        area: "LicenseServer",
        mount: EnterpriseMount::Api,
        name: "ou-ee license server (Node's LicenseServer area: /api/enterprise-license/..., its instances' and activities' CRUD, /api/enterprise-license-page/...)",
        lacks: "a PostgreSQL store: ou-ee keeps the licenses it issues in memory, not in Node's EnterpriseLicense, EnterpriseLicenseInstance and EnterpriseLicenseActivity tables, and has none of their CRUD routes",
        billing_only: true,
    },
    EnterpriseRouterSpec {
        area: "AdminHealth",
        mount: EnterpriseMount::AdminHealth,
        name: "ou-ee admin health (Node's AdminHealth area: /api/admin/health/overview, /queues, /redis, PostgreSQL's and ClickHouse's, the query console)",
        lacks: "the datastores' health: ou-ee's admin health answers are canned, not read from PostgreSQL, Redis, ClickHouse or the job queue",
        billing_only: false,
    },
    EnterpriseRouterSpec {
        area: "WhiteLabel",
        mount: EnterpriseMount::Api,
        name: "ou-ee white label (Node's WhiteLabel area: /api/branding/settings and the branding images)",
        lacks: "a PostgreSQL store: ou-ee keeps the branding settings in memory, not in Node's GlobalConfig",
        billing_only: false,
    },
    EnterpriseRouterSpec {
        area: "AuditLogExport",
        mount: EnterpriseMount::Api,
        name: "ou-ee audit log export (Node's AuditLogExport area: /api/audit-log-export/...)",
        lacks: "the export destinations and a PostgreSQL store: ou-ee has neither",
        billing_only: false,
    },
    EnterpriseRouterSpec {
        area: "Backup",
        mount: EnterpriseMount::Api,
        name: "ou-ee backups (Node's Backup area: /api/backup/...)",
        lacks: "the backup storage, pg_dump and a PostgreSQL store: ou-ee has none of them",
        billing_only: false,
    },
    EnterpriseRouterSpec {
        area: "CustomNotificationChannels",
        mount: EnterpriseMount::Api,
        name: "ou-ee custom notification channels (Node's CustomNotificationChannels area: /api/notification/custom-channel/send)",
        lacks: "the channel sender: ou-ee's send is a stub, at /custom-channel/send rather than Node's path",
        billing_only: false,
    },
    EnterpriseRouterSpec {
        area: "SessionLength",
        mount: EnterpriseMount::Api,
        name: "ou-ee session lengths (Node's SessionLength area: /api/session-length/preview)",
        lacks: "Node's sessions: ou-ee's preview counts sessions it holds in memory, not Node's UserSession rows (UserSessionService.countPeoplePastLengths)",
        billing_only: false,
    },
    EnterpriseRouterSpec {
        area: "HelpAndSupport",
        mount: EnterpriseMount::Api,
        name: "ou-ee help and support (Node's HelpAndSupport area: /api/global-config/help-and-support, /api/global-config/help-and-support/links)",
        lacks: "a PostgreSQL store and Node's settings: ou-ee keeps three links in memory, not Node's HelpAndSupportSettings in GlobalConfig",
        billing_only: false,
    },
    EnterpriseRouterSpec {
        area: "CloudMarketplace",
        mount: EnterpriseMount::Api,
        name: "ou-ee cloud marketplaces (Node's CloudMarketplace area: /api/marketplace/aws, azure, google-cloud, purchase and vercel)",
        lacks: "a PostgreSQL store: ou-ee keeps marketplace purchases and Vercel installations in memory, not in Node's tables",
        billing_only: true,
    },
    EnterpriseRouterSpec {
        area: "CloudMarketplace",
        mount: EnterpriseMount::Identity,
        name: "ou-ee sign-in from Vercel (Node's CloudMarketplace area: /vercel/sso)",
        lacks: "a PostgreSQL store: ou-ee signs Vercel's users in against installations held in memory, not Node's User and Project tables",
        billing_only: true,
    },
];

/// An area of Node's Enterprise module that has nothing to ready yet.
#[derive(Debug, Clone, Copy)]
struct Area(&'static str);

impl EnterpriseAreaHook for Area {
    fn name(&self) -> &'static str {
        self.0
    }
}

/// What Node's `runForEveryArea` makes of `report` for the hook `hook`
/// (`init`): nothing when every area ran, or one error naming each area that
/// failed, and why.
pub fn init_outcome(hook: &str, report: &FaultIsolatedReport) -> Result<(), EnterpriseError> {
    if report.is_ok() {
        return Ok(());
    }
    let failures: Vec<String> = report
        .failures
        .iter()
        .map(|(area, error)| format!("{area}: {error}"))
        .collect();
    Err(EnterpriseError(format!(
        "Enterprise {hook} failed in {} area(s): {}",
        failures.len(),
        failures.join("; ")
    )))
}

/// The OneUptime Enterprise Edition's module, which `oneuptime-ee` hands the
/// server.
#[derive(Default)]
pub struct OneUptimeEnterprise {
    /// The one Stripe billing provider of this process, once asked for.
    stripe: OnceLock<Option<Arc<dyn BillingProvider>>>,
    /// The one session length provider of this process, once asked for.
    session_lengths: OnceLock<Arc<SessionLengthProvider>>,
}

impl fmt::Debug for OneUptimeEnterprise {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OneUptimeEnterprise")
            .field("marker", &SERVER_MODULE_SENTINEL)
            .field("stripe", &self.stripe)
            .field("session_lengths", &self.session_lengths)
            .finish()
    }
}

impl OneUptimeEnterprise {
    /// The session length provider of this process, over `context`'s
    /// PostgreSQL, built once, as Node's loader builds it
    /// (`SessionLengthProvider` over `SessionLengthStore`).
    fn session_length_provider(
        &self,
        context: &EnterpriseContext<'_>,
    ) -> &Arc<SessionLengthProvider> {
        self.session_lengths.get_or_init(|| {
            let store = PgSessionLengthStore::new(context.datastores.postgres.clone());
            Arc::new(SessionLengthProvider::new(Arc::new(store)))
        })
    }
}

#[async_trait]
impl EnterpriseModule for OneUptimeEnterprise {
    fn name(&self) -> &str {
        ENTERPRISE_SERVER_MODULE_NAME
    }

    fn version(&self) -> &str {
        env!("CARGO_PKG_VERSION")
    }

    fn register_model_hooks(&self, registry: &mut PgHookRegistry) -> Result<(), HookRegistryError> {
        crate::license_hooks::register_model_hooks(registry)
    }

    async fn init(&self, context: &EnterpriseContext<'_>) -> Result<(), EnterpriseError> {
        let areas = ENTERPRISE_AREAS
            .iter()
            .map(|&area| Arc::new(Area(area)) as Arc<dyn EnterpriseAreaHook>)
            .collect();
        let mut runner = EnterpriseAreaRunner::new(areas);
        // The SessionLength area reads the lengths the server is handed.
        let lengths = SessionLengthProvider::clone(self.session_length_provider(context));
        runner.replace(Arc::new(SessionLengthArea::new(lengths)));
        init_outcome("init", &runner.init_all().await)
    }

    fn routers(&self, context: &EnterpriseContext<'_>) -> Vec<EnterpriseRouter> {
        let billing = is_billing_enabled(context.env);
        ENTERPRISE_ROUTERS
            .iter()
            .filter(|spec| billing || !spec.billing_only)
            .map(|spec| EnterpriseRouter::lacks(spec.mount, spec.name, spec.lacks))
            .collect()
    }

    fn billing_provider(
        &self,
        context: &EnterpriseContext<'_>,
    ) -> Option<Arc<dyn BillingProvider>> {
        if !is_billing_enabled(context.env) {
            return None;
        }
        self.stripe.get_or_init(|| stripe(context.env)).clone()
    }

    fn session_lengths(
        &self,
        context: &EnterpriseContext<'_>,
    ) -> Option<Arc<dyn SessionLengthSource>> {
        let lengths: Arc<dyn SessionLengthSource> = self.session_length_provider(context).clone();
        Some(lengths)
    }
}

/// Stripe, with `BILLING_PRIVATE_KEY` (Node's `BillingPrivateKey`, empty when
/// unset), or nothing, said in the log, when its HTTP client cannot be built.
fn stripe(env: &EnvSource) -> Option<Arc<dyn BillingProvider>> {
    let key = env.get("BILLING_PRIVATE_KEY").unwrap_or_default();
    let provider = or_logged(StripeBillingProvider::new(key, None), STRIPE_NOT_BUILT)?;
    Some(Arc::new(provider))
}

/// `result`'s value, or nothing, with `what` and why said in the log.
fn or_logged<T, E: fmt::Display>(result: Result<T, E>, what: &str) -> Option<T> {
    match result {
        Ok(value) => Some(value),
        Err(error) => {
            tracing::error!(%error, "{what}");
            None
        }
    }
}

/// What the log says when Stripe's HTTP client cannot be built.
const STRIPE_NOT_BUILT: &str =
    "Stripe's client was not built: billing calls fail until the next restart";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_cannot_be_built_is_nothing_and_said_in_the_log() {
        assert_eq!(
            or_logged::<u8, _>(Err("no TLS backend"), STRIPE_NOT_BUILT),
            None
        );
        assert_eq!(or_logged::<u8, &str>(Ok(7), STRIPE_NOT_BUILT), Some(7));
    }
}
