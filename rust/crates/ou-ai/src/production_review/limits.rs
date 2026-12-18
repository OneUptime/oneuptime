//! How much a production review reads and holds (Node's `PRODUCTION_REVIEW_LIMITS`).

/// What a production review reads of a pull request and holds in its report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProductionReviewLimits {
    /// The files of a pull request read for the review.
    pub max_files_read: usize,
    /// The files of code a review looks up in production.
    pub max_code_files: usize,
    /// The functions of one file, and of the whole change, looked up.
    pub max_functions_per_file: usize,
    pub max_functions: usize,
}

/// Node's limits.
pub const PRODUCTION_REVIEW_LIMITS: ProductionReviewLimits = ProductionReviewLimits {
    max_files_read: 300,
    max_code_files: 60,
    max_functions_per_file: 20,
    max_functions: 80,
};

/// How far back a production review reads each part of production
/// (Node's `PRODUCTION_REVIEW_WINDOWS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProductionReviewWindows {
    /// Exceptions thrown in the code a change touches.
    pub exceptions_days: i64,
    /// Traces: how busy the services and their operations are.
    pub traces_hours: i64,
    /// Profiles: where the services' time goes.
    pub profiles_hours: i64,
    /// Incidents of the services.
    pub incidents_days: i64,
    /// Deploys of the services OneUptime may suspect.
    pub deploys_days: i64,
}

/// Node's windows.
pub const PRODUCTION_REVIEW_WINDOWS: ProductionReviewWindows = ProductionReviewWindows {
    exceptions_days: 7,
    traces_hours: 1,
    profiles_hours: 1,
    incidents_days: 30,
    deploys_days: 7,
};
