// UX rule: Docs/ux/README.md#in-every-language
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { listScanRoots, listSourceFiles } from "../ForeignHiddenRuleGuard";

/*
 * KEEPING RIGHT TO LEFT RIGHT.
 *
 * A Persian page is served <html dir="rtl"> and every left and right
 * utility then means the start and the end of the line
 * (Common/UI/Styles/TailwindReadingDirection.js). What that mechanism
 * cannot see is guarded here:
 *
 * - An inline style is not a utility: style={{ marginLeft }} stays on the
 *   left of a Persian page, on the wrong side of what it spaces. Inline
 *   spacing and edges use their logical twins (marginInlineStart,
 *   paddingInlineEnd, borderInlineStart, ...). The few left on purpose are
 *   listed below with why, and the list only shrinks.
 * - A time chart reads left to right in every language: the oldest moment
 *   at the left, as along every axis. Each one keeps dir="ltr".
 * - An <Icon> that points along the line turns round by itself (Icon's
 *   ICONS_POINTING_ALONG_THE_LINE): turning it by hand as well turns it
 *   back.
 * - A key, code and a box with dir="ltr" read left to right in every
 *   language, so their own start is their left. On a page read right to
 *   left, ms-2 on one is a gap on its far side, and it touches the words
 *   before it.
 * - A browser suite's offline fixture that can lay a page out right to left
 *   loads the reading-direction script after the Tailwind runtime, as every
 *   index.ejs does, or it measures a page production never draws.
 */

const REPOSITORY_ROOT: string = path.resolve(__dirname, "..", "..", "..", "..");

function relative(file: string): string {
  return path.relative(REPOSITORY_ROOT, file).split(path.sep).join("/");
}

function read(file: string): string {
  return fs.readFileSync(path.join(REPOSITORY_ROOT, file), "utf8");
}

let cachedComponentFiles: Array<string> | null = null;

// Every component the frontends draw with (.tsx), as repository paths.
function componentFiles(): Array<string> {
  if (!cachedComponentFiles) {
    cachedComponentFiles = listScanRoots(REPOSITORY_ROOT)
      .flatMap(listSourceFiles)
      .filter((file: string): boolean => {
        return file.endsWith(".tsx");
      })
      .map(relative)
      .sort();
  }

  return cachedComponentFiles;
}

/*
 * An inline style's physical side: marginLeft: ..., paddingRight: ...,
 * borderLeft: ... - not a variable of that name (const marginLeft: number).
 */
const PHYSICAL_INLINE_SIDE_REGEX: RegExp =
  /(?<!(?:const|let|var)\s+)\b(?:margin|padding|border)(?:Left|Right)\s*:/g;

const countPhysicalInlineSides: (source: string) => number = (
  source: string,
): number => {
  return (source.match(PHYSICAL_INLINE_SIDE_REGEX) || []).length;
};

interface KeptPhysicalSides {
  count: number;
  reason: string;
}

const KEPT_PHYSICAL_SIDES: Record<string, KeptPhysicalSides> = {
  "packages/App/FeatureSet/Dashboard/src/Components/OnCallPolicy/ScheduleTimeline/TimelineBar.tsx":
    {
      count: 5,
      reason:
        "The bars of the shifts and of a policy's own overrides on the schedule's time grid, which reads left to right in every language (TimelineGrid's dir=ltr).",
    },
  "packages/App/FeatureSet/Dashboard/src/Components/Traces/TraceDetail/TraceWaterfall.tsx":
    {
      count: 1,
      reason:
        "A span's indent in the waterfall, which reads left to right in every language.",
    },
  "packages/App/FeatureSet/Dashboard/src/Components/AIChat/Widgets/TraceWaterfallWidget.tsx":
    {
      count: 1,
      reason:
        "A span's indent in the chat's waterfall, which reads left to right in every language.",
    },
  "packages/App/FeatureSet/Dashboard/src/Components/Traces/TraceExplorer.tsx": {
    count: 2,
    reason:
      "The waterfall's loading placeholder, staggered from the left as the waterfall it stands in for.",
  },
  "packages/App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardBaseComponent.tsx":
    {
      count: 2,
      reason:
        "A widget's resize handles, named by compass point (east, west) on a grid laid out from the left.",
    },
  "packages/Common/UI/Components/Charts/ChartLibrary/LineChart/LineChart.tsx": {
    count: 1,
    reason:
      "The legend steps past the value axis, which the chart draws at the left in every language.",
  },
  "packages/Common/UI/Components/Charts/ChartLibrary/BarChart/BarChart.tsx": {
    count: 1,
    reason:
      "The legend steps past the value axis, which the chart draws at the left in every language.",
  },
  "packages/Common/UI/Components/Charts/ChartLibrary/AreaChart/AreaChart.tsx": {
    count: 1,
    reason:
      "The legend steps past the value axis, which the chart draws at the left in every language.",
  },
  "packages/Common/UI/Components/Dropdown/Dropdown.tsx": {
    count: 2,
    reason: "The same on both sides (4px each), so either way is one.",
  },
};

describe("inline styles space things on the side the line reads from", () => {
  test("PHYSICAL_INLINE_SIDE_REGEX finds a style's side and not a variable", () => {
    expect(countPhysicalInlineSides('style={{ marginLeft: "4px" }}')).toBe(1);
    expect(
      countPhysicalInlineSides("{ paddingRight: 8, borderLeft: `3px` }"),
    ).toBe(2);
    expect(countPhysicalInlineSides("const marginLeft: number = 4;")).toBe(0);
    expect(countPhysicalInlineSides("let paddingLeft: number = 0;")).toBe(0);
    expect(countPhysicalInlineSides('{ marginInlineStart: "4px" }')).toBe(0);
    expect(countPhysicalInlineSides("{ borderLeftColor: color }")).toBe(0);
  });

  test("no component sets a left or right margin, padding or edge inline but the ones kept on purpose", () => {
    const found: Record<string, number> = {};

    for (const file of componentFiles()) {
      const count: number = countPhysicalInlineSides(read(file));

      if (count > 0) {
        found[file] = count;
      }
    }

    const unexpected: Array<string> = Object.keys(found)
      .filter((file: string): boolean => {
        return found[file]! > (KEPT_PHYSICAL_SIDES[file]?.count || 0);
      })
      .map((file: string): string => {
        return `${file}: ${found[file]} (marginLeft -> marginInlineStart, paddingRight -> paddingInlineEnd, borderLeft -> borderInlineStart)`;
      });

    expect(unexpected).toEqual([]);
  });

  test("the list of kept ones only shrinks", () => {
    const stale: Array<string> = Object.keys(KEPT_PHYSICAL_SIDES)
      .filter((file: string): boolean => {
        const kept: number = KEPT_PHYSICAL_SIDES[file]!.count;
        const exists: boolean = fs.existsSync(path.join(REPOSITORY_ROOT, file));

        return !exists || countPhysicalInlineSides(read(file)) < kept;
      })
      .map((file: string): string => {
        return `${file}: lower its count, or drop it`;
      });

    expect(stale).toEqual([]);
  });

  test("every kept one says why", () => {
    for (const kept of Object.values(KEPT_PHYSICAL_SIDES)) {
      expect(kept.reason.length).toBeGreaterThan(20);
    }
  });
});

/*
 * The time charts: what each draws from the left, oldest first. A new one
 * belongs here.
 */
const TIME_CHARTS: Record<string, string> = {
  "packages/Common/UI/Components/Graphs/DayBars.tsx":
    "The strip of day bars that DayUptimeGraph and a network site's daily uptime draw.",
  "packages/Common/UI/Components/StatusTimeline/StatusTimelineBand.tsx":
    "The status timeline's band and its start and now labels.",
  "packages/App/FeatureSet/Dashboard/src/Components/Monitor/Overview/MonitorUptimeHistoryCard.tsx":
    "A monitor's uptime history strip.",
  "packages/App/FeatureSet/StatusPage/src/Components/Monitor/MonitorOverview.tsx":
    "A status page resource's uptime bars and their labels.",
  "packages/App/FeatureSet/StatusPage/src/Pages/Overview/Overview.tsx":
    "The time axis under a status page's uptime bars.",
  "packages/App/FeatureSet/Dashboard/src/Components/Traces/TraceDetail/TraceWaterfall.tsx":
    "A trace's span waterfall.",
  "packages/App/FeatureSet/Dashboard/src/Components/AIChat/Widgets/TraceWaterfallWidget.tsx":
    "The chat's trace waterfall.",
  "packages/App/FeatureSet/Dashboard/src/Components/Traces/FlameGraph.tsx":
    "A trace's flame graph.",
  "packages/App/FeatureSet/Dashboard/src/Components/OnCallPolicy/ScheduleTimeline/TimelineGrid.tsx":
    "An on-call schedule's timeline.",
  "packages/App/FeatureSet/Dashboard/src/Components/SessionReplay/ReplayTimeline.tsx":
    "A session replay's timeline.",
  "packages/App/FeatureSet/Dashboard/src/Components/LlmConversations/LlmReplayBar.tsx":
    "An AI conversation replay's scrubber.",
  "packages/App/FeatureSet/Dashboard/src/Components/Slo/SloBudgetBar.tsx":
    "An SLO's error budget bar.",
  "packages/App/FeatureSet/AdminDashboard/src/Pages/Health/FindingsTimeline.tsx":
    "OneUptime Health's 30 days of findings, what changed on the server, its daily scores and their days.",
};

describe("time charts read left to right in every language", () => {
  test.each(Object.entries(TIME_CHARTS))(
    "%s keeps dir=ltr",
    (file: string, _what: string) => {
      expect(read(file)).toContain('dir="ltr"');
    },
  );

  test("the charts' own axis labels do too (Theme.css)", () => {
    const theme: string = read("packages/Common/UI/Styles/Theme.css");

    expect(theme).toMatch(
      /\.recharts-surface:dir\(rtl\)\s*\{\s*direction:\s*ltr;/,
    );
  });

  /*
   * ...but a label along the time axis is a phrase of the page's language:
   * laid out left to right, a Persian "۳۱ اکتبر، ۲۳:۰۰" put its day at the
   * far end of its hour. Each reads the way its own words do; the value
   * axis's labels keep their end anchors. The ReadingDirection browser
   * suite checks where the day and the hour are drawn.
   */
  test("a time axis's labels read the way their own words do (Theme.css)", () => {
    const theme: string = read("packages/Common/UI/Styles/Theme.css");

    expect(theme).toMatch(
      /\.recharts-surface:dir\(rtl\) \.recharts-xAxis-tick-labels \.recharts-cartesian-axis-tick-value\s*\{\s*unicode-bidi:\s*plaintext;\s*\}/,
    );
    // The value axis's labels are anchored at their end: never turned.
    expect(theme).not.toContain(".recharts-yAxis-tick-labels");
  });
});

describe("code reads left to right in every language (Theme.css)", () => {
  const theme: () => string = (): string => {
    return read("packages/Common/UI/Styles/Theme.css");
  };

  test("a block of code starts at the left", () => {
    expect(theme()).toMatch(
      /\npre:dir\(rtl\)\s*\{\s*direction:\s*ltr;\s*text-align:\s*left;\s*\}/,
    );
  });

  test("code inside a sentence is an island of its own", () => {
    expect(theme()).toMatch(
      /\n:is\(code, kbd, samp\):dir\(rtl\)\s*\{\s*direction:\s*ltr;\s*unicode-bidi:\s*isolate;\s*\}/,
    );
  });

  test("the rules touch only a page that reads right to left", () => {
    // Everything after the right-to-left heading is scoped to :dir(rtl).
    const section: string = theme().slice(
      theme().indexOf(" * Right to left. A Persian page"),
    );
    const selectors: Array<string> = (
      section.match(/\n([^\s/*][^{\n]*)\{/g) || []
    ).map((selector: string): string => {
      return selector.trim();
    });

    expect(selectors.length).toBeGreaterThanOrEqual(3);

    for (const selector of selectors) {
      expect(selector).toContain(":dir(rtl)");
    }
  });

  test("a stuck table column's shadow falls the other way in the dark too", () => {
    expect(theme()).toContain(
      'html.dark [class~="shadow-[-8px_0_12px_-10px_rgba(15,23,42,0.18)]"]:dir(rtl) {\n  --tw-shadow: 8px 0 12px -10px rgb(0 0 0 / 70%);',
    );
  });
});

/*
 * Each <Icon ...> tag in a source, up to the end of its opening tag: an
 * arrow function's => is not one.
 */
const iconTagsOf: (source: string) => Array<string> = (
  source: string,
): Array<string> => {
  const tags: Array<string> = [];
  const opening: RegExp = /<Icon\b/g;
  let match: RegExpExecArray | null = opening.exec(source);

  while (match) {
    const end: number = source.indexOf("/>", match.index);
    tags.push(source.slice(match.index, end === -1 ? undefined : end));
    match = opening.exec(source);
  }

  return tags;
};

const HAND_TURNED_REGEX: RegExp =
  /rtl:(?:-?rotate-180|-?scale-x-\S+)|dir\(rtl\)\]:(?:-?rotate-180|\[scale:-1_1\])/;

describe("icons turn round by themselves", () => {
  test("iconTagsOf finds each tag, and HAND_TURNED_REGEX a turn by hand", () => {
    const tags: Array<string> = iconTagsOf(
      '<Icon icon={IconProp.ChevronRight} className="h-4 rtl:rotate-180" onClick={() => {}} /> <Icon icon={IconProp.Check} />',
    );

    expect(tags).toHaveLength(2);
    expect(tags[0]).toMatch(HAND_TURNED_REGEX);
    expect(tags[1]).not.toMatch(HAND_TURNED_REGEX);
    expect('className="[&:dir(rtl)]:[scale:-1_1]"').toMatch(HAND_TURNED_REGEX);
    expect('className="rtl:-translate-x-1/2"').not.toMatch(HAND_TURNED_REGEX);
  });

  test("no <Icon> is also turned by hand for a page that reads right to left", () => {
    const handTurned: Array<string> = [];

    for (const file of componentFiles()) {
      const source: string = read(file);

      if (source.indexOf("<Icon") === -1) {
        continue;
      }

      for (const tag of iconTagsOf(source)) {
        if (HAND_TURNED_REGEX.test(tag)) {
          handTurned.push(`${file}: ${tag.replace(/\s+/g, " ").slice(0, 160)}`);
        }
      }
    }

    // Icon mirrors arrows and chevrons (isMirroredRightToLeft to opt out).
    expect(handTurned).toEqual([]);
  });
});

/*
 * The opening tags in a source, each whole: up to its own ">", past those in
 * its strings, its comments and its braces ("=>").
 */
const TAG_OPENING_REGEX: RegExp = /<[a-zA-Z][\w.]*/g;
const QUOTES: ReadonlyArray<string> = ['"', "'", "`"];

const openingTagsOf: (source: string) => Array<string> = (
  source: string,
): Array<string> => {
  return Array.from(source.matchAll(TAG_OPENING_REGEX)).map(
    (match: RegExpMatchArray): string => {
      const start: number = match.index || 0;
      let index: number = start + match[0].length;
      let depth: number = 0;

      while (index < source.length && (depth > 0 || source[index] !== ">")) {
        const character: string = source[index]!;

        if (source.startsWith("/*", index)) {
          index = source.indexOf("*/", index) + 1;
        } else if (QUOTES.includes(character)) {
          index = source.indexOf(character, index + 1);
        } else if (character === "{") {
          depth++;
        } else if (character === "}") {
          depth--;
        }

        // A string or a comment without its end: not a tag.
        if (index <= start) {
          return match[0];
        }

        index++;
      }

      return source.slice(start, index + 1);
    },
  );
};

// What reads left to right in every language (Theme.css, and dir="ltr").
const LEFT_TO_RIGHT_TAG_REGEX: RegExp = /^<(?:kbd|code|samp)\b|\sdir="ltr"/;

// A margin on one side, and one on a page that reads right to left.
const ONE_SIDED_MARGIN_REGEX: RegExp = /^(?:[a-z]+:)*-?m[selr]-/;
const RIGHT_TO_LEFT_MARGIN_REGEX: RegExp = /^(?:[a-z]+:)*rtl:-?m[selr]-/;

const hasGapOnItsOwnSideOnly: (tag: string) => boolean = (
  tag: string,
): boolean => {
  const tokens: Array<string> = Array.from(classTokensOf(tag));

  return (
    LEFT_TO_RIGHT_TAG_REGEX.test(tag) &&
    tokens.some((token: string): boolean => {
      return ONE_SIDED_MARGIN_REGEX.test(token);
    }) &&
    !tokens.some((token: string): boolean => {
      return RIGHT_TO_LEFT_MARGIN_REGEX.test(token);
    })
  );
};

describe("what reads left to right everywhere keeps its gap from the words beside it", () => {
  test("the check finds a key, code or a dir=ltr box with a gap on its own side only", () => {
    expect(
      openingTagsOf(
        '<Card onClick={() => { go("a > b"); }} /* it > is */ title="1 > 0"><kbd className="ms-2">K</kbd></Card>',
      ),
    ).toEqual([
      '<Card onClick={() => { go("a > b"); }} /* it > is */ title="1 > 0">',
      '<kbd className="ms-2">',
    ]);

    for (const tag of [
      '<kbd className="ms-2 rounded">',
      '<code className="font-mono sm:ml-1.5">',
      '<span\n  dir="ltr"\n  className="-mr-1">',
    ]) {
      expect({ tag, found: hasGapOnItsOwnSideOnly(tag) }).toEqual({
        tag,
        found: true,
      });
    }

    for (const tag of [
      '<kbd className="ms-2 rtl:me-2 rtl:ms-0 rounded">',
      '<kbd className="mx-1 rounded">',
      '<code className="pl-4">',
      '<span className="ms-2">',
    ]) {
      expect({ tag, found: hasGapOnItsOwnSideOnly(tag) }).toEqual({
        tag,
        found: false,
      });
    }
  });

  test("its gap is its row's (gap-2), or turns round with the page (ms-2 rtl:me-2 rtl:ms-0)", () => {
    const touching: Array<string> = [];

    for (const file of componentFiles()) {
      for (const tag of openingTagsOf(read(file))) {
        if (hasGapOnItsOwnSideOnly(tag)) {
          touching.push(`${file}: ${tag.replace(/\s+/g, " ").slice(0, 160)}`);
        }
      }
    }

    expect(touching).toEqual([]);
  });
});

const E2E_DIRECTORY: string = path.join(REPOSITORY_ROOT, "packages", "E2E");

// Every offline fixture server in packages/E2E, as repository paths.
const fixtureServers: () => Array<string> = (): Array<string> => {
  const found: Array<string> = [];

  const walk: (directory: string) => void = (directory: string): void => {
    for (const entry of fs.readdirSync(directory, { withFileTypes: true })) {
      if (entry.isDirectory()) {
        if (entry.name !== "node_modules" && !entry.name.startsWith(".")) {
          walk(path.join(directory, entry.name));
        }
      } else if (entry.name === "server.js") {
        found.push(relative(path.join(directory, entry.name)));
      }
    }
  };

  walk(E2E_DIRECTORY);

  return found.sort();
};

// A script a fixture is made of, and a spec, which is not one.
const SCRIPT_FILE_REGEX: RegExp = /\.(js|jsx|ts|tsx)$/;
const SPEC_FILE_REGEX: RegExp = /\.spec\.ts$/;

/*
 * What a fixture draws its page with: the scripts beside its server, and
 * the page the server writes - not a spec.
 */
const fixtureSourcesOf: (server: string) => Array<string> = (
  server: string,
): Array<string> => {
  const directory: string = path.dirname(path.join(REPOSITORY_ROOT, server));

  return fs
    .readdirSync(directory)
    .filter((name: string): boolean => {
      return SCRIPT_FILE_REGEX.test(name) && !SPEC_FILE_REGEX.test(name);
    })
    .map((name: string): string => {
      return relative(path.join(directory, name));
    });
};

/*
 * A page laid out right to left: a frontend's own i18n set-up (it sets
 * <html dir> from the language, Common/UI/Utils/PageLanguage), that helper
 * itself, or a dir set by hand.
 */
const LAYS_OUT_RIGHT_TO_LEFT_REGEX: RegExp =
  /src\/Utils\/i18n["']|UI\/Utils\/PageLanguage["']|documentElement\.dir\s*=|documentElement\.setAttribute\(\s*["']dir["']/;

describe("offline fixtures draw a right-to-left page as production does", () => {
  test("LAYS_OUT_RIGHT_TO_LEFT_REGEX knows each way a fixture does it", () => {
    for (const source of [
      'import "../../App/FeatureSet/StatusPage/src/Utils/i18n";',
      'import i18n from "../../../App/FeatureSet/Accounts/src/Utils/i18n";',
      'import { followLanguageForPage } from "Common/UI/Utils/PageLanguage";',
      'document.documentElement.dir = language === "fa" ? "rtl" : "ltr";',
      'document.documentElement.setAttribute("dir", "rtl");',
    ]) {
      expect(source).toMatch(LAYS_OUT_RIGHT_TO_LEFT_REGEX);
    }

    expect('import i18next from "i18next";').not.toMatch(
      LAYS_OUT_RIGHT_TO_LEFT_REGEX,
    );
  });

  test("every fixture that can lay a page out right to left loads the reading-direction script after the runtime", () => {
    const servers: Array<string> = fixtureServers();
    const rightToLeft: Array<string> = servers.filter((server: string) => {
      return fixtureSourcesOf(server).some((source: string): boolean => {
        return LAYS_OUT_RIGHT_TO_LEFT_REGEX.test(read(source));
      });
    });

    // The reading direction's own suite, and the suites of the pages above.
    expect(rightToLeft).toEqual(
      expect.arrayContaining([
        "packages/E2E/ReadingDirection/Fixture/server.js",
        "packages/E2E/SignInOptions/Fixture/server.js",
      ]),
    );

    /*
     * The page loads the runtime (/tailwind.js, or a build's
     * tailwind-3.4.5.js), then the reading direction's script, and the
     * server serves it: from Common's source, or from the build that copied
     * it beside the runtime (Common/UI/esbuild-config.js).
     */
    const missing: Array<string> = rightToLeft.filter(
      (server: string): boolean => {
        const source: string = read(server);
        const runtime: number = source.search(
          /<script src="[^"]*(?:\/tailwind\.js|tailwind-3\.4\.5\.js)">/,
        );
        const readingDirection: number = source.search(
          /<script src="[^"]*\/tailwind-reading-direction\.js">/,
        );
        const isServed: boolean =
          source.includes("UI/Styles/TailwindReadingDirection.js") ||
          source.includes('"assets/js/tailwind-reading-direction.js"');

        return runtime === -1 || readingDirection < runtime || !isServed;
      },
    );

    expect(missing).toEqual([]);
  });
});

/*
 * A translate does not follow the reading direction (TailwindReadingDirection
 * leaves transforms alone). A box centred with left-1/2 and -translate-x-1/2
 * ends up off-centre by its own width on a page that reads right to left,
 * where left-1/2 is the start - the right; and a box hung half over its
 * parent's end edge with right-0 and translate-x-1/2 ends up inside it.
 */
const CLASS_TOKEN_SEPARATOR_REGEX: RegExp = /[\s"'`{}]+/;

// The words of a line of source, as a className lists them.
const classTokensOf: (line: string) => Set<string> = (
  line: string,
): Set<string> => {
  return new Set<string>(line.split(CLASS_TOKEN_SEPARATOR_REGEX));
};

const isCentredByTranslate: (line: string) => boolean = (
  line: string,
): boolean => {
  const tokens: Set<string> = classTokensOf(line);

  return tokens.has("left-1/2") && tokens.has("-translate-x-1/2");
};

const isHungOverTheEnd: (line: string) => boolean = (line: string): boolean => {
  const tokens: Set<string> = classTokensOf(line);

  return (
    (tokens.has("right-0") || tokens.has("end-0")) &&
    tokens.has("translate-x-1/2")
  );
};

const turnsRoundRightToLeft: (line: string) => boolean = (
  line: string,
): boolean => {
  const tokens: Set<string> = classTokensOf(line);

  return (
    tokens.has("rtl:-translate-x-1/2") ||
    tokens.has("[&:dir(rtl)]:-translate-x-1/2")
  );
};

describe("boxes placed with a translate stay in place right to left", () => {
  test("the checks find a box centred, or hung over an end, with a translate", () => {
    expect(
      isCentredByTranslate(
        'className="absolute bottom-2 left-1/2 z-10 -translate-x-1/2"',
      ),
    ).toBe(true);
    expect(
      isCentredByTranslate('className="absolute inset-x-0 mx-auto w-fit"'),
    ).toBe(false);
    // -translate-x-1/2 alone, beside an inline left: a mark on a chart.
    expect(
      isCentredByTranslate(
        'className="absolute -translate-x-1/2" style={{ left: x }}',
      ),
    ).toBe(false);
    expect(
      isHungOverTheEnd(
        'className="absolute right-0 top-1/2 -translate-y-1/2 translate-x-1/2"',
      ),
    ).toBe(true);
    expect(
      isHungOverTheEnd('className="absolute right-0 -translate-x-1/2"'),
    ).toBe(false);
    expect(
      turnsRoundRightToLeft('className="end-0 rtl:-translate-x-1/2"'),
    ).toBe(true);
    expect(
      turnsRoundRightToLeft(
        'className="right-0 [&:dir(rtl)]:-translate-x-1/2"',
      ),
    ).toBe(true);
  });

  test("a box is centred with inset-x-0 mx-auto w-fit, unless it is in a time chart that reads left to right", () => {
    const offCentre: Array<string> = [];

    for (const file of componentFiles()) {
      if (TIME_CHARTS[file]) {
        continue;
      }

      read(file)
        .split("\n")
        .forEach((line: string, index: number): void => {
          if (isCentredByTranslate(line)) {
            offCentre.push(`${file}:${index + 1}`);
          }
        });
    }

    expect(offCentre).toEqual([]);
  });

  test("a box hung over its parent's end turns the other way right to left", () => {
    const inside: Array<string> = [];

    for (const file of componentFiles()) {
      if (TIME_CHARTS[file]) {
        continue;
      }

      read(file)
        .split("\n")
        .forEach((line: string, index: number): void => {
          if (isHungOverTheEnd(line) && !turnsRoundRightToLeft(line)) {
            inside.push(`${file}:${index + 1}`);
          }
        });
    }

    expect(inside).toEqual([]);
  });

  test("a chevron drawn by hand, not with Icon, points where the line goes too", () => {
    for (const file of [
      "packages/App/FeatureSet/Dashboard/src/Components/Traces/TraceRow.tsx",
      "packages/App/FeatureSet/Dashboard/src/Components/FilterQueryBuilder/FilterQueryBuilderField.tsx",
    ]) {
      expect(read(file)).toContain("ICON_MIRRORED_RIGHT_TO_LEFT_CLASS_NAME}");
    }
  });
});
