//! Which route a request reaches, as Express decided it for Node's server.
//!
//! Express 4 compiles a route's path with path-to-regexp 0.1, neither case-sensitive nor
//! strict: `/demo` is `/^\/demo\/?$/i`, so `/Demo` and `/demo/` reach it too, and the first
//! route registered that matches wins. axum matches a path as it is written. [`ExpressRoutes`]
//! holds the routes in the order Node's server registers them, and rewrites a request's path
//! to the text of the route Express would have given it, so that axum routes it there; or
//! marks it [`MarkdownCopy`] when that is the route for the pages' Markdown copies.

use axum::extract::Request;
use axum::http::uri::PathAndQuery;
use axum::http::{Method, Uri};

/// One `/`-separated piece of a route's path.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Segment {
    /// Text the request's segment must be, in any case.
    Literal(String),
    /// `:name`: any segment of one character or more.
    Param,
    /// `sitemap-blog-:page.xml`: a segment that starts and ends with this text, in any case,
    /// with one character or more between.
    Within { prefix: String, suffix: String },
    /// `*`, last: the rest of the path, whatever it holds.
    Rest,
}

/// How a route matches a path.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Matcher {
    /// A path Express compiled: any case, one trailing slash or none.
    Path(Vec<Segment>),
    /// The Markdown copies' route, `/^\/.+\.md$/`: a regular expression, which Express
    /// matches as it is written.
    MarkdownCopies,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ExpressRoute {
    method: Method,
    matcher: Matcher,
}

/// What a request matches first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Matched {
    /// A route, at this path: the route's text, with the request's for each parameter.
    Route(String),
    /// The Markdown copies' route.
    MarkdownCopy,
}

/// Marks a request Node's server answered with its route for the pages' Markdown copies
/// (`/^\/.+\.md$/`), which every route after that one, and the fallback, answers with the
/// copy of the page at its path without `.md`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MarkdownCopy;

/// The routes of Node's Home server in the order it registers them, for rewriting each
/// request to the route Express would have matched it to.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExpressRoutes {
    routes: Vec<ExpressRoute>,
}

impl ExpressRoutes {
    /// Adds a route after those added before it, its path written as axum writes one:
    /// `{name}` for a segment, `{*name}` for the rest of the path, and `prefix{name}suffix`
    /// for part of a segment.
    pub fn add(&mut self, method: Method, path: &str) {
        let segments = path
            .split('/')
            .skip(1)
            .filter(|segment| !(path == "/" && segment.is_empty()))
            .map(|segment| match segment.split_once('{') {
                Some((_, name)) if name.starts_with('*') => Segment::Rest,
                Some(("", name)) if name.ends_with('}') => Segment::Param,
                Some((prefix, name)) => Segment::Within {
                    prefix: prefix.to_string(),
                    suffix: name
                        .split_once('}')
                        .map(|(_, suffix)| suffix)
                        .unwrap_or_default()
                        .to_string(),
                },
                None => Segment::Literal(segment.to_string()),
            })
            .collect();
        self.routes.push(ExpressRoute {
            method,
            matcher: Matcher::Path(segments),
        });
    }

    /// Adds Node's route for the pages' Markdown copies (`app.get(/^\/.+\.md$/, ...)`): a
    /// request it matches first is marked [`MarkdownCopy`], its path left as it is.
    pub fn add_markdown_copies(&mut self) {
        self.routes.push(ExpressRoute {
            method: Method::GET,
            matcher: Matcher::MarkdownCopies,
        });
    }

    /// The first route Express matches a `method` request for `path` to, if any.
    pub fn first_match(&self, method: &Method, path: &str) -> Option<Matched> {
        // Express answers HEAD with a GET route.
        let method = if method == Method::HEAD {
            &Method::GET
        } else {
            method
        };
        self.routes
            .iter()
            .filter(|route| route.method == method)
            .find_map(|route| match &route.matcher {
                Matcher::MarkdownCopies => is_markdown_copy(path).then_some(Matched::MarkdownCopy),
                Matcher::Path(segments) => path_of(segments, path).map(Matched::Route),
            })
    }

    /// Rewrites the request's path to that of the route Express matches it to, keeping its
    /// query; or marks it [`MarkdownCopy`] when that is the Markdown copies' route.
    pub fn rewrite(&self, request: &mut Request) {
        let uri = request.uri().clone();
        let path = match self.first_match(request.method(), uri.path()) {
            Some(Matched::Route(path)) if path != uri.path() => path,
            Some(Matched::MarkdownCopy) => {
                request.extensions_mut().insert(MarkdownCopy);
                return;
            }
            _ => return,
        };
        let path_and_query = match uri.query() {
            Some(query) => format!("{path}?{query}"),
            None => path,
        };
        // A path made of the request's own segments and the routes' text is always one
        // a URI may have; the request keeps its own were it not.
        *request.uri_mut() = PathAndQuery::try_from(path_and_query)
            .ok()
            .and_then(|path_and_query| {
                let mut parts = uri.clone().into_parts();
                parts.path_and_query = Some(path_and_query);
                Uri::from_parts(parts).ok()
            })
            .unwrap_or(uri);
    }
}

/// What `/^\/.+\.md$/` matches.
fn is_markdown_copy(path: &str) -> bool {
    path.len() > ".md".len() + 1 && path.starts_with('/') && path.ends_with(".md")
}

/// `path` as the route of `segments` writes it, when the route matches it.
fn path_of(segments: &[Segment], path: &str) -> Option<String> {
    if let Some((Segment::Rest, before)) = segments.split_last() {
        // `/^\/blog\/tag\/(.*)\/?$/i`: what follows the segments before `*` is the rest, a
        // trailing slash and all.
        let (head, rest) = split_after(path, before.len())?;
        return Some(format!("{}/{rest}", segments_text(before, head)?));
    }
    // The root's own slash is the one it may end with: `/^\/?$/i`.
    if segments.is_empty() {
        return (path == "/").then(|| "/".to_string());
    }
    // One trailing slash or none, `\/?$`.
    segments_text(segments, path.strip_suffix('/').unwrap_or(path))
}

/// `path` as `segments` write it, a segment of it for each (`""` for none).
fn segments_text(segments: &[Segment], path: &str) -> Option<String> {
    let pieces: Vec<&str> = path.split('/').collect();
    let (before_slash, pieces) = pieces.split_first()?;
    if !before_slash.is_empty() || pieces.len() != segments.len() {
        return None;
    }
    let mut written = String::with_capacity(path.len());
    for (segment, piece) in segments.iter().zip(pieces) {
        written.push('/');
        written.push_str(&segment_text(segment, piece)?);
    }
    Some(written)
}

/// `path` split after its first `count` segments, without the `/` between: `None` when it
/// has no more after them.
fn split_after(path: &str, count: usize) -> Option<(&str, &str)> {
    let mut at = 0;
    for _ in 0..count {
        at += 1 + path.get(at + 1..)?.find('/')?;
    }
    Some((&path[..at], path.get(at..)?.strip_prefix('/')?))
}

/// The text of `piece` that `segment` matches: the route's own for literal text.
fn segment_text(segment: &Segment, piece: &str) -> Option<String> {
    let matches = match segment {
        Segment::Literal(text) => piece.eq_ignore_ascii_case(text),
        Segment::Param | Segment::Rest => !piece.is_empty(),
        Segment::Within { prefix, suffix } => {
            piece.len() > prefix.len() + suffix.len()
                && piece
                    .get(..prefix.len())
                    .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
                && piece
                    .get(piece.len() - suffix.len()..)
                    .is_some_and(|end| end.eq_ignore_ascii_case(suffix))
        }
    };
    if !matches {
        return None;
    }
    Some(match segment {
        Segment::Literal(text) => text.clone(),
        Segment::Within { prefix, suffix } => format!(
            "{prefix}{}{suffix}",
            &piece[prefix.len()..piece.len() - suffix.len()]
        ),
        Segment::Param | Segment::Rest => piece.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;

    /// Routes in an order Node's server has them, each kind of path once.
    fn routes() -> ExpressRoutes {
        let mut routes = ExpressRoutes::default();
        routes.add(Method::GET, "/oneuptime-assets/{*rest}");
        routes.add(Method::GET, "/blog/post/{file}");
        routes.add(Method::GET, "/blog/post/{file}/view");
        routes.add(Method::GET, "/blog/post/{post_name}/{file_name}");
        routes.add(Method::GET, "/blog/tag/{tag_slug}/rss.xml");
        routes.add(Method::GET, "/blog/tag/{tag_slug}");
        routes.add(Method::GET, "/blog/tag/{*rest}");
        routes.add(Method::GET, "/data/compare/{product}");
        routes.add_markdown_copies();
        routes.add(Method::GET, "/");
        routes.add(Method::GET, "/demo");
        routes.add(Method::POST, "/resellers/contact");
        routes.add(Method::GET, "/compare/{product}");
        routes.add(Method::GET, "/sitemap-blog-{page}.xml");
        routes
    }

    /// The route a GET request for `path` goes to, if any.
    fn get(path: &str) -> Option<Matched> {
        routes().first_match(&Method::GET, path)
    }

    /// The route at `path`.
    fn route(path: &str) -> Option<Matched> {
        Some(Matched::Route(path.to_string()))
    }

    #[test]
    fn a_route_takes_its_path_in_any_case_with_one_trailing_slash_or_none() {
        for path in ["/demo", "/demo/", "/Demo/", "/DEMO"] {
            assert_eq!(get(path), route("/demo"), "{path}");
        }
        assert_eq!(get("/demo//"), None);
        assert_eq!(get("/demos"), None);
        assert_eq!(get("/"), route("/"));
        assert_eq!(get("demo"), None);
        // `/^\/?$/i`: the root's slash is its trailing slash.
        assert_eq!(get("//"), None);
    }

    #[test]
    fn parameters_keep_the_request_s_text_and_the_first_route_wins() {
        assert_eq!(
            get("/BLOG/POST/My-Post/VIEW/"),
            route("/blog/post/My-Post/view")
        );
        // A post's file of another name is the assets' route, as in Node's order.
        assert_eq!(get("/blog/post/a/b.png"), route("/blog/post/a/b.png"));
        assert_eq!(get("/blog/post/a/"), route("/blog/post/a"));
        assert_eq!(get("/blog/post//view"), None);
        assert_eq!(
            get("/Blog/Tag/ci-cd/RSS.XML"),
            route("/blog/tag/ci-cd/rss.xml")
        );
        assert_eq!(get("/blog/tag/ci-cd/"), route("/blog/tag/ci-cd"));
        assert_eq!(get("/SITEMAP-BLOG-2.XML/"), route("/sitemap-blog-2.xml"));
        assert_eq!(get("/sitemap-blog-.xml"), None);
        assert_eq!(get("/sitemap-blog-2.json"), None);
    }

    #[test]
    fn the_rest_of_a_path_is_kept_as_it_is() {
        assert_eq!(get("/Blog/Tag/ci/cd/"), route("/blog/tag/ci/cd/"));
        assert_eq!(get("/blog/tag/"), route("/blog/tag/"));
        assert_eq!(get("/blog/tag"), None);
        assert_eq!(
            get("/ONEUPTIME-ASSETS/fonts/inter.woff2"),
            route("/oneuptime-assets/fonts/inter.woff2")
        );
        assert_eq!(get("/oneuptime-assets"), None);
    }

    #[test]
    fn the_markdown_copies_route_takes_its_paths_as_they_are_written() {
        // Routes before the Markdown copies' route still take a path ending in .md.
        assert_eq!(
            get("/Data/Compare/datadog.md"),
            route("/data/compare/datadog.md")
        );
        assert_eq!(get("/Compare/datadog.md"), Some(Matched::MarkdownCopy));
        assert_eq!(get("/.md"), None);
        // The regular expression is not a path: no other case, no trailing slash.
        assert_eq!(get("/compare/datadog.MD"), route("/compare/datadog.MD"));
        assert_eq!(get("/Compare/datadog.md/"), route("/compare/datadog.md"));
    }

    #[test]
    fn a_route_takes_only_its_own_method() {
        let routes = routes();
        assert_eq!(
            routes.first_match(&Method::POST, "/Resellers/Contact/"),
            Some(Matched::Route("/resellers/contact".into()))
        );
        assert_eq!(routes.first_match(&Method::GET, "/resellers/contact"), None);
        assert_eq!(routes.first_match(&Method::POST, "/demo"), None);
        assert_eq!(routes.first_match(&Method::POST, "/x.md"), None);
        assert_eq!(
            routes.first_match(&Method::HEAD, "/Demo"),
            Some(Matched::Route("/demo".into()))
        );
    }

    #[test]
    fn a_request_is_rewritten_to_its_route_keeping_its_query() -> Result<(), axum::http::Error> {
        let routes = routes();
        let mut request = Request::builder()
            .uri("/Demo/?utm_source=e2e&gclid=x")
            .body(Body::empty())?;
        routes.rewrite(&mut request);
        assert_eq!(request.uri(), "/demo?utm_source=e2e&gclid=x");

        let mut absolute = Request::builder()
            .uri("http://localhost:1444/DEMO")
            .body(Body::empty())?;
        routes.rewrite(&mut absolute);
        assert_eq!(absolute.uri(), "http://localhost:1444/demo");

        for unchanged in ["/demo?x=1", "/no-such-page/"] {
            let mut request = Request::builder().uri(unchanged).body(Body::empty())?;
            routes.rewrite(&mut request);
            assert_eq!(request.uri(), unchanged);
            assert!(request.extensions().get::<MarkdownCopy>().is_none());
        }

        let mut copy = Request::builder()
            .uri("/compare/datadog.md")
            .body(Body::empty())?;
        routes.rewrite(&mut copy);
        assert_eq!(copy.uri(), "/compare/datadog.md");
        assert_eq!(copy.extensions().get::<MarkdownCopy>(), Some(&MarkdownCopy));
        Ok(())
    }
}
