//! The episode grouping engine (src/grouping.rs): EpisodeGroupingKey
//! (Server/Utils/Rules/EpisodeGroupingKey.ts) and the engine around it.

use crate::common::TestResult;
use ou_domain_incidents::grouping::{EpisodeGroupingKey, FITTED_KEY_PREFIX};

#[test]
fn a_key_is_measured_for_its_column_in_utf16_units() -> TestResult {
    // fitToColumn compares groupingKey.length, UTF-16 code units: 251 emoji are 502.
    let emoji = "\u{1F525}".repeat(251);
    assert_eq!(
        EpisodeGroupingKey::fit_to_column(&emoji),
        format!(
            "{FITTED_KEY_PREFIX}939920cfa3e960a78c42c35c6997f3d9d661d5f8df88a00e1c6d957a4fd57d73"
        )
    );
    let fits = "\u{1F525}".repeat(250);
    assert_eq!(EpisodeGroupingKey::fit_to_column(&fits), fits);
    Ok(())
}
