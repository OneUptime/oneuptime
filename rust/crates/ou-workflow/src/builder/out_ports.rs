//! A step's outputs as it is set up now (Node's `Types/Workflow/ComponentOutPorts`): its
//! component's, but for a Switch / Case, whose cases are its outputs.

use serde_json::{Map, Value};

use super::catalog::{Component, Port};
use super::switch_cases::{read_switch_cases, switch_out_ports, SWITCH_COMPONENT_ID};

/// A step's outputs, in the order its card draws them (`getComponentOutPorts`).
pub fn component_out_ports(component: &Component, arguments: &Map<String, Value>) -> Vec<Port> {
    if component.id == SWITCH_COMPONENT_ID {
        return switch_out_ports(arguments);
    }
    component.out_ports.clone()
}

/// The output `id` that a run left a step by, as the step's card draws it. A case of a Switch /
/// Case goes by the settings as they are `written`. One they do not have, as when a reference
/// names the whole list, goes by its number among those they `came_to`, and never by its value,
/// which can be a secret.
pub(crate) fn port_taken(
    component: &Component,
    written: &Map<String, Value>,
    came_to: impl FnOnce() -> Map<String, Value>,
    id: &str,
) -> Port {
    let mut drawn = component_out_ports(component, written).into_iter();
    if let Some(port) = drawn.find(|port| port.id == id) {
        return port;
    }
    let is_switch = component.id == SWITCH_COMPONENT_ID;
    let cases = is_switch.then(|| read_switch_cases(&came_to())).flatten();
    let index = cases.iter().flatten().position(|case| case.id == id);
    let (title, description) = match index {
        Some(index) => (
            format!("Case {}", index + 1),
            "Runs next when this case matches.",
        ),
        None => (id.to_string(), ""),
    };
    Port {
        id: id.to_string(),
        title,
        description: description.to_string(),
    }
}

/// Whether the output `id` is a case of a Switch / Case, which is called after what the person
/// wrote (`isOutPortFromSettings`).
pub(crate) fn is_out_port_from_settings(component: &Component, id: &str) -> bool {
    component.id == SWITCH_COMPONENT_ID && component.out_ports.iter().all(|port| port.id != id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builder::catalog::component;
    use serde_json::json;

    #[test]
    fn a_switch_has_its_cases_and_every_other_step_its_components_outputs() -> Result<(), String> {
        let if_else = component("if-else").ok_or("if-else is a component")?;
        let ids = |ports: Vec<Port>| ports.into_iter().map(|port| port.id).collect::<Vec<_>>();
        assert_eq!(
            ids(component_out_ports(if_else, &Map::new())),
            ["yes", "no"]
        );
        let switch = component("switch").ok_or("switch is a component")?;
        let arguments = json!({ "cases": [{ "id": "low", "comparison": "<", "value": "5" }] });
        assert_eq!(
            ids(component_out_ports(
                switch,
                arguments.as_object().unwrap_or(&Map::new())
            )),
            ["low", "default"]
        );
        Ok(())
    }

    #[test]
    fn a_case_that_only_the_run_knows_goes_by_its_number() -> Result<(), String> {
        let switch = component("switch").ok_or("switch is a component")?;
        let settings = |cases: Value| Map::from_iter([("cases".to_string(), cases)]);
        let cases = || {
            settings(json!([
                { "id": "low", "comparison": "==", "value": "first" },
                { "id": "high", "comparison": "==", "value": "second" }
            ]))
        };
        let high = |title: &str, description: &str| Port {
            id: "high".to_string(),
            title: title.to_string(),
            description: description.to_string(),
        };
        // What a case matches for can be a secret when a variable holds the cases.
        let written = settings(json!("{{local.variables.cases}}"));
        assert_eq!(
            port_taken(switch, &written, cases, "high"),
            high("Case 2", "Runs next when this case matches.")
        );
        assert_eq!(
            port_taken(switch, &cases(), Map::new, "high"),
            high(
                "second",
                "Runs next when the value is equal to “second” and no case above it matches."
            )
        );
        Ok(())
    }
}
