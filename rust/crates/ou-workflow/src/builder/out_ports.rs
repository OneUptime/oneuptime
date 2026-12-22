//! A step's outputs as it is set up now (Node's `Types/Workflow/ComponentOutPorts`): its
//! component's, but for a Switch / Case, whose cases are its outputs.

use serde_json::{Map, Value};

use super::catalog::{Component, Port};
use super::switch_cases::{switch_out_ports, SWITCH_COMPONENT_ID};

/// A step's outputs, in the order its card draws them (`getComponentOutPorts`).
pub fn component_out_ports(component: &Component, arguments: &Map<String, Value>) -> Vec<Port> {
    if component.id == SWITCH_COMPONENT_ID {
        return switch_out_ports(arguments);
    }
    component.out_ports.clone()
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
}
