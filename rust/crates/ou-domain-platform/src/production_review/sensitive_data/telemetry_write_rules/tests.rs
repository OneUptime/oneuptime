//! Node's `TelemetryWriteRules.test.ts` and `TelemetryWriteRulesSessionTags.test.ts`: what a
//! change writes to telemetry - a log call, a span's attribute, a metric's label, a prompt to an
//! AI provider, an exception and a recorded session's identity and tags - in each language a
//! service is written in.

use super::super::candidate::SensitiveDataCandidate;
use super::super::code::code_language;
use super::super::patch::read_patch_lines;
use super::*;
use crate::data_security::risk::Sensitivity;
use ou_ai::production_review::sensitive_report::{
    ProductionReviewLeakSuggestionJson, SensitiveDataLeakKind,
};

fn writes_in(path: &str, lines: &[&str]) -> Vec<SensitiveDataCandidate> {
    let mut patch = vec![format!("@@ -0,0 +1,{} @@", lines.len())];
    patch.extend(lines.iter().map(|line| format!("+{line}")));
    let matcher = SensitiveNameMatcher::default();
    let lines = read_patch_lines(Some(&patch.join("\n")));
    find_telemetry_writes(TelemetryWritesInput {
        path,
        lines: &lines,
        matcher: &matcher,
    })
}

fn subjects_in(path: &str, lines: &[&str]) -> Vec<String> {
    writes_in(path, lines)
        .into_iter()
        .map(|point| point.subject)
        .collect()
}

fn only_point(path: &str, lines: &[&str]) -> SensitiveDataCandidate {
    let mut points = writes_in(path, lines);
    assert_eq!(points.len(), 1, "{path}: {lines:?} gave {points:?}");
    points.remove(0)
}

fn sink(name: &str) -> Option<SensitiveDataSink> {
    get_sink(SinkQuery {
        name,
        ..SinkQuery::default()
    })
}

fn suggestion(
    line: &str,
    replacement: &str,
    at: u64,
) -> Option<ProductionReviewLeakSuggestionJson> {
    Some(ProductionReviewLeakSuggestionJson {
        start_line: at,
        end_line: at,
        original: vec![line.to_string()],
        replacement: vec![replacement.to_string()],
        is_by_ai: false,
    })
}

#[test]
fn a_log_of_an_email_is_a_point_with_its_fix_and_the_line_without_it() {
    let point = only_point(
        "src/signup.ts",
        &[
            "export async function signup(email: string): Promise<void> {",
            "  logger.info(\"signup\", { email });",
            "}",
        ],
    );
    assert_eq!(point.kind, SensitiveDataLeakKind::Telemetry);
    assert_eq!(point.check_id, "sensitive-data-in-telemetry");
    assert_eq!(point.sink, Some(SensitiveDataSink::Log));
    assert_eq!(point.line, 2);
    assert_eq!(point.subject, "email");
    assert_eq!(point.where_.as_deref(), Some("logger.info"));
    assert_eq!(point.sensitivity, Sensitivity::Confidential);
    assert!(!point.is_blocking);
    assert_eq!(point.location.as_deref(), Some("attributes.email"));
    assert_eq!(
        point.text,
        "Writes an email address to a log: `email`, in `logger.info`."
    );
    assert_eq!(
        point.fix,
        "Leave `email` out, or write a hash of it when you need to tell values apart."
    );
    assert_eq!(
        point.suggestion,
        suggestion(
            "  logger.info(\"signup\", { email });",
            "  logger.info(\"signup\");",
            2
        )
    );
}

#[test]
fn a_key_a_message_a_password_and_restricted_data() {
    let point = only_point(
        "src/signup.js",
        &["logger.debug({ email: user.email, plan: user.plan });"],
    );
    assert_eq!(point.subject, "email");
    assert_eq!(
        point.suggestion.map(|suggestion| suggestion.replacement),
        Some(vec!["logger.debug({ plan: user.plan });".to_string()])
    );
    let message = only_point("src/signup.ts", &["console.log(`signup ${user.email}`);"]);
    assert_eq!(message.subject, "user.email");
    assert_eq!(message.location.as_deref(), Some("body"));
    assert_eq!(message.suggestion, None);
    let password = only_point(
        "api/routes/login.js",
        &["console.error(\"login failed\", { username, password });"],
    );
    assert_eq!(password.check_id, "secrets-in-telemetry");
    assert_eq!(password.subject, "password");
    assert_eq!(password.sensitivity, Sensitivity::Restricted);
    assert!(password.is_blocking);
    assert_eq!(
        password.fix,
        "Leave `password` out: everyone who reads the telemetry could read the secret."
    );
    let ssn = only_point(
        "src/applicant.ts",
        &["logger.warn(\"applicant\", { ssn: applicant.ssn });"],
    );
    assert_eq!(ssn.check_id, "sensitive-data-in-telemetry");
    assert_eq!(ssn.sensitivity, Sensitivity::Restricted);
    assert!(ssn.is_blocking);
}

#[test]
fn a_log_in_each_language() {
    for (path, line, subjects) in [
        (
            "app/signup.py",
            "logger.info(\"signup %s\", email)",
            vec!["email"],
        ),
        (
            "app/signup.py",
            "log.info(f\"signup {user.email}\")",
            vec!["user.email"],
        ),
        (
            "app/signup.py",
            "logger.info(\"signup\", extra={\"email\": email})",
            vec!["email"],
        ),
        (
            "app/models/user.rb",
            "Rails.logger.info \"reset #{reset_token}\"",
            vec!["reset_token"],
        ),
        (
            "pkg/auth/login.go",
            "log.Printf(\"login %s %s\", user, password)",
            vec!["password"],
        ),
        (
            "pkg/auth/login.go",
            "logger.Info(\"signup\", \"email\", email)",
            vec!["email"],
        ),
        (
            "src/main/java/Signup.java",
            "logger.info(\"signup {}\", customer.getEmail());",
            vec!["customer.email"],
        ),
        (
            "Signup.cs",
            "_logger.LogInformation($\"Signup {user.Email}\");",
            vec!["user.Email"],
        ),
        ("Signup.kt", "log.info(\"signup $email\")", vec!["email"]),
        (
            "src/Signup.php",
            "$logger->info(\"signup {$user->email}\");",
            vec!["user.email"],
        ),
        (
            "src/signup.rs",
            "info!(\"signup {}\", email);",
            vec!["email"],
        ),
        (
            "Signup.swift",
            "logger.info(\"signup \\(email)\")",
            vec!["email"],
        ),
        (
            "lib/signup.dart",
            "log.info('signup $email');",
            vec!["email"],
        ),
        (
            "lib/signup.dart",
            "log.info(\"signup ${user.email}\");",
            vec!["user.email"],
        ),
    ] {
        assert_eq!(subjects_in(path, &[line]), subjects, "{path}: {line}");
    }
    assert_eq!(
        subjects_in(
            "src/signup.ts",
            &[
                "logger.info(",
                "  \"signup\",",
                "  {",
                "    plan,",
                "    email,",
                "  },",
                ");",
            ]
        ),
        vec!["email"]
    );
}

#[test]
fn what_is_no_leak() {
    for lines in [
        vec!["logger.info(\"signup\", { userId });"],
        vec!["logger.info(\"sent\", { emailTemplate });"],
        vec!["logger.info(\"signup\", { email: hash(email) });"],
        vec!["logger.info(\"signup\", { email: maskEmail(email) });"],
        vec!["logger.info(\"sent\", { emailCount: emails.length });"],
        vec!["logger.info(\"signup\", { hasEmail: Boolean(email) });"],
        vec!["logger.info(\"Sending the password reset email\");"],
        vec!["logger.info(\"usage\", { promptTokens, completionTokens });"],
        vec!["logger.info(\"signup\", { email: null });"],
        vec![
            "dialog.open(email);",
            "catalog.add(email);",
            "emails.push(email);",
        ],
        vec!["logger.info(\"bounce\", { email: bounce.status });"],
        vec![
            "logger.info(\"signup\", { email }); // oneuptime:not-sensitive",
            "// oneuptime:not-sensitive: the address is the support inbox's",
            "logger.info(\"support\", { email: SUPPORT_EMAIL });",
        ],
    ] {
        assert!(writes_in("src/signup.ts", &lines).is_empty(), "{lines:?}");
    }
    let matcher = SensitiveNameMatcher::default();
    let shown = read_patch_lines(Some(
        "@@ -10,3 +10,3 @@\n logger.info(\"signup\", { email });\n-logger.info(\"plan\", { plan, email });\n+logger.info(\"plan\", { plan });",
    ));
    assert!(find_telemetry_writes(TelemetryWritesInput {
        path: "src/signup.ts",
        lines: &shown,
        matcher: &matcher,
    })
    .is_empty());
}

#[test]
fn a_span_a_metric_and_a_prompt() {
    let span = only_point(
        "src/tracing.ts",
        &["span.setAttribute(\"user.email\", email);"],
    );
    assert_eq!(span.sink, Some(SensitiveDataSink::Span));
    assert_eq!(span.subject, "user.email");
    assert_eq!(
        span.text,
        "Writes an email address to a span: `user.email`, in `span.setAttribute`."
    );
    assert_eq!(
        subjects_in(
            "app/tracing.py",
            &["span.set_attribute(\"ssn\", applicant.ssn)"]
        ),
        vec!["ssn"]
    );
    let metric = only_point(
        "src/metrics.ts",
        &["signupCounter.add(1, { email: user.email });"],
    );
    assert_eq!(metric.sink, Some(SensitiveDataSink::Metric));
    assert_eq!(
        metric.text,
        "Puts an email address in a metric label: `email`, in `signupCounter.add`."
    );
    let prompt = only_point(
        "src/summary.ts",
        &[
            "const answer = await openai.chat.completions.create({",
            "  model: \"gpt-4o\",",
            "  messages: [{ role: \"user\", content: `Summarize: ${patient.diagnosisCode}` }],",
            "});",
        ],
    );
    assert_eq!(prompt.sink, Some(SensitiveDataSink::AiPrompt));
    assert_eq!(prompt.check_id, "sensitive-data-to-ai");
    assert_eq!(prompt.subject, "patient.diagnosisCode");
    assert_eq!(prompt.line, 3);
    assert_eq!(prompt.fix, "Leave `patient.diagnosisCode` out of the prompt, or put a placeholder in its place that the answer does not need.");
}

#[test]
fn a_whole_object_a_redaction_helper_and_one_point_a_line_and_name() {
    let body = only_point("src/routes.ts", &["logger.info(\"request\", req.body);"]);
    assert!(body.is_whole_object);
    assert_eq!(body.subject, "req.body");
    assert!(!body.is_blocking);
    assert_eq!(
        body.fix,
        "Write only the fields you need, by name, and none of its secrets."
    );
    assert!(body.text.contains("a whole request body"));
    let headers = only_point(
        "src/routes.ts",
        &["logger.info(\"request\", { headers: req.headers });"],
    );
    assert!(headers.is_whole_object);
    assert_eq!(headers.sensitivity, Sensitivity::Restricted);
    assert!(headers.is_blocking);
    assert_eq!(headers.location.as_deref(), Some("attributes.headers"));
    let helped = writes_in(
        "src/signup.ts",
        &[
            "logger.info(\"signup\", { email: redactEmail(email) });",
            "logger.info(\"welcome\", { email });",
        ],
    );
    assert_eq!(helped.len(), 1);
    assert_eq!(helped[0].line, 2);
    assert_eq!(
        helped[0].fix,
        "Pass `email` through `redactEmail` first, as this change does elsewhere, or leave it out."
    );
    assert_eq!(
        subjects_in(
            "src/signup.ts",
            &["logger.info(`${email} signed up`, { email });"]
        ),
        vec!["email"]
    );
    assert_eq!(
        subjects_in(
            "src/signup.ts",
            &[
                "logger.info(\"one\", { email });",
                "logger.info(\"two\", { email });"
            ]
        ),
        vec!["email", "email"]
    );
}

#[test]
fn what_a_call_writes_to() {
    for (name, expected) in [
        ("logger.info", SensitiveDataSink::Log),
        ("this.logger.warn", SensitiveDataSink::Log),
        ("_logger.LogError", SensitiveDataSink::Log),
        ("console.error", SensitiveDataSink::Log),
        ("span.setAttribute", SensitiveDataSink::Span),
        ("span.setAttributes", SensitiveDataSink::Span),
        ("requestCounter.add", SensitiveDataSink::Metric),
        ("anthropic.messages.create", SensitiveDataSink::AiPrompt),
        ("fmt.Errorf", SensitiveDataSink::Exception),
        ("status.Errorf", SensitiveDataSink::Exception),
        ("errors.New", SensitiveDataSink::Exception),
        ("pkgerrors.Wrapf", SensitiveDataSink::Exception),
        ("Sentry.captureException", SensitiveDataSink::Exception),
        ("Sentry.captureMessage", SensitiveDataSink::Exception),
        ("Sentry.setUser", SensitiveDataSink::Exception),
        (
            "Sentry.Context.set_user_context",
            SensitiveDataSink::Exception,
        ),
        ("sentry_sdk.set_tag", SensitiveDataSink::Exception),
        ("scope.setTag", SensitiveDataSink::Exception),
        ("hub.captureException", SensitiveDataSink::Exception),
        ("Bugsnag.notify", SensitiveDataSink::Exception),
        ("rollbar.error", SensitiveDataSink::Exception),
        ("Honeybadger.notify", SensitiveDataSink::Exception),
        ("newrelic.noticeError", SensitiveDataSink::Exception),
        ("span.recordException", SensitiveDataSink::Exception),
        ("activity.AddException", SensitiveDataSink::Exception),
        (
            "telemetryClient.TrackException",
            SensitiveDataSink::Exception,
        ),
        ("captureException", SensitiveDataSink::Exception),
        ("set_user", SensitiveDataSink::Exception),
        ("panic", SensitiveDataSink::Exception),
        ("log.Errorf", SensitiveDataSink::Log),
        ("logger.Errorf", SensitiveDataSink::Log),
        ("logger.error", SensitiveDataSink::Log),
        ("span.setTag", SensitiveDataSink::Span),
        ("tracer.setUser", SensitiveDataSink::Span),
    ] {
        assert_eq!(sink(name), Some(expected), "{name}");
    }
    for name in [
        "dialog.info",
        "catalog.add",
        "list.add",
        "user.create",
        "info",
        "setUser",
        "this.setUser",
        "store.setContext",
        "scope.render",
        "errors.push",
        "ModelState.AddModelError",
        "handleError",
        "controller.abort",
        "identify",
        "setUserId",
        "setUserID",
        "auth.identify",
        "user.identify",
        "people.set",
        "posthog.capture",
        "LogRocket.track",
        "recorder.start",
        "fs.readFile",
        "analytics.identify",
        "clarity.identify",
    ] {
        assert_eq!(sink(name), None, "{name}");
    }
    let macro_sink = |name: &str| {
        get_sink(SinkQuery {
            name,
            is_macro: true,
            ..SinkQuery::default()
        })
    };
    assert_eq!(macro_sink("info"), Some(SensitiveDataSink::Log));
    assert_eq!(macro_sink("error"), Some(SensitiveDataSink::Log));
    assert_eq!(macro_sink("vec"), None);
    for name in ["bail", "anyhow", "panic", "ensure", "eyre"] {
        assert_eq!(
            macro_sink(name),
            Some(SensitiveDataSink::Exception),
            "{name}"
        );
    }
    let made = |name: &str| {
        get_sink(SinkQuery {
            name,
            is_constructor: true,
            ..SinkQuery::default()
        })
    };
    assert_eq!(made("Error"), Some(SensitiveDataSink::Exception));
    assert_eq!(
        made("errors.NotFoundException"),
        Some(SensitiveDataSink::Exception)
    );
    assert_eq!(made("Customer"), None);
    assert_eq!(made("LogRocket.identify"), None);
    for name in ["createError", "Boom.notFound", "ValueError"] {
        assert_eq!(
            get_sink(SinkQuery {
                name,
                is_thrown: true,
                ..SinkQuery::default()
            }),
            Some(SensitiveDataSink::Exception),
            "{name}"
        );
    }
    let read = |name: &str, is_constructor: bool| {
        read_sink(SinkQuery {
            name,
            is_constructor,
            ..SinkQuery::default()
        })
    };
    let report = ReadSink {
        is_error_report: true,
        ..ReadSink::plain(SensitiveDataSink::Exception)
    };
    assert_eq!(read("Sentry.setUser", false), Some(report));
    assert_eq!(
        read("fmt.Errorf", false),
        Some(ReadSink::plain(SensitiveDataSink::Exception))
    );
    assert_eq!(
        read("Error", true),
        Some(ReadSink::plain(SensitiveDataSink::Exception))
    );
    for (name, is_class) in [
        ("Error", true),
        ("TypeError", true),
        ("IllegalArgumentException", true),
        ("errors.NotFoundException", true),
        ("handleError", false),
        ("ErrorBoundary", false),
        ("ValidationErrors", false),
        ("error", false),
    ] {
        assert_eq!(is_exception_class_name(name), is_class, "{name}");
    }
}

#[test]
fn the_line_without_one_entry() {
    for (line, key, expected) in [
        (
            "logger.info(\"signup\", { email, plan });",
            "email",
            "logger.info(\"signup\", { plan });",
        ),
        (
            "logger.info({ email: user.email, plan })",
            "email",
            "logger.info({ plan })",
        ),
        (
            "logger.info(\"signup\", { \"email\": email, plan });",
            "email",
            "logger.info(\"signup\", { plan });",
        ),
        (
            "logger.info(\"signup\", { email });",
            "email",
            "logger.info(\"signup\");",
        ),
    ] {
        assert_eq!(
            without_entry(line, key).as_deref(),
            Some(expected),
            "{line}"
        );
    }
    for (line, key) in [
        ("logger.info({ email })", "email"),
        ("logger.info(\"x\", { user: { email } })", "email"),
        ("logger.info(\"x\", { plan })", "email"),
        ("logger.info(\"x\", email)", "email"),
    ] {
        assert_eq!(without_entry(line, key), None, "{line}");
    }
}

#[test]
fn lines_the_author_wrote_are_read_in_line_with_them() {
    for line in [
        "logger.info(\"x\", { email,".to_string(),
        "logger.info((((((((((((((((((((".to_string(),
        format!("logger.info({}email)", "a.".repeat(400)),
    ] {
        crate::production_review::assert_in_line_with_input(
            &line,
            &|count| vec![line.clone(); count],
            2000,
            &|lines| {
                let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
                writes_in("src/many.ts", &lines);
            },
        );
    }
}

#[test]
fn an_exceptions_message_in_each_language() {
    let point = only_point(
        "src/accounts.ts",
        &[
            "export function find(email: string): Account {",
            "  throw new Error(`no account for ${email}`);",
            "}",
        ],
    );
    assert_eq!(point.sink, Some(SensitiveDataSink::Exception));
    assert_eq!(point.line, 2);
    assert_eq!(point.where_.as_deref(), Some("Error"));
    assert_eq!(point.location.as_deref(), Some("message"));
    assert_eq!(
        point.text,
        "Writes an email address to an exception's message: `email`, in `Error`."
    );
    assert_eq!(
        point.fix,
        "Leave `email` out of the exception: name the field it is about, never what it holds."
    );
    assert_eq!(point.suggestion, None);
    let card = only_point(
        "app/payments/cards.py",
        &[
            "def charge(card_number: str) -> None:",
            "    raise ValueError(f\"bad card {card_number}\")",
        ],
    );
    assert_eq!(card.subject, "card_number");
    assert_eq!(card.sensitivity, Sensitivity::Restricted);
    assert!(card.is_blocking);
    assert_eq!(
        card.text,
        "Writes a card number to an exception's message: `card_number`, in `ValueError`."
    );
    let secret = only_point(
        "src/payments.js",
        &["throw new Error(`Payment provider refused the charge for key ${apiKey}`);"],
    );
    assert_eq!(secret.check_id, "secrets-in-telemetry");
    assert_eq!(secret.subject, "apiKey");
    assert!(secret.is_blocking);
    for (path, line, where_) in [
        (
            "src/accounts.ts",
            "throw new Error(`no account for ${email}`);",
            "Error",
        ),
        (
            "src/accounts.js",
            "throw Error('no account for ' + email);",
            "Error",
        ),
        (
            "src/accounts.js",
            "throw createError(404, `no account for ${email}`);",
            "createError",
        ),
        (
            "src/accounts.js",
            "return next(new NotFoundError(`no account for ${email}`));",
            "NotFoundError",
        ),
        (
            "app/accounts.py",
            "raise LookupError(f\"no account for {email}\")",
            "LookupError",
        ),
        (
            "app/views.py",
            "raise HTTPException(status_code=404, detail=f\"no account for {email}\")",
            "HTTPException",
        ),
        (
            "app/views.py",
            "abort(404, description=f\"no account for {email}\")",
            "abort",
        ),
        (
            "pkg/accounts/find.go",
            "return nil, fmt.Errorf(\"no account for %s\", email)",
            "fmt.Errorf",
        ),
        (
            "pkg/accounts/find.go",
            "return errors.New(\"no account for \" + email)",
            "errors.New",
        ),
        (
            "pkg/accounts/find.go",
            "return nil, status.Errorf(codes.NotFound, \"no account for %s\", email)",
            "status.Errorf",
        ),
        (
            "pkg/accounts/find.go",
            "panic(fmt.Sprintf(\"no account for %s\", email))",
            "panic",
        ),
        (
            "src/main/java/Accounts.java",
            "throw new IllegalArgumentException(\"No account for \" + email);",
            "IllegalArgumentException",
        ),
        (
            "src/main/kotlin/Accounts.kt",
            "throw IllegalStateException(\"No account for $email\")",
            "IllegalStateException",
        ),
        (
            "src/main/scala/Accounts.scala",
            "throw new IllegalArgumentException(s\"No account for $email\")",
            "IllegalArgumentException",
        ),
        (
            "src/Accounts.cs",
            "throw new ArgumentException($\"No account for {email}\", nameof(email));",
            "ArgumentException",
        ),
        (
            "src/Accounts.php",
            "throw new \\InvalidArgumentException(\"No account for {$email}\");",
            "InvalidArgumentException",
        ),
        (
            "app/models/account.rb",
            "raise ArgumentError, \"no account for #{email}\"",
            "raise ArgumentError",
        ),
        (
            "app/models/account.rb",
            "raise \"no account for #{email}\"",
            "raise",
        ),
        (
            "app/models/account.rb",
            "fail AccountMissing, \"no account for #{email}\"",
            "fail AccountMissing",
        ),
        (
            "lib/accounts.ex",
            "raise ArgumentError, message: \"no account for #{email}\"",
            "raise ArgumentError",
        ),
        (
            "src/accounts.rs",
            "bail!(\"no account for {}\", email);",
            "bail",
        ),
        (
            "src/accounts.rs",
            "return Err(anyhow!(\"no account for {email}\"));",
            "anyhow",
        ),
        (
            "Sources/Accounts.swift",
            "throw AccountError.missing(\"no account for \\(email)\")",
            "AccountError.missing",
        ),
        (
            "lib/accounts.dart",
            "throw ArgumentError('no account for $email');",
            "ArgumentError",
        ),
    ] {
        let point = only_point(path, &[line]);
        assert_eq!(
            (
                point.sink,
                point.subject.as_str(),
                point.where_.as_deref(),
                point.location.as_deref(),
                point.text.as_str()
            ),
            (
                Some(SensitiveDataSink::Exception),
                "email",
                Some(where_),
                Some("message"),
                format!(
                    "Writes an email address to an exception's message: `email`, in `{where_}`."
                )
                .as_str()
            ),
            "{path}: {line}"
        );
    }
}

#[test]
fn an_exception_handed_its_value_under_a_key_across_lines_or_with_a_modifier() {
    let keyed = only_point(
        "src/accounts.ts",
        &["throw new AccountError({ email: customer.email, code: 404 });"],
    );
    assert_eq!(keyed.subject, "email");
    assert_eq!(keyed.location.as_deref(), Some("message"));
    assert_eq!(
        keyed.text,
        "Writes an email address to an exception: `email`, in `AccountError`."
    );
    assert_eq!(
        subjects_in(
            "src/accounts.ts",
            &[
                "throw new HttpError(",
                "  404,",
                "  `no account for ${customer.email}`,",
                ");",
            ]
        ),
        vec!["customer.email"]
    );
    for (path, line) in [
        (
            "app/services/customer_lookup.rb",
            "raise ArgumentError, \"unknown customer #{email}\" unless customer",
        ),
        (
            "app/controllers/sessions_controller.rb",
            "logger.info \"signed in #{email}\" if current_user",
        ),
        (
            "app/services/customer_lookup.rb",
            "raise ArgumentError, format(\"unknown %s\", email) if strict",
        ),
    ] {
        assert_eq!(subjects_in(path, &[line]), vec!["email"], "{line}");
    }
    let logged = writes_in(
        "src/accounts.ts",
        &["logger.error(new Error(`no account for ${email}`));"],
    );
    assert_eq!(logged.len(), 1);
    assert_eq!(logged[0].sink, Some(SensitiveDataSink::Log));
}

#[test]
fn an_error_trackers_report_and_a_spans_recorded_exception() {
    let captured = only_point(
        "src/checkout.ts",
        &["Sentry.captureException(error, { extra: { email } });"],
    );
    assert_eq!(captured.sink, Some(SensitiveDataSink::Exception));
    assert_eq!(captured.where_.as_deref(), Some("Sentry.captureException"));
    assert_eq!(captured.location.as_deref(), Some("attributes.email"));
    assert_eq!(
        captured.text,
        "Writes an email address to an error report: `email`, in `Sentry.captureException`."
    );
    assert_eq!(captured.fix, "Leave `email` out of the error report, or send a hash of it when you need to tell values apart.");
    let user = only_point(
        "src/session.ts",
        &["Sentry.setUser({ email, id: user.id });"],
    );
    assert_eq!(
        user.suggestion,
        suggestion(
            "Sentry.setUser({ email, id: user.id });",
            "Sentry.setUser({ id: user.id });",
            1
        )
    );
    let tag = only_point(
        "src/applicants.ts",
        &[
            "Sentry.withScope((scope) => {",
            "  scope.setTag(\"ssn\", ssn);",
            "});",
        ],
    );
    assert_eq!(tag.where_.as_deref(), Some("scope.setTag"));
    assert_eq!(tag.sensitivity, Sensitivity::Restricted);
    assert!(tag.is_blocking);
    assert_eq!(tag.location.as_deref(), Some("attributes.ssn"));
    for (path, line, subject, where_) in [
        ("app/session.py", "sentry_sdk.set_user({\"email\": email})", "email", "sentry_sdk.set_user"),
        ("app/session.py", "set_user({\"email\": email})", "email", "set_user"),
        ("app/session.py", "    scope.set_extra(\"email\", email)", "email", "scope.set_extra"),
        (
            "app/session.py",
            "span.record_exception(error, attributes={\"user.email\": email})",
            "user.email",
            "span.record_exception",
        ),
        (
            "app/controllers/sessions_controller.rb",
            "Sentry.set_user(email: user.email)",
            "email",
            "Sentry.set_user",
        ),
        ("pkg/session/session.go", "scope.SetUser(sentry.User{Email: email})", "Email", "scope.SetUser"),
        ("src/main/java/Session.java", "Sentry.setExtra(\"email\", email);", "email", "Sentry.setExtra"),
        (
            "src/Session.cs",
            "telemetryClient.TrackException(ex, new Dictionary<string, string> { { \"email\", email } });",
            "email",
            "telemetryClient.TrackException",
        ),
        ("src/Session.php", "$scope->setUser(['email' => $email]);", "email", "scope.setUser"),
        (
            "src/session.ts",
            "Bugsnag.notify(error, (event) => { event.addMetadata(\"user\", { email }); });",
            "user.email",
            "Bugsnag.notify",
        ),
        ("src/session.ts", "rollbar.error(\"sign-in failed\", { email });", "email", "rollbar.error"),
        ("src/session.ts", "Honeybadger.setContext({ email });", "email", "Honeybadger.setContext"),
        ("src/session.ts", "newrelic.noticeError(error, { email });", "email", "newrelic.noticeError"),
        (
            "src/session.ts",
            "span.recordException(new Error(`sign-in failed for ${email}`));",
            "email",
            "span.recordException",
        ),
    ] {
        let point = only_point(path, &[line]);
        assert_eq!(
            (point.sink, point.subject.as_str(), point.where_.as_deref(), point.text.as_str()),
            (
                Some(SensitiveDataSink::Exception),
                subject,
                Some(where_),
                format!("Writes an email address to an error report: `{subject}`, in `{where_}`.")
                    .as_str()
            ),
            "{line}"
        );
    }
}

#[test]
fn an_exception_that_is_no_leak() {
    for line in [
        "throw new Error(\"email is required\");",
        "if (!email) throw new Error(\"email is required\");",
        "throw new ValidationError(\"email\", \"is required\");",
        "throw new ValidationError({ field: \"email\", message: \"is required\" });",
        "throw new Error(\"password must be at least 8 characters\");",
        "throw new Error(`no format ${format}`);",
        "throw new Error(`no account ${user.id}`);",
        "throw new Error(`verified: ${user.emailVerified}`);",
        "throw new Error(`${email ? \"an\" : \"no\"} address`);",
        "throw new Error(`no account for ${hash(email)}`);",
        "throw error;",
        "Sentry.captureException(error);",
        "span.recordException(error);",
        "errors.push(email);",
        "setError(\"email\", { message: \"Invalid\" });",
        "setUser({ email: value });",
        "this.setUser({ email });",
        "store.setUser({ email });",
        "scope.render({ email });",
        "const customer = new Customer(email);",
        "controller.abort(email);",
        "throw new Error(`no account for ${email}`); // oneuptime:not-sensitive",
    ] {
        assert!(writes_in("src/accounts.ts", &[line]).is_empty(), "{line}");
    }
    for (path, line) in [
        (
            "app/accounts.py",
            "raise ValueError(\"password must be at least 8 characters\")",
        ),
        ("app/accounts.py", "raise"),
        ("app/models/account.rb", "raise"),
        (
            "pkg/accounts/find.go",
            "return fmt.Errorf(\"decode account %s: %w\", accountID, err)",
        ),
        ("pkg/accounts/find.go", "validationErrors.New(email)"),
        (
            "src/Accounts.cs",
            "ModelState.AddModelError(\"Email\", $\"{email} is taken\");",
        ),
    ] {
        assert!(writes_in(path, &[line]).is_empty(), "{path}: {line}");
    }
}

#[test]
fn a_metrics_instrument_by_where_the_file_makes_it() {
    let point = only_point(
        "src/metrics.js",
        &[
            "const ordersPlaced = meter.createCounter(\"orders.placed\");",
            "",
            "function countOrder(order) {",
            "  ordersPlaced.add(1, { \"order.channel\": order.channel, \"user.email\": order.email });",
            "}",
        ],
    );
    assert_eq!(point.sink, Some(SensitiveDataSink::Metric));
    assert_eq!(point.subject, "user.email");
    assert_eq!(point.where_.as_deref(), Some("ordersPlaced.add"));
    assert_eq!(point.line, 4);
    let matcher = SensitiveNameMatcher::default();
    let shown = read_patch_lines(Some(
        "@@ -5,4 +5,5 @@\n const ordersPlaced = meter.createCounter(\"orders.placed\");\n \n function countOrder(order) {\n+  ordersPlaced.add(1, { \"user.email\": order.email });\n }",
    ));
    let sinks: Vec<Option<SensitiveDataSink>> = find_telemetry_writes(TelemetryWritesInput {
        path: "src/metrics.js",
        lines: &shown,
        matcher: &matcher,
    })
    .into_iter()
    .map(|point| point.sink)
    .collect();
    assert_eq!(sinks, vec![Some(SensitiveDataSink::Metric)]);
    for (extension, line, name) in [
        ("ts", "const ordersPlaced = meter.createCounter(\"orders.placed\");", "ordersplaced"),
        ("py", "self._orders_placed = meter.create_counter(\"orders.placed\")", "orders_placed"),
        ("go", "placed := meter.Int64Counter(\"orders.placed\")", "placed"),
        ("go", "placed, err := meter.Int64Counter(\"orders.placed\")", "placed"),
        (
            "cs",
            "private readonly Counter<long> _placed = meter.CreateCounter<long>(\"orders.placed\");",
            "placed",
        ),
        ("py", "ORDERS = Counter(\"orders_total\", \"Orders placed\", [\"channel\"])", "orders"),
        (
            "js",
            "const orders = new client.Counter({ name: 'orders_total', help: 'Orders' });",
            "orders",
        ),
    ] {
        let found = find_metric_instruments(&[JsString::from(line)], code_language(extension));
        assert_eq!(found.into_iter().collect::<Vec<_>>(), vec![name.to_string()], "{line}");
    }
    assert!(find_metric_instruments(
        &[
            JsString::from("const seen = new Set();"),
            JsString::from("const count = counter(items);"),
        ],
        code_language("ts"),
    )
    .is_empty());
    assert!(writes_in(
        "src/words.ts",
        &["const seen = new Set();", "seen.add(email);"]
    )
    .is_empty());
}

#[test]
fn a_recorded_sessions_identity() {
    let point = only_point(
        "src/session.js",
        &[
            "function startSession(customer) {",
            "  recorder.identify(customer.email, { plan: customer.plan });",
            "}",
        ],
    );
    assert_eq!(point.sink, Some(SensitiveDataSink::Session));
    assert_eq!(point.check_id, "sensitive-data-in-telemetry");
    assert_eq!(point.line, 2);
    assert_eq!(point.subject, "customer.email");
    assert_eq!(point.where_.as_deref(), Some("recorder.identify"));
    assert_eq!(
        point.location.as_deref(),
        Some("sessions.identifiedUserLabel")
    );
    assert_eq!(point.text, "Identifies a recorded session by an email address: `customer.email`, in `recorder.identify`.");
    assert_eq!(
        point.fix,
        "Identify the session by an opaque id, such as the user's id, never by `customer.email`."
    );
    assert_eq!(point.suggestion, None);
    let trait_point = only_point(
        "src/session.ts",
        &["LogRocket.identify(user.id, { name: user.name, email: user.email });"],
    );
    assert_eq!(trait_point.subject, "email");
    assert_eq!(
        trait_point.location.as_deref(),
        Some("sessions.identifiedUserTraits.email")
    );
    assert_eq!(
        trait_point.text,
        "Writes an email address to a recorded session's user: `email`, in `LogRocket.identify`."
    );
    assert_eq!(trait_point.fix, "Leave `email` out of the session's user details, or send a hash of it when you need to tell users apart.");
    assert_eq!(
        trait_point.suggestion,
        suggestion(
            "LogRocket.identify(user.id, { name: user.name, email: user.email });",
            "LogRocket.identify(user.id, { name: user.name });",
            1
        )
    );
}

#[test]
fn each_sdks_call_that_says_who_the_session_is() {
    for (lines, subject, where_) in [
        (
            vec!["OneUptimeReplay.identify(user.email, { plan: user.plan });"],
            "user.email",
            "OneUptimeReplay.identify",
        ),
        (
            vec!["window.OneUptimeReplay.identify(currentUser.email);"],
            "currentUser.email",
            "window.OneUptimeReplay.identify",
        ),
        (
            vec![
                "const replay = useOneUptimeReplay();",
                "replay.identify(account.email);",
            ],
            "account.email",
            "replay.identify",
        ),
        (
            vec![
                "window.OneUptimeReplayQueue.push([\"identify\", user.email, { plan: \"pro\" }]);",
            ],
            "user.email",
            "window.OneUptimeReplayQueue.push([\"identify\"])",
        ),
        (
            vec![
                "(window.OneUptimeReplayQueue = window.OneUptimeReplayQueue || []).push([",
                "  \"identify\",",
                "  user.email,",
                "  { plan: \"pro\", tenant: \"acme\" },",
                "]);",
            ],
            "user.email",
            "window.OneUptimeReplayQueue.push([\"identify\"])",
        ),
        (
            vec![
                "window.OneUptimeReplayQueue.push(",
                "  [\"grantConsent\"],",
                "  [\"identify\", user.email, { plan: \"pro\" }],",
                "  [\"setTags\", { build: \"1.4.2\" }],",
                ");",
            ],
            "user.email",
            "window.OneUptimeReplayQueue.push([\"identify\"])",
        ),
        (
            vec!["LogRocket.identify(user.email);"],
            "user.email",
            "LogRocket.identify",
        ),
        (
            vec!["FS.identify(user.email, { displayName: user.name });"],
            "user.email",
            "FS.identify",
        ),
        (
            vec![
                "FS(\"setIdentity\", { uid: user.email, properties: { displayName: user.name } });",
            ],
            "user.email",
            "FS(\"setIdentity\")",
        ),
        (
            vec!["FullStory(\"setIdentity\", { uid: user.email });"],
            "user.email",
            "FullStory(\"setIdentity\")",
        ),
        (
            vec!["posthog.identify(user.email, { plan: user.plan });"],
            "user.email",
            "posthog.identify",
        ),
        (
            vec!["posthog.alias(user.email);"],
            "user.email",
            "posthog.alias",
        ),
        (
            vec![
                "const posthog = usePostHog();",
                "posthog?.identify(session.email);",
            ],
            "session.email",
            "posthog.identify",
        ),
        (
            vec!["datadogRum.setUser({ id: user.email, name: user.name });"],
            "user.email",
            "datadogRum.setUser",
        ),
        (
            vec!["window.DD_RUM && window.DD_RUM.setUser({ id: user.email });"],
            "user.email",
            "window.DD_RUM.setUser",
        ),
        (
            vec!["tracker.setUserID(user.email); // after tracker.start()"],
            "user.email",
            "tracker.setUserID",
        ),
        (
            vec!["OpenReplay.setUserID(user.email);"],
            "user.email",
            "OpenReplay.setUserID",
        ),
        (
            vec!["hj(\"identify\", user.email, { plan: user.plan });"],
            "user.email",
            "hj(\"identify\")",
        ),
        (
            vec!["Hotjar.identify(user.email, { color: user.favoriteColor });"],
            "user.email",
            "Hotjar.identify",
        ),
        (
            vec!["smartlook(\"identify\", user.email, { plan: user.plan });"],
            "user.email",
            "smartlook(\"identify\")",
        ),
        (
            vec!["smartlook.identify(user.email);"],
            "user.email",
            "smartlook.identify",
        ),
        (
            vec!["mixpanel.identify(user.email);"],
            "user.email",
            "mixpanel.identify",
        ),
        (
            vec!["amplitude.setUserId(user.email);"],
            "user.email",
            "amplitude.setUserId",
        ),
        (
            vec!["heap.identify(user.email);"],
            "user.email",
            "heap.identify",
        ),
        (
            vec!["posthog.identify(`${user.email}`);"],
            "user.email",
            "posthog.identify",
        ),
    ] {
        let point = only_point("web/src/session.ts", &lines);
        assert_eq!(
            (
                point.sink,
                point.check_id.as_str(),
                point.subject.as_str(),
                point.where_.as_deref(),
                point.location.as_deref(),
                point.text.as_str()
            ),
            (
                Some(SensitiveDataSink::Session),
                "sensitive-data-in-telemetry",
                subject,
                Some(where_),
                Some("sessions.identifiedUserLabel"),
                format!("Identifies a recorded session by an email address: `{subject}`, in `{where_}`.").as_str()
            ),
            "{lines:?}"
        );
    }
}

#[test]
fn each_sdks_call_that_hands_the_users_traits() {
    for (lines, subject, where_) in [
        (
            vec!["OneUptimeReplay.identify(user.id, { email: user.email });"],
            "email",
            "OneUptimeReplay.identify",
        ),
        (
            vec![
                "window.OneUptimeReplayQueue.push([\"identify\", user.id, { email: user.email }]);",
            ],
            "email",
            "window.OneUptimeReplayQueue.push([\"identify\"])",
        ),
        (
            vec!["FS.setUserVars({ email: user.email });"],
            "email",
            "FS.setUserVars",
        ),
        (
            vec!["FS(\"setIdentity\", { uid: user.id, properties: { email: user.email } });"],
            "email",
            "FS(\"setIdentity\")",
        ),
        (
            vec!["FS(\"setProperties\", { type: \"user\", properties: { email: user.email } });"],
            "email",
            "FS(\"setProperties\")",
        ),
        (
            vec!["Fullstory(\"setProperties\", { type: \"user\", properties: { email } });"],
            "email",
            "Fullstory(\"setProperties\")",
        ),
        (
            vec!["posthog.identify(user.id, { email: user.email });"],
            "email",
            "posthog.identify",
        ),
        (
            vec!["posthog.setPersonProperties({ email: user.email });"],
            "email",
            "posthog.setPersonProperties",
        ),
        (
            vec!["posthog.people.set({ email: user.email });"],
            "email",
            "posthog.people.set",
        ),
        (
            vec!["datadogRum.setUser({ id: user.id, email: user.email });"],
            "email",
            "datadogRum.setUser",
        ),
        (
            vec!["datadogRum.setUserProperty(\"email\", user.email);"],
            "email",
            "datadogRum.setUserProperty",
        ),
        (
            vec!["tracker.setMetadata(\"email\", user.email);"],
            "email",
            "tracker.setMetadata",
        ),
        (
            vec!["hj(\"identify\", user.id, { email: user.email });"],
            "email",
            "hj(\"identify\")",
        ),
        (
            vec!["Hotjar.identify(user.id, { email: user.email });"],
            "email",
            "Hotjar.identify",
        ),
        (
            vec!["smartlook(\"identify\", user.id, { email: user.email });"],
            "email",
            "smartlook(\"identify\")",
        ),
        (
            vec!["mixpanel.people.set({ email: user.email });"],
            "email",
            "mixpanel.people.set",
        ),
        (
            vec!["mixpanel.people.set_once({ email: user.email });"],
            "email",
            "mixpanel.people.set_once",
        ),
        (
            vec!["heap.addUserProperties({ email });"],
            "email",
            "heap.addUserProperties",
        ),
    ] {
        let point = only_point("web/src/session.ts", &lines);
        assert_eq!(
            (
                point.sink,
                point.subject.as_str(),
                point.where_.as_deref(),
                point.location.clone(),
                point.text.as_str()
            ),
            (
                Some(SensitiveDataSink::Session),
                subject,
                Some(where_),
                Some(format!("sessions.identifiedUserTraits.{subject}")),
                format!("Writes an email address to a recorded session's user: `{subject}`, in `{where_}`.").as_str()
            ),
            "{lines:?}"
        );
    }
}

#[test]
fn an_opaque_id_or_a_call_of_no_session_sdk_is_no_point() {
    for lines in [
        vec!["recorder.identify(customer.id, { plan: customer.plan });"],
        vec!["OneUptimeReplay.identify(user.id);"],
        vec!["OneUptimeReplay.identify(userRef, { plan: \"pro\" });"],
        vec!["window.OneUptimeReplayQueue.push([\"identify\", user.id, { plan: \"pro\" }]);"],
        vec![
            "(window.OneUptimeReplayQueue = window.OneUptimeReplayQueue || []).push([",
            "  \"identify\",",
            "  \"user-123\",",
            "  { plan: \"pro\", tenant: \"acme\" },",
            "]);",
        ],
        vec!["LogRocket.identify(user.uuid);"],
        vec!["LogRocket.identify(\"123456\", { name: \"John Smith\" });"],
        vec!["FS.identify(user.id, { displayName: user.displayName });"],
        vec!["FS(\"setIdentity\", { uid: user.id });"],
        vec!["posthog.identify(distinctId);"],
        vec!["posthog.identify(user.id, { plan: user.plan });"],
        vec!["posthog.identify(hash(user.email));"],
        vec!["posthog.identify(sha256(user.email));"],
        vec!["posthog.identify(user.emailHash);"],
        vec!["LogRocket.identify(hashedEmail);"],
        vec!["posthog.identify(user.id, { email: maskEmail(user.email) });"],
        vec!["datadogRum.setUser({ id: user.id, plan: user.plan });"],
        vec!["datadogRum.setUser({ id: user.id, email: user.emailId });"],
        vec!["tracker.setUserID(user.id);"],
        vec!["hj(\"identify\", user.id, { plan: user.plan });"],
        vec!["smartlook(\"identify\", user.id);"],
        vec!["mixpanel.identify(user.id);"],
        vec!["amplitude.setUserId(user.id);"],
        vec!["heap.identify(user.id);"],
        vec!["datadogRum.setUserProperty(\"plan\", user.plan);"],
        vec!["tracker.setMetadata(\"plan\", user.plan);"],
        vec!["recorder.identify(user.email ? user.id : anonymousId);"],
        vec!["identify(user.email);"],
        vec!["setUserId(user.email);"],
        vec!["setUser({ email: user.email });"],
        vec!["this.setUser({ email: user.email });"],
        vec!["auth.identify(user.email);"],
        vec!["passport.identify(user.email);"],
        vec!["window.clarity(\"identify\", user.email);"],
        vec!["analytics.identify(user.id, { email: user.email });"],
        vec!["hj(\"event\", user.email);"],
        vec!["FS(\"trackEvent\", { name: \"checkout\", properties: { email: user.email } });"],
        vec!["window.OneUptimeReplayQueue.push([\"track\", \"checkout_failed\", { plan: user.plan }]);"],
        vec!["events.push([\"identify\", user.email]);"],
        vec!["fs.writeFile(path, user.email);"],
        vec!["recorder.start({ email: user.email });"],
        vec!["people.set({ email: user.email });"],
        vec![
            "recorder.identify(testUser.email); // oneuptime:not-sensitive",
            "// oneuptime:not-sensitive",
            "posthog.identify(demo.email);",
        ],
    ] {
        assert!(writes_in("web/src/session.ts", &lines).is_empty(), "{lines:?}");
    }
}

#[test]
fn a_sessions_whole_user_a_secret_restricted_traits_and_lines() {
    let whole = only_point("web/src/session.ts", &["datadogRum.setUser(currentUser);"]);
    assert_eq!(whole.sink, Some(SensitiveDataSink::Session));
    assert!(whole.is_whole_object);
    assert_eq!(
        whole.location.as_deref(),
        Some("sessions.identifiedUserLabel")
    );
    assert_eq!(whole.text, "Identifies a recorded session by a whole record of a person: `currentUser`, in `datadogRum.setUser`. Every field of it is written, personal data too.");
    assert_eq!(
        whole.fix,
        "Write only the fields you need, by name, and none that holds personal data."
    );
    let secret = only_point(
        "web/src/session.ts",
        &["posthog.identify(session.accessToken);"],
    );
    assert_eq!(secret.check_id, "secrets-in-telemetry");
    assert!(secret.is_blocking);
    let restricted = only_point(
        "web/src/session.ts",
        &["LogRocket.identify(patient.id, { ssn: patient.ssn });"],
    );
    assert_eq!(restricted.sensitivity, Sensitivity::Restricted);
    assert_eq!(
        restricted.location.as_deref(),
        Some("sessions.identifiedUserTraits.ssn")
    );
    let spanning = only_point(
        "web/src/session.ts",
        &[
            "LogRocket.identify(user.id, {",
            "  plan: user.plan,",
            "  email: user.email,",
            "});",
        ],
    );
    assert_eq!(spanning.line, 3);
    let queue = only_point(
        "web/src/session.ts",
        &[
            "(window.OneUptimeReplayQueue = window.OneUptimeReplayQueue || []).push([",
            "  \"identify\",",
            "  user.email,",
            "  { plan: \"pro\" },",
            "]);",
        ],
    );
    assert_eq!(queue.line, 3);
    let python = only_point(
        "app/analytics.py",
        &["posthog.identify(distinct_id=user.email)"],
    );
    assert_eq!(python.subject, "user.email");
    assert_eq!(
        python.location.as_deref(),
        Some("sessions.identifiedUserLabel")
    );
    for path in [
        "web/src/App.vue",
        "web/src/Session.svelte",
        "web/src/Session.jsx",
    ] {
        assert_eq!(
            subjects_in(path, &["LogRocket.identify(user.email);"]),
            vec!["user.email"],
            "{path}"
        );
    }
    assert_eq!(
        subjects_in(
            "web/src/session.ts",
            &["posthog.identify(user.email, { email: user.email });"]
        ),
        vec!["user.email", "email"]
    );
    let tracer = writes_in(
        "web/src/session.ts",
        &["tracer.setUser({ email: user.email });"],
    );
    assert_eq!(tracer.len(), 1);
    assert_eq!(tracer[0].sink, Some(SensitiveDataSink::Span));
}

#[test]
fn what_each_session_sdks_call_says() {
    for (name, is_identity) in [
        ("recorder.identify", true),
        ("sessionRecorder.identify", true),
        ("OneUptimeReplay.identify", true),
        ("window.OneUptimeReplay.identify", true),
        ("replay.identify", true),
        ("this._posthog.identify", true),
        ("LogRocket.identify", true),
        ("FS.identify", true),
        ("FS.setUserVars", false),
        ("posthog.identify", true),
        ("posthog.alias", true),
        ("posthog.setPersonProperties", false),
        ("posthog.people.set", false),
        ("mixpanel.people.set_once", false),
        ("datadogRum.setUser", true),
        ("window.DD_RUM.setUser", true),
        ("datadogRum.setUserProperty", false),
        ("tracker.setUserID", true),
        ("OpenReplay.setUserID", true),
        ("tracker.setMetadata", false),
        ("Hotjar.identify", true),
        ("smartlook.identify", true),
        ("mixpanel.identify", true),
        ("amplitude.setUserId", true),
        ("heap.identify", true),
        ("heap.addUserProperties", false),
    ] {
        assert_eq!(
            read_sink(SinkQuery {
                name,
                ..SinkQuery::default()
            }),
            Some(ReadSink {
                sink: SensitiveDataSink::Session,
                is_error_report: false,
                is_identity: Some(is_identity),
                is_tags: false,
            }),
            "{name}"
        );
    }
}

#[test]
fn a_recorded_sessions_tags() {
    let point = only_point(
        "src/checkout.ts",
        &[
            "export function tagSession(user: User): void {",
            "  OneUptimeReplay.setTags({ customer: user.email, build: \"2026.11\" });",
            "}",
        ],
    );
    assert_eq!(point.sink, Some(SensitiveDataSink::Session));
    assert_eq!(point.subject, "user.email");
    assert_eq!(point.where_.as_deref(), Some("OneUptimeReplay.setTags"));
    assert_eq!(point.location.as_deref(), Some("sessions.tags.customer"));
    assert_eq!(point.text, format!("Writes an email address to a recorded session's tags: `user.email`, in `OneUptimeReplay.setTags`. {SESSION_TAGS_WHY}"));
    assert_eq!(point.fix, "Leave `user.email` out of the session's tags, or tag the session with an opaque value instead, such as an id.");
    assert_eq!(
        point.suggestion,
        suggestion(
            "  OneUptimeReplay.setTags({ customer: user.email, build: \"2026.11\" });",
            "  OneUptimeReplay.setTags({ build: \"2026.11\" });",
            2
        )
    );
    let added = only_point(
        "src/account.js",
        &["window.OneUptimeReplay.addTag(\"email\", account.email);"],
    );
    assert_eq!(added.subject, "email");
    assert_eq!(added.location.as_deref(), Some("sessions.tags.email"));
    for (lines, where_, location) in [
        (
            vec!["OneUptimeReplay.setTags({ owner: order.ownerEmail });"],
            "OneUptimeReplay.setTags",
            "sessions.tags.owner",
        ),
        (
            vec!["window.OneUptimeReplay.addTag(\"contact\", customer.email);"],
            "window.OneUptimeReplay.addTag",
            "sessions.tags.contact",
        ),
        (
            vec![
                "const replay = useOneUptimeReplay();",
                "replay.setTags({ shopper: shopper.email });",
            ],
            "replay.setTags",
            "sessions.tags.shopper",
        ),
        (
            vec!["recorder.addTag(\"buyer\", buyer.email);"],
            "recorder.addTag",
            "sessions.tags.buyer",
        ),
        (
            vec!["window.OneUptimeReplayQueue.push([\"setTags\", { owner: user.email }]);"],
            "window.OneUptimeReplayQueue.push([\"setTags\"])",
            "sessions.tags.owner",
        ),
        (
            vec!["window.OneUptimeReplayQueue.push([\"addTag\", \"owner\", user.email]);"],
            "window.OneUptimeReplayQueue.push([\"addTag\"])",
            "sessions.tags.owner",
        ),
        (
            vec![
                "(window.OneUptimeReplayQueue = window.OneUptimeReplayQueue || []).push([",
                "  \"setTags\",",
                "  { owner: user.email, build: BUILD_ID },",
                "]);",
            ],
            "window.OneUptimeReplayQueue.push([\"setTags\"])",
            "sessions.tags.owner",
        ),
    ] {
        let point = only_point("src/session.ts", &lines);
        assert_eq!(point.sink, Some(SensitiveDataSink::Session), "{lines:?}");
        assert_eq!(point.where_.as_deref(), Some(where_), "{lines:?}");
        assert_eq!(point.location.as_deref(), Some(location), "{lines:?}");
        assert!(point.text.contains("to a recorded session's tags"));
        assert!(point.text.ends_with(SESSION_TAGS_WHY));
    }
    let entries: Vec<(u64, Option<String>, Option<String>)> = writes_in(
        "src/boot.js",
        &[
            "window.OneUptimeReplayQueue.push(",
            "  [\"grantConsent\"],",
            "  [\"identify\", user.email, { plan: \"pro\" }],",
            "  [\"setTags\", { contact: user.email }],",
            "  [\"addTag\", \"phone\", user.phone],",
            ");",
        ],
    )
    .into_iter()
    .map(|point| (point.line, point.location, point.where_))
    .collect();
    assert_eq!(
        entries,
        vec![
            (
                3,
                Some("sessions.identifiedUserLabel".to_string()),
                Some("window.OneUptimeReplayQueue.push([\"identify\"])".to_string())
            ),
            (
                4,
                Some("sessions.tags.contact".to_string()),
                Some("window.OneUptimeReplayQueue.push([\"setTags\"])".to_string())
            ),
            (
                5,
                Some("sessions.tags.phone".to_string()),
                Some("window.OneUptimeReplayQueue.push([\"addTag\"])".to_string())
            ),
        ]
    );
}

#[test]
fn a_tag_is_never_who_the_user_is_and_an_unnamed_tag_is_the_tags_whole() {
    for key in ["id", "uid", "userId", "user_id", "identity"] {
        let point = only_point(
            "src/session.js",
            &[&format!(
                "OneUptimeReplay.setTags({{ {key}: user.email }});"
            )],
        );
        assert_eq!(point.location, Some(format!("sessions.tags.{key}")));
        assert!(!point.text.contains("Identifies a recorded session"));
        assert!(!point.fix.contains("Identify the session"));
    }
    let unnamed = only_point(
        "src/session.js",
        &["OneUptimeReplay.addTag(tagName, user.email);"],
    );
    assert_eq!(unnamed.subject, "user.email");
    assert_eq!(unnamed.location.as_deref(), Some(SESSION_TAGS_LOCATION));
    for (line, subject) in [
        ("OneUptimeReplay.setTags(currentUser);", "currentUser"),
        ("OneUptimeReplay.setTags({ ...user });", "user"),
    ] {
        let point = only_point("src/session.js", &[line]);
        assert!(point.is_whole_object);
        assert_eq!(point.location.as_deref(), Some(SESSION_TAGS_LOCATION));
        assert_eq!(point.subject, subject);
        assert_eq!(point.text, format!("Writes a whole record of a person to a recorded session's tags: `{subject}`, in `OneUptimeReplay.setTags`. Every field of it is written, personal data too. {SESSION_TAGS_WHY}"));
    }
    let secret = only_point(
        "src/session.ts",
        &["OneUptimeReplay.addTag(\"api_token\", config.apiToken);"],
    );
    assert_eq!(secret.check_id, "secrets-in-telemetry");
    assert!(secret.is_blocking);
    assert_eq!(secret.location.as_deref(), Some("sessions.tags.api_token"));
    let helped = writes_in(
        "src/session.ts",
        &[
            "logger.info({ email: redactEmail(user.email) });",
            "OneUptimeReplay.setTags({ contact: user.email });",
        ],
    );
    assert_eq!(helped.len(), 1);
    assert_eq!(
        helped[0].fix,
        "Pass `user.email` through `redactEmail` first, as this change does elsewhere, or leave it out."
    );
    for line in [
        "OneUptimeReplay.setTags({ build: \"2026.11.28\", experiment: arm });",
        "OneUptimeReplay.addTag(\"tier\", account.tier);",
        "OneUptimeReplay.addTag(\"user\", user.id);",
        "OneUptimeReplay.setTags({ email: hash(user.email) });",
        "OneUptimeReplay.setTags({ email: sha256(user.email) });",
        "OneUptimeReplay.setTags({ email: \"redacted\" });",
        "OneUptimeReplay.setTags({ hasEmail: !!user.email });",
        "window.OneUptimeReplayQueue.push([\"setTags\", { build: \"1.4.2\" }]);",
        "OneUptimeReplay.setTags({ contact: user.email }); // oneuptime:not-sensitive",
    ] {
        assert!(writes_in("src/session.ts", &[line]).is_empty(), "{line}");
    }
    for line in [
        "setTags({ contact: user.email });",
        "span.setTags({ contact: user.email });",
        "tracker.setTags({ contact: user.email });",
        "LogRocket.setTags({ contact: user.email });",
    ] {
        let points: Vec<(Option<SensitiveDataSink>, Option<String>)> =
            writes_in("src/session.ts", &[line])
                .into_iter()
                .map(|point| (point.sink, point.location))
                .collect();
        assert_eq!(
            points,
            vec![(
                Some(SensitiveDataSink::Span),
                Some("attributes.contact".to_string())
            )],
            "{line}"
        );
    }
    let tracker = only_point("src/errors.ts", &["Sentry.setTags({ email: user.email });"]);
    assert_eq!(tracker.sink, Some(SensitiveDataSink::Exception));
    assert_eq!(tracker.location.as_deref(), Some("attributes.email"));
    assert!(tracker.text.contains("to an error report"));
    for name in [
        "OneUptimeReplay.setTags",
        "window.OneUptimeReplay.addTag",
        "replay.setTags",
        "recorder.addTag",
        "sessionRecorder.setTags",
        "sessionReplay.addTag",
    ] {
        assert_eq!(
            read_sink(SinkQuery {
                name,
                ..SinkQuery::default()
            }),
            Some(ReadSink {
                sink: SensitiveDataSink::Session,
                is_error_report: false,
                is_identity: Some(false),
                is_tags: true,
            }),
            "{name}"
        );
    }

    // Serializer methods (e.g., `user.toJSON()`, `customer.toObject()`) on a person's record
    // report the whole receiver object in `walk`.
    let serialized = only_point("src/auth.ts", &["logger.info({ profile: user.toJSON() });"]);
    assert_eq!(serialized.sink, Some(SensitiveDataSink::Log));
    assert_eq!(serialized.location.as_deref(), Some("attributes.profile"));
}
