//! Deterministic Crossplane Upjet v2 provider code generator (`Crossplane/provider-oneuptime`),
//! `config/zz_references.go`, `config/zz_server_owned.go`, pinned `go.mod`, 10-step Upjet
//! build pipeline manifest, and Upjet minor-locked pin checker (`#13757`).

use crate::terraform::{discover_terraform_models, TerraformCodegenError, TERRAFORM_GO_MODULE};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use thiserror::Error;

/// Go module path for the generated Crossplane provider.
pub const CROSSPLANE_GO_MODULE: &str = "github.com/oneuptime/crossplane-provider-oneuptime";

/// Pinned Go toolchain version written into `go.mod`.
pub const CROSSPLANE_GO_VERSION: &str = "1.26.8";

/// Pinned Upjet v2 module path.
pub const UPJET_MODULE: &str = "github.com/crossplane/upjet/v2";

/// Pinned Upjet v2 release version.
pub const UPJET_VERSION: &str = "v2.5.1";

/// Pinned `k8s.io/*` minor-locked replacement version.
pub const K8S_PIN_VERSION: &str = "v0.35.10";

/// Modules that move strictly with Upjet's required minor version.
pub const MOVES_WITH_UPJET: &[&str] = &[
    "github.com/crossplane/crossplane-runtime/v2",
    "sigs.k8s.io/controller-runtime",
    "k8s.io/api",
    "k8s.io/apimachinery",
    "k8s.io/client-go",
];

/// Pinned `tool (...)` block binaries required by the Upjet generation pipeline.
pub const UPJET_PINNED_TOOLS: &[(&str, &str)] = &[
    (
        "github.com/crossplane/crossplane-tools/cmd/angryjet",
        "v0.0.0-20260101000000-000000000001",
    ),
    ("github.com/crossplane/upjet/v2/cmd/scraper", UPJET_VERSION),
    ("golang.org/x/tools/cmd/goimports", "v0.30.0"),
    ("sigs.k8s.io/controller-tools/cmd/controller-gen", "v0.17.2"),
];

/// All 10 deterministic Upjet Go pipeline steps (`CGO_ENABLED=0`, `bin/` prepended to `PATH`).
pub const UPJET_PIPELINE_STEPS: &[(&str, &str)] = &[
    ("tidy-initial", "go mod tidy -e"),
    ("build-tools", "go build -o bin/ tool"),
    ("dump-schema", "go run -trimpath ./cmd/schema config/schema.json"),
    (
        "scrape-docs",
        "bin/scraper -n oneuptime/oneuptime -r <tf_docs_resources> -o config/provider-metadata.yaml",
    ),
    ("generate-apis", "go run -trimpath ./cmd/generator ."),
    (
        "controller-gen",
        "../bin/controller-gen object:headerFile=../hack/boilerplate.go.txt paths=./... crd:allowDangerousTypes=true,crdVersions=v1 output:artifacts:config=../package/crds",
    ),
    (
        "angryjet",
        "../bin/angryjet generate-methodsets --header-file=../hack/boilerplate.go.txt ./...",
    ),
    ("gofmt-config", "gofmt -w config"),
    ("tidy-final", "go mod tidy"),
    (
        "build-provider",
        "go build -trimpath -ldflags \"-X github.com/oneuptime/crossplane-provider-oneuptime/internal/version.Version=v<version>\" -o bin/provider ./cmd/provider",
    ),
];

/// Errors arising during Crossplane provider codegen or pin checking.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum CrossplaneCodegenError {
    /// Upstream Terraform model discovery failed.
    #[error(transparent)]
    Terraform(#[from] TerraformCodegenError),
    /// Filesystem I/O error.
    #[error("I/O error writing Crossplane provider: {0}")]
    Io(String),
}

/// Configuration for generating `Crossplane/provider-oneuptime`.
#[derive(Debug, Clone)]
pub struct CrossplaneGenerateOptions {
    /// Release version string (e.g. `"18.8.0"`).
    pub version: String,
    /// Relative path from Crossplane output dir to generated Terraform provider (`replace` directive).
    pub terraform_provider_rel_path: String,
    /// Optional explicit Terraform name overrides.
    pub name_overrides: BTreeMap<String, String>,
}

impl Default for CrossplaneGenerateOptions {
    fn default() -> Self {
        Self {
            version: "18.8.0".to_string(),
            terraform_provider_rel_path: "../../Terraform/terraform-provider-oneuptime".to_string(),
            name_overrides: BTreeMap::new(),
        }
    }
}

/// Deterministic generated Crossplane provider file tree (`relative_path -> UTF-8 content`).
#[derive(Debug, Clone)]
pub struct GeneratedCrossplaneProvider {
    /// Sorted map of relative file paths to contents.
    pub files: BTreeMap<String, String>,
    /// Number of resources with generated Crossplane references (`zz_references.go`).
    pub reference_resource_count: usize,
    /// Number of resources with server-owned metadata (`zz_server_owned.go`).
    pub server_owned_resource_count: usize,
}

impl GeneratedCrossplaneProvider {
    /// Writes all generated files deterministically to `output_dir`, copying any `static_files_dir`
    /// contents in sorted relative path order first.
    pub fn write_to_dir(
        &self,
        output_dir: &Path,
        static_files_dir: Option<&Path>,
    ) -> Result<(), CrossplaneCodegenError> {
        if let Some(src_root) = static_files_dir {
            if src_root.exists() {
                copy_dir_sorted(src_root, src_root, output_dir)?;
            }
        }
        for (rel, content) in &self.files {
            let full = output_dir.join(rel);
            if let Some(parent) = full.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| CrossplaneCodegenError::Io(e.to_string()))?;
            }
            fs::write(&full, content.as_bytes())
                .map_err(|e| CrossplaneCodegenError::Io(e.to_string()))?;
        }
        Ok(())
    }
}

fn copy_dir_sorted(
    root: &Path,
    current: &Path,
    dst_root: &Path,
) -> Result<(), CrossplaneCodegenError> {
    let mut entries: Vec<_> = fs::read_dir(current)
        .map_err(|e| CrossplaneCodegenError::Io(e.to_string()))?
        .filter_map(Result::ok)
        .collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let path = entry.path();
        if path.is_dir() {
            copy_dir_sorted(root, &path, dst_root)?;
        } else if path.is_file() {
            let rel = path
                .strip_prefix(root)
                .map_err(|e| CrossplaneCodegenError::Io(e.to_string()))?;
            let dst = dst_root.join(rel);
            if let Some(parent) = dst.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| CrossplaneCodegenError::Io(e.to_string()))?;
            }
            fs::copy(&path, &dst).map_err(|e| CrossplaneCodegenError::Io(e.to_string()))?;
        }
    }
    Ok(())
}

/// Generates deterministic Crossplane Upjet v2 source files (`go.mod`, `config/zz_references.go`,
/// `config/zz_server_owned.go`, `VERSION`) directly from an OpenAPI specification.
pub fn generate_crossplane_provider(
    openapi_doc: &serde_json::Value,
    options: &CrossplaneGenerateOptions,
) -> Result<GeneratedCrossplaneProvider, CrossplaneCodegenError> {
    let models = discover_terraform_models(openapi_doc, &options.name_overrides)?;

    // Map managed table_name -> full Terraform resource type (`oneuptime_<tf_name>`)
    let managed_table_to_tf: BTreeMap<String, String> = models
        .iter()
        .filter(|m| m.has_resource)
        .map(|m| (m.table_name.clone(), format!("oneuptime_{}", m.tf_name)))
        .collect();

    let mut references: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    let mut server_owned: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    let mut shared_update_only: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();

    for model in models.iter().filter(|m| m.has_resource) {
        let res_type = format!("oneuptime_{}", model.tf_name);
        for attr in &model.attributes {
            // Settable relation targeting a managed Terraform resource -> Crossplane Ref/Selector
            if attr.optional || attr.required {
                if let Some(ref target_table) = attr.relation_target_table {
                    if let Some(target_tf) = managed_table_to_tf.get(target_table) {
                        references
                            .entry(res_type.clone())
                            .or_default()
                            .insert(attr.tf_name.clone(), target_tf.clone());
                    }
                }
            }
            if let Some(ref mode) = attr.server_owned {
                server_owned
                    .entry(res_type.clone())
                    .or_default()
                    .insert(attr.tf_name.clone(), mode.clone());
            }
            if attr.shared_update_only {
                shared_update_only
                    .entry(res_type.clone())
                    .or_default()
                    .insert(attr.tf_name.clone());
            }
        }
    }

    let mut files = BTreeMap::new();
    files.insert("go.mod".to_string(), render_crossplane_go_mod(options));
    files.insert(
        "config/zz_references.go".to_string(),
        render_zz_references_go(&references),
    );
    files.insert(
        "config/zz_server_owned.go".to_string(),
        render_zz_server_owned_go(&server_owned, &shared_update_only),
    );
    files.insert(
        "VERSION".to_string(),
        format!(
            "{}\n# Written from the root VERSION file.\n",
            options.version
        ),
    );

    Ok(GeneratedCrossplaneProvider {
        files,
        reference_resource_count: references.len(),
        server_owned_resource_count: server_owned.len(),
    })
}

fn render_crossplane_go_mod(options: &CrossplaneGenerateOptions) -> String {
    let mut out = format!(
        "module {CROSSPLANE_GO_MODULE}\n\ngo {CROSSPLANE_GO_VERSION}\n\nrequire (\n\t{UPJET_MODULE} {UPJET_VERSION}\n\t{TERRAFORM_GO_MODULE} v0.0.0\n"
    );
    for &m in MOVES_WITH_UPJET {
        let ver = if m.starts_with("k8s.io/") {
            K8S_PIN_VERSION
        } else {
            "v2.0.0"
        };
        out.push_str(&format!("\t{m} {ver}\n"));
    }
    out.push_str(")\n\ntool (\n");
    for &(tool_pkg, _ver) in UPJET_PINNED_TOOLS {
        out.push_str(&format!("\t{tool_pkg}\n"));
    }
    out.push_str(")\n\nreplace (\n");
    out.push_str(&format!(
        "\t{TERRAFORM_GO_MODULE} => {}\n",
        options.terraform_provider_rel_path
    ));
    for k8s_mod in ["k8s.io/api", "k8s.io/apimachinery", "k8s.io/client-go"] {
        out.push_str(&format!("\t{k8s_mod} => {k8s_mod} {K8S_PIN_VERSION}\n"));
    }
    out.push_str(")\n");
    out
}

fn render_zz_references_go(refs: &BTreeMap<String, BTreeMap<String, String>>) -> String {
    let mut out = String::from(
        "// Code generated by ou-codegen; DO NOT EDIT.\npackage config\n\n// generatedReferences maps Terraform resource types to relation attributes targeting managed resources.\nvar generatedReferences = map[string]map[string]string{\n",
    );
    for (res, fields) in refs {
        out.push_str(&format!("\t\"{res}\": {{\n"));
        for (attr, target) in fields {
            out.push_str(&format!("\t\t\"{attr}\": \"{target}\",\n"));
        }
        out.push_str("\t},\n");
    }
    out.push_str("}\n");
    out
}

fn render_zz_server_owned_go(
    server_owned: &BTreeMap<String, BTreeMap<String, String>>,
    shared_update_only: &BTreeMap<String, BTreeSet<String>>,
) -> String {
    let mut out = String::from(
        "// Code generated by ou-codegen; DO NOT EDIT.\npackage config\n\n// generatedServerOwned maps Terraform resource types to server-owned field modes.\nvar generatedServerOwned = map[string]map[string]string{\n",
    );
    for (res, fields) in server_owned {
        out.push_str(&format!("\t\"{res}\": {{\n"));
        for (attr, mode) in fields {
            out.push_str(&format!("\t\t\"{attr}\": \"{mode}\",\n"));
        }
        out.push_str("\t},\n");
    }
    out.push_str("}\n\n// generatedSharedUpdateOnly lists shared server-owned fields absent from Create schemas.\nvar generatedSharedUpdateOnly = map[string][]string{\n");
    for (res, fields) in shared_update_only {
        out.push_str(&format!("\t\"{res}\": {{\n"));
        for attr in fields {
            out.push_str(&format!("\t\t\"{attr}\",\n"));
        }
        out.push_str("\t},\n");
    }
    out.push_str("}\n");
    out
}

// ============================================================================
// Upjet Minor-Locked Dependency Pin Checker (`ou_codegen::crossplane::pins`)
// ============================================================================

/// Parsed Go semantic version `(major, minor, patch)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct SemVer {
    /// Major version.
    pub major: u64,
    /// Minor version.
    pub minor: u64,
    /// Patch version.
    pub patch: u64,
}

impl SemVer {
    /// Parses a stable `vX.Y.Z` tag (rejecting pre-releases like `-rc.1` or `+incompatible`).
    pub fn parse_stable(raw: &str) -> Option<Self> {
        let trimmed = raw.trim().strip_prefix('v')?;
        if trimmed.contains('-') || trimmed.contains('+') {
            return None;
        }
        let mut parts = trimmed.split('.');
        let major = parts.next()?.parse::<u64>().ok()?;
        let minor = parts.next()?.parse::<u64>().ok()?;
        let patch = parts.next()?.parse::<u64>().ok()?;
        if parts.next().is_some() {
            return None;
        }
        Some(Self {
            major,
            minor,
            patch,
        })
    }

    /// Formats back as `vX.Y.Z`.
    pub fn to_tag(self) -> String {
        format!("v{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// Parses `module -> version` entries from a `go.mod` `require` block.
pub fn parse_go_mod_requires(go_mod_text: &str) -> BTreeMap<String, String> {
    let mut requires = BTreeMap::new();
    let mut in_require = false;
    for raw_line in go_mod_text.lines() {
        let line = raw_line.split("//").next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if line == "require (" {
            in_require = true;
            continue;
        }
        if in_require && line == ")" {
            in_require = false;
            continue;
        }
        if let Some(rest) = line.strip_prefix("require ") {
            let mut parts = rest.split_whitespace();
            if let (Some(m), Some(v)) = (parts.next(), parts.next()) {
                requires.insert(m.to_string(), v.to_string());
            }
            continue;
        }
        if in_require {
            let mut parts = line.split_whitespace();
            if let (Some(m), Some(v)) = (parts.next(), parts.next()) {
                requires.insert(m.to_string(), v.to_string());
            }
        }
    }
    requires
}

/// Selects the newest stable release from `versions`, optionally locking to `(major, minor)`.
pub fn newest_compatible_release(
    versions: &[String],
    locked_major_minor: Option<(u64, u64)>,
) -> Option<String> {
    versions
        .iter()
        .filter_map(|v| SemVer::parse_stable(v))
        .filter(|sv| locked_major_minor.is_none_or(|(maj, min)| sv.major == maj && sv.minor == min))
        .max()
        .map(SemVer::to_tag)
}

/// One outdated Crossplane pin identified by `find_stale_pins`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StalePin {
    /// Go module path.
    pub module: String,
    /// Currently pinned version.
    pub pinned: String,
    /// Newest compatible version allowed by the minor-locked Upjet policy.
    pub newest_compatible: String,
    /// Whether this pin is minor-locked to Upjet's `go.mod`.
    pub minor_locked: bool,
}

/// Evaluates pinned module versions against available upstream releases and Upjet's own `go.mod`:
/// `MOVES_WITH_UPJET` modules (including `k8s.io/*`) advance **patch only** within Upjet's
/// required `(major, minor)`; all other modules advance to their newest stable release.
pub fn find_stale_pins(
    pinned_modules: &BTreeMap<String, String>,
    upjet_go_mod_requires: &BTreeMap<String, String>,
    available_versions: &BTreeMap<String, Vec<String>>,
) -> Vec<StalePin> {
    let mut stale = Vec::new();
    for (module, pinned_str) in pinned_modules {
        let Some(pinned_sv) = SemVer::parse_stable(pinned_str) else {
            continue;
        };
        let Some(avail) = available_versions.get(module) else {
            continue;
        };
        let is_locked =
            MOVES_WITH_UPJET.contains(&module.as_str()) || module.starts_with("k8s.io/");
        let lock_pair = if is_locked {
            upjet_go_mod_requires
                .get(module)
                .and_then(|v| SemVer::parse_stable(v))
                .map(|sv| (sv.major, sv.minor))
                .or(Some((pinned_sv.major, pinned_sv.minor)))
        } else {
            None
        };
        if let Some(newest_str) = newest_compatible_release(avail, lock_pair) {
            if let Some(newest_sv) = SemVer::parse_stable(&newest_str) {
                if newest_sv > pinned_sv {
                    stale.push(StalePin {
                        module: module.clone(),
                        pinned: pinned_str.clone(),
                        newest_compatible: newest_str,
                        minor_locked: is_locked,
                    });
                }
            }
        }
    }
    stale
}

/// Renders a Markdown summary table for stale Crossplane pins (zero timestamps for determinism).
pub fn render_stale_pins_markdown(stale: &[StalePin]) -> String {
    if stale.is_empty() {
        return "All Crossplane provider dependency pins are up to date.\n".to_string();
    }
    let mut md = String::from(
        "| Module | Pinned | Newest Compatible | Policy |\n| --- | --- | --- | --- |\n",
    );
    for item in stale {
        let policy = if item.minor_locked {
            "minor-locked to Upjet"
        } else {
            "latest stable"
        };
        md.push_str(&format!(
            "| `{}` | `{}` | `{}` | {} |\n",
            item.module, item.pinned, item.newest_compatible, policy
        ));
    }
    md
}
