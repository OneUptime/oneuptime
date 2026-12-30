import { afterEach, describe, expect, jest, test } from "@jest/globals";
import "@testing-library/jest-dom";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import fs from "fs";
import type { Mock } from "jest-mock";
import path from "path";
import * as React from "react";
import IconProp from "../../../Types/Icon/IconProp";
import FeedEventTypeChecklist from "../../../UI/Components/Feed/FeedEventTypeChecklist";
import { FeedEventTypeOption } from "../../../UI/Components/Feed/FeedOptions";
import SearchBox from "../../../UI/Components/Header/SearchBox";
import { listScanRoots, listSourceFiles } from "../../ForeignHiddenRuleGuard";

/*
 * SEARCH BOX ICON ALIGNMENT AND CLEAR-CONTROL REGRESSION SUITE (#13130).
 *
 * <Icon> renders an unstyled wrapper <div> around its <svg> and applies
 * className to the <svg>. Passing `absolute` directly on <Icon> leaves a
 * zero-height <div> in normal flow — inside a `flex items-center` container
 * that collapses the <div> to the vertical midpoint, dropping the <svg>
 * downward onto the bottom border of the input (as happened in SideMenu's
 * "Filter settings…" search box).
 *
 * Leading search icons must instead sit inside a positioned wrapper element
 * (`pointer-events-none absolute inset-y-0 start-0 flex items-center`) or in
 * normal flex flow beside a transparent input. And any `type="search"` input
 * that renders its own clear button must hide WebKit's native cancel button
 * so browsers do not draw two overlapping clear controls.
 *
 * The shared Input has a box of its own that is `relative`, so one that comes
 * after the icon is painted over it, white field and all: a status page's
 * groups and resources, the project picker and a pod's environment variables
 * kept the room for the icon and never showed it (seen in #22181). Over an
 * Input the icon's box says z-10 as well.
 */

const REPOSITORY_ROOT: string = path.resolve(
  __dirname,
  "..",
  "..",
  "..",
  "..",
  "..",
);

const ICON_TAG_REGEX: RegExp = /<Icon\b[\s\S]*?\/>/g;
const ABSOLUTE_CLASS_REGEX: RegExp = /\babsolute\b/;

const INPUT_REGEX: RegExp = /<Input\b/g;
const ANY_FIELD_REGEX: RegExp = /<(?:Input|input)\b/;
// A box laid over what follows it, which cannot be pressed.
const LAID_OVER_REGEX: RegExp =
  /className=(?:"|\{`|\{")([^"`]*\bpointer-events-none\b[^"`]*\babsolute\b[^"`]*)/g;
const STANDS_ABOVE_REGEX: RegExp = /(?:^|\s)z-(?:\d|\[)/;
const BOX_OF_ITS_OWN_REGEX: RegExp = /outerDivClassName="([^"]*)"/;
const RELATIVE_CLASS_REGEX: RegExp = /\brelative\b/;
const NO_PAPER_REGEX: RegExp = /\bbg-transparent\b/;
// How far back from the <Input> its icon's box opens.
const NEARBY: number = 700;

// Its own box is not positioned, or it has no paper to paint over the icon.
function letsTheIconThrough(input: string): boolean {
  const box: string | undefined = BOX_OF_ITS_OWN_REGEX.exec(input)?.[1];

  return (
    (box !== undefined && !RELATIVE_CLASS_REGEX.test(box)) ||
    NO_PAPER_REGEX.test(input)
  );
}

// The lines of the <Input>s whose icon is painted over.
function linesOfHiddenIcons(source: string): Array<number> {
  return Array.from(source.matchAll(INPUT_REGEX)).flatMap(
    (match: RegExpMatchArray): Array<number> => {
      const start: number = match.index!;
      const before: string = source.slice(Math.max(0, start - NEARBY), start);
      const icon: RegExpMatchArray | undefined = Array.from(
        before.matchAll(LAID_OVER_REGEX),
      ).pop();
      const input: string = source.slice(start, source.indexOf("/>", start));

      if (
        !icon ||
        // It belongs to a field in between.
        ANY_FIELD_REGEX.test(before.slice(icon.index)) ||
        STANDS_ABOVE_REGEX.test(icon[1]!) ||
        letsTheIconThrough(input)
      ) {
        return [];
      }

      return [source.slice(0, start).split("\n").length];
    },
  );
}

afterEach(() => {
  cleanup();
});

describe("Search box icon alignment across frontends (#13130)", () => {
  test("no component passes `absolute` directly on <Icon> (wrap <Icon> in a positioned span instead)", () => {
    const files: Array<string> = listScanRoots(REPOSITORY_ROOT)
      .flatMap(listSourceFiles)
      .filter((file: string): boolean => {
        return file.endsWith(".tsx") || file.endsWith(".jsx");
      });

    expect(files.length).toBeGreaterThan(50);

    const violations: Array<string> = [];

    for (const file of files) {
      const source: string = fs.readFileSync(file, "utf8");
      let match: RegExpExecArray | null;
      ICON_TAG_REGEX.lastIndex = 0;

      while ((match = ICON_TAG_REGEX.exec(source)) !== null) {
        if (ABSOLUTE_CLASS_REGEX.test(match[0])) {
          const lineNumber: number = source
            .slice(0, match.index)
            .split("\n").length;
          const relativeFile: string = path
            .relative(REPOSITORY_ROOT, file)
            .split(path.sep)
            .join("/");
          violations.push(`${relativeFile}:${lineNumber}`);
        }
      }
    }

    expect(violations).toEqual([]);
  });

  test("an icon laid over the shared Input stands above the field's own box", () => {
    const hidden: Array<string> = listScanRoots(REPOSITORY_ROOT)
      .flatMap(listSourceFiles)
      .flatMap((file: string): Array<string> => {
        return linesOfHiddenIcons(fs.readFileSync(file, "utf8")).map(
          (line: number): string => {
            return `${path
              .relative(REPOSITORY_ROOT, file)
              .split(path.sep)
              .join("/")}:${line}`;
          },
        );
      });

    expect(hidden).toEqual([]);
  });

  test("an icon that is painted over is found, and the others are left alone", () => {
    const field: (icon: string, input: string) => string = (
      icon: string,
      input: string,
    ): string => {
      return [
        '<div className="relative">',
        `  <span aria-hidden="true" className="${icon}">`,
        "    <Icon icon={IconProp.Search} />",
        "  </span>",
        `  <${input}`,
        "    onChange={(value: string) => {",
        "      setText(value);",
        "    }}",
        "  />",
        "</div>",
      ].join("\n");
    };
    const laidOver: string = "pointer-events-none absolute inset-y-0 start-0";

    // Input's own box is relative unless it is told otherwise.
    expect(linesOfHiddenIcons(field(laidOver, "Input"))).toEqual([5]);
    expect(
      linesOfHiddenIcons(
        field(laidOver, 'Input outerDivClassName="relative w-full"'),
      ),
    ).toEqual([5]);

    for (const [icon, input] of [
      [`${laidOver} z-10`, "Input"],
      // Nothing of the field's is painted over it.
      [laidOver, 'Input outerDivClassName="w-full"'],
      [laidOver, 'Input className="bg-transparent ps-9"'],
      // A plain input is not positioned.
      [laidOver, "input"],
      // No icon's box: it can be pressed, or it stands in line.
      ["absolute inset-y-0 end-0", "Input"],
      ["pointer-events-none flex", "Input"],
    ] as Array<[string, string]>) {
      expect(linesOfHiddenIcons(field(icon, input))).toEqual([]);
    }

    // The icon of the field before it.
    expect(
      linesOfHiddenIcons(`${field(laidOver, "input")}\n<Input value={text} />`),
    ).toEqual([]);
  });

  test("Theme.css remaps group-focus-within:text-indigo-500 for focused search icons in dark mode", () => {
    const themeCss: string = fs.readFileSync(
      path.join(REPOSITORY_ROOT, "packages/Common/UI/Styles/Theme.css"),
      "utf8",
    );

    expect(themeCss).toContain('[class~="group-focus-within:text-indigo-500"]');
  });

  test("AskAiHistory hides native webkit search cancel button when rendering its custom clear button", () => {
    const askAiHistoryPath: string = path.join(
      REPOSITORY_ROOT,
      "packages/App/FeatureSet/Dashboard/src/Components/AIChat/AskAiHistory.tsx",
    );
    const source: string = fs.readFileSync(askAiHistoryPath, "utf8");

    expect(source).toContain("[&::-webkit-search-cancel-button]:hidden");
    expect(source).toContain("inset-y-0 start-0 flex items-center");
  });

  test("Dashboard sibling search boxes with fixed top offsets or missing pointer-events are fixed", () => {
    const checkedFiles: Array<string> = [
      "packages/App/FeatureSet/Dashboard/src/Components/ResourceTopology/ResourceTopologyMap.tsx",
      "packages/App/FeatureSet/Dashboard/src/Components/Topology/InfrastructureExplorer.tsx",
      "packages/App/FeatureSet/Dashboard/src/Components/Profiles/FlamegraphView.tsx",
      "packages/App/FeatureSet/Dashboard/src/Components/Profiles/ProfileFunctionList.tsx",
      "packages/App/FeatureSet/Dashboard/src/Components/Runbook/RunbookPicker.tsx",
      "packages/App/FeatureSet/Dashboard/src/Components/EventNotes/EventNotes.tsx",
      "packages/App/FeatureSet/Dashboard/src/Components/AIInsights/InsightFilterBar.tsx",
    ];

    for (const relPath of checkedFiles) {
      const source: string = fs.readFileSync(
        path.join(REPOSITORY_ROOT, relPath),
        "utf8",
      );
      expect(source).toContain(
        "pointer-events-none absolute inset-y-0 start-0 flex items-center",
      );
    }
  });
});

describe("Shared search box components render centered leading icons and clean clear ergonomics", () => {
  test("Header SearchBox renders a centered leading search icon and wires label htmlFor to input id", () => {
    const onChange: Mock<(search: string) => void> =
      jest.fn<(search: string) => void>();

    render(<SearchBox onChange={onChange} />);

    const input: HTMLElement = screen.getByLabelText("Search");
    expect(input).toHaveAttribute("id");
    expect(input).toHaveAttribute("data-unsaved-changes-ignore");

    const wrapper: HTMLElement | null = input.closest(".group.relative");
    expect(wrapper).not.toBeNull();

    const iconWrapper: HTMLElement | null = wrapper!.querySelector(
      "span[aria-hidden='true']",
    );
    expect(iconWrapper).not.toBeNull();
    expect(iconWrapper).toHaveClass(
      "pointer-events-none",
      "absolute",
      "inset-y-0",
      "start-0",
      "flex",
      "items-center",
    );

    const svg: SVGElement | null = iconWrapper!.querySelector("svg");
    expect(svg).not.toBeNull();
    expect(svg!.getAttribute("class") || "").not.toContain("absolute");

    fireEvent.change(input, { target: { value: "monitors" } });
    expect(onChange).toHaveBeenCalledWith("monitors");
  });

  test("FeedEventTypeChecklist renders a centered search icon, clear button, and Escape-to-clear", () => {
    const options: Array<FeedEventTypeOption> = Array.from(
      { length: 10 },
      (_item: unknown, index: number): FeedEventTypeOption => {
        return {
          value: `event-${index}`,
          label: `Event Type ${index}`,
          icon: IconProp.Bell,
        };
      },
    );

    render(
      <FeedEventTypeChecklist
        eventTypeOptions={options}
        selectedEventTypes={[]}
        onChange={jest.fn()}
      />,
    );

    const searchInput: HTMLElement = screen.getByTestId("feed-options-search");
    const wrapper: HTMLElement | null = searchInput.parentElement;
    expect(wrapper).not.toBeNull();
    expect(wrapper).toHaveClass("group", "relative");

    const iconWrapper: HTMLElement | null = wrapper!.querySelector(
      "span[aria-hidden='true']",
    );
    expect(iconWrapper).not.toBeNull();
    expect(iconWrapper).toHaveClass(
      "pointer-events-none",
      "absolute",
      "inset-y-0",
      "start-0",
      "flex",
      "items-center",
    );

    // Clear button hidden while empty.
    expect(screen.queryByRole("button", { name: "Clear search" })).toBeNull();

    // Typing shows clear button and filters list.
    fireEvent.change(searchInput, { target: { value: "Event Type 9" } });
    const clearButton: HTMLElement = screen.getByRole("button", {
      name: "Clear search",
    });
    expect(clearButton).toHaveClass("absolute", "inset-y-0", "end-1.5");

    // Clicking clear empties input and keeps focus in input.
    fireEvent.click(clearButton);
    expect(searchInput).toHaveValue("");
    expect(document.activeElement).toBe(searchInput);

    // Escape clears a non-empty query.
    fireEvent.change(searchInput, { target: { value: "Event Type 2" } });
    expect(searchInput).toHaveValue("Event Type 2");
    fireEvent.keyDown(searchInput, { key: "Escape" });
    expect(searchInput).toHaveValue("");
  });
});
