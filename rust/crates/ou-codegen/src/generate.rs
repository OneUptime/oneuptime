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
use crate::files::{read_directory, FilesError, GeneratedFiles, Staleness};
use crate::mcp::generate_mcp_tool_schemas;
use crate::openapi::{generate_openapi_spec, OpenApiBuildOptions, OpenApiError, OpenApiVersion};
use crate::terraform::{
    generate_terraform_provider, TerraformCodegenError, TerraformGenerateOptions,
};
use crate::ts_sdk::{generate_ts_sdk_from_schema_ir, TsSdkError};
use clap::{Args, ValueEnum};
use std::fs;
use std::path::{Path, PathBuf};
use thiserror::Error;

/// The server the generated `openapi.json` names (its paths start with `/api`).
pub const OPENAPI_FILE_SERVER_URL: &str = "https://oneuptime.com";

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
            Self::All => "all",
        }
    }

    /// Where the target's output lives, relative to the repository root (`""` for the root).
    pub fn default_location(self) -> &'static str {
        match self {
            Self::Terraform => "Terraform/terraform-provider-oneuptime",
            Self::Crossplane => "Crossplane/provider-oneuptime",
            Self::TsSdk => "packages/SDK",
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
            Self::TsSdk | Self::All => None,
        }
    }
}

/// The arguments of `oneuptime generate`.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct GenerateArgs {
    /// What to generate.
    #[arg(value_enum)]
    pub target: GenerateTarget,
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
    /// Generated output could not be read, written or compared.
    #[error(transparent)]
    Files(#[from] FilesError),
    /// A JSON document could not be encoded.
    #[error("could not encode {0}: {1}")]
    Json(&'static str, String),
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

fn read_text(path: &Path) -> Result<String, GenerateError> {
    fs::read_to_string(path).map_err(|e| GenerateError::Read {
        path: path.display().to_string(),
        message: e.to_string(),
    })
}

/// The nearest directory at or above `start` that holds `VERSION` and `rust/Cargo.toml`.
pub fn find_repo_root(start: &Path) -> Option<PathBuf> {
    start
        .ancestors()
        .find(|dir| dir.join("VERSION").is_file() && dir.join("rust/Cargo.toml").is_file())
        .map(Path::to_path_buf)
}

fn pretty_json(what: &'static str, value: &serde_json::Value) -> Result<Vec<u8>, GenerateError> {
    let mut text = serde_json::to_string_pretty(value)
        .map_err(|e| GenerateError::Json(what, e.to_string()))?;
    text.push('\n');
    Ok(text.into_bytes())
}

fn string_files(files: impl IntoIterator<Item = (String, String)>) -> GeneratedFiles {
    let mut out = GeneratedFiles::new();
    for (path, contents) in files {
        out.insert(path, contents);
    }
    out
}

/// Generates one target in memory, its paths relative to the target's own directory (for `all`,
/// relative to the repository root, each target under its default location).
pub fn generate_target(
    target: GenerateTarget,
    context: &GenerateContext,
) -> Result<GeneratedFiles, GenerateError> {
    let openapi = || {
        generate_openapi_spec(&OpenApiBuildOptions {
            version: OpenApiVersion::V3_1,
            api_version: context.version.clone(),
            server_url: OPENAPI_FILE_SERVER_URL.to_string(),
            groups: None,
        })
    };
    match target {
        GenerateTarget::Openapi => {
            let mut files = GeneratedFiles::new();
            files.insert(
                OPENAPI_FILE,
                pretty_json(OPENAPI_FILE, &openapi()?.document)?,
            );
            Ok(files)
        }
        GenerateTarget::Terraform => {
            let provider = generate_terraform_provider(
                &openapi()?.document,
                &TerraformGenerateOptions {
                    version: context.version.clone(),
                    root_license_text: context.license.clone(),
                    ..TerraformGenerateOptions::default()
                },
            )?;
            Ok(string_files(provider.files))
        }
        GenerateTarget::Crossplane => {
            let provider = generate_crossplane_provider(
                &openapi()?.document,
                &CrossplaneGenerateOptions {
                    version: context.version.clone(),
                    ..CrossplaneGenerateOptions::default()
                },
            )?;
            // The hand-written files first, then the generated ones over them, as
            // `GeneratedCrossplaneProvider::write_to_dir` lays them out.
            let mut files = read_directory(&context.repo_root.join(CROSSPLANE_STATIC_FILES))?;
            files.extend_under("", string_files(provider.files));
            Ok(files)
        }
        GenerateTarget::Mcp => generate_mcp_tool_schemas()
            .map_err(|e| GenerateError::Json("the MCP tool schemas", e.to_string())),
        GenerateTarget::TsSdk => Ok(generate_ts_sdk_from_schema_ir()?),
        GenerateTarget::All => {
            let mut files = GeneratedFiles::new();
            for each in GenerateTarget::EACH {
                files.extend_under(each.default_location(), generate_target(each, context)?);
            }
            Ok(files)
        }
    }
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
    let context = GenerateContext::load(&repo_root)?;
    let out = args.out.as_ref().map(|out| cwd.join(out));

    if args.target != GenerateTarget::All {
        let directory = out.unwrap_or_else(|| repo_root.join(args.target.default_location()));
        return generate_into(args.target, &context, &directory, args.check);
    }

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
    let cwd = std::env::current_dir().map_err(|e| GenerateError::Read {
        path: ".".to_string(),
        message: e.to_string(),
    })?;
    run_generate_in(args, &cwd)
}
