//! Data Security's actions as the model meets them: the names it calls them by, the words it can
//! choose from, whom they are for, and what a server without Data Security's own code says.

use serde_json::json;

use super::*;
use crate::toolbox::ALL_AI_WRITE_TOOL_NAMES;

#[test]
fn every_action_is_found_by_the_name_the_model_calls_it_by() {
    let names: Vec<&str> = DATA_SECURITY_ACTIONS
        .iter()
        .map(SetupAction::name)
        .collect();
    assert_eq!(
        names,
        [
            "scrub_data_security_finding",
            "judge_data_security_finding",
            "change_data_security_issue",
            "set_data_store_owners",
            "save_data_security_rule",
            "respond_on_data_store",
            "fix_data_security_issue_with_ai",
            "decide_data_security_proposal",
        ]
    );
    for name in names {
        assert!(ALL_AI_WRITE_TOOL_NAMES.contains(&name), "{name}");
        assert_eq!(
            data_security_action(name).map(|action| action.name()),
            Some(name)
        );
    }
    // The two reads beside them change nothing.
    for read in ["draft_data_security_rule", "query_data_security_proposals"] {
        assert!(data_security_action(read).is_none(), "{read}");
    }
}

/// The model never has to guess the word an argument takes.
#[test]
fn the_words_an_argument_takes_are_listed_for_the_model() {
    for (action, argument, words) in [
        (
            DataSecurityAction::JudgeFinding,
            "decision",
            json!(["confirm", "not-sensitive"]),
        ),
        (
            DataSecurityAction::ChangeIssue,
            "change",
            json!([
                "accept-risk",
                "not-an-issue",
                "reopen",
                "assign",
                "unassign"
            ]),
        ),
        (
            DataSecurityAction::SaveRule,
            "kind",
            json!(["residency", "owner", "label"]),
        ),
        (
            DataSecurityAction::Respond,
            "action",
            json!([
                "Block public access",
                "Revoke sharing",
                "Turn on versioning",
                "Turn on soft delete",
                "Turn off object ACLs",
                "Turn on uniform access",
                "Require secure transfer",
                "Turn on point-in-time recovery"
            ]),
        ),
        (
            DataSecurityAction::DecideProposal,
            "decision",
            json!(["approve", "dismiss"]),
        ),
    ] {
        let schema = action.input_schema();
        assert_eq!(schema["properties"][argument]["enum"], words, "{action:?}");
        let required = schema["required"].as_array().cloned().unwrap_or_default();
        assert!(required.contains(&json!(argument)), "{action:?}");
    }
}

#[test]
fn every_action_takes_a_permission_a_project_owner_holds_and_its_product() {
    for action in &DATA_SECURITY_ACTIONS {
        let groups = action.required_permission_groups(&Map::new());
        assert_eq!(groups.len(), 1, "{action:?}");
        for group in groups {
            assert!(group.contains(&"ProjectOwner"), "{action:?}: {group:?}");
        }
        assert!(
            action.products().contains(&ProductKey::DataSecurity),
            "{action:?}"
        );
        assert!(action.takes_only_its_schema(), "{action:?}");
        assert!(!action.is_setup_action(), "{action:?}");
    }
    // A pull request is opened by Code.
    assert!(DataSecurityAction::FixWithAi
        .products()
        .contains(&ProductKey::Code));
}

/// Nothing hands the buttons in here: an action then asks, and says that it cannot be done.
#[test]
fn an_action_without_its_button_asks_and_is_called_by_its_name() {
    for action in &DATA_SECURITY_ACTIONS {
        assert!(
            action.asks_in_every_mode(&Map::new(), &CardWords::default()),
            "{action:?}"
        );
        assert_eq!(
            action.title(&Map::new()),
            Sentence::plain(action.name()),
            "{action:?}"
        );
    }
}
