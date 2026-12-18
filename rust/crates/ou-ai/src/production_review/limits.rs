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
