//! Why OneUptime resolved an incident or an alert that its monitor would have resolved itself, as
//! its timeline and its feed say it: the monitor's monitoring was turned off
//! (`MonitorTurnedOff.getRootCause`), the monitor was archived, or its criteria are gone
//! (`MonitorCriteriaReplaced.getRootCause`). Markdown, in which names are placed as text.

use super::*;

/// What keeps a monitor from being checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unchecked {
    /// Its monitoring is off.
    TurnedOff,
    /// It is archived.
    Archived,
}

/// `text` with the next of `values` in place of each `{}`.
fn placed(text: &str, values: &[MarkdownArg<'_>]) -> String {
    let parts: Vec<&str> = text.split("{}").collect();
    FeedMarkdown::template(&parts, values).into_string()
}

/// Why an incident or an alert was resolved when its monitor stopped being checked. `by` is the
/// person who stopped it, empty where no person did.
pub fn unchecked_root_cause(
    is_incident: bool,
    unchecked: Unchecked,
    monitor_name: &str,
    by: &MarkdownText,
) -> String {
    let noun = if is_incident { "incident" } else { "alert" };
    let (by_a_person, by_nobody, while_it_is, once) = match unchecked {
        Unchecked::TurnedOff => (
            "{} turned off monitoring for the monitor **{}**.",
            "Monitoring was turned off for the monitor **{}**.",
            "its monitoring is off",
            "monitoring is turned back on",
        ),
        Unchecked::Archived => (
            "{} archived the monitor **{}**.",
            "The monitor **{}** was archived.",
            "it is archived",
            "the monitor is unarchived",
        ),
    };
    let what = if by.is_empty() {
        by_nobody
    } else {
        by_a_person
    };
    let text = format!(
        "{what} This {noun} was set to resolve on its own once the monitor recovered, and nothing checks the monitor while {while_it_is}, so it was resolved now. If {once} while the problem is still there, a new {noun} is opened."
    );
    let monitor = MarkdownArg::Text(monitor_name);
    if by.is_empty() {
        placed(&text, &[monitor])
    } else {
        placed(&text, &[MarkdownArg::Markdown(by), monitor])
    }
}

/// Why an incident or an alert was resolved when a write took the criteria that opened it off
/// its monitor or, where the criteria is kept, took the incident or the alert out of that
/// criteria. `changed_by` is the person who changed the monitor's criteria, empty where no
/// person did; what a template brought or took names the template instead.
pub fn criteria_replaced_root_cause(
    is_incident: bool,
    because: CriteriaReplacedBecause,
    monitor_name: &str,
    template_name: &str,
    is_criteria_kept: bool,
    changed_by: &MarkdownText,
) -> String {
    let noun = if is_incident { "incident" } else { "alert" };
    let monitor = MarkdownArg::Text(monitor_name);
    let template = MarkdownArg::Text(template_name);
    let person = MarkdownArg::Markdown(changed_by);
    // A link replaces the criteria and an unlink clears them, whichever of them they kept.
    let is_kept = is_criteria_kept
        && matches!(
            because,
            CriteriaReplacedBecause::SyncedFromTemplate | CriteriaReplacedBecause::CriteriaChanged
        );
    let (what, values) = match because {
        CriteriaReplacedBecause::LinkedToTemplate => (
            format!("The monitor **{{}}** was linked to the template **{{}}**, and its criteria replaced the ones that opened this {noun}."),
            vec![monitor, template],
        ),
        CriteriaReplacedBecause::ClearedOnUnlink => (
            "The monitor **{}** was unlinked from the template **{}**, and the template's criteria were cleared from it.".to_string(),
            vec![monitor, template],
        ),
        CriteriaReplacedBecause::SyncedFromTemplate if is_kept => (
            format!("The criteria of the template **{{}}** were synced to the monitor **{{}}**, and the template took this {noun} out of the criteria that opened it."),
            vec![template, monitor],
        ),
        CriteriaReplacedBecause::SyncedFromTemplate => (
            format!("The criteria of the template **{{}}** were synced to the monitor **{{}}**, and the template no longer has the criteria that opened this {noun}."),
            vec![template, monitor],
        ),
        CriteriaReplacedBecause::CriteriaChanged => {
            let (by_a_person, by_nobody) = if is_kept {
                (
                    format!("took this {noun} out of the criteria that opened it"),
                    format!("this {noun} was taken out of the criteria that opened it"),
                )
            } else {
                (
                    format!("removed the ones that opened this {noun}"),
                    format!("the ones that opened this {noun} were removed"),
                )
            };
            if changed_by.is_empty() {
                (
                    format!("The criteria of the monitor **{{}}** were changed, and {by_nobody}."),
                    vec![monitor],
                )
            } else {
                (
                    format!("{{}} changed the criteria of the monitor **{{}}** and {by_a_person}."),
                    vec![person, monitor],
                )
            }
        }
    };
    let gone = if is_kept {
        "its criteria no longer has it"
    } else {
        "those criteria are gone"
    };
    let next = match because {
        CriteriaReplacedBecause::ClearedOnUnlink => String::new(),
        CriteriaReplacedBecause::LinkedToTemplate => {
            format!(" If the problem is still there, the monitor's new criteria open a new {noun}.")
        }
        CriteriaReplacedBecause::SyncedFromTemplate | CriteriaReplacedBecause::CriteriaChanged => {
            format!(" If the problem is still there and the monitor's criteria still check for it, they open a new {noun}.")
        }
    };
    placed(
        &format!("{what} This {noun} was set to resolve on its own once the monitor recovered, and nothing can resolve it now that {gone}, so it was resolved now.{next}"),
        &values,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Node's own code composed each sentence of the fixture, from a name with Markdown in it.
    #[test]
    fn what_is_resolved_says_what_node_says() -> Result<(), Box<dyn std::error::Error>> {
        let cases: Vec<Value> = serde_json::from_str(include_str!(
            "../../tests/fixtures/monitor_resolve_reasons.json"
        ))?;
        assert_eq!(cases.len(), 36);
        for case in &cases {
            let text = |key: &str| case[key].as_str().unwrap_or_default();
            let is_incident = text("kind") == "incident";
            let by = if text("by").is_empty() {
                MarkdownText::default()
            } else {
                FeedMarkdown::template(
                    &[
                        "[",
                        "](https://oneuptime.example.com/dashboard/p1/settings/users/u1)",
                    ],
                    &[MarkdownArg::Text(text("by"))],
                )
            };
            let because = match text("reason") {
                "TurnedOff" => {
                    let said = unchecked_root_cause(
                        is_incident,
                        Unchecked::TurnedOff,
                        text("monitorName"),
                        &by,
                    );
                    assert_eq!(said, text("said"));
                    continue;
                }
                "LinkedToTemplate" => CriteriaReplacedBecause::LinkedToTemplate,
                "ClearedOnUnlink" => CriteriaReplacedBecause::ClearedOnUnlink,
                "SyncedFromTemplate" => CriteriaReplacedBecause::SyncedFromTemplate,
                "CriteriaChanged" => CriteriaReplacedBecause::CriteriaChanged,
                other => return Err(format!("no reason {other}").into()),
            };
            let said = criteria_replaced_root_cause(
                is_incident,
                because,
                text("monitorName"),
                text("templateName"),
                case["isCriteriaKept"] == true,
                &by,
            );
            assert_eq!(said, text("said"), "{case}");
        }
        Ok(())
    }
}
