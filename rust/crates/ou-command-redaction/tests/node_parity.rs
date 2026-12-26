//! The port says what Node's output redactors said of every text their tests fed them
//! (fixtures written by Scripts/RustCodegen/GenerateOutputRedactionFixtures.js), but for what
//! [`since_node`] lists.
//!
//! It masks more than they did before a command's output leaves the machine (#18592): a credential
//! that stands inside something else, in an address's query or in place of its user, in a
//! connection string, in another setting, in a list, and in a tool's own flag. What stands around
//! it stays readable, and so does what holds no credential.

use ou_command_redaction::{
    redact_kubectl_output, redact_resource_command_output,
    redact_resource_command_output_with_count,
};
use ou_resource_policy::AiResourceType;
use serde::Deserialize;
use std::collections::HashMap;

#[derive(Deserialize)]
struct KubectlCase {
    text: String,
    out: String,
    count: usize,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ResourceCase {
    resource_type: String,
    program: String,
    text: String,
    out: String,
    count: usize,
}

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn fixture<T: serde::de::DeserializeOwned>(
    name: &str,
) -> Result<Vec<T>, Box<dyn std::error::Error>> {
    let path = format!("{}/tests/fixtures/{name}.json", env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(&path).map_err(|err| format!("{path}: {err}"))?;
    Ok(serde_json::from_str(&text).map_err(|err| format!("{path}: {err}"))?)
}

fn report(name: &str, total: usize, mismatches: &[String]) {
    assert!(
        mismatches.is_empty(),
        "{name}: {} of {total} cases differ from Node. First ones:\n{}",
        mismatches.len(),
        mismatches
            .iter()
            .take(8)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n---\n")
    );
}

/// The answers that are no longer Node's (#18592): a pair keeps its name where its value is
/// masked (Node took `secretName=` for base64), and a quoted value is looked into.
fn since_node() -> HashMap<String, (String, usize)> {
    let token = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U";
    let mut answers = HashMap::from([(
        r#"msg="login\npassword: x\nuser: bob""#.to_string(),
        (
            r#"msg="login\npassword: [redacted]\nuser: bob""#.to_string(),
            1,
        ),
    )]);
    answers.insert(
        "curl -H 'Authorization: Basic dXNlcjpwYXNzd29yZA===' x".to_string(),
        ("curl -H 'Authorization: [redacted]' x".to_string(), 1),
    );
    for name in ["secretName", "secretKeyRef"] {
        for (value, masked, count) in [
            ("[redacted]", "[redacted]", 0),
            (token, "[redacted-jwt]", 1),
        ] {
            answers.insert(
                format!("{name}={value}"),
                (format!("{name}={masked}"), count),
            );
            answers.insert(
                format!("connecting {name}={value} host: db"),
                (
                    format!("connecting {name}={masked} host: [redacted]"),
                    count + 1,
                ),
            );
        }
    }
    answers
}

#[test]
fn kubectl_output_is_redacted_as_node_redacted_it() -> TestResult {
    let cases: Vec<KubectlCase> = fixture("kubectl")?;
    let mut since_node = since_node();
    let mut mismatches = Vec::new();
    for case in &cases {
        let got = redact_kubectl_output(&case.text);
        let (out, count) = since_node
            .remove(&case.text)
            .unwrap_or_else(|| (case.out.clone(), case.count));
        if got.text != out || got.redaction_count != count {
            mismatches.push(format!(
                "input: {:?}\nwant:  {:?} ({})\nrust:  {:?} ({})",
                case.text, out, count, got.text, got.redaction_count
            ));
        }
    }
    assert!(since_node.is_empty(), "no such case: {since_node:?}");
    report("kubectl", cases.len(), &mismatches);
    Ok(())
}

#[test]
fn resource_command_output_is_redacted_as_node_redacted_it() -> TestResult {
    let cases: Vec<ResourceCase> = fixture("resource")?;
    let mut mismatches = Vec::new();
    for case in &cases {
        let Some(resource_type) = AiResourceType::parse(&case.resource_type) else {
            mismatches.push(format!("unknown resource type {}", case.resource_type));
            continue;
        };
        let got =
            redact_resource_command_output_with_count(resource_type, &case.program, &case.text);
        if got.text != case.out || got.redaction_count != case.count {
            mismatches.push(format!(
                "{} {}\ninput: {:?}\nnode:  {:?} ({})\nrust:  {:?} ({})",
                case.resource_type,
                case.program,
                case.text,
                case.out,
                case.count,
                got.text,
                got.redaction_count
            ));
        }
    }
    report("resource", cases.len(), &mismatches);
    Ok(())
}

#[test]
fn generic_json_and_resource_redactors_cover_unicode_escapes_numbers_describe_and_tables() {
    // 1. JSON parser & serializer edge cases in json.rs / resource.rs:
    //    escaped chars (\", \\, \/, \b, \f, \n, \r, \t, \uXXXX, surrogate pair \uD83D\uDE00,
    //    control char \u0007), scientific notation numbers (1e+5, -2.5E-3, 0.25), booleans, nulls, nested arrays.
    let json_output = concat!(
        r#"{"kind":"Secret","metadata":{"name":"app-sec","annotations":{"kubectl.kubernetes.io/last-applied-configuration":"{\"secret\":\"hidden\"}"}},"#,
        r#""data":{"api_key":"c2VjcmV0X3ZhbHVl","note":"line1\nline2\t\"q\"\\\/slash\b\f\r\u0007\u0041\uD83D\uDE00"},"#,
        r#""stats":{"sciPos":1e+5,"sciNeg":-2.5E-3,"frac":0.25,"flag":true,"empty":null,"arr":[1,2,{"password":"nested_secret_value"}]}}"#
    );
    let r_json =
        redact_resource_command_output_with_count(AiResourceType::Host, "curl", json_output);
    assert!(r_json.redaction_count >= 2);
    assert!(!r_json.text.contains("c2VjcmV0X3ZhbHVl"));
    assert!(!r_json.text.contains("nested_secret_value"));
    assert!(!r_json.text.contains("hidden"));

    // 2. kubectl describe ConfigMap & Secret sections with ====, ----, BinaryData, inline tokens, and multiline block scalars
    let describe_output = concat!(
        "Name:         app-config\n",
        "Namespace:    prod\n",
        "Data\n",
        "====\n",
        "app.yaml:\n",
        "----\n",
        "host: db.internal\n",
        "Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjMifQ.sigvalue1234567890\n",
        "db_password: |\n",
        "  line-one-secret\n",
        "  line-two-secret\n",
        "api_secret:\n",
        "----\n",
        "super-secret-cm-value\n",
        "BinaryData\n",
        "====\n",
        "tls.key: 1024 bytes\n",
        "Events:  <none>\n"
    );
    let r_desc = redact_kubectl_output(describe_output);
    assert!(r_desc.redaction_count >= 3);
    assert!(!r_desc.text.contains("line-one-secret"));
    assert!(!r_desc.text.contains("super-secret-cm-value"));
    assert!(!r_desc.text.contains("sigvalue1234567890"));

    // 3. Docker/Podman/Host env inspect & tabular output + unicode escape in key/value + short password flags
    let docker_env = concat!(
        "[\n",
        "  {\n",
        "    \"Config\": {\n",
        "      \"Env\": [\n",
        "        \"PATH=/usr/bin\",\n",
        "        \"DB_PASSWORD=my\\u005fsecret\\u0021\",\n",
        "        \"AUTH_TOKEN=tok_abc_987654321\"\n",
        "      ],\n",
        "      \"Cmd\": [\"redis-cli\", \"-a\", \"redisSecret1\", \"ping\"],\n",
        "      \"Entrypoint\": [\"mysql\", \"-pMySqlPass2\", \"-e\", \"select 1\"]\n",
        "    }\n",
        "  }\n",
        "]\n"
    );
    let r_docker =
        redact_resource_command_output_with_count(AiResourceType::DockerHost, "docker", docker_env);
    assert!(r_docker.redaction_count >= 4);
    assert!(!r_docker.text.contains("tok_abc_987654321"));
    assert!(!r_docker.text.contains("redisSecret1"));
    assert!(!r_docker.text.contains("MySqlPass2"));

    // 4. Proxmox tabular CLI output with credential columns & PEM private key truncation + ps process flags
    let pem_and_table = concat!(
        "+----------+----------------------------------+\n",
        "| key      | value                            |\n",
        "+----------+----------------------------------+\n",
        "| id       | 12345                            |\n",
        "| cipassword | proxmox_ci_secret_999          |\n",
        "| password | my_pve_password_888              |\n",
        "+----------+----------------------------------+\n",
        "-----BEGIN RSA PRIVATE KEY-----\n",
        "MIIEowIBAAKCAQEA0123456789abcdef\n"
    );
    let r_pve = redact_resource_command_output_with_count(
        AiResourceType::ProxmoxCluster,
        "pvesh",
        pem_and_table,
    );
    assert!(r_pve.redaction_count >= 3, "got: {:?}", r_pve);
    assert!(!r_pve.text.contains("proxmox_ci_secret_999"));
    assert!(!r_pve.text.contains("my_pve_password_888"));
    assert!(!r_pve.text.contains("MIIEowIBAAKCAQEA"));

    let ps_out = redact_resource_command_output_with_count(
        AiResourceType::Host,
        "ps",
        "root 101 0.0 0.1 curl -u admin:curlSecret7 --proxy-user p:proxySecret8 https://api.example\n",
    );
    assert!(!ps_out.text.contains("curlSecret7"));
    assert!(!ps_out.text.contains("proxySecret8"));

    // 5. Systemd / ps / env / cloud CLI flags with escaped quotes and YAML list items
    let cli_yaml = concat!(
        "containers:\n",
        "- name: app\n",
        "  args:\n",
        "  - --client-secret\n",
        "  - superClientSecret42\n",
        "  - --db-password=inlineDbPass99\n",
        "  env:\n",
        "  - name: SMTP_PASS\n",
        "    value: mailPass777\n",
        "  - name: NORMAL_VAR\n",
        "    value: https://admin:urlPass555@db.example.com:5432/prod\n"
    );
    let r_cli = redact_kubectl_output(cli_yaml);
    assert!(r_cli.redaction_count >= 4);
    assert!(!r_cli.text.contains("superClientSecret42"));
    assert!(!r_cli.text.contains("inlineDbPass99"));
    assert!(!r_cli.text.contains("mailPass777"));
    assert!(!r_cli.text.contains("urlPass555"));

    // 6. journalctl JSON lines: exercise every JSON token, numeric format, object key order,
    //    repeated keys, unicode escapes/surrogates, control chars, and invalid JSON fallbacks.
    let journal_lines = concat!(
        r#"{"2":"two","0":"zero","10":"ten","flag":true,"off":false,"empty":null,"arr":[],"obj":{},"#,
        r#""nums":[0,-0,42,3.14,0.000123,1e-8,1e25,-1.5e+25,5e-10],"#,
        r#""dup":"first","dup":"second","esc":"a\"b\\c\/d\be\ff\ng\rh\ti\u0001\u0041\uD83D\uDE00","#,
        r#""MESSAGE":"Authorization: Bearer journalSecretToken999","_CMDLINE":"curl --token journalCmdSecret123","SYSLOG_IDENTIFIER":"app"}"#,
        "\n",
        r#"{"MESSAGE":"plain","bad_surrogate":"\uD800\u0041","token":"rawToken888"}"#,
        "\n",
        r#"{"MESSAGE":"trailing"} extra"#,
        "\n",
        r#"{"MESSAGE":"bad_num":1.}"#,
        "\n",
        r#"{"MESSAGE":"bad_exp":1e+}"#,
        "\n",
        r#"{"MESSAGE":"bad_esc":"\q"}"#,
        "\n",
        r#"{"MESSAGE":"bad_ctrl":"a"#,
        "\x01",
        "\"}\n",
        r#"{"MESSAGE": [1, 2, ]}"#,
        "\n",
        r#"{123: "non-string-key"}"#,
        "\n",
        r#"{"a" "missing-colon"}"#,
        "\n",
        r#"{"a": 1 "missing-comma"}"#,
        "\n",
        r#"{"a": tru}"#,
        "\n",
        r#"{"a": fals}"#,
        "\n",
        r#"{"a": nul}"#,
        "\n"
    );
    let r_j = redact_resource_command_output_with_count(
        AiResourceType::Host,
        "journalctl",
        journal_lines,
    );
    assert!(r_j.redaction_count >= 2);
    assert!(!r_j.text.contains("journalSecretToken999"));
    assert!(!r_j.text.contains("rawToken888"));
    assert!(r_j
        .text
        .contains("\"0\":\"zero\",\"2\":\"two\",\"10\":\"ten\""));

    // Deeply nested JSON (>512 depth) triggers parser depth guard cleanly without panicking.
    let deep = format!("{}{}", "[".repeat(520), "]".repeat(520));
    let r_deep =
        redact_resource_command_output_with_count(AiResourceType::Host, "journalctl", &deep);
    assert_eq!(r_deep.redaction_count, 0);

    // 7. Ceph keyring, govc, OpenStack, Xen Orchestra, and Docker/Podman inspect JSON hooks
    let ceph = "[client.admin]\n\tkey = AQB1234567890abcdef1234567890abcdef==\n";
    let r_ceph =
        redact_resource_command_output_with_count(AiResourceType::CephCluster, "ceph", ceph);
    assert!(r_ceph.redaction_count >= 1);
    assert!(!r_ceph.text.contains("AQB1234567890"));

    let govc = "GOVC_PASSWORD=vsphereSecret123\nSessionTicket: ticketSecret456\n";
    let r_govc = redact_resource_command_output_with_count(AiResourceType::Host, "govc", govc);
    assert!(!r_govc.text.contains("vsphereSecret123"));

    let xo = r#"{"password":"xoSecret111","authenticationToken":"xoTok222","ssh_key":"sshKey333"}"#;
    let r_xo = redact_resource_command_output_with_count(AiResourceType::Host, "xo-cli", xo);
    assert!(!r_xo.text.contains("xoSecret111"));
    assert!(!r_xo.text.contains("xoTok222"));

    let db_via_res = redact_resource_command_output(
        AiResourceType::DatabaseServer,
        "db",
        "SELECT * FROM t WHERE email = 'secret@db.test'",
    );
    assert!(!db_via_res.contains("secret@db.test"));

    let os_cli = "export OS_PASSWORD=osPass123\n| token | osTok456 |\n";
    let r_os = redact_resource_command_output_with_count(
        AiResourceType::OpenStackCloud,
        "openstack",
        os_cli,
    );
    assert!(!r_os.text.contains("osPass123"));

    // 8. Kubectl YAML block-scalar env value, ConfigMap non-key inline line, BinaryData describe,
    //    escaped \u003d in docker inspect JSON, and Ceph status data shield restoration.
    let yaml_edges = concat!(
        "apiVersion: v1\n",
        "kind: Pod\n",
        "spec:\n",
        "  containers:\n",
        "  - name: app\n",
        "    env:\n",
        "    - name: API_SECRET_KEY\n",
        "      value: |\n",
        "        multilineSecretLine1\n",
        "        multilineSecretLine2\n",
        "---\n",
        "kind: ConfigMap\n",
        "data:\n",
        "  - Bearer configMapInlineToken1234567890\n",
        "  note: normal\n",
    );
    let r_yaml = redact_kubectl_output(yaml_edges);
    assert!(!r_yaml.text.contains("multilineSecretLine1"));
    assert!(!r_yaml.text.contains("multilineSecretLine2"));
    assert!(!r_yaml.text.contains("configMapInlineToken1234567890"));

    let docker_escaped = concat!(
        "[{\"Config\":{\"Env\":[\"DB_PASSWORD=dockerUniSecret99\",",
        "\"NORMAL=ok\"]},\"Raw\":\"{\\\"Env\\\":[\\\"API_TOKEN=nestedUniSecret88\\u0021\\\"]}\"}]"
    );
    let r_doc = redact_resource_command_output_with_count(
        AiResourceType::DockerHost,
        "docker",
        docker_escaped,
    );
    assert!(!r_doc.text.contains("dockerUniSecret99"));
    assert!(!r_doc.text.contains("nestedUniSecret88"));

    let ceph_status = concat!(
        "  cluster:\n",
        "    id:     11111111-2222-3333-4444-555555555555\n",
        "    health: HEALTH_OK\n",
        "  services:\n",
        "    mon: 3 daemons\n",
        "  data:\n",
        "    pools:   4 pools, 128 pgs\n",
        "    objects: 12.3k objects, 45 GiB\n",
        "    usage:   135 GiB used, 865 GiB / 1 TiB avail\n",
        "  io:\n",
        "    client:  1.2 MiB/s rd\n",
    );
    let r_ceph_status =
        redact_resource_command_output_with_count(AiResourceType::CephCluster, "ceph", ceph_status);
    assert!(r_ceph_status.text.contains("4 pools, 128 pgs"));
    assert!(r_ceph_status.text.contains("12.3k objects"));
}

/// A token as a code host writes one, put together here so that no file holds one.
fn token() -> String {
    format!("ghp_{}", "a1B2c3D4e5F6".repeat(3))
}

/// `text` as `program` printed it on a host is `masked`; the server, which masks it again,
/// leaves it as it is.
#[track_caller]
fn assert_masked(program: &str, text: &str, masked: &str, count: usize) {
    let redact =
        |text: &str| redact_resource_command_output_with_count(AiResourceType::Host, program, text);
    let first = redact(text);
    assert_eq!(first.text, masked);
    assert_eq!(first.redaction_count, count, "{masked}");
    assert_eq!(redact(masked).text, masked);
    assert_eq!(redact_kubectl_output(masked).text, masked);
}

#[test]
fn a_containers_log_keeps_its_requests_and_loses_their_tokens() {
    let log = concat!(
        "10.0.0.7 - - [25/Dec/2026:10:00:00 +0000] \"GET /reset-password?token=a1b2c3 HTTP/1.1\" 200 512\n",
        "10.0.0.7 - - [25/Dec/2026:10:00:01 +0000] \"POST /oauth?client_id=shop&client_secret=a1b2&refresh_token=c3d4&lang=en HTTP/1.1\" 302 0\n",
        "level=info msg=\"stored\" url=\"https://files.example.com/a.txt?sv=2024-01-01&sr=b&sig=a1%2Fb2%3D&se=2027\"\n",
        "level=error msg=\"cannot connect\" url=jdbc:postgresql://db:5432/shop?user=app&password=a1b2&ssl=require\n",
        "{\"level\":\"info\",\"url\":\"/invite?team=7\\u0026token=a1b2\\u0026lang=en\",\"status\":200}\n",
        "level=debug msg=\"sending\" header=\"Authorization: Token a1b2\" retries=2\n",
    );
    let masked = concat!(
        "10.0.0.7 - - [25/Dec/2026:10:00:00 +0000] \"GET /reset-password?token=[redacted] HTTP/1.1\" 200 512\n",
        "10.0.0.7 - - [25/Dec/2026:10:00:01 +0000] \"POST /oauth?client_id=shop&client_secret=[redacted]&refresh_token=[redacted]&lang=en HTTP/1.1\" 302 0\n",
        "level=info msg=\"stored\" url=\"https://files.example.com/a.txt?sv=2024-01-01&sr=b&sig=[redacted]&se=2027\"\n",
        "level=error msg=\"cannot connect\" url=jdbc:postgresql://db:5432/shop?user=app&password=[redacted]&ssl=require\n",
        "{\"level\":\"info\",\"url\":\"/invite?team=7\\u0026token=[redacted]\\u0026lang=en\",\"status\":200}\n",
        "level=debug msg=\"sending\" header=\"Authorization: [redacted]\" retries=2\n",
    );
    assert_masked("docker", log, masked, 7);
}

#[test]
fn a_units_log_loses_the_credentials_of_its_connection_strings_and_addresses() {
    let token = token();
    let log = format!(
        concat!(
            "Dec 25 10:00:00 web-1 shop[812]: using Server=db.example.com;User Id=sa;Password=a1,b2;Encrypt=true\n",
            "Dec 25 10:00:01 web-1 deploy[813]: cloning https://{token}@git.example.com/shop.git\n",
            "Dec 25 10:00:02 web-1 deploy[813]: cloning ssh://git@git.example.com/shop.git\n",
            "{{\"MESSAGE\":\"started\",\"_CMDLINE\":\"curl -uapp:a1b2 https://api.example.com/v1?page=2\"}}\n",
        ),
        token = token
    );
    let masked = concat!(
        "Dec 25 10:00:00 web-1 shop[812]: using Server=db.example.com;User Id=sa;Password=[redacted];Encrypt=true\n",
        "Dec 25 10:00:01 web-1 deploy[813]: cloning https://[redacted]@git.example.com/shop.git\n",
        "Dec 25 10:00:02 web-1 deploy[813]: cloning ssh://git@git.example.com/shop.git\n",
        "{\"MESSAGE\":\"started\",\"_CMDLINE\":\"curl -uapp:[redacted] https://api.example.com/v1?page=2\"}\n",
    );
    assert_masked("journalctl", &log, masked, 3);
}

#[test]
fn a_process_list_loses_the_passwords_of_its_command_lines() {
    let list = concat!(
        "root 101 0.0 0.1 docker run --env=DB_PASSWORD=a1b2 --env=LOG_LEVEL=debug shop\n",
        "root 102 0.0 0.1 curl -uapp:a1b2 https://api.example.com/v1?page=2\n",
        "root 103 0.0 0.1 /usr/bin/curl -sS https://auth.example.com/v1?token=a1b2&page=2\n",
        "root 104 0.0 0.1 sqlcmd -S db.example.com -U sa -P a1b2 -d shop\n",
        "root 105 0.0 0.1 ldapsearch -x -H ldap://ldap.example.com -D cn=app -w a1b2 -b dc=example\n",
        "root 106 0.0 0.1 smbclient //files.example.com/backup -U app%a1b2 -c ls\n",
        "root 107 0.0 0.1 ssh -p 2222 -l app web.example.com\n",
    );
    let masked = concat!(
        "root 101 0.0 0.1 docker run --env=DB_PASSWORD=[redacted] --env=LOG_LEVEL=debug shop\n",
        "root 102 0.0 0.1 curl -uapp:[redacted] https://api.example.com/v1?page=2\n",
        "root 103 0.0 0.1 /usr/bin/curl -sS https://auth.example.com/v1?token=[redacted]&page=2\n",
        "root 104 0.0 0.1 sqlcmd -S db.example.com -U sa -P [redacted] -d shop\n",
        "root 105 0.0 0.1 ldapsearch -x -H ldap://ldap.example.com -D cn=app -w [redacted] -b dc=example\n",
        "root 106 0.0 0.1 smbclient //files.example.com/backup -U app%[redacted] -c ls\n",
        "root 107 0.0 0.1 ssh -p 2222 -l app web.example.com\n",
    );
    assert_masked("ps", list, masked, 6);
}

#[test]
fn what_kubectl_prints_loses_them_too() {
    let pod = concat!(
        "apiVersion: v1\n",
        "kind: Pod\n",
        "spec:\n",
        "  containers:\n",
        "  - args:\n",
        "    - curl\n",
        "    - -u\n",
        "    - app:a1b2\n",
        "    - --user=app:a1b2\n",
        "    - https://api.example.com/v1?page=2\n",
        "  - args:\n",
        "    - smbclient\n",
        "    - -Uapp%a1b2\n",
        "    - --env=DB_PASSWORD=a1b2\n",
        "    env:\n",
        "    - name: DATABASE_URL\n",
        "      value: jdbc:sqlserver://db:1433;user=sa;password=a1b2;encrypt=true\n",
        "    - name: HOOK\n",
        "      value: https://hooks.example.com/in?api_key=a1b2&team=7\n",
    );
    let masked = concat!(
        "apiVersion: v1\n",
        "kind: Pod\n",
        "spec:\n",
        "  containers:\n",
        "  - args:\n",
        "    - curl\n",
        "    - -u\n",
        "    - app:[redacted]\n",
        "    - --user=app:[redacted]\n",
        "    - https://api.example.com/v1?page=2\n",
        "  - args:\n",
        "    - smbclient\n",
        "    - -Uapp%[redacted]\n",
        "    - --env=DB_PASSWORD=[redacted]\n",
        "    env:\n",
        "    - name: DATABASE_URL\n",
        "      value: jdbc:sqlserver://db:1433;user=sa;password=[redacted];encrypt=true\n",
        "    - name: HOOK\n",
        "      value: https://hooks.example.com/in?api_key=[redacted]&team=7\n",
    );
    let redacted = redact_kubectl_output(pod);
    assert_eq!(redacted.text, masked);
    assert_eq!(redacted.redaction_count, 6);
    assert_eq!(redact_kubectl_output(masked).text, masked);

    // The same as `-o json` writes it.
    let json = concat!(
        "{\"args\":[\"curl\",\"-u\",\"app:a1b2\",\"https://api.example.com/v1?page=2\"],",
        "\"env\":[{\"name\":\"HOOK\",\"value\":\"https://hooks.example.com/in?api_key=a1b2\\u0026team=7\"}]}",
    );
    assert_eq!(
        redact_kubectl_output(json).text,
        concat!(
            "{\"args\":[\"curl\",\"-u\",\"app:[redacted]\",\"https://api.example.com/v1?page=2\"],",
            "\"env\":[{\"name\":\"HOOK\",\"value\":\"https://hooks.example.com/in?api_key=[redacted]\\u0026team=7\"}]}",
        )
    );
}

#[test]
fn a_list_under_a_credentials_name_loses_every_item() {
    let log = concat!(
        "{\"level\":\"info\",\"headers\":{\"x-api-key\":[\"a1\",\"b2\"],\"accept\":[\"*/*\"]},\"status\":200}\n",
        "level=info msg=\"request\" headers=\"map[Accept:[*/*] X-Api-Key:[a1 b2] User-Agent:[curl]]\"\n",
        "level=debug msg=\"loaded\" config={'api_tokens': ['a1', 'b2'], 'user': 'app'}\n",
        "level=debug msg=\"started\" API_KEYS=a1,b2 PORT=80\n",
    );
    let masked = concat!(
        "{\"level\":\"info\",\"headers\":{\"x-api-key\":[\"[redacted]\",\"[redacted]\"],\"accept\":[\"*/*\"]},\"status\":200}\n",
        "level=info msg=\"request\" headers=\"map[Accept:[*/*] X-Api-Key:[redacted] User-Agent:[curl]]\"\n",
        "level=debug msg=\"loaded\" config={'api_tokens': ['[redacted]', '[redacted]'], 'user': 'app'}\n",
        "level=debug msg=\"started\" API_KEYS=[redacted] PORT=80\n",
    );
    assert_masked("docker", log, masked, 6);

    let values = concat!(
        "users:\n",
        "- name: app\n",
        "  apiKeys:\n",
        "  - a1\n",
        "  - \"b2\"\n",
        "  roles:\n",
        "  - read\n",
        "tokens: [a1, b2]\n",
        "secrets:\n",
        "- name: db\n",
    );
    let masked = concat!(
        "users:\n",
        "- name: app\n",
        "  apiKeys:\n",
        "  - [redacted]\n",
        "  - \"[redacted]\"\n",
        "  roles:\n",
        "  - read\n",
        "tokens: [redacted]\n",
        "secrets:\n",
        "- name: db\n",
    );
    let redacted = redact_kubectl_output(values);
    assert_eq!(redacted.text, masked);
    assert_eq!(redacted.redaction_count, 3);
    assert_eq!(redact_kubectl_output(masked).text, masked);
}

#[test]
fn lines_without_a_credential_stay_as_they_are() {
    for line in [
        "10.0.0.7 - - [25/Dec/2026:10:00:00 +0000] \"GET /items?page=2&sort=name HTTP/1.1\" 200 512",
        "a;b;c",
        "user@host",
        "connected to postgres://app@db.example.com:5432/shop?sslmode=require",
        "Server=db.example.com;Database=shop;TrustServerCertificate=true",
        "curl -sS -o out.json https://api.example.com/v1?page=2",
        "curl: (7) Failed to connect to api.example.com port 443",
        "image=registry.example.com/shop/auth:1.2.3 pulled in 3.2s",
        "caller=auth.go:42 msg=\"GET /healthz\" status=200",
    ] {
        for program in ["docker", "journalctl", "ps"] {
            assert_masked(program, line, line, 0);
        }
        assert_eq!(redact_kubectl_output(line).text, line);
    }
}
