# Public dashboard theme

Run `npm run test-public-dashboard-theme-ui` from `packages/E2E` after installing its,
`Common`'s, `App`'s and the Dashboard's dependencies and Playwright Chromium.

This suite serves the real public dashboard: its own `views/index.ejs`, rendered with
the theme head the page servers hand it (`getDashboardThemeHead`), and its own app
(`src/Index.tsx`), with only the public dashboard API answered from fixture data
(`Fixture/MockApi.js`, `Fixture/Data.js`), and the logos, which the app draws from
their own routes (#12479), served from `Fixture/logo.svg` and `Fixture/logo-dark.svg`.
It needs no database or running OneUptime services. The fixture listens only on
`127.0.0.1:4351`.

Which dashboard a page shows is its id (`Fixture/Scenarios.js`): one Light, one Dark,
one System, one made before the setting, one of each theme behind a password (`open
sesame`), one the IP allowlist refuses and one whose link answers nobody. The query
string sets the rest: `board` (the widgets: `kubernetes`, `host`, `slo`, `network`,
`lists`, `containers`, `infrastructure`, `other`, or `typed`, whose typed titles, texts
and units are words of the Dashboard's too), `data=empty` (every widget's empty
state), `variables=1` (the toolbar's variable pickers), `darkLogo=1` (a logo for the
dark theme, `Fixture/logo-dark.svg`, beside the logo) and `seoTheme` (the theme the
HTML is sent in when its server could not read the dashboard's, `none` for no theme).
The server's `/hold` and `/release` hold Tailwind and the app's bundle back, so a test
can look at the page as the browser has it before anything but the template runs.

Desktop (1280px) and phone (Pixel 5, 390px) Chromium cover each theme as a visitor
first sees it, the theme applied before the first paint (the link's `?theme=` and the
visitor's kept pick included), a System dashboard following the device live, the
visitor's Light / Dark / Auto menu (each choice's icon, the tick on the one in use, what
Auto says it gives) and what their browser keeps of it, a link's own
theme through the password prompt and back, the password prompt in the dashboard's
theme, Access Denied and not found following the visitor, and the dark theme on every
widget kind: no light box but the logo's backdrop, every text at 4.5:1 (3:1 when
large), the HTML widget transparent on the dark card, the empty states, and the
toolbar's menus and time range picker, and a dashboard's logo for the dark theme drawn
instead of the logo while the page is dark, with no backdrop, following a System
dashboard's device. Screenshots of every board in both themes, of the prompt and of the
error pages are under `output/playwright/public-dashboard-theme-ui`.

On a phone the page is the screen's width: the dashboard's name has the header's row,
the toolbar sits under it, and nothing scrolls sideways - the board shows its widgets
one under another, each the screen's width, in the order its grid is read, and a chart
tall enough for its plot - but a log, trace or security widget, which a public dashboard
cannot draw and says so in its place, only two rows, its words in the middle of them.
At a tablet's 768px the widgets keep the grid's arrangement
in the screen's width. The spec's `press` explains how it reaches a control the visitor
scrolls to.

`PublicDashboardSignIn.spec.ts` covers a dashboard shared with Only people who sign in
(#10250): `signIn`, `signInDark` and `signInSsoOnly` in `Fixture/Scenarios.js`, whose one
private user is `PRIVATE_USER` and whose single sign-on is `SIGN_IN_PROVIDERS`. On a
desktop and a phone, the link opens on Sign In and asks for nothing of the dashboard; a
wrong password, and an address nobody invited, get the server's one sentence; signing in
opens the dashboard with Sign Out in its toolbar, and Sign Out closes it again; Forgot
password answers every address the same; with Require SSO to Sign In only the providers
are offered, each starting on OneUptime's own address; and the pages take the dashboard's
theme and fit a phone. `Fixture/MockApi.js` answers the sign-in routes
(`/private-user/<route>/<dashboard>`) and refuses the dashboard's own routes until
someone has signed in, as the server does.

`PublicDashboardLanguage.spec.ts` covers the visitor's language (#22102). The page here is
built as its production build is, with the one small file of the widgets' words in each
language (`SuiteHelpers/FixtureLocalesBuild.js`). On a desktop and a phone, a German
browser reads the board in German from its first frame and loads that one file, an English
one loads none, and nobody does before a dashboard's password; a language picked in the
toolbar changes the page and the board in one frame, reads nothing from the server again
and is remembered; what the board's owner typed reads as typed; a file that does not
arrive leaves the widgets in English; and a Persian board reads right to left, in Persian
figures.

This checks real browser rendering, the app's theme and its languages; the API, the
database and the deployed app's routing are outside this fixture.
