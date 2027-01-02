# Push Notifications

OneUptime pages people on their phones through the **OneUptime On-Call** mobile app, and in their browsers through Web Push. Mobile pushes are powered by **Expo Push**: a self-hosted instance sends them through OneUptime's push relay by default, so it needs outbound network access to the relay and no Expo, Apple or Google credentials of its own.

:::cards
- [Choose how pushes are sent](#self-hosted-setup): The push relay, or your own Expo access token.
- [Open the firewall](#network-access): The addresses your server and your people's devices reach.
- [Ring through silent mode](#critical-on-call-alerts-overriding-silent-mode): Let on-call pages sound on a muted phone.
- [Fix pushes that never arrive](#troubleshooting): What each of Expo's errors means.
- [Turn push off](#turning-push-off-for-the-whole-server): Send nothing through Expo, the relay or browsers.
- [Page phones without Google](#air-gapped-push-with-unifiedpush): Through a push app such as ntfy, on your own network.
:::

## How It Works

```mermaid title="How a push reaches a phone or a browser"
flowchart TB
    Server["Your OneUptime<br/>server"]
    Relay["OneUptime<br/>push relay"]
    Expo["Expo Push"]
    APNs["Apple APNs"]
    FCM["Google FCM"]
    Phone["OneUptime<br/>On-Call app"]
    PushService["The browser's<br/>push service"]
    Browser["Browser"]
    Server -->|"no EXPO_ACCESS_TOKEN"| Relay
    Server -->|"EXPO_ACCESS_TOKEN set"| Expo
    Relay --> Expo
    Expo --> APNs
    Expo --> FCM
    APNs --> Phone
    FCM --> Phone
    Server -->|"Web Push<br/>(VAPID)"| PushService
    PushService --> Browser
```

The OneUptime mobile app registers an Expo Push Token with the backend. The backend sends notifications through OneUptime's push relay, or directly to Expo when `EXPO_ACCESS_TOKEN` is configured. Expo forwards messages to Apple APNs or Google FCM for delivery to the device.

Web push notifications continue to use VAPID keys and the Web Push protocol.

## Self-Hosted Setup

No Expo credentials are required on the server when using the official mobile app and the default relay. For direct Expo delivery, configure `EXPO_ACCESS_TOKEN` with credentials appropriate for your app's Expo project. Web push needs a VAPID key pair, and OneUptime makes one of its own.

| Variable | Helm value | Default | What it does |
| --- | --- | --- | --- |
| `PUSH_NOTIFICATION_RELAY_URL` | `pushNotification.relayUrl` | `https://oneuptime.com/api/notification/push-relay/send` | Where mobile pushes go while `EXPO_ACCESS_TOKEN` is unset. |
| `EXPO_ACCESS_TOKEN` | `expo.accessToken` | Empty | Sends mobile pushes to Expo directly, with your Expo project's token. |
| `PUSH_NOTIFICATION_RELAY_SERVER_ENABLED` | `pushNotification.relayServerEnabled` | Empty | Relays mobile pushes for other OneUptime servers, with this server's `EXPO_ACCESS_TOKEN`. Empty means off, unless `BILLING_ENABLED` is `true`. |
| `VAPID_PUBLIC_KEY` | `vapid.publicKey` | Empty | The public half of the key pair browsers subscribe with. |
| `VAPID_PRIVATE_KEY` | `vapid.privateKey` | Empty | The private half, which signs every web push. |
| `VAPID_SUBJECT` | `vapid.subject` | Empty | A contact address the browser push services can reach you on: an `https://` address, or `mailto:` and an email address. Empty means `https://` and your `HOST`. |

While both keys are empty, OneUptime makes the pair itself: `npm start` writes one into `config.env`, and anywhere else, as on Kubernetes, OneUptime makes one on its first start and keeps it in its database, with the private key encrypted. To use a pair of your own, set both keys. Keep the pair: browsers that subscribed with one key pair stop receiving pushes when it changes.

:::tabs
@tab Docker Compose
```bash title="config.env"
VAPID_PUBLIC_KEY=your-public-key
VAPID_PRIVATE_KEY=your-private-key
VAPID_SUBJECT=mailto:oncall@example.com
# Leave unset to send mobile pushes through the push relay.
EXPO_ACCESS_TOKEN=
```
@tab Kubernetes
```yaml title="values.yaml"
vapid:
  publicKey: your-public-key
  privateKey: your-private-key
  subject: mailto:oncall@example.com
# Leave empty to send mobile pushes through the push relay.
expo:
  accessToken:
```

:::details Keep the private key in a Secret
`vapid.privateKey` keeps the private key in the release's values, which Helm stores with every revision. To keep it out of them, put it in a Kubernetes Secret in OneUptime's namespace, under `privateKey`, and name that Secret instead:

```bash
kubectl create secret generic oneuptime-vapid \
  --namespace oneuptime \
  --from-literal=privateKey=your-private-key
```

```yaml title="values.yaml"
vapid:
  publicKey: your-public-key
  existingSecret:
    name: oneuptime-vapid
  subject: mailto:oncall@example.com
```

Set `vapid.privateKey` or `vapid.existingSecret.name`, not both: the chart refuses the two together. If your Secret holds the private key under another key, name that key in `vapid.existingSecret.privateKeyKey`. The public key stays in `vapid.publicKey`: every browser is given it.
:::
:::

## Network Access

| Direction | Destination | Protocol / port | When required |
| --- | --- | --- | --- |
| OneUptime → default push relay | `https://oneuptime.com/api/notification/push-relay/send`, `https://oneuptime.com/api/notification/push-relay/receipts` | HTTPS / TCP 443 | Mobile push when `EXPO_ACCESS_TOKEN` is unset. |
| OneUptime → Expo | `https://exp.host/--/api/v2/push/send`, `https://exp.host/--/api/v2/push/getReceipts` | HTTPS / TCP 443 | Direct mobile push when `EXPO_ACCESS_TOKEN` is set. |
| OneUptime → browser push service | The HTTPS endpoint stored in the browser's push subscription | HTTPS / normally TCP 443 | Web push. |
| Mobile app or browser → OneUptime | Your OneUptime hostname | HTTPS / TCP 443 | Sign in, register the device and open notification links. |
| OneUptime and the phones → your push server for UnifiedPush | The address of the push server you run | HTTPS or HTTP / the port of the push server | Push to Android phones through UnifiedPush. |

If you change `PUSH_NOTIFICATION_RELAY_URL`, allow its destination hostname and configured port. A custom relay must implement OneUptime's relay API. These defaults and the switch between relay and direct delivery are defined in [OneUptime's configuration](https://github.com/OneUptime/oneuptime/blob/main/config.example.env) and [push service](https://github.com/OneUptime/oneuptime/blob/main/rust/crates/ou-notifications/src/push_support.rs). Direct Expo requests use the endpoint documented in [Expo's sending guide](https://docs.expo.dev/push-notifications/sending-notifications/). OneUptime reads delivery receipts from the relay at the same address with `/receipts` in place of `/send`. A relay without that route still delivers pushes; a device whose app was removed is then noticed only when a later push to it is refused.

A self-hosted OneUptime server relays pushes for other servers only with `PUSH_NOTIFICATION_RELAY_SERVER_ENABLED=true` and its own `EXPO_ACCESS_TOKEN`; without the setting it answers 404 at that address. Turn it on only on the server your other OneUptime servers send through, and let only those servers reach that address.

For web push, allow the actual subscription endpoint hosts for the browsers your team uses. OneUptime accepts `fcm.googleapis.com`, `android.googleapis.com`, `jmt17.google.com`, `push.services.mozilla.com`, `notify.windows.com` and `push.apple.com`, including their subdomains. Typical examples include `updates.push.services.mozilla.com` and `web.push.apple.com`. The [browser's push subscription](https://developer.mozilla.org/en-US/docs/Web/API/PushSubscription) supplies the destination; allowing only Expo or OneUptime's relay does not enable web push.

Permit DNS resolution and outbound TLS from the OneUptime process that sends notifications. Its trust store must validate the destination's certificate, and proxies must pass API requests without interactive authentication. Push providers do not call a webhook on your OneUptime server, so the server can stay private when user devices can access it through a VPN or other private connection. A server with no access to its relay or external push services cannot deliver these notifications.

Device connectivity is a separate requirement. iOS devices need APNs access, typically TCP 5223 with TCP 443 fallback; consult [Apple's current network requirements](https://support.apple.com/en-us/102266) for destination ranges. Android devices need FCM access on TCP 5228–5230 and 443; use [Google's current host and firewall guidance](https://firebase.google.com/docs/cloud-messaging/network-configuration). These device ports do not need to be opened inbound on OneUptime, and the mobile server flow uses the relay or Expo rather than directly connecting to APNs/FCM.

:::steps
1. Check DNS and HTTPS from the container or pod that sends notifications to the destination of your delivery mode: the relay, Expo, or a browser's push service.
2. Send a test from **User Settings > Notification Methods > Push Notifications** with **Test Notification**, and confirm it arrives on a registered device. Test each browser separately for web push.
3. Check relay, Expo or web-push errors in OneUptime logs; successful API submission alone does not confirm device delivery.
:::

For mobile pushes, OneUptime also reads Expo's delivery receipt about 15 minutes after each push: a push that never reached the device then shows as not delivered in the push log and, for an on-call page, on the on-call timeline.

## Sending a Test Push

A master admin can check push from the server's side: **Send test push**, in **Admin Dashboard > Settings > Push Notifications**, pushes a test to the phones and browsers they registered, and to nobody else. When nothing can go out, it says why: push is turned off, nothing is registered, or the server has no VAPID keys for a browser.

## Turning Push Off for the Whole Server

If nothing may leave your network through Expo, the push relay or a browser's push service, a master admin can turn push off in **Admin Dashboard > Settings > Push Notifications**: turn **Send push notifications** off and confirm.

While push is off:

- Nothing is pushed to phones or browsers, in any project. That includes phones that get their pages through [UnifiedPush](#air-gapped-push-with-unifiedpush).
- No device can be registered. Each person's **Push Notifications** tab under **User Settings > Notification Methods** says that push is off, and How to Reach Me offers no push devices.
- A page through a push rule is not sent. The person's on-call log says `Push notification not sent: Push notifications are turned off on this server.`
- On-call readiness counts push devices as unusable, and the fallback skips them. Someone whose only verified method is a push device shows as not reachable.

To keep reaching people on their phones, add a [custom channel](/docs/self-hosted/custom-notification-channels) for your own app or gateway. Each OneUptime server reads the switch again within 10 seconds of a change. When push is turned back on, devices are registered again from the mobile app the next time it starts, or from the browser. Enterprise custom channels support both HTTP webhooks and native [MQTT brokers](/docs/self-hosted/custom-notification-channels#mqtt-broker-transport) for air-gapped mobile push delivery.

## Critical On-Call Alerts (Overriding Silent Mode)

By default a push notification obeys the handset: a phone on silent stays silent, and Do Not Disturb holds the notification back. For an on-call responder that is the wrong default at 3am, so the mobile app offers a per-device setting - **Settings > Notifications > Critical On-Call Alerts** - that lets *on-call pages only* play a sound through both.

The scope is deliberately narrow. Only pages produced by an on-call notification rule are eligible. Owner subscriptions, note-posted notices, status-change updates and monitor notifications are never escalated, whatever this setting says.

```mermaid title="When an on-call page rings through silent mode"
flowchart TB
    Page["An on-call page"]
    Rule{"Its on-call rule set<br/>to Critical alert?"}
    Device{"Critical On-Call Alerts<br/>on for this device?"}
    OS{"The phone's system<br/>allows critical alerts?"}
    Loud["Plays a sound through<br/>silent mode and Do Not Disturb"]
    Quiet["Delivered quietly,<br/>as any other push"]
    Page --> Rule
    Rule -->|"yes"| Device
    Rule -->|"no"| Quiet
    Device -->|"yes"| OS
    Device -->|"no"| Quiet
    OS -->|"yes"| Loud
    OS -->|"no"| Quiet
```

Four things must all be true for a page to override silent mode. If any one is missing, the page is still delivered - just quietly.

1. **The responder turned it on for that device.** Stored per device, off by default, in `UserPush.isCriticalAlertEnabled`. A responder's phone and their tablet are separate decisions. Versions of the app newer than 1.6.0 report it again each time they are opened, as off while the phone's own settings do not allow critical alerts, so the device list shows what the phone will really do.
2. **The on-call rule that sent the page asks for it.** Under **User Settings > How to Reach Me**, every rule that notifies a phone is set to Critical alert, the default, or Standard, which follows the phone's sound settings - so a responder can be woken for a critical incident and paged quietly for a minor one. Stored per rule in `UserNotificationRule.pushNotificationLevel`.
3. **The server marks the page critical.** It sends the APNs critical sound payload plus `interruptionLevel: critical` for iOS, and targets a critical notification channel for Android: `oncall_critical`, or the chosen alarm's own channel (see [Choosing the alarm sound](#choosing-the-alarm-sound)).
4. **The operating system allows it**, which is where the two platforms differ.

:::tabs
@tab iOS
Critical alerts on iOS require the `com.apple.developer.usernotifications.critical-alerts` entitlement, which Apple grants per developer account, on request, for apps that notify people about urgent events. Request it at [Apple's Critical Alerts request form](https://developer.apple.com/contact/request/notifications-critical-alerts-entitlement/).

The official **OneUptime On-Call** app on the App Store carries the entitlement from **version 1.5.0**. Earlier versions do not, and iOS never offers critical alerts to them, so update the app before turning the setting on.

If you build the app yourself, the entitlement is opt-in. A provisioning profile cannot carry an entitlement the team has not been granted, and a build that declares one it cannot carry **fails to sign**. Only the `production` profile in `packages/MobileApp/eas.json` turns it on, because Apple has granted it to the team that publishes the official app. A fork that signs with its own Apple team must remove that `env` entry until Apple grants the entitlement to that team too. Once it has, turn it on when building:

```bash
EXPO_IOS_CRITICAL_ALERTS_ENTITLEMENT=true npx expo prebuild
```

or add `EXPO_IOS_CRITICAL_ALERTS_ENTITLEMENT: "true"` to the build profile's `env` block in `packages/MobileApp/eas.json`.

On the device, turn on **Settings > Notifications > Critical On-Call Alerts** in the app, and allow critical alerts when iOS asks. iOS adds a **Critical Alerts** switch for the app under iOS **Settings > Notifications > OneUptime On-Call** only after the app has asked for the permission, so that switch is not there before you turn the setting on in the app. If you decline the prompt, you can allow critical alerts later with that switch in iOS Settings.

On a build without the entitlement, iOS shows no prompt and no switch, and the app's settings screen says that this version of the app cannot receive critical alerts. It does not send the responder to look for a switch that iOS is not showing.
@tab Android
Android has no vendor approval step, but Do Not Disturb bypass is granted by the user on a system screen rather than by an in-app prompt. When a responder turns the setting on, the app opens **Settings > Notifications > Do Not Disturb access** for them and re-checks when they return.

In versions newer than 1.8.0, the app plays a critical page as an **alarm**, at the phone's alarm volume. Whether it is heard depends on how the phone was silenced:

| The phone is on | Most Android phones | Samsung phones |
| --- | --- | --- |
| Do Not Disturb, or a Mode that turns it on | Rings | Rings, with the phone on Sound |
| Vibrate or Mute | Rings | Stays silent |
| Do Not Disturb that silences alarms too | May stay silent | May stay silent |

- **Samsung**: on Vibrate and on Mute, the phone plays no notification sound at all, so no page rings. For a quiet night, keep it on Sound and turn on Do not disturb, or a Mode such as Sleep.
- **Do Not Disturb** lets alarms through unless somebody turned them off in it. Where they are off, a page still rings with the access described above, as long as the phone is on Sound and the Mode does not keep a list of allowed apps of its own.

The app's settings screen says when something on the phone would keep a page quiet, and what to do about it. Up to version 1.8.0, a critical page rings through Do Not Disturb only, and stays silent on Vibrate and on Mute on every phone.

The server does not have to be updated for this. It names the notification channel `oncall_critical`, or the chosen alarm's own, as before, and the app plays the page on the alarm channel it keeps for it. Android freezes a channel's sound when the channel is first created, so the update brings new channels, and keeps the importance, vibration and sound a responder had chosen for the old ones.
:::

To check it works, send a test notification to the device from **User Settings > Notification Methods > Push Notifications**. When the device has critical alerts enabled, the test is sent as a critical alert too - so silence the phone first, the way it is silenced at night, and you will hear whether a real page would reach you. The same list shows whether each device has critical alerts on and, for a phone that does not, how to turn them on.

### Choosing the alarm sound

A critical page plays the phone's own critical alert sound unless the responder picks another. In the app, **Settings > Notifications > Alarm Sound**, shown once Critical On-Call Alerts is on, offers five louder alarms made to wake people: Klaxon, Siren, Digital alarm, Smoke alarm and Rising alarm, which starts soft and keeps getting louder. Each one can be played before it is chosen. The choice belongs to the device and is stored in `UserPush.criticalAlertSound`, and the test notification plays it too.

- **iOS**: the page names the sound, and iOS plays it from the app through silent mode at the volume chosen on the same screen: 25%, 50%, 75% or 100%, the default. The volume is stored in `UserPush.criticalAlertVolume`.
- **Android**: each alarm has a notification channel of its own, because Android fixes a channel's sound when the channel is created. The server names the chosen alarm's channel (`oncall_critical_klaxon`, `oncall_critical_siren` and so on), and the page plays at the phone's alarm volume.

A device keeps the system sound until it runs a version of the app that offers the choice, so an older app is never sent an alarm it does not have.

On Android, in versions newer than 1.8.0, **Ring Until Answered** under Alarm Sound keeps a critical page ringing until the responder opens or dismisses it, for up to 10 minutes. It is off until the responder turns it on, and the choice stays on the phone: the server sends the page as before. iOS plays a page's sound once.

### Repeating a page until it is acknowledged

A push rule can send its page again until somebody acknowledges it. Under **User Settings > How to Reach Me**, set **Repeat until acknowledged** when adding a push rule, or change it later on the rule's row: every minute, or every 2, 3, 5, 10, 15 or 30 minutes. The page is sent again at that interval, up to 10 more times, and stops as soon as the incident, alert or episode is acknowledged. A page that goes on after an acknowledgement, such as a page again, repeats until somebody it paged answers it or the incident, alert or episode is resolved: [When several policies page](/docs/on-call/policies#when-several-policies-page) lists them. It is stored per rule in `UserNotificationRule.repeatEveryMinutes`, where 0, the default, sends the page once.

## Troubleshooting

### Push notifications not arriving

- Ensure the mobile app was built with EAS Build (Expo Go does not support push notifications)
- Verify the device is registered in the `UserPush` table in your database
- Check OneUptime server logs for Expo Push API errors
- Confirm the device has an active internet connection and notification permissions enabled
- Check **User Settings > Notification Methods > Push Notifications**: a device marked **Not receiving notifications** stopped receiving them and has to be registered again (see below)

### No Critical Alerts switch in iOS Settings

- Update OneUptime On-Call from the App Store. Versions before 1.5.0 were built without Apple's critical alerts entitlement, and iOS shows no Critical Alerts switch for them at all
- Turn on **Settings > Notifications > Critical On-Call Alerts** in the app. iOS adds the switch to its own Settings only after the app has asked for the permission, and the app asks when this setting is turned on
- Removing and re-adding on-call notification rules or push devices does not change this. The setting belongs to the app on the device, not to a rule

### Critical alerts do not override silent mode

- Check the switch is on for **that** device - the setting is per device, and a reinstall or a new phone set up from scratch creates a new device registration (a phone set up from a backup of the old one takes over the old phone's registration once that no longer receives notifications, with the setting the app had)
- Check the on-call rule for that severity under **User Settings > How to Reach Me**: a push rule set to Standard follows the phone's sound settings, whatever the device's switch says
- **iOS**: confirm the build carries Apple's critical alerts entitlement (see above), and that Critical Alerts is allowed under iOS Settings > Notifications > OneUptime On-Call
- **Android**: update OneUptime On-Call. Up to version 1.8.0, a critical page stays silent on a phone set to vibrate or mute, whatever the app's settings are
- **Samsung**: keep the phone on Sound. On Vibrate and on Mute it plays no notification sound at all, whatever the app's settings are; Do not disturb, or a Mode such as Sleep, keeps the night quiet and lets pages ring
- **Android**: confirm the app has Do Not Disturb access under Settings > Notifications > Do Not Disturb access, and that alarms are allowed in Do Not Disturb and in every Mode that turns it on
- **Android**: if you chose an alarm sound, its own notification channel must be allowed to override Do Not Disturb too; the app's Alarm Sound screen says when it is not
- The settings screen states which of these is missing; it reads the current state back from the OS rather than trusting what the app last requested, and tells the server what it finds

### Pushes marked "not delivered"

Expo accepting a push does not mean it reached the device: Apple or Google can still refuse it. OneUptime reads each mobile push's delivery receipt about 15 minutes after sending it, through the push relay when `EXPO_ACCESS_TOKEN` is not set. When the receipt reports an error, the push log and the on-call timeline of the page change from sent to **Push notification not delivered**, with Expo's error code:

- `DeviceNotRegistered`: the mobile app was removed from the device, or its push token is no longer valid. See the next section.
- `MessageRateExceeded`: too many notifications were sent to the device in a short time. Later pushes to it are sent as usual.
- `MessageTooBig`: the notification was larger than push services accept. OneUptime shortens notifications to fit, so this should not happen; please report it if it does.
- `InvalidCredentials` or `MismatchSenderId`: the push credentials of the Expo project that sent the push are not valid. With `EXPO_ACCESS_TOKEN`, check your Expo project's push credentials; with the default relay, contact OneUptime support. Every push to that kind of phone then fails, so the Admin Dashboard says push is failing too.

When Expo refuses a push outright, the push log gives the reason straight away. Through the push relay this works too: the relay passes on Expo's error code instead of answering with a server error.

### "DeviceNotRegistered" errors in logs

Expo reports `DeviceNotRegistered` when the mobile app was removed from the device or the device's push token is no longer valid. It usually says so in a push's delivery receipt, which OneUptime reads about 15 minutes after the push, and sometimes refuses the push outright. Either way OneUptime stops sending to that device. It is marked as not receiving notifications rather than deleted, so its notification rules stay, and the push log and the on-call timeline of the page that did not arrive say why. **User Settings > Notification Methods > Push Notifications** shows it as **Not receiving notifications**. Its owner's other devices and notification methods are still paged.

To bring the device back, open the mobile app on it while signed in. The app registers again, which renews its push token with Expo, and the device receives notifications again with its rules. If the app was removed, install it again and sign in. A receipt for a push sent before the app registered again does not mark the device. When an up-to-date mobile app is set up on a new phone from a backup of the old one, it tells OneUptime the push token it had before; if the old phone's device no longer receives notifications, the new phone takes it over with its rules.

Through the push relay (no `EXPO_ACCESS_TOKEN`) this works the same way: the relay reports `DeviceNotRegistered` when it sends a push, and reads the delivery receipts your instance asks it about.

If none of this helps, contact us at [hello@oneuptime.com](mailto:hello@oneuptime.com) with the errors from your OneUptime logs.

### The Admin Dashboard says push is failing

The Admin Dashboard says push is failing when the server's own push notifications have stopped going out: the push relay, Expo Push or Web Push refused them, or could not be reached. It also says so when a delivery receipt says Apple or Google refused the push credentials, although Expo keeps accepting the pushes. It says since when, and what was answered or what to do. A push one device refused, such as one to an app that was uninstalled, doesn't count. Once a push goes out again, push reads as working; after refused credentials, only once a receipt says a push to that kind of phone, iPhone or Android, was delivered, about 15 minutes after it was sent. Send a test push to check.

## Air-Gapped Push with UnifiedPush

Browser Web Push (VAPID) still delivers through browser vendor cloud push servers (`fcm.googleapis.com`, `push.services.mozilla.com`, `web.push.apple.com`, and `notify.windows.com`), so browser Web Push is not air-gapped.

An Android phone without Google Play Services, or on a network with no way to the internet, can get its pages through [UnifiedPush](https://unifiedpush.org) instead. A push app on the phone, such as [ntfy](https://docs.ntfy.sh), does the work of Google's push service: it stays connected to a push server that you run, and OneUptime sends the pages to that server. The phone needs a version of OneUptime On-Call newer than 1.8.0.

:::steps
1. Run a push server, such as self-hosted `ntfy`, where OneUptime and the phones can reach it. Name your OneUptime server in its `visitor-request-limit-exempt-hosts`, so that it takes many pages at once.
2. If access to your `ntfy` server is restricted, let anyone write to the topics it uses for UnifiedPush: `ntfy access '*' 'up*' write-only`. Add a user for the phones, who can read them: `ntfy user add phones` and `ntfy access phones 'up*' read-only`.
3. If the push server has a private address, allow OneUptime to send to it: `webhooks.allowPrivateNetwork: true` in Helm or `ALLOW_PRIVATE_NETWORK_WEBHOOKS=true` in Docker Compose. If your own certificate authority signed its certificate, set `ssl.trustedCaBundle` or `TRUSTED_CA_CERTIFICATES_FILE` too.
4. On each phone, install the `ntfy` app and open it once. In its settings, make your server the default server, and add the user if access is restricted. Turn off battery optimization for the app.
5. Install OneUptime On-Call, sign in and allow notifications. On a phone without Google's push service, the app registers with the push app by itself. A phone that has Google's push service but can't reach it needs the app built without Google: `EXPO_ANDROID_DEGOOGLED=true`, see `packages/MobileApp/RELEASING.md`.
6. Close the app and send the phone a test with **Test Notification**, under **User Settings > Notification Methods > Push Notifications**.
:::

Pages look and ring as they do through Google, with critical alerts and with buttons to acknowledge and escalate. A OneUptime server up to 19.0.0 sends them as ordinary notifications, without the buttons. After a restart, a phone gets no pages until it has been unlocked once.

Every page is encrypted for the phone it goes to (RFC 8291, `aes128gcm`), so the push server and the push app can't read it. OneUptime sends no VAPID key, and a push server that requires one can't be used.

If the push server answers HTTP `404` or `410`, OneUptime marks the device as not receiving notifications and keeps its on-call rules. If the push app is removed or ends the phone's registration, a notification on the phone says that pages no longer reach it, and what to do.

For environments that prohibit cross-platform mobile runtimes altogether, pair Enterprise [Custom Notification Channels](/docs/self-hosted/custom-notification-channels#mqtt-broker-transport) over MQTT with the pure-Kotlin [Android MQTT On-Call Companion template](https://github.com/OneUptime/oneuptime/tree/{{RELEASE_GIT_REF}}/Examples/android-mqtt-oncall-companion), or use an internal [SMS and Call Gateway](/docs/self-hosted/sms-and-call-gateway).

## Next steps

:::cards
- [Mobile apps](/docs/mobile-desktop-apps/index): Install the OneUptime On-Call app and sign in.
- [Mobile app troubleshooting](/docs/mobile-desktop-apps/faq-troubleshooting): Fix sign-in and notification problems on the phone.
- [Escalation Rules](/docs/on-call/escalation-rules): Decide who is paged, and when.
- [Private Network Access](/docs/self-hosted/private-network-access): What your server may reach on your own network.
- [Notification Delivery Metrics](/docs/self-hosted/notification-delivery-metrics): Count the pushes Apple and Google take, and the ones they refuse.
:::
