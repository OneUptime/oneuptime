//! The AWS Cloud AI agent's side of AWS (Node's `Executors/Cloud/AwsSigV4.ts`,
//! `AwsCredentials.ts`, `AwsApi.ts` and the whoami of `AwsOperations.ts`): requests signed with
//! AWS Signature Version 4 (no AWS SDK, no aws CLI), the agent's base credentials in the order
//! the AWS SDKs look for them, STS GetCallerIdentity and the write role's session.
//!
//! The base credentials:
//! 1. `AWS_ACCESS_KEY_ID` + `AWS_SECRET_ACCESS_KEY` (+ `AWS_SESSION_TOKEN`);
//! 2. the ECS container credentials endpoint - the task role the setup command gives the agent's
//!    Fargate task: `AWS_CONTAINER_CREDENTIALS_RELATIVE_URI` on `http://169.254.170.2`, or
//!    `AWS_CONTAINER_CREDENTIALS_FULL_URI` (plain http only to a loopback or ECS/EKS link-local
//!    address) with the Authorization header from `AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE` or
//!    `AWS_CONTAINER_AUTHORIZATION_TOKEN`.
//!
//! With `ONEUPTIME_AI_AWS_WRITE_ROLE_ARN` set, every change assumes that role (STS AssumeRole, 15
//! minutes) with a session policy that allows only that change's IAM actions; `cloud whoami`
//! checks that the role can be assumed, with a session policy that allows nothing.

use super::http::{
    is_header_safe, is_platform_host, parse_json_object, read_string, shorten_cloud_text,
    CloudHttpMethod, CloudHttpResponse, CloudTransportError,
};
use super::run::{CloudApiError, CloudCommandRun, CloudError, CloudSend};
use super::settings::RESOURCE_AI_AWS_WRITE_ROLE_ARN_ENV;
use super::xml::{parse_xml, xml_find, xml_text, XmlElement};
use chrono::{DateTime, Utc};
use hmac::{Hmac, Mac};
use ou_config::EnvSource;
use ou_resource_policy::cloud_catalog::{
    CloudWritePath, CloudWritePathProblem, CloudWritePathState,
};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fmt::Write as _;

pub const AWS_ACCESS_KEY_ID_ENV: &str = "AWS_ACCESS_KEY_ID";
pub const AWS_SECRET_ACCESS_KEY_ENV: &str = "AWS_SECRET_ACCESS_KEY";
pub const AWS_SESSION_TOKEN_ENV: &str = "AWS_SESSION_TOKEN";
pub const AWS_CONTAINER_CREDENTIALS_RELATIVE_URI_ENV: &str =
    "AWS_CONTAINER_CREDENTIALS_RELATIVE_URI";
pub const AWS_CONTAINER_CREDENTIALS_FULL_URI_ENV: &str = "AWS_CONTAINER_CREDENTIALS_FULL_URI";
pub const AWS_CONTAINER_AUTHORIZATION_TOKEN_ENV: &str = "AWS_CONTAINER_AUTHORIZATION_TOKEN";
pub const AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE_ENV: &str =
    "AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE";
pub const AWS_REGION_ENV: &str = "AWS_REGION";
pub const AWS_DEFAULT_REGION_ENV: &str = "AWS_DEFAULT_REGION";

/// The ECS container credentials endpoint (`RELATIVE_URI` is a path on it).
pub const ECS_CREDENTIALS_HOST: &str = "169.254.170.2";

/// How long a change's assumed-role session lasts (the shortest STS allows).
pub const WRITE_SESSION_DURATION_SECONDS: u32 = 900;

pub const SESSION_POLICY_VERSION: &str = "2012-10-17";
pub const STS_API_VERSION: &str = "2011-06-15";
pub const AWS_SIGV4_ALGORITHM: &str = "AWS4-HMAC-SHA256";

/// The largest authorization token file read.
const MAX_TOKEN_FILE_BYTES: u64 = 16 * 1024;

/// The format a Query call asks for (`AWS_QUERY_ACCEPT`): a Query service asked for JSON answers
/// in JSON, which the XML reader cannot read.
const AWS_QUERY_ACCEPT: &str = "application/xml";

// ---- Signature Version 4 ------------------------------------------------------------------

/// Credentials a request is signed with (`AwsSigningCredentials`).
#[derive(Clone, PartialEq, Eq)]
pub struct AwsCredentials {
    pub access_key_id: String,
    pub secret_access_key: String,
    /// Temporary credentials' session token.
    pub session_token: Option<String>,
    /// Where they came from, for messages.
    pub source: String,
}

impl std::fmt::Debug for AwsCredentials {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AwsCredentials")
            .field("access_key_id", &self.access_key_id)
            .field("source", &self.source)
            .finish_non_exhaustive()
    }
}

/// RFC 3986 percent-encoding as SigV4 defines it: the unreserved characters stay, "/" stays when
/// `encode_slash` is false, every other UTF-8 byte becomes `%XX` (`awsUriEncode`).
pub fn aws_uri_encode(value: &str, encode_slash: bool) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        let unreserved = byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~');
        if unreserved || (byte == b'/' && !encode_slash) {
            encoded.push(char::from(byte));
        } else {
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    encoded
}

/// A form body (Query protocol): name=value pairs in the given order, encoded (`encodeAwsForm`).
pub fn encode_aws_form(params: &[(&str, &str)]) -> String {
    params
        .iter()
        .map(|(name, value)| {
            format!(
                "{}={}",
                aws_uri_encode(name, true),
                aws_uri_encode(value, true)
            )
        })
        .collect::<Vec<_>>()
        .join("&")
}

fn sha256_hex(value: &[u8]) -> String {
    hex::encode(Sha256::digest(value))
}

fn hmac_sha256(key: &[u8], value: &[u8]) -> Vec<u8> {
    match Hmac::<Sha256>::new_from_slice(key) {
        Ok(mut mac) => {
            mac.update(value);
            mac.finalize().into_bytes().to_vec()
        }
        // HMAC takes a key of any length.
        Err(_) => Vec::new(),
    }
}

/// The canonical query string: names and values encoded, sorted (`canonicalAwsQueryString`).
fn canonical_query_string(query: &[(String, String)]) -> String {
    let mut pairs: Vec<(String, String)> = query
        .iter()
        .map(|(name, value)| (aws_uri_encode(name, true), aws_uri_encode(value, true)))
        .collect();
    pairs.sort();
    pairs
        .iter()
        .map(|(name, value)| format!("{name}={value}"))
        .collect::<Vec<_>>()
        .join("&")
}

/// A request to sign (`AwsSignInput`).
#[derive(Debug, Clone)]
pub struct AwsSignInput<'a> {
    pub method: &'a str,
    /// The path as sent: "/" or segments each percent-encoded once.
    pub path: &'a str,
    /// Query parameters, decoded (encoded and sorted here).
    pub query: &'a [(String, String)],
    pub host: &'a str,
    /// Headers the request carries besides Host and the X-Amz-* ones added here.
    pub headers: &'a [(String, String)],
    pub body: &'a str,
    pub service: &'a str,
    pub region: &'a str,
    pub date: DateTime<Utc>,
    pub credentials: &'a AwsCredentials,
}

/// A signed request: every header to send, and the canonical query string the URL carries
/// (`AwsSignedRequest`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AwsSignedRequest {
    pub headers: Vec<(String, String)>,
    pub query_string: String,
    pub canonical_request: String,
    pub string_to_sign: String,
    pub signature: String,
}

/// Signs one request (`signAwsRequest`): every header the agent sends is signed, besides those
/// the transport adds itself.
pub fn sign_aws_request(input: &AwsSignInput<'_>) -> AwsSignedRequest {
    let amz_date = input.date.format("%Y%m%dT%H%M%SZ").to_string();
    let date_stamp = amz_date.get(..8).unwrap_or_default().to_string();
    let mut headers: Vec<(String, String)> = input.headers.to_vec();
    headers.push(("X-Amz-Date".to_string(), amz_date.clone()));
    if let Some(token) = input
        .credentials
        .session_token
        .as_deref()
        .filter(|token| !token.is_empty())
    {
        headers.push(("X-Amz-Security-Token".to_string(), token.to_string()));
    }
    let mut signed: BTreeMap<String, String> = BTreeMap::new();
    signed.insert("host".to_string(), input.host.to_string());
    for (name, value) in &headers {
        // Values trimmed and inner runs of whitespace folded to one space.
        signed.insert(
            name.to_lowercase(),
            value.split_whitespace().collect::<Vec<_>>().join(" "),
        );
    }
    let canonical_headers: String = signed
        .iter()
        .map(|(name, value)| format!("{name}:{value}\n"))
        .collect();
    let signed_headers = signed.keys().cloned().collect::<Vec<_>>().join(";");
    let query_string = canonical_query_string(input.query);
    let canonical_uri = aws_uri_encode(
        if input.path.is_empty() {
            "/"
        } else {
            input.path
        },
        false,
    );
    let canonical_request = [
        input.method.to_uppercase(),
        canonical_uri,
        query_string.clone(),
        canonical_headers,
        signed_headers.clone(),
        sha256_hex(input.body.as_bytes()),
    ]
    .join("\n");
    let scope = format!(
        "{date_stamp}/{}/{}/aws4_request",
        input.region, input.service
    );
    let string_to_sign = [
        AWS_SIGV4_ALGORITHM.to_string(),
        amz_date,
        scope.clone(),
        sha256_hex(canonical_request.as_bytes()),
    ]
    .join("\n");
    let date_key = hmac_sha256(
        format!("AWS4{}", input.credentials.secret_access_key).as_bytes(),
        date_stamp.as_bytes(),
    );
    let region_key = hmac_sha256(&date_key, input.region.as_bytes());
    let service_key = hmac_sha256(&region_key, input.service.as_bytes());
    let signing_key = hmac_sha256(&service_key, b"aws4_request");
    let signature = hex::encode(hmac_sha256(&signing_key, string_to_sign.as_bytes()));
    headers.push((
        "Authorization".to_string(),
        format!(
            "{AWS_SIGV4_ALGORITHM} Credential={}/{scope}, SignedHeaders={signed_headers}, Signature={signature}",
            input.credentials.access_key_id
        ),
    ));
    AwsSignedRequest {
        headers,
        query_string,
        canonical_request,
        string_to_sign,
        signature,
    }
}

// ---- Endpoints ------------------------------------------------------------------------------

/// The DNS suffix of a Region's partition (`awsDnsSuffix`).
pub fn aws_dns_suffix(region: &str) -> &'static str {
    if region.starts_with("cn-") {
        "amazonaws.com.cn"
    } else if region.starts_with("us-isob-") {
        "sc2s.sgov.gov"
    } else if region.starts_with("us-iso-") {
        "c2s.ic.gov"
    } else {
        "amazonaws.com"
    }
}

/// `ecs.us-east-1.amazonaws.com` (`awsHost`).
pub fn aws_host(endpoint_prefix: &str, region: &str) -> String {
    format!("{endpoint_prefix}.{region}.{}", aws_dns_suffix(region))
}

/// Where STS is called: the Region's own endpoint, or the global one (signed for us-east-1) when
/// no Region is known (`stsEndpoint`).
pub fn sts_endpoint(region: Option<&str>) -> (String, String) {
    match region {
        Some(region) => (aws_host("sts", region), region.to_string()),
        None => ("sts.amazonaws.com".to_string(), "us-east-1".to_string()),
    }
}

/// `REGION_PATTERN`: `^[a-z]{2}(?:-gov|-iso|-isob)?-[a-z]{2,12}-[0-9]{1,2}$`.
fn is_region(text: &str) -> bool {
    let parts: Vec<&str> = text.split('-').collect();
    let read = |area: &str, direction: &str, number: &str| {
        area.len() == 2
            && area.bytes().all(|byte| byte.is_ascii_lowercase())
            && (2..=12).contains(&direction.len())
            && direction.bytes().all(|byte| byte.is_ascii_lowercase())
            && (1..=2).contains(&number.len())
            && number.bytes().all(|byte| byte.is_ascii_digit())
    };
    match parts.as_slice() {
        [area, direction, number] => read(area, direction, number),
        [area, special, direction, number] => {
            matches!(*special, "gov" | "iso" | "isob") && read(area, direction, number)
        }
        _ => false,
    }
}

/// The agent's own Region (`AWS_REGION`, else `AWS_DEFAULT_REGION`) (`readAwsRegion`).
pub fn read_aws_region(env: &EnvSource) -> Option<String> {
    [AWS_REGION_ENV, AWS_DEFAULT_REGION_ENV]
        .into_iter()
        .map(|name| {
            env.get(name)
                .map(|value| value.trim().to_string())
                .unwrap_or_default()
        })
        .find(|value| is_region(value))
}

/// `arn:aws:sts::123456789012:assumed-role/Role/session` -> `123456789012` (`accountOfArn`).
pub fn account_of_arn(arn: Option<&str>) -> Option<String> {
    let arn = arn.filter(|arn| arn.starts_with("arn:"))?;
    let account = arn.split(':').nth(4).unwrap_or_default();
    (account.len() == 12 && account.bytes().all(|byte| byte.is_ascii_digit()))
        .then(|| account.to_string())
}

// ---- Credentials ----------------------------------------------------------------------------

fn read_trimmed(env: &EnvSource, name: &str) -> String {
    env.get(name)
        .map(|value| value.trim().to_string())
        .unwrap_or_default()
}

/// Where the credentials come from, without reading them (`describeSource`).
pub fn describe_credential_source(env: &EnvSource) -> String {
    if !read_trimmed(env, AWS_ACCESS_KEY_ID_ENV).is_empty() {
        return format!("the access key in {AWS_ACCESS_KEY_ID_ENV}");
    }
    if !read_trimmed(env, AWS_CONTAINER_CREDENTIALS_RELATIVE_URI_ENV).is_empty() {
        return "the ECS task role".to_string();
    }
    if !read_trimmed(env, AWS_CONTAINER_CREDENTIALS_FULL_URI_ENV).is_empty() {
        return format!(
            "the container credentials endpoint ({AWS_CONTAINER_CREDENTIALS_FULL_URI_ENV})"
        );
    }
    "no credentials".to_string()
}

fn from_environment(env: &EnvSource) -> Result<Option<AwsCredentials>, CloudError> {
    let access_key_id = read_trimmed(env, AWS_ACCESS_KEY_ID_ENV);
    let secret_access_key = read_trimmed(env, AWS_SECRET_ACCESS_KEY_ENV);
    let session_token = read_trimmed(env, AWS_SESSION_TOKEN_ENV);
    if access_key_id.is_empty() && secret_access_key.is_empty() {
        return Ok(None);
    }
    if access_key_id.is_empty() || secret_access_key.is_empty() {
        let (set, missing) = if access_key_id.is_empty() {
            (AWS_SECRET_ACCESS_KEY_ENV, AWS_ACCESS_KEY_ID_ENV)
        } else {
            (AWS_ACCESS_KEY_ID_ENV, AWS_SECRET_ACCESS_KEY_ENV)
        };
        return Err(CloudError::Failed(format!(
            "{set} is set but {missing} is not. Set both, or neither to use the ECS task role."
        )));
    }
    if !is_header_safe(&access_key_id)
        || !is_header_safe(&secret_access_key)
        || (!session_token.is_empty() && !is_header_safe(&session_token))
    {
        return Err(CloudError::Failed(format!(
            "{AWS_ACCESS_KEY_ID_ENV}, {AWS_SECRET_ACCESS_KEY_ENV} or {AWS_SESSION_TOKEN_ENV} holds a line break or another control character."
        )));
    }
    Ok(Some(AwsCredentials {
        access_key_id,
        secret_access_key,
        session_token: (!session_token.is_empty()).then_some(session_token),
        source: format!("the access key in {AWS_ACCESS_KEY_ID_ENV}"),
    }))
}

/// The authorization token file, read whole when it is a file of at most 16 KiB.
fn read_token_file(path: &str) -> Result<String, String> {
    let metadata = std::fs::metadata(path).map_err(|error| error.to_string())?;
    if !metadata.is_file() || metadata.len() > MAX_TOKEN_FILE_BYTES {
        return Err(format!(
            "it is not a file of at most {MAX_TOKEN_FILE_BYTES} bytes"
        ));
    }
    std::fs::read_to_string(path).map_err(|error| error.to_string())
}

/// The endpoint and Authorization header of the container credentials, or why none
/// (`containerEndpoint`).
fn container_endpoint(env: &EnvSource) -> Result<(String, Option<String>), CloudError> {
    let relative = read_trimmed(env, AWS_CONTAINER_CREDENTIALS_RELATIVE_URI_ENV);
    if !relative.is_empty() {
        if !relative.starts_with('/') || !is_header_safe(&relative) {
            return Err(CloudError::Failed(format!(
                "{AWS_CONTAINER_CREDENTIALS_RELATIVE_URI_ENV} is not a path on the ECS credentials endpoint."
            )));
        }
        return Ok((format!("http://{ECS_CREDENTIALS_HOST}{relative}"), None));
    }
    let full = read_trimmed(env, AWS_CONTAINER_CREDENTIALS_FULL_URI_ENV);
    if full.is_empty() {
        return Err(CloudError::Failed(format!(
            "The agent has no AWS credentials to sign with. Run it as an ECS task with a task role (the setup command does), or set {AWS_ACCESS_KEY_ID_ENV} and {AWS_SECRET_ACCESS_KEY_ENV}."
        )));
    }
    let parsed = url::Url::parse(&full).map_err(|_| {
        CloudError::Failed(format!(
            "{AWS_CONTAINER_CREDENTIALS_FULL_URI_ENV} is not a URL."
        ))
    })?;
    let allowed = parsed.scheme() == "https"
        || (parsed.scheme() == "http" && parsed.host_str().is_some_and(is_platform_host));
    if !parsed.username().is_empty() || parsed.password().is_some() || !allowed {
        return Err(CloudError::Failed(format!(
            "{AWS_CONTAINER_CREDENTIALS_FULL_URI_ENV} must be an https:// URL, or http:// to a loopback or ECS/EKS link-local address."
        )));
    }
    let token_file = read_trimmed(env, AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE_ENV);
    let mut authorization = read_trimmed(env, AWS_CONTAINER_AUTHORIZATION_TOKEN_ENV);
    if !token_file.is_empty() {
        authorization = read_token_file(&token_file)
            .map_err(|error| {
                CloudError::Failed(format!(
                    "{AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE_ENV}=\"{token_file}\" cannot be read: {error}."
                ))
            })?
            .trim()
            .to_string();
    }
    if !authorization.is_empty() && !is_header_safe(&authorization) {
        return Err(CloudError::Failed(
            "The container credentials' authorization token holds a line break or another control character."
                .to_string(),
        ));
    }
    Ok((
        parsed.to_string(),
        (!authorization.is_empty()).then_some(authorization),
    ))
}

async fn from_container(
    env: &EnvSource,
    run: &CloudCommandRun,
) -> Result<AwsCredentials, CloudError> {
    let (url, authorization) = container_endpoint(env)?;
    let mut headers = vec![("Accept".to_string(), "application/json".to_string())];
    if let Some(authorization) = authorization {
        headers.push(("Authorization".to_string(), authorization));
    }
    let response = run
        .send(CloudSend {
            method: CloudHttpMethod::Get,
            url,
            headers,
            body: None,
        })
        .await
        .map_err(|error| {
            CloudError::Failed(format!(
                "The ECS container credentials endpoint did not answer: {}.",
                error.message
            ))
        })?;
    let object = parse_json_object(&response);
    if response.status != 200 || object.is_none() {
        let said = read_string(object.as_ref(), "message")
            .filter(|message| !message.is_empty())
            .map_or_else(String::new, |message| {
                format!(": {}", shorten_cloud_text(message))
            });
        return Err(CloudError::Failed(format!(
            "The ECS container credentials endpoint answered HTTP {}{said}. Check that the agent's task has a task role.",
            response.status
        )));
    }
    let read = |key: &str| read_string(object.as_ref(), key).map(str::to_string);
    let (Some(access_key_id), Some(secret_access_key)) =
        (read("AccessKeyId"), read("SecretAccessKey"))
    else {
        return Err(CloudError::Failed(
            "The ECS container credentials endpoint answered without usable credentials."
                .to_string(),
        ));
    };
    let token = read("Token");
    if !is_header_safe(&access_key_id)
        || !is_header_safe(&secret_access_key)
        || token.as_deref().is_some_and(|token| !is_header_safe(token))
    {
        return Err(CloudError::Failed(
            "The ECS container credentials endpoint answered without usable credentials."
                .to_string(),
        ));
    }
    Ok(AwsCredentials {
        access_key_id,
        secret_access_key,
        session_token: token,
        source: read("RoleArn").map_or_else(
            || "the ECS task role".to_string(),
            |role| format!("the ECS task role {role}"),
        ),
    })
}

/// The agent's base credentials (`AwsCredentialProvider.get`): from its environment, else its
/// container's task role. The message of a failure tells an operator what to set.
pub async fn base_credentials(
    env: &EnvSource,
    run: &CloudCommandRun,
) -> Result<AwsCredentials, CloudError> {
    match from_environment(env)? {
        Some(credentials) => Ok(credentials),
        None => from_container(env, run).await,
    }
}

// ---- Calls ----------------------------------------------------------------------------------

/// Error codes that mean the identity lacks a permission.
const ACCESS_DENIED_CODES: &[&str] = &[
    "AccessDenied",
    "AccessDeniedException",
    "UnauthorizedOperation",
    "UnauthorizedException",
    "AuthorizationError",
    "AuthorizationErrorException",
    "Forbidden",
];

/// Error codes that mean the credentials themselves were not accepted.
const BAD_CREDENTIAL_CODES: &[&str] = &[
    "InvalidClientTokenId",
    "UnrecognizedClientException",
    "SignatureDoesNotMatch",
    "InvalidSignatureException",
    "IncompleteSignature",
    "MissingAuthenticationToken",
    "ExpiredToken",
    "ExpiredTokenException",
    "AuthFailure",
    "RequestExpired",
];

/// `com.amazonaws.ecs#AccessDeniedException` -> `AccessDeniedException` (`bareCode`).
fn bare_code(code: &str) -> String {
    let head = code.split_once(':').map_or(code, |(head, _)| head);
    head.rsplit_once('#')
        .map_or(head, |(_, code)| code)
        .trim()
        .to_string()
}

/// The error code and message of an AWS error answer (`readAwsError`).
pub fn read_aws_error(response: &CloudHttpResponse) -> (Option<String>, String) {
    let trimmed = if response.truncated {
        ""
    } else {
        response.body.trim()
    };
    if trimmed.starts_with('<') {
        let root = parse_xml(trimmed);
        let error = xml_find(root.as_ref(), "Error");
        return (
            xml_text(error, &["Code"]),
            xml_text(error, &["Message"]).unwrap_or_default(),
        );
    }
    let object = parse_json_object(response);
    let header_type = response.header("x-amzn-errortype");
    let kind = read_string(object.as_ref(), "__type")
        .filter(|text| !text.is_empty())
        .or_else(|| read_string(object.as_ref(), "code").filter(|text| !text.is_empty()))
        .or_else(|| read_string(object.as_ref(), "Code").filter(|text| !text.is_empty()))
        .unwrap_or(header_type);
    let message = read_string(object.as_ref(), "message")
        .filter(|text| !text.is_empty())
        .or_else(|| read_string(object.as_ref(), "Message").filter(|text| !text.is_empty()))
        .or_else(|| read_string(object.as_ref(), "errorMessage"))
        .unwrap_or_default();
    (
        (!kind.is_empty()).then(|| bare_code(kind)),
        message.to_string(),
    )
}

/// Text as one sentence: ended with a period, unless it already ends one (`asSentence`).
fn as_sentence(text: &str) -> String {
    if text.ends_with(['.', '!', '?']) {
        text.to_string()
    } else {
        format!("{text}.")
    }
}

/// What an answer the agent cannot read was, when its Content-Type says it is not the format
/// asked for (`describeOtherFormat`).
fn describe_other_format(response: &CloudHttpResponse, expected: &str) -> String {
    if response.truncated {
        return " (the answer is too large)".to_string();
    }
    let kind = shorten_cloud_text(
        response
            .header("content-type")
            .split(';')
            .next()
            .unwrap_or_default(),
    )
    .to_lowercase();
    if !kind.is_empty() && !kind.contains(expected) {
        format!(" (it answered {kind})")
    } else {
        String::new()
    }
}

/// One Query-protocol call (STS, EC2, RDS, Auto Scaling, Elastic Beanstalk) signed with these
/// credentials: the answer's root element (`AwsClient.query`).
#[derive(Debug, Clone)]
pub struct AwsQuery<'a> {
    pub signing_name: &'a str,
    pub region: &'a str,
    pub host: &'a str,
    pub action: &'a str,
    pub version: &'a str,
    pub params: Vec<(&'a str, &'a str)>,
    pub permission: &'a str,
}

/// What a refusal of a permission adds, and how the identity is named when its credentials are
/// not accepted (`AwsClientOptions`).
pub struct AwsCaller<'a> {
    pub credentials: &'a AwsCredentials,
    pub describe_missing_permission: &'a (dyn Fn(&str) -> String + Sync),
}

impl std::fmt::Debug for AwsCaller<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AwsCaller")
            .field("credentials", self.credentials)
            .finish_non_exhaustive()
    }
}

pub async fn aws_query(
    run: &CloudCommandRun,
    caller: &AwsCaller<'_>,
    query: AwsQuery<'_>,
) -> Result<XmlElement, CloudError> {
    let mut params = vec![("Action", query.action), ("Version", query.version)];
    params.extend(query.params.iter().copied());
    let response = aws_call(
        run,
        caller,
        AwsCall {
            method: CloudHttpMethod::Post,
            host: query.host,
            path: "/",
            query: &[],
            accept: AWS_QUERY_ACCEPT,
            headers: vec![(
                "Content-Type".to_string(),
                "application/x-www-form-urlencoded; charset=utf-8".to_string(),
            )],
            body: encode_aws_form(&params),
            signing_name: query.signing_name,
            region: query.region,
            permission: query.permission,
            send_empty_body: false,
        },
    )
    .await?;
    let root = if response.truncated {
        None
    } else {
        parse_xml(&response.body)
    };
    root.ok_or_else(|| {
        CloudError::Api(CloudApiError {
            status: response.status,
            code: None,
            description: format!(
                "AWS answered {}, but not with XML the agent can read{}.",
                query.permission,
                describe_other_format(&response, "xml")
            ),
            is_access_denied: false,
        })
    })
}

/// The format a JSON or REST call asks for (`AWS_JSON_ACCEPT`).
const AWS_JSON_ACCEPT: &str = "application/json";

/// Where a call goes: the service's endpoint prefix (also its signing name) and the Region.
#[derive(Debug, Clone, Copy)]
pub struct AwsEndpoint<'a> {
    pub prefix: &'a str,
    pub region: &'a str,
}

/// A JSON 1.0 / 1.1 call (ECS, Application Auto Scaling, SQS, App Runner): the answer's object
/// (`AwsClient.json`).
pub async fn aws_json(
    run: &CloudCommandRun,
    caller: &AwsCaller<'_>,
    endpoint: AwsEndpoint<'_>,
    target: &str,
    json_version: &str,
    body: &serde_json::Value,
    permission: &str,
) -> Result<Map<String, Value>, CloudError> {
    let host = aws_host(endpoint.prefix, endpoint.region);
    let response = aws_call(
        run,
        caller,
        AwsCall {
            method: CloudHttpMethod::Post,
            host: &host,
            path: "/",
            query: &[],
            accept: AWS_JSON_ACCEPT,
            headers: vec![
                (
                    "Content-Type".to_string(),
                    format!("application/x-amz-json-{json_version}"),
                ),
                ("X-Amz-Target".to_string(), target.to_string()),
            ],
            body: body.to_string(),
            signing_name: endpoint.prefix,
            region: endpoint.region,
            permission,
            send_empty_body: false,
        },
    )
    .await?;
    read_json_object(&response, permission)
}

/// A path of these (decoded) segments, each encoded once: what the URL carries (`buildAwsPath`).
pub fn build_aws_path(segments: &[&str]) -> String {
    format!(
        "/{}",
        segments
            .iter()
            .map(|segment| aws_uri_encode(segment, true))
            .collect::<Vec<_>>()
            .join("/")
    )
}

/// A REST request (Lambda): a method, a path of decoded segments, a query and a JSON body.
#[derive(Debug, Clone, Copy)]
pub struct AwsRest<'a> {
    pub method: CloudHttpMethod,
    pub segments: &'a [&'a str],
    pub query: &'a [(String, String)],
    pub body: Option<&'a serde_json::Value>,
}

/// A REST call (Lambda): the answer's object, `{}` for an empty answer (`AwsClient.rest`).
pub async fn aws_rest(
    run: &CloudCommandRun,
    caller: &AwsCaller<'_>,
    endpoint: AwsEndpoint<'_>,
    request: AwsRest<'_>,
    permission: &str,
) -> Result<Map<String, Value>, CloudError> {
    let host = aws_host(endpoint.prefix, endpoint.region);
    let mut headers = Vec::new();
    let mut text = String::new();
    if let Some(body) = request.body {
        text = body.to_string();
        headers.push(("Content-Type".to_string(), "application/json".to_string()));
    }
    let path = build_aws_path(request.segments);
    let response = aws_call(
        run,
        caller,
        AwsCall {
            method: request.method,
            host: &host,
            path: &path,
            query: request.query,
            accept: AWS_JSON_ACCEPT,
            headers,
            body: text,
            signing_name: endpoint.prefix,
            region: endpoint.region,
            permission,
            send_empty_body: request.body.is_none(),
        },
    )
    .await?;
    if response.body.trim().is_empty() {
        return Ok(Map::new());
    }
    read_json_object(&response, permission)
}

fn read_json_object(
    response: &CloudHttpResponse,
    permission: &str,
) -> Result<Map<String, Value>, CloudError> {
    parse_json_object(response).ok_or_else(|| {
        CloudError::Api(CloudApiError {
            status: response.status,
            code: None,
            description: format!(
                "AWS answered {permission}, but not with JSON the agent can read{}.",
                describe_other_format(response, "json")
            ),
            is_access_denied: false,
        })
    })
}

/// One signed call (`AwsClient.call`).
struct AwsCall<'a> {
    method: CloudHttpMethod,
    host: &'a str,
    path: &'a str,
    query: &'a [(String, String)],
    /// The format the answer is read in: what Accept asks for.
    accept: &'a str,
    headers: Vec<(String, String)>,
    body: String,
    signing_name: &'a str,
    region: &'a str,
    permission: &'a str,
    send_empty_body: bool,
}

/// Sign, send, and turn an error answer into a [`CloudApiError`].
async fn aws_call(
    run: &CloudCommandRun,
    caller: &AwsCaller<'_>,
    call: AwsCall<'_>,
) -> Result<CloudHttpResponse, CloudError> {
    let mut headers = call.headers.clone();
    headers.push(("Accept".to_string(), call.accept.to_string()));
    let date = DateTime::<Utc>::from_timestamp_millis(run.runtime.now_ms()).unwrap_or_default();
    let signed = sign_aws_request(&AwsSignInput {
        method: call.method.as_str(),
        path: call.path,
        query: call.query,
        host: call.host,
        headers: &headers,
        body: &call.body,
        service: call.signing_name,
        region: call.region,
        date,
        credentials: caller.credentials,
    });
    let url = format!(
        "https://{}{}{}",
        call.host,
        call.path,
        if signed.query_string.is_empty() {
            String::new()
        } else {
            format!("?{}", signed.query_string)
        }
    );
    let mut send_headers = signed.headers;
    send_headers.push(("User-Agent".to_string(), run.runtime.user_agent.clone()));
    let body =
        if call.send_empty_body && call.body.is_empty() && call.method != CloudHttpMethod::Post {
            None
        } else {
            Some(call.body)
        };
    let response = run
        .send(CloudSend {
            method: call.method,
            url,
            headers: send_headers,
            body,
        })
        .await
        .map_err(|error| {
            CloudError::Transport(CloudTransportError::new(
                error.kind,
                format!(
                    "{} at https://{}: {}",
                    call.permission, call.host, error.message
                ),
            ))
        })?;
    if !(200..300).contains(&response.status) {
        return Err(describe_error(&response, call.permission, caller).into());
    }
    Ok(response)
}

fn describe_error(
    response: &CloudHttpResponse,
    permission: &str,
    caller: &AwsCaller<'_>,
) -> CloudApiError {
    let (code, message) = read_aws_error(response);
    let said = shorten_cloud_text(&message);
    let head = as_sentence(&format!(
        "AWS refused {permission} (HTTP {}{}){}",
        response.status,
        code.as_deref()
            .map_or_else(String::new, |code| format!(" {code}")),
        if said.is_empty() {
            String::new()
        } else {
            format!(": {said}")
        }
    ));
    let is_bad_credential = code
        .as_deref()
        .is_some_and(|code| BAD_CREDENTIAL_CODES.contains(&code));
    if (300..400).contains(&response.status) {
        return CloudApiError {
            status: response.status,
            code,
            description: format!(
                "AWS answered {permission} with a redirect (HTTP {}), which the agent never follows.",
                response.status
            ),
            is_access_denied: false,
        };
    }
    if is_bad_credential {
        return CloudApiError {
            status: response.status,
            code,
            description: format!(
                "{head} AWS did not accept the credentials of {}: they may have expired, or the agent's clock may be off.",
                caller.credentials.source
            ),
            is_access_denied: false,
        };
    }
    let is_access_denied = code
        .as_deref()
        .is_some_and(|code| ACCESS_DENIED_CODES.contains(&code))
        || response.status == 403;
    CloudApiError {
        status: response.status,
        code,
        description: if is_access_denied {
            format!(
                "{head} {}",
                (caller.describe_missing_permission)(permission)
            )
        } else {
            head
        },
        is_access_denied,
    }
}

// ---- The caller's identity, and the write role ----------------------------------------------

/// Who the credentials are (`AwsCallerIdentity`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AwsCallerIdentity {
    pub account: String,
    pub arn: String,
}

/// STS GetCallerIdentity with these credentials (`getAwsCallerIdentity`).
pub async fn get_aws_caller_identity(
    run: &CloudCommandRun,
    credentials: &AwsCredentials,
    region: Option<&str>,
) -> Result<AwsCallerIdentity, CloudError> {
    let (host, sts_region) = sts_endpoint(region);
    let missing = |_: &str| {
        "Every identity may call STS GetCallerIdentity, so this is not about a permission: an SCP or a VPC endpoint policy may block STS.".to_string()
    };
    let root = aws_query(
        run,
        &AwsCaller {
            credentials,
            describe_missing_permission: &missing,
        },
        AwsQuery {
            signing_name: "sts",
            region: &sts_region,
            host: &host,
            action: "GetCallerIdentity",
            version: STS_API_VERSION,
            params: Vec::new(),
            permission: "sts:GetCallerIdentity",
        },
    )
    .await?;
    let result = xml_find(Some(&root), "GetCallerIdentityResult");
    let account = xml_text(result, &["Account"]).unwrap_or_default();
    let arn = xml_text(result, &["Arn"]).unwrap_or_default();
    if account.len() != 12 || !account.bytes().all(|byte| byte.is_ascii_digit()) || arn.is_empty() {
        return Err(CloudError::Failed(
            "STS GetCallerIdentity answered without an account.".to_string(),
        ));
    }
    Ok(AwsCallerIdentity { account, arn })
}

/// An IAM action that only reads, and so takes no resource ARN in a session policy
/// (`isAwsReadAction`).
pub fn is_aws_read_action(action: &str) -> bool {
    let name = action.split_once(':').map_or(action, |(_, name)| name);
    ["Describe", "List", "Get"]
        .iter()
        .any(|prefix| name.starts_with(prefix))
}

/// The session policy of one change (`buildAwsSessionPolicy`): its changes on its resources, its
/// reads on `*`. Compact JSON, keys in Node's order.
pub fn build_aws_session_policy(permissions: &[&str], write_resources: &[String]) -> String {
    let mut unique: Vec<&str> = Vec::new();
    for permission in permissions {
        if !unique.contains(permission) {
            unique.push(permission);
        }
    }
    let writes: Vec<&str> = unique
        .iter()
        .copied()
        .filter(|action| !is_aws_read_action(action))
        .collect();
    let reads: Vec<&str> = unique
        .iter()
        .copied()
        .filter(|action| is_aws_read_action(action))
        .collect();
    let mut resources: Vec<&str> = Vec::new();
    for resource in write_resources {
        if !resources.contains(&resource.as_str()) {
            resources.push(resource);
        }
    }
    let list = |items: &[&str]| {
        format!(
            "[{}]",
            items
                .iter()
                .map(|item| serde_json::Value::String((*item).to_string()).to_string())
                .collect::<Vec<_>>()
                .join(",")
        )
    };
    let mut statements: Vec<String> = Vec::new();
    if !writes.is_empty() && !resources.is_empty() {
        statements.push(format!(
            "{{\"Sid\":\"OneUptimeAiChange\",\"Effect\":\"Allow\",\"Action\":{},\"Resource\":{}}}",
            list(&writes),
            list(&resources)
        ));
    }
    if !reads.is_empty() {
        statements.push(format!(
            "{{\"Sid\":\"OneUptimeAiRead\",\"Effect\":\"Allow\",\"Action\":{},\"Resource\":\"*\"}}",
            list(&reads)
        ));
    }
    // A policy must hold a statement; this one allows nothing.
    if statements.is_empty() {
        statements.push(
            "{\"Sid\":\"OneUptimeAiNothing\",\"Effect\":\"Deny\",\"Action\":\"*\",\"Resource\":\"*\"}".to_string(),
        );
    }
    format!(
        "{{\"Version\":\"{SESSION_POLICY_VERSION}\",\"Statement\":[{}]}}",
        statements.join(",")
    )
}

/// `oneuptime-ai-<operation>-<8 hex>`: what CloudTrail shows as the session name
/// (`buildRoleSessionName`).
pub fn build_role_session_name(operation: &str, suffix: &str) -> String {
    let name: String = format!("oneuptime-ai-{operation}-{suffix}")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || "+=,.@_-".contains(c) {
                c
            } else {
                '-'
            }
        })
        .collect();
    name.chars().take(64).collect()
}

/// An assumed role's session (`AwsAssumedRole`).
#[derive(Debug, Clone)]
pub struct AwsAssumedRole {
    pub credentials: AwsCredentials,
    pub assumed_role_arn: String,
    pub account: String,
}

/// STS AssumeRole of the write role, with its session policy (`assumeAwsWriteRole`).
pub async fn assume_aws_write_role(
    run: &CloudCommandRun,
    base: &AwsCredentials,
    role_arn: &str,
    session_name: &str,
    policy: &str,
    region: Option<&str>,
) -> Result<AwsAssumedRole, CloudError> {
    let (host, sts_region) = sts_endpoint(region);
    let missing = |_: &str| {
        format!(
            "The agent's own identity ({}) may not assume {role_arn}: the write role's trust policy must name the agent's task role, and the task role needs sts:AssumeRole on the write role (the setup command sets up both).",
            base.source
        )
    };
    let duration = WRITE_SESSION_DURATION_SECONDS.to_string();
    let root = aws_query(
        run,
        &AwsCaller {
            credentials: base,
            describe_missing_permission: &missing,
        },
        AwsQuery {
            signing_name: "sts",
            region: &sts_region,
            host: &host,
            action: "AssumeRole",
            version: STS_API_VERSION,
            params: vec![
                ("RoleArn", role_arn),
                ("RoleSessionName", session_name),
                ("DurationSeconds", &duration),
                ("Policy", policy),
            ],
            permission: "sts:AssumeRole",
        },
    )
    .await?;
    let result = xml_find(Some(&root), "AssumeRoleResult");
    let read = |names: &[&str]| xml_text(result, names).filter(|text| !text.is_empty());
    let access_key_id = read(&["Credentials", "AccessKeyId"]);
    let secret_access_key = read(&["Credentials", "SecretAccessKey"]);
    let session_token = read(&["Credentials", "SessionToken"]);
    let assumed_role_arn = read(&["AssumedRoleUser", "Arn"]);
    let account = account_of_arn(assumed_role_arn.as_deref());
    match (
        access_key_id,
        secret_access_key,
        session_token,
        assumed_role_arn,
        account,
    ) {
        (
            Some(access_key_id),
            Some(secret_access_key),
            Some(session_token),
            Some(assumed_role_arn),
            Some(account),
        ) if is_header_safe(&access_key_id)
            && is_header_safe(&secret_access_key)
            && is_header_safe(&session_token) =>
        {
            Ok(AwsAssumedRole {
                credentials: AwsCredentials {
                    access_key_id,
                    secret_access_key,
                    session_token: Some(session_token),
                    source: assumed_role_arn.clone(),
                },
                assumed_role_arn,
                account,
            })
        }
        _ => Err(CloudError::Failed(format!(
            "STS AssumeRole of {role_arn} answered without credentials."
        ))),
    }
}

// ---- whoami ---------------------------------------------------------------------------------

/// `cloud whoami` on AWS (`AwsCloud.whoami`): the account, who the agent signs in as, its Region,
/// and whether its write role can be assumed. Sets the run's write path.
pub async fn whoami(
    run: &mut CloudCommandRun,
    env: &EnvSource,
    account_id: &str,
    random_id: &str,
) -> Result<Vec<String>, CloudError> {
    let region = super::posture::agent_aws_region(env);
    let what = "who the agent is (STS GetCallerIdentity)";
    let base = base_credentials(env, run)
        .await
        .map_err(|error| run.read_failed(what, error))?;
    let identity = get_aws_caller_identity(run, &base, region.as_deref())
        .await
        .map_err(|error| run.read_failed(what, error))?;
    let settings = run.settings.clone();
    let mut lines = vec![
        format!("Account: {account_id}"),
        format!("Signed in as: {} ({})", identity.arn, describe_credential_source(env)),
        format!(
            "Region: {}",
            region.clone().unwrap_or_else(|| {
                "not set (AWS_REGION); STS is called on its global endpoint, and each change in its resource's Region".to_string()
            })
        ),
    ];
    let is_other_account = identity.account != account_id && settings.aws_write_role_arn.is_none();
    if is_other_account {
        lines.push(format!(
            "Warning: these credentials are for account {}, not {account_id}, so every change is refused.",
            identity.account
        ));
    }
    let role_account = settings
        .aws_write_role_arn
        .as_deref()
        .map(|role| role.split(':').nth(4).unwrap_or_default().to_string())
        .unwrap_or_default();
    let unusable = |problem| CloudWritePath {
        state: CloudWritePathState::Unusable,
        problem: Some(problem),
    };
    if let Some(problem) = &settings.aws_write_role_problem {
        run.write_path = Some(unusable(CloudWritePathProblem::UnreadableSetting));
        lines.push(format!("Write role: {problem}"));
    } else if let Some(role) = settings
        .aws_write_role_arn
        .as_deref()
        .filter(|_| role_account != account_id)
    {
        run.write_path = Some(unusable(CloudWritePathProblem::AnotherAccount));
        lines.push(format!(
            "Write role: {role}, a role of account {role_account}: the agent serves account {account_id}, so it changes nothing. Set {RESOURCE_AI_AWS_WRITE_ROLE_ARN_ENV} to a role of account {account_id}"
        ));
    } else if let Some(role) = settings.aws_write_role_arn.as_deref() {
        // Whether the agent can assume the write role, with a session policy that allows nothing.
        let check = match assume_aws_write_role(
            run,
            &base,
            role,
            &build_role_session_name("whoami", random_id),
            &build_aws_session_policy(&[], &[]),
            region.as_deref(),
        )
        .await
        {
            Ok(assumed) => {
                run.write_path = Some(CloudWritePath {
                    state: CloudWritePathState::Usable,
                    problem: None,
                });
                format!("the agent can assume it, as {}", assumed.assumed_role_arn)
            }
            Err(error) => {
                run.write_path = Some(unusable(CloudWritePathProblem::CannotSignIn));
                format!("the agent could NOT assume it, so every change fails: {error}")
            }
        };
        lines.push(format!(
            "Write role: {role}, assumed for each change with a session policy that allows that change alone ({check})"
        ));
    } else {
        run.write_path = Some(if is_other_account {
            unusable(CloudWritePathProblem::AnotherAccount)
        } else {
            CloudWritePath {
                state: CloudWritePathState::Unset,
                problem: None,
            }
        });
        lines.push(format!(
            "Write role: none ({RESOURCE_AI_AWS_WRITE_ROLE_ARN_ENV} is not set): changes use the agent's own credentials, with whatever they allow"
        ));
    }
    Ok(lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// AWS's published example of a signed request (the IAM ListUsers GET of the SigV4 guide).
    #[test]
    fn a_request_is_signed_as_aws_documents_it() {
        let credentials = AwsCredentials {
            access_key_id: "AKIDEXAMPLE".to_string(),
            secret_access_key: "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY".to_string(),
            session_token: None,
            source: "test".to_string(),
        };
        let date = DateTime::parse_from_rfc3339("2015-08-30T12:36:00Z")
            .map(|date| date.with_timezone(&Utc))
            .unwrap_or_default();
        let signed = sign_aws_request(&AwsSignInput {
            method: "GET",
            path: "/",
            query: &[
                ("Action".to_string(), "ListUsers".to_string()),
                ("Version".to_string(), "2010-05-08".to_string()),
            ],
            host: "iam.amazonaws.com",
            headers: &[(
                "Content-Type".to_string(),
                "application/x-www-form-urlencoded; charset=utf-8".to_string(),
            )],
            body: "",
            service: "iam",
            region: "us-east-1",
            date,
            credentials: &credentials,
        });
        assert_eq!(
            signed.signature,
            "5d672d79c15b13162d9279b0855cfba6789a8edb4c82c400e06b5924a6f2b5d7"
        );
        assert_eq!(signed.query_string, "Action=ListUsers&Version=2010-05-08");
        assert!(signed.headers.iter().any(|(name, value)| name == "Authorization"
            && value.starts_with("AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/20150830/us-east-1/iam/aws4_request, SignedHeaders=content-type;host;x-amz-date, Signature=")));
    }

    #[test]
    fn a_session_policy_allows_the_change_on_its_resource_and_its_reads_on_everything() {
        assert_eq!(
            build_aws_session_policy(&[], &[]),
            "{\"Version\":\"2012-10-17\",\"Statement\":[{\"Sid\":\"OneUptimeAiNothing\",\"Effect\":\"Deny\",\"Action\":\"*\",\"Resource\":\"*\"}]}"
        );
        assert_eq!(
            build_aws_session_policy(
                &["ecs:UpdateService", "ecs:DescribeServices", "ecs:UpdateService"],
                &["arn:aws:ecs:us-east-1:123456789012:service/prod/web".to_string()]
            ),
            "{\"Version\":\"2012-10-17\",\"Statement\":[{\"Sid\":\"OneUptimeAiChange\",\"Effect\":\"Allow\",\"Action\":[\"ecs:UpdateService\"],\"Resource\":[\"arn:aws:ecs:us-east-1:123456789012:service/prod/web\"]},{\"Sid\":\"OneUptimeAiRead\",\"Effect\":\"Allow\",\"Action\":[\"ecs:DescribeServices\"],\"Resource\":\"*\"}]}"
        );
        assert_eq!(
            build_role_session_name("whoami", "0a1b2c3d"),
            "oneuptime-ai-whoami-0a1b2c3d"
        );
        assert_eq!(build_role_session_name("a b", "x"), "oneuptime-ai-a-b-x");
        assert_eq!(build_role_session_name(&"o".repeat(80), "x").len(), 64);
        assert_eq!(
            sts_endpoint(None),
            ("sts.amazonaws.com".to_string(), "us-east-1".to_string())
        );
        assert_eq!(
            aws_host("sts", "cn-north-1"),
            "sts.cn-north-1.amazonaws.com.cn"
        );
        assert_eq!(
            account_of_arn(Some("arn:aws:sts::123456789012:assumed-role/R/s")).as_deref(),
            Some("123456789012")
        );
        let env = EnvSource::from_pairs([
            ("AWS_REGION", "eu-west-9x"),
            ("AWS_DEFAULT_REGION", "us-gov-west-1"),
        ]);
        assert_eq!(read_aws_region(&env).as_deref(), Some("us-gov-west-1"));
    }

    #[test]
    fn an_aws_error_answer_is_read_in_each_protocol() {
        let xml = CloudHttpResponse {
            status: 403,
            body: "<ErrorResponse><Error><Code>AccessDenied</Code><Message>no</Message></Error></ErrorResponse>".to_string(),
            ..CloudHttpResponse::default()
        };
        assert_eq!(
            read_aws_error(&xml),
            (Some("AccessDenied".to_string()), "no".to_string())
        );
        let json = CloudHttpResponse {
            status: 400,
            body: "{\"__type\":\"com.amazonaws.ecs#AccessDeniedException\",\"message\":\"m\"}"
                .to_string(),
            ..CloudHttpResponse::default()
        };
        assert_eq!(
            read_aws_error(&json),
            (Some("AccessDeniedException".to_string()), "m".to_string())
        );

        let ok_obj = CloudHttpResponse {
            status: 200,
            body: r#"{"ok":true}"#.to_string(),
            ..CloudHttpResponse::default()
        };
        assert!(read_json_object(&ok_obj, "ecs:DescribeServices").is_ok());

        let html = CloudHttpResponse {
            status: 200,
            headers: BTreeMap::from([("content-type".to_string(), "text/html".to_string())]),
            body: "<html>proxy</html>".to_string(),
            truncated: false,
        };
        let err = read_json_object(&html, "ecs:DescribeServices").err();
        assert!(err.is_some_and(|e| {
            let msg = e.to_string();
            msg.contains("ecs:DescribeServices") && msg.contains("text/html")
        }));
    }
}
