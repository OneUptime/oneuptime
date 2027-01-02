//! `POST /api/llm-provider/test`, as Node's `LlmProviderAPI` served it: the provider is loaded by
//! `llmProviderId` with its key (never taken from the body), the caller must be allowed to change
//! it (`LlmProviderTestAccess`), and the test asks what OneUptime AI asks of a provider - a tool
//! call - then the Fast Model Name, and says what failed in the words of
//! `LlmProviderTestFailure` (#14462).

use crate::agentic::LlmCompletionBackend;
use crate::llm::{
    response_too_large_message, LLMCompletionRequest, LLMCompletionResponse, LLMMessage,
    LLMProviderConfig, LLMToolDefinition, LlmError, LlmType, StopReason,
};
use crate::provider_exchanges::{self, LlmProviderExchange};
use crate::store::{is_unowned_global_provider, LlmProviderRecord, LlmProviderStore};
use crate::AiError;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use ou_db_pg::table_permission::{check_model_permissions, ModelPermissions};
use ou_db_pg::{find_table, DatabaseRequestType, InteractionProps, UserType};
use ou_wire::{build_error_response, ErrorField, ExceptionCode};
use serde_json::{json, Map, Value};
use uuid::Uuid;

/// `LlmProviderTestAccess.NOT_FOUND_MESSAGE`.
pub const LLM_PROVIDER_TEST_NOT_FOUND_MESSAGE: &str =
    "LLM Provider not found, or you do not have access to it.";

/// `LlmProviderTestAccess.ID_REQUIRED_MESSAGE`.
pub const LLM_PROVIDER_TEST_ID_REQUIRED_MESSAGE: &str = "llmProviderId is required";

/// `LlmProviderTestAccess.GLOBAL_PROVIDER_MESSAGE`.
pub const LLM_PROVIDER_TEST_GLOBAL_PROVIDER_MESSAGE: &str =
    "Only server administrators can test a global LLM provider, from the Admin Dashboard.";

/// `LlmProviderTestAccess.REFUSED_SENTENCE`.
pub const LLM_PROVIDER_TEST_REFUSED_SENTENCE: &str =
    "You do not have permission to test this LLM provider.";

/// The refusal of a provider without a type.
pub const LLM_PROVIDER_TEST_TYPE_MISSING_MESSAGE: &str =
    "LLM Provider configuration is incomplete. Please set the provider type.";

/// `LLM_PROVIDER_TEST_FAILURE_MAX_LENGTH`.
pub const LLM_PROVIDER_TEST_FAILURE_MAX_LENGTH: usize = 1000;

/// `LLM_PROVIDER_TEST_UNKNOWN_FAILURE`.
pub const LLM_PROVIDER_TEST_UNKNOWN_FAILURE: &str =
    "Failed to connect to the LLM provider. Please verify the API key, model name, and base URL.";

/// The name of the tool the test offers (`CONNECTION_TEST_TOOL`).
pub const CONNECTION_TEST_TOOL_NAME: &str = "connection_test_ping";

/// `CommonAPI.assertAuthenticatedProjectPrincipal`'s refusals.
pub(crate) const PROJECT_ID_REQUIRED_MESSAGE: &str = "Project ID is required";
pub(crate) const NOT_AUTHORIZED_FOR_PROJECT_DATA_MESSAGE: &str =
    "You are not authorized to access this project's data.";

/// The product's name in the failure texts (`ProductBrandingText.getProductName`).
const PRODUCT_NAME: &str = "OneUptime";

/// `UNANSWERED_REQUEST`: where the reason of a request that got no answer starts.
const UNANSWERED_REQUEST: &str = " API request failed: ";

/// Which model of the provider a failed test prompt asked (`LlmProviderTestedModel`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LlmProviderTestedModel {
    /// The Model Name.
    Model,
    /// The Fast Model Name.
    FastModel,
}

impl LlmProviderTestedModel {
    const fn label(self) -> &'static str {
        match self {
            Self::Model => "Model Name",
            Self::FastModel => "Fast Model Name",
        }
    }
}

/// The provider's names in a sentence: as its subject, and as its object.
fn provider_names(llm_type: LlmType) -> (&'static str, &'static str) {
    match llm_type {
        LlmType::OpenAI => ("OpenAI", "OpenAI"),
        LlmType::AzureOpenAI => ("Azure", "Azure"),
        LlmType::Anthropic => ("Anthropic", "Anthropic"),
        LlmType::Groq => ("Groq", "Groq"),
        LlmType::Mistral => ("Mistral", "Mistral"),
        LlmType::Ollama => ("Ollama", "Ollama"),
        LlmType::OpenAICompatible => (
            "The OpenAI-compatible server",
            "the OpenAI-compatible server",
        ),
    }
}

/// `LlmProviderTestAccess.getRefusalMessage`: the sentence, then who may.
pub fn llm_provider_test_refusal_message() -> String {
    let titles: Vec<&str> = ou_schema_ir::find_pg_table("LlmProvider")
        .map(|table| {
            table
                .update_permissions()
                .iter()
                .map(|permission| ou_schema_ir::permission_display_title(permission))
                .collect()
        })
        .unwrap_or_default();
    format!(
        "{LLM_PROVIDER_TEST_REFUSED_SENTENCE} You need one of these permissions: {}.",
        titles.join(", ")
    )
}

/// The permissions that may change an LLM provider (`LlmProvider.getUpdatePermissions`).
fn llm_provider_update_permissions() -> &'static [&'static str] {
    ou_schema_ir::find_pg_table("LlmProvider")
        .map(ou_schema_ir::PgTableDescriptor::update_permissions)
        .unwrap_or(&[])
}

/// Whether `props` holds one of `permissions` in `project_id`, a team's block counted
/// (`CallerPermission.holdsAnyOf`).
pub(crate) fn holds_any_of(
    props: &InteractionProps,
    project_id: &str,
    permissions: &[&str],
) -> bool {
    let Some(access) = props
        .tenant_access(project_id)
        .filter(|access| !access.is_sso_sign_in_awaited)
    else {
        return false;
    };
    let rows = access.permissions.as_slice();
    let named = |row: &&ou_db_pg::UserPermission| permissions.contains(&row.permission.as_str());
    let is_blocked = rows
        .iter()
        .filter(named)
        .any(|row| row.is_block_row() && !row.has_labels());
    let is_allowed = rows.iter().filter(named).any(|row| row.is_allow_row());
    is_allowed && !is_blocked
}

/// `LlmProviderTestAccess.toProviderId`.
pub(crate) fn provider_id_of(body: &Map<String, Value>) -> Result<Uuid, AiError> {
    match body.get("llmProviderId") {
        None | Some(Value::Null) => Err(AiError::BadData(
            LLM_PROVIDER_TEST_ID_REQUIRED_MESSAGE.to_string(),
        )),
        Some(Value::String(id)) if id.is_empty() => Err(AiError::BadData(
            LLM_PROVIDER_TEST_ID_REQUIRED_MESSAGE.to_string(),
        )),
        Some(Value::String(id)) => Uuid::parse_str(id)
            .map_err(|_| AiError::BadData(LLM_PROVIDER_TEST_NOT_FOUND_MESSAGE.to_string())),
        Some(_) => Err(AiError::BadData(
            LLM_PROVIDER_TEST_NOT_FOUND_MESSAGE.to_string(),
        )),
    }
}

/// `LlmProviderTestAccess.getProviderToTest`: a server administrator may test any provider; a
/// project's member who may change its providers, one of that project's own; nobody else.
/// `caller` is `None` only where the routes run without authentication (tests).
pub async fn provider_to_test(
    store: &dyn LlmProviderStore,
    caller: Option<&InteractionProps>,
    body: &Map<String, Value>,
) -> Result<LlmProviderRecord, AiError> {
    let id = provider_id_of(body)?;
    let not_found = || AiError::BadData(LLM_PROVIDER_TEST_NOT_FOUND_MESSAGE.to_string());
    let Some(props) = caller.filter(|props| !(props.is_master_admin || props.is_root)) else {
        return store.provider_by_id(id).await?.ok_or_else(not_found);
    };

    // `CommonAPI.assertAuthenticatedProjectPrincipal`.
    let project_id = props
        .normalized_tenant_id()
        .ok_or_else(|| AiError::BadData(PROJECT_ID_REQUIRED_MESSAGE.to_string()))?;
    let is_api_key = props.user_type == UserType::Api;
    if (props.user_id.is_none() && !is_api_key) || props.tenant_access(&project_id).is_none() {
        return Err(AiError::NotAuthorized(
            NOT_AUTHORIZED_FOR_PROJECT_DATA_MESSAGE.to_string(),
        ));
    }

    // `CommonAPI.assertPermittedInProject`.
    if !holds_any_of(props, &project_id, llm_provider_update_permissions()) {
        return Err(AiError::NotAuthorized(llm_provider_test_refusal_message()));
    }
    // And what else changing one takes: the project's plan, and its invoices paid.
    if let Some(table) = find_table("LlmProvider") {
        let permissions = ModelPermissions::for_table(table);
        check_model_permissions(&permissions, props, DatabaseRequestType::Update)?;
    }

    let provider = store.provider_by_id(id).await?.ok_or_else(not_found)?;
    let Some(owner) = provider.project_id else {
        return Err(AiError::NotAuthorized(
            LLM_PROVIDER_TEST_GLOBAL_PROVIDER_MESSAGE.to_string(),
        ));
    };
    if !owner.to_string().eq_ignore_ascii_case(&project_id) {
        return Err(not_found());
    }
    // `findOneUpdatableById`: the provider's update rule, on this row - a credential issued for
    // reading only is refused as an edit of it would be.
    props.assert_credential_can_write()?;
    Ok(provider)
}

/// One prompt of a test (`TestPrompt`): with the tool or without it, to the Model Name or to the
/// Fast Model Name.
struct TestPrompt<'a> {
    with_tools: bool,
    fast_model_name: Option<&'a str>,
}

fn connection_test_tool() -> LLMToolDefinition {
    LLMToolDefinition {
        name: CONNECTION_TEST_TOOL_NAME.to_string(),
        description: "Call this tool to confirm that tool calling works. Takes no arguments."
            .to_string(),
        input_schema: json!({ "type": "object", "properties": {} }),
    }
}

fn test_request(
    provider: &LlmProviderRecord,
    config: &LLMProviderConfig,
    prompt: &TestPrompt<'_>,
) -> LLMCompletionRequest {
    let question = if prompt.with_tools {
        format!("Call the {CONNECTION_TEST_TOOL_NAME} tool, then reply with the word: OK")
    } else {
        "Reply with the word: OK".to_string()
    };
    let mut llm_provider_config = config.clone();
    if let Some(fast_model_name) = prompt.fast_model_name {
        llm_provider_config.model_name = Some(fast_model_name.to_string());
    }
    LLMCompletionRequest {
        project_id: provider.project_id,
        messages: vec![
            LLMMessage::system("You are a connection test. Reply with a single short word."),
            LLMMessage::user(question),
        ],
        temperature: Some(0.0),
        // Generous on purpose: a reasoning model's thinking counts against the cap.
        max_tokens: Some(4_096),
        additional_params: provider
            .additional_params
            .as_ref()
            .and_then(Value::as_object)
            .cloned(),
        tools: prompt.with_tools.then(|| vec![connection_test_tool()]),
        request_timeout_in_ms: None,
        // One retry absorbs a blip; the fallback without tools takes none, so an unreachable
        // host is reported at once.
        request_retries: Some(if prompt.with_tools || prompt.fast_model_name.is_some() {
            1
        } else {
            0
        }),
        protect_request_parameters: false,
        include_provider_error_details: true,
        prompt_cache_key: None,
        llm_provider_config,
    }
}

/// Runs the test of `provider` on `llm` (`POST /llm-provider/test`'s answer).
/// The configuration a test sends `provider` with (the route's `llmProviderConfig`): its type,
/// key, Base URL, Model Name and timeout, and the egress policy AI features give it - only
/// OneUptime's own provider may reach a private address.
pub fn provider_test_config(provider: &LlmProviderRecord) -> Result<LLMProviderConfig, AiError> {
    let llm_type_name = provider
        .llm_type
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .ok_or_else(|| AiError::BadData(LLM_PROVIDER_TEST_TYPE_MISSING_MESSAGE.to_string()))?;
    let llm_type: LlmType = serde_json::from_value(Value::String(llm_type_name.to_string()))
        .map_err(|_| AiError::BadData(format!("Unsupported LLM type: {llm_type_name}")))?;
    Ok(LLMProviderConfig {
        llm_type,
        api_key: provider.api_key.clone().filter(|key| !key.is_empty()),
        base_url: provider.base_url.clone().filter(|url| !url.is_empty()),
        model_name: provider.model_name.clone().filter(|name| !name.is_empty()),
        is_global_provider: is_unowned_global_provider(provider),
        request_timeout_in_seconds: provider
            .request_timeout_in_seconds
            .filter(|seconds| *seconds > 0)
            .and_then(|seconds| u64::try_from(seconds).ok()),
        azure_api_version: None,
    })
}

/// A test that did not pass, as the route answers it.
#[derive(Debug)]
pub enum LlmProviderTestFailure {
    /// Refused before anything was asked of the provider: who asks, or its settings.
    Refused(AiError),
    /// A test prompt failed (`BadDataExceptionWithDetails`): why, in
    /// `LlmProviderTestFailure`'s words, with what the test sent the provider and what came back.
    Failed {
        /// The verdict the dialog shows.
        message: String,
        /// Every request the test sent, and its answer, secrets masked.
        exchanges: Vec<LlmProviderExchange>,
    },
}

impl From<AiError> for LlmProviderTestFailure {
    fn from(error: AiError) -> Self {
        Self::Refused(error)
    }
}

impl IntoResponse for LlmProviderTestFailure {
    fn into_response(self) -> Response {
        let (message, exchanges) = match self {
            Self::Refused(error) => return error.into_response(),
            Self::Failed { message, exchanges } => (message, exchanges),
        };
        // The exchanges go beside the message, at the same status (400).
        let mut details = Map::new();
        details.insert(
            "exchanges".to_string(),
            serde_json::to_value(exchanges).unwrap_or_else(|_| Value::Array(Vec::new())),
        );
        let envelope = build_error_response(
            ExceptionCode::BadDataException,
            &message,
            ErrorField::Message,
            Some(&details),
            None,
            None,
        );
        let status = StatusCode::from_u16(envelope.status).unwrap_or(StatusCode::BAD_REQUEST);
        (status, Json(Value::Object(envelope.body))).into_response()
    }
}

/// Sends one test prompt, keeping what it sent the provider and what came back with the test's
/// other exchanges (`runTestCompletion`).
async fn run_test_completion(
    llm: &dyn LlmCompletionBackend,
    request: &LLMCompletionRequest,
    exchanges: &mut Vec<LlmProviderExchange>,
) -> Result<LLMCompletionResponse, LlmError> {
    let (recorded, answer) = provider_exchanges::record(llm.complete(request)).await;
    exchanges.extend(recorded);
    answer
}

pub async fn test_llm_provider(
    llm: &dyn LlmCompletionBackend,
    provider: &LlmProviderRecord,
) -> Result<Value, LlmProviderTestFailure> {
    let config = provider_test_config(provider)?;
    let llm_type = config.llm_type;
    // Every request the test sends the provider, and what came back, secrets masked: the dialog
    // shows them under its verdict.
    let mut exchanges: Vec<LlmProviderExchange> = Vec::new();

    let mut tools_offer_failed = false;
    let answer: LLMCompletionResponse = match run_test_completion(
        llm,
        &test_request(
            provider,
            &config,
            &TestPrompt {
                with_tools: true,
                fast_model_name: None,
            },
        ),
        &mut exchanges,
    )
    .await
    {
        Ok(answer) => answer,
        Err(error) => {
            tracing::error!(%error, "LLM provider test: the prompt that offered a tool failed");
            match run_test_completion(
                llm,
                &test_request(
                    provider,
                    &config,
                    &TestPrompt {
                        with_tools: false,
                        fast_model_name: None,
                    },
                ),
                &mut exchanges,
            )
            .await
            {
                Ok(answer) => {
                    tools_offer_failed = true;
                    answer
                }
                Err(retry_error) => {
                    tracing::error!(%retry_error, "LLM provider test: the plain prompt failed");
                    return Err(LlmProviderTestFailure::Failed {
                        message: describe_test_failure(&retry_error, llm_type),
                        exchanges,
                    });
                }
            }
        }
    };

    let called_the_test_tool = !tools_offer_failed
        && answer.tool_calls.as_ref().is_some_and(|calls| {
            calls
                .iter()
                .any(|call| call.name == CONNECTION_TEST_TOOL_NAME)
        });
    let was_truncated = !called_the_test_tool && answer.stop_reason == Some(StopReason::Length);

    let mut message = if was_truncated {
        "Connection successful, but tool calling could not be determined — the reply hit the output limit before any tool call appeared. This says nothing either way about the model; try the test again.".to_string()
    } else if !called_the_test_tool {
        let why = if tools_offer_failed {
            "the test request that offered a tool failed, and only a plain prompt succeeded"
        } else {
            "the model answered in prose instead of calling the tool it was offered"
        };
        format!(
            "Connection successful, but tool calling could not be verified — {why}. OneUptime's AI features (Ask AI, investigations) read your data through tools, so a provider that cannot call them will answer that it has no tool for the question. Check that this model and endpoint support tool/function calling."
        )
    } else {
        "Connection successful. The LLM provider responded to a test prompt and used tool calling."
            .to_string()
    };

    // A blank Model Name leaves the model to the server: say which one answered.
    let model_name_is_blank = provider
        .model_name
        .as_deref()
        .is_none_or(|name| name.trim().is_empty());
    if let Some(tested_model_name) = answer.model_name.as_deref().filter(|name| !name.is_empty()) {
        if model_name_is_blank {
            let source = if llm_type == LlmType::OpenAICompatible {
                "the first model the server lists"
            } else {
                "the provider's default"
            };
            message =
                format!("{message} Model Name is empty, so it used {tested_model_name}, {source}.");
        }
    }

    let fast_model_name = provider
        .fast_model_name
        .as_deref()
        .map(str::trim)
        .unwrap_or_default();
    if !fast_model_name.is_empty() {
        if let Err(error) = run_test_completion(
            llm,
            &test_request(
                provider,
                &config,
                &TestPrompt {
                    with_tools: false,
                    fast_model_name: Some(fast_model_name),
                },
            ),
            &mut exchanges,
        )
        .await
        {
            tracing::error!(%error, "LLM provider test: the Fast Model Name failed");
            return Err(LlmProviderTestFailure::Failed {
                message: describe_fast_model_test_failure(&error, llm_type, fast_model_name),
                exchanges,
            });
        }
        message = format!(
            "{message} The Fast Model Name, {fast_model_name}, answered a test prompt too."
        );
    }

    Ok(json!({
        "success": true,
        "supportsToolCalling": called_the_test_tool,
        "message": message,
        "exchanges": exchanges,
    }))
}

/// `LlmProviderTestFailure.describe`.
pub fn describe_test_failure(error: &LlmError, llm_type: LlmType) -> String {
    shorten(&explain(error, llm_type, LlmProviderTestedModel::Model))
}

/// `LlmProviderTestFailure.describeFastModel`.
pub fn describe_fast_model_test_failure(
    error: &LlmError,
    llm_type: LlmType,
    fast_model_name: &str,
) -> String {
    shorten(&format!(
        "The Model Name answered, but the Fast Model Name, {fast_model_name}, did not. {}",
        explain(error, llm_type, LlmProviderTestedModel::FastModel)
    ))
}

/// `LlmProviderTestFailure.describeStatus`: what an HTTP status from the provider means.
pub fn describe_test_status(
    status_code: u16,
    subject: &str,
    model: LlmProviderTestedModel,
) -> String {
    let status = format!("(HTTP {status_code})");
    match status_code {
        401 => format!("{subject} did not accept the API key {status}. Check the provider's API Key."),
        403 => format!(
            "{subject} refused this API key {status}. Check that the key may use this model, and any network rules on the account."
        ),
        404 => match model {
            LlmProviderTestedModel::FastModel => {
                format!("{subject} found no such model {status}. Check the Fast Model Name.")
            }
            LlmProviderTestedModel::Model => format!(
                "{subject} found no such model, or nothing at the Base URL {status}. Check the Model Name and the Base URL."
            ),
        },
        429 => format!(
            "{subject} is limiting requests from this API key, or its quota or credits ran out {status}. Check the account's limits and billing, then test again."
        ),
        408 | 504 => format!("{subject} did not answer in time {status}. Test again in a minute."),
        code if code >= 500 => format!(
            "{subject} could not answer the request {status}. Test again in a few minutes."
        ),
        _ => format!(
            "{subject} refused the test request {status}. Check the {} and the Additional Parameters.",
            model.label()
        ),
    }
}

fn explain(error: &LlmError, llm_type: LlmType, model: LlmProviderTestedModel) -> String {
    let (subject, object) = provider_names(llm_type);
    match error {
        LlmError::ProviderHttp {
            status,
            provider_message,
            hint,
            ..
        } => {
            let lead = hint
                .clone()
                .filter(|hint| !hint.is_empty())
                .unwrap_or_else(|| describe_test_status(*status, subject, model));
            let answer = provider_message.trim();
            if answer.is_empty() {
                lead
            } else {
                format!("{lead}\n{subject} answered: {answer}")
            }
        }
        LlmError::AnswerTooLarge { max_bytes, .. } => format!(
            "{} Check the Base URL: it should be the provider's API.",
            response_too_large_message(*max_bytes, &format!("{subject}'s answer"))
        ),
        LlmError::SsrfBlocked(message) | LlmError::Transport(message) => {
            describe_no_answer(message, object)
        }
        LlmError::InvalidConfig(message)
        | LlmError::Unanswered(message)
        | LlmError::UnusableAnswer { message, .. } => {
            if message.trim().is_empty() {
                LLM_PROVIDER_TEST_UNKNOWN_FAILURE.to_string()
            } else {
                message.clone()
            }
        }
        LlmError::RedirectRefused(_) => error.to_string(),
    }
}

fn describe_no_answer(message: &str, object: &str) -> String {
    let rest = message
        .find(UNANSWERED_REQUEST)
        .map_or("", |at| &message[at + UNANSWERED_REQUEST.len()..]);
    let why = rest.strip_suffix('.').unwrap_or(rest).trim();
    let lead = if why.is_empty() {
        message.to_string()
    } else {
        format!("{PRODUCT_NAME} could not reach {object}: {why}.")
    };
    format!("{lead} Check the Base URL, and that the {PRODUCT_NAME} server can reach it.")
}

fn shorten(text: &str) -> String {
    if text.chars().count() > LLM_PROVIDER_TEST_FAILURE_MAX_LENGTH {
        let kept: String = text
            .chars()
            .take(LLM_PROVIDER_TEST_FAILURE_MAX_LENGTH - 1)
            .collect();
        format!("{kept}…")
    } else {
        text.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statuses_are_described_as_node_describes_them() {
        assert_eq!(
            describe_test_status(401, "OpenAI", LlmProviderTestedModel::Model),
            "OpenAI did not accept the API key (HTTP 401). Check the provider's API Key."
        );
        assert_eq!(
            describe_test_status(404, "Anthropic", LlmProviderTestedModel::FastModel),
            "Anthropic found no such model (HTTP 404). Check the Fast Model Name."
        );
        assert_eq!(
            describe_test_status(400, "Groq", LlmProviderTestedModel::Model),
            "Groq refused the test request (HTTP 400). Check the Model Name and the Additional Parameters."
        );
        assert_eq!(
            describe_test_status(503, "Groq", LlmProviderTestedModel::Model),
            "Groq could not answer the request (HTTP 503). Test again in a few minutes."
        );
    }

    #[test]
    fn a_provider_that_answered_is_quoted_after_the_lead() {
        let error = LlmError::ProviderHttp {
            status: 401,
            message: "Unauthorized".to_string(),
            provider_message: "Incorrect API key provided".to_string(),
            hint: None,
        };
        assert_eq!(
            describe_test_failure(&error, LlmType::OpenAI),
            "OpenAI did not accept the API key (HTTP 401). Check the provider's API Key.\nOpenAI answered: Incorrect API key provided"
        );
    }

    #[test]
    fn an_unreachable_provider_names_the_reason_and_the_base_url() {
        let error = LlmError::Transport(
            "Ollama API request failed: the LLM provider's host name could not be resolved."
                .to_string(),
        );
        assert_eq!(
            describe_test_failure(&error, LlmType::Ollama),
            "OneUptime could not reach Ollama: the LLM provider's host name could not be resolved. Check the Base URL, and that the OneUptime server can reach it."
        );
    }

    #[test]
    fn a_long_failure_is_cut_to_the_limit() {
        let error = LlmError::Unanswered("x".repeat(3_000));
        let text = describe_test_failure(&error, LlmType::OpenAI);
        assert_eq!(text.chars().count(), LLM_PROVIDER_TEST_FAILURE_MAX_LENGTH);
        assert!(text.ends_with('…'));
    }

    #[test]
    fn the_refusal_names_who_may_test() {
        let message = llm_provider_test_refusal_message();
        assert!(message.starts_with(LLM_PROVIDER_TEST_REFUSED_SENTENCE));
        assert!(message.contains("You need one of these permissions: "));
        assert!(message.contains("Project Owner"), "{message}");
    }
}
