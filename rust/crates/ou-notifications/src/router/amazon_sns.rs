//! What is asked of Amazon SNS, which brings the events of emails and the reports of SMS: the
//! certificate that a message was signed with, and to confirm a subscription.

use std::collections::HashMap;
use std::time::Duration;

use axum::http::StatusCode;
use axum::response::Response;
use ou_http_kit::{read_answer, trusting_process_roots};
use ou_runtime::job_places::WaitsOutside;
use parking_lot::Mutex;

use super::{json_error, NotificationRouterState};
use crate::email::sns_signing_key;
use crate::no_answer::WhyNoAnswer;

/// How long Amazon has for its answer.
const TIMEOUT: Duration = Duration::from_secs(5);
/// The most that is read of a certificate, which has a few KB.
const MAX_CERTIFICATE_BYTES: usize = 64 * 1024;
/// The most keys that are kept at a time.
const MOST_KEYS: usize = 64;

/// The keys in the certificates that Amazon SNS signs with, by the addresses of those. It signs
/// many messages with one, so each is read once.
#[derive(Debug, Default)]
pub struct SnsSigningKeys(Mutex<HashMap<String, Vec<u8>>>);

impl NotificationRouterState {
    /// The key in the certificate at `url`, which is an address of Amazon's. `Err` says why it
    /// cannot be told now.
    pub(super) async fn sns_signing_key(&self, url: &str) -> Result<Vec<u8>, String> {
        let kept = self.sns_signing_keys.0.lock().get(url).cloned();
        if let Some(key) = kept {
            return Ok(key);
        }
        let answer = self.ask_amazon_sns(url).await?;
        let certificate = read_answer(answer, MAX_CERTIFICATE_BYTES).outside().await;
        let certificate = certificate.map_err(|error| error.to_string())?;
        let key = sns_signing_key(&String::from_utf8_lossy(&certificate))
            .ok_or("Amazon SNS sent no certificate.")?;
        let mut keys = self.sns_signing_keys.0.lock();
        if keys.len() >= MOST_KEYS {
            keys.clear();
        }
        keys.insert(url.to_owned(), key.clone());
        Ok(key)
    }

    /// Confirms a subscription of Amazon SNS by asking for the `SubscribeURL` it sent, which has
    /// been checked to be Amazon's (`#14455` Finding 5). `Err` is the answer to the request when
    /// Amazon did not confirm it: SNS sends a request again that was not answered 2xx, and
    /// deletes a subscription that nobody confirms.
    pub(super) async fn confirm_sns_subscription(
        &self,
        subscribe_url: &str,
    ) -> Result<(), Response> {
        let asked = self.ask_amazon_sns(subscribe_url).await;
        asked.map(drop).map_err(|why| {
            tracing::warn!(
                "A subscription of Amazon SNS could not be confirmed: {why} Amazon SNS sends the confirmation again."
            );
            json_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "Amazon SNS could not be reached to confirm the subscription. It sends the confirmation again.",
            )
        })
    }

    /// Asks for `url`, an address of Amazon's, and follows it nowhere else. `Err` says why that
    /// did not work, and not the address: that of a subscription has the token that confirms it.
    async fn ask_amazon_sns(&self, url: &str) -> Result<reqwest::Response, String> {
        let not_reached = |error: reqwest::Error| {
            let why = WhyNoAnswer::of(&error);
            format!("Amazon SNS could not be reached: {why}.")
        };
        let client = trusting_process_roots(reqwest::Client::builder())
            .redirect(reqwest::redirect::Policy::none())
            .timeout(TIMEOUT)
            .build()
            .map_err(not_reached)?;
        let address = match &self.aws_sns_base_url_override {
            Some(stand_in) => {
                let asked = url.splitn(4, '/').nth(3).unwrap_or_default();
                format!("{stand_in}/{asked}")
            }
            None => url.to_owned(),
        };
        let answer = client.get(address).send().outside().await;
        let answer = answer.map_err(not_reached)?;
        let status = answer.status();
        if status.is_success() {
            Ok(answer)
        } else {
            Err(format!("Amazon SNS answered HTTP {}.", status.as_u16()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::response::Redirect;
    use axum::routing::get;
    use axum::Router;
    use tokio::net::TcpListener;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn at(name: &str) -> String {
        format!("https://sns.us-east-1.amazonaws.com/{name}.pem")
    }

    /// A server with a stand-in for Amazon SNS, which has a certificate and what is none.
    async fn server() -> Result<NotificationRouterState, Box<dyn std::error::Error>> {
        let names = vec!["sns.amazonaws.com".to_owned()];
        let certificate = rcgen::generate_simple_self_signed(names)?.cert.pem();
        let large = "A".repeat(MAX_CERTIFICATE_BYTES + 1);
        let app = Router::new()
            .route("/good.pem", get(move || async move { certificate }))
            .route(
                "/moved.pem",
                get(|| async { Redirect::temporary("/good.pem") }),
            )
            .route("/large.pem", get(move || async move { large }))
            .route("/garbled.pem", get(|| async { vec![0xff_u8; 8] }));
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        tokio::spawn(async move { axum::serve(listener, app).await });
        Ok(NotificationRouterState {
            aws_sns_base_url_override: Some(format!("http://{address}")),
            ..NotificationRouterState::default()
        })
    }

    #[tokio::test]
    async fn a_key_is_kept_once_its_certificate_could_be_read() -> TestResult {
        let server = server().await?;
        for (name, why) in [
            ("moved", "Amazon SNS answered HTTP 307."),
            ("gone", "Amazon SNS answered HTTP 404."),
            ("large", "Remote response exceeded the allowed size."),
            ("garbled", "Amazon SNS sent no certificate."),
        ] {
            let unread = server.sns_signing_key(&at(name)).await;
            assert_eq!(unread, Err(why.to_owned()), "{name}");
        }
        assert!(server.sns_signing_keys.0.lock().is_empty());

        let key = server.sns_signing_key(&at("good")).await?;
        let kept = server.sns_signing_keys.0.lock().get(&at("good")).cloned();
        assert_eq!(kept, Some(key));
        Ok(())
    }

    #[tokio::test]
    async fn the_keys_that_are_kept_are_no_more_than_so_many() -> TestResult {
        let server = server().await?;
        let others = (0..MOST_KEYS).map(|number| (at(&format!("other-{number}")), vec![1]));
        server.sns_signing_keys.0.lock().extend(others);
        server.sns_signing_key(&at("good")).await?;
        assert_eq!(server.sns_signing_keys.0.lock().len(), 1);
        Ok(())
    }
}
