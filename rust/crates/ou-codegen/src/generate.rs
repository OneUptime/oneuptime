//! `oneuptime generate <target> [--out <dir>] [--check]`.
//!
//! Every target is generated in memory, deterministically, from ou-schema-ir and the repository's
//! `VERSION` (and, for the providers, `LICENSE` and the Crossplane provider's static files). It
//! is then written out, or with `--check` compared byte for byte with what the directory holds:
//! the command fails naming the first file that differs, so CI can tell a committed output that
//! a model change left behind.

use crate::crossplane::{
    generate_crossplane_provider, CrossplaneCodegenError, CrossplaneGenerateOptions,
};
use crate::files::{FilesError, GeneratedFiles, Staleness};
use crate::mcp::generate_mcp_tool_schemas;
use crate::openapi::{generate_openapi_spec, OpenApiBuildOptions, OpenApiError, OpenApiVersion};
use crate::terraform::{
    generate_terraform_provider, TerraformCodegenError, TerraformGenerateOptions,
};
use crate::ts_sdk::{generate_ts_sdk_from_schema_ir, TsSdkError};
use crate::ui_models::generate_ui_models_from_schema_ir;
use clap::{Args, ValueEnum};
use ou_schema_ir::{
    validate_compiled_schema, validate_document_or_err, SchemaIrDocument, SchemaIrError,
    DEFAULT_SCHEMA_IR_REL_PATH, DEFAULT_UNPACKED_SCHEMA_IR_REL_DIR, SCHEMA_IR_SHA256,
};
use std::fs;
use std::path::{Path, PathBuf};
use thiserror::Error;

/// The server the generated `openapi.json` names (its paths are relative to `/api`, e.g. `/monitor`).
pub const OPENAPI_FILE_SERVER_URL: &str = "https://oneuptime.com/api";

/// The OpenAPI spec file `generate openapi` writes.
pub const OPENAPI_FILE: &str = "openapi.json";

/// Where the Crossplane provider's hand-written files live, relative to the repository root.
pub const CROSSPLANE_STATIC_FILES: &str = "Scripts/CrossplaneProvider/StaticFiles";

/// What `oneuptime generate` can generate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, ValueEnum)]
pub enum GenerateTarget {
    /// The OpenAPI 3.1 spec (`openapi.json`, at the repository root).
    Openapi,
    /// The Terraform provider (`Terraform/terraform-provider-oneuptime`).
    Terraform,
    /// The Crossplane provider (`Crossplane/provider-oneuptime`).
    Crossplane,
    /// The MCP server's tool schemas (`mcp-tools.json`, at the repository root).
    Mcp,
    /// The TypeScript SDK's generated sources (`packages/SDK/src/generated`).
    TsSdk,
    /// Zero-TypeORM, zero-decorator descriptor-backed TypeScript UI models for all PG & CH tables.
    UiModels,
    /// Validate the canonical Schema IR (`rust/schema-ir/schema-ir.json.gz`) and compiled registry.
    SchemaValidate,
    /// Unpack `rust/schema-ir/schema-ir.json.gz` into editable per-model JSON files.
    SchemaUnpack,
    /// Pack editable per-model JSON files back into deterministic `rust/schema-ir/schema-ir.json.gz`.
    SchemaPack,
    /// Every target, each in its place under the repository root (or `--out`).
    All,
}

impl GenerateTarget {
    /// Every single target, in the order `all` runs them.
    pub const EACH: [GenerateTarget; 5] = [
        GenerateTarget::Openapi,
        GenerateTarget::Terraform,
        GenerateTarget::Crossplane,
        GenerateTarget::Mcp,
        GenerateTarget::TsSdk,
    ];

    /// The target's name on the command line.
    pub fn name(self) -> &'static str {
        match self {
            Self::Openapi => "openapi",
            Self::Terraform => "terraform",
            Self::Crossplane => "crossplane",
            Self::Mcp => "mcp",
            Self::TsSdk => "ts-sdk",
            Self::UiModels => "ui-models",
            Self::SchemaValidate => "schema-validate",
            Self::SchemaUnpack => "schema-unpack",
            Self::SchemaPack => "schema-pack",
            Self::All => "all",
        }
    }

    /// Where the target's output lives, relative to the repository root (`""` for the root).
    pub fn default_location(self) -> &'static str {
        match self {
            Self::Terraform => "Terraform/terraform-provider-oneuptime",
            Self::Crossplane => "Crossplane/provider-oneuptime",
            Self::TsSdk => "packages/SDK",
            Self::UiModels => "packages/Common/Models",
            Self::SchemaValidate | Self::SchemaPack => DEFAULT_SCHEMA_IR_REL_PATH,
            Self::SchemaUnpack => DEFAULT_UNPACKED_SCHEMA_IR_REL_DIR,
            Self::Openapi | Self::Mcp | Self::All => "",
        }
    }

    /// Why the repository does not commit the target's output, so `generate all --check` skips
    /// it; `None` for a target whose output is committed (and so checked).
    pub fn not_committed_because(self) -> Option<&'static str> {
        match self {
            Self::Openapi => Some("openapi.json is not committed (.gitignore lists it; the App builds its own spec)"),
            Self::Terraform => Some("Terraform/terraform-provider-oneuptime is not committed (.gitignore lists it; the release builds it)"),
            Self::Crossplane => Some("Crossplane/provider-oneuptime is not committed (.gitignore lists it; the release builds it)"),
            Self::Mcp => Some("mcp-tools.json is not committed (.gitignore lists it; ou-mcp builds the same catalog when it starts)"),
            Self::TsSdk
            | Self::UiModels
            | Self::SchemaValidate
            | Self::SchemaUnpack
            | Self::SchemaPack
            | Self::All => None,
        }
    }
}

/// The arguments of `oneuptime generate`.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct GenerateArgs {
    /// What to generate.
    #[arg(value_enum)]
    pub target: GenerateTarget,
    /// Input path for `schema-validate`, `schema-unpack`, or `schema-pack`.
    #[arg(long)]
    pub input: Option<PathBuf>,
    /// Where to write it, or with --check what to compare with. Defaults to the target's place in
    /// the repository; for `all`, the repository root, each target in its place under it.
    #[arg(long)]
    pub out: Option<PathBuf>,
    /// Generate in memory and fail, naming the first file that differs, if the output there is not
    /// exactly what the generator writes now. With `all`, checks the targets whose output the
    /// repository commits and says why it skips the others.
    #[arg(long)]
    pub check: bool,
    /// The repository root (the directory holding `VERSION`); found from the current directory
    /// when not given.
    #[arg(long)]
    pub repo_root: Option<PathBuf>,
}

/// Why `oneuptime generate` failed.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum GenerateError {
    /// No directory at or above the current one holds `VERSION` and `rust/Cargo.toml`.
    #[error("could not find the repository root (a directory holding VERSION and rust/Cargo.toml) at or above {0}; pass --repo-root")]
    RepoRootNotFound(String),
    /// A file the generator reads could not be read.
    #[error("could not read {path}: {message}")]
    Read {
        /// The file.
        path: String,
        /// The operating system's reason.
        message: String,
    },
    /// The `VERSION` file is empty.
    #[error("{0} is empty: it should hold the release version")]
    EmptyVersion(String),
    /// The OpenAPI spec could not be built.
    #[error(transparent)]
    OpenApi(#[from] OpenApiError),
    /// The Terraform provider could not be generated.
    #[error(transparent)]
    Terraform(#[from] TerraformCodegenError),
    /// The Crossplane provider could not be generated.
    #[error(transparent)]
    Crossplane(#[from] CrossplaneCodegenError),
    /// The TypeScript SDK could not be generated.
    #[error(transparent)]
    TsSdk(#[from] TsSdkError),
    /// A Schema IR read, validation, unpack, or pack operation failed.
    #[error("{0}")]
    SchemaIr(String),
    /// The Schema IR file on disk does not match the compiled `ou-schema-ir` crate.
    #[error("schema IR on disk (sha256={file_sha256}) does not match compiled ou-schema-ir (sha256={compiled_sha256}); rebuild ou-schema-ir after editing rust/schema-ir/schema-ir.json.gz")]
    CompiledSchemaMismatch {
        /// SHA-256 of the file on disk.
        file_sha256: String,
        /// SHA-256 compiled into `ou-schema-ir`.
        compiled_sha256: String,
    },
    /// Generated output could not be read, written or compared.
    #[error(transparent)]
    Files(#[from] FilesError),
    /// `--check` found the output in `directory` is not what the generator writes now.
    #[error("{target} output in {directory} is stale: {staleness}. Regenerate it with `cargo run -p oneuptime -- generate {target}` (from rust/) and commit the result.")]
    Stale {
        /// The target checked.
        target: &'static str,
        /// The directory checked.
        directory: String,
        /// The first difference, in path order.
        staleness: Staleness,
    },
}

impl From<SchemaIrError> for GenerateError {
    fn from(err: SchemaIrError) -> Self {
        Self::SchemaIr(err.to_string())
    }
}

/// What every target is generated from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GenerateContext {
    /// The repository root.
    pub repo_root: PathBuf,
    /// The release version (`VERSION`), written into the OpenAPI spec and the providers.
    pub version: String,
    /// The root `LICENSE`, from which the providers' pure Apache-2.0 `LICENSE` is cut.
    pub license: String,
}

impl GenerateContext {
    /// Reads `VERSION` (required) and `LICENSE` (optional) from `repo_root`.
    pub fn load(repo_root: &Path) -> Result<Self, GenerateError> {
        let version_path = repo_root.join("VERSION");
        let version = read_text(&version_path)?.trim().to_string();
        if version.is_empty() {
            return Err(GenerateError::EmptyVersion(
                version_path.display().to_string(),
            ));
        }
        let license_path = repo_root.join("LICENSE");
        let license = if license_path.is_file() {
            read_text(&license_path)?
        } else {
            String::new()
        };
        Ok(Self {
            repo_root: repo_root.to_path_buf(),
            version,
            license,
        })
    }
}

/// Wraps an I/O error reading `path` (for `map_err`).
fn read_error(path: &Path) -> impl FnOnce(std::io::Error) -> GenerateError + '_ {
    move |error| GenerateError::Read {
        path: path.display().to_string(),
        message: error.to_string(),
    }
}

fn read_text(path: &Path) -> Result<String, GenerateError> {
    fs::read_to_string(path).map_err(read_error(path))
}

/// The nearest directory at or above `start` that holds `VERSION` and `rust/Cargo.toml`.
pub fn find_repo_root(start: &Path) -> Option<PathBuf> {
    start
        .ancestors()
        .find(|dir| dir.join("VERSION").is_file() && dir.join("rust/Cargo.toml").is_file())
        .map(Path::to_path_buf)
}

/// `value` pretty-printed (two-space indents, keys sorted), with a final newline.
pub fn pretty_json(value: &serde_json::Value) -> String {
    format!("{value:#}\n")
}

/// Generates one target in memory, its paths relative to the target's own directory (for `all`,
/// relative to the repository root, each target under its default location).
pub fn generate_target(
    target: GenerateTarget,
    context: &GenerateContext,
) -> Result<GeneratedFiles, GenerateError> {
    let openapi = || {
        generate_openapi_spec(&OpenApiBuildOptions {
            version: OpenApiVersion::V3_0,
            api_version: context.version.clone(),
            server_url: OPENAPI_FILE_SERVER_URL.to_string(),
            groups: None,
        })
    };
    match target {
        GenerateTarget::Openapi => {
            let mut files = GeneratedFiles::new();
            files.insert(OPENAPI_FILE, pretty_json(&openapi()?.document));
            Ok(files)
        }
        GenerateTarget::Terraform => {
            let options = TerraformGenerateOptions {
                version: context.version.clone(),
                root_license_text: context.license.clone(),
                ..TerraformGenerateOptions::default()
            };
            Ok(generate_terraform_provider(&openapi()?.document, &options)?.file_tree())
        }
        GenerateTarget::Crossplane => {
            let options = CrossplaneGenerateOptions {
                version: context.version.clone(),
                ..CrossplaneGenerateOptions::default()
            };
            let provider = generate_crossplane_provider(&openapi()?.document, &options)?;
            // The hand-written files, then the generated ones over them.
            Ok(provider.file_tree(Some(&context.repo_root.join(CROSSPLANE_STATIC_FILES)))?)
        }
        GenerateTarget::Mcp => Ok(generate_mcp_tool_schemas()),
        GenerateTarget::TsSdk => Ok(generate_ts_sdk_from_schema_ir()?),
        GenerateTarget::UiModels => Ok(generate_ui_models_from_schema_ir()?),
        GenerateTarget::SchemaValidate
        | GenerateTarget::SchemaUnpack
        | GenerateTarget::SchemaPack => Err(GenerateError::SchemaIr(format!(
            "`{}` operates directly on Schema IR files via `run_generate_in` rather than returning a generated file tree",
            target.name()
        ))),
        GenerateTarget::All => {
            let mut files = GeneratedFiles::new();
            for each in GenerateTarget::EACH {
                files.extend_under(each.default_location(), generate_target(each, context)?);
            }
            Ok(files)
        }
    }
}

fn run_schema_validate(
    repo_root: &Path,
    input: Option<PathBuf>,
    check_compiled: bool,
) -> Result<String, GenerateError> {
    validate_compiled_schema().map_err(|issues| {
        let details = issues
            .iter()
            .map(|i| format!("  - {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        GenerateError::SchemaIr(format!(
            "compiled ou-schema-ir failed validation:\n{details}"
        ))
    })?;

    let is_default_path = input.is_none();
    let ir_path = input.unwrap_or_else(|| repo_root.join(DEFAULT_SCHEMA_IR_REL_PATH));
    let doc = SchemaIrDocument::from_path(&ir_path)?;
    let report = validate_document_or_err(&doc)?;

    if (check_compiled || is_default_path) && !report.matches_compiled_schema {
        return Err(GenerateError::CompiledSchemaMismatch {
            file_sha256: report.sha256,
            compiled_sha256: SCHEMA_IR_SHA256.to_string(),
        });
    }

    let sync_note = if report.matches_compiled_schema {
        "matches compiled ou-schema-ir"
    } else {
        "standalone document (differs from compiled ou-schema-ir)"
    };
    Ok(format!(
        "schema-validate: {} is valid ({} Postgres, {} ClickHouse [{} exported], sha256={}, {sync_note})",
        ir_path.display(),
        report.postgres_tables,
        report.clickhouse_tables,
        report.clickhouse_exported_tables,
        &report.sha256[..12],
    ))
}

fn run_schema_unpack(
    repo_root: &Path,
    input: Option<PathBuf>,
    out: Option<PathBuf>,
) -> Result<String, GenerateError> {
    let ir_path = input.unwrap_or_else(|| repo_root.join(DEFAULT_SCHEMA_IR_REL_PATH));
    let out_dir = out.unwrap_or_else(|| repo_root.join(DEFAULT_UNPACKED_SCHEMA_IR_REL_DIR));
    let doc = SchemaIrDocument::from_path(&ir_path)?;
    validate_document_or_err(&doc)?;
    let summary = doc.unpack_to_directory(&out_dir)?;
    Ok(format!(
        "schema-unpack: unpacked {} Postgres and {} ClickHouse models to {} (sha256={})",
        summary.postgres_files,
        summary.clickhouse_files,
        out_dir.display(),
        &summary.sha256[..12],
    ))
}

fn run_schema_pack(
    repo_root: &Path,
    input: Option<PathBuf>,
    out: Option<PathBuf>,
    check: bool,
) -> Result<String, GenerateError> {
    let in_dir = input.unwrap_or_else(|| repo_root.join(DEFAULT_UNPACKED_SCHEMA_IR_REL_DIR));
    let out_path = out.unwrap_or_else(|| repo_root.join(DEFAULT_SCHEMA_IR_REL_PATH));
    let doc = SchemaIrDocument::pack_from_directory(&in_dir)?;
    let report = validate_document_or_err(&doc)?;

    if check {
        if !out_path.is_file() {
            return Err(GenerateError::Stale {
                target: "schema-pack",
                directory: out_path.display().to_string(),
                staleness: Staleness::Missing(out_path.display().to_string()),
            });
        }
        let existing = SchemaIrDocument::from_path(&out_path)?;
        if existing != doc {
            return Err(GenerateError::Stale {
                target: "schema-pack",
                directory: out_path.display().to_string(),
                staleness: Staleness::Differs(out_path.display().to_string()),
            });
        }
        return Ok(format!(
            "schema-pack: {} is up to date ({} Postgres, {} ClickHouse, sha256={})",
            out_path.display(),
            report.postgres_tables,
            report.clickhouse_tables,
            &report.sha256[..12],
        ));
    }

    doc.write_to_path(&out_path)?;
    Ok(format!(
        "schema-pack: packed {} Postgres and {} ClickHouse models to {} (sha256={})",
        report.postgres_tables,
        report.clickhouse_tables,
        out_path.display(),
        &report.sha256[..12],
    ))
}

/// Generates `target` and writes it to `directory`, or with `check` compares it with what
/// `directory` holds. Returns the line to print.
pub fn generate_into(
    target: GenerateTarget,
    context: &GenerateContext,
    directory: &Path,
    check: bool,
) -> Result<String, GenerateError> {
    let files = generate_target(target, context)?;
    if check {
        return match files.check_against(directory)? {
            None => Ok(format!(
                "{}: the {} generated files in {} are up to date",
                target.name(),
                files.len(),
                directory.display()
            )),
            Some(staleness) => Err(GenerateError::Stale {
                target: target.name(),
                directory: directory.display().to_string(),
                staleness,
            }),
        };
    }
    let summary = files.write_to(directory)?;
    Ok(format!(
        "{}: wrote {} files to {} ({} already up to date, {} removed)",
        target.name(),
        summary.written,
        directory.display(),
        summary.unchanged,
        summary.removed
    ))
}

/// Runs `oneuptime generate` as `args` asks, relative paths read from `cwd`. Returns what to print.
pub fn run_generate_in(args: &GenerateArgs, cwd: &Path) -> Result<String, GenerateError> {
    let repo_root = match &args.repo_root {
        Some(root) => cwd.join(root),
        None => find_repo_root(cwd)
            .ok_or_else(|| GenerateError::RepoRootNotFound(cwd.display().to_string()))?,
    };
    let input = args.input.as_ref().map(|p| cwd.join(p));
    let out = args.out.as_ref().map(|out| cwd.join(out));

    match args.target {
        GenerateTarget::SchemaValidate => {
            return run_schema_validate(&repo_root, input.or(out), args.check);
        }
        GenerateTarget::SchemaUnpack => {
            return run_schema_unpack(&repo_root, input, out);
        }
        GenerateTarget::SchemaPack => {
            return run_schema_pack(&repo_root, input, out, args.check);
        }
        _ => {}
    }

    let context = GenerateContext::load(&repo_root)?;

    if args.target != GenerateTarget::All {
        let directory = out.unwrap_or_else(|| repo_root.join(args.target.default_location()));
        return generate_into(args.target, &context, &directory, args.check);
    }

    validate_compiled_schema().map_err(|issues| {
        let details = issues
            .iter()
            .map(|i| format!("  - {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        GenerateError::SchemaIr(format!(
            "compiled ou-schema-ir failed validation:\n{details}"
        ))
    })?;

    let root = out.unwrap_or_else(|| repo_root.clone());
    let mut lines = Vec::new();
    for target in GenerateTarget::EACH {
        let directory = root.join(target.default_location());
        match target.not_committed_because() {
            Some(reason) if args.check => {
                lines.push(format!("{}: skipped, {reason}", target.name()));
            }
            _ => lines.push(generate_into(target, &context, &directory, args.check)?),
        }
    }
    Ok(lines.join("\n"))
}

/// Runs `oneuptime generate` as `args` asks, from the process's current directory.
pub fn run_generate(args: &GenerateArgs) -> Result<String, GenerateError> {
    let cwd = std::env::current_dir().map_err(read_error(Path::new(".")))?;
    run_generate_in(args, &cwd)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::MCP_TOOLS_FILE;
    use clap::Parser;
    use std::collections::BTreeSet;
    use std::path::PathBuf;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[derive(Debug, Parser)]
    struct Cli {
        #[command(flatten)]
        args: GenerateArgs,
    }

    /// A repository root in a temporary directory: `VERSION`, `rust/Cargo.toml`, no `LICENSE`.
    fn fake_repo() -> Result<tempfile::TempDir, Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        fs::write(root.path().join("VERSION"), "9.9.9\n")?;
        fs::create_dir_all(root.path().join("rust"))?;
        fs::write(root.path().join("rust/Cargo.toml"), "[workspace]\n")?;
        Ok(root)
    }

    fn args(target: GenerateTarget, out: Option<&str>, check: bool) -> GenerateArgs {
        GenerateArgs {
            target,
            input: None,
            out: out.map(PathBuf::from),
            check,
            repo_root: None,
        }
    }

    /// The files `generate ts-sdk` writes: one for each public model, the public index, and the
    /// UI-used internal/admin models with their own `InternalModels/Index.ts`.
    fn sdk_file_count() -> usize {
        let any = |lists: [&[&str]; 4]| lists.iter().any(|list| !list.is_empty());
        let pg = ou_schema_ir::PG_TABLES.iter().filter(|t| {
            any([
                t.create_permissions(),
                t.read_permissions(),
                t.update_permissions(),
                t.delete_permissions(),
            ])
        });
        let ch = ou_schema_ir::CH_TABLES.iter().filter(|t| {
            any([
                t.create_permissions(),
                t.read_permissions(),
                t.update_permissions(),
                t.delete_permissions(),
            ])
        });
        pg.count() + ch.count() + 1 + crate::ts_sdk::UI_INTERNAL_DATABASE_MODELS.len() + 1
    }

    #[test]
    fn targets_parse_from_the_command_line_and_name_their_place() -> TestResult {
        let cli = Cli::try_parse_from(["generate", "ts-sdk", "--out", "sdk", "--check"])?;
        assert_eq!(cli.args.target, GenerateTarget::TsSdk);
        assert_eq!(cli.args.out, Some(PathBuf::from("sdk")));
        assert!(cli.args.check);
        assert!(Cli::try_parse_from(["generate", "everything"]).is_err());

        let expected = [
            (GenerateTarget::Openapi, "openapi", "", true),
            (
                GenerateTarget::Terraform,
                "terraform",
                "Terraform/terraform-provider-oneuptime",
                true,
            ),
            (
                GenerateTarget::Crossplane,
                "crossplane",
                "Crossplane/provider-oneuptime",
                true,
            ),
            (GenerateTarget::Mcp, "mcp", "", true),
            (GenerateTarget::TsSdk, "ts-sdk", "packages/SDK", false),
            (
                GenerateTarget::UiModels,
                "ui-models",
                "packages/Common/Models",
                false,
            ),
            (
                GenerateTarget::SchemaValidate,
                "schema-validate",
                DEFAULT_SCHEMA_IR_REL_PATH,
                false,
            ),
            (
                GenerateTarget::SchemaUnpack,
                "schema-unpack",
                DEFAULT_UNPACKED_SCHEMA_IR_REL_DIR,
                false,
            ),
            (
                GenerateTarget::SchemaPack,
                "schema-pack",
                DEFAULT_SCHEMA_IR_REL_PATH,
                false,
            ),
            (GenerateTarget::All, "all", "", false),
        ];
        for (target, name, location, skipped_by_all_check) in expected {
            assert_eq!(target.name(), name);
            assert_eq!(target.default_location(), location);
            assert_eq!(
                target.not_committed_because().is_some(),
                skipped_by_all_check,
                "{name}"
            );
            let parsed = Cli::try_parse_from(["generate", name])?;
            assert_eq!(parsed.args.target, target);
        }
        assert!(!GenerateTarget::EACH.contains(&GenerateTarget::All));
        Ok(())
    }

    /// `generate all --check` skips a target because the repository does not commit its output,
    /// which the reason it gives puts down to `.gitignore`: the repository's lists each skipped
    /// target's output, and not the SDK's, which it commits and so checks.
    #[test]
    fn all_check_skips_the_targets_whose_output_gitignore_lists() -> TestResult {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let gitignore = fs::read_to_string(root.join(".gitignore"))?;
        let listed: BTreeSet<&str> = gitignore.lines().map(str::trim).collect();
        for target in GenerateTarget::EACH {
            let output = match target {
                GenerateTarget::Openapi => OPENAPI_FILE.to_string(),
                GenerateTarget::Mcp => MCP_TOOLS_FILE.to_string(),
                _ => format!("{}/**", target.default_location()),
            };
            assert_eq!(
                listed.contains(output.as_str()),
                target.not_committed_because().is_some(),
                "{}: {output}",
                target.name()
            );
        }
        Ok(())
    }

    #[test]
    fn the_context_needs_a_version_and_reads_a_license_when_there_is_one() -> TestResult {
        let root = tempfile::tempdir()?;
        assert!(matches!(
            GenerateContext::load(root.path()),
            Err(GenerateError::Read { ref path, .. }) if path.ends_with("VERSION")
        ));
        fs::write(root.path().join("VERSION"), " \n")?;
        let empty = GenerateContext::load(root.path());
        assert!(matches!(empty, Err(GenerateError::EmptyVersion(_))));
        assert!(empty
            .err()
            .map(|e| e.to_string())
            .is_some_and(|m| m.contains("should hold the release version")));

        fs::write(root.path().join("VERSION"), "1.2.3\n")?;
        let context = GenerateContext::load(root.path())?;
        assert_eq!(context.version, "1.2.3");
        assert_eq!(context.license, "");
        fs::write(root.path().join("LICENSE"), "Apache License\n")?;
        assert_eq!(
            GenerateContext::load(root.path())?.license,
            "Apache License\n"
        );
        Ok(())
    }

    #[test]
    fn the_repository_root_is_found_from_any_directory_below_it() -> TestResult {
        let repo = fake_repo()?;
        let deep = repo.path().join("packages/SDK/src");
        fs::create_dir_all(&deep)?;
        assert_eq!(find_repo_root(&deep), Some(repo.path().to_path_buf()));

        let elsewhere = tempfile::tempdir()?;
        assert_eq!(find_repo_root(elsewhere.path()), None);
        let err = run_generate_in(&args(GenerateTarget::Mcp, None, false), elsewhere.path())
            .err()
            .ok_or("expected an error")?;
        assert!(matches!(err, GenerateError::RepoRootNotFound(_)));
        assert!(err.to_string().contains("--repo-root"));

        // An explicit root, relative to the current directory.
        let explicit = GenerateArgs {
            repo_root: Some(PathBuf::from("..")),
            ..args(GenerateTarget::Mcp, Some("tools"), false)
        };
        let summary = run_generate_in(&explicit, &repo.path().join("rust"))?;
        assert!(summary.starts_with("mcp: wrote 1 files to "), "{summary}");
        assert!(repo.path().join("rust/tools/mcp-tools.json").is_file());
        Ok(())
    }

    #[test]
    fn check_names_the_first_stale_file_and_write_brings_it_back() -> TestResult {
        let repo = fake_repo()?;
        let cwd = repo.path();
        let sdk = cwd.join("packages/SDK");
        let incident = sdk.join("src/generated/DatabaseModels/Incident.ts");

        // Nothing written yet: the first file is missing.
        let missing = run_generate_in(&args(GenerateTarget::TsSdk, None, true), cwd)
            .err()
            .ok_or("expected stale output")?;
        assert!(matches!(
            missing,
            GenerateError::Stale {
                target: "ts-sdk",
                staleness: Staleness::Missing(_),
                ..
            }
        ));

        let written = run_generate_in(&args(GenerateTarget::TsSdk, None, false), cwd)?;
        assert!(written.starts_with("ts-sdk: wrote "), "{written}");
        assert!(incident.is_file());
        let fresh = run_generate_in(&args(GenerateTarget::TsSdk, None, true), cwd)?;
        assert!(fresh.contains("are up to date"), "{fresh}");

        // A hand edit is named, with how to fix it.
        fs::write(&incident, "export {};\n")?;
        let edited = run_generate_in(&args(GenerateTarget::TsSdk, None, true), cwd)
            .err()
            .ok_or("expected stale output")?;
        let message = edited.to_string();
        assert!(
            message.contains("src/generated/DatabaseModels/Incident.ts differs"),
            "{message}"
        );
        assert!(message.contains("generate ts-sdk"), "{message}");

        // A file the models no longer produce is stale too, and writing removes it.
        let extra = sdk.join("src/generated/DatabaseModels/Retired.ts");
        fs::write(&extra, "export {};\n")?;
        let rewritten = run_generate_in(&args(GenerateTarget::TsSdk, None, false), cwd)?;
        assert!(
            rewritten.contains(&format!(
                "({} already up to date, 1 removed)",
                sdk_file_count() - 1
            )),
            "{rewritten}"
        );
        assert!(!extra.exists());

        // `all --check` checks what the repository commits and says why it skips the rest.
        let all = run_generate_in(&args(GenerateTarget::All, None, true), cwd)?;
        let lines: Vec<&str> = all.lines().collect();
        assert_eq!(lines.len(), 5);
        for (line, target) in lines
            .iter()
            .zip(["openapi", "terraform", "crossplane", "mcp"])
        {
            assert!(line.starts_with(&format!("{target}: skipped, ")), "{line}");
        }
        assert!(
            lines[4].starts_with(&format!(
                "ts-sdk: the {} generated files in ",
                sdk_file_count()
            )),
            "{}",
            lines[4]
        );
        Ok(())
    }

    #[test]
    fn all_writes_each_target_in_its_place_as_the_combined_tree_lays_it_out() -> TestResult {
        let repo = fake_repo()?;
        let summary = run_generate_in(&args(GenerateTarget::All, Some("out"), false), repo.path())?;
        let names: Vec<&str> = summary
            .lines()
            .filter_map(|line| line.split(':').next())
            .collect();
        assert_eq!(
            names,
            ["openapi", "terraform", "crossplane", "mcp", "ts-sdk"]
        );

        let out = repo.path().join("out");
        for file in [
            "openapi.json",
            "Terraform/terraform-provider-oneuptime/go.mod",
            "Crossplane/provider-oneuptime/go.mod",
            "mcp-tools.json",
            "packages/SDK/src/generated/Index.ts",
        ] {
            assert!(out.join(file).is_file(), "{file}");
        }
        let openapi: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(out.join(OPENAPI_FILE))?)?;
        assert_eq!(openapi["info"]["version"], "9.9.9");
        assert_eq!(openapi["servers"][0]["url"], OPENAPI_FILE_SERVER_URL);

        let context = GenerateContext::load(repo.path())?;
        let combined = generate_target(GenerateTarget::All, &context)?;
        assert_eq!(combined.check_against(&out)?, None);
        Ok(())
    }

    #[test]
    fn run_generate_finds_the_repository_from_the_current_directory() -> TestResult {
        let out = tempfile::tempdir()?;
        let summary = run_generate(&GenerateArgs {
            out: Some(out.path().to_path_buf()),
            ..args(GenerateTarget::Mcp, None, false)
        })?;
        assert!(summary.starts_with("mcp: wrote 1 files"), "{summary}");
        let tools: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(out.path().join("mcp-tools.json"))?)?;
        assert!(tools["tools"].as_array().is_some_and(|t| !t.is_empty()));
        Ok(())
    }

    #[test]
    fn json_is_written_as_serde_json_pretty_prints_it() -> TestResult {
        let value = serde_json::json!({ "b": [1, { "c": null }], "a": "x\"y" });
        assert_eq!(
            pretty_json(&value),
            serde_json::to_string_pretty(&value)? + "\n"
        );
        Ok(())
    }

    #[test]
    fn schema_validate_unpack_and_pack_round_trip_canonical_schema_ir() -> TestResult {
        let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let validated = run_generate_in(
            &GenerateArgs {
                target: GenerateTarget::SchemaValidate,
                input: None,
                out: None,
                check: true,
                repo_root: Some(repo_root.clone()),
            },
            &repo_root,
        )?;
        assert!(validated.contains("is valid"), "{validated}");
        assert!(
            validated.contains("matches compiled ou-schema-ir"),
            "{validated}"
        );

        let tmp = tempfile::tempdir()?;
        let unpacked_dir = tmp.path().join("unpacked");
        let unpacked = run_generate_in(
            &GenerateArgs {
                target: GenerateTarget::SchemaUnpack,
                input: None,
                out: Some(unpacked_dir.clone()),
                check: false,
                repo_root: Some(repo_root.clone()),
            },
            &repo_root,
        )?;
        assert!(
            unpacked.starts_with("schema-unpack: unpacked "),
            "{unpacked}"
        );
        assert!(unpacked_dir.join("postgres/Incident.json").is_file());
        assert!(unpacked_dir.join("clickhouse/Log.json").is_file());

        let repacked_gz = tmp.path().join("schema-ir.json.gz");
        // Check before packing reports missing file.
        let missing = run_generate_in(
            &GenerateArgs {
                target: GenerateTarget::SchemaPack,
                input: Some(unpacked_dir.clone()),
                out: Some(repacked_gz.clone()),
                check: true,
                repo_root: Some(repo_root.clone()),
            },
            &repo_root,
        );
        assert!(matches!(
            missing,
            Err(GenerateError::Stale {
                target: "schema-pack",
                staleness: Staleness::Missing(_),
                ..
            })
        ));

        // Pack into gzip and verify `--check` succeeds.
        let packed = run_generate_in(
            &GenerateArgs {
                target: GenerateTarget::SchemaPack,
                input: Some(unpacked_dir.clone()),
                out: Some(repacked_gz.clone()),
                check: false,
                repo_root: Some(repo_root.clone()),
            },
            &repo_root,
        )?;
        assert!(packed.starts_with("schema-pack: packed "), "{packed}");

        let checked = run_generate_in(
            &GenerateArgs {
                target: GenerateTarget::SchemaPack,
                input: Some(unpacked_dir.clone()),
                out: Some(repacked_gz.clone()),
                check: true,
                repo_root: Some(repo_root.clone()),
            },
            &repo_root,
        )?;
        assert!(checked.contains("is up to date"), "{checked}");

        // Validate the repacked file directly.
        let revalidated = run_generate_in(
            &GenerateArgs {
                target: GenerateTarget::SchemaValidate,
                input: Some(repacked_gz.clone()),
                out: None,
                check: true,
                repo_root: Some(repo_root.clone()),
            },
            &repo_root,
        )?;
        assert!(
            revalidated.contains("matches compiled ou-schema-ir"),
            "{revalidated}"
        );

        // Edit one model in unpacked_dir: pack --check detects staleness, packing succeeds,
        // and schema-validate --check catches compiled mismatch!
        let incident_path = unpacked_dir.join("postgres/Incident.json");
        let edited_incident = fs::read_to_string(&incident_path)?.replace(
            "\"singularName\": \"Incident\"",
            "\"singularName\": \"Edited Incident\"",
        );
        fs::write(&incident_path, edited_incident)?;

        let stale = run_generate_in(
            &GenerateArgs {
                target: GenerateTarget::SchemaPack,
                input: Some(unpacked_dir.clone()),
                out: Some(repacked_gz.clone()),
                check: true,
                repo_root: Some(repo_root.clone()),
            },
            &repo_root,
        );
        assert!(matches!(
            stale,
            Err(GenerateError::Stale {
                target: "schema-pack",
                staleness: Staleness::Differs(_),
                ..
            })
        ));

        let edited_gz = tmp.path().join("edited-schema-ir.json.gz");
        run_generate_in(
            &GenerateArgs {
                target: GenerateTarget::SchemaPack,
                input: Some(unpacked_dir),
                out: Some(edited_gz.clone()),
                check: false,
                repo_root: Some(repo_root.clone()),
            },
            &repo_root,
        )?;
        // Standalone validation without --check succeeds...
        let standalone = run_generate_in(
            &GenerateArgs {
                target: GenerateTarget::SchemaValidate,
                input: Some(edited_gz.clone()),
                out: None,
                check: false,
                repo_root: Some(repo_root.clone()),
            },
            &repo_root,
        )?;
        assert!(standalone.contains("standalone document"), "{standalone}");
        // ...while --check reports compiled schema mismatch!
        let mismatch = run_generate_in(
            &GenerateArgs {
                target: GenerateTarget::SchemaValidate,
                input: Some(edited_gz),
                out: None,
                check: true,
                repo_root: Some(repo_root.clone()),
            },
            &repo_root,
        );
        assert!(matches!(
            mismatch,
            Err(GenerateError::CompiledSchemaMismatch { .. })
        ));
        Ok(())
    }

    #[test]
    fn ui_models_target_writes_and_checks_zero_typeorm_models() -> TestResult {
        let repo = fake_repo()?;
        let out = repo.path().join("ui-models");
        let summary = run_generate_in(
            &GenerateArgs {
                target: GenerateTarget::UiModels,
                input: None,
                out: Some(out.clone()),
                check: false,
                repo_root: Some(repo.path().to_path_buf()),
            },
            repo.path(),
        )?;
        assert!(summary.starts_with("ui-models: wrote "), "{summary}");
        assert!(out.join("Types.ts").is_file());
        assert!(out
            .join("DatabaseModels/DatabaseBaseModel/DatabaseBaseModel.ts")
            .is_file());
        assert!(out.join("DatabaseModels/Incident.ts").is_file());
        assert!(out.join("DatabaseModels/Index.ts").is_file());
        assert!(out
            .join("AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel.ts")
            .is_file());
        assert!(out.join("AnalyticsModels/Log.ts").is_file());
        assert!(out.join("AnalyticsModels/Index.ts").is_file());
        assert!(out.join("Index.ts").is_file());

        let checked = run_generate_in(
            &GenerateArgs {
                target: GenerateTarget::UiModels,
                input: None,
                out: Some(out),
                check: true,
                repo_root: Some(repo.path().to_path_buf()),
            },
            repo.path(),
        )?;
        assert!(checked.contains("are up to date"), "{checked}");
        Ok(())
    }

    #[test]
    fn schema_ir_targets_reject_in_memory_generate_target_and_convert_errors() -> TestResult {
        let repo = fake_repo()?;
        let ctx = GenerateContext::load(repo.path())?;
        for target in [
            GenerateTarget::SchemaValidate,
            GenerateTarget::SchemaUnpack,
            GenerateTarget::SchemaPack,
        ] {
            let err = generate_target(target, &ctx)
                .err()
                .ok_or("expected SchemaIr error")?;
            assert!(
                matches!(err, GenerateError::SchemaIr(ref msg) if msg.contains(target.name())),
                "{err:?}"
            );
        }

        let converted = GenerateError::from(SchemaIrError::SymlinkRefused("bad.json".to_string()));
        assert!(matches!(converted, GenerateError::SchemaIr(ref s) if s.contains("bad.json")));
        Ok(())
    }
}
