//! What follows a fix OneUptime AI proposes or makes for an incident or an alert (Node's
//! `Utils/AutoRemediation` and `Utils/AI/Remediation`), worked every minute by the background
//! jobs.
//!
//! A fix is an `AutoRemediationSuggestion`: a runbook, a plan of commands, or changes through
//! the project's external MCP servers. An AI run works it out while it is `Planning`; then it is
//! proposed (`Suggested`), or it ran (`Approved`, `AutoExecuted`), or none applies
//! (`NoneApplicable`).
//!
//! One module per Node file, named after it:
//! - [`stranded`]: a fix whose run ended without settling it is settled, saying why
//!   (`AutoRemediation:SettleStrandedSuggestions`,
//!   `RemediationPlanRunner.settleStrandedPlanningSuggestions`).
//! - [`command_plan`], [`git_ops`], [`mcp_plan`]: the plans as the fix keeps them
//!   (`AiRemediationCommandPlan`, `AiRemediationGitOps`, `ExternalMcpToolCallPlan`).
//! - [`resource_type`]: the resources an AI agent gives OneUptime AI access to
//!   (`AiResourceType`).
//! - [`round_name`]: the name a round on a cluster or a resource carries
//!   (`RemediationRoundName`).
//! - [`suggestion`]: the fix's row, and the writes that settle it once
//!   (`AutoRemediationSuggestionService`).
//! - [`feed`]: what is said of it on the incident's or alert's feed, and in its channels.

use std::sync::Arc;

use chrono::{DateTime, SecondsFormat, Utc};
use ou_db_pg::workspace_messaging::WorkspaceMessaging;
use ou_db_pg::PgService;
use sqlx::PgPool;

/// An enum stored by name, as Node's string enums are: `as_str` is the name, `from_value` the
/// member a stored name is, and it is written to JSON by its name.
macro_rules! stored_names {
    ($(#[$meta:meta])* pub enum $name:ident {
        $($(#[$member_meta:meta])* $member:ident = $stored:literal,)+
    }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum $name {
            $($(#[$member_meta])* $member,)+
        }

        impl $name {
            /// The name it is stored by.
            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$member => $stored,)+
                }
            }

            /// The member stored as `value`, if it is one.
            pub fn from_value(value: &str) -> Option<Self> {
                match value {
                    $($stored => Some(Self::$member),)+
                    _ => None,
                }
            }
        }

        impl serde::Serialize for $name {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(self.as_str())
            }
        }
    };
}

pub mod command_plan;
pub mod feed;
pub mod git_ops;
pub mod mcp_plan;
pub mod resource_type;
pub mod round_name;
pub mod stranded;
pub mod suggestion;

/// What OneUptime goes by when the installation set no name of its own.
pub const DEFAULT_PRODUCT_NAME: &str = "OneUptime";

/// What the jobs over fixes read, write and post through.
#[derive(Clone)]
pub struct RemediationServices {
    /// The primary database: reads, and the writes Node makes straight to the table.
    pub pool: PgPool,
    /// The records' service, hooks and all.
    pub db: Arc<PgService>,
    /// What posts to an incident's or alert's Slack, Microsoft Teams and Mattermost channels.
    pub messaging: Arc<dyn WorkspaceMessaging>,
    /// The name the product goes by (`ProductBrandingText.getProductName`).
    pub product_name: String,
}

impl std::fmt::Debug for RemediationServices {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemediationServices")
            .field("messaging", &self.messaging)
            .field("product_name", &self.product_name)
            .finish_non_exhaustive()
    }
}

impl RemediationServices {
    /// The services over `pool` and `db`, posting through `messaging`, as OneUptime.
    pub fn new(pool: PgPool, db: Arc<PgService>, messaging: Arc<dyn WorkspaceMessaging>) -> Self {
        Self {
            pool,
            db,
            messaging,
            product_name: DEFAULT_PRODUCT_NAME.to_string(),
        }
    }

    /// The same, of a product that goes by `product_name`, where the installation set one.
    #[must_use]
    pub fn with_product_name(mut self, product_name: Option<String>) -> Self {
        if let Some(name) = product_name.filter(|name| !name.trim().is_empty()) {
            self.product_name = name;
        }
        self
    }

    /// "OneUptime AI", or the AI of the name the installation goes by (`getAiName`).
    pub fn ai_name(&self) -> String {
        format!("{} AI", self.product_name)
    }
}

/// `date.toISOString()`: UTC, to the millisecond.
pub fn iso_time(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}
