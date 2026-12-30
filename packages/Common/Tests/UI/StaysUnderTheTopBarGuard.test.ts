// UX rule: Docs/ux/README.md#the-top-bar
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import {
  ClassCandidate,
  collectClassCandidates,
  describeCandidate,
} from "../ClassStrings";
import {
  listScanRoots,
  listSourceFiles,
  toRelativePath,
} from "../ForeignHiddenRuleGuard";

/*
 * WHAT STAYS IN SIGHT AS A PAGE SCROLLS STAYS UNDER THE TOP BAR, AND SO DOES
 * THE PLACE A LINK OR A BUTTON GOES TO.
 *
 * The top bar covers the top of the window, and on an incident's page the
 * slim bar with its buttons does too. A panel that sticks to the window's own
 * top (`sticky top-4`) scrolls behind them: the preview of a status page, the
 * questions to add to a form and a trace's span lost their upper part, the
 * buttons for the insights that are ticked went altogether (#22181). A button
 * that goes to a place on the page (`scroll-mt-4`) lands behind them too. How
 * far down the window is covered is published as --app-header-height, and
 * UI/Utils/PageTop has the classes that start from there.
 *
 * This reads every class string of every front end. One that sticks with a
 * gap above it, or is landed on with one, that does not start from
 * --app-header-height is found. A heading that sticks inside a box that
 * scrolls by itself - a dialog, a drawer, a list - sits flush at that box's
 * top (`top-0`), and is left alone, so a strip that sticks to the page at
 * `top-0` is not seen here: packages/E2E/NavigationSearch/StickyPanels.spec.ts
 * scrolls the pages themselves.
 */

const REPOSITORY_ROOT: string = path.resolve(__dirname, "../../../..");

// What scrolls in a box of its own, which no bar covers.
const IN_A_BOX_OF_ITS_OWN: Record<string, string> = {
  "packages/App/FeatureSet/Dashboard/src/Components/Postmortem/Document/PostmortemWorkspace.tsx":
    "A postmortem in full screen: its own bar is above the box that scrolls.",
  "packages/Common/UI/Components/Workflow/ComponentSettingsSection.tsx":
    "The settings of a workflow's step scroll in their own panel.",
  "packages/Common/UI/Components/Workflow/ComponentsModal.tsx":
    "The steps to add are a list in a dialog, under the dialog's own search.",
};

const STICKS: RegExp = /^sticky$/;
// top-2, top-[24px], top-[calc(4rem+1px)]; not top-0, -top-5, top-auto, top-full.
const GAP_ABOVE: RegExp = /^top-(?!0$|auto$|full$)/;
// scroll-mt-4, scroll-mt-[8rem]; not scroll-mt-0.
const LANDING_GAP: RegExp = /^scroll-mt-(?!0$)/;
const PAGE_TOP_HEIGHT: string = "--app-header-height";

// The utility a class sets, without its variants (lg:, dark:, !).
function utilityOf(token: string): string {
  // Not the colons inside an arbitrary value: top-[var(--x)].
  const bracket: number = token.indexOf("[");
  const end: number = bracket === -1 ? token.length : bracket;

  return token.slice(token.lastIndexOf(":", end) + 1).replace(/^!/, "");
}

// Measured from the window's own top, where the top bar is.
function isPlacedFromTheWindow(candidate: ClassCandidate): boolean {
  const utilities: Array<string> = candidate.classText
    .split(" ")
    .map(utilityOf);
  const isGuessed: (gap: RegExp) => boolean = (gap: RegExp): boolean => {
    return utilities.some((utility: string): boolean => {
      return gap.test(utility) && !utility.includes(PAGE_TOP_HEIGHT);
    });
  };
  const isSticky: boolean = utilities.some((utility: string): boolean => {
    return STICKS.test(utility);
  });

  return (isSticky && isGuessed(GAP_ABOVE)) || isGuessed(LANDING_GAP);
}

function classStringsOf(file: string): Array<ClassCandidate> {
  return collectClassCandidates(
    toRelativePath(REPOSITORY_ROOT, file),
    fs.readFileSync(file, "utf8"),
  );
}

function classTextsFound(lines: Array<string>): Array<string> {
  return collectClassCandidates("Example.tsx", lines.join("\n"))
    .filter(isPlacedFromTheWindow)
    .map((candidate: ClassCandidate): string => {
      return candidate.classText;
    });
}

describe("what stays in sight as a page scrolls, and what a button goes to", () => {
  const files: Array<string> = listScanRoots(REPOSITORY_ROOT).flatMap(
    (root: string): Array<string> => {
      return listSourceFiles(root);
    },
  );
  const found: Array<ClassCandidate> = files
    .flatMap(classStringsOf)
    .filter(isPlacedFromTheWindow);

  test("is placed under what covers the top of the window, never from the window's own top", () => {
    // The walk reached the front ends, so an empty list means something.
    expect(files.length).toBeGreaterThan(1000);

    expect(
      found
        .filter((candidate: ClassCandidate): boolean => {
          return !(candidate.file in IN_A_BOX_OF_ITS_OWN);
        })
        .map(describeCandidate),
    ).toEqual([]);
  });

  test("every box of its own on the list still holds something placed from its top", () => {
    expect(
      Object.keys(IN_A_BOX_OF_ITS_OWN).filter((file: string): boolean => {
        return !found.some((candidate: ClassCandidate): boolean => {
          return candidate.file === file;
        });
      }),
    ).toEqual([]);
  });

  test("the guard finds a gap in any spelling, and leaves a heading in its own box alone", () => {
    expect(
      classTextsFound([
        'const a: string = "sticky top-2 z-20 flex";',
        'const b: string = "rounded-xl lg:sticky lg:top-4";',
        'const c: string = `border ${open ? "xl:sticky xl:top-[24px]" : ""}`;',
        'const d: string = "sticky top-[calc(4rem+1px)]";',
        'const l: string = "scroll-mt-32 space-y-6";',
        // Right: the bar's height first, then the gap.
        'const e: string = "sticky top-[calc(var(--app-header-height,0px)+0.5rem)]";',
        'const f: string = "lg:sticky lg:top-[calc(var(--app-header-height,0px)+1.5rem)]";',
        // Flush in a box of its own, at the window's foot, or not sticky.
        'const g: string = "sticky top-0 bg-white";',
        'const h: string = "sticky -top-5 bg-white";',
        'const i: string = "sticky bottom-4 z-30";',
        'const j: string = "sticky left-0 top-auto";',
        'const k: string = "absolute top-4";',
        'const m: string = "scroll-mt-[calc(var(--app-header-height,0px)+1.5rem)]";',
      ]),
    ).toEqual([
      "sticky top-2 z-20 flex",
      "rounded-xl lg:sticky lg:top-4",
      "border xl:sticky xl:top-[24px]",
      "sticky top-[calc(4rem+1px)]",
      "scroll-mt-32 space-y-6",
    ]);
  });
});
