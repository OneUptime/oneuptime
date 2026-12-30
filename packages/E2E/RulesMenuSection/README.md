# Rules menu section fixture

An offline harness for the Rules section of two side menus, around their real
view layouts (ModelPage's header and breadcrumbs, the archived banner and the
side menu):

- a status page's menu (`packages/App/FeatureSet/Dashboard/src/Pages/StatusPages/View/SideMenu.tsx`),
  whose Rules section holds Monitor Rules, right below Resources;
- an SLO's menu (`Pages/Slo/View/SideMenu.tsx`), whose Rules section holds
  Monitor Rules, Burn Rate Rules and Error Budget Policy, right below
  Activity.

Both sections start folded ("Create a new section for rules and have monitor
rules there. The section should be collapsed by default", the maintainer). The
fixture bundles the production layouts with esbuild, replaces only the
`ModelAPI` / `API` data boundary and the signed-in user, and serves them on
`127.0.0.1:4385` (`RULES_MENU_SECTION_FIXTURE_PORT` moves it). The pages inside
the layouts are stand-ins that name the page they stand for: the suite is
about the menu beside them. The one real page is an SLO's Monitors page, for
an SLO with nothing attached (`?rules=2` gives it two enabled monitor rules).
No Docker, no database, no sign-in.

```sh
cd packages/E2E
npm run test-rules-menu-section-ui
```

What it checks, in Chromium, that jsdom cannot (the jest suites
`StatusPageRulesMenu`, `SloViewSideMenu` and `RulesMenuSections` in
packages/Common read the classes a folded section carries):

- on a status page's Overview the sections read Overview, Resources, Rules,
  Subscribers and the rest (its MCP under Advanced, with no section "AI" of
  its own); Rules is drawn folded between the resources entry and
  Subscribers, and Monitor Rules is out of sight;
- a folded Rules is out of the keyboard's way (Tab goes from its title to the
  next section's), opens from a click and from Enter or Space, and its row is
  the next stop on the way to Monitor Rules;
- the Monitor Rules page, and one rule's own page, open Rules by themselves,
  with the entry marked; Rules stays open while the pages change, and is
  folded again on a fresh visit;
- with monitor groups on (`?groups=1`) the resources entry reads Resources and
  Rules still holds Monitor Rules;
- on an SLO's Overview its Monitors are in sight under Overview (with no
  section "Configuration" of their own), and Rules, Developer and Management
  are folded, out of the keyboard's way; Rules holds Monitor Rules, then Burn
  Rate Rules, then Error Budget Policy, and Burn Rate Rules (or one monitor
  rule's page) opens it while Developer and Management stay folded;
- an SLO's Monitors page with nothing attached keeps Rules folded, and its
  empty list offers Create a monitor rule beside Add Monitors (the next Tab
  stop), which opens Monitor Rules with Rules open; while rules are enabled,
  the banner's Manage Monitor Rules link does that instead;
- on a phone, Rules opens in the menu without closing it, Monitor Rules leads
  to its page, and the menu's summary names "Rules / Monitor Rules";
- in German (`?lang=de`) the section is "Regeln" and still folds by its English
  title; in dark mode (`?theme=dark`) its heading reads against the menu.

`SideMenuIconRail.spec.ts` measures the menu collapsed to its icons (#22018):
the page beside it gains 200 of the menu's 256 pixels, and the entries that
were in sight are there as icons, in the same order; the icons stand still
while the menu narrows and opens; an entry's name and count show beside its
icon, under the pointer and on the keyboard's focus, covering no other icon, in
English and in Persian (`?lang=fa`, from right to left); a count that asks to
be looked at marks its icon, and icons, mark and hairlines can be told from the
card in the light and in the dark; in a window its icons are too tall for, the
page's own is in sight and the button that opens the menu again stays in reach;
under a finger every icon has 44 pixels; and a phone's menu keeps its names.

`SideMenuWordBreaks.spec.ts` (Chromium, Firefox and WebKit) measures where the menus'
words break: no word that fits a line of its own is broken, in French, German
and English at 1280, 1024 and 768 pixels; only a word of 14 letters or more
may be hyphenated, and it alone - a long word beside shorter ones is a span of
its own (Common's `HyphenatedWords`), so Safari, which reads no
`hyphenate-limit-chars`, keeps to it too. Firefox, which hyphenates whatever
word ends a line as Safari does, is also told to read no
`hyphenate-limit-chars` and the menu is drawn at every width from 176 to 320
pixels (`/domains` and `/custom-fields` in German: "Benutzerdefinierte
Domains", "Benutzerdefinierte Felder"). The tests of what may be hyphenated
run in WebKit too, Safari's engine: there the long words alone carry
`hyphens: auto`, with five letters either side told by WebKit's own
`-webkit-hyphenate-limit-before` and `-after`. Playwright's WebKit on Linux has
no hyphenation dictionaries, so where it breaks words is measured in Firefox
only (`npx playwright install webkit` for a local run, if you have no WebKit).

Every read the fixture does not model is recorded on
`window.__rulesMenuFixture.unhandled`, and the suite fails if any is. So does
an uncaught page error, or a request that leaves the fixture server.

Screenshots land in `output/playwright/rules-menu-section-ui/`, named
`*-synthetic.png` because every record in them is fabricated by
`Fixture/Fixture.js`.

## Poke at it by hand

```sh
cd packages/E2E
node RulesMenuSection/Fixture/server.js
```

then open
`http://127.0.0.1:4385/dashboard/10000000-0000-4000-8000-0000000000f1/status-pages/20000000-0000-4000-8000-0000000000f2`
or
`http://127.0.0.1:4385/dashboard/10000000-0000-4000-8000-0000000000f1/slos/30000000-0000-4000-8000-0000000000f3`,
with `?groups=1`, `?lang=de` or `?theme=dark` if you like.
