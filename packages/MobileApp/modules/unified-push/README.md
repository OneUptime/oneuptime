# Unified push

A local Expo module for Android. It brings on-call pages to a phone without
Google's push service, through a push app the person installs, such as
[ntfy](https://ntfy.sh). That is [UnifiedPush](https://unifiedpush.org).

```mermaid
flowchart LR
    Server["OneUptime"] -->|"encrypted page"| PushServer["Push server<br/>(ntfy)"]
    PushServer --> PushApp["Push app<br/>on the phone"]
    PushApp -->|"broadcast"| Receiver["PagePushReceiver"]
    Receiver --> Alarm["page-alarm<br/>draws the page"]
```

The app uses it in the build for phones without Google
(`EXPO_ANDROID_DEGOOGLED=true`, see [RELEASING.md](../../RELEASING.md)), and in
any other build on a phone that has no Google push service.

The pages do not pass through JavaScript, which does not run while the app is
closed: UnifiedPush's own library (`org.unifiedpush.android:connector`) decrypts
a page, and `page-alarm` draws it like one from Google, with the same alarm and
the same buttons.

| File                   | What it does                                                                                                                              |
| ---------------------- | ----------------------------------------------------------------------------------------------------------------------------------------- |
| `PagePushReceiver.kt`  | Hears from the push app, and from Android when it is removed. The library's own receiver would let the phone sleep before a page is drawn |
| `Push.kt`              | Turns the server's page into the push Expo and `page-alarm` know                                                                          |
| `Registration.kt`      | Registers this phone with the push app, and tells the person when pages no longer reach it                                                |
| `UnifiedPushModule.kt` | What JavaScript can ask                                                                                                                   |

## The registration

The token the server gets is a Web Push subscription: the address the push app
gave this phone, and the phone's public keys. The library makes the keys and
keeps them, and the private one never leaves the phone.

- **Registering again** returns the same token, for as long as the push app
  stays the same.
- **With more than one push app** Android asks the person which one to use.
  Somebody who dismisses the question is asked again when the app starts next.
- **When the push app ends the registration, moves it or is removed**, the
  server does not notice: it goes on sending to an address nobody listens at. So
  the module shows a notification that says what to do, and takes it away once
  the phone has registered again.
- **Signing out** ends the registration. The next one has another address and
  other keys.

## Rules to keep

- **What was not encrypted for this phone is not shown.** Anybody who learns the
  address can send something there.
- **The server says what a page looks like.** `readPage()` in `Push.kt` reads
  what `build_unified_push_message_json` (`rust/crates/ou-notifications`)
  writes. A server up to 19.1.0 names no channel and no buttons: its pages are
  shown as ordinary notifications.
- **No VAPID key is sent.** A push app that asks for one refuses the
  registration.

## JavaScript side

`src/notifications/unifiedPush.ts` asks Expo for the module by name
(`OneUptimeUnifiedPush`): whether the phone has Google's push service
(`hasGooglePush()`) and a push app (`hasPushApp()`), and to `register()` and
`unregister()`. A `registrationLost` event has the app register again
(`src/hooks/usePushNotifications.ts`).

## Checks

- JavaScript, with a stand-in for the module:

  ```bash
  npx jest src/notifications src/hooks src/__tests__/unifiedPushModule.test.ts
  ```

- Kotlin, with the app's Gradle build (Android SDK 36 and JDK 17):

  ```bash
  npx expo prebuild --platform android --no-install
  cd android
  ./gradlew :unified-push:testReleaseUnitTest :expo:compileReleaseKotlin
  ```

  `PagePushReceiverTest` is a phone as its push app sees it: it registers, is
  sent an encrypted page, is told that the registration has ended, and loses the
  push app. `PushTest` reads the pages of this server and of older ones. The
  **MobileApp Android Modules** workflow runs them for every change here.

## On a device

Before a release that ships a change here, on a phone or an emulator without
Google, with [ntfy](https://f-droid.org/packages/io.heckel.ntfy/) installed and
opened once, and critical alerts on (page yourself, or send a test notification
from User Settings > Notification Methods):

1. A page rings with the app open, in the background and swiped away, and
   Acknowledge and Escalate are under it.
2. Restart the phone and unlock it, without opening the app: a page rings.
3. Delete the subscription in ntfy: the phone says that pages no longer reach
   it. Open the app: the notification goes, and a page rings.
4. Close the app and remove ntfy: the phone says at once that pages no longer
   reach it. The app's Settings say that a push app is missing.
