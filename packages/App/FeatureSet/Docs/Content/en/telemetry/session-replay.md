# Session Replay

Session Replay records what real users saw in your web or React Native app, and plays it back next to the errors, traces and logs of the same session. You add one script tag, choose what is masked, and watch any session from its RUM application.

:::cards
- [How it works](#how-it-works): A loader, a policy and a recorder that uploads as it goes.
- [Install](#install): One script tag on every page, or the React Native SDK.
- [Privacy](#privacy): What is masked, consent, and who may send recordings.
- [Correlating with your other telemetry](#correlating-with-your-other-telemetry): Backend traces, logs and errors, linked with no code.
- [Watching a session](#watching-a-session): The session list, the Users page, user flows and the player.
- [Recording health](#recording-health): Why nothing arrives, and alerts before a budget runs out.
:::

## How it works

The script on your page is a small loader. It checks the browser's privacy signals, fetches the application's policy from OneUptime, and only then loads the recorder, which masks the page as it records it and uploads it in chunks while the user is active.

```mermaid title="From a page load to a recording you can watch"
flowchart TB
    page["Your page loads<br/>the script tag"] --> dnt{"Do Not Track<br/>or GPC signal?"}
    dnt -->|"Yes"| none["Nothing is<br/>recorded"]
    dnt -->|"No"| policy["The loader fetches<br/>the policy"]
    policy --> recorder["The recorder masks<br/>and records the page"]
    recorder -->|"Chunks while the<br/>user is active"| ingest["OneUptime"]
    ingest --> player["Session list<br/>and player"]
```

By default every session is recorded and uploaded as it happens, not only the ones that broke. The sessions where nothing threw are where you find the checkout nobody completed, the form everybody abandoned and the page a customer says "looked wrong".

To store less, two settings of the application's policy work together:

| Setting | Default | What it changes |
| --- | --- | --- |
| **Sample percentage** | 100 | How many sessions are eligible at all. Halve it and you halve both the bytes stored and the end-user data at rest. The decision is made once per session from a hash of the session id, so a session is never half-recorded. |
| **When to upload a recording** | _Always_ | Set to _On error or frustration_, the recorder keeps a rolling buffer in memory and uploads only when something goes wrong. A recording then exists for nearly every failed session at roughly 15x less cost than recording everyone, but you cannot watch a session that did not fail. |

## Before you begin

- A RUM application. Create one under **Products → Resources → Real User Monitoring**, or let your telemetry create it: see [Managing Applications](/docs/rum/applications).
- A **Browser** ingestion key, from **Project Settings → Telemetry & APM → Ingestion Keys**. A Browser key works only from the origins you list on it: see [Set your allowed origins in production](#set-your-allowed-origins-in-production). A React Native app sends with the **Mobile** key it already ships instead.
- **The Growth plan, on OneUptime Cloud.** On a lower plan nothing is recorded, and nothing is billed for Session Replay. Recording starts by itself once the project is on the plan, and stops when it leaves it: recordings made until then are kept for their retention, and open again on a plan that includes them. A self-hosted server needs no plan.

Session Replay is on by default on OneUptime Cloud. A self-hosted server offers it once its operator turns it on: see [Self-hosted notes](#self-hosted-notes). Its settings are in three places:

| Where | What is there |
| --- | --- |
| The application's **Replay Policy** page | The policy (recording, masking, consent, tracing and limits), a **Recording health** summary, the **What a recording contains** card, the **Test your installation** panel and **Record a specific user's next session**. |
| The application's **Health** page | Whether recordings arrive, and why not when they do not. See [Recording health](#recording-health). |
| **Real User Monitoring → Settings → Session Replay** | The project-wide switch that stops every application at once, and a read-only list of every application's policy. |

## Install

Add one script tag to every page you want to record.

:::steps
### Create a Browser key

Under **Project Settings → Telemetry & APM → Ingestion Keys**, click **Create Ingestion Key**, pick **Browser** as the **Key Type** and list your site's origins in **Allowed Origins**. Then copy the key's **Secret Key**. A Browser key is meant to be public: it works only from the origins you list, sends only browser telemetry and session replays, and is rate-limited. Never put a Server key in a page. [Browser Setup](/docs/rum/browser-setup#set-it-up) shows each screen.

### Add the script tag

Put the tag on every page, with your key and your application's identifier:

```html
<script
  src="https://oneuptime.com/telemetry/session-replay/v1/recorder.js"
  data-oneuptime-token="YOUR_TELEMETRY_INGESTION_KEY"
  data-oneuptime-app-identifier="storefront-web"
  crossorigin="anonymous"
  async
></script>
```

`data-oneuptime-app-identifier` must match the RUM application's identifier, the same value you use for `service.name`. The application's **Documentation** page, in the **Session Replay** section of its side menu, shows this snippet with both values filled in, with Next.js / React and Google Tag Manager versions of it.

### Check that recordings arrive

Open one of your pages and click around for a few seconds. Within a minute or so, the session is on the application's **Session Replay** page, marked **Recording now**. If it is not, the application's **Health** page says why: see [Recording health](#recording-health).
:::

The script at `/v1/recorder.js` is a small loader. It checks Do Not Track, fetches your application's policy, and only then loads the recorder build the policy names; each build has an address of its own, which the browser keeps. When your page does not name its visitor (no `data-oneuptime-user-ref` or `userRef`), the browser keeps the policy too, for up to a minute, so a change to it reaches new page loads within two minutes. A page that names its visitor fetches the policy on every load, and a page that is already recording keeps the policy it started with.

### Script tag attributes

| Attribute | Required | What it does |
| --- | --- | --- |
| `data-oneuptime-token` | Yes | Your telemetry ingestion token. |
| `data-oneuptime-app-identifier` | Yes | The RUM application's identifier. |
| `data-oneuptime-host` | No | The OneUptime origin. Derived from the script's own `src` when omitted, so you only need it when you proxy the script through your own domain. |
| `data-oneuptime-user-ref` | No | The end-user reference known at page load (a user id, never an email you would not want stored). The same thing `identify()` sets later; it is the only form that works for [Record a specific user's next session](#recording-a-specific-users-next-session). |
| `data-oneuptime-respect-do-not-track` | No | Defaults to honouring Do Not Track and Global Privacy Control. Set it to `"false"` to record regardless of the signal; see [Do Not Track](#do-not-track). |
| `data-oneuptime-debug` | No | `"true"` prints the recorder's decisions to the console. See [Session Replay Troubleshooting](/docs/rum/session-replay-troubleshooting). |
| `data-oneuptime-offline-storage` | No | Set it to `"false"` to keep chunks recorded while the visitor is offline in memory only, instead of also in the browser's IndexedDB. See [Offline mode](#offline-mode). |
| `data-oneuptime-app-version` | No | Your app's version, such as `2.3.1`, up to 64 characters. Product Analytics breaks users and sessions down by it. |

The same options can be supplied on a global instead of the tag, which is what tag managers and bundled installs use:

```js
window.__ONEUPTIME_SESSION_REPLAY__ = {
  host: "https://oneuptime.com",
  token: "YOUR_TELEMETRY_INGESTION_KEY",
  appIdentifier: "storefront-web",
  userRef: "user-123", // optional
  appVersion: "2.3.1", // optional; Product Analytics breaks users and sessions down by it
  respectDoNotTrack: true, // optional
  debug: false, // optional
  offlineStorage: true, // optional; false keeps offline chunks in memory only
  maskAllText: false, // optional; true masks all text, whatever the policy says
  blockSelectors: [], // optional; added to the policy's block selectors
};
```

### What a healthy install looks like

Open DevTools → Network and filter for `session-replay`. A working page makes:

1. **One `GET .../session-replay/v1/config`** per page load — the policy fetch.
2. **A `POST .../session-replay/v1/chunk` about every 15 seconds while the user is doing something**, or sooner when 256 KB of events have accumulated. An idle tab produces no events and therefore no POST at all: move the mouse or click before you judge an install from the Network tab.
3. When the tab is hidden, and again when the page goes away, one `POST` sent with `keepalive`. The page going away — the tab closed, reloaded or navigated to another page, or the page put into the browser's back/forward cache (every `pagehide`) — marks it final, which tells OneUptime that tab's recording is over; a page the user brings back from the back/forward cache records on as a new tab of the same session. A tab that is merely hidden stays open, so the recording continues when the user comes back to it. Its whole body stays under 56 KB — the recorder's share of the browser's 64 KB per-origin keepalive quota — and it can carry several chunks as frames of that one request: the closing chunk, the pieces a large closing chunk was cut into (at most 48 KB of events each, so the frame header still fits), and any chunk that was still waiting to be retried. A chunk already larger than that budget when the tab is merely hidden goes out on the ordinary path instead, while the page is still alive to send it.

Under the _On error or frustration_ trigger, step 2 does not happen until a trigger fires — see [Troubleshooting](#troubleshooting).

## Install in React Native

The React Native SDK records the native view hierarchy as rrweb-compatible synthetic events, so mobile recordings open in the same session list and player as web recordings. It does not take screenshots. The player labels each recording as a React Native app, and its **Fidelity** tab explains the native surfaces that could not be represented.

:::steps
### Install the SDK

The SDK supports iOS and Android React Native applications. Install it with its persistent-outbox peer dependency:

```bash
npm install @oneuptime/react-native-replay @react-native-async-storage/async-storage
```

For a bare iOS project, run your normal CocoaPods install after adding the packages; current React Native versions autolink Android without manual registration. The recorder has its own view-tree native module in addition to Async Storage, so Expo projects must use a custom development or production build (for example EAS Build or a prebuild). Expo Go cannot run this SDK because neither native module can be added to the fixed Expo Go binary.

### Start the recorder and wrap your app

Start the singleton once, then place the provider above the part of the app you want to record:

```tsx
import {
  OneUptimeReplay,
  OneUptimeReplayProvider,
} from "@oneuptime/react-native-replay";

OneUptimeReplay.start({
  host: "https://oneuptime.com",
  token: "YOUR_TELEMETRY_INGESTION_KEY",
  appIdentifier: "storefront-mobile",
  mobileAppIdentifier: "com.example.storefront",
  appName: "Storefront", // optional, shown in session details
  appVersion: "4.2.0", // optional, shown in session details
});

export default function App() {
  return (
    <OneUptimeReplayProvider>
      <Navigation />
    </OneUptimeReplayProvider>
  );
}
```

`token` is the app's **Mobile** key, the one its OpenTelemetry SDK sends with, and `appIdentifier` is the RUM application identifier: the key's **Pinned Service Name**, since a Mobile key records only its own app. `mobileAppIdentifier` is the Android application id or iOS bundle identifier shipped in the binary, not a display name. Use the same value in the [`app://` allowlists](#set-your-allowed-origins-in-production). The SDK fetches the application's Replay Policy from `host`; sampling, trigger, consent, retention and upload budgets remain server-controlled.
:::

The provider owns a non-collapsable native root and records its view tree and touch start/move/end events. If you already construct recorder instances yourself, pass one with `<OneUptimeReplayProvider recorder={recorder}>`. `MobileReplayRecorder` is also exported for isolated or multi-client integrations; most apps should use the singleton.

### React Native API

Import `OneUptimeReplay` directly, or call `useOneUptimeReplay()` below the provider. The singleton exposes:

| Method | What it does |
| --- | --- |
| `start(options)` | Fetch policy and start capture. Required options are `host`, `token`, `appIdentifier` and `mobileAppIdentifier`; `appName` and `appVersion` are optional display metadata, and `connectivity` is an optional network-state source for [offline mode](#offline-mode). |
| `stop()` | Flush what can be sent, stop capture and detach lifecycle handlers. |
| `identify(userRef, traits?)` | Attach the signed-in user and optional traits, subject to **Capture end-user identity**. |
| `setTags(tags)` / `addTag(key, value)` | Replace all searchable session tags, or add one tag without replacing the others. |
| `track(name, properties?)` | Put an application event on the replay timeline. With product analytics events on, it is also an event the application's [Product Analytics](/docs/rum/product-analytics#send-events-and-metrics) pages count, from every session, recorded or not. |
| `metric(name, value, attributes?)` | With product analytics events on, send a number the app measured as a point of a metric of the application's. Its attribute values are masked. |
| `setRoute(route)` | Record a sanitized logical screen or route after navigation. Call it from your navigator's route-change callback. With product analytics events on, each new screen is also a page view. |
| `captureSession(reason?)` | Under _On error or frustration_, upload the rolling buffer for an app-specific reason such as a user tapping “Report a problem”. |
| `captureError(error)` | Record a handled JavaScript error and activate error-triggered capture. |
| `grantConsent()` / `revokeConsent()` | Allow uploads, or immediately clear the in-memory buffer, stored outbox, session and visitor id. A later grant starts with fresh identifiers. |
| `getSessionId()` / `onSessionChange(listener)` | Read or subscribe to the current consented replay session id for trace and log correlation. The listener also receives `null` when capture or consent ends. |
| `getDiagnostics()` | Return recorder state and recent decisions without returning captured view content. |

The SDK listens to React Native `AppState`: backgrounding closes and drains consented events, while pre-consent footage remains only in memory. Before foreground capture resumes, the SDK refreshes policy without using a cached response. It also refreshes policy periodically while active, so disablement, consent, sampling, targeting and identity changes take effect in a long-lived app. Call `stop()` when your integration is permanently torn down; ordinary screen navigation should use `setRoute()` rather than stopping and starting the recorder.

**When a mobile session ends idle.** Five minutes without input already pauses capture (see [Idle time](#idle-time)). Thirty minutes with no touch and no recorded SDK call (`track()`, `setTags()`, `identify()` and the like, made while capture was running) ends the session. It ends at that last activity, or for a paused session at the pause, where its footage ended — not when the app comes back or the recorder notices — so time spent in the background or paused is never added to the end of a session. An app left open in the foreground does not start a new session every half hour. The next session starts when the user is back: their first touch, the soft keyboard showing or hiding, the app returning to the foreground, or a `captureSession()` call. It opens on a fresh snapshot of the screen. Until then `getSessionId()` returns `null` and `onSessionChange()` is called with `null`. Errors, navigation and `track()` calls in between are not recorded.

To correlate mobile telemetry with a replay, subscribe with `onSessionChange()` and set the returned value as the `session.id` attribute in your OpenTelemetry instrumentation. Replace that attribute whenever the callback fires, including clearing it when the value is `null`. The replay SDK does not patch native networking or mutate an OpenTelemetry provider itself.

### React Native privacy and masking

Mobile capture is deliberately stricter than the web masking modes. Native UI text, accessibility values, input values and image pixels are never serialized; the server receives a structural wireframe even when the application's web masking mode would allow readable text. Caller-supplied metadata such as user references, event names, routes and searchable tags follows the API contract, so do not put secrets in those fields. Wrap an especially sensitive subtree in `<ReplayMask>` to replace that region with a privacy placeholder while preserving the surrounding layout.

Consent is not inferred from an operating-system permission or your consent banner. Under _Require explicit_, call `grantConsent()` only after your app has the required consent. Calling `revokeConsent()` drops both queued and persisted unsent data as well as the identifiers that could link a later session to the revoked one.

The mobile recorder captures view bounds and types, touch locations, logical routes, custom events and JavaScript errors. These limits are always disclosed in the player's Fidelity tab:

- Native `Image` pixels are opaque; only the frame is represented.
- `WebView` contents are outside the React Native tree. Install the web recorder inside the hosted page if it needs its own recording.
- Canvas, Skia, OpenGL, maps, camera previews, video and other custom-drawn surfaces are opaque.
- Touch paths inside `ReplayMask` or an opaque surface are not recorded. The native bridge checks the live touch target and its ancestors, and suppresses the gesture if that privacy check cannot be completed.
- Reanimated, native-driver and UI-thread animations are sampled at view-tree snapshots, not reproduced frame by frame.
- Native crashes that terminate JavaScript before it can flush need a native crash SDK; `captureError()` covers handled JavaScript errors, not process-level crash dumps.

## Identify your users

Every session is anonymous until your page says who it belongs to. Without that, the list can still group the sessions of one browser under an anonymous visitor id (see [Anonymous visitors](#anonymous-visitors) below), but nothing names the person or links their second browser to their first. Call `identify()` as soon as you know, or queue it before the script has loaded — either way it is applied before the first chunk is uploaded, so the session is searchable by user from the moment it appears:

```js
// After the script has loaded:
OneUptimeReplay.identify("user-123", { plan: "pro", tenant: "acme" });

// Or at any time, whether or not the script has loaded yet:
(window.OneUptimeReplayQueue = window.OneUptimeReplayQueue || []).push([
  "identify",
  "user-123",
  { plan: "pro", tenant: "acme" },
]);
```

- The reference is what the session list shows and what `user:` searches match. The traits are shown in the player header and on the session's details panel.
- **The identity belongs to the session, not just the page.** A session spans every page load and every tab of the visit, and once any page of it calls `identify()` the whole session is that user's — the pages before the sign-in included, since they are the same visit. Every later page and tab of the session names the user too, even one that never calls `identify()` itself: the sign-in redirect's landing page, a link opened in a new tab. While **Capture end-user identity** is on the recorder remembers whose the current session is in `localStorage` under `oneuptime.replay.user` — the session id and the reference, nothing else, and under _Require explicit_ consent only once consent is granted — and only for that session: the next session (after 30 minutes idle or the 4-hour cap) starts anonymous until a page identifies it, unless the page that started it had identified the user itself. So call `identify()` on every page load where your app knows the user, not only straight after sign-in.
- **A different user gets a session of their own.** When `identify()` names someone other than the user the session already belongs to — one person signed out and another signed in on the same browser, in this tab or another one — the current session ends, still filed under the first user, and a new session starts for the second. `onSessionChange` listeners are told, and the player shows the switch as the end of one recording and the start of the next. Identifying the same user again changes nothing; references are compared after trimming whitespace and are case-sensitive, exactly as the server matches them.
- What `identify()` gives the recorder is uploaded with the recording only while **Capture end-user identity** is on for the application (the default). With it off the recorder leaves the reference and the traits out of the chunk, and the server stores **nothing at all** about the person — no reference, no keyed hash of it, no traits. Those sessions are genuinely pseudonymous, and the price of that is that they cannot be erased _by user_: an erasure request has nothing to match, so use `BySessionId`, `ByDateRange` or `ByRumApplication` instead (see [Erasing sessions](#erasing-sessions)). If honouring a per-user deletion request matters more to you than storing no identifier, leave the switch on — the stored key is a one-way keyed hash, so it is matchable but not readable, and only the separate label carries the reference itself.
- One reference does leave the browser regardless of that switch, by design: the one your page supplies **at load time** via `data-oneuptime-user-ref` or `userRef` on the init global travels as a request header on the policy fetch of every page load, because that is how [Record a specific user's next session](#recording-a-specific-users-next-session) matches a visitor before any recorder exists. The server compares it against the armed target and discards it; it is not written to the session unless identity capture is on and the recorder sends it again with the recording. A reference passed to `identify()` is never sent this way.
- Traits are capped at 20 keys, 40 characters per key and 200 per value, stringified, and passed through the application's masking mode: under _Mask all text_ they are masked before upload.
- Reading identity back in the dashboard requires the same permission as watching the recording (see [Who can watch a recording](#who-can-watch-a-recording)); other roles see "Identity hidden".

### Anonymous visitors

A page that never calls `identify()` still needs its sessions to be groupable, or a list of forty _Anonymous_ rows cannot tell you whether one person hit the same error forty times or forty people hit it once. So the recorder mints one random visitor id per browser profile and origin — 32 lowercase hex characters, kept in `localStorage` under `oneuptime.replay.visitor`, next to the session record, so a site served from two hostnames or ports appears as two visitors and only `identify()` joins them — and sends it as `meta.visitorId` on every chunk that carries metadata: the first chunk, the closing chunk, and the chunk after an `identify()` or `setTags()` call. The server checks the shape and stores it on the session under the same access rules as the rest of the session header. It outlives the session id on purpose: the 30-minute idle rollover and the 4-hour cap start a new session, and the new session carries the same visitor id, so two visits from the same browser a week apart sit together on the [Users page](#the-users-page) and in the player's other-sessions menu (see [The player](#the-player)).

Be precise about what it is not:

- **It is not an identity.** It is random, minted in the browser, and derived from nothing your page supplied and nothing about the device. Two browsers on one laptop, or the same person on a phone and a desktop, are two visitors; only `identify()` joins them. A private window gets a fresh id that goes when the window does, and where storage cannot be written at all (Safari private mode, blocked site data) the id lasts one page load.
- **It is not governed by Capture end-user identity.** That switch decides whether the reference and traits leave the browser; the visitor id is sent either way, because it names nobody. If you want no id minted at all, the answer is no recorder: turn Session Replay off for the application, or leave [Do Not Track](#do-not-track) honoured.
- **It follows the consent rules of the session id.** `revokeConsent()` removes it from storage along with the session, nothing is written while consent is withdrawn, and a later `grantConsent()` mints a new one — so a user who withdraws consent and comes back is not re-linked to the sessions they asked you to forget. Under Do Not Track or Global Privacy Control no recorder runs, so no id is minted.
- **It never travels on your own requests.** The trace context the recorder adds to requests your page makes to its own origin names the session, never the visitor (see [What your own requests carry](#what-your-own-requests-carry)); the visitor id only goes to OneUptime, on the recording.
- **It cannot be the target of an erasure request.** The request types are unchanged (see [Erasing sessions](#erasing-sessions)); a `visitor:` search narrows the list to one browser's sessions, from which you take the session ids to erase.

`OneUptimeReplay.getVisitorId()` returns the current id, or an empty string before the recorder has started, after `stop()`, and between a `revokeConsent()` and the next `grantConsent()`. Recorders built before this existed sent none, so the sessions they recorded have an empty `visitorId`: the list shows them as _Anonymous_ and the Users page files them under **Unlinked sessions**. A recorder that mints one lists `visitor-id` among its `capabilities` in `getDiagnostics()` and on the **Health** page.

## JavaScript API

The recorder publishes `window.OneUptimeReplay`. Because it loads asynchronously, anything your page calls before it has arrived should go through the command queue instead — `window.OneUptimeReplayQueue` is a plain array of `[command, ...arguments]` entries that the recorder drains the moment it starts, and it accepts every command below by name:

```js
(window.OneUptimeReplayQueue = window.OneUptimeReplayQueue || []).push(
  ["grantConsent"],
  ["identify", "user-123", { plan: "pro" }],
  ["setTags", { build: "1.4.2" }],
  ["onSessionChange", (sessionId, tabId) => console.log(sessionId)],
);
```

`grantConsent`, `revokeConsent`, `stop`, `pause`, `resume`, `identify`, `setTags` and `addTag` are applied before the recorder starts, so a queued consent decision decides whether anything uploads at all and a queued identity rides on the very first chunk. `track`, `metric`, `captureSession` and `onSessionChange` run right after it starts.

| Method | What it does |
| --- | --- |
| `identify(userRef, traits?)` | Attach the end user to the session — to every page and tab of it, from its start (see [Identify your users](#identify-your-users)). `traits` is an object of string, number or boolean values (≤ 20 keys, key ≤ 40 chars, value ≤ 200 chars), masked under _Mask all text_ and only uploaded when **Capture end-user identity** is on. Calling it again for the same user re-sends the identity (and any new traits) on the next chunk; naming a different user ends the session and starts a new one for them. |
| `track(name, properties?)` | Record a business event (`"checkout_failed"`) on the timeline. `name` ≤ 64 chars, ≤ 20 property keys with the same value caps as traits. Under _Mask all text_ its property values are masked, like traits, while its name and keys are sent as written; a value you need to read under that mode goes in a tag (`setTags()`), which is never masked, so keep personal data out of it. A key listed in **Readable event properties** keeps a value that is a short code as written instead: see [Readable event properties](#readable-event-properties). Up to 50 per 15-second chunk; beyond that the chunk carries one "events dropped" marker with the count. With product analytics events on, it is also an event the application's [Product Analytics](/docs/rum/product-analytics#send-events-and-metrics) pages count, from every session, recorded or not. |
| `metric(name, value, attributes?)` | Send a number your page measured (`"cart.value"`, `42.5`) as a point of a metric of the application's, with optional attributes under the caps of `track()` properties. Needs product analytics events on; see [Product Analytics](/docs/rum/product-analytics#send-events-and-metrics). |
| `setTags(tags)` / `addTag(key, value)` | Per-session tags (`{ build: "1.4.2", experiment: "new-checkout" }`), ≤ 20 tags, key ≤ 32 chars, value ≤ 128. Searchable from the session list with `tag:key=value` and shown on the session's details. `setTags` **replaces** the whole map, so a second `setTags({ experiment })` drops a `build` tag set by the first one; `addTag` sets one key and keeps the rest. Build the map in one `setTags` call, or use `addTag` as you learn each value. A tag is stored as sent in every masking mode, and everyone who can list sessions reads it, so keep personal data and secrets out of tags: [Data Security](/docs/data-security/telemetry#what-is-read) reads them and finds what does not belong, and log scrub rules for every service hide it in new sessions' tags before they are stored. |
| `captureSession(reason?)` | Under _On error or frustration_, force this session to upload from its rolling buffer onwards; under _Always_ it is a no-op for uploading but the `reason` (≤ 80 chars) is still marked on the timeline. Use it from your own "report a problem" button. |
| `onSessionChange(listener)` | `listener(sessionId, tabId)` is called immediately if a session exists and again whenever the id changes — when the user comes back after 30 minutes idle, at the 4-hour cap, when `identify()` names a different user, or when another tab of the same visitor rotated first. Returns an unsubscribe function. **Optional**: requests to your own origin link your backend's spans, logs and exceptions to the recording without it (see [Correlating with your other telemetry](#correlating-with-your-other-telemetry)). Use it to put `session.id` on telemetry the page produces itself, such as spans from the OpenTelemetry browser SDK; see [Your page's own browser telemetry](#your-pages-own-browser-telemetry). |
| `grantConsent()` | Under consent mode _Require explicit_, allow uploads. Nothing is uploaded before this. |
| `revokeConsent()` | Drop everything buffered and stop uploading. The recorder keeps running into memory only, so a later `grantConsent()` continues on a fresh session id. |
| `getSessionId()` | The current session id, or `null` when nothing is recording. Prefer `onSessionChange()`, which also follows rotations. |
| `getVisitorId()` | The [anonymous visitor id](#anonymous-visitors) — 32 hex characters, one per browser profile, the same across session rotations — or `""` before the recorder has started, after `stop()`, and while consent is withdrawn. Random and not an identity; not governed by **Capture end-user identity**. |
| `stop()` | Upload the last chunk, seal the session, and stop for the rest of the page's life. |
| `pause()` | Stop capturing what is on screen until `resume()`: the open chunk goes out with a _paused_ marker, and nothing — the page, input, requests, console, clicks — is recorded meanwhile. The session stays open, and the visitor's input does not resume it. For a page that records only some of its parts; queued before the recorder loads, it starts paused. To keep whole pages out without code, see [Keep pages out of recordings](#keep-pages-out-of-recordings). |
| `resume()` | Go on recording after `pause()`, in the same session, on a fresh snapshot of the page as it is now. The player skips the paused stretch. |
| `setDebug(enabled)` | Print the recorder's decisions to the console from now on. |
| `getDiagnostics()` | Everything the recorder decided, whether or not diagnostics were on. See below. |

### `getDiagnostics()`

This is the first thing to paste into a support ticket. It contains no page content by construction (see [What the diagnostics never contain](/docs/rum/session-replay-troubleshooting#what-the-diagnostics-never-contain)).

```js
copy(JSON.stringify(OneUptimeReplay.getDiagnostics(), null, 2));
```

| Field | Meaning |
| --- | --- |
| `state` | `none` (no recorder was built), `not-started`, `recording` (into memory only), `uploading`, `paused` (nobody has touched the page for five minutes, so nothing is captured until the next input — see [Idle time](#idle-time)), `not-sampled` or `stopped`. |
| `stopReason` | Why it stopped, when it has: `api` (your `stop()`), `server-directive`, `transport-failure` or `chunk-cap`. |
| `bootstrapDecision` | Why the artifact did or did not build a recorder: `started`, `privacy-signal`, `directive-stop`, `already-started`, `cancelled-before-start` (a queued `revokeConsent`/`stop`) or `not-started`. |
| `decisions` | Every gate's answer: `isSampled`, `captureTrigger`, `consentMode`, `consentState`, `uploadsAllowed`, `uploadBlockedBy` (`consent`, `transport` or `null`), `lastDirective` and its reason, and `startDecision` (`recording-and-uploading`, `recording-into-memory`, `not-sampled`, `not-started`). |
| `capabilities` | What this recorder build captures: `click-events`, `web-vitals`, `custom-events`, `traits`, `tags`, `visibility`, `visitor-id`. The dashboard's **Health** page shows the same list for the newest session, so a recording from an older, long-lived page is easy to spot. |
| `tags`, `hasTraits`, `triggerReason`, `isRecording`, `isUploading`, `sessionId`, `tabId`, `visitorId`, `version` | The session's current state. `isRecording` is true only while the recorder is actually recording. `visitorId` is `null` until a recorder exists and `""` while consent is withdrawn. |
| `productAnalytics` | The [product analytics events](/docs/rum/product-analytics#send-events-and-metrics): `state` is `on`, `off` (the application has them off) or why they stopped (`not-enabled`, `origin-not-allowed`, `refused` or `stopped`), `pending` what is waiting to be sent, and `dropped` how many events were dropped because too many waited. |
| `records` | The last 250 decisions with stable codes — including the loader's, from before the artifact existed. Every code is explained in [Session Replay Troubleshooting](/docs/rum/session-replay-troubleshooting#codes). |

## Privacy

**Masking happens at capture, on the end user's device, before anything is uploaded.** The server never receives what was masked, so a masking decision cannot be undone after the fact, and cannot be applied retroactively either. On the web, what gets masked depends on the mode; React Native always sends the stricter structural wireframe described under [React Native privacy and masking](#react-native-privacy-and-masking). The **What a recording contains** card on the application's **Replay Policy** page restates these decisions in plain sentences for whatever you have configured.

The policy's privacy settings, by the name **Edit Policy** gives each:

| Setting | Default | What it does |
| --- | --- | --- |
| **Record sessions for this application** | On | The application's own switch. Turn it off to stop recording this application. |
| **Masking mode** | _Mask sensitive inputs only_ | Passwords and card and one-time-code fields are masked. The rest of the page, its static text and ordinary input values, is recorded as it looked. See [Choose a masking mode deliberately](#choose-a-masking-mode-deliberately). |
| **Consent** | _Not required_ | Uploads start at once. Pick _Require explicit_ if you need a consent handshake for each session, which most EU deployments will. |
| **When to upload a recording** | _Always_ | Every sampled session uploads from its first event. Pick _On error or frustration_ to upload only when something goes wrong. |
| **Sample percentage** | 100% | The share of sessions eligible for recording, and the setting for cost. 0% together with _Always_ records nothing at all, and the policy page warns when you set that. |
| **Allowed origins** | Empty: any origin | List your domains to restrict who may send recordings. See [Set your allowed origins in production](#set-your-allowed-origins-in-production). |
| **Capture end-user identity** | On | The end-user reference and traits your page supplies are stored, so you can find a named customer's session. Turn it off to keep recordings pseudonymous: with it off nothing about the person is stored, including the key an erase-by-user request would have to match ([Identify your users](#identify-your-users)). It does not govern the [anonymous visitor id](#anonymous-visitors), which is random, names nobody and is sent either way. |
| **Same-origin trace propagation** | On | While a session uploads, requests your page makes to its own origin carry a W3C `traceparent` and a `tracestate` naming the session, so your backend's telemetry links to the recording with no code. Your backend's OpenTelemetry forwards both to every service it calls. See [What your own requests carry](#what-your-own-requests-carry). |
| **Capture country** | On | Country only, never an IP address. |
| **Record canvas contents** | Off | Canvas and WebGL are not recorded. |
| **Record only these pages** | Empty: every page | Only the pages whose path is named here are recorded. See [Keep pages out of recordings](#keep-pages-out-of-recordings). |
| **Never record these pages** | Empty | These pages are never recorded, even when **Record only these pages** names them. |
| **Readable event properties** | Empty | Event property keys whose short values stay readable under _Mask all text_. See [Readable event properties](#readable-event-properties). |
| **Retention** | 7 days | Shorter than other telemetry, on purpose. 1, 14, 30 and 90 days are also available. |
| **Monthly budget (GB)** | Blank | An optional ceiling on the bytes uploaded per calendar month for this application. Blank or 0 means no ceiling. |

### Choose a masking mode deliberately

> [!WARNING]
> The default records a readable page, because a wireframe is rarely enough to debug from. Anything rendered into your page is in the recording: an order id, an email address in a header, an error banner quoting user data. So is anything typed into a field your markup does not declare as sensitive. Masking happens in the browser before upload, so tightening the mode later does not scrub recordings already taken.

The three modes, least to most private:

| Mode | Static page text | Ordinary input values | Passwords, card and OTP fields |
| --- | --- | --- | --- |
| Mask sensitive inputs only *(default)* | recorded | recorded | masked |
| Mask inputs only | recorded | masked | masked |
| Mask all text | masked | masked | masked |

What a visitor writes in an editor counts as an input value too, when the editor is an element with `contenteditable`. Editors that draw the text themselves, such as CodeMirror 5, Monaco and Ace, count as page text: put `oneuptime-mask` around one if it can hold something private. That a checkbox or a radio button is ticked is recorded in every mode: put `oneuptime-ignore` around a question whose answer should not be recorded.

Under _Mask all text_ the replay is a wireframe: text nodes, the labels the recorder attaches to clicks, `identify()` traits and `track()` properties are all masked before upload, and the player loads none of the page's images or web fonts from their addresses. The recording still holds those addresses, and a session recorded in this mode plays back without them, with one exception: an image the page held as a `data:` URL is part of the recording itself, and still shows. Block elements that can show a personal image that way, such as the preview of a document the user uploads. Stylesheets still load, so the layout keeps its shape (see [Images, styles and fonts during playback](#images-styles-and-fonts-during-playback)). Only one kind of event property value is kept as written: a short code under a key you list in [Readable event properties](#readable-event-properties).

If your pages render personal data, either move up a mode or add mask or block selectors for the specific elements: see [Marking your own content](#marking-your-own-content). Selectors are the right tool when only a few regions are sensitive; a stricter mode is the right tool when you cannot enumerate them.

### Set your allowed origins in production

Session replay works out of the box with an empty origin allowlist, which accepts recordings from any origin. That is convenient for getting started and wrong for production.

Your ingestion token is shipped to the client — in page JavaScript or the mobile binary — so there are two fences, and they compose:

- **On the key.** For web, create the ingestion key with **Browser** as its **Key Type** and list its **Allowed Origins** (`https://app.example.com`, or `https://*.example.com` for every subdomain, however deep, but not `example.com` itself). With a **Pinned Service Name** it records only the application of that name. For React Native, send with the app's **Mobile** key, which records only the app its **Pinned Service Name** names, or add the exact application identity as `app://com.example.storefront` to a Browser key. Give the key an **Expires At** too: a copied token then stops working on a date you chose rather than never.
- **On the application.** **Replay Policy → Allowed origins** restricts who may write recordings into this application, whichever key they present. Add the same web origins and exact `app://` mobile identities here.

An `app://` entry is the literal prefix plus the normalized Android application id or iOS bundle identifier supplied as `mobileAppIdentifier`. Matching is case-insensitive after trimming and lowercasing a valid reverse-DNS identifier. Mobile identities do **not** accept wildcards: `app://*.example.com` is invalid. The mobile SDK sends no browser `Origin`; it sends its recorder kind and app identity in dedicated headers. If a request does carry a real `Origin`, that origin always wins — mobile headers can never be used to bypass the browser-origin check.

That mobile identity is self-asserted HTTP metadata, not Apple/Google platform attestation and not proof that the request came from your signed binary. Someone who extracts the client token can send a non-browser request with the same app-identity header. The exact `app://` entries still prevent accidental cross-app use and separate the mobile identities you intend to accept, but do not call them an authenticity boundary. A copied Mobile key can still send made-up recordings for its own app, up to its limit, but never another app's or from a web page. Set an expiry, rotate exposed keys, and keep the rate and byte budgets enabled to bound abuse; never put a server secret in the app and treat it as recoverable protection.

A request has to pass both allowlists. For web requests, the browser-controlled `Origin` check prevents one website from reusing another site's key; for native requests, the controls above limit and compartmentalize a self-asserted identity. Set both allowlists before you point real traffic at either recorder. Uploads that the application refuses show up on the **Health** page as `origin-not-allowed`, and those that the key refuses under **Refused Telemetry** on the key's page.

### Always masked

Always masked regardless of mode, and not configurable:

- **Passwords**, including after a "show password" toggle. Once a field has ever been a password field it stays masked, and the type change itself is suppressed.
- **Card fields**, detected via `autocomplete` (`cc-number`, `cc-csc`, `cc-exp`), because card inputs are `type="text"` and otherwise invisible to type-based masking.
- **One-time codes** (`autocomplete="one-time-code"`).
- **File input values** — the browser exposes the real filename, and filenames are routinely personal.
- **Query strings and fragments** are dropped from the page URLs the recording stores and from every network request's URL, and identifier-shaped path segments (UUIDs, emails, long digit runs, long opaque tokens) are replaced. A hash route (`#/orders/42`) is the one fragment kept, because it is the page: it is scrubbed the same way, and its query string is dropped. This is the one channel text masking does not cover: a password-reset link would otherwise land in the session list. The addresses inside the page are a different matter. A link's target is scrubbed the same way only under _Mask all text_; in the other two modes it is recorded like the rest of the page. Image, stylesheet and font addresses are kept as the page wrote them in every mode, query string included, because playback loads them from there (under _Mask all text_, only the stylesheets; see [Images, styles and fonts during playback](#images-styles-and-fonts-during-playback)). Block an element whose image address carries something sensitive, such as a signed token.
- **Clipboard events** are never recorded.
- **Keystroke timing** is quantised, because inter-keystroke intervals leak typed content even when the value is masked.
- **Request and response bodies and headers** are never recorded. A network row in the player carries the method, URL, status, timing, byte counts and the trace id — nothing else. (The recorder does _add_ trace context to requests to your own origin; see [What your own requests carry](#what-your-own-requests-carry).)
- **Click labels** come from an element's `aria-label` or visible text, never from a form control's value, and are dropped entirely inside masked regions.

Masked values are not length-preserving. A masked field is a fixed-width placeholder, so it cannot be used to infer how long a password or card number was.

### Marking your own content

```html
<!-- Not recorded at all: the element and its subtree are omitted. -->
<div class="oneuptime-block">...</div>

<!-- Recorded, but every text and every field value inside is masked. -->
<div class="oneuptime-mask">...</div>

<!-- Recorded, but what is entered inside is not. -->
<div class="oneuptime-ignore">...</div>

<!-- Under Mask all text, the text inside is recorded as written. -->
<div class="oneuptime-unmask">...</div>
```

Under _Mask all text_, text inside an element with the `oneuptime-unmask` class is recorded as written: use it for your page's own interface words, such as buttons, headings and menus. An `oneuptime-mask` element or one of your additional mask selectors inside it masks its text again, form fields stay masked, and the class does nothing under the other masking modes. A page can also ask for more masking than its policy gives, on the init global: `maskAllText: true` records under _Mask all text_ whatever the policy says, and `blockSelectors` adds to the policy's block selectors. Neither can make a recording show more.

You can also add **Additional mask selectors** and **Block selectors** on your application's **Replay Policy** page, without changing your markup. Under the default masking mode these are the main tool for protecting content your markup does not declare as sensitive. A selector that is not valid CSS is refused when you save it. A visitor's browser that cannot read one, such as an old browser with newer CSS, hides more rather than less: it masks all text for a mask selector, and records no page for a block selector.

### Keep pages out of recordings

**Record only these pages** and **Never record these pages**, under **More fields** on the **Masking** step of **Edit Policy**, keep whole pages of a website out of every recording, without a line of code. Each is a list of page paths, such as `["/checkout*"]` or `["/admin*", "/account*"]`:

- `*` stands for any characters, slashes included. Case and the slashes at the end do not matter, and a path never includes its query or fragment. A hash-routed app's page is also matched by its route: `/admin*` names `/#/admin/users`.
- **Never record these pages** wins: a page it names is not recorded even when **Record only these pages** names it too. With **Record only these pages** empty, every other page is recorded.
- The recorder pauses the moment the address changes to such a page, before your router draws it, and the recording names the page nowhere: not among the session's pages, not as the page a chunk was sent from. A visit that starts on one records nothing until the next page the policy records. There, recording goes on in the same session, on a fresh snapshot once the page has drawn, and the player skips the gap as a pause by the page.
- Your page's own `pause()` and `resume()` still apply: a page the policy keeps out stays unrecorded whatever your page resumes, and a pause your page asked for lasts until it resumes.
- Web pages only: the React Native SDK records every screen. Product analytics still counts a page view of such a page, by its path, and nothing of what is on it.

A single-page app that draws a page before it changes the address, or keeps the last page on screen while the next one loads, can let a moment of that page into a recording around the change. Mark what must never be recorded on such a page with **Block selectors** as well.

### Readable event properties

Under _Mask all text_ the values of `track()` properties and `metric()` attributes are masked like page text, so a funnel split by a property shows one bucket of placeholders. List the keys whose values your own code chooses, such as `step` or `plan`, under **Readable event properties**, next to the page rules. A listed key keeps its value as written, in the recording and in [Product Analytics](/docs/rum/product-analytics), but only while the value is a short code: at most 32 characters from `A-Z a-z 0-9 _ . : / -`. Any other value under it stays masked, and so does every key you do not list and every `identify()` trait. The React Native SDK keeps them readable too. List only keys whose values your code picks from a fixed set, never one a person types into or one that names them.

### What your own requests carry

The recorder never records a request's headers or body, but it does **add** trace context to some of your page's own requests, and that goes to your backend rather than to OneUptime. This is what links backend telemetry to a recording (see [Correlating with your other telemetry](#correlating-with-your-other-telemetry)):

```text
traceparent: 00-<32 hex trace id>-<16 hex parent id>-01
tracestate:  oneuptime=sid:<32 hex session id>;p:<16 hex parent id>
```

- **Which requests.** `fetch` and `XMLHttpRequest` calls to the page's **own origin**, made while the session is **uploading**, except the page's own OpenTelemetry exports (`POST` requests to paths ending in `/v1/traces`, `/v1/logs` or `/v1/metrics`). Nothing is added before consent under _Require explicit_, after `revokeConsent()`, under _On error or frustration_ until a trigger fires, in a session that was not sampled, while recording is [paused because nobody is at the page](#idle-time), or after `stop()`. A `traceparent` or `tracestate` the request already carries is never replaced: it keeps its own, and the recorder adds only what is missing. `;p:` appears only when the recorder minted the `traceparent` itself. Requests to other origins get nothing unless you list the origin in **Trace propagation origins**, and then only a `traceparent`, which carries no session id.
- **What the session id is.** The same random 32-hex id the recording is filed under. It says nothing about the person and stays the same for the whole visit, until 30 minutes idle or the 4-hour cap end the session, `identify()` names a different user, or a `revokeConsent()` followed by `grantConsent()` mints a fresh one. A session that ended idle sends no id at all until the user comes back, which starts the next session. The [anonymous visitor id](#anonymous-visitors), the user reference and the traits never travel this way.
- **Where it goes.** Your backend's OpenTelemetry keeps `tracestate` with the trace and forwards it on every call it makes, to your other services and to any third-party API it calls with trace context, exactly as it does the trace id. OneUptime reads the member off each span at ingest, stores the session id in the span's session id column and removes the member from the trace state it stores.
- **What it links.** A backend span, log or exception that names the user (an `enduser.id` attribute, an email in a log line) is now one click from the recording, even with **Capture end-user identity** off: that switch decides what the recording stores, not what your backend logs. If recordings must not be linkable to who the user was, turn **Same-origin trace propagation** off as well.
- **Who can assert it.** Like any trace context, the member is written by the client. Someone who knew a session id could send it to your API and have their own requests' spans filed under that session. Session ids are random 128-bit values, so they would need the id first. The same holds for the trace a client names: a request that sends a `traceparent` for a trace it knows, next to its own session's member, brings that trace's backend rows into its session's rail and into the scope of that session's erasure. Erasure removes a trace as a whole only when it belongs to the erased sessions alone; from a trace shared with other sessions it removes only the rows stamped with the erased ids (see [Erasing sessions](#erasing-sessions)).

Switch it off per application with **Same-origin trace propagation** on the **Replay Policy** page; see [Turning automatic linking off](#turning-automatic-linking-off).

### Consent

```js
// After the user accepts. Nothing is uploaded before this.
window.OneUptimeReplay.grantConsent();

// Drops everything buffered and stops uploading. A later grantConsent()
// continues on a fresh session.
window.OneUptimeReplay.revokeConsent();
```

Your banner usually resolves before the recorder script has loaded, so queue the decision instead of waiting for the global:

```js
(window.OneUptimeReplayQueue = window.OneUptimeReplayQueue || []).push(["grantConsent"]);
```

Under _Require explicit_ the recorder records into memory from the first event and uploads the whole buffer once consent arrives, so the seconds before the banner was accepted are not lost. Until it arrives the **Health** page reads "waiting for consent", which is a policy answer rather than a fault.

`revokeConsent()` forgets three things, and a later `grantConsent()` mints the first two afresh:

- The session id, so a user who withdraws consent and comes back is not re-linked to the same session.
- The [anonymous visitor id](#anonymous-visitors), removed from storage with the session. Nothing is written while consent is withdrawn, and `getVisitorId()` answers `""` until the next grant — so the sessions recorded after a re-grant are grouped with each other, never with the ones the user asked you to forget.
- Whose the session was (`oneuptime.replay.user`), removed from storage with the session. A page that called `identify()` keeps the reference in memory, and the session a later grant starts belongs to that user again; nothing about the withdrawn session's user is left for a later page to pick up.

The same gate governs the [trace context the recorder adds to your own requests](#what-your-own-requests-carry): no session id is sent before `grantConsent()` or after `revokeConsent()`, and after a new grant the requests carry the new session's id, never the withdrawn one.

### Do Not Track

`navigator.doNotTrack` and `navigator.globalPrivacyControl` are honoured before the config request is made: a page that says nothing on its script tag stands down for a user who sends either signal, without a request being made about them just to find out whether they would have been recorded. The loader logs `privacy-signal` and nothing else happens.

The rule has one override. Set `data-oneuptime-respect-do-not-track="false"` (or `respectDoNotTrack: false` on the init global) to record regardless of the signal, if your lawful basis genuinely does not depend on it. The page's own markup is the only thing that can say so: nothing in the dashboard policy loosens it, and a page that says nothing honours the signal.

## Content Security Policy

> [!IMPORTANT]
> If your site sends a Content Security Policy, the recorder fails silently until you allow it. No error reaches OneUptime from your users' browsers, so this is the first thing to check when no recordings appear.

Add OneUptime's origin to the directives you already have. Do not replace them, or you lock your own scripts out of your page:

```text
script-src  'self' https://oneuptime.com;
connect-src 'self' https://oneuptime.com;
```

If you self-host OneUptime, use your own host instead.

One more CSP-adjacent detail, about stylesheets rather than your policy: the recorder can only store a stylesheet it can read. A stylesheet from another origin is readable only when its server sends an `Access-Control-Allow-Origin` header that allows your site **and** your `<link>` carries `crossorigin="anonymous"`. Otherwise the recording keeps only its address, and playback loads it from there in the viewer's browser; see [Images, styles and fonts during playback](#images-styles-and-fonts-during-playback). Add the attribute only once the header is in place: `crossorigin` without the header makes your own page refuse the stylesheet.

Use the **Test your installation** panel on the application's **Replay Policy** page to confirm the token, the policy switches and the origin allowlists from the server's side. It cannot check your CSP: a CSP is a header your own site sends to your own visitors, and nothing server-side ever sees it. A CSP block shows up there only indirectly: `script-src` blocks the recorder, so the panel's _Recorder loaded on your site_ row stays waiting; `connect-src` blocks the upload, so that row passes while the recording-received row below it stays waiting. Either way the browser console on the blocked page logs the refusal, and that is the only positive proof.

## Correlating with your other telemetry

Installing the recorder is enough to link a recording to your backend's traces, logs and exceptions. There is no code to add to the page or to your services.

```mermaid title="How a backend span is filed under the recording"
flowchart TB
    recorder["Recorder"] -->|"A request with<br/>traceparent and tracestate"| backend["Your backend, and every<br/>service it calls"]
    backend -->|"Spans and logs<br/>over OTLP"| oneuptime["OneUptime"]
    oneuptime --> filed["Spans get the session id,<br/>logs join by trace id"]
```

While a session uploads, every `fetch` and `XMLHttpRequest` your page makes **to its own origin** carries the session's W3C trace context:

- a `traceparent`, minted by the recorder, unless the request already has one or another tracing agent on the page is set up to trace it, in which case the recorder leaves that to the agent;
- a `tracestate` member, `oneuptime=sid:<session id>`, unless the request already carries a `tracestate`.

The recorder leaves the `traceparent` to another agent only when that agent is configured to trace the request: the OpenTelemetry browser SDK's fetch or XMLHttpRequest instrumentation; Datadog RUM, once it has started and tracks the session, when the first entry of its `allowedTracingUrls` that matches the request's URL uses the `tracecontext` propagator (an entry without `propagatorTypes` does); an active Elastic APM RUM agent with distributed tracing on and its default `traceparent` header name (`distributedTracingHeaderName`); or New Relic with distributed tracing enabled. It still adds its `tracestate` member. With the first three, the request is linked only if that agent really sends a W3C `traceparent` with it, and Datadog sends one only in a tracked, trace-sampled Datadog session. New Relic sends its own `tracestate` with its `traceparent`, and that takes the place of the member, so New Relic's requests are never stamped with the session and link only by trace id (see [What is not linked automatically](#what-is-not-linked-automatically)). An agent that is merely loaded does not stop the recorder from minting one: Datadog RUM with no `allowedTracingUrls` entry for your origin, before it has started or its `trackingConsent` is granted, or in a session it does not track.

Same-origin requests are not CORS-preflighted, so these headers do not trip your API's CORS rules; the one exception is a [redirect to another origin](#redirects-to-another-origin).

Your backend's OpenTelemetry SDK extracts both headers, every span it records for the request inherits the trace state, and every call it makes to another service forwards it. So at ingest OneUptime stamps the session id on the spans of **every service that continues W3C trace context**, and on the exceptions recorded on those spans. OTLP log records carry no trace state, so backend logs, and exceptions reported through logs, are joined to the recording **by trace id** when you open it. When the recorder minted the `traceparent`, the member also carries its parent id (`;p:<parent id>`): that browser span is never exported, and ingest uses the id to keep your backend's entry span a root span instead of one whose parent is missing. A span that carries both the member and a `session.id` attribute is filed under the member's id, because `session.id` is also the conversation key of several LLM SDKs.

The player's **Logs**, **Traces** and **Errors** tabs then list those rows on the recording's clock, and each request's row on the **Network** tab links to its backend trace. What these headers mean for privacy is under [What your own requests carry](#what-your-own-requests-carry).

### APIs on another origin

A request to another origin gets nothing by default: adding any header turns a simple cross-origin request into a preflighted one, and an API that does not allow the header would start failing because you installed a recorder. To link one, add its origin to **Trace propagation origins** on the **Replay Policy** page, on the **Performance & Tracing** step of **Edit Policy**. Only list an origin whose API allows `traceparent` in `Access-Control-Allow-Headers`; that is the whole reason it is an explicit allowlist.

Requests to a listed origin get a `traceparent` only, with no `tracestate` and so no session id, and their backend telemetry is matched to the recording **by trace id**, through the trace ids the recording observed. Requests that already carry a `traceparent`, and `fetch` calls made with a `Request` object rather than a URL, are left untouched on this path.

### Sampling of browser-started traces

The recorder mints its `traceparent` with the sampled flag set (`-01`), because a backend that follows its parent's decision would otherwise drop every span of the request. The flip side is that the default `ParentBased` samplers keep every trace the recorder starts, even if your backend samples its own root traces at, say, 10%: the same-origin requests of every session that uploads, and the requests to origins in **Trace propagation origins** from every session the recorder runs in, recorded or not. Trace volume and ingest cost can rise once your pages run the recorder. `OTEL_TRACES_SAMPLER=parentbased_traceidratio` behaves the same way: its ratio applies to root spans only.

To keep ratio sampling for browser-started traces, give a ratio sampler for sampled remote parents **only to the service(s) your pages call directly**. Leave the default `ParentBased` sampler on every service those call, so they follow the first hop's decision:

:::tabs
@tab Node.js
```js
import {
  ParentBasedSampler,
  TraceIdRatioBasedSampler,
} from "@opentelemetry/sdk-trace-base";

const sampler = new ParentBasedSampler({
  root: new TraceIdRatioBasedSampler(0.1),
  remoteParentSampled: new TraceIdRatioBasedSampler(0.1),
});
```
@tab Java
```java
Sampler sampler = Sampler.parentBasedBuilder(Sampler.traceIdRatioBased(0.1))
    .setRemoteParentSampled(Sampler.traceIdRatioBased(0.1))
    .build();
```
@tab Python
```python
from opentelemetry.sdk.trace.sampling import ParentBased, TraceIdRatioBased

sampler = ParentBased(
    root=TraceIdRatioBased(0.1),
    remote_parent_sampled=TraceIdRatioBased(0.1),
)
```
@tab Go
```go
sampler := sdktrace.ParentBased(
    sdktrace.TraceIDRatioBased(0.1),
    sdktrace.WithRemoteParentSampled(sdktrace.TraceIDRatioBased(0.1)),
)
```
:::

Do not put this delegate on the services further down. `TraceIdRatioBased` hashes the trace id differently in each language SDK: JavaScript XORs its 32-bit words, Go and Python use its low 64 bits, and Java uses the absolute value of the signed low 64 bits. A downstream service in another language would drop spans from traces the first hop kept, and it would re-sample the traces that start in your backend as well. The OpenTelemetry specification recommends this sampler for root spans only. For one consistent sampling rate across services, use tail sampling in an OpenTelemetry Collector instead.

A trace your backend then drops never reaches OneUptime, so it is not linked either. Or turn [automatic linking off](#turning-automatic-linking-off). A `traceparent` set by the page's own instrumentation carries that instrumentation's decision, not the recorder's.

### Turning automatic linking off

**Same-origin trace propagation**, on the **Replay Policy** page next to **Trace propagation origins**, is on by default for every application. Turned off, the recorder adds nothing to same-origin requests from the next page load on, and **Trace propagation origins** keeps working as before, for every origin it lists. So if you listed your own origin there (earlier versions of this page said to), remove it as well, or your own requests keep getting a `traceparent`. With diagnostics on, the recorder says which applies when it starts: `same-origin-propagation`, with `enabled` and a `reason` (see [Session Replay Troubleshooting](/docs/rum/session-replay-troubleshooting#codes)).

### Redirects to another origin

A same-origin request that your server redirects to another origin (a download redirected to a presigned S3, GCS or Azure Blob URL, an avatar served from a CDN) takes the added headers with it, and the browser then has to ask that origin's permission first with a CORS preflight. If that origin does not allow `traceparent` and `tracestate`, the request fails.

The recorder notices. When a request it added headers to fails at the network level, it stops adding them for the rest of the page load and logs `same-origin-propagation-tripped`. A `GET` or `HEAD` `fetch` without a body is retried once, exactly as your page made it, and your page gets the retry's outcome. Anything else is not retried: an `XMLHttpRequest` cannot be retried, and neither can a `fetch` with any other method or with a body, so that one request fails. To fix it for good, allow `traceparent` and `tracestate` in the other origin's CORS configuration (the bucket's `AllowedHeaders` on S3), or turn **Same-origin trace propagation** off and take your own origin out of **Trace propagation origins** if you listed it there.

### What is not linked automatically

- **Requests the recorder does not see:** document navigations and form posts, the server-side render of a page, WebSocket and server-sent events, `navigator.sendBeacon`, and requests made from Web Workers or Service Workers.
- **Requests made before the recorder starts** on each page load. The recorder loads asynchronously, often after the page's first requests have gone out.
- **Requests made while the session is not uploading:** before consent under _Require explicit_, after `revokeConsent()`, before a trigger under _On error or frustration_ (the buffered seconds before the trigger link only through a `traceparent` your page set itself), and in a session that was not sampled.
- **Requests that already carry a `tracestate`**, from Datadog RUM, Elastic RUM or your own instrumentation, and every request New Relic traces. The recorder does not write into another vendor's header. These requests still link by trace id when the recording observed their `traceparent`. New Relic, with distributed tracing on, sends its own `tracestate` with every `traceparent` it adds, in place of the member, so none of its requests is stamped with the session. Its `XMLHttpRequest` calls and its `fetch` calls made with a `Request` object still link by trace id. A `fetch` called with a URL does not link at all when New Relic loads first (its snippet goes in the page's `<head>`), because New Relic then adds its headers to a copy of the request's options that the recorder never sees.
- **Requests without a `traceparent`.** Trace state only travels with a trace, so a request your own instrumentation deliberately leaves untraced (a URL in its `ignoreUrls`) is not linked.
- **Requests another tracing agent was set up to trace but sent without a W3C `traceparent`.** When Datadog RUM tracks the session and lists the URL in `allowedTracingUrls`, or an Elastic APM RUM agent is active with distributed tracing on, the recorder leaves the `traceparent` to that agent and adds only its `tracestate` member. If the agent then sends no `traceparent`, your backend drops the lone `tracestate` and nothing links. Datadog sends one only in the sessions it trace-samples: with a `traceSampleRate` below 100 and the default `traceContextInjection: "sampled"`, the requests of its other sessions do not link. `traceSampleRate: 100` links every session Datadog tracks. `traceContextInjection: "all"` makes Datadog send a `traceparent` in those other sessions too, but flagged not sampled, so they link only if your backend keeps such traces (the default `ParentBased` sampler drops them). With diagnostics on, `same-origin-propagation` with `reason: "agent-stand-down"` names the agent the first time the recorder stands down on a page load. If the agent skipped the request for another reason (for Elastic, `fetch` or `xmlhttprequest` in its `disableInstrumentations`), configure it to send a W3C `traceparent` to your own origin.
- **Your page's own OpenTelemetry exports.** A same-origin `POST` whose path ends in `/v1/traces`, `/v1/logs` or `/v1/metrics` (the browser exporter posting through a proxy on your own origin) gets nothing from the recorder's same-origin path, so exporting your browser telemetry does not add a backend trace per batch to the recording. Other requests to such paths, such as a `GET /api/v1/logs` on your own API, are linked as usual. If your own origin is also listed in **Trace propagation origins** (earlier versions of this page said to list it), those exports still get that list's `traceparent`, so remove your origin from the list.
- **Backends that do not continue W3C trace context:** a service whose propagators leave out W3C `tracecontext` (Go's OpenTelemetry SDK propagates nothing until you call `otel.SetTextMapPropagator(propagation.TraceContext{})`; B3-only or X-Ray-only setups), and proxies or CDNs that strip `traceparent` and `tracestate` before your backend sees them.
- **APIs on another origin** that you have not listed in [Trace propagation origins](#apis-on-another-origin).
- **Pages without a real origin of their own:** sandboxed iframes, `about:blank`, `srcdoc` and `file:` pages.
- **React Native.** The SDK does not instrument networking, so link mobile telemetry yourself with `onSessionChange()` (see [React Native API](#react-native-api)).

### Your page's own browser telemetry

Backend telemetry needs none of this. If the page also runs the [OpenTelemetry browser SDK](/docs/rum/browser-setup), its own spans (document loads, route changes, the errors you report) are separate telemetry that the headers do not touch. To file them under the recording as well, stamp `session.id` on each span as it starts, using `onSessionChange`, which fires immediately when a session exists and again on every rotation:

```js
let replaySessionId = null;

(window.OneUptimeReplayQueue = window.OneUptimeReplayQueue || []).push([
  "onSessionChange",
  (sessionId) => {
    replaySessionId = sessionId;
  },
]);

// Add to the spanProcessors of your WebTracerProvider.
const replaySessionSpanProcessor = {
  onStart: (span) => {
    if (replaySessionId) {
      span.setAttribute("session.id", replaySessionId);
    }
  },
  onEnd: () => {},
  forceFlush: () => Promise.resolve(),
  shutdown: () => Promise.resolve(),
};
```

A span processor stamps each span with the id that was current when the span started. Writing the id into `resource.attributes` instead would re-label spans still waiting in the export batch when the session rotated. Unlike the automatic headers, the listener is told the id as soon as the recorder starts, before consent or a trigger, so gate the stamping on your own consent state if that matters. [Browser Setup](/docs/rum/browser-setup#joining-traces-to-session-replay) shows where this goes in a full setup.

### Where the links are

An exception in the dashboard shows a **Watch what the user saw** card when a recording exists for a session that hit that error, and opens the player ten seconds before the exception with the Errors tab selected. A span's details offer **Watch session at this span**; a log row's details offer **View session replay** at the moment of the line when the log itself carries the session id, and a log linked by trace id reaches the recording through its trace. In the other direction, every network, log, trace and error row in the player links out to the trace view, the logs explorer scoped to the session at that moment, or the exception group.

## Watching a session

### The session list

The application's **Session Replay** page lists the sessions in the selected time range (the past 24 hours by default), newest first. Whether recordings are arriving right now, and why not if they are not, is on the application's **Health** page (see [Recording health](#recording-health)); when the list is empty, its empty state names the same cause.

Each row shows:

| Column | What it shows |
| --- | --- |
| **Session** | The entry path and, under it, up to three of the pages visited next ("→ /cart → /checkout → /pay +2"), then when it started and, where there is room, the short session id. A pulsing dot marks a session that is still recording. |
| **User & device** | An avatar and a name: the identified user's reference; _Visitor a1b2c3_ (the first six characters of the [anonymous visitor id](#anonymous-visitors)) for an unidentified session from a current recorder; _Anonymous_ when the session carries neither; or _Hidden_ when your role cannot read identity. Then browser, OS, device type and country. Click the name to narrow the list to that person: a `user:` token for an identified user (it appears in the search box), a `visitor:` token for a visitor, and a pseudonymous-key filter when the label is hidden from you. |
| **Duration** | Duration, pages, clicks and the idle share ("idle 40%"). Counts are only shown once they have been measured; a session that is not finalized yet reads "counting". |
| **Signals** | Errors, rage / dead / error clicks, refresh rage, traces, exception groups and _Slow_ (a performance budget fired). Each badge opens the player on the matching rail tab. A finalized session with nothing to report reads _Clean_; one that is not finalized yet _Not counted yet_. Your own signals show the first one's name on one badge and, when more fired, a `+N` badge for the others; both are amber when one counted as frustration and grey when all were markers. |
| **Recording** | One badge that says honestly whether there is footage to watch, plus the trigger reason ("Always-on", "Sampled (25%)", "Error", "Frustration", "Slow page", "Manual"). |
| **Actions** | **Watch** is the row's button. Its **⋯** menu has **Show ID**, the session's whole ID to copy, and, when the session had an error, **Watch from first error**, which opens the player at the first error with the Errors tab selected. **Watch** is offered only where footage exists; otherwise the row reads _Signals only_. Click anywhere on a row to open it; Cmd/Ctrl-click opens a new tab. **View journey**, in the **⋯** menu, shows the session's pages in order on User Flows. |

The Recording badge states:

| Badge | Meaning |
| --- | --- |
| **Recording now** | The session may still be recording; footage plays as it arrives and the player refreshes every 30 seconds. It changes to _Recording ended_ about a minute after every tab of the session has ended. Duration, pages and signals are counted when the session is finalized (see below). |
| **Recording ended** — finalizing | Every tab of the session has ended, so nothing more is being recorded. The footage plays now; duration, pages and signals are counted shortly, when the session is finalized and the row becomes _Playable_ or _Partial_. |
| **Playable** — expires in 6d | Footage is stored, with the date it leaves retention. |
| **Partial** — about 45s missing | Some chunks never arrived. The player skips the holes and marks them on the timeline. |
| **Metadata only** | Only the session's metadata remains — the signals, device and page list — and the footage is no longer stored. |
| **Recording lost** | A session was opened but its footage never arrived, or expired before it could be processed. The signals and counts are still accurate; there is nothing to play. |

```mermaid title="How a session's Recording badge settles"
flowchart TB
    now["Recording now"] -->|"Every tab ended,<br/>about a minute later"| ended["Recording ended"]
    ended -->|"Finalized"| final{"Did every<br/>chunk arrive?"}
    now -->|"No word from the browser:<br/>10 to 15 minutes after<br/>the last chunk"| final
    final -->|"Yes"| playable["Playable"]
    final -->|"No"| partial["Partial"]
```

**When a session ends idle.** Thirty minutes with no key, click, mouse movement, wheel or touch on any tab of the session ends it — where its footage ended, not when the recorder noticed — so a page left open on a desk is listed as long as the time someone actually spent on it, and its duration matches the footage you can play. Recording has already been [paused](#idle-time) for 25 of those minutes, so nothing was captured or stored for them. The tab then records nothing until the user comes back; their first click, scroll or keystroke starts a new session on a fresh snapshot, under the same visitor id. A tab left open overnight therefore produces one session, not one every half hour.

**When a session is finalized.** A session's duration, pages and signals are counted, and its badge settles on _Playable_ or _Partial_, once nothing more will arrive for it. A tab has ended when its page went away — closed, reloaded, navigated away from, or put into the back/forward cache — or when it reached the chunk cap (480 chunks, about two hours of continuous recording), after which OneUptime accepts nothing more from it. Once every tab of a session has ended, OneUptime waits about a minute in case the next page of the same app picks the session up; if none does, the row reads **Recording ended**, and the session is usually finalized within about another minute. When the browser never says the tab ended — a mobile browser was swiped away, the browser crashed, or it discarded a background tab — the session is finalized 10–15 minutes after its last chunk instead, and reads **Recording now** until then. So does a page still running a recorder older than the one this version of OneUptime publishes when it goes into the back/forward cache: older recorders did not mark that as an end.

While the page of the list you are on shows a session that is not finalized, the list refreshes itself every 30 seconds, keeping your filters and page — only while its browser tab is visible, and for up to 10 minutes after you last loaded the list or came back to its tab; after that, **Refresh** in the **⋯** menu reads it again and restarts the 10 minutes. A refresh waits while your pointer is over the list or a row has focus, so the row you are about to open cannot change under you.

A row of chips above the list narrows it, one field each. **Signal** keeps one kind of session: Errors, Frustration, Identified (the page called `identify()`), Playable, Slow (performance trigger), Live (not yet finalized: still recording, or ended and still being counted) or Traced (carries at least one backend trace id). **Browser**, **OS**, **Device**, **Country**, **Trigger** and **Duration** each keep one value; **Clear all** at the end of the row empties them all. The **Sort** section of the **⋯** menu beside the search box orders the list by Newest, Longest, Most errors or Most frustration. Page size is 20, 50 or 100.

**Search.** The search box is the **Search…** field in the list's header; `/` opens it from anywhere on the page, and while it is empty it lists the tokens it takes. It takes free text and tokens, and they combine:

| Token | Matches |
| --- | --- |
| `user:jane@acme.com` | The identified user reference. Never written to the URL. |
| `visitor:<id>` | Every session from one browser, by its full [anonymous visitor id](#anonymous-visitors). Clicking a _Visitor_ name, or **Sessions** on a Users page row, sets it for you; it is written to the URL as `visitor`. |
| `url:/checkout` or `page:/checkout` | Sessions whose entry URL or any visited route starts with the path (a full `https://` URL works too). |
| `tag:build=1.4.2` | A tag set with `setTags()` / `addTag()`. Repeat the token for several tags. |
| `browser:Chrome` `os:macOS` `device:mobile` `country:DE` | Device facts. `device:` is `desktop`, `mobile` or `tablet`. |
| `trigger:error` | The trigger reason: `error`, `frustration` (or `rage`), `slow` (or `performance`), `sampled` (or `always`), `manual`. |
| `min:2m` | Minimum duration: `90`, `90s`, `2m`, `1h30m` or `1:30`. |
| `id:<sessionId>` | Narrows the list to ids with that prefix; pressing `Enter` opens the session directly. |

Bare text is routed by shape: something starting with `/` or `http` is a URL prefix, something containing `@` is a user reference, and anything else is a free-text search over the session id prefix, entry and exit URLs, visited routes, exact trace ids and — when your role may read it — the user label. Free text is capped at 200 characters and at a 30-day window; a wider range answers "narrow the range" rather than an empty list. Quote a value that contains spaces. The box keeps what you search for and the chips show the rest: a `browser:`, `os:`, `device:`, `country:`, `trigger:` or `min:` token narrows the list as you type, and `Enter` moves it into its chip. **Filter** in the **⋯** menu opens the same fields as a form, plus an exact-route filter the box does not cover. The form also has **Signal of your own**, which keeps the sessions where one of your own signals fired, by its exact name.

The list URL carries the whole state — `signal`, `browser`, `os`, `device`, `country`, `route`, `urlPrefix`, `tag` (repeatable), `minDuration`, `trigger`, `signalName`, `sort`, `q`, `visitor`, `userKey`, `range` or an absolute `startTime`/`endTime` pair, and `page` — so a filtered view can be linked from an incident. The user reference is the one filter never written to the URL. The two person filters that are written name nobody on their own: `visitor` is the recorder's random id, and `userKey` is the pseudonymous key the server stores an identified user under — the filter the list applies when you click a name your role sees as _Hidden_. The raw key is never shown; its filter chip reads "pseudonymous key".

If your role cannot read end-user identity, a `user:` filter is dropped by the server and the list shows a **User filter ignored** notice rather than silently answering for everyone. The `visitor:` and pseudonymous-key filters are not gated, because neither token says who the person is.

**When every session is anonymous.** If every row on the page is unidentified, a quiet note above the list says so — _No session here is linked to a signed-in user_ — and explains that calling `OneUptimeReplay.identify()` when your page knows who is signed in groups sessions by person here and in the player, and that until then sessions from the same browser are grouped by visitor id. It links to the setup guide and to the Users page, and dismissing it silences it for the tab. It needs at least three rows before it appears, and it stays away when any row's identity is merely hidden from your role, since that row may well be an identified person.

### The Users page

The Users page is its own page beside the session list: **Replay Users** in the **Session Replay** section of the application's side menu, at `.../session-replay-users`, and reachable from the `identify()` banner above the session list. It shows the same time range rolled up by person. Where the session list answers "what happened", the Users page answers "who had trouble, and how often": one row per identified user, one per [anonymous visitor](#anonymous-visitors), and at most one **Unlinked sessions** row for recordings made by a recorder that sent no visitor id. Rows are ordered by when the person was last seen. The page has no search, sort or filter controls because the rollup takes none of them; only the time range applies, and it is the one thing the two pages share — the URL carries it under the same `range` or `startTime`/`endTime` keys, so a link into either page opens the other on the same window.

A visitor row counts only the sessions in which nobody was identified; opening its sessions shows every session from that browser, including the ones recorded after the person signed in, so the list can hold more rows than the count.

| Column | What it shows |
| --- | --- |
| **User** | The avatar and name by the same rules as the session list — the reference, _Visitor a1b2c3_, or _Hidden_ — with the browser, OS and country of the person's newest session and, for an identified user, how many traits it carried. |
| **Sessions** | How many sessions in the range, and how many are still recording ("2 live") or, when none are, when the person was first seen. |
| **Last seen** | When their newest session started. |
| **Time** | Recorded time summed over their sessions, and the total number of pages. |
| **Signals** | Error and frustration totals across their sessions (the error badge says how many sessions they fell in); _Clean_ when there are none. |
| **Actions** | **Sessions** opens the session list filtered to that person, on the same time range — for an identified user the list shows `user:<reference>` in the search box, for a visitor `visitor:`, and the pseudonymous key when the label is hidden from you. The reference itself never travels in the URL: the link carries only the pseudonymous key, and the list looks the name up from your own browser tab. **Watch latest** opens their newest session in the player — from the row's **⋯** menu when **Sessions** is offered, or as the row's own link when it is not. **View journey**, in the same menu, opens the person on User Flows over the same time range, each of their sessions page by page. |

Identified users are grouped by the pseudonymous key the server stores the reference under, so the rollup works for roles that cannot read identity; the label and traits are only sent to roles that can, and the row reads _Hidden_ otherwise. Visitors are grouped by visitor id. That is also the honest limit of the page: a person who browsed anonymously and then signed in on the same browser is counted under their visitor row for the sessions before `identify()` and under their user row after it. The player's other-sessions menu joins the two; the rollup does not. The **Unlinked sessions** row offers no **Sessions** filter — nothing on those sessions can select them as a group — though **Watch latest** still opens the newest of them.

The rollup is computed on the server (`POST /telemetry/rum/session-replay/users`, under the same permissions as the list) rather than by grouping the session list in the browser, because the list is paginated by keyset: a page of 20 sessions would say "3 sessions" for a person who had 30, with the other 27 on pages you had not fetched. The server rolls up the whole range and pages the people instead.

### User flows

**User Flows** is in the **Product Analytics** section of the application's side menu, at `.../user-flows`. It draws how people move through your application page to page, from the recordings in the selected range (a week by default): where they land, which page they go to next, where they leave, and where they go in circles.

The flow map has one column per step. A page is a box whose height is the number of sessions at that step, and a band between two boxes is as thick as the number of sessions that made that move. A red stub off a box is the sessions that left the application there; a grey fade means the journey continues past the last column. A band drawn in amber is one where most sessions were going back to a page they had already seen. A red dot on a box means sessions hit an error on that page. Hover a box or a band to follow its traffic through the map; click it for the detail panel.

| Control | What it does |
| --- | --- |
| **From session start** | Step 1 is each session's landing page. |
| **After a page** | Anchors the map on one page and follows sessions from the first time they reached it — "where do people go after `/pricing`?" |
| **Before a page** | Follows sessions backward from the first time they reached a page — "how do people get to `/checkout`?" The anchor is drawn on the right. |
| **Steps** / **Pages per step** | How many columns to draw and how many pages a column names before the rest are folded into **Other pages** (click it to see what it holds). |
| **Sessions** | All sessions, only sessions with errors, or only sessions with frustration signals (rage clicks, dead clicks, error clicks, refresh rage). Your own signals are included when they count as frustration. |
| **Device** | Only desktop, mobile or tablet sessions. |
| **Group IDs in URLs** | On by default: `/orders/1042` and `/orders/1043` are one page, `/orders/:id`. Numbers, hex ids and long letter-and-digit tokens are grouped, as is every segment the recorder already replaced with `[redacted]`. Off by default for one user or one session. |
| **Hide this page** | In a page's detail panel. Removes the page from every journey, so a login or consent interstitial stops splitting paths in two; hidden pages are listed above the map and can be shown again. |

The detail panel for a page shows how many sessions reached it at that step, how many left there, how many hit an error there, where visitors came from and went next across the whole range, up to five sessions to watch, and a link to the session list filtered to every session that visited the page. For a band it shows the share of each side and the sessions that made exactly that move.

Above the map, a few findings name the pages worth a look first: the page where the largest share of visitors hit an error, the page where the most journeys that were going somewhere end (pages almost nobody continues from, such as an order confirmation, are treated as natural ends and never named), the page with the most frustration, and the pair of pages people bounce between (A → B → A). Each finding needs at least three sessions. Click one to point the map at that page. Below the map, **Top paths** lists whole journeys by how many sessions took them, **Pages** has entries, exits, exit rate, errors and frustration for every page, and **Back and forth** lists the loops.

Every control is kept in the URL, so a map is a link you can share.

**One user or one session.** **Filter by user or session ID** narrows the whole page to one person or one session, so nobody else's activity is mixed in. It opens on the people seen in the range, and `Enter` looks up what you type, which also finds anyone the list does not show: a user's reference, `user:<reference>` for one shaped like a session id, a whole session id or `id:<sessionId>`, or `visitor:<id>` for one browser. **View journey**, in the **⋯** menu of a row on the Users page or the session list, opens the same view over that page's time range. **Show all users** goes back to everyone, and **See all their journeys** widens from a session to the person it belongs to.

**Journeys** lists one line per session, newest first: when it started, how long it lasted, on what, and its error and frustration counts, then its pages in order from **Landing page** to **Exit page**. A page in amber with an arrow is a return to a page the session had already seen, a red dot marks a page with an error, and an amber dot one with a frustration signal. **Watch** opens the recording; a session with no footage says so. A session of more than 100 pages is cut there, says so, and names no exit page. The tiles and the map above it, and the tables below it, work as they always do, over these sessions alone.

The URL never carries a reference. It carries `userKey`, the pseudonymous key the person is stored under, or `visitor`, or `sessionId`. Only a role that can read end-user identity can look a reference up; any other role is told so rather than answered for everyone, and can still pick the person from the list, under a hidden name. A person is matched as the session list's filters match them, so sessions recorded before `identify()` are reached through the visitor id.

What the map is built from: each recording chunk carries the pages visited while it was open, in order, and chunks are ordered by time across tabs (the recorder starts a new tab on every full page load). A page repeated back to back — a reload, or two chunks on one page — counts once, and a recording from an older recorder can miss a return to a page inside a single chunk, so the map shows journeys rather than exact page-view counts. Errors and frustration are attributed to the page a chunk was flushed from. The page reads the newest 5,000 recorded sessions in the range, and says so when the range held more; only recorded sessions appear, so sampling and capture triggers shape it the same way they shape the session list. The page is served by `POST /telemetry/rum/session-replay/user-flow` under the same permissions and plan as the session list. One user or one session is looked up on the server, so someone outside those 5,000 is still found. To narrow a read through the API, send one of `identifiedUserRef`, `identifiedUserKey`, `visitorId` or `sessionId` under `filters`; one that cannot be applied is a `400`.

### The player

The player opens wide by default — the RUM side menu steps aside so the stage and the events rail get the width; press `W` or use **Wide** in the header to bring it back. The header is one compact bar rather than a summary card, because every row it does not take is a row the recording gets. Its first line carries **All recordings** (back to the list with your filters intact), the user (or _Visitor a1b2c3_ for an anonymous session that carries a [visitor id](#anonymous-visitors), _Anonymous_ when it does not, _Identity hidden_ when your role cannot read identity), this person's other sessions, and the **Copy link**, **Session details**, **Wide** and **Theater** buttons. Its second line carries browser, OS, viewport and country, when the session was recorded, the short session id and the playhead as both an offset and a wall-clock time so you can cross-reference dashboards by eye.

From 1280px wide the player is sized to the window: the stage takes every pixel the header, the timeline and the transport do not, so the recording is drawn as large as the screen allows rather than inside a fixed box. It is never shorter than 720px, so on a short laptop window the page scrolls a little rather than squeezing the recording into the strip left over after the chrome — hiding the timeline's signal lanes from the transport's menu gives about another 90px back to the picture. Below that width the page falls back to ordinary flow — the stage keeps the recording's aspect ratio, capped at 70% of the window height, and the events rail stacks underneath it.

**This person's other sessions.** Beside the identity the header says how many sessions there are, such as _3 sessions_: every session by the same person in the 30 days before this one, up to now — matched by the pseudonymous user key for an identified user, otherwise by the visitor id, and by both when the session carries both, so the sessions a user recorded before signing in on the same browser are included. Thirty days is a fixed window that keeps the lookup cheap; retention can run to 90 days, and older sessions stay reachable through the list's `user:` and `visitor:` filters. The count opens a dropdown listing them newest first — when, the entry page, browser and device, duration, an error count, a red dot for one still recording, and _Watching_ on the one on screen — and **Older** / **Newer** buttons beside it step through them; `{` and `}` do the same from the keyboard and are on the `?` shortcuts sheet. A session with no sibling in the window reads _Only session in 30 days_. A session that carries neither a user key nor a visitor id — recorded by an older recorder for a page that never identified anyone — reads _Not linked to other sessions_, because there is nothing to look its siblings up by. When a recording plays out and the same person has a newer session, the ended card over the stage offers **Next session by this user** beside **Watch again**, which opens the same recording `}` would.

Above the stage a URL bar shows the page the user was on at the playhead, with copy and open buttons, and a chip shows the recorded viewport and the scale it is drawn at. Beside them the stage fit has three settings: **Fit** scales the whole page to the stage, **Width** fills the stage's width and scrolls the recording vertically — which is how you read a tall page at full detail instead of as a thumbnail — and **1:1** draws it at recorded pixels and scrolls both ways (the chip drops the percentage there, since 1:1 is 100% by definition). `Z` steps through the three, and the setting is remembered for the next recording you open. Mobile recordings are drawn in a phone-shaped frame.

Use **Select text** in that bar to pause the replay and copy visible text from the recorded page into a bug report, search, or terminal. The page remains read-only: links cannot navigate, controls and media cannot operate, and editing, paste, cut, drag and form submission are blocked. Any inspection-time scrolling is restored on exit; starting playback, seeking or switching recorded tabs leaves selection mode first. Copying cannot reveal content that was masked or blocked at capture time; _Mask all text_ recordings still contain placeholders rather than the original words.

While the replay is paused, a screenshot dock in the bottom-right corner of the stage offers **Copy image** and **Download**. Both take the frame on the stage as a PNG — at the recorded viewport size, or up to twice that on a high-density screen, with the pointer where the stage draws it — and a thumbnail of it confirms what was taken. **Copy image** puts it on the clipboard, ready to paste into an issue or a chat; **Download** saves it as `session-replay-<session>-<offset>.png`, named after the session and the playhead (plus the tab, when the session has several). The picture is redrawn in your browser from the replay itself and nothing is fetched to make it, so it can be plainer than the stage: most images the stage loaded from other sites are drawn as grey boxes of the same size, because the browser does not let a page read their pixels; CSS background images and web fonts are left out, so text is drawn in a fallback font; and the rules of a stylesheet from another site that the browser does not let the page read are left out, except that what it hides with `display: none` or `visibility` stays hidden. Screen-reader-only text, and anything else such a stylesheet clips, transforms or moves off screen, can therefore appear in the picture although the stage does not show it. An image the stage could not load is drawn broken; one still loading is left blank, including one whose address has just changed while the stage still shows the previous picture; and content that was masked or blocked at capture time stays masked. Browsers only let a secure (`https`) page copy images; on a plain-http install **Copy image** says so and offers **Download** instead. The dock steps aside while **Select text** is on.

The controls under the stage sit on one row: play/pause, the current time and duration, −10s / +10s, a speed menu (0.25× to 8×), **Skip idle**, previous / next error, next frustration, a **?** button that lists every keyboard shortcut, and a menu for the mouse trail, rail following, the timeline's signal lanes and whether playback carries on across tabs.

**The timeline** shows what footage exists and what happened in it:

- The track is coloured by what is loaded and what is still on the server. **Gaps** — stretches the recorder never delivered — are hatched amber and labelled ("18s missing"); playback jumps over them with a two-second notice rather than playing mutations across a hole. **Idle** stretches (five seconds or more with no mouse, scroll, input or click) are hatched gray and labelled; **Skip idle** jumps past them, and a chip over the stage offers the same skip whenever the playhead is in one. A background-tab stretch (the user switched tabs) is drawn dotted. A **Recording paused** stretch, where the recorder stopped because nobody touched the page (see [Idle time](#idle-time)), is drawn with upright bars and a dashed edge. Playback always jumps over it, with a notice such as _Skipped 23m: recording paused while the page was idle_, because nothing was recorded there, and the events rail marks where recording paused and where it resumed.
- The activity lane shows how much was happening per chunk. Three marker lanes show Errors (client errors, server exceptions and error logs), Network / Traces (4xx, 5xx and failed requests, slow requests, error spans) and Navigation / Frustration (route changes, rage, dead and error clicks, refresh rage). Your own signals are marked on the Navigation / Frustration lane too: amber when they count as frustration, grey when they are markers. Overlapping markers cluster into a count pill. Markers drawn hollow are approximate — the chunk they belong to has not been decoded yet — and turn solid as it loads. **Hide signal lanes** in the controls menu drops the three lanes and the legend and gives that height back to the recording; the track keeps its colouring and the markers that warn a stretch cannot be played, and the choice is remembered.
- Hover for a preview of the time, the nearest route and the signals within two seconds; click a marker to seek one second before it and select it in the rail; drag to scrub; wheel to nudge by a second.

**Tabs.** A session holds one recording per tab, and the recorder starts a new tab id on every page load — so a visitor who walked through four pages arrives as four "tabs" of one session, and a visitor with two windows open adds more. The switcher in the header lists the tabs that are still open first, each with a green dot meaning it is still recording, and the closed ones after; every pill names the page it was on and how long it lasted ("Tab 3 · /checkout · 30s"), and a line above them counts them ("3 tabs · 1 still open · 2 closed"). Switching keeps the playhead where it is on the session clock. Pills wrap onto further rows rather than scrolling sideways, and a tab with no stored footage is disabled and says so.

Past six tabs the strip stops growing: it shows the open tabs and the one you are watching, and _All 11 tabs_ opens a picker listing every one of them. The picker groups them as open, closed or with no footage, with a count on each heading, filters as you type a page or a tab number, and gives each row the page, when the tab opened, how long it lasted, its errors and frustration signals, a bar placing the tab against the session clock so "the one that was open when it broke" is findable by position, and **Watching** on the tab on screen. Once a session has finished nothing is open any more, so the headings collapse to a single list.

**Playing a whole visit.** Because every page load is another tab, playback would otherwise stop at each page of a visit. It does not: when the tab you are watching plays out and another has later footage, the player moves to that tab and keeps playing, saying which one it went to. So a four-page visit plays end to end from one press of Play. The walk follows the session clock, enters each tab at most once, and stops when nothing follows — where the ended card offers **Watch again** and, when the same person has one, **Next session by this user**.

It never overrides you. A tab you paused at the end of stays paused, and choosing a tab from the switcher yourself hands the walk back to you for that stretch. To watch one page load at a time, turn it off with **Stop at the end of each tab** in the transport's overflow menu; the choice is remembered, and the _Continue in Tab 2_ chip in the header and on the ended card is then how you move on — one press both switches and resumes. The chip is also what you get wherever the walk declines to move you — the paused stop above, and a tab it has already been into once. A page the user came back to through the browser's back/forward cache appears as a tab of its own.

**Live sessions.** While a session is still recording the header shows a red **Live** pill and the player fetches new footage every 30 seconds without writing extra entries to the access log. The pill goes out about a minute after every tab of the session has ended; the player keeps checking every 30 seconds until the session is finalized, so its counts appear without a reload.

**Theater and links.** `F` or **Theater** goes fullscreen with the rail kept at the side; `Esc` leaves. **Copy link** (or `C`) copies a URL to the current moment, including the selected row and rail tab, so a teammate opens exactly what you are looking at. The URL parameters are `t` (seconds from the start), `at` (an absolute time in Unix milliseconds — what links from logs and exceptions use; it wins over `t`), `tab`, `rail`, `signal` and `q` (a rail search).

**Session details** (`I`) opens a side panel with three tabs: **Session** (the facts, trace ids and exception groups observed, the session's tags and traits), **Privacy** (the masking mode, consent state and recorder version the session was captured under) and **Fidelity** (every notice about what the recording could not capture — a cross-origin stylesheet, a canvas, an iframe, a snapshot too large to store, recorder errors — with what each means for playback, and under **Missing assets** the images and stylesheets that did not load in your browser while you watched).

### The events rail

Beside the stage, the rail lists everything that happened, on the recording's clock, with a sticky "now" divider that follows the playhead. Click a row to seek one second before it; expand it for the detail. Each tab shows a count once it has been fetched — never a claimed zero. `R` hides the rail and brings it back, at any width; hidden, it leaves a narrow **Events** strip at the edge that opens it again. (The collapse button in the rail's own header is a desktop affordance, so `R` is the way to do it on a narrow screen.)

| Tab | What it lists |
| --- | --- |
| **All** | Everything below, merged. |
| **Console** | `console.error` and `console.warn` output, with arguments serialised shallowly and masked. |
| **Network** | Every `fetch` and XHR: method, URL, status, duration, request and response bytes, initiator. When a backend trace for the request exists the row shows it inline: root span, service, duration, status, span count and any error logs on that trace. The recorder captures at most 500 requests per session. |
| **Nav** | Route changes, full page loads and back/forward-cache restores, with the page's LCP when it was measured. |
| **Interact** | Clicks with the element's selector and label, plus rage, dead and error clicks and refresh rage. Recordings made before click labels existed show coordinates only. Your own signals are listed here too, by the names you gave them. |
| **Perf** | Web vitals (LCP, CLS, INP, FCP, TTFB with their ratings) and the performance-budget events that fired. |
| **Errors** | Client-side errors from the recording merged with server-side exceptions linked to the session, either stamped with its id or on one of its traces; a client error and a server exception with the same message within two seconds are cross-referenced, never collapsed. |
| **Logs** | Your backend logs on this session's traces, joined by trace id, plus any log that carries the session id itself, from the Logs explorer. See [Correlating with your other telemetry](#correlating-with-your-other-telemetry). |
| **Traces** | Your backend traces linked to this session: spans stamped with its id at ingest, and the traces its requests carried. One row per trace with a small waterfall in the detail. |

Logs, Traces and the server half of Errors are read through the same permissions as the Logs, Traces and Exceptions pages; a role without them sees a locked tab that names the permission. Server-stamped rows are placed on the recording's clock by anchoring them to the traces the recording itself observed; the rail says whether that anchoring succeeded ("server times anchored via 6 traces") or the row's time is approximate.

The rail's search box (`/`) takes free text and tokens: `status:500`, `status:>=400`, `status:5xx`, `status:failed`, `level:error`, `kind:network`, `trace:<id>`, `method:post`, `url:/api/orders`, `service:payment`. A scope toggle narrows any tab to ±30 seconds around the playhead. The rail follows the playhead until you scroll it; a **Resume following** chip (or `M`) turns following back on.

### Keyboard shortcuts

Press `?` in the player for this list. Shortcuts never fire while you are typing in a field.

| Keys | Action |
| --- | --- |
| `Space`, `K` | Play or pause |
| `J` / `L` | Back / forward 10 seconds |
| `ArrowLeft` / `ArrowRight` | Back / forward 5 seconds |
| `Shift + ArrowLeft` / `Shift + ArrowRight` | Back / forward 30 seconds |
| `,` / `.` | Back / forward 1 second |
| `0` … `9` | Jump to 0% through 90% of the session |
| `Home` / `End` | Jump to the start / the end |
| `<` / `>` | Slower / faster |
| `S` | Skip past the current idle stretch |
| `Shift + S` | Toggle skipping idle time |
| `E` / `Shift + E` | Next / previous error |
| `N` | Next frustration |
| `[` / `]` | Previous / next row in the current rail tab |
| `{` / `}` | Older / newer session by this user |
| `J` / `K` (rail focused) | Next / previous rail row |
| `Enter` (rail focused) | Seek to the selected rail row |
| `Escape` | Clear the selection, or close a modal |
| `F` | Theater mode |
| `W` | Wide layout |
| `M` | Follow the playhead in the rail |
| `R` | Show or hide the events rail |
| `Z` | Cycle stage fit (Fit, Width, 1:1) |
| `/` | Search the rail |
| `C` | Copy a link to this moment |
| `I` | Session details |
| `?` | Shortcuts sheet |

## Recording health

The application's **Health** page, in the **Session Replay** section of its side menu, answers "is anything being recorded, and if not, why?" from the server's side, and the **Replay Policy** page repeats its one-line diagnosis above the policy. The diagnosis names one cause, quantifies it and offers one action; it never says "disconnected" without a reason. The states, in the order they are checked:

| State | What it means | What to do |
| --- | --- | --- |
| `disabled-project` | The project-wide master switch is off. | Turn it on under **Real User Monitoring → Settings → Session Replay**. |
| `disabled-app` | Session replay is off for this application. | Turn it on under **Replay Policy**. |
| `budget-paused` | The application's monthly budget or the deployment's daily byte limit is spent; live recorders have been told to stop. | Raise the budget, or wait for the next day / month. Set up [storage budget alerts](#storage-budget-alerts) to hear about it before it happens. |
| `refusing` | Uploads are arriving and being refused — the diagnosis says the top reason and the count in the past 24 hours, for example `origin-not-allowed` (212 uploads from an origin that is not in your allowed origins) or `not-sampled`. | Follow the reason: edit the allowed origins, raise the sample percentage, and so on. |
| `never-loaded` | No browser has ever fetched this application's policy. The script tag is not on the page, or the identifier does not match. | The setup guide on the application's **Documentation** page, in its **Session Replay** section, walks through it. |
| `loaded-never-uploaded` | The recorder fetched its policy recently but no chunk has ever arrived. The detail explains it from the policy: sampling is 0%, consent mode is _Require explicit_ and the page has not granted it, the trigger is _On error or frustration_ and nothing has fired — or, with a healthy policy, a CSP or ad blocker is refusing the ingest URL. | The action matches the cause. |
| `stale` | Recorders keep fetching the policy but no chunk has arrived for more than six hours. | Same causes as above, on a page that used to work: check what changed. |
| `healthy-quiet` | No chunk for more than six hours **and** no page has fetched the policy in the past 24 hours either, with nothing switched off, over budget or being refused. No recorder is running on this application right now — a low-traffic or staging app, or a snippet that is no longer on the page. The page quantifies both silences. | If your pages are being served, check that the script tag is still on them; otherwise nothing. |
| `healthy` | Chunks are arriving: the diagnosis shows the last chunk's age, sessions today and the sample percentage. | Nothing. |
| `unknown` | The status endpoint could not be read. | Retry; check the permission error the page shows. |

Below the diagnosis, the page lays a recording out as four stages — **Recorder loaded**, **Recording allowed**, **Chunks received** and **Sessions in 24h** — each marked green, amber or red by what the server knows about it, so the first amber or red stage is where recordings stop. Under that it lists uploads refused at the gate and chunks dropped after acceptance by reason, bytes used today and this month against their limits, the policy as the recorder receives it, the published recorder artifact label and the capabilities of the newest recorder that reported. Counters that come from Valkey read **unknown** — never 0 — when Valkey is unreachable. At the bottom, **Ask the browser** takes the output of `getDiagnostics()` and explains every code in it.

### Storage budget alerts

The two storage budgets — the project's daily upload limit and an application's optional **Monthly budget (GB)** — are enforced quietly: once one is spent, recorders are told to stop and recordings simply stop arriving. So that someone hears about it, ideally before it happens, OneUptime writes how much of each is used as metrics every 5 minutes, and ordinary [Metrics monitors](/docs/monitor/metrics-monitor) alert on them.

**Setting them up.** Four ready-made alerts watch these budgets, on the application's **Recommendations** tab under **Session Replay**:

| Recommendation | Severity | Alerts when |
| --- | --- | --- |
| **Session Replay Daily Budget Nearly Spent** | Warning | The project has used 80% of today's limit. |
| **Session Replay Daily Budget Spent** | Critical | The project's daily limit is spent: every recorder in the project has been told to stop until 00:00 UTC. |
| **Session Replay Monthly Budget Nearly Spent** | Warning | The application has used 80% of its monthly budget. |
| **Session Replay Monthly Budget Spent** | Critical | The application's monthly budget is spent: its recorders have been told to stop until the 1st of next month (UTC) or until the budget is raised. |

While Session Replay is on for the application, the daily pair is offered once it has recorded a replay, and the monthly pair once it also has a **Monthly budget (GB)** on its **Replay Policy** page; if one is missing on an application you use Session Replay on, the tab says why. Once the daily pair is offered, **Set up alerts** in the **Storage budget** panel of the **Health** page opens the tab filtered to the budget alerts, the ones you have already created included. Each one you create is an ordinary Metrics monitor on the application, and the incident and alert it opens say what to do. To make a budget last, lower the **Sample percentage**, upload only _On error or frustration_ or narrow the **Allowed origins** on **Replay Policy** — each stops an upload before it is counted — or raise the **Monthly budget (GB)**. The daily limit cannot be raised from the dashboard; on a self-hosted installation it is `SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY` (see [Self-hosted notes](#self-hosted-notes)).

**One daily monitor covers the project.** The daily limit belongs to the project, not to an application: all of its applications spend it together, and every application that records carries the project's figure, so the daily pair is offered on each of them, and a daily monitor on any one of them covers them all. Create the daily pair on one application, one that keeps Session Replay on (its monitor sees only the points written for that application), and dismiss the daily cards on the others; otherwise one spent day alerts once per application. The monthly pair is each application's own: create it wherever you set a budget.

**The metrics.**

| Metric | Unit | Aggregation | What it holds |
| --- | --- | --- | --- |
| `oneuptime.rum.session.replay.budget.project.daily.used.bytes` | `By` | Max | Session replay upload bytes counted against the project's daily limit since 00:00 UTC, all of its applications together, as the recorders sent them (usually compressed). |
| `oneuptime.rum.session.replay.budget.project.daily.used.percent` | `%` | Max | The same, as a percent of the daily limit. At 100 or more, every recorder in the project is told to stop until 00:00 UTC. |
| `oneuptime.rum.session.replay.budget.application.monthly.used.bytes` | `By` | Max | Session replay upload bytes counted against the application's monthly budget since the 1st of the month (UTC). |
| `oneuptime.rum.session.replay.budget.application.monthly.used.percent` | `%` | Max | The same, as a percent of its **Monthly budget (GB)**. At 100 or more, its recorders are told to stop until the 1st of next month (UTC) or until the budget is raised. |

The percentages are rounded down to 0.01, so 100 or more means exactly what the upload gate means by spent. They are not capped: the upload that crosses a limit is refused but stays counted, so a spent budget can read a little over 100, and a monthly budget lowered below what was already used reads well over it.

Every point is filed under the RUM application it was written for, which is how a monitor created from a recommendation watches only its own application. The project's daily figure is therefore written once for every application that records, with the same value on each: aggregate it with Max, never add it up.

| Attribute | On | Value |
| --- | --- | --- |
| `projectId` | All four | ID of the project. |
| `rumApplicationId` | The monthly pair | ID of the application. Filter on this one: it never changes. |
| `rumApplicationName` | The monthly pair | Name of the application when the point was written; left out when it is blank. |

The daily pair carries only `projectId`: its figure is the project's, and nothing in a daily point says which application used it.

**When no point is written.** A missing point is a gap in the chart, never a 0:

- No upload has been counted yet today, or for the monthly pair this month — for example between 00:00 UTC and the day's first upload.
- The usage counters cannot be read from Valkey. An unknown figure is never written as 0, just as the Health page reads **unknown** rather than 0. Open alerts resolve once their window holds no point, and open again, notifying again, when the counters can be read and the budget is still over the threshold.
- Session Replay is off for the application (**Replay Policy**) or for the whole project (**Real User Monitoring → Settings → Session Replay**).
- The application has never recorded a replay.
- The application has no monthly budget: nothing is counted against a budget that is not set, so there is no monthly pair at all. Removing the budget silences its monthly monitors, and the monthly figure counts only uploads made while a budget is set: one first set mid-month counts from that moment, not from the 1st, while one removed and set again in the same month picks up that month's earlier count.

**Building your own monitor.** A [Metrics monitor](/docs/monitor/metrics-monitor) you build yourself needs the same settings the recommendations use:

- Find the metrics in the project's metrics explorer (**Metrics** in the main navigation), and in a monitor's metric picker, once their first point has been written. They are not listed on the application's own **Metrics** tab.
- Set the [rolling time window](/docs/monitor/metrics-monitor#rolling-time-window) to 15 minutes or more. A point arrives every 5 minutes, so a shorter window can hold one point or none, and an empty window resolves the alert: one late sweep would make it flap.
- Set the query's aggregation to **Max** and the criterion's to **Maximum Value**. **Sum** adds readings up — the daily figure's copies, one per application that records, and, in the criterion, every reading in the window — and **Count** counts the readings instead of using their values.
- Filter the monthly pair on `rumApplicationId` to watch one application, or [group by](/docs/monitor/metrics-monitor#per-series-alerting-group-by) it for one alert per application. The daily pair needs no filter: one monitor covers the project.
- Leave **If No Data** (under the criterion's **More fields**) on **Ignore**. Gaps are normal here — nothing is written before the day's or the month's first upload, or while the counters cannot be read — and **Trigger** would alert on every one of them. On a criterion that only brings the monitor back, as each recommendation's Healthy does, set it to **Treat As Zero** instead: an empty window then counts as 0%, so once the day's or the month's count starts again, the monitor is back on its default status when the alert resolves. On **Ignore**, an empty window meets no criterion: the alert resolves, but the monitor keeps the status it took when the alert opened, until the next upload.
- Alert on the percent, not the bytes. The limits are counted in binary units — the Health page's "GB" is 1024³ bytes — while charts scale bytes in decimal ones, so a day that spends the default 1 GB limit charts as about 1.07 GB.

**When alerts open and resolve.** A crossing is written at the next 5-minute sweep, so an alert opens within about 6 minutes of it. It resolves 10–15 minutes after the value falls back below the threshold, once the last reading at or over it has left the 15-minute window: the daily alerts on their own at about 00:10–00:15 UTC, the monthly ones at the same time on the 1st of the month, or 10–15 minutes after the budget is raised. A daily limit spent in the last few minutes before 00:00 UTC may not alert at all: the day ends before the next sweep can write it.

**Retention and usage.** These series are kept as long as monitor metrics: **30 days** by default, set on a self-hosted installation by **Monitor Metric Retention (Days)** in the Admin Dashboard's **Data Retention** settings. They are not counted as telemetry usage. Metric names that start with `oneuptime.rum.session.replay.`, in any letter case, are reserved for them: metrics your own applications send under such a name, or rename to one with a metric pipeline rule, are dropped at ingest, and a recording rule cannot be saved with one as its output.

## Frustration signals

Frustration signals are what the session list's Frustration filter, sort and totals count, what the amber markers on the player's timeline show, and what starts a recording under _On error or frustration_. Each application decides what counts on its own **Frustration Signals** page, in the **Session Replay** section of its side menu. Changes apply to sessions recorded from now on: a web page picks them up on its next load, and an app the next time its recorder fetches its policy, which it does when it starts, when it comes back to the foreground and every five minutes while it is open. Sessions already recorded keep the signals they were recorded with.

The **Built-in signals** card lists the four the browser recorder detects, each with a switch that saves as you flip it, a one-line definition built from its numbers, and an example. **Change the rule** opens the numbers and **Save rule** saves them; **Use the defaults** puts the default numbers back and empties the ignore list, which takes effect when you save. The defaults are the rules every recording used before they could be changed:

| Signal | Default rule | What you can change |
| --- | --- | --- |
| **Rage clicks** | 3 or more clicks within 30 px of each other, each within 1 second of the one before. | **Clicks** 3 to 10, **Time between clicks** 0.3 to 5 seconds, **Distance between clicks** 5 to 200 px, and **Never count clicks on**. |
| **Dead clicks** | A click on something that looks clickable, after which nothing on the page changes for 3 seconds. | **Wait after the click** 0.5 to 10 seconds, and **Never count clicks on**. |
| **Error clicks** | An error within 1 second of a click. | **Time from the click to the error** 0.1 to 5 seconds. |
| **Refresh rage** | The same page loaded 3 times within 60 seconds. | **Loads of the same page** 2 to 10, and **Time window** 10 to 600 seconds. |

Rage and dead clicks each have their own **Never count clicks on**: up to 20 CSS selectors, one a line, such as `.quantity-stepper`. A click on a matching element, or inside one, never counts toward that signal, because a quantity stepper clicked five times is somebody ordering five. A signal switched off is not detected in sessions recorded from then on, and the sessions recorded before keep its markers and badges.

On the **Your own signals** card you name the moments that matter in your product, such as a payment error page, a support chat opened or an error you know, up to 20 for each application. **Add signal** asks for a name and what sets it off:

| What sets it off | Fires on | Detected by |
| --- | --- | --- |
| **A click on an element** | A click on an element that matches a CSS selector, such as `#pay-button`, or anywhere inside one. | The browser recorder |
| **A tap on a view** | A tap on a view of a React Native app whose `testID` is the one you name, such as `pay-button`, or starts with it when you end it with `*`, such as `product-card-*`, or anywhere inside that view, in any case. | The React Native recorder |
| **A page** | A visit to a page whose path matches a pattern, such as `/checkout/error` or `/orders/*/failed`. | Both recorders |
| **An event from your code** | A call to `OneUptimeReplay.track()` with that name, in any case. | Both recorders |
| **An error** | An error whose message contains the text, in any case, such as `card declined`. | Both recorders |

In a page pattern, `*` stands for any part of the path, slashes included. Write the path without the domain, `?` or `#`; case and a slash at the end are ignored. A page that routes after `#/` or `#!/` is matched on that route too, and a React Native app on the route it passes to `setRoute()`. An error signal reads uncaught errors, rejected promises and `console.error` output in the browser, and JavaScript errors and `captureError()` in React Native. A tap signal fires on a touch that ends within 10 points of where it started. Give the views you name a `testID`, which the app's recorder reads from its native module: an app whose native code comes from an older version of the SDK detects none.

Each signal either **Counts as frustration**, joining the built-in four in the Frustration filter, sort and totals and starting a recording under _On error or frustration_, or is a **Marker**: a grey mark on the timeline and a badge on the session list, without calling the session frustrated. Each has its own switch, and **See sessions**, **Set up an alert**, **Edit** and **Delete** in its **⋯** menu. **See sessions** opens the session list filtered to the signal, for anyone who may see the application, and stays on a signal that is switched off. A name belongs to one signal: two cannot share it, whatever the case, and none can take a built-in signal's name.

On the session list, the **Signals** column names the signals a session hit, amber when one counted as frustration, and **Signal of your own** in the **Filter** form keeps the sessions where one fired, by its exact name; the URL carries it as `signalName`. The player lists each one in the **Interact** tab and marks it on the Navigation / Frustration lane, and **User Flows** counts the ones that count as frustration.

**Set up an alert** opens the application's **Recommendations** page on the signal's own alert, ticked, such as _Sessions Hit "Payment failed"_: a Metrics monitor that opens when 5 or more recorded sessions hit the signal within 15 minutes, and resolves once fewer do. It is offered for each signal that is switched on, once the application has recorded a replay; change the threshold on the monitor once it is created. A session counts once, in the minute the chunk that first names the signal arrives, so the replay sample and an _On error or frustration_ trigger narrow what is counted. The monitor follows the signal's id, so a rename keeps it counting, and its page names the signal as it is called now, with **See sessions**. The count is the metric `oneuptime.rum.session.replay.signal.sessions`, per minute, by `signal.id` and `signal.name`, which you can chart and alert on like any metric of the application; it is not billed.

The recorders match everything on the visitor's device and send only a signal's name and when it fired (for a click or a tap, also where on the screen), never the text, the address or the `testID` it was matched against, and the same signal fires at most once a second. The settings are checked again when they are saved, from the page or through the API, and a number outside its range, a selector that is not CSS, a page pattern that cannot match a path or a name another signal has is refused with a message that names it.

## Performance capture triggers

Under the default _Always_ trigger every sampled session is uploaded, so these budgets change nothing about what is recorded — they only mark the events that exceeded them on the timeline and in the **Perf** tab. When the trigger is _On error or frustration_, they extend the trigger set to sessions that were merely *slow*. Set them on the **Replay Policy** page, on the **Performance & Tracing** step of **Edit Policy**:

| Budget | Fires when | Suggested starting point |
| --- | --- | --- |
| **Largest Contentful Paint budget (ms)** | The page's LCP exceeds the budget | 4000 — the boundary of a "poor" LCP |
| **Long task budget (ms)** | A single main-thread task blocks for at least the budget | 200+ — browsers only report tasks over 50 ms |
| **Slow request budget (ms)** | A `fetch`/XHR succeeds but takes at least the budget | Your API's timeout expectations |

Each budget is off at `0` (the default). Sessions captured this way appear with the trigger reason `performance` (_Slow_ in the list). Failed and cancelled requests are not counted here — a 5xx or a network failure already triggers via the error path.

Independently of the budgets, the recorder reports the Core Web Vitals of every page — LCP, CLS, INP, FCP and TTFB with their good / needs-improvement / poor rating — as **Perf** rows. Vitals never trigger an upload on their own. CLS and INP cover the page's whole life: if either grows after the visitor comes back to the tab, it is reported again as a new row, and the two rows' details link to each other.

The recorder times every vital the way Google's `web-vitals` library does, so a recording reports the same numbers as your own web-vitals telemetry for the same visit. Three kinds of page load are timed differently from an ordinary one:

- A page the browser prerendered before the visitor opened it, as Chrome does with a page it expects to be opened from the address bar, is timed from the moment it was opened: its FCP, LCP and TTFB leave out the time it waited unseen, and so does the LCP budget. Each of its vitals says so in its details.
- A page opened in a background tab reports no FCP, LCP or CLS. The browser paints a hidden page only once it is shown, so those numbers would time the tab, not the page.
- A page restored from the back/forward cache reports a set of its own: TTFB 0, FCP and LCP up to its first frame back on screen, then CLS and INP for that visit. Each of them says so in its details.

INP is reported per view, not per page load. In a single-page app every route change (`pushState`, `replaceState`, back/forward, or a `#/` hash route) closes the current view and starts a new one, so a visit through five routes gets up to five INP rows, each labelled with its route. An interaction belongs to the view it started in: the click that navigated from `/products` to `/cart` counts towards `/products`, which is the page that was slow to respond. Each INP row also says what the slow interaction was — pointer or keyboard, the element (a structural selector such as `div#checkout > button.pay`, built like a click's and never containing text or attribute values), and how its time split into input delay, processing and presentation. A view is reported about a second after the user leaves it, or when the tab is hidden.

Errors can be too noisy a trigger: a third-party script that throws on every page would upload every session. List their messages in **Ignored error patterns**, on the **Recording** step of **Edit Policy**, which shows it only under _On error or frustration_, the one trigger it changes: a JSON array of up to 20 regular expressions, of up to 200 characters each, matched against an uncaught error's message and source URL, such as `["ResizeObserver loop"]`. A matching error is still recorded in the session; it just no longer starts an upload. Stackless cross-origin `Script error.` noise is ignored automatically.

## Recording a specific user's next session

When a named customer reports a problem you cannot reproduce, arm a one-shot target instead of waiting for an error.

:::steps
### Open the policy

Open the application's **Replay Policy** page and find **Record a specific user's next session**.

### Arm the target

Enter the same end-user reference your page supplies, and click **Record next session**.

### Wait for the visit

That user's next visit records from its first event, with the trigger reason `manual`.
:::

Its limits, so that "armed" is not read as "guaranteed":

- Your page must supply the reference **at load time** — the `data-oneuptime-user-ref` attribute or `userRef` on the init global — because the target is matched when the policy is fetched, before the recorder artifact exists. A reference set later via `identify()` is too late for that page load, though it still makes the session searchable by `user:`.
- Consent still applies. A targeted session in _Require explicit_ mode uploads nothing until your page grants consent.
- The target expires after 24 hours, is consumed by the first matching page load, and only a keyed hash of the reference is stored server-side.

## Idle time

A tab nobody is using stops costing anything after five minutes.

```mermaid title="What happens to a tab nobody touches"
flowchart TB
    last["Last key, click,<br/>wheel or touch"] -->|"5 minutes"| paused["Recording pauses"]
    paused -->|"Input within<br/>30 minutes"| resumed["The same session<br/>resumes"]
    paused -->|"No input for<br/>30 minutes"| ended["The session ends<br/>where footage ended"]
    ended -->|"Next input"| next["A new session<br/>starts"]
```

- **What counts as someone being there.** A key press, a mouse button, the mouse moving, the wheel or a touch on the page. What the page does by itself does not count, however much it changes the page: a dashboard re-rendering from a poll, a ticking clock, a carousel scrolling itself, a framework writing into an input, an animation, a video playing.
- **The first five minutes are recorded as usual.** Nobody can know a user has gone until they have been gone a while, so until then the page is recorded like any other moment. A page that does not change uploads nothing in that time, because the recorder only sends what changed; one that changes on its own uploads those changes.
- **After five minutes without input, recording pauses.** The recorder puts a _Recording paused_ marker at the end of the footage, sends what it was holding, and stops observing the page: no DOM changes, no snapshots, no console, network or error capture, no uploads, nothing stored, and no work on your page. Requests your page makes to its own origin carry no session id while paused. A background error or 5xx neither counts against the session nor, under _On error or frustration_, starts an upload, and a `track()` call is dropped. Before pausing, the recorder reports the page's web vitals as it would when the tab is hidden, so a tab closed by someone who walked away first still has them.
- **The next input resumes the same session.** Within 30 minutes of the last input, the user's next key, click, scroll or touch resumes recording in the same session and the same tab, on a fresh snapshot of the page as it is then, followed by a _Recording resumed_ marker. After 30 minutes the session has ended, at the end of its footage, and that input starts a new session under the same visitor id. In either case the first snapshot after the pause shows the page as the user found it when they came back. Whatever changed while nobody was there is not recorded.
- **Duration counts footage, not absence.** A session that ends while paused ends at its _Recording paused_ marker, whether the tab is closed, `stop()` is called or the 30 minutes run out, so a tab left open over lunch is not listed as an hour long. A session that resumes is listed from its first footage to its last, with the paused stretch inside it, and the list's idle share counts that stretch as idle.
- **Playback skips the paused stretch.** The player draws it on the timeline as _Recording paused_ and jumps over it on its own, with a notice, whatever **Skip idle** is set to, because there is nothing recorded to watch. Ordinary idle stretches, which are footage in which nothing happened, follow **Skip idle** as before.
- **Storage and cost.** Nothing is uploaded while paused, so idle time past the first five minutes adds nothing to the bytes stored, to your daily and monthly budgets, or to the data your users' browsers send. Retention runs from the session's start and does not depend on idle time.
- **Not a setting.** The five minutes and the 30 minutes are fixed. Five minutes is well past the longest anyone reads one screen without scrolling or moving the mouse, and what a page does after that, with nobody watching it, is not what a replay is for. To record a moment while nobody is at the page, call `OneUptimeReplay.captureSession()`. It resumes recording at once, and recording pauses again at the next check if still nobody is there.
- **React Native** pauses the same way. After five minutes without a touch, view-tree sampling stops (`getDiagnostics().status` reads `paused`) until the next touch, the soft keyboard showing or hiding, or the app's return to the foreground resumes it in the same session. It never pauses while the soft keyboard is up, because typing on it reaches no view the SDK can see.

Pages pick this up the next time they load. A tab that has been open since before your OneUptime was updated keeps recording idle time until it is reloaded.

## Offline mode

Both recorders keep recording when the device loses its connection, and upload everything they recorded, in order and under the same session, when it comes back. Nothing needs configuring.

- **An outage is not a failure.** A request that never reaches OneUptime does not count against the recorder's circuit breaker or against the chunk, however long the outage lasts. Throttles from the server are waited out the same way. (The browser recorder still counts a failure before its very first successful upload, because that is also what an ad blocker refusing the upload URL looks like.)
- **It uploads as soon as it can.** The browser recorder sends nothing while the browser reports itself offline and drains the backlog on the browser's `online` event; the React Native SDK retries with a gentle backoff, again when the app returns to the foreground, and immediately if you pass a `connectivity` source such as NetInfo: `connectivity: { subscribe: (listener) => NetInfo.addEventListener((state) => listener(state.isConnected)) }`.
- **A closed tab or a killed app loses nothing.** The browser recorder also writes what it has queued to the browser's IndexedDB (database `oneuptime-session-replay`), including the last seconds of a tab closed while offline, and the next page of your application that loads with a connection uploads it. The React Native SDK keeps its queue in AsyncStorage, compressed, and uploads it on the next launch. An app launched with no connection records under the last policy it was given (at most three days old) and fetches a fresh one when it can.
- **Recordings keep their real time.** A session recorded on a flight and uploaded on landing appears in the session list at the time it happened, not the time it arrived.
- **Bounded and private.** The browser queue holds up to 240 chunks or 4 MB, the mobile outbox 240 chunks or 3 MB compressed; past that the oldest chunks are dropped and the player shows the gap. What is stored is the same masked content that would have been uploaded, is deleted after three days if it was never sent, and is deleted at once by `revokeConsent()`. A page that has not been given consent uploads nothing an earlier page stored. Set `data-oneuptime-offline-storage="false"` to keep queued chunks in memory only.

A web page that is _loaded_ while offline does not record: the recorder has to fetch your application's policy from OneUptime before it starts.

## What is not recorded

Most of these are named on the player's **Fidelity** tab rather than left silently blank, and the same tab's **Missing assets** list names the images and stylesheets that did not load while you watched:

| Not captured | Why |
| --- | --- |
| Canvas / WebGL | Off by default. Opt in per application; it is expensive and can capture rendered user data. |
| Cross-origin iframes | Payment iframes stay black boxes. This is intentional. |
| Closed shadow roots | Not traversable, so not recorded rather than recorded unmasked. |
| Images | Kept as addresses rather than files, and loaded from the original site while you watch — never under _Mask all text_. An image embedded as a `data:` URL is part of the recording, and shows in every mode. See [Images, styles and fonts during playback](#images-styles-and-fonts-during-playback). |
| Web fonts | Too large to record. Playback loads them from their original addresses when the font's server allows it — never under _Mask all text_ — and falls back to a system font when it does not. See [Images, styles and fonts during playback](#images-styles-and-fonts-during-playback). |
| `<video>` / `<audio>` | They do not play in the replay: their sources are often signed URLs that expire, and playback position cannot be synchronized. A poster image shows where the page set one (not under _Mask all text_); a poster address the page wrote relative to itself is resolved against the recorded page's address first, so it is requested from your site, never from OneUptime. |
| Cross-origin stylesheets | Not recorded unless served with `Access-Control-Allow-Origin` and linked with `crossorigin`. Playback loads them from their original addresses instead, and a notice says so. See [Recording a stylesheet from another origin](#recording-a-stylesheet-from-another-origin). |
| A very large DOM snapshot | A snapshot the recorder could not store is reported, and playback starts from the next one. |
| Signals past a cap | Console output, network requests and clicks are capped per session or per chunk; the rail marks where capture stopped. |
| A prerendered page before it is opened | Chrome can load and run a page it expects to be opened next before anybody opens it, and so can a site's speculation rules. The recording starts when the visitor opens the page, from what they see then, and a page that is never opened records nothing. |
| React Native image pixels | The image frame is preserved as an opaque placeholder; user photos and downloaded pixels are not copied. |
| React Native WebViews | Outside the native view tree. Record the hosted page separately with the web recorder if needed. |
| React Native canvas and custom drawing | Skia, OpenGL, maps, camera/video previews and similar surfaces are opaque placeholders. |
| React Native animation frames | Native and UI-thread motion is sampled at snapshots rather than reproduced frame by frame. |

## Images, styles and fonts during playback

A recording keeps the page's structure, text and styles, but not the files the page loaded. For an image it keeps the address — `src`, `srcset`, a video's `poster`, a `url()` in the page's CSS — and never the image itself. A stylesheet the recorder can read is copied into the recording in full; one it cannot read, a stylesheet from another origin that is not shared with your page through CORS, is kept only as its address. Web fonts are kept as the addresses their `@font-face` rules name. The recorder never downloads an image or a font to store it (an image your page embeds as a `data:` URL is part of the markup, and is recorded with it).

**Playback loads those files from their original addresses, in your browser, while you watch.** Images (including `srcset` candidates, video posters and CSS background images), the stylesheets the recorder could not read, and web fonts are requested from the sites your page loaded them from, the way your user's browser requested them, except that the request comes from your browser and from the OneUptime origin. A video poster whose address your page wrote relative to itself (`poster="/media/hero.jpg"`) is recorded that way, so before playback the player resolves it against the recorded page's address, as the recording keeps it (origin and path): it goes to your site too, never to OneUptime, and where the player has no page address to resolve it against, the poster is left out. It works for the recordings you already have, including those made before OneUptime loaded these files during playback: nothing in a recording has to change, because the player is what loads them.

Everything else stays blocked inside the replay: scripts, `fetch`, XHR and WebSocket connections, loading a page into a frame, `<object>` and `<embed>`, video and audio, and form submission. A recorded page cannot run code, open a connection, embed another page or send a form while you watch it.

Under _Mask all text_ the player loads neither images nor web fonts from their addresses. The recording keeps those addresses, but the replay stays the wireframe that mode promises, and a capture note under the player says _Images and web fonts are not loaded_. Stylesheets still load, so the layout keeps its shape, and your browser still contacts the sites they come from (see [What watching a replay reveals](#what-watching-a-replay-reveals)). An image your page held as a `data:` URL is the exception: it is part of the recording rather than an address, so it still shows, in this mode as in the others. Block an element that can show a personal image that way, such as the preview of a document the user uploads (see [Marking your own content](#marking-your-own-content)).

A session whose masking mode was not reported, or is one this dashboard does not recognise, also plays back without its images and web fonts, to be safe; its text plays back as it was recorded. The player goes by the masking mode the session reports, which is the mode of its most recent page load: a session whose policy was relaxed while it was recording plays back under the relaxed mode, and loads its images.

### What a file needs to show in the replay

Because the request comes from your browser rather than your user's, and from the OneUptime origin rather than your site's, a file shows only when:

- **It needs no sign-in.** Your browser has none of your user's session, so a file only a signed-in user can fetch — a private avatar, an attachment, an image behind a login — does not load.
- **It does not insist on a `Referer` from your site.** Image and stylesheet requests from the replay carry no `Referer`, and requests made by the page's CSS (background images, fonts) carry your OneUptime origin in Chrome and Edge, so hotlink protection that accepts only your own site's address refuses them. Let it accept requests with no `Referer` and requests whose `Referer` is your OneUptime origin.
- **Its server lets other sites use it.** `Cross-Origin-Resource-Policy: same-origin` or `same-site` refuses every other site, the replay included; send `cross-origin` on static files, or no such header. Web fonts, and images your page loads with a `crossorigin` attribute, also need `Access-Control-Allow-Origin` set to `*` or to your OneUptime origin.
- **It still exists.** The replay asks for the file as it is now. A deploy that renamed its hashed files, a deleted image or an expired signed link leaves a gap where your user saw the file. Keeping the previous deploy's files online for as long as you keep recordings avoids it.
- **Your browser can reach it.** Files on an intranet, behind a VPN or behind an IP allowlist load only on a network that can reach them.
- **It is served over `https` when the dashboard is.** On an `https` dashboard the browser blocks `http://` stylesheets, fonts, `srcset` candidates and images inside `<picture>` as mixed content, and upgrades other `http://` images (a plain `<img src>`, a video poster, a CSS background) to `https://`, which fails where the host does not answer on `https`.
- **Nothing in your own browser refuses it.** An ad or tracker blocker, or another extension, refuses the files of the hosts on its lists in a replay as it does anywhere else, even where your user saw them.

Icons drawn from an SVG sprite file (`<use href="/icons.svg#close">`) never render. Browsers let `<use>` point only at a file on the page's own origin, and the replay's origin is OneUptime's, so a sprite on your own domain is out of reach too. A sprite inlined in the page (`<use href="#close">`) works.

**Self-hosted:** if a reverse proxy in front of OneUptime adds a `Content-Security-Policy` header to the dashboard, that policy applies inside the replay as well. Its `img-src`, `style-src` and `font-src` have to allow the sites your recorded pages load files from (`https:` covers them), or those files do not show.

### Recording a stylesheet from another origin

A stylesheet the recorder could read is part of the recording, so its rules play back whatever the viewer's browser can reach (the images and fonts it names still load from their addresses). To have one from another origin recorded, serve it with an `Access-Control-Allow-Origin` header that allows your site (`*`, or your site's origin) **and** add `crossorigin="anonymous"` to its `<link>`:

```html
<link rel="stylesheet" href="https://cdn.example.com/app.css" crossorigin="anonymous" />
```

Set up the header first, and never add the attribute on its own: with `crossorigin` and no header, your own page refuses the stylesheet, for your users as well as in the replay.

### What watching a replay reveals

Loading these files makes your browser contact the sites the recorded page used:

- Those sites see your IP address and user agent, and when you watched.
- Image and stylesheet requests carry no `Referer`. The player also takes the recorded page's own referrer settings — a `referrerpolicy` attribute, a `<meta name="referrer">` — out of the recording before it plays, so nothing in the page can put one back. Requests made by the recorded page's CSS — its background images and fonts — carry your OneUptime origin (`https://oneuptime.com/`, or your own host) in Chrome and Edge, and the requests a stylesheet loaded from its own address makes carry at most that stylesheet's address, as they do on your site. No request to another site carries the replay's URL or the session id. A request the page's CSS makes back to the OneUptime host itself is the exception: Chrome and Edge send it with the player's full address.
- An `<img>` whose `width` and `height` attributes are both 1 or less, as tracking and conversion pixels usually are, is never requested during playback. Any other image your page uses as a tracker (one sized or hidden with CSS, for example) is requested again, from your browser, each time the replay is watched, and can count another page view, conversion or sale in that service, sent with whatever cookies your browser keeps for it. Keep such elements out of the recording with **Block selectors** or `.oneuptime-block`.
- Addresses are loaded as the page wrote them, query string included, so a signed link that is still valid works. To keep an element's addresses out of the recording altogether, block it with `.oneuptime-block` or a **Block selectors** entry (see [Marking your own content](#marking-your-own-content)): a blocked element is not recorded at all. Blocking does not reach an address written in a stylesheet: it is part of the stylesheet, not of the element.

### When a file does not load

The player tells you. When images or stylesheets fail to load in your browser, the first capture note under the player says so — _2 images didn't load in this replay_, with the sites they came from and what can stop a file, from your user's sign-in to an ad or tracker blocker in your own browser — and **Session details** (`I`) → **Fidelity** → **Missing assets** lists each address. Both cover every tab the player has played since you opened the session, not only the page on the stage. The list keeps the first 200 addresses: past that, the note says so, for example _At least 200 images didn't load in this replay_, and the list ends with _More failed than this; only the first 200 are listed._ Both link to [Images, icons or styles are missing in the replay](/docs/rum/session-replay-troubleshooting#images-icons-or-styles-are-missing-in-the-replay), which goes through the causes and what to change. The list covers `<img>` images and `<link>` stylesheets. A CSS background image or a font that fails is not listed, and neither is anything inside a shadow root or a frame, so look for those in your browser's developer tools. An image your page created in the browser (a `blob:` address, as upload previews and images fetched with a token often are) never loads in a replay, because the address means something only inside your user's tab, and it is not listed either.

## Retention and deletion

Recordings are kept for 7 days by default; 1, 14, 30 and 90 days are also available per application. The expiry is computed from the session's start, not from when each chunk arrived, so a session expires as a whole rather than losing its later minutes first. The session list shows the expiry on each row ("expires in 6d").

Be aware that the session row expires with its footage: error counts, frustration signals, device facts and the rest of the metadata share the recording's retention and are gone when it is. The spans and exceptions stamped with the session's id follow the telemetry retention of the application instead and remain searchable by session id in their own explorers; backend logs linked by trace id stay searchable by that trace id. Removal runs in the background, so for a short while after the expiry a session can still be listed while the player explains that its footage has expired; once the row is gone, a saved link answers "expired on ⟨date⟩ under the application's N-day retention".

### Erasing sessions

To satisfy a deletion request, file an erasure request through the OneUptime API — the `/rum-session-erasure-request` resource; there is no dashboard form for it yet. A request needs `CreateRumSessionErasureRequest` (or a Project Owner or Project Admin) and takes:

| Field | Values |
| --- | --- |
| `requestType` | `BySessionId`, `ByIdentifiedUserKey`, `ByDateRange` or `ByRumApplication`. |
| `targetValue` | The session id, the end-user key as stored on the session (the one-way derivation of the reference — the raw reference is never accepted, by design), or the application id. Unused for a date range. |
| `startDate` / `endDate` | The window for `ByDateRange`. |
| `rumApplicationId` | The application the request applies to. |

Two honest limits on `ByIdentifiedUserKey`. The key is not shown anywhere in the dashboard: it comes back as `identifiedUserKey` on each row of the session list API (`POST /telemetry/rum/session-replay/list`), so today an erasure by user starts with a `user:` search there and a copy of that field. And a session recorded while **Capture end-user identity** was off has no key at all — nothing about the person was stored — so it can only be reached by session id, date range or application.

Each request records its `status` (`Pending`, `InProgress`, `Completed`, `Failed`), the `sessionsDeleted`, `chunksDeleted` and `productAnalyticsRowsDeleted` counts and any `failureReason`; `ReadRumSessionErasureRequest` lets someone review them. Erasure removes the recording and the telemetry linked to those sessions, and any recording still in flight when the request completes is dropped rather than written. A link to an erased session answers "erased" rather than "not found". The linked telemetry is:

- every span and exception stamped with the session's id, including the backend spans stamped [automatically](#correlating-with-your-other-telemetry) in every service that forwarded the trace context, and any log that carries the id itself;
- the logs, exceptions and spans of every trace that belongs to the erased sessions alone: every stamped span in the trace carries one of their ids, and nothing in the trace started more than ten minutes before the first or after the last of those spans. That covers the backend logs of the requests your pages made to their own origin, which share a trace id with those stamped spans.

Erasure does not follow a trace id any further, so it leaves in place:

- telemetry the player matched to the recording only by a trace id the recording observed, because nothing in that trace carries the session id: requests to APIs on another origin listed in [Trace propagation origins](#apis-on-another-origin), requests that already carried a `tracestate`, and other trace ids your page set on requests that carried no session id;
- the rest of a trace shared with other sessions, or of one that started more than ten minutes before its first stamped span or continued more than ten minutes after its last (a trace id your page reuses across visitors, a long-running trace the request joined): only its rows stamped with an erased id are removed, because the others can belong to other people;
- the rest of a trace shared only by erased sessions that erasure handles in different batches. Erasure judges ownership per batch of up to 1,000 sessions, so in an erasure that covers more sessions than that (by application or by date range, typically), a trace two of them share can count as shared in each batch, and only its rows stamped with an erased id are removed.

Delete that telemetry by trace id yourself, or let telemetry retention remove it. Erasure only removes rows in this project. And a tab that is still open when its session is erased keeps sending the erased id on its requests until that session ends (30 minutes idle, or the 4-hour cap), so backend spans stamped after the erasure are not removed; telemetry retention removes them.

Because stamping reaches every service a browser request passed through, an erasure by application or by date range also removes the backend spans, logs and exceptions of that browser traffic, within the limits above, which on a busy application is a lot of rows. Erasure by user key, date range or application finds its sessions through the session list, which expires with the footage (see above); once a recording has expired, erase its telemetry with `BySessionId`, since the id is on the stamped spans, or let telemetry retention remove it.

## Who can watch a recording

Watching a recording is a separate permission from listing sessions, and neither is granted by the project-wide Viewer role. Project Owners and Project Admins hold all of them.

| Permission | Unlocks |
| --- | --- |
| `ReadRumSessionReplay` (_List Session Replays_) | The session list, the Users page and each session's metadata: counts, signals, device, the visitor id — but not the recording, and not who the user was. A support engineer can triage which sessions errored without playing anyone's screen back. |
| `ReadRumSessionReplayPayload` (_Watch Session Replays_) | Playing a recording back, and reading the identified user's reference and traits in the list, the player and the `user:` filter. |
| `ReadRumSessionReplayAudit` (_Read Session Replay Audit_) | The **Replay Access Log** — who watched what. |
| `DeleteRumSessionReplay` (_Delete Session Replays_) | Deleting recordings. |
| `CreateRumSessionErasureRequest` / `ReadRumSessionErasureRequest` | Filing and reviewing erasure requests. |

Label-based access applies: a member restricted to a set of labels can only reach applications carrying one of them, and the identity gate honours the same scope. A member whose grant is scoped to **Owned** reaches the applications they or one of their teams own, and a block with labels on one of these permissions takes the applications carrying those labels away, whatever else the member holds. See [Telemetry](/docs/permissions/index) in Users, Teams & Permissions.

Every playback is recorded in an audit trail on the application's **Replay Access Log** page: who watched which session, when, from what IP address and user agent, for how long (reported in 15-second buckets while the player is actually playing, so "< 15s" means it was opened and closed), and the reason — the incident or exception the viewer arrived from, when there was one. Refreshing a live session does not add entries; each open of the player adds one.

## Troubleshooting

Under the default _Always_ trigger a working page posts a chunk about every 15 seconds while the user is doing something; an idle page posts nothing, so interact with it before you decide the install is broken. Under _On error or frustration_, a healthy page makes exactly one request to OneUptime per page load, the config fetch, and posts nothing else until an error, a 5xx, a frustration signal or a performance budget breach happens. From a Network tab, that looks just like an install that does not work.

Two things tell you which one you are looking at:

- **From the server's side**, the application's **Health** page (see [Recording health](#recording-health)) and the **Test your installation** panel on **Replay Policy**.
- **From the browser's side**, the recorder's own diagnostics. Turn them on and reload:

  ```js
  localStorage.setItem("oneuptime.sessionReplay.debug", "true");
  // then reload the page
  ```

  Every decision the recorder makes is then printed with a stable code, and `OneUptimeReplay.getDiagnostics()` returns the last 250 of them with the recorder's `state`, `decisions` and `capabilities`, whether or not diagnostics were on when they happened. It carries no page content, so it is safe to paste into a support ticket, and the **Health** page has a box that explains it for you.

[Session Replay Troubleshooting](/docs/rum/session-replay-troubleshooting) explains every code and what to do about it. If recordings arrive and play but images, icons or styles are missing from them, see [Images, icons or styles are missing in the replay](/docs/rum/session-replay-troubleshooting#images-icons-or-styles-are-missing-in-the-replay).

## Self-hosted notes

- Session Replay is off on a self-hosted server until you turn it on, so recordings cannot fill ClickHouse's disk before you have sized it. Size the disk and the daily limit below first. Then, on Docker Compose, set `SESSION_REPLAY_ENABLED_BY_DEFAULT=true` in `config.env` and run `npm start`. On Kubernetes, set `sessionReplay.enabledByDefault: true` in the Helm values and run `helm upgrade`. Set it back to `false` to turn it off for the whole server: recorders already running on customer pages then stop recording, not just uploading.
- Set `SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY` to bound disk use. Replay is the largest table in the system, and an unbounded configuration can push ClickHouse into capacity pruning. When the limit is spent the **Health** page reads "Uploads paused for today". The app enforces the limit, and the background worker computes the percentages behind the [storage budget alerts](#storage-budget-alerts) from its own copy of the variable, so both need the same value. On Docker Compose, set it in `config.env`: one `app` container runs both. On Helm, set `sessionReplay.maxBytesPerProjectPerDay`: the chart gives the `app` and `worker` pods the same value. An `extraEnv` entry of the same name wins over it, and a component's own `extraEnv` entry wins over the chart-wide entry of the same name, so if you set it in `extraEnv`, set it chart-wide. OneUptime copies the usage counters to PostgreSQL every minute, so they go on from there when Valkey has restarted and is empty.
- `SESSION_REPLAY_INGEST_ENABLED=false` (`sessionReplay.ingestEnabled: false` on Helm) refuses every recording from every project at once, without changing any project's settings. Recorders are told to stop, and the **Health** page says ingest is switched off on this deployment.
- Every session replay setting is in `config.example.env`, with what it does, and in the Helm chart's `sessionReplay` values: see the chart's [Session replay](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#session-replay) settings.
- Recordings are stored in ClickHouse. No object storage is required.
- A `Content-Security-Policy` header that a reverse proxy adds to the OneUptime dashboard also applies inside the replay, so its `img-src`, `style-src` and `font-src` must allow the sites your recorded pages load images, stylesheets and fonts from. See [Images, styles and fonts during playback](#images-styles-and-fonts-during-playback).
- `SESSION_REPLAY_DEBUG=true` (`sessionReplay.debug: true` on Helm) makes every recorder this deployment serves print its decisions to the browser console. It is the one diagnostics switch that does not need somebody at the failing browser, so it is useful when a customer reports "nothing happens" on a page you cannot open a console on. It changes no policy — not sampling, not masking, not consent — but it logs on every page every recorder runs on, so turn it on, collect one reload, and turn it off.

## Next steps

:::cards
- [Session Replay Troubleshooting](/docs/rum/session-replay-troubleshooting): Every recorder code, and what to do about it.
- [Browser Setup](/docs/rum/browser-setup): Add OpenTelemetry traces, logs and Core Web Vitals to the same pages.
- [Managing Applications](/docs/rum/applications): Retention, labels and who may watch recordings.
- [Metrics Monitor](/docs/monitor/metrics-monitor): Alert on the storage budget metrics, or anything else your app sends.
:::
