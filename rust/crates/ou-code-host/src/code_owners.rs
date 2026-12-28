//! WHO OWNS A FILE, AS A REPOSITORY'S CODE OWNERS FILE SAYS (Node's
//! `Utils/CodeRepository/CodeOwners` and `CodeOwnersMatching`).
//!
//! GitHub reads CODEOWNERS from `.github/`, the repository's root or `docs/`, the first it
//! finds; GitLab from the root, `docs/` or `.gitlab/`. Both write one rule a line - a path
//! pattern, then its owners - and read them the same way:
//!
//! - `#` starts a comment, at the start of a line or after a space; `\#` is a `#` of the
//!   pattern, and `\ ` a space of it.
//! - An owner is a user (`@alice`), a team (`@acme/payments`) or an email address. A pattern
//!   with no owners leaves its files unowned.
//! - The patterns are gitignore's: `*` any text within one folder, `?` one character, `**`
//!   any folders; a pattern with a `/` before its end is read from the repository's root, any
//!   other at any depth; one that names a folder owns everything in it, and one ending in `/`
//!   only a folder.
//! - The last rule that matches a file decides its owners.
//!
//! GitLab also has sections (`[Documentation] @docs-team`, `^[Optional]`, `[Backend][2]`): a
//! rule in a section with no owners of its own takes the section's, and each section decides
//! apart - a file is owned by the last matching rule of every section, together.
//!
//! Pure, and with no pattern language built from the file: a pattern is matched folder by
//! folder, character by character, so a file someone wrote can never hold the server.

use std::collections::{HashMap, HashSet};

use crate::kind::CodeRepositoryType;

/// The most of a code owners file read, in characters.
pub const MAX_CODE_OWNERS_FILE_LENGTH: usize = 200_000;
/// The most rules of a code owners file read.
pub const MAX_CODE_OWNERS_RULES: usize = 5_000;
const MAX_PATTERN_LENGTH: usize = 500;
const MAX_OWNERS_PER_RULE: usize = 50;
const MAX_PATH_LENGTH: usize = 1_000;
/// The longest handle or email address an owner is.
const MAX_OWNER_LENGTH: usize = 254;
/// The longest name of a GitLab section.
const MAX_SECTION_LENGTH: usize = 200;

/// The most reviewers a pull request asks for by itself, so a broad diff never asks dozens of
/// people (`DEFAULT_MAX_CODE_OWNER_REVIEWERS`).
pub const DEFAULT_MAX_CODE_OWNER_REVIEWERS: usize = 5;

/// Automated accounts never asked to review.
const KNOWN_BOT_HANDLES: [&str; 6] = [
    "oneuptime[bot]",
    "oneuptime-bot",
    "oneuptime-ai-bot",
    "dependabot[bot]",
    "renovate[bot]",
    "github-actions[bot]",
];

/// Where `kind`'s host looks for its code owners file, in the order it looks
/// (`getCodeOwnersSearchPaths`).
pub fn code_owners_search_paths(kind: CodeRepositoryType) -> &'static [&'static str] {
    match kind {
        CodeRepositoryType::GitLab => &["CODEOWNERS", "docs/CODEOWNERS", ".gitlab/CODEOWNERS"],
        CodeRepositoryType::Forgejo => &[
            "CODEOWNERS",
            ".forgejo/CODEOWNERS",
            ".gitea/CODEOWNERS",
            ".github/CODEOWNERS",
            "docs/CODEOWNERS",
        ],
        CodeRepositoryType::GitHub | CodeRepositoryType::Git => {
            &[".github/CODEOWNERS", "CODEOWNERS", "docs/CODEOWNERS"]
        }
    }
}

/// One rule of a code owners file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeOwnersRule {
    /// The files it is about.
    pub pattern: String,
    /// Who owns them, as written; none leaves them unowned.
    pub owners: Vec<String>,
    /// The GitLab section it is in; empty for none.
    pub section: String,
}

/// A code owners file's rules, in the order it writes them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CodeOwnersFile {
    /// Its rules.
    pub rules: Vec<CodeOwnersRule>,
}

fn is_handle_segment(segment: &str) -> bool {
    segment.starts_with(|first: char| first.is_ascii_alphanumeric())
        && segment
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
}

/// Whether `token` is an owner as a code owners file writes one (`isCodeOwner`): `@user`,
/// `@org/team`, or an email address.
pub fn is_code_owner(token: &str) -> bool {
    if token.chars().count() > MAX_OWNER_LENGTH {
        return false;
    }
    if let Some(handle) = token.strip_prefix('@') {
        return handle.split('/').all(is_handle_segment);
    }
    let Some((local, domain)) = token.split_once('@') else {
        return false;
    };
    // Something, an `@`, and a dotted domain with something on both sides of a dot.
    !local.is_empty()
        && !token.contains(char::is_whitespace)
        && !domain.contains('@')
        && domain
            .char_indices()
            .any(|(at, c)| c == '.' && at > 0 && at + 1 < domain.len())
}

/// The line without its comment: from an unescaped `#` at its start or after a space.
fn without_comment(line: &str) -> &str {
    let mut escaped = false;
    let mut after_space = true;
    for (at, c) in line.char_indices() {
        if escaped {
            escaped = false;
            after_space = false;
            continue;
        }
        if c == '#' && after_space {
            return line.get(..at).unwrap_or_default();
        }
        escaped = c == '\\';
        after_space = c.is_whitespace();
    }
    line
}

/// A line split at its unescaped spaces, each token with its escapes read.
fn tokens_of(line: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut characters = line.chars().peekable();
    while let Some(c) = characters.next() {
        if c == '\\' && characters.peek().is_some() {
            current.extend(characters.next());
        } else if c.is_whitespace() {
            if !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
        } else {
            current.push(c);
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

fn owners_among(tokens: impl IntoIterator<Item = String>) -> Vec<String> {
    tokens
        .into_iter()
        .filter(|token| is_code_owner(token))
        .take(MAX_OWNERS_PER_RULE)
        .collect()
}

/// A GitLab section's header - `[Name]`, `^[Optional]`, `[Name][2]` - and its default owners,
/// or none for any other line.
fn read_section_header(line: &str) -> Option<(String, Vec<String>)> {
    let line = line.strip_prefix('^').unwrap_or(line);
    let (name, mut rest) = line.strip_prefix('[')?.split_once(']')?;
    let length = name.chars().count();
    if length == 0 || length > MAX_SECTION_LENGTH {
        return None;
    }
    // How many must approve: `[2]`.
    if let Some((count, after)) = rest
        .strip_prefix('[')
        .and_then(|rest| rest.split_once(']'))
        .filter(|(count, _)| {
            (1..=3).contains(&count.len()) && count.bytes().all(|byte| byte.is_ascii_digit())
        })
    {
        let _ = count;
        rest = after;
    }
    Some((name.trim().to_lowercase(), owners_among(tokens_of(rest))))
}

/// A code owners file's rules, in the order it writes them (`parseCodeOwners`).
pub fn parse_code_owners(text: &str) -> CodeOwnersFile {
    let text: String = text.chars().take(MAX_CODE_OWNERS_FILE_LENGTH).collect();
    let mut rules = Vec::new();
    let mut section = String::new();
    let mut section_owners: Vec<String> = Vec::new();
    for line in text.lines() {
        if rules.len() >= MAX_CODE_OWNERS_RULES {
            break;
        }
        let line = without_comment(line).trim();
        if line.is_empty() {
            continue;
        }
        if let Some((name, owners)) = read_section_header(line) {
            section = name;
            section_owners = owners;
            continue;
        }
        let mut tokens = tokens_of(line).into_iter();
        let Some(pattern) = tokens
            .next()
            .filter(|pattern| pattern.chars().count() <= MAX_PATTERN_LENGTH)
        else {
            continue;
        };
        let owners = owners_among(tokens);
        rules.push(CodeOwnersRule {
            pattern,
            owners: if owners.is_empty() {
                section_owners.clone()
            } else {
                owners
            },
            section: section.clone(),
        });
    }
    CodeOwnersFile { rules }
}

/// Whether `items` are matched by `pattern`, whose `is_many` items stand for any number of
/// them and whose others each `match_one`: what can be matched so far is kept as it goes, so a
/// pattern full of stars is still quick.
fn matches_all<P, T>(
    pattern: &[P],
    items: &[T],
    is_many: impl Fn(&P) -> bool,
    match_one: impl Fn(&P, &T) -> bool,
) -> bool {
    // `reached[n]`: the pattern so far matches the first n items.
    let mut reached = vec![false; items.len() + 1];
    if let Some(first) = reached.first_mut() {
        *first = true;
    }
    for part in pattern {
        let mut next = vec![false; items.len() + 1];
        if is_many(part) {
            let mut any = false;
            for (before, after) in reached.iter().zip(next.iter_mut()) {
                any |= *before;
                *after = any;
            }
        } else {
            for ((before, item), after) in reached.iter().zip(items).zip(next.iter_mut().skip(1)) {
                *after = *before && match_one(part, item);
            }
        }
        reached = next;
    }
    reached.last().copied().unwrap_or(false)
}

/// Whether one folder's or file's name matches one part of a pattern (`matchesPatternPart`):
/// `*` any characters, `?` one, anything else itself.
pub fn matches_pattern_part(part: &str, name: &str) -> bool {
    let part: Vec<char> = part.chars().collect();
    let name: Vec<char> = name.chars().collect();
    matches_all(&part, &name, |p| *p == '*', |p, c| *p == '?' || p == c)
}

/// Whether a pattern of a code owners file matches a file's path, as both hosts read it
/// (`matchesCodeOwnersPattern`).
pub fn matches_code_owners_pattern(pattern: &str, file_path: &str) -> bool {
    let path = file_path.trim().trim_start_matches('/');
    if pattern.is_empty() || path.is_empty() || path.chars().count() > MAX_PATH_LENGTH {
        return false;
    }
    let only_folders = pattern.ends_with('/');
    let body = pattern.trim_end_matches('/');
    let is_anchored = body.contains('/');
    let trimmed = body.trim_start_matches('/');
    // "/" or "*" alone: everything.
    if matches!(trimmed, "" | "*" | "**") {
        return true;
    }
    let parts: Vec<&str> = (!is_anchored)
        .then_some("**")
        .into_iter()
        .chain(trimmed.split('/').filter(|part| !part.is_empty()))
        .collect();
    let names: Vec<&str> = path.split('/').filter(|name| !name.is_empty()).collect();
    // Patterns whose last segment holds a single-segment wildcard (`*` or `?`, not `**`),
    // such as `docs/*` or `/infra/*.tf`, match only the whole file path so `docs/*` owns
    // files directly in `docs/` without swallowing nested subdirectories (GitHub & GitLab
    // CODEOWNERS rules). Patterns naming a folder (`docs/`, `/docs`, `docs/*/`) still own
    // everything beneath that folder.
    let whole_path_only = !only_folders
        && parts
            .last()
            .is_some_and(|part| *part != "**" && (part.contains('*') || part.contains('?')));
    if whole_path_only {
        return matches_all(
            &parts,
            &names,
            |part| *part == "**",
            |part, name| matches_pattern_part(part, name),
        );
    }
    // The file itself, or a folder it is in: a pattern that names a folder owns everything in
    // it. One ending in "/" names only a folder.
    let longest = if only_folders {
        names.len().saturating_sub(1)
    } else {
        names.len()
    };
    (1..=longest).rev().any(|length| {
        matches_all(
            &parts,
            names.get(..length).unwrap_or_default(),
            |part| *part == "**",
            |part, name| matches_pattern_part(part, name),
        )
    })
}

/// The owners of a file (`getCodeOwnersOfPath`): the last matching rule's, or - where the
/// file has GitLab sections - the last matching rule's of each section, together. Each owner
/// once, as written.
pub fn code_owners_of_path<'a>(file: &'a CodeOwnersFile, file_path: &str) -> Vec<&'a str> {
    let mut sections: Vec<&str> = Vec::new();
    let mut last_of: HashMap<&str, &CodeOwnersRule> = HashMap::new();
    for rule in &file.rules {
        if matches_code_owners_pattern(&rule.pattern, file_path)
            && last_of.insert(&rule.section, rule).is_none()
        {
            sections.push(&rule.section);
        }
    }
    let mut owners: Vec<&str> = Vec::new();
    for rule in sections.iter().filter_map(|section| last_of.get(section)) {
        for owner in &rule.owners {
            if !owners.contains(&owner.as_str()) {
                owners.push(owner);
            }
        }
    }
    owners
}

/// Whether a handle is an automated account's (`isBotCodeOwnerHandle`): an App's, a known
/// bot's, or the one GitLab makes for a project's or group's access token
/// (`project_123_bot_abcdef`).
pub fn is_bot_handle(handle: &str) -> bool {
    let handle = handle.trim().trim_start_matches('@').to_lowercase();
    if handle.ends_with("[bot]") || KNOWN_BOT_HANDLES.contains(&handle.as_str()) {
        return true;
    }
    let token_bot = handle
        .strip_prefix("project_")
        .or_else(|| handle.strip_prefix("group_"))
        .and_then(|rest| rest.split_once("_bot_"));
    token_bot.is_some_and(|(id, suffix)| {
        !id.is_empty()
            && id.bytes().all(|byte| byte.is_ascii_digit())
            && !suffix.is_empty()
            && suffix.bytes().all(|byte| byte.is_ascii_hexdigit())
    })
}

/// Who a pull request asks to review, by the code owners of the files it changes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CodeOwnerReviewers {
    /// People, by their handle.
    pub reviewers: Vec<String>,
    /// Teams of the repository's organization, by their slug. None on GitLab, which asks
    /// people only.
    pub team_reviewers: Vec<String>,
}

impl CodeOwnerReviewers {
    /// Whether nobody is asked.
    pub fn is_empty(&self) -> bool {
        self.reviewers.is_empty() && self.team_reviewers.is_empty()
    }
}

/// What [`reviewers_of_paths`] asks by.
#[derive(Debug, Clone, Copy)]
pub struct ReviewersAsk<'a> {
    /// The host: GitLab asks people only.
    pub kind: CodeRepositoryType,
    /// The repository's organization, whose teams alone can be asked.
    pub organization_name: &'a str,
    /// The files the pull request changes.
    pub file_paths: &'a [String],
    /// Who opened it, who cannot review it.
    pub author_login: Option<&'a str>,
}

/// A repository's path as a code owners file names it (`normalizeCodeOwnersFilePath`).
fn normalized_path(path: &str) -> String {
    let path = path.trim().replace('\\', "/");
    let mut parts = path.split('/').filter(|part| !part.is_empty()).peekable();
    while parts.next_if(|part| *part == ".").is_some() {}
    parts.collect::<Vec<_>>().join("/")
}

/// Who owns some files, as [`owners_of_paths`] reads it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PathOwners<'a> {
    /// Each owner once, as first written: those of the most files first, then in the order the
    /// files name them.
    pub owners: Vec<&'a str>,
    /// The files somebody owns, each with its owners.
    pub files: Vec<(String, Vec<&'a str>)>,
}

/// Who owns `paths` (`resolveCodeOwnersFromFile`): people, teams and email addresses, each one
/// whatever case it is written in. A bot's account is nobody to turn to, and is left out.
pub fn owners_of_paths<'a>(file: &'a CodeOwnersFile, paths: &[String]) -> PathOwners<'a> {
    let is_same = |one: &str, other: &str| one.to_lowercase() == other.to_lowercase();
    let mut seen_paths = HashSet::new();
    // Each owner, as first written, and how many of the files are theirs.
    let mut owned: Vec<(&'a str, usize)> = Vec::new();
    let mut files = Vec::new();
    for path in paths.iter().map(|path| normalized_path(path)) {
        if path.is_empty() || !seen_paths.insert(path.clone()) {
            continue;
        }
        let mut owners: Vec<&'a str> = Vec::new();
        for owner in code_owners_of_path(file, &path) {
            if is_bot_handle(owner) || owners.iter().any(|known| is_same(known, owner)) {
                continue;
            }
            match owned.iter_mut().find(|(known, _)| is_same(known, owner)) {
                Some((known, count)) => {
                    *count += 1;
                    owners.push(*known);
                }
                None => {
                    owned.push((owner, 1));
                    owners.push(owner);
                }
            }
        }
        if !owners.is_empty() {
            files.push((path, owners));
        }
    }
    // Stable: owners of as many files stay in the order they were named.
    owned.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
    PathOwners {
        owners: owned.into_iter().map(|(owner, _)| owner).collect(),
        files,
    }
}

/// Who owns the files a pull request changes and can be asked to review it, as many as it
/// asks for by itself (`resolveCodeOwnersFromFile`): those who own the most of them first,
/// then in the order the files name them; never who opened it, nor a bot.
pub fn reviewers_of_paths(file: &CodeOwnersFile, ask: &ReviewersAsk<'_>) -> CodeOwnerReviewers {
    let author = ask
        .author_login
        .map(|login| login.trim().trim_start_matches('@').to_lowercase())
        .filter(|login| !login.is_empty());
    let organization = ask.organization_name.trim().to_lowercase();
    let mut asked = CodeOwnerReviewers::default();
    for owner in owners_of_paths(file, ask.file_paths).owners {
        // An email address is nobody a host can be asked for.
        let Some(handle) = owner.strip_prefix('@') else {
            continue;
        };
        if asked.reviewers.len() + asked.team_reviewers.len() >= DEFAULT_MAX_CODE_OWNER_REVIEWERS {
            break;
        }
        let Some((team_of, team)) = handle.split_once('/') else {
            let is_author = author.as_deref() == Some(handle.to_lowercase().as_str());
            if !is_author {
                asked.reviewers.push(handle.to_string());
            }
            continue;
        };
        // A team is asked by its name within the repository's organization.
        let is_known = asked
            .team_reviewers
            .iter()
            .any(|known| known.eq_ignore_ascii_case(team));
        if ask.kind != CodeRepositoryType::GitLab
            && !team.contains('/')
            && !is_known
            && (organization.is_empty() || team_of.to_lowercase() == organization)
        {
            asked.team_reviewers.push(team.to_string());
        }
    }
    asked
}

#[cfg(test)]
mod tests {
    use super::*;

    fn owners(text: &str, path: &str) -> Vec<String> {
        code_owners_of_path(&parse_code_owners(text), path)
            .into_iter()
            .map(str::to_string)
            .collect()
    }

    #[test]
    fn patterns_match_as_the_hosts_read_them() {
        for (pattern, path, matches) in [
            ("*", "a/b.ts", true),
            ("/", "a/b.ts", true),
            ("*.ts", "a/b/c.ts", true),
            ("*.ts", "a/b/c.tsx", false),
            ("docs/", "docs/readme.md", true),
            ("docs/", "src/docs/readme.md", true),
            ("docs/", "docs", false),
            ("/docs", "src/docs/readme.md", false),
            ("/docs", "docs/deep/readme.md", true),
            ("src/*", "src/a.ts", true),
            ("src/*", "src/deep/a.ts", false),
            ("docs/*", "docs/getting-started.md", true),
            ("docs/*", "docs/build-app/troubleshooting.md", false),
            ("/app/*", "app/x.txt", true),
            ("/app/*", "app/deep/x.txt", false),
            ("docs/*/", "docs/build-app/troubleshooting.md", true),
            ("docs/*/", "docs/getting-started.md", false),
            ("*.ts", "foo.ts/bar.js", false),
            ("docs/**", "docs/build-app/troubleshooting.md", true),
            ("src/**/a.ts", "src/x/y/a.ts", true),
            ("src/**/a.ts", "src/a.ts", true),
            ("src/?.ts", "src/a.ts", true),
            ("src/?.ts", "src/ab.ts", false),
            ("a*b*c*d*e", "aXbXcXdXf", false),
            ("", "a", false),
            ("a", "", false),
        ] {
            assert_eq!(
                matches_code_owners_pattern(pattern, path),
                matches,
                "{pattern:?} on {path:?}"
            );
        }
        // A pattern full of stars is still quick.
        assert!(!matches_pattern_part(
            &"*a".repeat(200),
            &format!("{}b", "a".repeat(900))
        ));
    }

    #[test]
    fn the_last_rule_that_matches_decides_and_comments_and_escapes_are_read() {
        let file = "# Everyone\n* @everyone # all of it\n/src/ @acme/backend ops@acme.com not-an-owner\n/src/secret.ts\nwith\\ space.md @writer\n\\#hash.md @hasher\r\n";
        assert_eq!(owners(file, "readme.md"), vec!["@everyone"]);
        assert_eq!(
            owners(file, "src/a.ts"),
            vec!["@acme/backend", "ops@acme.com"]
        );
        assert!(owners(file, "src/secret.ts").is_empty());
        assert_eq!(owners(file, "docs/with space.md"), vec!["@writer"]);
        assert_eq!(owners(file, "#hash.md"), vec!["@hasher"]);

        // GitHub/GitLab CODEOWNERS precedence: `/app/*` and `docs/*` must not override
        // nested subdirectories owned by `*` or `/docs/api/`.
        let nested = "* @root\n/app/* @direct\n/docs/api/ @api-team\ndocs/* @docs-team\n";
        assert_eq!(owners(nested, "app/x.txt"), vec!["@direct"]);
        assert_eq!(owners(nested, "app/deep/x.txt"), vec!["@root"]);
        assert_eq!(owners(nested, "docs/intro.md"), vec!["@docs-team"]);
        assert_eq!(owners(nested, "docs/api/endpoints.md"), vec!["@api-team"]);
    }

    #[test]
    fn each_gitlab_section_decides_apart_with_its_own_owners() {
        let file = "* @root\n[Docs] @docs-team\n*.md\n^[Backend][2] @backend\n/api/ @api\n/api/readme.md\n[not a section\n";
        assert_eq!(owners(file, "main.go"), vec!["@root"]);
        assert_eq!(owners(file, "readme.md"), vec!["@root", "@docs-team"]);
        assert_eq!(
            owners(file, "api/readme.md"),
            vec!["@root", "@docs-team", "@backend"]
        );
    }

    #[test]
    fn an_owner_is_a_handle_a_team_or_an_address() {
        for owner in ["@alice", "@acme/pay.ments_1", "@a/b/c", "ops@acme.com"] {
            assert!(is_code_owner(owner), "{owner}");
        }
        for other in [
            "alice", "@", "@-a", "@a/", "@a b", "a@b", "@a@b.c", "a@.com", "a@b.",
        ] {
            assert!(!is_code_owner(other), "{other}");
        }
        assert!(!is_code_owner(&format!("@{}", "a".repeat(254))));
    }

    #[test]
    fn files_are_told_with_their_owners_and_an_owner_of_several_once() {
        let file = parse_code_owners(
            "* @acme/core\n/src/ @alice ops@example.com @ALICE @dependabot[bot]\n/docs/ @bob @Acme/Core\n/gen/ @project_12_bot_ab34\n/top.md\n",
        );
        let paths = [
            "docs/x.md",
            "./src/a.ts",
            "src/a.ts",
            "src\\b.ts",
            "gen/c.ts",
            "top.md",
            "",
        ];
        let paths: Vec<String> = paths.iter().map(ToString::to_string).collect();
        let named = owners_of_paths(&file, &paths);
        assert_eq!(
            named.owners,
            ["@alice", "ops@example.com", "@bob", "@Acme/Core"]
        );
        // A bot's files and those a rule leaves to nobody are not among them.
        assert_eq!(
            named.files,
            [
                ("docs/x.md".to_string(), vec!["@bob", "@Acme/Core"]),
                ("src/a.ts".to_string(), vec!["@alice", "ops@example.com"]),
                ("src/b.ts".to_string(), vec!["@alice", "ops@example.com"]),
            ]
        );
        assert_eq!(owners_of_paths(&file, &[]), PathOwners::default());
    }

    #[test]
    fn a_pull_request_asks_the_owners_of_most_of_it_and_never_its_author_or_a_bot() {
        let file = parse_code_owners(
            "* @acme/core\n/src/ @alice @acme/backend @other/team\n/docs/ @Bob @dependabot[bot] @project_12_bot_ab34 docs@acme.com\n/src/a.ts @ALICE @carol @dave @erin @frank @grace\n",
        );
        let paths = |paths: &[&str]| paths.iter().map(ToString::to_string).collect::<Vec<_>>();
        let changed = paths(&["./src/b.ts", "src/c.ts", "src\\c.ts", "docs/x.md", "top.md"]);
        let mut ask = ReviewersAsk {
            kind: CodeRepositoryType::GitHub,
            organization_name: "Acme",
            file_paths: &changed,
            author_login: Some("@bob"),
        };
        // Alice and the backend team own two of the files; Bob opened it; `other/team` is
        // another organization's.
        assert_eq!(
            reviewers_of_paths(&file, &ask),
            CodeOwnerReviewers {
                reviewers: vec!["alice".to_string()],
                team_reviewers: vec!["backend".to_string(), "core".to_string()],
            }
        );
        // GitLab asks people only.
        ask.kind = CodeRepositoryType::GitLab;
        ask.author_login = None;
        assert_eq!(
            reviewers_of_paths(&file, &ask).reviewers,
            vec!["alice", "Bob"]
        );
        assert!(reviewers_of_paths(&file, &ask).team_reviewers.is_empty());
        // At most five, whoever else owns it.
        let many = paths(&["src/a.ts"]);
        ask.file_paths = &many;
        assert_eq!(
            reviewers_of_paths(&file, &ask).reviewers,
            vec!["ALICE", "carol", "dave", "erin", "frank"]
        );
        ask.file_paths = &[];
        assert!(reviewers_of_paths(&file, &ask).is_empty());
    }
}
