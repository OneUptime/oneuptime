//! A playbook's steps, as the model is told them.

use super::*;

fn told(steps: Value) -> Result<String, ou_db_pg::DbError> {
    Ok(steps_in_words(&parse_steps(Some(&steps), playbook_action)?))
}

#[test]
fn the_steps_of_a_playbook_say_when_they_run_and_what_they_wait_for(
) -> Result<(), ou_db_pg::DbError> {
    let on = |step: &str, outcome: &str| json!({ "stepId": step, "outcome": outcome });
    let okta = json!({ "connectionId": "22222222-2222-4222-8222-222222222222" });
    assert_eq!(
        told(json!([
            { "id": "look", "action": "Check Threat Intel", "config": {} },
            { "id": "suspend", "action": "Suspend Okta User", "config": okta,
              "runIf": on("look", "Found") },
            { "id": "sessions", "action": "End Okta Sessions", "config": okta,
              "requiresApproval": false,
              "approvalTurnedOff": { "byUserId": "11111111-1111-4111-8111-111111111111",
                                     "at": "2026-01-02T03:04:05.000Z" } },
            { "id": "note", "action": "Add Case Note", "config": { "note": "Suspended." },
              "onlyIfThreatIntelMatched": true, "continueOnFailure": true },
            { "id": "stop", "action": "Stop Run", "config": { "reason": "Nothing to contain" },
              "runIf": { "match": "Any",
                         "conditions": [on("look", "Found Nothing"), on("note", "Failed")] } },
        ]))?,
        "Check entities against threat intel, then Suspend the user in Okta (only if step 1 found a known-bad entity; needs approval), then End the user's Okta sessions, then Add a note (only if threat intel matched), then Stop the run (only if step 1 found nothing known-bad or step 4 failed; because: Nothing to contain)"
    );
    // One that may cut somebody off waits for a person, unless who may turned that off.
    assert_eq!(
        told(json!([
            { "id": "one", "action": "Suspend Okta User", "config": okta,
              "requiresApproval": false },
            { "id": "two", "action": "Add Case Note", "config": { "note": "Done." },
              "requiresApproval": true },
        ]))?,
        "Suspend the user in Okta (needs approval), then Add a note (needs approval)"
    );
    Ok(())
}
