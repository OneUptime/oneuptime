/*
 * What a visitor downloads before a page can draw, held to a budget.
 *
 *   node packages/Common/Scripts/first-load-budgets.js
 *
 * For each page below - the sign-in and sign-up pages, a status page, a
 * public dashboard, and the Dashboard's and the Admin Dashboard's (#12415) -
 * it builds the page's frontend as its image does (npm run analyze:
 * NODE_ENV=production, which also writes esbuild's metafile), follows the
 * frontend's entry and the page's own chunk, where it has one, through
 * every chunk they import statically (a lazily loaded chunk waits for a
 * visit), adds what the page's <head> loads before it can draw - the
 * frontend's Tailwind stylesheet (headAssets) - and counts each file as a
 * browser is sent it (sentBytes, #12520): the brotli the build wrote beside
 * it (Common/UI/esbuild-precompress.js, #12392), which every browser takes
 * over https, and which the ceilings hold; and beside that the gzip a
 * browser takes over plain http, where browsers offer no brotli.
 * Each page's line says how much is left under its ceiling, and how much of
 * it is the frontend's entry: the one file every page of the frontend waits
 * for, which each build names anew (#12411), so that every visitor
 * downloads it again after a deploy. A page over its ceiling fails the run,
 * naming the packages and folders that weigh the most in it, and one with
 * less than 1% of it left warns (WARNING_HEADROOM_SHARE).
 *
 * It reads every frontend's build, too, for a package it bundles twice,
 * from two installs (Common's and the frontend's own, say).
 * Common/UI/esbuild-single-copy.js gives each frontend Common's copy of a
 * package both install; a package OneUptime's own code still imports from
 * two installs fails the run, naming them and their versions (issue
 * #9335: a public dashboard carried two copies of recharts, one for
 * Common's charts and one for the Dashboard's widgets). A second copy that
 * only a package of the frontend's own install brings in is listed, and
 * does not fail it.
 *
 * And it reads each frontend's scripts for the words "PRIVATE KEY", which
 * the build escapes (Common/UI/esbuild-private-key-text.js): a script that
 * spells them fails the run, naming it. A company's security gateway takes
 * them for a key and cuts them out with the code beside them, as one did to
 * the Hosts and Networks pages (#21995).
 *
 * The Compile workflow's compile-frontends job runs it once the
 * frontends' dependencies are installed (issue #5608). It measures bytes,
 * which a build gives the same every time, where a Lighthouse performance
 * score would move with the speed of the runner.
 *
 * That job removes ee/ first, so it measures every page as the Community
 * Edition. The Enterprise image builds the Dashboard and the Admin Dashboard
 * with the Enterprise Edition's UI from ee/ (ONEUPTIME_EDITION=enterprise,
 * Common/UI/esbuild-enterprise.js), and their pages are held to ceilings of
 * their own (enterpriseCeiling, #13475): the compile-ee job runs this with
 * ONEUPTIME_EDITION=enterprise, which builds those two frontends alone
 * (ENTERPRISE_FRONTENDS). A frontend whose build bundled ee/'s code is
 * held to its Enterprise ceilings whichever edition was asked for - in a
 * checkout with ee/, say, where a build is the Enterprise Edition's unless
 * ONEUPTIME_EDITION=community asks otherwise.
 *
 * Raising a ceiling is a decision: say beside it when and why, as
 * packages/App/FeatureSet/BrowserRecorder/Tests/BundleHygiene.test.ts does
 * for the browser recorder.
 */
const childProcess = require("child_process");
const fs = require("fs");
const path = require("path");
const zlib = require("zlib");
const {
  EDITION_ENTERPRISE,
  readRequestedEdition,
} = require("../UI/esbuild-enterprise.js");
const { ENCODINGS } = require("../UI/esbuild-precompress.js");
const {
  PRIVATE_KEY_TEXT,
  scriptsWithPrivateKeyText,
} = require("../UI/esbuild-private-key-text.js");
const { packagesFromSeveralInstalls } = require("../UI/esbuild-single-copy.js");
const { STYLESHEET_FILE_PATTERN } = require("../UI/esbuild-tailwind.js");

const FEATURE_SETS = path.resolve(__dirname, "..", "..", "App", "FeatureSet");

/*
 * Every frontend built from the shared esbuild config
 * (Common/UI/esbuild-config.js), each checked for a package it bundles from
 * two installs. Each has a page below.
 */
const FRONTENDS = [
  "Accounts",
  "Dashboard",
  "AdminDashboard",
  "StatusPage",
  "PublicDashboard",
];

/*
 * The frontends whose build bundles the Enterprise Edition's UI when the
 * Enterprise image builds them (their esbuild.config.js resolves it with
 * Common/UI/esbuild-enterprise.js): each of their pages has an
 * enterpriseCeiling too, and a run that asks for the Enterprise Edition
 * builds them alone (#13475).
 */
const ENTERPRISE_FRONTENDS = ["Dashboard", "AdminDashboard"];

// ee/, the Enterprise Edition's code: a build that bundled a module of it is the Enterprise Edition's.
const ENTERPRISE_EDITION_FOLDER = path.resolve(
  __dirname,
  "..",
  "..",
  "..",
  "ee",
);

// Where the shared esbuild config writes a build, and its entry point.
const DIST = path.join("public", "dist");
const ENTRY = "src/Index.tsx";

/*
 * As the ingress compresses a file the App sends as it is: gzip at level 5,
 * from 1,000 bytes on (gzip_comp_level and gzip_min_length,
 * packages/Nginx/default.conf.template). It sends a shorter one as it is.
 */
const INGRESS_GZIP_LEVEL = 5;
const INGRESS_GZIP_MIN_BYTES = 1000;

// What the build writes beside a file it compresses, by the encoding's name.
const ENCODING_SUFFIXES = Object.fromEntries(
  ENCODINGS.map(({ encoding, suffix }) => {
    return [encoding, suffix];
  }),
);

// How many of a page's heaviest packages and folders a failure names.
const HEAVIEST_NAMED = 8;

/*
 * A page with less than this share of its ceiling left still passes, and
 * warns (a GitHub annotation, on the run and on the pull request): the
 * pages crept up to their ceilings through merges no one of which failed,
 * until the next small change to the sign-up page would have (issue
 * #7615). Warned, the creep shows before a pull request fails on it.
 */
const WARNING_HEADROOM_SHARE = 0.01;

const KIB = 1024;

/*
 * Tailwind's runtime and the reading direction it is configured with, by
 * the names the pages ask for them: what each page's <head> loaded, and the
 * browser ran, before the page could draw, until its frontend's build
 * compiled the stylesheet its pages link in their place (#12407). A line
 * names it beside the stylesheet; a frontend whose build wrote none is
 * counted with it, as its pages load it then. The build copies both into
 * TAILWIND_RUNTIME_FOLDER of every frontend, and compresses them with its
 * own files (copyTailwindAsset and tailwindAssetPaths,
 * Common/UI/esbuild-config.js).
 */
const TAILWIND_RUNTIME_NAMES = [
  "tailwind-3.4.5.js",
  "tailwind-reading-direction.js",
];
const TAILWIND_RUNTIME_FOLDER = path.join("public", "assets", "js");

/*
 * The pages, each with its frontend, the chunk its route loads - none for a
 * page its frontend's entry draws, which has no chunk of its own, and a
 * list, outermost first, for a page a route of another page loads - and its
 * ceiling in the bytes a browser is sent over https (sentBytes' brotli;
 * gzip level 5 until #12520, which the dates before it measured). Each
 * ceiling was set about 2% above the page's size on the date beside it,
 * built as the Compile workflow builds it: a fresh
 * `npm install` of Common and of each frontend. A checkout whose installs
 * differ - older ones, or packages linked from one frontend into another's
 * node_modules for development - can measure tens of KiB either way, so
 * measure in fresh installs before moving a ceiling. A page may also name
 * modules its first load leaves out (leavesOut, by their paths from
 * packages/), which the run fails on: one the ceiling's 2% would let back in
 * unnoticed (loadedLeftOut, #12645). A page of a frontend that has an
 * Enterprise Edition (ENTERPRISE_FRONTENDS) has an enterpriseCeiling as
 * well, which holds it where its build bundled ee/'s code, set the same way
 * from that build: the notes after its ceiling (#13475).
 */
const PAGES = [
  {
    frontend: "Accounts",
    page: "sign-in (/accounts/login)",
    route: "src/Pages/Login.tsx",
    // 2026-11-03: 1,264,535 bytes.
    // 2026-11-03: 1,119,050 bytes, loading the reader's language only (#5614).
    // 2026-11-03: 923,776 bytes, loading what it does not draw with where it is used (#5619).
    // 2026-11-04: 883,196 bytes, loading browser telemetry only where it is configured (#5619).
    // 2026-11-04: 786,737 bytes, loading code, Markdown and file fields only for a form that has one (#5619).
    // 2026-11-11: 773,606 bytes, hashing with crypto-js's SHA-256 alone, and loading the rules that set code apart in Arabic and Persian sentences only for those languages.
    // 2026-11-16: 727,932 bytes (783,588 on main that day, 4.8 KiB under 770 KiB), reading JSON and the Monitor model without every monitor type (#8821), and loading a rule's condition builder only for a rule's form (#7615).
    // 2026-11-23: 751,547 bytes, and the ceiling raised to about 2% above it. Since 17.1.0 (740,372 bytes) the form it draws asks the User model's lists which fields to draw and whether anybody may send it, and every model's lists are read with the product levels (#10289), with the product tables those read (5.4 KiB); the permissions they name, the levels' own among them (2.9 KiB); every date is written from OneUptime's time zone data, in the reader's language (1.6 KiB); any request may meet the refusal that waits for "confirm it's you" (#10155, 1.1 KiB); and the form's API client adds or takes off a list's single entries (0.9 KiB) and reads through a relation only what its reader may (0.5 KiB). The captcha loads only while the server asks for one (6.8 KiB), and the tables of no product not at all (1 KiB).
    // 2026-12-03: its <head> counted too (headAssets): the Tailwind stylesheet the Accounts build compiles, 19,006 bytes (18.6 KiB), which it links in place of Tailwind's runtime - 135,919 bytes (132.7 KiB) the page waited for, then ran, and no ceiling counted (#12407). The ceiling raised by the stylesheet and 1 KiB for the classes code adds to it.
    // 2026-12-03: counted as a browser is sent it (#12520): 653,799 bytes (638.5 KiB), the brotli the build writes, which every browser takes over https (#12392), where gzip level 5, which the ingress no longer sends a browser, counted 785,966 - 2.5 KiB under 770 KiB - and plain http's gzip level 9 counts 773,359. The ceiling about 2% above it.
    // 2026-12-03: 644,545 bytes (629.4 KiB), loading moment-timezone's time zone data from 1970 on (#12417): 9,360 bytes less; plain http's gzip counts 757,453, 16,087 less. The ceiling lowered to about 2% above it.
    // 2026-12-03: 632,376 bytes (617.6 KiB), the permissions' descriptions loaded only by the pages that show one (#12424): 12,141 bytes less; plain http's gzip counts 742,712, 14,772 less. The ceiling lowered to about 2% above it.
    // 2026-12-03: 624,907 bytes (610.3 KiB), OneUptime's wordmark an image file of its own, not base64 inside a script (#12421): 7,539 bytes less; plain http's gzip counts 733,676, 9,145 less. The page loads the file beside them, 4,893 bytes a browser keeps across deploys, and no ceiling counts an image. The ceiling lowered to about 2% above it.
    // 2026-12-03: 619,073 bytes (604.6 KiB), its scripts written in ES2020 as the source is, not rewritten for ES2017 (#12418): 5,948 bytes less; plain http's gzip counts 726,760, 6,905 less. The ceiling lowered to about 2% above it.
    // 2026-12-10: 578,783 bytes (565.2 KiB) in 97 files, typeorm's decorators alone, recording nothing (Common/UI/TypeOrmInBrowser.ts), not typeorm's whole browser build and the packages it brings, which no browser ran (#13475): 47,861 bytes and 2 files less; plain http's gzip counts 676,924, 57,209 less. The ceiling lowered to about 2% above it.
    ceiling: 577 * KIB,
  },
  {
    frontend: "Accounts",
    page: "sign-up (/accounts/register)",
    route: "src/Pages/Register.tsx",
    // 2026-11-03: 1,260,250 bytes.
    // 2026-11-03: 1,114,772 bytes, loading the reader's language only (#5614).
    // 2026-11-03: 929,191 bytes, loading what it does not draw with where it is used (#5619).
    // 2026-11-04: 887,494 bytes, loading browser telemetry only where it is configured (#5619).
    // 2026-11-04: 791,036 bytes, loading code, Markdown and file fields only for a form that has one (#5619).
    // 2026-11-11: 775,116 bytes, hashing with crypto-js's SHA-256 alone, and loading the rules that set code apart in Arabic and Persian sentences only for those languages.
    // 2026-11-16: 725,918 bytes (787,368 on main that day, 1.1 KiB under 770 KiB), reading JSON without every monitor type (#8821), loading a rule's condition builder only for a rule's form, and reading billing and the daily check-in from the page's configuration rather than the server's (#7615).
    // 2026-11-30: 744,902 bytes (727.4 KiB), and the ceiling raised to ~2% above it. Already at 724.5 KiB (0.5 KiB under 725 KiB) on main; moving i18next 23.16.8 -> 27.2.10 and react-i18next 15.7.4 -> 18.0.3 for GHSA-6jcc-5g8w-32mx (#10871) added ~2.9 KiB gzipped across every frontend.
    // 2026-12-03: its <head> counted too (headAssets): the Tailwind stylesheet the Accounts build compiles, 19,006 bytes (18.6 KiB), which it links in place of Tailwind's runtime - 135,919 bytes (132.7 KiB) the page waited for, then ran, and no ceiling counted (#12407). The ceiling raised by the stylesheet and 1 KiB for the classes code adds to it.
    // 2026-12-03: counted as a browser is sent it (#12520): 642,752 bytes (627.7 KiB), the brotli the build writes, which every browser takes over https (#12392), where gzip level 5, which the ingress no longer sends a browser, counted 773,862, and plain http's gzip level 9 counts 760,790. The ceiling about 2% above it.
    // 2026-12-03: 633,471 bytes (618.6 KiB), loading moment-timezone's time zone data from 1970 on (#12417): 9,404 bytes less; plain http's gzip counts 744,884, 16,092 less. The ceiling lowered to about 2% above it.
    // 2026-12-03: 621,313 bytes (606.8 KiB), the permissions' descriptions loaded only by the pages that show one (#12424): 12,095 bytes less; plain http's gzip counts 730,140, 14,767 less. The ceiling lowered to about 2% above it.
    // 2026-12-03: 613,846 bytes (599.5 KiB), OneUptime's wordmark an image file of its own, not base64 inside a script (#12421): 7,547 bytes less; plain http's gzip counts 721,108, 9,150 less. The page loads the file beside them, 4,893 bytes a browser keeps across deploys, and no ceiling counts an image. The ceiling lowered to about 2% above it.
    // 2026-12-03: 608,093 bytes (593.8 KiB), its scripts written in ES2020 as the source is, not rewritten for ES2017 (#12418): 5,880 bytes less; plain http's gzip counts 714,290, 6,811 less. The ceiling lowered to about 2% above it.
    // 2026-12-10: 567,105 bytes (553.8 KiB) in 97 files, typeorm's decorators alone, recording nothing (Common/UI/TypeOrmInBrowser.ts), not typeorm's whole browser build and the packages it brings, which no browser ran (#13475): 47,772 bytes and 2 files less; plain http's gzip counts 663,585, 57,207 less. The ceiling lowered to about 2% above it.
    ceiling: 565 * KIB,
  },
  {
    frontend: "StatusPage",
    page: "a status page",
    route: "src/Pages/Overview/Overview.tsx",
    // 2026-11-03: 1,362,136 bytes.
    // 2026-11-03: 1,271,934 bytes, loading the reader's language only (#5614).
    // 2026-11-03: 1,101,030 bytes, loading what it does not draw with where it is used (#5619).
    // 2026-11-04: 1,059,516 bytes, loading browser telemetry only where it is configured (#5619).
    // 2026-11-04: 967,395 bytes, loading code, Markdown and file fields only for a form that has one (#5619).
    // 2026-11-16: 927,460 bytes (982,809 on main that day, 0.2 KiB under 960 KiB), reading JSON and the Monitor model without every monitor type (#8821), and loading a rule's condition builder only for a rule's form (#7615).
    // 2026-11-20: 952,251 bytes, and the ceiling raised to about 2% above it. Since 17.0.0 (946,666 bytes) the page loads tzdata 2026f (moment-timezone 0.6.6, #9999), which every time it shows is converted with - 1.1 KiB, enough alone to take it over 925 KiB; the models its pages read, and those they name, grown with the features since (a Kubernetes node's disk, new settings of monitors, projects and teams, and their permissions: 2.6 KiB); and the layer every tooltip is drawn on (#9769), the words for a name a project already has (#9674) and the Android mark (1.8 KiB).
    // 2026-12-03: its <head> counted too (headAssets): the Tailwind stylesheet the status page build compiles, 26,508 bytes (25.9 KiB), which it links in place of Tailwind's runtime - 135,919 bytes (132.7 KiB) the page waited for, then ran, and no ceiling counted (#12407). A page whose own header, footer or JavaScript is served loads the runtime still, as it did. The ceiling raised by the stylesheet and 1 KiB for the classes code adds to it.
    // 2026-12-03: counted as a browser is sent it (#12520): 756,815 bytes (739.1 KiB), the brotli the build writes, which every browser takes over https (#12392), where gzip level 5, which the ingress no longer sends a browser, counted 935,989, and plain http's gzip level 9 counts 919,518. The ceiling about 2% above it.
    // 2026-12-03: 747,765 bytes (730.2 KiB), loading moment-timezone's time zone data from 1970 on (#12417): 9,478 bytes less; plain http's gzip counts 904,102, 16,106 less. The ceiling lowered to about 2% above it.
    // 2026-12-03: 736,086 bytes (718.8 KiB), the permissions' descriptions loaded only by the pages that show one (#12424): 12,347 bytes less; plain http's gzip counts 890,025, 14,691 less. The ceiling lowered to about 2% above it.
    // 2026-12-03: 729,789 bytes (712.7 KiB), its scripts written in ES2020 as the source is, not rewritten for ES2017 (#12418): 6,570 bytes less; plain http's gzip counts 882,377, 7,736 less. The ceiling lowered to about 2% above it.
    // 2026-12-04: 718,430 bytes (701.6 KiB), PermissionHelper's table in a module of its own, which only a page that shows a permission's title loads (#12645): 12,403 bytes less; plain http's gzip counts 863,921, 19,729 less. The ceiling lowered to about 2% above it.
    // 2026-12-10: 681,860 bytes (665.9 KiB) in 119 files, typeorm's decorators alone, recording nothing (Common/UI/TypeOrmInBrowser.ts), not typeorm's whole browser build and the packages it brings, which no browser ran (#13475): 47,849 bytes and 2 files less; plain http's gzip counts 820,023, 57,182 less. The ceiling lowered to about 2% above it.
    // 2026-12-31: 687,338 bytes (671.2 KiB) in 123 files, 701,020 (684.6 KiB) before the code of forms' requests and of service hours, which most pages have none of, loaded only where there is one.
    ceiling: 680 * KIB,
    /*
     * PermissionHelper's table, which a status page shows nothing of: some
     * 12 KiB, under the ceiling's 2%, were a module of its first load to
     * import it again (#12645). Nor the hours of a page that has no service
     * hours, or what follows a form's request up.
     */
    leavesOut: [
      "Common/Types/PermissionHelper.ts",
      "Common/Types/OnCallDutyPolicy/WorkingHours.ts",
      "Common/Types/Form/FormFollowUp.ts",
    ],
  },
  {
    frontend: "PublicDashboard",
    page: "a public dashboard",
    route: "src/Pages/DashboardView/DashboardViewPage.tsx",
    // 2026-11-03: 1,961,449 bytes.
    // 2026-11-03: 1,839,798 bytes, loading what it does not draw with where it is used (#5619).
    // 2026-11-04: 1,807,182 bytes, loading browser telemetry only where it is configured (#5619).
    // 2026-11-04: 1,720,563 bytes, loading code, Markdown and file fields only for a form that has one (#5619).
    // 2026-11-10: 1,535,455 bytes, loading the investigation drawer only when a chart opens it - a public dashboard never does - and the people picker only for a form that has one.
    // 2026-11-15: 1,497,302 bytes, loading a widget's settings only when they open - a public dashboard, which has no edit mode, never does - and the API client and a form's default names without the probe's and the lists' code.
    // 2026-11-16: 1,455,800 bytes (1,503,403 on main that day), reading JSON and the Monitor model without every monitor type (#8821), and loading a rule's condition builder only for a rule's form (#7615).
    // 2026-11-18: 1,315,342 bytes (1,443,146 on main that day), bundling one copy of recharts where Common's charts and the Dashboard's widgets each brought their own (#9335).
    // 2026-11-23: 1,377,224 bytes, and the ceiling raised to about 2% above it. Since 17.1.0 (1,329,669 bytes) its widgets draw more of their charts: a value axis stepped so no two ticks read alike, a PromQL query read as written (#6796), a retired cloud metric's query moved onto its successor, a Data Source widget's queries read in one place (about 12 KiB); the models they read have the product levels their lists are read with (#10289, 4.8 KiB), the permissions those name (2.8 KiB) and their resources' new fields (about 3 KiB); a dashboard that asks its visitors to sign in (#10250) words its sign-in pages in each of the 18 languages the page has every word of from its first render (Common/UI/Utils/VisitorLanguage: 6.4 KiB); every date is written from OneUptime's time zone data; and any request may meet the "confirm it's you" refusal (#10155, 1.1 KiB). The sign-in pages themselves load only when one is drawn (1.6 KiB), and the tables of no product not at all (1 KiB).
    // 2026-12-03: its <head> counted too (headAssets): the Tailwind stylesheet the public dashboard build compiles, 25,481 bytes (24.9 KiB), which it links in place of Tailwind's runtime - 135,919 bytes (132.7 KiB) the page waited for, then ran, and no ceiling counted (#12407). The ceiling has room for it: 877.5 KiB with it that day.
    // 2026-12-03: counted as a browser is sent it (#12520): 753,310 bytes (735.7 KiB), the brotli the build writes, which every browser takes over https (#12392), where gzip level 5, which the ingress no longer sends a browser, counted 899,031, and plain http's gzip level 9 counts 886,150. The ceiling about 2% above it again: it stayed at 1,375 KiB when code-splitting the widgets (2026-11-29) took a third off the page.
    // 2026-12-03: 744,159 bytes (726.7 KiB), loading moment-timezone's time zone data from 1970 on (#12417): 9,546 bytes less; plain http's gzip counts 870,301, 16,126 less. The ceiling lowered to about 2% above it.
    // 2026-12-03: 731,855 bytes (714.7 KiB), the permissions' descriptions loaded only by the pages that show one (#12424): 12,504 bytes less; plain http's gzip counts 855,642, 14,736 less. The ceiling lowered to about 2% above it.
    // 2026-12-03: 724,290 bytes (707.3 KiB), its scripts written in ES2020 as the source is, not rewritten for ES2017 (#12418): 7,776 bytes less; plain http's gzip counts 846,873, 8,899 less. The ceiling lowered to about 2% above it.
    // 2026-12-10: 683,521 bytes (667.5 KiB) in 130 files, typeorm's decorators alone, recording nothing (Common/UI/TypeOrmInBrowser.ts), not typeorm's whole browser build and the packages it brings, which no browser ran (#13475): 47,754 bytes and 2 files less; plain http's gzip counts 796,461, 57,213 less. The ceiling lowered to about 2% above it.
    // 2026-12-30: 697,710 bytes (681.4 KiB) in 138 files, with what loads its widgets' words in the language its visitor reads (#22102): 1,417 bytes more than main's 696,293 that day, which left 1.0 KiB under the ceiling; plain http's gzip counts 812,017, 1,755 more. The words are no part of it: one file of 49 to 56 KiB, which a visitor who reads English never asks for (Common/Tests/UI/PublicDashboardWidgetLocales.test.ts holds its size). The ceiling raised to about 2% above it.
    // 2026-12-30: 615,260 bytes (600.8 KiB) in 131 files, without what only editing a board needs, the forms and the permissions' table (#22197): 84,434 bytes and 7 files less; plain http's gzip counts 713,441, 101,109 less. The ceiling lowered to about 2% above it.
    ceiling: 613 * KIB,
    /*
     * What a visitor has no use for, and came with what a widget or the page
     * imports (#22197): the permissions' table (some 18 KiB, by way of the
     * forms), every form, and what only editing a board shows - the catalog
     * of widgets and their pictures.
     */
    leavesOut: [
      "Common/Types/PermissionHelper.ts",
      "Common/UI/Components/Forms/BasicForm.tsx",
      "App/FeatureSet/Dashboard/src/Components/Dashboard/Toolbar/WidgetCatalog.ts",
      "App/FeatureSet/Dashboard/src/Components/Dashboard/Toolbar/WidgetVisualPreview.tsx",
    ],
  },
  {
    frontend: "Dashboard",
    page: "a project's home (/dashboard/:projectId/home)",
    /*
     * Home, a file of its own as every other page is, which src/App.tsx asks
     * for as the app starts where the address is Home's. Until #22229 the
     * entry drew it, and every page loaded it first: the notes before that
     * one measure the entry alone.
     */
    route: "src/Pages/Home/Home.tsx",
    // 2026-12-03: first held to a ceiling (#12415): 2,192,183 bytes (2140.8 KiB) in 549 files as a browser is sent them over https, the entry 178,102 of it and its <head>'s Tailwind stylesheet 30,981; plain http's gzip counts 2,589,039. The ceiling about 2% above it. Every page of the Dashboard loads this before its own: a page a route loads lazily adds its route's chunks to it.
    // 2026-12-03: 2,183,448 bytes (2132.3 KiB), loading moment-timezone's time zone data from 1970 on (#12417): 9,017 bytes less; plain http's gzip counts 2,573,706, 16,004 less. The ceiling lowered to about 2% above it.
    // 2026-12-03: 2,197,020 bytes (2145.5 KiB) in 578 files, the monitors' pages loading when they are first opened (#12616): the same 2,416 modules, but the ones those pages share with it are cut into 29 more files, 13,696 bytes more; plain http's gzip counts 2,587,022, 13,383 more. The ceiling kept, 29.5 KiB above it.
    // 2026-12-03: 2,186,093 bytes (2134.9 KiB), the permissions' descriptions loaded only by the pages that show one (#12424): 11,437 bytes less; plain http's gzip counts 2,573,540, 13,903 less. The ceiling kept, 40.1 KiB above it.
    // 2026-12-03: 1,609,787 bytes (1572.1 KiB) in 490 files, the command palette and Ask AI each a file of their own, fetched once the page has settled or at once when one is opened before then (#12412), and with them what only they imported, most of it every kind of monitor's alert templates and metric catalogs, which Ask AI's guided-setup links brought: 577,063 bytes and 89 files less; plain http's gzip counts 1,871,945, 701,990 less. The ceiling lowered to about 2% above it.
    // 2026-12-03: 1,600,152 bytes (1562.6 KiB), OneUptime's wordmark and mark image files of their own, not base64 inside a script (#12421): 10,081 bytes less; plain http's gzip counts 1,860,879, 11,914 less. The header loads the one it draws beside them, the wordmark's 4,893 bytes or the mark's 1,788, which a browser keeps across deploys, and no ceiling counts an image. The ceiling lowered to about 2% above it.
    // 2026-12-03: 1,588,384 bytes (1551.2 KiB), its scripts written in ES2020 as the source is, not rewritten for ES2017 (#12418): 12,015 bytes less; plain http's gzip counts 1,846,797, 14,217 less. The ceiling lowered to about 2% above it.
    // 2026-12-10: 1,550,163 bytes (1513.8 KiB) in 510 files, typeorm's decorators alone, recording nothing (Common/UI/TypeOrmInBrowser.ts), not typeorm's whole browser build and the packages it brings, which no browser ran (#13475): 47,696 bytes and 2 files less; plain http's gzip counts 1,801,218, 57,054 less. The ceiling lowered to about 2% above it.
    // 2026-12-10: 1,536,263 bytes (1500.3 KiB) in 509 files, the server setup card a file of its own, which Home loads for a master admin of a self-hosted server alone, and with it the server's setup checklist, which nobody else's page draws (#13475): 13,900 bytes and 1 file less; plain http's gzip counts 1,784,530, 16,688 less. The ceiling lowered to about 2% above it.
    // 2026-12-30: 1,519,066 bytes (1483.5 KiB) in 528 files, a repository's model no longer bringing the review of its pull requests, and with it Data Security's catalog of checks and types; the words of Code's tasks no longer those of a repository's settings; and Home's link to Fleet no longer Fleet's list: 40.4 KiB less than that day's main; plain http's gzip counts 1,764,199. The ceiling lowered to about 2% above it.
    // 2026-12-30: 1,499,973 bytes (1464.8 KiB) in 538 files, a file of its own, no longer in the entry that every page loads, and without the dialog of a test page, which an invited member's first steps load, and who may dismiss a finding, of which it says the sentence alone (#22229): 45,105 bytes and 9 files less; plain http's gzip counts 1,738,916, 52,471 less. The ceiling lowered to about 2% above it.
    ceiling: 1495 * KIB,
    // 2026-12-10: first held to a ceiling as the Enterprise Edition, built as the Enterprise image builds it (ONEUPTIME_EDITION=enterprise, #13475): 1,547,246 bytes (1511.0 KiB) in 519 files as a browser is sent them over https, 10,931 more than the Community Edition's, the entry 95,095 of it and its <head>'s Tailwind stylesheet 31,087; plain http's gzip counts 1,797,001. The ceiling about 2% above it.
    // 2026-12-30: 1,530,510 bytes (1494.6 KiB) in 539 files, 40.1 KiB less, as the Community Edition's; plain http's gzip counts 1,777,084. The ceiling lowered to about 2% above it.
    // 2026-12-30: 1,510,860 bytes (1475.4 KiB) in 547 files, as the Community Edition's (#22229): 45,456 bytes and 11 files less; plain http's gzip counts 1,750,938, 53,341 less. The ceiling lowered to about 2% above it.
    enterpriseCeiling: 1505 * KIB,
    /*
     * The server's setup checklist, which only the server setup card
     * reads, and which Home loads with the card for a master admin of a
     * self-hosted server alone (src/Components/ServerSetup/
     * LazyServerSetupCard.tsx): some 13 KiB, under the ceiling's 2%, were a
     * module of the entry to import it again (#13475). And Data Security's
     * catalog of checks, some 15 KiB with its catalog of data types: until
     * 2026-12-30 a code repository's model brought it to every page. And
     * two of some 25 KiB each, which came with Home until #22229: the
     * dialog of a test page, which an invited member's first steps ask for
     * as they draw (src/Components/Home/MemberFirstSteps/
     * MemberFirstSteps.tsx), and who may dismiss a finding, read from some
     * thirty models, of which Home says the sentence alone
     * (src/Components/SetupHealth/SetupHealthFindingSentence.tsx).
     */
    leavesOut: [
      "Common/Types/ServerSetup/ServerSetupChecklist.ts",
      "Common/Types/DataSecurity/DataSecurityCheckCatalog.ts",
      "App/FeatureSet/Dashboard/src/Components/OnCallTestPage/SendTestPageModal.tsx",
      "App/FeatureSet/Dashboard/src/Components/SetupHealth/SetupHealthDismissalGate.ts",
    ],
  },
  {
    frontend: "Dashboard",
    page: "a project's monitors (/dashboard/:projectId/monitors)",
    // The list, which App.tsx loads as an area of its own, not the monitors' routes (#12722).
    route: "src/Pages/Monitor/Monitors.tsx",
    // 2026-12-03: first held to a ceiling (#12415): 4,171,252 bytes (4073.5 KiB) in 978 files as a browser is sent them over https, the entry 178,102 of it and its <head>'s Tailwind stylesheet 30,981; plain http's gzip counts 4,873,284. The ceiling about 2% above it. Its route brings every page of a monitor's with it (src/Routes/MonitorsRoutes.tsx imports them statically): 1,979,069 bytes more than a project's home.
    // 2026-12-03: 4,162,659 bytes (4065.1 KiB), loading moment-timezone's time zone data from 1970 on (#12417): 9,178 bytes less; plain http's gzip counts 4,858,032, 15,817 less. The ceiling lowered to about 2% above it.
    // 2026-12-03: 2,538,429 bytes (2478.9 KiB) in 689 files, loading each page but the list when it is first opened (#12616): 1,624,266 bytes and 289 files less; plain http's gzip counts 2,970,444, 1,887,377 less. The ceiling lowered to about 2% above it. Its route brings the list and a monitor's frame; a monitor's tabs, create, guided setup, the settings, the workspace connections and the Developer pages each load when opened.
    // 2026-12-03: 2,505,211 bytes (2446.5 KiB) in 686 files, react-beautiful-dnd and the react-redux it runs on loaded by the first list that drags, not with the column picker and the cards view every table imports (#12416): 33,586 bytes and 3 files less; plain http's gzip counts 2,932,645, 37,877 less. The ceiling lowered to about 2% above it.
    // 2026-12-03: 2,493,629 bytes (2435.2 KiB), the permissions' descriptions loaded only by the pages that show one (#12424): 11,411 bytes less; plain http's gzip counts 2,918,859, 13,922 less. The ceiling lowered to about 2% above it.
    // 2026-12-03: 1,933,164 bytes (1887.9 KiB) in 607 files, the command palette and Ask AI each a file of their own, fetched once the page has settled or at once when one is opened before then (#12412), and with them what only they imported, most of it every kind of monitor's alert templates and metric catalogs, which Ask AI's guided-setup links brought: 561,717 bytes and 80 files less; plain http's gzip counts 2,234,477, 685,277 less. The ceiling lowered to about 2% above it.
    // 2026-12-03: 1,923,558 bytes (1878.5 KiB), OneUptime's wordmark and mark image files of their own, not base64 inside a script (#12421): 10,026 bytes less; plain http's gzip counts 2,223,468, 11,922 less. The header loads the one it draws beside them, the wordmark's 4,893 bytes or the mark's 1,788, which a browser keeps across deploys, and no ceiling counts an image. The ceiling lowered to about 2% above it.
    // 2026-12-03: 1,906,446 bytes (1861.8 KiB), its scripts written in ES2020 as the source is, not rewritten for ES2017 (#12418): 17,426 bytes less; plain http's gzip counts 2,202,996, 20,610 less. The ceiling lowered to about 2% above it.
    // 2026-12-03: 1,881,274 bytes (1837.2 KiB) in 605 files, Import JSON's dialog loaded when it is opened, not with every table, and with it its code editor and the YAML reader the editor checks with (#12634): 24,829 bytes and 3 files less; plain http's gzip counts 2,175,000, 28,114 less. The ceiling lowered to about 2% above it.
    // 2026-12-03: 1,852,857 bytes (1809.4 KiB) in 604 files, highlight.js and the grammars a code block colours code with loaded the first time one shows code, not with every table, list and record's card, which draw their fields through Detail (#12635): 28,417 bytes and 1 file less; plain http's gzip counts 2,142,781, 32,219 less. The ceiling lowered to about 2% above it.
    // 2026-12-04: 1,848,562 bytes (1805.2 KiB) in 597 files, the list loaded by App.tsx as a page of its own, without the monitors' routes, which bring a monitor's frame and every other page's route (#12722): 12,114 bytes and 11 files less; plain http's gzip counts 2,136,774, 13,790 less. The ceiling lowered to about 2% above it.
    // 2026-12-10: 1,785,455 bytes (1743.6 KiB) in 607 files, typeorm's decorators alone, recording nothing (Common/UI/TypeOrmInBrowser.ts), not typeorm's whole browser build and the packages it brings, which no browser ran (#13475): 47,697 bytes and 2 files less; plain http's gzip counts 2,064,613, 57,069 less. The ceiling lowered to about 2% above it.
    // 2026-12-10: 1,771,505 bytes (1730.0 KiB) in 606 files, the server setup card a file of its own, which Home loads for a master admin of a self-hosted server alone, and with it the server's setup checklist, which nobody else's page draws (#13475): 13,950 bytes and 1 file less; plain http's gzip counts 2,047,919, 16,694 less. The ceiling lowered to about 2% above it.
    // 2026-12-30: 1,770,022 bytes (1728.5 KiB) in 634 files, what a project's home no longer loads, and the model of the security events, which only a resource's pages ask for: 44.5 KiB less than that day's main, which was 8.0 KiB over the ceiling; plain http's gzip counts 2,045,336. The ceiling lowered to about 2% above it.
    // 2026-12-30: 1,608,219 bytes (1570.5 KiB) in 584 files, without Home, which every page loaded with the Dashboard's entry, and without what reads a rule's conditions, which loads with a list of rules (#22229): 187,878 bytes and 69 files less; plain http's gzip counts 1,856,783, 215,799 less. The ceiling lowered to about 2% above it.
    ceiling: 1602 * KIB,
    // 2026-12-10: first held to a ceiling as the Enterprise Edition, built as the Enterprise image builds it (ONEUPTIME_EDITION=enterprise, #13475): 1,781,780 bytes (1740.0 KiB) in 615 files as a browser is sent them over https, 10,299 more than the Community Edition's, the entry 95,095 of it and its <head>'s Tailwind stylesheet 31,087; plain http's gzip counts 2,059,719. The ceiling about 2% above it.
    // 2026-12-30: 1,780,632 bytes (1738.9 KiB) in 644 files, 44.0 KiB less, as the Community Edition's; plain http's gzip counts 2,057,462. The ceiling lowered to about 2% above it.
    // 2026-12-30: 1,617,939 bytes (1580.0 KiB) in 591 files, as the Community Edition's (#22229): 188,748 bytes and 72 files less; plain http's gzip counts 1,867,587, 217,151 less. The ceiling lowered to about 2% above it.
    enterpriseCeiling: 1612 * KIB,
    /*
     * Home, which every page would load again were a module of the entry to
     * import it, as src/App.tsx did until #22229; and the engine that reads
     * and matches a rule's conditions, some 12 KiB with its fields, under
     * the ceiling's 2%, which came with every list, and which a list of
     * rules alone needs (Common/UI/Components/RuleCriteria/
     * LazyRuleCriteriaTable.tsx).
     */
    leavesOut: [
      "App/FeatureSet/Dashboard/src/Pages/Home/Home.tsx",
      "Common/Utils/Rules/RuleCriteriaMatcher.ts",
    ],
  },
  /*
   * A monitor's pages, which the monitors' routes load when one is first
   * opened (#12616): the page's own chunk after the routes' - a monitor's
   * frame, which the routes bring, and since #12722 not the list - as a
   * browser loads them.
   * Creating a monitor is a new person's first hour; and #12633 took 378 to
   * 545 KB off these two, loading a step's form when it is drawn, which
   * only the test that builds a monitor step holds (MonitorStepFormsFirstLoadBuild):
   * these ceilings hold the rest of what they load.
   */
  {
    frontend: "Dashboard",
    page: "a new monitor (/dashboard/:projectId/monitors/create)",
    route: ["src/Routes/MonitorsRoutes.tsx", "src/Pages/Monitor/Create.tsx"],
    // 2026-12-04: first held to a ceiling (#12633): 2,677,724 bytes (2615.0 KiB) in 841 files as a browser is sent them over https, the entry 95,366 of it and its <head>'s Tailwind stylesheet 31,011; plain http's gzip counts 3,085,228. The ceiling about 2% above it.
    // 2026-12-04: 2,588,415 bytes (2527.7 KiB) in 797 files, the monitors' routes no longer bringing the list's code (#12722): 91,152 bytes and 44 files less; plain http's gzip counts 2,985,337, 101,823 less. The ceiling lowered to about 2% above it.
    // 2026-12-10: 2,554,081 bytes (2494.2 KiB) in 814 files, typeorm's decorators alone, recording nothing (Common/UI/TypeOrmInBrowser.ts), not typeorm's whole browser build and the packages it brings, which no browser ran (#13475): 47,541 bytes and 2 files less; plain http's gzip counts 2,946,037, 57,026 less. The ceiling lowered to about 2% above it.
    // 2026-12-10: 2,540,169 bytes (2480.6 KiB) in 813 files, the server setup card a file of its own, which Home loads for a master admin of a self-hosted server alone, and with it the server's setup checklist, which nobody else's page draws (#13475): 13,912 bytes and 1 file less; plain http's gzip counts 2,929,379, 16,658 less. The ceiling lowered to about 2% above it.
    // 2026-12-30: 2,537,733 bytes (2478.3 KiB) in 847 files, what a project's home no longer loads: 37.1 KiB less than that day's main; plain http's gzip counts 2,924,693. The ceiling lowered to about 2% above it.
    // 2026-12-30: 2,421,448 bytes (2364.7 KiB) in 810 files, without Home, which every page loaded with the Dashboard's entry (#22229): 139,019 bytes and 55 files less; plain http's gzip counts 2,787,978, 160,376 less. The ceiling lowered to about 2% above it.
    ceiling: 2412 * KIB,
    // 2026-12-10: first held to a ceiling as the Enterprise Edition, built as the Enterprise image builds it (ONEUPTIME_EDITION=enterprise, #13475): 2,550,819 bytes (2491.0 KiB) in 822 files as a browser is sent them over https, 10,806 more than the Community Edition's, the entry 95,095 of it and its <head>'s Tailwind stylesheet 31,087; plain http's gzip counts 2,941,219. The ceiling about 2% above it.
    // 2026-12-30: 2,548,534 bytes (2488.8 KiB) in 857 files, 36.8 KiB less, as the Community Edition's; plain http's gzip counts 2,936,867. The ceiling lowered to about 2% above it.
    // 2026-12-30: 2,431,559 bytes (2374.6 KiB) in 818 files, as the Community Edition's (#22229): 139,673 bytes and 57 files less; plain http's gzip counts 2,799,054, 161,480 less. The ceiling lowered to about 2% above it.
    enterpriseCeiling: 2423 * KIB,
  },
  {
    frontend: "Dashboard",
    page: "a monitor's criteria (/dashboard/:projectId/monitors/:id/criteria)",
    route: [
      "src/Routes/MonitorsRoutes.tsx",
      "src/Pages/Monitor/View/Criteria.tsx",
    ],
    // 2026-12-04: first held to a ceiling (#12633): 2,773,002 bytes (2708.0 KiB) in 857 files as a browser is sent them over https, the entry 95,366 of it and its <head>'s Tailwind stylesheet 31,011; plain http's gzip counts 3,202,553. The ceiling about 2% above it.
    // 2026-12-04: 2,678,738 bytes (2616.0 KiB) in 811 files, the monitors' routes no longer bringing the list's code (#12722): 96,144 bytes and 46 files less; plain http's gzip counts 3,097,212, 107,269 less. The ceiling lowered to about 2% above it.
    // 2026-12-10: 2,633,740 bytes (2572.0 KiB) in 830 files, typeorm's decorators alone, recording nothing (Common/UI/TypeOrmInBrowser.ts), not typeorm's whole browser build and the packages it brings, which no browser ran (#13475): 47,401 bytes and 2 files less; plain http's gzip counts 3,045,546, 57,032 less. The ceiling lowered to about 2% above it.
    // 2026-12-10: 2,619,781 bytes (2558.4 KiB) in 829 files, the server setup card a file of its own, which Home loads for a master admin of a self-hosted server alone, and with it the server's setup checklist, which nobody else's page draws (#13475): 13,959 bytes and 1 file less; plain http's gzip counts 3,028,872, 16,674 less. The ceiling lowered to about 2% above it.
    // 2026-12-30: 2,627,216 bytes (2565.6 KiB) in 872 files, what a project's home no longer loads: 40.0 KiB less than that day's main; plain http's gzip counts 3,035,540. The ceiling kept, 44.4 KiB above it.
    // 2026-12-30: 2,500,919 bytes (2442.3 KiB) in 828 files, without Home, which every page loaded with the Dashboard's entry (#22229): 149,135 bytes and 62 files less; plain http's gzip counts 2,887,379, 171,819 less. The ceiling lowered to about 2% above it.
    ceiling: 2492 * KIB,
    // 2026-12-10: first held to a ceiling as the Enterprise Edition, built as the Enterprise image builds it (ONEUPTIME_EDITION=enterprise, #13475): 2,630,430 bytes (2568.8 KiB) in 838 files as a browser is sent them over https, 10,780 more than the Community Edition's, the entry 95,095 of it and its <head>'s Tailwind stylesheet 31,087; plain http's gzip counts 3,040,719. The ceiling about 2% above it.
    // 2026-12-30: 2,638,092 bytes (2576.3 KiB) in 882 files, 39.6 KiB less, as the Community Edition's; plain http's gzip counts 3,047,729. The ceiling kept, 44.7 KiB above it.
    // 2026-12-30: 2,511,111 bytes (2452.3 KiB) in 836 files, as the Community Edition's (#22229): 149,766 bytes and 64 files less; plain http's gzip counts 2,898,518, 172,944 less. The ceiling lowered to about 2% above it.
    enterpriseCeiling: 2502 * KIB,
  },
  {
    frontend: "AdminDashboard",
    page: "Users, where /admin lands (/admin/users)",
    /*
     * Init, which /admin opens on and which sends a master admin to Users
     * once the server is set up and OneUptime Health finds nothing to fix,
     * then Users: each page a file of its own, loaded when it is first
     * opened (src/App.tsx). Until 2026-12-08 the entry drew every page and
     * loaded none lazily, and this was "any page (/admin)": the notes before
     * that date measure every page together.
     */
    route: ["src/Pages/Init/Init.tsx", "src/Pages/Users/Index.tsx"],
    // 2026-12-03: first held to a ceiling (#12415): 1,321,254 bytes (1290.3 KiB) in 133 files as a browser is sent them over https, the entry 324,043 of it and its <head>'s Tailwind stylesheet 17,538; plain http's gzip counts 1,568,881. The ceiling about 2% above it.
    // 2026-12-03: 1,312,318 bytes (1281.6 KiB), loading moment-timezone's time zone data from 1970 on (#12417): 8,628 bytes less; plain http's gzip counts 1,553,300, 16,140 less. The ceiling lowered to about 2% above it.
    // 2026-12-03: 1,282,662 bytes (1252.6 KiB) in 132 files, react-beautiful-dnd and the react-redux it runs on loaded by the first list that drags, not with the column picker and the cards view every table imports (#12416): 33,125 bytes and 1 file less; plain http's gzip counts 1,520,464, 37,674 less. The ceiling lowered to about 2% above it.
    // 2026-12-03: 1,271,143 bytes (1241.4 KiB), the permissions' descriptions loaded only by the pages that show one (#12424): 12,198 bytes less; plain http's gzip counts 1,507,007, 13,985 less. The ceiling lowered to about 2% above it.
    // 2026-12-03: 1,263,675 bytes (1234.1 KiB), OneUptime's wordmark an image file of its own, not base64 inside a script (#12421): 7,715 bytes less; plain http's gzip counts 1,497,540, 9,868 less. The page loads the file beside them, 4,893 bytes a browser keeps across deploys, and no ceiling counts an image. The ceiling lowered to about 2% above it.
    // 2026-12-03: 1,249,448 bytes (1220.2 KiB), its scripts written in ES2020 as the source is, not rewritten for ES2017 (#12418): 14,248 bytes less; plain http's gzip counts 1,480,146, 17,455 less. The ceiling lowered to about 2% above it.
    // 2026-12-03: 1,225,192 bytes (1196.5 KiB) in 136 files, Import JSON's dialog loaded when it is opened, not with every table, and with it its code editor and the YAML reader the editor checks with (#12634): 24,432 bytes less, in 4 files more, the modules the dialog shares with the page cut into files of their own; plain http's gzip counts 1,452,408, 27,810 less. The ceiling lowered to about 2% above it.
    // 2026-12-03: 1,196,160 bytes (1168.1 KiB) in 135 files, highlight.js and the grammars a code block colours code with loaded the first time one shows code, not with every table, list and record's card, which draw their fields through Detail (#12635): 29,032 bytes and 1 file less; plain http's gzip counts 1,420,296, 32,112 less. The ceiling lowered to about 2% above it.
    // 2026-12-08: 914,165 bytes (892.7 KiB) in 171 files, every page a file of its own, which loads when it is first opened (src/App.tsx), and this line the page /admin lands on, Init and then Users: 422,192 bytes less than every page together, as this line measured them that day, 1,336,357 bytes (1305.0 KiB) in 82 files, 113.0 KiB over the ceiling, which the pages OneUptime Health and Settings gained in 18.5.0 had taken them past; plain http's gzip counts 1,062,812, 573,418 less. The ceiling lowered to about 2% above it.
    // 2026-12-10: 866,595 bytes (846.3 KiB) in 169 files, typeorm's decorators alone, recording nothing (Common/UI/TypeOrmInBrowser.ts), not typeorm's whole browser build and the packages it brings, which no browser ran (#13475): 47,722 bytes and 2 files less; plain http's gzip counts 1,005,706, 57,214 less. The ceiling lowered to about 2% above it.
    // 2026-12-30: 891,762 bytes (870.9 KiB) in 181 files, most of what came on top who created each record, which every list shows as columns and a filter (#22020): 25,167 bytes and 12 files more than on 2026-12-10; plain http's gzip counts 1,032,609. The models that name a record's creators load when a record needs them, and neither a person's avatar brings the on-call schedules' model any more nor an invitation link's words its dialog: 5.0 KiB less than that day's main. The ceiling raised to about 2% above it.
    // 2026-12-30: 859,365 bytes (839.2 KiB) in 184 files, without the rules of the server's setup, of which /admin asks only whether a step is open, and without what reads a rule's conditions, which loads with a list of rules (#22229): 32,966 bytes less, in 3 files more; plain http's gzip counts 992,684, 37,912 less. The ceiling lowered to about 2% above it.
    ceiling: 857 * KIB,
    // 2026-12-10: first held to a ceiling as the Enterprise Edition, built as the Enterprise image builds it (ONEUPTIME_EDITION=enterprise, #13475): 885,531 bytes (864.8 KiB) in 190 files as a browser is sent them over https, 19,028 more than the Community Edition's, the entry 54,153 of it and its <head>'s Tailwind stylesheet 18,167; plain http's gzip counts 1,025,892. The ceiling about 2% above it.
    // 2026-12-30: 910,728 bytes (889.4 KiB) in 201 files, who created each record (#22020), as the Community Edition's: 25,197 bytes and 11 files more than on 2026-12-10; plain http's gzip counts 1,053,072. The ceiling raised to about 2% above it.
    // 2026-12-30: 877,568 bytes (857.0 KiB) in 203 files, as the Community Edition's (#22229): 33,714 bytes less, in 2 files more; plain http's gzip counts 1,012,475, 38,590 less. The ceiling lowered to about 2% above it.
    enterpriseCeiling: 875 * KIB,
    /*
     * The engine that reads and matches a rule's conditions, as the
     * Dashboard's monitors leave it out; and the rules of the server's
     * setup, some 14 KiB, which came with the one question /admin asks of
     * them until #22229 (Common/UI/Utils/ServerSetupChecklistRequest.ts).
     */
    leavesOut: [
      "Common/Utils/Rules/RuleCriteriaMatcher.ts",
      "Common/Types/ServerSetup/ServerSetupChecklist.ts",
    ],
  },
  {
    frontend: "AdminDashboard",
    page: "OneUptime Health (/admin/health)",
    /*
     * Init, then OneUptime Health, where /admin lands while a check finds
     * something to fix: the area most of what the Admin Dashboard gained in
     * 18.5.0 is in.
     */
    route: ["src/Pages/Init/Init.tsx", "src/Pages/Health/Index.tsx"],
    // 2026-12-08: first held to a ceiling of its own: 905,902 bytes (884.7 KiB) in 167 files as a browser is sent them over https, the entry 61,854 of it and its <head>'s Tailwind stylesheet 17,462; plain http's gzip counts 1,057,860. The ceiling about 2% above it.
    // 2026-12-10: 859,180 bytes (839.0 KiB) in 165 files, typeorm's decorators alone, recording nothing (Common/UI/TypeOrmInBrowser.ts), not typeorm's whole browser build and the packages it brings, which no browser ran (#13475): 47,863 bytes and 2 files less; plain http's gzip counts 1,001,765, 57,236 less. The ceiling lowered to about 2% above it.
    // 2026-12-30: 761,575 bytes (743.7 KiB) in 148 files: 95.3 KiB less since each group of cards has a page of its own (#13558); plain http's gzip counts 886,861. The ceiling lowered to about 2% above it.
    // 2026-12-30: 764,758 bytes (746.8 KiB) in 152 files, /admin's one question about the server's setup cut from the checklist this page reads (#22229): 2,250 bytes and 4 files more; plain http's gzip counts 887,149, 1,783 more. The ceiling kept, 12.2 KiB above it.
    ceiling: 759 * KIB,
    // 2026-12-10: first held to a ceiling as the Enterprise Edition, built as the Enterprise image builds it (ONEUPTIME_EDITION=enterprise, #13475): 878,344 bytes (857.8 KiB) in 186 files as a browser is sent them over https, 19,033 more than the Community Edition's, the entry 54,153 of it and its <head>'s Tailwind stylesheet 18,167; plain http's gzip counts 1,021,861. The ceiling about 2% above it.
    // 2026-12-30: 779,938 bytes (761.7 KiB) in 168 files, 96.1 KiB less, as the Community Edition's; plain http's gzip counts 906,656. The ceiling lowered to about 2% above it.
    // 2026-12-30: 783,114 bytes (764.8 KiB) in 172 files, as the Community Edition's (#22229): 2,105 bytes and 4 files more; plain http's gzip counts 906,973, 1,753 more. The ceiling kept, 12.2 KiB above it.
    enterpriseCeiling: 777 * KIB,
  },
];

/*
 * What a reader of a language but English loads of its words before the
 * Dashboard's first render: the language's core (#12408). The Dashboard
 * loaded each language whole before its first render, 2.1-2.7 MB gzipped
 * of every page's words; a production build ships each in parts, its core
 * - what the first load can draw, and what the server can send - and the
 * words only an area draws, which load with the area
 * (Common/UI/esbuild-locale-areas.js). One ceiling holds every language's
 * core, as a browser is sent it over https (sentBytes): what a change adds
 * to them, it adds to each.
 */
const LANGUAGE_CORES = [
  {
    frontend: "Dashboard",
    // Where its languages are: a chunk for each <code>.json, but English's.
    locales: "src/Locales",
    fallbackLanguage: "en",
    // 2026-12-03: 827,760 (Norwegian) to 1,113,777 bytes (Persian), the ceiling about 2% above the heaviest; German 978,784 bytes and Japanese 1,071,991, which loaded 2,363 KiB and 2,558 KiB whole before.
    // 2026-12-03: counted as a browser is sent it (#12520): 588,174 (Simplified Chinese) to 808,436 bytes (Persian), the brotli the build writes, which every browser takes over https (#12392), where gzip level 5, which the ingress no longer sends a browser, counted 829,124 (Norwegian) to 1,114,985 (Persian), and plain http's gzip level 9 counts up to 1,099,703 (Persian). The ceiling about 2% above the heaviest.
    // 2026-12-03: 583,800 (Simplified Chinese) to 803,053 bytes (Persian), the guided setups' words loading with their pages, not before every page's first render with Ask AI's panel, which read the setups' ids from the setups (#12412): 5,463 (Japanese) to 6,885 bytes (Hindi) less a language; plain http's gzip counts up to 1,092,733 (Persian), 9,432 less. The ceiling lowered to about 2% above the heaviest.
    // 2026-12-03: 520,239 (Simplified Chinese) to 603,291 bytes (Arabic), the 2,547 sentences no code spells any more taken out of every locale (#12562, npm run i18n:unspelled): about 64 KB (Korean) to 201 KB (Persian) less a language, German about 96 KB, whose core's JSON went from 3,426,983 to 2,917,724 bytes; plain http's gzip counts up to 905,396 (Persian), about 187 KB less. The ceiling lowered to about 2% above the heaviest.
    // 2026-12-04: 500,895 (Simplified Chinese) to 581,904 bytes (Arabic), the command palette's and Ask AI's words loading with them, each an area of its own, not before every page's first render (#12651): 19,555 (Korean) to 22,270 bytes (Russian) less a language; plain http's gzip counts up to 872,605 (Persian), 33,285 less. The ceiling lowered to about 2% above the heaviest.
    // 2026-12-30: 497,167 (Simplified Chinese) to 573,636 bytes (Arabic), the words of a pull request's production review, of a repository's settings and of Fleet loading with their own pages, not before every page's first render: 9.3 KiB less for Arabic than that day's main; plain http's gzip counts up to 860,817 (Persian). The ceiling lowered to about 2% above the heaviest.
    // 2026-12-30: 482,652 (Simplified Chinese) to 551,021 bytes (Arabic), Home's words loading with Home, no longer before every page's first render (#22229): 18,813 (Simplified Chinese) to 21,752 bytes (Persian) less a language; plain http's gzip counts up to 823,697 (Persian), 35,663 less. The ceiling lowered to about 2% above the heaviest.
    ceiling: 549 * KIB,
    // 2026-12-10: first held to a ceiling as the Enterprise Edition, built as the Enterprise image builds it (ONEUPTIME_EDITION=enterprise, #13475): 510,526 (Simplified Chinese) to 591,929 bytes (Arabic), each core holding what ee/'s code spells as well; plain http's gzip counts up to 888,119 (Persian). The ceiling about 2% above the heaviest.
    // 2026-12-30: 508,238 (Simplified Chinese) to 585,815 bytes (Arabic), as the Community Edition's; plain http's gzip counts up to 880,371 (Persian). The ceiling lowered to about 2% above the heaviest.
    // 2026-12-30: 495,937 (Simplified Chinese) to 565,651 bytes (Arabic), as the Community Edition's (#22229): 16,563 (Simplified Chinese) to 19,555 bytes (Persian) less a language; plain http's gzip counts up to 847,292 (Persian), 31,593 less. The ceiling lowered to about 2% above the heaviest.
    enterpriseCeiling: 564 * KIB,
  },
];

// The output file esbuild built from an entry point (the entry, or a route).
function outputFor(metafile, entryPoint) {
  const found = Object.entries(metafile.outputs).find(([, output]) => {
    return output.entryPoint === entryPoint;
  });

  if (!found) {
    throw new Error(
      `No output was built from ${entryPoint}: has it moved? Update PAGES in ${path.basename(__filename)}.`,
    );
  }

  return found[0];
}

/*
 * Every output the browser fetches before the page draws: the starting
 * outputs and everything they import statically, transitively. A dynamic
 * import is fetched when the code asks for it, so it is left out.
 */
function firstLoadOutputs(metafile, starts) {
  const seen = new Set();
  const waiting = [...starts];

  while (waiting.length > 0) {
    const file = waiting.pop();

    if (seen.has(file)) {
      continue;
    }

    seen.add(file);

    for (const imported of metafile.outputs[file].imports) {
      if (
        imported.kind === "import-statement" &&
        !imported.external &&
        metafile.outputs[imported.path]
      ) {
        waiting.push(imported.path);
      }
    }
  }

  return Array.from(seen).sort();
}

/*
 * What a browser is sent for one file of a production build (#12520). The
 * build writes its brotli and its gzip beside each file it compresses
 * (Common/UI/esbuild-precompress.js, #12392), and the App sends the one the
 * browser takes (Common/Server/Utils/PrecompressedFiles.ts): the brotli to
 * every browser over https, the gzip over plain http, where browsers offer
 * no brotli. A file the build wrote neither for - under its 1 KiB, or no
 * smaller compressed - goes as it is, and the ingress gzips it on the way
 * (INGRESS_GZIP_LEVEL, from INGRESS_GZIP_MIN_BYTES on).
 *
 * encodedBytes(encoding) is the length of what the build wrote beside the
 * file for "br" or "gzip", or null where it wrote nothing. What it returns:
 * `brotli`, the bytes sent over https, which the ceilings hold, and `gzip`,
 * those sent over plain http.
 */
function sentBytes(contents, encodedBytes = () => null) {
  let throughTheIngress = null;
  const asTheIngressSendsIt = () => {
    if (throughTheIngress === null) {
      throughTheIngress =
        contents.length >= INGRESS_GZIP_MIN_BYTES
          ? zlib.gzipSync(contents, { level: INGRESS_GZIP_LEVEL }).length
          : contents.length;
    }

    return throughTheIngress;
  };
  const brotli = encodedBytes("br");
  const gzip = encodedBytes("gzip");

  return {
    // The App prefers brotli, then gzip, among what the build wrote.
    brotli:
      brotli !== null ? brotli : gzip !== null ? gzip : asTheIngressSendsIt(),
    gzip: gzip !== null ? gzip : asTheIngressSendsIt(),
  };
}

/*
 * A file the build wrote, as a browser is sent it (sentBytes), from the
 * encodings beside it. One older than the file is not sent, as the App does
 * not send it (PrecompressedFiles).
 */
function readSent(filePath) {
  const written = fs.statSync(filePath).mtimeMs;

  return sentBytes(fs.readFileSync(filePath), (encoding) => {
    const encodedPath = `${filePath}${ENCODING_SUFFIXES[encoding]}`;

    if (!fs.existsSync(encodedPath)) {
      return null;
    }

    const stats = fs.statSync(encodedPath);

    return stats.mtimeMs < written ? null : stats.size;
  });
}

// What some files are sent as (sentBytes), added up.
function sumSent(sizes) {
  return sizes.reduce(
    (sum, size) => {
      return { brotli: sum.brotli + size.brotli, gzip: sum.gzip + size.gzip };
    },
    { brotli: 0, gzip: 0 },
  );
}

/*
 * What an input is part of: its package when it comes from node_modules (the
 * innermost, for a package installed inside another), else its folder, so a
 * failure names "moment-timezone" or "../../../Common/UI" rather than a
 * thousand files.
 */
function weightKey(input) {
  const packages = Array.from(
    input.matchAll(/node_modules\/((?:@[^/]+\/)?[^/]+)/g),
  );

  if (packages.length > 0) {
    return packages[packages.length - 1][1];
  }

  const parts = input.split("/");
  const upward = parts.filter((part) => {
    return part === "..";
  }).length;
  const folder = parts
    .slice(0, Math.min(parts.length - 1, upward + 2))
    .join("/");

  // A file at the top, or esbuild's own "<runtime>", is its own key.
  return folder || input;
}

// The packages and folders that weigh the most in some outputs, heaviest first.
function heaviest(metafile, outputs, count = HEAVIEST_NAMED) {
  const weights = new Map();

  for (const file of outputs) {
    for (const [input, { bytesInOutput }] of Object.entries(
      metafile.outputs[file].inputs,
    )) {
      const key = weightKey(input);
      weights.set(key, (weights.get(key) || 0) + bytesInOutput);
    }
  }

  return Array.from(weights.entries())
    .sort((first, second) => {
      return second[1] - first[1] || first[0].localeCompare(second[0]);
    })
    .slice(0, count)
    .map(([name, bytes]) => {
      return { name, bytes };
    });
}

// A file's name and what it is sent as: `bytes` over https, `gzipBytes` over plain http.
function sentAsset(name, sent) {
  return { name, bytes: sent.brotli, gzipBytes: sent.gzip };
}

/*
 * What a frontend's pages load in <head> before they can draw, beside their
 * scripts, from the names of the files its build wrote (#12407): the
 * Tailwind stylesheet - the one file its pages link there, which the
 * browser waits for - named with the runtime it stands in for; or, where
 * the build wrote none (or two, which no build leaves), the runtime, which
 * the frontend's pages then load, as the server finds a stylesheet
 * (App/FeatureSet/Frontend/FrontendTailwindStylesheet.ts). Each as a
 * browser is sent it: sentOfBuilt(name) says what for a file the build
 * wrote, and sentOfRuntime(name) for one of TAILWIND_RUNTIME_NAMES
 * (sentBytes).
 */
function headAssets(builtFiles, sentOfBuilt, sentOfRuntime) {
  const runtime = TAILWIND_RUNTIME_NAMES.map((name) => {
    return sentAsset(name, sentOfRuntime(name));
  });
  const stylesheets = builtFiles.filter((name) => {
    return STYLESHEET_FILE_PATTERN.test(name);
  });

  if (stylesheets.length !== 1) {
    return { assets: runtime, inPlaceOf: null };
  }

  return {
    assets: [sentAsset(stylesheets[0], sentOfBuilt(stylesheets[0]))],
    inPlaceOf: sentAsset(
      "Tailwind's runtime",
      sumSent(
        runtime.map((asset) => {
          return { brotli: asset.bytes, gzip: asset.gzipBytes };
        }),
      ),
    ),
  };
}

/*
 * Of the modules a page says its first load leaves out (`leavesOut`, each
 * by its path from packages/: "Common/Types/PermissionHelper.ts"), those
 * one of its outputs carries. A ceiling stands about 2% above what a page
 * measured, and a module can come back under that unnoticed: the
 * permission table, which a status page shows nothing of, is less than a
 * status page's 2% (#12645). The metafile names a module by its path from
 * the frontend's folder: the Dashboard's, on a public dashboard, as
 * "../Dashboard/src/...".
 */
function loadedLeftOut(metafile, outputs, { frontend, leavesOut = [] }) {
  const loaded = new Set();

  for (const output of outputs) {
    for (const [input, info] of Object.entries(
      metafile.outputs[output].inputs || {},
    )) {
      const module = path.posix.join("App/FeatureSet", frontend, input);

      if (info.bytesInOutput > 0 && leavesOut.includes(module)) {
        loaded.add(module);
      }
    }
  }

  return Array.from(loaded).sort();
}

/*
 * One page's first load: its outputs - its frontend's entry and its route's
 * chunk, or each route's chunk on the way to a page that a route of
 * another page loads (a list), or the entry alone for a page with no route
 * (#12415), and what they import statically - what a browser is sent for
 * them, its entry's share of it, what its <head> loads (headAssets), and
 * the ceiling's verdict on what it is sent over https, and what of the
 * modules it leaves out it carries (loadedLeftOut). sentOf(file) says what
 * a browser is sent for a built file, by its metafile path (sentBytes).
 */
function measurePage(
  metafile,
  page,
  sentOf,
  head = { assets: [], inPlaceOf: null },
) {
  const entry = outputFor(metafile, ENTRY);
  const routes = [].concat(page.route || []);
  const outputs = firstLoadOutputs(metafile, [
    entry,
    ...routes.map((route) => {
      return outputFor(metafile, route);
    }),
  ]);
  const sent = new Map(
    outputs.map((file) => {
      return [file, sentOf(file)];
    }),
  );
  const scripts = sumSent(Array.from(sent.values()));
  const headSent = sumSent(
    head.assets.map((asset) => {
      return { brotli: asset.bytes, gzip: asset.gzipBytes };
    }),
  );
  const bytes = scripts.brotli + headSent.brotli;

  const over = bytes > page.ceiling;

  return {
    ...page,
    outputs,
    // The entry, by its file's name: Index-<HASH>.js in a production build.
    entry: sentAsset(path.basename(entry), sent.get(entry)),
    head,
    scriptBytes: scripts.brotli,
    headBytes: headSent.brotli,
    bytes,
    // What a browser is sent over plain http: gzip, where https sends brotli.
    gzipBytes: scripts.gzip + headSent.gzip,
    over,
    // What is left under the ceiling: below zero when over it.
    headroom: page.ceiling - bytes,
    nearCeiling:
      !over && page.ceiling - bytes < page.ceiling * WARNING_HEADROOM_SHARE,
    heaviest: over ? heaviest(metafile, outputs) : [],
    // What it carries of the modules it leaves out: the run fails on one.
    leftOutLoaded: loadedLeftOut(metafile, outputs, page),
  };
}

/*
 * A frontend's languages' cores (LANGUAGE_CORES): each language's chunk but
 * its fallback's, as a browser is sent it, heaviest first over https, and
 * the ceiling's verdict on each. sentOf(file) says what a browser is sent
 * for a built file, by its metafile path (sentBytes).
 */
function measureLanguageCores(metafile, cores, sentOf) {
  const prefix = `${cores.locales}/`;
  const languages = [];

  for (const [file, output] of Object.entries(metafile.outputs)) {
    const entryPoint = output.entryPoint || "";

    if (!entryPoint.startsWith(prefix) || !entryPoint.endsWith(".json")) {
      continue;
    }

    const language = entryPoint.slice(prefix.length, -".json".length);

    if (language.includes("/") || language === cores.fallbackLanguage) {
      continue;
    }

    const sent = sentOf(file);

    languages.push({
      language,
      file,
      bytes: sent.brotli,
      gzipBytes: sent.gzip,
    });
  }

  if (languages.length === 0) {
    throw new Error(
      `${cores.frontend} built no language from ${cores.locales}: have its locales moved? Update LANGUAGE_CORES in ${path.basename(__filename)}.`,
    );
  }

  languages.sort((a, b) => {
    return b.bytes - a.bytes || (a.language < b.language ? -1 : 1);
  });

  const heaviest = languages[0].bytes;
  const over = heaviest > cores.ceiling;

  return {
    ...cores,
    languages,
    over,
    headroom: cores.ceiling - heaviest,
    nearCeiling:
      !over &&
      cores.ceiling - heaviest < cores.ceiling * WARNING_HEADROOM_SHARE,
  };
}

function kib(bytes) {
  return `${(bytes / KIB).toFixed(1)} KiB`;
}

/*
 * "Dashboard's 17 languages but en load 574.4 KiB (zh-CN) to 789.5 KiB (fa)
 * of their words before the first render, as brotli over https (up to
 * 1073.9 KiB, fa's, as gzip over plain http), ceiling 806.0 KiB, 16.5 KiB
 * under it", naming each language over it.
 */
function describeLanguageCores(result) {
  const heaviest = result.languages[0];
  const lightest = result.languages[result.languages.length - 1];
  const heaviestAsGzip = result.languages.reduce((most, language) => {
    return language.gzipBytes > most.gzipBytes ? language : most;
  });
  const line = `${result.frontend}'s ${result.languages.length} languages but ${result.fallbackLanguage} load ${kib(lightest.bytes)} (${lightest.language}) to ${kib(heaviest.bytes)} (${heaviest.language}) of their words before the first render, as brotli over https (up to ${kib(heaviestAsGzip.gzipBytes)}, ${heaviestAsGzip.language}'s, as gzip over plain http), ceiling ${kib(result.ceiling)}`;

  if (!result.over) {
    return `${line}, ${kib(result.headroom)} under it`;
  }

  return [
    `${line} - OVER: ${result.languages
      .filter((language) => {
        return language.bytes > result.ceiling;
      })
      .map((language) => {
        return `${language.language} by ${kib(language.bytes - result.ceiling)}`;
      })
      .join(", ")}.`,
    "  A language's core holds each sentence the code its entry loads spells, other than through an area of src/App.tsx (Common/UI/esbuild-locale-areas.js). Load a page's code through withLocaleArea where src/App.tsx imports it lazily, keep what the first load does not draw out of its static imports, or raise the ceiling in packages/Common/Scripts/first-load-budgets.js, saying when and why.",
  ].join("\n");
}

// The warning a frontend's languages close to their ceiling give.
function warnLanguageCoresNearCeiling(result) {
  const share = `${Math.round(WARNING_HEADROOM_SHARE * 100)}%`;

  return `::warning title=First-load budget::${escapeAnnotation(
    `${result.frontend}'s heaviest language, ${result.languages[0].language}, is ${kib(result.headroom)} under its ceiling of ${kib(result.ceiling)}, less than ${share} of it: the next change that adds to what its languages load first fails the Compile workflow, as packages/Common/Scripts/first-load-budgets.js says beside LANGUAGE_CORES.`,
  )}`;
}

/*
 * What a page's <head> adds to its line: " and its <head>'s
 * tailwind-0123456789AB.css (18.1 KiB, in place of Tailwind's runtime's
 * 132.7 KiB)" - nothing for a page measured without one.
 */
function describeHead(result) {
  const head = result.head || { assets: [], inPlaceOf: null };

  if (head.assets.length === 0) {
    return "";
  }

  const names = head.assets
    .map((asset) => {
      return asset.name;
    })
    .join(" and ");
  const inPlaceOf = head.inPlaceOf
    ? `, in place of ${head.inPlaceOf.name}'s ${kib(head.inPlaceOf.bytes)}`
    : ": its frontend's build wrote no Tailwind stylesheet";

  return ` and its <head>'s ${names} (${kib(result.headBytes)}${inPlaceOf})`;
}

/*
 * What a page's entry adds to its line (#12415): " (the entry,
 * Index-0123ABCD.js, 19.0 KiB of it)" - nothing for a page measured
 * without it.
 */
function describeEntry(result) {
  if (!result.entry) {
    return "";
  }

  return ` (the entry, ${result.entry.name}, ${kib(result.entry.bytes)} of it)`;
}

// What to do about a module a page's first load carries though it leaves it out.
function describeLeftOutLoaded(result) {
  const loaded = result.leftOutLoaded || [];

  if (loaded.length === 0) {
    return [];
  }

  return [
    `  It loads ${loaded.join(", ")}, which it leaves out (leavesOut). Find the module of its first load that imports it (esbuild's metafile, analyze=true), and import what that needs from a module that does not, as packages/Common/Scripts/first-load-budgets.js says beside the page.`,
  ];
}

/*
 * "Accounts sign-in (/accounts/login): 638.5 KiB as brotli over https
 * (755.2 KiB as gzip over plain http) in 98 files (the entry, ...) and its
 * <head>'s ..., ceiling 652.0 KiB, 13.5 KiB under it", or what to do over
 * it, and about a module it leaves out that it loads.
 */
function describe(result) {
  const line = `${result.frontend} ${result.page}: ${kib(result.bytes)} as brotli over https (${kib(result.gzipBytes)} as gzip over plain http) in ${result.outputs.length} files${describeEntry(result)}${describeHead(result)}, ceiling ${kib(result.ceiling)}`;

  if (!result.over) {
    return [
      `${line}, ${kib(result.headroom)} under it`,
      ...describeLeftOutLoaded(result),
    ].join("\n");
  }

  return [
    `${line} - OVER by ${kib(result.bytes - result.ceiling)}.`,
    "  The heaviest packages and folders in it (before compression):",
    ...result.heaviest.map(({ name, bytes }) => {
      return `    ${kib(bytes).padStart(12)}  ${name}`;
    }),
    "  Keep what this page does not need out of its static imports (import() it where it is used), or raise the ceiling in packages/Common/Scripts/first-load-budgets.js, saying when and why.",
    ...describeLeftOutLoaded(result),
  ].join("\n");
}

/*
 * A GitHub Actions workflow command's message, as the runner reads it: a
 * per cent sign and a line break are escaped, or "1%" would be read as an
 * escape of its own.
 */
function escapeAnnotation(message) {
  return message
    .replace(/%/g, "%25")
    .replace(/\r/g, "%0D")
    .replace(/\n/g, "%0A");
}

// The warning a page close to its ceiling gives (WARNING_HEADROOM_SHARE).
function warnNearCeiling(result) {
  const share = `${Math.round(WARNING_HEADROOM_SHARE * 100)}%`;

  return `::warning title=First-load budget::${escapeAnnotation(
    `${result.frontend} ${result.page} is ${kib(result.headroom)} under its ceiling of ${kib(result.ceiling)}, less than ${share} of it: the next change that adds to what it loads first fails the Compile workflow. Keep what the page does not draw out of its static imports (import() it where it is used), as packages/Common/Scripts/first-load-budgets.js says beside its ceiling.`,
  )}`;
}

/*
 * A frontend's packages bundled from more than one install, read from its
 * metafile (packagesFromSeveralInstalls, Common/UI/esbuild-single-copy.js):
 * `twice`, those OneUptime's own code imports from more than one install,
 * which fail the run, and `alsoTwice`, those only packages of the
 * frontend's own install bring a second copy of, which do not.
 * versionOf(install, name) reads a copy's version (null when it cannot).
 */
function singleCopies(frontend, metafile, versionOf = () => null) {
  const found = packagesFromSeveralInstalls(metafile).map((bundled) => {
    return {
      ...bundled,
      installs: bundled.installs.map((copy) => {
        return { ...copy, version: versionOf(copy.install, bundled.name) };
      }),
    };
  });

  const importedFromSeveral = (bundled) => {
    return (
      bundled.installs.filter((copy) => {
        return copy.importedByOwnCode;
      }).length > 1
    );
  };

  return {
    frontend,
    twice: found.filter(importedFromSeveral),
    alsoTwice: found.filter((bundled) => {
      return !importedFromSeveral(bundled);
    }),
  };
}

// "3.8.1 (285.1 KiB) from <install> and 3.9.0 (284.6 KiB) from <install>"
function describeCopies(bundled) {
  return bundled.installs
    .map((copy) => {
      return `${copy.version ? `${copy.version} ` : ""}(${kib(copy.bytes)}) from ${copy.install}`;
    })
    .join(" and ");
}

function times(count) {
  return count === 2 ? "twice" : `${count} times`;
}

/*
 * What the run prints for one frontend's copies: a line that says it bundles
 * one copy of each package its code imports, or a failure for each package
 * it does not, saying what to do; and the second copies packages of its own
 * install bring, when there are any.
 */
function describeSingleCopies(result) {
  const lines =
    result.twice.length === 0
      ? [
          `${result.frontend} bundles one copy of each package its code imports.`,
        ]
      : result.twice.map((bundled) => {
          return [
            `${result.frontend} bundles ${bundled.name} ${times(bundled.installs.length)}, and its own code imports it from more than one install: ${describeCopies(bundled)}, before gzip.`,
            `  Common's copy stands in for another install's when Common installs the package and its copy has the same major version and is no older (packages/Common/UI/esbuild-single-copy.js). Run npm update ${bundled.name} where the copy is older, so one version serves both; a different major version needs the code on the older one moved to the newer.`,
          ].join("\n");
        });

  if (result.alsoTwice.length > 0) {
    lines.push(
      `  Packages of its own install also bring a second copy of ${result.alsoTwice
        .map((bundled) => {
          return `${bundled.name}: ${describeCopies(bundled)}`;
        })
        .join("; ")}.`,
    );
  }

  return lines;
}

/*
 * What the run prints for a frontend's scripts that spell a private key's
 * words (scriptsWithPrivateKeyText): that none does, or a failure naming
 * those that do and saying what to do.
 */
function describePrivateKeyText({ frontend, scripts }) {
  if (scripts.length === 0) {
    return `No script of ${frontend} holds what a security gateway takes for a private key.`;
  }

  return [
    `${frontend}'s build spells "${PRIVATE_KEY_TEXT}" in ${scripts.length === 1 ? "a script" : `${scripts.length} scripts`}: ${scripts.join(", ")}.`,
    "  A security gateway between OneUptime and a browser takes the words for a private key and cuts them out with the code beside them, and the page stops (#21995). Every production build escapes them: keep createPrivateKeyTextPlugin among the plugins of packages/Common/UI/esbuild-config.js.",
  ].join("\n");
}

/*
 * What the run prints for the pages it measured, and whether it fails: a
 * line for each page, and a warning for each that is close to its ceiling;
 * then a line for each frontend's languages (measureLanguageCores), with
 * the same warning; then, for each frontend checked for its copies
 * (singleCopies), what describeSingleCopies says of it, and for each whose
 * scripts were read for a private key's words, what describePrivateKeyText
 * does. A page or a language over its ceiling fails the run, as do a page
 * that loads a module it leaves out (leavesOut, #12645), a package a
 * frontend's code imports from two installs and a script that spells those
 * words (#21995).
 */
function report(results, copies = [], cores = [], privateKeyText = []) {
  return {
    lines: [
      ...results.map(describe),
      ...results
        .filter((result) => {
          return result.nearCeiling;
        })
        .map(warnNearCeiling),
      ...cores.map(describeLanguageCores),
      ...cores
        .filter((result) => {
          return result.nearCeiling;
        })
        .map(warnLanguageCoresNearCeiling),
      ...copies.flatMap(describeSingleCopies),
      ...privateKeyText.map(describePrivateKeyText),
    ],
    failed:
      results.some((result) => {
        return result.over || (result.leftOutLoaded || []).length > 0;
      }) ||
      cores.some((result) => {
        return result.over;
      }) ||
      copies.some((result) => {
        return result.twice.length > 0;
      }) ||
      privateKeyText.some((result) => {
        return result.scripts.length > 0;
      }),
  };
}

/*
 * Whether a frontend's build is the Enterprise Edition's: it bundled a
 * module of ee/ (enterpriseFolder), where the Community Edition's build
 * bundles a stub of the frontend's own in its place
 * (Common/UI/esbuild-enterprise.js). The metafile's inputs are relative to
 * the frontend's folder.
 */
function isEnterpriseBuild(
  metafile,
  folder,
  enterpriseFolder = ENTERPRISE_EDITION_FOLDER,
) {
  return Object.keys(metafile.inputs).some((input) => {
    return path
      .resolve(folder, input)
      .startsWith(`${enterpriseFolder}${path.sep}`);
  });
}

/*
 * A page, or a frontend's languages (LANGUAGE_CORES), as the Enterprise
 * Edition's build of its frontend is held: to its enterpriseCeiling, its
 * line saying it is the Enterprise Edition's. One without an Enterprise
 * ceiling fails the run, naming it.
 */
function asEnterpriseEdition(budget) {
  const isPage = budget.page !== undefined;
  const name = isPage
    ? `${budget.frontend} ${budget.page}`
    : `${budget.frontend}'s languages`;

  if (
    !Number.isInteger(budget.enterpriseCeiling) ||
    budget.enterpriseCeiling <= 0
  ) {
    throw new Error(
      `${name} was built as the Enterprise Edition, and has no enterpriseCeiling: give it one in ${path.basename(__filename)}, about 2% above what it measures, saying when.`,
    );
  }

  return {
    ...budget,
    ...(isPage
      ? { page: `${budget.page}, Enterprise Edition` }
      : { frontend: `${budget.frontend} (Enterprise Edition)` }),
    ceiling: budget.enterpriseCeiling,
  };
}

/*
 * The frontends a run builds: every one, or, where the Enterprise Edition
 * is asked for (ONEUPTIME_EDITION=enterprise, as the compile-ee job asks),
 * those that have one alone. The others build the same in either edition,
 * and that job does not install them.
 */
function frontendsToBuild(edition) {
  if (edition !== EDITION_ENTERPRISE) {
    return FRONTENDS;
  }

  return FRONTENDS.filter((frontend) => {
    return ENTERPRISE_FRONTENDS.includes(frontend);
  });
}

// Builds a frontend as its image does, with esbuild's metafile.
function buildFrontend(frontend) {
  const folder = path.join(FEATURE_SETS, frontend);
  const result = childProcess.spawnSync(
    process.execPath,
    ["esbuild.config.js"],
    {
      cwd: folder,
      env: { ...process.env, NODE_ENV: "production", analyze: "true" },
      encoding: "utf8",
      maxBuffer: 256 * 1024 * 1024,
    },
  );

  if (result.status !== 0) {
    process.stdout.write(result.stdout || "");
    process.stderr.write(result.stderr || "");
    throw new Error(`The ${frontend} build failed (exit ${result.status}).`);
  }

  return JSON.parse(
    fs.readFileSync(path.join(folder, DIST, "metafile.json"), "utf8"),
  );
}

// The version of the copy of a package in an install, as a build names it.
function installedVersion(folder, install, name) {
  try {
    return (
      JSON.parse(
        fs.readFileSync(
          path.join(folder, install, name, "package.json"),
          "utf8",
        ),
      ).version || null
    );
  } catch (error) {
    return null;
  }
}

function main() {
  const results = [];
  const copies = [];
  const cores = [];
  const privateKeyText = [];

  // One frontend at a time: the Dashboard's metafile alone is some 28 MB.
  for (const frontend of frontendsToBuild(readRequestedEdition())) {
    const metafile = buildFrontend(frontend);
    const folder = path.join(FEATURE_SETS, frontend);
    // Its pages and languages, held to their Enterprise ceilings where it bundled ee/.
    const budgetOf = isEnterpriseBuild(metafile, folder)
      ? asEnterpriseEdition
      : (budget) => {
          return budget;
        };
    // A file the build wrote, by its metafile path, as a browser is sent it.
    const sentOf = (file) => {
      return readSent(path.join(folder, file));
    };
    const head = headAssets(
      fs.readdirSync(path.join(folder, DIST)),
      (name) => {
        return readSent(path.join(folder, DIST, name));
      },
      (name) => {
        return readSent(path.join(folder, TAILWIND_RUNTIME_FOLDER, name));
      },
    );

    for (const languages of LANGUAGE_CORES) {
      if (languages.frontend === frontend) {
        cores.push(measureLanguageCores(metafile, budgetOf(languages), sentOf));
      }
    }

    for (const page of PAGES) {
      if (page.frontend === frontend) {
        results.push(measurePage(metafile, budgetOf(page), sentOf, head));
      }
    }

    copies.push(
      singleCopies(frontend, metafile, (install, name) => {
        return installedVersion(folder, install, name);
      }),
    );
    privateKeyText.push({
      frontend,
      scripts: scriptsWithPrivateKeyText(path.join(folder, DIST)),
    });
  }

  const { lines, failed } = report(results, copies, cores, privateKeyText);

  for (const line of lines) {
    console.log(line);
  }

  if (failed) {
    process.exitCode = 1;
  }
}

if (require.main === module) {
  main();
}

module.exports = {
  ENTERPRISE_FRONTENDS,
  FRONTENDS,
  INGRESS_GZIP_LEVEL,
  INGRESS_GZIP_MIN_BYTES,
  LANGUAGE_CORES,
  PAGES,
  TAILWIND_RUNTIME_FOLDER,
  TAILWIND_RUNTIME_NAMES,
  WARNING_HEADROOM_SHARE,
  asEnterpriseEdition,
  describe,
  describeLanguageCores,
  describePrivateKeyText,
  describeSingleCopies,
  escapeAnnotation,
  firstLoadOutputs,
  frontendsToBuild,
  headAssets,
  heaviest,
  isEnterpriseBuild,
  measureLanguageCores,
  measurePage,
  outputFor,
  readSent,
  report,
  sentBytes,
  singleCopies,
  warnNearCeiling,
  weightKey,
};
