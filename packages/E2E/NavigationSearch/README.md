# Navigation search browser regressions

From `packages/E2E`, run `npm run test-navigation-search-ui`. Use
`-- --project=chromium` for desktop Chromium only. Dependencies and the
Playwright Chromium browser must be installed first. The fixture listens on
port 4242; set `NAVIGATION_SEARCH_PORT` to run a second checkout beside it.

`CommandPaletteSearch.spec.ts` drives the Dashboard's Search (Cmd/Ctrl+K)
on its own (`?palette=true`): the production palette, page index and
products catalog. It checks that a page is found by its menu name and opened
with Enter (API Keys under Project Settings › Advanced), that pages sharing
a name read differently and the product's name narrows them, that the words
Search knows find their page (`rota`), that Delete Project is not offered to
a user without the permission while the Danger Zone page is, that browsing
lists actions and products rather than every page and a page opened from
search comes back under Recent, that the arrow keys walk the results, and
that a breadcrumb never scrolls the page sideways on a phone. Record search
requests are answered with empty lists, except the status page search, which
answers with one status page, Acme Status, for a record's own pages (#9204):
"status page sso" offers its Single Sign-On and opens it; on its page, "sso"
and the old name "advanced settings" find its own pages first; and in Arabic
the row stays inside the panel.

The fixture builds the production `NavBarMenuModal` and Dashboard navigation
catalog with the actual English translations. It supplies a synthetic project
URL and a router, so filtering, keyboard handling, links and recent products
run without authentication, Docker or a database. It does not render the
destination pages or test API authorization.

Its locales are built as the Dashboard's own build ships them
(`createRuntimeLocalesPlugin`, as in `App/FeatureSet/Dashboard/esbuild.config.js`):
English, the fallback, in the bundle without the keys that map to
themselves, and German and Arabic each a chunk of its own that only a page
drawn in that language loads. Bundled whole, the three locales were 20 of the
bundle's 31 MB, loaded again on every page load of every test, and with the
config's tracing on (`retain-on-failure`) a test took three times as long as
without it: on a loaded machine that alone took tests past their 30-second
timeout (#7338). An English page now loads a bundle of under 4 MB, and a test
of `OnCallNavbar.spec.ts` takes about a third of the time it did, tracing on.
`LocaleChunks.spec.ts` holds that: an English page loads neither chunk from an
entry under 8 MB, a German or Arabic page (the header's too) loads its own
chunk and no other and reads in its language, and a language the fixture does
not draw reads English.

The suite covers RUM/k8s, case and surrounding whitespace, title and description
matches, clearing, empty states, keyboard/click navigation, and recent products
on desktop and mobile Chromium. Artifacts are saved under
`output/playwright/navigation-search`.

The fixture opens the menu the way the Dashboard does: every section a row
of one list, Essentials first and open, every other section folded to one
line. `ProductsMenuFolding.spec.ts` covers that in a real browser: Essentials
are a row of the same list, lined up with the others, open on every visit,
even after they were folded or where a fold of them was remembered, each
folded section is a single line that names its products, a click anywhere on
the line (not just on its name) opens it while focus stays in the search box,
the arrow keys move from the last row of Essentials to the first folded line
and Enter opens it, search finds products in folded sections, opened and
folded sections survive a reload, the section of the current page opens by
itself, and on a phone (`?navbar=true` at the Pixel 5 size) the menu toggle
lists the products the same way.

`RecentProducts.spec.ts` covers the menu's Recently visited row, which shows
six products: two full rows of three cards on a desktop, three rows of two
from 768px to 1023px (the dialog opens from 768px up, so it runs on the
desktop project only). Seven products opened one after another leave the six
before the last in the row on the last one's page; on a page low in the list
(Teams) the menu opens at the top with the row in view and the cursor on its
first card, which Enter opens; on an Essentials product's page that
product's card stays fainter than the cursor's, in the light theme and in
the dark (the spec adds the Dashboard's `Theme.css` and toggles
`html.dark`); the arrow keys move between the two rows and
on to the Essentials; a list of five remembered before the row grew still
shows and grows past five; another project's products and the Admin
Dashboard's pages remembered in between are skipped while the row still
fills; the browser keeps twenty addresses at most; and the Dashboard's own
navbar (`?navbar=true`) names the row Recently visited and opens it at the
top without a console error. The tests that check where the menu opens open
it twice first: the fixture's Tailwind runtime draws a class only once it is
on the page, as a page in use already has.

`ForeignHiddenRule.spec.ts` renders the real Dashboard navbar (`?navbar=true`)
in a page that also carries a foreign `.hidden { display: none }` rule, the
one Bootstrap 3 and HTML5 Boilerplate ship and that browser extensions and
user stylesheets inject. A customer lost the whole navigation bar to it: the
desktop row used `hidden md:flex`, and the foreign rule beat `md:flex` at
every width. The spec injects the rule four ways: `!important` and plain
(appended after Tailwind's generated `<style>`), each into an already-rendered
page and from the document's first load. It then checks that Home and
Products are visible, the products menu opens and choosing a product
navigates on desktop, and that the menu toggle opens the menu on mobile.
Before those checks, and again after navigating, each test adds two probe
elements, one with the pre-fix class and one with the fixed class (the navbar
row's own classes on desktop), and asserts that only the pre-fix probe is
hidden, so a test cannot pass because the injection silently failed. A
baseline test shows the pre-fix probe is shown when nothing is injected. The
phone layout never used the bare `hidden` class, so the mobile tests guard
against a future regression rather than reproduce the reported one. Run only
this spec with `npm run test-navigation-search-ui -- ForeignHiddenRule`.

`HeaderAtTabletWidths.spec.ts` covers the top of every Dashboard page from
768px to 1023px (#7037), on the desktop project. The fixture's
`?header=true` page (`HeaderFixture.js`) renders the production header and
navbar in a project named Acme Commerce Production, with the bell's counts
and Search's and Ask AI's toggles answered in the page
(`window.__headerFixture` counts them), production's Inter and Vazirmatn
fonts and `Theme.css`; add `lang=de` or `lang=ar` for German or Arabic and
`theme=dark` for the dark theme. Each test opens the page once and resizes
the window. At 768, 900 and 1023px the header shows Search and Help, leaves
Ask AI to Search, draws no phone menu, keeps every entry on one row inside
the window with nothing over anything else and no sideways scroll, and Help
opens to Quickstart, How OneUptime works (which opens its dialog) and the
Glossary (a new tab on `/docs/en/introduction/glossary`). Search's button
opens Search; at 1024px the desktop rail keeps its order; at 767px the
phone's menu carries Search and Help and widening to 768 hands them back to
the header. In German the project picker keeps at least 160px and no entry
of the Help menu is cut ("So funktioniert OneUptime" was, at the menu's old
16rem); in Arabic the header reads right to left and the menu opens inside
the window; in the dark the menu is drawn dark. Help's menu and the profile
menu are each named by their own button (no id twice on the page), open with
Enter, and Escape puts them away with the focus back on the button.
Screenshots are saved as `header-*.png`.

`HeaderMenusKeyboard.spec.ts` (#7237, #7963) drives Help and the profile
menu with the keyboard alone, as WAI-ARIA's menu button pattern has it, at
1280 and 390px, light and dark, and in Arabic, on the desktop project:
Enter, Space or Down on the button opens a menu on its first row (Up on
its last), Up and Down walk every row and go round, Home and End go to the
ends, Escape closes it back onto its button, Tab moves on to the next
control and Shift+Tab out of it backwards, and Enter on a page's row opens
it in a new tab with the focus back on Help. The theme's Light, Dark and
System are menu item radios that Left and Right walk the way the row is
drawn: in Arabic Light is at the right, and Left goes on to Dark, while Up
and Down keep their way. The menu opens inside the window either way. The
top bar is one landmark named "Main menu" in the reader's language, on a
phone with its menu open too. Screenshots are saved as
`header-menus-*.png`.

`HeaderBell.spec.ts` (#16253, #16262) covers whose work the notification
bell counts. `?header=true&bell=yours|others|quiet|storm` says whose the
unacknowledged incidents, alerts and episodes are (`BELL_STATES` in
`HeaderFixture.js`; without it, two incidents and three alerts nobody has
said whose they are). What waits for the reader or for nobody in particular
is a red number, what waits for others alone a dot without one, and nothing
waiting nothing at all, each also in the bell's description for a screen
reader; over 99 the bell says 99+ and its panel the whole number. The panel
puts Waiting for you above Waiting for others, which is drawn without red,
says how many have no owner, and each line opens the list of exactly what it
counted (`?view=waiting-for-you` or `?view=waiting-for-others`). Every line,
the number and the dot are checked for contrast at 1280, 768 and 390px in
English light and dark, German, Persian dark and Arabic, the panel is drawn
whole inside the window, and on the mobile project each line is at least
44px tall. Screenshots are saved as `header-bell-*.png`.

`OnDutyPill.spec.ts` (#16254) covers the pill that says the reader is on
call. `?header=true&duty=on` puts them on duty for two on-call policies
(`ON_DUTY` in `HeaderFixture.js`). At 1280, 1024, 768, 390 and 320px, in
English light and dark, German, French, Persian dark and Arabic, the pill
stands between the project's name and the bell, on the header's one row, with
nothing over anything else and no sideways scroll; it says "On duty" from
1280px up and is its icon alone in a narrower bar, with the same name for a
screen reader; its text is at least 4.5:1 and the project's name keeps its
first word, from a 390px phone up. Its tooltip counts the policies, each once,
for the pointer and the keyboard, it opens My On-Call Policies by mouse, key and
touch, and the bell has no line for it. Screenshots are saved as
`header-on-duty-*.png`.

`RecordNameInTopBar.spec.ts` (#16337) covers whose page it is, once the
page's title has scrolled away, on the desktop project. Its
`?header=true&records=true` page (`RecordPageFixture.js`, a chunk no other
page loads) is the Dashboard's frame (`MasterPage`) with an on-call
schedule's and an incident's production layouts and side menus, over enough
of a page to scroll; `pins=0..5` pins products to the bar. The bar says the
name from the pixel the title goes until it is back, whole at 1280, 1024 and
800px, over none of the bar's buttons, and neither the page nor anything in
the bar moves as it comes and goes. A table's header and the side menu stick
where they did, a card brought into view stays in sight, and a dialog is
drawn over it. A name of 100 characters is whole beside no or two pinned
products, and takes no room from five. On a phone it stands in the product's
place, whose button keeps its name and still opens the menu. Dark, German
and Persian are drawn too, another schedule's name replaces the first one's,
and a list says none. An exception, a trace and a profile have no name of
their own (#22183): their layouts say what the page inside read, in the
trail, the browser's tab and the bar. An incident's bar of buttons starts where the top bar
ends, does not repeat the name, and shows its state and severity whole at
800px. Screenshots are saved as `record-name-*.png`.

`StickyPanels.spec.ts` (#22181) scrolls every page that keeps a panel or a
strip in sight, on the desktop project. Its `?header=true&panels=true` pages
(`StickyPanelsFixture.js`, a chunk no other page loads) are the Dashboard's
frame (`DashboardFrame.js`, as `records=true` uses it too) with the
production pages in it over made-up records (`LongPage.js`): AI Insights with
two ticked, another person's on-call set-up, a status page's resources and
its branding, a task of Code, a form's builder and a trace. Far down, each
panel is whole: right under the top bar, and its foot inside the window, also
in a short one; and the page ends where its content does. On a phone the strip
that says whose on-call set-up is edited goes with the page. On the incident's
page of `records=true` the side menu and a
table's header make room for the slim bar of buttons and have it back, and
the slim bar comes as the card with the buttons goes behind the top bar, also
once a banner has made that taller. Screenshots are saved as `sticky-*.png`.

`PaletteOnPhonesAndDesktops.spec.ts` (#7038) drives the phone menu and
Search (Cmd/Ctrl+K) in a real browser at 390px and 1280px, light and dark,
in German and Persian (right to left), on the desktop project. Its
`?header=true&palette=true` page mounts the Dashboard's Search beside the
production header and nav bar, as App.tsx does (`HeaderFixture.js`): the
Glossary (`/docs/glossary/<lang>.json`), the docs search and the project's
people (`POST /team-member/search-members`) are answered in the page,
nothing is sent, and a new tab's and Ask AI's openings are counted on
`window.__headerFixture`, as are the searches Search reports found nothing
(`SearchFoundNothing`). `?as=admin` (a Project Admin, the default) or
`?as=reader` (who reads services alone) is who is searching, `?docs=held`
holds every docs search's answer until the spec gives it
(`window.__answerHeldDocsSearches()`), and `?members=held` holds every
teammate search's answer until the spec gives it
(`window.__answerHeldMemberSearches()`). On a phone the menu has Search at
the top and Help folded at the bottom, which opens How OneUptime works; on
a laptop the header's Help does, and the keys open Search. Search finds a
Glossary term by its name in the reader's language and opens it on the
Glossary page in a new tab, offers Ask AI a question nothing answers (taken
once Search has searched for it and reported that it found nothing, while
the docs are still searched, #13528, and after typing a question over words
that already found a teammate while the new teammate and docs searches are
still held: the stale row is dropped at once so Enter asks AI instead of
opening the stale row, #13537), offers a Project Admin Create Status Page
(its list with
`?create=1`, #7035) and finds a teammate under Users with their email
(#7036), and offers someone who reads services alone neither, never asking
for the people. Every panel stays inside the window with nothing scrolling
sideways, and dark draws Search dark. Screenshots are saved as
`palette-*.png`.

`ProjectPickerSearch.spec.ts` searches the header's project list. Its
`?header=true&projects=many` page lists six more projects after Acme Commerce
Production (`MORE_PROJECTS` in `HeaderFixture.js`), two of them called "Test
Project\". A word from the middle of a name finds it ("kube" finds OneUptime
Kubernetes), its match marked with Search's yellow ground, and Enter opens the
best match; "test" lists both Test Project\ before Project test, and "acme"
finds Sample: Acme Shop after the name that starts with it. A search that finds
nothing says so inside the list, with no Create New Project, legibly in the
light theme and the dark, and on a 375px phone a long one wraps inside the list
with no sideways scroll. Screenshots are saved as `project-search-*.png`.

`ProjectProducts.spec.ts` covers products that fit the project and pins
that follow the person (issue #6814). The Dashboard's navbar asks the API
for the project's products (`/api/project-products`): the fixture's page
names its own server as the Dashboard's host, so the request stays on the
page's origin, and the server answers it with nothing hidden and nothing
pinned. The spec answers it itself with a project that hides the container
and cluster products and pins Status Pages and Incidents, records every
write and answers it as the server does. It checks that the pins sit right
of Products in their order and open their product, as the current page on
it; that a card's pin in the menu shows when the card is pointed at, pins
without opening the product and tells the server, and unpins; that with
five pinned a sixth card's pin cannot be pressed and says why; that five
pins and their names fit the bar at 1280px and are icons that still name
their product at 1024px, under the icon, to the keyboard as to the pointer;
that the hidden products are the menu's last row,
More products, with the note that Search still finds them (and the link to
choose products only for those who may), and that Search finds and opens
one; that a card names the plan a product needs and says when one is not
set up; and that a phone's menu lists the pins under Home and the hidden
products last. `?products=true` draws Project Settings > Products under
Home's card for hidden products that have data: a switch for every product
by its menu section (Users, Teams and Project Settings always shown), a
switch that hides a product at once and says Saved, Show Every Product, the
card's Show It, and no sideways scroll on a phone. Every page but the
header's takes `?lang=de`, `?lang=fr` or `?lang=ar` too: in German five pins
still fit the bar at 1280px, in French a name cut short is told whole under
its pin, in Arabic the pins sit after Products, to its left, and in the dark
theme a pin is drawn as Home is. Screenshots are saved under
`output/playwright/navigation-search/products`.

For manual inspection, run `node NavigationSearch/server.js` and open
`http://127.0.0.1:4242/dashboard/00000000-0000-4000-8000-000000000001/home`.
The server builds before listening; restart it after changing source files.
