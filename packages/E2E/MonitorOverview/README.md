# Monitor overview fixture

An offline harness for the real monitor overview page, its Monitoring Logs page, Create
Monitor, and the monitor templates list, whose create form draws Create Monitor's type picker:

| Page              | Route (from `RouteMap`)                                                                    | Production components                                                                                                                                                                                               |
| ----------------- | ------------------------------------------------------------------------------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Monitor overview  | `MONITOR_VIEW` `/dashboard/:projectId/monitors/:id`                                        | `Pages/Monitor/View/{Layout,Index}` and every card they mount (`Components/Monitor/Overview/*`, `SummaryView/Summary`, `MonitorFeed`, `EmbeddedMetricCard`, `OverviewCustomFields`, `DependencySuppressionWarning`) |
| Monitoring Logs   | `MONITOR_VIEW_LOGS` `/dashboard/:projectId/monitors/:id/logs`                              | `Pages/Monitor/View/{Layout,Logs}`: the real `AnalyticsModelTable` over `MonitorLog`, and the View Summary modal (`SummaryView/SummaryInfo`)                                                                        |
| Create Monitor    | `MONITOR_CREATE` `/dashboard/:projectId/monitors/create`                                   | `Pages/Monitor/Create`: the real `ModelForm`, the monitor type picker (`CardSelect`'s catalog layout), the criteria step (`Form/Monitor/MonitorSteps`) and Probes & Interval                                        |
| Monitor templates | `MONITORS_SETTINGS_TEMPLATES` `/dashboard/:projectId/monitors/settings/templates`          | `Pages/Monitor/Settings/MonitorTemplates`: the real `ModelTable` over `MonitorTemplate` (no template yet) and its create form, whose Monitor Defaults step draws the type picker. Nothing is created from it        |
| A template's page | `MONITORS_SETTINGS_TEMPLATES_VIEW` `/dashboard/:projectId/monitors/settings/templates/:id` | `Pages/Monitor/Settings/MonitorTemplatesView` with `?template=`: which linked monitors differ from the template, and the sync that brings them in line                                                              |

`Fixture/server.js` bundles the production layout (ModelPage, side menu) and page with
esbuild, serves them with the same Tailwind build, `tailwind.config` and `Theme.css`
production uses, and listens on `127.0.0.1:4223` (`MONITOR_OVERVIEW_FIXTURE_PORT`). No
Docker, no database, no sign-in. Only the `ModelAPI` / `AnalyticsModelAPI` / `API` data
boundary and the signed-in user are replaced.

That Tailwind build is the browser one production loads from `views/index.ejs`: there is no
ahead-of-time CSS, and a class gets its CSS only after it first appears in the DOM, which is
after React's layout effects have run. The fixture declares no classes up front, so a
component that measures itself on its first render (the uptime strip) is tested against the
same ordering a real first page load has.

Every record is fabricated for a generic "Acme Commerce" workspace, and the fixture header
says so ("Preview workspace · Synthetic data"). The clock is pinned: all dates are relative
to `2026-09-21T12:00:00Z`, and the spec fixes the browser clock to the same instant.

## What is modelled

One monitor per supported type, each on its own id (`70000000-0000-4000-8000-00000000000N`):

| `?type=`               | N   | Monitor                        | Notes                                                                                                                                                                                |
| ---------------------- | --- | ------------------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `api` (default)        | 1   | Checkout API                   | 3 probes, `*/5` cadence, minimum probe agreement 2                                                                                                                                   |
| `website`              | 2   | Storefront                     | 3 probes                                                                                                                                                                             |
| `ssl`                  | 3   | Storefront TLS certificate     | certificate expires in 23 days                                                                                                                                                       |
| `incoming-request`     | 4   | Nightly billing export         | 30-minute missing-request criterion, last request 7 minutes ago                                                                                                                      |
| `incoming-email`       | 5   | Payroll run confirmation       | last email 2 hours ago                                                                                                                                                               |
| `server`               | 6   | orders-db primary host         | agent report 38 seconds ago, CPU 37%, memory 62%                                                                                                                                     |
| `kubernetes`           | 7   | Production cluster (eu-west-1) | two criteria steps, evaluated every minute                                                                                                                                           |
| `network-device`       | 8   | Core switch sw-core-01         | device `85000000-…-000000000001` (10.20.0.1, polled by Frankfurt, two monitored ports), no owners                                                                                    |
| `manual`               | 9   | Payment provider               | no steps                                                                                                                                                                             |
| `probe-status`         | 10  | Probe health                   | watches Frankfurt and Singapore; offline: Singapore went silent                                                                                                                      |
| `external-status-page` | 11  | Platform team status           | the Core group of another team's OneUptime status page: its Orders database under maintenance, its Checkout API operational; offline: the page went private, and every probe says so |

- **Status history** comes from one list of status changes per monitor. The same list feeds
  the `MonitorStatusTimeline` rows and `GET /monitor/uptime-summary/:id`, which the fixture
  builds the way `MonitorStatusTimelineService.getMonitorUptimeSummary` does: 90 day buckets
  from local midnight 89 days before now in the requested `?timezone=`, exact rolling
  24h / 7d / 30d windows, and a 90-day window summed from the buckets
  (`MonitorUptimeSummaryUtil.toJSON`). Past outages: Offline on Jul 12 (42 min) and Aug 29
  (75 min), Degraded on Aug 4 (3 h) and Sep 12 (18 min), and a 35-minute Degraded spell that
  ended 3 days, 4 hours and 12 minutes ago. Every Offline spell of 30 minutes or more raised
  an incident that has since resolved, so the uptime bars carry incident markers.
- **Probes**: Frankfurt, N. Virginia and Singapore, as `MonitorProbe` rows with
  `lastMonitoringLog` keyed by the step id. `lastPingAt` is two seconds before the result,
  so a poll finds nothing pending and reads the probes LIGHT.
- **Evaluation log** (`MonitorLog`, analytics): two per probe for probe checks, one for the
  other families, with `logBody.probeId` and `evaluationSummary`. The incoming email monitor
  has three, shaped as the server writes them: its last email (2 hours ago), the day before's,
  and a scheduled missing-email check 40 seconds ago that carries a copy of the last email
  (`onlyCheckForIncomingEmailReceivedAt`).
- **Response time** (`Metric` aggregate): one series per probe every five minutes, and
  `MetricType` rows for the unit. While the monitor was Offline, Frankfurt and Singapore
  record their fast error responses and N. Virginia, whose checks time out, records nothing,
  as the server does: it writes the metric whenever a check has a response time.
- **Open work**: while the subject is Offline, incident `20000000-…-000000001042` (SEV-1,
  Created) and alert `30000000-…-000000000311` (Critical, Acknowledged) are open on it.
- **Owners**: Maya Chen, Sam Rivera and the Checkout SRE team (not on the network device).
  The hero's Add owners list offers the project's people and its two teams (Checkout SRE,
  Platform); an owner it adds is a row the hero's next read names.
- **People's accounts** are answered as the server answers them (#13790): Maya, who is not the
  server's master admin unless `?admin=1`, reads her own `User` and nobody else's. A read of
  `User` that names anyone else, or names people by a list of ids, is refused whole with the
  server's "You do not have permission to access another user's User."; one that names nobody
  is kept to her own row. Pages name the project's people through its memberships
  (`TeamMember`). `?criteria=owners` gives the Logs monitor's Criteria page an incident owned by
  Sam Rivera, Jordan Patel and Checkout SRE, with Sam as its Incident Commander, and an alert
  owned by Maya (`CriteriaPeople.spec.ts`).
- **Feed**: created, owner added and the last four status changes.

Navigation targets that are not modelled (every monitor sub-page but Monitoring Logs,
incidents, alerts, network devices, list pages) render a small stub page with
`data-testid="stub-page"` and `data-page="<PageMap key>"`.

The signed-in user's permissions are answered through `getAllPermissions` and through the two
reads it is built from, `getGlobalPermissions` and `getProjectPermissions`: a model table checks
every column against the latter, and drops the columns it cannot read.

## Scenarios

Query parameters, parsed once per page load. `?state=`, `?history=` and `?fail=` shape the
monitor chosen with `?type=`; every other monitor keeps the defaults, so following a link to
another monitor lands on a plain, healthy one.

| Parameter        | Values                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                    |
| ---------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `?type=`         | `api` (default), `website`, `ssl`, `incoming-request`, `incoming-email`, `server`, `kubernetes`, `network-device`, `manual`, `probe-status`, `external-status-page`                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                       |
| `?state=`        | comma separated. The status: `operational` (default), `offline` (for 12 minutes), `degraded` (for 25 minutes). Plus any of: `disabled`, `maintenance`, `no-probes`, `probes-off`, `disconnected` (every probe), `one-disconnected` (Singapore went offline 3 days ago, and its last result and next check stayed there; the other two probes report on time), `stale` (last results 38 minutes old; for `kubernetes`, the worker still stamps the monitor every minute but the newest evaluation in `MonitorLog` is 14 minutes old), `awaiting` (created 2 minutes ago, nothing received). `disabled,probes-off` is a disabled monitor whose probes are all switched off. |
| `?history=`      | `full` (default, created in March), `new` (created 12 days ago), `flapping` (an outage every 6h40m for three months)                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                      |
| `?role=`         | `owner` (default, ProjectOwner), `viewer`, `monitor-viewer`, `read-project-monitor`. Reads of a model the role cannot read are refused the way the API refuses them, and so is a select that names a column the role cannot read (the secret keys).                                                                                                                                                                                                                                                                                                                                                                                                                       |
| `?fail=`         | comma separated: `uptime-summary` (the first request fails), `incidents` (every Incident list), `probes` (every MonitorProbe list), `monitor` (the first overview read of the Monitor row; the layout's and header's reads succeed), `refresh-status` (every request), `change-status` (every status event a manual monitor's Change status sends), `maintenance` (every ScheduledMaintenance list), `who-is-told` (the first request: a gateway's 502), `who-is-told-recheck` (the first Recheck of When this goes down: a gateway's 502, #7308)                                                                                                                         |
| `?maintenance=`  | `1`: the subject monitor has scheduled maintenance on its uptime strip (#5236): a database upgrade, completed, two days ago, and load balancer patching in progress now. Without it the monitor has none; the project's four maintenance states are always there                                                                                                                                                                                                                                                                                                                                                                                                          |
| `?nav=1`         | links to every fixture monitor in the header, to move between monitors on the same, still-mounted route                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                   |
| `?billing=`      | `true` sets `BILLING_ENABLED` (handled by server.js): the page then reads the plan's limit on active monitors                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                             |
| `?monitorLimit=` | the project's limit on active monitors, as `GET /monitor/active-monitor-limit` answers it: `none` (default, no limit), `under` (499 of a plan's 500), `at` (500 of 500), `over` (2,881 of 500), `free-at` (10 of the Free plan's 10), `fail` (the request fails). Asked only with `?billing=true`                                                                                                                                                                                                                                                                                                                                                                         |
| `?plan=`         | `free` puts the project on the Free plan (with `?billing=true`): Create Monitor shows its pricing card                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                    |
| `?theme=`        | `dark` adds `html.dark`                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                   |
| `?probes=`       | the probes the Probe Status picker finds (`ProbeUtil.getAllProbes`): `custom` (default, the workspace's three probes), `self-hosted` (no custom probe, one global probe, as an installation's bundled probe), `both`                                                                                                                                                                                                                                                                                                                                                                                                                                                      |
| `?cloud=`        | `suggest`: two cloud resources answer on the subject monitor's host (a CDN on the host itself, a load balancer its CNAME points to), so `GET /monitor/cloud-resource-suggestions/:monitorId` offers them on its Linked Resources card; otherwise nothing is offered. `?fail=cloud-suggestions` fails that read, `?fail=cloud-link` refuses the link                                                                                                                                                                                                                                                                                                                       |
| `?components=`   | `chosen`: the `external-status-page` monitor watches two chosen components of its Core group (issue #5156), the Checkout API and a Payments API the page does not list, and its check counts none of the page's one other incident                                                                                                                                                                                                                                                                                                                                                                                                                                        |
| `?template=`     | the subject monitor (`?type=api`) and two more API monitors are linked to a template, Public API availability (#16490). `behind`: the template opens an incident and an alert, the subject and Orders API an alert alone, and the subject is checked every 5 minutes instead of every minute; `many`: the same, of 23,425 linked monitors, and the template has a long name; `keeps`: the template leaves each monitor what it watches; `same`: every monitor has what the template says. The template's page and the subject's Criteria and Probes & Interval pages are then the production ones                                                                         |
| `?sites=`        | `stores`: the project has network sites, a region and three of its stores, and so uses Network (#22009): Create Monitor asks the network site under More fields, and the subject monitor is at the Indianapolis store, which its Details card names (`NetworkSite.spec.ts`). Without it the project has no site and is asked for none                                                                                                                                                                                                                                                                                                                                     |

`?whoIsTold=` shapes what When this goes down answers (`GET /who-is-told/monitor/:monitorId`):
`pages` (default), `nobody`, `no-policy`, `hidden`, `rules`, `gaps`, and `own-rules` - what a
record's own rules make of it: an incident a privacy rule makes private, labelled by a label
rule and naming two owners no Created email reaches, and an alert an alert incident rule turns
into an incident after 30 minutes, shown on a status page through the monitor group Checkout
(#7212 - #7572). `POST /who-is-told/draft`, which Create Monitor's criteria ask (#7055), answers
as the default does, for the form's name, its online and offline criteria under the draft's
own criteria ids.

`?monitorTest=` shapes what Test Monitor's probe answers on Create Monitor's criteria step
(#7985, #7074): `online` (default: a 200 in 182 ms) or `offline` (a 503). The test row is
created as `MonitorTest` creates it and answers on its first read, judged by the tested
steps' criteria as the server judges it (`MonitorTestEvaluation`): the first criteria, top to
bottom, whose name says online for an answer that is up, or offline for one that is down.

When this goes down ends with the monitor's last fire drill (#9386), which it reads once its
answer is in (`GET /on-call-test-page/fire-drill/last/:monitorId`, as
`OnCallFireDrillHistoryService` answers it): by default no monitor has been drilled, so nothing
is drawn; `?fireDrill=last` gives the subject monitor the drill Ben Ito ran yesterday - its
Offline failure, a Critical incident - whose one test, Primary On-Call's, Ana Lopez acknowledged
by SMS 42 seconds after it paged. `WhenThisGoesDown.spec.ts` checks both: the read, and the
drill at the card's end with each policy's test under Show details.

`?fail=owner-add` refuses every owner the hero's Add owners list adds ("This team is
already an owner of this monitor."), as the server refuses a second row for an owner.

`?security=news` or `quiet` has `POST /security-case/resource-security` answer what Security
Events found this week about the hosts the subject monitor checks, read off its own steps
with the server's reader (`getMonitorTargetHosts`): `news` (23 events, 2 findings at High, an
open case of two naming the host, a risk of 41) or `quiet` (nothing named them). Left out, the
project uses no Security Events and the card draws nothing. Only a monitor that checks a host
(API, Website, SSL Certificate) asks, and only a role that may read security events.

`MonitorSecurityCard.spec.ts` covers that Security card in the overview's side column: no card
in a project that uses no Security Events (the monitor is asked about, by its id); a monitor's
card about the host it checks - its events opening Security Events on that host, its findings,
its open case and its risk, Open in Security Events on the host's page; a website's about its
site's host; a quiet week's one line; no card, and no read, for a heartbeat or a role that may
not read security events; a read again on Refresh; and the card whole at 1440 and 390, light
and dark, its header stacked as the column's other cards are. Its screenshots are
`monitor-security-card-*`.

`CloudLinkSuggestions.spec.ts` covers what the Linked Resources card offers with
`?type=website&cloud=suggest`: the offers inside the card, under what the monitor is linked to,
each saying why; Link resource linking one (the card lists it and stops offering it); a refused
link; a read that fails or has nothing to offer; and the dark theme.

## What the spec covers

`MonitorOverview.spec.ts`:

- **Probe checks**: the operational API monitor (headline, target, facts, pulse, the four
  stat cells and their numbers, exactly 90 bars and the 90-day figure, both columns' card
  order, the Linked Resources card's empty state and its Edit button, the probe picker, the
  status dot's colour, the Response time plot's height); Offline
  with an open incident and alert (danger tile, failure cause, Open now links, open-work rows
  with their severity, and links; the ongoing Offline row is the only one marked Currently
  Active, with its live duration); a new monitor (no-data bars before creation, "measured
  over", the creation footnote); probes off; disabled with no probe enabled; maintenance
  ("includes paused time", no probe Late, "Checks paused"); disabled (no probe Late); stale
  (Checks overdue, Overdue by, the tile is amber not emerald); degraded; every probe
  disconnected; one probe of three disconnected (not overdue, the next check from the
  probes still checking, the agreement rule over the connected probes); no probes; awaiting
  the first check; the SSL certificate expiry fact; a day bar opening its dialog with the
  incident; a flapping history.
- **Other families**: incoming request awaiting (owner: URL, copy, curl; viewer: the lock
  state and no secret anywhere in the page) and after data (Connection card); incoming email
  awaiting (owner: the address, "Copy email address", the "How to verify the address" link;
  viewer: the lock state, no secret) and after data; server awaiting and after data; Kubernetes, and Kubernetes whose evaluations stopped
  landing (overdue by the evaluation log, not the worker's stamp); network device (device
  link, no owners); manual (guide card, no Summary, no MonitorLog read).
- **Owners, added from the hero**: Add owners beside "No owners" and the + after the
  avatars open the Add owners list right there (people, then teams, owners left out); one
  click adds an owner, the hero names it and the feed reads again; `fail=owner-add` says why
  in the list; a viewer is offered neither; the list whole at 390px and in the dark theme.
- **Roles**: MonitorViewer (Open now "—", the response-time fallback, no Incident, Alert or
  Metric read), Viewer (no secret-key column in the select), ReadProjectMonitor (no
  duration, "—" tiles, hidden history and activity, no MonitorProbe, MonitorStatusTimeline,
  MonitorFeed or uptime-summary read).
- **Failures**: uptime summary then Try again, the first-load error then Refresh?,
  refresh-status, probes, incidents.
- **Scheduled maintenance on the uptime strip** (`?maintenance=1`, #5236): the blue band on
  the two days the events touched and on no other, and the legend's key for it; a day's
  tooltip and dialog naming the event, its window and state, and the dialog opening the
  event's page; `fail=maintenance` keeps the strip and says the markers are unavailable; a
  role that cannot read scheduled maintenance gets the strip without markers and asks for
  none; a monitor without maintenance has no band and no key.
- **Refresh and polling**: Refresh in place (no skeleton, refresh-status once); the 60-second
  poll with a fake clock (Monitor, LIGHT probes and timeline every poll, the uptime summary
  on the fifth); the recorded requests (tenant header, `timezone=UTC`, the probe query, the
  timeline's limit and sort, the evaluation log limit, the open-work filters); moving to
  another monitor through a header link; a hero call to action.
- **The hero's actions**: Refresh is an icon button with its tooltip ("Refresh now. This page
  also refreshes every minute.") and "Refreshed at 12:00" beside it, re-reads the page and runs
  no check; Refresh and a manual monitor's ⋯ keep to the top right, on the badges' line, at
  1440, 1280, 1024, 768, 640 and 390px (the time left out below 1280px, so at 1024px the text
  keeps at least 60% of the hero's row); the pulse sits under them from lg and after the text
  below it; the call to action ("Turn monitoring on", free and locked, and "Check probes")
  starts where the headline does at 1440, 1024, 768 and 390px. A manual monitor's ⋯ lists
  "Change status to" Degraded and Offline in their colours; picking Offline asks, records a
  status event (no `startsAt`), says "Status changed to Offline." in a status region, gives
  the focus back to the ⋯, and the hero turns Offline; Escape and Cancel change nothing; the
  keyboard alone works; a viewer finds the statuses locked with the reason;
  `fail=change-status` keeps the dialog open with the reason; the menu and dialog fit 390px;
  dark mode.
- **Monitoring Logs**: the incoming email monitor's Email column (subject over sender, "Scheduled
  check"), View Summary on an email row and on a scheduled check, the table inside the card at
  1280px and 1440px (View Summary never pushed off it), no sideways scroll at 390px, and the
  API monitor's Probe column.
- **Responsive and theme**: 390px (no sideways scroll for every type, the strip starts at
  today and its date labels scroll with the bars, facts and stat bar in one column, and the
  email address, heartbeat URL and server install commands of a monitor waiting for its first
  signal visible and inside the screen: Card hides its description below md, so they belong
  in the card's body), 768px
  (2 x 2 stat bar, one column, card titles not squeezed), 1280px (two thirds and one third),
  the Response time plot at least 150px tall at 390, 768 and 1440px, and dark mode. Every
  day bar is as many of the screen's pixels wide as the next, with the first day's date and
  "Today" at the strip's two ends, on a screen at 100%, 125% and 200% (#14992).

`ProbeStatusMonitor.spec.ts` covers the Probe Status monitor (issue #2733): its overview
every probe connected (Operational, a latest result of 2 of 2 connected, what it watches,
evaluated every minute) and with a probe disconnected (Offline, the hero naming that probe,
listed first with how long it went without a heartbeat, the incident it opened), before its
first evaluation (no empty Summary card), at 390px and in dark mode; View Summary on its
Monitoring Logs listing the probes
that evaluation found; and Create Monitor: found by searching for probe, under Other; a new
monitor starting on the project's own probes, and Create sending them with no interval; a
self-hosted install with no probe of its own starting on its global probe; on OneUptime
Cloud, nothing picked and saving saying to pick one; Monitor this probe's link watching that
probe alone, named after it; the probes step at 390px. With `?state=no-probes` the monitor
watches no probe and is never evaluated: its overview says Not set up, with Pick probes.

`AdvancedMenuSection.spec.ts`, the monitor's side menu, where only a real browser can show
it: the Advanced section starts folded on the overview with its rows hidden (visibility:
hidden, not just a zero height); the keyboard skips folded rows and walks them once Advanced
is open; it stays folded on Monitoring Logs, and stays open there once the user opened it;
and on a phone it starts folded, a tap on its header opens it without closing the menu, and
picking a page still closes the menu.

`CreateMonitor.spec.ts` covers Create Monitor in a real browser: it opens on the six common
monitor types as compact rows, two to a line on a desktop and one on a phone with nothing
wider than the screen, with no category heading or count and the whole first step (Next
included) on screen; More monitor types shows every other type under a plain heading and
moves focus to the first new one; the keyboard searches, picks with Enter or Space (one tab
stop for the rows, arrows between them), and Change then Escape keeps the type picked; a
picked type shrinks to one line and the name moves up to meet it; a link's `?monitorType=`
opens on that type; dark mode keeps the rows and summary on dark surfaces. Start to finish,
a Website monitor's default criteria are folded, hidden from sight and from the keyboard,
and stretch nothing below the form; no error shows until Next is pressed, and then right by
Next; Probes & Interval opens on Every 5 Minutes; Create Monitor sends the type, name,
interval, address and picked probe. A Manual monitor is created from its one step, with no
interval.

More monitor types folds again (issue #5364): it stays once pressed, its chevron turned up
and aria-expanded true, and a second press folds the rest away with focus kept on it and the
form back where it was; by keyboard, the rows are one tab stop and More the next, Enter opens
it (focus on the first new type), Shift+Tab is back on More and Space folds it; Change on a
type the rest holds opens them with More open, More folds them and Escape keeps the type; a
search hides More and clearing it brings More back as it was; on a phone it opens and folds
with nothing wider than the screen; dark, German and Persian (More at the line's start, its
chevron not mirrored). The monitor template form (Settings > Monitor Templates, Create, on
Monitor Defaults) does the same in its dialog, on a desktop and a phone, and Escape after
Change keeps the type without closing the dialog.

On the criteria step Host and Port share a line, their boxes level and the port a quarter of
it, and the fields are plain choices: SQL Server's **Authentication** offers
Username and password (picked) or Windows Integrated Authentication, each with its one line
under its label and the radio on the label's line, and the second takes the username and
password away and is what the create sends; a Synthetic monitor starts on Chromium at
Desktop, and with no browser picked Next says so by the button and goes nowhere; Retries on
Failure and Request Timeout say what they are in one line, and the retry rule waits in the
(i) by the title, wrapped inside the window.

Probes' title is a defined term (issue #7543): only a press on the word opens its
definition, and it stays open once the pointer moves away; a click on the empty end of the
title's row, under the arrow every title has, leaves it closed. The dropdown is still named
Probes, and so is the word. While the definition shows, the dropdown is still named Probes
alone (issue #7561): the definition is drawn by the word but after the title's row, which
names the dropdown, and Tab goes from the word to Read more and back.

The Criteria card's title is a defined term too. While its definition shows, the card's
heading still holds its title alone (issue #7594): the definition is drawn by the word but
right after the heading, and Tab goes from the word to Read more, then on to the card's
Learn more.

At the plan's limit on active monitors (`?billing=true&monitorLimit=`), a notice above the
form says which limit, how many active monitors the project has, what to do (with the plan
a click away) and what counts; past the limit it says the monitors keep running and when the
project can add again. Under the limit, with no limit, or when the limit cannot be read,
nothing is drawn, and a self-hosted install asks nothing. On the Free plan the notice comes
first, above the pricing card, on a desktop and on a phone. At the limit a Manual monitor
can still be made from the same form. The notice fits a phone and sits on a dark surface in
dark mode.

`ExternalStatusPageMonitor.spec.ts` covers the External Status Page monitor's providers on
Create Monitor (issue #5176): the Provider dropdown, named Provider, offers Auto first, then
OneUptime Status Page between incident.io and the feeds, with Auto picked, no clear button and
no "(Optional)"; the Provider's line says what Auto does; More fields holds the group filter,
whose line says which providers have groups, and every optional field there says "(Optional)"
once, small and grey after its title, with its box named by its label. At 390px the list and
More fields stay inside the screen. Start to finish, the docs' steps for showing upstream
maintenance: a OneUptime Status Page with a group, Add Criteria, External Status Page
Component Status, Equal To, Under Maintenance - the criteria named
`External Status Page Component Status is "Under Maintenance"` - and Create Monitor sending
the provider, the group, `under_maintenance` and that name. Then what a check found, on the
`external-status-page` monitor (11): its Summary card at 1280px puts the facts two to a row,
each fitting its card, and lists the Core group's components with their statuses in the
Component Status criteria's words ("Under Maintenance"), each at its row's end with the group
and what the page says under the name; at 390px each status sits under its name and nothing
leaves the screen; a page that went private says why between the check's facts and the
page's, and lists no components; Monitoring Logs' View Summary puts four facts to a row in
its wide dialog at the same 1280px; dark mode keeps the facts and the list on dark surfaces.
Issue #5156, the components a monitor watches: Components sits out in the form, not under
More fields, and the old Component Name Filter is gone. Opened, it reads a vendor's
Atlassian Statuspage (modelled with `page.route`, and answering any page as Statuspage
does) once, in the probe's order and with no cookie or referrer, and offers its components
in the page's groups, one that is not operational saying how it is; picks stay open for the
next, a typed name the page does not list is said to watch nothing, a `*` pattern's row says
what it watches, and Create Monitor sends the chosen names. A page the browser cannot reach
says why, with Try again inside a phone's screen, and is read again. With
`?components=chosen` the Summary says `Core › 2 chosen components`, that one more incident
on the page was not counted, and that the Payments API is not on the page - at 1280px, at
390px and in the dark.

`MonitorTemplate.spec.ts` covers a monitor that does not have what its template says (issue
#16490), with `?template=`. The template's page names the monitors that differ above its criteria
and above its interval, five at most and the rest counted, and says nothing while none does. Sync to
Linked Monitors there keeps what each monitor watches unless the switch is turned off, asks nothing
about it where the template keeps it anyway, follows the change to its end, and the notice goes.
A monitor's Criteria and Probes & Interval pages say the same of that monitor, with its own sync,
and its overview's Details name the template. A person who may only read is shown why they cannot
sync. Both notices are drawn in the dark, on a phone with a long name, in German and in Persian;
the screenshots are `monitor-template-*`.

`afterEach` fails a test on an uncaught page error, on any request the fixture does not
model, and on any request the network fence had to abort.

## What the fixture records

`window.__monitorOverviewFixture` holds `getItemRequests`, `listRequests` (analytics lists
carry `analytics: true`), `countRequests`, `aggregateRequests`, `apiRequests` (with
`headers`), `updates`, `creates` (Create Monitor's create: the monitor's JSON and its misc
data, such as the probes picked; Test Monitor's test row; and a manual monitor's status
events) and `unhandled`,
plus `monitors` (id, name and secret key per type). A monitor create is answered with the
id `70000000-0000-4000-8000-000000000100`, whose page is a stub
(`data-page="created-monitor"`). A status event is recorded the way the server records one:
refused for a role that may not create one and for the status the monitor already has;
otherwise the open event ends, the new one starts now, and the monitor's current status, its
uptime segments and its feed move with it. The workspace runs its own three probes and
no global ones (`/probe/global-probes` answers an empty list), and has no on-call policies,
incident roles, team members or telemetry services.

## Run it

```
cd packages/E2E
npm install
npm run test-monitor-overview-ui
```

Playwright reuses a server already listening on port 4223 outside CI. If one from another
checkout might be running, give this run a port of its own (the config, `server.js` and the
specs' network fence all read it):
`MONITOR_OVERVIEW_FIXTURE_PORT=4720 CI=1 npm run test-monitor-overview-ui`.

Screenshots land in `output/playwright/monitor-overview-ui/`, named `*-synthetic.png`
because every record in them is fabricated.

## Poke at it by hand

```
cd packages/E2E
node MonitorOverview/Fixture/server.js --watch
```

then open
`http://127.0.0.1:4223/dashboard/10000000-0000-4000-8000-000000000001/monitors/70000000-0000-4000-8000-000000000001`
and add the query parameters above. `--watch` rebuilds the bundle when a source file
changes; refresh the browser. A browser outside Playwright shows relative times against the
real clock, not the pinned one.

## Not modelled

- Telemetry previews: no Logs, Metrics, Traces or Security Events monitor is modelled.
- Custom fields: the project defines none, so the card stays hidden.
- Linked resources: no monitor links a host, cluster, database or service, so the Linked
  Resources card shows its empty state.
- Dependencies: no monitor depends on another, so the suppression notice stays hidden.
