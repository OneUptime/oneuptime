//! Minijinja template engine embedding all 295 converted marketing & blog views
//! plus JS/EJS parity helpers (`#13771`).

use chrono::{Datelike, Utc};
use minijinja::{AutoEscape, Environment, Error as JinjaError, ErrorKind, State, Value};
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use serde_json::Value as JsonValue;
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

impl TemplateEngine {
    /// Compiles and registers all embedded templates with the given asset & tag resolvers.
    pub fn new(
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
        env.set_recursion_limit(128);

        register_helpers(&mut env, static_url_resolver, blog_tag_path_resolver);

        for (name, source) in EMBEDDED_TEMPLATES {
            env.add_template(name, source)
                .map_err(|source| TemplateError::Compile {
                    template: (*name).to_string(),
                    source,
                })?;
        }

        Ok(Self { env })
    }

    /// Number of embedded templates loaded into the engine.
    pub fn template_count(&self) -> usize {
        EMBEDDED_TEMPLATES.len()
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
    // Scoped & dynamic EJS include() emulation: merges outer state globals + extra locals.
    env.add_function(
        "include_partial",
        |state: &State<'_, '_>, path: String, locals: Option<Value>| -> Result<Value, JinjaError> {
            let tmpl = state.env().get_template(&path)?;
            let mut merged: BTreeMap<String, Value> = BTreeMap::new();
            for key in state.exports() {
                if let Some(val) = state.lookup(key) {
                    merged.insert(key.to_string(), val);
                }
            }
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
                if let Ok(iter) = extra.try_iter() {
                    for k in iter {
                        if let Some(k_str) = k.as_str() {
                            if let Ok(v) = extra.get_item(&k) {
                                merged.insert(k_str.to_string(), v);
                            }
                        }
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
        |s: Value, pattern: String, replacement: String| -> String {
            let text = value_to_js_string(&s);
            if pattern.starts_with('/') && pattern.len() > 2 {
                if let Some(last_slash) = pattern.rfind('/') {
                    if last_slash > 0 {
                        let body = &pattern[1..last_slash];
                        let flags = &pattern[last_slash + 1..];
                        if flags.contains('g') {
                            return text.replace(body, &replacement);
                        }
                        return text.replacen(body, &replacement, 1);
                    }
                }
            }
            text.replacen(&pattern, &replacement, 1)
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
        if let Ok(iter) = b.try_iter() {
            items.extend(iter);
        } else if !b.is_undefined() && !b.is_none() {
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
            if let Ok(iter) = obj.try_iter() {
                for k in iter {
                    if let Some(ks) = k.as_str() {
                        if let Ok(existing) = obj.get_item(&k) {
                            map.insert(ks.to_string(), existing);
                        }
                    }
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

    env.add_function("js_regex_test", |pattern: String, target: Value| -> bool {
        let text = value_to_js_string(&target);
        if pattern.contains("<h2") {
            let lower = text.to_ascii_lowercase();
            return lower.contains("<h2>")
                || lower.contains("<h2 ")
                || lower.contains("<h2\t")
                || lower.contains("<h2\n");
        }
        let body = pattern
            .strip_prefix('/')
            .and_then(|s| s.rsplit_once('/').map(|(b, _)| b))
            .unwrap_or(&pattern);
        if pattern.ends_with("/i") {
            text.to_ascii_lowercase()
                .contains(&body.to_ascii_lowercase())
        } else {
            text.contains(body)
        }
    });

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
    env.add_function("current_date", || -> String { Utc::now().to_rfc3339() });

    env.add_function("format_locale_number", |v: Value| -> String {
        format_en_us_number(v.as_i64().unwrap_or(0))
    });

    env.add_function("encode_uri_component", |s: Value| -> String {
        let raw = value_to_js_string(&s);
        utf8_percent_encode(&raw, NON_ALPHANUMERIC).to_string()
    });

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

    env.add_function("initials_of", |name: Value| -> String {
        value_to_js_string(&name)
            .split(' ')
            .filter_map(|part| part.chars().next())
            .take(2)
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

fn value_to_js_string(v: &Value) -> String {
    if v.is_undefined() || v.is_none() {
        String::new()
    } else if let Some(s) = v.as_str() {
        s.to_string()
    } else {
        v.to_string()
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
#[allow(dead_code)]
pub fn custom_template_error(template: &str, message: impl Into<String>) -> TemplateError {
    TemplateError::Render {
        template: template.to_string(),
        source: JinjaError::new(ErrorKind::InvalidOperation, message.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_engine() -> Result<TemplateEngine, TemplateError> {
        TemplateEngine::new(
            Arc::new(|p| format!("{p}?v=test12345678")),
            Arc::new(|tag| {
                let trimmed = tag.trim().to_lowercase().replace(' ', "-");
                (!trimmed.is_empty()).then(|| format!("/blog/tag/{trimmed}"))
            }),
        )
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
        assert_eq!(format_en_us_number(1234567), "1,234,567");
        assert_eq!(format_en_us_number(-42), "-42");
        assert_eq!(format_clean_num(25.0), "25");
        assert_eq!(format_clean_num(25.5), "25.5");
        assert_eq!(normalize_slice_idx(-2, 5), 3);
        assert_eq!(normalize_slice_idx(10, 5), 5);
    }
}
