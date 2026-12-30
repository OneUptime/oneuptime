# How to Reach Me

How to Reach Me decides how a page reaches you: which of your notification methods OneUptime tries, and how long after the page starts. Each kind of page has its own rules, one set per severity, so a critical incident can call you at once while a low alert waits for an email. You set them under **User Settings → How to Reach Me**.

> [!NOTE]
> These rules are yours alone. The **On-Call Rules** under **Incidents → Rules** and **Alerts → Rules** are something else: they decide which on-call policies a new incident or alert runs.

:::cards
- [How a page reaches you](#how-a-page-reaches-you): Your rules for one page, step by step.
- [One ladder for everything](#one-ladder-for-everything): The steps every page tries, set once.
- [The rules you start with](#the-rules-you-start-with): What every verified method adds, and how to trim it.
- [Add a rule](#add-a-rule): A method and a delay for one severity.
- [Push rules](#push-rules): Ring through silent mode, and repeat until someone acknowledges.
:::

## How a page reaches you

An on-call policy pages you when one of its escalation rules names you, a team you are in, or a schedule you are on call in. OneUptime then works through your rules for that kind of page and its severity: each rule fires on its own method once its delay has passed since the page started. Acknowledging the incident or alert, from any message or in OneUptime, stops every rule that has not fired yet.

```mermaid title="One critical page, three rules, until you acknowledge"
flowchart TB
    page["A critical incident<br/>pages you"] --> first["At once:<br/>push notification"]
    first --> second["After 5 minutes:<br/>SMS"]
    second --> third["After 10 minutes:<br/>phone call"]
    ack["You acknowledge"] -.->|"stops the rest"| third
```

Most messages can acknowledge the page: emails, texts and WhatsApp, Telegram, Slack, Microsoft Teams and Mattermost messages carry an acknowledge link, and a call asks you to press 1. When you cannot take a page, the same messages let you escalate it, and a call asks you to press 2: the policy pages its next level straight away, and you are not paged again for it. See [Escalating a page](/docs/on-call/escalation-rules#escalating-a-page). Each page you get is listed under **User Settings → Paging & Calls → On-Call Logs**, where **View Timeline** shows every message it sent and what became of it, as its notification log says it: **Delivered** for an SMS its carrier delivered, **Read** for a WhatsApp message you opened, and **Calling** while a call still rings.

In an alert storm, your project can hold SMS messages and calls once you got as many as it allows, and send you one summary in their place: see [Limit SMS messages and calls in an alert storm](/docs/on-call/policies#limit-sms-messages-and-calls-in-an-alert-storm).

### What a phone call says

A call says who it is from, what happened, how severe it is and its number, then which key does what, then the title. You can press a key at any moment, even while the call is still speaking. If you press none, the call says the details and the keys once more, waits 10 seconds and hangs up, and the page stays unacknowledged:

```text
This is a call from Acme Production.
A new Critical Incident has been created: I N C 42.
Press 1 to acknowledge, or 2 to escalate.
Checkout API is down for customers in Europe.
(5 seconds)
A new Critical Incident has been created: I N C 42.
Checkout API is down for customers in Europe.
Press 1 to acknowledge, or 2 to escalate.
(10 seconds)
You did not press a key, so this incident is not acknowledged. Good bye.
```

If you press a key the call did not offer, such as 3, # or *, the call says "That key does nothing." and asks for the keys again. It asks again at most twice, as often as it says the keys when you press none; after that, a wrong key ends the call and the page stays unacknowledged. Keys 1 and 2 work as they always have. A call through your own [SIP Voice Gateway](/docs/self-hosted/air-gapped-sms-and-calls) offers 3 too, which resolves what the page is about.

The call names your project. A call that is not for a project, such as a verification code, names OneUptime, or the name your self-hosted installation goes by. A title longer than about 100 characters is cut after a whole word, and OneUptime keeps the full title. The letters of a number such as `INC-42` are said one at a time, so the voice never reads them as a word.

A Project Owner or Project Admin can choose what calls say in place of the title, in **Call Message**, folded under **More settings** on **Project Settings → Notifications → Notification Channels**. A message can say the incident's or alert's `{{title}}`, `{{severity}}`, `{{resourcesAffected}}`, `{{state}}`, `{{number}}` and `{{description}}`: with `{{severity}} on {{resourcesAffected}}. {{title}}.`, the call above says "Critical Incident on Checkout API, payments-db. Checkout API is down for customers in Europe." after the keys, and again with them. The rest of the call, from who it is from to the keys and the goodbye, stays OneUptime's, in the language the call is in; the message is said as you write it. A sentence that names something the incident or alert does not have, such as a description, is skipped, and with nothing left to say, the call says the title. A call says up to 150 characters of the message and 100 of any one value, cut after a whole word, and leaves out web addresses. The card shows the call for an example incident as you type. Through the API, the message is the project's `callMessageTemplate`.

A call is in the language you read OneUptime in when the Twilio account it goes out on speaks with one of OneUptime's voices: everything it says, the answers to your keys included, in a voice of your language, a woman's if the account's voice is a woman's and a man's if it is a man's. The keys stay the same: 1 to acknowledge, 2 to escalate. A call through an account that keeps its default voice is in English, and so is a call to someone who reads OneUptime in Persian, which no voice speaks: see [The voice calls speak with](/docs/self-hosted/twilio-integration#the-voice-calls-speak-with).

The call that verifies your phone number is in your language too: it says its code one digit at a time, with a pause between digits, three times. So is the SMS with your verification code, the code at its end, as plain digits, in one SMS whatever your language. A call through your installation's own [SMS and Call Gateway](/docs/self-hosted/sms-and-call-gateway) is handed its words in your language, and the gateway chooses the voice.

## One ladder for everything

**User Settings → How to Reach Me** opens on your ladder: numbered steps that every page tries in turn, for incidents, alerts and episodes of every severity. Each step is a time, such as at once or after 5 minutes, and the methods that go out together then. A later step goes out only if nobody has acknowledged the page by then.

:::steps
### Add a way to reach you

Click **Add** on a step to send one of your verified methods at that step's time, or **Add Step** to start a new step after the last one. A number or an address still waiting for its code is listed under **Not verified yet**, with **Verify**. An SMS or call number an admin added for you can go on a step before you verify it, marked **Unverified**, where your server allows it: see [Rules for a teammate](#rules-for-a-teammate). Without leaving the page, **Add your phone** under the steps texts your number a code, and once it is verified the number pages you by SMS and by phone call; **Use this browser** and **Get the app** add push the same way.

### Choose when it is used

Click a step's time, such as **At once**, and pick another, up to an hour: the whole step moves. A push step also says how it sounds and whether it repeats: see [Push rules](#push-rules).

### Save it

Click **Save Changes**, which shows once something has changed. It writes the same rules into every card of every tab: the rules you would add to each card by hand.
:::

**Test your pages**, at the foot of the page, sends you a test page through them. Under **Severity**, pick which of them to test: those for incidents, incident episodes, alerts or alert episodes of a severity.

When your server cannot send email, SMS or phone calls right now, a step of that kind is marked **Not sent right now**, and the page says once who can set it up.

When a severity deserves something else, **Different for Some Severities**, the button beside the title, opens the tabs and cards described below. A card that differs from your ladder is marked **Differs from the ladder**. The page still opens on your steps, and lists under them each card that differs and what it does instead. **Save Changes** leaves those cards as they are; **Use This Ladder for Every Severity**, at the end of that list, gives them your ladder too, after naming the cards that lose their difference. A severity your project archived keeps its own rules.

An on-call policy decides who is paged and when its next level is. How you are reached is this ladder, for every policy that pages you.

## The four tabs

**User Settings → How to Reach Me** has a tab for each kind of page. Each tab has a card per severity, named and coloured as your project named it:

| Tab | Pages for | Cards for |
| --- | --- | --- |
| **Incidents** | Incidents | Incident severities |
| **Incident Episodes** | Episodes that group incidents | Incident severities |
| **Alerts** | Alerts | Alert severities |
| **Alert Episodes** | Episodes that group alerts | Alert severities |

An episode pages you through its own on-call policies, apart from the incidents or alerts in it, so its rules are on their own tab. The page's address names the open tab, such as `/dashboard/{projectId}/user-settings/on-call-rules?type=alerts`; the other values are `incident-episodes` and `alert-episodes`, and with no `type` the page opens on **Incidents**.

A severity your project has archived comes after the others, marked **Archived**, while you have rules for it: incidents and alerts that still have it page you by them. You can change or remove those rules, but not add new ones.

## The rules you start with

Every method you verify gets a rule on every card of every tab, sent as soon as you are paged. Your sign-in email has them from the day you join, so a page always reaches you. Verify a phone number for SMS, and every page texts you too. A severity you turned off on purpose stays off. When your project has a default ladder, a method you verify follows it instead: see [The default ladder](#the-default-ladder).

That is a safe start, and usually too much. Trim it to what each severity deserves:

| Severity | A sensible set |
| --- | --- |
| Critical | Push at once, a call after 5 minutes |
| Major | Push at once, SMS after 10 minutes |
| Minor or low | Email at once |

Your own rules have no quiet hours: keep low severities on email, or on a push rule set to **Standard**, so they never wake you. To make a low-severity page wait for working hours for everyone, set the on-call rule that pages it to **Only during working hours**: see [On-call rules](/docs/alerts/settings#on-call-rules).

## The default ladder

A project can have a default ladder: how a member is paged once they verify a way to be reached. A Project Owner or Project Admin sets it in **Default Ladder for New Members**, folded under **More settings** on **Project Settings → Notifications → Notification Channels**, with channels rather than anyone's own devices: push at once and a phone call after 5 minutes, for example.

With a default ladder, a method you verify gets a rule at each step of its channel, on every card of every tab, and a channel the ladder leaves out gets none. Rules you already have are never changed, and a page that finds no rule still falls back to your verified methods.

To give it to members who already have rules, an admin uses **Apply Default Ladder** on the Readiness page: see [Apply the default ladder](/docs/on-call/readiness#apply-the-default-ladder). Each of them gets one email.

To follow it yourself, click **Start From the Project's Default**, beside **Different for Some Severities**. Your steps become the default's, with your own verified methods, or a number marked **Unverified** where your server allows it: a way that cannot reach you yet is left out and named, and you keep your own steps in its place. Nothing changes until you click **Save Changes**.

**Phone for People on Call**, beside it, asks everyone on call to have a verified SMS, phone call or WhatsApp number, or an SMS or call number marked **Unverified** where your server allows it. While you have none, this page says so above **Add your phone**, and Readiness and Setup Health name you. Nobody is locked out.

## Add a rule

:::steps
### Open the card

Go to **User Settings → How to Reach Me**, open the tab for the kind of page, and find the card of the severity.

### Pick the method

Click **Add Notification Rule**. In **Notification Method**, pick one of your verified methods; a method you have not verified is not offered, except an SMS or call number an admin added where your server allows it, which reads **Added by admin · Active (Unverified)** under its name.

### Choose how a push sounds

For a phone, pick **Push notification**: **Critical alert** or **Standard**. For any push device, pick **Repeat until acknowledged**. See [Push rules](#push-rules).

### Set the delay

Pick **Notify me after**: **Immediately**, **5 minutes**, **10 minutes**, **15 minutes**, **30 minutes** or **1 hour**. Then click **Add Notification Rule** in the dialog.
:::

The card lists its rules in order of their delay, with **Notification Method** and **Notify After** for each one.

## Change or delete a rule

- **Edit** on a rule's row changes its delay. To send a rule to another method, delete it and add a new one.
- On a push rule, click the label under the method to switch between **Critical alert** and **Standard**, or to change how often it repeats. It saves at once.
- **Delete** asks first, and says whether the severity is left with no rule. A severity with no rule falls back to your verified methods; see [When a severity has no rule](#when-a-severity-has-no-rule).

## Push rules

A rule that pages a phone says how its push sounds:

| Choice | What the phone does |
| --- | --- |
| **Critical alert** | Rings even when the phone is on silent or in Do Not Disturb, once Critical On-Call Alerts is on in the OneUptime On-Call app. A new phone rule starts here. |
| **Standard** | Follows the phone's sound, silent and Do Not Disturb settings. |

A push rule, for a phone or a browser, can also send its push again until someone acknowledges: **Don't repeat**, the default, or **Every minute**, **Every 2 minutes**, **Every 3 minutes**, **Every 5 minutes**, **Every 10 minutes**, **Every 15 minutes** or **Every 30 minutes**. It repeats up to 10 more times, and stops as soon as the incident, alert or episode is acknowledged. A page that goes on after an acknowledgement, such as a page again, repeats until somebody it paged answers it or the incident, alert or episode is resolved: [When several policies page](/docs/on-call/policies#when-several-policies-page) lists them. See [Critical on-call alerts](/docs/self-hosted/push-notifications#critical-on-call-alerts-overriding-silent-mode).

## When a severity has no rule

A severity your project adds later gets rules within a few minutes, made from the choices you already made on that tab: the same methods, after the same delays, and a push that sounds and repeats the same way. If you had no rules on that tab, it gets your verified email, at once. When your project has a default ladder, your email follows it instead: see [The default ladder](#the-default-ladder).

A page that still finds no rule is sent to your verified methods anyway, and you are emailed about it; see [When no rule matches](/docs/notifications/index#when-no-rule-matches).

:::details Turning a severity off on purpose
The API can store an opt-out rule, with `isOptOut` set and no method: you are then not paged for that kind of page and severity at all, and nothing falls back. The row reads **Muted - notifications turned off for this rule**, and deleting it turns paging back on. Until you delete it, a method you verify later gets no rule there. A severity added later is muted too, when every rule you have on that tab is an opt-out.
:::

:::details Turning the fallback off for a whole project
A Project Owner, or someone with **Manage Billing**, can set the project's `disableOnCallNotificationFallback` through the API. A page that finds no rule is then not delivered, and its log says the user should add rules under **User Settings → How to Reach Me**.
:::

## Rules for a teammate

Project Owners and Project Admins can see and change the same page for anyone in the project: under **Users**, open the person, then **How to Reach Me** in the **On-Call** section. **Readiness**, beside it, shows whether every severity reaches them. When someone else adds, changes or deletes your rules, you get an email about it, and each change is in the project's audit log.

They can also add an SMS or call number for someone, under **Notification Methods** beside it. Only its owner can verify it, but a self-hosted server's admin can let a page reach it before that: see [Verify team members' phone numbers](/docs/self-hosted/twilio-integration#5-verify-team-members-phone-numbers). The number can then go on a step without waiting, marked **Unverified** where it is picked and in its step, and once its owner verifies it, the mark goes and the steps that name it stay as they are. With that setting off, as it always is on OneUptime Cloud, a page reaches a number only once it is verified, and a step that still names an unverified one is marked **Unverified** too, with why it is not sent.

## Troubleshooting

:::details My phone stayed silent for a critical page
Check that the rule's push is **Critical alert**, not **Standard**, and that **Critical Alerts** is on for the phone under **User Settings → Notification Methods**, on the **Push Notifications** tab.
:::

:::details I am paged twice for every incident
Each verified method has a rule for every severity, sent at once. Delete the rules you do not want, or give them a delay. An incident in an episode can page you once for the incident and once for the episode, through two policies.
:::

:::details I got an email although my rule says SMS
The page found no rule for its kind or severity, and fell back to your free methods: add the rule on the right tab and card. Or the email was an update about a record you own, which follows **Notification Settings**, not your rules. Your **On-Call Logs** list only pages.
:::

## Next steps

:::cards
- [Notification Methods](/docs/notifications/notification-methods): Add and verify the methods your rules point at.
- [Escalation Rules](/docs/on-call/escalation-rules): How an on-call policy pages people, level by level.
- [Push Notifications](/docs/self-hosted/push-notifications): Critical alerts, alarm sounds and repeats on phones.
- [How OneUptime Reaches You](/docs/notifications/index): How methods, rules and settings fit together.
:::
