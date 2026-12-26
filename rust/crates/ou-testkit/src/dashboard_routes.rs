//! The pages of the Dashboard, for a test that holds a link the server makes against them.

use std::collections::HashMap;
use std::path::Path;

/// Where the Dashboard says which pages it has.
const ROUTE_MAP: &str = "packages/App/FeatureSet/Dashboard/src/Utils/RouteMap.ts";

/// The Dashboard's pages, as its `RouteMap.ts` writes them.
#[derive(Debug)]
pub struct DashboardRoutes {
    /// Each page's path, part by part; `None` is a part that names a record.
    pages: Vec<Vec<Option<String>>>,
}

impl DashboardRoutes {
    /// The pages of this repository's Dashboard.
    pub fn read() -> std::io::Result<Self> {
        let repository = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        Ok(Self::of(&std::fs::read_to_string(
            repository.join(ROUTE_MAP),
        )?))
    }

    /// Whether `path` opens a page of the Dashboard; `names` are the records it names.
    pub fn has(&self, path: &str, names: &[&str]) -> bool {
        let parts: Vec<&str> = path.trim_matches('/').split('/').collect();
        self.pages.iter().any(|page| {
            page.len() == parts.len()
                && page.iter().zip(&parts).all(|(expected, part)| {
                    expected.as_ref().map_or_else(
                        || names.contains(part),
                        |word| word == part && !names.contains(part),
                    )
                })
        })
    }

    /// Reads the routes out of `source`: every `new Route(`...`)`, with the paths it takes from
    /// a `...RoutePath` list filled in.
    fn of(source: &str) -> Self {
        let lists = path_lists(source);
        let pages = source
            .match_indices("new Route(")
            .filter_map(|(at, call)| {
                let argument = source[at + call.len()..].trim_start();
                let is_literal = argument.starts_with(['"', '`']);
                let path = is_literal.then(|| first_literal(argument)).flatten()?;
                filled_in(path, &lists)
            })
            .map(|path| {
                path.trim_matches('/')
                    .split('/')
                    .map(|part| (part != PARAMETER).then(|| part.to_string()))
                    .collect()
            })
            .collect();
        Self { pages }
    }
}

/// Stands for a parameter of a route, such as `${RouteParams.ModelID}`.
const PARAMETER: &str = "\u{0}";

/// The first string of `source`, without its quotes.
pub(crate) fn first_literal(source: &str) -> Option<&str> {
    let start = source.find(['"', '`'])?;
    let quote = source[start..].chars().next()?;
    let rest = &source[start + 1..];
    rest.find(quote).map(|end| &rest[..end])
}

/// The paths of each `export const ...RoutePath: Dictionary<string> = {...}`, by the list and
/// the page.
fn path_lists(source: &str) -> HashMap<(&str, &str), &str> {
    let mut paths = HashMap::new();
    for declaration in source.split("export const ").skip(1) {
        let Some((list, body)) = declaration.split_once(": Dictionary<string> = {") else {
            continue;
        };
        let body = body.split("\n};").next().unwrap_or_default();
        for entry in body.split("[PageMap.").skip(1) {
            if let Some((page, value)) = entry.split_once("]:") {
                if let Some(path) = first_literal(value) {
                    paths.insert((list, page), path);
                }
            }
        }
    }
    paths
}

/// `path` with what stands in its `${...}`: [`PARAMETER`] for a parameter, a list's path for
/// one it takes from there. `None` for a path that is put together in another way.
fn filled_in(path: &str, lists: &HashMap<(&str, &str), &str>) -> Option<String> {
    let mut filled = String::new();
    let mut rest = path;
    while let Some((before, after)) = rest.split_once("${") {
        let (expression, after) = after.split_once('}')?;
        let expression: String = expression.split_whitespace().collect();
        filled.push_str(before);
        if expression.starts_with("RouteParams.") {
            filled.push_str(PARAMETER);
        } else {
            let (list, page) = expression
                .strip_suffix(']')
                .and_then(|inside| inside.split_once("[PageMap."))?;
            filled.push_str(&filled_in(lists.get(&(list, page))?, lists)?);
        }
        rest = after;
    }
    filled.push_str(rest);
    Some(filled)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOURCE: &str = r#"
export const RunbookRoutePath: Dictionary<string> = {
  [PageMap.RUNBOOKS_EXECUTIONS]: "executions",
  // A run's page is "one level under" its runbook.
  [PageMap.RUNBOOK_VIEW_EXECUTION]:
    `${RouteParams.ModelID}/executions/${RouteParams.SubModelID}`,
};

const RouteMap: Dictionary<Route> = {
  [PageMap.HOME]: new Route(`/dashboard/${RouteParams.ProjectID}/home/`),
  [PageMap.RUNBOOKS_EXECUTIONS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/runbooks/${
      RunbookRoutePath[PageMap.RUNBOOKS_EXECUTIONS]
    }`,
  ),
  [PageMap.RUNBOOK_VIEW_EXECUTION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/runbooks/${
      RunbookRoutePath[
        PageMap.RUNBOOK_VIEW_EXECUTION
      ]
    }`,
  ),
};
new Route(route.toString());
"#;

    #[test]
    fn a_link_is_a_page_only_where_the_dashboard_has_its_route() {
        let routes = DashboardRoutes::of(SOURCE);
        let names = ["p1", "b1", "r1"];
        for page in [
            "/dashboard/p1/home",
            "/dashboard/p1/runbooks/executions",
            "/dashboard/p1/runbooks/b1/executions/r1",
        ] {
            assert!(routes.has(page, &names), "{page}");
        }
        for nowhere in [
            "/dashboard/p1",
            "/dashboard/p1/runbooks/executions/r1",
            "/dashboard/p1/runbooks/b1/executions",
            "/dashboard/p1/runbooks/other/executions/r1",
        ] {
            assert!(!routes.has(nowhere, &names), "{nowhere}");
        }
    }

    #[test]
    fn the_dashboards_own_routes_are_read() -> std::io::Result<()> {
        let routes = DashboardRoutes::read()?;
        assert!(routes.pages.len() > 1_500, "{}", routes.pages.len());
        assert!(routes.has("/dashboard/p1/incidents/i1", &["p1", "i1"]));
        assert!(!routes.has("/dashboard/p1/no-such-page", &["p1"]));
        Ok(())
    }
}
