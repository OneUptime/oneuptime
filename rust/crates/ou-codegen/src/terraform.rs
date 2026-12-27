//! Deterministic 32-shard Terraform Provider Go code generator (Protocol 6.0)
//! with exact FNV-1a shard parity (`ProviderShards.ts`), 6 MiB shard size guard,
//! resource/data-source collision detection, reproducible GoReleaser/registry
//! manifests, and pure Apache-2.0 LICENSE stripping (`#13757`).

use crate::files::{FilesError, GeneratedFiles};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
#[cfg(test)]
use std::path::Path;
use thiserror::Error;

/// Go module path for the generated Terraform provider.
pub const TERRAFORM_GO_MODULE: &str = "github.com/oneuptime/terraform-provider-oneuptime";

/// Exact shard package count matching `Scripts/TerraformProvider/Core/ProviderShards.ts`.
pub const SHARD_COUNT: usize = 32;

/// Maximum Go source size per shard (`6 MiB`) enforced by `check_shard_sizes`.
pub const MAX_SHARD_BYTES: usize = 6 * 1024 * 1024;

/// Root package path for handwritten provider runtime files.
pub const PROVIDER_PACKAGE_DIR: &str = "internal/provider";

/// Handwritten static resources/data-sources copied verbatim from `StaticFiles/`.
pub const HANDWRITTEN_RESOURCES: &[&str] = &["on_call_schedule_layers"];
/// Handwritten static data sources copied verbatim from `StaticFiles/`.
pub const HANDWRITTEN_DATA_SOURCES: &[&str] = &["user"];

/// Errors during Terraform provider generation.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum TerraformCodegenError {
    /// Two different OpenAPI models resolved to the same Terraform snake_case name.
    #[error("Terraform resource name collision on '{name}': '{first_table}' vs '{second_table}'")]
    NameCollision {
        /// Colliding Terraform snake_case name.
        name: String,
        /// First table claiming `name`.
        first_table: String,
        /// Second table claiming `name`.
        second_table: String,
    },
    /// A shard exceeded `MAX_SHARD_BYTES` (`6 MiB`).
    #[error("Terraform shard '{shard}' size {bytes} exceeds MAX_SHARD_BYTES ({max_bytes})")]
    ShardTooLarge {
        /// Shard package name (e.g. `shard07`).
        shard: String,
        /// Accumulated Go source byte size.
        bytes: usize,
        /// Hard ceiling (`6 MiB`).
        max_bytes: usize,
    },
    /// Filesystem write failure.
    #[error("I/O error writing Terraform provider: {0}")]
    Io(String),
}

// ============================================================================
// Exact FNV-1a 32-bit Sharding (Byte-for-Byte Parity with ProviderShards.ts)
// ============================================================================

/// Computes the 32-bit FNV-1a hash of `text`'s UTF-8 bytes
/// (exact parity with `fnv1a32` in `Scripts/TerraformProvider/Core/ProviderShards.ts`).
pub fn fnv1a32(text: &str) -> u32 {
    let mut hash: u32 = 0x811c_9dc5;
    for &byte in text.as_bytes() {
        hash ^= u32::from(byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash
}

/// Formats shard index `0..31` as zero-padded package name (`shard00`..`shard31`).
pub fn shard_name(index: usize) -> String {
    format!("shard{index:02}")
}

/// Returns all 32 shard package names in deterministic order (`shard00`..`shard31`).
pub fn shard_names() -> Vec<String> {
    (0..SHARD_COUNT).map(shard_name).collect()
}

/// Computes the deterministic shard package name for a generated Go file name
/// (`resource_<name>.go` or `data_source_<name>.go`).
pub fn shard_of(file_name: &str) -> String {
    let idx = (fnv1a32(file_name) as usize) % SHARD_COUNT;
    shard_name(idx)
}

/// Converts PascalCase / camelCase table or column identifiers to deterministic `snake_case`.
pub fn to_snake_case(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 8);
    let chars: Vec<char> = input.chars().collect();
    for (i, &ch) in chars.iter().enumerate() {
        if ch.is_ascii_uppercase() {
            let prev_is_lower_or_digit =
                i > 0 && (chars[i - 1].is_ascii_lowercase() || chars[i - 1].is_ascii_digit());
            let next_is_lower = i + 1 < chars.len() && chars[i + 1].is_ascii_lowercase();
            let prev_is_upper = i > 0 && chars[i - 1].is_ascii_uppercase();
            if (prev_is_lower_or_digit || (prev_is_upper && next_is_lower)) && !out.ends_with('_') {
                out.push('_');
            }
            out.push(ch.to_ascii_lowercase());
        } else if ch == '-' || ch == ' ' {
            if !out.ends_with('_') {
                out.push('_');
            }
        } else {
            out.push(ch);
        }
    }
    out.trim_matches('_').to_string()
}

/// Converts snake_case to exported Go PascalCase identifier.
pub fn to_go_pascal(snake: &str) -> String {
    let mut out = String::new();
    for part in snake.split('_') {
        let mut chars = part.chars();
        if let Some(first) = chars.next() {
            out.push(first.to_ascii_uppercase());
            out.push_str(chars.as_str());
        }
    }
    out
}

/// Strips any OneUptime Enterprise (`ee/`) preamble from a root LICENSE file so
/// GitHub and Terraform Registry detect pure `Apache-2.0`.
pub fn extract_pure_apache2_license(root_license: &str) -> String {
    if let Some(idx) = root_license.find("Apache License") {
        root_license[idx..].trim().to_string() + "\n"
    } else {
        "Apache License\nVersion 2.0, January 2004\nhttp://www.apache.org/licenses/\n".to_string()
    }
}

// ============================================================================
// Parsed Resource & Data Source Model from OpenAPI JSON
// ============================================================================

/// Attribute metadata extracted from an OpenAPI schema property for Terraform Go generation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerraformAttribute {
    /// Terraform snake_case attribute name.
    pub tf_name: String,
    /// Original API JSON camelCase key.
    pub api_name: String,
    /// Terraform Go schema type (`string`, `bool`, `number`, `set_string`, `json`).
    pub tf_type: String,
    /// Required on Create.
    pub required: bool,
    /// Optional on Create/Update.
    pub optional: bool,
    /// Computed by server.
    pub computed: bool,
    /// Sensitive (`x-oneuptime-secret: true`).
    pub sensitive: bool,
    /// Shown only on Create (`x-oneuptime-shown-once: true` -> `UseStateForUnknown()`).
    pub shown_once: bool,
    /// Server-owned mode (`"always"`, `"after-create"`, `"shared"`, `"once-true"`).
    pub server_owned: Option<String>,
    /// Relation target table name (`x-oneuptime-relation.tableName`).
    pub relation_target_table: Option<String>,
    /// Whether this field is omitted unless configured (`x-oneuptime-volatile`).
    pub volatile: bool,
    /// Companion attribute required when changing (`x-oneuptime-changes-only-with`).
    pub changes_only_with: Option<String>,
    /// Whether this attribute is `shared` and absent from Create schema (update-only).
    pub shared_update_only: bool,
}

/// Discovered Terraform resource or data source derived from an OpenAPI tag/schema.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerraformModelSpec {
    /// Original table name (`x-oneuptime-table`).
    pub table_name: String,
    /// Terraform snake_case type suffix (e.g. `monitor` -> `oneuptime_monitor`).
    pub tf_name: String,
    /// CRUD API base path (e.g. `/monitor`).
    pub api_base_path: String,
    /// Whether this model is telemetry (`x-oneuptime-telemetry: true` -> data source only!).
    pub is_telemetry: bool,
    /// Whether this model generates a managed Terraform resource.
    pub has_resource: bool,
    /// Whether this model generates a Terraform data source.
    pub has_data_source: bool,
    /// Optional legacy alias name from `x-former-names[0]`.
    pub former_name: Option<String>,
    /// Sorted attributes.
    pub attributes: Vec<TerraformAttribute>,
}

/// Extracts all Terraform resources and data sources deterministically from an OpenAPI JSON document,
/// enforcing strict snake_case collision detection.
pub fn discover_terraform_models(
    openapi_doc: &serde_json::Value,
    name_overrides: &BTreeMap<String, String>,
) -> Result<Vec<TerraformModelSpec>, TerraformCodegenError> {
    let Some(tags) = openapi_doc.get("tags").and_then(|v| v.as_array()) else {
        return Ok(Vec::new());
    };
    let schemas = openapi_doc
        .get("components")
        .and_then(|c| c.get("schemas"))
        .and_then(|s| s.as_object());
    let paths = openapi_doc.get("paths").and_then(|p| p.as_object());

    let mut seen_names: BTreeMap<String, String> = BTreeMap::new();
    let mut models = Vec::new();

    for tag in tags {
        let Some(table_name) = tag.get("x-oneuptime-table").and_then(|v| v.as_str()) else {
            continue;
        };
        let is_telemetry = tag
            .get("x-oneuptime-telemetry")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let tf_name = name_overrides
            .get(table_name)
            .cloned()
            .unwrap_or_else(|| to_snake_case(table_name));
        if let Some(prev) = seen_names.insert(tf_name.clone(), table_name.to_string()) {
            return Err(TerraformCodegenError::NameCollision {
                name: tf_name,
                first_table: prev,
                second_table: table_name.to_string(),
            });
        }

        let create_schema = schemas.and_then(|s| s.get(&format!("{table_name}CreateSchema")));
        let update_schema = schemas.and_then(|s| s.get(&format!("{table_name}UpdateSchema")));
        let read_schema = schemas.and_then(|s| s.get(table_name));
        let created_schema = schemas.and_then(|s| s.get(&format!("{table_name}CreatedSchema")));

        let create_props = create_schema
            .and_then(|s| s.get("properties"))
            .and_then(|p| p.as_object());
        let update_props = update_schema
            .and_then(|s| s.get("properties"))
            .and_then(|p| p.as_object());
        let read_props = read_schema
            .and_then(|s| s.get("properties"))
            .and_then(|p| p.as_object());
        let created_props = created_schema
            .and_then(|s| s.get("properties"))
            .and_then(|p| p.as_object());
        let required_set: BTreeSet<String> = create_schema
            .and_then(|s| s.get("required"))
            .and_then(|r| r.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(ToString::to_string))
                    .collect()
            })
            .unwrap_or_default();

        // Every attribute, in name order, described by the first schema that has it: Create,
        // then Read, then Created, then Update (a later `extend` overrides an earlier one).
        let mut all_props: BTreeMap<String, &serde_json::Value> = BTreeMap::new();
        for m in [update_props, created_props, read_props, create_props]
            .into_iter()
            .flatten()
        {
            all_props.extend(m.iter().map(|(k, v)| (k.clone(), v)));
        }

        let mut attributes = Vec::new();
        let mut has_writable_non_id = false;
        for (api_name, stated) in all_props {
            // A column every record has is described once, elsewhere, and only OneUptime writes it.
            let shared = stated
                .get("$ref")
                .and_then(|v| v.as_str())
                .and_then(|r| r.strip_prefix("#/components/schemas/"))
                .and_then(|name| schemas?.get(name));
            let prop = shared.unwrap_or(stated);
            let tf_attr_name = if api_name == "_id" {
                "id".to_string()
            } else {
                to_snake_case(&api_name)
            };
            let server_owned = if shared.is_some() {
                Some("always".to_string())
            } else {
                prop.get("x-oneuptime-server-owned")
                    .and_then(|v| v.as_str())
                    .map(ToString::to_string)
            };
            let is_in_create = create_props.is_some_and(|m| m.contains_key(&api_name));
            let is_in_update = update_props.is_some_and(|m| m.contains_key(&api_name));
            let is_project_id = api_name == "projectId";
            let (required, optional, computed) = if is_project_id
                || tf_attr_name == "id"
                || server_owned.as_deref() == Some("always")
            {
                (false, false, true)
            } else if required_set.contains(&api_name) {
                has_writable_non_id = true;
                (true, false, false)
            } else if is_in_create || is_in_update {
                has_writable_non_id = true;
                (false, true, true)
            } else {
                (false, false, true)
            };

            let tf_type = infer_tf_type(prop);
            let shown_once = prop
                .get("x-oneuptime-shown-once")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let sensitive = prop
                .get("x-oneuptime-secret")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
                || shown_once;
            let volatile = prop
                .get("x-oneuptime-volatile")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let changes_only_with = prop
                .get("x-oneuptime-changes-only-with")
                .and_then(|v| v.as_str())
                .map(to_snake_case);
            let relation_target_table = prop
                .get("x-oneuptime-relation")
                .and_then(|r| r.get("tableName"))
                .and_then(|v| v.as_str())
                .map(ToString::to_string);
            let shared_update_only =
                server_owned.as_deref() == Some("shared") && !is_in_create && is_in_update;

            attributes.push(TerraformAttribute {
                tf_name: tf_attr_name,
                api_name,
                tf_type,
                required,
                optional,
                computed,
                sensitive,
                shown_once,
                server_owned,
                relation_target_table,
                volatile,
                changes_only_with,
                shared_update_only,
            });
        }

        let tag_name = tag
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or(table_name);
        // Locate base API path from OpenAPI paths matching this tag
        let api_base_path = find_base_path_for_tag(paths, tag_name)
            .or_else(|| find_base_path_for_tag(paths, table_name))
            .unwrap_or_else(|| format!("/{}", tf_name.replace('_', "-")));
        let has_resource = !is_telemetry && create_schema.is_some() && has_writable_non_id;
        let has_data_source = read_schema.is_some();
        let former_name = tag
            .get("x-former-names")
            .and_then(|v| v.as_array())
            .and_then(|a| a.first())
            .and_then(|v| v.as_str())
            .map(to_snake_case);

        models.push(TerraformModelSpec {
            table_name: table_name.to_string(),
            tf_name,
            api_base_path,
            is_telemetry,
            has_resource,
            has_data_source,
            former_name,
            attributes,
        });
    }

    models.sort_by(|a, b| a.tf_name.cmp(&b.tf_name));
    Ok(models)
}

fn infer_tf_type(prop: &serde_json::Value) -> String {
    let oneuptime_type = prop.get("x-oneuptime-type").and_then(|v| v.as_str());
    if matches!(oneuptime_type, Some("JSON" | "MonitorSteps")) {
        return "json".to_string();
    }
    // What the API answers in an envelope is an attribute of the value's own type.
    let envelope = prop
        .get("properties")
        .filter(|_| oneuptime_type.is_some())
        .and_then(|properties| properties.get("value"));
    let raw_type = match envelope.unwrap_or(prop).get("type") {
        Some(serde_json::Value::String(s)) => s.as_str(),
        Some(serde_json::Value::Array(arr)) => arr
            .iter()
            .filter_map(|v| v.as_str())
            .find(|&s| s != "null")
            .unwrap_or("string"),
        _ => "string",
    };
    match raw_type {
        "boolean" => "bool".to_string(),
        "number" | "integer" => "number".to_string(),
        "array" => "set_string".to_string(),
        "object" => "json".to_string(),
        _ => "string".to_string(),
    }
}

fn find_base_path_for_tag(
    paths: Option<&serde_json::Map<String, serde_json::Value>>,
    tag_name: &str,
) -> Option<String> {
    let paths = paths?;
    for (path_key, ops) in paths {
        let Some(ops_map) = ops.as_object() else {
            continue;
        };
        let matches_tag = ops_map.values().any(|op| {
            op.get("tags")
                .and_then(|t| t.as_array())
                .is_some_and(|arr| arr.iter().any(|v| v.as_str() == Some(tag_name)))
        });
        if matches_tag {
            if let Some(base) = path_key
                .strip_suffix("/get-list")
                .or_else(|| path_key.strip_suffix("/count-by-group"))
                .or_else(|| path_key.strip_suffix("/count"))
            {
                return Some(base.to_string());
            }
            if !path_key.contains('{') {
                return Some(path_key.clone());
            }
        }
    }
    None
}

// ============================================================================
// Complete 32-Shard File Tree & Artifact Generator
// ============================================================================

/// Options controlling Terraform provider generation.
#[derive(Debug, Clone)]
pub struct TerraformGenerateOptions {
    /// Provider semantic version (e.g. `"18.8.0"`).
    pub version: String,
    /// Optional root LICENSE text (stripped to pure Apache 2.0).
    pub root_license_text: String,
    /// Optional explicit resource name overrides (`table_name -> tf_name`).
    pub name_overrides: BTreeMap<String, String>,
}

impl Default for TerraformGenerateOptions {
    fn default() -> Self {
        Self {
            version: "18.8.0".to_string(),
            root_license_text: String::new(),
            name_overrides: BTreeMap::new(),
        }
    }
}

/// Generated in-memory deterministic file tree (`relative_path -> UTF-8 content`) for `terraform-provider-oneuptime`.
#[derive(Debug, Clone)]
pub struct GeneratedTerraformProvider {
    /// Deterministic sorted map of relative paths to file contents.
    pub files: BTreeMap<String, String>,
    /// Per-shard total Go source byte sizes (`shard00`..`shard31`).
    pub shard_sizes: BTreeMap<String, usize>,
    /// Total managed resources generated.
    pub resource_count: usize,
    /// Total data sources generated.
    pub data_source_count: usize,
}

impl GeneratedTerraformProvider {
    /// The provider's file tree.
    pub fn file_tree(&self) -> GeneratedFiles {
        let mut tree = GeneratedFiles::new();
        for (path, content) in &self.files {
            tree.insert(path.clone(), content.clone());
        }
        tree
    }

    /// Writes all generated files deterministically to `output_dir`.
    #[cfg(test)]
    pub fn write_to_dir(&self, output_dir: &Path) -> Result<(), TerraformCodegenError> {
        self.file_tree().write_to(output_dir)?;
        Ok(())
    }
}

impl From<FilesError> for TerraformCodegenError {
    fn from(error: FilesError) -> Self {
        Self::Io(error.to_string())
    }
}

/// Enforces `MAX_SHARD_BYTES` (`6 MiB`) across every generated shard.
pub fn check_shard_sizes(
    shard_sizes: &BTreeMap<String, usize>,
) -> Result<(), TerraformCodegenError> {
    for (shard, &bytes) in shard_sizes {
        if bytes > MAX_SHARD_BYTES {
            return Err(TerraformCodegenError::ShardTooLarge {
                shard: shard.clone(),
                bytes,
                max_bytes: MAX_SHARD_BYTES,
            });
        }
    }
    Ok(())
}

/// Generates the full 32-shard Terraform Protocol 6.0 provider tree from an OpenAPI spec.
pub fn generate_terraform_provider(
    openapi_doc: &serde_json::Value,
    options: &TerraformGenerateOptions,
) -> Result<GeneratedTerraformProvider, TerraformCodegenError> {
    let models = discover_terraform_models(openapi_doc, &options.name_overrides)?;
    let mut files: BTreeMap<String, String> = BTreeMap::new();
    let mut shard_sizes: BTreeMap<String, usize> =
        shard_names().into_iter().map(|s| (s, 0usize)).collect();
    let mut shard_resources: BTreeMap<String, Vec<(usize, String, Option<String>)>> =
        BTreeMap::new();
    let mut shard_data_sources: BTreeMap<String, Vec<(usize, String, Option<String>)>> =
        BTreeMap::new();
    for s in shard_names() {
        shard_resources.insert(s.clone(), Vec::new());
        shard_data_sources.insert(s, Vec::new());
    }

    let managed_tables: BTreeSet<String> = models
        .iter()
        .filter(|m| m.has_resource)
        .map(|m| m.table_name.clone())
        .collect();

    let mut resource_count = 0usize;
    let mut data_source_count = 0usize;

    for model in &models {
        if model.has_resource && !HANDWRITTEN_RESOURCES.contains(&model.tf_name.as_str()) {
            let file_name = format!("resource_{}.go", model.tf_name);
            let shard = shard_of(&file_name);
            let go_code = render_resource_go(&shard, model, &managed_tables);
            let rel = format!("{PROVIDER_PACKAGE_DIR}/{shard}/{file_name}");
            *shard_sizes.entry(shard.clone()).or_insert(0) += go_code.len();
            files.insert(rel, go_code);
            shard_resources.entry(shard).or_default().push((
                resource_count,
                format!("New{}Resource", to_go_pascal(&model.tf_name)),
                model.former_name.clone(),
            ));
            files.insert(
                format!("docs/resources/{}.md", model.tf_name),
                render_doc_markdown(model, true),
            );
            resource_count += 1;
        }

        if model.has_data_source && !HANDWRITTEN_DATA_SOURCES.contains(&model.tf_name.as_str()) {
            let file_name = format!("data_source_{}.go", model.tf_name);
            let shard = shard_of(&file_name);
            let go_code = render_data_source_go(&shard, model);
            let rel = format!("{PROVIDER_PACKAGE_DIR}/{shard}/{file_name}");
            *shard_sizes.entry(shard.clone()).or_insert(0) += go_code.len();
            files.insert(rel, go_code);
            shard_data_sources.entry(shard).or_default().push((
                data_source_count,
                format!("New{}DataSource", to_go_pascal(&model.tf_name)),
                model.former_name.clone(),
            ));
            files.insert(
                format!("docs/data-sources/{}.md", model.tf_name),
                render_doc_markdown(model, false),
            );
            data_source_count += 1;
        }
    }

    // Per-shard init registrations (`resources.go` & `data_sources.go`)
    for shard in shard_names() {
        let res_entries = shard_resources.get(&shard).cloned().unwrap_or_default();
        let res_reg = render_shard_registration(&shard, "resources", &res_entries, true);
        *shard_sizes.entry(shard.clone()).or_insert(0) += res_reg.len();
        files.insert(
            format!("{PROVIDER_PACKAGE_DIR}/{shard}/resources.go"),
            res_reg,
        );

        let ds_entries = shard_data_sources.get(&shard).cloned().unwrap_or_default();
        let ds_reg = render_shard_registration(&shard, "data_sources", &ds_entries, false);
        *shard_sizes.entry(shard.clone()).or_insert(0) += ds_reg.len();
        files.insert(
            format!("{PROVIDER_PACKAGE_DIR}/{shard}/data_sources.go"),
            ds_reg,
        );
    }

    check_shard_sizes(&shard_sizes)?;

    // `internal/provider/all/all.go` blank-importing all 32 shards
    let mut all_go =
        String::from("// Code generated by ou-codegen; DO NOT EDIT.\npackage all\n\nimport (\n");
    for shard in shard_names() {
        all_go.push_str(&format!(
            "\t_ \"{TERRAFORM_GO_MODULE}/{PROVIDER_PACKAGE_DIR}/{shard}\"\n"
        ));
    }
    all_go.push_str(")\n");
    files.insert(format!("{PROVIDER_PACKAGE_DIR}/all/all.go"), all_go);

    // Core build, release & registry artifacts (zero wall-clock timestamps!)
    files.insert(
        "terraform-registry-manifest.json".to_string(),
        "{\n  \"version\": 1,\n  \"metadata\": {\n    \"protocol_versions\": [\"6.0\"]\n  }\n}\n"
            .to_string(),
    );
    files.insert(
        "VERSION".to_string(),
        format!(
            "{}\n# Written from the root VERSION file.\n",
            options.version
        ),
    );
    files.insert(
        "LICENSE".to_string(),
        extract_pure_apache2_license(&options.root_license_text),
    );
    files.insert(".goreleaser.yml".to_string(), render_goreleaser_yml());
    files.insert("go.mod".to_string(), render_terraform_go_mod());
    files.insert("main.go".to_string(), render_terraform_main_go());
    files.insert("Makefile".to_string(), render_terraform_makefile());

    Ok(GeneratedTerraformProvider {
        files,
        shard_sizes,
        resource_count,
        data_source_count,
    })
}

fn render_resource_go(
    shard: &str,
    model: &TerraformModelSpec,
    managed_tables: &BTreeSet<String>,
) -> String {
    let pascal = to_go_pascal(&model.tf_name);
    let mut out = format!(
        "// Code generated by ou-codegen; DO NOT EDIT.\npackage {shard}\n\nimport (\n\t. \"{TERRAFORM_GO_MODULE}/{PROVIDER_PACKAGE_DIR}\"\n)\n\n// {pascal}Resource manages OneUptime `{}` via `{}`.\ntype {pascal}Resource struct {{\n\tBaseResource\n}}\n\nfunc New{pascal}Resource() OrderedResource {{\n\treturn OrderedResource{{Name: \"oneuptime_{}\", Table: \"{}\", APIPath: \"{}\"}}\n}}\n\n// SchemaAttributes lists generated Terraform Protocol 6.0 attributes.\nvar {pascal}ResourceAttributes = []GeneratedAttr{{\n",
        model.table_name, model.api_base_path, model.tf_name, model.table_name, model.api_base_path
    );
    for attr in &model.attributes {
        let rel_validator = match attr.relation_target_table.as_deref() {
            Some(target) if managed_tables.contains(target) => "RecordIDValidators",
            Some(_) => "DataSourceRecordIDValidators",
            None => "",
        };
        let is_kept = matches!(
            attr.server_owned.as_deref(),
            Some("after-create" | "once-true")
        );
        let use_state_for_unknown = attr.shown_once || is_kept;
        let number_helper = if attr.tf_type == "number" {
            "NumberFromAPI"
        } else {
            ""
        };
        out.push_str(&format!(
            "\t{{Name: \"{}\", APIName: \"{}\", Type: \"{}\", Required: {}, Optional: {}, Computed: {}, Sensitive: {}, ShownOnce: {}, UseStateForUnknown: {}, Volatile: {}, ServerOwned: \"{}\", Validator: \"{}\", NumberDecoder: \"{}\"}},\n",
            attr.tf_name,
            attr.api_name,
            attr.tf_type,
            attr.required,
            attr.optional,
            attr.computed,
            attr.sensitive,
            attr.shown_once,
            use_state_for_unknown,
            attr.volatile,
            attr.server_owned.as_deref().unwrap_or(""),
            rel_validator,
            number_helper
        ));
    }
    out.push_str("}\n");
    out
}

fn render_data_source_go(shard: &str, model: &TerraformModelSpec) -> String {
    let pascal = to_go_pascal(&model.tf_name);
    format!(
        "// Code generated by ou-codegen; DO NOT EDIT.\npackage {shard}\n\nimport (\n\t. \"{TERRAFORM_GO_MODULE}/{PROVIDER_PACKAGE_DIR}\"\n)\n\n// {pascal}DataSource reads OneUptime `{}` via `{}`.\ntype {pascal}DataSource struct {{\n\tBaseDataSource\n}}\n\nfunc New{pascal}DataSource() OrderedDataSource {{\n\treturn OrderedDataSource{{Name: \"oneuptime_{}\", Table: \"{}\", APIPath: \"{}\", IsTelemetry: {}}}\n}}\n",
        model.table_name, model.api_base_path, model.tf_name, model.table_name, model.api_base_path, model.is_telemetry
    )
}

fn render_shard_registration(
    shard: &str,
    _kind: &str,
    entries: &[(usize, String, Option<String>)],
    is_resource: bool,
) -> String {
    let mut out = format!("// Code generated by ou-codegen; DO NOT EDIT.\npackage {shard}\n");
    if entries.is_empty() {
        return out;
    }
    out.push_str(&format!(
        "\nimport (\n\t. \"{TERRAFORM_GO_MODULE}/{PROVIDER_PACKAGE_DIR}\"\n)\n\nfunc init() {{\n"
    ));
    let reg_fn = if is_resource {
        "RegisterShardResource"
    } else {
        "RegisterShardDataSource"
    };
    for (order, ctor, former) in entries {
        out.push_str(&format!("\t{reg_fn}({order}, {ctor})\n"));
        if let Some(old) = former {
            out.push_str(&format!("\t// Legacy alias: oneuptime_{old}\n"));
        }
    }
    out.push_str("}\n");
    out
}

fn render_doc_markdown(model: &TerraformModelSpec, is_resource: bool) -> String {
    let kind = if is_resource {
        "Resource"
    } else {
        "Data Source"
    };
    let mut md = format!(
        "---\npage_title: \"oneuptime_{} {kind} - oneuptime\"\n---\n\n# oneuptime_{} ({kind})\n\nManages `{}` via `{}`.\n\n## Schema\n\n",
        model.tf_name, model.tf_name, model.table_name, model.api_base_path
    );
    for attr in &model.attributes {
        let mut flags = Vec::new();
        if attr.required {
            flags.push("Required");
        }
        if attr.optional {
            flags.push("Optional");
        }
        if attr.computed {
            flags.push("Computed");
        }
        if attr.sensitive {
            flags.push("Sensitive");
        }
        md.push_str(&format!(
            "- `{}` (`{}`) — {}\n",
            attr.tf_name,
            attr.tf_type,
            flags.join(", ")
        ));
    }
    md
}

fn render_goreleaser_yml() -> String {
    r#"version: 2
builds:
  - env:
      - CGO_ENABLED=0
    mod_timestamp: "{{ .CommitTimestamp }}"
    flags:
      - -trimpath
    ldflags:
      - -s -w -X main.version={{.Version}} -X main.commit={{.Commit}}
    goos:
      - linux
      - darwin
      - windows
    goarch:
      - amd64
      - arm64
    binary: "{{ .ProjectName }}_v{{ .Version }}"
archives:
  - format: zip
    name_template: "{{ .ProjectName }}_{{ .Version }}_{{ .Os }}_{{ .Arch }}"
    files:
      - src: LICENSE
        info:
          mtime: "{{ .CommitDate }}"
      - src: README.md
        info:
          mtime: "{{ .CommitDate }}"
checksum:
  extra_files:
    - glob: "terraform-registry-manifest.json"
      name_template: "{{ .ProjectName }}_{{ .Version }}_manifest.json"
  name_template: "{{ .ProjectName }}_{{ .Version }}_SHA256SUMS"
  algorithm: sha256
signs:
  - artifacts: checksum
    args:
      - "--batch"
      - "--local-user"
      - "{{ .Env.GPG_FINGERPRINT }}"
      - "--output"
      - "${signature}"
      - "--detach-sign"
      - "${artifact}"
"#
    .to_string()
}

fn render_terraform_go_mod() -> String {
    format!(
        "module {TERRAFORM_GO_MODULE}\n\ngo 1.26.8\n\nrequire (\n\tgithub.com/hashicorp/terraform-plugin-framework v1.14.1\n\tgithub.com/hashicorp/terraform-plugin-go v0.26.0\n)\n"
    )
}

fn render_terraform_main_go() -> String {
    format!(
        "// Code generated by ou-codegen; DO NOT EDIT.\npackage main\n\nimport (\n\t\"context\"\n\t\"log\"\n\n\t\"github.com/hashicorp/terraform-plugin-framework/providerserver\"\n\t\"{TERRAFORM_GO_MODULE}/{PROVIDER_PACKAGE_DIR}\"\n\t_ \"{TERRAFORM_GO_MODULE}/{PROVIDER_PACKAGE_DIR}/all\"\n)\n\nvar version string = \"dev\"\n\nfunc main() {{\n\topts := providerserver.ServeOpts{{Address: \"registry.terraform.io/oneuptime/oneuptime\"}}\n\tif err := providerserver.Serve(context.Background(), provider.New(version), opts); err != nil {{\n\t\tlog.Fatal(err.Error())\n\t}}\n}}\n"
    )
}

fn render_terraform_makefile() -> String {
    "default: build\n\nbuild:\n\tCGO_ENABLED=0 go build -trimpath -o terraform-provider-oneuptime .\n\ntest:\n\tgo test ./...\n".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openapi::{generate_openapi_spec, OpenApiBuildOptions};
    use serde_json::json;
    use tempfile::tempdir;

    /// Returns the provider-relative file path for a generated resource/data-source Go file.
    fn generated_file_path(file_name: &str) -> String {
        format!("{PROVIDER_PACKAGE_DIR}/{}/{file_name}", shard_of(file_name))
    }

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A spec with one managed model, one telemetry model and the oddities discovery skips.
    fn synthetic_spec() -> serde_json::Value {
        json!({
            "tags": [
                { "name": "NoTable" },
                { "name": "Widget", "x-oneuptime-table": "Widget", "x-former-names": ["Gadget Thing"] },
                { "name": "WidgetLog", "x-oneuptime-table": "WidgetLog", "x-oneuptime-telemetry": true },
                { "name": "Gizmo", "x-oneuptime-table": "Gizmo" }
            ],
            "paths": {
                "/api/broken": "not an operations object",
                "/api/widget/get-list": { "post": { "tags": ["Widget"] } },
                "/api/widget-log": { "post": { "tags": ["WidgetLog"] } },
                "/api/widget-log/count": { "post": { "tags": ["WidgetLog"] } }
            },
            "components": { "schemas": {
                "RecordId": { "type": "string", "format": "uuid", "readOnly": true },
                "Widget": { "properties": {
                    "_id": { "$ref": "#/components/schemas/RecordId" },
                    "seenAt": {
                        "type": "object",
                        "x-oneuptime-type": "DateTime",
                        "properties": {
                            "_type": { "type": "string", "enum": ["DateTime"] },
                            "value": { "type": "string", "format": "date-time" }
                        }
                    },
                    "settings": { "x-oneuptime-type": "JSON" },
                    "name": { "type": "string" },
                    "tags": { "type": ["array", "null"], "items": { "type": "string" } }
                }},
                "WidgetCreateSchema": { "required": ["name"], "properties": {
                    "name": { "type": "string" },
                    "size": {
                        "type": "integer",
                        "x-oneuptime-volatile": true,
                        "x-oneuptime-changes-only-with": "sizeUnit"
                    },
                    "ownerId": { "type": "string", "x-oneuptime-relation": { "tableName": "User" } }
                }},
                "WidgetUpdateSchema": { "properties": {
                    "name": { "type": "string" },
                    "rotatedAt": { "type": "string", "x-oneuptime-server-owned": "shared" },
                    "isVerified": { "type": "boolean", "x-oneuptime-server-owned": "once-true" }
                }},
                "WidgetCreatedSchema": { "properties": {
                    "secretKey": { "type": "string", "x-oneuptime-shown-once": true }
                }},
                "WidgetLog": { "properties": { "time": { "type": "string" } } },
                "GizmoCreateSchema": { "properties": { "label": { "type": "string" } } }
            }}
        })
    }

    #[test]
    fn names_convert_from_any_separator_and_licenses_fall_back_to_apache() {
        assert_eq!(to_snake_case("Status Page-Domain"), "status_page_domain");
        assert_eq!(to_snake_case("  APIKey - Name "), "api_key_name");
        assert_eq!(to_go_pascal("a__b_"), "AB");
        assert_eq!(to_go_pascal("_on_call"), "OnCall");
        assert!(extract_pure_apache2_license("").starts_with("Apache License\nVersion 2.0"));
        assert_eq!(
            extract_pure_apache2_license("EE preamble\n\nApache License\n  text  "),
            "Apache License\n  text\n"
        );
    }

    #[test]
    fn discovery_reads_every_schema_and_skips_what_is_no_model() -> TestResult {
        assert!(discover_terraform_models(&json!({}), &BTreeMap::new())?.is_empty());

        let models = discover_terraform_models(&synthetic_spec(), &BTreeMap::new())?;
        assert_eq!(
            models
                .iter()
                .map(|m| m.tf_name.as_str())
                .collect::<Vec<_>>(),
            ["gizmo", "widget", "widget_log"]
        );
        // Written but never read: a resource without a data source.
        let gizmo = &models[0];
        assert!(gizmo.has_resource && !gizmo.has_data_source);
        assert_eq!(gizmo.api_base_path, "/gizmo");
        let widget = &models[1];
        assert_eq!(widget.api_base_path, "/api/widget");
        assert_eq!(widget.former_name.as_deref(), Some("gadget_thing"));
        assert!(widget.has_resource && widget.has_data_source && !widget.is_telemetry);
        let attr = |name: &str| widget.attributes.iter().find(|a| a.tf_name == name);

        let id = attr("id").ok_or("id")?;
        assert!(id.computed && !id.optional && id.server_owned.as_deref() == Some("always"));
        let name = attr("name").ok_or("name")?;
        assert!(name.required && name.tf_type == "string");
        let size = attr("size").ok_or("size")?;
        assert_eq!(size.tf_type, "number");
        assert!(size.volatile && size.optional);
        assert_eq!(size.changes_only_with.as_deref(), Some("size_unit"));
        assert_eq!(attr("tags").ok_or("tags")?.tf_type, "set_string");
        assert_eq!(attr("seen_at").ok_or("seen_at")?.tf_type, "string");
        assert_eq!(attr("settings").ok_or("settings")?.tf_type, "json");
        assert_eq!(
            attr("owner_id")
                .ok_or("owner_id")?
                .relation_target_table
                .as_deref(),
            Some("User")
        );
        // Only in the Update schema, server-owned on create: an update-only shared field.
        let rotated = attr("rotated_at").ok_or("rotated_at")?;
        assert!(rotated.shared_update_only && rotated.optional);
        // A yes that is asked for stays the configuration's to give.
        let verified = attr("is_verified").ok_or("is_verified")?;
        assert_eq!(verified.server_owned.as_deref(), Some("once-true"));
        assert!(verified.optional && !verified.shared_update_only);
        // Only in the Created schema: shown once, so sensitive and computed.
        let secret = attr("secret_key").ok_or("secret_key")?;
        assert!(secret.shown_once && secret.sensitive && secret.computed);

        let log = &models[2];
        assert!(log.is_telemetry && !log.has_resource && log.has_data_source);
        assert_eq!(log.api_base_path, "/api/widget-log");
        Ok(())
    }

    #[test]
    fn a_small_provider_registers_its_models_and_legacy_aliases() -> TestResult {
        let options = TerraformGenerateOptions::default();
        assert_eq!(options.version, "18.8.0");
        let provider = generate_terraform_provider(&synthetic_spec(), &options)?;
        assert_eq!(
            (provider.resource_count, provider.data_source_count),
            (2, 2)
        );
        assert!(provider.files.contains_key("docs/resources/gizmo.md"));
        assert!(!provider.files.contains_key("docs/data-sources/gizmo.md"));

        let shard = shard_of("resource_widget.go");
        let registrations = provider
            .files
            .get(&format!("{PROVIDER_PACKAGE_DIR}/{shard}/resources.go"))
            .ok_or("resources.go")?;
        assert!(registrations.contains("RegisterShardResource(1, NewWidgetResource)"));
        assert!(registrations.contains("// Legacy alias: oneuptime_gadget_thing"));
        let widget = provider
            .files
            .get(&format!(
                "{PROVIDER_PACKAGE_DIR}/{shard}/resource_widget.go"
            ))
            .ok_or("resource_widget.go")?;
        let verified = widget
            .lines()
            .find(|line| line.contains("Name: \"is_verified\""))
            .ok_or("is_verified")?;
        // A configuration that says nothing of it keeps what the record says.
        assert!(verified.contains("UseStateForUnknown: true"), "{verified}");
        assert!(
            verified.contains("ServerOwned: \"once-true\""),
            "{verified}"
        );
        // A shard with nothing registered is only its package clause.
        let empty = shard_names()
            .into_iter()
            .find(|s| {
                *s != shard_of("resource_widget.go")
                    && *s != shard_of("resource_gizmo.go")
                    && *s != shard_of("data_source_widget.go")
                    && *s != shard_of("data_source_widget_log.go")
            })
            .ok_or("an empty shard")?;
        assert_eq!(
            provider
                .files
                .get(&format!("{PROVIDER_PACKAGE_DIR}/{empty}/resources.go"))
                .map(String::as_str),
            Some(
                format!("// Code generated by ou-codegen; DO NOT EDIT.\npackage {empty}\n")
                    .as_str()
            )
        );
        assert_eq!(
            provider.files.get("LICENSE").map(String::as_str),
            Some(extract_pure_apache2_license("").as_str())
        );
        assert_eq!(provider.file_tree().len(), provider.files.len());

        // Written out, or refused where a file stands in the way.
        let dir = tempfile::tempdir()?;
        provider.write_to_dir(dir.path())?;
        assert!(dir.path().join("docs/resources/widget.md").is_file());
        let blocker = dir.path().join("VERSION");
        let err = provider
            .write_to_dir(&blocker)
            .err()
            .ok_or("expected an error")?;
        assert!(
            matches!(&err, TerraformCodegenError::Io(message) if message.contains("VERSION")),
            "{err}"
        );
        Ok(())
    }

    #[test]
    fn terraform_32_shard_fnv1a_determinism_collision_and_license_stripping() -> TestResult {
        // 1. Exact FNV-1a 32-bit shard parity
        assert_eq!(SHARD_COUNT, 32);
        assert_eq!(shard_names().len(), 32);
        assert_eq!(shard_name(7), "shard07");
        // Standard FNV-1a-32 test vectors: "" -> 0x811c9dc5, "a" -> 0xe40c292c
        assert_eq!(fnv1a32(""), 0x811c_9dc5);
        assert_eq!(fnv1a32("a"), 0xe40c_292c);
        let mon_path = generated_file_path("resource_monitor.go");
        assert!(mon_path.starts_with("internal/provider/shard"));
        assert_eq!(to_snake_case("StatusPageDomain"), "status_page_domain");
        assert_eq!(to_snake_case("HTTPMethod"), "http_method");
        assert_eq!(to_go_pascal("status_page_domain"), "StatusPageDomain");

        // 2. Pure Apache-2.0 LICENSE stripping (drops ee/ preamble)
        let root_lic =
            "OneUptime Enterprise preamble (ee/)\n\nApache License\nVersion 2.0, January 2004\n";
        let pure = extract_pure_apache2_license(root_lic);
        assert!(pure.starts_with("Apache License"));
        assert!(!pure.contains("Enterprise"));

        // 3. Full Schema-IR -> OpenAPI -> 32-shard Terraform provider generation & byte-for-byte determinism
        let spec = generate_openapi_spec(&OpenApiBuildOptions::default())?;
        let discovered = discover_terraform_models(&spec.document, &BTreeMap::new())?;
        assert!(!discovered.is_empty());
        for model in &discovered {
            assert!(
                model.api_base_path.starts_with('/') && !model.api_base_path.starts_with("/api/"),
                "expected normalized path for {}, got {}",
                model.table_name,
                model.api_base_path
            );
        }
        let tf_opts = TerraformGenerateOptions {
            version: "18.8.0".to_string(),
            root_license_text: root_lic.to_string(),
            name_overrides: BTreeMap::new(),
        };
        let tf_a = generate_terraform_provider(&spec.document, &tf_opts)?;
        let tf_b = generate_terraform_provider(&spec.document, &tf_opts)?;
        assert_eq!(tf_a.files, tf_b.files);
        assert!(tf_a.resource_count > 50);
        assert!(tf_a.data_source_count >= tf_a.resource_count);
        check_shard_sizes(&tf_a.shard_sizes)?;

        // Verify all 32 shards blank-imported in internal/provider/all/all.go
        let all_go = tf_a
            .files
            .get("internal/provider/all/all.go")
            .ok_or("missing all.go")?;
        for s in shard_names() {
            assert!(
                all_go.contains(&format!("/{s}\"")),
                "missing shard {s} import"
            );
        }
        let manifest = tf_a
            .files
            .get("terraform-registry-manifest.json")
            .ok_or("missing manifest")?;
        assert!(manifest.contains("\"6.0\""));
        let goreleaser = tf_a
            .files
            .get(".goreleaser.yml")
            .ok_or("missing goreleaser")?;
        assert!(goreleaser.contains("CGO_ENABLED=0"));
        assert!(goreleaser.contains("CommitDate"));
        let version_file = tf_a.files.get("VERSION").ok_or("missing VERSION")?;
        assert!(version_file.starts_with("18.8.0\n"));

        // Write generated provider to temp directory
        let dir = tempdir()?;
        tf_a.write_to_dir(dir.path())?;
        assert!(dir.path().join("internal/provider/all/all.go").is_file());
        assert!(dir.path().join("go.mod").is_file());
        assert!(dir.path().join("main.go").is_file());

        // 4. Shard size guard rejects > 6 MiB
        let mut oversized = BTreeMap::new();
        oversized.insert("shard00".to_string(), MAX_SHARD_BYTES + 1);
        assert!(matches!(
            check_shard_sizes(&oversized),
            Err(TerraformCodegenError::ShardTooLarge { .. })
        ));

        // 5. Resource name collision detection fails loudly!
        let colliding_spec = json!({
            "tags": [
                { "name": "FooBar", "x-oneuptime-table": "FooBar" },
                { "name": "Foo_Bar", "x-oneuptime-table": "Foo_Bar" }
            ],
            "paths": {},
            "components": { "schemas": {} }
        });
        assert!(matches!(
            discover_terraform_models(&colliding_spec, &BTreeMap::new()),
            Err(TerraformCodegenError::NameCollision { .. })
        ));

        // Verify shard_of determinism
        assert_eq!(
            shard_of("resource_incident.go"),
            shard_of("resource_incident.go")
        );
        Ok(())
    }
}
