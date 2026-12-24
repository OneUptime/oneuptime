//! The paths a replay policy and the signals of an application name pages by
//! (`SessionReplayPageRules`): a path from its first "/", with a star for any run of
//! characters. A page is its path, and for a hash router also the route after the "#"; its
//! query is never part of it.

use super::{each_once, signals, texts_of, Checked};
use crate::{js, rum_pages};
use serde_json::{json, Value};

/// The most paths one list names (`SESSION_REPLAY_MAX_PAGE_RULES`).
const MAX_PATHS: usize = 50;

/// What is wrong with a page path, or nothing (`getSessionReplayCustomSignalMatchProblem`).
pub(super) fn problem(path: &str) -> Option<String> {
    let path = js::trim(path);
    if path.is_empty() {
        return Some("Enter the page's path, such as /checkout/error.".to_string());
    }
    if js::length(path) > signals::MAX_MATCH_LENGTH {
        return Some(format!(
            "A page pattern can be at most {} characters.",
            signals::MAX_MATCH_LENGTH
        ));
    }
    if !path.starts_with(['/', '*']) {
        return Some("A page pattern starts with / (or with * to match the end of any path), such as /checkout/error.".to_string());
    }
    (path.contains(['?', '#']) || signals::has_control_character(path))
        .then(|| "Match the page's path only, without ? or #.".to_string())
}

/// A list of page paths as it is stored: trimmed, each once (`checkSessionReplayPagePatterns`).
/// `title` is what the page calls the list.
pub(super) fn checked(value: &Value, title: &str) -> Checked<Value> {
    let paths = texts_of(value).ok_or_else(|| {
        format!("{title} must be a list of page paths, such as [\"/checkout*\"].")
    })?;
    for path in &paths {
        if let Some(problem) = problem(path) {
            return Err(format!("{title}: \"{path}\" is not a page path. {problem}"));
        }
    }
    let paths = each_once(paths);
    if paths.len() > MAX_PATHS {
        return Err(format!("{title} can name at most {MAX_PATHS} page paths. Use a * to name many pages with one path."));
    }
    Ok(json!(paths))
}

/// The page a path that no page can match was meant to name: "checkout", the path of an address
/// ("https://shop.example.com/account"), without its query or anchor, or a hash router's route
/// ("#/orders"). `None` where it names none.
pub(super) fn meant(path: &str) -> Option<String> {
    let path = js::trim(path);
    let (path, is_address) = match rum_pages::after_scheme(path).or_else(|| with_host(path)) {
        Some(address) => {
            let host_ends = address.find(['/', '?', '#']).unwrap_or(address.len());
            (&address[host_ends..], true)
        }
        None => (path, false),
    };
    let (before_hash, hash) = path.split_at(path.find('#').unwrap_or(path.len()));
    let path = rum_pages::hash_route(hash)
        .unwrap_or_else(|| before_hash.split('?').next().unwrap_or_default());
    let path = match path {
        // An address without a path is its first page.
        "" if is_address => "/".to_string(),
        "" => return None,
        anchored if anchored.starts_with(['/', '*']) => anchored.to_string(),
        bare => format!("/{bare}"),
    };
    problem(&path).is_none().then_some(path)
}

/// `path` when it starts with a host whose scheme was left out ("shop.example.com/account",
/// "localhost:3000/account").
fn with_host(path: &str) -> Option<&str> {
    let (host, _) = path.split_once('/')?;
    let (name, has_port) = match host.split_once(':') {
        Some((name, port)) => (name, port.parse::<u16>().is_ok()),
        None => (host, false),
    };
    let has_domain = name.rsplit_once('.').is_some_and(|(before, last)| {
        !before.is_empty() && last.len() >= 2 && last.bytes().all(|b| b.is_ascii_alphabetic())
    });
    let is_name = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-');
    ((has_domain || has_port) && name.chars().all(is_name)).then_some(path)
}

/// A stored list with the paths that no page can match put right; one that names no page is
/// added to `unclear` and stays. `None` for what is no list of texts: with it, no page is
/// recorded at all, which is not made less here.
pub(super) fn put_right(stored: &Value, unclear: &mut Vec<String>) -> Option<Value> {
    if !stored.is_array() {
        return None;
    }
    let paths: Vec<String> = texts_of(stored)?
        .into_iter()
        .filter(|path| !path.is_empty())
        .map(|path| path_put_right(path, unclear))
        .collect();
    Some(json!(each_once(paths.iter().map(String::as_str).collect())))
}

/// `path` as it was meant, or as it is where it matches pages or names none.
pub(super) fn path_put_right(path: &str, unclear: &mut Vec<String>) -> String {
    if problem(path).is_none() {
        return path.to_string();
    }
    meant(path).unwrap_or_else(|| {
        unclear.push(path.to_string());
        path.to_string()
    })
}
