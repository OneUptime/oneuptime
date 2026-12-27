//! What a self-hosted server tells oneuptime.com about itself: each day its address and version,
//! and who signed up with "Notify me about security patches and new releases" ticked. That is how
//! OneUptime knows which servers run a release with a security issue, and whom to write to.
//!
//! oneuptime.com keeps one record for an address, so every call says the same address. No call
//! holds anything up or fails it: a server without internet access has a line in its log.

use std::time::Duration;

use ou_auth::router::ReleaseNewsSubscriber;
use ou_config::EnvSource;
use ou_http_kit::{trusting_process_roots, MeasuredRequestExt};
use ou_notifications::WhyNoAnswer;
use serde_json::{json, Value};

/// How long oneuptime.com has for its answer.
const TIMEOUT: Duration = Duration::from_secs(15);

/// A server that tells oneuptime.com about itself.
#[derive(Debug, Clone)]
pub struct InstanceCheckIn {
    /// Where oneuptime.com is.
    server: String,
    /// The address of this server.
    instance_url: String,
    /// The release it runs.
    version: String,
}

impl InstanceCheckIn {
    /// The server that `env` sets up. `None` where it tells oneuptime.com nothing: on OneUptime
    /// Cloud, and with `DISABLE_INSTANCE_CHECK_IN=true`.
    pub fn of(env: &EnvSource) -> Option<Self> {
        let says_nothing =
            env.is_switch_on("BILLING_ENABLED") || env.is_switch_on("DISABLE_INSTANCE_CHECK_IN");
        (!says_nothing).then(|| Self {
            server: "https://oneuptime.com".to_string(),
            instance_url: env.server_address(),
            version: env.app_version(),
        })
    }

    /// The same, telling the test's own server at `address` in place of oneuptime.com.
    #[cfg(any(test, feature = "testkit"))]
    #[must_use]
    pub fn telling(mut self, address: &str) -> Self {
        self.server = address.to_string();
        self
    }

    /// Where the daily check-in goes.
    pub fn check_in_url(&self) -> String {
        self.url_of("check-in")
    }

    /// The daily check-in, and whether oneuptime.com took it.
    pub async fn check_in(&self) -> bool {
        let what = json!({ "instanceUrl": self.instance_url, "oneuptimeVersion": self.version });
        let told = self.tell(&self.check_in_url(), &what).await;
        if let Err(why) = &told {
            tracing::warn!(
                "The daily check-in was not made: oneuptime.com {why}. DISABLE_INSTANCE_CHECK_IN=true turns it off."
            );
        }
        told.is_ok()
    }

    /// Has oneuptime.com write to `person` about security patches and new releases.
    pub async fn register(&self, person: &ReleaseNewsSubscriber) {
        let what = json!({
            "email": person.email,
            "name": person.name,
            "companyName": person.company_name,
            "companyPhoneNumber": person.company_phone_number,
            "instanceUrl": self.instance_url,
            "oneuptimeVersion": self.version,
        });
        // Not who: nobody's name or address goes into the log.
        if let Err(why) = self.tell(&self.url_of("register"), &what).await {
            tracing::warn!(
                "Somebody who signed up asked for news of security patches and new releases, and will get none: oneuptime.com {why}."
            );
        }
    }

    fn url_of(&self, call: &str) -> String {
        format!("{}/api/open-source-deployment/{call}", self.server)
    }

    /// Tells `url` `what`. Why it was not taken, as the end of a sentence about who was told.
    async fn tell(&self, url: &str, what: &Value) -> Result<(), String> {
        let not_reached = |error| format!("could not be reached, as {}", WhyNoAnswer::of(&error));
        let client = trusting_process_roots(reqwest::Client::builder())
            .timeout(TIMEOUT)
            .build()
            .map_err(not_reached)?;
        let request = client.post(url).json(what);
        let answer = request.send_measured().await.map_err(not_reached)?;
        let status = answer.status();
        if status.is_success() {
            Ok(())
        } else {
            Err(format!("answered {}", status.as_u16()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_helpers::{answered, Endpoint};
    use ou_testkit::{CapturedLog, LateServer};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const CHECK_IN: &str = "/api/open-source-deployment/check-in";
    const REGISTER: &str = "/api/open-source-deployment/register";

    /// A server at oneuptime.example.com that tells `address`.
    fn telling(address: &str) -> Result<InstanceCheckIn, &'static str> {
        let env = EnvSource::from_pairs([
            ("HOST", "oneuptime.example.com"),
            ("HTTP_PROTOCOL", "https"),
            ("APP_VERSION", "19.0.0"),
        ]);
        let server = InstanceCheckIn::of(&env).ok_or("it tells nothing")?;
        Ok(server.telling(address))
    }

    fn ada() -> ReleaseNewsSubscriber {
        ReleaseNewsSubscriber {
            email: "ada@example.com".to_string(),
            name: "Ada Lovelace".to_string(),
            company_name: None,
            company_phone_number: None,
        }
    }

    #[test]
    fn a_server_tells_oneuptime_com_unless_it_is_the_cloud_or_was_told_not_to() {
        let tells = |settings: &[(&str, &str)]| {
            let env = EnvSource::from_pairs(settings.iter().copied());
            InstanceCheckIn::of(&env).map(|server| server.check_in_url())
        };
        let url = Some(format!("https://oneuptime.com{CHECK_IN}"));
        assert_eq!(tells(&[]), url);
        assert_eq!(tells(&[("DISABLE_INSTANCE_CHECK_IN", "false")]), url);
        assert_eq!(tells(&[("DISABLE_INSTANCE_CHECK_IN", "true")]), None);
        assert_eq!(tells(&[("BILLING_ENABLED", "true")]), None);
    }

    #[tokio::test]
    async fn it_says_the_same_address_each_day_and_for_everybody_who_asks_for_news() -> TestResult {
        let oneuptime_com = Endpoint::answering(|_, _| answered(200)).await?;
        let server = telling(&oneuptime_com.url)?;
        assert!(server.check_in().await);
        server.register(&ada()).await;
        let grace = ReleaseNewsSubscriber {
            email: "grace@example.com".to_string(),
            name: "Grace Hopper".to_string(),
            company_name: Some("Acme".to_string()),
            company_phone_number: Some("+15555550100".to_string()),
        };
        server.register(&grace).await;
        let of_the_server = json!({
            "instanceUrl": "https://oneuptime.example.com",
            "oneuptimeVersion": "19.0.0",
        });
        assert_eq!(oneuptime_com.taken(CHECK_IN), [of_the_server]);
        assert_eq!(
            oneuptime_com.taken(REGISTER),
            [
                json!({
                    "email": "ada@example.com",
                    "name": "Ada Lovelace",
                    "companyName": null,
                    "companyPhoneNumber": null,
                    "instanceUrl": "https://oneuptime.example.com",
                    "oneuptimeVersion": "19.0.0",
                }),
                json!({
                    "email": "grace@example.com",
                    "name": "Grace Hopper",
                    "companyName": "Acme",
                    "companyPhoneNumber": "+15555550100",
                    "instanceUrl": "https://oneuptime.example.com",
                    "oneuptimeVersion": "19.0.0",
                }),
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_call_that_fails_is_in_the_log_and_who_it_was_about_is_not() -> TestResult {
        let away = LateServer::new()?;
        let refuses = Endpoint::answering(|_, _| answered(503)).await?;
        let log = CapturedLog::default();
        let _listening = log.listen();
        for address in [&format!("http://127.0.0.1:{}", away.port()), &refuses.url] {
            let server = telling(address)?;
            assert!(!server.check_in().await);
            server.register(&ada()).await;
        }
        let lines = log.lines();
        let warnings: Vec<&str> = lines
            .iter()
            .filter_map(|line| line.strip_prefix("WARN "))
            .collect();
        assert_eq!(
            warnings,
            [
                "The daily check-in was not made: oneuptime.com could not be reached, as the connection was refused. DISABLE_INSTANCE_CHECK_IN=true turns it off.",
                "Somebody who signed up asked for news of security patches and new releases, and will get none: oneuptime.com could not be reached, as the connection was refused.",
                "The daily check-in was not made: oneuptime.com answered 503. DISABLE_INSTANCE_CHECK_IN=true turns it off.",
                "Somebody who signed up asked for news of security patches and new releases, and will get none: oneuptime.com answered 503.",
            ]
        );
        assert!(!lines
            .iter()
            .any(|line| line.contains("Ada") || line.contains("ada@example.com")));
        Ok(())
    }
}
