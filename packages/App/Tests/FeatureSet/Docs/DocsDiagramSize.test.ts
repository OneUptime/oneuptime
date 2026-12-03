import {
  CssRule,
  DOCS_STYLESHEET,
  declaredIn,
  readCssRules,
} from "./DocsStylesheet";
import { describe, expect, it } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * How big the docs draw a diagram. Mermaid lays a diagram out at a size of
 * its own, and the docs' diagram script (Static/js/diagrams.js) used to
 * stretch every diagram to the column's full width: the overhaul's narrow
 * top-to-bottom diagrams were drawn up to twice their size, a 263px one
 * 590px wide with 36px labels. The final pass of the overhaul (task 40)
 * draws each at its own size, in the middle of the column, and a wider one
 * smaller to fit - down to 3/4 of its size, its 16px labels no smaller than
 * the 12px of a callout's label or a code sample's file name; wider still,
 * its box scrolls. So a diagram up to 786px wide fits the 590px column.
 *
 * Common's DocsDiagramScript runs the script in jsdom and E2E's
 * DocsDiagramSizes draws real diagrams in a browser; these hold the numbers
 * the rule rests on, and the stylesheet that places the drawing.
 */

// The diagram script, which every docs page links from its head (#12600).
const DIAGRAM_SCRIPT: string = fs.readFileSync(
  path.resolve(__dirname, "../../../FeatureSet/Docs/Static/js/diagrams.js"),
  "utf8",
);

const RULES: Array<CssRule> = readCssRules(DOCS_STYLESHEET);

const DIAGRAM_SVG: string = ".docs-diagram .mermaid svg";
// The docs' smallest text that is read, not glanced at: 12px.
const SMALL_TEXT: ReadonlyArray<string> = [
  ".docs-callout__label",
  ".docs-code__title",
];
// Mermaid's flowchart labels: 16px.
const MERMAID_FONT_SIZE: number = 16;
// The docs' root font size, which rem is relative to.
const ROOT_FONT_SIZE: number = 16;
// What the docs' article gives a diagram at 1280px.
const COLUMN: number = 590;
// The script's smallest scale, written as a fraction: "3 / 4".
const MIN_SCALE_DECLARATION: RegExp =
  /const MIN_DIAGRAM_SCALE = (\d+) \/ (\d+);/;

const smallestScale: () => number = (): number => {
  const scale: RegExpMatchArray | null = DIAGRAM_SCRIPT.match(
    MIN_SCALE_DECLARATION,
  );

  expect(scale).not.toBeNull();

  return Number(scale?.[1]) / Number(scale?.[2]);
};

describe("a docs diagram's size", () => {
  it.each(SMALL_TEXT)(
    "shrinks a wide diagram's labels no smaller than %s's text",
    (selector: string) => {
      const size: string | undefined = declaredIn(RULES, selector, "font-size");

      expect(size).toBe("0.75rem");
      expect(smallestScale() * MERMAID_FONT_SIZE).toBe(
        parseFloat(size as string) * ROOT_FONT_SIZE,
      );
    },
  );

  it("fits a diagram up to 786px wide into the column whole", () => {
    expect(Math.floor(COLUMN / smallestScale())).toBe(786);
  });

  it("draws a diagram at its own width, at most the column's, and at least the smallest scale of it", () => {
    expect(DIAGRAM_SCRIPT).toContain(
      "svg.style.width = Math.ceil(naturalWidth) + 'px';",
    );
    expect(DIAGRAM_SCRIPT).toContain("svg.style.maxWidth = '100%';");
    expect(DIAGRAM_SCRIPT).toContain(
      "svg.style.minWidth = Math.ceil(naturalWidth * MIN_DIAGRAM_SCALE) + 'px';",
    );
    // Never the column's full width whatever the diagram's own.
    expect(DIAGRAM_SCRIPT).not.toContain("svg.style.width = '100%'");
    expect(DIAGRAM_SCRIPT).not.toContain("svg.style.maxWidth = 'none'");
  });

  it("places the drawing in the middle of its box, its height following its width", () => {
    expect(declaredIn(RULES, DIAGRAM_SVG, "display")).toBe("block");
    expect(declaredIn(RULES, DIAGRAM_SVG, "margin-inline")).toBe("auto");
    expect(declaredIn(RULES, DIAGRAM_SVG, "height")).toBe("auto");
  });

  it("scrolls a diagram too wide for the column inside its own box", () => {
    expect(declaredIn(RULES, ".docs-diagram", "overflow-x")).toBe("auto");
    // Left to right on every page, so a scrolled diagram starts at its left edge.
    expect(declaredIn(RULES, ".docs-diagram", "direction")).toBe("ltr");
  });
});
