//! Per-scan and per-store time budgets for the names-and-addresses model (Node's
//! `Model/ModelBudget.ts` and `Types/DataSecurity/ScanWarningDuration.ts`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// Content scan of one store (bucket, database, dataset, search cluster): 2 minutes.
pub const CONTENT_SCAN_MODEL_TIME_IN_MS: f64 = 2.0 * 60.0 * 1000.0;

/// Hourly telemetry scan of a project (1 minute total) and each store within it (6 seconds).
pub const TELEMETRY_SCAN_MODEL_TIME_IN_MS: f64 = 60.0 * 1000.0;
pub const TELEMETRY_STORE_MODEL_TIME_IN_MS: f64 = 6.0 * 1000.0;

/// Re-reading a finding's records after its scan (occurrences, scrub proof, fix verification): 20s.
pub const REREAD_MODEL_TIME_IN_MS: f64 = 20.0 * 1000.0;

/// Scope determining a scan's model time budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BudgetScope {
    Content,
    Telemetry,
    Reread,
}

/// Which budget ran out first for a store.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RanOutBy {
    Scan,
    Store,
}

/// Formats a duration in milliseconds as a scan warning writes it in English
/// (`describeScanDuration` / `describeDuration`).
///
/// Whole minutes are written as minutes (`"1 minute"`, `"2 minutes"`); anything else is written
/// as seconds (`"1 second"`, `"6 seconds"`, `"90 seconds"`), with a floor of 1 second.
pub fn describe_duration(milliseconds: f64) -> String {
    let seconds = if milliseconds.is_finite() {
        ((milliseconds / 1000.0).round() as i64).max(1)
    } else {
        1
    };
    if seconds % 60 == 0 {
        let minutes = seconds / 60;
        if minutes == 1 {
            "1 minute".to_string()
        } else {
            format!("{minutes} minutes")
        }
    } else if seconds == 1 {
        "1 second".to_string()
    } else {
        format!("{seconds} seconds")
    }
}

#[derive(Debug, Default)]
struct StoreState {
    spent_ms: f64,
    to_read: usize,
    read: usize,
    unavailable: Option<String>,
    ran_out_by: Option<RanOutBy>,
}

#[derive(Debug)]
struct ModelStoreBudgetInner {
    scan: Arc<ModelBudgetInner>,
    limit_ms: f64,
    state: Mutex<StoreState>,
}

/// One store's share of a scan's model time (`ModelStoreBudget`).
#[derive(Debug, Clone)]
pub struct ModelStoreBudget {
    inner: Arc<ModelStoreBudgetInner>,
}

impl ModelStoreBudget {
    /// Model time this store may still spend in this scan.
    pub fn remaining_ms(&self) -> f64 {
        let spent = self
            .inner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .spent_ms;
        (self.inner.limit_ms - spent).min(self.inner.scan.remaining_ms())
    }

    /// Model time charged to this store so far.
    pub fn spent_ms(&self) -> f64 {
        self.inner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .spent_ms
    }

    /// Whether another batch may start; remembers which budget ran out for the warning.
    pub fn can_spend(&self) -> bool {
        let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        if self.inner.scan.remaining_ms() <= 0.0 {
            if state.ran_out_by.is_none() {
                state.ran_out_by = Some(RanOutBy::Scan);
            }
            return false;
        }
        if self.inner.limit_ms - state.spent_ms <= 0.0 {
            if state.ran_out_by.is_none() {
                state.ran_out_by = Some(RanOutBy::Store);
            }
            return false;
        }
        true
    }

    /// Charges `milliseconds` of model compute time to both this store and the enclosing scan.
    pub fn charge(&self, milliseconds: f64) {
        let spent = if milliseconds.is_finite() && milliseconds > 0.0 {
            milliseconds
        } else {
            0.0
        };
        self.inner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .spent_ms += spent;
        self.inner.scan.charge(spent);
    }

    /// Notes how many free-text values the model was asked to read and how many it finished whole.
    pub fn note_values(&self, to_read: usize, read: usize) {
        let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        state.to_read = state.to_read.saturating_add(to_read);
        state.read = state.read.saturating_add(read.min(to_read));
    }

    /// Records why the model could not run at all along with how many free-text values were queued.
    pub fn note_unavailable(&self, reason: &str, values: usize) {
        let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.unavailable.is_none() {
            state.unavailable = Some(reason.to_string());
        }
        state.to_read = state.to_read.saturating_add(values);
    }

    /// Total free-text values handed to the model for this store.
    pub fn values_to_read(&self) -> usize {
        self.inner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .to_read
    }

    /// Free-text values read whole by the model for this store.
    pub fn values_read(&self) -> usize {
        self.inner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .read
    }

    /// Which budget ran out when not every value could be read, or `None`.
    pub fn ran_out_by(&self) -> Option<RanOutBy> {
        let state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.read < state.to_read {
            state.ran_out_by
        } else {
            None
        }
    }

    /// Why the model could not run at all for this store, if recorded.
    pub fn unavailable_reason(&self) -> Option<String> {
        self.inner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .unavailable
            .clone()
    }

    /// Scan warning sentences about the model for this store (empty when every value was read
    /// or there was no free text to read).
    pub fn warnings(&self) -> Vec<String> {
        let state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.to_read == 0 {
            return Vec::new();
        }
        if let Some(reason) = &state.unavailable {
            return vec![format!(
                "Names and street addresses in free text were not looked for: {reason}."
            )];
        }
        if state.read >= state.to_read {
            return Vec::new();
        }
        let warning = match state.ran_out_by {
            Some(RanOutBy::Store) => format!(
                "Names and street addresses were looked for in {} of {} free-text values: this store's {} of model time ran out.",
                state.read,
                state.to_read,
                describe_duration(self.inner.limit_ms)
            ),
            _ => format!(
                "Names and street addresses were looked for in {} of {} free-text values: the scan's {} of model time ran out.",
                state.read,
                state.to_read,
                describe_duration(self.inner.scan.limit_ms)
            ),
        };
        vec![warning]
    }
}

#[derive(Debug)]
struct ModelBudgetInner {
    limit_ms: f64,
    store_limit_ms: f64,
    spent_ms: Mutex<f64>,
    stores: Mutex<HashMap<String, ModelStoreBudget>>,
}

impl ModelBudgetInner {
    fn remaining_ms(&self) -> f64 {
        let spent = *self.spent_ms.lock().unwrap_or_else(|e| e.into_inner());
        self.limit_ms - spent
    }

    fn charge(&self, milliseconds: f64) {
        let spent = if milliseconds.is_finite() && milliseconds > 0.0 {
            milliseconds
        } else {
            0.0
        };
        *self.spent_ms.lock().unwrap_or_else(|e| e.into_inner()) += spent;
    }
}

/// Whole-scan model time budget shared across stores (`ModelBudget`).
#[derive(Debug, Clone)]
pub struct ModelBudget {
    inner: Arc<ModelBudgetInner>,
}

impl ModelBudget {
    /// Creates a budget with explicit scan and per-store limits in milliseconds.
    pub fn new(scan_limit_ms: f64, store_limit_ms: f64) -> Self {
        let clamp = |v: f64| if v.is_finite() && v > 0.0 { v } else { 0.0 };
        Self {
            inner: Arc::new(ModelBudgetInner {
                limit_ms: clamp(scan_limit_ms),
                store_limit_ms: clamp(store_limit_ms),
                spent_ms: Mutex::new(0.0),
                stores: Mutex::new(HashMap::new()),
            }),
        }
    }

    /// Creates the standard budget for a scan scope (`ModelBudget.forScope`).
    pub fn for_scope(scope: BudgetScope) -> Self {
        match scope {
            BudgetScope::Telemetry => Self::new(
                TELEMETRY_SCAN_MODEL_TIME_IN_MS,
                TELEMETRY_STORE_MODEL_TIME_IN_MS,
            ),
            BudgetScope::Reread => Self::new(REREAD_MODEL_TIME_IN_MS, REREAD_MODEL_TIME_IN_MS),
            BudgetScope::Content => {
                Self::new(CONTENT_SCAN_MODEL_TIME_IN_MS, CONTENT_SCAN_MODEL_TIME_IN_MS)
            }
        }
    }

    /// Total scan model time limit in milliseconds.
    pub fn limit_ms(&self) -> f64 {
        self.inner.limit_ms
    }

    /// Per-store model time limit in milliseconds.
    pub fn store_limit_ms(&self) -> f64 {
        self.inner.store_limit_ms
    }

    /// Remaining scan model time in milliseconds.
    pub fn remaining_ms(&self) -> f64 {
        self.inner.remaining_ms()
    }

    /// Total scan model time spent in milliseconds.
    pub fn spent_ms(&self) -> f64 {
        *self
            .inner
            .spent_ms
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    /// Charges `milliseconds` directly to the scan budget.
    pub fn charge(&self, milliseconds: f64) {
        self.inner.charge(milliseconds);
    }

    /// Returns the per-store budget handle for `key`, creating it on first use.
    pub fn for_store(&self, key: &str) -> ModelStoreBudget {
        let mut stores = self.inner.stores.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = stores.get(key) {
            return existing.clone();
        }
        let store = ModelStoreBudget {
            inner: Arc::new(ModelStoreBudgetInner {
                scan: Arc::clone(&self.inner),
                limit_ms: self.inner.store_limit_ms,
                state: Mutex::new(StoreState::default()),
            }),
        };
        stores.insert(key.to_string(), store.clone());
        store
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scope_budgets_match_node_defaults() {
        let content = ModelBudget::for_scope(BudgetScope::Content);
        let telemetry = ModelBudget::for_scope(BudgetScope::Telemetry);
        let reread = ModelBudget::for_scope(BudgetScope::Reread);

        assert_eq!(content.limit_ms(), CONTENT_SCAN_MODEL_TIME_IN_MS);
        assert_eq!(content.store_limit_ms(), CONTENT_SCAN_MODEL_TIME_IN_MS);
        assert_eq!(CONTENT_SCAN_MODEL_TIME_IN_MS, 120_000.0);

        assert_eq!(telemetry.limit_ms(), TELEMETRY_SCAN_MODEL_TIME_IN_MS);
        assert_eq!(telemetry.store_limit_ms(), TELEMETRY_STORE_MODEL_TIME_IN_MS);
        assert!(telemetry.store_limit_ms() < telemetry.limit_ms());

        assert_eq!(reread.limit_ms(), REREAD_MODEL_TIME_IN_MS);
        assert_eq!(reread.store_limit_ms(), REREAD_MODEL_TIME_IN_MS);
        assert_eq!(REREAD_MODEL_TIME_IN_MS, 20_000.0);
    }

    #[test]
    fn store_budget_is_shared_for_same_key() {
        let budget = ModelBudget::new(100.0, 50.0);
        let a1 = budget.for_store("logs:a");
        let a2 = budget.for_store("logs:a");
        let b = budget.for_store("logs:b");

        assert!(Arc::ptr_eq(&a1.inner, &a2.inner));
        assert!(!Arc::ptr_eq(&a1.inner, &b.inner));
    }

    #[test]
    fn store_and_scan_limits_enforce_whichever_comes_first() {
        let budget = ModelBudget::new(100.0, 60.0);
        let first = budget.for_store("a");
        let second = budget.for_store("b");

        assert!(first.can_spend());
        first.charge(60.0);
        assert!(!first.can_spend());
        assert_eq!(first.spent_ms(), 60.0);
        assert_eq!(budget.spent_ms(), 60.0);
        assert_eq!(second.remaining_ms(), 40.0);
        second.charge(40.0);
        assert!(!second.can_spend());
        assert_eq!(budget.remaining_ms(), 0.0);
    }

    #[test]
    fn negative_charge_counts_as_nothing() {
        let budget = ModelBudget::new(10.0, 10.0);
        budget.for_store("a").charge(-5.0);
        budget.for_store("a").charge(f64::NAN);
        assert_eq!(budget.spent_ms(), 0.0);
    }

    #[test]
    fn warnings_silent_when_all_read_or_none_to_read() {
        let budget = ModelBudget::new(100.0, 100.0);
        assert!(budget.for_store("a").warnings().is_empty());
        budget.for_store("b").note_values(3, 3);
        assert!(budget.for_store("b").warnings().is_empty());
    }

    #[test]
    fn store_and_scan_timeout_warnings_match_templates() {
        let budget = ModelBudget::new(120_000.0, 6_000.0);
        let store = budget.for_store("a");
        store.charge(6_000.0);
        assert!(!store.can_spend());
        store.note_values(500, 120);
        assert_eq!(store.ran_out_by(), Some(RanOutBy::Store));
        assert_eq!(store.values_to_read(), 500);
        assert_eq!(store.values_read(), 120);
        assert_eq!(
            store.warnings(),
            vec![
                "Names and street addresses were looked for in 120 of 500 free-text values: this store's 6 seconds of model time ran out."
            ]
        );

        let budget2 = ModelBudget::new(120_000.0, 120_000.0);
        let store2 = budget2.for_store("a");
        budget2.for_store("b").charge(120_000.0);
        assert!(!store2.can_spend());
        store2.note_values(40, 0);
        assert_eq!(store2.ran_out_by(), Some(RanOutBy::Scan));
        assert_eq!(
            store2.warnings(),
            vec![
                "Names and street addresses were looked for in 0 of 40 free-text values: the scan's 2 minutes of model time ran out."
            ]
        );
    }

    #[test]
    fn adds_up_values_and_never_counts_more_read_than_given() {
        let store = ModelBudget::new(100.0, 100.0).for_store("a");
        store.note_values(10, 10);
        store.note_values(5, 9);
        assert_eq!(store.values_to_read(), 15);
        assert_eq!(store.values_read(), 15);
    }

    #[test]
    fn unavailable_warning_appears_only_once_there_is_free_text() {
        let store = ModelBudget::new(100.0, 100.0).for_store("a");
        store.note_unavailable(
            "the model's model_quantized.onnx is not installed on this probe",
            0,
        );
        assert!(store.warnings().is_empty());

        store.note_unavailable("another reason", 12);
        assert_eq!(
            store.warnings(),
            vec![
                "Names and street addresses in free text were not looked for: the model's model_quantized.onnx is not installed on this probe."
            ]
        );
    }

    #[test]
    fn warnings_never_carry_store_key_or_values() {
        let store = ModelBudget::new(1.0, 1.0).for_store("Maria Gonzalez, 14 Calle Mayor");
        store.charge(1.0);
        store.can_spend();
        store.note_values(2, 1);
        for warning in store.warnings() {
            assert!(!warning.contains("Maria"));
            assert!(!warning.contains("Calle"));
        }
    }

    #[test]
    fn describe_duration_matches_node_cases() {
        for (ms, expected) in [
            (500.0, "1 second"),
            (1000.0, "1 second"),
            (6000.0, "6 seconds"),
            (60_000.0, "1 minute"),
            (120_000.0, "2 minutes"),
            (90_000.0, "90 seconds"),
        ] {
            assert_eq!(describe_duration(ms), expected);
        }
    }
}
