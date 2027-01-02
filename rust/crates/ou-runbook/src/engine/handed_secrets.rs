//! The secrets that Runners were handed with jobs PostgreSQL keeps. It is read again when a Runner
//! answers; these hide what was changed or deleted there since.

use super::*;
use std::collections::VecDeque;

/// How long past its time limit a job's answer may still come.
const ANSWER_AWAITED_FOR: Duration = Duration::from_secs(60 * 60);

/// The most memory they take together, however many jobs are never answered.
const MOST_BYTES: usize = 16 * 1024 * 1024;

/// What keeping those of one job takes besides the secrets themselves.
const JOB_BYTES: usize = 1024;

/// What one job was handed.
struct Handed {
    job_id: Uuid,
    secrets: Vec<String>,
    until: DateTime<Utc>,
}

impl Handed {
    fn bytes(&self) -> usize {
        JOB_BYTES + self.secrets.iter().map(String::len).sum::<usize>()
    }
}

/// The oldest first. Past [`MOST_BYTES`] they give way.
#[derive(Default)]
pub(super) struct HandedSecrets(VecDeque<Handed>);

impl HandedSecrets {
    /// Keeps what a job was handed, in place of what was kept of it before.
    fn keep(&mut self, handed: Handed, now: DateTime<Utc>) {
        self.0
            .retain(|kept| now < kept.until && kept.job_id != handed.job_id);
        self.0.push_back(handed);
        let mut bytes: usize = self.0.iter().map(Handed::bytes).sum();
        while bytes > MOST_BYTES {
            let Some(oldest) = self.0.pop_front() else {
                return;
            };
            bytes -= oldest.bytes();
        }
    }

    fn of(&self, job_id: Uuid) -> Vec<String> {
        let handed = self.0.iter().find(|handed| handed.job_id == job_id);
        handed.map_or_else(Vec::new, |handed| handed.secrets.clone())
    }

    fn forget(&mut self, job_id: Uuid) {
        self.0.retain(|handed| handed.job_id != job_id);
    }
}

impl RunbookExecutionEngine {
    /// Keeps the secrets a Runner is handed with a job it just took, until its answer comes or is
    /// no longer awaited.
    pub(crate) fn keep_handed_secrets(
        &self,
        job: &RunnerJob,
        secrets: Vec<String>,
        now: DateTime<Utc>,
    ) {
        if self.attached_pg_store().is_none() {
            return self.set_job_resolved_secrets(job.job_id, secrets);
        }
        if secrets.is_empty() {
            return;
        }
        let taken_at = job.claimed_at.unwrap_or(job.created_at);
        let time_limit = Duration::from_millis(job.timeout_in_ms);
        let handed = Handed {
            job_id: job.job_id,
            secrets,
            until: taken_at + time_limit + ANSWER_AWAITED_FOR,
        };
        self.handed_secrets.write().keep(handed, now);
    }

    /// The secrets a stored job was handed, as far as this process handed them and has them still.
    pub(crate) fn handed_secrets(&self, job_id: Uuid) -> Vec<String> {
        self.handed_secrets.read().of(job_id)
    }

    /// Drops the secrets of a stored job, which has ended.
    pub(crate) fn forget_handed_secrets(&self, job_id: Uuid) {
        self.handed_secrets.write().forget(job_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn handed(job_id: Uuid, secret: &str, until: DateTime<Utc>) -> Handed {
        Handed {
            job_id,
            secrets: vec![secret.to_string()],
            until,
        }
    }

    #[test]
    fn secrets_are_kept_until_their_job_is_answered_or_its_answer_is_too_late() {
        let now = Utc::now();
        let hours = ChronoDuration::hours;
        let [answered, late, next] = [(); 3].map(|()| Uuid::new_v4());
        let mut kept = HandedSecrets::default();
        kept.keep(handed(answered, "one", now + hours(3)), now);
        kept.keep(handed(late, "two", now + hours(1)), now);
        kept.keep(handed(answered, "one and more", now + hours(3)), now);
        assert_eq!(kept.of(answered), ["one and more"]);
        assert_eq!(kept.of(late), ["two"]);
        kept.forget(answered);
        assert!(kept.of(answered).is_empty());
        assert_eq!(kept.of(late), ["two"]);
        kept.keep(handed(next, "three", now + hours(4)), now + hours(2));
        assert!(kept.of(late).is_empty());
        assert_eq!(kept.of(next), ["three"]);
    }

    #[test]
    fn the_secrets_of_jobs_nobody_answers_take_so_much_memory_and_no_more() {
        let now = Utc::now();
        for (jobs, characters) in [(20_000, 1), (40, 1024 * 1024)] {
            let secret = "x".repeat(characters);
            let mut kept = HandedSecrets::default();
            let mut last = Uuid::nil();
            for _ in 0..jobs {
                last = Uuid::new_v4();
                kept.keep(handed(last, &secret, now + ChronoDuration::hours(1)), now);
            }
            let bytes: usize = kept.0.iter().map(Handed::bytes).sum();
            assert!(bytes <= MOST_BYTES, "{bytes}");
            assert!(bytes > MOST_BYTES * 3 / 4, "{bytes}");
            assert_eq!(kept.of(last), [secret]);
        }
    }
}
