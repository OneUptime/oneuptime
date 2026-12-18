//! How much a production review reads and holds (Node's `PRODUCTION_REVIEW_LIMITS`).

/// What a production review reads of a pull request and holds in its report.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ProductionReviewLimits {
    /// The files of a pull request read for the review.
    pub max_files_read: usize,
    /// The files of code a review looks up in production.
    pub max_code_files: usize,
    /// The functions of one file, and of the whole change, looked up.
    pub max_functions_per_file: usize,
    pub max_functions: usize,
    /// What a report holds of each part.
    pub max_exceptions: usize,
    pub max_operations: usize,
    pub max_hot_functions: usize,
    pub max_incidents: usize,
    pub max_suspect_deploys: usize,
    pub max_data_impacts: usize,
    pub max_services: usize,
    pub max_points: usize,
    pub max_name_length: usize,
    pub max_point_length: usize,
    pub max_title_length: usize,
    /// A function takes at least this share of its profile to be called hot: less is noise a
    /// reviewer should not be shown.
    pub min_hot_function_percent: f64,
    /// AI reads of one pull request, and of one repository, in a UTC day.
    pub max_ai_reads_per_pull_request_per_day: u32,
    pub max_ai_reads_per_repository_per_day: u32,
}

/// Node's limits.
pub const PRODUCTION_REVIEW_LIMITS: ProductionReviewLimits = ProductionReviewLimits {
    max_files_read: 300,
    max_code_files: 60,
    max_functions_per_file: 20,
    max_functions: 80,
    max_exceptions: 8,
    max_operations: 8,
    max_hot_functions: 8,
    max_incidents: 5,
    max_suspect_deploys: 3,
    max_data_impacts: 10,
    max_services: 8,
    max_points: 4,
    max_name_length: 120,
    max_point_length: 400,
    max_title_length: 200,
    min_hot_function_percent: 1.0,
    max_ai_reads_per_pull_request_per_day: 10,
    max_ai_reads_per_repository_per_day: 100,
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
