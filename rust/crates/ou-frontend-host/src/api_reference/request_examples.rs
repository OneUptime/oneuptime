//! One request of the reference as each client writes it: the request itself, `curl`, and ten
//! programming languages (the code tabs of `views/code_tabs.html`).

use serde::Serialize;
use serde_json::Value;

/// What stands for the reader's own key in an example.
const API_KEY: &str = "YOUR_API_KEY";

/// A value of an example, its fields in the order they are written.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Sample {
    /// Anything but a list or an object.
    Plain(Value),
    /// A list.
    List(Vec<Sample>),
    /// An object.
    Object(Vec<(String, Sample)>),
}

impl Sample {
    /// An object of `fields`, in their order.
    pub(super) fn object<const N: usize>(fields: [(&str, Self); N]) -> Self {
        Self::Object(
            fields
                .into_iter()
                .map(|(name, value)| (name.to_string(), value))
                .collect(),
        )
    }

    /// A `select` of `fields`.
    pub(super) fn select(fields: &[&str]) -> Self {
        Self::Object(
            fields
                .iter()
                .map(|field| ((*field).to_string(), Self::Plain(Value::Bool(true))))
                .collect(),
        )
    }

    /// The value, its fields in no order.
    #[cfg(any(test, feature = "testing"))]
    pub(super) fn to_value(&self) -> Value {
        match self {
            Self::Plain(value) => value.clone(),
            Self::List(items) => items.iter().map(Self::to_value).collect(),
            Self::Object(fields) => fields
                .iter()
                .map(|(name, value)| (name.clone(), value.to_value()))
                .collect(),
        }
    }

    /// The value as JSON, `indent` spaces a level.
    pub(super) fn to_json(&self, indent: usize) -> String {
        let json = Syntax {
            indent,
            ..Syntax::JSON
        };
        json.write(self, 0)
    }

    fn is_empty(&self) -> bool {
        match self {
            Self::Plain(value) => value.is_null(),
            Self::List(items) => items.is_empty(),
            Self::Object(fields) => fields.is_empty(),
        }
    }
}

impl From<Value> for Sample {
    fn from(value: Value) -> Self {
        match value {
            Value::Array(items) => Self::List(items.into_iter().map(Self::from).collect()),
            Value::Object(fields) => Self::Object(
                fields
                    .into_iter()
                    .map(|(name, value)| (name, Self::from(value)))
                    .collect(),
            ),
            plain => Self::Plain(plain),
        }
    }
}

/// A request an example is made of.
#[derive(Debug, Clone)]
pub(super) struct ExampleRequest<'a> {
    /// `GET`, `POST`, `PUT` or `DELETE`.
    pub(super) method: &'a str,
    /// The server's address and the request's path.
    pub(super) url: String,
    /// Its JSON body, if it has one.
    pub(super) body: Option<Sample>,
}

/// The request as it is sent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(super) struct RequestPreview {
    pub(super) headers: String,
    pub(super) body: String,
}

/// The request in each client's words, by the tab's id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RequestExamples {
    pub(super) request_preview: RequestPreview,
    pub(super) curl: String,
    pub(super) javascript: String,
    pub(super) typescript: String,
    pub(super) python: String,
    pub(super) go: String,
    pub(super) java: String,
    pub(super) csharp: String,
    pub(super) php: String,
    pub(super) ruby: String,
    pub(super) rust: String,
    pub(super) powershell: String,
}

/// How a language writes a value.
struct Syntax {
    object: (&'static str, &'static str),
    empty_object: &'static str,
    list: (&'static str, &'static str),
    key: fn(&str) -> String,
    /// Between two fields of an object.
    separator: &'static str,
    null: &'static str,
    booleans: (&'static str, &'static str),
    text: fn(&str) -> String,
    /// Spaces a level.
    indent: usize,
}

/// `text` between double quotes, as JSON and most languages escape it.
fn quoted(text: &str) -> String {
    Value::from(text).to_string()
}

fn colon_key(key: &str) -> String {
    format!("{}: ", quoted(key))
}

fn arrow_key(key: &str) -> String {
    format!("{} => ", quoted(key))
}

/// A PHP string: `$` starts a variable in one.
fn php_text(text: &str) -> String {
    quoted(text).replace('$', "\\$")
}

/// A Ruby string: `#{` starts an expression in one.
fn ruby_text(text: &str) -> String {
    quoted(text).replace("#{", "\\#{")
}

/// A PowerShell string, whose escape is the backtick.
fn powershell_text(text: &str) -> String {
    let mut escaped = String::from("\"");
    for ch in text.chars() {
        match ch {
            '`' | '"' | '$' => escaped.extend(['`', ch]),
            '\n' => escaped.push_str("`n"),
            other => escaped.push(other),
        }
    }
    escaped.push('"');
    escaped
}

fn powershell_key(key: &str) -> String {
    let is_name = key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !key.starts_with(|c: char| c.is_ascii_digit());
    if is_name {
        format!("{key} = ")
    } else {
        format!("{} = ", powershell_text(key))
    }
}

impl Syntax {
    const JSON: Self = Self {
        object: ("{", "}"),
        empty_object: "{}",
        list: ("[", "]"),
        key: colon_key,
        separator: ",",
        null: "null",
        booleans: ("true", "false"),
        text: quoted,
        indent: 2,
    };
    const PYTHON: Self = Self {
        null: "None",
        booleans: ("True", "False"),
        indent: 4,
        ..Self::JSON
    };
    const RUBY: Self = Self {
        key: arrow_key,
        null: "nil",
        text: ruby_text,
        ..Self::JSON
    };
    // An empty PHP array is an empty JSON list: an empty object says that it is one.
    const PHP: Self = Self {
        object: ("[", "]"),
        empty_object: "(object)[]",
        key: arrow_key,
        text: php_text,
        indent: 4,
        ..Self::JSON
    };
    const POWERSHELL: Self = Self {
        object: ("@{", "}"),
        empty_object: "@{}",
        list: ("@(", ")"),
        key: powershell_key,
        separator: "",
        null: "$null",
        booleans: ("$true", "$false"),
        text: powershell_text,
        indent: 4,
    };

    /// `value`, a field or an item a line, inside `level` levels.
    fn write(&self, value: &Sample, level: usize) -> String {
        let inner = " ".repeat(self.indent * (level + 1));
        let outer = " ".repeat(self.indent * level);
        let lines = |(open, close): (&str, &str), items: Vec<String>, separator: &str| {
            let items = items.join(&format!("{separator}\n{inner}"));
            format!("{open}\n{inner}{items}\n{outer}{close}")
        };
        match value {
            Sample::Plain(plain) => self.plain(plain),
            Sample::List(items) if items.is_empty() => format!("{}{}", self.list.0, self.list.1),
            Sample::Object(fields) if fields.is_empty() => self.empty_object.to_string(),
            Sample::List(items) => {
                let items = items.iter().map(|item| self.write(item, level + 1));
                lines(self.list, items.collect(), ",")
            }
            Sample::Object(fields) => {
                let fields = fields
                    .iter()
                    .map(|(key, value)| (self.key)(key) + &self.write(value, level + 1));
                lines(self.object, fields.collect(), self.separator)
            }
        }
    }

    fn plain(&self, value: &Value) -> String {
        match value {
            Value::Null => self.null.to_string(),
            Value::Bool(true) => self.booleans.0.to_string(),
            Value::Bool(false) => self.booleans.1.to_string(),
            Value::String(text) => (self.text)(text),
            other => other.to_string(),
        }
    }
}

/// A Go literal, on one line.
fn go_value(value: &Sample) -> String {
    match value {
        Sample::Plain(Value::Null) => "nil".to_string(),
        Sample::Plain(plain) => Syntax::JSON.plain(plain),
        Sample::List(items) => {
            let items: Vec<String> = items.iter().map(go_value).collect();
            format!("[]interface{{}}{{{}}}", items.join(", "))
        }
        Sample::Object(fields) => {
            let fields: Vec<String> = fields
                .iter()
                .map(|(key, value)| colon_key(key) + &go_value(value))
                .collect();
            format!("map[string]interface{{}}{{{}}}", fields.join(", "))
        }
    }
}

/// Each `%NAME%` of a language's code, replaced by its value.
fn filled(code: &str, values: &[(&str, &str)]) -> String {
    values.iter().fold(code.to_string(), |code, (name, value)| {
        code.replace(name, value)
    })
}

/// Every line of `text` but its first, `spaces` further in.
fn hanging(text: &str, spaces: usize) -> String {
    text.replace('\n', &format!("\n{}", " ".repeat(spaces)))
}

const JAVASCRIPT: &str = r"const response = await axios({
  method: '%method%',
  url: '%URL%',
  headers: {
    'Content-Type': 'application/json',
    'ApiKey': '%KEY%'
  }%BODY%
});

console.log(response.data);";

const TYPESCRIPT_IMPORTS: &str = r"import axios, { AxiosResponse } from 'axios';

interface ApiResponse {
  // Define your response type here
  [key: string]: unknown;
}

";

const PYTHON: &str = r#"import requests

url = "%URL%"
headers = {
    "Content-Type": "application/json",
    "ApiKey": "%KEY%"
}
%BODY%
print(response.json())"#;

const GO: &str = r#"package main

import (%IMPORTS%
    "fmt"
    "io"
    "net/http"
)

func main() {%BODY%
    req.Header.Set("Content-Type", "application/json")
    req.Header.Set("ApiKey", "%KEY%")

    client := &http.Client{}
    resp, _ := client.Do(req)
    defer resp.Body.Close()

    body, _ := io.ReadAll(resp.Body)
    fmt.Println(string(body))
}"#;

const JAVA: &str = r#"import java.net.URI;
import java.net.http.HttpClient;
import java.net.http.HttpRequest;
import java.net.http.HttpResponse;

public class ApiRequest {
    public static void main(String[] args) throws Exception {
        HttpClient client = HttpClient.newHttpClient();
%JSON%
        HttpRequest request = HttpRequest.newBuilder()
            .uri(URI.create("%URL%"))
            .header("Content-Type", "application/json")
            .header("ApiKey", "%KEY%")
            .method("%METHOD%", HttpRequest.BodyPublishers.%BODY%)
            .build();

        HttpResponse<String> response = client.send(request,
            HttpResponse.BodyHandlers.ofString());

        System.out.println(response.body());
    }
}"#;

const CSHARP: &str = r#"using System;
using System.Net.Http;
using System.Text;
using System.Threading.Tasks;

class Program
{
    static async Task Main()
    {
        using var client = new HttpClient();

        client.DefaultRequestHeaders.Add("ApiKey", "%KEY%");
%BODY%

        var result = await response.Content.ReadAsStringAsync();
        Console.WriteLine(result);
    }
}"#;

const PHP: &str = r#"<?php

$url = "%URL%";

$headers = [
    "Content-Type: application/json",
    "ApiKey: %KEY%"
];
%DATA%
$ch = curl_init($url);
curl_setopt($ch, CURLOPT_RETURNTRANSFER, true);
curl_setopt($ch, CURLOPT_HTTPHEADER, $headers);
curl_setopt($ch, CURLOPT_CUSTOMREQUEST, "%METHOD%");%FIELDS%

$response = curl_exec($ch);
curl_close($ch);

$result = json_decode($response, true);
print_r($result);
?>"#;

const RUBY: &str = r#"require 'net/http'
require 'uri'
require 'json'

uri = URI.parse("%URL%")
http = Net::HTTP.new(uri.host, uri.port)
http.use_ssl = uri.scheme == 'https'

request = Net::HTTP::%Method%.new(uri.request_uri)
request["Content-Type"] = "application/json"
request["ApiKey"] = "%KEY%"
%BODY%
response = http.request(request)
puts JSON.parse(response.body)"#;

const RUST: &str = r#"use reqwest::header::{HeaderMap, HeaderValue, CONTENT_TYPE};%IMPORT%

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let client = reqwest::Client::new();

    let mut headers = HeaderMap::new();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    headers.insert("ApiKey", HeaderValue::from_static("%KEY%"));
%BODY%
    let response = client
        .%method%("%URL%")
        .headers(headers)%JSON%
        .send()
        .await?;

    let result: serde_json::Value = response.json().await?;
    println!("{:#?}", result);

    Ok(())
}"#;

const POWERSHELL: &str = r#"$headers = @{
    "Content-Type" = "application/json"
    "ApiKey" = "%KEY%"
}
%BODY%
$response = Invoke-RestMethod -Uri "%URL%" -Method %METHOD% -Headers $headers%SEND%
$response | ConvertTo-Json -Depth 10"#;

impl RequestExamples {
    /// `request` in every client's words.
    pub(super) fn of(request: &ExampleRequest<'_>) -> Self {
        let body = request.body.as_ref().filter(|body| !body.is_empty());
        let json = body.map(|body| body.to_json(2));
        let method = request.method;
        let lower = method.to_ascii_lowercase();
        let name =
            method.get(..1).unwrap_or_default().to_string() + lower.get(1..).unwrap_or_default();
        let common = [
            ("%KEY%", API_KEY),
            ("%URL%", request.url.as_str()),
            ("%METHOD%", method),
            ("%method%", lower.as_str()),
            ("%Method%", name.as_str()),
        ];
        // What a request's own words hold is no mark of the code around them: it goes in last.
        let write = |code: &str, own: &[(&str, String)]| {
            own.iter()
                .fold(filled(code, &common), |code, (mark, value)| {
                    code.replace(mark, value)
                })
        };
        let axios_body = json.as_ref().map_or(String::new(), |json| {
            format!(",\n  data: {}", hanging(json, 2))
        });
        let axios = write(JAVASCRIPT, &[("%BODY%", axios_body)]);
        Self {
            request_preview: RequestPreview {
                headers: format!("Content-Type: application/json\nApiKey: {API_KEY}"),
                body: json.clone().unwrap_or_default(),
            },
            curl: curl(request, json.as_deref()),
            typescript: TYPESCRIPT_IMPORTS.to_string()
                + &axios.replace(
                    "const response =",
                    "const response: AxiosResponse<ApiResponse> =",
                ),
            javascript: format!("const axios = require('axios');\n\n{axios}"),
            python: write(PYTHON, &[("%BODY%", python(&lower, body))]),
            go: go(request, body, &write),
            java: java(body, &write),
            csharp: write(CSHARP, &[("%BODY%", csharp(request, &name, body))]),
            php: php(body, &write),
            ruby: write(
                RUBY,
                &[(
                    "%BODY%",
                    body.map_or(String::new(), |body| {
                        format!("\nrequest.body = {}.to_json\n", Syntax::RUBY.write(body, 0))
                    }),
                )],
            ),
            rust: rust(body, &write),
            powershell: powershell(body, &write),
        }
    }
}

type Write<'a> = &'a dyn Fn(&str, &[(&str, String)]) -> String;

fn curl(request: &ExampleRequest<'_>, json: Option<&str>) -> String {
    let mut code = format!(
        "curl -X {} \"{}\" \\\n  -H \"Content-Type: application/json\" \\\n  -H \"ApiKey: {API_KEY}\"",
        request.method, request.url
    );
    if let Some(json) = json {
        // A shell's quoted text ends at the next quote, so one inside it is written apart.
        let json = hanging(json, 2).replace('\'', r"'\''");
        code.push_str(&format!(" \\\n  -d '{json}'"));
    }
    code
}

fn python(method: &str, body: Option<&Sample>) -> String {
    match body {
        Some(body) => format!(
            "\npayload = {}\n\nresponse = requests.{method}(url, json=payload, headers=headers)",
            Syntax::PYTHON.write(body, 0)
        ),
        None => format!("\nresponse = requests.{method}(url, headers=headers)"),
    }
}

fn go(request: &ExampleRequest<'_>, body: Option<&Sample>, write: Write<'_>) -> String {
    let (method, url) = (request.method, &request.url);
    // Go refuses an import that is not used.
    let (imports, code) = match body {
        Some(Sample::Object(fields)) => {
            let fields: String = fields
                .iter()
                .map(|(key, value)| format!("        {}{},\n", colon_key(key), go_value(value)))
                .collect();
            (
                "\n    \"bytes\"\n    \"encoding/json\"",
                format!(
                    "\n    payload := map[string]interface{{}}{{\n{fields}    }}\n    jsonData, _ := json.Marshal(payload)\n\n    req, _ := http.NewRequest(\"{method}\", \"{url}\", bytes.NewBuffer(jsonData))"
                ),
            )
        }
        _ => (
            "",
            format!("\n    req, _ := http.NewRequest(\"{method}\", \"{url}\", nil)"),
        ),
    };
    write(GO, &[("%IMPORTS%", imports.to_string()), ("%BODY%", code)])
}

fn java(body: Option<&Sample>, write: Write<'_>) -> String {
    let (json, publisher) = match body {
        Some(body) => (
            format!(
                "\n        String jsonBody = {};\n",
                quoted(&body.to_json(2))
            ),
            "ofString(jsonBody)",
        ),
        None => (String::new(), "noBody()"),
    };
    write(JAVA, &[("%BODY%", publisher.to_string()), ("%JSON%", json)])
}

fn csharp(request: &ExampleRequest<'_>, name: &str, body: Option<&Sample>) -> String {
    let url = &request.url;
    match body {
        Some(body) => format!(
            "\n        var json = @\"{}\";\n        var content = new StringContent(json, Encoding.UTF8, \"application/json\");\n\n        var response = await client.{name}Async(\n            \"{url}\", content);",
            body.to_json(2).replace('"', "\"\"")
        ),
        None => format!("\n        var response = await client.{name}Async(\"{url}\");"),
    }
}

fn php(body: Option<&Sample>, write: Write<'_>) -> String {
    let (data, fields) = match body {
        Some(body) => (
            format!("\n$data = {};\n", Syntax::PHP.write(body, 0)),
            "\ncurl_setopt($ch, CURLOPT_POSTFIELDS, json_encode($data));",
        ),
        None => (String::new(), ""),
    };
    write(PHP, &[("%FIELDS%", fields.to_string()), ("%DATA%", data)])
}

fn rust(body: Option<&Sample>, write: Write<'_>) -> String {
    let (import, body, json) = match body {
        Some(body) => (
            "\nuse serde_json::json;",
            format!(
                "\n    let body = json!({});\n",
                hanging(&body.to_json(4), 4)
            ),
            "\n        .json(&body)",
        ),
        None => ("", String::new(), ""),
    };
    write(
        RUST,
        &[
            ("%IMPORT%", import.to_string()),
            ("%JSON%", json.to_string()),
            ("%BODY%", body),
        ],
    )
}

fn powershell(body: Option<&Sample>, write: Write<'_>) -> String {
    let (body, send) = match body {
        Some(body) => (
            format!(
                "\n$body = {} | ConvertTo-Json -Depth 10\n",
                Syntax::POWERSHELL.write(body, 0)
            ),
            " -Body $body",
        ),
        None => (String::new(), ""),
    };
    write(
        POWERSHELL,
        &[("%SEND%", send.to_string()), ("%BODY%", body)],
    )
}
