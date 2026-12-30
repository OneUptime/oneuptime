# Dashboard translations

The Dashboard is translated into 17 languages: `de fr es it pt nl da no sv ru ja ko zh-CN zh-TW hi fa ar`.
Arabic (`ar`) is the newest. Its glossary and its choices for plurals,
digits, punctuation and direction are in [ARABIC.md](./ARABIC.md).
This file explains how a string gets from the source code to the screen in the
reader's language, how to route new strings through translation, how to fill in
a language, and the rules the guard test enforces.

## How it works

- **The key is the English text.** `en.json` maps `"No monitors yet."` to
  itself; `de.json` maps it to `"Noch keine Monitore."`. A handful of older keys
  are nested (`navbar.items.formsTitle`, `commandPalette.actions.logOut`) and
  are read with `t("navbar.items.formsTitle")`.
- **English is the fallback.** A key that is missing, or whose value is still
  the English text, shows English. StatusPage, Accounts and AdminDashboard
  have small locale files of their own, and so does PublicDashboard, in its
  visitor's browser language (Common/UI/Utils/VisitorLanguage). They
  render the same shared components, so a shared component's sentence reads
  English there unless that app's file has the key. The widgets on a public
  dashboard are the Dashboard's, and read the files here.
- **A sentence is translated whole, or not at all.** A sentence with a value in
  it is one key with a `{{placeholder}}` (`"Delete {{itemName}}"`). A locale
  moves the placeholder wherever its grammar puts it (`"{{itemName}} löschen"`).
  When the locale has no translation of the sentence, the whole sentence is
  English, the model name included. You never get a German name inside an
  English sentence.
- **Plurals.** A count-dependent sentence is a `PluralTemplate`
  `{ one: "{{count}} monitor", other: "{{count}} monitors" }`. In `en.json` the
  `other` sentence is the key, and `"<key>_one"` holds the `one` sentence. A
  locale translates both. The `_one` form is used for the counts its language
  calls "one" (`Intl.PluralRules`: 1 in German, 21 in Russian, 0 and 1 in
  French). The general form is used for every other count. A language with more
  forms (Russian) writes its general form so it reads right for any count:
  `"Мониторов: {{count}}"`. Japanese, Korean and Chinese have no "one" form, so
  their `_one` key is never shown and may stay English. Locale files hold
  exactly `en.json`'s keys. Never add `_few`, `_many` or other suffixes.
  A `_one` form that reads exactly as English's is English left in the file,
  and reads as English: French at 0 would say "0 monitors". When your
  language words its one form as English does on purpose (French
  `"{{count}} signal"` beside `"{{count}} signaux"`), put the English text on
  the locale's same-as-English list (`i18n/Progress/<code>.json`). The build
  then ships the form with a mark that tells the lookup it is your
  language's own, and French says "0 signal". The Admin Dashboard keeps
  lists of its own for its locale files, in the same place
  (`AdminDashboard/i18n/Progress/<code>.json`), and its build marks those
  forms too: Portuguese says "0 monitor" there.
- **Model names in sentences.** A model's `singularName`/`pluralName` goes into
  a sentence as `translatableTerm(name, { inSentence: true })`. It is translated
  along with the sentence and cased for mid-sentence use in the reader's
  language: "No incidents yet." in English, "Noch keine Vorfälle." in German,
  whose nouns keep their capital. Acronyms and brand names keep their casing.
  In a language whose script has no letter case (Japanese, Chinese, Korean,
  Hindi, Persian, Arabic), a term in the middle of a sentence reads exactly
  as your file writes it, Latin words included: write "Kubernetes Pod" or
  "pod" as the sentence should read it, because nothing lowers it for you.
  Where the reader's sentence starts with it, it takes a capital there
  ("Overvågning kan ikke indlæses."), so a locale words such a key for the
  middle of a sentence: "le collecteur OneUptime", never "Le collecteur".
  A full stop ends a sentence, except an abbreviation's ("z.B.") and that of
  a word shortened before a value ("pr. {{signal}}", "kl. {{time}}"). A
  locale that shortens another word before a value adds it to
  `SHORTENED_BEFORE_A_VALUE` in `Common/Types/Translator.ts`.
- **Values built from translated pieces.** Clauses joined into one sentence,
  or names joined with "or", go into a sentence as
  `composedValue((translator) => ...)`, built with the `translator` they are
  handed. That is the reader's when their language words the sentence, and
  English otherwise, so a locale that words the pieces but not the sentence
  still reads one English sentence. A list's separators and its "and"/"or"
  are keys of their own (`"{{first}}, {{second}} or {{third}}"`). A list with
  no "and" or "or", such as what a hint leaves out, goes through `formatList`,
  which writes each language's own separator ("a, b", "a、b").
- **Values joined with marks.** A template with no words of its own that joins
  its values with marks (`"{{label}}, {{maintenance}}"`, `"{{label}}:
  {{value}}"`) is a key too, once a translation call asks for it: word its
  marks as your language writes them, "{{label}}، {{maintenance}}" in Arabic
  and Persian, "{{label}}，{{maintenance}}" and "{{label}}：{{value}}" in
  Chinese, "{{label}} : {{value}}" in French. A template that is only values
  and spaces (`"{{first}} {{second}}"`) is none.
- **Numbers** in a plural `{{count}}` are written the reader's way (`1.234` in
  German). Pass your own `count` value to override.
- **Dates, times and durations** are written in the reader's language too:
  every frontend hands its i18next instance to `followLanguageForDates`
  (`Common/UI/Utils/DateDisplayLanguage`), and `OneUptimeDate` writes month
  and weekday names, "vor 5 Stunden", "2 Tage, 3 Stunden" and a decimal comma
  in that language, from the browser's Intl data, in Latin digits and the
  Gregorian calendar (`Common/Types/DateLanguage`). English, and anything
  nothing set (the server, emails, workers), reads exactly as it always did.
  A date put into a sentence follows the sentence: while a locale has not
  worded "Checked {{time}}" yet, the reader sees the English sentence with
  the English date, never "Checked vor 5 Stunden". Pass dates as values of a
  looked-up sentence (`translateTemplate("Added {{time}}", { time:
OneUptimeDate.fromNow(date) })`), or draw a time component in a
  `TranslatedSentence` slot - `RelativeTime`, `LiveDuration` and the others
  read the sentence's language (`useWriteDatesInSentenceLanguage`,
  `useSentenceLanguage`). Never glue a date into English text in the code
  (`` `Added ${OneUptimeDate.fromNow(date)}` ``): text that has to stay
  English - an export, a prompt for OneUptime AI - writes its dates inside
  `inEnglishDates(() => ...)`. So does a sentence in a component whose
  other words are still English: look the sentence up when the component
  is translated, so the reader never meets one German line among English
  ones. `App/Tests/Dashboard/DatesInEnglishTextGuard` holds every frontend
  to this, and reads `Common/Types/Date.ts` for the helpers that write in
  the reader's language.
- **Durations in a sentence.** Intl writes a duration in the case a
  sentence's subject takes ("3 Tage"). Word a translation so the duration
  stands where that case is right: German "{{headline}} · {{duration}}",
  never "seit {{duration}}", which needs "3 Tagen".
- **A sentence that ends in a value.** Write its full stop, whatever the
  value: where the value ends in one of its own ("14 сек.", "5 Min.",
  "9:49 a. m."), the translator writes one full stop, not two
  (`withOneFullStop` in `Common/Types/Translator`, held for every sentence
  by `OneFullStopAtASentencesEnd`).
- **A moment in a sentence.** A security case's sentence names a moment
  with no preposition ("Blocked {{until}}"), and the moment brings its own
  words, from keys of its own (`Common/Utils/MomentPhrases.ts`): "at
  {{clock}}" today, "on {{day}} at {{clock}}" on another day, and the same
  for since and until. Each is a plural counted by the hour its clock
  starts with, so its `_one` form is the one o'clock form: Spanish "a la
  {{clock}}" beside "a las {{clock}}", Portuguese "à {{clock}}" (and at
  0:25, "à zero hora"), Italian "all'{{clock}}". "on {{vowelDay}} at
  {{clock}}" is read for a day your language reads with a vowel first,
  where its article changes: Italian "l'{{vowelDay}} alle {{clock}}" for
  the 8th and the 11th (`DAYS_READ_WITH_A_VOWEL`). A language whose words
  never change words each form as its general one, `{{vowelDay}}` for
  `{{day}}`. Every form of a phrase ends alike after `{{clock}}`
  (`StepCheckMomentsReadRight`).
- **What ships.** The files here keep every key, so the tooling can track
  what is left to translate. The bundle carries only what a reader can tell
  apart (`Common/UI/esbuild-locales.js`, wired in the Dashboard's
  `esbuild.config.js`). `en.json` ships without the entries that map to
  themselves: the lookup passes the English as its default, so a missing one
  reads the same. It ships without its `_one` forms too: the code hands
  `translatePlural` the English `one` sentence, so an English reader never
  needs them. Its nested keys ship. Every other locale ships without the
  strings that equal `en.json`'s, its English placeholders and its
  same-as-English strings: i18next falls back to English, which the entry
  chunk always holds. A language with a "one" form also ships every `_one`
  form, translated or still English, since `en.json` no longer carries them;
  Japanese, Korean and Chinese never read one. A `_one` form that reads as
  English's and whose English is on the language's same-as-English lists
  ships with its mark: one more entry, its key plus `_sameAsEnglish`, holding
  the same text (`SAME_AS_ENGLISH_MARK` in `Common/Types/Translator.ts`). The
  page never reads the lists themselves. So `en.json` adds about 10 KB
  to the entry chunk instead of 1.8 MB, however many plurals there are, and a
  locale's chunk holds its translations and the `_one` forms it reads. Read
  strings through the lookups above only, and a `_one` key only as the plural
  it belongs to. `i18n.exists()` or `getResourceBundle()` would see the
  shipped copy, not these files. The Admin Dashboard ships its locale files
  the same way (its `esbuild.config.js`, `Utils/I18nLocaleLoader.ts`): English
  in the entry chunk, the reader's language fetched when it is needed.
- **Each language in parts.** A production build ships every language but
  English in parts (#12408, `Common/UI/esbuild-locale-areas.js`), read from a
  first build of the bundle. The part loaded before the first render, the
  language's core, holds every sentence the first load can draw: those the
  entry's code spells, those the server's code and the code it shares with
  the page spell (an API answer or a state's default name can reach any page
  as data), and those no code spells. The rest loads with the areas
  `src/App.tsx` loads lazily, each area with the sentences its own code
  spells. German's first load fell from 2,363 KiB to 956 KiB gzipped. An
  area is a lazy import wrapped in `withLocaleArea`, named as it is imported
  (`src/Utils/LocaleAreas.ts`), which resolves once the area's code and its
  words are both in. Write each new lazy import in `App.tsx` the same way
  (`App/Tests/Dashboard/LocaleAreasWiring` holds it to that): the words of an
  import that is not wrapped load with the core, which grows by them. Spell
  a sentence whole where the code looks it up: a key put together while the
  page runs is in the core only while no area's code spells it whole. A
  language switch loads the new language's core and the words of every area
  opened so far before it switches. A development build ships each language
  whole.
- **On a public dashboard.** Its build ships each language but English as one
  small file (#22102): the sentences that its own code spells, read from a
  first build of the bundle, about 3,700 of the 67,000 and 50 KB on the wire
  (`onlySpelled` in `Common/UI/esbuild-locales.js`,
  `PublicDashboard/widget-locales.js`). The page loads its visitor's language
  with the board (`PublicDashboard/src/Utils/WidgetWords.ts`), so a new
  sentence of a widget is there with nothing to add, once it is translated
  here. Spell it whole where the widget looks it up: a key put together while
  the page runs is not in that file, and reads English there.

Everything above lives in `Common/UI/Utils/TranslateTemplate.ts`, which has a
`Translator` with `translateText`, `translateTemplate`, `translatePlural`,
`translateTerm`, `hasTranslation` and `formatNumber`.

## Routing a string through translation (stage 2)

The goal: every string a Dashboard reader sees is looked up at run time, and
`npm run i18n:extract` can find it in the source. Two rules cover nearly every
case:

1. **Hand English literals to the shared components.** They translate their
   own text props: Card `title`/`description`, ModelTable, ModelDetail and form
   field `title`/`description`/`placeholder`, Button `title`, Modal `title` and
   button texts, Pill and StatusBadge `text`, Tooltip `text`, MoreMenuItem,
   Checkbox, CollapsibleSection, SideOver, Link, EmptyState, the "What AI may
   do" building blocks (`Components/AiAccess/AiAccessRow.tsx`), the telemetry
   overviews' metric tiles (`ResourceOverview` `tiles[].title` and
   `tiles[].sublabel`), the infrastructure pages' tiles
   (`Components/Infrastructure/GoldenMetricTile` `title` and `sublabel`, but
   never a sublabel marked `isSublabelAsWritten`), `ChartCard` `title` and
   the `seriesName` of every line it plots, and more. Do not
   translate a prop before you pass it. Write it as a literal, so the extractor
   sees it. `USER_FACING_PROPS` in `scripts/i18n/ExtractStrings.ts` lists the
   prop names the extractor reads.
2. **Look up everything you render yourself**, as a whole sentence.

### In a React component

```tsx
import useTranslator from "Common/UI/Utils/UseTranslator";
import {
  composedValue,
  translatableTerm,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";

const translator: Translator = useTranslator();

// Fixed text.
<p>{translator.translateText("No monitors yet.")}</p>;

// A sentence with values. Never glue pieces together.
translator.translateTemplate("Monitor {{name}} is {{status}}.", {
  name: monitor.name, // inserted as is
  status: translatableTerm(statusName, { inSentence: true }), // translated
});

// A count.
translator.translatePlural(
  { one: "{{count}} monitor selected", other: "{{count}} monitors selected" },
  count,
);

// A list built from translated pieces, in the sentence's language
// (formatNameList: Components/AiAccess/AiAccessModes.ts).
translator.translateTemplate("Changing this needs {{permissions}}.", {
  permissions: composedValue((sentence: Translator): string => {
    return formatNameList(permissionTitles, "or", sentence);
  }),
});
```

A term can also be English you write yourself, such as the fallback for a
missing name: `monitor.name || translatableTerm("this monitor")`. The
extractor reads a literal term as a key, so `npm run i18n:extract` adds it to
`en.json` and it is translated along with the sentence.

`useTranslateValue()` (`Common/UI/Utils/Translation`) has the same helpers
plus `translateString`, and many pages already use it. `t()` from
`react-i18next` is for the nested keys only.

**A sentence with a link, bold text or another element inside it.** Use
`TranslatedSentence` (`Common/UI/Components/TranslatedSentence/TranslatedSentence`)
so the locale can move the element:

```tsx
<TranslatedSentence
  template="Read the {{guide}} before you enable SSO."
  slots={{
    guide: <Link to={GUIDE}>{translator.translateText("setup guide")}</Link>,
  }}
/>
```

**An action on a model** ("Edit Monitor", "Delete Status Page"):
`translateNamedAction(translator, { template: "Edit {{itemName}}", itemName: model.singularName })`.
It looks up the whole English phrase first, so a locale can word one model's
button its own way. If there is no entry for the phrase, it fills the template.

### Outside a component (utilities, validators, enum labels)

Use the global functions in `Common/UI/Utils/TranslateTemplate.ts`:
`translateText`, `translateTemplate`, `translatePlural`, `translateTerm`, or
`getGlobalTranslator()`. They read the Dashboard's i18next instance, and
answer in English before it is set up, or in an app that has none.

Translate **when the string is shown**, not when a module loads, because the
reader can switch language at any time. Keep English constants and look them up
where you render them. A template kept in a constant must be wrapped in
`translationKey()` so the extractor finds it:

```ts
export const NO_MATCH: string = translationKey(
  "No {{itemsName}} match these filters.",
);
```

The extractor does not read a label map keyed by an enum
(`{ [MonitorType.API]: "API Monitor" }`). Wrap each label in
`translationKey()`, and look the label up where you render it.

A shared helper that writes many sentences takes the reader's `Translator`
as an argument instead of reading the global instance: the monitor
overview's `MonitorOverviewPresentationUtil` (`input.translator`), the
uptime windows (`MonitorUptimeSummaryUtil.getWindowPresentation`), a
monitor's interval (`MonitorCheckScheduleUtil.describeInterval`) and a cron
schedule in words (`Common/Utils/CronScheduleText`). The page passes
`useTranslator()`. Each sentence is then looked up whole with that one
translator, so it is wholly in the reader's language or wholly in English,
and a test can hand it any locale. Without a translator such a helper writes
English, word for word as before, which is what the server and a unit test
get. A value built from other translated pieces - an interval inside "This
monitor is evaluated {{interval}} once saved." - is a `composedValue()`, so
it takes the sentence's language. A duration that goes into a sentence is
written with `formatDurationCompactInLanguage(seconds, translator.language)`
("12 Min." in German), which an English sentence turns back into "12m".

The words of a new monitor's default criteria
(`Common/Types/Monitor/MonitorCriteriaInstance.ts`) and the name a guided
setup's status page starts with (`Common/Utils/GuidedSetup/StatusPageRecords.ts`)
are written by the server too, when Ask AI sets a monitor up or publishes a
status page for a person, and must read as the Dashboard reads them: the server's locale set keeps a copy of their wording
in every language (`Common/Server/Locales`, its README's "Sentences the
Dashboard words"). After adding, changing or translating one of them here,
run `npm run i18n:server-sync` from the repository's root as well, or
Common's `ServerLocales` test fails.

### What to leave alone

- Data the user typed: names, descriptions, label values.
- Identifiers, URLs, code, JSON keys, CSS classes, `data-testid` values,
  analytics event names.
- Brand and product names. They read the same in every language. Add them to
  `i18n/SameAsEnglish.json` if they stand alone as a key.

### After routing a directory

```sh
cd packages/App/FeatureSet/Dashboard
npm run i18n:hardcoded -- --dir Pages/Monitors   # what is still hard-coded there
npm run i18n:extract                             # new keys -> en.json, English placeholders -> every locale
npm run i18n:check                               # every file sound, no translation lost
```

The new keys hold English in every locale now, and `i18n:check` counts them as
"more untranslated" until each language has its own words: write them with
`npm run i18n:apply` (stage 3), then commit `src/Locales/*.json` with your
code. A sentence that comes with its translations never needs `i18n:baseline`,
which is for the translators of what was left before.

`npm run i18n:hardcoded -- --summary` counts what is left per directory. The
three columns are element text (`text`), plain HTML attributes such as `title`,
`placeholder`, `aria-label` and `alt` (`html`), and sentences glued from pieces
with template literals or `+` (`composed`). Some of these are not copy, such as
a unit, a code sample or a format string. The list is a work list, not a test.

The extractor reads `Dashboard/src`, `Common/UI`, the database and
analytics models' names and column titles, a few `Common/Types` catalogs,
the shared monitor helpers in `Common/Utils/Monitor` and
`Common/Utils/CronScheduleText.ts`. To route strings that live elsewhere, add
the directory - or a single file - to `SOURCE_ROOTS` in
`scripts/i18n/ExtractStrings.ts`. Examples: `Common/Types` catalogs such as
permission descriptions, monitor-type descriptions and workflow components.
Adding all of `Common/Utils` at once would bring in some 840 strings, most of
them for the server, so route a directory when its strings are put on
screen.

A file whose other words must stay as written goes in as a `keys` root: the
extractor reads only the text it marks with `translationKey()` (a local marker
of its own, as `Common/Types/Telemetry/TraceSpanType.ts` keeps, is enough).
That file's Span Type choices read "Entry spans" in every language, as the
translated docs quote them, while the sentence saying what each one is reads
in the reader's.

## Filling in a language (stage 3)

Work on **one locale**, and touch only its two files:
`src/Locales/<code>.json` and `i18n/Progress/<code>.json`. Never edit `en.json`
or another locale. Agents translating different languages then never conflict.

```sh
cd packages/App/FeatureSet/Dashboard
npm run i18n:check -- --locale de --list                              # what is left
npm run i18n:export -- --locale de --limit 500 --out /tmp/de-1.json   # { key: English }, in en.json order
# translate the values in /tmp/de-1.json: keep every key and every {{placeholder}}
npm run i18n:apply -- --locale de --file /tmp/de-1.json               # checks each value, then writes de.json
npm run i18n:baseline -- --locale de                                  # ratchet: record the lower count
```

Use `--offset` to page through the export. `apply` rejects a value that is
empty, changes the `{{placeholders}}`, belongs to a key `en.json` lacks, or is
identical to the English. If a string really reads the same in your language
(for example "Status" in German), put it in a file of its own and apply it with
`--same-as-english`. That records it in `i18n/Progress/<code>.json`, so it no
longer counts as untranslated.

Translation guidelines:

- Translate the meaning for a UI, not word by word. Keep it short, because
  buttons and table headers have little room.
- Use the terms the locale file already uses for a concept. Search `<code>.json`
  for the English word.
- Keep `{{placeholders}}` exactly, and move them where your grammar wants them.
  A `{{value}}` filled with a model name arrives already translated.
- Keep what `en.json` ends with: a sentence's full stop, a question mark, a
  colon, `…`.
- Plural keys: translate the general key so it reads right for any count, and
  translate `<key>_one` for your "one" form. Check it at every count your
  language reads it at (`Intl.PluralRules`): 0 and 1 in French, Portuguese,
  Hindi and Persian, 1, 21, 31 and 101 in Russian. If it reads exactly as
  English's on purpose, list its English as same-as-English (see Plurals
  above). In ja/ko/zh-CN/zh-TW, `_one` is never shown, so translate it the
  same as the general form or leave it.
- A state on its own ("Active", "Inactive", "Drained") is worded once for
  every page that draws it, and a page draws several states of one thing
  together, row after row. Word it as your locale words the others: Russian
  in the neuter ("Активно", "Неактивно", "Выведено из работы"), Arabic in the
  masculine (نشط, مُفرَّغ). A state of another gender beside them reads as a
  word about something else: Russian's list said "Активно" over "Неактивен"
  (#8588). `Common/Tests/App/StatesDrawnTogetherAgree` holds the sets.
  Where a shared word cannot agree with every page that draws it, a page
  words its state with a key of its own (`Common/Types/MeaningKeys`), which
  English reads as the bare word: a threat indicator's "Expired (threat
  indicator)" is Russian "Истекло" while a token's Expired stays "Истёк"
  (#8659). Word such a key as your bare word unless that disagrees there.
- Give each of OneUptime's things a word no other thing has in your language:
  Arabic had called both the collector and a Ceph pool المجمّع (#8581).

### Spaces in Chinese and Japanese (zh-CN, zh-TW, ja)

Chinese and Japanese put no space between their own words. These three files
put one between their words and:

- Latin text: `Docker 主机`, `Docker AI エージェント`;
- a number: `最近 5 分钟`, `1 分以内`;
- a `{{placeholder}}`, on each side: `请设置 {{agentName}}，只需几分钟。`,
  `{{agentName}} 已不再上报数据`, `{{agentName}} は報告を停止しています`.

Write that space even where the value you expect starts or ends in your own
script. Some values are OneUptime's own words (a `translatableTerm` in the
code: an agent's name, a kind of resource), and one key can take words of
either kind: a host's collector is `OpenTelemetry Collector` or
`OneUptime 收集器`. The Translator (`Common/Types/Translator.ts`) drops the
space between such a term and a Chinese or Japanese character where the term
starts or ends in Chinese or Japanese on that side:

- `请设置 {{agentName}}，` reads `请设置设备或网关上的 OpenTelemetry 导出器，`;
- `{{agentName}} 已不再上报数据` reads `OneUptime 收集器已不再上报数据`;
- `撤销 {{agentName}} 的密钥` reads `撤销数据库 AI 代理的密钥`.

It keeps the space beside a Latin letter or a digit
(`OpenTelemetry Collector 已不再上报数据`), and beside a name someone typed, a
number or a date, which the space sets apart. It never adds one: the key
`{{agentName}}已不再上报数据` read `OpenTelemetry Collector已不再上报数据`
(issue #7864). A space beside punctuation (`。`, `：`, `？`) is yours to write
or leave out.

A value can be a sentence of its own inside yours (a `composedValue` in the
code): a criteria filter's summary is a comparison, `{{subject}} 大于
{{value}}`, around `{{measure}} 的平均值`. Write the space beside it too. The
Translator drops it the same way where the inner sentence's letter on that
side is OneUptime's words, and keeps it where that letter is a name someone
typed: `过去 5 分钟内的 /dev/sda 上的 "磁盘使用率（%）" 的平均值大于 90%`
(issue #8532).

Korean writes a space between its words anyway, so none of this applies to
`ko`.

### Code in a sentence read from the right (ar, fa)

In Arabic, Persian and any language read from the right that is added later:

- Write code exactly as `en.json` writes it: `.env`, `--help`,
  `/.well-known/openid-configuration`, `grantConsent()`, `0 9 * * 1-5`. Do not
  reword it, and put no direction mark (LRM, RLM) beside it.
- The page draws it as written. Every frontend's i18next runs a translated
  sentence through `Common/UI/Utils/CodeReadsAsWritten` as it hands it to
  the page. That sets each piece of code the bidi algorithm would draw wrong
  (a function's brackets, a path's slash, a flag's dashes, a file's dot, a
  cron line) apart in a left-to-right isolate (`Common/Types/CodeInSentence`).
  Copying the sentence leaves the marks out.
- A help line, an empty state's sentence or an error in the page's language
  is laid out from the right however much code and however many product
  names it gives in Latin letters (`Common/UI/Utils/LineDirection`'s
  `getTranslatedLineDirection`). An English line, such as the server's answer
  that quotes a name typed in Arabic or Persian, still reads left to right:
  its small English words (`is`, `the`, `already`) tell it apart, unless they
  are quoted, in code or inside a Title Case name.
- The only mark a locale file keeps is an LRM on each side of a lone key's
  sign in brackets, such as the `}` of "Newer session by this user (})", so
  the sign is not drawn mirrored.
- Quote a label, a state or a button as the page draws it: its translation
  where the page translates it, the English where the page shows English (a
  vendor's column, a template's name, a permission title).

Two guards in `packages/Common/Tests/App` hold this:
`CodeInRightToLeftSentences.test.ts` lays every Arabic and Persian sentence
of the five frontends out with a copy of the bidi algorithm, and
`QuotedWordsInRightToLeftSentences.test.ts` fails on a quoted Latin phrase
the Dashboard translates, unless its allowlist says why the page shows it in
English. `ARABIC.md` has the Arabic details. Texts the server sends
(`Common/Server/Locales`: emails, chat messages) are not set apart.

### A path in a sentence read from the right (ar, fa)

A browser draws `→` and `←` as they are written: neither turns round in a
line read from the right, as `>` and `›` do. Written `→`, each arrow of a
Persian path points back at the step before it. So between two steps:

- `←` beside a step in the language: `تنظیمات پروژه ← پیشرفته ← کلیدهای API`,
  `Services ← سرویس شما ← Configuration`.
- `→` between two steps left in Latin letters, which the page draws from the
  left as English does: `**AWS Console → App Runner → Services ← سرویس شما**`.

An arrow at either end of a text leads a link on or back, as its English
says: a link that leads on ends with `←` (`All metrics →` is
`همهٔ متریک‌ها ←`), and one that leads back starts with `→` (`← Back` is
`→ بازگشت`). A text whose English has no such arrow is not held to one.

`PathArrowsInRightToLeftSentences.test.ts` in `packages/Common/Tests/App`
lays out every Arabic and Persian text of every app's locale files (the
frontends', the server's, the API Reference's and the docs') with the same
copy of the bidi algorithm, and fails on an arrow between two steps that
points back, and on a link's arrow that does not lead the way its English
does.

An arrow between two values (`{{start}} → {{end}}`) turns with what fills
them, so the page sets each value apart (`translateTemplate`'s
`setsValuesApart`) and the arrow is the sentence's own: `←` in Arabic and
Persian. `OnCallOverrideArrowsInRightToLeft.test.ts` in
`packages/Common/Tests/App/Dashboard` holds the on-call calendar's hover
text to that, whatever names and dates fill it.

### Persian glossary (fa)

Persian words the English alone does not settle. Use them, so a new key
reads like the rest: `packages/App/Tests/Dashboard/DashboardWordsInPersian.test.ts`
fails on a key worded otherwise, and the Persian docs name a label in bold
as `fa.json` draws it.

- **Timeout** is `مهلت`, a time limit: `مهلت درخواست` for Request Timeout.
  A timeout that happens is `پایان مهلت` ("including timeouts":
  `از جمله پایان مهلت`), and "before timing out" is
  `پیش از آنکه مهلت به پایان برسد`. Never `وقفه`, which is a pause.
- **Cooldown**, a wait before something may run again, is `وقفه`:
  `وقفه پیش از بررسی دوباره (دقیقه)` for Re-investigation Cooldown
  (Minutes). It is the only `وقفه` in `fa.json`.
- **Zone**, a DNS zone or a cloud's, is `زُن`: `زُن DNS` for DNS zone,
  `زُن دسترس‌پذیری` for Availability zone. Never `ناحیه`, an area of a
  page, or `منطقه`, a region: a time zone is `منطقه زمانی`, with no `ٔ`,
  and a settings page's Danger Zone `منطقه خطر`. The Persian docs write a
  zone `زُن` too, outside code, and a time zone `منطقه زمانی`.
- **Recordset** is `مجموعه‌رکورد`: `مجموعه‌رکورد DNS` for DNS recordset,
  in the docs too.
- **Load balancer** is `متعادل‌کننده بار`, with no `ٔ`, and load balancers
  `متعادل‌کننده‌های بار`, in the docs too. Never `توزیع‌کننده بار`, a
  distributor.
- **Floating IP** is `IP شناور`, and floating IPs `IPهای شناور`.
- **Pool**, whatever it pools, is `استخر`: a Ceph or an Octavia pool,
  `استخر ذخیره‌سازی` for a storage pool, `استخر ساب‌نت` for a subnet
  pool, `استخر آدرس` for an address pool, `استخر اتصال` for a
  connection pool, `استخر منابع` for a vSphere resource pool, `استخر نخ`
  for a thread pool, `استخر بافر` for InnoDB's buffer pool. Never `مخزن`,
  which is a repository, or `پول`, which is money.
- **Share**, a file share such as Manila's, is `اشتراک فایل`, and shares
  `اشتراک‌های فایل`. `اشتراک` alone is a subscription, and the Share
  button is `اشتراک‌گذاری`.
- **Amphora** stays in Latin letters: it is the name Octavia gives the
  virtual machine a load balancer runs in, as Arabic and most languages
  keep it. It is on `i18n/Progress/fa.json`'s same-as-English list for
  that reason, and so is `amphora`.
- The Persian docs say these four the same way, outside code. A name a
  page draws in English stays as written: an alert template's (**Pool
  Near Full**), a cloud's product name (Application Load Balancer), a
  console's or an app's menu item (**Share snapshot** in the RDS console,
  **Share link** in the mobile app), a metric label's name (the pool
  label, `label مربوط به pool`), a CLI command
  (`openstack share message list`).

## What "untranslated" means

A locale must have every `en.json` key and no others. A key is
**untranslated** when its value is missing or exactly the English text, unless
that is right for it:

- the English has no letters (`"{{count}}"`, `"—"`, `"1-10"`);
- the English is on the global list `i18n/SameAsEnglish.json` (brands,
  protocols, code, examples);
- the English is on the locale's own list in `i18n/Progress/<code>.json`
  (`"sameAsEnglish"`);
- the key is a `_one` form in a language without that form (ja, ko, zh-CN,
  zh-TW).

`npm run i18n:check` prints, per locale, the keys, the untranslated count, the
values excused as the same as English, the problems, and the baseline status.
Use `--list` for the keys and `--json` for a machine-readable report.

## The guard test

`packages/App/Tests/Dashboard/DashboardLocalesGuard.test.ts` runs in CI and
fails when any of these breaks:

- `en.json` maps every flat key to itself (except `_one` forms), has no empty
  value, and is in canonical form (two-space JSON with a trailing newline).
- Every locale has every `en.json` key and nothing else. Every value is a
  non-empty string with the English `{{placeholders}}`, and the keys follow
  `en.json`'s order. `npm run i18n:extract` restores the order.
- **No translation is ever lost, and a new sentence comes with its own.** No
  locale has more untranslated keys than its recorded baseline. Translating
  lowers the count. `npm run i18n:baseline` records the lower count, and it
  refuses to record a higher one without `--force`. The baseline does not say
  how many keys there are, so a new sentence changes no progress file.
- The same-as-English lists are sorted, have no repeats, and name only English
  that `en.json` has.
- A plural's `_one` form is worded wherever its general form is: it differs
  from the English, reads as the language's general form, has no letters, or
  is on the language's same-as-English lists. Checked in every language with
  a "one" form.
- Every nested key a `t("a.b")` call reads in the Dashboard's code or
  `Common/UI` is in `en.json`. i18next shows a missing nested key as the key
  itself. Give the call its English (`t("a.b", "English")`) and run
  `npm run i18n:extract`.

`Scripts/I18n/ValidateLocales.js` (the repository-wide validator) checks the
same key parity, placeholders and baseline.

What ships is tested apart from the files.
`packages/Common/Tests/UI/EsbuildLocales.test.ts` builds the real locale files
with the Dashboard's `esbuild.config.js`. It checks that each language ships
exactly what the plugin keeps, that only English is in the entry chunk, that
the `_one` forms ship with the languages that read them and not with English,
that the forms a language words as English does ship with their marks, and
that `en.json`'s share of the entry stays under 32 KB.
`packages/Common/Tests/App/Dashboard/DashboardRuntimeLocales.test.tsx` checks
that every string in all eighteen languages reads the same from the shipped
copies as from these files, every plural at counts that pick each form, and
that no source looks a `_one` key up on its own. The Admin Dashboard's are
held the same way, by the Admin Dashboard block of `EsbuildLocales.test.ts`,
`Common/Tests/App/AdminDashboard/AdminRuntimeLocales.test.tsx` and
`AdminLazyLocalesInTheBrowser.test.tsx` (only the reader's language is
fetched, and a switch fetches the next).

## Sentences no code spells

A production build loads each language's words with the areas whose code
spells them. A sentence no code spells whole loads with the language's core,
before the first render, since it may come as data or be put together while
the page runs (`Common/UI/esbuild-locale-areas.js`). `npm run i18n:extract`
adds the sentences the code gives and never takes one out, so a sentence the
code rewords stays in every locale, and every reader downloads it first.

```sh
cd packages/App/FeatureSet/Dashboard
npm run i18n:unspelled               # each sentence no code spells whole, and why
npm run i18n:unspelled -- --remove   # take out the ones the code no longer uses
```

A sentence is spelled when the extractor finds it, or when any script in
`packages`, `ee` or `rust` spells it whole as a string. Rust is read as Rust
reads it: a string may run over lines, and a quote may open a lifetime
(`&'static str`), not a string. Tests and mocks do not count.
A sentence a page makes of a name while it runs is spelled too, since no
code spells it:

- a name the code writes, read as words: words alone, cased as a title,
  whose letters and digits are a name's. A feed's event type filter labels
  `DockerSwarmClusterCreated` "Docker Swarm Cluster Created", and a
  dropdown, the workflow step picker and a rule's criteria read an enum's
  value, a table's name and a column's name the same way. A label the feed
  writes its own way ("SLO Created" of `ServiceLevelObjectiveCreated`) is
  the feed's own (`getFeedEventTypeLabel`);
- a template with a model's name in its `{{itemName}}` or `{{itemsName}}`,
  such as "Delete Status Page Subscriber", which a button, a dialog or a
  workflow step looks up whole before the template.

`i18n/NotSpelledWhole.json` keeps the sentences no code spells on purpose:

- those the page puts together while it runs, such as `No ${noun} yet.`,
  which is looked up whole before its template;
- short names that may arrive as data;
- those only a test spells.

`--remove` takes every other one out of `en.json` and every locale, with a
plural's `_one` form. It takes their English off the same-as-English lists,
and moves each locale's baseline by what they took, so no translation reads
as lost. It also takes a listed sentence that code spells again off the
list.

`packages/App/Tests/Dashboard/I18nUnspelledSentences.test.ts` fails while a
sentence is neither spelled nor listed. After rewording a sentence, run
`npm run i18n:extract`, then `npm run i18n:unspelled -- --remove`. If the
page puts a sentence together, spell it whole where it is looked up, or add
it to the list.

## Merging and conflicts

`npm run i18n:extract` is deterministic. Existing keys keep their place, and a
new flat key goes **right after the existing key that sorts immediately before
it**. A new nested object goes after the last one. Every locale mirrors
`en.json`'s order. Running it twice changes nothing.

Two branches that both add keys therefore rarely meet, and git merges them by
itself. Where both added one after the same key, git reports a conflict in
`en.json` and every locale file. To resolve it, run extract during the merge:

```sh
git fetch origin main && git merge origin/main    # conflicts in src/Locales/*.json or i18n/Progress/*.json
cd packages/App/FeatureSet/Dashboard
npm run i18n:extract    # reads git's merge stages (or the conflict markers) and merges both sides
npm run i18n:check
git add src/Locales i18n && git commit --no-edit
```

The merged files hold both branches' keys, those after the same key in sorted
order. A key one branch moved (into its feature's block, say) stays where that
branch put it, and the keys that branch added after it go with it. When both
branches moved the same key, the branch being merged into wins. Otherwise the
files come out the same whichever branch is merged into which.

When both sides changed one value, a translation wins over an English
placeholder. Otherwise the branch being merged into wins. A progress file
(`i18n/Progress/<code>.json`) keeps what either side lists as the same as
English, and the lower of the two untranslated counts.

## Files

| Path                                 | What it is                                                                                                |
| ------------------------------------ | --------------------------------------------------------------------------------------------------------- |
| `src/Locales/en.json`                | Every key. It is written by `i18n:extract`. Do not edit it by hand, except to fix a nested key's English. |
| `src/Locales/<code>.json`            | One language. It mirrors `en.json` key for key.                                                           |
| `i18n/SameAsEnglish.json`            | English that reads the same in every language.                                                            |
| `i18n/Progress/<code>.json`          | The locale's baseline and its own same-as-English list.                                                   |
| `i18n/NotSpelledWhole.json`          | Sentences no code spells whole that are kept on purpose (`i18n:unspelled`).                               |
| `scripts/i18n/ExtractStrings.ts`     | Finds user-facing strings in the TypeScript syntax tree.                                                  |
| `scripts/i18n/LocaleFiles.ts`        | Reads, orders, aligns and merges locale files.                                                            |
| `scripts/i18n/LocaleStatus.ts`       | What counts as untranslated, problems, and baselines.                                                     |
| `scripts/i18n/UnspelledSentences.ts` | Finds the sentences of `en.json` that no code spells whole.                                               |
| `scripts/i18n/I18n.ts`               | The `npm run i18n:*` commands.                                                                            |
| `Common/UI/esbuild-locales.js`       | The build plugin that ships each locale without what the English fallback already shows.                  |
| `Common/UI/esbuild-locale-areas.js`  | Plans which sentences a production build ships in each language's core, and which with each area.         |
| `src/Utils/LocaleAreas.ts`           | `withLocaleArea`: an area's words, loaded with its code in the page's language.                           |

## Not covered yet

- The `Common/Types` catalogs are not scanned: permissions, monitor-type and
  workflow-component descriptions.
- `formatDurationCompact` stays English ("2h 5m"): the SLO pages still glue
  it into English sentences of their own. A duration inside a translated
  sentence uses `formatDurationCompactInLanguage`. Durations in seconds keep
  their unit symbol ("1,72 s"); only their figures are written the reader's
  way.
- A cron schedule on given days of given months ("On the 1st of January at
  00:00 (UTC)") and one only described field by field ("minute 5, 35, hour 3
  (UTC)") read in English in every language (`Common/Utils/CronScheduleText`).
- The monitor metric charts' own titles, units and descriptions
  (`MonitorMetricTypeUtil.getTitleByMonitorMetricType` and its siblings) are
  not keys yet, except a Database monitor's titles and descriptions, which
  are its catalog's; the metric groups' titles and descriptions are. Every
  monitor metric catalog's descriptions are keys that every language words
  (`Common/Types/Monitor/*MetricCatalog`, #8014), and so are the database
  catalog's metric names and its groups' headings (#8354), which the
  criteria's metric dropdown, the summary and the charts look up once, and
  the translated Database Health pages name as each language draws them.
  The VMware, Kubernetes, Docker, Docker Swarm, Podman, host and IoT
  catalogs' metric names are keys too, and so are their pickers' group
  headings (`get*MetricCategoryLabel`: a category is an identifier, so
  "ControlPlane" is headed Control Plane and the host's Load is headed Load
  Average), each looked up once by its picker (#8353); the translated
  Kubernetes Monitor pages name the metrics as the picker draws them. The
  storage array, Proxmox, Ceph and OpenStack pickers head their groups the
  same way (#8653), and the translated Storage Array and Proxmox Monitor
  pages head their metric tables as the picker heads its groups. A Database
  monitor's
  summary names a collection group it could not collect as the form's
  Metric Groups switch does, says why in the reader's words and keeps the
  database's own error as written (`Common/Utils/Monitor/DatabaseCollectionIssueReading`,
  #8609); the translated docs name the groups the same way.
- "Up", "Down", "Manual", "Not evaluated yet", "Interfaces" and "Security
  Events" are still English in some languages, the monitor overview's
  verdicts among them. The translated docs quote each label as that
  language's Dashboard draws it, so a label is translated in the same change
  as the docs pages that quote it. The labels the resource showcases draw
  (Stale, Devices, Broker health, Queries, Page loads and the rest) were
  translated that way.
- A chart's legend draws its series names as given, because most series
  are named by data (a service, a container, eth0). `ChartCard` translates
  the lines it plots, which the overviews name in the product's words, and
  a page whose own chart's series are the product's words hands them over
  through `withTranslatedSeriesNames` (`Common/UI/Components/Charts/Utils/SeriesNames`).
  `InfrastructureTileTitlesInLocale` (Common Tests/App/Dashboard) holds every
  tile title and literal line a page hands `GoldenMetricTile` worded in every
  language, and no page looks one up before handing it over.
- `ee/Dashboard` and documentation markdown are not scanned.
