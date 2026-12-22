//! APIReference HTML template, resource detail context, and static guide/data-type renderers.

use crate::docs::SUPPORTED_DOCS_LANGUAGES;
use ou_schema_ir::{
    effective_pg_column_create_permissions, effective_pg_column_read_permissions,
    effective_pg_column_update_permissions, pg_fields_required_on_create,
};
use std::collections::{HashMap, HashSet};
use std::path::Path;

/// Cache-Control header emitted for `/reference/search-index/:lang.json`.
use super::*;

/// The reference pages written in every language (Seo.ts's
/// `TRANSLATED_REFERENCE_PAGES`): each is its own canonical page in each
/// language. Any other page - a resource's, a data type's - names its English
/// page canonical, and lists no alternates.
pub const TRANSLATED_REFERENCE_PAGES: [&str; 7] = [
    "introduction",
    "authentication",
    "pagination",
    "errors",
    "openapi",
    "data-types",
    "master-admin-apis",
];

pub(super) const REFERENCE_PAGE_TEMPLATE: &str = r#"<!DOCTYPE html>
<html lang="{{ lang }}" dir="{{ dir }}">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{{ title }} | {{ ui_meta_title_suffix }}</title>
<meta name="description" content="{{ meta_description }}">
<link rel="icon" href="/reference/favicon.ico">
<link rel="canonical" href="{{ canonical_url }}">
{% for alt in hreflang_alternates %}<link rel="alternate" hreflang="{{ alt.code }}" href="{{ alt.href }}">
{% endfor %}{% if hreflang_alternates %}<link rel="alternate" hreflang="x-default" href="{{ x_default_url }}">
{% endif %}<style>
@font-face{font-family:"JetBrains Mono";src:url("/reference/fonts/JetBrainsMono-Regular.woff2") format("woff2");font-weight:400;font-style:normal;font-display:swap}
@font-face{font-family:"JetBrains Mono";src:url("/reference/fonts/JetBrainsMono-Medium.woff2") format("woff2");font-weight:500;font-style:normal;font-display:swap}
:root{--bg:#ffffff;--bg-subtle:#f8fafc;--bg-code:#0f172a;--fg:#0f172a;--fg-muted:#475569;--border:#e2e8f0;--accent:#4f46e5;--accent-soft:#eef2ff;--ok:#15803d;--ok-soft:#dcfce7;--warn:#b45309;--warn-soft:#fef3c7;--danger:#b91c1c;--danger-soft:#fee2e2}
[data-theme="dark"]{--bg:#0b1120;--bg-subtle:#111827;--bg-code:#020617;--fg:#f1f5f9;--fg-muted:#94a3b8;--border:#1e293b;--accent:#818cf8;--accent-soft:#1e1b4b;--ok:#4ade80;--ok-soft:#052e16;--warn:#fbbf24;--warn-soft:#451a03;--danger:#f87171;--danger-soft:#450a0a}
*{box-sizing:border-box}
body{margin:0;font-family:-apple-system,BlinkMacSystemFont,"Segoe UI",Roboto,sans-serif;background:var(--bg);color:var(--fg);line-height:1.6}
a{color:var(--accent);text-decoration:none}a:hover{text-decoration:underline}
.ref-main p a,.ref-main li a,.ref-main td a{text-decoration:underline;text-underline-offset:2px}
code,pre{font-family:"JetBrains Mono",ui-monospace,SFMono-Regular,Menlo,monospace}
.ref-header{position:sticky;top:0;z-index:20;display:flex;flex-wrap:wrap;align-items:center;justify-content:space-between;gap:12px 16px;padding:12px 24px;background:var(--bg);border-bottom:1px solid var(--border)}
.ref-brand{display:inline-flex;align-items:center;gap:10px;min-height:32px;font-weight:700;font-size:15px;color:var(--fg)}
.ref-header-actions{display:flex;flex-wrap:wrap;align-items:center;gap:8px 12px;font-size:13px}
.ref-header-actions nav{display:flex;flex-wrap:wrap;align-items:center;gap:4px 8px}
.ref-header-actions a{display:inline-flex;align-items:center;justify-content:center;min-height:32px;min-width:24px;padding:4px 6px;border-radius:6px;white-space:nowrap}
.ref-header-actions a:hover{background:var(--bg-subtle);text-decoration:none}
.ref-search{padding:6px 10px;min-height:32px;border:1px solid var(--border);border-radius:6px;background:var(--bg-subtle);color:var(--fg);font-size:13px;min-width:210px}
.ref-select,.ref-btn{padding:6px 10px;min-height:32px;border:1px solid var(--border);border-radius:6px;background:var(--bg-subtle);color:var(--fg);font-size:13px;cursor:pointer}
.ref-layout{display:grid;grid-template-columns:280px minmax(0,1fr);max-width:1440px;margin:0 auto;min-height:calc(100vh - 53px)}
.ref-sidebar{border-inline-end:1px solid var(--border);padding:20px 16px;overflow-y:auto;max-height:calc(100vh - 53px);position:sticky;top:53px;background:var(--bg-subtle)}
.ref-nav-group{margin-bottom:18px}
.ref-nav-title{font-size:11px;font-weight:700;text-transform:uppercase;letter-spacing:.06em;color:var(--fg-muted);margin:0 0 6px;padding:0 8px}
summary.ref-nav-title{cursor:pointer;padding:4px 8px}
.ref-nav-link{display:block;padding:5px 8px;border-radius:6px;font-size:13px;color:var(--fg)}
.ref-nav-link:hover{background:var(--border);text-decoration:none}
.ref-nav-link.is-active{background:var(--accent-soft);color:var(--accent);font-weight:600}
.ref-main{padding:32px 40px 64px;min-width:0}
.ref-main h1{margin:0 0 8px;font-size:30px;line-height:1.2}
.ref-main h2{margin:32px 0 12px;font-size:20px;border-bottom:1px solid var(--border);padding-bottom:6px}
.ref-main h3{margin:22px 0 8px;font-size:16px}
.ref-lead{color:var(--fg-muted);font-size:15px;margin:0 0 20px}
.ref-endpoint-badge{display:inline-flex;align-items:center;gap:8px;padding:6px 12px;border-radius:8px;background:var(--bg-subtle);border:1px solid var(--border);font-size:13px;margin-bottom:16px}
.ref-method{display:inline-block;padding:2px 7px;border-radius:4px;font-size:11px;font-weight:700;text-transform:uppercase}
.ref-method--post{background:#dbeafe;color:#1d4ed8}.ref-method--put{background:var(--warn-soft);color:var(--warn)}.ref-method--delete{background:var(--danger-soft);color:var(--danger)}.ref-method--get{background:var(--ok-soft);color:var(--ok)}
.ref-table-wrap{overflow-x:auto;border:1px solid var(--border);border-radius:8px;margin:14px 0}
.ref-table{width:100%;border-collapse:collapse;font-size:13px}
.ref-table th,.ref-table td{text-align:start;padding:10px 12px;border-bottom:1px solid var(--border);vertical-align:top}
.ref-table th{background:var(--bg-subtle);font-weight:600;font-size:12px;color:var(--fg-muted)}
.ref-table tr:last-child td{border-bottom:none}
.ref-pill{display:inline-block;padding:2px 7px;border-radius:999px;font-size:11px;font-weight:600;margin:2px 4px 2px 0;background:var(--bg-subtle);border:1px solid var(--border);color:var(--fg-muted)}
.ref-pill--req{background:var(--danger-soft);border-color:transparent;color:var(--danger)}
.ref-pill--perm{background:var(--accent-soft);border-color:transparent;color:var(--accent)}
.ref-pill--ro{background:var(--warn-soft);border-color:transparent;color:var(--warn)}
.ref-code{position:relative;margin:10px 0 16px;border-radius:8px;overflow:hidden;border:1px solid #1e293b}
.ref-code__bar{display:flex;justify-content:space-between;align-items:center;padding:6px 12px;background:#1e293b;color:#cbd5e1;font-size:12px}
.ref-code pre{margin:0;padding:14px 16px;background:var(--bg-code);color:#e2e8f0;overflow-x:auto;font-size:12.5px;line-height:1.5}
.ref-card-grid{display:grid;grid-template-columns:repeat(auto-fill,minmax(220px,1fr));gap:12px;margin:16px 0}
.ref-card{display:block;padding:14px;border:1px solid var(--border);border-radius:8px;background:var(--bg-subtle);color:var(--fg)}
.ref-card:hover{border-color:var(--accent);text-decoration:none}
.ref-card strong{display:block;margin-bottom:4px;font-size:14px}
.ref-card span{font-size:12.5px;color:var(--fg-muted)}
.ref-pager{display:flex;justify-content:space-between;gap:16px;margin-top:40px;padding-top:20px;border-top:1px solid var(--border);font-size:13px}
@media(max-width:900px){.ref-header{position:static;padding:12px 16px}.ref-search{min-width:0;flex:1 1 160px}.ref-layout{grid-template-columns:1fr}.ref-sidebar{position:static;max-height:none;border-inline-end:none;border-bottom:1px solid var(--border)}.ref-main{padding:20px}}
</style>
</head>
<body data-page="{{ page }}" data-billing="{{ is_billing_enabled }}">
<header class="ref-header">
  <a class="ref-brand" href="/reference/{{ lang }}/introduction">OneUptime API Reference</a>
  <div class="ref-header-actions">
    <input class="ref-search" type="search" placeholder="{{ ui_search_placeholder }}" aria-label="{{ ui_search_placeholder }}" oninput="filterRefNav(this.value)">
    <a href="/docs/{{ lang }}/introduction/getting-started">Docs</a>
    <a href="/api/openapi/spec" target="_blank" rel="noopener noreferrer">OpenAPI</a>
    <nav data-reference-site-links aria-label="{{ ui_site_links }}">
      <a href="/">{{ ui_home }}</a>
      {% if chat %}<a target="_blank" rel="noreferrer" data-reference-chat="{{ "oneuptime" if chat.isOneUptime else "own" }}" href="{{ chat.url }}">{{ chat_title }}</a>{% endif %}
      {% if support_url %}<a{% if is_support_own %} target="_blank" rel="noreferrer"{% endif %} data-reference-support href="{{ support_url }}">{{ ui_support }}</a>{% endif %}
      {% if is_github_shown %}<a target="_blank" rel="noreferrer" data-reference-github href="https://github.com/oneuptime/oneuptime">{{ ui_github }}</a>{% endif %}
    </nav>
    <select class="ref-select" aria-label="{{ ui_switch_language }}" onchange="if(this.value)window.location.href='/reference/'+this.value+'/{{ page }}'">
      {% for l in supported_languages %}<option value="{{ l.code }}"{% if l.code == lang %} selected{% endif %}>{{ l.nativeName }}</option>{% endfor %}
    </select>
    <button type="button" class="ref-btn" onclick="toggleRefTheme()">Theme</button>
  </div>
</header>
<div class="ref-layout">
<nav class="ref-sidebar" aria-label="API Reference">
<div class="ref-nav-group" data-section="guides">
<p class="ref-nav-title">{{ ui_guides }}</p>
{% for g in nav_guides %}<a class="ref-nav-link{% if g.path == page %} is-active{% endif %}" href="/reference/{{ lang }}/{{ g.path }}">{{ g.title }}</a>
{% endfor %}</div>
<section class="ref-nav-group" data-section="featured">
<p class="ref-nav-title">{{ ui_featured }}</p>
{% for res in featured %}<a class="ref-nav-link{% if res.path == page %} is-active{% endif %}" href="/reference/{{ lang }}/{{ res.path }}">{{ res.name }}</a>
{% endfor %}</section>
{% for cat in nav_resource_categories %}<details class="ref-nav-group"{% if cat.is_open %} open{% endif %}>
<summary class="ref-nav-title">{{ cat.label }} ({{ cat.items | length }})</summary>
{% for item in cat.items %}<a class="ref-nav-link{% if item.path == page %} is-active{% endif %}" href="/reference/{{ lang }}/{{ item.path }}">{{ item.name }}</a>
{% endfor %}</details>
{% endfor %}<details class="ref-nav-group"{% if is_data_type_page %} open{% endif %}>
<summary class="ref-nav-title">{{ ui_data_types }} ({{ nav_data_types | length }})</summary>
{% for dt in nav_data_types %}<a class="ref-nav-link{% if dt.path == page %} is-active{% endif %}" href="/reference/{{ lang }}/{{ dt.path }}">{{ dt.name }}</a>
{% endfor %}</details>
</nav>
<main class="ref-main">
<h1>{{ title }}</h1>
<p>{{ description }}</p>
{% if resource_detail %}
<div class="ref-endpoint-badge"><code>{{ resource_detail.api_base }}</code><span class="ref-pill">{{ resource_detail.kind }}</span><span class="ref-pill">{{ resource_detail.category }}</span></div>
{% if resource_detail.table_description %}<p class="ref-lead">{{ resource_detail.table_description }}</p>{% endif %}
<section id="permissions">
<h2>Permissions</h2>
<div class="ref-table-wrap"><table class="ref-table">
<thead><tr><th>Operation</th><th>Required Permissions</th></tr></thead>
<tbody>
<tr><td><strong>Create</strong></td><td>{% if resource_detail.create_perms %}{% for p in resource_detail.create_perms %}<span class="ref-pill ref-pill--perm" title="{{ p.key }}">{{ p.title }}</span>{% endfor %}{% else %}<span class="ref-pill">Not exposed via API key</span>{% endif %}</td></tr>
<tr><td><strong>Read</strong></td><td>{% if resource_detail.read_perms %}{% for p in resource_detail.read_perms %}<span class="ref-pill ref-pill--perm" title="{{ p.key }}">{{ p.title }}</span>{% endfor %}{% else %}<span class="ref-pill">Not exposed via API key</span>{% endif %}</td></tr>
<tr><td><strong>Update</strong></td><td>{% if resource_detail.update_perms %}{% for p in resource_detail.update_perms %}<span class="ref-pill ref-pill--perm" title="{{ p.key }}">{{ p.title }}</span>{% endfor %}{% else %}<span class="ref-pill">Not exposed via API key</span>{% endif %}</td></tr>
<tr><td><strong>Delete</strong></td><td>{% if resource_detail.delete_perms %}{% for p in resource_detail.delete_perms %}<span class="ref-pill ref-pill--perm" title="{{ p.key }}">{{ p.title }}</span>{% endfor %}{% else %}<span class="ref-pill">Not exposed via API key</span>{% endif %}</td></tr>
</tbody></table></div>
</section>
<section id="fields">
<h2>Model Fields ({{ resource_detail.fields | length }})</h2>
<div class="ref-table-wrap"><table class="ref-table">
<thead><tr><th>Field</th><th>Type</th><th>Description</th><th>Permissions (R / C / U)</th></tr></thead>
<tbody>
{% for f in resource_detail.fields %}<tr>
<td><code>{{ f.name }}</code>{% if f.required %}<br><span class="ref-pill ref-pill--req">Required</span>{% endif %}{% if f.read_only %}<br><span class="ref-pill ref-pill--ro">Read only</span>{% endif %}{% if f.secret %}<br><span class="ref-pill ref-pill--req">Secret</span>{% endif %}{% if f.shown_once %}<br><span class="ref-pill ref-pill--ro">Shown once</span>{% endif %}</td>
<td>{% if f.type_path %}<a href="/reference/{{ lang }}/{{ f.type_path }}"><code>{{ f.column_type }}</code></a>{% else %}<code>{{ f.column_type }}</code>{% endif %}{% if f.nullable %}<br><span class="ref-pill">Nullable</span>{% endif %}{% if f.default_value %}<br><span class="ref-pill">Default: {{ f.default_value }}</span>{% endif %}</td>
<td>{{ f.description }}{% if f.allowed_values %}<br><small>Allowed: {% for v in f.allowed_values %}<code>{{ v }}</code> {% endfor %}</small>{% endif %}</td>
<td>{% if f.read_perms %}<div><strong>Read:</strong> {{ f.read_perms }}</div>{% endif %}{% if f.create_perms %}<div><strong>Create:</strong> {{ f.create_perms }}</div>{% endif %}{% if f.update_perms %}<div><strong>Update:</strong> {{ f.update_perms }}</div>{% endif %}</td>
</tr>
{% endfor %}</tbody></table></div>
</section>
{% endif %}
{% if examples %}
<section id="endpoints" data-endpoint="{{ examples.endpointUrl }}">
<h2>List {{ title }}</h2>
<p><span class="ref-method ref-method--post">POST</span> <code>{{ examples.endpointUrl }}/get-list</code></p>
<div class="ref-code"><div class="ref-code__bar"><span>cURL</span></div><pre class="code-curl">{{ examples.curlList }}</pre></div>
<div class="ref-code"><div class="ref-code__bar"><span>JavaScript (fetch)</span></div><pre class="code-js">{{ examples.jsList }}</pre></div>
{% if resource_detail and resource_detail.can_read %}
<h2>Get {{ title }} by ID</h2>
<p><span class="ref-method ref-method--post">POST</span> <code>{{ examples.endpointUrl }}/{id}/get-item</code></p>
{% endif %}
<h2>Count {{ title }}</h2>
<p><span class="ref-method ref-method--post">POST</span> <code>{{ examples.endpointUrl }}/count</code></p>
{% if resource_detail and resource_detail.can_count_by_group %}
<h2>Count {{ title }} by Group</h2>
<p><span class="ref-method ref-method--post">POST</span> <code>{{ examples.endpointUrl }}/count-by-group</code></p>
{% endif %}
{% if not resource_detail or resource_detail.can_create %}
<h2>Create {{ title }}</h2>
<p><span class="ref-method ref-method--post">POST</span> <code>{{ examples.endpointUrl }}</code></p>
<div class="ref-code"><div class="ref-code__bar"><span>cURL</span></div><pre class="code-curl">{{ examples.curlCreate }}</pre></div>
<div class="ref-code"><div class="ref-code__bar"><span>JavaScript (fetch)</span></div><pre class="code-js">{{ examples.jsCreate }}</pre></div>
{% endif %}
{% if resource_detail and resource_detail.can_update %}
<h2>Update {{ title }}</h2>
<p><span class="ref-method ref-method--put">PUT</span> <code>{{ examples.endpointUrl }}/{id}</code></p>
{% endif %}
{% if resource_detail and resource_detail.can_delete %}
<h2>Delete {{ title }}</h2>
<p><span class="ref-method ref-method--delete">DELETE</span> <code>{{ examples.endpointUrl }}/{id}</code></p>
{% endif %}
<h2>Example Response</h2>
<div class="ref-code"><div class="ref-code__bar"><span>JSON</span></div><pre class="code-json">{{ examples.responseJson }}</pre></div>
</section>
{% endif %}
{% if body_html %}<div class="ref-content">{{ body_html | safe }}</div>{% endif %}
</main>
</div>
<script>
(function(){var t=localStorage.getItem("ou-ref-theme");if(t)document.documentElement.setAttribute("data-theme",t);})();
function toggleRefTheme(){var d=document.documentElement;var n=d.getAttribute("data-theme")==="dark"?"light":"dark";d.setAttribute("data-theme",n);localStorage.setItem("ou-ref-theme",n);}
function filterRefNav(q){var s=(q||"").toLowerCase().trim();document.querySelectorAll(".ref-sidebar .ref-nav-link").forEach(function(a){a.style.display=!s||a.textContent.toLowerCase().indexOf(s)!==-1?"block":"none";});}
</script>
</body>
</html>"#;

pub(super) fn load_reference_locales(
    static_root: Option<&Path>,
) -> HashMap<String, serde_json::Value> {
    let mut locales = HashMap::new();
    let Some(locales_dir) = static_root
        .and_then(|p| p.parent())
        .map(|p| p.join("Locales"))
    else {
        return locales;
    };
    if !locales_dir.is_dir() {
        return locales;
    }
    for lang in SUPPORTED_DOCS_LANGUAGES {
        let path = locales_dir.join(format!("{}.json", lang.code));
        if let Ok(raw) = std::fs::read_to_string(&path) {
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) {
                locales.insert(lang.code.to_string(), val);
            }
        }
    }
    locales
}

pub(super) fn data_type_slug_for_column(column_type: &str) -> Option<&'static str> {
    Some(match column_type {
        "Object ID" | "ObjectID" => "object-id",
        "Decimal" => "decimal",
        "Name" => "name",
        "Monitor Steps" => "monitor-steps",
        "Recurring" => "recurring",
        "Restriction Times" => "restriction-times",
        "Positive Number" => "positive-number",
        "Email" => "email",
        "Phone" => "phone",
        "Color" => "color",
        "Domain" => "domain-name",
        "Version" => "version",
        "IP" => "ip",
        "Route" => "route",
        "URL" => "url",
        "Permission" => "permission",
        "Port" => "port",
        "Hostname" => "hostname",
        "Hashed String" => "hashed-string",
        "Date" | "DateTime" | "DateTime64" => "date-time",
        "Buffer" | "File" => "buffer",
        _ => return None,
    })
}

pub(super) fn category_display_label(category: &str) -> &'static str {
    match category {
        "project" => "Project & Core",
        "incidents" => "Incidents",
        "alerts" => "Alerts",
        "monitors" => "Monitors",
        "on-call" => "On-Call Duty",
        "status-pages" => "Status Pages",
        "telemetry" => "Telemetry",
        "slos" => "SLOs",
        "services" => "Services",
        "infrastructure" => "Infrastructure",
        "kubernetes" => "Kubernetes",
        "cloud" => "Cloud",
        "cloud-costs" => "Cloud Costs",
        "workflows" => "Workflows",
        "security" => "Security",
        "data-security" => "Data Security",
        "data-observability" => "Data Observability",
        "ai" => "AI",
        "teams" => "Teams & Users",
        "billing" => "Billing",
        _ => "Resources",
    }
}

fn format_permission_list(perms: &[&str]) -> String {
    perms
        .iter()
        .map(|p| ou_schema_ir::permission_display_title(p))
        .collect::<Vec<_>>()
        .join(", ")
}

fn titled_perms_json(perms: &[&str]) -> Vec<serde_json::Value> {
    if is_api_excluded_perms(perms) {
        return Vec::new();
    }
    perms
        .iter()
        .map(|p| {
            serde_json::json!({
                "key": p,
                "title": ou_schema_ir::permission_display_title(p),
            })
        })
        .collect()
}

pub(super) fn build_resource_detail_context(res: &ReferenceResource) -> serde_json::Value {
    let kind = if res.is_analytics {
        "ClickHouse Analytics"
    } else {
        "Database"
    };
    let category = category_display_label(api_resource_category(&res.table_name));
    if let Some(pg) = ou_schema_ir::find_pg_table(&res.table_name) {
        let can_create = !is_api_excluded_perms(pg.create_permissions());
        let can_read = !is_api_excluded_perms(pg.read_permissions());
        let can_update = !is_api_excluded_perms(pg.update_permissions());
        let can_delete = !is_api_excluded_perms(pg.delete_permissions());
        let required_on_create: HashSet<&'static str> =
            pg_fields_required_on_create(pg).into_iter().collect();
        let mut fields: Vec<serde_json::Value> = pg
            .columns()
            .iter()
            .map(|c| {
                let col_type = c.column_type.unwrap_or(c.sql_type);
                serde_json::json!({
                    "name": c.name,
                    "column_type": col_type,
                    "type_path": data_type_slug_for_column(col_type),
                    "required": required_on_create.contains(c.name),
                    "nullable": c.nullable,
                    "read_only": c.computed || c.server_owned == Some("always"),
                    "secret": c.secret || c.hashed,
                    "shown_once": c.shown_once,
                    "default_value": c.default_value.filter(|d| !d.is_empty() && *d != "<fn>"),
                    "allowed_values": c.allowed_values(),
                    "description": c.description.unwrap_or(""),
                    "read_perms": format_permission_list(effective_pg_column_read_permissions(pg, c)),
                    "create_perms": format_permission_list(effective_pg_column_create_permissions(pg, c)),
                    "update_perms": format_permission_list(effective_pg_column_update_permissions(pg, c)),
                })
            })
            .collect();
        for rel in pg.relations() {
            if rel.relation_type != "many-to-many" || pg.find_column(rel.property_name).is_some() {
                continue;
            }
            fields.push(serde_json::json!({
                "name": rel.property_name,
                "column_type": "Entity Array",
                "type_path": data_type_slug_for_column("Entity Array"),
                "required": required_on_create.contains(rel.property_name),
                "nullable": rel.nullable,
                "read_only": rel.read_only || rel.server_owned == Some("always"),
                "secret": false,
                "shown_once": false,
                "default_value": serde_json::Value::Null,
                "allowed_values": Vec::<&str>::new(),
                "description": rel.description.unwrap_or(""),
                "read_perms": format_permission_list(rel.read_permissions()),
                "create_perms": format_permission_list(rel.create_permissions()),
                "update_perms": format_permission_list(rel.update_permissions()),
            }));
        }
        return serde_json::json!({
            "api_base": format!("/api{}", res.crud_api_path),
            "kind": kind,
            "category": category,
            "table_description": pg.table_description.unwrap_or(""),
            "can_create": can_create,
            "can_read": can_read,
            "can_update": can_update,
            "can_delete": can_delete,
            "can_count_by_group": can_read,
            "create_perms": titled_perms_json(pg.create_permissions()),
            "read_perms": titled_perms_json(pg.read_permissions()),
            "update_perms": titled_perms_json(pg.update_permissions()),
            "delete_perms": titled_perms_json(pg.delete_permissions()),
            "fields": fields,
        });
    }
    if let Some(ch) = ou_schema_ir::find_ch_table(&res.table_name) {
        let can_read = !is_api_excluded_perms(ch.read_permissions());
        let fields: Vec<serde_json::Value> = ch
            .columns()
            .iter()
            .map(|c| {
                serde_json::json!({
                    "name": c.key,
                    "column_type": c.column_type,
                    "type_path": data_type_slug_for_column(c.column_type),
                    "required": false,
                    "nullable": !c.required,
                    "read_only": false,
                    "secret": false,
                    "shown_once": false,
                    "default_value": serde_json::Value::Null,
                    "allowed_values": Vec::<&str>::new(),
                    "description": "",
                    "read_perms": format_permission_list(ch.read_permissions()),
                    "create_perms": "",
                    "update_perms": "",
                })
            })
            .collect();
        return serde_json::json!({
            "api_base": format!("/api{}", res.crud_api_path),
            "kind": kind,
            "category": category,
            "table_description": "",
            "can_create": false,
            "can_read": can_read,
            "can_update": false,
            "can_delete": false,
            "can_count_by_group": false,
            "create_perms": Vec::<serde_json::Value>::new(),
            "read_perms": titled_perms_json(ch.read_permissions()),
            "update_perms": Vec::<serde_json::Value>::new(),
            "delete_perms": Vec::<serde_json::Value>::new(),
            "fields": fields,
        });
    }
    serde_json::Value::Null
}

pub(super) fn render_guide_body_html(
    page: &str,
    lang: &str,
    public_origin: &str,
    catalog: &ReferenceCatalog,
) -> String {
    let origin = public_origin.trim_end_matches('/');
    match page {
        "introduction" => {
            let cards: String = catalog
                .featured_resources()
                .into_iter()
                .map(|r| {
                    format!(
                        r#"<a class="ref-card" href="/reference/{lang}/{}"><strong>{}</strong><span>/api{}</span></a>"#,
                        escape_html_attribute(&r.path),
                        escape_html_attribute(&r.name),
                        escape_html_attribute(&r.crud_api_path)
                    )
                })
                .collect();
            format!(
                r#"<h2>Base URL</h2>
<p>All REST API requests are served over HTTPS under <code>{origin}/api</code> using JSON request and response bodies.</p>
<h2>Authentication</h2>
<p>Pass your project API key in the <code>APIKey</code> HTTP header on every request. See the <a href="/reference/{lang}/authentication">Authentication guide</a>.</p>
<h2>Featured Resources</h2>
<div class="ref-card-grid">{cards}</div>
<h2>OpenAPI Specification</h2>
<p>Download the machine-readable OpenAPI 3.0.0 specification at <a href="{origin}/api/openapi/spec">{origin}/api/openapi/spec</a> or build a scoped URL on the <a href="/reference/{lang}/openapi">OpenAPI Spec page</a>.</p>"#,
                origin = escape_html_attribute(origin)
            )
        }
        "authentication" => format!(
            r#"<h2>Project API Keys</h2>
<p>Create a Project API key in the OneUptime Dashboard under <strong>Project Settings &rarr; API Keys</strong>, assign only the roles or granular permissions your automation needs, and send it in the <code>APIKey</code> request header.</p>
<div class="ref-code"><div class="ref-code__bar"><span>cURL</span></div><pre>curl -X POST "{origin}/api/monitor/get-list" \
  -H "Content-Type: application/json" \
  -H "APIKey: YOUR_PROJECT_API_KEY" \
  -d '{{"query": {{}}, "select": {{"_id": true, "name": true}}, "limit": 10, "skip": 0}}'</pre></div>
<div class="ref-code"><div class="ref-code__bar"><span>JavaScript (fetch)</span></div><pre>const response = await fetch("{origin}/api/monitor/get-list", {{
  method: "POST",
  headers: {{ "Content-Type": "application/json", "APIKey": process.env.ONEUPTIME_API_KEY }},
  body: JSON.stringify({{ query: {{}}, select: {{ _id: true, name: true }}, limit: 10, skip: 0 }}),
}});</pre></div>
<h2>Security &amp; Status Codes</h2>
<ul>
<li><code>401 Unauthorized</code>: Missing, malformed, or expired API key.</li>
<li><code>403 Forbidden</code>: Valid API key, but it lacks permission for the requested operation or column.</li>
<li>API key secrets are shown only once on creation; OneUptime stores only their hash.</li>
</ul>"#,
            origin = escape_html_attribute(origin)
        ),
        "pagination" => format!(
            r#"<h2>Paging with <code>limit</code> and <code>skip</code></h2>
<p>Every <code>POST /api/&lt;resource&gt;/get-list</code> endpoint accepts <code>limit</code> (1&ndash;1000, default 10), <code>skip</code> (default 0), <code>sort</code> (<code>ASC</code> or <code>DESC</code>), and optional <code>countUpTo</code> to cap expensive total counts on large tables.</p>
<div class="ref-code"><div class="ref-code__bar"><span>Request Body</span></div><pre>{{
  "query": {{}},
  "select": {{ "_id": true, "name": true, "createdAt": true }},
  "sort": {{ "createdAt": "DESC" }},
  "limit": 25,
  "skip": 0,
  "countUpTo": 500
}}</pre></div>
<div class="ref-code"><div class="ref-code__bar"><span>Response</span></div><pre>{{
  "data": [{{ "_id": "01900000-0000-7000-8000-000000000001", "name": "Production API", "createdAt": "2026-01-01T00:00:00.000Z" }}],
  "count": 1,
  "isCountCapped": false
}}</pre></div>
<h2>Iterating All Pages</h2>
<div class="ref-code"><div class="ref-code__bar"><span>JavaScript</span></div><pre>let skip = 0;
const limit = 100;
while (true) {{
  const res = await fetch("{origin}/api/monitor/get-list", {{
    method: "POST",
    headers: {{ "Content-Type": "application/json", "APIKey": "YOUR_API_KEY" }},
    body: JSON.stringify({{ query: {{}}, select: {{ _id: true, name: true }}, limit, skip }}),
  }}).then((r) =&gt; r.json());
  if (!res.data || res.data.length === 0) break;
  skip += res.data.length;
  if (skip &gt;= res.count) break;
}}</pre></div>"#,
            origin = escape_html_attribute(origin)
        ),
        "errors" => r#"<h2>Error Response Format</h2>
<p>All non-2xx responses return a JSON object describing what went wrong:</p>
<div class="ref-code"><div class="ref-code__bar"><span>JSON</span></div><pre>{ "error": "You do not have permission to read Monitor." }</pre></div>
<h2>HTTP Status Codes</h2>
<div class="ref-table-wrap"><table class="ref-table">
<thead><tr><th>Code</th><th>Name</th><th>Meaning</th></tr></thead>
<tbody>
<tr><td><code>400</code></td><td>Bad Request</td><td>Malformed JSON, invalid filter operator, or missing required field.</td></tr>
<tr><td><code>401</code></td><td>Unauthorized</td><td>Missing or invalid <code>APIKey</code> or session token.</td></tr>
<tr><td><code>402</code></td><td>Payment Required</td><td>Feature requires a higher subscription plan.</td></tr>
<tr><td><code>403</code></td><td>Forbidden</td><td>Authenticated caller does not hold the required permission.</td></tr>
<tr><td><code>404</code></td><td>Not Found</td><td>Record does not exist, belongs to another project, or is unreadable.</td></tr>
<tr><td><code>405</code></td><td>Project Not Found</td><td>Referenced project does not exist or is inaccessible.</td></tr>
<tr><td><code>408</code></td><td>Request Timeout</td><td>Server timed out while completing the request.</td></tr>
<tr><td><code>422</code></td><td>Not Authorized</td><td>Operation failed domain authorization or validation rules.</td></tr>
<tr><td><code>429</code></td><td>Too Many Requests</td><td>Rate limit exceeded; honor the <code>Retry-After</code> header.</td></tr>
<tr><td><code>500</code></td><td>Internal Server Error</td><td>Unexpected server failure; safe to retry idempotent reads.</td></tr>
</tbody></table></div>"#
            .to_string(),
        "permissions" => {
            let total = ou_schema_ir::permission_titles().len();
            let sample_rows: String = ou_schema_ir::permission_titles()
                .iter()
                .filter(|&&(k, _)| {
                    matches!(
                        k,
                        "ProjectOwner"
                            | "ProjectAdmin"
                            | "ProjectMember"
                            | "ProjectViewer"
                            | "CreateProjectMonitor"
                            | "ReadProjectMonitor"
                            | "EditProjectMonitor"
                            | "DeleteProjectMonitor"
                            | "CreateProjectIncident"
                            | "ReadProjectIncident"
                            | "CreateStatusPage"
                            | "ReadStatusPage"
                    )
                })
                .map(|&(k, title)| {
                    format!(
                        "<tr><td><code>{}</code></td><td>{}</td></tr>",
                        escape_html_attribute(k),
                        escape_html_attribute(title)
                    )
                })
                .collect();
            format!(
                r#"<h2>Role &amp; Granular Permissions</h2>
<p>OneUptime enforces both table-level and column-level permissions on every API call. Across the platform there are <strong>{total}</strong> permission keys covering built-in project/product roles and granular create/read/edit/delete permissions.</p>
<p>Pass <code>"readableColumnsOnly": true</code> on list or get-item calls to silently omit fields your API key may not read rather than returning <code>403 Forbidden</code>.</p>
<div class="ref-table-wrap"><table class="ref-table">
<thead><tr><th>Permission Key</th><th>Display Title</th></tr></thead>
<tbody>{sample_rows}</tbody></table></div>
<p>See the complete auto-generated catalog in the <a href="/docs/{lang}/permissions/reference">Permission Reference documentation</a>.</p>"#
            )
        }
        "openapi" => {
            let group_links: String = API_RESOURCE_CATEGORY_ORDER
                .iter()
                .map(|cat| {
                    format!(
                        r#"<a class="ref-card" href="{origin}/api/openapi/spec?group={cat}" target="_blank" rel="noopener noreferrer"><strong>{}</strong><span>?group={cat}</span></a>"#,
                        category_display_label(cat),
                        origin = escape_html_attribute(origin)
                    )
                })
                .collect();
            format!(
                r#"<h2>OpenAPI 3.0.0 Specification</h2>
<p>OneUptime serves a deterministic OpenAPI 3.0.0 specification at <code>{origin}/api/openapi/spec</code> (pass <code>?version=3.1</code> for OpenAPI 3.1.0, and <code>Accept-Encoding: gzip</code> for compressed downloads).</p>
<div class="ref-code"><div class="ref-code__bar"><span>cURL</span></div><pre>curl --compressed "{origin}/api/openapi/spec" -o oneuptime-openapi.json</pre></div>
<h2>Scoped Group Specs</h2>
<p>Filter the spec to one or more resource groups with <code>?group=incidents,monitors</code> for faster imports in Swagger Editor, Postman, and code generators:</p>
<div class="ref-card-grid">{group_links}</div>"#,
                origin = escape_html_attribute(origin)
            )
        }
        "status" => format!(
            r#"<h2>Health &amp; Readiness Endpoints</h2>
<p>Use the unauthenticated status routes for load-balancer health checks and Kubernetes liveness/readiness probes:</p>
<ul>
<li><code>GET {origin}/api/status</code> &mdash; overall API status</li>
<li><code>GET {origin}/api/status/live</code> &mdash; process liveness probe</li>
<li><code>GET {origin}/api/status/ready</code> &mdash; database and cache readiness probe</li>
</ul>"#,
            origin = escape_html_attribute(origin)
        ),
        "data-types" => {
            let rows: String = REFERENCE_DATA_TYPES
                .iter()
                .map(|dt| {
                    format!(
                        r#"<tr><td><a href="/reference/{lang}/{}"><code>{}</code></a></td><td>{}</td><td>{}</td></tr>"#,
                        dt.path,
                        escape_html_attribute(dt.name),
                        dt.category.unwrap_or("Core"),
                        escape_html_attribute(dt.description)
                    )
                })
                .collect();
            format!(
                r#"<h2>All OneUptime Data Types ({})</h2>
<div class="ref-table-wrap"><table class="ref-table">
<thead><tr><th>Type</th><th>Category</th><th>Description</th></tr></thead>
<tbody>{rows}</tbody></table></div>"#,
                REFERENCE_DATA_TYPES.len()
            )
        }
        "master-admin-apis" => {
            let rows: String = MASTER_ADMIN_API_TABLES
                .iter()
                .map(|t| {
                    let slug = pascal_case_to_dashes(t);
                    format!(
                        r#"<li><a href="/reference/{lang}/{slug}"><code>{t}</code></a></li>"#
                    )
                })
                .collect();
            format!(
                r#"<h2>Self-Hosted Master Admin Access</h2>
<p>On self-hosted deployments (where billing is disabled), Master Admin endpoints allow global user, project, and instance administration.</p>
<h3>Master Admin Resources</h3>
<ul>{rows}</ul>"#
            )
        }
        _ => String::new(),
    }
}

pub(super) fn render_data_type_body_html(dt: &ReferenceDataType) -> String {
    let example_json = match dt.path {
        "object-id" => r#""01900000-0000-7000-8000-000000000001""#,
        "date-time" => r#""2026-01-15T10:30:00.000Z""#,
        "email" => r#""oncall@example.com""#,
        "phone" => r#""+14155550199""#,
        "color" => r##""#3498db""##,
        "domain-name" => r#""status.example.com""#,
        "version" => r#""18.8.0""#,
        "ip" => r#""203.0.113.10""#,
        "url" => r#""https://api.example.com/health""#,
        "route" => r#""/api/health""#,
        "hostname" => r#""api.example.com""#,
        "port" => "443",
        "positive-number" => "5",
        "decimal" => "99.95",
        "equal-to" => r#"{ "_type": "EqualTo", "value": "Website" }"#,
        "equal-to-or-null" => {
            r#"{ "_type": "EqualToOrNull", "value": "01900000-0000-7000-8000-000000000001" }"#
        }
        "not-equal" => r#"{ "_type": "NotEqual", "value": "Manual" }"#,
        "search" => r#"{ "_type": "Search", "value": "production" }"#,
        "greater-than" => r#"{ "_type": "GreaterThan", "value": 100 }"#,
        "greater-than-or-equal" => r#"{ "_type": "GreaterThanOrEqual", "value": 100 }"#,
        "greater-than-or-null" => {
            r#"{ "_type": "GreaterThanOrNull", "value": "2026-01-01T00:00:00.000Z" }"#
        }
        "less-than" => r#"{ "_type": "LessThan", "value": 500 }"#,
        "less-than-or-equal" => r#"{ "_type": "LessThanOrEqual", "value": 500 }"#,
        "less-than-or-null" => {
            r#"{ "_type": "LessThanOrNull", "value": "2026-12-31T23:59:59.000Z" }"#
        }
        "in-between" => {
            r#"{ "_type": "InBetween", "startValue": "2026-01-01T00:00:00.000Z", "endValue": "2026-01-31T23:59:59.000Z" }"#
        }
        "includes" => {
            r#"{ "_type": "Includes", "value": ["01900000-0000-7000-8000-000000000001"] }"#
        }
        "is-null" => r#"{ "_type": "IsNull" }"#,
        "not-null" => r#"{ "_type": "NotNull" }"#,
        "owned-by" => {
            r#"{ "_type": "OwnedBy", "userIds": ["01900000-0000-7000-8000-000000000001"], "teamIds": [] }"#
        }
        "monitor-steps" => {
            r#"{ "_type": "MonitorSteps", "value": { "monitorStepsInstanceArray": [], "defaultMonitorStatusId": "01900000-0000-7000-8000-000000000002" } }"#
        }
        "recurring" => {
            r#"{ "_type": "Recurring", "value": { "intervalType": "Minute", "intervalCount": { "_type": "PositiveNumber", "value": 5 } } }"#
        }
        "filter-condition" => r#""All""#,
        _ => r#"{ "_type": "Object", "value": {} }"#,
    };
    let cat_badge = dt.category.unwrap_or("Core");
    format!(
        r#"<div class="ref-endpoint-badge"><span class="ref-pill">{cat_badge}</span><code>{}</code></div>
<h2>JSON Representation</h2>
<div class="ref-code"><div class="ref-code__bar"><span>JSON Example</span></div><pre>{}</pre></div>"#,
        escape_html_attribute(dt.name),
        escape_html_attribute(example_json)
    )
}

#[cfg(test)]
mod render_coverage_tests {
    use super::*;

    #[test]
    fn column_slugs_category_fallback_and_unknown_guide_are_covered() {
        for (col, slug) in [
            ("Recurring", "recurring"),
            ("Restriction Times", "restriction-times"),
            ("Positive Number", "positive-number"),
            ("IP", "ip"),
            ("Route", "route"),
            ("Port", "port"),
            ("Hostname", "hostname"),
        ] {
            assert_eq!(data_type_slug_for_column(col), Some(slug));
        }
        assert_eq!(category_display_label("unknown-category"), "Resources");
        let catalog = ReferenceCatalog::from_schema_ir(false);
        assert_eq!(
            render_guide_body_html("nonexistent-guide", "en", "https://oneuptime.com", &catalog),
            ""
        );
        let ghost = ReferenceResource {
            table_name: "NonExistentTable".to_string(),
            name: "Ghost".to_string(),
            plural_name: "Ghosts".to_string(),
            path: "ghost".to_string(),
            crud_api_path: "/ghost".to_string(),
            is_analytics: false,
            is_featured: false,
            columns: Vec::new(),
        };
        assert_eq!(
            build_resource_detail_context(&ghost),
            serde_json::Value::Null
        );
    }
}
