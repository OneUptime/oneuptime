//! The spellings of a `clouds.yaml`, read as the `openstack` client reads them (Node's
//! `OpenStackExecutor.test.ts`, "parseCloudsYaml").

use super::*;

type TestResult = Result<(), String>;

type Texts<'a> = &'a [(&'a str, &'a str)];

fn entry(name: &str, fields: Texts<'_>, auth: Texts<'_>) -> CloudsYamlEntry {
    let owned = |texts: Texts<'_>| -> HashMap<String, String> {
        texts
            .iter()
            .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
            .collect()
    };
    CloudsYamlEntry {
        name: name.to_string(),
        fields: owned(fields),
        auth: owned(auth),
    }
}

/// `text` holds these clouds and no others.
fn assert_holds(text: &str, expected: &[CloudsYamlEntry]) -> TestResult {
    let read = parse_clouds_yaml(text)?;
    let names = |of: &[CloudsYamlEntry]| -> Vec<String> {
        of.iter().map(|entry| entry.name.clone()).collect()
    };
    assert_eq!(names(&read), names(expected), "{text}");
    for (read, expected) in read.iter().zip(expected) {
        assert_eq!(read.fields, expected.fields, "{text}");
        assert_eq!(read.auth, expected.auth, "{text}");
    }
    Ok(())
}

#[test]
fn what_the_installer_writes_is_read_escapes_and_all() -> TestResult {
    let text = r#"clouds:
  "Region One":
    region_name: "Region One"
    identity_api_version: 3
    auth:
      auth_url: "https://k.example/v3"
      application_credential_secret: "a\"b\\c#d e"
"#;
    let expected = entry(
        "Region One",
        &[("region_name", "Region One"), ("identity_api_version", "3")],
        &[
            ("auth_url", "https://k.example/v3"),
            ("application_credential_secret", "a\"b\\c#d e"),
        ],
    );
    assert_holds(text, &[expected])
}

#[test]
fn what_people_write_by_hand_is_read() -> TestResult {
    let text = [
        "---",
        "# A comment",
        "",
        "clouds: # all of them",
        "  devstack:   # the cloud",
        "    region_name: RegionOne # the region",
        "    verify: false",
        "    auth: # how it logs in",
        "      auth_url: 'https://k.example/v3' # with the version",
        "      username: 'it''s me'",
        "      password: \"p#w\"",
        "      project_name: 0123",
        "    interface: internal",
        "  other:",
        "    region_name:",
        "    auth: {auth_url: https://o.example, username: null, password: \"null\"}",
        "...",
        "not: read",
        "",
    ]
    .join("\r\n");
    let devstack = entry(
        "devstack",
        &[
            ("region_name", "RegionOne"),
            ("verify", "false"),
            ("interface", "internal"),
        ],
        &[
            ("auth_url", "https://k.example/v3"),
            ("username", "it's me"),
            ("password", "p#w"),
            ("project_name", "0123"),
        ],
    );
    let other = entry(
        "other",
        &[],
        &[("auth_url", "https://o.example"), ("password", "null")],
    );
    assert_holds(&text, &[devstack, other])
}

#[test]
fn what_the_agent_does_not_read_is_left_alone() -> TestResult {
    let text = "public-clouds:
  x:
    auth:
      auth_url: https://no.example
clouds:
  a:
    regions:
    - RegionOne
    - name: RegionTwo
      values: [1, {2: 3}]
    metadata:
      nested:
        auth_url: https://no.example
    auth:
      auth_url: https://k.example
cache:
  expiration_time: 3600
";
    assert_holds(
        text,
        &[entry("a", &[], &[("auth_url", "https://k.example")])],
    )
}

#[test]
fn what_an_alias_stands_for_is_read_in_its_place() -> TestResult {
    let text = "x-shared: &shared
  auth_url: https://k.example
  username: monitoring
clouds:
  a:
    region_name: &one RegionOne
    auth:
      <<: *shared
      username: own
  b:
    region_name: *one
    auth: *shared
";
    let a = entry(
        "a",
        &[("region_name", "RegionOne")],
        &[("auth_url", "https://k.example"), ("username", "own")],
    );
    let b = entry(
        "b",
        &[("region_name", "RegionOne")],
        &[
            ("auth_url", "https://k.example"),
            ("username", "monitoring"),
        ],
    );
    assert_holds(text, &[a, b])
}

#[test]
fn a_file_that_cannot_be_read_says_where_and_quotes_nothing_of_it() {
    let secret = "correct-horse-battery-staple";
    let cases = [
        (
            format!("clouds:\n  a:\n    auth:\n      password: \"{secret}\n"),
            "clouds.yaml line ",
        ),
        (
            format!("clouds:\n  a:\n\tauth: {secret}\n"),
            "clouds.yaml line 3 is not YAML the agent can read: tab",
        ),
        (
            format!("clouds:\n  a:\n    auth: {secret}\n   b: c\n"),
            "clouds.yaml line ",
        ),
        (
            format!("other: {secret}\n"),
            "clouds.yaml has no \"clouds:\" section.",
        ),
        (String::new(), "clouds.yaml has no \"clouds:\" section."),
        (
            format!("{}{secret}", "- ".repeat(100_000)),
            "clouds.yaml holds more lists and maps within each other than the agent reads.",
        ),
    ];
    for (text, expected) in cases {
        let problem = parse_clouds_yaml(&text).err().unwrap_or_default();
        assert!(problem.starts_with(expected), "{problem}");
        assert!(!problem.contains(secret), "{problem}");
    }
}

#[test]
fn the_agent_takes_the_entry_named_for_it_else_the_exporters_first_else_the_files() {
    let text = "clouds:\n  RegionOne: {}\n  RegionTwo: {}\n  Region Three: {}\n";
    let chosen = |settings: &[(&str, &str)]| {
        let env = EnvSource::from_pairs(settings.iter().copied());
        choose_cloud(parse_clouds_yaml(text)?, &env).map(|entry| entry.name)
    };
    let exporters = OPENSTACK_EXPORTER_CLOUDS_ENV;
    let is = |name: &str| Ok(name.to_string());
    assert_eq!(chosen(&[]), is("RegionOne"));
    for (listed, expected) in [
        ("[RegionTwo,RegionOne]", "RegionTwo"),
        ("[Gone, RegionTwo]", "RegionTwo"),
        ("[\"Region Three\", 'RegionTwo']", "Region Three"),
        ("RegionTwo", "RegionTwo"),
        // An exporter that reads the services' databases needs no entry of the file.
        ("[]", "RegionOne"),
        ("[Gone]", "RegionOne"),
    ] {
        assert_eq!(chosen(&[(exporters, listed)]), is(expected), "{listed}");
    }
    let named = [
        (exporters, "[RegionOne]"),
        (AI_OPENSTACK_CLOUD_ENV, "RegionTwo"),
    ];
    assert_eq!(chosen(&named), is("RegionTwo"));
    assert_eq!(
        chosen(&[(AI_OPENSTACK_CLOUD_ENV, "Gone")]),
        Err("ONEUPTIME_AI_OPENSTACK_CLOUD=\"Gone\" names no entry of clouds.yaml. It holds RegionOne, RegionTwo, Region Three.".to_string())
    );
}

#[test]
fn a_file_without_a_cloud_says_so() {
    for text in ["clouds:\n", "clouds: {}\n"] {
        let chosen = parse_clouds_yaml(text)
            .and_then(|entries| choose_cloud(entries, &EnvSource::new()))
            .map(|entry| entry.name);
        assert_eq!(chosen, Err("clouds.yaml holds no cloud.".to_string()));
    }
}
