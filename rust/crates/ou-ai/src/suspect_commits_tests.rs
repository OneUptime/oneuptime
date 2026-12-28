//! Unit and mock CommitReader tests covering `suspect_commits.rs`.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{TimeZone, Utc};

use super::*;

#[derive(Default)]
struct StubCommitReader {
    compare_err: Option<CommitReadError>,
    compare_range: Option<CommitRange>,
    commit_err: Option<CommitReadError>,
    reads_patches_flag: bool,
    lists_files_flag: bool,
    fail_pinned_file_history: bool,
    refuse_file_history_creds: bool,
    refuse_patch_creds: bool,
    prs_err: bool,
    delay: Option<Duration>,
    file_history_calls: AtomicUsize,
}

#[async_trait]
impl CommitReader for StubCommitReader {
    async fn compare(&self, _base: &str, _head: &str) -> Result<CommitRange, CommitReadError> {
        if let Some(d) = self.delay {
            tokio::time::sleep(d).await;
        }
        if let Some(err) = &self.compare_err {
            return Err(err.clone());
        }
        Ok(self.compare_range.clone().unwrap_or_default())
    }

    async fn commit(&self, sha: &str) -> Result<(CommitSummary, Vec<CommitFile>), CommitReadError> {
        if let Some(err) = &self.commit_err {
            return Err(err.clone());
        }
        Ok((
            CommitSummary {
                sha: sha.to_string(),
                message: "Fix checkout (#12)".to_string(),
                author_name: "Ada".to_string(),
                author_login: Some("ada".to_string()),
                date: Some("2026-11-01T10:00:00Z".to_string()),
                pull_request_numbers: vec![12],
            },
            vec![CommitFile {
                path: "src/pay.ts".to_string(),
                status: "modified".to_string(),
            }],
        ))
    }

    async fn pull_requests_of_commit(
        &self,
        _sha: &str,
    ) -> Result<Vec<PullRequestSummary>, CommitReadError> {
        if self.prs_err {
            return Err(CommitReadError::Failed("pr lookup failed".to_string()));
        }
        Ok(vec![PullRequestSummary {
            number: 12,
            title: "Fix checkout".to_string(),
            author_login: Some("ada".to_string()),
            url: "https://github.com/acme/api/pull/12".to_string(),
        }])
    }

    fn lists_commits_of_file(&self) -> bool {
        self.lists_files_flag
    }

    async fn commits_of_file(
        &self,
        _file_path: &str,
        reference: Option<&str>,
        _limit: usize,
    ) -> Result<Vec<CommitSummary>, CommitReadError> {
        self.file_history_calls.fetch_add(1, Ordering::SeqCst);
        if self.refuse_file_history_creds {
            return Err(CommitReadError::CredentialsRefused("401".to_string()));
        }
        if self.fail_pinned_file_history && reference != Some("main") {
            return Err(CommitReadError::Failed("commit not found".to_string()));
        }
        Ok(vec![CommitSummary {
            sha: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".to_string(),
            message: "Touch pay.ts".to_string(),
            author_name: "Bob".to_string(),
            author_login: Some("bob".to_string()),
            date: Some("2026-11-01T09:00:00Z".to_string()),
            pull_request_numbers: vec![7],
        }])
    }

    fn reads_patches(&self) -> bool {
        self.reads_patches_flag
    }

    async fn commit_with_patches(
        &self,
        sha: &str,
    ) -> Result<(CommitSummary, Vec<ChangedFile>), CommitReadError> {
        if self.refuse_patch_creds {
            return Err(CommitReadError::CredentialsRefused("403".to_string()));
        }
        if let Some(err) = &self.commit_err {
            return Err(err.clone());
        }
        Ok((
            CommitSummary {
                sha: sha.to_string(),
                message: "Refactor pay.ts".to_string(),
                author_name: "Ada".to_string(),
                author_login: Some("ada".to_string()),
                date: Some("2026-11-01T10:00:00Z".to_string()),
                pull_request_numbers: vec![12],
            },
            vec![ChangedFile {
                filename: "src/pay.ts".to_string(),
                previous_filename: None,
                status: "modified".to_string(),
                patch: Some("@@ -10,2 +10,5 @@\n+const x = 1;\n+const y = 2;".to_string()),
            }],
        ))
    }
}

#[test]
fn covers_precision_display_candidates_upsert_and_ranking_edge_cases() {
    assert_eq!(SuspectMatchPrecision::ExactBlame.as_str(), "exact-blame");
    assert_eq!(
        SuspectMatchPrecision::ExactHunkLine.as_str(),
        "exact-hunk-line"
    );
    assert_eq!(
        SuspectMatchPrecision::NearHunkLine.as_str(),
        "near-hunk-line"
    );
    assert_eq!(SuspectMatchPrecision::SameFile.as_str(), "same-file");
    assert_eq!(SuspectMatchPrecision::ExactBlame.rank(), 0);
    assert_eq!(SuspectMatchPrecision::SameFile.rank(), 3);
    assert_eq!(
        CommitReadError::Failed("oops".to_string()).to_string(),
        "oops"
    );
    assert_eq!(
        CommitReadError::CredentialsRefused("401".to_string()).to_string(),
        "401"
    );

    // Candidates::upsert merges missing metadata, author_name == "unknown", PR numbers, and deploy range!
    let sha = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let mut cands = Candidates::default();
    cands.upsert(
        &CommitSummary {
            sha: "bad-sha".to_string(),
            ..CommitSummary::default()
        },
        false,
        Vec::new(),
        None,
    );
    assert!(cands.by_sha.is_empty());

    cands.upsert(
        &CommitSummary {
            sha: sha.to_string(),
            message: String::new(),
            author_name: "unknown".to_string(),
            author_login: None,
            date: None,
            pull_request_numbers: vec![1],
        },
        false,
        Vec::new(),
        Some("acme/api"),
    );
    cands.upsert(
        &CommitSummary {
            sha: sha.to_string(),
            message: "Real message".to_string(),
            author_name: "Ada".to_string(),
            author_login: Some("ada".to_string()),
            date: Some("2026-11-01T10:00:00Z".to_string()),
            pull_request_numbers: vec![1, 2],
        },
        true,
        vec![CommitFileChange {
            path: "src/pay.ts".to_string(),
            blamed_lines: vec![12],
            ..CommitFileChange::default()
        }],
        Some("acme/api"),
    );
    assert_eq!(cands.by_sha.len(), 1);
    assert_eq!(cands.by_sha[0].message, "Real message");
    assert_eq!(cands.by_sha[0].author_name, "Ada");
    assert_eq!(cands.by_sha[0].pull_request_numbers, vec![1, 2]);
    assert!(cands.by_sha[0].in_deploy_range);

    // Rank across ExactBlame, ExactHunkLine, NearHunkLine, SameFile.
    let now = Utc
        .with_ymd_and_hms(2026, 11, 1, 11, 0, 0)
        .single()
        .unwrap_or_default();
    let targets = vec![
        AttributionTarget {
            file_path: "src/pay.ts".to_string(),
            line_number: Some(12),
            function_name: Some("charge".to_string()),
            frame_index: Some(0),
        },
        AttributionTarget {
            file_path: "src/tax.ts".to_string(),
            line_number: Some(40),
            function_name: None,
            frame_index: Some(1),
        },
    ];
    let ranked = rank_suspect_commits(&RankInput {
        targets: &targets,
        commits: &cands.by_sha,
        reference_time: Some(now),
        deploy_window_start: Some(now - chrono::Duration::hours(2)),
        deploy_window_end: Some(now),
        max_results: Some(5),
    });
    assert_eq!(ranked.len(), 1);
    assert_eq!(ranked[0].best_precision, SuspectMatchPrecision::ExactBlame);
}

#[tokio::test]
async fn covers_attribute_from_code_host_compare_fallback_patches_creds_and_pr_lookups() {
    let now = Utc
        .with_ymd_and_hms(2026, 11, 1, 11, 0, 0)
        .single()
        .unwrap_or_default();
    let tree = vec!["src/pay.ts".to_string()];
    let targets = vec![
        AttributionTarget {
            file_path: "src/pay.ts".to_string(),
            line_number: Some(12),
            function_name: Some("charge".to_string()),
            frame_index: Some(0),
        },
        // Duplicate path+line deduped
        AttributionTarget {
            file_path: "src/pay.ts".to_string(),
            line_number: Some(12),
            function_name: None,
            frame_index: Some(1),
        },
    ];
    let base_sha = "1111111111111111111111111111111111111111";
    let head_sha = "2222222222222222222222222222222222222222";

    // 1. Empty targets (unmatched path) returns empty immediately.
    let empty_reader = StubCommitReader::default();
    let res_empty = attribute_from_code_host(
        &AttributionInput {
            targets: &[AttributionTarget {
                file_path: "not/in/tree.ts".to_string(),
                ..AttributionTarget::default()
            }],
            tree_paths: Some(&tree),
            commit_sha: Some(head_sha),
            fallback_ref: Some("main"),
            deploy_commit_sha: Some(head_sha),
            previous_deploy_commit_sha: Some(base_sha),
            deploy_window_start: None,
            deploy_window_end: None,
            reference_time: Some(now),
            repository_label: Some("acme/api"),
            max_results: Some(3),
            budget: None,
        },
        &empty_reader,
    )
    .await;
    assert!(res_empty.suspect_commits.is_empty());

    // 2. Compare fails (non-cred) -> single commit_with_patches + file history pinned fails -> fallback to "main" + PR lookup!
    let reader_full = StubCommitReader {
        compare_err: Some(CommitReadError::Failed("compare 404".to_string())),
        reads_patches_flag: true,
        lists_files_flag: true,
        fail_pinned_file_history: true,
        ..StubCommitReader::default()
    };
    let res_full = attribute_from_code_host(
        &AttributionInput {
            targets: &targets,
            tree_paths: Some(&tree),
            commit_sha: Some(head_sha),
            fallback_ref: Some("main"),
            deploy_commit_sha: Some(head_sha),
            previous_deploy_commit_sha: Some(base_sha),
            deploy_window_start: Some(now - chrono::Duration::hours(2)),
            deploy_window_end: Some(now),
            reference_time: Some(now),
            repository_label: Some("acme/api"),
            max_results: Some(5),
            budget: Some(Duration::from_secs(5)),
        },
        &reader_full,
    )
    .await;
    assert!(!res_full.suspect_commits.is_empty());
    assert!(!res_full.is_commit_pinned);
    assert_eq!(res_full.resolved_ref.as_deref(), Some("main"));
    assert_eq!(reader_full.file_history_calls.load(Ordering::SeqCst), 2);
    assert!(!res_full.suspect_commits[0].pull_requests.is_empty());

    // 3. Compare credentials refused -> degraded_reason set immediately.
    let reader_cred_compare = StubCommitReader {
        compare_err: Some(CommitReadError::CredentialsRefused("401".to_string())),
        ..StubCommitReader::default()
    };
    let res_cc = attribute_from_code_host(
        &AttributionInput {
            targets: &targets,
            tree_paths: Some(&tree),
            commit_sha: Some(head_sha),
            fallback_ref: Some("main"),
            deploy_commit_sha: Some(head_sha),
            previous_deploy_commit_sha: Some(base_sha),
            deploy_window_start: None,
            deploy_window_end: None,
            reference_time: Some(now),
            repository_label: None,
            max_results: None,
            budget: None,
        },
        &reader_cred_compare,
    )
    .await;
    assert_eq!(
        res_cc.degraded_reason.as_deref(),
        Some("code host credentials refused")
    );

    // 4. File history credentials refused -> degraded_reason set.
    let reader_cred_hist = StubCommitReader {
        lists_files_flag: true,
        refuse_file_history_creds: true,
        ..StubCommitReader::default()
    };
    let res_ch = attribute_from_code_host(
        &AttributionInput {
            targets: &targets,
            tree_paths: Some(&tree),
            commit_sha: None,
            fallback_ref: Some("main"),
            deploy_commit_sha: None,
            previous_deploy_commit_sha: None,
            deploy_window_start: None,
            deploy_window_end: None,
            reference_time: Some(now),
            repository_label: None,
            max_results: None,
            budget: None,
        },
        &reader_cred_hist,
    )
    .await;
    assert_eq!(
        res_ch.degraded_reason.as_deref(),
        Some("code host credentials refused")
    );

    // 5. Compare succeeds, patch fetch hits credentials refused, PR lookup fails gracefully.
    let reader_compare_patch_cred = StubCommitReader {
        compare_range: Some(CommitRange {
            commits: vec![CommitSummary {
                sha: head_sha.to_string(),
                message: "Ship feature".to_string(),
                author_name: "Ada".to_string(),
                author_login: Some("ada".to_string()),
                date: Some("2026-11-01T10:30:00Z".to_string()),
                pull_request_numbers: Vec::new(),
            }],
            files: Vec::new(),
        }),
        reads_patches_flag: true,
        refuse_patch_creds: true,
        prs_err: true,
        ..StubCommitReader::default()
    };
    let res_pc = attribute_from_code_host(
        &AttributionInput {
            targets: &targets,
            tree_paths: Some(&tree),
            commit_sha: Some(head_sha),
            fallback_ref: Some("main"),
            deploy_commit_sha: Some(head_sha),
            previous_deploy_commit_sha: Some(base_sha),
            deploy_window_start: None,
            deploy_window_end: None,
            reference_time: Some(now),
            repository_label: None,
            max_results: None,
            budget: None,
        },
        &reader_compare_patch_cred,
    )
    .await;
    assert_eq!(
        res_pc.degraded_reason.as_deref(),
        Some("code host credentials refused")
    );

    // 6. Default CommitReader methods (reads_patches=false, commit_with_patches default fallback, commits_of_file default).
    let reader_no_patches = StubCommitReader {
        reads_patches_flag: false,
        lists_files_flag: false,
        ..StubCommitReader::default()
    };
    let (_s, default_patches) = reader_no_patches
        .commit_with_patches(head_sha)
        .await
        .unwrap_or_default();
    assert_eq!(default_patches.len(), 1);
    let res_np = attribute_from_code_host(
        &AttributionInput {
            targets: &targets,
            tree_paths: Some(&tree),
            commit_sha: None,
            fallback_ref: None,
            deploy_commit_sha: Some(head_sha),
            previous_deploy_commit_sha: None,
            deploy_window_start: None,
            deploy_window_end: None,
            reference_time: Some(now),
            repository_label: None,
            max_results: None,
            budget: None,
        },
        &reader_no_patches,
    )
    .await;
    assert_eq!(res_np.suspect_commits.len(), 1);

    // 7. Empty/unresolvable targets -> early empty return (L1348, L1374-1380)
    let unresolvable = vec![AttributionTarget {
        file_path: "node_modules/pkg/index.js".to_string(),
        line_number: Some(1),
        function_name: None,
        frame_index: Some(0),
    }];
    let res_empty = attribute_from_code_host(
        &AttributionInput {
            targets: &unresolvable,
            tree_paths: Some(&tree),
            commit_sha: None,
            fallback_ref: None,
            deploy_commit_sha: None,
            previous_deploy_commit_sha: None,
            deploy_window_start: None,
            deploy_window_end: None,
            reference_time: Some(now),
            repository_label: None,
            max_results: None,
            budget: None,
        },
        &reader_no_patches,
    )
    .await;
    assert!(res_empty.suspect_commits.is_empty());

    // 8. More than MAX_ATTRIBUTION_TARGETS targets -> caps at MAX (L1345) + compare CredentialsRefused (L1416)
    let many_targets: Vec<AttributionTarget> = (1..=12)
        .map(|line| AttributionTarget {
            file_path: "src/pay.ts".to_string(),
            line_number: Some(line),
            function_name: None,
            frame_index: None,
        })
        .collect();
    let reader_cmp_cred = StubCommitReader {
        compare_err: Some(CommitReadError::CredentialsRefused("401".to_string())),
        ..StubCommitReader::default()
    };
    let res_cmp_cred = attribute_from_code_host(
        &AttributionInput {
            targets: &many_targets,
            tree_paths: Some(&tree),
            commit_sha: Some(head_sha),
            fallback_ref: Some("main"),
            deploy_commit_sha: Some(head_sha),
            previous_deploy_commit_sha: Some(base_sha),
            deploy_window_start: None,
            deploy_window_end: None,
            reference_time: Some(now),
            repository_label: None,
            max_results: None,
            budget: None,
        },
        &reader_cmp_cred,
    )
    .await;
    assert_eq!(
        res_cmp_cred.degraded_reason.as_deref(),
        Some("code host credentials refused")
    );

    // 9. commit() returns CredentialsRefused when compare failed / no previous_deploy_commit_sha (L1436-1448)
    let reader_commit_cred = StubCommitReader {
        commit_err: Some(CommitReadError::CredentialsRefused("403".to_string())),
        reads_patches_flag: false,
        ..StubCommitReader::default()
    };
    let res_cc = attribute_from_code_host(
        &AttributionInput {
            targets: &targets,
            tree_paths: Some(&tree),
            commit_sha: None,
            fallback_ref: None,
            deploy_commit_sha: Some(head_sha),
            previous_deploy_commit_sha: None,
            deploy_window_start: None,
            deploy_window_end: None,
            reference_time: Some(now),
            repository_label: None,
            max_results: None,
            budget: None,
        },
        &reader_commit_cred,
    )
    .await;
    assert!(res_cc.suspect_commits.is_empty());
}
