//! Buckets (Node's `S3Destination`, `AzureBlobStorageDestination` and
//! `GoogleCloudStorageDestination`): each batch is written as one file ([`super::files`]).
//!
//! Amazon S3, every storage with an S3 API and Azure Blob Storage are asked where and as the
//! backups ask them ([`Service`]). Google Cloud Storage takes a file through its JSON API, from the
//! service account the export's key belongs to. An export only ever writes: it needs
//! `s3:PutObject` on the folder, a SAS token that may create and write blobs, or the role Storage
//! Object Creator.

use super::delivery::{encode_uri_component, AuditExportDeliveryError, AuditExportDeliveryReceipt};
use super::delivery::{AuditExportDestination, Request};
use super::files::{file_of, folder, object_key, FILE_CONTENT_TYPE};
use super::record::AuditExportRecord;
use crate::backup_engine::cfg_str;
use crate::backup_storage::{headers_of, xml_text, Ask, Service, Signed};
use bytes::Bytes;
use chrono::Utc;
use ou_domain_platform::security_event_forward::send::DestinationAnswer;
use ou_security_connectors::google::{describe_sign_in_failure, ServiceAccount};
use reqwest::Method;
use serde_json::json;
use url::{Position, Url};

/// The region of a bucket whose settings name none.
const DEFAULT_REGION: &str = "us-east-1";

const GOOGLE_TITLE: &str = "Google Cloud Storage";

/// What a sign-in asks to do. No narrower scope lets it write; the account's roles do the rest.
const GOOGLE_SCOPE: &str = "https://www.googleapis.com/auth/devstorage.read_write";

/// Where Google is asked.
struct Google<'a> {
    storage: &'a str,
    /// Where an account signs in, if not where its key says.
    sign_in: Option<&'a str>,
}

const GOOGLE: Google<'_> = Google {
    storage: "https://storage.googleapis.com",
    sign_in: None,
};

impl Google<'_> {
    /// The address a file of `bucket` is sent to.
    fn upload_url(&self, bucket: &str, key: &str) -> String {
        let (bucket, name) = (encode_uri_component(bucket), encode_uri_component(key));
        let storage = self.storage;
        format!("{storage}/upload/storage/v1/b/{bucket}/o?uploadType=media&name={name}")
    }
}

/// `HTTP 403, AccessDenied`: the status, and the code an S3 API or Azure names an error with.
fn status_of(answer: &DestinationAnswer, code: &str) -> String {
    let status = answer.status;
    match code {
        "" => format!("HTTP {status}"),
        code => format!("HTTP {status}, {code}"),
    }
}

/// `: why` where the service says why, or the sentence's end.
fn ending(why: &str) -> String {
    match why.trim() {
        "" => ".".to_string(),
        why => format!(": {why}"),
    }
}

impl AuditExportDestination<'_> {
    fn setting(&self, key: &str) -> &str {
        cfg_str(self.config, key).unwrap_or_default()
    }

    /// Writes `records`, whose first is `first`, as one file.
    pub(super) async fn write_file(
        &self,
        first: &AuditExportRecord,
        records: &[AuditExportRecord],
        is_test: bool,
    ) -> Result<AuditExportDeliveryReceipt, AuditExportDeliveryError> {
        let key = object_key(self.config, first, is_test);
        let file = file_of(records).map_err(AuditExportDeliveryError::transient)?;
        let file = Bytes::from(file);
        match self.destination_type {
            "google-cloud-storage" => self.write_to_google(&key, file, &GOOGLE).await,
            _ => self.write_signed(&key, file).await,
        }
    }

    /// The request that puts a file into a storage with an S3 API or into Azure Blob Storage.
    fn put(&self, key: &str, file: &Bytes) -> Result<Signed, String> {
        let mut config = self.config.clone();
        if self.setting("region").is_empty() {
            config.insert("region".to_string(), json!(DEFAULT_REGION));
        }
        let storage = Service::from_config(self.destination_type, &config, self.secrets)?;
        let ask = Ask::new(Method::PUT, Some(key), "write the file");
        let mut ask = ask.header("content-type", FILE_CONTENT_TYPE);
        if self.is_azure() {
            ask = ask.header("x-ms-blob-type", "BlockBlob");
        }
        storage.sign(&ask.body(file.clone()))
    }

    /// Where a file is that was put at `url`, for people. A SAS token is in an address's query.
    fn location(&self, url: &Url, key: &str) -> String {
        if self.is_azure() {
            url[..Position::AfterPath].to_string()
        } else {
            format!("s3://{}/{key}", self.setting("bucket"))
        }
    }

    async fn write_signed(
        &self,
        key: &str,
        file: Bytes,
    ) -> Result<AuditExportDeliveryReceipt, AuditExportDeliveryError> {
        let put = self.put(key, &file);
        let Signed { url, headers } = put.map_err(AuditExportDeliveryError::permanent)?;
        let location = self.location(&url, key);
        let (service, hint) = if self.is_azure() {
            let host = &url[Position::BeforeHost..Position::AfterPort];
            let hint = " Check the storage account name and the cloud.";
            (format!("Azure Blob Storage at {host}"), hint)
        } else {
            (self.s3_title().to_string(), "")
        };
        let request = Request {
            method: Method::PUT,
            url,
            headers,
            body: file,
            service: &service,
            hint,
        };
        let answer = self.ask(request).await?;
        if answer.is_ok() {
            return Ok(AuditExportDeliveryReceipt::at(location));
        }
        let why = if self.is_azure() {
            self.azure_failure(&answer)
        } else {
            self.s3_failure(&answer)
        };
        Err(self.refused(&answer, &why, &[]))
    }

    fn is_azure(&self) -> bool {
        self.destination_type == "azure-blob-storage"
    }

    fn s3_title(&self) -> &'static str {
        match self.destination_type {
            "s3" => "Amazon S3",
            _ => "The S3-compatible storage",
        }
    }

    /// What an S3 API that did not take a file says of it, and what to change.
    fn s3_failure(&self, answer: &DestinationAnswer) -> String {
        let (title, bucket) = (self.s3_title(), self.setting("bucket"));
        let check = match self.destination_type {
            "s3" => "Check the bucket name",
            _ => "Check the bucket name and the endpoint",
        };
        let code = xml_text(&answer.body, "Code");
        let status = status_of(answer, code.trim());
        match (code.trim(), answer.status) {
            ("InvalidAccessKeyId", _) => format!("{title} does not know this access key ({status}). Check the Access key ID."),
            ("SignatureDoesNotMatch", _) => format!("{title} refused the signature ({status}): the secret access key does not belong to this access key ID. Check the Secret access key."),
            ("AccessDenied", _) => format!("{title} did not let this access key write to the bucket ({status}). Allow it s3:PutObject on {bucket}/{}*.", folder(self.config)),
            ("NoSuchBucket", _) => format!("The bucket {bucket} does not exist ({status}). {check}."),
            ("InvalidBucketName", _) => format!("{title} refused the bucket name {bucket} ({status})."),
            ("AuthorizationHeaderMalformed" | "PermanentRedirect" | "IllegalLocationConstraintException", _) | (_, 301 | 307) => {
                let regions = ["Region", "BucketRegion"].map(|tag| xml_text(&answer.body, tag));
                let region = regions.iter().map(|region| region.trim()).find(|region| !region.is_empty());
                let region = region.map(|region| format!(" ({region})")).unwrap_or_default();
                format!("The bucket {bucket} is in another region{region} ({status}). Set Region to the bucket's region.")
            }
            ("RequestTimeTooSkewed", _) => format!("{title} refused the request because this server's clock is too far from its own ({status}). Check the server's time."),
            ("SlowDown" | "ServiceUnavailable" | "InternalError", _) | (_, 429 | 500..) => format!("{title} is busy ({status}). It is retried automatically."),
            (_, 401 | 403) => format!("{title} refused the access key ({status}). Check the access key and that it may write objects to the bucket."),
            (_, 404) => format!("{title} did not find the bucket {bucket} ({status}). {check}."),
            ("", _) => format!("{title} did not accept the file ({status}){}", ending(&answer.describe())),
            _ => format!("{title} did not accept the file ({status}){}", ending(&xml_text(&answer.body, "Message"))),
        }
    }

    /// What Azure Blob Storage says of a file it did not take, and what to change.
    fn azure_failure(&self, answer: &DestinationAnswer) -> String {
        let (account, container) = (self.setting("accountName"), self.setting("container"));
        let is_key = self.setting("authentication") == "access-key";
        let credential = if is_key { "access key" } else { "SAS token" };
        let code = xml_text(&answer.body, "Code");
        let status = status_of(answer, code.trim());
        match (code.trim(), answer.status) {
            ("AuthenticationFailed", _) if is_key => format!("Azure refused the access key ({status}). Check that it is a current key of the storage account {account}."),
            ("AuthenticationFailed", _) => format!("Azure refused the SAS token ({status}). It may have expired, or belong to another storage account. Create a new one for the container."),
            ("AuthorizationPermissionMismatch" | "AuthorizationFailure" | "AuthorizationResourceTypeMismatch" | "AuthorizationServiceMismatch", _) => format!("The {credential} may not write blobs in the container {container} ({status}). Give it Create and Write permission on blobs in the container."),
            ("ContainerNotFound", _) => format!("The container {container} does not exist in the storage account {account} ({status}). Create it, or check the container name."),
            ("AccountIsDisabled", _) => format!("The storage account {account} is disabled ({status})."),
            ("ServerBusy" | "InternalError" | "OperationTimedOut", _) | (_, 429 | 500..) => format!("Azure Blob Storage is busy ({status}). It is retried automatically."),
            (_, 401 | 403) => format!("Azure refused the {credential} ({status}). Check it, and that it may write blobs in the container {container}."),
            (_, 404) => format!("The container {container} was not found in the storage account {account} ({status})."),
            _ => format!("Azure Blob Storage did not accept the file ({status}){}", ending(&xml_text(&answer.body, "Message"))),
        }
    }

    /// What Google Cloud Storage says of a file it did not take from `email`, and what to change.
    fn google_failure(&self, answer: &DestinationAnswer, email: &str) -> String {
        let (status, bucket) = (answer.status, self.setting("bucket"));
        let said = answer.json();
        let said = said.as_ref().and_then(|it| it["error"]["message"].as_str());
        let said = match said.map(str::trim).unwrap_or_default() {
            "" => String::new(),
            said => format!(" Google said: {said}"),
        };
        match status {
            401 => format!("{GOOGLE_TITLE} refused the service account's sign-in (HTTP 401). Check the service account key.{said}"),
            403 => format!("The service account {email} may not create files in the bucket {bucket} (HTTP 403). Give it the Storage Object Creator role on the bucket.{said}"),
            404 => format!("The bucket {bucket} does not exist (HTTP 404). Check the bucket name.{said}"),
            429 | 500.. => format!("{GOOGLE_TITLE} is busy (HTTP {status}). It is retried automatically."),
            _ => format!("{GOOGLE_TITLE} did not accept the file (HTTP {status}).{said}"),
        }
    }

    async fn write_to_google(
        &self,
        key: &str,
        file: Bytes,
        google: &Google<'_>,
    ) -> Result<AuditExportDeliveryReceipt, AuditExportDeliveryError> {
        let bucket = self.setting("bucket");
        let account = cfg_str(self.secrets, "serviceAccountJson").unwrap_or_default();
        let account = ServiceAccount::read(account).map_err(AuditExportDeliveryError::permanent)?;
        let token = self.google_token(&account, google).await?;
        let upload = google.upload_url(bucket, key);
        let bearer = format!("Bearer {token}");
        let headers = headers_of([
            ("content-type", FILE_CONTENT_TYPE),
            ("authorization", bearer.as_str()),
        ]);
        let request = Request {
            method: Method::POST,
            url: Url::parse(&upload).map_err(AuditExportDeliveryError::transient)?,
            headers: headers.map_err(AuditExportDeliveryError::permanent)?,
            body: file,
            service: GOOGLE_TITLE,
            hint: "",
        };
        let answer = self.ask(request).await?;
        if answer.is_ok() {
            let location = format!("gs://{bucket}/{key}");
            return Ok(AuditExportDeliveryReceipt::at(location));
        }
        let why = self.google_failure(&answer, &account.email);
        Err(self.refused(&answer, &why, &[&token, &account.private_key]))
    }

    /// Signs the service account in, for a token that lets it write.
    async fn google_token(
        &self,
        account: &ServiceAccount,
        google: &Google<'_>,
    ) -> Result<String, AuditExportDeliveryError> {
        let assertion = account.sign_assertion(GOOGLE_SCOPE, None, Utc::now());
        let assertion = assertion.map_err(AuditExportDeliveryError::permanent)?;
        let form = format!("grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Ajwt-bearer&assertion={assertion}");
        let headers = headers_of([
            ("content-type", "application/x-www-form-urlencoded"),
            ("accept", "application/json"),
        ]);
        let sign_in = google.sign_in.unwrap_or(&account.token_uri);
        let request = Request {
            method: Method::POST,
            url: Url::parse(sign_in).map_err(AuditExportDeliveryError::transient)?,
            headers: headers.map_err(AuditExportDeliveryError::permanent)?,
            body: form.into(),
            service: "Google to sign in",
            hint: "",
        };
        let answer = self.ask(request).await?;
        let token = answer.json().filter(|_| answer.is_ok());
        let token = token.and_then(|it| it["access_token"].as_str().map(str::to_string));
        if let Some(token) = token.filter(|token| !token.is_empty()) {
            return Ok(token);
        }
        let secrets = [account.private_key.as_str(), assertion.as_str()];
        let why = if answer.is_ok() {
            format!("{GOOGLE_TITLE} sign-in returned no access token.")
        } else {
            let (status, body) = (answer.status, &answer.body);
            describe_sign_in_failure(GOOGLE_TITLE, &account.email, status, body, &secrets)
        };
        let is_refused = answer.is_ok() || matches!(answer.status, 400 | 401 | 403);
        let why = if is_refused {
            format!("Google refused the service account key: {why} Check that the key is current and not deleted.")
        } else {
            format!("Could not sign in to Google with the service account key: {why}")
        };
        Err(AuditExportDeliveryError {
            message: self.redacted(&why, &secrets),
            retryable: !is_refused,
        })
    }
}

#[cfg(test)]
#[path = "../../tests/support/google_service_account.rs"]
mod google_service_account;

#[cfg(test)]
mod tests {
    use super::super::testing::TestResult;
    use super::super::testing::{
        failure, items, node, records_of, text, Export, Service as Played,
    };
    use super::google_service_account::service_account_key;
    use super::*;
    use aws_lc_rs::rsa::KeySize;
    use aws_lc_rs::signature::RsaKeyPair;
    use sha2::{Digest, Sha256};

    /// Each file goes to the address Node sent it to: a bucket with a dot in its name, one in
    /// China, a folder with every kind of character, a storage with an address of its own.
    #[test]
    fn a_file_goes_where_node_sent_it() -> TestResult {
        let node = node()?;
        let records = records_of(&node["rows"], 3);
        let secrets = json!({ "secretAccessKey": "secret-of-the-bucket", "sasToken": "?sv=2024-11-04&sr=c&sp=cw&sig=c2FzLXNpZ25hdHVyZQ%3D%3D" });
        for wrote in items(&node["files"]) {
            let kind = text(&wrote["type"]);
            let export = Export::new(kind, wrote["config"].clone(), secrets.clone());
            let destination = export.destination();
            let is_test = wrote["isTest"] == json!(true);
            let key = object_key(destination.config, &records[0], is_test);
            let (url, location) = if kind == "google-cloud-storage" {
                let bucket = destination.setting("bucket");
                (
                    GOOGLE.upload_url(bucket, &key),
                    format!("gs://{bucket}/{key}"),
                )
            } else {
                let signed = destination.put(&key, &Bytes::from_static(b"a file"))?;
                assert_eq!(signed.headers["content-type"], FILE_CONTENT_TYPE);
                (
                    signed.url.to_string(),
                    destination.location(&signed.url, &key),
                )
            };
            assert_eq!(url, text(&wrote["url"]));
            assert_eq!(location, text(&wrote["location"]));
        }
        Ok(())
    }

    /// Whoever reads why a file was not written reads what to change, as on Node: for each code
    /// a storage names an error with, and for each status without one.
    #[test]
    fn a_refused_file_says_what_to_change() -> TestResult {
        let node = node()?;
        let mut told = 0;
        for refusal in items(&node["refusals"]) {
            let secrets = json!({ "secretAccessKey": "secret-of-the-bucket" });
            let export = Export::new(text(&refusal["type"]), refusal["config"].clone(), secrets);
            let destination = export.destination();
            let answer = DestinationAnswer {
                status: u16::try_from(refusal["status"].as_u64().unwrap_or_default())?,
                body: text(&refusal["body"]).to_string(),
            };
            let why = match destination.destination_type {
                "s3" | "s3-compatible" => destination.s3_failure(&answer),
                "azure-blob-storage" => destination.azure_failure(&answer),
                "google-cloud-storage" => {
                    destination.google_failure(&answer, "exporter@example.iam.gserviceaccount.com")
                }
                _ => continue,
            };
            let error = destination.refused(&answer, &why, &[]);
            assert_eq!(error.message, text(&refusal["message"]));
            assert_eq!(json!(error.retryable), refusal["retryable"], "{why}");
            told += 1;
        }
        assert!(told > 60, "{told} refusals");

        // An access key has words of its own.
        let config =
            json!({ "authentication": "access-key", "accountName": "acme", "container": "logs" });
        let export = Export::new("azure-blob-storage", config, json!({}));
        let refused = |body: &str| DestinationAnswer {
            status: 403,
            body: body.to_string(),
        };
        let answer = refused("<Error><Code>AuthenticationFailed</Code></Error>");
        assert_eq!(
            export.destination().azure_failure(&answer),
            "Azure refused the access key (HTTP 403, AuthenticationFailed). Check that it is a current key of the storage account acme."
        );
        assert_eq!(
            export.destination().azure_failure(&refused("")),
            "Azure refused the access key (HTTP 403). Check it, and that it may write blobs in the container logs."
        );
        Ok(())
    }

    /// What arrives is the file, signed, under the folder; a refusal and a storage that is away
    /// are failures, and no token is in what is said of either.
    #[tokio::test]
    async fn a_file_is_written_whole_and_signed() -> TestResult {
        let records = records_of(&node()?["rows"], 3);
        let storage = Played::start().await?;
        let config = json!({
            "endpoint": format!("{}/api", storage.url),
            "bucket": "acme-audit",
            "accessKeyId": "minio",
            "folder": "one/two",
        });
        let export = Export::new(
            "s3-compatible",
            config,
            json!({ "secretAccessKey": "s3cret" }),
        );
        let written = export.destination().deliver(&records, false).await;
        let key = object_key(&export.config, &records[0], false);
        let receipt = AuditExportDeliveryReceipt::at(format!("s3://acme-audit/{key}"));
        assert_eq!(written, Ok(receipt));
        let asked = storage.take_asked();
        assert_eq!(asked.len(), 1, "{asked:?}");
        let put = &asked[0];
        assert_eq!(
            (&put.method, put.uri.path()),
            (&Method::PUT, format!("/api/acme-audit/{key}").as_str())
        );
        assert_eq!(put.body, file_of(&records)?);
        assert_eq!(
            put.header("x-amz-content-sha256"),
            hex::encode(Sha256::digest(&put.body))
        );
        // Without it a bucket with Object Lock takes no file.
        assert_eq!(put.header("content-md5"), ou_crypto::md5_base64(&put.body));
        let signature = put.header("authorization");
        assert!(
            signature.starts_with("AWS4-HMAC-SHA256 Credential=minio/"),
            "{signature}"
        );
        assert!(
            signature.contains("/us-east-1/s3/aws4_request, SignedHeaders=content-md5;host;"),
            "{signature}"
        );
        assert_eq!(put.header("user-agent"), "OneUptime test");
        let written = export.destination().deliver(&records, true).await;
        assert!(written.is_ok(), "{written:?}");
        let test_file = &storage.take_asked()[0];
        assert_eq!(
            test_file.header("content-md5"),
            ou_crypto::md5_base64(&test_file.body)
        );

        storage.answer(403, "<Error><Code>AccessDenied</Code></Error>");
        let refused = failure(export.destination().deliver(&records, false).await)?;
        assert_eq!(refused.message, "The S3-compatible storage did not let this access key write to the bucket (HTTP 403, AccessDenied). Allow it s3:PutObject on acme-audit/one/two/*.");
        assert!(!refused.retryable);
        storage.take_asked();

        let azure = json!({
            "endpoint": storage.url,
            "accountName": "acme",
            "container": "logs",
        });
        let token = "sv=2024-11-04&sig=c2lnbmF0dXJl";
        let mut export = Export::new(
            "azure-blob-storage",
            azure,
            json!({ "sasToken": format!("?{token}") }),
        );
        let written = export.destination().deliver(&records, true).await;
        let name = "oneuptime/audit-logs/oneuptime-audit-log-export-test.ndjson.gz";
        let receipt = AuditExportDeliveryReceipt::at(format!("{}/logs/{name}", storage.url));
        assert_eq!(written, Ok(receipt));
        let asked = storage.take_asked();
        assert_eq!(asked[0].uri.query(), Some(token));
        assert_eq!(asked[0].header("x-ms-blob-type"), "BlockBlob");

        storage.answer(404, "<Error><Code>ContainerNotFound</Code></Error>");
        let refused = failure(export.destination().deliver(&records, true).await)?;
        assert_eq!(refused.message, "The container logs does not exist in the storage account acme (HTTP 404, ContainerNotFound). Create it, or check the container name.");
        assert!(!refused.retryable);

        export
            .config
            .insert("endpoint".to_string(), json!("http://127.0.0.1:1"));
        let away = failure(export.destination().deliver(&records, true).await)?;
        assert!(away.retryable);
        assert!(
            away.message
                .starts_with("Could not reach Azure Blob Storage at 127.0.0.1:1: "),
            "{away:?}"
        );
        let ends = ". Check the storage account name and the cloud. It is retried automatically.";
        assert!(away.message.ends_with(ends), "{away:?}");
        assert!(!away.message.contains("c2lnbmF0dXJl"), "{away:?}");

        // Settings no request can be made of are for a person to change.
        export
            .config
            .insert("authentication".to_string(), json!("access-key"));
        export
            .secrets
            .insert("accountKey".to_string(), json!("not base64!"));
        assert!(!failure(export.destination().deliver(&records, true).await)?.retryable);
        Ok(())
    }

    /// Google gives a token to the account whose key it is, and takes the file with it. An
    /// account that cannot sign in says so, for good or for now, and never with its key.
    #[tokio::test]
    async fn a_file_is_written_to_google_as_the_service_account() -> TestResult {
        let records = records_of(&node()?["rows"], 3);
        let google = Played::start().await?;
        let (storage, sign_in) = (google.url.as_str(), format!("{}/token", google.url));
        let google_at = Google {
            storage,
            sign_in: Some(&sign_in),
        };
        let key = RsaKeyPair::generate(KeySize::Rsa2048)?;
        let email = "exporter@example.iam.gserviceaccount.com";
        let account = service_account_key(&key, email)?;
        let secrets = json!({ "serviceAccountJson": account });
        let export = Export::new(
            "google-cloud-storage",
            json!({ "bucket": "acme-audit" }),
            secrets,
        );
        let destination = export.destination();
        let file = Bytes::from(file_of(&records)?);
        let write = || destination.write_to_google("a/b.gz", file.clone(), &google_at);

        google.answer(200, r#"{"access_token":"ya29.token"}"#);
        let receipt = AuditExportDeliveryReceipt::at("gs://acme-audit/a/b.gz");
        assert_eq!(write().await, Ok(receipt));
        let asked = google.take_asked();
        assert_eq!(asked.len(), 2, "{asked:?}");
        let (sign_in, upload) = (&asked[0], &asked[1]);
        assert_eq!(sign_in.uri, "/token");
        let form = String::from_utf8_lossy(&sign_in.body);
        assert!(
            form.starts_with(
                "grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Ajwt-bearer&assertion=ey"
            ),
            "{form}"
        );
        assert_eq!(
            upload.uri,
            "/upload/storage/v1/b/acme-audit/o?uploadType=media&name=a%2Fb.gz"
        );
        assert_eq!(upload.header("authorization"), "Bearer ya29.token");
        assert_eq!(
            (upload.header("content-type"), &upload.body),
            (FILE_CONTENT_TYPE, &file)
        );

        google.answer(200, r#"{"access_token":"ya29.token"}"#);
        google.answer(403, r#"{"error":{"message":"ya29.token may not"}}"#);
        let refused = failure(write().await)?;
        assert!(
            !refused.retryable && !refused.message.contains("ya29"),
            "{refused:?}"
        );
        assert!(refused.message.starts_with(&format!("The service account {email} may not create files in the bucket acme-audit (HTTP 403).")), "{refused:?}");

        for (status, body, starts, retryable) in [
            (400, r#"{"error":"invalid_grant","error_description":"Invalid JWT Signature."}"#, "Google refused the service account key: ", false),
            (200, r#"{"token_type":"Bearer"}"#, "Google refused the service account key: Google Cloud Storage sign-in returned no access token. Check that the key is current and not deleted.", false),
            (503, "", "Could not sign in to Google with the service account key: ", true),
        ] {
            google.answer(status, body);
            let refused = failure(write().await)?;
            assert!(refused.message.starts_with(starts), "{refused:?}");
            assert_eq!(refused.retryable, retryable, "{refused:?}");
        }
        google.take_asked();

        // What is no key is not asked with; the live addresses are not asked here at all.
        let secrets = json!({ "serviceAccountJson": "not a key" });
        let export = Export::new(
            "google-cloud-storage",
            json!({ "bucket": "acme-audit" }),
            secrets,
        );
        let refused = failure(export.destination().deliver(&records, false).await)?;
        assert!(
            !refused.retryable && !refused.message.contains("not a key"),
            "{refused:?}"
        );
        Ok(())
    }
}
