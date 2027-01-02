# `@oneuptime/react-native-replay`

Privacy-first session replay for React Native. The SDK samples the native view
hierarchy into synthetic rrweb events and sends them through OneUptime's normal
session-replay ingest pipeline. It records layout, tightly allowlisted visual
styles, navigation, touches, custom events, and JavaScript errors without
capturing screenshots or readable native text.

## Requirements

- React Native 0.73 or newer.
- `@react-native-async-storage/async-storage` installed in the application.
- A OneUptime RUM application with session replay enabled.
- An ingestion key: the app's **Mobile** key, the one its OpenTelemetry SDK
  already sends with, or a **Browser** key that lists the app as
  `app://com.example.yourapp`.
- The Android application ID or iOS bundle ID added to that application's
  replay origin allowlist as `app://com.example.yourapp`.

This package contains native modules. **Expo Go is not supported.** Expo apps
must use a development build or EAS build after prebuild. Bare iOS apps must
run `pod install` (or `npx pod-install`) after installation. Android and iOS
modules autolink on supported React Native versions.

```sh
npm install @oneuptime/react-native-replay \
  @react-native-async-storage/async-storage
npx pod-install
```

## Start recording

Wrap the application root so the SDK can register one non-collapsable native
root and observe bubbling touch events. The provider can start the default
client for you:

```tsx
import {
  OneUptimeReplayProvider,
  ReplayMask,
} from "@oneuptime/react-native-replay";

export default function App() {
  return (
    <OneUptimeReplayProvider
      options={{
        host: "https://oneuptime.example.com",
        token: "YOUR_TELEMETRY_INGESTION_KEY",
        appIdentifier: "YOUR_RUM_APPLICATION_IDENTIFIER",
        mobileAppIdentifier: "com.example.checkout",
        userRef: "support-user-42", // optional record-next-session target
      }}
    >
      <RootNavigator />
    </OneUptimeReplayProvider>
  );
}
```

`mobileAppIdentifier` is the installed binary's Android `applicationId` or
iOS bundle identifier. It is canonicalized to lowercase and must contain at
least two reverse-DNS labels. `appIdentifier` is the OneUptime RUM application
identifier; the two identifiers are intentionally different. With a Mobile
key, `appIdentifier` is the key's Pinned Service Name: a Mobile key records
only the app it is pinned to, and a recording for any other application is
refused with a `403`, which stops the recorder. A Browser key with a Pinned
Service Name is held to its application in the same way.

For manual lifecycle control, omit `options` from the provider and use the
singleton:

```ts
import OneUptimeReplay from "@oneuptime/react-native-replay";

await OneUptimeReplay.start({
  host: "https://oneuptime.example.com",
  token: "YOUR_TELEMETRY_INGESTION_KEY",
  appIdentifier: "YOUR_RUM_APPLICATION_IDENTIFIER",
  mobileAppIdentifier: "com.example.checkout",
  appName: "Checkout", // optional metadata override
  appVersion: "2.4.1", // optional metadata override
  userRef: "support-user-42", // optional targeting reference
});

await OneUptimeReplay.stop();
```

`host` must be an HTTP(S) origin, not a URL with credentials, a path, query,
or fragment. The SDK fetches policy before capturing and fails closed if the
policy request or native bridge is unavailable.

## Privacy model

Mobile replay is deliberately stricter than web replay:

- `<Text>` content and `<TextInput>` values are never read by native code and
  never appear in an event, regardless of the web masking policy.
- `<ReplayMask>` is a hard traversal boundary. The wrapper's frame becomes one
  opaque placeholder and no descendant is visited.
- Images, WebViews, Skia, Metal/OpenGL, Canvas, SurfaceView, and TextureView
  content is opaque. Only the containing frame is recorded.
- Native output is allowlisted to parent-relative geometry, canonical hex
  background/border colors, bounded border width/radius, opacity, and z-order.
  Accessibility content, arbitrary props, pixels, and developer test IDs are
  not serialized.
- Error messages and stacks can quote user input, so v1 records the JavaScript
  error type only when it is a built-in safe name and a fixed `[masked]`
  marker, never a custom name, original message, or stack.

Use `ReplayMask` for any subtree whose mere shape or presence should not be
recorded:

```tsx
<ReplayMask>
  <PaymentCard />
</ReplayMask>
```

## Consent

When policy requires explicit consent, capture stays only in the bounded
in-memory pre-roll until the host grants consent. Nothing is persisted or sent
before that call.

The first policy request is always anonymous. `grantConsent()` always refreshes
the current policy before anything is persisted or sent. If `userRef` is
supplied, the SDK only includes it in a targeting refresh after the anonymous
policy says consent is not required, or during that post-consent refresh. A
failed or disabled fresh policy stops recording rather than falling back to the
older anonymous policy.

```ts
await OneUptimeReplay.grantConsent();
await OneUptimeReplay.revokeConsent();
```

Revocation stops capture and clears the in-memory buffer, session identifier,
anonymous visitor identifier, AsyncStorage outbox, and the product analytics
events kept unsent. It clears what an earlier launch of the app kept as well,
whether or not this one is recording, and also before `start()`. A later grant
starts a new visit.

## Identity, tags, events, and routes

```ts
OneUptimeReplay.identify("support-user-42", {
  plan: "enterprise",
  role: "admin",
});

OneUptimeReplay.setTags({ build: "2026.09.13", experiment: "checkout-b" });
OneUptimeReplay.addTag("region", "eu-west");
OneUptimeReplay.track("checkout_opened", { cartSize: 3 });
OneUptimeReplay.metric("cart.value", 42.5, { currency: "EUR" });

// Call from the navigation container's state-change callback.
await OneUptimeReplay.setRoute("/checkout?payment_token=discarded");
```

Calling `identify()` before `start()` preserves that reference for the
consent-safe targeting refresh. A non-empty `userRef` passed to `start()` takes
precedence over an earlier pre-start `identify()` call. Changing or clearing
the normalized reference while recording seals the previous user's replay and
starts a new session before applying the new identity. The SDK immediately
revalidates targeting for the new reference; a target or manual trigger from
the old user never carries into the new session.

Identity and traits are sent only when the RUM application's policy enables
user-identity capture. Under mobile's mandatory `MaskAllText`, trait values,
custom-event property values, and manual-capture reasons use the same coarse
text masks as the browser recorder. Event names and the explicitly supplied
user reference stay readable. So does a custom-event property or metric
attribute whose key the application lists under **Readable event
properties** on its Replay Policy page, while its value is a short token
(letters, digits and `_ . : / -`, at most 32 characters); any other value
under that key is still masked, and traits always are. Tag values deliberately stay readable and
searchable, matching the browser contract; do not use tags for secrets or
personal data. Data Security reads an app's session tags as it reads a
browser's, at `sessions.tags.<key>`, and log scrub rules for every service
hide what they match in new sessions' tags at ingest. All
maps remain count/length bounded. Routes always drop query strings and
fragments and are stored as `app://com.example.checkout/checkout`. The
remaining path stays readable, so pass stable screen templates rather than
account names, order numbers, or other sensitive path values.

## Product analytics events and metrics

With **Send product analytics events** on for the RUM application (its
**Analytics Settings** page in OneUptime), the SDK also sends the
application's product analytics: the session's start, each screen
`setRoute()` names as a page view, every `track()` event, and the numbers
the app measures with `metric()`:

```ts
OneUptimeReplay.track("checkout_opened", { cartSize: 3 });
OneUptimeReplay.metric("cart.value", 42.5, { currency: "EUR" });
```

They feed the application's **Events**, **Funnels** and **User Retention**
pages, and a `metric()` point is a point of a metric of the application's,
for charts, dashboards and Metrics monitors. They follow the browser
recorder's contract (`Common/Types/Rum/ProductAnalyticsEvents.ts`, copied
in `src/ProductAnalyticsContract.ts` and held to it by `ContractParity`):

- **Every session, recorded or not.** The replay sample and the recording
  budgets decide which sessions are recorded, not which are counted: a
  session they leave out still sends its events (`start()` still resolves
  `false` for it, as before), and those events are what keeps its session
  alive.
- **Consent.** When the policy requires consent, events wait for
  `grantConsent()`, at most 500 of them, and are then filed under the
  session the grant opens; `revokeConsent()` drops them.
- **Masked as the recording is.** The SDK always masks text, so property,
  attribute and trait values arrive masked; event names, keys and metric
  values are sent as written. A screen is its scrubbed route. A property or
  attribute whose key the application lists as a readable event property
  keeps a short token value as written, as the recording's marker does.
- **Small batches.** Every 5 seconds and as the app leaves the foreground,
  at most 100 events and 100 metric points each, one session's and one
  person's per batch. A failed batch is retried with backoff up to 5 minutes
  (a `Retry-After` is honoured up to 300 seconds), at once when the app
  returns to the foreground or a `connectivity` source says the device is
  back online, and nothing is tried while it says the device is offline.
  A batch sent again says when it was sent again, so its events are filed
  when they happened. A 204, 400, 401, 403 or 404 stops them until the next
  `start()`, and drops what was held.
- **Kept across a relaunch.** What has not been sent is also kept in
  AsyncStorage, under its own key: an app used offline (on a plane, in a
  tunnel) and then killed, or stopped by the system in the background, sends
  those events and metric points after its next `start()`, under the session
  and the person they happened under, and the batch that was on its way
  under its own id. It is written a second after a change and at once as the
  app leaves the foreground, holds at most 500 events and 500 metric points
  in at most 512 KB (the oldest left out first), and drops what is older
  than the server's 3 days before sending. Nothing held before a required
  consent is written, and `revokeConsent()` - or a policy that starts
  requiring consent - deletes it.
- **The context** is the one recorded sessions are filed under: `mobile`,
  or `tablet` from a shorter side of 600 points; the system the native
  module names; and the `appVersion` start option, or the binary's own.
- **Diagnostics.** `getDiagnostics().productAnalytics` reports `state`
  (`off`, `on`, or why they stopped), `pending` (what waits to be sent,
  what a relaunch brought back included) and `dropped` (events dropped
  because too many waited, or they waited longer than 3 days); the codes
  `analytics-started`, `analytics-restored`, `analytics-store-unreadable`,
  `analytics-stopped`, `metric-analytics-off`, `metric-name-refused` and
  `metric-value-refused` say what happened.

`metric()` sends nothing while the events are off for the application.

## Manual and error capture

```ts
await OneUptimeReplay.captureSession("support-request");

try {
  await submitOrder();
} catch (error) {
  await OneUptimeReplay.captureError(error);
  throw error;
}
```

React Native's existing global JavaScript error handler is chained only when
it can be safely restored. The SDK never takes ownership of an application
handler it cannot restore. In error-triggered mode a bounded 60-second/2 MiB
pre-roll is uploaded after a manual or JavaScript error trigger.

## Frustration signals of your own

A RUM application can name signals of its own on its **Frustration Signals**
page in OneUptime, and this SDK detects four kinds of them with no code change:

| signal | fires when                                                                                                                                                           |
| ------ | -------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| tap    | a tap lands on a view whose `testID` is the one named, or starts with it when the pattern ends in `*` (`product-card-*`), or on anything inside it (case is ignored) |
| page   | `setRoute()` moves to a route whose path matches the pattern (`*` stands for any characters; case, query and fragment are ignored)                                   |
| event  | `track()` is called with that event name (case is ignored)                                                                                                           |
| error  | a JavaScript error or `captureError()` carries a message containing the given words (case is ignored)                                                                |

A hit is recorded as a marker carrying the signal's **name** only - never the
route, the event's properties, the error's text or a view's `testID`, which
are only compared on the device - and counted on the chunk. A tap signal's
marker also says where on the screen the tap was, as the recorded touch does,
except on a view inside a `ReplayMask`, an image, a web view or another view
the replay never records. A signal that counts as frustration starts the
upload in error-triggered mode, like an error. The same name fires at most
once a second, and a chunk holds at most 50 markers. Nothing is detected while
capture is paused because nobody is using the app.

A tap is a touch that ends within 10 points of where it started, on the view
it started on: a finger that slides further was scrolling. Give the views you
want to name a `testID` (`<Pressable testID="pay-button">`): the SDK reads the
touched view's `testID` and those of the views around it from the native
module, so a tap on a label inside a named button is a tap on the button. A
binary built with an older version of this SDK's native code (a JavaScript-only
over-the-air update) detects no tap signal and records everything else as
before.

Signals that react to a click on an element are CSS selectors on a web page,
and the built-in rage, dead and error clicks and refresh rage are about a mouse
on a web page: the browser recorder detects those, and this SDK leaves them out.

## Diagnostics

```ts
const diagnostics = OneUptimeReplay.getDiagnostics();
// status, sessionId, sampled, triggered, consentState, pendingEvents,
// productAnalytics, events
```

Diagnostics contain recorder decisions and fixed reason codes, not view text.
Pass `debug: true` at startup to mirror those codes to the development console.
Where OneUptime refused the recorder (`config-disabled` with a reason such as
`config-http-403`, `transport-disabled`, `analytics-stopped`), `message` holds
the server's own sentence: which key or origin is at fault, and what to change.
`status` is `"paused"` while capture is paused because nobody is using the app,
and while a session that ended idle waits for the user to come back (see
[Durability and lifecycle](#durability-and-lifecycle)). The codes
`idle-paused`, `idle-resumed` and `session-ended-idle` mark those transitions.

Use the current consented session ID to correlate the application's own traces
and logs with replay. The listener fires immediately when a session exists,
again on every rotation, and with `null` when capture stops, consent is
withdrawn, or the session ends idle (the next session's ID arrives when the
user is back, or with `captureSession()`):

```ts
const unsubscribe = OneUptimeReplay.onSessionChange((sessionId) => {
  updateOpenTelemetryResource({ "session.id": sessionId });
});

const sessionId = OneUptimeReplay.getSessionId();
unsubscribe();
```

For independent clients or tests, instantiate `new MobileReplayRecorder()` and
pass it to `<OneUptimeReplayProvider recorder={client}>`.

## Durability and lifecycle

The SDK takes a view-tree sample every 500 ms, creates a full checkout at
least every 60 seconds, and closes a chunk at 15 seconds or 256 KiB. On
Android, a sample of a screen whose window has not drawn since the last one is
skipped: the view tree is not walked and nothing crosses the bridge, and the
recording is the same, since an unchanged screen adds nothing to it. Checkouts
always read the screen in full. iOS, and an Android build whose native module
predates this (under an over-the-air JavaScript update), walk the view tree at
every sample. Chunks are
gzip-compressed with `fflate.gzipSync`. Each chunk is placed in an ordered,
bounded AsyncStorage outbox before POST and removed only after a terminal
server response. AppState backgrounding records visibility, closes the current
chunk, drains the outbox only when policy and consent permit uploading, and
pauses sampling; foregrounding resumes with a fresh full snapshot.

Five minutes without input pauses capture altogether, so an app left on
screen costs neither battery nor upload. The open chunk closes with an
`oneuptime.idle-paused` marker and the sampler stops: nothing is sampled,
checked out, uploaded or recorded until someone is back. Events the app raises
meanwhile (`track()`, `setRoute()`, JavaScript errors) are dropped, not queued,
and an error while paused triggers no upload. Input - a touch, the soft
keyboard showing or hiding, or the app returning to the foreground - resumes
the same session on a fresh full snapshot followed by an
`oneuptime.idle-resumed` marker, so the player shows the gap as unrecorded
rather than as a screen that sat still.

Thirty minutes with no touch and no recorded SDK call ends the session at that
last activity - for a paused session, at the pause, where its footage ended -
so time in the background or paused is never added to the end of a session,
and nothing is sent dated after it. No session starts while nobody is there:
the user's next touch, keyboard, return to the foreground, or
`captureSession()` starts a new one on a fresh full snapshot.

Keystrokes on the soft keyboard reach no view the SDK can observe, so the
keyboard itself stands in for them: its showing and hiding count as input, and
capture never pauses while it is up, however long someone types. (The
30-minute session rollover does not depend on it.)

`captureSession()` while paused resumes capture at once, on a fresh snapshot
with the `oneuptime.idle-resumed` marker and then its own marker behind it; if
the session has already ended idle, it starts the next session first and the
marker lands there. Under the error/frustration trigger it also starts the
upload, opening on that snapshot. It is not input, so if nobody is there the
next check pauses capture again.

Policy is revalidated without HTTP-cache reuse before every foreground resume,
after identity changes, and at five-minute intervals while the app remains
active. An explicit disable takes effect before more capture; a transient
network failure outside the consent transition keeps the last valid policy and
retries on the next bounded refresh cadence. Consent grants always fail closed
when a fresh policy cannot be obtained.

The SDK never sets a browser `Origin` header. It sends
`x-oneuptime-replay-recorder-kind: rn-view-tree` and the mobile app identifier;
the server validates the identifier and synthesizes its exact `app://` origin.

## Offline mode

Recording never depends on the network. An app that loses its connection
keeps recording into the outbox and uploads the whole backlog, in order, when
the connection returns; an app killed while offline uploads it on its next
launch.

- **An outage costs a chunk nothing.** A request that never reaches the
  server (no connection, or a 10 s timeout) keeps the chunk without spending
  one of its three attempts, and is retried after 5 s, 15 s, 30 s and then
  every minute for as long as the outage lasts. A throttle (`429`, or any
  answer carrying `Retry-After`) is waited out the same way. Only a server
  that answers with an error spends attempts. New chunks are stored, not
  posted, while a retry is pending.
- **The outbox survives long outages.** Each chunk is stored gzip-compressed
  under its own AsyncStorage key (Android cannot read back a value larger
  than 2 MB, so the earlier single-key outbox lost everything once a backlog
  outgrew that). It holds up to 240 chunks and 3 MB of compressed data - an
  hour or more of recording - and evicts the oldest past either bound. A
  queue written by an earlier SDK version is migrated on first use.
- **An app launched offline still records.** The last policy the server gave
  is remembered (per host, application and ingestion key) and used when the
  config request gets no answer - never when the server answers that replay
  is off, which deletes it. It is never older than three days, never a
  "targeted" capture, never written before a required consent, and is
  forgotten when consent is withdrawn. The policy is fetched fresh as soon as
  the connection is back.
- **Uploads resume by themselves.** Returning to the foreground retries the
  backlog at once. Pass a connectivity source to stop every attempt while the
  device reports it is offline and to upload the instant it reports it is
  back - with `@react-native-community/netinfo`:

  ```tsx
  import NetInfo from "@react-native-community/netinfo";

  OneUptimeReplay.start({
    // host, token, appIdentifier, mobileAppIdentifier...
    connectivity: {
      subscribe: (listener) =>
        NetInfo.addEventListener((state) => listener(state.isConnected)),
    },
  });
  ```

- **The timeline stays true.** Each chunk's `clientSendUnixMs` is stamped when
  it is actually sent, so the server knows how long it waited (up to the
  three-day offline delay) and places the recording where it happened.
- Diagnostics report `chunk-network-failure`, `back-online`,
  `network-offline` / `network-online`, `config-from-cache` and
  `outbox-overflow`.

## Fidelity limitations

- Reanimated/UI-thread animations are sampled, not frame-accurate.
- Image pixels, WebView content, Skia, Metal/OpenGL, and other drawing surfaces
  replay as disclosed opaque rectangles.
- JavaScript errors are captured reliably. Hard native crashes may terminate
  the process before JavaScript can close or upload a chunk and are not a
  reliable session-replay trigger.
- Mobile operating systems may suspend networking immediately after an app
  enters the background. Unacknowledged chunks remain in AsyncStorage for the
  next launch.
- This is a wireframe replay, not a screenshot or video recording.
- Touches beginning in a `ReplayMask`, image, WebView, Skia/canvas, or other
  opaque surface are discarded for the entire pointer sequence. If a gesture
  crosses into one later, that touch and the remainder of its pointer sequence
  are discarded. If current native target ancestry or the coordinate basis
  cannot be verified, touch telemetry fails closed and is discarded.

## Package development

```sh
npm run compile
npm test
npm run build
npm pack --dry-run
```

`prepack` and `prepublishOnly` both build ESM, CommonJS, source maps, and TypeScript
declarations. The published package contains those artifacts plus Android and
iOS native sources, the podspec, autolinking configuration, and this README.
