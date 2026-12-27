//! The questions a client writes to its log as they are asked. Gemini CLI does so, and with a call
//! it sends only the start of the chat: a question behind that is in its log event alone.

use super::*;

/// A question as its client wrote it to its log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoggedQuestion {
    /// What the calls made for it have as [`LlmCallContent::prompt_name`].
    pub id: String,
    /// The question, whole.
    pub text: String,
    /// When it was asked (epoch ms).
    pub at_ms: i64,
}

impl LoggedQuestion {
    /// The question a log record holds, when it is the event of one.
    pub(super) fn of_record(record: &LlmLogEventRecord) -> Option<Self> {
        let value = |key: &str| {
            let text = record.attributes.get(key).and_then(Value::as_str);
            text.map(str::trim).filter(|text| !text.is_empty())
        };
        if value(LLM_LOG_EVENT_NAME_ATTR)? != GEMINI_CLI_QUESTION_EVENT_NAME {
            return None;
        }
        Some(Self {
            id: value("prompt_id")?.to_string(),
            text: value("prompt")?.to_string(),
            at_ms: log_event_time_ms(record)?,
        })
    }

    /// The question `call` was made for: the last one with its id that was asked before it.
    pub(super) fn of_call<'q>(
        call: &LlmConversationCall,
        questions: &'q [Self],
    ) -> Option<&'q Self> {
        questions
            .iter()
            .filter(|question| question.id == call.content.prompt_name)
            .filter(|question| question.at_ms <= call.start_ms)
            .max_by_key(|question| question.at_ms)
    }

    /// Whether `message` has the question in it, whatever its app put beside it.
    fn is_in(&self, message: &LlmMessage) -> bool {
        message.role == "user"
            && message.parts.iter().any(|part| {
                part.part_type == LlmMessagePartType::Text && part.text.trim() == self.text
            })
    }

    /// `message` with the whole question in it, when it was cut off within the question.
    fn completed(&self, message: &LlmMessage) -> Option<LlmMessage> {
        if message.role != "user" || !message.cut_off {
            return None;
        }
        let mut whole = message.clone();
        whole.cut_off = false;
        let last = whole.parts.last_mut()?;
        let beginning = last.text.trim();
        if last.part_type != LlmMessagePartType::Text
            || beginning.is_empty()
            || !self.text.starts_with(beginning)
        {
            return None;
        }
        last.text.clone_from(&self.text);
        Some(whole)
    }
}

/// Reads the questions the session `session_id` logged within `windows`. One that is logged
/// outside of any span has no trace, and the id of its session all the same.
fn build_logged_questions_statement(
    db: &str,
    project_id: &str,
    windows: &[LlmLogEventWindow],
    log_filter: &TelemetryServiceFilter,
    session_id: &str,
) -> Statement {
    let mut stmt = select_log_events(db);
    stmt.push_sql(" WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(" AND retentionDate >= now() AND sessionId = ");
    stmt.push_text_param(session_id, ParamOptions::plain());
    stmt.push_sql(" AND attributes[");
    stmt.push_text_param(LLM_LOG_EVENT_NAME_ATTR, ParamOptions::plain());
    stmt.push_sql("] = ");
    stmt.push_text_param(GEMINI_CLI_QUESTION_EVENT_NAME, ParamOptions::plain());
    for (index, window) in windows.iter().enumerate() {
        stmt.push_sql(if index == 0 { " AND ((" } else { ") OR (" });
        append_log_event_window(&mut stmt, window);
    }
    stmt.push_sql("))");
    log_filter.append_to_statement(&mut stmt, "primaryEntityId");
    stmt.push_sql(&format!(
        " ORDER BY time ASC LIMIT {LLM_CONVERSATION_MAX_CALLS}"
    ));
    stmt
}

/// The logged questions of a conversation, when a call that was made for one came without its
/// prompt or with the start of it only. There are none for who may not read the log, and none
/// when it cannot be read.
pub(super) async fn read_logged_questions(
    state: &AnalyticsApiState,
    project_id: &str,
    key: &LlmConversationKey,
    log_scope: Option<&TelemetryReadScope>,
    calls: &[LlmConversationCall],
) -> Vec<LoggedQuestion> {
    let (LlmConversationKeyKind::Conversation, Some(log_scope)) = (key.kind, log_scope) else {
        return Vec::new();
    };
    let made_for_questions: Vec<&LlmConversationCall> = calls
        .iter()
        .filter(|call| !call.content.prompt_name.is_empty())
        .collect();
    let is_incomplete = made_for_questions
        .iter()
        .any(|call| call.content.input.last().is_none_or(|last| last.cut_off));
    if !is_incomplete {
        return Vec::new();
    }
    let calls: Vec<LlmLogEventCall> = made_for_questions
        .into_iter()
        .map(LlmLogEventCall::from)
        .collect();
    let windows = get_log_event_windows(&calls, LLM_LOG_EVENT_MAX_WINDOWS);
    if windows.is_empty() {
        return Vec::new();
    }
    let statement = build_logged_questions_statement(
        state.client.database(),
        project_id,
        &windows,
        &log_scope.to_service_filter(None, None),
        &key.value,
    );
    match state
        .client
        .query_statement_json_values(&statement, &log_event_query_settings())
        .await
    {
        Ok(rows) => rows
            .iter()
            .filter_map(|row| LoggedQuestion::of_record(&row_to_log_record(row)))
            .collect(),
        Err(err) => {
            tracing::warn!("Could not read the logged questions of a conversation: {err}");
            Vec::new()
        }
    }
}

impl TranscriptBuilder {
    /// Adds the question `call` was made for where its history lacks it, of which `new_messages`
    /// have just been shown. Whatever else is missing there is known from other spans: what the
    /// AI said, and what its tools returned. Where the question is not known either, it says that
    /// the history was cut off.
    pub(super) fn complete_history(
        &mut self,
        call: &LlmConversationCall,
        new_messages: &[&LlmMessage],
        questions: &[LoggedQuestion],
        shown_before: usize,
        meta: &LlmTranscriptCallMeta,
    ) {
        let last = call.content.input.last();
        let Some(question) = LoggedQuestion::of_call(call, questions) else {
            if let Some(last) = last.filter(|last| last.cut_off) {
                self.note_cut_off_history(last, shown_before, meta);
            }
            return;
        };
        let is_first_call = self
            .logged_questions
            .insert((question.id.clone(), question.at_ms));
        if !is_first_call || new_messages.iter().any(|message| question.is_in(message)) {
            return;
        }
        let begun = new_messages.last();
        if let Some(whole) = begun.and_then(|message| question.completed(message)) {
            self.complete_newest_question(&whole);
            return;
        }
        // A whole history ends with the question. When its words are not new there, they were
        // asked before and are asked again.
        let is_in_other_words = last.is_some_and(|last| !last.cut_off && !question.is_in(last));
        if !is_in_other_words {
            self.show_logged_question(question, meta);
        }
    }

    /// Shows the question of a call that was cut off as `whole`.
    fn complete_newest_question(&mut self, whole: &LlmMessage) {
        self.mark_shown(whole);
        let newest = self
            .steps
            .iter_mut()
            .rfind(|step| step.step_type == LlmTranscriptStepType::UserMessage);
        if let Some(step) = newest {
            step.text = join_part_text(&whole.parts, LlmMessagePartType::Text);
        }
    }

    fn show_logged_question(&mut self, question: &LoggedQuestion, call: &LlmTranscriptCallMeta) {
        let mut parts = vec![LlmMessagePart::text(question.text.as_str())];
        let is_first = !self
            .steps
            .iter()
            .any(|step| step.step_type == LlmTranscriptStepType::UserMessage);
        // What the app told the AI before the first question came without it.
        if is_first && !self.context.is_empty() {
            let context = LlmMessagePart {
                part_type: LlmMessagePartType::AppContext,
                ..LlmMessagePart::text(std::mem::take(&mut self.context))
            };
            parts.insert(0, context);
        }
        let message = LlmMessage::of("user", parts);
        self.mark_shown(&message);
        self.emit_message(&message, question.at_ms, call, false);
    }
}
