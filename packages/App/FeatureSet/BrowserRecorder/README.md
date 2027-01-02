# OneUptime Session Replay — Browser Recorder

The recorder that runs on a **customer's** website. It is the only OneUptime
bundle that executes on a third-party origin, in an end user's browser, over
content we do not own — so almost every decision in here is a privacy or a
politeness decision rather than a functional one.

## What it does

Records the DOM with [rrweb](https://github.com/rrweb-io/rrweb) and uploads it
in 15 s / 256 KB chunks. **The shipped defaults are capture trigger `Always`
at a 100% sample**: every session records from its first event, and the
Dashboard's session list fills up without anyone touching a setting. The
per-application policy can narrow that in two independent ways:

- **Sample percentage** below 100 records a deterministic subset of sessions
  (the draw is a pure function of the session id, so the recorder and the
  ingest gate always agree).
- **Capture trigger `OnErrorOrFrustration`** keeps the last 60 s / 2 MB of
  events in an in-memory ring buffer and uploads **only when something went
  wrong**: an uncaught error, an unhandled rejection, a 5xx from an
  instrumented request, a rage / dead / error click, refresh rage, a
  performance-budget breach, or an explicit `captureSession()`. The pre-roll
  becomes the first chunk, so the recording shows what led up to the failure.
  That mode cuts storage and privacy exposure by roughly 15x versus recording
  everyone; it is a choice, not the default.

Masking happens **at capture, in the browser, before compression**. The server
never receives unmasked content, so nothing here can be repaired after the
fact.

## Installing it on a site

```html
<script
  src="https://oneuptime.com/telemetry/session-replay/v1/recorder.js"
  data-oneuptime-host="https://oneuptime.com"
  data-oneuptime-token="YOUR_TELEMETRY_INGESTION_KEY"
  data-oneuptime-app-identifier="YOUR_RUM_APP_IDENTIFIER"
  async
></script>
```

Or, if you prefer configuring before the tag loads:

```html
<script>
  window.__ONEUPTIME_SESSION_REPLAY__ = {
    host: "https://oneuptime.com",
    token: "YOUR_TELEMETRY_INGESTION_KEY",
    appIdentifier: "YOUR_RUM_APP_IDENTIFIER",
    userRef: "user-1234", // optional, hashed server-side
    appVersion: "2.3.1", // optional, the app version Product Analytics breaks down by
  };
</script>
<script
  src="https://oneuptime.com/telemetry/session-replay/v1/recorder.js"
  async
></script>
```

### Content Security Policy

A customer with `script-src 'self'` cannot load the recorder, and
`connect-src 'self'` blocks ingest. **Both fail silently**, so if you have a
CSP you need these directives:

```
script-src  https://oneuptime.com;
connect-src https://oneuptime.com;
```

If you self-host the bundle or proxy `/session-replay/*` through your own
domain, substitute your origin. Use the Dashboard's "test your installation"
panel to confirm — server telemetry cannot see a recorder that never loaded.

### Public API

Available on `window.OneUptimeReplay` once the artifact has loaded, and via
`window.OneUptimeReplayQueue`, an array of `[command, ...arguments]` entries.

| call                               | effect                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                               |
| ---------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `grantConsent()`                   | permits upload; required when the app's consent mode is `RequireExplicit`. After a `revokeConsent()` it starts a fresh session - consent platforms fire reject-then-accept inside one page life routinely                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                            |
| `revokeConsent()`                  | stops uploading, drops the buffer, the retry queue and an upload that is under way, and clears the stored session identity. Nothing recorded under the withdrawn consent survives; a later grant covers only what happens after it. Where nothing records, and after `stop()`, it deletes what is kept in the browser all the same: the ids and the footage that waited for a connection                                                                                                                                                                                                                                                                                                                                                             |
| `captureSession(reason?)`          | uploads this session even though nothing went wrong; the reason lands on the timeline                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                |
| `identify(userRef, traits?)`       | attaches an opaque user reference (hashed server-side unless identity capture is enabled) and optional traits (plan, role, tenant), capped, stringified and masked before they leave the page. The reference identifies the SESSION - every page and tab of it, from its start - and a reference for a different user than the one the session belongs to ends it and starts a new session (see "Session user" under the privacy model)                                                                                                                                                                                                                                                                                                              |
| `track(name, properties?)`         | a business event ("checkout_failed") as an in-band marker the rail and timeline show; with the application's product analytics events on, also an event its Events, Funnels and User Retention pages count, from every session the policy lets the recorder run in, recorded or not (see "Product analytics events" below)                                                                                                                                                                                                                                                                                                                                                                                                                           |
| `metric(name, value, attributes?)` | a number the page measured, sent as a point of a metric of the application's: `name` is at most 100 characters of letters, digits, `_`, `.`, `-` and `/`, starts with a letter and never with `oneuptime.`; `value` is a finite number; `attributes` are capped as `track()` properties are. Needs product analytics events on; otherwise it logs `metric-analytics-off` and sends nothing                                                                                                                                                                                                                                                                                                                                                           |
| `setTags(tags)`                    | replaces the session's tags, which are searchable from the session list as `tag:key=value`                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                           |
| `addTag(key, value)`               | adds or overwrites one tag, keeping the rest                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                         |
| `onSessionChange(cb)`              | called with `(sessionId, tabId)` immediately when a session exists and again on every rotation; returns an unsubscribe. **Optional**: backend telemetry caused by the page's own-origin requests links to the recording without it (see "headers added to the page's own requests" under the privacy model). Use it to stamp `session.id` on the page's own browser OpenTelemetry spans with a span processor whose `onStart` sets the attribute (the docs' Browser Setup page has one), not on the resource: `resource.attributes` would re-label spans still waiting in the export batch when the session rotates. It fires as soon as the recorder starts, before consent or a capture trigger, so gate on your own consent state if that matters |
| `stop()`                           | stops recording                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                      |
| `pause()` / `resume()`             | the page holds recording while it shows what it does not want recorded, and lets it go on: the idle pause (see "Idle pause"), held by the page rather than the clock, its paused marker saying `reason: "page"`. Nothing is captured until `resume()`, which reopens the same session on a fresh snapshot; the visitor's input and `captureSession()` resume nothing. Queued before the artifact loads, the recorder starts paused and never snapshots that page (issue #6834)                                                                                                                                                                                                                                                                       |
| `getSessionId()`                   | the current session id, or null                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                      |
| `getVisitorId()`                   | the anonymous visitor id every session from this browser profile carries (32 hex characters), or `""` before start, after `stop()` and while consent is withdrawn. See "Anonymous visitor id" under the privacy model                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                |
| `setDebug(bool)`                   | turn the console diagnostics on or off for this page                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                 |
| `getDiagnostics()`                 | the recorder's state plus its last 250 decisions, kept whether or not diagnostics were on                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                            |

**The queue is live, before AND after the artifact loads.** It exists because
the artifact is ~90 KB of script and a consent banner is not going to wait for
it, but the reverse case is the common one: the recorder is usually there
within a second and the banner is clicked minutes later. So a `push` onto
`window.OneUptimeReplayQueue` is applied immediately once the recorder exists,
and queued entries are applied at bootstrap - the page never has to know which
side of the load it is on:

```js
(window.OneUptimeReplayQueue = window.OneUptimeReplayQueue || []).push([
  "grantConsent",
]);
```

Commands: `["grantConsent"]`, `["revokeConsent"]`, `["stop"]`, `["pause"]`, `["resume"]`,
`["identify", ref, traits]`, `["setTags", tags]`, `["addTag", key, value]`,
`["track", name, properties]`, `["metric", name, value, attributes]`,
`["captureSession", reason]`,
`["onSessionChange", callback]`. Anything queued before the artifact arrives is
applied in order; `identify`, `setTags`, `addTag` and the consent decisions run
BEFORE the recorder starts, so chunk 0 - the one chunk guaranteed to carry the
session meta - already knows who the user is, while `track`, `metric` and
`captureSession` run after start, where there is a stream for them to land in.
On a page the loader leaves without a recorder (recording is off, the visitor
was not sampled, OneUptime cannot be reached) there is no
`window.OneUptimeReplay`, and the loader reads the queue for one command:
`["revokeConsent"]`, which deletes what earlier pages kept in the browser
(src/Withdrawal.ts).
An unrecognised name is dropped with a `command-queue-unknown-command`
diagnostic rather than in silence, and a call that finds no recorder at all
logs `api-no-recorder` - except on a page the browser is prerendering, where
the recorder waits for the visitor to open the page and a call made on
`window.OneUptimeReplay` meanwhile is queued like a pushed one.

**Tags are the one host-supplied string that is never masked.** Values passed
to `setTags()` / `addTag()` are stored verbatim in every masking mode,
including `MaskAllText`, because their whole purpose is to be searchable
(`tag:build=1.2.3`) - and they are visible to everyone who can list sessions,
which is a wider audience than the identity ACL protecting `identify()`
traits. Do not put page text, an email address or anything else you would not
want in a session list into a tag; use `identify()` traits for that.

What a page puts in a tag anyway is caught on the server, not here. The
production review flags a `setTags()` / `addTag()` call, or the same pushed
onto the command queue, that hands a tag personal data or a secret, before
the change merges. Data Security reads every session's tags and reports what
it finds at `sessions.tags.<key>`, and **Scrub It** hides that data in new
sessions' tags at ingest, with the project's log scrub rules for every
service (#11458). The recorder does not warn about a tag that looks
sensitive, even while you develop: a page has no development mode the
recorder can rely on (the script is served by OneUptime and never built with
your code, so there is no `NODE_ENV` or `__DEV__` to read), its console
output is off by default by design and the debug switch is for
troubleshooting an installation, and a classifier shipped to every
visitor's browser would cost bytes and CPU on every page and still miss what
the server's finds.

### Product analytics events

`src/ProductAnalytics.ts` is a second, light channel beside the recording, on
only when the application has product analytics events on (the replay
config's `productAnalytics.enabled`). It sends each session's start, each page
it views (a single-page app's route changes included, noticed by a
one-second look at the location rather than by patching `history`), every
`track()` event and every `metric()` point, as small JSON batches to
`POST /telemetry/session-replay/v1/events` - from **every** session the
policy lets the recorder run in, the ones the replay sample leaves out too,
so Product Analytics counts everyone while recordings stay sampled. The wire
contract, its caps and the parser the ingest worker runs over the same bytes
live in `Common/Types/Rum/ProductAnalyticsEvents.ts`.

- **The host decides who and whether.** Session, visitor, consent and the
  signed-in user all come from the replay recorder, so an event and a
  recording of one visit carry the same ids. Nothing is sent under DNT / GPC
  or before consent where the policy requires it: events wait for
  `grantConsent()` (at most 500 of them, then the oldest are dropped and
  counted) and `revokeConsent()` drops them.
- **Masked as the recording is.** Property and attribute values go through
  the same masking as `track()` markers, a page is its scrubbed path (never
  its query or fragment), and of the `identify()` traits only the keys listed
  as the application's user properties leave the page, and none while
  identity capture is off.
- **Batches, not beacons.** A batch goes every 5 seconds and when the tab is
  hidden (a keepalive `fetch`, under the 64 KB those share), at most 100
  events and 100 metric points each. A failed batch is retried with backoff
  up to 5 minutes (a `Retry-After` is honoured up to 300 seconds); a 204, 400,
  401, 403 or 404 stops the channel for the page, with `analytics-stopped`
  saying why.
- **The app's version.** `data-oneuptime-app-version` on the tag, or
  `appVersion` on the global (issue #6625), names the web app's version.
  It is trimmed, held to 64 characters and dropped if it holds a control
  character (`toSessionReplayAppVersion`), goes with every session event and
  with each recording chunk's metadata, and is what Product Analytics breaks
  users and sessions down by for a web app; a page that sets none has none.
  Optional: an older page, and an older recorder, change nothing.
- **Diagnostics.** `getDiagnostics().productAnalytics` reports `state`,
  `pending` and `dropped`; the codes (`analytics-started`,
  `analytics-stopped`, `metric-analytics-off`, `metric-name-refused`,
  `metric-value-refused`) are explained on the troubleshooting page like
  every other one.

### Diagnostics

Every gate in this package fails **closed and silent**: no init options, a privacy signal, a config
fetch that 404s behind a reverse proxy, an application somebody switched off, a deployment whose
recorder artifact was never built, a session that lost the sample draw, a consent mode nobody
granted, a 401 that trips the circuit breaker. Every one of those produces the same observable
outcome on a customer's page — nothing, not even a network request — and server telemetry cannot see
a recorder that never loaded.

`src/Debug.ts` is the other half of the Dashboard's "test your installation" panel: the browser's
side of the answer. It is **off by default** (a RUM script must not print into a customer's end
users' consoles) and turns on without a redeploy, because the page that is failing is usually
production:

```js
localStorage.setItem("oneuptime.sessionReplay.debug", "true"); // then reload
```

…or `?oneuptime_debug=1` on the URL, `data-oneuptime-debug="true"` on the tag, `debug: true` in the
init global, `OneUptimeReplay.setDebug(true)` at runtime, or `SESSION_REPLAY_DEBUG=true` on the
OneUptime deployment for every recorder it serves.

Two properties are load-bearing and both have tests:

- **Records are always kept; the switch gates OUTPUT.** The ring holds 250 entries, every call site
  is a cold path (startup, a config fetch, a chunk boundary — never the rrweb emit hot path), and
  the state lives on a global so the **loader stub** and the artifact share one timeline. So
  `getDiagnostics()` returns the stub's records too, which are the ones that explain why the
  artifact was never reached — and it works on a page nobody thought to instrument first.
- **No page content, ever.** `DebugDetail` admits only primitives, values are truncated, and a
  non-primitive handed in from untyped JavaScript is replaced with `<object omitted>` rather than
  stringified. A diagnostics channel that could carry a DOM node would be a second, unmasked egress
  path for exactly the data the rest of this package exists to protect.

Each record carries a stable kebab-case `code`; `/docs/rum/session-replay-troubleshooting` is the
index of what every one of them means. The messages in the bundle are deliberately terse for the
same reason the loader has a byte budget at all — the remediation prose lives in the docs, not in
every visitor's download.

Diagnostics are printed through `console.warn` / `console.info`, which the console recorder
patches. Lines carrying the `[OneUptime Session Replay]` prefix are recognised and **never
recorded** into the replay, and they cost nothing against the console cap — turning diagnostics on
does not put OneUptime's own output into the customer's session.

## Two-stage load

`/telemetry/session-replay/v1/recorder.js` is a **~6 KB gzip loader stub**
served with `Cache-Control: public, max-age=300`. It fetches the policy,
honours `enabled` / consent / DNT / GPC and the sample percentage, and only
then injects the recorder build the policy names:
`/telemetry/session-replay/latest/recorder.<hash>.js`, where `<hash>` is the
config's `recorderArtifactHash` (16 base64url characters of the bundle's
SHA-384). That URL serves exactly those bytes or a `no-store` 404, so it is
`Cache-Control: public, max-age=31536000, immutable`, and the script tag
carries the SRI hash returned by config. A config without a hash makes the
loader fall back to the mutable `/telemetry/session-replay/latest/recorder.js`.

This split is the whole reason a bad masking release is recoverable. Without
it, a regression is live in every customer's browser for the full cache TTL
with no remedy — they are third parties, and we cannot reach their end users.
With it, deploying replacement bytes changes the build the policy names, and
the kill switch stops **recording** rather than merely stopping ingest.

`public/dist/manifest.json` carries the literal recorder label `latest`, the
gzip sizes and the SHA-384 integrity hashes. It is the **single source of
truth** for whether the artifact was built and which integrity value and
content hash config must return: read it through `Manifest.ts`
(`getRecorderVersion()`, `getRecorderIntegrity()`, `getRecorderContentHash()`,
`getImmutableRecorderPath()`), never from an independently-defaulted env var.

`src/Config.ts` accepts only exact lowercase `latest` and a hash matching
`IMMUTABLE_RECORDER_HASH_PATTERN`, and builds the URLs above from them. Any
other value is rejected before it can become a script URL.

`no-store` on the mutable `latest/recorder.js` is intentional. Reusing old
bytes at that URL while config advertises a new SRI value would make the
browser reject the recorder — the original failure mode.

### The policy a browser keeps

`GET /telemetry/session-replay/v1/config` is `no-store`, with one exception:
a live answer to a web page that names no visitor (no user-ref header) and
names its build by hash is `private, max-age=60` with a weak `ETag`, and a
revalidation of an unchanged policy is a `304`. A multi-page site asks for
the same policy on every page load; this keeps a visitor's next pages from
asking again within the minute. `getSessionReplayConfigCacheControl` in
`Common/Types/Rum/SessionReplayConfigCaching.ts` holds the rule and why each
other answer stays `no-store`: a targeting answer is one-shot, a stop must
not outlive its cause, and a policy without a hash would pin the mutable
URL's SRI.

After an upgrade within that minute a kept policy names a build the server no
longer has, and its URL is a 404. The loader then asks for the policy once
more with `cache: "no-cache"`, which revalidates and replaces the kept copy,
and loads the build that answer names (`loadWithPolicy` in `src/Loader.ts`).
`Tests/RealBrowserPolicyCache.test.ts` shows both in a real Chromium.

### The route the artifacts need

Not mounted by this package — it has no server. Whatever mounts it must serve:

| path                                                  | file                      | headers                                                                   |
| ----------------------------------------------------- | ------------------------- | ------------------------------------------------------------------------- |
| `/telemetry/session-replay/v1/recorder.js`            | `public/dist/loader.js`   | `Cache-Control: public, max-age=300`                                      |
| `/telemetry/session-replay/latest/recorder.<hash>.js` | `public/dist/recorder.js` | `Cache-Control: public, max-age=31536000, immutable`; any other hash: 404 |
| `/telemetry/session-replay/latest/recorder.js`        | `public/dist/recorder.js` | `Cache-Control: no-store`                                                 |

All need `Content-Type: application/javascript; charset=utf-8`,
`Access-Control-Allow-Origin: *` (the artifact is loaded cross-origin with
`crossorigin="anonymous"`, which SRI requires), and no cookies. The config
endpoint must return the manifest's `recorder.js` integrity hash as
`recorderIntegrity` and its content hash as `recorderArtifactHash`, or the
loader injects a script tag with no integrity attribute and the SRI pin is
inert, or falls back to the mutable URL.

## Privacy model

| control                                      | behaviour                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                           |
| -------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| masking mode                                 | `MaskSensitiveInputsOnly` by default: only declared-sensitive fields are masked, and page text and ordinary input values are recorded verbatim. `MaskInputsOnly` additionally masks every input value, and what is written in an editor (`contenteditable`, a frame in `designMode`), also once that is locked; `MaskAllText` also replaces every text node - and every text-like attribute, see below - with a fixed-width placeholder.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                            |
| input values                                 | ordinary values are recorded under the default mode and masked under the other two. Passwords, sensitive-`autocomplete` fields (a `<select>` of a card's expiry date too) and **`type="hidden"` inputs** are masked in **every** mode: nobody sees a hidden field on the page, and what it holds (CSRF tokens, user ids, pre-filled emails) is exactly what a viewer must not read out of a recording. The `value` of a radio button or a checkbox is one too: that it is ticked is recorded, and what it stands for only where values are. A field is recorded with what it holds now, so one the visitor emptied is recorded empty and not with the `value` its markup has.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                       |
| who decides                                  | `maskAllInputs: false` with an explicit `maskInputOptions` table whose `input` key matches every `<input>` by **tag name**. That routes every input, hidden ones included, through our own `maskInputFn`. (`true` would make rrweb discard the table and use its own type-keyed one, which has no `hidden` entry - see `Masking.getRrwebMaskingOptions`.) rrweb's own policy reads the _current_ input type, which a show-password toggle mutates.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                  |
| attributes                                   | under `MaskAllText`, and in every mode inside what is masked (`.oneuptime-mask`, a mask selector): `alt`, `title`, `aria-label`, `aria-description`, `placeholder`, `label`, option values, **a `<meta>` tag's `content`**, **the `value` of `type="submit"` / `"button"` / `"reset"` inputs**, free-text `data-*` values, `srcdoc`, and `href` on links (`mailto:` / `tel:` redacted, navigational URLs scrubbed) are masked in attribute mutations and in full snapshots. The last two are there because rrweb reaches neither: a meta tag has no text node for `maskTextFn`, and rrweb-snapshot skips `maskInputValue` for submit and button inputs (their value is a label, not typed input) - so `<meta name="description" content="Invoices for Alice Hartwell">` and `<input type="submit" value="Continue as alice@example.com">` used to survive verbatim. `src` / `srcset` / `poster` and short enum-like `data-*` tokens (`data-state="open"`) are kept because playback needs them.                                                                                                                                                                                                                                     |
| click labels                                 | a click emits `oneuptime.click` with a structural selector and a short label - `aria-label`, else the element's text. The label honours **block and mask in every mode**: a click anywhere inside `blockSelectors` / `.oneuptime-block` has no label at all and is reported against the blocked element itself (never its inner structure), and an element that CONTAINS a masked, blocked or value-bearing descendant is labelled from its own direct text nodes only - `textContent` concatenates every descendant, so a card wrapping a `.oneuptime-mask` span used to ship the span's words. Under `MaskAllText` there is no label at all, and a form control's typed value is never one, nor what is written in an editor where that is masked.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                |
| tags                                         | `setTags()` / `addTag()` values are stored **verbatim in every masking mode**, including `MaskAllText`: they exist to be searched (`tag:build=1.2.3`), and masking them would defeat that. They are readable by everyone who can list sessions - a wider audience than the identity ACL over `identify()` traits - so page text does not belong in one. Data Security reads them (`sessions.tags.<key>`), and log scrub rules for every service hide what they match in new sessions' tags at ingest.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                               |
| mask width                                   | fixed, never derived from the value's length. rrweb's default `'*'.repeat(value.length)` is a length oracle for passwords, OTPs and card numbers.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                   |
| sticky password masking                      | once a node has ever been `type=password` or carried a sensitive `autocomplete` token it stays masked for the life of the page - wherever on it the field is (an open shadow root, a same-origin frame) and whenever it was added, because a field is looked at when it is recorded and not by a listener or a scan - **and the `type` mutation from a show-password toggle is suppressed from the event stream**; a later snapshot has it as the password field it was                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                             |
| file inputs                                  | value always blanked; the DOM value is `C:\fakepath\<real filename>` and filenames are routinely personal                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                           |
| input timing                                 | quantised to 250 ms buckets, because inter-keystroke timing is a published side channel even for a masked field                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                     |
| URLs                                         | origin + path only; query and fragment dropped, except a hash router's route (`#/orders/42`), kept as a path is; uuid / object-id / email / long-digit / opaque-token path segments redacted. Applied to the chunk URL, the entry URL, rrweb `Meta` hrefs and every network event.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                  |
| network                                      | method, scrubbed URL, status, duration, size, and the request's trace id. **Never bodies. `Authorization` and `Cookie` are never recorded or inspected**; a request's headers are copied only to re-send it with `traceparent` / `tracestate` added. Of the request headers only `traceparent` is read, and `tracestate` is checked for presence only.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                              |
| headers added to the page's own requests     | while the session is **uploading with consent**, `fetch` / `XMLHttpRequest` requests to the page's own origin get `traceparent` (unless they carry one, or a tracer inside ours or a vendor agent configured to trace them will add one) and `tracestate: oneuptime=sid:<session id>` (unless they carry a tracestate). The session id is random and stays the same for the visit (up to 4 h); the page's backend OpenTelemetry forwards it, like any tracestate, to every service it calls, third parties included. **The visitor id is never sent.** Nothing is added to same-origin requests before consent, after `revokeConsent()`, after `stop()`, before an `OnErrorOrFrustration` trigger, for an unsampled session, or to a `POST` to an OpenTelemetry export path (`/v1/traces`, `/v1/logs`, `/v1/metrics`). Cross-origin APIs get a `traceparent` only, and only when listed in Trace propagation origins - and a listed origin gets it for **every** session, uploading or not, exactly as before the same-origin half existed. The application's **Same-origin trace propagation** switch turns the same-origin half off without a redeploy; an own origin that is also listed keeps getting the listed `traceparent`. |
| console                                      | `error` and `warn` only, capped at 100 entries per session with one in-band marker when the cap is hit. Arguments go through the text-node transform; objects are serialised **shallowly** (two levels, ten keys, 64-char strings, 512 chars total) with sensitive-looking keys (`password`, `token`, `card`...) redacted in every mode.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                            |
| errors                                       | the message of an uncaught error or rejection goes through the text-node transform under `MaskAllText`, and of its stack only the kind of error and the frames are kept: V8 opens a stack with the whole message. The other two modes record both as they are. URLs in a stack are scrubbed in every mode.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                          |
| DNT / GPC                                    | honoured before rrweb loads. One rule: an explicit `data-oneuptime-respect-do-not-track` on the script tag wins (`"true"` honours the signal whatever the dashboard says; `"false"` records regardless - the customer owns the lawful basis for their site); with no page value the server policy decides.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                          |
| consent                                      | in `RequireExplicit` the recorder buffers but uploads nothing until `grantConsent()`; `revokeConsent()` drops everything held and a later grant starts a new session                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                |
| copy / paste / cut                           | never recorded                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                      |
| `.oneuptime-block`                           | element excluded from the DOM entirely                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                              |
| `.oneuptime-mask`                            | every text, text-like attribute and field value inside is masked, in every mode; so are those inside an open shadow root or a same-origin frame that is in it. An additional mask selector does the same                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                            |
| `.oneuptime-ignore`                          | what is entered inside is not recorded: no input event of any field in it, and a snapshot has its values masked and its boxes and circles ticked as the page had them                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                               |
| `.oneuptime-unmask`                          | under `MaskAllText` only, text inside it is recorded as written - for a page's own interface words. A closer `.oneuptime-mask` or mask selector masks again, form controls stay masked, attributes keep their masking (`Masking.UNMASK_CLASS_NAME`)                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                 |
| init global `maskAllText` / `blockSelectors` | a page can ask for more masking than its policy gives, never less: `MaskAllText` whatever the policy says, and block selectors added to the policy's (`src/PageMasking.ts`, artifact-only)                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                          |
| a selector the browser cannot read           | the rest of its list still works, and all it could have meant is hidden: every text for a mask selector, every page for a block selector, the page's own `blockSelectors` included. The diagnostics name it (`mask-selector-unreadable`, `block-selector-unreadable`)                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                               |

**Anonymous visitor id.** A session id lives for one visit (it rotates after
30 minutes idle or four hours), so two visits from the same browser would
share nothing a reader could group on. The recorder therefore also mints ONE
random id per browser profile and origin - 32 lowercase hex characters, the
same shape as a session id - keeps it in `localStorage` under
`oneuptime.replay.visitor` (so a site served from two hostnames or ports is
two visitors; only `identify()` joins them),
and repeats it on every chunk that carries meta. It is what lets the session
list group anonymous sessions by visitor ("this visitor came back three
times") and the player offer "other sessions from this visitor" for an
application whose pages never call `identify()`. It is **not** an identity:
it is random, minted client-side, carries no meaning outside the recordings
it links, and is **not** gated by the "Capture user identity" switch, because
it is a token the recorder made rather than a reference the page supplied.
It survives session rotation - that is its purpose - and is forgotten by
`revokeConsent()` together with the session, so a user who withdraws consent
is never re-linked to their earlier recordings; a later `grantConsent()`
mints a new one. Under DNT / GPC the recorder never loads, so nothing is
minted at all. `getVisitorId()` returns it.

**Session user.** `identify()` lives in the page's memory, but a session is
many pages: a multi-page app loads the recorder afresh on every navigation,
and every tab of the origin shares the session id. A page that never called
`identify()` - the login page a sign-in redirect lands on, a link opened in
a new tab - used to send the session's header an anonymous version, and an
identified session was listed as a visitor (#4206). So, **only while
"Capture user identity" is on**, the recorder keeps
`{ sessionId, userRef }` in `localStorage` under `oneuptime.replay.user` and
every page of that session names the user on its meta. The record is bound
to one session id and read as nobody for any other, so it never says who
uses the browser: a new session (idle rollover, duration cap) starts
anonymous unless the page that started it had identified the user itself.
It is removed by `revokeConsent()` with the rest of the identity state, and
never written while consent is withdrawn, under `RequireExplicit` before the
grant (unlike the random ids, it is a person's), or after `stop()`.

The decisions are `SessionIdentity.decideIdentify` in Common: an anonymous
session is **attached** to the user from its start (the pages before the
sign-in are the same visit); the same user changes nothing; a **different**
user - one person signed out and another signed in, in this tab or another

- ends the session (sealed under the previous user) and starts a new one
  with rotation reason `identity-change`. References are compared trimmed and
  case-sensitively, exactly as the server keys them. The server keeps the
  newest identity a session was given even when a later header version names
  nobody, so a page from an older recorder cannot undo it either.

### Known limits, stated plainly

- **Image and media URLs are recorded verbatim, in every mode.** `src`,
  `srcset` and `poster` are what the player draws the page from: it loads
  those images from their addresses while the recording is watched, for
  recordings made in the two permissive masking modes. A signed query
  string on one is a reference rather than readable text, but it is still a
  URL the page handed out, and one that is still valid loads. Under
  `MaskAllText` the addresses are kept but never loaded, and neither are
  the page's web fonts: the replay stays a wireframe. The player does the
  same, to be safe, for a session whose masking mode was not reported or is
  not one it recognises (its text still plays back as recorded). It goes by
  the mode the session reports, which is its most recent page's, so a
  session whose policy was relaxed while it recorded plays back relaxed.
  An image the page held as a `data:` URL is not an address but part of the
  recording, so it shows in every mode, `MaskAllText` included: block
  elements that can display a personal image that way (an upload preview,
  a scanned document). Short `data-*` tokens that CSS attribute selectors
  key on are kept too. Use `blockSelectors` or `.oneuptime-block` for
  elements whose URLs or data attributes are sensitive. In the two
  permissive masking modes attributes, like text, are recorded as-is by
  policy, but for those inside what is masked.
- **That a radio button or a checkbox is ticked is recorded in every mode**,
  and the page's own words beside it say what that means where page text is
  recorded. Put `.oneuptime-ignore` around a question whose answer is
  nobody's business: ticks inside it are not recorded at all.
- **An editor that draws what is typed itself is page text to the recorder.**
  CodeMirror 5, Monaco and Ace take the keys in a hidden field and show the
  text in elements of their own, which nothing marks as an editor. Under
  `MaskInputsOnly`, put `.oneuptime-mask` around one.
- Canvas / WebGL, cross-origin iframes, closed shadow roots, cross-origin
  stylesheets, web fonts and `<video>`/`<audio>` are not captured. Each is
  reported to the player as a machine-readable `fidelityNotices` code, so a
  viewer sees "this was not recorded" rather than an unexplained blank.
  Cross-origin stylesheets and web fonts still show at playback: the
  recording keeps their addresses (the `<link href>`, the `@font-face` `src`)
  and the player loads them from there (web fonts not under `MaskAllText`),
  so they only go missing when the viewer's browser cannot fetch them.
- **Watching a replay makes the viewer's browser request those addresses**:
  the images, the stylesheets rrweb could not inline and the web fonts, from
  the hosts the recorded page used, which see the viewer's IP address.
  `<img>` and `<link>` requests carry no `Referer`. The replay document's
  URL is the player's, session id included, so the stage gives it a
  `no-referrer` policy, and the player strips from every chunk, before
  rrweb builds anything from it, the recorded page's own referrer controls
  that would override that policy (`referrerpolicy` attributes, a
  `<meta name="referrer">`). Requests made by CSS the recording inlined
  (background images, `@font-face`) carry the Dashboard's origin to other
  hosts in Chromium, and the player's full URL when they go back to the
  Dashboard's own host; no request to another host carries the replay URL
  or the session id. Fonts are CORS requests from the Dashboard's origin.
  An asset behind the end user's sign-in, refused to other sites
  (`Cross-Origin-Resource-Policy`, hotlink rules), expired, gone, refused
  by the viewer's own ad or tracker blocker, or on a network the viewer
  cannot reach does not render; the player names the first 200 images and
  stylesheets that failed. A `blob:` image never loads outside the tab
  that made it, and is not named.
- **A tracking pixel would fire again on every watch.** The player removes
  the `src` and `srcset` of an `<img>` whose `width` and `height`
  attributes are both 1 or less before playback, so such a pixel is never
  requested. Any other image a page uses as a tracker is requested from the
  viewer's browser, with the viewer's cookies for that tracker, each time
  the replay is watched: block it at capture (`blockSelectors`,
  `.oneuptime-block`).
- **Relative `poster` addresses, and the legacy `background` attribute,**
  are the addresses rrweb does not make absolute. Left alone they would
  resolve against the replay document, which is the Dashboard, so before
  playback the player resolves them against the recorded page's `Meta`
  href (scrubbed to origin and path) or a recorded `<base href>`, and drops
  them when it has no page address for them.
- **A terminal flush is ONE keepalive request under a 56 KB cap**, however
  many chunks it carries. The browser counts the keepalive quota per ORIGIN
  across every in-flight request, so "one request per piece" is one request
  that fits and several the browser rejects.
  - `pagehide` always takes this path, and so does `visibilitychange` to
    hidden whenever the open chunk still fits the budget: Chrome dispatches
    both in the same synchronous unload sequence for a same-tab navigation,
    and anything handed to the ordinary (gzip, async) path there never gets
    its `fetch` issued at all. An open chunk larger than the budget still
    goes out through the ordinary path, which is the only one that can carry
    it — a tab hidden midway through a heavy interval can lose that tail.
  - Hiding does NOT seal the session. **Every `pagehide` does**, whatever
    `event.persisted` says. A page entering the back/forward cache
    (`persisted === true`) is sealed like any other: most cached pages are
    never restored — the user closes the browser and the cached document is
    evicted without another event — and the server only calls a session
    ended once every one of its tabs has, so one unsealed cached page used
    to keep the whole session "Recording now" until the idle finalizer ran.
    A page the browser kills or discards without `pagehide` still sends
    nothing and is left to the idle finalizer.
  - **A page restored from the back/forward cache records as a new tab.**
    On `pageshow` with `persisted === true` the sealed tab stays sealed: the
    recorder mints a fresh tab id, starts its chunk sequence (and the
    per-tab chunk cap) again at 0, re-checks the session's idle and duration
    limits (rotating onto a new session if they have passed), and opens
    chunk 0 on a full snapshot carrying the meta, the way a reloaded page
    would, followed by the `bfcache-restore` marker and fidelity notice.
    Nothing is ever minted under the old tab id again; `onSessionChange`
    listeners are told the new tab id.
  - **Nothing is posted after the seal.** Closing a visible tab fires
    `pagehide` BEFORE `visibilitychange` to hidden, so once the final chunk
    has gone the hidden handler, the flush timer and every other flush path
    stand down for that session and tab, and events recorded afterwards
    (the visibility change itself, rrweb's teardown mutations) are not
    uploaded. The server reads "a final chunk, and no chunk started after
    it" as _this tab has ended_ and stops showing the session as recording
    without waiting out the idle window. Hiding first and closing second
    still sends a non-final chunk and then the final one. The seal is lifted
    only by something that starts a new recording: a session rotation or a
    consent re-grant (a new session id), or a back/forward-cache restore (a
    new tab id).
  - The sealing chunk goes first, then the rest of the split newest-first,
    then chunks still waiting for a retry. What one request cannot carry is
    cut at the chunker, before a chunk index is minted for it, and reported
    as `droppedEvents` on the envelope with a `final-flush-truncated`
    diagnostic — an index minted for a request that is never issued is a hole
    the player reports as a missing chunk forever. Every piece beside the
    sealing one is charged its own envelope (8 KB) as well as its payload,
    so what is minted is what the request can carry.
  - **A sealing frame always goes on the wire.** When the newest piece of a
    final flush cannot fit one request by itself (one indivisible event
    larger than the 48 KB payload budget, such as a big DOM insertion just
    before the tab closed), the chunker drops its events and seals with an
    empty final piece instead: payload `[]`, `eventCount` 0, the dropped
    events added to `droppedEvents`, both offsets at the dropped footage's
    end, and the same signals, routes and meta. That piece costs the budget
    only its two bytes, so the older footage of the split still goes out
    beside it. The `final-chunk-too-large` diagnostic reports it with
    `sealed: true`. The transport keeps the same substitution as a backstop
    for a final frame that goes over the 56 KB quota only once its envelope
    is added.
  - A non-final terminal flush is now only a hidden tab's early flush. If
    its frame does not fit it is dropped whole, and `final-chunk-too-large`
    reports `sealed: false`: the tab did not close, so the session stays
    open with a gap.
- **The page's own requests carry trace context; other origins only when
  listed.** Installing the recorder is enough for the backend telemetry a
  page's requests cause to link to its recording. While the session is
  uploading with consent, `NetworkRecorder` adds to every `fetch` and
  `XMLHttpRequest` to the page's **own origin** (resolved through
  `<base href>`, as the browser resolves it):

  - `traceparent`, minted, unless the request already carries one (the
    page's value always wins, parseable or not) or a tracer inside our
    wrapper will add its own - a `fetch` / `XMLHttpRequest.send` marked
    `__wrapped` by shimmer (OpenTelemetry's instrumentations and the agents
    built on them, found through Sentry's wrapper too), or a vendor agent
    that is configured to trace this request. Two traceparent values on one
    XHR are unparseable, and that tracer's browser span should stay the
    parent. The vendor agents define their globals whether or not they
    trace, so each is asked at request time, and every read is in a
    try/catch that counts as "not tracing":

    - **Datadog RUM** (`DD_RUM`): only with a tracked Datadog session -
      `getInternalContext()` returns a context, which it does not before
      Datadog starts, before consent (`trackingConsent: "not-granted"`),
      after a failed init, or for a session `sessionSampleRate` left
      untracked, and in all of those Datadog's tracer adds nothing - and
      when `getInitConfiguration()` returns a config whose
      `allowedTracingUrls` has an entry matching the request's absolute URL
      by Datadog's own rules (a string by prefix, a RegExp by `test`, a
      function by calling it, `{ match, propagatorTypes }` by its `match`),
      and the first matching entry's `propagatorTypes` is absent or includes
      `tracecontext`. The async stub and an SDK that has not been
      initialised have neither, and have patched nothing. Datadog also
      injects only into a **trace-sampled** session: with `traceSampleRate`
      below 100 under the default `traceContextInjection: "sampled"`, it
      decides per session from a hash of the session id. The recorder does
      not replicate that hash and stands down for every tracked session, so
      the requests of a session Datadog does not trace-sample carry only our
      tracestate and do not link. `traceSampleRate: 100` links every
      session Datadog tracks; `traceContextInjection: "all"` makes Datadog
      send a traceparent in the other sessions too, but flagged not
      sampled, so a backend on the default `ParentBased` sampler drops
      those traces anyway.
    - **New Relic** (`NREUM`): only when distributed tracing is enabled -
      `NREUM.init.distributed_tracing.enabled` (the copy-paste snippet), or
      `init.distributed_tracing.enabled` of any agent the npm
      `@newrelic/browser-agent` registered in `NREUM.initializedAgents`
      (it leaves `NREUM.init` empty; the first four are read). The bare
      `newrelic` API global is not a reason. With distributed tracing on,
      New Relic also sends its **own** `tracestate`: on a `fetch` it
      replaces ours, and on an XHR it sets one before `send`, so the
      recorder adds none. Those requests are not stamped with the session;
      they link only by trace id, when the recording saw the traceparent
      (XHR and `Request` inputs yes; a `fetch` of a URL string or `URL`
      no, because New Relic sends a private copy of the init).
    - **Elastic APM** (`elasticApm`): only when `elasticApm.isActive()` is
      true, its configuration
      (`elasticApm.serviceFactory.getService("ConfigService")`) does not say
      `distributedTracing: false`, and its `distributedTracingHeaderName` is
      unset or `traceparent` (any case) - the legacy
      `elastic-apm-traceparent` is not a W3C header, so the recorder mints
      its own beside it. Elastic has no `getConfig()`; a configuration that
      cannot be read counts as Elastic's defaults, which trace.

    The tracestate is still added on a stand-down (the agent that adds the
    traceparent runs after us), so the request links only if that agent
    really adds a W3C traceparent. The first vendor stand-down of a page
    load is logged as `same-origin-propagation` with reason
    `agent-stand-down` and the agent's name: a request showing
    `tracestate: oneuptime=…` but no `traceparent` is that agent not
    propagating to the page's own origin - for Datadog, most often a session
    it does not trace-sample.

  - `tracestate: oneuptime=sid:<session id>`, plus `;p:<parent id>` when the
    traceparent is ours, unless the request already carries a tracestate. A
    stock OpenTelemetry backend extracts it, every span it exports inherits
    it, and span ingest stamps those spans with the session (the `p` lets it
    turn the backend's entry span back into the root span it really is).
    Backend logs and exceptions then join by trace id in the player.

  A same-origin request is never CORS-preflighted, so this needs no
  allowlist, and it is on by default; the application's **Same-origin trace
  propagation** switch turns it off without a redeploy (the recorder reads
  anything but a literal `true` from the server as off). A `Request` object
  on this path is rebuilt as
  `new Request(request, { headers, referrer: request.referrer, referrerPolicy: request.referrerPolicy })` -
  which proxies its body rather than reading it; the referrer fields are
  carried because any non-empty init resets them to the document default,
  which would turn a page's `no-referrer` into the full page URL as
  `Referer` - and a used one is sent untouched. Nothing is added to a
  `no-cors` request, to one whose headers are a one-shot iterator (reading
  it would consume the page's headers), to an `init` that is not a plain
  object (copying a `Request` or class instance, or an object that
  inherits its fields from a prototype, drops its method and body; plain
  means a null prototype or an `Object.prototype`, this realm's or
  another's), to the recorder's own uploads, to a `POST` to an
  OpenTelemetry export path - a URL whose path ends in `/v1/traces`,
  `/v1/logs` or `/v1/metrics`, a page proxying its browser exporter through
  its own origin, whose every export would otherwise become a
  forced-sampled trace stamped with the session - or from a sandboxed /
  `about:blank` / `srcdoc` / `file:` document, whose requests the browser
  does not treat as same-origin. Anything that throws while the headers are
  merged sends the page's own arguments. OTLP/HTTP exports are always
  `POST`, so any other method on those paths (an audit-log page's
  `GET /api/v1/logs`) is the app's own endpoint and is annotated as usual;
  and if the page's own origin is also in Trace propagation origins, its
  exports still get that list's `traceparent` - remove it from the list.

  Cross-origin APIs get a minted `traceparent` **only**, and only when the
  application's **trace propagation origins** list names them: adding any
  header turns a simple cross-origin request into a preflighted one, so each
  entry is the customer's statement that its API allows `traceparent` in
  `Access-Control-Allow-Headers`. Those requests match the recording by trace
  id; `Request` objects there are never annotated.

  A trace id the recorder MINTED for a same-origin request stays on the
  network event (clock alignment, "Backend for this request") but is kept out
  of `envelope.traceIds`: an endpoint with no tracing behind it would
  otherwise make every session advertise traces that open empty. Page-set
  ids, ids read back from a tracer inside ours, and listed-origin ids go into
  it as before.

  The read-back: a tracer inside our wrapper (OpenTelemetry's fetch
  instrumentation, loaded before the async recorder) sets its traceparent
  on the arguments we hand it, so the recorder reads the header back after
  the synchronous call and records the id really on the wire - on every
  request but the recorder's own uploads, including ones it adds nothing
  to, and again on a breaker retry, which that tracer gives a new id. For
  `fetch(url)` with no init such a tracer would build a private options
  object, so a string or URL call is handed an empty init the recorder
  keeps (`fetch(url, {})` is the same request); a `Request` is never given
  one, because the tracer sets the header on it in place.

- **Sampling.** A minted same-origin `traceparent` carries the sampled flag
  (`-01`), so a backend whose sampler is parent-based - the OpenTelemetry
  default - keeps every trace that starts in a recorded page, which is what
  makes the recording's backend side exist at all. On the same-origin path
  it is minted only for sessions that upload, never for one that will not
  have a recording. Origins listed in Trace propagation origins are
  different, exactly as before: their `-01` traceparent is minted for every
  session, recorded or not. A backend that wants ratio sampling for
  browser-started traces sets a remote-sampled-parent delegate **only on the
  service(s) the page calls directly**, e.g. in JavaScript
  `new ParentBasedSampler({ root: new TraceIdRatioBasedSampler(0.1), remoteParentSampled: new TraceIdRatioBasedSampler(0.1) })`,
  and keeps the default `ParentBased` sampler on every service downstream,
  so they follow the first hop's decision. Never downstream:
  `TraceIdRatioBased` hashes the trace id differently in each language SDK
  (JavaScript XORs its 32-bit words, Go and Python use the low 64 bits,
  Java the absolute value of the signed low 64 bits), so a downstream
  service in another language drops spans of traces the first hop kept and
  re-samples traces that start in the backend; the OpenTelemetry spec
  recommends it for root spans only. For one consistent rate across
  services, use tail sampling in an OpenTelemetry Collector - or the
  application switches same-origin propagation off.
- **A same-origin request that redirects to another origin can fail.** The
  browser keeps our headers across the redirect, so the target (a presigned
  storage URL, a CDN, a short-link host) is asked to allow them in a
  preflight, and one that does not fails the request. The recorder trips a
  breaker on the first such network failure - not the page's own abort
  (an `AbortError`, or any rejection while the request's own signal is
  aborted: `controller.abort(reason)` rejects with the reason itself), not
  a timeout, not while offline: same-origin propagation is off for the rest
  of that page load, a `fetch` GET or HEAD without a body is retried once
  with the page's own arguments (the page sees only the retry's outcome,
  recorded as one request, with the trace id read back from the retry), and
  `same-origin-propagation-tripped` is logged. Anything else - any
  `XMLHttpRequest`, any other method, a fetch with a body - cannot be
  retried behind the page's back, so that one request fails. A synchronous
  `XMLHttpRequest` (`open(method, url, false)`) reports a network error by
  throwing from `send()` with no `loadend`; the recorder catches it only to
  trip the breaker and record the request (status 0), and rethrows the
  page's exception unchanged. The fix is to allow `traceparent, tracestate`
  on the redirect target, or to switch the policy off (and, if the page's
  own origin is in Trace propagation origins, remove it there too).
- **What carries no trace context:** navigations, form posts, the server
  render, WebSocket, EventSource, `sendBeacon`, requests from workers,
  requests made before the recorder started, same-origin `POST`s to an
  OpenTelemetry export path (`…/v1/traces`, `/v1/logs`, `/v1/metrics`), and
  requests that already carry a tracestate (their spans still match by
  trace id when the recorder saw the traceparent). A same-origin request a
  vendor agent is configured to trace carries only our tracestate until
  that agent adds its traceparent (and New Relic, with distributed tracing
  on, sends its own tracestate instead). A backend links only if it continues W3C trace
  context - a Go service needs `otel.SetTextMapPropagator`, and a proxy or
  CDN in front of it must forward both headers.
- A session that reaches `MAX_SESSION_REPLAY_CHUNKS_PER_SESSION` (480) sends
  one final, empty chunk carrying a `truncated` fidelity notice and then stops
  recording. The notice is not yet a member of Common's
  `SessionReplayFidelityNotice` enum, so the player renders it as an unknown
  code rather than with dedicated copy.

## Idle pause

A tab nobody is using records nothing after `SESSION_REPLAY_IDLE_PAUSE_MS`
(five minutes). Until then it records as usual: nobody can know the user has
gone sooner.

- **Activity is a person.** It is `keydown`, `mousedown`, `mousemove`, `wheel`,
  `touchstart` and `touchmove`, heard directly on the document (capture phase,
  passive), plus rrweb's pointer, touch and drag sources. Mutations, scrolls,
  input values, style rules, canvas frames and media events are not activity:
  a page produces all of them on its own, and counting them kept the idle
  clocks from ever running on such pages. keydown is heard because rrweb
  records none: someone writing in a rich-text editor reaches the recording
  only as mutations.
- **Pausing** happens on the flush tick (`maybePauseForIdle`). It reports the
  page's vitals as a hidden tab would, puts an `oneuptime.idle-paused` marker
  at the end of the footage, closes the open chunk through the ordinary path,
  drops the in-memory pre-roll and stops rrweb.
- **While paused**, `emitCustomEvent` drops rather than queues. The console,
  network, error and route recorders are `isSuspended`, so they neither
  record nor spend their caps. Triggers other than `Manual` are ignored,
  `track()` is dropped, and no session id goes on the page's requests. Every
  seal (`getRecordingEndUnixMs`) is dated at the last activity, and the
  chunker clamps that to the end of the footage (the pause marker).
- **Resuming** happens on the next input (`resumeFromIdlePause`, deferred a
  tick). rrweb starts again, which takes the snapshot, followed by an
  `oneuptime.idle-resumed` marker and, if the stream last said `hidden`, a
  `visible` one. It is the same session, the same tab and the next chunk
  index. `captureSession()` resumes too, without counting as input.
- **Rollovers while paused** do not start a session on an empty room. A
  duration cap, a lost store or a sibling's rotation seals this tab's part and
  waits, as an idle seal does (`sealedForIdle`). The user's return starts or
  adopts the next session through `switchSession`, which resumes capture.

The player draws the stretch between the two markers as a "paused" band and
always skips it (`ReplayPlaybackIntent.shouldAutoSkipBand`).

## Offline mode

Recording never depends on the network. When the visitor loses their
connection the recorder keeps recording, queues every chunk it closes, and
uploads the whole backlog - in order, under the same session - when the
connection returns. Nothing needs configuring.

- **An outage is not a failure.** Once the chunk endpoint has answered this
  page at least once (so the host, the ingestion key and CORS are known to
  work), a request that never reaches the server costs no circuit-breaker
  strike and no attempt against the chunk. Before that first answer a
  network failure still counts toward the three-strike breaker, because it
  is also exactly what a content blocker refusing the chunk URL looks like.
- **Nothing is attempted while the browser says it is offline**
  (`navigator.onLine === false`). The backlog drains the moment the
  browser's `online` event fires, and the queue re-checks `navigator.onLine`
  every 30 s in case that event was missed. A connection that is up but goes
  nowhere (a captive portal, a dead cell) is retried after 5 s, 15 s, 30 s,
  1 min, 2 min and then every 5 min. A server throttle (`429`, or a `503`
  with `Retry-After`) still stands after the connection returns.
- **The queue is bounded by size, not by one request.** It holds up to 240
  chunks (an hour of a busy page) and 4 MB of payload; past either bound the
  oldest chunks are dropped and counted, and a later full snapshot
  re-anchors the player after the gap.
- **A tab closed while offline is not lost.** Every chunk that has to wait
  is also written to IndexedDB (database `oneuptime-session-replay`, store
  `offline-chunks`). A `pagehide` or a hidden tab while offline writes the
  open chunk there whole - not cut to the keepalive budget - from inside the
  handler. The next page of the same application that loads with a
  connection uploads it, ahead of its own chunks. A one-byte localStorage
  marker, `oneuptime.replay.offline`, tells the next page there is
  something to upload, so a visitor who never went offline never gets a
  database at all. Two tabs of the application never both upload a stored
  chunk: a tab claims a chunk by deleting it in a readwrite transaction
  before it sends it, and only the tab whose claim found it sends it.
- **Stored chunks are masked page content**, exactly what would have been
  uploaded, scoped to the application's endpoint, and never kept longer
  than three days (`SESSION_REPLAY_MAX_OFFLINE_DELAY_MS`). A page that
  loads with consent withdrawn uploads none of it; `revokeConsent()`, a
  server `stop` directive and a transport that stops for good (`401`,
  `403`, `404`) delete all of it. Set `data-oneuptime-offline-storage="false"`
  on the script tag (or `offlineStorage: false` on the init global) to keep
  queued chunks in memory only: an outage the page lives through is still
  survived, and nothing of the session is ever written to disk.
- **The timeline stays true.** Each chunk's `clientSendUnixMs` is stamped
  when it is actually sent, so its distance from the chunk's end is how long
  it waited, measured on the device's own clock; ingest moves its reference
  instant back by that much (up to three days) before clamping the session
  start. A recording uploaded the next morning shows up where it happened,
  not pinned to "four hours before it arrived".
- `getDiagnostics().decisions` reports `offline` and `queuedChunks`, and the
  debug records say `chunk-held-offline`, `back-online`,
  `offline-flush-stored` and `offline-chunks-restored`.

What offline mode does not do: a page that is **loaded** while offline does
not record, because the loader has to fetch the application's policy (and
the artifact) from OneUptime before anything starts - fail closed, as
everywhere else.

## Implementation notes worth knowing

**rrweb 2.1.1 has no `maskAllText` option.** Text masking is driven entirely by
`maskTextClass` and `maskTextSelector`, and rrweb resolves the selector with
`element.closest()`, so `"*"` is how mask-everything is expressed. Passing a
non-existent option would have silently recorded every page in plaintext.

**`maskInputOptions` has no `creditcard` key, and `maskAllInputs` is `false`.**
rrweb keys the option table on HTML input _types_ **and on tag names**; card
fields are `type="text"` or live in a cross-origin PSP iframe. Card protection
comes from routing every input through `maskInputFn` (the `input` tag key) +
`maskAllText` + the `autocomplete` heuristic. `maskAllInputs: true` would make
rrweb throw the table away and use its own, which never routes `type="hidden"`.
The exact shipped option object is pinned by a snapshot test so a fictional key
fails CI.

**Chunk boundaries follow rrweb's `isCheckout` flag, never a timer.**
`checkoutEveryNms` and the flush interval are independent timers; setting both
to the same number does not put a snapshot on a chunk boundary. Reading the
second `emit` argument does, exactly — which is what makes `hasFullSnapshot`
a fact rather than a guess, and therefore what makes seeking land on a DOM the
user really saw.

**`unload` and `beforeunload` are never registered.** Both disqualify the
customer's page from the back/forward cache. A RUM vendor degrading its own
customer's Core Web Vitals in order to collect data about them has failed at
its job. Terminal flushes use `visibilitychange` and `pagehide`, and a page
restored from the cache is picked up on `pageshow` (`event.persisted`).
Asserted by both a runtime and a source-level test.

**The terminal flush is `fetch(keepalive)`, not `sendBeacon`.** `sendBeacon`
cannot set request headers, and the ingest middleware reads the auth token
only from headers. One request, identity-encoded (compression is a promise
chain and there is no guarantee the browser keeps running microtasks for a
page it is discarding), hard-capped at 56 KB because the keepalive quota is
64 KB _combined per origin_.

**Compression is the native `CompressionStream("gzip")` with an identity
fallback — never `fflate`.** The server's entire decode vocabulary is gzip or
none; raw DEFLATE would be stored and later parsed as garbage.

**Nothing is imported from `Common` at runtime.** `packages/Common/UI/Config.ts` reads
`window.process.env` and `packages/Common/package.json` pulls express, typeorm, stripe
and monaco. The dependency-free pure modules under `packages/Common/Utils/Rum/*` and
`packages/Common/Types/Rum/*` are **inlined at build time** by an esbuild plugin that
hard-fails the build on any other `Common` import. A test greps the emitted
bundle for `process.env`, `express`, `typeorm` and `stripe`.

**Uploads are serialised, retried on their own timer, and the circuit breaker
counts outages, not requests.** One POST is in flight at a time. A retryable
failure (the network, or a 5xx with no `Retry-After`) queues the chunk and
arms a retry after 15 s, then 45 s, then 120 s; new chunks arriving during the
pause are queued rather than posted into the outage. Three consecutive failed
_rounds_ - roughly a minute of continuous failure - trip the breaker: the
recorder self-disables and releases its buffer, because a recorder that
retries forever against a misconfigured origin is a battery and bandwidth bug
on someone else's site. What does **not** count: a 429, or a 503 carrying the
server's `throttle` directive / `retryAfterSeconds` / `Retry-After` (its storage
is briefly unavailable and it is asking for patience - uploads pause for that
long and resume by themselves); a 413 or 422 (that one chunk was the problem,
not the transport - and a chunk still over the 2 MB request cap after gzip is
posted as its SIZE with an empty body, which the parser answers 422 so the
session survives with a `snapshot-too-large` notice, instead of spending
megabytes of the visitor's uplink on a request nginx will refuse with a 413). What stops the recorder outright, without retries: 401 /
403 / 404 (a key that is switched off, does not list the page's origin or is
pinned to another application is a 403 here, though the other ingest routes
answer it 422), every 400 with `directive: "stop"`, which is each one this server
sends, a 400 without it that names something about the recorder itself
(`unsupported-wire-version`, `app-identifier-mismatch`, `missing-app-identifier`,
`malformed-envelope`...), three unexplained 400s in a row, and a `stop` in an
answer that took the chunk. No `Content-Encoding` header is ever sent: the body is
`<envelope JSON>\n<payload>` and only the payload is gzipped, which the
envelope's `payloadEncoding` declares.

**Sessions are shared across tabs, and so is rotation.** The session record
lives in `localStorage`. When one tab rolls the session over after the idle
window, the others adopt the new id on their next flush tick (or at once,
through the `storage` event) instead of posting into a session that has
already been sealed. The rotation write is a compare-and-set: a tab that finds
storage already moved joins that session rather than minting a third one.

**Web vitals are timed the way Google's `web-vitals` library times them**
(issue #5181), because that library's number is the one a customer holds a
replay against. Reading the performance timeline is not enough: its times
count from the navigation's start.

- **Prerendered pages.** Chrome prerenders a page it expects to be opened from
  the address bar, or one a site's speculation rules name; the recorder's
  script runs then, before anybody has opened the page. `PerformanceRecorder`
  observes nothing while `document.prerendering` is true and starts on
  `prerenderingchange`. FCP, LCP and TTFB count from the navigation entry's
  `activationStart`, clamped at 0 - a 68 ms FCP had read 2.1 s, and TTFB had
  read the prerender's first byte where the library says 0 - and so does the
  LCP budget. A long task over before the activation kept nobody waiting and
  does not fire the long-task budget. The recorder itself is built only at
  the activation too (`bootstrap()` in `src/Index.ts`, debug code
  `prerender-wait`): a prerender nobody opened used to upload a session
  nobody visited. While it waits, the page's API calls are queued as if the
  artifact had not arrived, and the errors it throws are held by the same
  pre-load buffer the loader uses, so both are applied and replayed when the
  visitor opens the page. `Tests/RealBrowserPrerender.test.ts` shows it in
  Chromium.
- **Hidden before it painted.** A page opened in a background tab is painted
  only once it is shown, so its FCP and LCP would time the tab. A paint at or
  after the first hide (Chromium's `visibility-state` entries, else a page
  hidden when the recorder starts, else the first `visibilitychange`) is not
  reported, and CLS is measured only from the first FCP reported, as the
  library (and CrUX) measure it: a page that loaded hidden has none until a
  restore from the back/forward cache paints it in front of the visitor.
- **The back/forward cache.** A restored page is a new page view: the
  Recorder's `pageshow` handler calls `noteBfcacheRestore` once the restored
  page records as a new tab, and it reports TTFB 0, FCP and LCP two frames
  after the restore, and CLS and INP from the restore on.
- **CLS over the page's whole life.** It is reported at the first hide, and
  again at a later one if the page shifted more after the visitor came back,
  as INP already was and as the library reports both; a shift still queued
  for the observer when the tab hides counts.
- **The visitor's input, not a script's**, settles LCP (`isTrusted`), and
  `first-input` is observed beside event timing, so a page whose interactions
  were all under the 40 ms threshold still has an INP.

Every vital names the kind of page view it describes (`navigationType`:
`hard`, `prerender`, `back-forward-cache`, and `soft` for an SPA view's INP).
The player's rail shows it wherever it explains the number - on every INP,
and on any vital of a prerendered or restored page; an ordinary load's FCP,
LCP, TTFB and CLS need no label - and links a CLS or INP reported again to
its other reports (`ReplaySignals.showsVitalView` and `findVitalReports`
in the Dashboard). `Tests/WebVitalsParity.test.ts` runs the
recorder and the exact `web-vitals` version `package.json` pins on the same
simulated pages and holds every answer of one to the other; the ratings
round the way the recorder rounds (a whole millisecond, CLS to four places).

**Per-session caps announce themselves.** Errors (100 distinct - repeats are
fingerprinted and counted, and surface as a rate-limited repeat marker with
the running count), console entries (100) and route changes (500) are capped
per session, reset on rotation, and each cap emits one in-band marker when it
is hit, so the Events panel shows _where_ capture stopped rather than simply
ending. Resource load failures (a broken `<img>`, an ad-blocked `<script>`)
are recorded as kind `resource` and never trigger an upload.

## Frustration signals

Computed here, because rrweb emits none of them. Each is emitted as an rrweb
type-5 custom event **and** counted on the chunk envelope, so the ingest worker
can populate the header columns without ever decompressing the payload.

| signal       | detection                                                                                                                                                                                                                                                                            |
| ------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| rage click   | 3+ clicks within 1000 ms inside a 30 px radius opens a cluster; it stays open while clicks keep landing and is reported once, when they stop, with the **real** click count and the time of the first click                                                                          |
| dead click   | click on something that **looks clickable** (a widget `role`, an `onclick` attribute, `cursor: pointer`) but is not a native control, with no DOM mutation, scroll, navigation, request or window blur at or after the click within 3000 ms. Clicks on plain text are not candidates |
| error click  | click followed within 1000 ms by a trigger-worthy uncaught error or rejection; carries the click's coordinates                                                                                                                                                                       |
| refresh rage | 3+ reloads of the same scrubbed pathname within 60 s                                                                                                                                                                                                                                 |

The numbers above are the **defaults**. Each RUM application can change them,
switch a signal off, or list elements a rage or dead click ignores, on its
Frustration Signals page (issue #6443). The settings arrive in the replay
config (`frustrationSignals`, read defensively by `src/ExtendedConfig.ts`:
every number is pulled into its range, every signal checked), so a change
reaches visitors on their next page load and applies to sessions recorded from
then on. A config without the field records with the defaults above.

An application can also define **signals of its own**, detected by
`src/CustomSignalDetector.ts`:

| trigger | fires when                                                                                                                                 |
| ------- | ------------------------------------------------------------------------------------------------------------------------------------------ |
| click   | a click lands on or inside an element matching a CSS selector                                                                              |
| page    | the visitor opens a page whose path matches a pattern (`*` stands for any characters; matched without case, `?` or `#`; hash routes count) |
| event   | the page calls `OneUptimeReplay.track()` with that event name (ignoring case), including a call the per-session event cap drops            |
| error   | an uncaught error, rejection or `console.error` text contains the given words (ignoring case)                                              |

Each hit is emitted as a type-5 `oneuptime.signal` event carrying only the
signal's name, trigger and time (plus the click's coordinates), counted on the
envelope under `signals.customSignals`, and - when the signal counts as
frustration - starts an `OnErrorOrFrustration` upload like a built-in signal.
An error signal is matched on the text **before** masking but records nothing
of it. One name fires at most once a second, and a chunk carries at most 50
hits; the envelope sheds the counts before its fidelity notices when it runs
out of room.

There is deliberately **no composite frustration score**. An unexplained 0-100
number inside an artifact presented as evidence is a liability nobody can
defend in an incident review.

## Layout

| file                          | responsibility                                                                                                                                  |
| ----------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------- |
| `src/Loader.ts`               | the stub: init options, privacy signals, config fetch, artifact injection                                                                       |
| `src/Index.ts`                | the artifact entry and the public `OneUptimeReplay` API                                                                                         |
| `src/Recorder.ts`             | wiring, the rrweb option object, the emit hot path, terminal flushes                                                                            |
| `src/Config.ts`               | init options and the fail-closed policy fetch                                                                                                   |
| `src/Consent.ts`              | DNT/GPC and the consent state machine                                                                                                           |
| `src/Masking.ts`              | rrweb masking options and sticky per-node sensitivity                                                                                           |
| `src/SessionId.ts`            | session / tab / visitor identity and the chunk counter, over fallible storage                                                                   |
| `src/Withdrawal.ts`           | what a withdrawn consent deletes, and how a page without a recorder hears of one; in the loader as well                                         |
| `src/RollingBuffer.ts`        | the pre-roll ring, evicting whole checkout segments                                                                                             |
| `src/Chunker.ts`              | chunk boundaries, snapshot splitting, per-chunk counters                                                                                        |
| `src/Transport.ts`            | compression, the envelope, retries and the circuit breaker                                                                                      |
| `src/ErrorRecorder.ts`        | errors and rejections — also the primary trigger                                                                                                |
| `src/NetworkRecorder.ts`      | fetch / XHR, the 5xx trigger, trace context (same-origin traceparent + tracestate, listed-origin traceparent)                                   |
| `src/ConsoleRecorder.ts`      | `console.error` / `console.warn` only                                                                                                           |
| `src/RouteRecorder.ts`        | SPA navigation and forced snapshots                                                                                                             |
| `src/FrustrationDetector.ts`  | rage / dead / error clicks, by the application's rules                                                                                          |
| `src/CustomSignalDetector.ts` | the application's own signals: a click on an element, a page, an event, an error's text                                                         |
| `src/PerformanceRecorder.ts`  | web vitals, timed as `web-vitals` times them, and the performance trigger (LCP, long tasks, slow requests)                                      |
| `src/EarlyErrors.ts`          | the stub's pre-load error buffer, replayed through masking at start                                                                             |
| `src/ExtendedConfig.ts`       | artifact-side normalisation of fields the stub passes through unvalidated                                                                       |
| `src/PageMasking.ts`          | what the page's init global asks of masking on top of the policy, and what a selector the browser cannot read hides; artifact-only              |
| `src/Debug.ts`                | the diagnostics switch, the record ring, and the redaction that keeps page content out of it                                                    |
| `Manifest.ts`                 | **server-side**, not bundled: reads `public/dist/manifest.json` and is the one place the published version, SRI hash and route policy come from |

## Commands

```bash
npm install         # rrweb is pinned exactly; no caret
npm run compile     # tsc --noEmit
npm test            # jest, jsdom, runs rrweb for real
npm run build       # production bundle -> public/dist
npm run analyze     # bundle composition
```

## Bundle weight

Measured: **recorder.js 364.4 KB raw / 109.6 KB gzip**, **loader.js 17.0 KB raw /
6.3 KB gzip**. Both raw AND gzip budgets are enforced by the build (109 KB gzip
for the recorder, 6.5 KB for the stub), which fails rather than shipping a
regression — gzip being the number a customer's browser actually pays. The
recorder budget went from 90 KB to 92 KB for offline mode, to 93 KB on
2026-09-24 for automatic same-origin trace propagation (issue #3979: 92376 →
94178 bytes gzip), to 95 KB on 2026-09-26 for INP per single-page-app
view (issue #3975: 94102 → 95550 bytes gzip), to 97 KB on 2026-10-02 for
the idle pause (issue #4208: 96723 → 97650 bytes gzip), to 100 KB on
2026-11-09 for frustration signals an application defines itself (issue
#6443: 99229 → 101329 bytes gzip), to 103 KB on 2026-11-10 for product
analytics events (issue #6444: 101329 → 104156 bytes gzip), to 105 KB
on 2026-11-16 for a throttled answer's `Retry-After` read as RFC 9110
writes it, with Common's `RetryAfter` (issue #8928: 105353 → 106276 bytes
gzip), to 107 KB on 2026-12-25 for selectors that a browser cannot read
(issue #17862: 107434 → 107655 bytes gzip), and to 109 KB on 2027-01-02 for
what each masking mode promises, held everywhere on the page (107963 →
109360 bytes gzip). Its raw budget went
from 320 KB to 323 KB on 2026-10-22 for web vitals timed as the `web-vitals`
library times them (issue #5181: 325428 → 329727 bytes raw, 97660 → 98655
gzip), to 325 KB on 2026-10-26 for a prerendered page recorded only once
it is opened (329727 → 331411 bytes raw, 98655 → 99218 gzip), to 333 KB
on 2026-11-09 for frustration signals an application defines itself (issue
#6443: 331424 → 339513 bytes raw), on through 342, 344 and 346 KB, to
348 KB on 2026-11-16 for `Retry-After` read as RFC 9110 writes it (issue
#8928: 352802 → 354855 bytes raw), to 352 KB on 2026-11-29 (issue #11752)
and to 357 KB on 2027-01-02 for the masking (360114 → 363675 bytes raw);
`esbuild.config.js` carries each measurement and reason.

It was 245 KB / 75.7 KB before the session-replay overhaul. The ~13 KB gzip
that arrived with it is web vitals, the retry/backoff transport, cross-tab
session adoption, attribute masking, the public API (`identify`, `track`,
tags, `onSessionChange`), click and custom events, the split terminal flush
and the diagnostics decisions — all of it this package's own modules, which
went 91.6 KB → 106.8 KB raw against an rrweb that is a fixed 181.7 KB.

The stub was 6.5 KB raw / 2.5 KB gzip before the diagnostics module and the ~20
decision points that report through it. That increase is real and was taken
deliberately: the stub's entire job is to decide **not** to record, it did so
five different ways that were indistinguishable from each other and from a
broken installation, and the browser is the only place that answer exists.
Roughly 1.9 KB gzip once, for output that is off unless somebody asks for it,
against support round trips per incident.

The design doc's ~52 KB gzip target is not reachable, and it is worth being
precise about why rather than leaving it as an open action:

| component                    | raw      | share |
| ---------------------------- | -------- | ----- |
| `rrweb` `record` entry point | 177.4 KB | 78.8% |
| this package's 15 modules    | 44.2 KB  | 19.6% |
| inlined Common Rum modules   | 3.5 KB   | 1.6%  |

Bundled on its own, `import { record } from "rrweb"` is **182 KB raw / 57.8 KB
gzip** — already above the 52 KB target before a single line of our own code.
Everything unused is already gone: the `Replayer`, `xstate`, the `fflate`
packer, `base64-arraybuffer`, the canvas-WebGL path and the plugin system are
all tree-shaken out, verified by grepping the emitted bundle for their tokens
(zero occurrences of `Replayer`, `xstate`, `fflate`, `CanvasManager`). What
remains is rrweb's DOM serialiser, its mutation buffer and its stylesheet
handling, none of which are optional for a DOM recorder.

Our own ~13.6 KB gzip could be shaved, but not by the 19 KB the target is
short. Closing the gap would mean forking rrweb or dropping DOM fidelity;
neither is worth trading correctness for, so the budget is set at the measured
figure plus headroom instead.

`npm run analyze` prints the per-module breakdown and writes
`public/dist/metafile.json`.
