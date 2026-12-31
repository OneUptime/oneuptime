# Writing OneUptime docs

The docs at `/docs` are Markdown pages in
`Content/<language>/<category>/<page>.md`, rendered by the Rust server with the
components described below, inside its views. The server's code for them is in
`rust/crates/ou-frontend-host/src`: `docs.rs` and what is named `docs/...`
below are in there, everything else in this folder.

```mermaid
flowchart LR
    MD["Content/&lt;lang&gt;/&lt;category&gt;/&lt;page&gt;.md"] --> P["docs/extensions/placeholders.rs<br/>fills {{TOKENS}}"]
    P --> R["docs/extensions.rs<br/>Markdown and components, with<br/>labels in the reader's language"]
    R --> L["docs/markdown.rs<br/>anchors, and links in<br/>the reader's language"]
    L --> V["docs/views/index.html<br/>sidebar, contents, pager"]
    N["Utils/Nav.ts"] --> V
    T["Locales/&lt;lang&gt;.json"] --> V
```

## Adding a page

1. Write `Content/en/<category>/<page>.md`. The first line is the title
   (`# Title`); it is shown in the page header, so the body starts at the
   second line.
2. List it in `Utils/Nav.ts`, in the group (and so the section) a reader would
   look for it in. The page is served at `/docs/<lang>/<category>/<page>`; a
   page that is not in the nav is a 404.
3. Add the link's title to `navLinks` in every file in `Locales/` — English in
   `en.json`, translated in the others. `npm run i18n:validate` checks that
   every locale has every key.
4. Translate the page into every language in `Content/` (see
   [Translating](#translating)).
5. Run the docs tests (see [Checking your work](#checking-your-work)).

URLs never change. The dashboard, the website and search engines link to
them; when a page has to move, keep its file where it is and move its nav
entry, or add a permanent redirect (`resolve_docs_permanent_redirect` in
`docs/markdown.rs`). Headings are part of the address too: other pages and
the product link to `#anchors`, which are made from the heading text. Before
renaming a heading, search for its anchor
(`grep -rn "<category>/<page>#" packages`); `DocsLinksResolve` fails on an
English page or a literal product link that names a heading no longer there.

A category's own address (`/docs/<category>`, or `/docs/<lang>/<category>`)
is not a page, but people type it and other sites link it: it opens the
category's first page in the nav (`first_page_in_category` in `docs.rs`), so
list a category's overview first. Any other name is the docs' 404 page. Links
in the product and on the website name the page they mean, never a category's
own address: `DocsLinksResolve` fails one that does.

## Search engines

What the docs tell search engines is worked out from the pages themselves,
so a new page or a new translation needs nothing more:

- Every page in the nav is in the docs' sitemap (`/docs/sitemap.xml`, which
  the site's sitemap index lists as `/sitemap-docs.xml`), in English and in
  each language it is translated into (`generate_sitemap_xml` in `docs.rs`).
- A page names its canonical address and its translations in its `<head>`
  (`page_seo` in `docs.rs`). A page served in English under another language's
  prefix - one with no copy in that language, or a copy that is still
  English - names the English page as canonical and is left out of the
  sitemap. `docs/translations.rs` decides which copies are translations: a
  copy carrying a `TODO(i18n)` comment, or most of whose sentences are the
  English page's word for word, is still English.
- An old address without a language (`/docs/<category>/<page>`) redirects
  permanently to the English page, a category's own address
  (`/docs/<category>`) to the English copy of the category's first page,
  and the page as Markdown (`/docs/as-markdown/...`) is never indexed.

## Search

The docs' search box and the Documentation group of the product's Search
(Cmd/Ctrl+K) both ask the docs server, `/docs/search/<lang>.json?q=`
(`docs/search.rs`), as the reader types. It reads every page in the nav in
full, split at its h2 and h3 headings, from the index that Ask AI's and the MCP
server's `search_docs` and `read_docs` read too, one per language
(`docs/ai_reader.rs`), so a new page or section needs nothing more to be found.
It forgives:

- a wrong letter (one up to seven letters, two from eight; never the first
  letter): *escalaton* finds escalation;
- the start of a word as it is typed: *kube* finds Kubernetes;
- a reader's word for what the docs call otherwise: *pager* finds on-call
  (`SYNONYMS` in `docs/search_words/data.rs`, a short list per language, which
  Ask AI reads too). Every word a list names must be a word that language's
  docs use; `docs_search_suite.rs` fails one that is not.

A page's title counts most, then a section's heading, then its text, and a
phrase typed word for word lands on its section. A guide - a page written to
be followed from its first line to its last - goes above a reference page
for the same words: mark it `isGuide: true` in `Utils/Nav.ts`.

Search runs on the server, not in the browser: the whole docs as an index a
browser could search measured 1.2 to 3 MB a language (470 KB to 1.6 MB
compressed). Every installation serves its own docs, so it works on an
air-gapped server too, and the page titles embedded in each page answer
when the server cannot be reached.

The server builds a language's index the first time someone searches in
it, and keeps it while people search in that language, its text deflated
(`docs/ai_index.rs`). An index nobody has searched in for half an hour is let
go, and the next search builds it again (`DOCS_INDEX_IDLE` in
`docs/ai_reader.rs`).

The server's word lists were copied from `Utils/DocsSearchWords.ts`, which
says beside each word why it is there: a list changed in one is changed in the
other. The tests of both searches are `docs_search_suite.rs` and
`docs_ai_reader_suite.rs` in `rust/crates/ou-frontend-host/tests/integration`;
the second asks Ask AI's questions of the docs in every language.

## What a page looks like

Every page answers, in this order: what is this, why would I use it, how do I
set it up, how does it behave, and what next. Not every page needs every
part, but the order holds.

```markdown
# Website Monitor

One or two sentences: what it is and what it is for.

:::cards
- [Create the monitor](#create-a-website-monitor): Five steps in the dashboard.
- [Criteria](#criteria): Decide when the site counts as down.
:::

## How it works

A diagram when there is a flow, a lifecycle or more than two moving parts.

## Before you begin

What the reader needs first: a role, an API key, an agent, a plan.

## Create a website monitor

:::steps
### Open Monitors
...
### Pick Website
...
:::

## Reference

Tables of fields, defaults and limits.

## Troubleshooting

:::details The monitor says offline but the site is up
...
:::

## Next steps

:::cards
- [Incidents](/docs/incidents/index): What happens when it goes down.
:::
```

## Components

The components are Markdown, so a page still reads well as plain text — the
`/docs/as-markdown/...` endpoints and `llms-full.txt` serve the source as it
is written. They are implemented in `docs/extensions.rs`, with their labels in
the reader's language; `docs/markdown.rs` keeps their links in it, and
`docs/views.rs` draws the cards' icons.

A container opens with `:::name` and closes with a `:::` line. Containers
nest, and a `:::` line inside a fenced code block does not close anything. A
container that is never closed, or has a name not listed here, stays plain
text — and fails the content tests.

### Steps

A numbered procedure. Every heading inside starts a step; the heading keeps
its anchor and is listed under "On this page".

```markdown
:::steps
### Install the agent
Run the installer on the host.

### Check it reports
Open **Infrastructure → Hosts**.
:::
```

Without headings, a plain numbered list inside `:::steps` is drawn the same
way.

### Tabs

Alternatives the reader picks one of: an install method, a language, an
operating system. The choice is applied to every tab set on the page with the
same label and remembered for the next page, so use the same label for the
same thing everywhere (`Docker Compose`, `Kubernetes`, `Node.js`, `Python`,
`Linux`, `macOS`, `Windows`).

````markdown
:::tabs
@tab Docker Compose
```bash
docker compose up -d
```
@tab Kubernetes
```bash
helm install oneuptime oneuptime/oneuptime
```
:::
````

Do not put headings inside tabs: only one panel is visible, but every heading
would be listed under "On this page".

### Cards

A grid of links: section overviews and "Next steps". Each list item is a
card; its first link is the card's title and target, and the text after it
(after an optional `:` or `—`) is the description. The icon is the icon of
the sidebar group the link points into.

```markdown
:::cards
- [Status Pages](/docs/status-pages/index): Tell customers what is happening.
- [On-Call Schedules](/docs/on-call/schedules): Decide who is paged.
:::
```

### Callouts

Use GitHub's alert syntax. The marker is the same in every language, and the
label is shown in the reader's language.

```markdown
> [!NOTE]
> Useful context the reader might otherwise miss.

> [!TIP]
> A better way to do something.

> [!IMPORTANT]
> Something the reader must do for this to work.

> [!WARNING]
> Something that can go wrong, and how to avoid it.

> [!CAUTION]
> Something destructive or irreversible.
```

A callout with a title of its own is a container:

```markdown
:::warning Back up first
Upgrading migrates the database in place.
:::
```

### Collapsible sections

For troubleshooting entries, FAQs and long reference material most readers do
not need.

```markdown
:::details Why is the monitor offline when the site is up?
The probe could not resolve the host...
:::
```

### Diagrams

Fenced `mermaid` blocks are drawn with [Mermaid](https://mermaid.js.org) in
the reader's theme. Draw one when the page describes a flow, a lifecycle, an
architecture or more than two moving parts — not as decoration. A title
becomes the caption.

````markdown
```mermaid title="From a failed check to a page"
flowchart LR
    Probe -->|check fails| Monitor
    Monitor -->|criteria met| Incident
    Incident --> OnCall[On-call policy]
```
````

- The article column gives a diagram 590px at 1280px wide. A diagram is
  drawn at the size Mermaid lays it out, in the middle of the column; one
  wider is drawn smaller to fit, down to 3/4 of its size (its 16px labels
  as small as a callout's 12px label), and one wider than 786px scrolls
  sideways. Aim for 590px in every language: the final pass of the overhaul
  measured every diagram in a browser and redrew the 85 that scrolled.
- Lay out anything longer than a chain of four or five nodes top to bottom
  (`flowchart TB`). A node with many children stands them in a row in
  `TB`: put three or more side by side only when their labels are short,
  and fan out four or more left to right (`flowchart LR`), where they stack.
- Break a label with `<br/>` before it passes about 185px (26 Latin or 13
  Chinese, Japanese or Korean characters); Mermaid breaks a longer line
  again inside its node. Break a translation where its own language breaks
  a line, never inside a code span, a path or an event name, and never a
  subgraph's title, which is drawn on one line.
- A `subgraph` with no edges inside stands its nodes in one row. To set
  five of them out in two rows, give it `direction LR` and chain each row
  with invisible links: `a ~~~ b ~~~ c`, then `d ~~~ e` (Incidents
  Overview's "Five ways in").
- Quote labels that contain punctuation: `A["Probe (US East)"]`.
- Use `flowchart` for flows and architecture, `sequenceDiagram` for requests
  between systems, `stateDiagram-v2` for lifecycles.
- Keep node ids in English and translate only the labels.
- Every diagram in every language is parsed by the tests; one that does not
  parse fails them. The offline Diagrams suite (`packages/E2E`, `npm run
  test-diagrams-ui`) draws every English and German diagram in Chromium and
  fails on one that would scroll sideways; measure a translation you change
  the same way.

### Code

Always declare the language — it picks the highlighting and the label, and a
fence without one is shown as plain text. A title names the file, or says in
the page's language what the sample is ("The answer", « La réponse »):

````markdown
```yaml title="values.yaml"
oneuptime:
  host: status.example.com
```
````

### Screenshots

A picture of the real screen, drawn from the Dashboard's own pages by the
offline fixtures in every docs language (#6823). Show one where words fall
short: whether the reader is on the right screen, a map, how things are at
a glance. A list or a card whose fields a sentence can name needs none.
Never make a picture by hand: it is in one language for every reader, and
nothing says when it is out of date (#22147, `DocsScreenList` fails it).

Name the shot as the address of a Markdown image, and describe it in the
page's own words:

```markdown
### Enter the address

![The step "What should we check?", with "Start checking" ringed](screen:website-down-address)
```

The docs show the shot in the language the page is written in, or in
English where it is not drawn in that language. Put it on the first line
under a step's heading, where it answers "am I in the right place?"; every
translation keeps the same address on the same line and writes its own alt
text, never the English (`DocsScreenList` fails one that does). The shots, how
to add one and how they are kept current are in
[packages/E2E/DocsScreens/README.md](../../../E2E/DocsScreens/README.md).

## Style

- **Lead with the task.** The first paragraph says what the page helps the
  reader do. Then a diagram or the steps, then the reference.
- **Write steps as steps.** One action per step, in the order the reader
  does them, each naming the screen and the button exactly as the dashboard
  shows them, in bold: **Monitors → Create Monitor**.
- **Quote what the product writes.** A title or name the product writes
  for the reader, such as the incident a new monitor opens, goes between
  quotation marks, with the value it fills in as an italic placeholder:
  an incident called "_monitor name_ is offline". Bold is for what the
  reader clicks or picks, code for what they type.
- **Short paragraphs.** Two to four sentences. Break long explanations with
  headings, lists, tables or a diagram.
- **Tables for reference.** Fields, defaults, limits and permissions go in a
  table, not a paragraph.
- **Say what happens.** After an action, tell the reader what they should see,
  so they know it worked.
- **Link, do not repeat.** Explain a concept once, on its own page, and link
  to it.
- **End with next steps.** A `:::cards` block of two to four pages a reader
  goes to from here.
- **Be exact.** Every claim about the product — a default, a limit, a menu
  name, a permission — is checked against the code. Many pages have tests
  that read the product's own sources (`Tests/FeatureSet/Docs/`) and fail when
  the page and the product disagree.

## Translating

Every page exists in every language in `Content/` (`da`, `de`, `es`, `fa`,
`fr`, `hi`, `it`, `ja`, `ko`, `nl`, `no`, `pt`, `ru`, `sv`, `zh-CN`, `zh-TW`). A
page with no translation is served in English.

- Translate the prose, headings, table text, tab labels, card descriptions,
  callout bodies, Mermaid labels, and the caption of a diagram or a code
  sample. Do it in the same change as the English: `npm run i18n:validate`
  names each sentence, label and caption that is still English. A few stay so,
  because the server, the Dashboard or another product says them in English;
  `STAYS_ENGLISH` in `Scripts/I18n/DocsEnglish.js` lists them with the reason.
- Keep as written: code, commands, file names, URLs, environment variables,
  API fields, `{{PLACEHOLDERS}}`, the callout markers (`[!NOTE]`), component
  names (`:::steps`, `@tab`) and Mermaid node ids and keywords.
- Give each line the facts of the English line in its place: the same numbers,
  the same code, the same products (OpenStack, BigQuery) and as many names in
  bold. Write a number as the language does: `۳۰`, `10.000`, `1万`, `18:00`
  for 6 PM, and up to twelve also in words.
- Name dashboard screens and buttons exactly as the dashboard shows them in
  that language — the strings are in
  `../Dashboard/src/Locales/<language>.json`. Several tests check this.
- Quote a title or name the product writes for the reader — the incidents,
  alerts and criteria a new monitor starts with — as that language's
  dashboard writes it (the locale's value of the English text), between the
  language's own quotation marks: „_Monitorname_ ist offline“,
  « _nom du moniteur_ est hors ligne », 「_モニター名_ がオフラインです」. Not
  in bold, which is for what the reader clicks or picks, and not as code,
  which a translation keeps in English. The monitor's name, which the
  dashboard fills in, is the English page's italic placeholder in the
  reader's words; a variable the title keeps until the incident is created
  stays as the Incident Title field shows it:
  "Sonde afbrudt: {{disconnectedProbeNames}}". `MonitorDefaultCriteriaDocs`
  checks the titles on English pages only.
- In-page links (`#anchor`) point at the translated heading: anchors are made
  from the heading text, so a translated heading has a translated anchor.
  Copy the English links as they are, then let
  `npm run docs:localize-anchors -- --apply --lang <code> --page <category/page>`
  point them at the translated headings. It pairs each English heading with
  the one in the same place in the translation, so it only maps a page whose
  translation keeps the English page's shape (the same headings at the same
  levels, with the same code samples under them); a link into a page whose
  translation is out of date is reported and left alone until that page is
  translated again. Without `--apply` it only reports.
- Links to other pages stay `/docs/<category>/<page>`; the reader is kept in
  their language automatically.
- Persian (`fa`) is written right to left; code stays left to right on its
  own, and so does the layout of a diagram. The words in a diagram read the
  page's way: on a Persian page every line of a label, a sequence diagram's
  messages and notes, and the caption read right to left, whatever word
  they start with, so a Persian line may open with a Latin word
  ("OneUptime حساب"). A line with no Persian in it, such as a path or a
  status (`200 OK`), must start with a letter and end with a letter or a
  digit (`HTTP 200 OK`, `config.toml (~/.codex)`): a line laid out right to
  left draws a number or punctuation that starts or ends it on its other
  side.
- A browser never turns "→" round, so on a Persian page it points each step
  of a path back at the one before. Write "←" beside a step in Persian words
  (**تنظیمات پروژه ← پیشرفته**, `RunbookAgent` ← `Runner`), and keep "→"
  between two steps left in Latin letters, which are drawn from the left
  (**AWS Console → App Runner**). A page in any other language writes "←"
  only as the left arrow key's name. `PathArrowsInRightToLeftSentences`
  draws every page as the docs do and checks each arrow.

## Checking your work

Prettier leaves docs pages alone (`.prettierignore`), because its Markdown
breaks callouts, containers and code samples, so do not format a page with it.

```bash
# Every docs test: content, translations, diagrams, rendering and the views.
cd packages/App && npx jest Tests/FeatureSet/Docs

# Links to a heading, on the same page or another, in every language.
npm run docs:check-anchors

# Anchors in translations that still name English headings (add -- --apply).
npm run docs:localize-anchors

# Every locale file has every key.
npm run i18n:validate
```

### The content rules

Every page, in every language, keeps these rules. `npm run i18n:validate`
checks the nav, the titles, the components, and that a translation is in its
own language and keeps its English page's shape and the facts of each line;
`DocsLinksResolve` checks the links of the English pages, and
`npm run docs:check-anchors` the headings that the links of every page name, on
that page or another.

- the nav and the files agree, and each page has one title, on its first
  line;
- components are written so the renderer draws them, and nothing is left on
  the page as raw `:::`, `@tab` or `[!NOTE]`;
- links land on a page in the nav and on a heading it has (never the title on
  line 1, which has no anchor), images and files under `/docs/static/` exist,
  a screenshot names a shot with its English picture and is described in
  the page's own language, no link is relative, and no two headings of a
  page share an anchor;
- an address the reader fills in (`https://oneuptime.com/heartbeat/YOUR_KEY`,
  `/dashboards/<id>/view`) is written as code, between backticks: as a link,
  or as text, search engines follow it to a page that does not exist;
- code samples are closed, and in English they name their language; English
  headings never skip a level, and Getting Started links into every nav group;
- every English page is translated, and each translation keeps its English
  page's shape: the same heading levels, code languages, components (with
  their tabs and steps), callouts, `{{PLACEHOLDERS}}`, linked pages and
  images;
- a translation has no sentence, diagram label or caption in English, unless
  `STAYS_ENGLISH` (`Scripts/I18n/DocsEnglish.js`) says why it stays;
- each translated line gives the numbers, the code and the products of its
  English line, and as many names in bold. The check
  (`Scripts/I18n/DocsFacts.js`) names the line and what differs: look in the
  code which of the two is true, since the English line can be the wrong one.

So a change to an English page's shape (a section, a code sample, a
component, a link to another page) or to a fact on it (a number, a setting, a
product) is made in its translations in the same change.

### Tests of a page's facts

Some pages have a test that holds what they say, in every language, to the
product, such as `Tests/FeatureSet/Docs/StatusPageMenuPathsDocs.test.ts`. A new
one imports its checks from
`Tests/FeatureSet/Docs/DocsTranslationChecks.ts` (`strayMarkers`, `prose`,
`boldSpans`, `tableShape` and the rest) instead of copying them, and reads a
rendered page's text with `stripHtmlTags` from
`Tests/FeatureSet/Docs/DocsHtmlText.ts`, never with a tag-stripping regular
expression of its own: one pass of `/<[^>]*>/g` is what code scanning
reports as incomplete sanitization. `DocsTagStripGuard` fails on a copy.

Code scanning reads the tests as closely as the product, so the rest of a
test's patterns go through the shared checks too:

- A regular expression built from text escapes the text with
  `escapeRegExp`, which escapes every character a pattern reads as syntax.
  Escaping only some of them (`label.replace(/\./g, "\\.")`) leaves a
  backslash in the text free to change the pattern. Text written into the
  Markdown escaped, like `\<!here\>`, is written out in the test as it is on
  the page.
- A diagram that fills the 590px docs column is held to its label lines'
  widths with `diagramLabelLines` and `labelLineWidth`, which counts a
  Chinese, Japanese or Korean character twice by naming the scripts
  (`\p{Script=Han}` with the `u` flag) rather than by ranges of characters.
- A range past ASCII names a script, or is written with escapes
  (`\u{3000}-\u{303F}`): the ranges typed as characters crossed blocks of
  other scripts, and editors normalize some characters into others. No two
  ranges of a class may share a character.
- A link is checked by its parsed address (`new URL(link).origin`), never by
  looking for the URL in the text.

`DocsCodeScanningGuard` fails on a suite that breaks one of these, and says
what to write instead.
