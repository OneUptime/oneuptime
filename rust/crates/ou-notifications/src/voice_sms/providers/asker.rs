//! Asks a calling or SMS provider over HTTP: its own cloud, or a server a configuration names.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Weak};
use std::time::Duration;

use http::{header, HeaderMap, HeaderName, HeaderValue, Method, StatusCode};
use ou_http_kit::{pinned_client, trusting_only, trusting_process_roots, SsrfPolicy};
use ou_runtime::job_places::WaitsOutside;
use parking_lot::Mutex;
use reqwest::{redirect, Client, ClientBuilder};
use tokio::sync::Semaphore;
use url::{Position, Url};

use crate::messaging_push::WEBHOOK_MAX_RESPONSE_BYTES;
use crate::tries::{Tries, WayOut};
use crate::voice_sms::provider_address::allowed_target;
use crate::voice_sms::{request_error, target_error, TelephonyError};

/// How many requests one account has open at most (Node `DEFAULT_MAX_IN_FLIGHT`): a large
/// incident pages many people at once, and a provider refuses what comes too fast.
const MAX_OPEN_REQUESTS: usize = 10;

/// The places for requests of every account that has one open.
static PLACES: LazyLock<Mutex<HashMap<String, Weak<Semaphore>>>> = LazyLock::new(Mutex::default);

fn places_of(account: &str) -> Arc<Semaphore> {
    let mut accounts = PLACES.lock();
    if let Some(places) = accounts.get(account).and_then(Weak::upgrade) {
        return places;
    }
    accounts.retain(|_, places| places.strong_count() > 0);
    let places = Arc::new(Semaphore::new(MAX_OPEN_REQUESTS));
    accounts.insert(account.to_owned(), Arc::downgrade(&places));
    places
}

/// Whose server a question goes to.
#[derive(Debug, Clone, Copy)]
pub(super) enum Server<'a> {
    /// The provider's own, at an address that is known here.
    Providers,
    /// The one a configuration names, which may only be reached where webhooks may.
    Named {
        /// The certificate authorities it is trusted by, in place of the usual ones.
        ca_pem: Option<&'a str>,
        takes_any_certificate: bool,
    },
}

/// What is asked for, which says when it may be asked a second time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Purpose {
    /// Something that can be asked as often as it takes, such as an access token.
    Answer,
    /// An SMS. One that got no answer is asked again: it may come twice, which is better than
    /// not at all.
    Sms,
    /// A call. It is asked again only when the first was certainly not taken: nobody is to be
    /// called twice.
    Call,
}

pub(super) struct Question<'a> {
    /// The provider, as a failure names it.
    pub(super) provider: &'a str,
    pub(super) purpose: Purpose,
    pub(super) method: Method,
    pub(super) url: Url,
    pub(super) headers: HeaderMap,
    pub(super) body: Option<String>,
    pub(super) server: Server<'a>,
    pub(super) timeout: Duration,
}

pub(super) struct Answer {
    /// Where it was asked.
    pub(super) asked: Url,
    pub(super) status: StatusCode,
    /// The start of it, when it is long or broke off.
    pub(super) text: String,
}

/// How providers are reached.
#[derive(Debug, Clone)]
pub(crate) struct Asker {
    /// Which servers a configuration may name.
    pub(crate) ssrf_policy: SsrfPolicy,
    /// The wait before a second try, when the provider asks for none.
    pub(crate) first_wait: Duration,
    /// In a test, the server that is asked instead of every provider.
    pub(crate) stand_in: Option<Url>,
}

impl Asker {
    pub(crate) fn new(ssrf_policy: SsrfPolicy) -> Self {
        Self {
            ssrf_policy,
            first_wait: WayOut::Sms.tries().first_wait,
            stand_in: None,
        }
    }

    /// Where `url` is asked for: there, or in a test at the same path of the server that stands
    /// in for every provider.
    pub(crate) fn place_of(&self, url: &Url) -> Url {
        let Some(stand_in) = &self.stand_in else {
            return url.clone();
        };
        let mut place = stand_in.clone();
        place.set_path(url.path());
        place.set_query(url.query());
        place
    }

    /// The answer to `question`, whatever its status is. `account` is whose settings it goes out
    /// on: it waits while ten of the same account are open.
    pub(super) async fn ask(
        &self,
        account: &str,
        question: Question<'_>,
    ) -> Result<Answer, TelephonyError> {
        let places = places_of(account);
        let _place = places.acquire().outside().await;
        let asked = question.url;
        let mut headers = question.headers;
        if self.stand_in.is_some() {
            let host = &asked[Position::BeforeHost..Position::AfterPort];
            headers.insert(header::HOST, header_value(question.provider, host)?);
        }
        let url = self.place_of(&asked);
        let client = self
            .client_for(question.provider, question.server, &url)
            .await?
            .redirect(redirect::Policy::none())
            .timeout(question.timeout)
            .build()
            .map_err(|error| request_error(question.provider, error))?;
        let request = || {
            let request = client
                .request(question.method.clone(), url.clone())
                .headers(headers.clone());
            match &question.body {
                Some(body) => request.body(body.clone()),
                None => request,
            }
        };
        let way = if question.purpose == Purpose::Call {
            WayOut::Call
        } else {
            WayOut::Sms
        };
        let tries = Tries {
            first_wait: self.first_wait,
            ..way.tries()
        };
        let needs_whole_answer = question.purpose == Purpose::Answer;
        let answer = tries
            .answer(request, WEBHOOK_MAX_RESPONSE_BYTES, needs_whole_answer)
            .await
            .map_err(|unanswered| request_error(question.provider, unanswered.error))?;
        Ok(Answer {
            asked,
            status: answer.status,
            text: String::from_utf8_lossy(&answer.body).into_owned(),
        })
    }

    async fn client_for(
        &self,
        provider: &str,
        server: Server<'_>,
        url: &Url,
    ) -> Result<ClientBuilder, TelephonyError> {
        let Server::Named {
            ca_pem,
            takes_any_certificate,
        } = server
        else {
            return Ok(trusting_process_roots(Client::builder()));
        };
        let (url, addresses) = allowed_target(&self.ssrf_policy, "Webhook URL", url.as_str())
            .await
            .map_err(|refusal| {
                let words = format!("{provider}: request failed ({refusal}).");
                target_error(&refusal, words)
            })?;
        let mut builder = match ca_pem {
            Some(pem) => trusting_only(Client::builder(), pem.as_bytes()),
            None => trusting_process_roots(Client::builder()),
        };
        if takes_any_certificate {
            builder = builder.danger_accept_invalid_certs(true);
        }
        Ok(pinned_client(builder, &url, addresses))
    }
}

/// `value` as a header's: in Latin-1, as Node sent it, or in UTF-8 when it has other letters.
pub(super) fn header_value(provider: &str, value: &str) -> Result<HeaderValue, TelephonyError> {
    let latin: Option<Vec<u8>> = value.chars().map(|c| u8::try_from(c).ok()).collect();
    HeaderValue::from_bytes(latin.as_deref().unwrap_or(value.as_bytes())).map_err(|_| {
        TelephonyError::Validation(format!(
            "{provider}: request failed (a header cannot be sent as it is written)."
        ))
    })
}

/// A header's value that no log may show.
pub(super) fn credential(provider: &str, value: &str) -> Result<HeaderValue, TelephonyError> {
    let mut value = header_value(provider, value).map_err(|_| {
        TelephonyError::Validation(format!(
            "{provider}: request failed (the credentials cannot be sent as they are written)."
        ))
    })?;
    value.set_sensitive(true);
    Ok(value)
}

/// The headers of a request that sends JSON and is answered in it.
pub(super) fn json_headers(
    provider: &str,
    authorization: Option<&str>,
) -> Result<HeaderMap, TelephonyError> {
    let json = HeaderValue::from_static("application/json");
    let mut headers =
        HeaderMap::from_iter([(header::ACCEPT, json.clone()), (header::CONTENT_TYPE, json)]);
    if let Some(authorization) = authorization {
        headers.insert(header::AUTHORIZATION, credential(provider, authorization)?);
    }
    Ok(headers)
}

/// Headers as a signer wrote them.
pub(super) fn signed_headers(
    provider: &str,
    signed: impl IntoIterator<Item = (String, String)>,
) -> Result<HeaderMap, TelephonyError> {
    signed
        .into_iter()
        .map(|(name, value)| {
            let name = HeaderName::from_bytes(name.as_bytes()).map_err(|_| {
                TelephonyError::Validation(format!("{provider}: \"{name}\" is no header's name."))
            })?;
            Ok((name, credential(provider, &value)?))
        })
        .collect()
}
