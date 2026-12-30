//! Looking up, buying, assigning and releasing the phone numbers of incoming call policies
//! (Node `Notification/API/PhoneNumber.ts`).
//!
//! Everything is done with the account of the project's own configuration: the one the caller
//! names to look numbers up, and the policy's own to change them. There is no other account to
//! fall back to, so a request never reaches a number of another project, nor one of the
//! server's own account, which on OneUptime Cloud every project's numbers would be in.

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use ou_db_pg::{DbError, PgService};
use ou_wire::ExceptionCode;
use serde_json::{json, Map, Value};
use std::future::Future;
use std::sync::Arc;
use uuid::Uuid;

use crate::email_settings::{js_text, js_truthy};
use crate::phone_number_providers::{NumberAccount, NumberProvider, PhoneNumberError};
use crate::policy_phone_numbers::{NumberedPolicy, PolicyNumbers};
use crate::router::answers;
use crate::router::auth::{require_phone_number_caller, PhoneNumberAction, PhoneNumberCaller};
use crate::router::NotificationRouterState;
use crate::voice_sms::{AvailableNumberSearch, CallWebhooks, PurchasedPhoneNumber};

/// How many numbers a search finds at most.
const FOUND_NUMBERS: u32 = 10;

const NO_POSTGRES: &str =
    "This server is not connected to a PostgreSQL database, so it has no phone numbers.";

/// `POST /phone-number/search`: numbers the project can buy.
pub(crate) async fn handle_phone_number_search(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let request_id = answers::request_id(&headers);
    let found = async {
        let action = PhoneNumberAction::LookUp;
        let asked = NumberRequest::new(&state, &headers, Some(&raw), action, &request_id).await?;
        let account = asked.named_account().await?;
        let country_code = asked.required("countryCode")?;
        let (area_code, contains) = (asked.field("areaCode"), asked.field("contains"));
        asked.check_project_exists().await?;
        let numbers = asked
            .provider(&account)?
            .search(&AvailableNumberSearch {
                country_code: &country_code,
                area_code: area_code.as_deref(),
                contains: contains.as_deref(),
                limit: FOUND_NUMBERS,
            })
            .await
            .map_err(|error| asked.not_done(error))?;
        let numbers: Vec<Value> = numbers
            .into_iter()
            .map(|number| {
                let mut found = json!({
                    "phoneNumber": number.phone_number,
                    "friendlyName": number.friendly_name,
                    "country": number.iso_country,
                });
                if let Some(locality) = number.locality {
                    found["locality"] = locality.into();
                }
                if let Some(region) = number.region {
                    found["region"] = region.into();
                }
                found
            })
            .collect();
        Ok(done(&json!({ "availableNumbers": numbers })))
    };
    found.await.unwrap_or_else(|refused| refused)
}

/// `POST /phone-number/list-owned`: the numbers the project's account has already.
pub(crate) async fn handle_phone_number_list_owned(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let request_id = answers::request_id(&headers);
    let owned = async {
        let action = PhoneNumberAction::LookUp;
        let asked = NumberRequest::new(&state, &headers, Some(&raw), action, &request_id).await?;
        let account = asked.named_account().await?;
        asked.check_project_exists().await?;
        let numbers = asked
            .provider(&account)?
            .owned()
            .await
            .map_err(|error| asked.not_done(error))?;
        let numbers: Vec<Value> = numbers
            .into_iter()
            .map(|number| {
                let mut owned = json!({
                    "phoneNumberId": number.sid,
                    "phoneNumber": number.phone_number,
                    "friendlyName": number.friendly_name,
                });
                if let Some(voice_url) = number.voice_url {
                    owned["voiceUrl"] = voice_url.into();
                }
                owned
            })
            .collect();
        Ok(done(&json!({ "ownedNumbers": numbers })))
    };
    owned.await.unwrap_or_else(|refused| refused)
}

/// `POST /phone-number/purchase`: buys a number with the policy's account and attaches it.
pub(crate) async fn handle_phone_number_purchase(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let request_id = answers::request_id(&headers);
    to_its_end(request_id.clone(), async move {
        let action = PhoneNumberAction::Change;
        let asked = NumberRequest::new(&state, &headers, Some(&raw), action, &request_id).await?;
        asked.check_id("incomingCallPolicyId")?;
        let phone_number = asked.required("phoneNumber")?;
        let policy = asked.policy_to_add_to().await?;
        asked.purchase(&policy, &phone_number).await
    })
    .await
}

/// `POST /phone-number/assign-existing`: attaches a number the policy's account has already.
pub(crate) async fn handle_phone_number_assign_existing(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let request_id = answers::request_id(&headers);
    to_its_end(request_id.clone(), async move {
        let action = PhoneNumberAction::Change;
        let asked = NumberRequest::new(&state, &headers, Some(&raw), action, &request_id).await?;
        asked.check_id("incomingCallPolicyId")?;
        let phone_number_id = asked.required("phoneNumberId")?;
        let phone_number = asked.required("phoneNumber")?;
        let policy = asked.policy_to_add_to().await?;
        asked
            .assign_existing(&policy, &phone_number_id, &phone_number)
            .await
    })
    .await
}

/// `DELETE /phone-number/release/{incomingCallPolicyId}`: releases the first number of a policy.
pub(crate) async fn handle_phone_number_release_by_policy(
    State(state): State<Arc<NotificationRouterState>>,
    Path(policy_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    release_one(state, headers, policy_id, None).await
}

/// `DELETE /phone-number/release/{incomingCallPolicyId}/{incomingCallPolicyPhoneNumberId}`:
/// releases that number of a policy.
pub(crate) async fn handle_phone_number_release_by_policy_and_number(
    State(state): State<Arc<NotificationRouterState>>,
    Path((policy_id, number_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    release_one(state, headers, policy_id, Some(number_id)).await
}

async fn release_one(
    state: Arc<NotificationRouterState>,
    headers: HeaderMap,
    policy_id: String,
    number_id: Option<String>,
) -> Response {
    let request_id = answers::request_id(&headers);
    to_its_end(request_id.clone(), async move {
        let action = PhoneNumberAction::Change;
        let asked = NumberRequest::new(&state, &headers, None, action, &request_id).await?;
        asked.release(&policy_id, number_id.as_deref()).await
    })
    .await
}

/// `POST /phone-number/internal/release`, for OneUptime's own services: the router asks for the
/// cluster key.
pub(crate) async fn handle_phone_number_internal_release(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let request_id = answers::request_id(&headers);
    to_its_end(request_id.clone(), async move {
        let body = answers::express_body(&headers, &raw, &request_id)?;
        let account_id = body_field(&body, "projectCallSMSConfigId");
        let provider_id = body_field(&body, "callProviderPhoneNumberId");
        let (Some(account_id), Some(provider_id)) = (account_id, provider_id) else {
            return Err(answers::exception_answer(
                ExceptionCode::BadDataException,
                "projectCallSMSConfigId and callProviderPhoneNumberId are required",
                &request_id,
            ));
        };
        // No configuration has an id that is none.
        if let Some(account_id) = strict_id(&account_id) {
            PolicyNumbers::new(service_of(&state, &request_id)?)
                .release(
                    account_id,
                    &provider_id,
                    state.twilio_api_base_url_override.as_deref(),
                )
                .await
                .map_err(|error| provider_refusal(error, &request_id))?;
        }
        Ok(done(&json!({ "success": true })))
    })
    .await
}

/// Runs what buys, assigns or releases a number to its end, also when whoever asked hangs up
/// meanwhile. The work of a request ends with its connection otherwise, and a number bought by
/// then would be paid for and be in no policy.
async fn to_its_end(
    request_id: String,
    work: impl Future<Output = Result<Response, Response>> + Send + 'static,
) -> Response {
    match ou_runtime::requests::spawn(work).await {
        Ok(answered) => answered.unwrap_or_else(|refused| refused),
        Err(error) => {
            tracing::error!(request_id, %error, "a change of a phone number broke off");
            answers::unexplained_answer(&request_id)
        }
    }
}

fn done(answer: &Value) -> Response {
    (StatusCode::OK, Json(answer)).into_response()
}

fn service_of<'a>(
    state: &'a NotificationRouterState,
    request_id: &str,
) -> Result<&'a PgService, Response> {
    state
        .data_store
        .as_ref()
        .and_then(|store| store.pg_service())
        .map(Arc::as_ref)
        .ok_or_else(|| {
            answers::exception_answer(ExceptionCode::ServerException, NO_POSTGRES, request_id)
        })
}

/// What a request is answered when the provider did not do what it asked.
fn provider_refusal(error: PhoneNumberError, request_id: &str) -> Response {
    match error {
        PhoneNumberError::Refused(reason) => {
            tracing::warn!(request_id, reason, "a phone number request was refused");
            answers::exception_answer(ExceptionCode::BadDataException, &reason, request_id)
        }
        PhoneNumberError::Unexplained(error) => {
            tracing::error!(request_id, error, "a phone number request failed");
            answers::unexplained_answer(request_id)
        }
    }
}

/// The text of a field that has a value, as JavaScript tells one.
fn body_field(body: &Value, name: &str) -> Option<String> {
    body.get(name).filter(|value| js_truthy(value)).map(js_text)
}

/// An id in the one form an id is written in here (`ObjectID.isValidUUID`).
fn strict_id(id: &str) -> Option<Uuid> {
    Uuid::try_parse(id).ok().filter(|_| id.len() == 36)
}

/// A request about phone numbers, past the check of what its caller may do.
struct NumberRequest<'a> {
    state: &'a NotificationRouterState,
    service: &'a PgService,
    caller: PhoneNumberCaller,
    body: Value,
    request_id: &'a str,
}

impl<'a> NumberRequest<'a> {
    async fn new(
        state: &'a NotificationRouterState,
        headers: &HeaderMap,
        raw: Option<&[u8]>,
        action: PhoneNumberAction,
        request_id: &'a str,
    ) -> Result<Self, Response> {
        let body = match raw {
            Some(raw) => answers::express_body(headers, raw, request_id)?,
            None => Value::Object(Map::new()),
        };
        let caller =
            require_phone_number_caller(state, headers, body.as_object(), action, request_id)
                .await?;
        Ok(Self {
            state,
            service: service_of(state, request_id)?,
            caller,
            body,
            request_id,
        })
    }

    /// A refusal the person reads (`throw new BadDataException`).
    fn refuse(&self, reason: &str) -> Response {
        answers::exception_answer(ExceptionCode::BadDataException, reason, self.request_id)
    }

    fn failed(&self, error: &DbError) -> Response {
        answers::db_error_answer(error, self.request_id)
    }

    fn not_done(&self, error: PhoneNumberError) -> Response {
        provider_refusal(error, self.request_id)
    }

    fn field(&self, name: &str) -> Option<String> {
        body_field(&self.body, name)
    }

    fn required(&self, name: &str) -> Result<String, Response> {
        self.field(name)
            .ok_or_else(|| self.refuse(&format!("{name} is required")))
    }

    /// Refuses a field that has a value which is no id.
    fn check_id(&self, name: &str) -> Result<(), Response> {
        match self.field(name) {
            Some(id) if strict_id(&id).is_none() => {
                Err(self.refuse(&format!("{name} is not valid")))
            }
            _ => Ok(()),
        }
    }

    fn numbers(&self) -> PolicyNumbers<'a> {
        PolicyNumbers::new(self.service)
    }

    async fn check_project_exists(&self) -> Result<(), Response> {
        match self.numbers().project_exists(self.caller.project_id).await {
            Ok(true) => Ok(()),
            Ok(false) => Err(self.refuse("Project not found")),
            Err(error) => Err(self.failed(&error)),
        }
    }

    /// The configuration `id`, which has to be of the caller's project.
    async fn account(&self, id: Option<Uuid>) -> Result<NumberAccount, Response> {
        let account = match id {
            Some(id) => NumberAccount::read(self.service, id)
                .await
                .map_err(|error| self.failed(&error))?,
            None => None,
        };
        account
            .filter(|account| account.project_id() == Some(self.caller.project_id))
            .ok_or_else(|| self.refuse("Project Call/SMS Config not found for this project"))
    }

    /// The configuration the request names to look numbers up with.
    async fn named_account(&self) -> Result<NumberAccount, Response> {
        let id = self.field("projectCallSMSConfigId").ok_or_else(|| {
            self.refuse("projectCallSMSConfigId is required. Please configure a project-level Twilio configuration.")
        })?;
        self.account(strict_id(&id)).await
    }

    fn provider(&self, account: &NumberAccount) -> Result<NumberProvider, Response> {
        NumberProvider::of(account, self.state.twilio_api_base_url_override.as_deref())
            .map_err(|error| self.not_done(error))?
            .ok_or_else(|| self.refuse("Project Call/SMS Config not found"))
    }

    /// What answers the calls of every number: a call names the number it is to, and so the
    /// policy.
    fn webhooks(&self) -> CallWebhooks {
        let base = self.state.twilio_public_base_url.trim_end_matches('/');
        CallWebhooks {
            voice: format!("{base}/notification/incoming-call/voice"),
            ended: format!("{base}/notification/incoming-call/ended"),
        }
    }

    /// The policy `id` of the caller's project, which they may edit: a role in the project
    /// alone does not say so, its labels and its owners do.
    async fn policy_to_change(&self, id: Uuid) -> Result<NumberedPolicy, Response> {
        let policy = self
            .numbers()
            .policy(id)
            .await
            .map_err(|error| self.failed(&error))?
            .ok_or_else(|| self.refuse("Incoming Call Policy not found"))?;
        if policy.project_id != Some(self.caller.project_id) {
            return Err(self.refuse("Incoming Call Policy does not belong to this project"));
        }
        let may_edit = self
            .numbers()
            .may_be_edited(&policy, &self.caller.props)
            .await
            .map_err(|error| self.failed(&error))?;
        if !may_edit {
            return Err(answers::exception_answer(
                ExceptionCode::NotAuthorizedException,
                "You do not have permission to edit this incoming call policy.",
                self.request_id,
            ));
        }
        Ok(policy)
    }

    /// The policy the request names to add a number to.
    async fn policy_to_add_to(&self) -> Result<NumberedPolicy, Response> {
        let id = self.required("incomingCallPolicyId")?;
        self.check_project_exists().await?;
        match strict_id(&id) {
            Some(id) => self.policy_to_change(id).await,
            None => Err(self.refuse("incomingCallPolicyId is not valid")),
        }
    }

    /// The account a policy's next number is of, once the policy's first number is sure to be
    /// kept beside it.
    async fn account_to_add_with(
        &self,
        policy: &NumberedPolicy,
    ) -> Result<(Uuid, NumberAccount), Response> {
        let id = policy.account_id.ok_or_else(|| {
            self.refuse("This policy does not have a project Twilio configuration. Please configure one first.")
        })?;
        let account = self.account(Some(id)).await?;
        self.numbers()
            .keep_first_number(policy)
            .await
            .map_err(|error| self.failed(&error))?;
        Ok((id, account))
    }

    async fn purchase(
        &self,
        policy: &NumberedPolicy,
        phone_number: &str,
    ) -> Result<Response, Response> {
        let (account_id, account) = self.account_to_add_with(policy).await?;
        self.numbers()
            .check_can_be_attached(phone_number, account_id, None)
            .await
            .map_err(|error| self.failed(&error))?;
        let provider = self.provider(&account)?;
        let bought = provider
            .purchase(phone_number, &self.webhooks())
            .await
            .map_err(|error| self.not_done(error))?;
        match self.attach(policy, account_id, &bought).await {
            Ok(number_id) => Ok(attached(&bought, &number_id)),
            Err(error) => {
                tracing::error!(
                    policy_id = %policy.id,
                    %error,
                    "a phone number that was bought could not be attached, so it is released again"
                );
                provider.give_back(&bought).await;
                Err(self.failed(&error))
            }
        }
    }

    async fn assign_existing(
        &self,
        policy: &NumberedPolicy,
        phone_number_id: &str,
        phone_number: &str,
    ) -> Result<Response, Response> {
        let (account_id, account) = self.account_to_add_with(policy).await?;
        // Asked before the provider is told where the number's calls go, so that one a policy
        // has already goes on reaching it.
        self.numbers()
            .check_can_be_attached(phone_number, account_id, Some(phone_number_id))
            .await
            .map_err(|error| self.failed(&error))?;
        let assigned = self
            .provider(&account)?
            .assign(phone_number_id, &self.webhooks())
            .await
            .map_err(|error| self.not_done(error))?;
        let number_id = self
            .attach(policy, account_id, &assigned)
            .await
            .map_err(|error| self.failed(&error))?;
        Ok(attached(&assigned, &number_id))
    }

    /// Attaches a number as the provider names it, which may differ from what was asked for.
    async fn attach(
        &self,
        policy: &NumberedPolicy,
        account_id: Uuid,
        number: &PurchasedPhoneNumber,
    ) -> Result<String, DbError> {
        let numbers = self.numbers();
        numbers
            .check_can_be_attached(&number.phone_number, account_id, Some(&number.sid))
            .await?;
        let written_by = self.caller.props.on_behalf_of();
        numbers
            .attach(policy, account_id, number, &written_by)
            .await
    }

    async fn release(
        &self,
        policy_id: &str,
        number_id: Option<&str>,
    ) -> Result<Response, Response> {
        let policy_id =
            strict_id(policy_id).ok_or_else(|| self.refuse("incomingCallPolicyId is not valid"))?;
        let number_id = number_id
            .map(|id| {
                strict_id(id)
                    .ok_or_else(|| self.refuse("incomingCallPolicyPhoneNumberId is not valid"))
            })
            .transpose()?;
        let policy = self.policy_to_change(policy_id).await?;
        let mut numbers = self
            .numbers()
            .of_policy(&policy)
            .await
            .map_err(|error| self.failed(&error))?
            .into_iter();
        let number = match (number_id, &policy.provider_id) {
            (Some(id), _) => Some(numbers.find(|number| number.id == id).ok_or_else(|| {
                self.refuse("Incoming Call Policy phone number not found for this policy")
            })?),
            // The number the policy's own columns hold. When none of its numbers is that one,
            // the columns' number itself is released, and none of the others.
            (None, Some(provider_id)) => numbers.find(|number| {
                number.provider_id.as_ref() == Some(provider_id)
                    && (policy.account_id.is_none() || number.account_id == policy.account_id)
            }),
            (None, None) => numbers.next(),
        };
        let (provider_id, account_id) = match &number {
            Some(number) => (&number.provider_id, number.account_id),
            None => (&policy.provider_id, policy.account_id),
        };
        let provider_id = provider_id
            .as_deref()
            .ok_or_else(|| self.refuse("This policy does not have a phone number"))?;
        let account_id = account_id.ok_or_else(|| {
            self.refuse("This phone number does not have a project Twilio configuration.")
        })?;
        let account = self.account(Some(account_id)).await?;
        self.provider(&account)?
            .release(provider_id)
            .await
            .map_err(|error| self.not_done(error))?;
        let written_by = self.caller.props.on_behalf_of();
        let released = match &number {
            Some(number) => self.numbers().detach(number.id, &written_by).await,
            None => {
                self.numbers()
                    .settle_first_number(policy.id, &written_by)
                    .await
            }
        };
        released.map_err(|error| self.failed(&error))?;
        let mut answer = json!({ "success": true });
        if let Some(number) = number {
            answer["incomingCallPolicyPhoneNumberId"] = number.id.to_string().into();
        }
        Ok(done(&answer))
    }
}

/// What adding a number to a policy is answered.
fn attached(number: &PurchasedPhoneNumber, number_id: &str) -> Response {
    done(&json!({
        "success": true,
        "phoneNumberId": number.sid,
        "phoneNumber": number.phone_number,
        "incomingCallPolicyPhoneNumberId": number_id,
    }))
}
