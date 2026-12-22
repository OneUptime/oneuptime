//! Chooses which repository and folder a service's or RUM application's telemetry leaks are
//! fixed in (Node's `Server/Utils/DataSecurity/Telemetry/TelemetryLeakRepositories.ts` and
//! `StackTraceRepoResolver.ts` matching rules at `9d77202ce4e`).
//!
//! Resolution priority:
//! 1. Each leak's places matched against every connected repository's tree by longest suffix.
//! 2. Unmatched leaks go where most of the service's matched leaks live.
//! 3. For a RUM application, where the files its newest release's source maps name live.
//! 4. Exact normalized name match with the service/app name, or the project's only repository.
//! 5. Otherwise `None`: a person picks.

use super::leak_types::{
    TelemetryFixRepositoryChoice, TelemetryLeakFrame, TelemetryLeakPlace, TelemetryLeakToPlace,
};
use ou_ai::code_task::{normalize_path, ResolvableRepository};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use uuid::Uuid;

const STRONG_MATCH_MIN_SEGMENTS: usize = 2;
const MAX_CANDIDATE_PATHS: usize = 10;

/// One repository's leaks grouped for a single PR (`TelemetryLeakRepositoryGroup`).
#[derive(Debug, Clone)]
pub struct TelemetryLeakRepositoryGroup {
    pub repository: Option<ResolvableRepository>,
    pub choice: Option<TelemetryFixRepositoryChoice>,
    pub folder: Option<String>,
    pub leaks: Vec<TelemetryLeakToPlace>,
}

/// Formats a leak's places as a synthetic stack trace (`getTelemetryLeakStackTrace`).
pub fn get_telemetry_leak_stack_trace(places: &[TelemetryLeakPlace]) -> Option<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut add = |frame: &TelemetryLeakFrame| {
        let fn_part = frame
            .function_name
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(|f| format!("{f} "))
            .unwrap_or_default();
        let line = format!(
            "    at {fn_part}({}:{})",
            frame.file_path,
            frame.line_number.unwrap_or(1)
        );
        if !lines.contains(&line) {
            lines.push(line);
        }
    };
    for place in places {
        if let Some(file_path) = place.file_path.as_deref().filter(|s| !s.is_empty()) {
            add(&TelemetryLeakFrame {
                file_path: file_path.to_string(),
                function_name: place.function_name.clone(),
                line_number: place.line_number,
            });
        }
        if let Some(frames) = place.frames.as_deref() {
            for frame in frames {
                add(frame);
            }
        }
    }
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// Indexed repository file paths grouped by basename (`RepositoryMatchState`).
struct IndexedTree {
    by_name: HashMap<String, Vec<String>>,
}

struct SuffixMatch {
    suffix: String,
    segment_count: usize,
    tree_paths: Vec<String>,
    is_strong: bool,
}

impl IndexedTree {
    fn of(tree: &[String]) -> Self {
        let mut by_name: HashMap<String, Vec<String>> = HashMap::new();
        for path in tree {
            let basename = path.rsplit('/').next().unwrap_or(path);
            by_name
                .entry(basename.to_string())
                .or_default()
                .push(path.clone());
        }
        Self { by_name }
    }

    fn count_named(&self, basename: &str) -> usize {
        self.by_name.get(basename).map_or(0, Vec::len)
    }

    fn match_candidate(&self, candidate: &str) -> Option<SuffixMatch> {
        let segments: Vec<&str> = candidate.split('/').collect();
        let basename = segments.last().copied().filter(|s| !s.is_empty())?;
        let named = self.by_name.get(basename)?;
        for start in 0..segments.len() {
            let suffix = segments[start..].join("/");
            let within = format!("/{suffix}");
            let matched: Vec<String> = named
                .iter()
                .filter(|path| *path == &suffix || path.ends_with(&within))
                .cloned()
                .collect();
            if !matched.is_empty() {
                let segment_count = segments.len() - start;
                return Some(SuffixMatch {
                    suffix,
                    segment_count,
                    tree_paths: matched,
                    is_strong: segment_count >= STRONG_MATCH_MIN_SEGMENTS,
                });
            }
        }
        None
    }
}

/// Longest-suffix match of `candidate_path` in `tree` (`matchPathInTree`).
pub fn match_path_in_tree(candidate_path: &str, tree: &[String]) -> Option<(Vec<String>, usize)> {
    let indexed = IndexedTree::of(tree);
    let m = indexed.match_candidate(candidate_path)?;
    Some((m.tree_paths, m.segment_count))
}

/// Repository-relative folder shared by every path in `paths`, or `None` (`sharedFolder`).
pub fn shared_folder(paths: &[String]) -> Option<String> {
    let first = paths.first()?;
    let mut shared: Vec<&str> = first.split('/').collect();
    for path in &paths[1..] {
        let parts: Vec<&str> = path.split('/').collect();
        let mut len = 0usize;
        while len < shared.len() && len < parts.len() && shared[len] == parts[len] {
            len += 1;
        }
        shared.truncate(len);
    }
    let folder: String = shared
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("/");
    (!folder.is_empty()).then_some(folder)
}

/// Chooses the repository whose tree holds the most of `files`, plus their shared folder
/// (`chooseRepositoryOfFiles`). Returns `None` on zero hits or a tie.
pub fn choose_repository_of_files(
    files: &[String],
    trees: &[(Uuid, Option<&[String]>)],
) -> Option<(Uuid, Option<String>)> {
    let mut ranked: Vec<(Uuid, Vec<String>)> = Vec::new();
    for &(id, tree) in trees {
        let Some(tree) = tree.filter(|t| !t.is_empty()) else {
            continue;
        };
        let indexed = IndexedTree::of(tree);
        let mut prefixes: Vec<String> = Vec::new();
        for file in files {
            if let Some(m) = indexed.match_candidate(file) {
                if m.tree_paths.len() == 1 {
                    let segments: Vec<&str> = m.tree_paths[0].split('/').collect();
                    let keep = segments.len().saturating_sub(m.segment_count);
                    prefixes.push(segments[..keep].join("/"));
                }
            }
        }
        if !prefixes.is_empty() {
            ranked.push((id, prefixes));
        }
    }
    ranked.sort_by_key(|left| std::cmp::Reverse(left.1.len()));
    let best = ranked.first()?;
    if ranked
        .get(1)
        .is_some_and(|second| second.1.len() == best.1.len())
    {
        return None;
    }
    Some((best.0, shared_folder(&best.1)))
}

/// Maps a container/relative file path to its exact path in `tree` (`toRepositoryPath`).
pub fn to_repository_path(
    file_path: &str,
    tree: Option<&[String]>,
    folder: Option<&str>,
) -> String {
    let Some(tree) = tree else {
        return file_path.to_string();
    };
    let Some((matched, _)) = match_path_in_tree(file_path, tree) else {
        return file_path.to_string();
    };
    if matched.is_empty() {
        return file_path.to_string();
    }
    if matched.len() == 1 {
        return matched[0].clone();
    }
    if let Some(folder) = folder.filter(|f| !f.is_empty()) {
        let prefix = format!("{folder}/");
        let under: Vec<&String> = matched.iter().filter(|p| p.starts_with(&prefix)).collect();
        if under.len() == 1 {
            return under[0].clone();
        }
    }
    file_path.to_string()
}

fn in_repository(
    leak: &TelemetryLeakToPlace,
    tree: Option<&[String]>,
    folder: Option<&str>,
) -> TelemetryLeakToPlace {
    let mut updated = leak.clone();
    updated.places = leak
        .places
        .iter()
        .map(|place| {
            let mut p = place.clone();
            if let Some(fp) = place.file_path.as_deref() {
                p.file_path = Some(to_repository_path(fp, tree, folder));
            }
            if let Some(frames) = place.frames.as_deref() {
                p.frames = Some(
                    frames
                        .iter()
                        .map(|frame| TelemetryLeakFrame {
                            file_path: to_repository_path(&frame.file_path, tree, folder),
                            function_name: frame.function_name.clone(),
                            line_number: frame.line_number,
                        })
                        .collect(),
                );
            }
            p
        })
        .collect();
    updated
}

fn candidate_paths_of_leak(leak: &TelemetryLeakToPlace) -> Vec<String> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut paths: Vec<String> = Vec::new();
    let mut push = |raw: &str| {
        if paths.len() >= MAX_CANDIDATE_PATHS {
            return;
        }
        if let Some(normalized) = normalize_path(raw) {
            if seen.insert(normalized.clone()) {
                paths.push(normalized);
            }
        }
    };
    for place in &leak.places {
        if let Some(fp) = place.file_path.as_deref() {
            push(fp);
        }
        if let Some(frames) = place.frames.as_deref() {
            for frame in frames {
                push(&frame.file_path);
            }
        }
    }
    paths
}

struct StackResolution {
    repository_id: Uuid,
    service_path: Option<String>,
}

fn resolve_via_files(
    candidates: &[String],
    indexed_trees: &[(Uuid, IndexedTree)],
) -> Option<StackResolution> {
    if candidates.is_empty() || indexed_trees.is_empty() {
        return None;
    }
    let mut states: Vec<(Uuid, usize, Vec<SuffixMatch>)> = indexed_trees
        .iter()
        .enumerate()
        .map(|(idx, (id, tree))| {
            let matches: Vec<SuffixMatch> = candidates
                .iter()
                .filter_map(|cand| tree.match_candidate(cand))
                .collect();
            (*id, idx, matches)
        })
        .collect();

    // Filter basename-only weak matches unless unique across all repositories.
    for (_, own_idx, matches) in &mut states {
        let idx = *own_idx;
        matches.retain(|m| {
            if m.is_strong {
                return true;
            }
            let basename = m.suffix.as_str();
            if indexed_trees[idx].1.count_named(basename) != 1 {
                return false;
            }
            !indexed_trees
                .iter()
                .enumerate()
                .any(|(other_idx, (_, other_tree))| {
                    other_idx != idx && other_tree.count_named(basename) > 0
                })
        });
    }

    let mut scored: Vec<(Uuid, usize, usize, Vec<SuffixMatch>)> = states
        .into_iter()
        .filter(|(_, _, matches)| !matches.is_empty())
        .map(|(id, _, matches)| {
            let count = matches.len();
            let depth: usize = matches.iter().map(|m| m.segment_count).sum();
            (id, count, depth, matches)
        })
        .collect();

    scored.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.2.cmp(&a.2)));
    let winner = scored.first()?;
    if scored
        .get(1)
        .is_some_and(|second| second.1 == winner.1 && second.2 == winner.2)
    {
        return None;
    }

    let mut prefixes: Vec<String> = Vec::new();
    for m in &winner.3 {
        for tree_path in &m.tree_paths {
            let prefix = if tree_path == &m.suffix {
                String::new()
            } else {
                tree_path
                    .strip_suffix(&m.suffix)
                    .and_then(|s| s.strip_suffix('/'))
                    .unwrap_or("")
                    .to_string()
            };
            prefixes.push(prefix);
        }
    }
    Some(StackResolution {
        repository_id: winner.0,
        service_path: shared_folder(&prefixes),
    })
}

fn normalize_repo_name(value: &str) -> String {
    value
        .to_lowercase()
        .chars()
        .filter(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit())
        .collect()
}

fn resolve_by_name_or_only(
    service_name: &str,
    repositories: &[ResolvableRepository],
) -> Option<(Uuid, TelemetryFixRepositoryChoice)> {
    let service = normalize_repo_name(service_name);
    if !service.is_empty() {
        let matches: Vec<&ResolvableRepository> = repositories
            .iter()
            .filter(|repo| {
                [&repo.repository_name, &repo.name]
                    .into_iter()
                    .any(|cand| !cand.is_empty() && normalize_repo_name(cand) == service)
            })
            .collect();
        if matches.len() == 1 {
            return Some((matches[0].id, TelemetryFixRepositoryChoice::NameMatch));
        }
    }
    if repositories.len() == 1 {
        return Some((
            repositories[0].id,
            TelemetryFixRepositoryChoice::OnlyRepository,
        ));
    }
    None
}

/// Groups a service's or RUM application's telemetry leaks by chosen repository and folder
/// (`chooseTelemetryLeakRepositories`).
pub async fn choose_telemetry_leak_repositories<FT, FutT, FF, FutF>(
    leaks: &[TelemetryLeakToPlace],
    service_name: &str,
    repositories: &[ResolvableRepository],
    mut get_tree_paths: FT,
    mut get_service_folder: FF,
    app_files: Option<&[String]>,
) -> Vec<TelemetryLeakRepositoryGroup>
where
    FT: FnMut(&ResolvableRepository) -> FutT,
    FutT: Future<Output = Option<Vec<String>>>,
    FF: FnMut(&ResolvableRepository) -> FutF,
    FutF: Future<Output = Option<String>>,
{
    if leaks.is_empty() {
        return Vec::new();
    }
    if repositories.is_empty() {
        return vec![TelemetryLeakRepositoryGroup {
            repository: None,
            choice: None,
            folder: None,
            leaks: leaks.to_vec(),
        }];
    }

    let by_id: HashMap<Uuid, &ResolvableRepository> =
        repositories.iter().map(|r| (r.id, r)).collect();

    // Fetch trees lazily only when we have candidate files or app_files (or need path mapping).
    let mut tree_cache: HashMap<Uuid, Option<Vec<String>>> = HashMap::new();
    let any_leak_has_files = leaks.iter().any(|l| !candidate_paths_of_leak(l).is_empty());
    let has_app_files = app_files.is_some_and(|f| !f.is_empty());

    if any_leak_has_files || has_app_files {
        for repo in repositories {
            let paths = get_tree_paths(repo).await;
            tree_cache.insert(repo.id, paths);
        }
    }

    let indexed_trees: Vec<(Uuid, IndexedTree)> = repositories
        .iter()
        .filter_map(|r| {
            tree_cache
                .get(&r.id)
                .and_then(|opt| opt.as_deref())
                .map(|paths| (r.id, IndexedTree::of(paths)))
        })
        .collect();

    // 1. Each leak by its own files.
    let mut resolved: Vec<Option<StackResolution>> = Vec::with_capacity(leaks.len());
    for leak in leaks {
        let candidates = candidate_paths_of_leak(leak);
        resolved.push(resolve_via_files(&candidates, &indexed_trees));
    }

    // 2. Where most of the service's leaks live, by their files.
    let mut counts: HashMap<Uuid, usize> = HashMap::new();
    for res in resolved.iter().flatten() {
        *counts.entry(res.repository_id).or_default() += 1;
    }
    let mut ranked: Vec<(Uuid, usize)> = counts.into_iter().collect();
    ranked.sort_by_key(|a| std::cmp::Reverse(a.1));
    let most_leaks: Option<Uuid> =
        if ranked.len() == 1 || (ranked.len() >= 2 && ranked[0].1 > ranked[1].1) {
            Some(ranked[0].0)
        } else {
            None
        };

    // 3. A RUM application's: where the files its source maps name live.
    let by_source_maps: Option<(Uuid, Option<String>)> = if most_leaks.is_none() {
        if let Some(files) = app_files.filter(|f| !f.is_empty()) {
            let tree_refs: Vec<(Uuid, Option<&[String]>)> = repositories
                .iter()
                .map(|r| (r.id, tree_cache.get(&r.id).and_then(|o| o.as_deref())))
                .collect();
            choose_repository_of_files(files, &tree_refs)
        } else {
            None
        }
    } else {
        None
    };

    // 4. By the service's name, or the only repository.
    let by_name: Option<(Uuid, TelemetryFixRepositoryChoice)> =
        if most_leaks.is_none() && by_source_maps.is_none() {
            resolve_by_name_or_only(service_name, repositories)
        } else {
            None
        };

    let fallback_id: Option<Uuid> = most_leaks
        .or_else(|| by_source_maps.as_ref().map(|(id, _)| *id))
        .or_else(|| by_name.map(|(id, _)| id));
    let fallback_choice: Option<TelemetryFixRepositoryChoice> = if most_leaks.is_some() {
        Some(TelemetryFixRepositoryChoice::ServiceLeaks)
    } else if by_source_maps.is_some() {
        Some(TelemetryFixRepositoryChoice::SourceMaps)
    } else {
        by_name.map(|(_, c)| c)
    };

    type RepoLeakGroup = (Vec<TelemetryLeakToPlace>, Vec<Option<String>>);
    let mut group_order: Vec<Option<Uuid>> = Vec::new();
    let mut groups: HashMap<Option<Uuid>, RepoLeakGroup> = HashMap::new();

    for (leak, res) in leaks.iter().zip(resolved) {
        let key = res.as_ref().map(|r| r.repository_id).or(fallback_id);
        if !groups.contains_key(&key) {
            group_order.push(key);
        }
        let entry = groups.entry(key).or_default();
        entry.0.push(leak.clone());
        if let Some(r) = res {
            entry.1.push(r.service_path);
        }
    }

    let mut chosen = Vec::with_capacity(group_order.len());
    for key in group_order {
        let Some((group_leaks, by_files)) = groups.remove(&key) else {
            continue;
        };
        let Some(repo) = key.and_then(|id| by_id.get(&id).copied()) else {
            chosen.push(TelemetryLeakRepositoryGroup {
                repository: None,
                choice: None,
                folder: None,
                leaks: group_leaks,
            });
            continue;
        };

        let matched_folders: Vec<String> = by_files
            .iter()
            .filter_map(|p| p.as_ref().filter(|s| !s.is_empty()).cloned())
            .collect();
        let mut folder = if !by_files.is_empty() && matched_folders.len() == by_files.len() {
            shared_folder(&matched_folders)
        } else {
            None
        };

        if folder.is_none() && by_files.is_empty() {
            if let Some((sm_id, sm_folder)) = by_source_maps.as_ref() {
                if *sm_id == repo.id {
                    folder = sm_folder.clone();
                }
            }
        }
        if folder.is_none() {
            folder = get_service_folder(repo).await.filter(|s| !s.is_empty());
        }

        if let std::collections::hash_map::Entry::Vacant(entry) = tree_cache.entry(repo.id) {
            let paths = get_tree_paths(repo).await;
            entry.insert(paths);
        }
        let tree = tree_cache.get(&repo.id).and_then(|o| o.as_deref());
        let mapped_leaks = group_leaks
            .iter()
            .map(|l| in_repository(l, tree, folder.as_deref()))
            .collect();

        chosen.push(TelemetryLeakRepositoryGroup {
            repository: Some(repo.clone()),
            choice: if !by_files.is_empty() {
                Some(TelemetryFixRepositoryChoice::StackTrace)
            } else {
                fallback_choice
            },
            folder,
            leaks: mapped_leaks,
        });
    }

    chosen
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data_security::telemetry::leak_types::TelemetryLeakSignal;

    #[tokio::test]
    async fn resolves_repo_by_stack_trace_folder_and_maps_paths() {
        let repo_a = ResolvableRepository {
            id: Uuid::new_v4(),
            name: "monorepo".to_string(),
            organization_name: "acme".to_string(),
            repository_name: "monorepo".to_string(),
        };
        let repo_b = ResolvableRepository {
            id: Uuid::new_v4(),
            name: "other".to_string(),
            organization_name: "acme".to_string(),
            repository_name: "other".to_string(),
        };
        let mut place = TelemetryLeakPlace::empty(5);
        place.file_path = Some("src/billing/charge.ts".to_string());
        place.line_number = Some(12);
        let leak = TelemetryLeakToPlace {
            issue_id: "i1".to_string(),
            data_store_id: "s1".to_string(),
            check_id: "sensitive-data-in-telemetry".to_string(),
            finding_id: Some("f1".to_string()),
            signal: TelemetryLeakSignal::Logs,
            data_type_id: "email-address".to_string(),
            data_type_name: "Email address".to_string(),
            is_secret: false,
            location: "body".to_string(),
            key: None,
            is_masked_by_scrub_rule: false,
            places: vec![place],
        };
        let repo_a_id = repo_a.id;
        let groups = choose_telemetry_leak_repositories(
            &[leak],
            "billing",
            &[repo_a, repo_b],
            |repo| {
                let id = repo.id;
                async move {
                    if id == repo_a_id {
                        Some(vec![
                            "services/billing/src/billing/charge.ts".to_string(),
                            "README.md".to_string(),
                        ])
                    } else {
                        Some(vec!["src/index.ts".to_string()])
                    }
                }
            },
            |_repo| async { None },
            None,
        )
        .await;
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].repository.as_ref().map(|r| r.id), Some(repo_a_id));
        assert_eq!(
            groups[0].choice,
            Some(TelemetryFixRepositoryChoice::StackTrace)
        );
        assert_eq!(groups[0].folder.as_deref(), Some("services/billing"));
        assert_eq!(
            groups[0].leaks[0].places[0].file_path.as_deref(),
            Some("services/billing/src/billing/charge.ts")
        );
    }
}
