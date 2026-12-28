import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * Dashboard motion stylesheet contract (Theme.css and Tooltip.css).
 *
 * Every entrance animation and tactile transition across the Dashboard shares
 * one restraint-first motion system:
 *   - short durations (140-220ms) with exponential ease-out and zero bounce;
 *   - all motion strictly gated on `@media (prefers-reduced-motion: no-preference)`;
 *   - one-shot entrances end at `transform: none` with no `forwards` fill so
 *     no transform lingers to create a containing block for `position: fixed`;
 *   - LayeredPopover animates its child surface rather than `.layered-popover`
 *     itself so Popper's inline `translate3d(...)` positioning is untouched;
 *   - dead `tailwindcss-animate` plugin utilities stay removed.
 */

const THEME_CSS_PATH: string = path.resolve(
  __dirname,
  "..",
  "..",
  "..",
  "UI",
  "Styles",
  "Theme.css",
);

const TOOLTIP_CSS_PATH: string = path.resolve(
  __dirname,
  "..",
  "..",
  "..",
  "UI",
  "Components",
  "Tooltip",
  "Tooltip.css",
);

const THEME_CSS: string = fs.readFileSync(THEME_CSS_PATH, "utf8");
const TOOLTIP_CSS: string = fs.readFileSync(TOOLTIP_CSS_PATH, "utf8");

function blocksOpenedBy(source: string, prelude: string): Array<string> {
  const blocks: Array<string> = [];
  let from: number = 0;

  for (;;) {
    const at: number = source.indexOf(`${prelude} {`, from);

    if (at === -1) {
      return blocks;
    }

    const open: number = source.indexOf("{", at);
    let depth: number = 0;
    let close: number = open;

    for (let index: number = open; index < source.length; index++) {
      if (source[index] === "{") {
        depth++;
      } else if (source[index] === "}") {
        depth--;

        if (depth === 0) {
          close = index;
          break;
        }
      }
    }

    blocks.push(source.slice(open + 1, close));
    from = close + 1;
  }
}

function collapse(text: string): string {
  return text.replace(/\s+/g, " ").trim();
}

describe("Dashboard motion primitives in Theme.css", () => {
  test("defines shared motion timing and ease-out tokens on :root", () => {
    const rootBlock: string = blocksOpenedBy(THEME_CSS, ":root")
      .map(collapse)
      .join(" ");

    expect(rootBlock).toContain(
      "--ou-ease-out: cubic-bezier(0.16, 1, 0.3, 1);",
    );
    expect(rootBlock).toContain("--ou-duration-fast: 140ms;");
    expect(rootBlock).toContain("--ou-duration-normal: 180ms;");
    expect(rootBlock).toContain("--ou-duration-slow: 220ms;");
  });

  test("gates every subtle motion class strictly under prefers-reduced-motion: no-preference", () => {
    const motionBlocks: string = blocksOpenedBy(
      THEME_CSS,
      "@media (prefers-reduced-motion: no-preference)",
    )
      .map(collapse)
      .join(" ");

    const motionClasses: Array<string> = [
      ".ou-animate-pop-in",
      ".ou-animate-menu-in",
      ".ou-animate-menu-up-in",
      ".ou-animate-fade-in",
      ".ou-animate-panel-in",
      ".ou-animate-toast-in",
      ".ou-status-ring",
      ".ou-pressable",
      ".ou-dashboard-widget",
      ".ou-dashboard-widget-active",
    ];

    for (const className of motionClasses) {
      expect(motionBlocks).toContain(`${className} {`);

      // Must not be declared outside the motion-safe media block.
      const occurrencesInWholeSheet: number =
        THEME_CSS.split(`${className} {`).length - 1;
      const occurrencesInMotionBlocks: number =
        motionBlocks.split(`${className} {`).length - 1;

      expect({
        className,
        occurrencesInWholeSheet,
        occurrencesInMotionBlocks,
      }).toEqual({
        className,
        occurrencesInWholeSheet: 1,
        occurrencesInMotionBlocks: 1,
      });
    }
  });

  test("one-shot transform entrances end at transform: none without forwards fill", () => {
    const transformEntrances: Array<[string, string]> = [
      ["ou-pop-in", ".ou-animate-pop-in"],
      ["ou-menu-in", ".ou-animate-menu-in"],
      ["ou-menu-up-in", ".ou-animate-menu-up-in"],
      ["ou-panel-in", ".ou-animate-panel-in"],
      ["ou-toast-in", ".ou-animate-toast-in"],
    ];

    const motionBlocks: string = blocksOpenedBy(
      THEME_CSS,
      "@media (prefers-reduced-motion: no-preference)",
    )
      .map(collapse)
      .join(" ");

    for (const [keyframeName, className] of transformEntrances) {
      const frames: Array<string> = blocksOpenedBy(
        THEME_CSS,
        `@keyframes ${keyframeName}`,
      ).map(collapse);

      expect(frames).toHaveLength(1);
      expect(frames[0]).toContain("to { opacity: 1; transform: none; }");

      const ruleMatch: RegExpMatchArray | null = motionBlocks.match(
        new RegExp(`\\${className} \\{([^}]+)\\}`),
      );
      expect(ruleMatch).not.toBeNull();
      expect(ruleMatch![1]).not.toContain("forwards");
    }
  });

  test("ou-fade-in animates opacity only so ancestors of unportalled modals never gain a transform", () => {
    const fadeFrames: Array<string> = blocksOpenedBy(
      THEME_CSS,
      "@keyframes ou-fade-in",
    ).map(collapse);

    expect(fadeFrames).toEqual(["from { opacity: 0; } to { opacity: 1; }"]);
    expect(fadeFrames[0]).not.toContain("transform");
  });

  test("ou-pressable applies a subtle scale only while actively pressed and enabled", () => {
    const motionBlocks: string = blocksOpenedBy(
      THEME_CSS,
      "@media (prefers-reduced-motion: no-preference)",
    )
      .map(collapse)
      .join(" ");

    expect(motionBlocks).toContain(
      ".ou-pressable:active:not(:disabled) { transform: scale(0.985); }",
    );
    const restingMatch: RegExpMatchArray | null = motionBlocks.match(
      /\.ou-pressable \{([^}]+)\}/,
    );
    expect(restingMatch).not.toBeNull();
    expect(restingMatch![1]).not.toContain("transform:");
  });

  test("motion rules precede spinner arc overrides and the right-to-left section", () => {
    const spinnerIndex: number = THEME_CSS.indexOf(
      "html.dark .border-t-indigo-500,",
    );
    const rtlIndex: number = THEME_CSS.indexOf(
      " * Right to left. A Persian page",
    );

    expect(THEME_CSS.indexOf("@keyframes ou-menu-in")).toBeLessThan(
      spinnerIndex,
    );
    expect(THEME_CSS.indexOf(".ou-dashboard-widget-active")).toBeLessThan(
      spinnerIndex,
    );
    expect(spinnerIndex).toBeLessThan(rtlIndex);
  });
});

describe("LayeredPopover and Tooltip motion in Tooltip.css", () => {
  test("animates only the portalled child surface under prefers-reduced-motion: no-preference", () => {
    const motionBlocks: string = blocksOpenedBy(
      TOOLTIP_CSS,
      "@media (prefers-reduced-motion: no-preference)",
    )
      .map(collapse)
      .join(" ");

    expect(motionBlocks).toContain(
      '.layered-popover[data-popper-placement^="bottom"] > :first-child',
    );
    expect(motionBlocks).toContain(
      '.layered-popover[data-popper-placement^="top"] > :first-child',
    );
    expect(motionBlocks).not.toContain("forwards");

    // Popper owns transform on .layered-popover itself: never animate it directly.
    expect(motionBlocks).not.toMatch(
      /\.layered-popover\[data-popper-placement[^\]]*\]\s*\{/,
    );

    // Once entered, subsequent scroll-driven placement flips do not replay the entrance.
    expect(motionBlocks).toContain(
      '.layered-popover[data-popper-placement][data-layered-popover-entered="true"] > :first-child { animation: none; }',
    );
  });

  test("popover entrance keyframes keep horizontal width and aligned edges invariant from frame 0", () => {
    for (const [keyframeName, expectedFromTransform] of [
      ["ou-popover-enter-down", "translateY(-4px)"],
      ["ou-popover-enter-up", "translateY(4px)"],
    ] as const) {
      const frames: Array<string> = blocksOpenedBy(
        TOOLTIP_CSS,
        `@keyframes ${keyframeName}`,
      ).map(collapse);

      expect(frames).toHaveLength(1);
      expect(frames[0]).toContain(
        `from { opacity: 0; transform: ${expectedFromTransform}; }`,
      );
      expect(frames[0]).toContain("to { opacity: 1; transform: none; }");
      /*
       * Horizontal scaling or X-translation shifts right-aligned popovers inward
       * and shrinks trigger-width-matched suggestion lists on frame 0.
       */
      expect(frames[0]).not.toMatch(/\bscale(?:X|3d)?\s*\(/i);
      expect(frames[0]).not.toMatch(/\btranslate(?:X|3d)?\s*\(/i);
    }
  });

  test("disables Tippy box transitions under prefers-reduced-motion: reduce", () => {
    const reducedBlocks: string = blocksOpenedBy(
      TOOLTIP_CSS,
      "@media (prefers-reduced-motion: reduce)",
    )
      .map(collapse)
      .join(" ");

    expect(reducedBlocks).toContain(
      ".tippy-box { transition-duration: 0ms !important; }",
    );
  });
});

describe("Dead tailwindcss-animate classes stay removed", () => {
  const repairedFiles: Array<string> = [
    "Header/IconDropdown/IconDropdownMenu.tsx",
    "SideMenu/SideMenu.tsx",
    "ModelTable/BaseModelTable.tsx",
  ];

  test.each(repairedFiles)(
    "%s uses Theme.css motion primitives instead of dead tailwindcss-animate utilities",
    (relativePath: string) => {
      const source: string = fs.readFileSync(
        path.resolve(
          __dirname,
          "..",
          "..",
          "..",
          "UI",
          "Components",
          relativePath,
        ),
        "utf8",
      );

      expect(source).not.toMatch(/\banimate-in\b/);
      expect(source).not.toMatch(/\bslide-in-from-/);
      expect(source).toContain("ou-animate-menu-in");
    },
  );
});
