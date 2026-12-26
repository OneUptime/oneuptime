//! What a read prints, and what the agent says of a refusal (Node's `OpenStackExecutor.test.ts`,
//! "what comes back is capped and redacted", "a list says when there is more" and "a failure
//! reads as what it is").

use super::super::fake_cloud::{
    answer, assert_no_secret, logged_in, settings, token, FakeCloud, Reply, NOVA_ROOT,
};
use super::*;
use http::Method;
use serde_json::json;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const FIRST: &str = "11111111-1111-4111-8111-111111111111";
const SECOND: &str = "22222222-2222-4222-8222-222222222222";
const REGIONS: &str = "openstack region list";
/// The setting that holds the credential of [`settings`].
const SOURCE: &str = "ONEUPTIME_AI_OPENSTACK_APPLICATION_CREDENTIAL_ID";

/// A cloud whose services answer every read like this.
fn that_answers(reply: &Reply) -> FakeCloud {
    let reply = reply.clone();
    FakeCloud::new(move |request| {
        let is_read = request.method == Method::GET && request.path != NOVA_ROOT;
        is_read.then(|| reply.clone())
    })
}

/// What `command` prints of this answer.
async fn printed(command: &str, body: &Value) -> Result<String, String> {
    let cloud = that_answers(&answer(200, &body.to_string()));
    let result = cloud.run(&settings(&[]), command).await?;
    assert_eq!((result.success, result.exit_code), (true, 0), "{result:?}");
    // The agent makes one call, and goes to no address that an answer names.
    assert_eq!(cloud.calls().len(), 1, "{command}");
    Ok(result.stdout)
}

fn there_may_be_more(rows: usize, how: &str) -> String {
    format!("... [There may be more than these {rows} rows: this list stops at its limit. {how}]")
}

#[tokio::test]
async fn a_list_that_is_not_whole_says_so_and_how_to_go_on() -> TestResult {
    let two = json!([{ "id": FIRST }, { "id": SECOND }]);
    let elsewhere = "https://elsewhere.example/next";
    let after = |marker: &str| there_may_be_more(2, &format!("Continue with --marker {marker}."));
    let after_second = after(SECOND);
    let filter = "Narrow it with a filter.";
    for (command, body, note) in [
        // The page is full.
        (
            "server list --all-projects --limit 2",
            json!({ "servers": two }),
            after_second.clone(),
        ),
        // It is not, and the service names a next one: under the list's key, or as Keystone and
        // Designate do, as Trove does, and as Glance does.
        (
            "server list --all-projects --limit 9",
            json!({ "servers": two, "servers_links": [{ "rel": "next", "href": elsewhere }] }),
            after_second.clone(),
        ),
        (
            "zone list --all-projects --limit 9",
            json!({ "zones": two, "links": { "self": "a", "next": elsewhere } }),
            after_second.clone(),
        ),
        (
            "database instance list",
            json!({ "instances": two, "links": [{ "rel": "next", "href": elsewhere }] }),
            after_second.clone(),
        ),
        (
            "image list",
            json!({ "images": two, "next": "/v2/images?marker=2" }),
            after_second,
        ),
        // Swift's containers go on after a name, and Manila's shares after nothing.
        (
            "container list --limit 2",
            json!([{ "name": "backups" }, { "name": "logs" }]),
            after("logs"),
        ),
        (
            "share list --all-projects --limit 2",
            json!({ "shares": two }),
            there_may_be_more(
                2,
                "Ask for more with --limit, up to 200, or narrow it with a filter.",
            ),
        ),
        // A name that the command does not take is no marker.
        (
            "container list --limit 200",
            json!(vec![json!({ "name": "two words" }); 200]),
            there_may_be_more(200, filter),
        ),
        (
            "project list",
            json!({ "projects": two, "truncated": true }),
            format!("... [Keystone cut this list at its own limit, and there are more rows than it answered. {filter}]"),
        ),
    ] {
        for format in ["", " -f json"] {
            let text = printed(&format!("openstack {command}{format}"), &body).await?;
            let last = text.lines().next_back();
            assert_eq!(last, Some(note.as_str()), "{command}{format}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_list_that_is_whole_says_nothing_of_more() -> TestResult {
    let two = json!([{ "id": FIRST, "name": "web-1" }, { "id": SECOND }]);
    let table = format!("id                                    name\n{FIRST}  web-1\n{SECOND}");
    for (command, body) in [
        (
            "openstack server event list 33333333-3333-4333-8333-333333333333",
            json!({ "instanceActions": [], "other": two }),
        ),
        (
            "openstack domain list",
            json!({ "domains": two, "links": { "next": null, "previous": null, "self": "a" }, "truncated": false }),
        ),
        (
            "openstack network list --limit 3",
            json!({ "networks": two, "networks_links": [{ "rel": "previous", "href": "a" }] }),
        ),
    ] {
        let text = printed(command, &body).await?;
        let expected = if command.contains("event") {
            "[No instanceActions in this answer.]"
        } else {
            &table
        };
        assert_eq!(text, expected, "{command}");
    }
    Ok(())
}

#[tokio::test]
async fn a_list_without_rows_or_without_the_list_says_so() -> TestResult {
    for (command, body, text) in [
        (
            "openstack server list",
            json!({ "servers": [] }),
            "[No servers in this answer.]",
        ),
        (
            "openstack server list -f json",
            json!({ "servers": [] }),
            "[]",
        ),
        (
            REGIONS,
            json!({ "other": 1 }),
            "[The answer has no list of regions.]\n{\n  \"other\": 1\n}",
        ),
    ] {
        assert_eq!(printed(command, &body).await?, text, "{command}");
    }
    Ok(())
}

#[tokio::test]
async fn an_object_prints_its_fields_and_none_of_its_secrets() -> TestResult {
    let secret = "a-value-nobody-may-see";
    let command = format!("openstack server show {FIRST}");
    let body = json!({ "server": {
        "id": FIRST, "name": "web-1", "OS-EXT-SRV-ATTR:user_data": secret,
        "metadata": { "db_password": secret, "role": "web" }, "api_token": secret,
        "tags": [{ "secret_key": secret }], "password": "", "key_secret": null,
    } });
    let fields = [
        "OS-EXT-SRV-ATTR:user_data: [redacted]",
        "api_token: [redacted]",
        &format!("id: {FIRST}"),
        "key_secret: ",
        "metadata: {\"db_password\":\"[redacted]\",\"role\":\"web\"}",
        "name: web-1",
        "password: ",
        "tags: [{\"secret_key\":\"[redacted]\"}]",
    ]
    .join("\n");
    assert_eq!(printed(&command, &body).await?, fields);
    let text = printed(&format!("{command} -f json"), &body).await?;
    assert!(!text.contains(secret), "{text}");
    for field in [
        "\"OS-EXT-SRV-ATTR:user_data\": \"[redacted]\"",
        "\"role\": \"web\"",
        "\"key_secret\": null",
        "\"password\": \"\"",
    ] {
        assert!(text.contains(field), "{field} in {text}");
    }
    // Glance's image is the answer itself, and says where its backend has it.
    let image = json!({ "id": FIRST, "status": "active", "direct_url": secret });
    let command = format!("openstack image show {FIRST}");
    let fields = format!("direct_url: [redacted]\nid: {FIRST}\nstatus: active");
    assert_eq!(printed(&command, &image).await?, fields);
    Ok(())
}

/// What nests deeper than any real answer is not looked through, so it is not printed.
#[test]
fn nothing_is_printed_from_too_deep() {
    let mut deep = json!({ "password": "s3cret" });
    for _ in 0..200 {
        deep = json!([deep]);
    }
    let mut secrets = SecretNames::new(redact_openstack_text);
    let masked = mask_secret_fields(JsValue::from(deep), &mut secrets, 0);
    let text = js_json::stringify(&masked);
    assert!(text.contains(OPENSTACK_REDACTED_MARKER), "{text}");
    assert!(!text.contains("s3cret"), "{text}");
}

/// Every name that is a secret's, where an extension puts its own before it too.
#[test]
fn the_names_of_secrets_are_known() {
    let mut secrets = SecretNames::new(redact_openstack_text);
    for name in [
        "user_data",
        "userdata",
        "adminPass",
        "admin_pass",
        "direct_url",
        "provider_auth",
        "password",
        "passwd",
        "secret",
        "token",
        "private_key",
        "access_secret",
        "application_credential_secret",
        "db_password",
        "api_token",
    ] {
        assert!(is_secret(&mut secrets, name), "{name}");
        let of_an_extension = format!("OS-EXT-SRV-ATTR:{name}");
        assert!(is_secret(&mut secrets, &of_an_extension), "{name}");
    }
    for name in ["id", "status", "OS-EXT-SRV-ATTR:host", "router:external"] {
        assert!(!is_secret(&mut secrets, name), "{name}");
    }
}

/// An error of Nova's that says `message`.
fn fault(message: &str) -> String {
    json!({ "forbidden": { "message": message, "code": 403 } }).to_string()
}

#[tokio::test]
async fn a_refusal_says_what_to_do_about_it() -> TestResult {
    let page = "<html>a page of the web server's</html>";
    let unavailable = {
        let (takes, mut reply) = answer(503, page);
        if let Ok(answer) = &mut reply {
            answer.reason = "Service Unavailable".to_string();
        }
        (takes, reply)
    };
    for (reply, stderr, why) in [
        (
            answer(401, "{}"),
            "HTTP 401",
            format!("HTTP 401. Keystone did not accept the token from {SOURCE}. Check that Keystone's keystonemiddleware can validate tokens."),
        ),
        (
            answer(403, &fault("Policy doesn't\n  allow it")),
            "HTTP 403 Policy doesn't allow it",
            format!("HTTP 403 (Policy doesn't allow it). The credential in {SOURCE} may not read this. The OpenStack agent's README says what each level of access sees: hypervisors and services take level 1 or 2, and Cinder's services and pools level 1."),
        ),
        (
            answer(404, "{}"),
            "HTTP 404",
            "HTTP 404. This cloud has no such thing, or Keystone here does not have this API.".to_string(),
        ),
        (
            answer(406, "{}"),
            "HTTP 406",
            "HTTP 406. This Keystone does not speak the API version the agent asked for.".to_string(),
        ),
        (
            answer(300, "{}"),
            "HTTP 300",
            "HTTP 300. This Keystone does not speak the API version the agent asked for.".to_string(),
        ),
        (answer(400, "{}"), "HTTP 400", "HTTP 400.".to_string()),
        // As a web server answers for a service that is stopped.
        (
            unavailable,
            "HTTP 503 Service Unavailable",
            "HTTP 503 (Service Unavailable). Keystone is failing in region RegionOne, or something in front of it is: this is itself a finding.".to_string(),
        ),
    ] {
        let result = that_answers(&reply).run(&settings(&[]), REGIONS).await?;
        assert_no_secret(&result);
        assert_eq!((result.success, result.exit_code), (false, 1));
        assert_eq!((result.stdout.as_str(), result.stderr.as_str()), ("", stderr));
        let why = format!("Exit code 1: Keystone answered GET /regions with {why}");
        assert_eq!(result.error, Some(why));
    }
    Ok(())
}

#[tokio::test]
async fn a_credential_that_its_rules_limit_is_told_which_rules_to_use() -> TestResult {
    let mut limited_token = token();
    if let Some(token) = limited_token.as_object_mut() {
        let rules = json!({ "access_rules": [{ "service": "compute" }] });
        token.insert("application_credential".to_string(), rules);
    }
    let login = logged_in("token-1", &limited_token)?;
    let cloud = FakeCloud::new(move |request| {
        if request.method == Method::POST {
            return Some(login.clone());
        }
        (request.path != NOVA_ROOT).then(|| answer(401, "{}"))
    });
    let result = cloud
        .run(&settings(&[]), "openstack volume service list")
        .await?;
    assert_eq!((cloud.logins().len(), cloud.calls().len()), (1, 1));
    let why = "Exit code 1: Cinder answered GET /os-services with HTTP 401. This credential is limited by access rules, and they do not list this path, or Cinder has no service_type set for keystonemiddleware. Make a new credential from the rules the OpenStack agent ships (access/application-credential-access-rules.json), which list every read the AI agent makes.";
    assert_eq!(result.error.as_deref(), Some(why));
    Ok(())
}

#[tokio::test]
async fn the_words_of_a_refusal_are_without_secrets() -> TestResult {
    let token = format!("gAAAAA{}", "x".repeat(70));
    let said = format!("Bad database mysql://nova:db-pass-98765@db/nova for {token}");
    let cloud = that_answers(&answer(500, &fault(&said)));
    let result = cloud.run(&settings(&[]), REGIONS).await?;
    let all = format!("{result:?}");
    assert!(
        !all.contains("db-pass-98765") && !all.contains(&token),
        "{all}"
    );
    // What it says after them is whole.
    let error = result.error.unwrap_or_default();
    assert!(error.ends_with("this is itself a finding."), "{error}");
    Ok(())
}

/// The token stays with the agent, and nothing was read: the command never ran.
#[tokio::test]
async fn a_redirect_is_not_followed() -> TestResult {
    let cloud = that_answers(&answer(302, ""));
    let result = cloud.run(&settings(&[]), REGIONS).await?;
    let why = "Keystone answered GET /regions with a redirect (HTTP 302), which the agent never follows, so its token stays with it. The cloud's catalog should name the API itself, not a proxy or a login page.";
    let never_ran = ResourceCommandExecutionResult {
        success: false,
        exit_code: -1,
        stdout: String::new(),
        stderr: String::new(),
        truncated: false,
        error: Some(why.to_string()),
    };
    assert_eq!(result, never_ran);
    assert_eq!(cloud.calls().len(), 1);
    Ok(())
}

/// A login page or a proxy's, with 200.
#[tokio::test]
async fn an_answer_that_is_not_the_services_is_a_failure() -> TestResult {
    let page = "<html>\n<h1>Log in</h1>\n</html>";
    let cloud = that_answers(&answer(200, page));
    let result = cloud.run(&settings(&[]), REGIONS).await?;
    let expected = ResourceCommandExecutionResult {
        success: false,
        exit_code: 1,
        stdout: page.to_string(),
        stderr: "HTTP 200: the answer is not Keystone's JSON".to_string(),
        truncated: false,
        error: Some("Exit code 1: the server at /regions answered, but not as Keystone does (its answer is not JSON). Is the catalog's URL for it right?".to_string()),
    };
    assert_eq!(result, expected);
    Ok(())
}
