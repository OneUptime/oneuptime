// UX rule: Docs/ux/README.md#cards-and-the-look-of-a-page
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * A person's colour on the on-call screens has one source, and one page one
 * colouring.
 *
 * Avatars, calendar blocks, timeline bars and legend dots draw a person in
 * their colour, and a reader follows a person from card to card by it. It
 * used to be worked out twice (the Schedule Timeline lifted LayerUserColors'
 * black to slate on its own), and then for each person alone, so people on
 * one rotation came out in one colour (#13789). Now LayerUserColors is the
 * only place colours are picked, a page colours its people together, and
 * every card reads the page's colouring (PersonColorScope).
 *
 * Read from source, so a new card is held to it the day it is written:
 *
 *   - no on-call file but LayerUserColors picks colours itself: no palette
 *     (BrightColors, ChartColors, DistinctColor, the colour field's swatches)
 *     and no hashing;
 *   - no card colours people on its own: it reads its page's colours, and a
 *     page that colours people hands its colouring to everything it draws;
 *   - text on a person's colour comes in that colour's ink: an element with
 *     children never takes the bare colour as its background, a card that
 *     draws initials draws them with the avatar pair, and a calendar block
 *     in a person's colour writes its words in their ink.
 */

const DASHBOARD_SOURCE: string = path.resolve(
  __dirname,
  "../../../../App/FeatureSet/Dashboard/src",
);

// Every screen that draws an on-call person.
const SCANNED_ROOTS: Array<string> = [
  path.join(DASHBOARD_SOURCE, "Components", "OnCallPolicy"),
  path.join(DASHBOARD_SOURCE, "Pages", "OnCallDuty"),
];

const PERSON_COLORS_FILE: string = path.join(
  DASHBOARD_SOURCE,
  "Components",
  "OnCallPolicy",
  "OnCallScheduleLayer",
  "LayerUserColors.ts",
);

const PERSON_COLOR_SCOPE_FILE: string = path.join(
  DASHBOARD_SOURCE,
  "Components",
  "OnCallPolicy",
  "OnCallScheduleLayer",
  "PersonColorScope.tsx",
);

const TYPESCRIPT_FILE: RegExp = /\.tsx?$/;

function listSources(directory: string): Array<string> {
  const files: Array<string> = [];

  for (const entry of fs.readdirSync(directory, { withFileTypes: true })) {
    const fullPath: string = path.join(directory, entry.name);

    if (entry.isDirectory()) {
      files.push(...listSources(fullPath));
    } else if (TYPESCRIPT_FILE.test(entry.name)) {
      files.push(fullPath);
    }
  }

  return files;
}

// Comments hold prose ("BrightColors starts with black"), not code.
function stripComments(source: string): string {
  return source
    .replace(/\/\*[\s\S]*?\*\//g, " ")
    .replace(/(^|[^:"'`\\])\/\/.*$/gm, "$1");
}

interface Source {
  file: string;
  relative: string;
  code: string;
}

const SOURCES: Array<Source> = SCANNED_ROOTS.flatMap(listSources).map(
  (file: string): Source => {
    return {
      file,
      relative: path.relative(DASHBOARD_SOURCE, file),
      code: stripComments(fs.readFileSync(file, "utf8")),
    };
  },
);

const IMPORT_STATEMENT: RegExp =
  /import\s+(?:type\s+)?([\s\S]*?)\s+from\s+["'`]([^"'`]+)["'`]/g;

interface ImportStatement {
  names: string;
  from: string;
}

function importsOf(code: string): Array<ImportStatement> {
  return Array.from(
    code.matchAll(IMPORT_STATEMENT),
    (match: RegExpMatchArray): ImportStatement => {
      return { names: match[1] || "", from: match[2] || "" };
    },
  );
}

const PALETTE_NAMES: RegExp = /\b(BrightColors|ChartColors)\b/;
const PALETTE_MODULES: RegExp =
  /(^|\/)(Utils\/DistinctColor|UI\/Components\/ColorPicker\/ColorPalette)$/;
const HASH_MODULE: RegExp = /(^|\/)Types\/HashCode$/;

// The colour pickers' own sources, by what is imported from where.
function findColorSources(code: string): Array<string> {
  return importsOf(code)
    .filter((statement: ImportStatement): boolean => {
      return (
        (statement.from.endsWith("Types/BrandColors") &&
          PALETTE_NAMES.test(statement.names)) ||
        PALETTE_MODULES.test(statement.from) ||
        HASH_MODULE.test(statement.from)
      );
    })
    .map((statement: ImportStatement): string => {
      return statement.from;
    });
}

// A second "colour for a person" function, by its name.
const PERSON_COLOR_FUNCTION: RegExp =
  /\b(?:function|const|let)\s+(get\w*Colou?rFor\w*User\w*|get\w*Timeline\w*Colou?r\w*|get\w*Person\w*Colou?r\w*)\b/g;

function findPersonColorFunctions(code: string): Array<string> {
  return Array.from(
    code.matchAll(PERSON_COLOR_FUNCTION),
    (match: RegExpMatchArray): string => {
      return match[1] || "";
    },
  );
}

/*
 * The opening tags of a JSX file, each up to its closing ">" - braces are
 * followed, so the "=>" of an inline handler does not end a tag early.
 */
function openingTags(code: string): Array<string> {
  const tags: Array<string> = [];
  const tagStart: RegExp = /<[A-Za-z][\w.]*/g;
  let match: RegExpExecArray | null = tagStart.exec(code);

  while (match) {
    let depth: number = 0;
    let quote: string | null = null;
    let end: number = -1;

    for (let index: number = match.index + 1; index < code.length; index++) {
      const character: string = code[index]!;

      if (quote) {
        if (character === quote && code[index - 1] !== "\\") {
          quote = null;
        }
        continue;
      }

      if (character === '"' || character === "'" || character === "`") {
        quote = character;
      } else if (character === "{") {
        depth++;
      } else if (character === "}") {
        depth--;
      } else if (character === ">" && depth === 0) {
        end = index;
        break;
      }
    }

    if (end === -1) {
      break;
    }

    tags.push(code.slice(match.index, end + 1));
    tagStart.lastIndex = end + 1;
    match = tagStart.exec(code);
  }

  return tags;
}

const BARE_PERSON_BACKGROUND: RegExp = /backgroundColor:\s*[^,}]*\.getColor\(/;
const AVATAR_PAIR: RegExp = /\.getAvatarStyle\(|\bavatarStyle\b/;
const TEXT_WHITE: RegExp = /\btext-white\b/;

// Elements that would put text on a person's colour without its mark colour.
function findBareColorsBehindText(code: string): Array<string> {
  return openingTags(code).filter((tag: string): boolean => {
    const isSelfClosing: boolean = tag.endsWith("/>");

    return (
      (BARE_PERSON_BACKGROUND.test(tag) && !isSelfClosing) ||
      (AVATAR_PAIR.test(tag) && TEXT_WHITE.test(tag))
    );
  });
}

const DRAWS_INITIALS: RegExp = /\bgetUserInitials\(/;
const USES_AVATAR_PAIR: RegExp = /\.getAvatarStyle\(/;

// A colouring made on the spot, rather than read from the page.
const COLOURS_ON_ITS_OWN: RegExp = /\bPersonColors\.(?:of\(|NOBODY\.)/;

function findOwnColourings(code: string): Array<string> {
  return Array.from(
    code.matchAll(new RegExp(COLOURS_ON_ITS_OWN.source, "g")),
    (match: RegExpMatchArray): string => {
      return match[0];
    },
  );
}

// The old rule: a person's colour from their id alone, wherever they are.
const COLOURS_FROM_ID_ALONE: RegExp =
  /\b(?:getColorForUserId|getUserAvatarStyle)\b/;

const COLOURS_PEOPLE: RegExp = /\buseExtendedPersonColors\(/;
const HANDS_COLOURS_DOWN: RegExp = /<PersonColorScope\b/;

// A calendar event painted in a person's colour, and its words in their ink.
const EVENT_IN_PERSON_COLOR: RegExp = /\.color\s*=\s*[\w.]*\.getColor\(/;
const EVENT_TEXT_IN_INK: RegExp = /\.textColor\s*=\s*[\w.]*\.getInk\(/;

function sourceOf(relative: string): Source {
  const source: Source | undefined = SOURCES.find(
    (candidate: Source): boolean => {
      return candidate.relative === relative;
    },
  );

  expect(source).toBeDefined();

  return source!;
}

describe("a person's colour on the on-call screens has one source", () => {
  test("the scan reads every card that draws a person", () => {
    expect(
      SOURCES.map((source: Source): string => {
        return source.relative;
      }),
    ).toEqual(
      expect.arrayContaining(
        [
          "OnCallScheduleLayer/LayerUserColors.ts",
          "OnCallScheduleLayer/PersonColorScope.tsx",
          "OnCallScheduleLayer/Layers.tsx",
          "OnCallScheduleLayer/FinalPreview.tsx",
          "OnCallScheduleLayer/LayerCard.tsx",
          "OnCallScheduleLayer/LayerUser.tsx",
          "OnCallScheduleLayer/AddLayerUserModal.tsx",
          "OnCallScheduleLayer/LayerRotationSummary.tsx",
          "OnCallScheduleLayer/FinalScheduleSummary.tsx",
          "OnCallScheduleLayer/ActiveOverridesCard.tsx",
          "OnCallScheduleLayer/LayersPreview.tsx",
          "ScheduleTimeline/TimelineBar.tsx",
          "ScheduleTimeline/TimelineRow.tsx",
          "ScheduleTimeline/TimelineModel.ts",
          "ScheduleTimeline/TimelineLegend.tsx",
          "ScheduleTimeline/ScheduleTimeline.tsx",
          "UserGroups/UserGroupRow.tsx",
          "OnCallPolicySummary.tsx",
        ].map((file: string): string => {
          return path.join("Components", "OnCallPolicy", file);
        }),
      ),
    );
    expect(SOURCES.length).toBeGreaterThan(50);
  });

  test("no on-call file but LayerUserColors picks a palette or hashes", () => {
    const offenders: Array<string> = SOURCES.filter(
      (source: Source): boolean => {
        return (
          source.file !== PERSON_COLORS_FILE &&
          findColorSources(source.code).length > 0
        );
      },
    ).map((source: Source): string => {
      return `${source.relative}: ${findColorSources(source.code).join(", ")}`;
    });

    expect(offenders).toEqual([]);
  });

  test("no on-call file but LayerUserColors defines a colour for a person", () => {
    const offenders: Array<string> = SOURCES.filter(
      (source: Source): boolean => {
        return (
          source.file !== PERSON_COLORS_FILE &&
          findPersonColorFunctions(source.code).length > 0
        );
      },
    ).map((source: Source): string => {
      return `${source.relative}: ${findPersonColorFunctions(source.code).join(", ")}`;
    });

    expect(offenders).toEqual([]);
  });

  test("the timeline has no colour rule of its own any more", () => {
    expect(
      fs.existsSync(
        path.join(
          DASHBOARD_SOURCE,
          "Components",
          "OnCallPolicy",
          "ScheduleTimeline",
          "TimelineColors.ts",
        ),
      ),
    ).toBe(false);

    for (const file of [
      "Components/OnCallPolicy/ScheduleTimeline/TimelineBar.tsx",
      "Components/OnCallPolicy/ScheduleTimeline/TimelineRow.tsx",
      "Components/OnCallPolicy/ScheduleTimeline/TimelineModel.ts",
    ]) {
      expect({
        file,
        asksLayerUserColors: importsOf(
          sourceOf(path.normalize(file)).code,
        ).some((statement: ImportStatement): boolean => {
          return statement.from.endsWith("OnCallScheduleLayer/LayerUserColors");
        }),
      }).toEqual({ file, asksLayerUserColors: true });
    }
  });
});

describe("one page, one colouring", () => {
  test("no card colours people on its own: it reads its page's colours", () => {
    const offenders: Array<string> = SOURCES.filter(
      (source: Source): boolean => {
        return (
          source.file !== PERSON_COLORS_FILE &&
          source.file !== PERSON_COLOR_SCOPE_FILE &&
          findOwnColourings(source.code).length > 0
        );
      },
    ).map((source: Source): string => {
      return `${source.relative}: ${findOwnColourings(source.code).join(", ")}`;
    });

    expect(offenders).toEqual([]);
  });

  test("a page that colours people hands its colouring to everything it draws", () => {
    const colouring: Array<Source> = SOURCES.filter(
      (source: Source): boolean => {
        return (
          source.file !== PERSON_COLOR_SCOPE_FILE &&
          COLOURS_PEOPLE.test(source.code)
        );
      },
    );

    // The Layers page, its final schedule, and the Schedule Timeline.
    expect(
      colouring
        .map((source: Source): string => {
          return path.basename(source.file);
        })
        .sort(),
    ).toEqual(["Layers.tsx", "LayersPreview.tsx", "ScheduleTimeline.tsx"]);

    const offenders: Array<string> = colouring
      .filter((source: Source): boolean => {
        return !HANDS_COLOURS_DOWN.test(source.code);
      })
      .map((source: Source): string => {
        return source.relative;
      });

    expect(offenders).toEqual([]);
  });

  test("the Overview shows the user groups in the Final Schedule's colours", () => {
    const overview: string = sourceOf(
      path.join("Pages", "OnCallDuty", "OnCallDutySchedule", "Index.tsx"),
    ).code;

    expect(overview).toMatch(/onPersonColorsChange=\{setPersonColors\}/);
    expect(overview).toMatch(
      /<PersonColorScope colors=\{personColors\}>\s*<ScheduleUserGroupsCard\b/,
    );
  });

  test("nothing colours a person from their id alone any more", () => {
    const code: string = stripComments(
      fs.readFileSync(PERSON_COLORS_FILE, "utf8"),
    );

    expect(code).not.toMatch(/\bexport function getColorForUserId\b/);
    expect(code).not.toMatch(/\bexport function getUserAvatarStyle\b/);

    const offenders: Array<string> = SOURCES.filter(
      (source: Source): boolean => {
        return COLOURS_FROM_ID_ALONE.test(source.code);
      },
    ).map((source: Source): string => {
      return source.relative;
    });

    expect(offenders).toEqual([]);
  });
});

describe("LayerUserColors", () => {
  const code: string = stripComments(
    fs.readFileSync(PERSON_COLORS_FILE, "utf8"),
  );
  const MARK_COLORS: RegExp = /\bDARK_MARK_COLOR\b[\s\S]*\bLIGHT_MARK_COLOR\b/;

  test("picks from its own eight colours, never a shared palette or a hash", () => {
    expect(code).toMatch(/\bON_CALL_PERSON_COLORS\b/);
    expect(findColorSources(code)).toEqual([]);
    expect(code).not.toMatch(/\bBrightColors\b/);
    expect(code).not.toMatch(/\bHashCode\b/);
  });

  test("writes on each colour in one of the colour field's two mark colours", () => {
    expect(
      importsOf(code).some((statement: ImportStatement): boolean => {
        return (
          statement.from === "Common/UI/Components/ColorPicker/ColorValue" &&
          MARK_COLORS.test(statement.names)
        );
      }),
    ).toBe(true);
    expect(code).toMatch(/\bcolor:\s*[^,}]*\.ink\b/);
  });
});

describe("text on a person's colour comes in its ink", () => {
  test("no element with children takes a person's bare colour as its background", () => {
    const offenders: Array<string> = SOURCES.filter(
      (source: Source): boolean => {
        return findBareColorsBehindText(source.code).length > 0;
      },
    ).map((source: Source): string => {
      return `${source.relative}: ${findBareColorsBehindText(source.code).join(" | ")}`;
    });

    expect(offenders).toEqual([]);
  });

  test("every card that draws initials draws them with the avatar pair", () => {
    const drawsInitials: Array<Source> = SOURCES.filter(
      (source: Source): boolean => {
        return (
          source.file !== PERSON_COLORS_FILE &&
          source.file.endsWith(".tsx") &&
          DRAWS_INITIALS.test(source.code)
        );
      },
    );

    /*
     * The layer card, users list, Add user dialog, rotation summary, final
     * schedule summary, overrides card and the timeline's bar.
     */
    expect(drawsInitials.length).toBeGreaterThanOrEqual(7);

    const offenders: Array<string> = drawsInitials
      .filter((source: Source): boolean => {
        return !USES_AVATAR_PAIR.test(source.code);
      })
      .map((source: Source): string => {
        return source.relative;
      });

    expect(offenders).toEqual([]);
  });

  test("a calendar block in a person's colour writes its words in their ink", () => {
    const paints: Array<Source> = SOURCES.filter((source: Source): boolean => {
      return EVENT_IN_PERSON_COLOR.test(source.code);
    });

    // The final schedule's calendar, on the Layers page and the Overview.
    expect(
      paints.map((source: Source): string => {
        return path.basename(source.file);
      }),
    ).toEqual(["LayersPreview.tsx"]);

    for (const source of paints) {
      expect({
        file: source.relative,
        writesInInk: EVENT_TEXT_IN_INK.test(source.code),
      }).toEqual({ file: source.relative, writesInInk: true });
    }
  });
});

/*
 * The finders catch what they are for - so an empty list above means the
 * screens are clean, not that a pattern stopped matching.
 */
describe("the guard's finders", () => {
  test("find palettes and hashing brought in for colours", () => {
    expect(
      findColorSources(
        'import { Blue500, BrightColors } from "Common/Types/BrandColors";',
      ),
    ).toEqual(["Common/Types/BrandColors"]);
    expect(
      findColorSources('import HashCode from "Common/Types/HashCode";'),
    ).toEqual(["Common/Types/HashCode"]);
    expect(
      findColorSources(
        'import { pickColorForName } from "Common/Utils/DistinctColor";',
      ),
    ).toEqual(["Common/Utils/DistinctColor"]);
    expect(
      findColorSources(
        'import { COLOR_PICKER_SWATCHES } from "Common/UI/Components/ColorPicker/ColorPalette";',
      ),
    ).toEqual(["Common/UI/Components/ColorPicker/ColorPalette"]);
    // A pill's named colour is not a person's colour.
    expect(
      findColorSources(
        'import { Green, Red } from "Common/Types/BrandColors";',
      ),
    ).toEqual([]);
  });

  test("find a second colour-for-a-person function", () => {
    expect(
      findPersonColorFunctions(
        "export function getTimelineColorForUserId(userId: string): string {",
      ),
    ).toEqual(["getTimelineColorForUserId"]);
    expect(
      findPersonColorFunctions("const getColorForUser = (id) => id;"),
    ).toEqual(["getColorForUser"]);
    expect(findPersonColorFunctions("function getPersonColour(id) {}")).toEqual(
      ["getPersonColour"],
    );
    expect(findPersonColorFunctions("function getUserInitials() {}")).toEqual(
      [],
    );
  });

  test("read whole opening tags, past an inline arrow function", () => {
    expect(
      openingTags(
        '<button onClick={() => { go(); }} className="a">Go</button>',
      ),
    ).toEqual(['<button onClick={() => { go(); }} className="a">']);
    expect(openingTags('<span className="dot" />')).toEqual([
      '<span className="dot" />',
    ]);
  });

  test("find text put on a person's bare colour, or a redundant text-white", () => {
    expect(
      findBareColorsBehindText(
        '<span className="h-6 w-6 text-white" style={{ backgroundColor: colors.getColor(id) }}>{initials}</span>',
      ),
    ).toHaveLength(1);
    expect(
      findBareColorsBehindText(
        '<span className="h-6 w-6 text-white" style={colors.getAvatarStyle(id)}>{initials}</span>',
      ),
    ).toHaveLength(1);
    // A dot holds no text: the bare colour is right for it.
    expect(
      findBareColorsBehindText(
        '<span className="h-2 w-2" style={{ backgroundColor: colors.getColor(id) }} />',
      ),
    ).toEqual([]);
    expect(
      findBareColorsBehindText(
        '<span className="h-6 w-6" style={colors.getAvatarStyle(id)}>{initials}</span>',
      ),
    ).toEqual([]);
  });

  test("find a colouring made on the spot", () => {
    expect(
      findOwnColourings(
        "const colors: PersonColors = PersonColors.of({ people });",
      ),
    ).toEqual(["PersonColors.of("]);
    expect(
      findOwnColourings("style={PersonColors.NOBODY.getAvatarStyle(id)}"),
    ).toEqual(["PersonColors.NOBODY."]);
    // A page's starting value is not a colouring of anyone.
    expect(
      findOwnColourings("useState<PersonColors>(PersonColors.NOBODY)"),
    ).toEqual([]);
    expect(
      findOwnColourings("const colors: PersonColors = usePersonColors();"),
    ).toEqual([]);
  });

  test("find a calendar block painted in a person's colour, and its ink", () => {
    expect(
      EVENT_IN_PERSON_COLOR.test(
        "previewEvent.color = colors.getColor(displayedUserId);",
      ),
    ).toBe(true);
    expect(
      EVENT_TEXT_IN_INK.test(
        "previewEvent.textColor = colors.getInk(displayedUserId);",
      ),
    ).toBe(true);
    expect(EVENT_IN_PERSON_COLOR.test("event.color = Blue500;")).toBe(false);
  });

  test("read past what comments say", () => {
    expect(
      findColorSources(
        stripComments(
          '/* import { BrightColors } from "Common/Types/BrandColors"; */',
        ),
      ),
    ).toEqual([]);
  });
});
