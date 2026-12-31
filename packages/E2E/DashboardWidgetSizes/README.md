# Dashboard widget sizes and row height

Run `npm run test-dashboard-widget-sizes-ui` from `packages/E2E` after installing its,
`Common`'s, `App`'s and the Dashboard's dependencies and Playwright Chromium.

This suite covers how small a dashboard's widgets can be made and how tall its rows are
(issue #22008), on both of a dashboard's surfaces:

- the dashboard inside OneUptime: the real view layout (`Pages/Dashboards/View/Layout`)
  around the real Dashboard page, with only `ModelAPI`, `AnalyticsModelAPI` and `API`
  answered from fixture data (`Fixture/AppFixture.js`);
- the public dashboard: its own `views/index.ejs` and its own app, with only the public
  dashboard API answered (`Fixture/PublicFixture.js`).

Both are bundled with the app's esbuild config by `Fixture/server.js`. It needs no
database or running OneUptime services. The fixture listens only on `127.0.0.1:4408`
(`DASHBOARD_WIDGET_SIZES_FIXTURE_PORT` moves it).

`Fixture/Boards.js` has four boards. `?board=minimum` is one widget of each kind at the
smallest it can be made (`Common/Types/Dashboard/DashboardWidgetMinimumSize`);
`?board=narrow` is the same widgets as narrow, but four rows tall; `?board=saved` is a
dashboard saved when 6 by 3 was the smallest; `?board=rows` is one of the usual sizes.
`?titles=long` gives every widget a long title and the charts long series names,
`?data=empty` answers every widget with nothing, `?data=setup` leaves each as it is added,
`?data=removed` has those that can follow a variable follow one the board no longer has, and
`?rows=compact` saves the board with compact rows. `?figure=54.9` has every metric read
that number, and `?variables=1` gives the board that many variables. `?theme=dark`,
`?lang=de` and `?lang=fa` set the theme and the Dashboard's words, and `?view=full-screen`
is the product's own. A save is kept for the tab, so a reload opens what was saved.

Chromium at 1280px, and at a phone's 390px where it says so, covers:

- every widget at its smallest, with nothing it says cut off: no words and no control past
  the edge of the box they are in, unless they end in "..." or are a scroll away. With
  short and long names, with data, with none, and before it is set up (on the phone too);
  with its dashboard variable removed, which sends only who edits the board to its settings;
  while editing; in German, in Persian and in the dark theme; on the public dashboard,
  Light and Dark; and as narrow, but four rows tall;
- a list's two rows at least, and a chart's plot 40px high at least;
- while editing, the place a widget is dragged by free of buttons, however narrow it is;
- a chart saved with 6 by 3 as its smallest dragged down to 3 by 2, and saved so;
- Row height at 1920px: Standard's rows as tall as its columns are wide, as they always
  were; Compact's as short as a laptop's, with the arrangement unchanged, while viewing, in
  full screen, while editing and on the public dashboard. It is picked in the row of
  defaults, drawn at once, saved, and gone from the config once Standard is picked again.
  On a laptop's board and on a phone the two are the same;
- the number of a value widget one column wide, whole in windows from 1024px to 1280px,
  long numbers written with fewer figures (issue #22194);
- the toolbar while a dashboard is edited: two lines from 1024px, with a variable too, and
  one at 1920px; its words on one line each on a phone; and a double click on Edit, which
  leaves the dashboard being edited (issue #22194).

Screenshots are under `output/playwright/dashboard-widget-sizes-ui`.

This checks real browser rendering; the API, the database and the deployed app's routing
are outside this fixture.
