# Dashboard table thresholds

Run `npm run test-dashboard-table-thresholds-ui` from `packages/E2E` after installing its,
`Common`'s, `App`'s and the Dashboard's dependencies and Playwright Chromium.

This suite covers a dashboard's metric tables colored by thresholds (issue #5231), numbers
said in words and colors (issues #16498 and #22006), and why a PromQL query comes back
empty (issue #22007), on both of a dashboard's surfaces:

- the dashboard inside OneUptime: the real view layout (`Pages/Dashboards/View/Layout`)
  around the real Dashboard page, with only `ModelAPI`, `AnalyticsModelAPI` and `API`
  answered from fixture data (`Fixture/AppFixture.js`);
- the public dashboard: its own `views/index.ejs` and its own app, with only the public
  dashboard API answered (`Fixture/PublicFixture.js`).

The first also draws the Metrics page's PromQL tab (`Pages/Metrics/PromQL`), at
`/dashboard/<project>/metrics/promql`. Both are bundled with the app's esbuild config by
`Fixture/server.js`. It needs no database or running OneUptime services. The fixture
listens only on `127.0.0.1:4452`.

## Tables colored by thresholds (`DashboardTableThresholds.spec.ts`)

The dashboard (`Fixture/Boards.js`, Past 1 Hour) has the tables the customer described,
CPU, memory and disk per host: **Host saturation** (Colored text) and **Fleet at a
glance** (Colored background), grouped by `host.name`, with CPU and Memory in use sent as
fractions of 1 and colored at 80 and 90, Free disk (a percent) where lower is worse at 20
and 10, and Load with no thresholds; and **CPU over time**, one row a bucket. Every metric
read is answered as OneUptime's metrics API answers it, newest bucket first, and each
host's older buckets with a lower reading, so a table that reduced the wrong way would
draw the wrong colors. The fixture's readings are on the page's record, and the suite
works out every cell from them with the same rules the widget uses
(`Common/Utils/Dashboard/TableThresholds`). A save is kept for the tab, so a reload opens
what was saved. `?theme=dark`, `?lang=de`, `?lang=fa` and `?lang=ar` set the
theme and the Dashboard's words.

Desktop (1280px) Chromium covers: every cell of both host tables colored as the rules read
the number on screen (a fraction shown and compared as a percent, 79.96% at one decimal
reading 80.0% and a warning, a missing reading a dash); a warning amber with a triangle and
a critical value red and bold with a circle, each saying the threshold it reached, the
shape before the number; Colored background filling the cell; the table over time; every
value at 4.5:1 in the light and the dark theme; German; Persian, laid out right to left;
and the settings - a column's thresholds and the table's Threshold colors (choice rows,
each with a picture of a warning and a critical cell) drawn in the Live Preview as they
change and kept by Save Changes and a reload, Lower is worse on a percent column still at
80 and 90 starting it at 20 and 10, the levels under the fields lined up with them, a
column with no thresholds asking for a value, the card in the dark theme and German, and
the card in a window 390px wide, its fields stacked. Phone (Pixel 5, 390px) Chromium runs
the board, its widgets one under another, each the screen's width: a dashboard is edited
on a laptop. Both run a table's title keeping its line, the row search beside it at 1280
and under it on the phone, and the public dashboard, Light and Dark. Both also run
**Errors by service** (four grid columns wide, grouped by `service.name`), whose one
long service name gives way to its Errors column (#7524): the name cut at its own end on
one line, the number inside the widget with nothing to swipe sideways, in English and in
Arabic, where the English name reads left to right; at 1280 every short host name is
still drawn whole.

## Numbers said in words and colors (`DashboardValueMappings.spec.ts`)

A second dashboard, **Firewall ports** (`Fixture/PortsBoard.js`), has the widgets two
customers described: an interface's utilisation green, yellow or orange by its range, DOWN
in red at 101 and UNKNOWN when nothing comes in, in Value widgets and in a column of
either kind of table; a Value widget and two charts that follow a monitor; and three Data
Source tables, one with settings for its columns, one saved before columns had any, and
one added now. `?monitor=up`, `down` or `unread` sets the monitor the page opens with, and
`setMonitor()` on the page's record changes it, for a widget that goes back by itself at
its next refresh. `?names=long` gives one device a name past the room any column has. The
public answers are the server's: the page is told that a widget follows a monitor
(`"followed"`), never which, and gets the status's name and color alone; a hidden column
is not in its rows.

Both projects cover: the same words and colors in the Value widgets and both tables, each
inside its widget and at 4.5:1 in the light and the dark theme; the monitor's status
before the number and beside a chart's title while it is down, its recovery, a read that
fails, and a German board; a Data Source table's names, order, decimals and hidden
columns, one of them still its sort; its words whole and unbroken in a table that scrolls,
cut only past 16rem, and in a column someone made wider or narrower; the public dashboard,
its server asked again for a new sort, and nothing of a hidden column in what it sends.
Desktop also covers the settings: columns hidden, named, moved and mapped, never all
hidden; rules added, taken out and dragged into another order with a mouse, the first that
fits in force, in a value's settings and in a column's card, whose own order stays; a
monitor picked; all of it drawn in the Live Preview as it changes, kept by Save Changes
and a reload, and laid out in a window 390px wide.

## Why a query comes back empty (`DashboardEmptyQueries.spec.ts`)

A third dashboard, **Checkout** (`Fixture/EmptyQueriesBoard.js`), has seven widgets whose
PromQL query over the project's metrics finds nothing, each for a reason of its own: a name
typed wrong, with and without names like it, a label the metric does not have, no data in
the time range, a range too short for `rate()`, a label value nothing has, and a percentile
without its buckets; and three that nothing is asked about: one with a result, one with
words of its own for no data, and one on an outside system. The reasons are answered in the
shape the server's tests hold them to
(`rust/crates/ou-analytics-api/tests/fixtures/empty_promql_reasons.json`). The page's
record has every query a widget sent (`asked`) and every one whose empty result was asked
about (`explained`). The public page's fixture answers no such question: a page that asked
would fail the suite.

Both projects cover: each reason whole inside its widget, at 4.5:1 in the light and the
dark theme, asked for once and not again by a refresh; German and Persian boards; the
PromQL tab, whose suggested metrics are buttons that put the name into the query and run
it, 44px tall under a finger; and the public dashboard, which says that there is no data
and nothing else. Desktop also covers a widget's settings: the reason under the query, a
suggested metric put into it, its number in the Live Preview at once, and the query kept by
Save Changes and a reload.

Screenshots of the three specs are under `output/playwright/dashboard-table-thresholds-ui`.

This checks real browser rendering and the widgets' handling of what they read; the API,
the database and the deployed app's routing are outside this fixture. What the server
sends a public dashboard is held by its own tests
(`rust/crates/ou-domain-platform/tests/integration/public_dashboard_lists_pg.rs` and
`data_source_answers.rs`).
