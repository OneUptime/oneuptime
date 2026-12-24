//! What must not be lost with the server's cache, by how the keys start:
//!
//! - [`KEPT_IN_POSTGRES`]: marks that are written rarely, and of which none may be lost. They are
//!   in PostgreSQL alone, before anything goes on, on every server: a Valkey is empty again after
//!   a restart that keeps nothing on disk, and may evict what it holds (#18722).
//! - [`copied_keys_start`]: what changes too often for that. A server without Valkey copies it
//!   every ten seconds, so one that is killed loses the last seconds of it, and all else it holds:
//!   that is written down only when it stops as it should
//!   ([`CacheCopy`](crate::cache_copy::CacheCopy)). Of a Valkey it is copied every minute, and all
//!   else goes with the Valkey ([`ValkeyCopy`](crate::valkey_copy::ValkeyCopy)).
//!
//! `rust/scripts/cache_keys.txt` names every other kind of key too, and why it may be lost.

use ou_admin::delivery_ledger::LEDGER_KEYS_START;
use ou_admin::process_registry::PROCESS_REGISTRY_KEYS;
use ou_ai::adaptive_autonomy::kept::ADAPTIVE_AUTONOMY_NAMESPACE;
use ou_ai::closed_loop::{
    AUTONOMY_DEMOTION_NAMESPACE, AUTONOMY_LANE_CAP_NAMESPACE, AUTONOMY_PROJECT_OPT_IN_NAMESPACE,
    AUTONOMY_REPO_OPT_IN_NAMESPACE, CODE_REPOSITORY_LESSON_CACHE_NAMESPACE,
};
use ou_domain_core::cloud_reads::changes::CLOUD_CHANGE_CLAIM_NAMESPACE;
use ou_domain_core::cloud_reads::oneuptime_aws_sessions::ONEUPTIME_AWS_SESSION_NAMESPACE;
use ou_domain_core::cloud_streams::reader::REACHED_OFFSETS_NAMESPACE;
use ou_domain_core::custom_domain_certificates::orders::FAILURE_NAMESPACE as FAILED_CERTIFICATE_ORDERS;
use ou_domain_incidents::policy_runs::in_flight::{
    LEVELS_IN_FLIGHT_NAMESPACE, MOVE_ONS_IN_FLIGHT_NAMESPACE, PAGES_AGAIN_IN_FLIGHT_NAMESPACE,
    STARTED_FEEDS_PENDING_NAMESPACE,
};
use ou_domain_platform::openstack_audit_join::USER_NAMES_CACHE_NAMESPACE;
use ou_domain_platform::slo_notifications::SLO_STATUS_POSTS_CACHE_NAMESPACE;
use ou_ingest::replay_valkey::{
    DAILY_PROJECT_BYTE_KEY_PREFIX, MONTHLY_APP_BYTE_KEY_PREFIX, TARGET_KEY_PREFIX,
};
use ou_ingest::secondary_stores::{FIREHOSE_DEDUP_KEY_PREFIX, PUBSUB_DEDUP_KEY_PREFIX};
use ou_ingest::session_replay::SESSION_START_KEY_PREFIX;
use ou_mcp::AGENT_WEBHOOK_STORE_NAMESPACE;
use ou_model_hooks::resource_defaults::PROBE_KEY_RESET_CACHE_NAMESPACE;
use ou_monitor::evaluator::LEFT_FOR_NEXT_CHECK;
use ou_monitor::evaluator::REPLY_MEMORY_NAMESPACE;
use ou_monitor::incoming_signature::SEEN_NAMESPACE;
use ou_monitor::network_device_stale::REPORTED_SILENCE_NAMESPACE;
use ou_notifications::push_support::EXPO_PUSH_PENDING_KEY;
use ou_notifications::rules::ON_CALL_RULE_CLAIM_CACHE_NAMESPACE;
use ou_notifications::voice_sms::{ACS_CALL_STATE_NAMESPACE, PLIVO_ANSWER_CACHE_NAMESPACE};
use ou_telemetry::budget_gate::{BUDGET_ACTIVE_SET_KEY_PREFIX, BUDGET_DAY_KEY_PREFIX};
use ou_telemetry::inventory::openstack::events::EVENT_KEYS_START;
use ou_telemetry::openstack_log_defaults;
use ou_telemetry_jobs::rum::tombstone::{ERASED_SESSIONS_NAMESPACE, ERASURE_USER_KEYS_NAMESPACE};
use ou_workers::consumers::probe_offline::PROBE_OFFLINE_EMAIL_CACHE_NAMESPACE;
use ou_workers::executors::monitors::PROBE_GRACE_NAMESPACE;
use ou_workers::executors::runner_status::RUNNER_DOWNTIME_GRACE_NAMESPACE;
use ou_workflow::api::HUNTRESS_DELIVERY_CACHE_NAMESPACE;

/// What every server keeps in PostgreSQL and not in its cache, by the namespace of its keys.
pub const KEPT_IN_POSTGRES: &[&str] = &[
    // What the next server needs to finish the pages this one is killed in the middle of (#17552).
    LEVELS_IN_FLIGHT_NAMESPACE,
    MOVE_ONS_IN_FLIGHT_NAMESPACE,
    PAGES_AGAIN_IN_FLIGHT_NAMESPACE,
    STARTED_FEEDS_PENDING_NAMESPACE,
    ON_CALL_RULE_CLAIM_CACHE_NAMESPACE,
    // What the phones that ring are to say: the provider asks for it when somebody answers.
    PLIVO_ANSWER_CACHE_NAMESPACE,
    ACS_CALL_STATE_NAMESPACE,
    // Which projects were given OpenStack's log filters: nobody who deleted them gets them back
    // (#17567).
    openstack_log_defaults::CACHE_NAMESPACE,
    // How far a stream was read, so a read that is cut short ingests nothing twice (#17585).
    REACHED_OFFSETS_NAMESPACE,
    // What was chosen, or was done or said once, and holds for a day up to a year (#17582).
    AGENT_WEBHOOK_STORE_NAMESPACE,
    ERASED_SESSIONS_NAMESPACE,
    ERASURE_USER_KEYS_NAMESPACE,
    REPORTED_SILENCE_NAMESPACE,
    REPLY_MEMORY_NAMESPACE,
    SLO_STATUS_POSTS_CACHE_NAMESPACE,
    PROBE_OFFLINE_EMAIL_CACHE_NAMESPACE,
    PROBE_KEY_RESET_CACHE_NAMESPACE,
    FAILED_CERTIFICATE_ORDERS,
    AUTONOMY_LANE_CAP_NAMESPACE,
    AUTONOMY_PROJECT_OPT_IN_NAMESPACE,
    AUTONOMY_REPO_OPT_IN_NAMESPACE,
    AUTONOMY_DEMOTION_NAMESPACE,
    ADAPTIVE_AUTONOMY_NAMESPACE,
    CODE_REPOSITORY_LESSON_CACHE_NAMESPACE,
];

/// Those of them that hold a secret: what the webhooks of agents are signed with, and what a call
/// acknowledges its page with.
pub const KEPT_SEALED: &[&str] = &[
    AGENT_WEBHOOK_STORE_NAMESPACE,
    PLIVO_ANSWER_CACHE_NAMESPACE,
    ACS_CALL_STATE_NAMESPACE,
];

/// How the keys start that are copied. What they hold is counts, times, ids and names, and no
/// secret: the copy is written as it is.
pub fn copied_keys_start() -> impl Iterator<Item = &'static str> {
    // How many messages went out or failed in the last day, for each reason.
    LEDGER_KEYS_START
        .into_iter()
        // The server's processes, and how each of their boots ended.
        .chain(PROCESS_REGISTRY_KEYS)
        // When probes and Runners were last looked at: a server that was down for longer gives
        // them time to report before it calls them offline, and no more than once in ten minutes.
        .chain([PROBE_GRACE_NAMESPACE, RUNNER_DOWNTIME_GRACE_NAMESPACE])
        // What a check of a monitor leaves the next one: without it a monitor with several steps
        // comes back on the first that is well (#18722).
        .chain(LEFT_FOR_NEXT_CHECK)
        // What was sent today, or this month, of a budget, and who was told so.
        .chain([
            BUDGET_DAY_KEY_PREFIX,
            BUDGET_ACTIVE_SET_KEY_PREFIX,
            DAILY_PROJECT_BYTE_KEY_PREFIX,
            MONTHLY_APP_BYTE_KEY_PREFIX,
        ])
        // What was taken in once already.
        .chain([
            SEEN_NAMESPACE,
            HUNTRESS_DELIVERY_CACHE_NAMESPACE,
            FIREHOSE_DEDUP_KEY_PREFIX,
            PUBSUB_DEDUP_KEY_PREFIX,
            CLOUD_CHANGE_CLAIM_NAMESPACE,
            EVENT_KEYS_START,
        ])
        // What is looked at again later: whose next session is recorded, when a session under way
        // began and until when it is kept, which pushes are not confirmed yet, which sign-ins to a
        // cloud were OneUptime's own, and who is behind an id.
        .chain([
            TARGET_KEY_PREFIX,
            SESSION_START_KEY_PREFIX,
            EXPO_PUSH_PENDING_KEY,
            ONEUPTIME_AWS_SESSION_NAMESPACE,
            USER_NAMES_CACHE_NAMESPACE,
        ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    /// The kinds of keys that the list of all of them names under the heading with `name`.
    fn listed_under(name: &str) -> BTreeSet<&'static str> {
        let list = include_str!("../../../scripts/cache_keys.txt");
        let mut groups = list.split("\n== ").skip(1);
        let group =
            groups.find(|group| group.lines().next().is_some_and(|line| line.contains(name)));
        let kinds = group.into_iter().flat_map(|group| group.lines().skip(1));
        kinds.filter(|kind| !kind.is_empty()).collect()
    }

    fn without_separators(starts: impl Iterator<Item = &'static str>) -> BTreeSet<&'static str> {
        starts
            .map(|start| start.trim_end_matches([':', '-']))
            .collect()
    }

    /// What the list of all kinds of keys says is kept is kept, and the other way round.
    #[test]
    fn the_list_of_all_kinds_of_keys_says_which_are_not_lost() {
        assert_eq!(
            without_separators(KEPT_IN_POSTGRES.iter().copied()),
            listed_under("`KEPT_IN_POSTGRES`")
        );
        assert_eq!(
            without_separators(copied_keys_start()),
            listed_under("`copied_keys_start`")
        );
    }
}
