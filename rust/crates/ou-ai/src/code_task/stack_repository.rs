//! Which repository an exception's code is in, from its stack trace (Node's
//! `StackTraceRepoResolver`, its first method): the files its frames name, looked for in the
//! files of each repository the project has.
//!
//! The repository most of them are found in wins, by how much of each path matches when two
//! find as many. A file's bare name is weak evidence, and counts only where no other repository
//! has one of that name and this one has it once. Two that match alike are a tie, and a tie is
//! not guessed at.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

use ou_telemetry::source_maps::ResolvedStackFrame;

use super::source_links::{normalize_path, STRONG_MATCH_MIN_SEGMENTS};

/// How many of a trace's files are looked for, from its top (`MAX_CANDIDATE_PATHS`).
const MAX_CANDIDATE_PATHS: usize = 10;

/// The longest extension a file in a frame has.
const MAX_EXTENSION_LENGTH: usize = 10;

/// A character of a path, as `[\w.\-/\\@+~]` matches it.
fn is_path_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b"_.-/\\@+~".contains(&byte)
}

fn path_run_end(line: &[u8], from: usize) -> usize {
    from + line.get(from..).map_or(0, |rest| {
        rest.iter().take_while(|byte| is_path_byte(**byte)).count()
    })
}

/// Where `.<extension>:<digits>` ends, for a run of path characters that ends at `run_end` and
/// starts no later than `first_dot`; none when the run names no line of a file.
fn location_end(line: &[u8], first_dot: usize, run_end: usize) -> Option<usize> {
    let digits = line.get(run_end + 1..).map_or(0, |rest| {
        rest.iter().take_while(|byte| byte.is_ascii_digit()).count()
    });
    if line.get(run_end) != Some(&b':') || digits == 0 {
        return None;
    }
    let dot = line
        .get(first_dot..run_end)?
        .iter()
        .rposition(|byte| *byte == b'.')?
        + first_dot;
    let extension = line.get(dot + 1..run_end)?;
    let is_extension = (1..=MAX_EXTENSION_LENGTH).contains(&extension.len())
        && extension.first().is_some_and(u8::is_ascii_alphabetic)
        && extension.iter().all(u8::is_ascii_alphanumeric);
    is_extension.then_some(run_end + 1 + digits)
}

/// The paths a line names with a line number after them (`findPathsWithLineNumber`):
/// `/app/src/x.ts:12`, as Node, Ruby, Go and Java write a frame.
pub(crate) fn paths_with_line_number(line: &str) -> Vec<&str> {
    let bytes = line.as_bytes();
    let mut paths = Vec::new();
    let mut position = 0usize;
    while let Some(start) = bytes
        .get(position..)
        .and_then(|rest| rest.iter().position(|byte| is_path_byte(*byte)))
        .map(|offset| position + offset)
    {
        let run_end = path_run_end(bytes, start);
        if let Some(end) = location_end(bytes, start + 1, run_end) {
            paths.extend(line.get(start..run_end));
            position = end;
            continue;
        }
        // A drive letter ("C:") ends the run: the path is the one after the ":".
        let drive = run_end - 1;
        let has_drive = bytes.get(drive).is_some_and(u8::is_ascii_alphabetic)
            && bytes.get(run_end) == Some(&b':');
        if has_drive {
            let path_end = path_run_end(bytes, run_end + 1);
            if let Some(end) = location_end(bytes, run_end + 2, path_end) {
                paths.extend(line.get(drive..path_end));
                position = end;
                continue;
            }
        }
        position = run_end;
    }
    paths
}

/// The files a line of a Python traceback names: `File "/app/src/x.py", line 1`.
fn python_files(line: &str) -> Vec<&str> {
    let mut files = Vec::new();
    let mut rest = line;
    while let Some((_, after)) = rest.split_once("File") {
        rest = after;
        let trimmed = after.trim_start();
        if trimmed.len() == after.len() {
            continue;
        }
        let Some((file, after)) = trimmed
            .strip_prefix('"')
            .and_then(|quoted| quoted.split_once('"'))
        else {
            continue;
        };
        let names_a_line = after
            .trim_start()
            .strip_prefix(',')
            .and_then(|after| after.trim_start().strip_prefix("line"))
            .is_some_and(|after| {
                let number = after.trim_start();
                number.len() < after.len() && number.starts_with(|c: char| c.is_ascii_digit())
            });
        if names_a_line && !file.is_empty() {
            files.push(file);
        }
        rest = after;
    }
    files
}

/// The files a stack trace's frames name, as paths in a repository, from its top
/// (`extractCandidatePathsFromStackTrace`): no library's, each once.
pub fn candidate_paths(stack_trace: &str) -> Vec<String> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut candidates = Vec::new();
    for line in stack_trace.lines() {
        for raw in python_files(line)
            .into_iter()
            .chain(paths_with_line_number(line))
        {
            let Some(path) = normalize_path(raw) else {
                continue;
            };
            if seen.insert(path.clone()) {
                candidates.push(path);
            }
            if candidates.len() >= MAX_CANDIDATE_PATHS {
                return candidates;
            }
        }
    }
    candidates
}

/// A frame's path as a repository would name it (`cleanResolvedFramePath`): without the
/// scheme and host of an address, its query and hash, and the `./` and `../` before it.
fn clean_resolved_frame_path(raw: &str) -> String {
    let mut cleaned = raw.trim().replace('\\', "/");
    if let Some(scheme_end) = url_scheme_end(&cleaned) {
        let after_scheme = &cleaned[scheme_end..];
        cleaned = match after_scheme.find('/') {
            Some(slash) => after_scheme[slash + 1..].to_string(),
            None => String::new(),
        };
    }
    if let Some(query) = cleaned.find('?') {
        cleaned.truncate(query);
    }
    if let Some(hash) = cleaned.find('#') {
        cleaned.truncate(hash);
    }
    let mut rest = cleaned.as_str();
    while let Some(after) = rest.strip_prefix("./").or_else(|| rest.strip_prefix("../")) {
        rest = after;
    }
    rest.to_string()
}

/// Where `text`'s leading `scheme://` ends, as `^[a-zA-Z][a-zA-Z0-9+.-]*://` matches it.
fn url_scheme_end(text: &str) -> Option<usize> {
    let scheme_end = text.find("://")?;
    let scheme = text.get(..scheme_end)?;
    let mut bytes = scheme.bytes();
    let is_scheme = bytes
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic())
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'.'));
    is_scheme.then_some(scheme_end + 3)
}

/// The files source-map-resolved frames name, as paths in a repository, from the top
/// (`extractCandidatePathsFromResolvedFrames`): a resolved frame's original file, else the one
/// it reported; no library's, each once.
pub(crate) fn candidate_paths_of_frames(frames: &[ResolvedStackFrame]) -> Vec<String> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut candidates = Vec::new();
    for frame in frames {
        let raw = match frame.original_file_name.as_deref() {
            Some(original) if frame.resolved && !original.is_empty() => original,
            _ => frame.file_name.as_str(),
        };
        if raw.is_empty() {
            continue;
        }
        let Some(path) = normalize_path(&clean_resolved_frame_path(raw)) else {
            continue;
        };
        if seen.insert(path.clone()) {
            candidates.push(path);
            if candidates.len() >= MAX_CANDIDATE_PATHS {
                break;
            }
        }
    }
    candidates
}

/// `primary`'s paths, then `secondary`'s, each once and at most [`MAX_CANDIDATE_PATHS`] of
/// them (`mergeCandidatePaths`).
pub(crate) fn merge_candidate_paths(primary: &[String], secondary: &[String]) -> Vec<String> {
    let mut seen: HashSet<&str> = HashSet::new();
    let mut merged = Vec::new();
    for path in primary.iter().chain(secondary) {
        if path.is_empty() || !seen.insert(path.as_str()) {
            continue;
        }
        merged.push(path.clone());
        if merged.len() >= MAX_CANDIDATE_PATHS {
            break;
        }
    }
    merged
}

/// A repository's files by the name each ends with (`RepositoryMatchState`'s `basenameCounts`
/// and `treePathsByBasename`): indexed once, then looked through for as many traces as are
/// asked about.
#[derive(Debug, Clone, Default)]
pub struct IndexedFiles {
    by_name: HashMap<String, Vec<String>>,
}

/// The longest end of a trace's path found among a repository's files
/// (`CandidateSuffixMatch`).
#[derive(Debug)]
struct SuffixMatch<'a> {
    /// The end of the path that was found (`matchedSuffix`).
    suffix: String,
    /// How many segments it has (`matchedSegmentCount`).
    segments: usize,
    /// The files it is the end of (`matchedTreePaths`).
    files: Vec<&'a str>,
}

impl IndexedFiles {
    /// `paths`, by the name each ends with (`buildRepositoryMatchState`).
    pub fn of(paths: &[String]) -> Self {
        let mut by_name: HashMap<String, Vec<String>> = HashMap::new();
        for path in paths {
            let name = path.rsplit('/').next().unwrap_or(path);
            by_name
                .entry(name.to_string())
                .or_default()
                .push(path.clone());
        }
        Self { by_name }
    }

    /// The files that end with the longest end of `path` found here, whether that end has two
    /// segments or more, and whether the file's name is found here once (`matchPathInTree`).
    pub fn tree_match(&self, path: &str) -> Option<(Vec<String>, bool, bool)> {
        let found = self.longest_match(path)?;
        let name = path.rsplit('/').next().unwrap_or(path);
        Some((
            found.files.iter().map(ToString::to_string).collect(),
            found.segments >= STRONG_MATCH_MIN_SEGMENTS,
            self.count_named(name) == 1,
        ))
    }

    /// The longest suffix match of `path`: `(matched_tree_paths, matched_segment_count)`.
    pub fn longest_tree_match(&self, path: &str) -> Option<(Vec<String>, usize)> {
        let found = self.longest_match(path)?;
        Some((
            found.files.iter().map(ToString::to_string).collect(),
            found.segments,
        ))
    }

    fn count_named(&self, name: &str) -> usize {
        self.by_name.get(name).map_or(0, Vec::len)
    }

    /// The longest end of `path` found here (`matchCandidateAgainstRepository`):
    /// `src/billing/charge.ts` is tried whole, then `billing/charge.ts`, then `charge.ts`.
    fn longest_match(&self, path: &str) -> Option<SuffixMatch<'_>> {
        let segments: Vec<&str> = path.split('/').collect();
        let name = segments.last().filter(|name| !name.is_empty())?;
        let named = self.by_name.get(*name)?;
        (0..segments.len()).find_map(|start| {
            let suffix = segments.get(start..)?.join("/");
            let within = format!("/{suffix}");
            let files: Vec<&str> = named
                .iter()
                .map(String::as_str)
                .filter(|known| *known == suffix || known.ends_with(&within))
                .collect();
            (!files.is_empty()).then(|| SuffixMatch {
                segments: segments.len() - start,
                suffix,
                files,
            })
        })
    }
}

/// How a trace's files matched the repository they are in (the winner of
/// `resolveViaStackTrace`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraceMatch {
    /// The repository, by its place among those looked through.
    pub index: usize,
    /// The ends of the trace's paths found in its files, each once, in the trace's order
    /// (`matchedSuffixes`): what the evidence names.
    pub matched: Vec<String>,
    /// The folder every file they matched is in, by whole segments (`deepestCommonPrefix`):
    /// `services/checkout` for `services/checkout/src/x.ts` matched by `src/x.ts`. None when
    /// one of them is at the repository's root, or they share none.
    pub folder: Option<String>,
}

/// The repository `candidates` are in (`resolveViaStackTrace`), by its place among
/// `repositories` - each one's files; none when they are in none of them, or in two alike.
#[cfg(test)]
pub(crate) fn repository_of(candidates: &[String], repositories: &[&[String]]) -> Option<usize> {
    let indexed: Vec<IndexedFiles> = repositories
        .iter()
        .map(|paths| IndexedFiles::of(paths))
        .collect();
    let indexed: Vec<&IndexedFiles> = indexed.iter().collect();
    match_of(candidates, &indexed).map(|found| found.index)
}

/// The repository `candidates` are in, with the ends of their paths it has and the folder
/// they are in (`resolveViaStackTrace`): none when they are in none of `repositories`, or in
/// two alike.
pub fn match_of(candidates: &[String], repositories: &[&IndexedFiles]) -> Option<TraceMatch> {
    let mut scored: Vec<(usize, usize, usize, Vec<SuffixMatch<'_>>)> = repositories
        .iter()
        .enumerate()
        .filter_map(|(index, own)| {
            let matches: Vec<SuffixMatch<'_>> = candidates
                .iter()
                .filter_map(|path| {
                    let found = own.longest_match(path)?;
                    if found.segments >= STRONG_MATCH_MIN_SEGMENTS {
                        return Some(found);
                    }
                    // A bare name, the whole of what was found, is weak evidence.
                    let name = found.suffix.as_str();
                    let is_only_here = own.count_named(name) == 1
                        && repositories
                            .iter()
                            .enumerate()
                            .all(|(other, files)| other == index || files.count_named(name) == 0);
                    is_only_here.then_some(found)
                })
                .collect();
            let depth = matches.iter().map(|found| found.segments).sum();
            (!matches.is_empty()).then_some((matches.len(), depth, index, matches))
        })
        .collect();
    scored.sort_by_key(|(count, depth, _, _)| Reverse((*count, *depth)));
    let mut scored = scored.into_iter();
    let (count, depth, index, matches) = scored.next()?;
    // A tie is not guessed at.
    if scored
        .next()
        .is_some_and(|(next, next_depth, _, _)| (next, next_depth) == (count, depth))
    {
        return None;
    }
    let mut matched: Vec<String> = Vec::new();
    let mut folders: Vec<&str> = Vec::new();
    for found in &matches {
        for file in &found.files {
            folders.push(
                file.strip_suffix(found.suffix.as_str())
                    .and_then(|folder| folder.strip_suffix('/'))
                    .unwrap_or(""),
            );
        }
        if !matched.contains(&found.suffix) {
            matched.push(found.suffix.clone());
        }
    }
    Some(TraceMatch {
        index,
        matched,
        folder: deepest_common_folder(&folders),
    })
}

/// The folder all of `folders` are in, by whole segments (`deepestCommonPrefix`): a file at the
/// root is in "", which has none in common with any other.
fn deepest_common_folder(folders: &[&str]) -> Option<String> {
    let mut common: Option<Vec<&str>> = None;
    for folder in folders {
        let segments: Vec<&str> = if folder.is_empty() {
            Vec::new()
        } else {
            folder.split('/').collect()
        };
        common = Some(match common {
            None => segments,
            Some(common) => common
                .iter()
                .zip(&segments)
                .take_while(|(shared, other)| shared == other)
                .map(|(shared, _)| *shared)
                .collect(),
        });
    }
    common
        .filter(|common| !common.is_empty())
        .map(|common| common.join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(paths: &[&str]) -> Vec<String> {
        paths.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn the_files_of_a_trace_are_read_in_every_languages_frames() {
        let trace = "Error: boom\n    at charge (/app/src/billing/charge.ts:12:5)\n    at run (/app/node_modules/express/lib/router.js:3:1)\n    at /app/src/billing/charge.ts:99:1\n  File \"/usr/src/app/worker/tasks.py\", line 41, in run\n  File \"<frozen importlib._bootstrap>\", line 1\n\t/app/pkg/queue/queue.go:88 +0x1b\n    at com.acme.Cart.total(Cart.java:12)\n    from C:\\app\\lib\\cart.rb:7\nno file here: 12";
        assert_eq!(
            candidate_paths(trace),
            [
                "src/billing/charge.ts",
                "worker/tasks.py",
                "pkg/queue/queue.go",
                "Cart.java",
                "lib/cart.rb",
            ]
        );
        let long: String = (0..40)
            .map(|n| format!("at /app/src/f{n}.ts:1\n"))
            .collect();
        assert_eq!(candidate_paths(&long).len(), MAX_CANDIDATE_PATHS);
        assert!(candidate_paths("TypeError: x is undefined").is_empty());
    }

    #[test]
    fn the_repository_most_of_the_files_are_in_is_the_one() {
        let api = files(&[
            "services/pay/src/billing/charge.ts",
            "src/index.ts",
            "README.md",
        ]);
        let web = files(&["src/index.ts", "src/cart.ts"]);
        let repositories = [api.as_slice(), web.as_slice()];
        let candidates = |paths: &[&str]| files(paths);
        assert_eq!(
            repository_of(
                &candidates(&["src/billing/charge.ts", "src/index.ts"]),
                &repositories
            ),
            Some(0)
        );
        // Found alike in both: not guessed at.
        assert_eq!(
            repository_of(&candidates(&["src/index.ts"]), &repositories),
            None
        );
        // A bare name counts only where no other repository has one.
        assert_eq!(
            repository_of(&candidates(&["dist/cart.ts"]), &repositories),
            Some(1)
        );
        assert_eq!(
            repository_of(&candidates(&["dist/index.ts"]), &repositories),
            None
        );
        assert_eq!(
            repository_of(&candidates(&["gone.ts"]), &repositories),
            None
        );
        assert_eq!(repository_of(&[], &repositories), None);
    }

    #[test]
    fn a_match_names_the_ends_of_the_paths_it_found_and_the_folder_they_are_in() {
        let checkout = files(&[
            "services/checkout/src/cart/total.ts",
            "services/checkout/src/server.ts",
            "README.md",
        ]);
        let billing = files(&["src/billing/charge.ts", "src/billing/refund.ts"]);
        let indexed = [IndexedFiles::of(&checkout), IndexedFiles::of(&billing)];
        let repositories: Vec<&IndexedFiles> = indexed.iter().collect();
        assert_eq!(
            match_of(
                &files(&["src/cart/total.ts", "src/server.ts", "src/cart/total.ts"]),
                &repositories
            ),
            Some(TraceMatch {
                index: 0,
                matched: files(&["src/cart/total.ts", "src/server.ts"]),
                folder: Some("services/checkout".to_string()),
            })
        );
        // Files at the repository's root are in no folder.
        assert_eq!(
            match_of(&files(&["app/src/billing/charge.ts"]), &repositories),
            Some(TraceMatch {
                index: 1,
                matched: files(&["src/billing/charge.ts"]),
                folder: None,
            })
        );
        // A bare name found once, and nowhere else, counts; its folder is where it is.
        assert_eq!(
            match_of(&files(&["dist/total.ts"]), &repositories).map(|found| found.folder),
            Some(Some("services/checkout/src/cart".to_string()))
        );
        assert_eq!(match_of(&files(&["gone.ts"]), &repositories), None);
    }

    #[test]
    fn the_folder_of_files_in_two_folders_is_the_part_they_share() {
        assert_eq!(
            deepest_common_folder(&["services/checkout", "services/checkout"]),
            Some("services/checkout".to_string())
        );
        assert_eq!(
            deepest_common_folder(&["services/checkout/src", "services/billing"]),
            Some("services".to_string())
        );
        assert_eq!(
            deepest_common_folder(&["services/checkout", "apps/web"]),
            None
        );
        assert_eq!(deepest_common_folder(&["services/checkout", ""]), None);
        assert_eq!(deepest_common_folder(&[]), None);
        // By whole segments: billing-v2 is not billing.
        assert_eq!(
            deepest_common_folder(&["services/billing", "services/billing-v2"]),
            Some("services".to_string())
        );
    }

    fn frame(file_name: &str, original: Option<&str>) -> ResolvedStackFrame {
        ResolvedStackFrame {
            function_name: "e".to_string(),
            file_name: file_name.to_string(),
            line_number: 1,
            column_number: Some(5),
            in_app: true,
            resolved: original.is_some(),
            original_file_name: original.map(ToString::to_string),
            original_line_number: original.map(|_| 14),
            original_column_number: None,
            original_function_name: None,
            source_code_snippet: None,
        }
    }

    #[test]
    fn the_files_of_resolved_frames_are_their_sources_the_unresolved_as_reported() {
        let frames = [
            frame(
                "https://shop.example.com/assets/main.js",
                Some("webpack://shop/./src/orders/parser.ts?v=2#top"),
            ),
            // The same source again, and a library's.
            frame(
                "https://shop.example.com/assets/main.js",
                Some("src/orders/parser.ts"),
            ),
            frame(
                "https://shop.example.com/assets/main.js",
                Some("../node_modules/lodash/map.js"),
            ),
            // Not resolved: the file it reported, without its address.
            frame("https://shop.example.com/assets/chunk.js", None),
            frame("", None),
        ];
        assert_eq!(
            candidate_paths_of_frames(&frames),
            ["src/orders/parser.ts", "assets/chunk.js"]
        );
        let many: Vec<ResolvedStackFrame> = (0..MAX_CANDIDATE_PATHS + 3)
            .map(|index| frame("bundle.js", Some(&format!("src/file{index}.ts"))))
            .collect();
        assert_eq!(candidate_paths_of_frames(&many).len(), MAX_CANDIDATE_PATHS);
    }

    #[test]
    fn the_sources_paths_come_before_the_reported_ones_each_once() {
        assert_eq!(
            merge_candidate_paths(
                &files(&["src/orders/parser.ts", "src/app.ts"]),
                &files(&["assets/main.js", "src/app.ts", ""]),
            ),
            ["src/orders/parser.ts", "src/app.ts", "assets/main.js"]
        );
        let long = files(&["a", "b", "c", "d", "e", "f", "g", "h"]);
        assert_eq!(
            merge_candidate_paths(&long, &files(&["i", "j", "k", "l"])).len(),
            MAX_CANDIDATE_PATHS
        );
        assert_eq!(
            clean_resolved_frame_path(" ./../src\\a.ts?x#y "),
            "src/a.ts"
        );
        assert_eq!(clean_resolved_frame_path("webpack://shop"), "");
    }
}
