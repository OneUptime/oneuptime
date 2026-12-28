//! The project a card was posted for, which its buttons carry (Node's
//! `MicrosoftTeamsCardProject`): a form is saved in the project it was opened for, and a Home's
//! buttons act in the project it shows.

use serde_json::{json, Value};
use uuid::Uuid;

use super::{teams_action_of, teams_press_of};

/// What the buttons carry it as. No field of the bot's cards has this name.
const DRAWN_FOR: &str = "drawnForProjectId";

/// Puts the project on each of the card's buttons that asks OneUptime for something, wherever
/// the button is in it.
pub(super) fn draw_for(card: &mut Value, project_id: Uuid) {
    match card {
        Value::Array(elements) => {
            for element in elements {
                draw_for(element, project_id);
            }
        }
        Value::Object(element) => {
            for part in element.values_mut() {
                draw_for(part, project_id);
            }
            if element.get("type").and_then(Value::as_str) != Some("Action.Submit") {
                return;
            }
            let sends = element.get_mut("data").and_then(Value::as_object_mut);
            if let Some(sends) = sends.filter(|sends| teams_action_of(sends).is_some()) {
                sends.insert(DRAWN_FOR.to_owned(), json!(project_id));
            }
        }
        _ => {}
    }
}

/// The project of the card whose button was pressed.
pub(super) fn drawn_for(activity: &Value) -> Option<Uuid> {
    let press = teams_press_of(activity)?;
    press.get(DRAWN_FOR)?.as_str()?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_button_carries_the_project_of_its_card() {
        let submit = |sends: Value| json!({ "type": "Action.Submit", "data": sends });
        let row = |button: Value| json!({ "type": "ActionSet", "actions": [button] });
        let mut card = json!({
            "body": [
                { "type": "TextBlock", "text": "Your Home" },
                { "type": "ColumnSet", "columns": [
                    { "type": "Column", "items": [row(submit(json!({ "action": "switch" })))] },
                ]},
            ],
            "actions": [
                submit(json!({ "action": "refresh", "actionValue": "" })),
                submit(json!({ "msteams": { "type": "imBack" } })),
                { "type": "Action.OpenUrl", "url": "https://oneuptime.example.com" },
            ],
        });
        let project_id = Uuid::from_u128(7);
        draw_for(&mut card, project_id);

        let switch = &card["body"][1]["columns"][0]["items"][0]["actions"][0]["data"];
        let expected = json!({ "action": "switch", "drawnForProjectId": project_id });
        assert_eq!(switch, &expected);
        let refresh = &card["actions"][0]["data"];
        assert_eq!(drawn_for(&json!({ "value": refresh })), Some(project_id));
        let nested = json!({ "value": { "action": { "data": refresh } } });
        assert_eq!(drawn_for(&nested), Some(project_id));
        for others in ["/actions/1/data", "/actions/2"] {
            let others = card.pointer(others).unwrap_or(&Value::Null);
            assert_eq!(others.get(DRAWN_FOR), None);
        }
        for pressed in [
            json!({ "action": "refresh" }),
            json!({ "action": "refresh", "drawnForProjectId": "Production" }),
        ] {
            assert_eq!(drawn_for(&json!({ "value": pressed })), None);
        }
    }
}
