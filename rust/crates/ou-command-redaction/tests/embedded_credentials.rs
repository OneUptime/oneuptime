//! A credential that stands inside something else is masked before a command's output leaves the
//! machine (#18592): in an address's query or in place of its user, in a connection string, in
//! another setting, in a list, and in a tool's own flag. What stands around it stays readable,
//! and so does what holds no credential.

use ou_command_redaction::{redact_kubectl_output, redact_resource_command_output_with_count};
use ou_resource_policy::AiResourceType;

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
