//! READY: once nginx runs and each set of certificates has been copied once
//! since this process started (`CertificateFetch.js`'s `readinessProblem`,
//! `CertificateSync.assertFirstCopyDone`).
//!
//! A new pod starts with no certificates, and serves no custom domain until
//! it has them, so readiness waits for each set's first copy, and for
//! nothing after it: from then on the files on disk keep serving, whatever
//! happens to the app or PostgreSQL. Readiness stops waiting
//! [`FIRST_COPY_GRACE`](crate::FIRST_COPY_GRACE) after the first copy began,
//! and says so: an ingress that serves its custom domains late is better than
//! one that never comes up. Liveness asks nothing of either.

use std::path::Path;

use tokio::time::Instant;

use crate::{Log, LogLevel, FIRST_COPY_GRACE};

/// JavaScript's `Number.MAX_SAFE_INTEGER`.
const MAXIMUM_SAFE_INTEGER: u64 = (1 << 53) - 1;

/// Whether nginx's master process runs, as `NginxHealthCheck` asks: why
/// not, or `None` when it does. With no PID file this is not the ingress's
/// container, and nothing is asked.
pub async fn nginx_problem(pid_file: &Path) -> Option<String> {
    let shown = pid_file.display();
    let raw = match tokio::fs::read(pid_file).await {
        Ok(raw) => String::from_utf8_lossy(&raw).into_owned(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
        Err(error) => {
            return Some(format!(
                "Unable to read nginx PID file at {shown}: {}.",
                crate::files::node_error(&error, "open", pid_file)
            ))
        }
    };
    let trimmed = ou_admin::text::js_trim(&raw);
    if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return Some(format!("Invalid nginx PID file contents at {shown}."));
    }
    // Number.isSafeInteger(pid) && pid > 0
    let pid = trimmed
        .parse::<u64>()
        .ok()
        .filter(|pid| (1..=MAXIMUM_SAFE_INTEGER).contains(pid));
    let Some(pid) = pid else {
        return Some(format!("Invalid nginx master PID {trimmed} in {shown}."));
    };
    let running = i32::try_from(pid)
        .ok()
        .and_then(rustix::process::Pid::from_raw)
        .map(rustix::process::test_kill_process);
    match running {
        // EPERM: it runs, as another user.
        Some(Ok(()) | Err(rustix::io::Errno::PERM)) => None,
        // A PID no process can have, as process.kill refuses it.
        _ => Some(format!("Nginx master process (PID {pid}) is not running.")),
    }
}

/// The sets as a sentence: "a", "a and b", "a, b and c".
pub fn describe(descriptions: &[&str]) -> String {
    match descriptions {
        [] => String::new(),
        [one] => (*one).to_string(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

/// Which sets have been copied once since this process started.
#[derive(Debug)]
pub struct FirstCopies {
    descriptions: Vec<&'static str>,
    copied: Vec<bool>,
    started_at: Option<Instant>,
    grace_said: bool,
    from: &'static str,
    keep_trying: &'static str,
}

impl FirstCopies {
    /// No set copied yet of those `descriptions` name, copied from the app
    /// ("The copies keep trying.") or the database ("The jobs keep trying.").
    pub fn new(
        descriptions: Vec<&'static str>,
        from: &'static str,
        keep_trying: &'static str,
    ) -> Self {
        let copied = vec![false; descriptions.len()];
        Self {
            descriptions,
            copied,
            started_at: None,
            grace_said: false,
            from,
            keep_trying,
        }
    }

    /// A copy begins at `now`: the first one starts the grace.
    pub fn begin(&mut self, now: Instant) {
        self.started_at.get_or_insert(now);
    }

    /// When the first copy began.
    pub fn started_at(&self) -> Option<Instant> {
        self.started_at
    }

    /// Whether set `set` has been copied once.
    pub fn has_copied(&self, set: usize) -> bool {
        self.copied.get(set).copied().unwrap_or(false)
    }

    /// Set `set` has been copied: whether every set now has, for the first
    /// time.
    pub fn mark_copied(&mut self, set: usize) -> bool {
        match self.copied.get_mut(set) {
            Some(copied) if !*copied => {
                *copied = true;
                self.copied.iter().all(|copied| *copied)
            }
            _ => false,
        }
    }

    /// The sets not copied yet, described.
    fn waiting_for(&self) -> Vec<&'static str> {
        self.descriptions
            .iter()
            .zip(&self.copied)
            .filter(|(_, copied)| !**copied)
            .map(|(description, _)| *description)
            .collect()
    }

    /// Why the ingress is not ready for its certificates at `now`, or `None`
    /// when it is. `refusal` is why the app refused, while it has never
    /// answered: the database fallback takes over then, so the grace does
    /// not make the ingress ready.
    pub fn problem(
        &mut self,
        now: Instant,
        refusal: Option<&str>,
        log: &dyn Log,
    ) -> Option<String> {
        let waiting_for = self.waiting_for();
        if waiting_for.is_empty() {
            return None;
        }
        let grace_over = self
            .started_at
            .is_some_and(|started| now.saturating_duration_since(started) >= FIRST_COPY_GRACE);
        if !grace_over {
            return Some(format!(
                "Not ready: copying {} from the {} to disk.",
                describe(&waiting_for),
                self.from
            ));
        }
        if let Some(refusal) = refusal {
            return Some(format!("Not ready: {refusal}."));
        }
        if !self.grace_said {
            self.grace_said = true;
            log.say(
                LogLevel::Error,
                &format!(
                    "Ready without {}: they could not be copied from the {} in {} minutes. Until they are, TLS fails for the domains whose certificates are not on disk. {}",
                    describe(&waiting_for),
                    self.from,
                    FIRST_COPY_GRACE.as_secs() / 60,
                    self.keep_trying
                ),
            );
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MemoryLog;
    use std::time::Duration;

    #[test]
    fn sets_are_described_as_a_sentence() {
        assert_eq!(describe(&[]), "");
        assert_eq!(describe(&["a"]), "a");
        assert_eq!(describe(&["a", "b"]), "a and b");
        assert_eq!(describe(&["a", "b", "c"]), "a, b and c");
    }

    #[tokio::test]
    async fn ready_once_each_set_is_copied_or_the_grace_is_over() {
        let log = MemoryLog::new();
        let mut copies = FirstCopies::new(vec!["one", "two"], "database", "The jobs keep trying.");
        let now = Instant::now();
        assert_eq!(
            copies.problem(now, None, &log).as_deref(),
            Some("Not ready: copying one and two from the database to disk.")
        );
        copies.begin(now);
        copies.begin(now + Duration::from_secs(1));
        assert_eq!(copies.started_at(), Some(now));
        assert!(!copies.mark_copied(0));
        assert!(!copies.mark_copied(0));
        assert!(!copies.mark_copied(7));
        assert!(copies.has_copied(0));
        assert!(!copies.has_copied(1));
        let later = now + FIRST_COPY_GRACE;
        assert_eq!(
            copies
                .problem(later, Some("the app refused"), &log)
                .as_deref(),
            Some("Not ready: the app refused.")
        );
        assert_eq!(copies.problem(later, None, &log), None);
        assert_eq!(copies.problem(later, None, &log), None);
        assert_eq!(
            log.at(LogLevel::Error),
            vec!["Ready without two: they could not be copied from the database in 5 minutes. Until they are, TLS fails for the domains whose certificates are not on disk. The jobs keep trying.".to_string()]
        );
        assert!(copies.mark_copied(1));
        assert_eq!(copies.problem(now, None, &log), None);
    }
}
