//! What is written down of a message that goes out under the installation's own name (#17314).

use axum::routing::any;
use ou_notifications::saved_telephony::save_server_telephony;
use ou_notifications::{set_installation_brand, InstallationBrand};

use super::secret_messages::{project, serve};
use super::*;

/// The project reads in its logs what was sent, and pays for the text message that went out.
#[tokio::test]
async fn a_message_is_logged_and_paid_for_as_it_was_sent() -> Result<(), Box<dyn std::error::Error>>
{
    let (_database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    // It takes everything, as Twilio and as Expo.
    let takes = json!({ "sid": "message-1", "data": [{ "status": "ok", "id": "ticket-1" }] });
    let stand_in = Router::new().fallback(any(move || async move { Json(takes) }));
    let address = format!("http://{}", serve(stand_in).await?);
    let account = json!({
        "twilioAccountSID": "AC1", "twilioAuthToken": "token-1",
        "twilioPrimaryPhoneNumber": "+15550001111",
    });
    save_server_telephony(&pool, &account).await?;
    let env = EnvSource::from_pairs([("SMS_DEFAULT_COST_IN_CENTS", "5")]);
    let expo = ExpoPushClient::new(
        format!("{address}/send"),
        format!("{address}/receipts"),
        None,
    );
    let dispatcher = ChannelDispatcher::new(pool.clone(), None, &env, true, "https://ou.test")
        .with_twilio_base_url(&address)
        .with_expo_push_client(expo)
        .with_ssrf_policy(local_ssrf_policy());

    // One message under OneUptime's name, two under a longer one.
    let text = format!("OneUptime: {}", "a".repeat(149));
    for (name, cost) in [("OneUptime", 5), ("Acme Operations", 10)] {
        set_installation_brand(Arc::new(move || InstallationBrand {
            product_name: Some(name.to_owned()),
            ..InstallationBrand::default()
        }));
        let with = json!({ "smsOrCallCurrentBalanceInUSDCents": 5_000 });
        let project = project(&pool, with).await?;
        let about = NotificationAbout {
            project_id: Some(project),
            ..NotificationAbout::default()
        };
        let sms = dispatcher.send_sms("+15552223333", &text, &about).await;
        assert!(sms.sent, "{name}: {}", sms.status_message);
        let push = ExpoPushTarget {
            to: "ExponentPushToken[phone]".to_owned(),
            title: "Turn off in OneUptime".to_owned(),
            body: "OneUptime sees it".to_owned(),
            url: None,
            level: PushDeliveryLevel::Standard,
            sound_name: None,
            volume: None,
            platform: ou_notifications::messaging_push::ExpoPlatform::Ios,
            category_id: None,
            data: std::collections::BTreeMap::new(),
        };
        let push = dispatcher.send_push(push, Some("ios"), None, &about).await;
        assert!(push.sent, "{name}: {}", push.status_message);
        let words = "This is OneUptime.";
        let steps = [TwimlStep::Say {
            message: words.to_owned(),
        }];
        let call = dispatcher
            .make_call("+15552223333", words, &steps, &about)
            .await;
        assert!(call.sent, "{name}: {}", call.status_message);

        let logged: (String, i32, String, String, String) = sqlx::query_as(
            r#"SELECT sms."smsText", sms."smsCostInUSDCents", push."title", push."body",
                 call."callData" ->> 'message'
               FROM "SmsLog" sms
               JOIN "PushNotificationLog" push ON push."projectId" = sms."projectId"
               JOIN "CallLog" call ON call."projectId" = sms."projectId"
               WHERE sms."projectId" = $1"#,
        )
        .bind(project)
        .fetch_one(&pool)
        .await?;
        let as_sent = (
            text.replace("OneUptime", name),
            cost,
            format!("Turn off in {name}"),
            format!("{name} sees it"),
            format!("This is {name}."),
        );
        assert_eq!(logged, as_sent);
    }
    Ok(())
}
