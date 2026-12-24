//! What OneUptime AI's tools tell a model they take.

use crate::ask_ai::actions::{offered_actions, PermissionMode};
use crate::auto_remediation::round_run::ExplainNoFixTool;
use crate::code_fix::agent_telemetry_tools;
use crate::investigation_engine::RunTool as _;
use crate::toolbox::build_full_toolbox_definitions;
use ou_testkit::tool_schemas::lists_without_items;

/// `#17310`: OpenAI and Azure OpenAI refuse a whole question for one list, in whichever tool, that
/// does not say what is in it. The tools a round of fixes is offered beside these are walked where
/// they are built.
#[test]
fn every_list_a_tool_takes_says_what_is_in_it() {
    let of_coding_agents = agent_telemetry_tools::tool_definitions();
    let tools = build_full_toolbox_definitions(true, true)
        .into_iter()
        .chain(offered_actions(PermissionMode::AskForApproval))
        .chain([ExplainNoFixTool.definition()])
        .map(|tool| (tool.name, tool.input_schema))
        .chain(of_coding_agents.iter().map(|tool| {
            let name = tool["name"].as_str().unwrap_or_default();
            (name.to_string(), tool["inputSchema"].clone())
        }));
    let mut walked = 0;
    let mut refused = Vec::new();
    for (name, schema) in tools {
        assert!(schema.is_object(), "{name} takes nothing it can say");
        walked += 1;
        for list in lists_without_items(&schema) {
            refused.push(format!("{name}: {list}"));
        }
    }
    assert!(walked > 150, "only {walked} tools");
    assert!(refused.is_empty(), "{refused:#?}");
}
