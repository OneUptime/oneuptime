//! Xen Orchestra REST command execution, task polling, and TLS/HTTP failure wording.

use super::*;
use std::io::ErrorKind;

// ---- The CA file -------------------------------------------------------------------------------

/// The certificates trusted for Xen Orchestra, or why they cannot be read (`readCa`).
pub(super) fn read_ca(connection: &XoConnection) -> Result<String, String> {
    let pem = std::fs::read(&connection.ca_file).map_err(|err| match err.kind() {
        ErrorKind::NotFound => "ENOENT".to_string(),
        ErrorKind::PermissionDenied => "EACCES".to_string(),
        ErrorKind::IsADirectory => "EISDIR".to_string(),
        _ => err.to_string(),
    })?;
    let pem = String::from_utf8_lossy(&pem).into_owned();
    if !pem.contains("-----BEGIN CERTIFICATE-----") {
        return Err("it holds no certificate".to_string());
    }
    Ok(pem)
}

pub(super) fn describe_ca_problem(connection: &XoConnection, problem: &str) -> String {
    format!(
        "Could not read the certificates trusted for Xen Orchestra at {} ({problem}). Mount the XCP-ng Agent's xo-ca.pem there (the compose file does: ./xo-ca.pem:/etc/oneuptime/xo-ca.pem:ro), or set {AI_XO_CA_FILE_ENV} to a CA bundle mounted into the agent.",
        connection.ca_file
    )
}

// ---- Failures, in words an operator can act on ------------------------------------------------

/// Why a TLS handshake failed, and what to do about it (`describeTlsFailure`).
fn describe_tls_failure(connection: &XoConnection, err: &XoTransportError) -> String {
    let code = err
        .code
        .as_deref()
        .map_or_else(String::new, |code| format!(" ({code})"));
    if err.message.contains(CERTIFICATE_NAMES_NO_ADDRESS) {
        return format!("The TLS handshake with Xen Orchestra at {} failed: {CERTIFICATE_NAMES_NO_ADDRESS}. That is the certificate Xen Orchestra makes for itself when it has none, and no TLS client can check it, pinned or not. Give Xen Orchestra a certificate that names its address (the XCP-ng Agent's README: \"When Xen Orchestra uses its own self-signed certificate\"), then run its install.sh again to trust it.", connection.endpoint);
    }
    if matches!(
        err.code.as_deref(),
        Some("ERR_TLS_CERT_ALTNAME_INVALID" | "HOSTNAME_MISMATCH")
    ) {
        return format!(
            "The TLS handshake with Xen Orchestra at {} failed{code}: its certificate does not list \"{}\". {}",
            connection.endpoint,
            connection.tls_server_name,
            if connection.tls_server_name_configured {
                format!("Set {XO_TLS_SERVER_NAME_ENV} to a name the certificate lists (its subjectAltName).")
            } else {
                format!("Set {XO_TLS_SERVER_NAME_ENV} to a name the certificate lists (its subjectAltName), as the XCP-ng Agent's install.sh does.")
            }
        );
    }
    format!(
        "The TLS handshake with Xen Orchestra at {} failed{code}: {}. Its certificate does not chain to the certificates in {} (the XCP-ng Agent's xo-ca.pem): when Xen Orchestra's certificate was renewed, run the XCP-ng Agent's install.sh again to trust the new one.",
        connection.endpoint,
        shorten(&err.message),
        connection.ca_file
    )
}

fn describe_connect_failure(connection: &XoConnection, err: &XoTransportError) -> String {
    let code = err
        .code
        .as_deref()
        .map_or_else(String::new, |code| format!(" ({code})"));
    let loopback = if is_loopback_host(&connection.host) {
        format!(
            " {XO_ADDRESS_ENV} is \"{}\", which inside the agent's container is the container itself: set it to Xen Orchestra's address.",
            connection.host
        )
    } else {
        String::new()
    };
    let detail = match err.code.as_deref() {
        Some("ECONNREFUSED") => "nothing is listening there (connection refused)".to_string(),
        Some("ENOTFOUND" | "EAI_AGAIN") => {
            format!("the name \"{}\" does not resolve{code}", connection.host)
        }
        Some("EHOSTUNREACH" | "ENETUNREACH") => format!("there is no route to it{code}"),
        _ => format!("{}{code}", shorten(&err.message)),
    };
    format!(
        "Could not connect to Xen Orchestra at {}: {detail}. Check {XO_ADDRESS_ENV} (Xen Orchestra's host:port) and that the agent's network reaches it.{loopback}",
        connection.endpoint
    )
}

/// A side request (the token's check, a check before a change) without an answer
/// (`describeSideTransportFailure`).
pub(super) fn describe_side_transport_failure(
    connection: &XoConnection,
    err: &XoTransportError,
) -> String {
    match err.kind {
        XoTransportFailureKind::Tls => describe_tls_failure(connection, err),
        XoTransportFailureKind::Connect => describe_connect_failure(connection, err),
        XoTransportFailureKind::Timeout | XoTransportFailureKind::Reset => format!(
            "Xen Orchestra at {} did not answer in time{}.",
            connection.endpoint,
            if err.kind == XoTransportFailureKind::Reset {
                " (the connection closed)"
            } else {
                ""
            }
        ),
    }
}

/// A side request's answer that is not what it asked for (`describeSideFailure`).
pub(super) fn describe_side_failure(
    connection: &XoConnection,
    sent: &XoSent,
    what: &str,
    is_write_token: bool,
) -> String {
    let status = sent.response.status_code;
    let said = describe_xo_error(sent.json.as_ref());
    let token_name = if is_write_token {
        XO_WRITE_TOKEN_ENV
    } else {
        XO_READ_TOKEN_ENV
    };
    if status == 401 {
        return format!("Xen Orchestra at {} did not accept {token_name}, which is wrong or has expired (Xen Orchestra forgets a token once it expires). Create a new token for the same user and set {token_name} to it.", connection.endpoint);
    }
    if (300..400).contains(&status) {
        return format!("The server at {} answered with a redirect (HTTP {status}) when asked to {what}, which the agent never follows. Point {XO_ADDRESS_ENV} at Xen Orchestra itself, not at a proxy or a login page.", connection.endpoint);
    }
    if status == 404 && said.is_empty() {
        return format!("The server at {} has no Xen Orchestra REST API (HTTP 404 when asked to {what}): the agent needs Xen Orchestra 6.9 or later at {XO_ADDRESS_ENV}.", connection.endpoint);
    }
    format!(
        "Xen Orchestra at {} could not {what} (HTTP {status}{}).",
        connection.endpoint,
        if said.is_empty() {
            String::new()
        } else {
            format!(": {}", redact_text(&said))
        }
    )
}

/// Why the call got no answer, in words an operator can act on (`describeTransportFailure`).
fn describe_transport_failure(
    call: &XoCall,
    err: &XoTransportError,
) -> ResourceCommandExecutionResult {
    let connection = &call.connection;
    let what = format!("{} {}", method_name(call.request.method), call.request.path);
    let may_have_landed = if call.request.method == XenOrchestraApiMethod::Post {
        format!(
            " \"{}\" may still have been carried out: read the object's state (or the pool's tasks) before trying it again.",
            call.display_command
        )
    } else {
        String::new()
    };
    match err.kind {
        XoTransportFailureKind::Tls => never_ran(&describe_tls_failure(connection, err)),
        XoTransportFailureKind::Connect => never_ran(&describe_connect_failure(connection, err)),
        // The request went out; Xen Orchestra may have acted on it.
        XoTransportFailureKind::Timeout => ran_without_answer(&format!(
            "Killed (timeout {}ms): Xen Orchestra at {} did not answer {what} in time.{may_have_landed}",
            call.timeout_in_ms, connection.endpoint
        )),
        XoTransportFailureKind::Reset => ran_without_answer(&format!(
            "The connection to Xen Orchestra at {} closed before it answered {what}{}.{may_have_landed}",
            connection.endpoint,
            err.code
                .as_deref()
                .map_or_else(String::new, |code| format!(" ({code})"))
        )),
    }
}

/// Xen Orchestra never redirects its REST API: nothing happened on the pool
/// (`describeRedirect`).
fn describe_redirect(call: &XoCall, response: &XoHttpResponse) -> ResourceCommandExecutionResult {
    never_ran(&format!(
        "The server at {} answered {} {} with a redirect (HTTP {}{}), which the agent never follows. Point {XO_ADDRESS_ENV} at Xen Orchestra itself, not at a proxy or a login page.",
        call.connection.endpoint,
        method_name(call.request.method),
        call.request.path,
        response.status_code,
        response
            .location
            .as_deref()
            .map_or_else(String::new, |location| format!(" to {}", shorten(location)))
    ))
}

/// A 4xx or 5xx answer: Xen Orchestra refused or failed the call (`describeHttpFailure`).
fn describe_http_failure(
    call: &XoCall,
    sent: &XoSent,
    is_change: bool,
) -> ResourceCommandExecutionResult {
    let status = sent.response.status_code;
    let said = describe_xo_error(sent.json.as_ref());
    let token_name = if is_change {
        XO_WRITE_TOKEN_ENV
    } else {
        XO_READ_TOKEN_ENV
    };
    let advice = if status == 401 {
        format!(" Xen Orchestra did not accept {token_name}, which is wrong or has expired (Xen Orchestra forgets a token once it expires). Create a new token for the same user and set {token_name} to it.")
    } else if status == 403 {
        let missing = read_missing_privileges(sent.json.as_ref());
        let needed: Vec<String> = if missing.is_empty() {
            call.request
                .change
                .as_ref()
                .map(|change| {
                    change
                        .privileges
                        .iter()
                        .map(|privilege| (*privilege).to_string())
                        .collect()
                })
                .unwrap_or_default()
        } else {
            missing
        };
        let listed = if needed.is_empty() {
            "the privilege it needs".to_string()
        } else {
            needed.join(", ")
        };
        if is_change {
            format!(
                " Xen Orchestra refused the change: the user of {token_name} lacks {listed}. Give that user a role with {} (the XCP-ng Agent's README lists what fixes need) - or leave the change to a person.",
                if needed.len() > 1 { "them" } else { "it" }
            )
        } else {
            format!(" Xen Orchestra refused the read: the Read only user of {token_name} lacks {listed}. Give it a copy of the built-in Read only role.")
        }
    } else if status == 404 {
        format!(
            " Xen Orchestra has nothing at {}: the object it names may not exist (read the pool's lists for the UUIDs it has), or this Xen Orchestra is older than 6.9.",
            call.request.path
        )
    } else if status == 409 {
        " The object is not in a state that allows it now.".to_string()
    } else if status == 422 {
        " Xen Orchestra refused the parameters.".to_string()
    } else if status >= 500 {
        if is_change {
            " XCP-ng or Xen Orchestra failed while carrying it out: read the object's state before trying it again.".to_string()
        } else {
            " XCP-ng or Xen Orchestra failed while answering it.".to_string()
        }
    } else {
        String::new()
    };
    finish(
        call,
        false,
        1,
        &sent.json.as_ref().map(render).unwrap_or_default(),
        &format!(
            "HTTP {status}{}",
            if said.is_empty() {
                String::new()
            } else {
                format!(" {said}")
            }
        ),
        Some(format!(
            "Exit code 1: Xen Orchestra answered HTTP {status}{}.{advice}",
            if said.is_empty() {
                String::new()
            } else {
                format!(" ({said})")
            }
        )),
    )
}

// ---- Running a command ----------------------------------------------------------------------

/// One object read before what belongs to it is read, or before it is changed (`XoObjectRead`).
type XoObjectRead = Result<XoJson, String>;

pub(super) struct Executor<'a> {
    pub(super) runtime: &'a XoRuntime,
}

impl Executor<'_> {
    fn remaining_ms(&self, deadline_ms: i64) -> i64 {
        (deadline_ms - self.runtime.now_ms()).max(1)
    }

    /// One request, exactly as it goes out, with one token in Xen Orchestra's cookie (`send`).
    pub(super) async fn send(&self, data: XoSend<'_>) -> Result<XoSent, XoTransportError> {
        let mut headers = vec![
            (
                "Cookie".to_string(),
                format!("authenticationToken={}", data.token),
            ),
            ("Accept".to_string(), "application/json".to_string()),
            ("User-Agent".to_string(), self.runtime.user_agent.clone()),
        ];
        if let Some(body) = &data.body {
            headers.push(("Content-Type".to_string(), "application/json".to_string()));
            headers.push(("Content-Length".to_string(), body.len().to_string()));
        }
        // The path and the endpoint only: never a header, a body or a token.
        tracing::debug!(
            method = method_name(data.method),
            path = %data.path,
            endpoint = %data.connection.endpoint,
            "Calling Xen Orchestra's REST API"
        );
        let response = (self.runtime.transport)(XoHttpRequest {
            method: data.method,
            hostname: data.connection.host.clone(),
            port: data.connection.port,
            path: data.path,
            headers,
            body: data.body,
            ca: data.ca.to_string(),
            tls_server_name: data.connection.tls_server_name.clone(),
            timeout_in_ms: u64::try_from(data.timeout_in_ms.max(1)).unwrap_or(1),
            max_response_bytes: MAX_XO_RESPONSE_BYTES,
        })
        .await?;
        let json = if response.truncated {
            None
        } else {
            parse_xo_json(&response.body)
        };
        Ok(XoSent { response, json })
    }

    pub(super) async fn run_call(&self, call: &XoCall) -> ResourceCommandExecutionResult {
        let started_at_ms = self.runtime.now_ms();
        let deadline_ms = started_at_ms.saturating_add(call.timeout_in_ms);
        let ca = match read_ca(&call.connection) {
            Ok(ca) => ca,
            Err(problem) => return never_ran(&describe_ca_problem(&call.connection, &problem)),
        };
        // Nothing runs before the read token is known to read and only read.
        if let Some(problem) = self
            .ensure_read_token_is_read_only(&call.connection, &ca)
            .await
        {
            return never_ran(&problem);
        }
        match call.request.method {
            XenOrchestraApiMethod::Get => self.run_read(call, &ca, deadline_ms).await,
            XenOrchestraApiMethod::Post => {
                self.run_change(call, &ca, started_at_ms, deadline_ms).await
            }
        }
    }

    async fn run_read(
        &self,
        call: &XoCall,
        ca: &str,
        deadline_ms: i64,
    ) -> ResourceCommandExecutionResult {
        let request = &call.request;
        let segments: Vec<&str> = request.path.split('/').skip(1).collect();
        let mut query = request.query.clone();
        if request.scope == XenOrchestraPoolScope::Collection {
            let own = query
                .iter()
                .find(|(name, _)| name == "filter")
                .map(|(_, value)| value.clone());
            let scoped = scope_filter_to_pool(own.as_deref(), &call.pool_id);
            match query.iter_mut().find(|(name, _)| name == "filter") {
                Some(entry) => entry.1 = scoped,
                None => query.push(("filter".to_string(), scoped)),
            }
        }
        // What belongs to an object is read once its object is known to be the pool's.
        if let XenOrchestraPoolScope::Object { collection, id } = &request.scope {
            if segments.len() > 2 {
                if let Err(refused) = self
                    .read_object(call, ca, collection, id, deadline_ms)
                    .await
                {
                    return never_ran(&refused);
                }
            }
        }
        let sent = match self
            .send(XoSend {
                connection: &call.connection,
                ca,
                token: &call.connection.read_token,
                method: XenOrchestraApiMethod::Get,
                path: build_xo_request_path(&request.path, &query),
                body: None,
                timeout_in_ms: self.remaining_ms(deadline_ms),
            })
            .await
        {
            Ok(sent) => sent,
            Err(err) => return describe_transport_failure(call, &err),
        };
        let response = &sent.response;
        if (300..400).contains(&response.status_code) {
            return describe_redirect(call, response);
        }
        if !(200..300).contains(&response.status_code) {
            return describe_http_failure(call, &sent, false);
        }
        if response.truncated {
            return finish(
                call,
                true,
                0,
                &format!("[Xen Orchestra's answer is larger than {MAX_XO_RESPONSE_BYTES} bytes, so the agent does not print it. Ask for less: name the fields you need (fields=name_label,power_state), filter, and limit=N.]"),
                "",
                None,
            );
        }
        let Some(json) = &sent.json else {
            return finish(
                call,
                false,
                1,
                &limit_raw_text(&response.body),
                &format!(
                    "HTTP {}: the answer is not Xen Orchestra's JSON{}",
                    response.status_code,
                    response
                        .content_type
                        .as_deref()
                        .map_or_else(String::new, |kind| format!(" ({})", shorten(kind)))
                ),
                Some(format!("Exit code 1: the server at {} answered, but not as Xen Orchestra's REST API does (its answer is not JSON). Check that {XO_ADDRESS_ENV} is Xen Orchestra's own address (6.9 or later).", call.connection.endpoint)),
            );
        };
        // One object of another pool is not printed.
        if let XenOrchestraPoolScope::Object { collection, id } = &request.scope {
            if segments.len() == 2 {
                if let Some(object_pool) = pool_of(json).filter(|pool| *pool != call.pool_id) {
                    return finish(
                        call,
                        false,
                        1,
                        "",
                        "",
                        Some(format!(
                            "Exit code 1: {} {id} is in pool {object_pool}, not in pool {}, which this agent serves, so it is not shown. Read it through the AI agent of its own pool.",
                            noun_of(collection),
                            call.pool_id
                        )),
                    );
                }
            }
        }
        finish(call, true, 0, &render(json), "", None)
    }

    /// One object of the pool, read with the read token before what belongs to it is read or
    /// before it is changed: the object, or why the command goes no further (`readObject`).
    async fn read_object(
        &self,
        call: &XoCall,
        ca: &str,
        collection: &str,
        id: &str,
        deadline_ms: i64,
    ) -> XoObjectRead {
        let noun = noun_of(collection);
        let sent = self
            .send(XoSend {
                connection: &call.connection,
                ca,
                token: &call.connection.read_token,
                method: XenOrchestraApiMethod::Get,
                path: build_xo_request_path(&format!("/{collection}/{id}"), &[]),
                body: None,
                timeout_in_ms: XO_SIDE_REQUEST_TIMEOUT_MS.min(self.remaining_ms(deadline_ms)),
            })
            .await
            .map_err(|err| {
                format!(
                    "{} (while reading {noun} {id} first; nothing was changed)",
                    describe_side_transport_failure(&call.connection, &err)
                )
            })?;
        if sent.response.status_code == 404 {
            let said = describe_xo_error(sent.json.as_ref());
            return Err(format!(
                "Xen Orchestra has no {noun} {id}{}: read the pool's {collection} for the UUIDs it has.",
                if said.is_empty() {
                    String::new()
                } else {
                    format!(" ({said})")
                }
            ));
        }
        let Some(object) = sent
            .json
            .clone()
            .filter(|json| sent.response.status_code == 200 && json.is_object())
        else {
            return Err(describe_side_failure(
                &call.connection,
                &sent,
                &format!("read {noun} {id}"),
                false,
            ));
        };
        if let Some(object_pool) = pool_of(&object).filter(|pool| *pool != call.pool_id) {
            return Err(format!(
                "{noun} {id} is in pool {object_pool}, not in pool {}, which this agent serves: it neither reads nor changes another pool's objects.",
                call.pool_id
            ));
        }
        Ok(object)
    }

    async fn run_change(
        &self,
        call: &XoCall,
        ca: &str,
        started_at_ms: i64,
        deadline_ms: i64,
    ) -> ResourceCommandExecutionResult {
        let (Some(change), Some(write_token)) =
            (&call.request.change, call.connection.write_token.as_deref())
        else {
            return never_ran(&format!(
                "\"{}\" names no change the agent can make.",
                call.display_command
            ));
        };
        let noun = noun_of(&change.collection);
        let mut before: Option<XoJson> = None;
        if change.must_be_in_pool || change.already_when.is_some() || change.requires.is_some() {
            let object = match self
                .read_object(call, ca, &change.collection, &change.id, deadline_ms)
                .await
            {
                Ok(object) => object,
                Err(refused) => return never_ran(&refused),
            };
            if let Some(already) = change
                .already_when
                .as_ref()
                .filter(|check| state_matches(&object, check))
            {
                return finish(
                    call,
                    true,
                    0,
                    &format!(
                        "{noun} {} is already {} {}: nothing was changed.",
                        change.id,
                        already.property,
                        describe_state(&object, already.property)
                    ),
                    "",
                    None,
                );
            }
            if let Some(requires) = change
                .requires
                .as_ref()
                .filter(|check| !state_matches(&object, check))
            {
                let state = describe_state(&object, requires.property);
                return never_ran(&format!(
                    "{noun} {} is {state}, but {} needs it {}{}. Nothing was sent.",
                    change.id,
                    change.action,
                    requires
                        .values
                        .iter()
                        .map(show_state_value)
                        .collect::<Vec<_>>()
                        .join(" or "),
                    suggest_instead(&change.action, &state)
                ));
            }
            before = Some(object);
        }
        if let Some(destination) = &change.destination_host_id {
            if let Err(refused) = self
                .read_object(call, ca, "hosts", destination, deadline_ms)
                .await
            {
                return never_ran(&refused);
            }
            let current = before
                .as_ref()
                .and_then(|object| object.str_of("$container"))
                .map(str::to_lowercase);
            if current.as_deref() == Some(destination.as_str()) {
                return never_ran(&format!(
                    "VM {} already runs on host {destination}: name another host of the pool as hostId. Nothing was sent.",
                    change.id
                ));
            }
        }
        let body = XoJson::Object(
            call.request
                .body
                .clone()
                .unwrap_or_default()
                .into_iter()
                .map(|(name, value)| (name, XoJson::String(value)))
                .collect(),
        );
        let sent = match self
            .send(XoSend {
                connection: &call.connection,
                ca,
                token: write_token,
                method: XenOrchestraApiMethod::Post,
                path: build_xo_request_path(&call.request.path, &[]),
                body: Some(json::stringify(&body)),
                timeout_in_ms: self.remaining_ms(deadline_ms),
            })
            .await
        {
            Ok(sent) => sent,
            Err(err) => return describe_transport_failure(call, &err),
        };
        let response = &sent.response;
        if (300..400).contains(&response.status_code) {
            return describe_redirect(call, response);
        }
        if !(200..300).contains(&response.status_code) {
            return describe_http_failure(call, &sent, true);
        }
        let task_id = read_task_id(&sent);
        let accepted = sent.json.as_ref().map(render).unwrap_or_default();
        let Some(task_id) = task_id else {
            // A synchronous answer (204, or 201 with the result): the change is done.
            return self
                .finish_change(call, change, ca, deadline_ms, &accepted, None)
                .await;
        };
        let task = self
            .follow_task(call, ca, &task_id, started_at_ms, deadline_ms)
            .await;
        if task.state == TaskState::Failure {
            let stdout: Vec<&str> = [accepted.as_str(), task.summary.as_str()]
                .into_iter()
                .filter(|part| !part.is_empty())
                .collect();
            return finish(
                call,
                false,
                1,
                &stdout.join("\n\n"),
                "",
                Some(format!(
                    "Exit code 1: Xen Orchestra's task {task_id} failed: {}",
                    task.failure.as_deref().unwrap_or("(no reason given)")
                )),
            );
        }
        self.finish_change(call, change, ca, deadline_ms, &accepted, Some(&task))
            .await
    }

    /// A change that went through: what Xen Orchestra answered, its task, and the object's
    /// state now, read again with the read token (`finishChange`).
    async fn finish_change(
        &self,
        call: &XoCall,
        change: &XenOrchestraChange,
        ca: &str,
        deadline_ms: i64,
        accepted: &str,
        task: Option<&TaskOutcome>,
    ) -> ResourceCommandExecutionResult {
        let mut after = String::new();
        let task_succeeded = task.is_none_or(|task| task.state == TaskState::Success);
        if change.collection != "schedules"
            && task_succeeded
            && deadline_ms - self.runtime.now_ms() > TASK_WAIT_HEADROOM_MS
        {
            let read = self
                .send(XoSend {
                    connection: &call.connection,
                    ca,
                    token: &call.connection.read_token,
                    method: XenOrchestraApiMethod::Get,
                    path: build_xo_request_path(
                        &format!("/{}/{}", change.collection, change.id),
                        &[],
                    ),
                    body: None,
                    timeout_in_ms: XO_SIDE_REQUEST_TIMEOUT_MS.min(self.remaining_ms(deadline_ms)),
                })
                .await;
            // The change itself went through; its new state is a courtesy.
            if let Ok(sent) = read {
                if let Some(object) = sent
                    .json
                    .as_ref()
                    .filter(|json| sent.response.status_code == 200 && json.is_object())
                {
                    let facts: Vec<String> = [
                        "name_label",
                        "power_state",
                        "$container",
                        "attached",
                        "enabled",
                    ]
                    .iter()
                    .filter_map(|property| match object.get(property) {
                        Some(XoJson::String(text)) => Some(format!("{property}: {text}")),
                        Some(XoJson::Bool(flag)) => Some(format!("{property}: {flag}")),
                        _ => None,
                    })
                    .collect();
                    if !facts.is_empty() {
                        after = format!(
                            "{} {} now: {}",
                            noun_of(&change.collection),
                            change.id,
                            facts.join(", ")
                        );
                    }
                }
            }
        }
        let parts: Vec<&str> = [
            accepted,
            task.map_or("", |task| task.summary.as_str()),
            after.as_str(),
        ]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect();
        finish(call, true, 0, &parts.join("\n\n"), "", None)
    }

    /// The task a change started, polled with the read token until it ends or the budget (less
    /// headroom) runs out. A poll that fails ends the wait, not the command (`followTask`).
    async fn follow_task(
        &self,
        call: &XoCall,
        ca: &str,
        task_id: &str,
        started_at_ms: i64,
        deadline_ms: i64,
    ) -> TaskOutcome {
        let follow_command = format!("xo-cli rest get tasks/{task_id}");
        loop {
            let remaining_ms = deadline_ms - TASK_WAIT_HEADROOM_MS - self.runtime.now_ms();
            if remaining_ms <= 0 {
                let waited = self.runtime.now_ms() - started_at_ms;
                let waited_seconds = js_round_tenths(waited);
                return TaskOutcome {
                    state: TaskState::Pending,
                    failure: None,
                    summary: format!("Xen Orchestra's task {task_id} was still running when the agent stopped waiting ({waited_seconds} s after the change was sent). Follow it with: {follow_command}"),
                };
            }
            let sent = match self
                .send(XoSend {
                    connection: &call.connection,
                    ca,
                    token: &call.connection.read_token,
                    method: XenOrchestraApiMethod::Get,
                    path: build_xo_request_path(&format!("/tasks/{task_id}"), &[]),
                    body: None,
                    timeout_in_ms: XO_SIDE_REQUEST_TIMEOUT_MS.min(remaining_ms),
                })
                .await
            {
                Ok(sent) => sent,
                Err(err) => {
                    return TaskOutcome {
                        state: TaskState::Unknown,
                        failure: None,
                        summary: format!(
                            "The agent could not follow Xen Orchestra's task {task_id} ({}). Check it with: {follow_command}",
                            shorten(&err.message)
                        ),
                    }
                }
            };
            let Some(task) = sent
                .json
                .as_ref()
                .filter(|json| sent.response.status_code == 200 && json.is_object())
            else {
                let said = describe_xo_error(sent.json.as_ref());
                return TaskOutcome {
                    state: TaskState::Unknown,
                    failure: None,
                    summary: format!(
                        "The agent could not follow Xen Orchestra's task {task_id} (HTTP {}{}). Check it with: {follow_command}",
                        sent.response.status_code,
                        if said.is_empty() {
                            String::new()
                        } else {
                            format!(": {said}")
                        }
                    ),
                };
            };
            let status = task.str_of("status");
            if status == Some("success") {
                return TaskOutcome {
                    state: TaskState::Success,
                    failure: None,
                    summary: format!("Xen Orchestra's task {task_id} finished: success"),
                };
            }
            if let Some(status @ ("failure" | "interrupted")) = status {
                let result = task.get("result").filter(|result| result.is_object());
                let message = result
                    .and_then(|result| result.str_of("message"))
                    .map(shorten)
                    .unwrap_or_else(|| {
                        if status == "interrupted" {
                            "Xen Orchestra stopped before the task ended".to_string()
                        } else {
                            String::new()
                        }
                    });
                let code = result
                    .and_then(|result| result.str_of("code"))
                    .unwrap_or("")
                    .to_string();
                let parts: Vec<&str> = [
                    message.as_str(),
                    if !code.is_empty() && !message.contains(code.as_str()) {
                        code.as_str()
                    } else {
                        ""
                    },
                ]
                .into_iter()
                .filter(|part| !part.is_empty())
                .collect();
                let failure = if parts.is_empty() {
                    status.to_string()
                } else {
                    parts.join(" - ")
                };
                let failure = redact_text(&failure);
                return TaskOutcome {
                    state: TaskState::Failure,
                    summary: format!(
                        "Xen Orchestra's task {task_id} {}: {failure}",
                        if status == "interrupted" {
                            "was interrupted"
                        } else {
                            "failed"
                        }
                    ),
                    failure: Some(failure),
                };
            }
            let pause_ms = self
                .runtime
                .poll_interval_ms
                .min(deadline_ms - TASK_WAIT_HEADROOM_MS - self.runtime.now_ms());
            if pause_ms > 0 {
                (self.runtime.sleep)(Duration::from_millis(u64::try_from(pause_ms).unwrap_or(0)))
                    .await;
            }
        }
    }

    // ---- The read token ------------------------------------------------------------------

    /// `None` when the read token is known (within `READ_TOKEN_CHECK_TTL_MS`) to read and only
    /// read; else why nothing may run (`ensureReadTokenIsReadOnly`).
    async fn ensure_read_token_is_read_only(
        &self,
        connection: &XoConnection,
        ca: &str,
    ) -> Option<String> {
        let key = read_token_key(connection);
        let now = self.runtime.now_ms();
        let fresh = READ_TOKEN_CHECKS.lock().get(&key).is_some_and(|cached| {
            cached.problem.is_none() && now - cached.checked_at_ms < READ_TOKEN_CHECK_TTL_MS
        });
        if fresh {
            return None;
        }
        let check = self.check_read_token(connection, ca).await;
        let problem = check.problem.clone();
        READ_TOKEN_CHECKS.lock().insert(key, check);
        problem
    }

    /// Who the read token is, and what its user may do: an administrator may do anything
    /// whatever the roles say, so may a user whose privileges allow any action but read
    /// (`checkReadToken`).
    pub(super) async fn check_read_token(
        &self,
        connection: &XoConnection,
        ca: &str,
    ) -> ReadTokenCheck {
        let checked_at_ms = self.runtime.now_ms();
        let role = match self
            .read_token_role(connection, ca, &connection.read_token, XO_READ_TOKEN_ENV)
            .await
        {
            Ok(role) => role,
            Err(problem) => {
                return ReadTokenCheck {
                    checked_at_ms,
                    problem: Some(problem.problem),
                    role: None,
                }
            }
        };
        let who = role
            .user_name
            .as_deref()
            .map_or_else(String::new, |name| format!(" ({name})"));
        // No colon in these: the redactor would read what follows as the token's value.
        let problem = if role.is_administrator {
            Some(format!("{XO_READ_TOKEN_ENV} belongs to a Xen Orchestra administrator{who}, whom Xen Orchestra lets change anything whatever their roles. The agent reads only with a token Xen Orchestra keeps read-only, so it runs nothing until then. Create a user, give it a copy of the built-in Read only role and nothing else, and set {XO_READ_TOKEN_ENV} to a token of that user."))
        } else if !role.changes.is_empty() {
            Some(format!(
                "{XO_READ_TOKEN_ENV} belongs to a user{who} whose roles allow changes ({}). The agent reads only with a token Xen Orchestra keeps read-only, so it runs nothing until then. Give that user a copy of the built-in Read only role and nothing else (fixes use {XO_WRITE_TOKEN_ENV}, a token of another user).",
                describe_changes(&role.changes)
            ))
        } else {
            None
        };
        ReadTokenCheck {
            checked_at_ms,
            problem,
            role: Some(role),
        }
    }

    /// A token's user and what it may change: `GET /users/me` (a 307 to the user's own address,
    /// followed once, only there), then that user's effective privileges (`readTokenRole`).
    pub(super) async fn read_token_role(
        &self,
        connection: &XoConnection,
        ca: &str,
        token: &str,
        token_name: &str,
    ) -> Result<XoTokenRole, XoTokenRoleProblem> {
        let get = |path: String| {
            self.send(XoSend {
                connection,
                ca,
                token,
                method: XenOrchestraApiMethod::Get,
                path,
                body: None,
                timeout_in_ms: XO_SIDE_REQUEST_TIMEOUT_MS,
            })
        };
        let unanswered = |err: XoTransportError| XoTokenRoleProblem {
            answered: false,
            problem: describe_side_transport_failure(connection, &err),
        };
        let mut me = get(format!("{XO_REST_API_BASE_PATH}/users/me"))
            .await
            .map_err(unanswered)?;
        if (300..400).contains(&me.response.status_code) {
            let location = me.response.location.clone().unwrap_or_default();
            if !is_own_user_location(&location) {
                return Err(XoTokenRoleProblem {
                    answered: true,
                    problem: format!("Xen Orchestra at {} sent {XO_REST_API_BASE_PATH}/users/me somewhere the agent does not follow, so it cannot tell what {token_name} may do.", connection.endpoint),
                });
            }
            me = get(location).await.map_err(unanswered)?;
        }
        let Some(user) = me
            .json
            .clone()
            .filter(|json| me.response.status_code == 200 && json.is_object())
        else {
            return Err(XoTokenRoleProblem {
                // A server error says nothing about the token.
                answered: me.response.status_code < 500,
                problem: describe_side_failure(
                    connection,
                    &me,
                    &format!("say who {token_name} belongs to"),
                    token_name == XO_WRITE_TOKEN_ENV,
                ),
            });
        };
        let name_value = ["name", "email", "username"]
            .iter()
            .filter_map(|key| user.get(key))
            .find(|value| value.is_truthy())
            .or_else(|| user.get("username"));
        let user_name = match name_value {
            Some(XoJson::String(name)) if !ou_resource_policy::core::js_trim(name).is_empty() => {
                let shortened = shorten(ou_resource_policy::core::js_trim(name));
                Some(ou_resource_policy::core::utf16_prefix(&shortened, 120).to_string())
            }
            _ => None,
        };
        if user.get("permission") == Some(&XoJson::String("admin".to_string())) {
            return Ok(XoTokenRole {
                user_name,
                is_administrator: true,
                changes: vec!["*:*".to_string()],
            });
        }
        let Some(user_id) = user
            .str_of("id")
            .filter(|id| is_user_id(id))
            .map(str::to_string)
        else {
            return Err(XoTokenRoleProblem {
                answered: true,
                problem: format!("Xen Orchestra at {} named no user for {token_name}, so the agent cannot tell what it may do.", connection.endpoint),
            });
        };
        let privileges = get(build_xo_request_path(
            &format!("/users/{user_id}/acl-privileges"),
            &[("fields".to_string(), "action,resource,effect".to_string())],
        ))
        .await
        .map_err(unanswered)?;
        if privileges.response.status_code != 200 {
            return Err(XoTokenRoleProblem {
                answered: privileges.response.status_code < 500,
                problem: format!("Xen Orchestra at {} did not list what {token_name} may do (HTTP {}): the agent needs Xen Orchestra 6.9 or later, whose roles keep a token read-only.", connection.endpoint, privileges.response.status_code),
            });
        }
        Ok(XoTokenRole {
            user_name,
            is_administrator: false,
            changes: read_allowed_changes(privileges.json.as_ref()),
        })
    }
}

/// `Math.round(ms / 100) / 10`, as JavaScript prints it.
fn js_round_tenths(ms: i64) -> String {
    #[allow(clippy::cast_precision_loss)]
    let tenths = (ms as f64 / 100.0 + 0.5).floor() / 10.0;
    ou_resource_policy::xcp_ng_filter::js_number_to_string(tenths)
}

/// The task an action answered with (202 `{"taskId"}` and its Location), or `None`
/// (`readTaskId`).
fn read_task_id(sent: &XoSent) -> Option<String> {
    if let Some(task_id) = sent
        .json
        .as_ref()
        .filter(|json| json.is_object())
        .and_then(|json| json.str_of("taskId"))
        .filter(|id| is_task_id(id))
    {
        return Some(task_id.to_string());
    }
    let prefix = format!("{XO_REST_API_BASE_PATH}/tasks/");
    sent.response
        .location
        .as_deref()
        .and_then(|location| location.strip_prefix(prefix.as_str()))
        .filter(|id| is_task_id(id))
        .map(str::to_string)
}
