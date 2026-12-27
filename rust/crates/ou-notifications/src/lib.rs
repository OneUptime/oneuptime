//! OneUptime Notification Delivery Engine, Channel Transports, Rules, and Routers (`ou-notifications`).

pub mod account_mailer;
pub mod another_try;
pub mod aws_credential_process;
pub mod aws_credentials;
pub mod aws_role_checks;
pub mod aws_shared_config;
pub mod aws_sign_in;
pub mod aws_sts;
pub mod blocked_projects;
pub mod chat_ai;
pub mod chat_answers;
mod chat_commands;
mod chat_create;
mod chat_home;
mod chat_incident;
pub mod chat_members;
mod chat_message_markdown;
mod chat_on_call_now;
mod chat_open_records;
mod chat_pages;
pub mod chat_project;
mod chat_reaction_notes;
mod chat_reader;
mod chat_record_forms;
pub mod chat_record_moves;
mod chat_shared_names;
pub mod connect_requests;
pub mod credentials_checks;
pub mod custom_channel;
pub mod delivery_health;
pub mod delivery_reports;
pub mod email;
pub mod email_address;
pub mod email_address_list;
pub mod email_color;
pub mod email_events;
pub mod email_log;
pub mod email_logos;
pub mod email_mime;
pub mod email_preheader;
pub mod email_providers;
pub mod email_senders;
pub mod email_service;
pub mod email_settings;
pub mod email_store;
pub mod email_templates;
pub mod email_words;
pub mod emails_to_all_users;
pub mod handlebars;
pub(crate) mod installation_brand;
pub mod matrix_markdown;
pub mod mattermost_record_forms;
pub mod mattermost_text;
pub mod messaging_push;
pub mod microsoft_teams_reaction_notes;
pub mod missed_calls;
pub mod model_hooks;
#[cfg(any(test, feature = "testkit"))]
pub mod mqtt_broker;
mod no_answer;
pub mod notification_records;
pub mod on_call_answers;
pub mod on_call_duty;
pub mod on_call_pages;
pub mod operator_slack;
pub mod owed_emails;
pub mod paging_methods;
mod phone_number_providers;
pub mod playbook_approval;
mod policy_phone_numbers;
pub mod project_messaging;
pub mod project_notices;
mod project_sender_notice;
pub mod project_sending;
pub mod project_telephony;
#[cfg(any(test, feature = "testkit"))]
pub mod provider_webhooks;
pub mod public_note_approval;
pub mod push_receipts;
pub mod push_support;
pub mod push_switch;
pub(crate) mod record_channels;
pub use record_channels::notification_text::notification_line;
pub use record_channels::record::ComingRecord;
pub use record_channels::rule_test::{test_rule, RuleTestError};
pub mod remediation_approval;
pub mod rollup_category;
pub mod router;
pub mod rules;
#[cfg(any(test, feature = "testkit"))]
pub mod saved_telephony;
pub mod secret_messages;
pub mod sending_entry;
pub mod sending_health;
pub mod sending_settings;
pub mod server_aws_identity;
mod server_delivery_reports;
pub mod server_mail;
pub mod server_test_sends;
pub mod setup_findings;
pub mod slack;
pub mod slack_home;
pub mod slack_reaction_notes;
pub mod smpp_encoding;
pub mod smpp_session;
pub mod smpp_snpp;
pub mod sms_or_call_auto_recharge;
pub mod smtp_egress;
pub mod subscriber_messages;
pub mod team_invitation_email;
pub mod teams;
pub mod teams_message_markdown;
pub mod telegram_polling;
pub mod telegram_updates;
pub mod telephony_config;
#[cfg(any(test, feature = "testkit"))]
pub mod test_mail;
pub mod tries;
pub mod twilio_errors;
pub mod twilio_numbers;
pub mod tzif;
pub mod video_calls;
pub mod voice_sms;
pub mod webhook_address;
pub mod webhook_target;
pub mod whatsapp_setup;
pub mod whatsapp_store;
pub mod whatsapp_templates;
pub(crate) mod white_label_gate;
pub mod whose_failure;
pub mod workflow_approval;
pub mod workspace_app_health;
pub mod workspace_app_outcomes;
pub mod workspace_app_recorder;
pub mod workspace_ask_to_connect;
pub mod workspace_bot_posts;
pub mod workspace_broken_state;
pub mod workspace_channel_links;
pub mod workspace_channel_members;
pub mod workspace_channel_posts;
pub mod workspace_connection;
pub mod workspace_message_time;
pub mod workspace_messaging;
pub mod workspace_people;
pub mod workspace_post_refusal;
pub mod workspace_posted_messages;
pub mod workspace_refusal;
mod workspace_summary_hooks;
pub mod workspace_summary_setup;
pub mod workspace_user_groups;

pub use account_mailer::NotificationAccountMailer;
pub use email::{
    build_mime_message, format_mailbox, send_broadcast_email, send_even_without_images,
    send_even_without_images_linking, sign_aws_sigv4, sign_aws_sigv4_with_headers,
    verify_amazon_sns_event, verify_mailgun_event, verify_postmark_event, verify_resend_event,
    verify_sendgrid_event, AmazonSesTransport, BroadcastEmailSummary, EmailError,
    EmailEventVerification, EmailFileAttachment, EmailMessage, EmailSendResult, HttpMailApi,
    InlineImageRefusal, MailTransport, MailgunTransport, MicrosoftGraphTransport,
    PostmarkTransport, ResendTransport, SendGridTransport, SmtpAuth, SmtpOAuthConfig,
    SmtpOAuthGrant, SmtpOAuthService, SmtpRetries, SmtpTlsMode, SmtpTransport,
};
pub use installation_brand::{installation_brand, set_installation_brand, InstallationBrand};
pub use messaging_push::{
    build_expo_message_json, build_vapid_authorization, can_transition_whatsapp_status,
    encrypt_rfc8291_aes128gcm, is_allowed_web_push_endpoint, is_valid_discord_webhook_url,
    is_valid_telegram_secret_token, parse_unified_push_subscription, scrub_expo_push_tokens,
    scrub_telegram_bot_token, send_discord_webhook, send_signed_webhook, send_unified_push,
    send_web_push, verify_whatsapp_signature, whatsapp_unknown_id_http_status, ExpoPlatform,
    ExpoPushClient, ExpoPushReceipt, ExpoPushTarget, ExpoPushTicket, MessagingError,
    PushDeliveryLevel, PushEndpointOutcome, SignedWebhookDelivery, TelegramClient, TelegramMessage,
    UnifiedPushDeviceKeys, UnifiedPushSubscription, WhatsAppClient, WhatsAppDeliveryStatus,
    WhatsAppSendOnItsWay, WhatsAppSending, WhatsAppSendsOnTheirWay,
    WHATSAPP_AUTHENTICATION_TEMPLATES,
};
pub use no_answer::WhyNoAnswer;
pub use ou_auth::user_notification_rule_defaults;
pub use record_channels::log::{log_button_press, PressedAt};
pub use router::{
    notification_router, project_call_sms_config_to_alternative_config, server_notification_router,
    AltProviderCallbackSecrets, AuthResolverSessions, EmailEventSecrets, NotificationRouterState,
    RequestSession, RequestSessions, SinchVoiceAppSecret, WorkspaceAuthTokenRecord,
};
pub use rules::{
    choose_fallback_methods, does_condition_match, does_condition_value_match,
    evaluate_merged_page_standing, find_cover_page, get_due_repeat_number, get_due_rule_execution,
    get_first_owed_rule_execution, get_on_call_page_cover_name,
    get_on_call_page_merge_taken_over_message, get_on_call_page_merged_line, get_repeat_claim_key,
    get_repeat_every_minutes, get_rule_execution_due_after_minutes, is_critical_push_notification,
    is_method_eligible_for_delivery, is_on_call_page_a_cover, is_on_call_page_mergeable,
    is_opted_out, is_repeat_every_minutes, is_rule_fully_executed, take_over_merged_page,
    validate_membership_and_method_owner, validate_repeat_for_channel, ConditionField,
    ConditionType, ConditionValue, DailyRestrictionWindow, DayOfWeek, FallbackChannelPolicy,
    FilterMatchMode, NotificationChannel, OnCallMergedPageReading, OnCallMergedPageStanding,
    OnCallPageCover, OnCallPageCoverKind, OnCallPageCoverName, OnCallRuleClaimInFlight,
    OnCallRuleClaimSettlement, OnCallRuleClaimStore, OnCallRunDescriptor, PlannedUserDelivery,
    PlannedWorkspaceAction, PolicyRunStatus, PushNotificationLevel, RestrictionTimes,
    RestrictionTimesJson, RestrictionType, RuleCondition, RuleError, UserNotificationEventType,
    UserNotificationMethod, UserNotificationRule, UserNotificationRuleEngine,
    UserNotificationTickInput, UserOnCallPageRecord, UserOnCallPageStatus,
    UserRuleEvaluationPolicy, WeeklyRestrictionWindow, WorkspaceEventContext, WorkspaceEventKind,
    WorkspaceNotificationRule, WorkspaceNotificationRuleEngine, WorkspacePlatform,
    WorkspaceResourceType,
};
pub use slack::{
    build_slack_blocks, is_valid_slack_incoming_webhook_url, is_valid_slack_upload_url,
    markdown_to_slack_mrkdwn, sanitize_slack_channel_name, slack_image_block, BuiltSlackBlocks,
    SlackBlockInput, SlackButton, SlackChannelInfo, SlackClient, SlackError, SlackPostResult,
    SlackUploadOutcome,
};
pub use teams::{
    build_adaptive_card_v15, build_incoming_webhook_message_card,
    build_incoming_webhook_message_card_from_markdown, is_valid_teams_incoming_webhook_url,
    validate_graph_next_link, BotFrameworkTokenVerifier, BotJwkKey, MicrosoftTeamsClient,
    MicrosoftTeamsCloud, MicrosoftTeamsCloudHosts, MicrosoftTeamsServiceUrl, TeamsActivityResult,
    TeamsCardButton, TeamsError, VerifiedBotClaims,
};
pub use voice_sms::{
    build_azure_acs_recognize_payload, build_call_and_sms_gateway_payload,
    build_first_spoken_twiml, build_plivo_voice_xml, build_plivo_voice_xml_with_steps,
    build_polly_ssml, build_sinch_ace_dtmf_svaml, build_speech_attempts, build_telnyx_texml,
    build_telnyx_texml_with_gather, build_twiml_for_call, build_twiml_for_call_with_speech,
    compute_twilio_signature, get_call_voice, get_call_voice_for_language,
    get_record_number_speech, get_speech_parts, get_spoken_call_voice, is_ssml_voice,
    is_twilio_twiml_or_voice_error, mask_twilio_account_sid, render_speech_as_text,
    render_speech_as_twiml_ssml, resolve_polly_voice_id, rewrite_twilio_public_path,
    sign_sinch_voice_request, sign_sip_voice_gateway_payload, sign_vonage_jwt, strip_leading_plus,
    to_spoken_text, verify_gateway_status_callback, verify_plivo_v3_signature,
    verify_sip_voice_gateway_signature, verify_twilio_webhook_signature,
    with_twilio_callback_retry_fragment, write_code_for_call, AlternativeCallGather,
    AlternativeProviderConfig, AlternativeTelephonyDispatcher, AvailablePhoneNumber,
    CallAndSmsGatewayClient, CallAndSmsGatewayEvent, CallSpeechOptions, CallVoiceGender,
    CallVoiceProvider, CatalogCallVoice, GatewayActionLinks, GatewayInLanguage,
    GatewayPayloadInput, GatewaySendOutcome, ProviderDispatchResult, PurchasedPhoneNumber,
    SpeechPart, TelephonyError, TelephonyProviderKind, TwilioClient, TwimlStep,
    CALL_CODE_CHARACTER_SEPARATOR, CALL_CODE_PAUSE, CALL_LANGUAGE_VOICES, CALL_VOICES,
    ONEUPTIME_SPOKEN_NAME,
};
#[cfg(any(test, feature = "testkit"))]
pub use whatsapp_store::InMemoryWhatsAppStatusStore;
pub use whatsapp_store::{
    build_whatsapp_status_message, parse_whatsapp_db_status, whatsapp_status_db_value,
    PgWhatsAppStatusStore, WhatsAppSentRecord, WhatsAppStatusMoved, WhatsAppStatusStore,
    WhatsAppStatusStoreError, WhatsAppStatusTransition,
};
pub use white_label_gate::set_white_label_gate;
