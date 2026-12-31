# Tables fixture

An offline harness for the Dashboard's tables - `Common/UI/Components/Table`
and the `ModelTable` / `BaseModelTable` lists built on it, which every list
page in the product draws with. It bundles real Dashboard list pages and a
gallery of every kind of column with esbuild, replaces only the `ModelAPI` /
`API` data boundary and the synthetic member's permissions, and serves them
on `127.0.0.1:4319` (`MODEL_TABLES_FIXTURE_PORT` moves it). No Docker, no
database, no sign-in.

The pages:

- `/dashboard/<project>/incidents` - the Incidents list of the maintainer's
  screenshot ("Incident Number" over two lines, "No labels attached." and
  "No owners." on every row, a long Duration, the Actions column out of
  sight);
- `/dashboard/<project>/alerts` - the Alerts list of the maintainer's
  screenshot of it: four alerts raised on monitors of the oneuptime-test
  cluster and linked to the cluster too, one created by hand about a
  database, one linked to nothing, and one raised on a standalone API
  monitor with no linked resources; two were acknowledged by a member
  (`?data=long` gives one of them a long name), one by a script with an API
  key, and the rest by nobody; with `?states=certificates`, two alerts about
  certificates first, and the steps of a certificate's renewal among the
  project's alert states, for the label "certificate" alone (#13775);
- `/dashboard/<project>/alerts/settings/state` - Alerts > Settings > Alert
  State, a list put in order by dragging its rows, with the same
  `?states=certificates`;
- `/dashboard/<project>/monitors` - Monitors (status dots, labels, owners);
  with `?data=labels`, the Monitors list of issues #5187 and #5183: labels
  numbered the way that customer numbers theirs ("1.Category=Application",
  "2.SubCategory=Website", ... "10.Owner=..."), each monitor's handed over
  in a scrambled order, one longer than a column may grow, five on one
  monitor (the gallery's rows keep all their labels then, so a phone's
  card shows four and the fold of five too); with `?data=creators`, monitors
  that say who created them, in every way there is: a person, one who has
  left the project since, an API key, a workflow, an MCP client for a
  person, OneUptime itself, and one from before it was kept (#22020), and
  with `&names=long` long names for them, labels and owners beside;
- `/dashboard/<project>/status-pages` - Status Pages (a long name beside a
  column of prose);
- `/dashboard/<project>/settings/teams` - Settings > Teams (the fixture
  answers which teams share a name, `GET /shared-names/team` (#9746), as the
  server does: none);
- `/dashboard/<project>/network-devices/settings/roles` - Device Roles, a
  list put in order by dragging its rows;
- `/dashboard/<project>/tables` - the gallery: every kind of column
  (`?table=kinds`), a table with many columns and a pill that says why in
  one of them (`?table=wide`), a table drawn
  outside a card (`?table=plain`), people, each name drawn beside a
  picture and over an email (`?table=people`), and tables a page draws
  itself - a monitor's network interfaces, in a card with no ⋯
  (`?table=handbuilt`), and a web vital's routes, whose last column is
  drawn at its end over its ratings (`?table=vitals`);
- `/dashboard/<project>/runbooks` - the Runbooks list of the maintainer's
  screenshot of the gap under a card's title, in the real Runbooks layout
  (its side menu and breadcrumbs) and as wide as the Dashboard draws it;
- `/dashboard/<project>/data-observability/checks` and
  `/dashboard/<project>/data-observability/reconciliations` - Data
  Observability's Checks list (with its dbt Tests) and Reconciliations list,
  in the real Data Observability layout (its side menu and breadcrumbs):
  checks that alert when a value is unusually high or unusually low, one
  with no alert and one whose alert is open (the fixture answers the check
  health route, `DataObservabilityApi.getCheckHealth`); reconciliations in
  step, drifted, and one whose side could not run, between tables named the
  way a warehouse names them;
- `/dashboard/<project>/card-headers` - every card header shape
  (`Fixture/CardHeaders.js`): a table's toolbar header with a one-line, a
  wrapped or no description, with no controls or only a status pill; the
  default header; and the stacked header of an overview's one-third column
  (Edit, a wrapped description, a title over two lines, a pill, buttons that
  go under the title, no description, no actions).

Every list of a kind a project can require unique names for - Monitors, the
gallery's monitors, Data Observability's Reconciliations - asks which of its
records share a name after each read of its rows (`GET
/shared-names/<Table>`, #11021). The fixture answers as the server does
(`SuiteHelpers/SharedNameAnswers.js`), from the rows the list reads: none,
since every record here has its own name.

The suite (`ModelTables.spec.ts`) measures in Chromium what jsdom cannot:

- the header row is one quiet line ("Incident Number" no longer breaks);
- the Alerts list has no Monitor column: Affected Resources shows linked
  concrete resources on one line (with a `+N` popover for extras, omitting
  the triggering monitor) and falls back to the alert's monitor when no
  concrete resources are linked, each beside its icon and opening its page;
  the Monitor chip still narrows the list to a monitor's alerts (by
  `monitorId`); a phone's card has no Monitor line; the names read at WCAG
  AA in the dark theme;
- a phone's card names each resource in full, a long name running onto a
  second line beside its icon (one with nowhere to break, `?data=long`,
  breaks anyway); a row on a laptop keeps it to one line, ending in "...",
  the whole name under the pointer; a chip with a long monitor picked stays
  inside the bar on a phone, its words ending in "...";
- the Alerts and Incidents lists say who acknowledged a record (#21627), in
  a column where the table has room for one and under the state where it has
  not, the first column to give way: every other column stays where it was
  without it; the time is under the pointer; the Acknowledged By chip offers
  the project's members in the colours the rows draw them in;
- every row is 48px and its hairline, whatever it holds - text, pills,
  a label, avatars, a dash, the row's buttons, a drag grip - each part on
  the row's 24px line; a row's labels are listed one under another, as
  Affected Resources lists its resources, each label after the first adding
  its line (28px);
- a row's labels read in natural order - numbered labels first, by their
  numbers, "10." after "4." - the first three and "N more labels" for the
  rest, never "1 more"; none is cut off: a label is as wide as its name up
  to the column's 20rem, and only a longer one ends in "...", whole under
  the pointer; on a phone a long one runs onto a next line inside its pill;
  the Labels facet offers them in the same order, in both themes;
- "N more labels" is a link on a 24px line of its own under the labels (a
  row of five folded is as tall as a row of four), at WCAG AA in both
  themes; the keyboard opens and folds the list and stays on the link, its
  ring whole inside the column; a phone's card folds and opens the same
  way; German says "2 weitere Beschriftungen";
- an empty value is a quiet dash read out as "Not set", not "No labels
  attached." on every row; Yes is a tick, No the dash;
- the Duration says its two largest units, the whole of it under the
  pointer;
- a long value is cut short with an ellipsis inside its column, and shows in
  full under the pointer; a resource's name in a list keeps its icon beside
  it;
- a row's name uses the room a table that fits has: a long one runs past
  20rem to its column's end, cut short after its first line; it gives way
  down to 10rem before the table scrolls (the Status Pages list fits at
  1000px); at 900px the rows scroll and the name is back at its cap; a
  window resized back and forth settles; a person (a picture beside a name
  over an email) keeps its cap and its lines;
- a table wider than its card scrolls in its own box, its Actions column
  stuck at the card's edge and lit with its row under the pointer;
- the keyboard never leaves what it moves to under that stuck column: a pill
  that says why (the wide gallery's "Never reminds", in a column the column
  covers at 1280px) is scrolled clear of it, 12px short, its reason beside
  it, right to left too (`?lang=fa`); the row's own View, in the column,
  moves nothing;
- the header row sticks under the top bar while a long page scrolls, and
  stays put when the rows scroll sideways (it could not follow them);
- a row opens its record on a click on its own words - not on its select
  box, its ⋯ or a menu the ⋯ opens; Cmd or Ctrl opens a new tab; a link in
  it goes where the link goes; a phone's card answers a tap;
- on a phone each row is a card of names over values, nothing past the
  screen's edge;
- in the dark theme the header band, its names and a row's values read at
  WCAG AA, and the rules between rows are the theme's subtle border;
- while the first page loads, the rows keep their shape and the header its
  height;
- a drag-ordered list's grips sit on the rows' line, and the keyboard still
  moves a row: the move request a drop sends (`POST <list>/:id/move`, #9609),
  answered as the server moves the row, and the list read again in its new
  order;
- a member who may read none of a list (`?role=none`) is told so, with the
  one permission to ask for ("You need this permission: Read Incident. Ask
  a project admin for access.") - not drawn rows of nothing but a ⋯ under
  filter chips and a search box - and on a phone, in German and dark, the
  state fits the screen.

`CardHeaders.spec.ts` measures where a card's description sits under its
title ("There's a lot of gap between the title of the card and the
description of the card"): 9px under the title beside the controls (it was
20px, a button row down), 6px where there are none, clear of the controls'
foot, the controls centred on the title, every title at the card's padding
(so cards side by side line up); the controls under the title when they do
not fit beside it, the description staying 6px under the title and the
controls following it - also as the window is resized across that width; a
list that drops its description for its empty state keeping its title and
controls where they were; the search opened without moving anything; a
phone's header; and the dark theme - on the Runbooks, Incidents and Teams
lists and every shape of the gallery, at 1440, 1280, 1024, 768 and 390px.

`ColumnResize.spec.ts` sizes columns ("I'm not able to resize columns ...
Please do this for all tables."): each column's edge quiet until the pointer
is over the header row, the resize cursor and the indigo line over it; a
drag narrower and wider with every value following, the width there on the
next visit; never narrower than a header's words or a date; a double-click
fitting the widest value; the arrows, Shift, Home, End and Delete on a
focused edge, its width announced; Reset column widths in the card's ⋯ and,
in a card with none, beside the last column's name of a table a page draws
itself - shown only while the header row is pointed at or the keyboard is
in it, and before a name drawn at its column's end, which stays over its
values; a page's own table's lines in the middle of the room between two
columns' names, and none on a phone; the reset's words on one line of the
⋯ in every language of the Dashboard and the Admin Dashboard; Persian (the
edge at the column's left end, a drag left widening it), German at 1024px,
a phone's cards with nothing to size, the dark theme's faint line, a
tablet's finger (a 24px edge, a touch drag), and a list of 200 rows, where
only the edge's line follows the pointer until it is let go. Its
screenshots are `column-resize-*.png`.

`DataObservabilityLists.spec.ts` measures Data Observability's Checks and
Reconciliations lists at 1280 and 1100px beside the side menu, in English
and German (#7534, #8345): the list never scrolls sideways, nothing runs
under the sticky Run Now column (or, drawn as cards in a narrow card, every
card is inside the list's box), every Status badge, alert and difference is
whole, and a folded column is named over its value. It found the German
Checks list 11px past its card at 1100px: a folded value's name and its
first word could not break apart ("WarnungUngewöhnlich"), and every row
said "Jetzt ausführen". Its screenshots are `data-observability-*.png`.

`RecordCreator.spec.ts` shows who created each monitor, and when (#22020):
the picker offers **Created By** and **Created** switched off, and the list
asks the server for neither until they are on; each creator is named as its
record's own page names it, beside a picture where it is a person, on the
row's one line, with the day under the pointer; with long names the list
still fits its card at 1280px, and in the card a laptop leaves the Monitors,
Incidents, Alerts and Status Pages lists beside the side menu (938 to
1194px) the two columns make none of them scroll sideways, in English,
German and Japanese: without the room for a column they are one small line
under the record's name, "Created Oct 14 by Ada Lovelace", no word of it cut
off in the narrowest column; in Japanese, which has no spaces to break at,
the Monitors list's column names keep to two lines with both on; the order
puts the people first by name, then the rest a kind at a time; the filter
opens from the dialog's last row, offers the kinds over the project's
people, finds someone who has left, and is a chip that a reload keeps and
its x takes away; a phone's card, both themes at WCAG AA, German and
Persian. Its screenshots are `record-creator-*.png`.

`StatesForLabels.spec.ts` walks through alert states that are for some
labels alone (`?states=certificates`, #13775): the Alert State settings page
saying nothing of labels while every state is for every alert, and else
naming, beside each state, "Every alert" or its labels, at 1280 and 390px,
light and dark; the labels under More fields of a state of the project's own,
and no such field on a built-in one; Change State on the Alerts list offering
a certificate's alert the steps of its renewal and a full disk's none of
them; and Bulk Actions > Change State over both moving the alerts the step is
for, and saying why it left the other. Its screenshots are
`states-for-labels-*.png`.

`Fixture/Fixture.js` records every list read on
`window.__fixture.listRequests`, every count on
`window.__fixture.countRequests` (a product list counts its table once, to
explain the product under its empty table while the project has none),
every write on `window.__fixture.updates`, every row moved in its list on
`window.__fixture.moves`,
every delete on `window.__fixture.deletes`, every navigation on
`window.__fixture.navigations`, and every read of a table it does not model
on `window.__fixture.unmodelled` (the suite fails on any).

## Run it

```
cd packages/E2E
npm install
npm run test-model-tables-ui
```

Screenshots land in `output/playwright/model-tables-ui/`, named
`*-synthetic.png` because every record in them is made up.

## Poke at it by hand

```
cd packages/E2E
node ModelTables/Fixture/server.js
```

Then open
`http://127.0.0.1:4319/dashboard/10000000-0000-4000-8000-000000000001/incidents`
(or any page above), adding `?data=rich`, `?data=long`, `?data=labels`,
`?data=creators` (and `&names=long`) or `?data=empty`, `?services=1` (the first alert is linked
to a service as well as the cluster and the second to that service alone),
`?states=certificates` (alert states for one label alone, and two alerts
that have it), `?rows=<n>` (n more rows on every list), `?role=viewer`,
`?delay=<ms>` (each list read takes this long), `?fail=<table>` (`Incident`, `Monitor`, ... or
`all`), `?lang=de|ja|fa` or `?theme=dark`. `--watch` rebuilds the bundle as
the sources change.
