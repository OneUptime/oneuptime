# Security Events empty states fixture

An offline harness for the two Security Events pages of a project that has neither sent nor
connected anything yet:

| Page            | Route (from `RouteMap`)                                                           | Production components                                                                                                                                                                                                                                                                                                                       |
| --------------- | --------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Security Events | `SECURITY_EVENTS` `/dashboard/:projectId/security-events`                         | `Pages/SecurityEvents/{Layout,Index}`, `SecurityEventsViewer` inside `TelemetryViewer`, `SecurityEventsEmptyState`, `SecurityEventsNoResults`                                                                                                                                                                                               |
| Connections     | `SECURITY_EVENTS_CONNECTIONS` `/dashboard/:projectId/security-events/connections` | `Pages/SecurityEvents/{Layout,Connections}`, `SecurityLogsSourceCard` (Your logs), `SecurityEventConnectionsTable` inside `ModelTable`, `SecurityEventConnectionsEmptyState`, `SecurityEventProviderTile`, `SecurityEventConnectionFormModal`, `SecurityEventDestinationsTable` and `SecurityEventDestinationFormModal` (Send to your SIEM) |

`Fixture/server.js` bundles the production layout (breadcrumbs, the Security Events side menu)
and both pages with esbuild, serves them with the same Tailwind build, `tailwind.config` and
`Theme.css` production uses, and listens on `127.0.0.1:4232`
(`SECURITY_EVENTS_EMPTY_STATES_FIXTURE_PORT`). No Docker, no database, no sign-in.

## What is real and what is stubbed

Real: the layout, both pages, the Connections table and its card, the empty states, the
provider tiles, the Add connection form (its steps, the provider picker, each provider's
Connection step and setup guide link), `PermissionGate`, `TelemetryViewer` (toolbar, facet
sidebar, histogram, pagination) and the routing between the pages.

Stubbed:

- The data boundary: `ModelAPI`, `AnalyticsModelAPI` and `API`. Every table answers empty, so
  both pages show their empty state. The search bar's attribute lookup answers with no
  attributes. The writes modelled are the Connections cards' own: turning Your logs on
  creates the project's `SecurityLogSource` (with `caseMinimumSeverity` High, the column's
  default), which the card then reads back; turning a kind of Your OneUptime data on creates
  its `SecurityTelemetrySource`; and Your logs' Open cases from, or a switch whose record
  exists, updates it (`ModelAPI.updateById`), applied to the record so the card reads it back.
- Your OneUptime data's Cloud audit logs count the project's cloud accounts
  (`ModelAPI.count` of `CloudConnection`): none, unless `?cloud=connected` says one.
- Connections' More settings read the project by its id (`ModelAPI.getItem` of `Project`),
  one read for each of Trusted Proxies, Trusted Automatically and Access Logs, with a new
  project's settings: no trusted proxies, its own load balancers trusted, its access logs not
  read for X-Forwarded-For. What is trusted without being listed
  (`POST /security-trusted-proxies/automatic`) is no edge and no load balancer; a Security
  Viewer, who may not read cloud resources, is told the load balancers could not be listed.
- Check a log line has the server read a pasted line (`POST /security-log-lines/check`,
  #11046): answered by the server's own reading (`checkSecurityLogLines`), with those trusted
  proxies - only the private addresses.
- What an AWS Security Hub connection may sign in with
  (`GET /security-event-connection/aws-role-setup`, #14913), which the form asks once that
  product is picked: `?aws=`. The form's test of one with an IAM role
  (`POST /security-event-connection/test`) says that the role did not let it in, in the
  server's words; no other test is modelled.
- Which security tools and which SIEMs share a name (`GET /shared-names/<Table>`, #11021),
  which their tables ask with every read of their rows: answered from the rows as the server
  finds them (`../SuiteHelpers/SharedNameAnswers.js`) - none, each has a name of its own.
- The signed-in user ("Maya Chen" of a generic "Acme Commerce" workspace) and her
  permissions. The fixture header says the data is synthetic
  ("Preview workspace · Synthetic data").
- `HOST` is the made-up `oneuptime.acme-commerce.example`, so the setup guide links read the
  way they do on a real install (`https://oneuptime.acme-commerce.example/docs/integrations/<slug>`).
  Nothing is ever fetched from it: the spec answers the one docs page a clicked link names
  with a stub and aborts everything else.
- The side menu's counts beside Open Cases, Assigned to Me and Approvals
  (`ModelAPI.count` of the open cases, the signed-in user's open cases and the runs waiting
  for approval) answer 0.
- Today's telemetry ingestion budgets (`GET /telemetry-ingestion-budget/project`), which the
  layout reads for its banner: the project sets no budget, so every signal answers without one, as
  the server answers then, and the banner stays away
  (`../SecurityOperations/Fixture/IngestionBudgetFixture.js`).
- The menu's other pages (Overview; Open Cases, Assigned to Me, Unassigned, Closed Cases, All
  Cases; Correlate, Entities; Detection Rules, Rule Library, ATT&CK Coverage, Threat Intel;
  Playbooks, Approvals, Playbook Runs; Setup Guide) render a small stub page with
  `data-testid="stub-page"` and `data-page="<PageMap key>"`, so a test can tell where a link
  went.

The clock is pinned: the spec fixes the browser clock to `2026-09-22T12:00:00Z`.

## Scenarios

Query parameters, parsed once per page load:

| Parameter      | Values                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                 |
| -------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `?role=`       | `owner` (default) or `viewer`: Security Viewer only, so it can read connections but not create them. Both Add connection buttons are disabled, the reason is written out under the hero button and the tiles become a static "Supported products" list.                                                                                                                                                                                                                                                |
| `?theme=`      | `dark` adds `html.dark` (done in `server.js`, before the bundle runs)                                                                                                                                                                                                                                                                                                                                                                                                                                  |
| `?latest=`     | Once its time window comes back empty, the Security Events page looks up the project's newest event (one row, no time window) to tell "nothing ever arrived" from "nothing in this window". `none` (default): there is no event at all, so the page shows its empty state. `pending`: the lookup does not answer until the spec calls `window.__securityEventsEmptyStatesFixture.resolveLatestEvent()`. `old`: the newest event arrived at `2026-09-01T09:30:00Z`, outside the default one-day window. |
| `?tools=`      | `rows`: three security tools in Your security tools - polling well, its last poll failed, turned off. `states`: those three and seven more, a row in each state Health can say (partial import, no events imported yet, overdue, catching up, waiting for its first poll, no records returned, details unavailable). Without it the table is empty.                                                                                                                                                    |
| `?lang=`       | `de`, `ru`, `hi`, `ar` or `fa`: the Dashboard's German, Russian, Hindi, Arabic or Persian locale, loaded only when named and switched to, dates and times with it; Arabic and Persian lay the page out right to left, as production does. Without it the page is in English.                                                                                                                                                                                                                           |
| `?siem=`       | `rows`: three SIEMs in the Send to your SIEM table - sending, failing (with its last error) and not sent yet. Without it the table is empty.                                                                                                                                                                                                                                                                                                                                                           |
| `?logs=`       | `on`: the project's Your logs is on, checked two minutes before the pinned clock, nothing found yet, so the Events page's Your logs card says On and Open Your logs. `check-failed`: on, and that last check failed, which the card says under its status line. `fail`: reading Your logs fails (a 500), on the Events page and on Connections. Without it, Your logs is off (no record yet).                                                                                                          |
| `?cloud=`      | `connected`: one cloud account is connected under Cloud, so Cloud audit logs has something to read. Without it there is none, and its row says so, with a link to Connect a Cloud Account.                                                                                                                                                                                                                                                                                                             |
| `?cloudaudit=` | `on`: Cloud audit logs are on and not read yet. `found`: read two minutes before the pinned clock, 7 CloudTrail events found. `check-failed`: its last read failed, which the row says. Without it, Cloud audit logs are off (no record yet).                                                                                                                                                                                                                                                          |
| `?save=`       | `fail`: the server refuses every update with its reason (a 400), so Open cases from goes back to what Your logs has and says why.                                                                                                                                                                                                                                                                                                                                                                      |
| `?events=`     | `one`: the window holds one event - Defender's encoded PowerShell on `web-03`, by `k.morgan@acme-commerce.example` from `203.0.113.30`, twenty minutes before the pinned clock - so its row opens the event's drawer. The drawer's Connected tab asks `POST /security-case/connections` what the event names, answered from Security Operations' records (`web-03`, its staging namesake, Kai Morgan) with the server's own matching rules (`../SecurityOperations/Fixture/ConnectionsFixture.js`).    |
| `?aws=`        | What an AWS Security Hub connection may sign in with, which its form asks the server. `server`: the server's own AWS identity too, which its operator allowed, in account `210987654321`. `no-identity`: allowed, on a server that has no AWS identity. Without it, an access key alone.                                                                                                                                                                                                               |

## What the fixture records

`window.__securityEventsEmptyStatesFixture` holds `role`, `latest`, `siem`, `events`,
`cloud`, `cloudAudit`, `aws`, `listRequests` (analytics lists carry `analytics: true`),
`countRequests`, `itemRequests` (each with the record's id and what it selected),
`aggregateRequests`, `apiRequests` (each with the body it sent), `creates`,
`updates` (each with the record's id and what was written) and `unhandled`.
Anything a page reads that the fixture does not
model (a model table, an analytics query or an API URL), and any create, answers empty and
is listed in `unhandled`; the spec's `afterEach` fails when that list is not empty.

## What the spec covers

`SecurityEventsEmptyStates.spec.ts` (94 tests):

- **Connections, top to bottom**: Your logs, Your OneUptime data, Your security tools, Send to
  your SIEM; the Your logs switch turns the logs on in one press and says when the first
  check runs, and a viewer cannot flip it; once Your logs is on, Open cases from sits under
  it at High and above with what it is for on one line, a level saves at once and says Saved
  (Never writes the empty value), a refused pick goes back with the reason, a viewer reads it
  locked, and it fits a phone and reads in the dark; Cloud audit logs is Your OneUptime data's
  last row, says when no cloud account is connected and links to connecting one, promises no
  first check while there is nothing to read, waits for the cloud accounts' next read once
  one is connected, says what its last read found or why it failed, and reads on a phone and
  in the dark; Send to your SIEM (and the card's Add destination) opens its form on
  the SIEM step - Google SecOps, Splunk, Microsoft Sentinel and Elastic Security - and Next
  opens that SIEM's own settings alone, what most people leave at its default folded under
  More fields (none for Google SecOps), its test event waiting for the settings; with SIEMs
  (`?siem=rows`) each row says what it is
  sent under its name and how sending goes, and the table fits its card at 1280 and 1440,
  its status never under the sticky actions; dark theme and a phone. Your security tools
  (`?tools=states`) says every Health state whole in Russian, German and Hindi at 1280 and
  1440 (`?lang=`): never cut short, wrapping onto a next line between its words, never
  inside one (#6891).

- **Connections empty state**: rendered by the table as its no-items message, inside the
  table card above its Refresh? link and the pagination; header (badge, heading,
  description, Add connection) on one centre line; eleven tiles in catalog order, each with its
  category and a Setup guide link (`href` `/docs/integrations/<slug>`, `target="_blank"`);
  every tile built the same way with an icon of its own; the old grey requirements box and
  the Setup guides list are gone.
- **Accessibility**: named regions and lists, each tile's button named "Connect <product>"
  and described by its category, the guide link named for its product, the plus beside the
  logo hidden from screen readers; Tab visits the category filters (All, then each category
  with its count), then each tile and then its guide in catalog order; a focused tile shows a
  2px indigo ring around the whole tile, Enter and Space open the form with that product
  chosen, and Escape or Cancel hands focus back to the tile.
- **Actions**: a click anywhere on a tile (category, blank padding, badge, plus, name) opens
  the real Add connection dialog on the Provider step with exactly that provider
  `aria-checked`, and Next reaches that provider's Connection step and setup guide; the
  picker shows the same icons as the tiles; the hero and card-header Add connection open the
  form with nothing chosen (a tile's choice does not stick); every Setup guide opens a new tab
  on its docs URL and never the form; hovering a tile turns its border, badge and plus indigo.
- **How AWS Security Hub signs in** (#14913): where only an access key will do, the form asks
  for its ID, with the IAM role under More fields and the role's external id and trust policy
  under its field; where the server's operator allows the server's identity (`?aws=server`),
  the two ways are cards, and the server's asks for no key and has no Credentials step, its
  test on the Connection step; the test names the step that failed, says what to change and
  sends no secret; a server with no AWS identity (`?aws=no-identity`) says so under its card;
  at 1440 and 390, light and dark, and in German, Russian and Arabic at 390, nothing in the
  form is wider than the form.
- **Layout**, beside the side menu from md up, the grid's columns taken from the card's own
  width: at 1440 four tiles a row (the last row the two left), one size, every name on one
  line; 1280 (four columns, "Splunk Enterprise Security" wraps), 1024 (two), 768 (one) and
  390 (one) with nothing wider than the card and no horizontal scroll.
- **Viewer**: disabled hero and header buttons with the gate's sentence under the hero
  button and in its tooltip, "Supported products", static tiles with no buttons and no plus,
  guide links still working and reachable by Tab, and a click on a tile opening nothing.
- **Dark theme**: tiles on the card's dark surface, no white backgrounds on tiles, badges or
  requirements, every text AA-readable, hover still indigo; light theme text meets the same
  contrast.
- **Security Events, when the empty state shows**: with `?latest=pending` the "No security
  events in this time range" message shows first and the empty state only once the newest
  event lookup answers; with `?latest=old` the page says when the newest event arrived and
  never shows the empty state.
- **Security Events empty state**: inside the list card above its pagination, beside the
  filters from md up; header (no OCSF), then the three ways in: Your logs the whole first row
  (what it reads, Turn on Your logs), then the two from other tools as equal cards side by side
  (titles, descriptions, the product categories, `POST /security-events/v1/ingest` as code);
  each card one control named by its action, Tab visiting them in order; Your logs (description,
  formats line, Enter) opens Connections, its switch first, and back returns; with Your logs on
  (`?logs=on`) the card says On, when it last checked, and Open Your logs; a last check that
  failed (`?logs=check-failed`) is said under that; a read that fails (`?logs=fail`) still offers
  Open Your logs and claims nothing; Read the setup guide (button,
  description, Enter) navigates to the Setup Guide page and back returns; the Pull card
  (description, categories line) navigates to Connections and its empty state, and back
  returns; the endpoint chip can be clicked, triple-clicked and drag-selected without leaving
  the page.
- **Security Events layout**: dark theme on the list surface; 768 without sideways scroll;
  390, where the facet sidebar folds behind a "Filters" toggle and stacks above the list, so
  the list and its empty state get the page's full width and nothing scrolls sideways.
- **An event's Connected tab** (`?events=one`): the drawer opens on Overview having looked
  nothing up; the Connected tab reads once, with the event's user, host and address and its
  time; `web-03` by the name it reports, its signals on the host and the hour around the
  event (ending by now), its open incidents and monitors; Kai Morgan by email; the staging
  host as a possible match, with why; under them, where what the event names appears in the
  logs and traces of the same hour (`POST /security-case/connections/telemetry`, read once with
  the same values and time, answered by `../SecurityOperations/Fixture/TelemetryMentionsFixture.js`):
  Kai's email in 3 log lines and 5 spans, `203.0.113.30` in 60 messages; at 1280 and 390, light
  and dark, every record and that section whole inside the drawer, nothing cut off, every text
  AA-readable and no white surface in the dark.

Every test pins the clock and puts up a network fence that aborts anything leaving the
fixture server. `afterEach` fails a test on an uncaught page error, on any request the fence
had to abort, on a docs tab no test claimed and on anything in the fixture's `unhandled`.
The only navigation allowed off the fixture server is a Setup guide tab, and only to the one
docs URL its link names.

## Run it

```
cd packages/E2E
npm install
npm run test-security-events-empty-states-ui
```

Playwright reuses a server already listening on port 4232 outside CI. If one from another
checkout might be running, stop it first or run with `CI=1`.

Screenshots (2x) land in `output/playwright/security-events-empty-states-ui/`, named
`*-synthetic.png` because everything in them is fabricated:

| Screenshot                                | What it shows                                                                           |
| ----------------------------------------- | --------------------------------------------------------------------------------------- |
| `connections-cards-desktop`               | Connections at 1440, full page: Your logs, Your security tools, Send to your SIEM       |
| `connections-cards-dark`                  | The same in the dark theme                                                              |
| `connections-cards-phone`                 | The same at 390                                                                         |
| `connections-siem-picker-desktop`         | Send to your SIEM, the form's first step: the four SIEMs                                |
| `connections-siem-form-desktop`           | Send to your SIEM, Splunk's Connection step                                             |
| `connections-siem-rows-desktop`           | Send to your SIEM with three SIEMs, at 1440                                             |
| `connections-tools-health-<lang>-<width>` | Your security tools in every Health state, in Russian, German or Hindi, at 1280 or 1440 |
| `connections-desktop`                     | Connections at 1440                                                                     |
| `connections-tablet`                      | Connections at 768                                                                      |
| `connections-mobile`                      | Connections at 390, full page                                                           |
| `connections-dark`                        | Connections in the dark theme                                                           |
| `connections-viewer`                      | Connections for a Security Viewer                                                       |
| `connections-preselected-modal`           | Add connection after clicking the CrowdStrike Falcon tile                               |
| `connections-tile-hover`                  | The tiles with the pointer on CrowdStrike Falcon                                        |
| `connections-tile-focus`                  | The tiles with keyboard focus on CrowdStrike Falcon                                     |
| `connections-aws-access-key-desktop`      | AWS Security Hub's Connection step, an access key alone                                 |
| `connections-aws-access-key-role-desktop` | The same with More fields and the role's setup open                                     |
| `connections-aws-choice-<look>`           | The two ways to sign in as cards: `desktop`, `dark`, `phone`, `phone-dark`              |
| `connections-aws-server-<look>`           | The server's identity picked, with the role's setup open                                |
| `connections-aws-server-phone-<lang>`     | The same at 390 in German, Russian or Arabic                                            |
| `connections-aws-role-refused-desktop`    | The test of a role that does not let OneUptime in                                       |
| `connections-aws-no-identity-desktop`     | The server's identity picked on a server that has none                                  |
| `events-desktop`                          | Security Events at 1440                                                                 |
| `events-dark`                             | Security Events in the dark theme                                                       |
| `events-mobile`                           | Security Events at 390, full page                                                       |
| `events-connected-tab-1280`               | An event's drawer on its Connected tab, at 1280                                         |
| `events-connected-tab-1280-dark`          | The same in the dark theme                                                              |
| `events-connected-tab-390`                | The same at 390                                                                         |
| `events-connected-tab-390-dark`           | The same at 390, dark                                                                   |

## Poke at it by hand

```
cd packages/E2E
node SecurityEventsEmptyStates/Fixture/server.js --watch
```

then open
`http://127.0.0.1:4232/dashboard/10000000-0000-4000-8000-000000000001/security-events` or
`.../security-events/connections`, adding the scenario parameters above
(`?role=viewer`, `?theme=dark`, `?latest=old`, `?events=one`). `--watch` rebuilds the bundle
when a source file changes; refresh the browser. A browser outside Playwright uses the real
clock, not the pinned one, and nothing stops a Setup guide link from trying to reach the
made-up docs host.

## Not modelled

- Saving a connection: the fixture records a create and lists it as unhandled, so a test that
  submitted the form would fail. The spec only opens, steps through and cancels the form.
- Security events themselves, beyond `?events=one`'s one row: no histogram or facet data,
  so the populated pages are covered elsewhere.
