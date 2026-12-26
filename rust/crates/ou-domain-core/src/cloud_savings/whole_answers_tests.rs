//! A cloud's answer is taken when all of it came (#20533): one that breaks off is asked for again,
//! and is never taken for one that says nothing. A job waits for it without its place (#20550).

use super::aws::{send_aws_rest, AwsKeys};
use super::azure::send_azure_json;
use super::cloud::answer_to;
use super::clouds::Clouds;
use super::gcp::send_gcp_json;
use crate::cloud_costs::aws::read_rest;
use crate::cloud_costs::records::ReadBudget;
use ou_runtime::job_places::JobPlaces;
use reqwest::Method;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// What a cloud says to one call: its status, its words, and how many bytes it said would follow
/// that never do.
pub(crate) type Said = (u16, String, usize);

const WHOLE: (u16, &str, usize) = (200, r#"{"value": [1, 2]}"#, 0);
const HALF: (u16, &str, usize) = (200, r#"{"value": [1"#, 5);

/// A cloud that says one thing after the other, a call each, and then is gone. `says` is given its
/// address.
pub(crate) async fn cloud_that(
    says: impl FnOnce(&str) -> Vec<Said>,
) -> Result<(String, Clouds), Box<dyn std::error::Error>> {
    cloud_behind(None, says).await
}

/// The same, that has one of `places` while it answers.
async fn cloud_behind(
    places: Option<Arc<JobPlaces>>,
    says: impl FnOnce(&str) -> Vec<Said>,
) -> Result<(String, Clouds), Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    let answers = says(&base);
    tokio::spawn(async move {
        for (status, text, missing) in answers {
            let Ok((mut call, _)) = listener.accept().await else {
                return;
            };
            let _ = call.read(&mut vec![0; 16 * 1024]).await;
            let _place = match &places {
                Some(places) => Some(places.take("Worker").await),
                None => None,
            };
            let length = text.len() + missing;
            let answer = format!(
                "HTTP/1.1 {status} Said\r\nconnection: close\r\ncontent-length: {length}\r\n\r\n{text}"
            );
            let _ = call.write_all(answer.as_bytes()).await;
        }
    });
    let keys = AwsKeys {
        access_key_id: "AKIDEXAMPLE".to_string(),
        secret_access_key: "secret".to_string(),
        session_token: None,
    };
    let clouds = Clouds::local(&base, keys)?;
    Ok((base, clouds))
}

/// What a read of `cloud` comes to when it says `answers`.
async fn read(
    cloud: &str,
    answers: &[(u16, &str, usize)],
) -> Result<Result<Value, String>, Box<dyn std::error::Error>> {
    read_behind(None, cloud, answers).await
}

async fn read_behind(
    places: Option<Arc<JobPlaces>>,
    cloud: &str,
    answers: &[(u16, &str, usize)],
) -> Result<Result<Value, String>, Box<dyn std::error::Error>> {
    let said = |(status, text, missing): &(u16, &str, usize)| (*status, text.to_string(), *missing);
    let (base, clouds) = cloud_behind(places, |_| answers.iter().map(said).collect()).await?;
    let url = format!("{base}/things");
    let keys = AwsKeys {
        access_key_id: "AKIDEXAMPLE".to_string(),
        secret_access_key: "secret".to_string(),
        session_token: None,
    };
    let (get, step) = (Method::GET, "things request");
    Ok(match cloud {
        "Azure" => send_azure_json(&clouds, "token", "secret", get, &url, None, step, true)
            .await
            .map_err(|error| error.message),
        "Google Cloud" => send_gcp_json(&clouds, "token", get, &url, None, step, "things", true)
            .await
            .map_err(|error| error.message),
        "Amazon S3" => {
            let answer = send_aws_rest(
                &clouds,
                &keys,
                "s3",
                "us-east-1",
                Some(&base),
                get,
                "/things",
                &[],
                &[],
                b"",
                step,
                None,
                true,
            )
            .await;
            answer
                .map(|answer| serde_json::from_slice(&answer.bytes).unwrap_or(Value::Null))
                .map_err(|error| error.message)
        }
        _ => {
            let budget = ReadBudget::new(10, Duration::from_secs(60));
            read_rest(
                &clouds,
                &keys,
                "lambda",
                "us-east-1",
                "/things",
                &[],
                step,
                "AWS",
                &budget,
            )
            .await
            .map_err(|error| error.to_string())
        }
    })
}

#[tokio::test]
async fn an_answer_that_breaks_off_is_asked_for_again_and_never_taken_for_an_empty_one(
) -> TestResult {
    for cloud in ["AWS", "Amazon S3", "Azure", "Google Cloud"] {
        let again = read(cloud, &[HALF, WHOLE]).await?;
        assert_eq!(again, Ok(json!({"value": [1, 2]})), "{cloud}");
        let never = read(cloud, &[HALF, HALF, HALF]).await?;
        let why = never.err().unwrap_or_default();
        let is_told = why.contains("did not answer the things request at 127.0.0.1")
            && why.ends_with("the connection broke off");
        assert!(is_told, "{cloud}: {why}");
    }
    Ok(())
}

#[tokio::test]
async fn another_page_in_place_of_json_is_no_answer_and_an_empty_one_is_empty() -> TestResult {
    for cloud in ["AWS", "Azure", "Google Cloud"] {
        let page = read(cloud, &[(200, "<html>Blocked by policy</html>", 0)]).await?;
        assert_eq!(
            page,
            Err(format!(
                "{cloud} things request returned a response that is not a JSON object."
            ))
        );
        let nothing = read(cloud, &[(202, "", 0)]).await?;
        assert_eq!(nothing, Ok(json!({})), "{cloud}");
    }
    Ok(())
}

#[tokio::test]
async fn a_refusal_that_breaks_off_is_a_refusal_all_the_same() -> TestResult {
    let half = (403, r#"{"error": {"mess"#.to_string(), 100);
    let (base, clouds) = cloud_that(|_| vec![half]).await?;
    let refused = answer_to(clouds.http.get(base)).await?;
    assert_eq!(refused.status, 403);
    assert_eq!(refused.text, r#"{"error": {"mess"#);
    Ok(())
}

/// While a cloud has not answered, another job may use the database.
#[tokio::test]
async fn a_job_waits_for_a_clouds_answer_without_its_place_at_the_database() -> TestResult {
    for cloud in ["AWS", "Amazon S3", "Azure", "Google Cloud"] {
        let places = Arc::new(JobPlaces::new(1, &[]));
        let reading = read_behind(Some(Arc::clone(&places)), cloud, &[WHOLE]);
        let job = places.take("Worker").await.hold_while(reading);
        let answer = tokio::time::timeout(Duration::from_secs(5), job).await??;
        assert_eq!(answer, Ok(json!({"value": [1, 2]})), "{cloud}");
    }
    Ok(())
}
