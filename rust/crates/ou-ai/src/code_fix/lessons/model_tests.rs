use chrono::{Duration, Utc};

use super::{
    iso, merge_or_reinforce, pattern_match_specificity, rank_lessons_for_files, Lesson,
    LessonCategory, LessonSource,
};

fn lesson(
    fp: &str,
    confirmed: bool,
    confidence: f64,
    reinforcements: i64,
    reinforced_offset_days: i64,
    patterns: Vec<&str>,
) -> Lesson {
    let now = Utc::now();
    let at = iso(now - Duration::days(reinforced_offset_days));
    Lesson {
        id: format!("id-{fp}"),
        fingerprint: fp.to_string(),
        project_id: "proj-1".to_string(),
        code_repository_id: "repo-1".to_string(),
        source: LessonSource::ReviewComment,
        category: LessonCategory::CodingConvention,
        summary: format!("Summary {fp}"),
        guidance: format!("Guidance {fp}"),
        file_patterns: patterns.into_iter().map(str::to_string).collect(),
        pull_request_number: Some(1),
        pull_request_url: None,
        confidence,
        reinforcement_count: reinforcements,
        human_confirmed: confirmed,
        created_at: at.clone(),
        updated_at: at.clone(),
        last_reinforced_at: at,
        expires_at: iso(now + Duration::days(90)),
    }
}

#[test]
fn merge_or_reinforce_eviction_and_rank_lessons_for_files_cover_tiebreakers() {
    let now = Utc::now();
    let existing = vec![
        lesson("fp-unconf-low", false, 0.5, 1, 5, vec!["src/a.rs"]),
        lesson("fp-conf-b", true, 0.9, 2, 0, vec!["src/a.rs"]),
        lesson("fp-conf-a", true, 0.9, 2, 0, vec!["src/a.rs"]),
        lesson("fp-conf-more", true, 0.9, 5, 0, vec!["src/a.rs"]),
        lesson("fp-conf-old", true, 0.9, 2, 2, vec!["src/a.rs"]),
    ];
    let incoming = lesson("fp-new", false, 0.85, 1, 0, vec!["src/a.rs"]);
    let merged = merge_or_reinforce(&existing, incoming, now, 3);
    assert_eq!(merged.lessons.len(), 3);
    assert_eq!(merged.evicted_count, 3);
    assert_eq!(merged.lessons[0].fingerprint, "fp-conf-more");
    assert_eq!(merged.lessons[1].fingerprint, "fp-conf-a");
    assert_eq!(merged.lessons[2].fingerprint, "fp-conf-b");

    // pattern_match_specificity exact, wildcard, dir prefix, glob with literals
    assert_eq!(pattern_match_specificity("src/a.rs", "src/a.rs"), 1.0);
    assert_eq!(pattern_match_specificity("src/a.rs", "**/*"), 0.25);
    assert!(pattern_match_specificity("src/api/auth/mod.rs", "src/api/auth") > 0.7);
    assert!(pattern_match_specificity("src/api/v1.rs", "src/api/*.rs") > 0.5);

    // rank_lessons_for_files tiebreakers (score, decayed_confidence, last_reinforced_at, fingerprint) + limit
    let to_rank = vec![
        lesson("fp-z", false, 0.8, 1, 0, vec!["src/api/*.rs"]),
        lesson("fp-a", false, 0.8, 1, 0, vec!["src/api/*.rs"]),
        lesson("fp-older", false, 0.8, 1, 3, vec!["src/api/*.rs"]),
        lesson("fp-hi", false, 0.95, 1, 0, vec!["src/api/*.rs"]),
    ];
    let ranked = rank_lessons_for_files(
        &to_rank,
        &["src/api/handler.rs".to_string()],
        now,
        Some(3),
        false,
    );
    assert_eq!(ranked.len(), 3);
    assert_eq!(ranked[0].lesson.fingerprint, "fp-hi");
    assert_eq!(ranked[1].lesson.fingerprint, "fp-a");
    assert_eq!(ranked[2].lesson.fingerprint, "fp-z");
}
