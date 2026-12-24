//! Which cloud account a Cloud AI agent connects (Node's `resolveCloudAccountId`).
//!
//! The agent's own cloud says which account it runs in. That is the account it connects, and it
//! must be the one its setup command was written for, and the one whose key it came with. Once an
//! account's agent has connected with a key of its own, or was reset, the project's telemetry
//! ingestion key connects no agent of that account. The account an agent was meant for keeps why
//! the agent was refused, and tells its feed. The feed also says when the agent connects with a
//! new key.

use crate::agent_ai_settings::Line;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::feed::{AMBER_500, BLUE_500};
use ou_model_hooks::resource_ai_access::agent_keys::AccountAgentKeys;
use ou_model_hooks::resource_ai_access::AiResourceType as Kind;
use ou_resource_policy::cloud_catalog::is_cloud_account_id;
use ou_resource_policy::cloud_catalog::CloudProvider;
use ou_resource_policy::core::utf16_prefix;
use ou_resource_policy::types::AiResourceType;
use uuid::Uuid;

/// The agent's setting that names its resource, whatever its cloud says.
pub(crate) const RESOURCE_NAME_ENV: &str = "ONEUPTIME_AI_AGENT_RESOURCE_NAME";
/// What the reason an account keeps begins with: only such a one goes when its agent connects.
pub(crate) const REFUSED_PREFIX: &str = "The Cloud AI agent could not connect: ";
/// What the feed says before the reason.
pub(crate) const REFUSED_LINE: &str =
    "⚠️ OneUptime refused a Cloud AI agent that tried to connect as this account's agent: ";
const OWN_KEY_REQUIRED: &str = "This cloud account's Cloud AI agent connects with a key of its own, so the project's telemetry ingestion key no longer connects it. Run the agent's setup command again: Change on the account's AI agent page in OneUptime shows it, with its key.";

/// A Cloud AI agent that registers.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CloudAgent<'a> {
    pub(crate) project_id: Uuid,
    pub(crate) kind: AiResourceType,
    pub(crate) cloud: CloudProvider,
    /// The account its cloud says it runs in, as the agent reports it.
    pub(crate) runs_in: &'a str,
    /// The account its setup command was written for: that of the key it came with, or else the
    /// one it names.
    pub(crate) meant_for: Option<Uuid>,
    /// Whether it came with a key of that account's agent, not with the project's ingestion key.
    pub(crate) has_own_key: bool,
    pub(crate) version: Option<&'a str>,
}

/// A cloud account of the agent's project.
#[derive(Debug)]
pub(crate) struct CloudAccount {
    pub(crate) id: Uuid,
    pub(crate) name: String,
    pub(crate) provider: String,
    /// The id its cloud gives it.
    pub(crate) account_id: String,
    pub(crate) keys: Option<AccountAgentKeys>,
}

/// Why an agent is refused.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Refused {
    pub(crate) reason: &'static str,
    pub(crate) message: String,
    /// The account that keeps it.
    pub(crate) told_on: Option<Uuid>,
}

/// What became of the registration of an agent that its account let in.
#[derive(Debug)]
pub(crate) enum Saved {
    /// The account no longer lets it in, and nothing is saved.
    Refused,
    /// It is connected, with a key its account's feed tells of, if that is new.
    Connected(Option<NewKey>),
}

/// The key an account's agent connects with since it last registered.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct NewKey {
    pub(crate) made_by_user_id: Option<String>,
    /// Whether it took the place of another key of the agent's own.
    has_replaced_its_own: bool,
    /// The project's ingestion key that the agent registered with last.
    pub(crate) ingestion_key_id: Option<Uuid>,
}

impl CloudAgent<'_> {
    /// Which of its project's `accounts` the agent connects.
    pub(crate) fn account<'a>(
        &self,
        accounts: &'a [CloudAccount],
    ) -> Result<&'a CloudAccount, Refused> {
        let info = self.kind.info();
        let (noun, here) = (info.display_name, self.runs_in);
        let variables = info.identity_env_vars.join(" / ");
        let found = accounts.iter().find(|account| {
            account.provider.eq_ignore_ascii_case(self.cloud.key())
                && account.account_id.eq_ignore_ascii_case(here)
        });
        let meant_for = self
            .meant_for
            .map(|id| accounts.iter().find(|account| account.id == id));
        let refused = |reason, message| Refused {
            reason,
            message,
            told_on: meant_for.flatten().map(|account| account.id),
        };
        if here.is_empty() {
            return Err(refused("resource_identifier_invalid", format!("The Cloud AI agent did not say which {noun} it serves. Set {variables} (or {RESOURCE_NAME_ENV}) on the agent.")));
        }
        if found.is_none() && !is_cloud_account_id(self.cloud, here) {
            let (article, here) = (article(noun), utf16_prefix(here, 64));
            return Err(refused("resource_identifier_invalid", format!("\"{here}\" is not {article} {noun} id. The Cloud AI agent reads its account from its cloud; unset {variables} and {RESOURCE_NAME_ENV} on the agent, or set one to the {noun} id.")));
        }
        match meant_for {
            Some(None) => return Err(refused("resource_not_found", format!("The cloud account this Cloud AI agent was set up for is no longer in this OneUptime project. Open the {noun}'s page under Cloud → Accounts and run the command its \"Let AI fix problems\" shows."))),
            Some(Some(meant)) if found.map(|account| account.id) != Some(meant.id) => {
                let there = meant.in_its_cloud(noun);
                let name = match meant.name.as_str() {
                    name if name.is_empty() || name == meant.account_id => String::new(),
                    name => format!(" (\"{name}\")"),
                };
                return Err(refused("resource_not_found", format!("This Cloud AI agent runs in {noun} {here}, but its command was written for {there}{name}. Deploy it in {there}, or run the command shown on {noun} {here}'s own page.")));
            }
            _ => {}
        }
        let Some(account) = found else {
            return Err(refused("resource_not_found", format!("{noun} {here} is not connected to this OneUptime project, and a Cloud AI agent never adds one. Connect it under Cloud → Connect, then restart the agent.")));
        };
        let keys = account.keys.as_ref();
        if !self.has_own_key && keys.is_some_and(AccountAgentKeys::is_own_key_required) {
            return Err(Refused::own_key_required(account.id));
        }
        Ok(account)
    }

    /// What the feed of the account it was meant for says of a refusal: never a key.
    pub(crate) fn refused_line(&self, message: &str) -> Line {
        let runs_in = match self.runs_in {
            "" => "it did not say".to_string(),
            here => format!(
                "{} {}",
                self.kind.info().display_name,
                utf16_prefix(here, 64)
            ),
        };
        let key = if self.has_own_key {
            "a key made for this account's agent"
        } else {
            "the project's telemetry ingestion key"
        };
        let version = utf16_prefix(self.version.unwrap_or("unknown"), 100);
        let details = [
            ("**Where it says it runs**: ", runs_in.as_str()),
            ("**Connected with**: ", key),
            ("**Agent version**: ", version),
        ]
        .map(|(what, says)| FeedMarkdown::template(&[what, ""], &[MarkdownArg::Text(says)]));
        let details = details.each_ref().map(MarkdownArg::Markdown);
        Line {
            says: FeedMarkdown::template(&[REFUSED_LINE, ""], &[MarkdownArg::Text(message)])
                .into_string(),
            details: Some(FeedMarkdown::join(&details, "\n\n").into_string()),
            colour: AMBER_500,
        }
    }
}

impl NewKey {
    /// The key made by `made_by_user_id` that an agent connects with instead of those in
    /// `before`; none for an account's first agent, whose feed says that it connected.
    /// `last_came_with` is the ingestion key the agent registered with last, if it did before.
    pub(crate) fn taken(
        before: &AccountAgentKeys,
        made_by_user_id: Option<String>,
        last_came_with: Option<Option<Uuid>>,
    ) -> Option<Self> {
        let has_key = before.has_agent_key();
        if last_came_with.is_none() && !has_key {
            return None;
        }
        let ingestion_key_id = last_came_with.flatten();
        // After a reset the account no longer holds the key its agent had.
        let had_key = ingestion_key_id.is_none() && before.is_own_key_required();
        Some(Self {
            made_by_user_id,
            has_replaced_its_own: has_key || had_key,
            ingestion_key_id,
        })
    }

    /// What the feed says of it. `made_by` names who made it, and `left_behind` the ingestion key
    /// the agent registered with last, which still sends telemetry for the whole project.
    pub(crate) fn line(&self, made_by: &MarkdownText, left_behind: Option<&str>) -> Line {
        let made_by = if made_by.is_empty() {
            MarkdownText::default()
        } else {
            FeedMarkdown::template(&[", made by **", "**"], &[MarkdownArg::Markdown(made_by)])
        };
        let says = if self.has_replaced_its_own {
            [
                "🔑 The Cloud AI agent connected with a new key",
                ". The key it connected with before no longer works.",
            ]
        } else {
            [
                "🔑 The Cloud AI agent now connects with a key of its own",
                ", which connects this agent and nothing else. The project's telemetry ingestion key no longer connects it.",
            ]
        };
        let details = left_behind
            .filter(|_| !self.has_replaced_its_own)
            .map(|name| {
                let what = [
                    "**Ingestion key it connected with before**: ",
                    "\n\nThat key still sends telemetry for the whole project. If nothing else uses it, delete it under Project Settings → Telemetry & APM → Ingestion Keys.",
                ];
                FeedMarkdown::template(&what, &[MarkdownArg::Text(name)]).into_string()
            });
        Line {
            says: FeedMarkdown::template(&says, &[MarkdownArg::Markdown(&made_by)]).into_string(),
            details,
            colour: BLUE_500,
        }
    }
}

impl CloudAccount {
    /// The account as its cloud names it: "AWS account 123456789012".
    fn in_its_cloud(&self, otherwise: &str) -> String {
        let kind = Kind::of_cloud(&self.provider.to_ascii_lowercase());
        let noun = kind.map_or(otherwise, |kind| kind.display_name());
        format!("{noun} {}", self.account_id)
    }
}

impl Refused {
    /// An agent that came with the project's ingestion key, to the account `account_id` whose
    /// agent has a key of its own.
    pub(crate) fn own_key_required(account_id: Uuid) -> Self {
        Self {
            reason: "agent_key_required",
            message: OWN_KEY_REQUIRED.to_string(),
            told_on: Some(account_id),
        }
    }
}

fn article(noun: &str) -> &'static str {
    if noun.starts_with('A') {
        "an"
    } else {
        "a"
    }
}
