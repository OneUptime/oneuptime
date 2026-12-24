//! Settings of the installation a server keeps in memory between two reads of the database.

/// How long they are kept before they are read again, so within how long a server shows what
/// another one saved (`WHITE_LABEL_SETTINGS_CACHE_TTL_IN_MS`, `HELP_AND_SUPPORT_CACHE_TTL_MS`).
pub const GOVERNANCE_SETTINGS_CACHE_TTL_MS: i64 = 30_000;

/// How long the branding is not read again after a read of it failed
/// (`WHITE_LABEL_SETTINGS_RETRY_AFTER_FAILURE_IN_MS`).
pub const GOVERNANCE_SETTINGS_FAILURE_BACKOFF_MS: i64 = 5_000;

/// The settings last read or saved here. Every read has a number, so one that was on its way
/// when the settings changed never puts the old ones back.
#[derive(Debug)]
pub(super) struct SettingsCache<T> {
    last: Option<T>,
    read_at_ms: Option<i64>,
    failed_at_ms: Option<i64>,
    newest_read: u64,
    /// The newest read whose settings are kept, or that was already too old.
    settled_read: u64,
}

impl<T> Default for SettingsCache<T> {
    fn default() -> Self {
        Self {
            last: None,
            read_at_ms: None,
            failed_at_ms: None,
            newest_read: 0,
            settled_read: 0,
        }
    }
}

impl<T: Clone> SettingsCache<T> {
    /// A read starts: its number, for [`Self::finish_read`].
    pub(super) fn start_read(&mut self) -> u64 {
        self.newest_read += 1;
        self.newest_read
    }

    /// The read numbered `read` found `settings`, which are kept unless newer ones are.
    pub(super) fn finish_read(&mut self, read: u64, settings: T, now_ms: i64) {
        if read > self.settled_read {
            self.settled_read = read;
            self.last = Some(settings);
            self.read_at_ms = Some(now_ms);
        }
        self.failed_at_ms = None;
    }

    /// A read failed: the settings read before stay.
    pub(super) fn fail_read(&mut self, now_ms: i64) {
        self.failed_at_ms = Some(now_ms);
    }

    /// `settings` were saved here: they show at once, and reads on their way are too old.
    pub(super) fn keep_saved(&mut self, settings: T, now_ms: i64) {
        let write = self.start_read();
        self.finish_read(write, settings, now_ms);
    }

    /// The settings may have changed: they are read again before they are shown, and stay only
    /// for a read that fails.
    pub(super) fn forget(&mut self) {
        self.settled_read = self.start_read();
        self.read_at_ms = None;
    }

    /// The settings, while they are not old.
    pub(super) fn fresh(&self, now_ms: i64) -> Option<T> {
        self.read_at_ms
            .filter(|read_at_ms| now_ms - read_at_ms < GOVERNANCE_SETTINGS_CACHE_TTL_MS)
            .and_then(|_| self.last.clone())
    }

    /// The settings last read or saved, however old.
    pub(super) fn last(&self) -> Option<T> {
        self.last.clone()
    }

    /// Whether a read failed so shortly ago that another is not tried yet.
    pub(super) fn is_backing_off(&self, now_ms: i64) -> bool {
        self.failed_at_ms.is_some_and(|failed_at_ms| {
            now_ms - failed_at_ms < GOVERNANCE_SETTINGS_FAILURE_BACKOFF_MS
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_are_kept_for_thirty_seconds_and_through_a_failed_read() {
        let mut cache = SettingsCache::default();
        assert_eq!(cache.fresh(0), None);
        assert!(!cache.is_backing_off(0));

        let read = cache.start_read();
        cache.finish_read(read, "Acme", 1_000);
        assert_eq!(cache.fresh(30_999), Some("Acme"));
        assert_eq!(cache.fresh(31_000), None);

        cache.fail_read(31_000);
        assert_eq!(cache.last(), Some("Acme"));
        assert!(cache.is_backing_off(35_999));
        assert!(!cache.is_backing_off(36_000));

        let retry = cache.start_read();
        cache.finish_read(retry, "Acme Cloud", 32_000);
        assert!(!cache.is_backing_off(32_000));
        assert_eq!(cache.fresh(32_000), Some("Acme Cloud"));
    }

    #[test]
    fn a_read_on_its_way_when_the_settings_changed_never_puts_the_old_ones_back() {
        let mut cache = SettingsCache::default();
        let before_the_save = cache.start_read();
        cache.keep_saved("saved", 0);
        cache.finish_read(before_the_save, "old", 1);
        assert_eq!(cache.fresh(1), Some("saved"));

        let before_the_change = cache.start_read();
        cache.forget();
        assert_eq!(cache.fresh(1), None);
        cache.finish_read(before_the_change, "old", 2);
        assert_eq!(cache.fresh(2), None);
        assert_eq!(cache.last(), Some("saved"));

        // Of two reads, the one that started last is right, whichever ends first.
        let (older, newer) = (cache.start_read(), cache.start_read());
        cache.finish_read(newer, "new", 3);
        cache.finish_read(older, "old", 4);
        assert_eq!(cache.fresh(4), Some("new"));
    }
}
