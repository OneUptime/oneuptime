//! A page that somebody asks for (Node's `OnCallPageService`): the chats' "page @nawaz", and a
//! workflow's Page steps. The incidents domain sends them. This crate cannot reach it, so the
//! server fills an [`OnCallPagesRelay`] once it has built the domain.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use ou_db_pg::InteractionProps;
use uuid::Uuid;

/// The most people, teams, schedules and policies one page names
/// (`MAX_ON_CALL_DIRECT_PAGE_TARGETS`).
pub const MAX_PAGE_TARGETS: usize = 100;

/// Who asks for observers of something new is told this
/// (`ON_CALL_OBSERVERS_NEED_A_RECORD_MESSAGE`).
pub const OBSERVERS_NEED_A_RECORD: &str =
    "Observers are kept informed about an incident or an alert that is already there, while somebody else responds. To page about something new, page responders.";

/// The longest message a page about a record carries (`ON_CALL_PERSON_PAGE_MESSAGE_MAX_LENGTH`).
pub const MAX_PAGE_MESSAGE_LENGTH: usize = 500;

/// Whom a page names. At least one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PageTargets {
    pub user_ids: Vec<Uuid>,
    /// People, by the email address they sign in with.
    pub user_emails: Vec<String>,
    /// Every member of each.
    pub team_ids: Vec<Uuid>,
    /// Whoever is on call in each.
    pub schedule_ids: Vec<Uuid>,
    /// Each one's own escalation rules.
    pub policy_ids: Vec<Uuid>,
}

impl PageTargets {
    /// How many people, teams, schedules and policies it names.
    pub fn count(&self) -> usize {
        self.count_direct() + self.policy_ids.len()
    }

    /// How many of them are paged with no policy behind the page.
    pub fn count_direct(&self) -> usize {
        self.user_ids.len() + self.user_emails.len() + self.team_ids.len() + self.schedule_ids.len()
    }
}

/// The kinds of record a page is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageRecordKind {
    Incident,
    Alert,
}

impl PageRecordKind {
    /// Its word in the middle of a sentence.
    pub const fn noun(self) -> &'static str {
        match self {
            Self::Incident => "incident",
            Self::Alert => "alert",
        }
    }
}

/// What a page is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PageAbout {
    /// An incident or an alert that is there already, with what the person who pages writes to
    /// the people it pages: one line, at most [`MAX_PAGE_MESSAGE_LENGTH`] characters.
    Record {
        kind: PageRecordKind,
        id: Uuid,
        message: Option<String>,
    },
    /// Something new: the page creates an alert for it.
    NewAlert {
        title: String,
        /// Markdown.
        description: Option<String>,
        /// One of the project's alert severities; the most severe one when left out.
        severity_id: Option<Uuid>,
        /// Markdown: where the page came from. A workflow's page says its workflow.
        root_cause: Option<String>,
    },
}

/// A page somebody asks for.
#[derive(Debug, Clone)]
pub struct PageRequest {
    pub project_id: Uuid,
    pub targets: PageTargets,
    pub about: PageAbout,
    /// Whether they are only kept informed. Needs a record that is there already.
    pub as_observers: bool,
    /// Who asks: what they may not read is not found, and what they may not do is refused.
    pub props: InteractionProps,
}

/// The incident or the alert a page is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageRecord {
    pub kind: PageRecordKind,
    pub id: Uuid,
    /// "Incident INC-8", "Alert #12".
    pub label: String,
}

/// Somebody a page reached.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PagedPerson {
    pub user_id: Uuid,
    /// Their name, else their email address.
    pub name: String,
    pub email: Option<String>,
    /// The team they were paged as a member of.
    pub team: Option<String>,
}

/// An on-call policy a page started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartedPolicy {
    pub id: Uuid,
    pub name: String,
    /// Its run; none when it could not be read.
    pub run_id: Option<Uuid>,
}

/// What came of a page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageResult {
    pub record: PageRecord,
    /// Everybody paged directly, once each.
    pub paged: Vec<PagedPerson>,
    pub started_policies: Vec<StartedPolicy>,
    /// Who or what is gone, and which policies could not be started, each as a sentence. No run
    /// knows of them.
    pub left_out: Vec<String>,
    /// Whom the run did not page and why, each as a sentence. Its message says so too.
    pub not_paged: Vec<String>,
    /// The run of the people, teams and schedules it paged.
    pub run_id: Option<Uuid>,
    /// Whether they were paged as observers.
    pub is_observer_page: bool,
    /// The whole of it in a few sentences.
    pub summary: String,
}

/// Why nobody was paged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PageError {
    /// Who asks may not: why, for them.
    NotAllowed(String),
    /// What they asked for cannot be paged: why, for them.
    Refused(String),
    /// The page could not be sent. The cause is in the log.
    Failed,
}

/// The incidents domain's pages.
#[async_trait]
pub trait OnCallPages: Send + Sync + fmt::Debug {
    /// Pages whom `request` names. A target that cannot be found does not stop the others.
    async fn page(&self, request: PageRequest) -> Result<PageResult, PageError>;

    /// Who a page to each of these schedules of the project goes to now, by schedule: their name,
    /// else their email address. A schedule nobody is on call in is left out.
    async fn on_call_now(
        &self,
        project_id: Uuid,
        schedule_ids: &[Uuid],
    ) -> Result<HashMap<Uuid, String>, PageError>;

    /// The runs there are about the record, whoever started them.
    async fn runs_about(&self, record: &PageRecord) -> Vec<Uuid>;

    /// Posts the run's message now where the run is shown, or brings it up to date there.
    async fn show_run(&self, run_id: Uuid);
}

/// The [`OnCallPages`] the server sets once the incidents domain is built; empty until then, and
/// in a process without it.
#[derive(Clone, Default)]
pub struct OnCallPagesRelay(Arc<OnceLock<Arc<dyn OnCallPages>>>);

impl fmt::Debug for OnCallPagesRelay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OnCallPagesRelay")
            .field("filled", &self.0.get().is_some())
            .finish()
    }
}

impl OnCallPagesRelay {
    /// Sets the pages, once. Whether this call set them.
    pub fn fill(&self, pages: Arc<dyn OnCallPages>) -> bool {
        self.0.set(pages).is_ok()
    }

    /// The pages, once set.
    pub fn get(&self) -> Option<&Arc<dyn OnCallPages>> {
        self.0.get()
    }
}
