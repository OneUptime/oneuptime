//! The pages of the Dashboard the approval inbox links to: where a person sees what they are asked
//! to approve. Every link of the inbox is made here, and a test holds each against the
//! Dashboard's own routes.

/// A page of a project in the Dashboard, with the records it names by their IDs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalPage<'a> {
    /// An incident.
    Incident(&'a str),
    /// An alert.
    Alert(&'a str),
    /// A person's conversation with Ask AI.
    Conversation(&'a str),
    /// One run of a runbook.
    RunbookRun {
        /// The runbook.
        runbook: &'a str,
        /// The run.
        run: &'a str,
    },
    /// The playbook runs of a security case.
    CasePlaybookRuns(&'a str),
    /// The public notes of an incident.
    IncidentPublicNotes(&'a str),
    /// The public notes of an incident episode.
    IncidentEpisodePublicNotes(&'a str),
    /// The public notes of a scheduled maintenance event.
    ScheduledMaintenancePublicNotes(&'a str),
}

impl ApprovalPage<'_> {
    /// Its path in the project `project_id`.
    pub fn path(self, project_id: &str) -> String {
        let page = match self {
            Self::Incident(id) => format!("incidents/{id}"),
            Self::Alert(id) => format!("alerts/{id}"),
            Self::Conversation(id) => format!("ai/chat/{id}"),
            Self::RunbookRun { runbook, run } => format!("runbooks/{runbook}/executions/{run}"),
            Self::CasePlaybookRuns(id) => format!("security-events/cases/{id}/playbook-runs"),
            Self::IncidentPublicNotes(id) => format!("incidents/{id}/public-notes"),
            Self::IncidentEpisodePublicNotes(id) => {
                format!("incidents/episodes/{id}/public-notes")
            }
            Self::ScheduledMaintenancePublicNotes(id) => {
                format!("scheduled-maintenance-events/{id}/public-notes")
            }
        };
        format!("/dashboard/{project_id}/{page}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_link_of_the_inbox_opens_a_page_of_the_dashboard() -> std::io::Result<()> {
        let routes = ou_testkit::DashboardRoutes::read()?;
        let pages = [
            ApprovalPage::Incident("r1"),
            ApprovalPage::Alert("r1"),
            ApprovalPage::Conversation("r1"),
            ApprovalPage::RunbookRun {
                runbook: "b1",
                run: "r1",
            },
            ApprovalPage::CasePlaybookRuns("r1"),
            ApprovalPage::IncidentPublicNotes("r1"),
            ApprovalPage::IncidentEpisodePublicNotes("r1"),
            ApprovalPage::ScheduledMaintenancePublicNotes("r1"),
        ];
        for page in pages {
            // A page that is added here must be added to the list above too.
            match page {
                ApprovalPage::Incident(_)
                | ApprovalPage::Alert(_)
                | ApprovalPage::Conversation(_)
                | ApprovalPage::RunbookRun { .. }
                | ApprovalPage::CasePlaybookRuns(_)
                | ApprovalPage::IncidentPublicNotes(_)
                | ApprovalPage::IncidentEpisodePublicNotes(_)
                | ApprovalPage::ScheduledMaintenancePublicNotes(_) => {}
            }
            let path = page.path("p1");
            assert!(routes.has(&path, &["p1", "b1", "r1"]), "{path}");
        }
        Ok(())
    }
}
