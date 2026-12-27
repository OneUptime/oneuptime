//! Minijinja template engine embedding all 295 converted marketing & blog views
//! plus JS/EJS parity helpers (`#13771`).

use chrono::{Datelike, Utc};
use minijinja::value::ValueKind;
use minijinja::{AutoEscape, Environment, Error as JinjaError, ErrorKind, Output, State, Value};
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use regex_automata::meta::Regex;
use regex_automata::util::captures::Captures;
use regex_automata::util::syntax;
use regex_automata::Span;
use serde_json::Value as JsonValue;
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::Arc;

include!(concat!(env!("OUT_DIR"), "/embedded_templates.rs"));

/// Callback resolving `/js/...` static assets to content-versioned `/js/...?v=<12-hex>`.
pub type StaticUrlResolver = Arc<dyn Fn(&str) -> String + Send + Sync>;

/// Callback converting a blog tag name to its canonical `/blog/tag/<slug>` path (or `None`).
pub type BlogTagPathResolver = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// Template engine errors.
#[derive(Debug, thiserror::Error)]
pub enum TemplateError {
    /// Failed to register/compile a template into Minijinja.
    #[error("template compile error in {template}: {source}")]
    Compile {
        template: String,
        #[source]
        source: JinjaError,
    },
    /// Failed to render a template.
    #[error("template render error in {template}: {source}")]
    Render {
        template: String,
        #[source]
        source: JinjaError,
    },
}

/// Compiled Minijinja environment holding all 295 embedded templates.
pub struct TemplateEngine {
    env: Environment<'static>,
}

impl std::fmt::Debug for TemplateEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TemplateEngine")
            .field("template_count", &EMBEDDED_TEMPLATES.len())
            .finish()
    }
}

fn write_ejs_escaped_html(out: &mut Output, text: &str) -> Result<(), JinjaError> {
    let mut last = 0usize;
    for (idx, ch) in text.char_indices() {
        let escaped = match ch {
            '&' => "&amp;",
            '<' => "&lt;",
            '>' => "&gt;",
            '"' => "&quot;",
            '\'' => "&#39;",
            _ => continue,
        };
        if idx > last {
            out.write_str(&text[last..idx])?;
        }
        out.write_str(escaped)?;
        last = idx + ch.len_utf8();
    }
    if last < text.len() {
        out.write_str(&text[last..])?;
    }
    Ok(())
}

impl TemplateEngine {
    /// Compiles and registers all embedded templates with the given asset & tag resolvers.
    pub fn new(
        static_url_resolver: StaticUrlResolver,
        blog_tag_path_resolver: BlogTagPathResolver,
    ) -> Result<Self, TemplateError> {
        Self::compile_from_pairs(
            EMBEDDED_TEMPLATES,
            static_url_resolver,
            blog_tag_path_resolver,
        )
    }

    /// Compiles and registers an explicit `(name, source)` slice of templates.
    pub fn compile_from_pairs(
        templates: &[(&'static str, &'static str)],
        static_url_resolver: StaticUrlResolver,
        blog_tag_path_resolver: BlogTagPathResolver,
    ) -> Result<Self, TemplateError> {
        let mut env = Environment::new();
        env.set_auto_escape_callback(|name| {
            if name.ends_with(".html.j2") {
                AutoEscape::Html
            } else {
                AutoEscape::None
            }
        });
        // Match EJS `escapeXML` (escapes `& < > " '` without rewriting `/` to `&#x2f;`), and
        // write each value as EJS does: `String(value)`, with null and undefined as nothing.
        env.set_formatter(|out, state, value| {
            if !value.is_safe() && matches!(state.auto_escape(), AutoEscape::Html) {
                write_ejs_escaped_html(out, &value_to_js_string(value))
            } else {
                minijinja::escape_formatter(out, state, value)
            }
        });
        env.set_recursion_limit(128);

        register_helpers(&mut env, static_url_resolver, blog_tag_path_resolver);

        for (name, source) in templates {
            env.add_template(name, source)
                .map_err(|source| TemplateError::Compile {
                    template: (*name).to_string(),
                    source,
                })?;
        }

        Ok(Self { env })
    }

    /// Names of all embedded templates matching `prefix`.
    pub fn template_names_with_prefix(&self, prefix: &str) -> Vec<&'static str> {
        EMBEDDED_TEMPLATES
            .iter()
            .filter_map(|(name, _)| name.starts_with(prefix).then_some(*name))
            .collect()
    }

    /// Renders `template_name` with a JSON object context.
    pub fn render(
        &self,
        template_name: &str,
        context: &JsonValue,
    ) -> Result<String, TemplateError> {
        let tmpl =
            self.env
                .get_template(template_name)
                .map_err(|source| TemplateError::Render {
                    template: template_name.to_string(),
                    source,
                })?;
        tmpl.render(context)
            .map_err(|source| TemplateError::Render {
                template: template_name.to_string(),
                source,
            })
    }
}

fn register_helpers(
    env: &mut Environment<'static>,
    static_url_resolver: StaticUrlResolver,
    blog_tag_path_resolver: BlogTagPathResolver,
) {
    register_include_and_routing_helpers(env, static_url_resolver, blog_tag_path_resolver);
    register_js_compat_helpers(env);
    register_home_formatting_helpers(env);
}

fn register_include_and_routing_helpers(
    env: &mut Environment<'static>,
    static_url_resolver: StaticUrlResolver,
    blog_tag_path_resolver: BlogTagPathResolver,
) {
    // Scoped & dynamic EJS include() emulation: merges outer state globals + extra locals.
    env.add_function(
        "include_partial",
        |state: &State<'_, '_>, path: String, locals: Option<Value>| -> Result<Value, JinjaError> {
            let tmpl = state.env().get_template(&path)?;
            // Every exported name resolves in the current frame.
            let mut merged: BTreeMap<String, Value> = state
                .exports()
                .into_iter()
                .filter_map(|key| state.lookup(key).map(|val| (key.to_string(), val)))
                .collect();
            // Also propagate known site-wide and page-level variables from the parent context.
            for key in [
                "homeUrl",
                "seo",
                "enableGoogleTagManager",
                "tailwindStylesheetHref",
                "productIconSpriteHref",
                "frameworkGuides",
                "airGappedProductLinks",
                "githubStars",
                "githubContributors",
                "githubCommits",
                "support",
                "footerCards",
                "cta",
                "blackLogo",
                "requestDemoCta",
                "reviewsList1",
                "reviewsList2",
                "reviewsList3",
                "airGapped",
                "airGappedTopic",
                "pricing",
                "watchedTables",
                "cloudMarketplaces",
                "selfHosted",
                "databases",
                "queues",
                "cloudRecommendedMonitors",
                "appPlatforms",
                "cli",
                "mcpServer",
                "resellers",
                "book",
                "bookAssets",
                "ossFriends",
                "categories",
                "contributors",
                "section",
                "claimStatuses",
                "claimsMatrix",
                "claimsUnderReviewCount",
                "compareGroups",
                "compareCount",
                "productConfig",
                "productCompare",
                "productName",
                "onlyShowCompareTable",
                "experience",
                "otherComparisons",
                "integrations",
                "guide",
                "integrationsScript",
                "blogPost",
                "blogPosts",
                "relatedPosts",
                "tagName",
                "tagFeedPath",
                "allTags",
                "page",
                "pageSize",
                "totalPages",
                "totalPosts",
                "__blog_base_path",
            ] {
                if let Some(val) = state.lookup(key) {
                    if !val.is_undefined() {
                        merged.insert(key.to_string(), val);
                    }
                }
            }
            if let Some(extra) = locals {
                // Only string keys of an iterable `locals` are merged. `get_item` fails only
                // on an undefined value, which iterates as empty.
                for k in extra.try_iter().into_iter().flatten() {
                    if let Some(k_str) = k.as_str() {
                        merged.insert(k_str.to_string(), extra.get_item(&k).unwrap_or_default());
                    }
                }
            }
            let rendered = tmpl.render(Value::from_object(merged))?;
            Ok(Value::from_safe_string(rendered))
        },
    );

    env.add_function(
        "resolve_partial_path",
        |current_rel: String, target: String| -> String {
            resolve_partial_rel_path(&current_rel, &target)
        },
    );

    env.add_function("home_script_url", move |asset_path: String| -> String {
        static_url_resolver(&asset_path)
    });

    env.add_function("blog_tag_path", move |tag: String| -> Value {
        match blog_tag_path_resolver(&tag) {
            Some(p) => Value::from(p),
            None => Value::from(()),
        }
    });

    env.add_function("page_path", |state: &State<'_, '_>, page: i64| -> String {
        let base = state
            .lookup("__blog_base_path")
            .and_then(|v| v.as_str().map(ToString::to_string))
            .unwrap_or_else(|| "/blog".to_string());
        if page > 1 {
            format!("{base}?page={page}")
        } else {
            base
        }
    });
}

fn register_js_compat_helpers(env: &mut Environment<'static>) {
    env.add_function("js_add", |a: Value, b: Value| -> Value {
        if a.as_str().is_some() || b.as_str().is_some() {
            return Value::from(format!(
                "{}{}",
                value_to_js_string(&a),
                value_to_js_string(&b)
            ));
        }
        if let (Some(ai), Some(bi)) = (a.as_i64(), b.as_i64()) {
            return Value::from(ai.saturating_add(bi));
        }
        let af = f64::try_from(a.clone()).unwrap_or(0.0);
        let bf = f64::try_from(b.clone()).unwrap_or(0.0);
        Value::from(af + bf)
    });

    env.add_function(
        "js_slice",
        |target: Value, start: i64, end: Option<Value>| -> Value {
            let end_opt = end.and_then(|v| v.as_i64());
            if let Some(s) = target.as_str() {
                let chars: Vec<char> = s.chars().collect();
                let len = chars.len() as i64;
                let s_idx = normalize_slice_idx(start, len);
                let e_idx = end_opt.map_or(chars.len(), |e| normalize_slice_idx(e, len));
                if s_idx >= e_idx {
                    return Value::from("");
                }
                return Value::from(chars[s_idx..e_idx].iter().collect::<String>());
            }
            if let Ok(iter) = target.try_iter() {
                let items: Vec<Value> = iter.collect();
                let len = items.len() as i64;
                let s_idx = normalize_slice_idx(start, len);
                let e_idx = end_opt.map_or(items.len(), |e| normalize_slice_idx(e, len));
                if s_idx >= e_idx {
                    return Value::from(Vec::<Value>::new());
                }
                return Value::from(items[s_idx..e_idx].to_vec());
            }
            Value::from("")
        },
    );

    env.add_function("js_split", |s: Value, sep: String| -> Vec<String> {
        let text = value_to_js_string(&s);
        if sep.is_empty() {
            text.chars().map(|c| c.to_string()).collect()
        } else {
            text.split(&sep).map(ToString::to_string).collect()
        }
    });

    env.add_function(
        "js_replace",
        |s: Value, pattern: String, replacement: String| -> Result<String, JinjaError> {
            js_replace(&value_to_js_string(&s), &pattern, &replacement)
        },
    );

    env.add_function("js_starts_with", |s: Value, prefix: String| -> bool {
        value_to_js_string(&s).starts_with(&prefix)
    });

    env.add_function("js_ends_with", |s: Value, suffix: String| -> bool {
        value_to_js_string(&s).ends_with(&suffix)
    });

    env.add_function("js_index_of", |target: Value, needle: Value| -> i64 {
        if let Some(s) = target.as_str() {
            let pat = value_to_js_string(&needle);
            return s
                .find(&pat)
                .map_or(-1, |idx| s[..idx].chars().count() as i64);
        }
        if let Ok(iter) = target.try_iter() {
            for (idx, item) in iter.enumerate() {
                if item == needle {
                    return idx as i64;
                }
            }
        }
        -1
    });

    env.add_function("js_concat", |a: Value, b: Value| -> Value {
        let mut items: Vec<Value> = a.try_iter().map(Iterator::collect).unwrap_or_default();
        // `Array.prototype.concat` spreads an array and appends anything else whole: a string,
        // a number, an object, `null` and `undefined` alike.
        if matches!(b.kind(), ValueKind::Seq | ValueKind::Iterable) {
            items.extend(b.try_iter().into_iter().flatten());
        } else {
            items.push(b);
        }
        Value::from(items)
    });

    env.add_function("js_push", |arr: Value, item: Value| -> Value {
        let mut items: Vec<Value> = arr.try_iter().map(Iterator::collect).unwrap_or_default();
        items.push(item);
        Value::from(items)
    });

    env.add_function("js_string", |v: Value| -> String { value_to_js_string(&v) });

    env.add_function(
        "js_set_key",
        |obj: Value, key: Value, val: Value| -> Value {
            let mut map: BTreeMap<String, Value> = BTreeMap::new();
            // `get_item` fails only on an undefined value, which iterates as empty.
            for k in obj.try_iter().into_iter().flatten() {
                if let Some(ks) = k.as_str() {
                    map.insert(ks.to_string(), obj.get_item(&k).unwrap_or_default());
                }
            }
            map.insert(value_to_js_string(&key), val);
            Value::from_object(map)
        },
    );

    env.add_function("js_index_by", |seq: Value, attr: String| -> Value {
        let mut map: BTreeMap<String, Value> = BTreeMap::new();
        if let Ok(iter) = seq.try_iter() {
            for item in iter {
                if let Ok(key_val) = item.get_attr(&attr) {
                    let ks = value_to_js_string(&key_val);
                    if !ks.is_empty() {
                        map.insert(ks, item);
                    }
                }
            }
        }
        Value::from_object(map)
    });

    env.add_function(
        "js_regex_test",
        |pattern: String, target: Value| -> Result<bool, JinjaError> {
            let text = value_to_js_string(&target);
            Ok(JsPattern::parse(&pattern)?.regex.is_match(text.as_str()))
        },
    );

    env.add_function("js_max", |a: Value, b: Value| -> Value {
        let ai = a.as_i64().unwrap_or(0);
        let bi = b.as_i64().unwrap_or(0);
        Value::from(ai.max(bi))
    });

    env.add_function("js_min", |a: Value, b: Value| -> Value {
        let ai = a.as_i64().unwrap_or(0);
        let bi = b.as_i64().unwrap_or(0);
        Value::from(ai.min(bi))
    });

    env.add_function("js_typeof", |v: Value| -> &'static str {
        if v.is_undefined() {
            "undefined"
        } else if v.is_none() {
            "object"
        } else if v.as_str().is_some() {
            "string"
        } else if v.is_number() {
            "number"
        } else if matches!(v.kind(), minijinja::value::ValueKind::Bool) {
            "boolean"
        } else {
            "object"
        }
    });

    env.add_function("sum_contributions", |contributors: Value| -> i64 {
        let mut total = 0i64;
        if let Ok(iter) = contributors.try_iter() {
            for c in iter {
                if let Ok(n) = c.get_attr("contributions") {
                    total = total.saturating_add(n.as_i64().unwrap_or(0));
                }
            }
        }
        total
    });

    env.add_function("current_year", || -> i32 { Utc::now().year() });
    // `new Date().toLocaleString('en-US', { month: 'long', year: 'numeric' })`.
    env.add_function("current_month_year", || -> String {
        Utc::now().format("%B %Y").to_string()
    });

    env.add_function("format_locale_number", |v: Value| -> String {
        format_en_us_number(v.as_i64().unwrap_or(0))
    });

    env.add_function("encode_uri_component", |s: Value| -> String {
        encode_uri_component(&value_to_js_string(&s))
    });
}

fn register_home_formatting_helpers(env: &mut Environment<'static>) {
    // --- Pure Home template helpers ---

    env.add_function("hash_tag", |tag: Value| -> i64 {
        let s = value_to_js_string(&tag);
        let mut hash: i32 = 0;
        for unit in s.encode_utf16() {
            hash = hash
                .wrapping_shl(5)
                .wrapping_sub(hash)
                .wrapping_add(i32::from(unit));
        }
        i64::from(hash).abs()
    });

    env.add_function("display_name", |c: Value| -> String {
        if let Ok(u) = c.get_attr("username") {
            if let Some(us) = u.as_str() {
                if !us.is_empty() {
                    return format!("@{us}");
                }
            }
        }
        c.get_attr("name")
            .ok()
            .and_then(|v| v.as_str().map(ToString::to_string))
            .unwrap_or_default()
    });

    env.add_function("status_bars", |marks: Value| -> Vec<String> {
        let mut bars = Vec::with_capacity(60);
        for day in 0..60 {
            let color = marks
                .get_item(&Value::from(day))
                .ok()
                .and_then(|v| v.as_str().map(ToString::to_string))
                .or_else(|| {
                    marks
                        .get_item(&Value::from(day.to_string()))
                        .ok()
                        .and_then(|v| v.as_str().map(ToString::to_string))
                })
                .unwrap_or_else(|| "bg-emerald-500".to_string());
            bars.push(color);
        }
        bars
    });

    env.add_function("label_style", |span: Value| -> String {
        let start = span
            .get_attr("start")
            .ok()
            .and_then(|v| f64::try_from(v).ok())
            .unwrap_or(0.0);
        let width = span
            .get_attr("width")
            .ok()
            .and_then(|v| f64::try_from(v).ok())
            .unwrap_or(0.0);
        let end = start + width;
        if width > 50.0 {
            format!(
                "right: {}%; color: #fff;",
                format_clean_num(100.0 - end + 1.0)
            )
        } else if end > 75.0 {
            format!("right: calc({}% + 6px);", format_clean_num(100.0 - start))
        } else {
            format!("left: calc({}% + 6px);", format_clean_num(end))
        }
    });

    // `name.split(' ').map((part) => part.charAt(0)).slice(0, 2).join('')`: an empty part
    // (two spaces) still takes one of the two places.
    env.add_function("initials_of", |name: Value| -> String {
        value_to_js_string(&name)
            .split(' ')
            .take(2)
            .filter_map(|part| part.chars().next())
            .collect()
    });

    env.add_function("list_names", |names: Value| -> String {
        let list: Vec<String> = names
            .try_iter()
            .map(|it| it.map(|v| value_to_js_string(&v)).collect())
            .unwrap_or_default();
        if list.len() <= 1 {
            list.join("")
        } else {
            let last = &list[list.len() - 1];
            format!("{} and {last}", list[..list.len() - 1].join(", "))
        }
    });

    env.add_function("section_of", |state: &State<'_, '_>, id: String| -> Value {
        let Some(guide) = state.lookup("guide") else {
            return Value::from(());
        };
        let Ok(sections) = guide.get_attr("sections") else {
            return Value::from(());
        };
        if let Ok(iter) = sections.try_iter() {
            for sec in iter {
                if sec
                    .get_attr("id")
                    .ok()
                    .and_then(|v| v.as_str().map(ToString::to_string))
                    .as_deref()
                    == Some(id.as_str())
                {
                    return sec;
                }
            }
        }
        Value::from(())
    });

    env.add_function("customer_logo_seconds", |row: Value| -> i64 {
        let mut length = 0.0f64;
        if let Ok(iter) = row.try_iter() {
            for logo in iter {
                let w = logo
                    .get_attr("width")
                    .ok()
                    .and_then(|v| f64::try_from(v).ok())
                    .unwrap_or(0.0);
                length += w + 64.0;
            }
        }
        (length / 36.0).round() as i64
    });

    env.add_function("pad2", |n: i64| -> String {
        if (0..10).contains(&n) {
            format!("0{n}")
        } else {
            n.to_string()
        }
    });
}

/// A pattern argument as the EJS converter writes it: a JavaScript regex literal becomes the
/// string `/body/flags`; any other string is matched as written.
///
/// The body runs on the `regex` dialect, which reads every pattern the templates use as
/// JavaScript does. It differs on `\<` and `\>` (word boundaries here, plain `<` and `>` in
/// JavaScript) and on `\d`, `\w` and `\b`, which here also count non-ASCII digits and letters.
struct JsPattern {
    regex: Regex,
    /// The `g` flag: every match is replaced, not only the first.
    global: bool,
}

impl JsPattern {
    fn parse(pattern: &str) -> Result<Self, JinjaError> {
        let (body, flags) = match regex_literal(pattern) {
            Some((body, flags)) => (Cow::Borrowed(body), flags),
            None => (Cow::Owned(escape_regex(pattern)), ""),
        };
        if flags.contains('y') {
            let message = format!("{pattern}: the sticky flag is not supported");
            return Err(JinjaError::new(ErrorKind::InvalidOperation, message));
        }
        // As in JavaScript, `.` matches neither `\r` nor `\n`, and `m` makes `^` and `$` match at both.
        let syntax = syntax::Config::new()
            .case_insensitive(flags.contains('i'))
            .multi_line(flags.contains('m'))
            .dot_matches_new_line(flags.contains('s'))
            .crlf(true);
        let regex = Regex::builder()
            .syntax(syntax)
            .build(&body)
            .map_err(|err| {
                JinjaError::new(ErrorKind::InvalidOperation, format!("{pattern}: {err}"))
            })?;
        Ok(Self {
            regex,
            global: flags.contains('g'),
        })
    }
}

/// Splits `/body/flags` into its body and flags; `None` for a string that is not a regex literal.
fn regex_literal(pattern: &str) -> Option<(&str, &str)> {
    let (body, flags) = pattern.strip_prefix('/')?.rsplit_once('/')?;
    let flags_only = flags.chars().all(|flag| "dgimsuvy".contains(flag));
    (!body.is_empty() && flags_only).then_some((body, flags))
}

/// Escapes the characters a regex reads as syntax, so the pattern matches the text as written.
fn escape_regex(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for ch in text.chars() {
        if "\\.+*?()|[]{}^$#&-~".contains(ch) {
            escaped.push('\\');
        }
        escaped.push(ch);
    }
    escaped
}

/// `String.prototype.replace`: the first match, or every match under the `g` flag, replaced by
/// `template` with its `$` patterns expanded.
fn js_replace(text: &str, pattern: &str, template: &str) -> Result<String, JinjaError> {
    let pattern = JsPattern::parse(pattern)?;
    let limit = if pattern.global { usize::MAX } else { 1 };
    let matches = pattern
        .regex
        .captures_iter(text)
        .filter_map(|caps| Some((caps.get_group(0)?, caps)));
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    for (found, caps) in matches.take(limit) {
        out.push_str(&text[copied..found.start]);
        push_substitution(&mut out, template, text, found, &caps);
        copied = found.end;
    }
    out.push_str(&text[copied..]);
    Ok(out)
}

/// Appends `template` with JavaScript's replacement patterns expanded (`GetSubstitution`):
/// `$$`, `$&`, `` $` ``, `$'`, `$1` to `$99` and, when the regex names a group, `$<name>`.
fn push_substitution(out: &mut String, template: &str, text: &str, found: Span, caps: &Captures) {
    let groups = caps.group_len().saturating_sub(1);
    let named = caps
        .group_info()
        .all_names()
        .any(|(_, _, name)| name.is_some());
    let group = |index: usize| caps.get_group(index).map_or("", |span| &text[span]);
    let mut rest = template;
    while let Some(dollar) = rest.find('$') {
        out.push_str(&rest[..dollar]);
        let after = &rest[dollar + 1..];
        let (expanded, used) = match after.as_bytes().first() {
            Some(b'$') => ("$", 1),
            Some(b'&') => (&text[found], 1),
            Some(b'`') => (&text[..found.start], 1),
            Some(b'\'') => (&text[found.end..], 1),
            Some(b'0'..=b'9') => {
                // Two digits name a group when there are that many; otherwise the first digit alone.
                let in_range =
                    |digits: &str| digits.parse().ok().filter(|n| (1..=groups).contains(n));
                match (after.get(..2).and_then(in_range), in_range(&after[..1])) {
                    (Some(index), _) => (group(index), 2),
                    (None, Some(index)) => (group(index), 1),
                    (None, None) => ("$", 0),
                }
            }
            Some(b'<') if named => match after.find('>') {
                Some(close) => {
                    let name = &after[1..close];
                    (
                        caps.get_group_by_name(name).map_or("", |span| &text[span]),
                        close + 1,
                    )
                }
                None => ("$", 0),
            },
            _ => ("$", 0),
        };
        out.push_str(expanded);
        rest = &after[used..];
    }
    out.push_str(rest);
}

/// What JavaScript's `encodeURIComponent` writes as it is: letters, digits and `-_.!~*'()`.
const URI_COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')');

/// JavaScript's `encodeURIComponent`: every other character as `%XX` escapes of its UTF-8.
pub fn encode_uri_component(text: &str) -> String {
    utf8_percent_encode(text, URI_COMPONENT).to_string()
}

/// What JavaScript's `encodeURI` writes as it is: what `encodeURIComponent` does, and the
/// characters an address is built of, `;,/?:@&=+$#`.
const URI: &AsciiSet = &URI_COMPONENT
    .remove(b';')
    .remove(b',')
    .remove(b'/')
    .remove(b'?')
    .remove(b':')
    .remove(b'@')
    .remove(b'&')
    .remove(b'=')
    .remove(b'+')
    .remove(b'$')
    .remove(b'#');

/// JavaScript's `encodeURI`: every other character as `%XX` escapes of its UTF-8.
pub fn encode_uri(text: &str) -> String {
    utf8_percent_encode(text, URI).to_string()
}

/// A value as JavaScript's `String(value)` writes it, with null and undefined as nothing
/// (as EJS writes them). minijinja itself writes `True`, `None` and `4.0`.
fn value_to_js_string(v: &Value) -> String {
    match v.kind() {
        ValueKind::Undefined | ValueKind::None => String::new(),
        ValueKind::Bool => String::from(if v.is_true() { "true" } else { "false" }),
        ValueKind::Number if !v.is_integer() => {
            js_number_string(f64::try_from(v.clone()).unwrap_or(f64::NAN))
        }
        _ => v
            .as_str()
            .map_or_else(|| v.to_string(), ToString::to_string),
    }
}

/// A non-integer number as JavaScript writes it: whole values without a decimal point, `-0`
/// as `0`, and the infinities by name. Like JavaScript it writes the shortest digits that
/// read back as the same number; unlike it, it never switches to exponent notation (which
/// JavaScript does below 1e-6 and from 1e21 up, sizes no page shows).
fn js_number_string(n: f64) -> String {
    if n.is_infinite() {
        String::from(if n > 0.0 { "Infinity" } else { "-Infinity" })
    } else if n == 0.0 {
        String::from("0")
    } else {
        n.to_string()
    }
}

fn normalize_slice_idx(idx: i64, len: i64) -> usize {
    let resolved = if idx < 0 {
        (len + idx).max(0)
    } else {
        idx.min(len)
    };
    resolved as usize
}

fn format_en_us_number(n: i64) -> String {
    let neg = n < 0;
    let digits = n.unsigned_abs().to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3 + 1);
    for (i, ch) in digits.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    let formatted: String = out.chars().rev().collect();
    if neg {
        format!("-{formatted}")
    } else {
        formatted
    }
}

fn format_clean_num(n: f64) -> String {
    if (n - n.round()).abs() < 1e-9 {
        format!("{}", n.round() as i64)
    } else {
        format!("{n}")
    }
}

/// Resolves a relative EJS partial path from `current_rel` into a normalized `.html.j2` key.
pub fn resolve_partial_rel_path(current_rel: &str, target: &str) -> String {
    if target.contains("AnalyticsConsent") {
        return "_common/AnalyticsConsent.html.j2".to_string();
    }
    let dir = current_rel
        .rsplit_once('/')
        .map_or("", |(prefix, _)| prefix);
    let combined = if dir.is_empty() {
        target.to_string()
    } else {
        format!("{dir}/{target}")
    };
    let mut stack: Vec<&str> = Vec::new();
    for segment in combined.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                stack.pop();
            }
            part => stack.push(part),
        }
    }
    let mut joined = stack.join("/");
    if let Some(stripped) = joined.strip_suffix(".ejs") {
        joined = stripped.to_string();
    }
    if !joined.ends_with(".html.j2") {
        joined.push_str(".html.j2");
    }
    joined
}

/// Helper to construct an internal template render error with a custom message.
#[cfg(test)]
pub(crate) fn custom_template_error(template: &str, message: impl Into<String>) -> TemplateError {
    TemplateError::Render {
        template: template.to_string(),
        source: JinjaError::new(ErrorKind::InvalidOperation, message.into()),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    impl TemplateEngine {
        /// Number of embedded templates loaded into the engine.
        fn template_count(&self) -> usize {
            EMBEDDED_TEMPLATES.len()
        }
    }

    /// Resolvers shared by every test engine: assets get a fixed `?v=` and tags a `/blog/tag/` path.
    pub(crate) fn test_resolvers() -> (StaticUrlResolver, BlogTagPathResolver) {
        (
            Arc::new(|p| format!("{p}?v=test12345678")),
            Arc::new(|tag| {
                let trimmed = tag.trim().to_lowercase().replace(' ', "-");
                (!trimmed.is_empty()).then(|| format!("/blog/tag/{trimmed}"))
            }),
        )
    }

    pub(crate) fn test_engine() -> Result<TemplateEngine, TemplateError> {
        let (static_url, tag_path) = test_resolvers();
        TemplateEngine::new(static_url, tag_path)
    }

    /// Renders `source` (registered as `_test.txt`) on a fresh test engine.
    fn render_source(
        source: &'static str,
        context: &JsonValue,
    ) -> Result<String, Box<dyn std::error::Error>> {
        let mut engine = test_engine()?;
        engine.env.add_template(
            "_child.txt",
            "seo={{ seo }}|top={{ top }}|extra={{ extra }}",
        )?;
        engine.env.add_template("_test.txt", source)?;
        Ok(engine.render("_test.txt", context)?)
    }

    #[test]
    fn asset_and_tag_resolvers_reach_templates() -> Result<(), Box<dyn std::error::Error>> {
        let out = render_source(
            "{{ home_script_url('/js/nav.js') }}|{{ blog_tag_path('Open Telemetry') }}|{{ blog_tag_path(' ') is none }}",
            &serde_json::json!({}),
        )?;
        assert_eq!(
            out,
            "/js/nav.js?v=test12345678|/blog/tag/open-telemetry|True"
        );
        Ok(())
    }

    #[test]
    fn include_partial_passes_exports_and_defined_page_variables(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // A top-level `set` is exported to the partial; a page variable set to undefined is not.
        let out = render_source(
            "{% set top = 'T' %}{% set seo = missing %}{{ include_partial('_child.txt', none) }}",
            &serde_json::json!({ "seo": "page-seo" }),
        )?;
        assert_eq!(out, "seo=|top=T|extra=");
        let kept = render_source(
            "{{ include_partial('_child.txt', none) }}",
            &serde_json::json!({ "seo": "page-seo" }),
        )?;
        assert_eq!(kept, "seo=page-seo|top=|extra=");
        Ok(())
    }

    #[test]
    fn include_partial_merges_only_string_keyed_locals() -> Result<(), Box<dyn std::error::Error>> {
        let out = render_source(
            "{{ include_partial('_child.txt', {'extra': 'E', 1: 'one'}) }}#{{ include_partial('_child.txt', 42) }}#{{ include_partial('_child.txt', [7]) }}",
            &serde_json::json!({}),
        )?;
        assert_eq!(out, "seo=|top=|extra=E#seo=|top=|extra=#seo=|top=|extra=");
        Ok(())
    }

    /// Runs `js_replace` over `(text, pattern, replacement, what Node prints)` rows.
    fn assert_replacements(rows: &[(&str, &str, &str, &str)]) -> Result<(), JinjaError> {
        for (text, pattern, replacement, node) in rows {
            let replaced = js_replace(text, pattern, replacement)?;
            assert_eq!(
                &replaced, node,
                "{text:?}.replace({pattern}, {replacement:?})"
            );
        }
        Ok(())
    }

    #[test]
    fn js_replace_runs_regex_literals_as_javascript_does() -> Result<(), JinjaError> {
        // Expected values are what Node prints for the same `.replace` calls.
        assert_replacements(&[
            ("a.a", "/./g", "-", "---"),
            ("https://example.com/", r"/\/$/", "", "https://example.com"),
            (
                "https://example.com//",
                r"/\/$/",
                "",
                "https://example.com/",
            ),
            ("data & analytics", "/[^a-z0-9]+/g", "-", "data-analytics"),
            ("caf\u{e9} \u{1f600} ok", "/[^a-z0-9]+/g", "-", "caf-ok"),
            ("How we \"fixed\" it", r#"/\"/g"#, "", "How we fixed it"),
            (
                r#"{"a":"</script><b>"}"#,
                "/</g",
                r"\u003c",
                r#"{"a":"\u003c/script>\u003cb>"}"#,
            ),
            ("a-b-a", "/a/", "x", "x-b-a"),
            ("A-b-a", "/a/gi", "x", "x-b-x"),
            ("abc", "/x*/g", "-", "-a-b-c-"),
            ("line1\nline2", "/^l/gm", "L", "Line1\nLine2"),
            ("a\rb", "/^b/m", "B", "a\rB"),
            ("a\r\nb", "/^b/m", "B", "a\r\nB"),
            ("a\nb", "/a.b/s", "X", "X"),
            ("a\rb", "/a.b/", "X", "a\rb"),
        ])
    }

    #[test]
    fn js_replace_expands_javascript_replacement_patterns() -> Result<(), JinjaError> {
        assert_replacements(&[
            ("John Smith", r"/(\w+)\s(\w+)/", "$2, $1", "Smith, John"),
            ("abc", "/b/", "[$&|$`|$'|$$]", "a[b|a|c|$]c"),
            ("abc", "/(?<x>b)/", "<$<x>>", "a<b>c"),
            ("Ab", "/(?<first>a)(b)/i", "$2$<first>", "bA"),
            // `$2` names no group, `$10` is group 1 then `0`, `$01` is group 1; `$0` is text.
            ("abc", "/(b)/", "$2|$10|$01|$0|$", "a$2|b0|b|$0|$c"),
            ("abc", "/(?<x>b)/", "$<y>|$<x", "a|$<xc"),
            ("abc", "/(b)/", "$<x>", "a$<x>c"),
            ("abc", "/(x)?b/", "[$1]", "a[]c"),
            // A string pattern has no groups: only `$$`, `$&`, `` $` `` and `$'` expand.
            ("abc", "b", "$1$&$<x>", "a$1b$<x>c"),
        ])
    }

    #[test]
    fn js_replace_matches_any_other_pattern_once_as_written() -> Result<(), JinjaError> {
        assert_replacements(&[
            // `b` is not a regex flag, `/bb` has no closing slash and `//` has no body.
            ("x/a/by", "/a/b", "Q", "xQy"),
            ("a/bb-a/bb", "/bb", "X", "aX-a/bb"),
            ("xx", "//", "y", "xx"),
            ("a.b.c", ".", "!", "a!b.c"),
            (
                "1+1 (ok) [x] {y} ^$ #&-~ \\ z",
                r"(ok) [x] {y} ^$ #&-~ \",
                "Q",
                "1+1 Q z",
            ),
            ("abc", "", "-", "-abc"),
        ])
    }

    #[test]
    fn js_replace_refuses_regexes_it_cannot_run_as_javascript_would() {
        let unterminated = js_replace("abc", "/(/g", "-").map_err(|err| err.to_string());
        assert!(matches!(&unterminated, Err(message) if message.contains("/(/g: ")));
        let sticky = js_replace("abc", "/a/y", "-").map_err(|err| err.to_string());
        assert!(
            matches!(&sticky, Err(message) if message.contains("/a/y: the sticky flag is not supported"))
        );
    }

    #[test]
    fn templates_strip_quotes_trailing_slashes_and_build_slugs_as_node_does(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // The template call sites, each with the string the converter wrote for the regex.
        let out = render_source(
            r#"{{ js_replace(title, "/\\\"/g", "") }}|{{ js_replace(homeUrl, "/\\/$/", "") }}|{{ js_replace((category | lower), "/[^a-z0-9]+/g", "-") }}"#,
            &serde_json::json!({
                "title": "Why \"five nines\" is a lie",
                "homeUrl": "https://example.com/",
                "category": "Data & Analytics",
            }),
        )?;
        assert_eq!(
            out,
            "Why five nines is a lie|https://example.com|data-analytics"
        );
        Ok(())
    }

    #[test]
    fn initials_count_an_empty_part_as_javascript_does() -> Result<(), Box<dyn std::error::Error>> {
        // "Ada  Lovelace".split(' ').map(p => p.charAt(0)).slice(0, 2).join('') is "A".
        assert_eq!(
            render_source(
                "{{ initials_of('Ada  Lovelace') }}|{{ initials_of('Marcus Thompson') }}|{{ initials_of('Cher') }}",
                &serde_json::json!({})
            )?,
            "A|MT|C"
        );
        Ok(())
    }

    #[test]
    fn encode_uri_leaves_what_javascript_leaves() {
        // Node: encodeURI of this text, each character it escapes and each it leaves.
        assert_eq!(
            encode_uri(
                "https://oneuptime.com/blog/post/a b%\u{e9}[x]{y}|\\^`\"<>\u{1}/view?q=1&r=2#h;,@$+=!~*()-_.'"
            ),
            "https://oneuptime.com/blog/post/a%20b%25%C3%A9%5Bx%5D%7By%7D%7C%5C%5E%60%22%3C%3E%01/view?q=1&r=2#h;,@$+=!~*()-_.'"
        );
    }

    #[test]
    fn encode_uri_component_leaves_what_javascript_leaves() -> Result<(), Box<dyn std::error::Error>>
    {
        // Node: encodeURIComponent("a b.c-d_e!f~g*h'i(j)k/l?m&n=o#é").
        assert_eq!(
            encode_uri_component("a b.c-d_e!f~g*h'i(j)k/l?m&n=o#é"),
            "a%20b.c-d_e!f~g*h'i(j)k%2Fl%3Fm%26n%3Do%23%C3%A9"
        );
        assert_eq!(
            render_source(
                "{{ encode_uri_component('https://oneuptime.com/blog/post/2026-10-01-otel-rust/view') }}",
                &serde_json::json!({})
            )?,
            "https%3A%2F%2Foneuptime.com%2Fblog%2Fpost%2F2026-10-01-otel-rust%2Fview"
        );
        Ok(())
    }

    #[test]
    fn templates_write_values_as_ejs_does() -> Result<(), Box<dyn std::error::Error>> {
        let (static_url, tag_path) = test_resolvers();
        let engine = TemplateEngine::compile_from_pairs(
            &[(
                "values.html.j2",
                "{{ gap / 16 }}|{{ 10 / 4 }}|{{ -0.0 }}|{{ missing }}|{{ none }}|{{ on }}|{{ not on }}|{{ 7 }}|{{ js_add(1.5, 2.5) }}|{{ js_string(0.5 + 0.5) }}",
            )],
            static_url,
            tag_path,
        )?;
        // What `<%= %>` writes for the same values (String(value), null and undefined as nothing).
        assert_eq!(
            engine.render(
                "values.html.j2",
                &serde_json::json!({ "gap": 64, "on": true })
            )?,
            "4|2.5|0|||true|false|7|4|1"
        );
        Ok(())
    }

    #[test]
    fn numbers_that_are_not_finite_are_written_by_name() {
        assert_eq!(js_number_string(f64::INFINITY), "Infinity");
        assert_eq!(js_number_string(f64::NEG_INFINITY), "-Infinity");
        assert_eq!(js_number_string(f64::NAN), "NaN");
        assert_eq!(js_number_string(0.1 + 0.2), "0.30000000000000004");
    }

    #[test]
    fn the_monitor_mock_draws_ninety_days_of_history() -> Result<(), Box<dyn std::error::Error>> {
        // mock-detect.ejs: ninety days, green but for days 13 and 71 (down) and 31, 32, 58
        // and 84 (degraded).
        let engine = test_engine()?;
        let html = engine.render(
            "Partials/home-mocks/mock-detect.html.j2",
            &serde_json::json!({}),
        )?;
        let days: Vec<&str> = html
            .match_indices(r#"<span class="flex-1 rounded-[1px] "#)
            .filter_map(|(at, prefix)| html[at + prefix.len()..].split('"').next())
            .collect();
        let expected: Vec<&str> = (0..90)
            .map(|day| match day {
                13 | 71 => "bg-red-500",
                31 | 32 | 58 | 84 => "bg-amber-400",
                _ => "bg-emerald-500",
            })
            .collect();
        assert_eq!(days, expected);
        Ok(())
    }

    #[test]
    fn the_tag_filter_skips_tags_that_have_no_page() -> Result<(), Box<dyn std::error::Error>> {
        // AllTagsFilter.ejs: `if (!tagPath) { continue; }`.
        let engine = test_engine()?;
        let html = engine.render(
            "Blog/Partials/AllTagsFilter.html.j2",
            &serde_json::json!({ "allTags": ["Rust", " ", "Open Telemetry"] }),
        )?;
        let chips: Vec<&str> = html
            .match_indices(r#"data-tag=""#)
            .filter_map(|(at, prefix)| html[at + prefix.len()..].split('"').next())
            .collect();
        assert_eq!(chips, ["all", "/blog/tag/rust", "/blog/tag/open-telemetry"]);
        Ok(())
    }

    #[test]
    fn js_regex_test_runs_regex_literals_as_javascript_does(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let out = render_source(
            r#"{{ js_regex_test("/<h2[\\s>]/i", a) }}|{{ js_regex_test("/<h2[\\s>]/i", b) }}|{{ js_regex_test("/<h2[\\s>]/i", c) }}|{{ js_regex_test("/<h2[\\s>]/i", d) }}|{{ js_regex_test("a.c", "abc") }}|{{ js_regex_test("a.c", "xa.cx") }}"#,
            &serde_json::json!({
                "a": "<H2\r\nclass=\"x\">",
                "b": "<h2x>",
                "c": "<h2\u{c}>",
                "d": "<h2\u{a0}>",
            }),
        )?;
        assert_eq!(out, "True|False|True|True|False|True");
        let broken = render_source("{{ js_regex_test('/[/', 'x') }}", &serde_json::json!({}));
        assert!(broken.is_err());
        Ok(())
    }

    #[test]
    fn js_concat_spreads_arrays_but_appends_anything_else_whole(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Node: [1].concat('ab') has 2 items, [1].concat([2, 3]) 3, [1].concat(4) 2,
        // [1].concat(undefined) 2, [1].concat({a: 1}) 2 and [1].concat() 1.
        let out = render_source(
            "{{ js_concat([1], 'ab') | length }}|{{ js_concat([1], 'ab')[1] }}|{{ js_concat([1], [2, 3]) | length }}|{{ js_concat([1], 4)[1] }}|{{ js_concat([1], none) | length }}|{{ js_concat([1], {'a': 1}) | length }}|{{ js_concat([1], {'a': 1})[1].a }}|{{ js_concat([1], []) | length }}|{{ js_concat([1], range(2)) | length }}",
            &serde_json::json!({}),
        )?;
        assert_eq!(out, "2|ab|3|4|2|2|1|1|3");
        Ok(())
    }

    #[test]
    fn js_set_key_copies_only_string_keys() -> Result<(), Box<dyn std::error::Error>> {
        let out = render_source(
            "{{ js_set_key({'a': 1, 2: 'two'}, 'b', 3) | tojson }}",
            &serde_json::json!({}),
        )?;
        assert_eq!(out, r#"{"a":1,"b":3}"#);
        Ok(())
    }

    #[test]
    fn helpers_skip_undefined_entries() -> Result<(), Box<dyn std::error::Error>> {
        let out = render_source(
            "{{ js_index_by([missing, {'k': 'x'}], 'k') | length }}|{{ sum_contributions([missing, {'contributions': 2}]) }}|[{{ display_name(missing) }}]",
            &serde_json::json!({}),
        )?;
        assert_eq!(out, "1|2|[]");
        Ok(())
    }

    #[test]
    fn section_of_is_none_without_iterable_guide_sections() -> Result<(), Box<dyn std::error::Error>>
    {
        let undefined_guide = render_source(
            "{% set guide = missing %}{{ section_of('s1') is none }}",
            &serde_json::json!({}),
        )?;
        assert_eq!(undefined_guide, "True");
        let scalar_sections = render_source(
            "{{ section_of('s1') is none }}",
            &serde_json::json!({ "guide": { "sections": 42 } }),
        )?;
        assert_eq!(scalar_sections, "True");
        Ok(())
    }

    #[test]
    fn all_295_templates_compile_cleanly_in_minijinja() -> Result<(), TemplateError> {
        let engine = test_engine()?;
        assert_eq!(engine.template_count(), 295);
        assert!(engine.template_names_with_prefix("Partials/icons/").len() >= 35);
        Ok(())
    }

    #[test]
    fn helper_utilities_cover_edge_cases() {
        assert_eq!(
            resolve_partial_rel_path("Partials/nav.html.j2", "./icons/monitoring"),
            "Partials/icons/monitoring.html.j2"
        );
        assert_eq!(
            resolve_partial_rel_path(
                "index.html.j2",
                "../Common/Views/Partials/AnalyticsConsent.ejs"
            ),
            "_common/AnalyticsConsent.html.j2"
        );
        assert_eq!(
            resolve_partial_rel_path("Blog/Post.html.j2", "./Partials/Tags.ejs"),
            "Blog/Partials/Tags.html.j2"
        );
        assert_eq!(
            resolve_partial_rel_path("Blog/Sub/Post.html.j2", "../Partials/Tags"),
            "Blog/Partials/Tags.html.j2"
        );
        assert_eq!(
            resolve_partial_rel_path("index.html.j2", "Partials/head"),
            "Partials/head.html.j2"
        );
        assert_eq!(
            resolve_partial_rel_path("index.html.j2", "Partials/head.html.j2"),
            "Partials/head.html.j2"
        );
        assert_eq!(format_en_us_number(1234567), "1,234,567");
        assert_eq!(format_en_us_number(-42), "-42");
        assert_eq!(format_clean_num(25.0), "25");
        assert_eq!(format_clean_num(25.5), "25.5");
        assert_eq!(normalize_slice_idx(-2, 5), 3);
        assert_eq!(normalize_slice_idx(10, 5), 5);
    }

    #[test]
    fn all_minijinja_helpers_execute_cleanly() -> Result<(), Box<dyn std::error::Error>> {
        let mut engine = test_engine()?;
        let _ = format!("{engine:?}");
        assert!(engine
            .render("nonexistent.html.j2", &serde_json::json!({}))
            .is_err());

        engine.env.add_template(
            "_test_helpers.txt",
            concat!(
                "add={{ js_add(1.5, 2.5) }}|{{ js_add('a', 1) }}|{{ js_add(2, 3) }}|{{ js_add(none, 'x') }};",
                "slice={{ js_slice('hello', 3, 1) }}|{{ js_slice([1,2,3], 0, 2) | length }}|{{ js_slice([1,2], 2, 1) | length }}|{{ js_slice(42, 0, 1) }};",
                "split={{ js_split('ab', '') | length }};",
                "rep={{ js_replace('a-b-a', '/a/g', 'x') }}|{{ js_replace('a-b-a', '/a/', 'x') }}|{{ js_replace('a-b-a', '/A/i', 'x') }}|{{ js_replace('a-b-a', 'a', 'z') }};",
                "sw={{ js_starts_with('hello', 'he') }}|ew={{ js_ends_with('hello', 'lo') }};",
                "idx={{ js_index_of([10,20,30], 20) }}|{{ js_index_of([10], 99) }}|{{ js_index_of(42, 1) }};",
                "cat={{ js_concat([1], [2,3]) | length }}|{{ js_concat([1], 2) | length }}|{{ js_concat([1], none) | length }};",
                "push={{ js_push([1], 2) | length }};",
                "mm={{ js_max(3, 7) }}|{{ js_min(3, 7) }};",
                "ty={{ js_typeof(undef) }}|{{ js_typeof(none) }}|{{ js_typeof('s') }}|{{ js_typeof(5) }}|{{ js_typeof(true) }}|{{ js_typeof([1]) }};",
                "sum={{ sum_contributions([{'contributions': 4}, {'contributions': 6}, {}]) }}|{{ sum_contributions(42) }};",
                "yr={{ current_year() }};",
                "num={{ format_locale_number(12345) }}|enc={{ encode_uri_component('a b') }};",
                "ht={{ hash_tag('Rust') }}|dn={{ display_name({'name':'Bob'}) }}|{{ display_name({'username':'','name':'EmptyUser'}) }}|{{ display_name({'username':'alice','name':'Alice'}) }};",
                "sb={{ status_bars({'0':'bg-red-500'}) | length }};",
                "ls={{ label_style({'start':0,'width':60}) }}|{{ label_style({'start':50,'width':30}) }}|{{ label_style({'start':10,'width':20}) }};",
                "init={{ initials_of('Jane Doe') }}|ln={{ list_names(['A']) }}|{{ list_names(['A','B','C']) }};",
                "sec={{ section_of('s1').id }}|{{ section_of('missing') is none }};",
                "logo={{ customer_logo_seconds([{'width': 100}]) }}|{{ customer_logo_seconds(42) }}|p2={{ pad2(5) }}|{{ pad2(12) }};",
                "pp={{ page_path(1) }}|{{ page_path(2) }}|bt={{ blog_tag_path('') is none }};",
                "rp={{ resolve_partial_path('Blog/Post.html.j2', './Tags') }};",
                "re={{ js_regex_test('/<h2/i', '<h2>Hi</h2>') }}|{{ js_regex_test('/abc/i', 'XYZABC') }}|{{ js_regex_test('abc', 'abc') }};",
                "sk={{ js_set_key({'a':1}, 'b', 2).b }}|{{ js_set_key(42, 'b', 2).b }}|ib={{ js_index_by([{'k':'x'}, {'k':''}, {}], 'k').x.k }}|{{ js_index_by(42, 'k') | length }};",
                "inc={{ include_partial('_test_child.txt', none) }}|{{ include_partial('_test_child.txt', {'extra': 'ok'}) }}"
            ),
        )?;
        engine
            .env
            .add_template("_test_child.txt", "child:{{ extra | default('d') }}")?;
        engine.env.add_template(
            "_test_no_guide.txt",
            "{{ section_of('x') is none }}|{{ page_path(2) }}",
        )?;
        engine
            .env
            .add_template("_test_bad_guide.txt", "{{ section_of('x') is none }}")?;
        engine
            .env
            .add_template("_test_render_err.txt", "{{ 1 // 0 }}")?;
        let out = engine.render(
            "_test_helpers.txt",
            &serde_json::json!({
                "guide": { "sections": [{ "id": "s1" }] },
                "__blog_base_path": "/blog",
                "product": "oneuptime"
            }),
        )?;
        assert!(out.contains("inc=child:d|child:ok"));
        assert_eq!(
            engine.render("_test_no_guide.txt", &serde_json::json!({}))?,
            "True|/blog?page=2"
        );
        assert_eq!(
            engine.render("_test_bad_guide.txt", &serde_json::json!({"guide": 42}))?,
            "True"
        );
        assert!(engine
            .render("_test_render_err.txt", &serde_json::json!({}))
            .is_err());
        // Exercise TemplateError::Compile formatting as well
        let (static_url, tag_path) = test_resolvers();
        let bad_compile = TemplateEngine::compile_from_pairs(
            &[("broken.html.j2", "{% if unclosed")],
            static_url,
            tag_path,
        );
        assert!(bad_compile.is_err());
        assert!(out.contains("add=4.0|a1|5|x;"));
        assert!(out.contains("rep=x-b-x|x-b-a|x-b-a|z-b-a"));
        assert!(out.contains("ty=undefined|object|string|number|boolean|object"));
        assert!(out.contains("sum=10"));
        assert!(out.contains("ln=A|A, B and C"));
        assert!(out.contains("pp=/blog|/blog?page=2"));
        assert!(out.contains("re=True|True|True"));
        assert!(out.contains("sk=2|2|ib=x|0"));
        let err = custom_template_error("t.html.j2", "boom");
        assert!(err.to_string().contains("boom"));

        // EJS-compatible HTML auto-escaping preserves `/` while escaping `& < > " '`
        let (static_url, tag_path) = test_resolvers();
        let esc_engine = TemplateEngine::compile_from_pairs(
            &[("escape.html.j2", "<a href=\"{{ url }}\">{{ text }}</a>")],
            static_url,
            tag_path,
        )?;
        let escaped = esc_engine.render(
            "escape.html.j2",
            &serde_json::json!({
                "url": "/css/tailwind.0123456789ab.css",
                "text": "<script>&\"'ok"
            }),
        )?;
        assert_eq!(
            escaped,
            "<a href=\"/css/tailwind.0123456789ab.css\">&lt;script&gt;&amp;&quot;&#39;ok</a>"
        );
        Ok(())
    }
}
