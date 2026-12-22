//! The project's connected code, read for an agent (Node's `CodeTools.ts`):
//! thin MCP adapter delegating to [`ou_ai::code_reads`] so OneUptime AI and MCP share one
//! implementation of `find_code_for_exception`, `search_code`, and `read_code_file`.

use ou_ai::code_reads::{self, CodeReadError, CodeReadOutput};
use uuid::Uuid;

use super::args::Args;
use super::citation::CitationTarget;
use super::error::ToolError;
use super::read::Reader;
use super::serialize::Serialized;
use super::ToolOutput;

fn map_error(error: CodeReadError) -> ToolError {
    match error {
        CodeReadError::BadData(message) => ToolError::bad_data(message),
        CodeReadError::Db(db_error) => ToolError::from(db_error),
    }
}

fn map_output(output: CodeReadOutput) -> ToolOutput {
    ToolOutput {
        result: Serialized {
            text: output.result.text,
            row_count: output.result.row_count,
            redaction_count: output.result.redaction_count,
            is_truncated: output.result.is_truncated,
        },
        label: output.label,
        target: output.citation_page.map(CitationTarget::page),
    }
}

fn project_uuid(read: &Reader<'_>) -> Result<Uuid, ToolError> {
    Uuid::parse_str(read.project_id())
        .map_err(|_| ToolError::bad_data("The project is not one OneUptime knows."))
}

fn readers<'a>(read: &Reader<'a>) -> Result<&'a ou_ai::code_task::RepositoryReaders, ToolError> {
    read.code_readers
        .ok_or_else(|| ToolError::bad_data(code_reads::NO_CODE_READERS_MESSAGE))
}

/// `find_code_for_exception`: the repository an exception's code is in, and the files and lines
/// its stack trace names.
pub(super) async fn find_code_for_exception(
    read: Reader<'_>,
    args: Args<'_>,
) -> Result<ToolOutput, ToolError> {
    let project_id = project_uuid(&read)?;
    let readers = readers(&read)?;
    code_reads::find_code_for_exception(
        read.service,
        readers,
        project_id,
        &read.caller.props,
        args.map(),
    )
    .await
    .map(map_output)
    .map_err(map_error)
}

/// `search_code`: the file paths of the repository that hold `query`, the shortest first.
pub(super) async fn search_code(read: Reader<'_>, args: Args<'_>) -> Result<ToolOutput, ToolError> {
    let project_id = project_uuid(&read)?;
    let readers = readers(&read)?;
    code_reads::search_code(
        read.service,
        readers,
        project_id,
        &read.caller.props,
        args.map(),
    )
    .await
    .map(map_output)
    .map_err(map_error)
}

/// `read_code_file`: a file's lines, numbered, on the repository's main branch or the one
/// asked for - or at a commit - with the window asked for, at most 400 lines.
pub(super) async fn read_code_file(
    read: Reader<'_>,
    args: Args<'_>,
) -> Result<ToolOutput, ToolError> {
    let project_id = project_uuid(&read)?;
    let readers = readers(&read)?;
    code_reads::read_code_file(
        read.service,
        readers,
        project_id,
        &read.caller.props,
        args.map(),
    )
    .await
    .map(map_output)
    .map_err(map_error)
}
