//! What became of a message is in its log, and paid for once, also when the database does not
//! take the write just as the provider answers (#19184).

use super::secret_messages::{project, serve};
use super::*;
use crate::notices_on_their_way;
use crate::user_notifications::what_became::TelegramLogEntry;
use ou_db_pg::testing::Outage;
use ou_notifications::voice_sms::SENDING_SMS;
use sqlx::AssertSqlSafe;
use tokio::time::timeout;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// How a message stands in its log: its status, its provider's ID of it, and what it cost.
type Logged = Vec<(String, Option<String>, i32)>;

#[derive(Clone, Copy)]
struct Log {
    table: &'static str,
    /// What it calls the provider's ID of a message, and what the message cost.
    columns: [&'static str; 2],
    /// While the provider is asked. A Telegram message is logged once Telegram has answered.
    before: Option<&'static str>,
    after: (&'static str, &'static str, i32),
}

const LOGS: [Log; 4] = [
    Log {
        table: "SmsLog",
        columns: ["providerMessageId", "smsCostInUSDCents"],
        before: Some("Sending"),
        after: ("Sent", "SM1", 3),
    },
    Log {
        table: "CallLog",
        columns: ["providerCallId", "callCostInUSDCents"],
        before: Some("Calling"),
        after: ("Success", "SM1", 5),
    },
    Log {
        table: "WhatsAppLog",
        columns: ["whatsAppMessageId", "whatsAppCostInUSDCents"],
        before: Some("Queued"),
        after: ("Sent", "wamid.1", 7),
    },
    Log {
        table: "TelegramLog",
        columns: ["telegramMessageId", "telegramCostInUSDCents"],
        before: None,
        after: ("Sent", "7", 11),
    },
];

impl Log {
    /// What it says of the project's messages.
    async fn says(self, pool: &PgPool, project: Uuid) -> Result<Logged, sqlx::Error> {
        let Self { table, columns, .. } = self;
        let [id, cost] = columns;
        let read =
            format!(r#"SELECT "status", "{id}", "{cost}" FROM "{table}" WHERE "projectId" = $1"#);
        let read = sqlx::query_as(AssertSqlSafe(read)).bind(project);
        read.fetch_all(pool).await
    }

    fn said_before(self) -> Logged {
        let said = self.before.map(|status| (status.to_owned(), None, 0));
        said.into_iter().collect()
    }

    fn said_after(self) -> Logged {
        let (status, id, cost) = self.after;
        vec![(status.to_owned(), Some(id.to_owned()), cost)]
    }

    /// Sends one of its messages.
    async fn send(
        self,
        sender: &ChannelDispatcher,
        about: &NotificationAbout,
    ) -> ChannelDeliveryOutcome {
        let (to, text) = ("+15551230001", "Disk full");
        match self.table {
            "SmsLog" => sender.send_sms(to, text, about).await,
            "CallLog" => {
                let message = text.to_owned();
                let steps = [TwimlStep::Say { message }];
                sender.make_call(to, text, &steps, about).await
            }
            "WhatsAppLog" => {
                let (order, vars) = (Vec::new(), HashMap::new());
                sender
                    .send_whatsapp(to, "page", "en", text, &order, &vars, text, about)
                    .await
            }
            _ => sender.send_telegram("12345", text, None, about).await,
        }
    }
}

async fn balance(pool: &PgPool, project: Uuid) -> Result<i32, sqlx::Error> {
    let read = r#"SELECT "smsOrCallCurrentBalanceInUSDCents" FROM "Project" WHERE "_id" = $1"#;
    sqlx::query_scalar(read).bind(project).fetch_one(pool).await
}

#[tokio::test]
async fn it_is_written_and_paid_for_once_the_database_answers_again() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    sqlx::query(
        r#"UPDATE "GlobalConfig" SET
               "metaWhatsAppAccessToken" = 'token', "metaWhatsAppPhoneNumberId" = 'phone',
               "telegramBotToken" = 'token', "telegramBotUsername" = 'acme_bot',
               "twilioAccountSID" = 'AC1', "twilioAuthToken" = 'token',
               "twilioPrimaryPhoneNumber" = '+15550007777'
           WHERE "_id" = $1"#,
    )
    .bind(GLOBAL_CONFIG_ID)
    .execute(&pool)
    .await?;

    // The providers take every message, and the table named here takes no writes from then on.
    let refuses = Arc::new(Mutex::new(""));
    let outage = Arc::new(Mutex::new(None::<Outage>));
    let shared = (pool.clone(), Arc::clone(&refuses), Arc::clone(&outage));
    let providers = Router::new().fallback(move || {
        let (pool, refuses, outage) = shared.clone();
        async move {
            let table = *refuses.lock();
            let begun = Outage::of_writes(&pool, &[table]).await;
            *outage.lock() = begun.ok();
            Json(json!({
                "messages": [{ "id": "wamid.1" }], "ok": true, "result": { "message_id": 7 },
                "sid": "SM1",
            }))
        }
    });
    let address = serve(providers).await?;
    let costs = EnvSource::from_pairs([
        ("SMS_DEFAULT_COST_IN_CENTS", "3"),
        ("CALL_DEFAULT_COST_IN_CENTS_PER_MINUTE", "5"),
        ("WHATSAPP_TEXT_DEFAULT_COST_IN_CENTS", "7"),
        ("TELEGRAM_TEXT_DEFAULT_COST_IN_CENTS", "11"),
    ]);
    // Nobody can report to this server, so what the providers answer is the last that is heard.
    let sender = ChannelDispatcher::new(pool.clone(), None, &costs, true, "")
        .with_twilio_base_url(format!("http://{address}"))
        .with_whatsapp_client(WhatsAppClient::new(format!("http://{address}")))
        .with_telegram_client(TelegramClient::new(format!("http://{address}")));

    for log in LOGS {
        // The log and the charge are one write: neither is made without the other.
        for table in [log.table, "Project"] {
            let which = format!("{} while {table} takes no writes", log.table);
            let its_project = json!({ "smsOrCallCurrentBalanceInUSDCents": 100 });
            let its_project = project(&pool, its_project).await?;
            let about = NotificationAbout {
                project_id: Some(its_project),
                ..NotificationAbout::default()
            };
            *refuses.lock() = table;
            let outcome = log.send(&sender, &about).await;
            assert!(outcome.sent, "{which}: {}", outcome.status_message);
            assert_eq!(
                log.says(&pool, its_project).await?,
                log.said_before(),
                "{which}"
            );
            assert_eq!(balance(&pool, its_project).await?, 100, "{which}");

            let over = outage.lock().take().ok_or("the provider was not asked")?;
            over.end(&pool).await?;
            timeout(Duration::from_secs(30), notices_on_their_way::finish()).await?;
            assert_eq!(
                log.says(&pool, its_project).await?,
                log.said_after(),
                "{which}"
            );
            assert_eq!(
                balance(&pool, its_project).await?,
                100 - log.after.2,
                "{which}"
            );
        }
    }
    Ok(())
}

/// An answer can be lost after the database made the write, which is then made again.
#[tokio::test]
async fn a_message_is_paid_for_once_however_often_its_log_is_written() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = project(&pool, json!({ "smsOrCallCurrentBalanceInUSDCents": 100 })).await?;
    let about = NotificationAbout {
        project_id: Some(project),
        ..NotificationAbout::default()
    };
    let costs = EnvSource::new();
    let sender = ChannelDispatcher::new(pool.clone(), None, &costs, true, "");
    let sms = SmsLogEntry {
        to_number: "+15551230001",
        from_number: None,
        sms_text: "Disk full",
        status: "Sending",
        status_message: SENDING_SMS,
        cost_cents: 0,
        callback_token: None,
        provider_type: Some("Twilio"),
        provider_message_id: None,
        attempts: 1,
    };
    let sms = sender.insert_sms_log(&sms, &about).await?;
    let became = WhatBecame {
        status: "Sent",
        status_message: "Message ID: SM1".to_owned(),
        provider_id: Some("SM1".to_owned()),
        cost_cents: 3,
    };
    let telegram = TelegramLogEntry {
        to_chat_id: "12345".to_owned(),
        from_bot_username: None,
        message_text: "Disk full".to_owned(),
        attempts: 1,
        about,
    };
    let id = Uuid::new_v4();
    for _ in 0..3 {
        MessageLog::Sms.write(&pool, sms, &became).await?;
        telegram.write(&pool, id, project, &became).await?;
    }
    assert_eq!(balance(&pool, project).await?, 100 - 3 - 3);
    let says = vec![("Sent".to_owned(), Some("SM1".to_owned()), 3)];
    for log in [LOGS[0], LOGS[3]] {
        assert_eq!(log.says(&pool, project).await?, says, "{}", log.table);
    }
    Ok(())
}
