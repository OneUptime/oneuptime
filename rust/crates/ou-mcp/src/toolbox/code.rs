//! The project's connected code, read for an agent (Node's `CodeTools.ts`): `search_code` finds
//! file paths by a part of their name, and `read_code_file` reads a file's lines, numbered - as
//! OneUptime AI reads them ([`ou_ai::code_reads`]), as the caller: only the repositories they
//! may read, and every line redacted.

use ou_ai::code_reads::{self, CodeRead, CodeReadContext, CodeReadError, CodeToolArguments};
use uuid::Uuid;

use super::args::Args;
use super::error::ToolError;
use super::read::Reader;
use super::serialize::Serialized;
use super::ToolOutput;

impl CodeToolArguments for Args<'_> {
    fn string(&self, key: &str) -> Option<&str> {
        Args::string(self, key)
    }

    fn number(&self, key: &str, default: i64, min: i64, max: i64) -> i64 {
        Args::number(self, key, default, min, max)
    }
}

/// What the code tools read with, as the caller.
fn context<'a>(read: &Reader<'a>) -> Result<CodeReadContext<'a>, ToolError> {
    let project_id = Uuid::parse_str(read.project_id())
        .map_err(|_| ToolError::bad_data("The project is not one OneUptime knows."))?;
    Ok(CodeReadContext {
        db: read.service,
        props: &read.caller.props,
        readers: read.code_readers,
        project_id,
    })
}

/// A read that read nothing, as the tool answers it: the store's refusal as a refusal.
fn refused(error: CodeReadError) -> ToolError {
    match error {
        CodeReadError::Store(error) => error.into(),
        CodeReadError::Said(message) => ToolError::bad_data(message),
    }
}

fn output(read: CodeRead) -> ToolOutput {
    ToolOutput {
        result: Serialized {
            text: read.text,
            row_count: read.row_count,
            redaction_count: read.redaction_count,
            is_truncated: read.is_truncated,
        },
        label: read.label,
        target: None,
    }
}

/// `search_code`: the file paths of the repository that hold `query`, the shortest first.
pub(super) async fn search_code(read: Reader<'_>, args: Args<'_>) -> Result<ToolOutput, ToolError> {
    let ctx = context(&read)?;
    code_reads::search_code(&ctx, &args)
        .await
        .map(output)
        .map_err(refused)
}

/// `read_code_file`: a file's lines, numbered, on the repository's main branch or the one
/// asked for - or at a commit - with the window asked for, at most 400 lines.
pub(super) async fn read_code_file(
    read: Reader<'_>,
    args: Args<'_>,
) -> Result<ToolOutput, ToolError> {
    let ctx = context(&read)?;
    code_reads::read_code_file(&ctx, &args)
        .await
        .map(output)
        .map_err(refused)
}
