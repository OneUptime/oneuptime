//! What an incident's feed says when somebody is given a role on it, taken off one, or a role is
//! handed on or changed (Node's `IncidentRoleFeedText`).
//!
//! The sentence is written to follow the name of whoever made the change, who is the entry's
//! author: "Added **Deane** as **Responder** to [Incident INC-18](…)." A person who gives
//! themselves a role, or leaves one, reads as doing so. What has no author says what did it: a
//! workflow's step, a monitor whose criteria give its incidents people in roles, an on-call
//! policy, or OneUptime making the first person to change an incident's state its commander.
//! Names are placed as text; people and the incident are links.

use ou_db_pg::InteractionProps;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use serde_json::{json, Map, Value};

/// Where the reason OneUptime gave a role by itself rides in a create's `miscDataProps`
/// (`INCIDENT_ROLE_CAUSE_KEY`).
const INCIDENT_ROLE_CAUSE_KEY: &str = "incidentRoleAssignmentCause";

/// Why OneUptime gave somebody a role by itself (`IncidentRoleAssignmentCause`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum RoleCause {
    /// They were the first person to change the incident's state: its commander.
    StateChange {
        /// The state they changed it to.
        state_name: String,
    },
    /// A monitor's criteria give the incidents it opens roles.
    Monitor {
        /// The monitor.
        monitor_name: String,
    },
    /// An on-call policy gives the people it pages a role.
    OnCallPolicy {
        /// The policy.
        policy_name: String,
    },
}

impl RoleCause {
    /// `IncidentRoleFeedText.readCause`: the cause a create carries, for OneUptime's own write
    /// only - a request could otherwise make an entry say OneUptime did what a person did. None
    /// for a cause that names nothing.
    pub(super) fn read(misc: &Map<String, Value>, props: &InteractionProps) -> Option<Self> {
        if !props.is_root {
            return None;
        }
        let cause = misc.get(INCIDENT_ROLE_CAUSE_KEY)?.as_object()?;
        let named = |key: &str| {
            cause
                .get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map(str::to_string)
        };
        match cause.get("kind").and_then(Value::as_str)? {
            "stateChange" => named("stateName").map(|state_name| Self::StateChange { state_name }),
            "monitor" => named("monitorName").map(|monitor_name| Self::Monitor { monitor_name }),
            "onCallPolicy" => {
                named("policyName").map(|policy_name| Self::OnCallPolicy { policy_name })
            }
            _ => None,
        }
    }

    /// `IncidentRoleFeedText.toMiscDataProps`: the `miscDataProps` that carry it.
    pub(super) fn to_misc(&self) -> Map<String, Value> {
        let cause = match self {
            Self::StateChange { state_name } => {
                json!({"kind": "stateChange", "stateName": state_name})
            }
            Self::Monitor { monitor_name } => {
                json!({"kind": "monitor", "monitorName": monitor_name})
            }
            Self::OnCallPolicy { policy_name } => {
                json!({"kind": "onCallPolicy", "policyName": policy_name})
            }
        };
        Map::from_iter([(INCIDENT_ROLE_CAUSE_KEY.to_string(), cause)])
    }
}

/// `IncidentRoleFeedText.getWorkflowName`: the workflow whose step made a change, when no person
/// and no API key did.
pub(super) fn workflow_of(props: &InteractionProps) -> Option<String> {
    let is_set = |id: &Option<String>| id.as_deref().is_some_and(|id| !id.is_empty());
    if is_set(&props.user_id) || is_set(&props.api_key_id) {
        return None;
    }
    props
        .workflow_name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
}

/// What every entry about a role names: the role and the incident, and who or what changed it.
#[derive(Debug, Clone, Copy)]
pub(super) struct RoleEntry<'a> {
    /// The role, by the name the project gave it.
    pub role: &'a str,
    /// The incident, as a link to it.
    pub incident: &'a MarkdownText,
    /// The workflow whose step made the change, when one did.
    pub workflow: Option<&'a str>,
}

/// Which of the two people a role went between made the change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum MadeBy {
    /// The person who held it: they handed it on.
    From,
    /// The person who holds it now: they took it over.
    To,
    /// Somebody else, or no person.
    Other,
}

impl RoleEntry<'_> {
    /// `getAddedMarkdown`: `person` given the role, by themselves when `is_self`, or by OneUptime
    /// for `cause`.
    pub(super) fn added(
        &self,
        person: &MarkdownText,
        is_self: bool,
        cause: Option<&RoleCause>,
    ) -> MarkdownText {
        let (role, incident) = (
            MarkdownArg::Text(self.role),
            MarkdownArg::Markdown(self.incident),
        );
        let person = MarkdownArg::Markdown(person);
        if let Some(RoleCause::StateChange { state_name }) = cause {
            return FeedMarkdown::template(
                &[
                    "👤 **",
                    "** became the **",
                    "** of ",
                    " when they changed its state to **",
                    "**.",
                ],
                &[person, role, incident, MarkdownArg::Text(state_name)],
            );
        }
        let by = match cause {
            Some(RoleCause::Monitor { monitor_name }) => {
                Some(("👤 Monitor **", monitor_name.as_str()))
            }
            Some(RoleCause::OnCallPolicy { policy_name }) => {
                Some(("👤 On-Call Policy **", policy_name.as_str()))
            }
            _ => self.workflow.map(|name| ("👤 Workflow **", name)),
        };
        if let Some((opening, name)) = by {
            return FeedMarkdown::template(
                &[opening, "** added **", "** as **", "** to ", "."],
                &[MarkdownArg::Text(name), person, role, incident],
            );
        }
        if is_self {
            return FeedMarkdown::template(
                &["👤 Took the **", "** role on ", "."],
                &[role, incident],
            );
        }
        FeedMarkdown::template(
            &["👤 Added **", "** as **", "** to ", "."],
            &[person, role, incident],
        )
    }

    /// `getRemovedMarkdown`: `person` taken off the role, by themselves when `is_self`.
    pub(super) fn removed(&self, person: &MarkdownText, is_self: bool) -> MarkdownText {
        let (role, incident) = (
            MarkdownArg::Text(self.role),
            MarkdownArg::Markdown(self.incident),
        );
        let person = MarkdownArg::Markdown(person);
        if let Some(workflow) = self.workflow {
            return FeedMarkdown::template(
                &[
                    "👤 Workflow **",
                    "** removed **",
                    "** as **",
                    "** from ",
                    ".",
                ],
                &[MarkdownArg::Text(workflow), person, role, incident],
            );
        }
        if is_self {
            return FeedMarkdown::template(
                &["👤 Left the **", "** role on ", "."],
                &[role, incident],
            );
        }
        FeedMarkdown::template(
            &["👤 Removed **", "** as **", "** from ", "."],
            &[person, role, incident],
        )
    }

    /// `getReassignedMarkdown`: the role handed from `from` - nobody, for a person who is gone -
    /// to `to`, in one entry.
    pub(super) fn reassigned(
        &self,
        from: &MarkdownText,
        to: &MarkdownText,
        made_by: MadeBy,
    ) -> MarkdownText {
        let (role, incident) = (
            MarkdownArg::Text(self.role),
            MarkdownArg::Markdown(self.incident),
        );
        let has_from = !from.is_empty();
        let (from, to) = (MarkdownArg::Markdown(from), MarkdownArg::Markdown(to));
        if let Some(workflow) = self.workflow {
            let workflow = MarkdownArg::Text(workflow);
            return if has_from {
                FeedMarkdown::template(
                    &[
                        "👤 Workflow **",
                        "** reassigned **",
                        "** on ",
                        " from **",
                        "** to **",
                        "**.",
                    ],
                    &[workflow, role, incident, from, to],
                )
            } else {
                FeedMarkdown::template(
                    &[
                        "👤 Workflow **",
                        "** reassigned **",
                        "** on ",
                        " to **",
                        "**.",
                    ],
                    &[workflow, role, incident, to],
                )
            };
        }
        match made_by {
            MadeBy::To if has_from => FeedMarkdown::template(
                &["👤 Took over the **", "** role on ", " from **", "**."],
                &[role, incident, from],
            ),
            MadeBy::To => {
                FeedMarkdown::template(&["👤 Took the **", "** role on ", "."], &[role, incident])
            }
            MadeBy::From => FeedMarkdown::template(
                &["👤 Handed the **", "** role on ", " to **", "**."],
                &[role, incident, to],
            ),
            MadeBy::Other if has_from => FeedMarkdown::template(
                &["👤 Reassigned **", "** on ", " from **", "** to **", "**."],
                &[role, incident, from, to],
            ),
            MadeBy::Other => FeedMarkdown::template(
                &["👤 Reassigned **", "** on ", " to **", "**."],
                &[role, incident, to],
            ),
        }
    }

    /// `getMovedMarkdown`: `person` moved from `from_role` to the role, by themselves when
    /// `is_self`, in one entry.
    pub(super) fn moved(
        &self,
        person: &MarkdownText,
        from_role: &str,
        is_self: bool,
    ) -> MarkdownText {
        let (from, to, incident) = (
            MarkdownArg::Text(from_role),
            MarkdownArg::Text(self.role),
            MarkdownArg::Markdown(self.incident),
        );
        let person = MarkdownArg::Markdown(person);
        if let Some(workflow) = self.workflow {
            return FeedMarkdown::template(
                &[
                    "👤 Workflow **",
                    "** moved **",
                    "** from **",
                    "** to **",
                    "** on ",
                    ".",
                ],
                &[MarkdownArg::Text(workflow), person, from, to, incident],
            );
        }
        if is_self {
            return FeedMarkdown::template(
                &["👤 Moved from **", "** to **", "** on ", "."],
                &[from, to, incident],
            );
        }
        FeedMarkdown::template(
            &["👤 Moved **", "** from **", "** to **", "** on ", "."],
            &[person, from, to, incident],
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINK: &str = "https://oneuptime.example/dashboard/p/incidents/i";
    const DEANE: &str = "**[Deane Looi](https://oneuptime.example/dashboard/p/users/d)**";
    const MAYA: &str = "**[Maya Chen](https://oneuptime.example/dashboard/p/users/m)**";

    fn link(label: &str, href: &str) -> MarkdownText {
        FeedMarkdown::template(
            &["[", "](", ")"],
            &[MarkdownArg::Text(label), MarkdownArg::Text(href)],
        )
    }

    fn incident() -> MarkdownText {
        link("Incident INC-18", LINK)
    }

    fn person(name: &str, id: &str) -> MarkdownText {
        link(
            name,
            &format!("https://oneuptime.example/dashboard/p/users/{id}"),
        )
    }

    fn entry<'a>(
        role: &'a str,
        incident: &'a MarkdownText,
        workflow: Option<&'a str>,
    ) -> RoleEntry<'a> {
        RoleEntry {
            role,
            incident,
            workflow,
        }
    }

    #[test]
    fn somebody_given_a_role_reads_as_node_wrote_it() {
        let (incident, deane) = (incident(), person("Deane Looi", "d"));
        let on = format!("[Incident INC-18]({LINK})");
        let responder = entry("Responder", &incident, None);
        assert_eq!(
            responder.added(&deane, false, None).as_str(),
            format!("👤 Added {DEANE} as **Responder** to {on}.")
        );
        assert_eq!(
            responder.added(&deane, true, None).as_str(),
            format!("👤 Took the **Responder** role on {on}.")
        );
        assert_eq!(
            entry("Responder", &incident, Some("Page SRE"))
                .added(&deane, false, None)
                .as_str(),
            format!("👤 Workflow **Page SRE** added {DEANE} as **Responder** to {on}.")
        );
        for (cause, expected) in [
            (
                RoleCause::Monitor {
                    monitor_name: "API Health".to_string(),
                },
                format!("👤 Monitor **API Health** added {DEANE} as **Responder** to {on}."),
            ),
            (
                RoleCause::OnCallPolicy {
                    policy_name: "Payments Primary".to_string(),
                },
                format!(
                    "👤 On-Call Policy **Payments Primary** added {DEANE} as **Responder** to {on}."
                ),
            ),
            (
                RoleCause::StateChange {
                    state_name: "Acknowledged".to_string(),
                },
                format!(
                    "👤 {DEANE} became the **Responder** of {on} when they changed its state to **Acknowledged**."
                ),
            ),
        ] {
            // What gave the role wins over a workflow and over the person themselves.
            assert_eq!(
                entry("Responder", &incident, Some("Escalate"))
                    .added(&deane, true, Some(&cause))
                    .as_str(),
                expected
            );
        }
        // Names are text, never Markdown.
        let placed = entry("*On-call* [lead](https://evil.example)", &incident, None)
            .added(&deane, false, None)
            .into_string();
        assert!(placed.contains("\\*On-call\\* \\[lead\\]"), "{placed}");
    }

    #[test]
    fn somebody_taken_off_a_role_reads_as_node_wrote_it() {
        let (incident, deane) = (incident(), person("Deane Looi", "d"));
        let on = format!("[Incident INC-18]({LINK})");
        let observer = entry("Observer", &incident, None);
        assert_eq!(
            observer.removed(&deane, false).as_str(),
            format!("👤 Removed {DEANE} as **Observer** from {on}.")
        );
        assert_eq!(
            observer.removed(&deane, true).as_str(),
            format!("👤 Left the **Observer** role on {on}.")
        );
        assert_eq!(
            entry("Observer", &incident, Some("Stand down"))
                .removed(&deane, false)
                .as_str(),
            format!("👤 Workflow **Stand down** removed {DEANE} as **Observer** from {on}.")
        );
    }

    #[test]
    fn a_role_handed_on_reads_as_one_entry() {
        let incident = incident();
        let (deane, maya) = (person("Deane Looi", "d"), person("Maya Chen", "m"));
        let gone = FeedMarkdown::template(&[""], &[]);
        let on = format!("[Incident INC-18]({LINK})");
        let commander = entry("Incident Commander", &incident, None);
        let by_workflow = entry("Incident Commander", &incident, Some("Rotate"));
        for (markdown, expected) in [
            (
                commander.reassigned(&maya, &deane, MadeBy::Other),
                format!("👤 Reassigned **Incident Commander** on {on} from {MAYA} to {DEANE}."),
            ),
            (
                commander.reassigned(&gone, &deane, MadeBy::Other),
                format!("👤 Reassigned **Incident Commander** on {on} to {DEANE}."),
            ),
            (
                commander.reassigned(&maya, &deane, MadeBy::To),
                format!("👤 Took over the **Incident Commander** role on {on} from {MAYA}."),
            ),
            (
                commander.reassigned(&gone, &deane, MadeBy::To),
                format!("👤 Took the **Incident Commander** role on {on}."),
            ),
            (
                commander.reassigned(&maya, &deane, MadeBy::From),
                format!("👤 Handed the **Incident Commander** role on {on} to {DEANE}."),
            ),
            (
                by_workflow.reassigned(&maya, &deane, MadeBy::Other),
                format!(
                    "👤 Workflow **Rotate** reassigned **Incident Commander** on {on} from {MAYA} to {DEANE}."
                ),
            ),
            (
                by_workflow.reassigned(&gone, &deane, MadeBy::Other),
                format!("👤 Workflow **Rotate** reassigned **Incident Commander** on {on} to {DEANE}."),
            ),
        ] {
            assert_eq!(markdown.as_str(), expected);
        }
    }

    #[test]
    fn a_person_moved_to_another_role_reads_as_one_entry() {
        let (incident, deane) = (incident(), person("Deane Looi", "d"));
        let on = format!("[Incident INC-18]({LINK})");
        let commander = entry("Incident Commander", &incident, None);
        assert_eq!(
            commander.moved(&deane, "Responder", false).as_str(),
            format!("👤 Moved {DEANE} from **Responder** to **Incident Commander** on {on}.")
        );
        assert_eq!(
            commander.moved(&deane, "Responder", true).as_str(),
            format!("👤 Moved from **Responder** to **Incident Commander** on {on}.")
        );
        assert_eq!(
            entry("Incident Commander", &incident, Some("Rotate"))
                .moved(&deane, "Responder", false)
                .as_str(),
            format!(
                "👤 Workflow **Rotate** moved {DEANE} from **Responder** to **Incident Commander** on {on}."
            )
        );
    }

    #[test]
    fn a_cause_is_oneuptime_s_own_and_names_something() {
        let root = InteractionProps::root();
        let cause = RoleCause::StateChange {
            state_name: "Acknowledged".to_string(),
        };
        assert_eq!(
            RoleCause::read(&cause.to_misc(), &root),
            Some(cause.clone())
        );
        let by_a_person =
            InteractionProps::for_user("a0000000-0000-4000-8000-000000000001", Some("p"));
        assert_eq!(RoleCause::read(&cause.to_misc(), &by_a_person), None);
        for unnamed in [
            json!({"kind": "stateChange", "stateName": "   "}),
            json!({"kind": "monitor", "monitorName": ""}),
            json!({"kind": "onCallPolicy"}),
            json!({"kind": "somebody", "name": "Ada"}),
            json!("stateChange"),
        ] {
            let misc = Map::from_iter([(INCIDENT_ROLE_CAUSE_KEY.to_string(), unnamed)]);
            assert_eq!(RoleCause::read(&misc, &root), None);
        }
    }

    #[test]
    fn a_workflow_is_named_when_no_person_and_no_key_did_it() {
        let mut props = InteractionProps::root();
        props.workflow_name = Some("  Page SRE  ".to_string());
        assert_eq!(workflow_of(&props).as_deref(), Some("Page SRE"));
        props.user_id = Some("a0000000-0000-4000-8000-000000000001".to_string());
        assert_eq!(workflow_of(&props), None);
        props.user_id = None;
        props.api_key_id = Some("a0000000-0000-4000-8000-000000000002".to_string());
        assert_eq!(workflow_of(&props), None);
    }
}
