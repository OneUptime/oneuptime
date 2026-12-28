//! The jobs that tell people what they are owed. A notice is written down with the change it tells
//! of ([`ou_db_pg::owed_notices`]) and has a job of its own: the job asks whether it is still so,
//! and tells each of its readers once ([`Telling`]). Whoever could not be told is told by the next
//! run, and nobody else waits for them. The telling of a reader goes to its end also when its run
//! is cut off ([`crate::notices_on_their_way`]).

use crate::catalog::{
    DomainExecutorRegistry, DomainJobExecutor, JobDomain, JobExecutionResult, JobKind, JobSpec,
};
use crate::cron::{HandlerError, WorkerJobContext};
use crate::executors::support::{failed, ExecutorDeps};
use crate::notices_on_their_way;
use crate::queues::QueueName;
use crate::user_notifications::{SendUserNotificationRequest, UserNotificationService};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use futures::stream::{self, StreamExt};
use ou_cache::CacheError;
use ou_db_pg::owed_notices::{
    count_told, forget_old_readers, give_reader_back, note_unreachable, take_reader, OwedNotice,
};
use ou_db_pg::project_people::{self, ProjectPerson};
use ou_notifications::email::EmailError;
use ou_notifications::email_log::EmailAbout;
use ou_notifications::email_service::{EmailSendError, EmailSendOptions, OutgoingEmail};
use ou_notifications::email_templates::{EmailEnvelope, SafeHtml};
use ou_runtime::job_places::WaitsOutside;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use std::fmt;
use std::future::Future;
use std::marker::PhantomData;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::oneshot;
use uuid::Uuid;

/// How long a notice waits for a server without a mail server to have one, before it is asked
/// again: as long as it waited already, and at least and at most this long. Whoever is told in a
/// chat too, which did not answer for a moment, does not wait for hours.
const WAITS_FOR_A_MAIL_SERVER: [Duration; 2] =
    [Duration::from_secs(60), Duration::from_secs(6 * 60 * 60)];

/// How long a notice waits for a mail server in all, about as long as one is tried.
const WAIT_FOR_A_MAIL_SERVER_DAYS: i64 = 3;

/// How often taking a reader back is tried, a second apart: a database that is away for a moment
/// does not make somebody count as told.
const GIVE_BACK_TRIES: u32 = 5;

/// How many people are told at the same time: whoever's provider does not answer holds up nobody
/// else.
const TOLD_AT_ONCE: usize = 20;

/// The reader that a project's channels are, together.
pub const CHANNELS: &str = "channels";

/// The reader that the timeline of a record is, where it says who was told.
pub const TIMELINE: &str = "timeline";

/// What the name of each reader who is a person begins with.
const PERSON: &str = "person:";

/// A kind of notice that people are owed, as it is kept until they have it.
#[async_trait]
pub trait Notice: Serialize + DeserializeOwned + Send + Sync + 'static {
    /// The job that tells people.
    const JOB: &'static str;
    /// The domain the job is one of.
    const DOMAIN: JobDomain;

    /// Tells everybody who is to hear of it through `telling`, or nobody when it is no longer so.
    /// An error says that it could not be read what is to be said, or to whom: the job runs again.
    async fn tell(
        &self,
        deps: &ExecutorDeps,
        telling: &mut Telling<'_>,
    ) -> Result<(), HandlerError>;

    /// The notice under `name`, to be written down with its change.
    fn owed(&self, name: impl Into<String>) -> OwedNotice {
        OwedNotice::new(Self::JOB, name, json!(self))
    }
}

/// Registers the job that tells people of `N`, which the catalog does not have yet.
pub fn register_notice<N: Notice>(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    registry.register_extra_jobs(NoticeJob::<N>::SPECS);
    register_notice_of_the_catalog::<N>(registry, deps);
}

/// Registers what runs the job of `N`, one that the catalog has.
pub fn register_notice_of_the_catalog<N: Notice>(
    registry: &mut DomainExecutorRegistry,
    deps: &ExecutorDeps,
) {
    let job = NoticeJob::<N> {
        deps: deps.clone(),
        notice: PhantomData,
    };
    registry.register_job(N::JOB, Arc::new(job));
}

/// An email to a project's owners that is as true later as when it was written.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectOwnersEmail {
    /// The project.
    pub project_id: Uuid,
    /// The email's subject, as it stands.
    pub subject: String,
    /// What it says, as plain text (escaped and broken into lines when emailed).
    pub html: String,
}

#[async_trait]
impl Notice for ProjectOwnersEmail {
    const JOB: &'static str = "OwnerNotifications:EmailProjectOwners";
    const DOMAIN: JobDomain = JobDomain::OwnerNotifications;

    async fn tell(
        &self,
        _deps: &ExecutorDeps,
        telling: &mut Telling<'_>,
    ) -> Result<(), HandlerError> {
        telling
            .email_project_owners(
                self.project_id,
                &self.subject,
                &SafeHtml::new().lines(&self.html),
            )
            .await
    }
}

/// Runs the job of one kind of notice.
struct NoticeJob<N> {
    deps: ExecutorDeps,
    notice: PhantomData<fn() -> N>,
}

impl<N: Notice> NoticeJob<N> {
    const SPECS: &'static [JobSpec] = &[JobSpec {
        name: N::JOB,
        domain: N::DOMAIN,
        kind: JobKind::OneOff,
        queue: QueueName::Worker,
        timeout_ms: 300_000,
        allow_overlap: false,
        is_enterprise: false,
    }];
}

impl<N: Notice> fmt::Debug for NoticeJob<N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NoticeJob")
            .field("job", &N::JOB)
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl<N: Notice> DomainJobExecutor for NoticeJob<N> {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let told = tell_notice::<N>(&self.deps, ctx).await?;
        Ok(JobExecutionResult {
            records_processed: told,
            summary: format!("{}: {told} told.", N::JOB),
        })
    }
}

/// Runs the job of a notice: how many readers it told.
async fn tell_notice<N: Notice>(
    deps: &ExecutorDeps,
    ctx: &WorkerJobContext,
) -> Result<u64, HandlerError> {
    let text = |field: &str| ctx.payload.get(field).and_then(Value::as_str);
    let data = ctx.payload.get("data").unwrap_or(&Value::Null);
    let notice: N = serde_json::from_value(data.clone()).map_err(failed)?;
    // A job queued by a server before this one has no name: its data are the same at each run.
    let name = text("notice").map_or_else(|| format!("{} {data}", N::JOB), str::to_string);
    let owed_since = text("owedSince")
        .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
        .map_or_else(Utc::now, |at| at.with_timezone(&Utc));
    let mut telling = Telling {
        deps,
        ctx,
        name: &name,
        owed_since,
        told: 0,
        not_told: Vec::new(),
        claimed: None,
        has_mail_server: None,
        waits_for_a_mail_server: false,
    };
    let is_told = notice.tell(deps, &mut telling).await;
    telling.give_claim_back().await;
    is_told?;
    let told = telling.end()?;
    if let Err(error) = forget_old_readers(&deps.pool).await {
        tracing::warn!(%error, "Who had the notices that are long over could not be cleared away");
    }
    Ok(told)
}

/// The reader a person is.
fn person(id: Uuid) -> String {
    format!("{PERSON}{id}")
}

/// What became of a message that needs no other try.
enum Sent {
    /// It was taken.
    Taken,
    /// No try will send it.
    Never,
}

/// What became of a reader in a run.
enum Turn {
    /// They were told.
    Told,
    /// They had the notice already.
    HadIt,
    /// No try reaches them.
    Unreachable,
    /// The next run tells them; why this one did not.
    Waits(String),
}

/// Has `send` tell `reader` of `notice`, unless they have it already. When it fails, nothing took
/// the message, and they are still to be told.
async fn take_turn(
    pool: &PgPool,
    notice: &str,
    reader: &str,
    send: impl Future<Output = Result<Sent, String>> + Send,
) -> Turn {
    match take_reader(pool, notice, reader).await {
        Ok(true) => {}
        Ok(false) => return Turn::HadIt,
        Err(error) => return Turn::Waits(error.to_string()),
    }
    match send.await {
        Ok(Sent::Taken) => Turn::Told,
        Ok(Sent::Never) => {
            if let Err(error) = note_unreachable(pool, notice, reader).await {
                tracing::warn!(notice, reader, %error, "Somebody counts as told of a notice who is not");
            }
            Turn::Unreachable
        }
        Err(reason) => {
            give_back(pool, notice, reader).await;
            Turn::Waits(reason)
        }
    }
}

/// Notes that `reader` does not have `notice` after all.
async fn give_back(pool: &PgPool, notice: &str, reader: &str) {
    for attempt in 1..=GIVE_BACK_TRIES {
        match give_reader_back(pool, notice, reader).await {
            Ok(()) => return,
            Err(error) if attempt == GIVE_BACK_TRIES => tracing::error!(
                notice,
                reader,
                %error,
                "Somebody could not be told of a notice, and it could not be noted either: they are not told again"
            ),
            Err(_) => tokio::time::sleep(Duration::from_secs(1)).outside().await,
        }
    }
}

/// Tells the person of `request` by every method that their settings turn on. With
/// `is_emailed_by_default`, somebody who never chose is emailed. They are told once one method was,
/// or when none is on.
async fn tell_person(
    pool: PgPool,
    service: UserNotificationService,
    request: SendUserNotificationRequest,
    is_emailed_by_default: bool,
) -> Result<Sent, String> {
    if is_emailed_by_default {
        UserNotificationService::ensure_default_email_notification_setting(
            &pool,
            request.project_id,
            request.user_id,
            &request.event_type,
        )
        .await
        .map_err(|error| error.to_string())?;
    }
    let on_its_way = service.start_user_notification(&request).await;
    let on_its_way = on_its_way.map_err(|error| error.to_string())?;
    let told = on_its_way.told().outside().await;
    if told.attempted > 0 && told.succeeded == 0 {
        return Err(format!("none of {} methods took it", told.attempted));
    }
    Ok(Sent::Taken)
}

/// A notice while it is told: each of its readers has it once, however often its job runs.
#[derive(Debug)]
pub struct Telling<'a> {
    deps: &'a ExecutorDeps,
    ctx: &'a WorkerJobContext,
    name: &'a str,
    owed_since: DateTime<Utc>,
    told: u64,
    /// Why each of those who still wait has it not.
    not_told: Vec<String>,
    /// What no other notice is told under for a while ([`Self::claim`]).
    claimed: Option<String>,
    /// Whether the server can send an email at all, once it was asked.
    has_mail_server: Option<bool>,
    waits_for_a_mail_server: bool,
}

impl Telling<'_> {
    /// Has `send` tell `reader`, unless they have the notice already. When `send` fails, nothing
    /// took the message, and the next run tells them. Whether they have it now.
    pub async fn tell(
        &mut self,
        reader: &str,
        send: impl Future<Output = Result<(), String>> + Send + 'static,
    ) -> bool {
        self.give(reader, async { send.await.map(|()| Sent::Taken) })
            .await
    }

    /// [`Self::tell`] with a message that may never be sent.
    async fn give(
        &mut self,
        reader: &str,
        send: impl Future<Output = Result<Sent, String>> + Send + 'static,
    ) -> bool {
        let turn = self.turn_of(reader.to_string(), send).await;
        self.note(reader, turn)
    }

    /// The turn of `reader`, which goes to its end also when this run is cut off. Past the run's
    /// deadline it does not begin.
    fn turn_of(
        &self,
        reader: String,
        send: impl Future<Output = Result<Sent, String>> + Send + 'static,
    ) -> impl Future<Output = Turn> + Send + 'static {
        let (pool, notice) = (self.deps.pool.clone(), self.name.to_string());
        let deadline = self.ctx.deadline.clone();
        async move {
            if deadline.has_passed() {
                return Turn::Waits("the run was over before their turn".to_string());
            }
            let (ended, end) = oneshot::channel();
            notices_on_their_way::start(async move {
                // Nobody may wait for it any more.
                let _ = ended.send(take_turn(&pool, &notice, &reader, send).await);
            });
            let turn = end.outside().await;
            turn.unwrap_or_else(|_| Turn::Waits("telling them broke off".to_string()))
        }
    }

    /// Notes what became of `reader`. Whether they have the notice.
    fn note(&mut self, reader: &str, turn: Turn) -> bool {
        match turn {
            Turn::Told => {
                self.told += 1;
                true
            }
            Turn::HadIt => true,
            Turn::Unreachable => false,
            Turn::Waits(reason) => {
                self.not_told.push(format!("{reader}: {reason}"));
                false
            }
        }
    }

    /// Notes that it could not be found out, for `reason`, whether the person `id` is to hear of
    /// the notice, or how: the next run asks again.
    pub fn ask_again_about(&mut self, id: Uuid, reason: impl fmt::Display) {
        self.not_told.push(format!("{}: {reason}", person(id)));
    }

    /// Claims `key` for this notice, for one that goes out at most once in a `window`. False when
    /// another was told under it since. The claim is given back as long as nobody has this one,
    /// and a cache that does not answer holds up nothing.
    pub async fn claim(&mut self, key: &str, window: Duration) -> bool {
        let claims = self.deps.effective_claims();
        let set = || claims.set_if_absent(key, self.name.to_string(), window);
        let claimed = async {
            // A run of this notice may have been cut off, or told only some of its readers.
            Ok::<_, CacheError>(
                set().await? || (claims.delete_if_value(key, self.name).await? && set().await?),
            )
        };
        match claimed.await {
            Ok(false) => false,
            Ok(true) => {
                self.claimed = Some(key.to_string());
                true
            }
            Err(error) => {
                tracing::warn!(notice = self.name, %error, "Whether another notice was told lately could not be read, so this one is told");
                true
            }
        }
    }

    /// Gives back what this notice claimed when nobody has it: the next one may be told.
    async fn give_claim_back(&mut self) {
        let Some(key) = self.claimed.take() else {
            return;
        };
        let claims = self.deps.effective_claims();
        let given_back = match self.has_told_somebody().await {
            Ok(true) => return,
            Ok(false) => claims
                .delete_if_value(&key, self.name)
                .await
                .map_err(failed),
            Err(error) => Err(error),
        };
        if let Err(error) = given_back {
            tracing::warn!(notice = self.name, %error, "The claim of a notice that nobody has could not be given back");
        }
    }

    /// How long the notice is owed already.
    pub fn waited(&self) -> chrono::Duration {
        Utc::now() - self.owed_since
    }

    /// Whether somebody has the notice, by this run or one before.
    pub async fn has_told_somebody(&self) -> Result<bool, HandlerError> {
        self.count_told("").await.map(|told| told > 0)
    }

    /// How many people have the notice, by this run or one before.
    pub async fn people_told(&self) -> Result<usize, HandlerError> {
        self.count_told(PERSON).await
    }

    async fn count_told(&self, kind: &str) -> Result<usize, HandlerError> {
        let told = count_told(&self.deps.pool, self.name, kind).await;
        told.map(|told| usize::try_from(told).unwrap_or_default())
            .map_err(failed)
    }

    /// Whether it can be said now who was told: everybody has the notice whom this server can
    /// tell, or this was the last try.
    pub fn is_over(&self) -> bool {
        self.not_told.is_empty() || self.ctx.is_last_attempt()
    }

    /// Tells the person of each of `requests` by every method that their own settings turn on, all
    /// at the same time. With `is_emailed_by_default`, somebody who never chose is emailed. They
    /// have the notice once one method took it, or when none is on.
    pub async fn tell_people(
        &mut self,
        service: &UserNotificationService,
        requests: Vec<SendUserNotificationRequest>,
        is_emailed_by_default: bool,
    ) {
        let turns: Vec<_> = requests
            .into_iter()
            .map(|request| {
                let (pool, service) = (self.deps.pool.clone(), service.clone());
                let reader = person(request.user_id);
                let send = tell_person(pool, service, request, is_emailed_by_default);
                let turn = self.turn_of(reader.clone(), send);
                async move { (reader, turn.await) }
            })
            .collect();
        let waiting = self.not_told.len();
        let mut turns = stream::iter(turns).buffer_unordered(TOLD_AT_ONCE);
        while let Some((reader, turn)) = turns.next().await {
            self.note(&reader, turn);
        }
        self.wait_for_a_mail_server_after(waiting).await;
    }

    /// Notes that these people could not be told by any method that their settings turn on, and
    /// why, for a notice that keeps by itself whom it told: the next run tells them.
    pub async fn tell_later(&mut self, not_told: Vec<(Uuid, String)>) {
        let waiting = self.not_told.len();
        for (id, reason) in not_told {
            self.ask_again_about(id, reason);
        }
        self.wait_for_a_mail_server_after(waiting).await;
    }

    /// Has those who could not be told after the first `waiting` wait for a mail server, on a
    /// server without one.
    async fn wait_for_a_mail_server_after(&mut self, waiting: usize) {
        if self.not_told.len() > waiting && !self.has_mail_server().await {
            self.not_told.truncate(waiting);
            self.waits_for_a_mail_server = true;
        }
    }

    /// Emails each Project Owner of `project_id` that has an address `html` under `subject`.
    pub async fn email_project_owners(
        &mut self,
        project_id: Uuid,
        subject: &str,
        html: &SafeHtml,
    ) -> Result<(), HandlerError> {
        self.email_each_project_owner(project_id, &simple_message(subject, html))
            .await
    }

    /// Emails `envelope` to each Project Owner of `project_id` that has an address.
    pub async fn email_each_project_owner(
        &mut self,
        project_id: Uuid,
        envelope: &EmailEnvelope,
    ) -> Result<(), HandlerError> {
        let owners = project_people::owners(&self.deps.service, project_id).await;
        self.email_people(project_id, owners.map_err(failed)?, envelope)
            .await;
        Ok(())
    }

    /// Emails `envelope` to each of `people` of `project_id` that has an address.
    pub async fn email_people(
        &mut self,
        project_id: Uuid,
        people: Vec<ProjectPerson>,
        envelope: &EmailEnvelope,
    ) {
        let mut has_somebody = false;
        for person in people {
            let address = person.email.as_deref().map(str::trim).unwrap_or_default();
            if !address.is_empty() {
                has_somebody = true;
                self.email_person(project_id, person.id, address, envelope.clone())
                    .await;
            }
        }
        if !has_somebody {
            tracing::warn!(
                notice = self.name,
                %project_id,
                "A project has nobody to tell of a notice"
            );
        }
    }

    /// Emails `envelope` to a person of `project_id`, for the project's Email Log.
    pub async fn email_person(
        &mut self,
        project_id: Uuid,
        person_id: Uuid,
        address: &str,
        envelope: EmailEnvelope,
    ) {
        self.email_person_one(project_id, person_id, "", address, envelope)
            .await;
    }

    /// [`Self::email_person`] for a notice that is several emails to a person: the one that is
    /// about `what`.
    pub async fn email_person_one(
        &mut self,
        project_id: Uuid,
        person_id: Uuid,
        what: &str,
        address: &str,
        envelope: EmailEnvelope,
    ) {
        let options = EmailSendOptions {
            project_id: Some(project_id.to_string()),
            about: EmailAbout {
                user_id: Some(person_id.to_string()),
                ..EmailAbout::default()
            },
            ..EmailSendOptions::default()
        };
        let reader = format!("{}{what}", person(person_id));
        self.email(&reader, address, envelope, &options).await;
    }

    /// Emails `envelope` to `address`, which is of nobody that is known, for the Email Log of
    /// `project_id`. Who has the notice is kept without the address itself.
    pub async fn email_address(
        &mut self,
        project_id: Uuid,
        address: &str,
        envelope: EmailEnvelope,
    ) {
        let options = EmailSendOptions {
            project_id: Some(project_id.to_string()),
            ..EmailSendOptions::default()
        };
        let reader = format!("address:{}", hex::encode(Sha256::digest(address)));
        self.email(&reader, address, envelope, &options).await;
    }

    /// Emails `envelope` to `address`, which `reader` reads. An email that no try will send is
    /// logged, and not tried again.
    pub async fn email(
        &mut self,
        reader: &str,
        address: &str,
        envelope: EmailEnvelope,
        options: &EmailSendOptions,
    ) {
        if !self.has_mail_server().await {
            self.waits_for_a_mail_server = true;
            return;
        }
        let mail = self.deps.effective_mail_service();
        let email = OutgoingEmail {
            to_email: address.to_string(),
            envelope,
            ..OutgoingEmail::default()
        };
        let (options, notice) = (options.clone(), self.name.to_string());
        let to = reader.to_string();
        let send = async move {
            match mail.send(&email, &options).await {
                Ok(()) => Ok(Sent::Taken),
                Err(error) if is_never_sent(&error) => {
                    tracing::error!(notice, reader = to, %error, "An email about a notice is not sent");
                    Ok(Sent::Never)
                }
                Err(error) => Err(error.to_string()),
            }
        };
        self.give(reader, send).await;
    }

    /// Whether the server can send an email at all. What cannot be read is found out by sending.
    async fn has_mail_server(&mut self) -> bool {
        if let Some(has) = self.has_mail_server {
            return has;
        }
        let mail = self.deps.effective_mail_service();
        let has = mail.is_server_email_configured().await.unwrap_or(true);
        *self.has_mail_server.insert(has)
    }

    /// How many readers this run told. Fails when somebody still waits for the notice, so that
    /// its job runs again.
    fn end(self) -> Result<u64, HandlerError> {
        if !self.not_told.is_empty() {
            return Err(HandlerError::Failed(format!(
                "{} of those who are to have the notice {} could not be told: {}",
                self.not_told.len(),
                self.name,
                self.not_told.join("; ")
            )));
        }
        if self.waits_for_a_mail_server {
            let waited = self.waited();
            if waited.num_days() < WAIT_FOR_A_MAIL_SERVER_DAYS {
                let [shortest, longest] = WAITS_FOR_A_MAIL_SERVER;
                return Err(HandlerError::NotItsTurn {
                    wait: (waited.to_std().unwrap_or_default()).clamp(shortest, longest),
                    reason: format!("the server has no mail server to send {} with", self.name),
                });
            }
            tracing::warn!(
                notice = self.name,
                "A notice was emailed to nobody: the server has no mail server"
            );
        }
        Ok(self.told)
    }
}

/// Whether no later try will send an email that failed with `error`: its project is blocked, or
/// the email itself is wrong.
fn is_never_sent(error: &EmailSendError) -> bool {
    matches!(
        error,
        EmailSendError::ProjectBlocked(_)
            | EmailSendError::Render(_)
            | EmailSendError::Mail(EmailError::Validation(_) | EmailError::Template(_))
    )
}

/// `html` as an email of OneUptime's own, under `subject` as it stands.
pub fn simple_message(subject: &str, html: &SafeHtml) -> EmailEnvelope {
    EmailEnvelope::simple_message(subject, html)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::retry_backoff_of;
    use crate::test_helpers::test_deps;
    use crate::testing::{run_owed_notices, seed_project};
    use ou_cache::testing::ValkeyAway;
    use ou_notifications::test_mail::TestMail;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A notice to the owners of a project, as long as the project has its name.
    #[derive(Debug, Serialize, Deserialize)]
    struct ProjectNamed {
        project_id: Uuid,
        name: String,
    }

    #[async_trait]
    impl Notice for ProjectNamed {
        const JOB: &'static str = "Test:TellOwnersOfName";
        const DOMAIN: JobDomain = JobDomain::Maintenance;

        async fn tell(
            &self,
            deps: &ExecutorDeps,
            telling: &mut Telling<'_>,
        ) -> Result<(), HandlerError> {
            let name: Option<String> =
                sqlx::query_scalar(r#"SELECT "name" FROM "Project" WHERE "_id" = $1"#)
                    .bind(self.project_id)
                    .fetch_optional(&deps.pool)
                    .await
                    .map_err(failed)?;
            if name.as_deref() != Some(&self.name) {
                return Ok(());
            }
            telling
                .email_project_owners(
                    self.project_id,
                    &self.name,
                    &SafeHtml::new().text("It has a name."),
                )
                .await
        }
    }

    /// The project Acme with two owners, Ada and Ben, and the notice of its name written down.
    async fn acme(pool: &PgPool) -> Result<Uuid, Box<dyn std::error::Error>> {
        let (project_id, _) = seed_project(pool, &["ada", "ben"]).await?;
        let notice = ProjectNamed {
            project_id,
            name: "Acme".to_string(),
        };
        notice.owed("named:acme").write_down(pool).await?;
        Ok(project_id)
    }

    fn registry(deps: &ExecutorDeps) -> DomainExecutorRegistry {
        let mut registry = DomainExecutorRegistry::ported_only();
        register_notice::<ProjectNamed>(&mut registry, deps);
        registry
    }

    async fn owed(pool: &PgPool) -> Result<i64, sqlx::Error> {
        let count = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "ou_jobs""#);
        count.fetch_one(pool).await
    }

    #[tokio::test]
    async fn whoever_could_not_be_told_is_told_by_the_next_run_and_nobody_twice() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let mail = TestMail::default();
        let deps = test_deps(pool.clone());
        let deps = deps.clone().with_mail_service(mail.service(deps.service));
        let registry = registry(&deps);
        acme(&pool).await?;

        // The first of the two emails is refused: the second goes out all the same.
        mail.refuse(1);
        let failures = run_owed_notices(&registry, &pool).await?;
        assert_eq!(failures.len(), 1, "{failures:?}");
        assert!(failures[0].contains("1 of those"), "{failures:?}");
        assert_eq!(mail.taken().len(), 1);
        assert_eq!(owed(&pool).await?, 1);

        assert!(run_owed_notices(&registry, &pool).await?.is_empty());
        let mut told: Vec<String> = mail.taken().into_iter().map(|(to, _)| to).collect();
        told.sort_unstable();
        assert_eq!(told, ["ada@example.com", "ben@example.com"]);
        assert_eq!(owed(&pool).await?, 0);
        Ok(())
    }

    #[tokio::test]
    async fn a_notice_that_cannot_be_given_does_not_hold_up_another() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let mail = TestMail::default();
        let deps = test_deps(pool.clone());
        let deps = deps.clone().with_mail_service(mail.service(deps.service));
        let registry = registry(&deps);
        for owner in ["ada", "ben"] {
            let (project_id, _) = seed_project(&pool, &[owner]).await?;
            let name = "Acme".to_string();
            let notice = ProjectNamed { project_id, name };
            let owed = notice.owed(format!("named:{project_id}"));
            owed.write_down(&pool).await?;
        }
        let told = || mail.taken().into_iter().map(|(to, _)| to);

        mail.refuse_address("ada@example.com");
        assert_eq!(run_owed_notices(&registry, &pool).await?.len(), 1);
        assert_eq!(told().collect::<Vec<_>>(), ["ben@example.com"]);

        mail.take_every_address();
        assert!(run_owed_notices(&registry, &pool).await?.is_empty());
        let expected = ["ben@example.com", "ada@example.com"];
        assert_eq!(told().collect::<Vec<_>>(), expected);
        Ok(())
    }

    #[tokio::test]
    async fn an_email_that_is_never_sent_is_not_tried_again_and_tells_nobody() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let mail = TestMail::default();
        let deps = test_deps(pool.clone());
        let deps = deps.clone().with_mail_service(mail.service(deps.service));
        let project = acme(&pool).await?;
        sqlx::query(r#"UPDATE "Project" SET "isBlocked" = TRUE WHERE "_id" = $1"#)
            .bind(project)
            .execute(&pool)
            .await?;
        assert!(run_owed_notices(&registry(&deps), &pool).await?.is_empty());
        assert!(mail.taken().is_empty());
        assert_eq!(owed(&pool).await?, 0);
        assert_eq!(count_told(&pool, "named:acme", PERSON).await?, 0);
        Ok(())
    }

    #[tokio::test]
    async fn a_notice_that_is_no_longer_so_is_given_to_nobody() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let mail = TestMail::default();
        let deps = test_deps(pool.clone());
        let deps = deps.clone().with_mail_service(mail.service(deps.service));
        let project = acme(&pool).await?;
        sqlx::query(r#"UPDATE "Project" SET "name" = 'Other' WHERE "_id" = $1"#)
            .bind(project)
            .execute(&pool)
            .await?;
        let registry = registry(&deps);
        assert!(run_owed_notices(&registry, &pool).await?.is_empty());
        assert!(mail.taken().is_empty());
        assert_eq!(owed(&pool).await?, 0);
        Ok(())
    }

    /// A notice to the owners of a project that goes out once a day.
    #[derive(Debug, Serialize, Deserialize)]
    struct OnceADay {
        project_id: Uuid,
    }

    #[async_trait]
    impl Notice for OnceADay {
        const JOB: &'static str = "Test:TellOwnersOnceADay";
        const DOMAIN: JobDomain = JobDomain::Maintenance;

        async fn tell(
            &self,
            _deps: &ExecutorDeps,
            telling: &mut Telling<'_>,
        ) -> Result<(), HandlerError> {
            let day = Duration::from_secs(24 * 60 * 60);
            let claim = format!("once-a-day-{}", self.project_id);
            if !telling.claim(&claim, day).await {
                return Ok(());
            }
            telling
                .email_project_owners(
                    self.project_id,
                    "Look at it",
                    &SafeHtml::new().text("It is so."),
                )
                .await
        }
    }

    #[tokio::test]
    async fn a_day_is_claimed_only_by_a_notice_that_somebody_has() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let mail = TestMail::default();
        let deps = test_deps(pool.clone());
        let deps = deps.clone().with_mail_service(mail.service(deps.service));
        let mut registry = DomainExecutorRegistry::ported_only();
        register_notice::<OnceADay>(&mut registry, &deps);
        let (project_id, _) = seed_project(&pool, &["ada", "ben"]).await?;
        let write = |name: &'static str| {
            let owed = OnceADay { project_id }.owed(name);
            let pool = pool.clone();
            async move { owed.write_down(&pool).await }
        };

        // Nobody could be told, so the day is as free as before.
        write("first").await?;
        mail.refuse(2);
        assert_eq!(run_owed_notices(&registry, &pool).await?.len(), 1);
        let claim = format!("once-a-day-{project_id}");
        let claims = deps.effective_claims();
        assert_eq!(claims.take(&claim).await?, None);

        // Ada is told, so it is the day's: no other notice goes out, and its own next run does.
        mail.refuse_address("ben@example.com");
        assert_eq!(run_owed_notices(&registry, &pool).await?.len(), 1);
        write("second").await?;
        assert_eq!(run_owed_notices(&registry, &pool).await?.len(), 1);
        mail.take_every_address();
        assert!(run_owed_notices(&registry, &pool).await?.is_empty());
        let told: Vec<String> = mail.taken().into_iter().map(|(to, _)| to).collect();
        assert_eq!(told, ["ada@example.com", "ben@example.com"]);
        assert_eq!(claims.take(&claim).await?.as_deref(), Some("first"));
        Ok(())
    }

    #[tokio::test]
    async fn claims_that_cannot_be_read_hold_up_no_notice() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let mail = TestMail::default();
        let deps = test_deps(pool.clone()).with_claims(Arc::new(ValkeyAway));
        let deps = deps.clone().with_mail_service(mail.service(deps.service));
        let mut registry = DomainExecutorRegistry::ported_only();
        register_notice::<OnceADay>(&mut registry, &deps);
        let (project_id, _) = seed_project(&pool, &["ada"]).await?;
        OnceADay { project_id }
            .owed("a day")
            .write_down(&pool)
            .await?;
        assert!(run_owed_notices(&registry, &pool).await?.is_empty());
        assert_eq!(mail.taken().len(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn a_notice_waits_until_the_server_has_a_mail_server() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let deps = test_deps(pool.clone());
        acme(&pool).await?;
        let without = run_owed_notices(&registry(&deps), &pool).await?;
        assert_eq!(without.len(), 1);
        assert!(without[0].contains("no mail server"), "{without:?}");

        let mail = TestMail::default();
        let deps = deps.clone().with_mail_service(mail.service(deps.service));
        assert!(run_owed_notices(&registry(&deps), &pool).await?.is_empty());
        assert_eq!(mail.taken().len(), 2);
        Ok(())
    }

    #[test]
    fn a_notice_is_tried_again_after_a_minute() {
        let payload = OwedNotice::new("Test:Tell", "test", json!({})).payload();
        let (first, longest) = retry_backoff_of(&QueueName::Worker.policy(), &payload);
        assert_eq!(first, Duration::from_secs(60));
        assert_eq!(longest, Duration::MAX);
    }

    #[tokio::test]
    async fn project_owners_email_escapes_html_in_message() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let mail = TestMail::default();
        let deps = test_deps(pool.clone());
        let deps = deps.clone().with_mail_service(mail.service(deps.service));
        let mut registry = DomainExecutorRegistry::ported_only();
        register_notice::<ProjectOwnersEmail>(&mut registry, &deps);
        let (project_id, _) = seed_project(&pool, &["ada"]).await?;
        let email = ProjectOwnersEmail {
            project_id,
            subject: "Failure <raw>".to_string(),
            html: "Last error: <script>alert(1)</script>\nSecond line".to_string(),
        };
        email.owed("erasure-failed:test").write_down(&pool).await?;
        assert!(run_owed_notices(&registry, &pool).await?.is_empty());
        let bodies = mail.bodies();
        assert_eq!(bodies.len(), 1);
        assert!(
            bodies[0].contains("&lt;script&gt;alert(1)&lt;/script&gt;<br/>Second line"),
            "body was: {}",
            bodies[0]
        );
        assert!(
            !bodies[0].contains("<script>"),
            "raw script tag leaked into body: {}",
            bodies[0]
        );
        Ok(())
    }
}
