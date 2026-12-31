# OneUptime Mobile App

Expo + React Native mobile app for OneUptime on-call management.

The app's visual rules, colour tokens (light and dark) and shared components
are documented in the [design system](docs/DESIGN_SYSTEM.md).

For store updates, follow the [mobile publishing guide](RELEASING.md). It includes
the existing app identifiers, EAS builds, store review steps, and release handoff
instructions for maintainers and AI agents.

## Prerequisites

- Node.js 20.19.4+, 22.13+ or 24.3+ (what React Native 0.86 and Metro accept)
- npm
- [Expo Go](https://expo.dev/go) app on your iOS or Android device, for a quick
  look at screens. Push notifications, critical alerts and the app's own native
  modules (`modules/`) need a native build (below).
- A running OneUptime instance (or use `https://oneuptime.com`)

For native builds:

- **iOS**: macOS with Xcode 26 or later. Store builds compile with Xcode 27.1
  on EAS (`eas.json`).
- **Android**: Android Studio with the Android 16 SDK (API 36), the API the
  store builds target.

## Setup

```bash
cd packages/MobileApp
npm install
```

## Running the App

### Expo Go (quickest way to test)

```bash
npm start
```

This starts the Expo dev server. You'll see a QR code in the terminal:

- **iOS**: Scan the QR code with your iPhone camera
- **Android**: Scan the QR code from the Expo Go app

### iOS Simulator

```bash
npm run ios
```

Requires Xcode installed on macOS.

### Android Emulator

```bash
npm run android
```

Requires Android Studio with an emulator configured.

### Web (for quick UI testing)

```bash
npm run web
```

## App Configuration

On first launch, the app will ask for:

1. **Server URL** - The URL of your OneUptime instance (defaults to `https://oneuptime.com`). The app validates the URL by calling `/api/status` before proceeding.
2. **Login** - Email and password for your OneUptime account.

The session's tokens and the server URL are stored in AsyncStorage, the app's own storage on the device (`src/storage/keychain.ts` keeps its old name). Logging out deletes the tokens.

## Project Structure

```
MobileApp/
├── src/
│   ├── api/           # Axios client, auth API calls
│   ├── components/    # Reusable UI components (badges, skeleton, empty state, filters/)
│   ├── filters/       # Pure list-filter logic (facets, option visibility, chip summaries, owner scope)
│   ├── hooks/         # Auth hook / context, data hooks
│   ├── navigation/    # React Navigation (auth stack, main tabs)
│   ├── oncall/        # Pure on-call domain logic (shifts, duty state, overrides)
│   ├── security/      # Pure security case logic (statuses, priorities, approvals, links)
│   ├── screens/       # Screen components (auth, home, incidents, alerts, security cases, on-call, settings)
│   ├── storage/       # AsyncStorage: session tokens, server URL, preferences
│   ├── theme/         # Colors, typography, spacing, theme context
│   └── App.tsx        # Root component with providers
├── modules/
│   ├── foreground-notifications/ # iPhone module: shows what arrives while the app is open
│   ├── page-alarm/               # Android module: plays critical pages as an alarm
│   ├── unified-push/             # Android module: pages without Google, through a push app
│   └── window-posture/           # Android module: where the window folds, and how it is held
├── assets/            # App icons and splash screen
├── app.json           # Expo configuration
├── index.ts           # Entry point
├── package.json
└── tsconfig.json
```

## Auth Flow

```
ServerUrlScreen → LoginScreen → MainTabNavigator (Home, Monitors, Incidents, Alerts, On-Call, Settings)
```

- Access tokens are refreshed automatically on 401 responses.
- Logout clears all stored tokens and returns to the login screen.

## Project Navigation

The app shows one project at a time. Tap the project name in the header to
switch projects. Home, monitors, incidents, alerts, on-call schedules, pages,
coverage and calendar links all follow that selection.

The last selected project is remembered for the signed-in account and server.
The app restores the selection before loading project data; if that membership
is no longer available, it selects an available project. Switching projects
returns to Home and clears the previous project's open detail screens and forms.
Operational requests and query caches are scoped to the selected project.

Project membership management remains under Settings. Projects that require
SSO must be authenticated before their operational data can be read; an
inaccessible project is not treated as an empty incident list or an off-call
status.

## Tests

```bash
npm run test-file -- --runTestsByPath src/screens/OnCallOverviewScreen.test.tsx
```

Run only the suites relevant to your changes. Jest runs each selected suite
with both `jest-expo/ios` and `jest-expo/android`. Tests live next to the code they cover
(`src/**/*.test.ts[x]`); shared native-module mocks are in
`src/__tests__/setup.ts`.

A few suites hold the app's copy of the server's words to Common's, so they
load Common's own modules, and those need Common's dependencies
(`src/utils/unexplainedError.test.ts` reaches moment-timezone). Run
`npm install` in `packages/Common` as well, as MobileApp Test does.

See [UI redesign and visual testing](docs/UI_REDESIGN.md) for browser journeys,
screenshot capture, project isolation checks and the limits of browser previews.

The light interface has five destinations: **Home, Monitors, Inbox, On-Call,
Settings**. Inbox brings incidents and alerts together, including their grouped
episodes, and - for people who can see the project's security cases - the open
cases (see [Security cases](#security-cases)). Pick a project in any workspace
header; the selection is remembered for this account and server across
restarts. Switching returns to Home and clears open forms and details so
projects never share an editing context.

## Filtering lists

Monitors, incidents, alerts and both kinds of episodes filter the way the
Dashboard's tables do. A **Filter** button beside each list's search opens a
sheet with one section per question, in the order people reach for them:

| List                        | Sections                                 |
| --------------------------- | ---------------------------------------- |
| Incidents, alerts           | Owner, Severity, State, Labels, Monitors |
| Incident and alert episodes | Owner, Severity, State, Labels           |
| Monitors                    | Owner, Status, Type, Labels              |

- **Owner** offers **You** first: records you own, or one of your teams owns.
  The project's teams and people follow, searched together as the web's one
  Owners field is. You are not listed again under People.
- Several values in a section match any of them; sections combine, so a row
  shows when it matches every section that is set. Nothing applies until
  **Show results**, so closing the sheet leaves the list as it was.
- The filters that are on show as chips under the search. A chip opens the
  sheet; its cross takes that filter off; **Reset** clears them with the
  search and the quick chips. The Filter button carries how many are on.
- Picking states (or statuses) in the sheet puts the Active / Resolved (or
  health) chip back to All, so the two never contradict each other into an
  empty list. A count on Home opens every record it counted: its shortcut
  clears the filters, as it clears the search.
- One set of filters serves a screen's two lists: "Owner: You" stays on
  from incidents to episodes. A section only one of them asks (an
  incident's Monitors) is kept, not counted, while the other is on screen.

The filters are asked of the **server**, so they reach every record of the
project, not only the newest hundred a list holds (`src/api/recordFilters.ts`):
state, severity and an alert's monitor on their id columns with `Includes`,
labels through their join table, a monitor's type on `monitorType`, and owners
with the server's owners filter, `{ "_type": "OwnedBy", "match": "AnyOf",
"userIds", "teamIds" }`. A server older than that filter refuses it as a bad
request; the app then reads the record's owner tables
(`/api/<kind>-owner-user`, `/api/<kind>-owner-team`) and asks for the records
by id. An incident's monitors are matched in a step of their own, so each row
keeps every monitor it is about. "You" is made concrete in
`src/filters/ownerScope.ts`: the reader, and the teams they are on in the
project (`/api/team-member/get-list`). The sheet's values are read only while it
is open or a filter is on (`src/hooks/useFilterOptions.ts`).

The rules are pure and unit tested in `src/filters/`; the screens use
`useRecordFilterControls()` (state in the navigator, so a fold keeps it),
`SearchFilterRow`, `ActiveFilterBar` and `FilterSheet` from
`src/components/filters/`. `tests/ui/filters.spec.js` walks the flow in the
browser build at every size.

### Owners and labels on a record

The Details section of an incident, alert, episode or monitor lists its
owners - the people and teams in its owner tables, with You first and
marked - and its labels with their colours (`src/components/RecordOwnersAndLabels.tsx`).
Owners that could not be read say so with a retry and are never shown as
nobody; labels show only when there are some.

## Foldables, tablets and wide windows

The app follows the window it is drawn in, so it looks after itself on a
foldable's narrow cover screen, its near-square inner screen, a tablet, a
phone on its side, Split View, Slide Over and Android desktop windows - and
when the window changes while somebody is using it.

- **One pane** below 840 points (every phone held upright, a cover screen, a
  narrow split): the app as it always was, with the five destinations in a
  bar along the bottom.
- **A list beside its detail** from 840 points (an unfolded Galaxy Z Fold or
  Pixel Fold, the iPhone Duo held open, a tablet on its side): the Inbox,
  Monitors and On-Call lists stay on the left, and what is opened from them
  appears on the right, with the open row marked. Until something is opened,
  On-Call's right pane shows the team's roster. The panes meet on the fold
  where there is one, so nothing crosses the crease when the phone is half
  open. The destinations move to a rail down the left, as they do on a phone
  on its side.
- **Readable width.** Text and cards stop at 720 points and centre; Home sets
  its sections in two columns from 960 points; sheets stop at 640 points.
- **Nothing is lost when the phone folds.** One navigation state serves both
  layouts, so the open incident, its scroll position, a half-written note and
  an open sheet come through a fold or an unfold; lists keep their search,
  filter and scroll position. On Android the activity handles the change in
  place (`plugins/withFoldableContinuity.js` adds the `density` change folding
  makes to Expo's `configChanges`), so it is never restarted.
- **iPhone Duo.** iOS builds adopt the UIKit scene life cycle
  (`expo-build-properties`, `ios.enableSceneSupport`) and the store build
  compiles with Xcode 27.1 (`eas.json`), the first SDK whose apps fill the
  iPhone Duo's inner screen instead of being letterboxed in it.

### Hinge and posture

On Android the app also knows where its window folds and how the phone is
held, from its own module (`modules/window-posture`, Jetpack WindowManager's
folding features). Where nothing reports a fold - iOS today, Expo Go, a build
without the module - the layout above is used unchanged.

- **Half open like a book:** the list and its detail meet on the fold itself,
  wherever the window has it, and the divider stays there.
- **Half open on a table:** the detail stands above the fold and the list lies
  below it, with the bar along the bottom under the reader's hand. The list
  opens at its first row, its search and filters a short scroll up, and
  nothing sits on the crease. Home and Settings split on the fold too: what
  needs the reader above it (the counts and whether you are on call; who is
  signed in, and to which OneUptime), the rows to tap below it, each half
  scrolling on its own. Sheets rise over the half lying on the table and stop
  at the fold; with the keyboard up they move above the fold, the keys below
  it, as on a laptop.
- **Lying flat, or a window that does not fold:** a handle in the middle of the
  divider moves it, within the widths both panes need. The width is
  remembered; let go near the fold's line and the divider settles on it; a
  double tap puts it back. With a screen reader the handle is an adjustable
  control. From a keyboard it is a tab stop - the arrow keys move it a step at
  a time, Home and End take it to either end, and Enter puts it back - in the
  web build today, and in the app once React Native's key events
  (`enableKeyEvents`, still experimental and off in 0.86) are turned on.

The posture rules are in `src/layout/windowLayout.ts`,
`src/layout/windowPosture.ts`, `src/layout/foldSplit.ts` (one-pane screens) and
`src/layout/sheetPlacement.ts` (sheets); the module, its checks and what to try
on a device are in [its README](modules/window-posture/README.md). The module's
iOS side - the iPhone Duo's division regions and hinge, from the iOS 27.1 SDK -
is written but not linked until it is built on Xcode 27.1 and checked in the
iPhone Duo simulator.

The rules are in `src/layout/windowLayout.ts`; how to build a screen that
follows them is in the [design system](docs/DESIGN_SYSTEM.md).

## On-Call

The On-Call tab answers the three questions a responder actually has on a
handset, in this order:

1. **Am I on call, and until when?** The status card leads with a live
   countdown to the next handoff. It refuses to invent one: an escalation rule
   that names you directly has no shift window, so the card says "standing
   assignment — no scheduled handoff" rather than borrowing a boundary from an
   unrelated schedule.
2. **Who else is on?** _Who's On Call_ lists the selected project's schedules
   with the person on each now, who is next, and when they swap.
   Schedules with **nobody** on call are pulled to the top — they are the only
   rows on that screen that are a problem. Search matches schedules and people;
   the coverage filters narrow the list to gaps or covered schedules.
3. **Can somebody take this?** _Cover for me_ creates a project-wide
   `OnCallDutyPolicyUserOverride` that starts now and runs for a preset number
   of hours. The same sheet works in reverse ("I'll take over") for picking up
   a teammate's pages. _Get cover_ on an individual shift pre-fills that shift's
   time window, and covers the schedule the shift is on and no other, unless
   _Applies to_ says otherwise. The form shows the selected project and reads
   back the routing and duration before confirmation.

**Coverage** splits arrangements into active, scheduled and ended; cancellation
requires confirmation. **My pages** highlights unanswered notifications and
opens the corresponding incident, alert or episode. **My policies** explains
the assignments that can currently page you. **Calendar sync** creates a private
subscription link for your shifts in the selected project. Its raw credential
is hidden by default, with explicit reveal, copy and share controls.

Scrollable screens reserve space for the entire bottom navigation bar, the
device's safe area and an additional 40 points of breathing room. The coverage
form keeps the same clearance because its nested modal can leave the tab bar
visible.

### Get Ready for On-Call

The app's first steps, on one screen: **allow notifications**, **ring through
silent mode** (Critical Alerts on iOS, Do Not Disturb access on Android) and
**send yourself a test page** and acknowledge it from its notification - the
same test page as the Dashboard's _Send me a test page_. The next step's button
is the screen's one primary action, each step says where it stands, and a step
turned off in the phone's settings opens them.

A new install opens it by itself once, the first time it is signed in to a
project, and only from Home; Not Now puts it away for good, and **Settings >
Get Ready for On-Call** opens it whenever the responder wants. An update over a
phone already registered for pushes never opens it by itself. See
`src/onboarding/getReady.ts` (the steps, as rules), `src/onboarding/firstRun.ts`
(when it opens by itself) and `src/screens/GetReadyScreen.tsx`.

### Where the data comes from

| Screen                            | Endpoint                                                                                     |
| --------------------------------- | -------------------------------------------------------------------------------------------- |
| Duty status, standing assignments | `GET /api/on-call-duty-policy/current-on-duty-escalation-policies`                           |
| Materialized shifts               | `GET /api/on-call-calendar/my-shifts` with the selected project's `tenantid` header          |
| Roster and fallback handoff times | `POST /api/on-call-duty-policy-schedule/get-list`                                            |
| Overrides                         | `POST /api/on-call-duty-policy-user-override/get-list`, `POST`/`DELETE` on the same resource |
| Teammate picker                   | `POST /api/team-member/get-list`                                                             |
| Pages sent to me                  | `POST /api/user-notification-log/get-list`                                                   |
| Personal calendar subscription    | `GET /api/on-call-calendar/feed/current`, `POST /api/on-call-calendar/feed/rotate`           |

Keep these distinctions when changing the data flow:

- **The shift list and duty summary have different sources.** `/my-shifts`
  supplies materialized shift windows, including cover and policy-specific
  shifts. The schedule roster supplies `rosterHandoffAt`, `rosterStartAt`,
  `rosterNextStartAt` and `rosterNextHandoffAt` for the summary and fallback
  list when materialized shifts are unavailable. The assignments endpoint knows
  _whether_ you are on duty (and accounts for overrides); it says nothing about
  when it stops.
- **Every operational read uses the selected project.** Use `useActiveProject`
  for data views. Reserve `useProject`'s full membership list for the global
  switcher and project management. Coverage mutations reject a draft or row
  belonging to another project.
- **The notification log is scoped server-side.** `UserOnCallLog` grants read
  through the auto-granted `CurrentUser` permission, which the server converts
  into a `userId` row filter. The app neither sends nor can send a user id
  there.

The app identifies the signed-in user from the `userId` claim on the access
token (`src/auth/currentUser.ts`) rather than from the login response, because
a session restored on a cold start never produces one — and a null user id
there does not degrade the on-call screens, it inverts them.

## Security cases

OneUptime pushes three things about a security case to the phones of the
people who can see it: a case that opened, or rose, at their chosen priority;
a case assigned to them or to their team; and a playbook step waiting for
their approval. The app is where those pages land, so it has the part of
Security Events a paged analyst needs, and only that part:

- **The case the page was about.** Tapping a `security-case` push opens the
  case - from a cold start, behind the biometric lock, in another project
  after the app switches to it - with Back to the open cases. A link to a
  case inside an incident or an alert (the alert a playbook's Page On-Call
  step opens names its case; so does an incident declared from one) opens it
  in the app too, when it points at the OneUptime the app is signed in to.
- **The decisions that cannot wait for a laptop.** A playbook step waiting
  for approval comes first on the case: approve it - leaving any user or host
  out, protected ones never acted on - or reject it, with a comment. The
  person who started a run cannot approve it. While a step waits for the
  reader, Approve is the screen's one filled button. Then who has the case
  and the next step: **Assign to me** (which is how a case is acknowledged),
  **Close case** with a verdict and a closing note, **Reopen**; and the
  status, the priority and the assignee, each a tap from its sheet.
- **Enough to decide.** OneUptime AI's read: its verdict, what it found - the
  report's own Summary, shown at once, with the rest of the report folded
  under **Read the full report** - a warning when the case's data tried to
  steer it, and its suggested priority as one tap. Then the case's entities
  (users, hosts, addresses), its details, description, timeline and notes.
- **The queue.** For people who can see the project's cases, in a project
  that has had one, the Inbox has a **Security** category: the open cases,
  a case waiting for an approval first, then the most urgent by the project's
  own ranking, then the latest detection; **Open**, **Mine** and
  **Unassigned**, and search by title, number, assignee, or a user, host or
  address the case is about. Home has an **Open security cases** row, which
  says how many wait for an approval. Everybody else's Inbox and Home are as
  they were.

Everything else stays on the web, on purpose: building and tuning (detection
rules, the rule library, playbooks, connections and log sources, threat
intel, protected entities, case priorities and statuses, notification
rules), investigating in depth (searching events, correlation, entity risk,
attack coverage, a detection's raw events, the triage's evidence rows), and
the rare or heavy moves (running a playbook, triaging again, declaring an
incident, undoing a containment, opening a case, bulk actions, labels,
deleting). Closed cases are the record: a push still opens one, but the list
holds open cases.

### Where the data comes from

| What                        | Endpoint                                                                                                   |
| --------------------------- | ---------------------------------------------------------------------------------------------------------- |
| Whether to show Security    | `POST /api/security-case/count`                                                                            |
| Statuses and priorities     | `POST /api/security-case-status/get-list`, `POST /api/security-case-priority/get-list`                     |
| Open cases, one case        | `POST /api/security-case/get-list` (open statuses, or by id)                                               |
| Any change to the case      | `PUT /api/security-case/:id`                                                                               |
| Timeline, notes, a new note | `POST /api/security-case-feed/get-list`, `.../security-case-note/get-list`, `POST /api/security-case-note` |
| Steps waiting for approval  | `POST /api/security-playbook-run/get-list` (`status: Waiting for Approval`)                                |
| Approve or reject a step    | `POST /api/security-playbook-run/:runId/approve`, `.../reject`                                             |

Every request carries the selected project's `tenantid`, and the server
decides, as it does for the dashboard: a case is read by Project Owners,
Project Admins, Security Admins, Members and Viewers, and anyone given Read
Security Case; it is worked by the same people but Security Viewers, and by
anyone given Edit Security Case. A refusal (422 or 403) is an answer, not an
error: Security is not shown, and it is not asked again and again. A change is
never drawn ahead of the server's answer; the case is read again either way.

The app keeps its own copy of what a case's status and priority mean
(`src/security/caseValues`, `caseChanges`, `caseTerms`, `playbookApproval`),
because it is built without Common's runtime code. Common's
`SecurityCaseMobileParity` runs that copy next to Common's rules over the
table both suites share (`src/__tests__/securityCaseRuleCases.json`) and
thousands of generated lists, and holds its words to Common's; App's
`SecurityCaseMobileChangesParity` holds what each move writes to the
dashboard's.

## Push Notifications

Native push notifications (iOS/Android) are powered by Expo Push and require no server-side configuration. The mobile app registers an Expo Push Token with the backend on login. The backend sends notifications via the public Expo Push API.

An Android phone without Google's push service gets its notifications through a push app the person installs, such as ntfy, instead of Expo ([UnifiedPush](https://unifiedpush.org)). See [the module that does it](modules/unified-push/README.md).

A notification that arrives while the app is open is shown at once, also while the app is still opening: the app's native modules see to that, and not its JavaScript ([iPhone](modules/foreground-notifications/README.md), [Android](modules/page-alarm/README.md)).

Web push uses VAPID keys (configured separately). See the [Push Notifications docs](../App/FeatureSet/Docs/Content/en/self-hosted/push-notifications.md) for details.

### Critical on-call alerts

**Settings > Notifications > Critical On-Call Alerts** lets a responder have
on-call pages play a sound even when the handset is silenced or in Do Not
Disturb. It is per device and off by default, and only on-call pages are
escalated - never owner subscriptions or note-posted notices.

- **Android** plays them as an alarm, at the phone's alarm volume, with the
  app's own native module, `modules/page-alarm`. Mute and Vibrate do not
  silence an alarm, except on a Samsung phone, which plays no notification
  sound at all on either, and Do Not Disturb lets alarms through unless
  somebody turned them off in it. For that case the user grants this app **Do
  Not Disturb access** in system settings: the app opens that screen when the
  switch is turned on, and turns the setting on when the user comes back with
  access granted. While something on the phone would keep a page quiet, the
  settings screen says what, and opens the right setting. The server names the
  channel `oncall_critical`, and the module plays the page on `oncall_alarm`:
  read [its README](modules/page-alarm/README.md) before you change a channel,
  because Android never lets an app change a channel's sound.
- **iOS** needs Apple's critical-alerts entitlement. Apple has granted it to
  the team that publishes the official app, and the `production` profile in
  `eas.json` sets `EXPO_IOS_CRITICAL_ALERTS_ENTITLEMENT: "true"`, so store
  builds carry it. It stays **off** by default everywhere else because a build
  declaring an entitlement its Apple team has not been granted fails to sign.
  A fork that signs with its own Apple team must remove that `env` entry until
  Apple grants the entitlement to that team. For a local native build with the
  entitlement:

  ```bash
  EXPO_IOS_CRITICAL_ALERTS_ENTITLEMENT=true npm run prebuild
  ```

  The App ID must have **Critical Alerts** enabled (Apple Developer >
  Identifiers > Additional Capabilities), and the provisioning profile must be
  regenerated after enabling it. EAS's capability sync does not manage this
  capability.

Without the OS capability the app does not pretend: the settings screen reads
the real state back from the OS and tells the responder which setting is
missing.

Nor does the server. The app tells it what the phone will really do with a
critical page - on only while the switch is on and the OS allows it - in every
registration, when the switch moves, and whenever it changes without the
responder (critical alerts turned off in iOS Settings, Do Not Disturb access
taken away), on start and on every return to the app. So the Dashboard's
device list, its test notification and every on-call page follow the phone.
Writes to the server go through one queue, so a report never lands the state
from before the switch moved. See `src/notifications/criticalAlertsReport.ts`.

On iOS, Settings has a **Critical Alerts** switch for the app only once an
entitled build has asked for the permission, which happens when the in-app
setting is turned on. Until then iOS reports critical alerts as not supported
(`allowsCriticalAlerts` is `null`, not `false`). If that is still the answer
after asking, the build lacks the entitlement - true of every App Store build
up to 1.4.0 - and the screen says to update the app instead of pointing at a
switch iOS is not showing. See `src/notifications/criticalAlerts.ts`.

## Troubleshooting

- **"Network Error" on login**: Make sure your OneUptime server URL is correct and reachable from your device/emulator.
- **Expo Go can't connect**: Ensure your dev machine and phone are on the same Wi-Fi network. Try `npm start -- --tunnel` if direct connections don't work.
- **iOS build fails**: Run `npx expo prebuild --clean` then `npx expo run:ios`.
- **Android build fails**: Run `npx expo prebuild --clean` then `npx expo run:android`.
