# Public status page theme

Run `npm run test-status-page-theme-ui` from `packages/E2E` after installing its and
`Common`'s dependencies and Playwright Chromium.

This suite serves the real public status page: its own `views/index.ejs`, rendered
with the theme head the page servers hand it (`getStatusPageThemeHead`), and its own
app (`src/Index.tsx`), with only the status page API answered from fixture data
(`Fixture/MockApi.js`, `Fixture/Data.js`). It needs no database or running OneUptime
services. The fixture listens only on `127.0.0.1:4341`, or on the port in
`STATUS_PAGE_THEME_FIXTURE_PORT` for a second copy running at the same time.

The page answers at its OneUptime address, `/status-page/<id>` (the Dashboard's
preview), where most tests open it, and at `/`, as if the fixture's host were its
custom domain. The query string sets the page: `theme` (`Light`, `Dark` or
`System`), `seoTheme` (the theme the HTML is sent in when it differs from the page's
own, `none` for a failed lookup), `private=1` (a page only signed-in readers see),
`sso=1`, `darkLogo=1` (a page with a logo made for the dark theme too,
`Fixture/logo-dark.svg`), `grid=wide` (the grid group by six regions rather than
three), `notMonitored=1` (resources nothing checks, drawn as Not monitored: a group of
their own, "Legacy", and the grid's API cell in Asia Pacific), `logo=none` (a page with
no logo, named in its header), `allOperational=1` (every resource operational and no
incident, maintenance event or announcement under way: the page most visitors see),
`reports=1` (a page that emails an uptime report every month; `reports=off`, one that
starts new subscribers without it), `choices=1` (its subscribers pick their resources
and event types), `serviceHours=1` (its uptime is measured during a shop's service hours,
`Fixture/ServiceHours.js`: Monday to Saturday from 08:00 to 20:00 in Detroit, closed on
Labor Day) and
`lang` (the page's default language: its HTML is sent
in it, with the `<html lang dir>` the page servers write, and the app shows it to a
visitor who never chose another - `lang=ar` is an Arabic page, right to left). The server's `/hold` and `/release` hold Tailwind and the
app's bundle back, so a test can look at the page as the browser has it before
anything but the template runs.

Desktop and mobile Chromium cover each theme as a visitor first sees it, the theme
applied before the first paint, a System page following the device live, the
visitor's switch in the footer and what their browser remembers of it, and the dark
theme on every surface: no light box on the overview, the incident list and an
incident, an announcement, the maintenance list and an event, the subscribe form,
the private sign-in page, its SSO page (whose one provider the fixture's server
lists over HTTP, as the page's ModelList reads it) and the not-found page; the SSO
page's way back to the password form, lined up under its providers, and its SAML and
OpenID Connect providers as one evenly spaced list, each chosen from the keyboard; status
text at 4.5:1 against every layer behind it, blended down to the first opaque one, a ground
Chrome reports as `color(srgb ...)` (a grid cell's pill) included, and Not monitored at 4.5:1 in
a row, a group's rollup and a grid cell; the very dark
red of a long outage's bar with an edge; the logo on a light backdrop whenever a Dark
page or one that follows the device is dark, and the logo made for the dark theme
drawn instead, on nothing, where the page has one; no switch on a Light or Dark page
on its own domain, and on the Dashboard's preview a switch on every page, whose pick
lasts for the visit and is kept nowhere; the overall status banner's words in white
on the status colour, in both themes; and the footer's language and theme controls
centred on a phone, around a switch a thumb can hit. Screenshots of every surface are
under `output/playwright/status-page-theme-ui`.

`StatusPageInArabic.spec.ts` opens the page with `lang=ar`: its HTML is Arabic and
right to left before anything but the template has run, Tailwind's reading-direction
config (`tailwind-reading-direction.js`, which the fixture serves where `index.ejs` asks
for it, as it does Vazirmatn) turns a left margin into the start of the line, a
laptop's tabs run from the right, its words are the status page's Arabic in
Vazirmatn, its dates are Arabic with Latin digits, and nothing scrolls sideways,
light or dark.

`StatusPageResourceGrid.spec.ts` opens the page's grid group, Regions (Service: API and
Dashboard, by Region: US, EU and Asia Pacific, with nothing in the Dashboard's EU cell),
at 390, 768 and 1280 pixels in English, Arabic and Persian (Chromium only; each test
sets its own window). Its matrix needs 580 pixels: at 390 it is a stack, each row a
section headed by its value and each cell a tile with its column's name at the start
and its status at the end, one to a line; at 768 and 1280 it is the matrix, with its
column headings. The empty EU cell's dash is hidden from a screen reader, which hears that
the cell has no resources, in the page's language, after the tile's column in the stack and
under its column's heading in the matrix (#7431). With `grid=wide` the group has six regions (US East, US West, EU,
Asia Pacific, South America and Africa, with nothing in the Dashboard's EU cell): 1,000
pixels of matrix, which no laptop fits, so it is a stack there too, its tiles side by
side - three to a line at 1280, two at 768 - each ruled off from the one before it.
Nothing scrolls sideways. With its columns widened past its box, the matrix scrolls in
its card and each row's value stays whole at the start of the line, on a solid ground,
ruled off on its cells' side, left to right and right to left. The dark theme draws it
with nothing white. Its screenshots are `grid-*.png`.

`StatusPageDayBars.spec.ts` reads the 90-day strips off the painted page, pixel by pixel,
in a Chromium started at the screen's own scale (90% to 300%; Playwright's
`deviceScaleFactor` rounds to CSS pixels, as no real screen does) while its window goes
from 1280 pixels wide to 390: every bar and every gap is the same whole number of the
screen's pixels, with none blurred, the names over the bars and the dates under them
start and end with them, and what is left over is shared by both ends (#14992). The
strip is laid out once, from its first frame, and again when the page is zoomed; each
bar still answers the pointer, a tap and the arrow keys; it runs left to right on a
Persian page; and a browser without CSS `round()` draws a row that fills its card.

`StatusPageName.spec.ts` opens the page with `logo=none`, as a page made by Create
Status Page or the guided setup is: its header names it where the logo would be, a
link to its Overview beside the header's links, at 390 and 1280 pixels, light and
dark, in English and Arabic, and the browser tab is named after the page on every page
of it, never OneUptime (#7467). Its screenshots are `name-*.png`.

`StatusPageReportChoice.spec.ts` opens Subscribe by Email, and Update Subscription as a
subscriber's emails link to it, on a page that emails a report every month (`reports=1`),
in English, German and Persian, light and dark, at 390 and 1280 pixels: the report is a
checkbox in sight, not in the folded Preferences, whose description says how often one is
sent, when the next one is and what it covers. A new subscriber who leaves it out still
subscribes to everything else; on a page that starts new subscribers without it
(`reports=off`) it is off until they turn it on, here from the keyboard; a subscriber
stops the report alone; and a page that sends none offers none (#12474). Its screenshots
are `report-*.png`.

`StatusPageServiceHours.spec.ts` opens the page with `serviceHours=1`, in English, German
and Persian, light and dark, at 390 and 1280 pixels: one line over the resources says
which hours the uptime is of. Sundays and Labor Day are drawn closed, unlike a good day, a
bad one or one without data; a closed day says so in its name, in its tooltip and in its
dialog; three hours down on a Sunday cost nothing, and three on a Monday are three of its
twelve. A visitor in Auckland sees the shop's days, not their own, and a page without
service hours has no such line and closes no day (#1599). Its screenshots are
`service-hours-*.png`.

This checks real browser rendering and the app's theme handling; the API, the
database and the deployed app's routing are outside this fixture.
