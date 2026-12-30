# Notification Logs

Notification logs list every message OneUptime sent for your project, one tab per channel, and what became of each: whether it went out, whether it arrived, and if not, why. Open them under **Project Settings → Notifications → Notification Logs**, or under **Notification Logs** on an incident, an alert, a maintenance event, a status page or an on-call policy, for what was sent about it. In a page's message, `[link]` stands in place of the links that acknowledge and escalate it, which are only for the person it was sent to.

:::cards
- [How to read a status](#how-to-read-a-status): Its colour says where the message is, and pointing at it says what it means.
- [SMS](#sms): Sending, then Sent, then Delivered, as the carrier reports it.
- [Calls](#calls): Calling, then how the call ended.
- [WhatsApp and Telegram](#whatsapp-and-telegram): What each app reports after it takes a message.
- [Email, push, webhooks and workspaces](#email-push-webhooks-and-workspaces): Success, or Error and why, and whether an email bounced.
- [When an SMS stays Sent](#when-an-sms-stays-sent): Carriers that never report back, and reports that never arrive.
:::

## How to read a status

Each status is a pill whose colour says where the message is:

| Colour | Where the message is |
| --- | --- |
| Grey | Handed over, or held for a summary, and nothing has come back yet, such as **Sending**. |
| Blue | The provider has it, and has yet to say how it ended, such as an SMS's **Sent** or a call's **Calling**. |
| Green | It reached them, such as **Delivered**, or this is the last status it will have. |
| Yellow | It reached the phone and nobody answered, such as **Missed call**, it went with a warning, or it was held and then not needed. |
| Red | It did not reach them, such as **Undelivered**, **Failed**, **Error** or **Low Balance**. |

Point at a status, tap it, or move to it with the Tab key, and it says what it means and what comes next. **View Status Message**, in the row's menu, shows what the provider said, such as the message's ID or why it failed. Each tab's **Status** filter lists every status the tab can show, in the order a message moves through them. The SMS, call, WhatsApp, Telegram and webhook tabs can also show an **Attempts** column: how many tries it took to hand the message over. A try that never reached the provider, because its name did not resolve or it refused the connection, is made again a second or two later. A try that may have reached it is never made again, so no message is sent twice.

**Who Was Told**, on an incident's or an alert's overview, a test page's result and your **On-Call Logs** show each message's status the same way, in the same colours: a call that is still ringing reads **Calling** there too, never **Sent**, an SMS its carrier delivered reads **Delivered**, and a WhatsApp message that was opened reads **Read**. Under a message that failed or was not answered, Who Was Told and a test page's result say why in your language: what its error code means and what to do, with the code linked to Twilio's page, or how the call ended.

## SMS

```mermaid title="An SMS's statuses, from OneUptime to the phone"
flowchart TB
    sending["Sending:<br/>on its way<br/>to the carrier"] --> sent["Sent:<br/>the carrier has it"]
    sent --> delivered["Delivered:<br/>it reached the phone"]
    sent --> undelivered["Undelivered:<br/>the carrier could<br/>not deliver it"]
    sending --> failed["Failed:<br/>it could not<br/>be sent"]
```

| Status | What it means |
| --- | --- |
| **Sending** | OneUptime handed the SMS to Twilio, which is passing it to the carrier. |
| **Sent** | The carrier accepted the SMS. It moves to **Delivered** or **Undelivered** once the carrier reports back. |
| **Delivered** | The carrier confirmed the SMS reached the phone. This is the last status of an SMS that arrived. |
| **Undelivered** | The carrier could not deliver it. **Error Code** says why, and what the code means. |
| **Failed** | Twilio could not send it. **Error Code** says why. |
| **Error** | It was not sent, for example because SMS are off for the project, or Twilio refused the number. **View Status Message** says why. |
| **Low Balance** | It was not sent: the project's balance was too low to pay for it. |
| **Success** | It was sent before OneUptime tracked delivery, and Twilio accepted it. |
| **Held** | The person had reached the project's [limit](/docs/on-call/policies#limit-sms-messages-and-calls-in-an-alert-storm), so it was not sent on its own. One summary goes out in place of all that are held: **View Status Message** says when. |
| **Sent in Summary** | It was held, and one summary told the person of all that were. **View Status Message** says when. |
| **Skipped** | It was held, and no summary had to tell of it: nobody needed it any more, or the page itself went out instead. |

An SMS that the server's own SMS and call gateway took stays **Sent**, in green: the gateway does not report delivery, so that is its last status.

Twilio reports each change to OneUptime as it happens, signed with the auth token of the account the SMS went out on, and OneUptime refuses any report that is not Twilio's. For that, Twilio must be able to reach your server: see [Twilio Integration](/docs/self-hosted/twilio-integration).

### Error codes

Each code under **Error Code** opens Twilio's page for it, which lists what can cause it. Under the codes an SMS most often fails with, the log says in one line what they mean, and Who Was Told and a test page's result say what to do too:

| Code | What it means | What to do |
| --- | --- | --- |
| `20003` | Twilio did not accept the account's credentials. | Check the Account SID and Auth Token of the Twilio account it went out on. |
| `21211` | The number is not a valid phone number. | Check the number, with its country code, in their notification methods. |
| `21408` | The Twilio account is not allowed to send SMS to this country. | Allow SMS to this country in the Twilio account's geographic permissions. |
| `21606` | The sending number cannot send SMS for this Twilio account. | Send from a number of the Twilio account that can send SMS. |
| `21608` | A trial Twilio account can send only to numbers verified in it. | Verify the number in the Twilio account, or upgrade the account. |
| `21610` | The recipient replied STOP, so Twilio no longer sends them SMS from this number. | They can reply START to the sending number to get SMS from it again. |
| `21612` | The sending number cannot reach this number. | Send from a number that can reach this one, such as one of its own country. |
| `21614` | The number is not a mobile number, for example a landline. | Use a mobile number for SMS, or reach them by phone call. |
| `30001` | Too many SMS were sent at once, and Twilio's queue overflowed. | Try again shortly, or send fewer SMS at a time. |
| `30002` | The Twilio account was suspended before the SMS went out. | Ask Twilio to restore the account. |
| `30003` | The phone is off or out of reach. | Reach them another way, or try again once the phone is back on. |
| `30004` | The number is blocked from receiving the SMS. | Ask them to unblock the sending number, or reach them another way. |
| `30005` | The number is unknown and may no longer exist. | Check the number in their notification methods. |
| `30006` | The number cannot receive SMS, for example a landline. | Use a mobile number for SMS, or reach them by phone call. |
| `30007` | Twilio or the carrier filtered the SMS as spam. | Register the sending number with Twilio for the country it sends to, so carriers trust it. |
| `30008` | The carrier could not deliver the SMS and did not say why. | Try again. If it keeps failing, contact Twilio's support. |
| `30032` | The toll-free sending number is not verified yet. | Verify the toll-free number in the Twilio Console. |
| `30034` | The sending number is not registered for A2P 10DLC, which US carriers require. | Register the sending number for A2P 10DLC in the Twilio Console. |

A code that is not Twilio's, such as the HTTP status your SMS and call gateway answered, is shown as it is.

## Calls

| Status | What it means |
| --- | --- |
| **Calling** | The provider placed the call. It changes once the provider says how the call ended. |
| **Success** | The call was answered, and **View Status Message** says how long it lasted. A call that the server's own SMS and call gateway took is **Success** once the gateway accepts it, unless the gateway reports how calls end. |
| **Missed call** | The call rang out: nobody answered. |
| **Busy** | The line was busy, or the call was declined. |
| **Voicemail** | Voicemail answered an on-call call. **View Status Message** says whether a message was left. |
| **Error** | The call could not be made or connected. |
| **Low Balance** | It was not made: the project's balance was too low to pay for it. |
| **Held** | The person had reached the project's [limit](/docs/on-call/policies#limit-sms-messages-and-calls-in-an-alert-storm), so the call was not made on its own. One summary goes out in place of all that are held: **View Status Message** says when. |
| **Sent in Summary** | It was held, and one summary told the person of all that were. **View Status Message** says when. |
| **Skipped** | It was held, and no summary had to tell of it: nobody needed it any more, or the page itself went out instead. |

## WhatsApp and Telegram

A WhatsApp message is **Queued** while OneUptime hands it over, **Sent** once WhatsApp accepts it, **Delivered** once it reaches the phone, and **Read** once it is opened, if the person shares read receipts. **Failed** is a message WhatsApp could not deliver, and **Warning** one it sent with a warning: **View Status Message** says what WhatsApp reported. **Error** and **Low Balance** mean it was not sent, as for an SMS.

Telegram reports nothing after it takes a message, so a Telegram message's **Sent** is green: Telegram posted it in the chat, and that is its last status.

## Email, push, webhooks and workspaces

These tabs say **Success** or **Error**, and an email can say more, as below. **Success** means the mail server accepted the email, the push service accepted the notification, the webhook's address answered that it took the request, or the workspace did what was asked, and a push notification changes to **Error** if the push service reports later that it was not delivered.

Where the server reads its mail service's bounces and spam complaints (see [Read bounces and spam complaints](/docs/emails/email-providers#read-bounces-and-spam-complaints)), an email sent through the server's own settings moves on from **Success**: to **Delivered** once the recipient's mail server takes it, to **Bounced** if that server refused it for good, or to **Marked as Spam** if the recipient marked it so. An email that the mail service did not send, or stopped trying to deliver, moves on to **Error**. Elsewhere, and for an email sent through your project's own mail server, **Success** is its last status.

**View Status Message** says why a message is **Error** or **Bounced**, as **Reason** does on the **Workspace** tab.

## When an SMS stays Sent

**Sent** means the carrier has the SMS and has not reported back yet. Most carriers report within seconds or minutes, but some never do: Twilio then keeps the SMS at `sent` too, as its message logs show, and OneUptime cannot know whether it arrived.

An SMS that stays **Sending** is another matter: Twilio's reports are not reaching OneUptime. Check that Twilio can reach your server, and look in the server's log for lines that start with `Twilio callback refused`: see [Twilio Integration](/docs/self-hosted/twilio-integration).

## Next steps

:::cards
- [Twilio Integration](/docs/self-hosted/twilio-integration): Connect Twilio, and let its delivery reports reach OneUptime.
- [SMS and Call Gateway](/docs/self-hosted/sms-and-call-gateway): Send SMS and calls through a gateway of your own.
- [Notification Delivery Metrics](/docs/self-hosted/notification-delivery-metrics): Count what was delivered across the installation.
:::
