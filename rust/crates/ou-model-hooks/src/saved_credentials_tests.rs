use super::*;
use ou_db_pg::find_table;
use ou_schema_ir::{pg_tables, PgColumnDescriptor};
use ou_security_connectors::catalog::{FieldKind, Provider};
use std::collections::BTreeMap;

const IN_DOCUMENTS: [Setting; 8] = [
    AUDIT_LOG_EXPORT,
    SECURITY_EVENT_CONNECTION,
    SECURITY_EVENT_DESTINATION,
    CLOUD_CONNECTION,
    LLM_OBSERVABILITY_CONNECTION,
    VIDEO_CALL_CONNECTION,
    DEVICE_MANAGEMENT_CONNECTION,
    PROJECT_CALL_SMS_CONFIG,
];

fn object(value: Value) -> Object {
    value.as_object().cloned().unwrap_or_default()
}

/// A part of an address as it is saved, in another spelling, and another one.
fn written(part: Part) -> [Value; 3] {
    let runner = |target: &str, waits: u32| {
        json!({
            "X-Team": "one",
            RUNNER_PROXY_KEY: {
                "runnerId": "5b0c1e2a-0000-4000-8000-000000000001",
                "transportMode": "PrivateHttp",
                "targetUrl": target,
                "claimTimeoutMs": waits,
            },
        })
    };
    match part {
        Part::Url => [
            json!("https://one.example.com/api"),
            json!(" HTTPS://One.Example.com:443/api/ "),
            json!("https://two.example.com/api"),
        ],
        Part::Host => [
            json!("one.example.com"),
            json!(" One.Example.com. "),
            json!("two.example.com"),
        ],
        Part::Port => [json!(5432), json!("5432"), json!(5433)],
        Part::Name(_) => [json!("one"), json!("ONE "), json!("two")],
        Part::Runner => [
            runner("https://one.internal/mcp", 1000),
            runner("https://ONE.internal/mcp/", 2000),
            runner("https://two.internal/mcp", 1000),
        ],
    }
}

#[test]
fn another_spelling_of_an_address_is_the_same_address() {
    let same = [
        (
            Part::Url,
            "https://one.example.com",
            "https://one.example.com/",
        ),
        (
            Part::Url,
            "https://one.example.com/a/",
            "https://ONE.example.com/a",
        ),
        (
            Part::Url,
            "http://one.example.com:80/",
            "http://one.example.com#top",
        ),
        (Part::Url, "not an address", "not an address/"),
        (Part::Host, "[2001:DB8::1]", "2001:db8::1"),
        (Part::Name("public"), "", "Public"),
    ];
    for (part, one, other) in same {
        let address = Address { field: "at", part };
        let settings = |text: &str| object(json!({ "at": text }));
        assert!(!address.is_moved(&settings(one), &settings(other)), "{one}");
        assert!(!address.is_moved(&settings(other), &settings(one)), "{one}");
    }
    let others = [
        ("https://one.example.com/a", "https://one.example.com/b"),
        ("https://one.example.com/a", "https://one.example.com/A"),
        ("https://one.example.com", "http://one.example.com"),
        ("https://one.example.com", "https://one.example.com:8443"),
        (
            "https://one.example.com/?to=a",
            "https://one.example.com/?to=b",
        ),
        ("", "https://one.example.com"),
    ];
    for (one, other) in others {
        let settings = |text: &str| object(json!({ "at": text }));
        assert!(
            url("at").is_moved(&settings(one), &settings(other)),
            "{other}"
        );
    }
    // An address in the wire's own form is the text in it.
    let typed = object(json!({ "at": { "_type": "URL", "value": "https://one.example.com/" } }));
    let plain = object(json!({ "at": "https://one.example.com" }));
    assert!(!url("at").is_moved(&plain, &typed));
}

#[test]
fn an_address_that_is_taken_away_is_sent_nothing() {
    let (none, one) = (Object::new(), object(json!({ "at": "one.example.com" })));
    for address in [url("at"), host("at"), name("at")] {
        assert!(!address.is_moved(&one, &none));
        assert!(address.is_moved(&none, &one));
    }
    // A port or a cloud that is left out is the usual one.
    let port_of = |port: Value| object(json!({ "at": port }));
    assert!(port("at").is_moved(&port_of(json!(5433)), &none));
    let cloud = name_or("public", "at");
    assert!(cloud.is_moved(&object(json!({ "at": "usgov" })), &none));
    assert!(!cloud.is_moved(&object(json!({ "at": "public" })), &none));
}

/// Every setting in columns, at each part of its address: the credentials that stay as they are
/// saved are asked for by name, and nothing else is refused.
#[test]
fn each_setting_in_columns_asks_for_its_credentials_at_another_address() -> Result<(), String> {
    for setting in IN_COLUMNS {
        let mut row = Object::new();
        let parts = || setting.bindings.iter().flat_map(|binding| binding.address);
        for part in parts() {
            row.insert(part.field.to_string(), written(part.part)[0].clone());
        }
        for binding in setting.bindings {
            let Credentials::Columns(credentials) = binding.credentials else {
                return Err(format!("{} is kept in columns", setting.table));
            };
            for (column, _) in credentials {
                row.entry(column.to_string()).or_insert(json!("saved"));
            }
            for part in binding.address {
                let [saved, spelled, other] = written(part.part);
                let at = |address: &Value| object(json!({ part.field: address }));
                let what = format!("{}.{}", setting.table, part.field);
                for same in [&saved, &spelled] {
                    assert_eq!(setting.check_columns(&row, &at(same)), Ok(()), "{what}");
                }
                let refused = setting.check_columns(&row, &at(&other));
                let refused = refused.err().unwrap_or_default();
                assert!(refused.starts_with("Enter the "), "{what}: {refused}");
                // The Runner is changed with the headers it is among.
                let kept = || {
                    credentials
                        .iter()
                        .filter(|(column, _)| *column != part.field)
                };
                for (_, name) in kept() {
                    assert!(refused.contains(name), "{what}: {refused}");
                }
                for credential in [json!("another"), json!("saved"), Value::Null] {
                    let mut data = at(&other);
                    data.extend(kept().map(|(column, _)| (column.to_string(), credential.clone())));
                    assert_eq!(setting.check_columns(&row, &data), Ok(()), "{what}");
                }
                let mut nothing_saved = row.clone();
                nothing_saved.retain(|column, _| kept().all(|(name, _)| column != name));
                let moved = setting.check_columns(&nothing_saved, &at(&other));
                assert_eq!(moved, Ok(()), "{what}");
            }
        }
        for (column, _) in row.iter().filter(|(column, _)| !setting.is_address(column)) {
            let data = object(json!({ column: "another", "name": "Another name" }));
            assert_eq!(setting.check_columns(&row, &data), Ok(()), "{column}");
        }
    }
    Ok(())
}

#[test]
fn a_token_address_asks_for_the_client_secret_alone() {
    let row = object(json!({
        "hostname": "smtp.example.com", "port": 587, "password": "p", "clientSecret": "s",
        "tokenUrl": "https://login.example.com/token",
    }));
    let refused = |data: Value| {
        let refused = PROJECT_SMTP_CONFIG.check_columns(&row, &object(data));
        refused.err().unwrap_or_default()
    };
    assert_eq!(
        refused(json!({ "tokenUrl": "https://login.example.net/token" })),
        "Enter the client secret again: a saved client secret is only sent to the address it was entered for."
    );
    assert_eq!(
        refused(json!({ "hostname": "smtp.example.net", "tokenUrl": "https://login.example.net" })),
        "Enter the password and the client secret again: saved credentials are only sent to the address they were entered for."
    );
    assert_eq!(
        refused(json!({ "port": 465, "clientSecret": null })),
        "Enter the password again: a saved password is only sent to the address it was entered for."
    );
}

/// The headers of an MCP server also say which Runner reaches it, which is no credential.
#[test]
fn the_runner_of_an_mcp_server_is_part_of_its_address() {
    let [through_one, _, through_another] = written(Part::Runner);
    let only_a_runner = json!({ RUNNER_PROXY_KEY: through_one[RUNNER_PROXY_KEY] });
    let row = object(json!({
        "url": "https://mcp.example.com", "bearerToken": "t", "headers": only_a_runner,
    }));
    let check = |data: Value| EXTERNAL_MCP_SERVER.check_columns(&row, &object(data));
    let bearer_token = "Enter the bearer token again: a saved bearer token is only sent to the address it was entered for.";
    for data in [
        json!({ "url": "https://mcp.example.net" }),
        json!({ "headers": through_another }),
        json!({ "headers": through_another.to_string() }),
    ] {
        assert_eq!(check(data), Err(bearer_token.to_string()));
    }
    assert_eq!(check(json!({ "headers": through_one })), Ok(()));
    let without_a_runner = json!({ "headers": { "X-Team": "two" } });
    assert_eq!(check(without_a_runner), Err(bearer_token.to_string()));
}

#[test]
fn each_setting_in_documents_asks_for_its_credentials_at_another_address() {
    for setting in IN_DOCUMENTS {
        for part in setting.bindings.iter().flat_map(|binding| binding.address) {
            let [saved, spelled, other] = written(part.part);
            let at = |address: &Value| object(json!({ part.field: address, "name": "n" }));
            let kept = object(json!({
                "apiToken": "t", "caCertificate": "c", "clientCertificate": "c", "password": "",
            }));
            let check = |address: &Value, credentials: &Object, given: Value| {
                let settings = (&at(&saved), &at(address));
                setting.check_documents(settings, (credentials, &object(given)), |key| {
                    (key == "apiToken").then_some("Authentication Token")
                })
            };
            let what = format!("{}.{}", setting.table, part.field);
            for same in [&saved, &spelled] {
                assert_eq!(check(same, &kept, json!({})), Ok(()), "{what}");
            }
            for given in [
                json!({}),
                json!({ "apiToken": "" }),
                json!({ "clientSecret": "s" }),
            ] {
                assert_eq!(
                    check(&other, &kept, given),
                    Err("Enter the authentication token again: a saved authentication token is only sent to the address it was entered for.".to_string()),
                    "{what}"
                );
            }
            // Given with the change, though it is the same one, or taken away.
            assert_eq!(check(&other, &kept, json!({ "apiToken": "t" })), Ok(()));
            assert_eq!(
                check(&other, &Object::new(), json!({ "apiToken": null })),
                Ok(())
            );
        }
    }
}

#[test]
fn a_credential_the_form_has_no_name_for_is_asked_for_by_its_key() {
    let at = |tenant: &str| object(json!({ "tenantId": tenant }));
    let kept = object(json!({ "clientSecret": "s", "oldKey": "k", "sasToken": "t" }));
    let title_of = |key: &str| match key {
        "clientSecret" => Some("Client secret"),
        "sasToken" => Some("SAS token"),
        _ => None,
    };
    let settings = (&at("one"), &at("two"));
    assert_eq!(
        CLOUD_CONNECTION.check_documents(settings, (&kept, &Object::new()), title_of),
        Err("Enter the client secret, the oldKey and the SAS token again: saved credentials are only sent to the address they were entered for.".to_string())
    );
}

/// Why a table that has a credential nobody reads back beside an address has no rule here.
const HELD_OTHERWISE: [(&str, &str); 10] = [
    (
        "HostCredentialProfile",
        "names no address: each host that uses it has its own",
    ),
    (
        "NetworkControllerConnection",
        "keeps its region and its organization",
    ),
    (
        "NetworkSnmpCredentialProfile",
        "names no address: each network device that uses it has its own",
    ),
    (
        "OpenStackCloud",
        "bound to its address, its probe and its certificate",
    ),
    ("OpenStackCloudCheck", "bound to its cloud's address"),
    (
        "OpenStackProjectNotice",
        "webhookUrl is itself the secret; changing it replaces it rather than sending another secret there",
    ),
    (
        "StatusPage",
        "embeddedOverallStatusToken is an inbound embed token, not sent to SMTP or SMS configs",
    ),
    (
        "StorageArrayConnection",
        "bound to its address, its probe and its certificate",
    ),
    (
        "VMwareVCenter",
        "bound to its address, its probe and its certificate",
    ),
    (
        "XcpNgConnection",
        "bound to its address, its probe and its certificate",
    ),
];

/// The words an address has in the name of its column, `config` being where a connection keeps
/// all of its settings.
const WORDS_OF_ADDRESSES: [&str; 12] = [
    "url", "uri", "host", "hostname", "address", "endpoint", "domain", "port", "region", "tenant",
    "server", "config",
];

fn words_of(name: &str) -> Vec<String> {
    let chars: Vec<char> = name.chars().collect();
    let mut words: Vec<String> = Vec::new();
    for (i, &letter) in chars.iter().enumerate() {
        let is_up = letter.is_uppercase();
        if words.is_empty() {
            words.push(letter.to_string());
        } else if !is_up {
            if let Some(word) = words.last_mut() {
                word.push(letter);
            }
        } else {
            let prev_up = chars[i - 1].is_uppercase();
            let next_lower = chars.get(i + 1).is_some_and(|c| c.is_lowercase());
            if prev_up && !next_lower {
                if let Some(word) = words.last_mut() {
                    word.push(letter);
                }
            } else {
                words.push(letter.to_string());
            }
        }
    }
    words.iter().map(|word| word.to_lowercase()).collect()
}

fn is_credential_column(column: &PgColumnDescriptor) -> bool {
    column.read_permissions().is_empty()
        || ((column.encrypted || column.secret)
            && column
                .update_permissions()
                .iter()
                .any(|p| !column.read_permissions().contains(p)))
}

#[test]
fn every_table_with_a_credential_beside_an_address_has_a_rule() {
    let may_change = |column: &&PgColumnDescriptor| !column.update_permissions().is_empty();
    let may_read = |column: &PgColumnDescriptor| !column.read_permissions().is_empty();
    let mut found: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for table in pg_tables() {
        let changed = || table.columns().iter().filter(may_change);
        let addresses = changed().filter(|column| {
            let mut words = words_of(column.name).into_iter();
            may_read(column) && words.any(|word| WORDS_OF_ADDRESSES.contains(&word.as_str()))
        });
        if changed().any(is_credential_column) {
            let addresses: Vec<&str> = addresses.map(|column| column.name).collect();
            if !addresses.is_empty() {
                found.insert(table.table_name, addresses);
            }
        }
    }
    let settings = || IN_COLUMNS.iter().chain(&IN_DOCUMENTS);
    for (table, addresses) in &found {
        assert!(
            settings().any(|setting| setting.table == *table)
                || HELD_OTHERWISE.iter().any(|(held, _)| held == table),
            "{table} keeps a credential beside {addresses:?}: name its address in saved_credentials.rs"
        );
    }
    for table in settings()
        .map(|setting| setting.table)
        .chain(HELD_OTHERWISE.map(|(table, _)| table))
    {
        assert!(found.contains_key(table), "{table} is out of date here");
    }
}

/// The columns a rule names are the table's, and its credentials are ones an editor may not read back.
#[test]
fn the_rules_name_columns_that_exist() -> Result<(), String> {
    for setting in IN_COLUMNS {
        let table = find_table(setting.table).ok_or(setting.table)?;
        let column = |name: &str| table.columns().iter().find(|column| column.name == name);
        for binding in setting.bindings {
            for part in binding.address {
                assert!(column(part.field).is_some(), "{}", part.field);
            }
            if let Credentials::Columns(credentials) = binding.credentials {
                for (name, _) in credentials {
                    let column = column(name).ok_or(*name)?;
                    assert!(is_credential_column(column), "{name}");
                }
            }
        }
    }
    Ok(())
}

#[test]
fn every_address_of_a_security_connection_is_named() {
    for provider in Provider::ALL {
        let definition = provider.definition();
        for field in definition.config_fields {
            if matches!(field.kind, FieldKind::Url) {
                assert!(
                    SECURITY_EVENT_CONNECTION.is_address(field.key),
                    "{}: {}",
                    definition.title,
                    field.key
                );
            }
        }
    }
}

/// What the forms' copy of the rule says (`Common/Utils/SavedCredentials.ts`), as its own test
/// writes it.
const OF_THE_FORMS: &str = include_str!("../tests/fixtures/saved_credentials.json");

#[test]
fn the_forms_ask_for_a_credential_where_a_change_without_it_is_refused(
) -> Result<(), Box<dyn std::error::Error>> {
    let forms: Value = serde_json::from_str(OF_THE_FORMS)?;
    let named = |part: Part| match part {
        Part::Url => ("url", ""),
        Part::Host => ("host", ""),
        Part::Port => ("port", ""),
        Part::Name(usual) => ("name", usual),
        Part::Runner => ("runner", ""),
    };
    let rule_of = |binding: &Binding| {
        let address = binding.address.iter().map(|at| {
            let (part, usual) = named(at.part);
            json!({ "field": at.field, "part": part, "usual": usual })
        });
        let credentials = match binding.credentials {
            Credentials::Columns(columns) => columns.iter().map(|(column, _)| *column).collect(),
            Credentials::Document => Value::Null,
        };
        json!({ "address": address.collect::<Value>(), "credentials": credentials })
    };
    let rules = IN_COLUMNS.iter().chain(&IN_DOCUMENTS).map(|setting| {
        let bindings = setting.bindings.iter().map(rule_of);
        (setting.table.to_string(), bindings.collect::<Value>())
    });
    assert_eq!(Value::Object(rules.collect()), forms["rules"]);

    let cases = forms["addresses"].as_array().ok_or("no addresses")?;
    assert!(cases.len() > 30);
    for case in cases {
        let parts = [Part::Url, Part::Host, Part::Port, Part::Runner];
        let names = ["", "public", "na"].map(Part::Name);
        let part = parts.into_iter().chain(names).find(|part| {
            let (part, usual) = named(*part);
            case["part"] == part && case["usual"] == usual
        });
        let address = Address {
            field: "at",
            part: part.ok_or_else(|| format!("{case} names no part of an address"))?,
        };
        let settings = |at: &Value| object(json!({ "at": at }));
        let is_moved = address.is_moved(&settings(&case["saved"]), &settings(&case["changed"]));
        assert_eq!(case["isMoved"], is_moved, "{case}");
    }
    Ok(())
}

#[test]
fn empty_or_whitespace_credential_values_cannot_bypass_column_rebind_protection() {
    let saved = object(json!({
        "url": "https://one.example.com/api",
        "apiToken": "enc:saved-token",
        "customHeaders": { "Authorization": "Bearer secret" },
    }));

    // Empty string, whitespace, and typed HashedString wrapper with empty value must be rejected
    // because PgService::protect_write_columns drops empty strings while preserving old secrets.
    for bypass in [
        json!({
            "url": "https://attacker.example.com/api",
            "apiToken": "",
            "customHeaders": "",
        }),
        json!({
            "url": "https://attacker.example.com/api",
            "apiToken": "   ",
            "customHeaders": "   ",
        }),
        json!({
            "url": "https://attacker.example.com/api",
            "apiToken": { "_type": "HashedString", "value": "" },
            "customHeaders": { "_type": "HashedString", "value": "  " },
        }),
    ] {
        let result = DATA_SOURCE.check_columns(&saved, &object(bypass.clone()));
        assert!(
            result.is_err(),
            "expected empty credential bypass to be rejected: {bypass}"
        );
    }

    // Explicit null (clears column in PostgreSQL) and non-empty replacements remain allowed.
    for allowed in [
        json!({
            "url": "https://attacker.example.com/api",
            "apiToken": null,
            "customHeaders": null,
        }),
        json!({
            "url": "https://attacker.example.com/api",
            "apiToken": { "_type": "HashedString", "value": null },
            "customHeaders": {},
        }),
        json!({
            "url": "https://attacker.example.com/api",
            "apiToken": "new-token",
            "customHeaders": { "Authorization": "Bearer new" },
        }),
    ] {
        let result = DATA_SOURCE.check_columns(&saved, &object(allowed.clone()));
        assert!(
            result.is_ok(),
            "expected explicit clear/replacement to succeed: {allowed} -> {result:?}"
        );
    }
}
