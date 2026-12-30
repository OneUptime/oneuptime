# Page alarm

A local Expo module for Android. It plays a critical on-call page as an alarm,
at the phone's alarm volume, and tells the app what would keep the next one
quiet.

## Why the app draws its own pages

To ring on a phone that is on Mute, a page needs two things. JavaScript can do
neither while the app is closed:

1. **A channel that plays as an alarm.** The server names `oncall_critical`, or
   `oncall_critical_klaxon` and so on for a chosen sound. Up to 1.8.0 the app
   made those channels with enforced audibility, which moves the sound from the
   alarm volume to a system one that Mute and Vibrate silence. Android never
   lets an app change a channel's sound, not even by deleting the channel and
   making it again, so each has a successor: `oncall_alarm`,
   `oncall_alarm_klaxon` and so on.
2. **A notification that says it is an alarm**, by its category. Without it
   Android 16 and later (and One UI, and Android 8) play an alarm channel as an
   ordinary notification. A push has no field for the category, so this module
   draws the push. Firebase draws only what the module could not.

It draws a push that arrives while the app is open too. Expo would ask
JavaScript whether to show that one, and drops it when nobody answers within 3
seconds: a page that came while the app was opening, or while its JavaScript was
busy, was lost (#22156). Expo still tells JavaScript that the page has arrived,
so that the lists on the screen show it.

| File                                | What it does                                                                                                             |
| ----------------------------------- | ------------------------------------------------------------------------------------------------------------------------ |
| `AlarmRules.kt`                     | The rules, in plain Kotlin: which sound a push means, when a page is posted as an alarm, and what would keep it quiet    |
| `AlarmChannels.kt`                  | Makes the channels, keeps what the person had changed on the ones before them, and takes those away                      |
| `PageMessagingService.kt`           | Stands before Expo's Firebase service: takes every push from Google's push service                                       |
| `ArrivedPush.kt`                    | Shows a push as it arrives, and tells Expo of it while the app is open; `../unified-push` brings its pages here too      |
| `PageNotificationsService.kt`       | Stands before Expo's notification service: draws the notifications the app posts itself (the preview of an alarm sound)  |
| `PagePresentationDelegate.kt`       | Draws them all: Expo's builder, on the alarm channel, with the category                                                  |
| `PageRinger.kt`                     | Keeps a critical page ringing until somebody answers it, for a person who turned that on                                 |
| `PhoneReader.kt`, `PhoneWatcher.kt` | The phone's sound mode, Do Not Disturb and volumes, and when they change                                                 |
| `PageAlarmModule.kt`                | What JavaScript can ask                                                                                                  |

## When a page is heard

| The phone is on                    | Android                                                               | Samsung                                          |
| ---------------------------------- | --------------------------------------------------------------------- | ------------------------------------------------ |
| Sound                              | Rings                                                                 | Rings                                            |
| Vibrate or Mute                    | Rings                                                                 | Silent: One UI starts no notification sound then |
| Do Not Disturb, alarms allowed     | Rings, with or without Do Not Disturb access                          | Rings, on Sound                                  |
| Do Not Disturb, alarms not allowed | Rings on `oncall_ringer`, the stand-in, on Sound and with that access | The same, unless the Mode lists its allowed apps |
| Do Not Disturb, total silence      | Silent                                                                | Silent                                           |

The Android column was measured on emulators. The Samsung column comes from One
UI 7 and 9's own code and from a person's report (#21022), not from a phone in
our hands: see [On a device](#on-a-device).

## Ringing until somebody answers

**Ring Until Answered** in the app's Settings is off until a person turns it
on. A critical page is then marked insistent (`Notification.FLAG_INSISTENT`),
and Android repeats its sound and vibration by itself: with the app closed, on a
phone in Doze, without a service or a permission. The preview of an alarm sound
plays once. Two pages at once are one alarm, the last page's. It ends when:

| What happens                                      | Who ends it         | The page                                     |
| ------------------------------------------------- | ------------------- | -------------------------------------------- |
| Somebody taps a page or a button under it         | `PageRinger`        | Goes, and any other page stays, silently     |
| Somebody opens the app, touches it or types in it | `PageRinger`        | Every page stays in the shade, silently      |
| Somebody swipes the page away                     | Android             | Goes                                         |
| Somebody opens the notification shade             | Android             | Stays                                        |
| Another app's notification makes a sound          | Android             | Stays: Android plays one sound at a time     |
| 10 minutes pass, as long as Android's Clock rings | `RingLimitReceiver` | Is put back silently: nobody has seen it yet |

A page that arrives while somebody is using the app keeps ringing for the few
seconds its banner is shown, so that a touch meant for the screen does not take
the banner away.

Silencing the phone while a page rings does not end it, and a volume key does so
on Android 17 but not on 8 and 10. Nothing tells the phone that somebody else
has answered the page. A Samsung phone on Vibrate or Mute stays silent here too.

Android goes on ringing for a page that is only updated to be silent, so
`PageRinger` takes the page away and posts it again without a sound. The app's
other notifications are posted silently while a page rings, since their sound
would end the ringing. Android does not tell the app that opening the shade has
ended it, so they stay silent until somebody answers the page or its 10 minutes
are over.

Android ends a sound and a vibration with the notification they belong to, and a
notification of another app can take them over from a page while they go on:

- **the sound**, when it arrives during a phone call, and before Android 10 on a
  phone on Mute or Vibrate as well;
- **the vibration**, before Android 16.

Answering the page would then end neither, and only the notification shade
would. So a second after a page has gone quiet, `PageRinger.endLeftovers()` ends
what is left of it. It replaces the vibration with one of its own that does not
move, and stops that. If an alarm still plays, it shows the page once more for a
second, with its sound: the sound belongs to that notification then, and ends
with it. An app cannot tell whose alarm it meets: another app's notification that
plays as an alarm at that moment goes quiet too, and before Android 16 an alarm
clock stops vibrating, but rings on.

## Rules to keep

- **The server keeps naming `oncall_critical`.** An older app has no other
  channel, and Android plays a push whose channel does not exist with default
  settings. The module maps the name, so it works with every server version,
  and a sound it does not know rings as the system default.
- **An old channel goes only once its successor is there**, and never while a
  page is showing on it. `AlarmChannels.alarm()` is the one place that takes
  one away.
- **A channel that has shipped never changes its sound or audio attributes.**
  Ship a new id, and carry over what the person changed, as `AlarmChannels`
  does.
- **`app.json` names `oncall_alarm` as the default channel**, for the pushes
  Google Play services draws itself without starting the app.
- **Expo's classes are extended here**: `ExpoFirebaseMessagingService`,
  `NotificationsService`, `ExpoPresentationDelegate` and
  `ExpoNotificationBuilder`. Expo declares its service and receiver with
  priority -1 so that an app's own come first. After an Expo upgrade the build
  says when a class has changed; repeat the checks on a device too.

## JavaScript side

`src/notifications/pageAlarm.ts` asks Expo for the module by name
(`OneUptimePageAlarm`). `prepareChannels()` makes the channels,
`readPageSound(channelId)` says what a page on that channel would do on this
phone now, and a `phoneChange` event says that the answer may have changed.
`readRingsUntilAnswered()` and `setRingsUntilAnswered()` hold the person's choice
of [Ring Until Answered](#ringing-until-somebody-answers), and `appIsUsed()`
ends the ringing (`src/App.tsx` calls it for what `src/auth/userActivity.ts`
counts as using the app).
`src/notifications/criticalAlerts.ts` turns the answer into words.

Android 7 has no channels: a push says itself how it sounds there, and the
module leaves it to Firebase. iOS plays critical pages as Critical Alerts and
the web build does not use the module.

## Checks

- JavaScript, with a stand-in for the module:

  ```bash
  npx jest src/notifications src/hooks src/__tests__/pageAlarmModule.test.ts
  ```

  The last suite runs Expo's own autolinking to show the module is linked into
  Android builds, and pins the names the Kotlin, the JavaScript, the manifest
  and the server share.

- Kotlin, with the app's Gradle build (Android SDK 36 and JDK 17):

  ```bash
  npx expo prebuild --platform android --no-install
  cd android
  ./gradlew :page-alarm:compileReleaseKotlin :page-alarm:testReleaseUnitTest :expo:compileReleaseKotlin
  ```

  `testReleaseUnitTest` runs `AlarmRulesTest`, plain Kotlin, and three suites
  that Robolectric runs with Android's own notification code (it fetches 200 MB
  the first time): `PageMessagingServiceTest`, a push that arrives with the app
  closed, opening and open; `PagePresentationDelegateTest`, from a push to the
  notification Android gets; and `PageRingerTest`. The last two ask Android
  whether it would play the page. `:expo:compileReleaseKotlin` compiles the module list
  Expo generates, which names `PageAlarmModule`. The **MobileApp Android
  Modules** workflow runs them for every change here.

## On a device

An emulator shows what Android does, not what a phone maker changed. Before a
release that ships a change here, on a Samsung phone and on one other Android
phone, with critical alerts on and the app closed (page yourself, or send a
test notification from User Settings > Notification Methods):

1. **Sound**: the page rings with the chosen alarm sound, as loud as the
   phone's alarm volume. Move the alarm volume: the next page follows it.
2. **Do Not Disturb on** (on the Samsung: Do not disturb, then the Sleep
   mode), the phone on Sound: the page rings.
3. **A Mode with a list of allowed apps** that leaves OneUptime On-Call out
   (Samsung: Modes and Routines), alarms allowed in it: the page rings. Then
   turn alarms off in it: note what happens, and that the app's Settings say
   alarms are silenced.
4. **Vibrate, then Mute**: the other phone rings. The Samsung stays silent,
   and the app's Settings say so while it is on either, with a button to its
   sound settings.
5. **Update**: install the build over 1.8.0, do not open it, put the phone on
   Mute and page yourself: the other phone rings, and Acknowledge and Escalate
   are under the page. Do it again on a phone where the sound or importance of
   the old "Critical On-Call Alerts" channel was changed first: the change is
   kept.
6. **The phone's settings**, Apps > OneUptime On-Call > Notifications: one
   channel per alarm sound, none twice.
7. **The app open**: a page rings the same way, and so does the preview of
   each sound under Settings > Alarm Sound. A page that arrives while the app is
   just opening rings too.
8. **Ring Until Answered** on, the app closed, the phone locked: the page rings
   until you pick up the phone and swipe it away, tap it or press Acknowledge,
   and by itself for 10 minutes. After that it is still in the shade. Page
   yourself twice: one alarm, and answering a page ends it. With the app open,
   Send Test Page rings until you tap the page or touch the app. On Vibrate,
   have another app notify you while a page rings, and once more during a phone
   call: answering the page still ends the vibration and the sound.
