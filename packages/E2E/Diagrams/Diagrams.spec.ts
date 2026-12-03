import {
  ConsoleMessage,
  Locator,
  Page,
  Response,
  Route,
  expect,
  test,
} from "@playwright/test";
import fs from "fs";
import path from "path";
import { boxesInOneFrame } from "../SuiteHelpers/Frames";

/*
 * Diagrams in a real browser, the three ways OneUptime draws them: the
 * Dashboard's MarkdownViewer, the docs and the blog. Each runs mermaid built
 * from its ES module source, with the katex npm installed for Common - none
 * of mermaid's prebuilt bundles, which carry their own copies. jsdom draws
 * nothing (mermaid measures text with the browser's layout), so this is the
 * one place a diagram, and a $$...$$ label set by KaTeX, is seen being drawn.
 */

const INSTALLED_KATEX_VERSION: string = (
  JSON.parse(
    fs.readFileSync(
      path.resolve(__dirname, "../../Common/node_modules/katex/package.json"),
      "utf8",
    ),
  ) as { version: string }
).version;

// What a Persian docs page says in place of a diagram it could not draw.
const PERSIAN_NOT_DRAWN: string = (
  JSON.parse(
    fs.readFileSync(
      path.resolve(__dirname, "../../App/FeatureSet/Docs/Locales/fa.json"),
      "utf8",
    ),
  ) as { ui: { diagramNotDrawn: string } }
).ui.diagramNotDrawn;

// KaTeX's own error prefix: in every copy of katex, minified or not.
const KATEX_MARKER: string = "KaTeX parse error";

/*
 * mermaid's prebuilt bundles by name, and the shim that used to inline
 * dist/mermaid.min.js into the frontends' bundles.
 */
const PREBUILT_MERMAID: RegExp =
  /mermaid(?:\.(?:esm|min|core))+\.m?js|\/mermaid\.js|mermaid-wrapper/;

const KATEX_CHUNK: RegExp = /\/katex-[A-Z0-9]+\.m?js$/;

// Any file of mermaid's or KaTeX's, by name.
const DIAGRAM_CODE: RegExp = /mermaid|katex/;

// mermaid's "dark" and "default" themes, as their stylesheets set them.
const DARK_THEME_FILL: RegExp = /#1f2020/i;
const DEFAULT_THEME_FILL: RegExp = /#ececff/i;

/*
 * The docs draw in their own colours, on mermaid's "base" theme
 * (Docs/Views/Partials/Head.ejs): a box's fill, light and dark.
 */
const DOCS_LIGHT_FILL: RegExp = /#eef2ff/i;
const DOCS_DARK_FILL: RegExp = /#1e1b4b/i;

type ResponsesFunction = (page: Page) => Array<Response>;

// Every response the page gets, from before it navigates.
const recordResponses: ResponsesFunction = (page: Page): Array<Response> => {
  const responses: Array<Response> = [];

  page.on("response", (response: Response) => {
    responses.push(response);
  });

  return responses;
};

type PathOfFunction = (response: Response) => string;

const pathOf: PathOfFunction = (response: Response): string => {
  return new URL(response.url()).pathname;
};

type ExpectSourceBuildFunction = (
  responses: Array<Response>,
  options: { katex: boolean },
) => Promise<void>;

/*
 * Nothing prebuilt was asked for, and KaTeX - when the page needed it - came
 * as one chunk of its own holding the installed version.
 */
const expectSourceBuild: ExpectSourceBuildFunction = async (
  responses: Array<Response>,
  options: { katex: boolean },
): Promise<void> => {
  expect(
    responses.map(pathOf).filter((urlPath: string): boolean => {
      return PREBUILT_MERMAID.test(urlPath);
    }),
  ).toEqual([]);

  const katex: Array<Response> = responses.filter(
    (response: Response): boolean => {
      return KATEX_CHUNK.test(pathOf(response));
    },
  );

  if (!options.katex) {
    expect(katex.map(pathOf)).toEqual([]);
    return;
  }

  expect(katex).toHaveLength(1);

  const chunk: Response = katex[0] as Response;
  const text: string = await chunk.text();

  expect(chunk.status()).toBe(200);
  expect(text).toContain(KATEX_MARKER);
  expect(text).toContain(`"${INSTALLED_KATEX_VERSION}"`);
};

type ConsoleErrorsFunction = (page: Page) => Array<string>;

// Every console error the page logs, from before it navigates.
const recordConsoleErrors: ConsoleErrorsFunction = (
  page: Page,
): Array<string> => {
  const errors: Array<string> = [];

  page.on("console", (message: ConsoleMessage) => {
    if (message.type() === "error") {
      errors.push(message.text());
    }
  });

  return errors;
};

// What mermaid draws in place of a diagram that does not parse.
const MERMAID_SYNTAX_ERROR: string = "Syntax error in text";

type StyleOfFunction = (svg: Locator) => Promise<string>;

// The stylesheet mermaid writes into each diagram, which names its theme.
const styleOf: StyleOfFunction = async (svg: Locator): Promise<string> => {
  return (await svg.locator("style").first().textContent()) || "";
};

type LeftoversFunction = (page: Page) => Promise<Array<string>>;

/*
 * What mermaid leaves where a page did not ask for it: the working element
 * it draws in (<div id="d{diagram id}">), and its "Syntax error in text"
 * graphic anywhere at all.
 */
const mermaidLeftovers: LeftoversFunction = async (
  page: Page,
): Promise<Array<string>> => {
  return page.evaluate(() => {
    const found: Array<string> = [];

    for (const element of Array.from(
      document.querySelectorAll('[id^="dmermaid-"], [id^="ddocs-diagram-"]'),
    )) {
      found.push("working element #" + element.id);
    }

    for (const svg of Array.from(document.querySelectorAll("svg"))) {
      if ((svg.textContent || "").includes("Syntax error in text")) {
        found.push(
          "syntax error graphic in " +
            String(svg.parentElement?.tagName) +
            " #" +
            String(svg.parentElement?.id),
        );
      }
    }

    return found;
  });
};

type PageErrorsFunction = (page: Page) => Array<string>;

// Every uncaught error and unhandled rejection, from before it navigates.
const recordPageErrors: PageErrorsFunction = (page: Page): Array<string> => {
  const errors: Array<string> = [];

  page.on("pageerror", (error: Error) => {
    errors.push(error.message);
  });

  return errors;
};

interface DrawnLine {
  diagram: number;
  line: string;
  words: Array<string>;
}

type WordsLeftToRightFunction = (
  page: Page,
  drawn: DrawnLine,
) => Promise<Array<string>>;

/*
 * Some words of one line a docs diagram draws - a line of a label, a
 * sequence diagram's SVG text, or the caption - in the order they are drawn
 * from left to right, each placed where its first character is drawn. A
 * line laid out right to left draws its first word rightmost, whatever
 * script that word is in.
 */
const wordsLeftToRight: WordsLeftToRightFunction = async (
  page: Page,
  drawn: DrawnLine,
): Promise<Array<string>> => {
  return page.evaluate((lineToRead: DrawnLine): Array<string> => {
    const box: Element = document.querySelectorAll(".docs-diagram")[
      lineToRead.diagram
    ] as Element;
    const texts: TreeWalker = document.createTreeWalker(
      box,
      NodeFilter.SHOW_TEXT,
    );
    let found: Text | null = null;

    for (
      let node: Node | null = texts.nextNode();
      node;
      node = texts.nextNode()
    ) {
      if (
        (node.textContent || "").replace(/\s+/g, " ").trim() === lineToRead.line
      ) {
        found = node as Text;
        break;
      }
    }

    if (!found) {
      throw new Error(`The diagram draws no line "${lineToRead.line}"`);
    }

    const text: Text = found;
    const svgText: SVGTextContentElement | null = (text.parentElement?.closest(
      "text",
    ) || null) as SVGTextContentElement | null;

    const xOf: (offset: number) => number = (offset: number): number => {
      if (svgText) {
        // Its place among the characters of the whole <text> element.
        let before: number = 0;
        const inText: TreeWalker = document.createTreeWalker(
          svgText,
          NodeFilter.SHOW_TEXT,
        );

        for (
          let node: Node | null = inText.nextNode();
          node && node !== text;
          node = inText.nextNode()
        ) {
          before += (node.textContent || "").length;
        }

        return svgText.getExtentOfChar(before + offset).x;
      }

      const range: Range = document.createRange();
      range.setStart(text, offset);
      range.setEnd(text, offset + 1);
      return range.getBoundingClientRect().left;
    };

    return lineToRead.words
      .map((word: string): { word: string; x: number } => {
        const offset: number = text.data.indexOf(word);

        if (offset < 0) {
          throw new Error(`"${word}" is not in "${lineToRead.line}"`);
        }

        return { word: word, x: xOf(offset) };
      })
      .sort((a: { x: number }, b: { x: number }): number => {
        return a.x - b.x;
      })
      .map((entry: { word: string }): string => {
        return entry.word;
      });
  }, drawn);
};

test.describe("the Dashboard's markdown viewer", () => {
  const diagramsIn: (page: Page) => Locator = (page: Page): Locator => {
    return page.getByTestId("markdown").locator('svg[id^="mermaid-"]');
  };

  test("draws each diagram, the one with a $$...$$ label included", async ({
    page,
  }: {
    page: Page;
  }) => {
    const responses: Array<Response> = recordResponses(page);

    await page.goto("/dashboard");

    await expect(diagramsIn(page)).toHaveCount(2);
    await expect(diagramsIn(page).first()).toContainText("Plain label");
    await expect(diagramsIn(page).nth(1)).toContainText("Hello Bob");
    await expect(page.getByText("Error rendering diagram")).toHaveCount(0);

    /*
     * KaTeX set the label, and the viewer's sanitizer let its MathML
     * through: x^2 + y^2 = z^2, three superscripts, drawn in the label.
     */
    const math: Locator = diagramsIn(page)
      .first()
      .locator("foreignObject math");

    await expect(math).toHaveCount(1);
    await expect(math.locator("msup")).toHaveCount(3);
    await expect(math).toBeVisible();

    const box: { width: number; height: number } | null =
      await math.boundingBox();

    expect(box?.width || 0).toBeGreaterThan(20);
    expect(box?.height || 0).toBeGreaterThan(8);

    await expectSourceBuild(responses, { katex: true });
  });

  test("keeps the $$...$$ label drawn when the theme changes", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.goto("/dashboard");
    await expect(diagramsIn(page)).toHaveCount(2);
    await expect(diagramsIn(page).first().locator("math")).toHaveCount(1);

    await page.getByRole("button", { name: "Toggle theme" }).click();

    await expect
      .poll(async () => {
        return styleOf(diagramsIn(page).first());
      })
      .toMatch(DARK_THEME_FILL);
    await expect(diagramsIn(page)).toHaveCount(2);
    await expect(
      diagramsIn(page).first().locator("foreignObject math msup"),
    ).toHaveCount(3);
    expect(await mermaidLeftovers(page)).toEqual([]);
  });

  test("keeps only KaTeX's MathML in the label, and no HTML", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.goto("/dashboard");
    await expect(diagramsIn(page)).toHaveCount(2);

    const inDiagram: Array<{ tag: string; namespace: string | null }> =
      await diagramsIn(page)
        .first()
        .evaluate((svg: SVGSVGElement) => {
          return Array.from(svg.querySelectorAll("*")).map(
            (element: Element) => {
              return {
                tag: element.localName,
                namespace: element.namespaceURI,
              };
            },
          );
        });

    const mathml: Array<string> = inDiagram
      .filter((element: { namespace: string | null }): boolean => {
        return element.namespace === "http://www.w3.org/1998/Math/MathML";
      })
      .map((element: { tag: string }): string => {
        return element.tag;
      });

    expect([...new Set(mathml)].sort()).toEqual([
      "math",
      "mi",
      "mn",
      "mo",
      "mrow",
      "msup",
    ]);
    expect(
      inDiagram.filter((element: { namespace: string | null }): boolean => {
        return element.namespace === "http://www.w3.org/1999/xhtml";
      }),
    ).toEqual([]);
  });

  test("fetches KaTeX only for a diagram with a $$...$$ label", async ({
    page,
  }: {
    page: Page;
  }) => {
    const responses: Array<Response> = recordResponses(page);

    await page.goto("/dashboard?diagrams=plain");

    await expect(diagramsIn(page)).toHaveCount(1);
    await expect(diagramsIn(page).first()).toContainText("Hello Alice");
    await expectSourceBuild(responses, { katex: false });
  });

  test("fetches no diagram code for markdown without a diagram", async ({
    page,
  }: {
    page: Page;
  }) => {
    const responses: Array<Response> = recordResponses(page);

    await page.goto("/dashboard?diagrams=none");

    await expect(page.getByText("Just text, and")).toBeVisible();
    // Give a stray lazy import the time it would take to start.
    await page.waitForTimeout(500);

    expect(
      responses.map(pathOf).filter((urlPath: string): boolean => {
        return DIAGRAM_CODE.test(urlPath);
      }),
    ).toEqual([]);
  });

  test("redraws a diagram when the theme changes", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.goto("/dashboard?diagrams=plain");
    await expect(diagramsIn(page)).toHaveCount(1);

    /*
     * mermaid's default theme, with the line colour the viewer sets for
     * light mode (MarkdownViewer's themeVariables)...
     */
    await expect
      .poll(async () => {
        return styleOf(diagramsIn(page).first());
      })
      .toMatch(/\.marker\{fill:#64748b/i);
    expect(await styleOf(diagramsIn(page).first())).toMatch(DEFAULT_THEME_FILL);

    await page.getByRole("button", { name: "Toggle theme" }).click();

    // ...then its dark theme, with the viewer's dark line colour.
    await expect
      .poll(async () => {
        return styleOf(diagramsIn(page).first());
      })
      .toMatch(/\.marker\{fill:#94a3b8/i);
    expect(await styleOf(diagramsIn(page).first())).toMatch(DARK_THEME_FILL);
    await expect(diagramsIn(page).first()).toContainText("Hello Bob");
  });

  test("says so when a diagram does not parse, rather than drawing nothing", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.goto("/dashboard?diagrams=broken");

    await expect(page.getByText(/Error rendering diagram/)).toBeVisible();
  });

  test("a diagram that does not parse leaves nothing of mermaid's in the page", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.goto("/dashboard?diagrams=broken");

    await expect(
      page.getByTestId("markdown").getByText(/Error rendering diagram/),
    ).toBeVisible();
    // Mermaid used to leave its error graphic at the end of the page body.
    expect(await mermaidLeftovers(page)).toEqual([]);
  });

  test("draws the diagrams that parse next to one that does not", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.goto("/dashboard?diagrams=mixed");

    await expect(diagramsIn(page)).toHaveCount(2);
    await expect(diagramsIn(page).first().locator("math")).toHaveCount(1);
    await expect(diagramsIn(page).nth(1)).toContainText("Hello Bob");
    await expect(
      page.getByTestId("markdown").getByText(/Error rendering diagram/),
    ).toHaveCount(1);
    expect(await mermaidLeftovers(page)).toEqual([]);
  });

  test("redrawing a diagram that does not parse adds nothing to the page", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.goto("/dashboard?diagrams=broken");
    await expect(page.getByText(/Error rendering diagram/)).toBeVisible();

    await page.getByRole("button", { name: "Toggle theme" }).click();
    await expect(page.getByText(/Error rendering diagram/)).toBeVisible();
    await page.getByRole("button", { name: "Toggle theme" }).click();
    await expect(page.getByText(/Error rendering diagram/)).toBeVisible();
    // Let the last redraw settle.
    await page.waitForTimeout(300);

    await expect(page.getByText(/Error rendering diagram/)).toHaveCount(1);
    expect(await mermaidLeftovers(page)).toEqual([]);
  });
});

test.describe("the docs", () => {
  const diagramsIn: (page: Page) => Locator = (page: Page): Locator => {
    return page.locator(".docs-diagram .mermaid svg");
  };

  test("draws each diagram, a $$...$$ label as KaTeX's MathML", async ({
    page,
  }: {
    page: Page;
  }) => {
    const responses: Array<Response> = recordResponses(page);

    await page.goto("/docs");

    await expect(diagramsIn(page)).toHaveCount(2);
    await expect(diagramsIn(page).first()).toContainText("Plain label");
    await expect(diagramsIn(page).nth(1)).toContainText("Hello Bob");

    const math: Locator = diagramsIn(page).first().locator("math");

    await expect(math).toHaveCount(1);
    await expect(math.locator("msup")).toHaveCount(3);

    await expectSourceBuild(responses, { katex: true });
  });

  test("imports the build from /oneuptime-assets/mermaid/, every file found", async ({
    page,
  }: {
    page: Page;
  }) => {
    const responses: Array<Response> = recordResponses(page);

    await page.goto("/docs");
    await expect(diagramsIn(page)).toHaveCount(2);

    const mermaid: Array<Response> = responses.filter(
      (response: Response): boolean => {
        return pathOf(response).startsWith("/oneuptime-assets/mermaid/");
      },
    );

    expect(mermaid.map(pathOf)).toContain(
      "/oneuptime-assets/mermaid/mermaid.mjs",
    );
    expect(
      mermaid
        .filter((response: Response): boolean => {
          return response.status() !== 200;
        })
        .map(pathOf),
    ).toEqual([]);
  });

  test("draws the diagrams that parse when one on the page does not", async ({
    page,
  }: {
    page: Page;
  }) => {
    const errors: Array<string> = recordConsoleErrors(page);

    await page.goto("/docs?diagrams=broken");

    const blocks: Locator = page.locator(".docs-diagram .mermaid");

    await expect(blocks).toHaveCount(3);
    await expect(blocks.nth(1).locator("svg")).toContainText("Plain label");
    await expect(blocks.nth(2).locator("svg")).toContainText("Hello Bob");
    // The one that does not parse keeps its source.
    await expect(blocks.first()).toHaveText(/graph LR\s+A -->/);
    await expect(blocks.first().locator("svg")).toHaveCount(0);

    await expect
      .poll(() => {
        return errors.filter((text: string): boolean => {
          return text.includes("Mermaid could not render a diagram");
        }).length;
      })
      .toBe(1);
  });

  test("says in place that a diagram could not be drawn, shows its source as written, and leaves nothing else", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.goto("/docs?diagrams=broken");

    const broken: Locator = page.locator(".docs-diagram").first();

    await expect(page.locator(".docs-diagram .mermaid svg")).toHaveCount(2);

    // One short note, in the broken diagram's own box, above its source.
    const note: Locator = broken.locator(".docs-diagram__note");

    await expect(note).toHaveText("This diagram could not be drawn.");
    await expect(page.locator(".docs-diagram__note")).toHaveCount(1);

    // The source as it was written: line breaks and indentation kept.
    const source: Locator = broken.locator(".mermaid");

    expect(await source.textContent()).toBe("graph LR\n  A -->");
    expect(
      await source.evaluate((element: Element) => {
        return getComputedStyle(element).whiteSpace;
      }),
    ).toBe("pre");

    const [noteBox, sourceBox] = await boxesInOneFrame([note, source]);

    expect(noteBox?.y || 0).toBeLessThan(sourceBox?.y || 0);

    // Mermaid used to leave its error graphic at the end of the page body.
    expect(await mermaidLeftovers(page)).toEqual([]);
  });

  test("says so in the page's language, right to left on a Persian page, the source still left to right", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.goto("/docs?diagrams=broken&lang=fa");
    await expect(page.locator(".docs-diagram .mermaid svg")).toHaveCount(2);

    const note: Locator = page.locator(".docs-diagram__note");

    expect(PERSIAN_NOT_DRAWN).not.toBe("This diagram could not be drawn.");
    await expect(note).toHaveCount(1);
    await expect(note).toHaveText(PERSIAN_NOT_DRAWN);
    expect(
      await note.evaluate((element: Element) => {
        return getComputedStyle(element).direction;
      }),
    ).toBe("rtl");

    // The diagram's box is left to right on every page, its source too.
    const source: Locator = page.locator(".docs-diagram .mermaid").first();

    expect(await source.textContent()).toBe("graph LR\n  A -->");
    expect(
      await source.evaluate((element: Element) => {
        return getComputedStyle(element).direction;
      }),
    ).toBe("ltr");
    expect(await mermaidLeftovers(page)).toEqual([]);
  });

  test("lays every line of a Persian diagram out right to left, one that opens with a Latin word too", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.goto("/docs?diagrams=persian&lang=fa");
    await expect(diagramsIn(page)).toHaveCount(3);

    // A flowchart's node and link labels: each line's first word is drawn rightmost.
    expect(
      await wordsLeftToRight(page, {
        diagram: 0,
        line: "OneUptime حساب",
        words: ["OneUptime", "حساب"],
      }),
    ).toEqual(["حساب", "OneUptime"]);
    expect(
      await wordsLeftToRight(page, {
        diagram: 0,
        line: "OTLP به",
        words: ["OTLP", "به"],
      }),
    ).toEqual(["به", "OTLP"]);
    // The comma that ends a line is drawn at its left end, where it ends.
    expect(
      await wordsLeftToRight(page, {
        diagram: 0,
        line: "را می‌خواند،",
        words: ["را", "،"],
      }),
    ).toEqual(["،", "را"]);
    // A line of Latin words only reads as it is written.
    expect(
      await wordsLeftToRight(page, {
        diagram: 0,
        line: "localhost:4318",
        words: ["localhost", "4318"],
      }),
    ).toEqual(["localhost", "4318"]);
    // The caption.
    expect(
      await wordsLeftToRight(page, {
        diagram: 0,
        line: "OneUptime چگونه حساب شما را می‌خواند",
        words: ["OneUptime", "چگونه", "می‌خواند"],
      }),
    ).toEqual(["می‌خواند", "چگونه", "OneUptime"]);
    // A sequence diagram's message and note, drawn as SVG text.
    expect(
      await wordsLeftToRight(page, {
        diagram: 1,
        line: "OTLP به OneUptime",
        words: ["OTLP", "به", "OneUptime"],
      }),
    ).toEqual(["OneUptime", "به", "OTLP"]);
    expect(
      await wordsLeftToRight(page, {
        diagram: 1,
        line: "امضا را بررسی می‌کند،",
        words: ["امضا", "،"],
      }),
    ).toEqual(["،", "امضا"]);
    // A state diagram's transition label.
    expect(
      await wordsLeftToRight(page, {
        diagram: 2,
        line: "OTLP نیست",
        words: ["OTLP", "نیست"],
      }),
    ).toEqual(["نیست", "OTLP"]);

    // The diagrams themselves still lay out, and scroll, left to right.
    expect(
      await page
        .locator(".docs-diagram")
        .first()
        .evaluate((element: Element) => {
          return getComputedStyle(element).direction;
        }),
    ).toBe("ltr");
  });

  test("draws an English diagram as it always has: each line in the direction of its first letter", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.goto("/docs?diagrams=rules");
    await expect(diagramsIn(page)).toHaveCount(1);

    expect(
      await wordsLeftToRight(page, {
        diagram: 0,
        line: "Rule 1:",
        words: ["Rule", ":"],
      }),
    ).toEqual(["Rule", ":"]);
    expect(
      await wordsLeftToRight(page, {
        diagram: 0,
        line: "Rule 1: the first match",
        words: ["Rule", "match"],
      }),
    ).toEqual(["Rule", "match"]);
    expect(
      await page
        .locator(".docs-diagram .mermaid foreignObject p")
        .first()
        .evaluate((element: Element) => {
          const style: CSSStyleDeclaration = getComputedStyle(element);
          return [style.direction, style.unicodeBidi];
        }),
    ).toEqual(["ltr", "plaintext"]);

    // A sequence diagram's text is left to right, like the diagram.
    await page.goto("/docs");
    await expect(diagramsIn(page)).toHaveCount(2);
    expect(
      await diagramsIn(page)
        .nth(1)
        .locator("text")
        .first()
        .evaluate((element: Element) => {
          return getComputedStyle(element).direction;
        }),
    ).toBe("ltr");
    expect(
      await wordsLeftToRight(page, {
        diagram: 1,
        line: "Hello Bob",
        words: ["Hello", "Bob"],
      }),
    ).toEqual(["Hello", "Bob"]);
  });

  test("turns the lines right to left by the article's direction: the English copy of an untranslated page stays left to right on a Persian page", async ({
    page,
  }: {
    page: Page;
  }) => {
    /*
     * On a Persian article every line is laid out right to left, so a line
     * of Latin words that ends in a colon draws it first: the docs tests
     * keep such a line off the Persian pages.
     */
    await page.goto("/docs?diagrams=rules&lang=fa");
    await expect(diagramsIn(page)).toHaveCount(1);
    expect(
      await wordsLeftToRight(page, {
        diagram: 0,
        line: "Rule 1:",
        words: ["Rule", ":"],
      }),
    ).toEqual([":", "Rule"]);

    // The English copy, served on the same Persian page, reads as written.
    await page.goto("/docs?diagrams=rules&lang=fa&content=en");
    await expect(diagramsIn(page)).toHaveCount(1);
    expect(await page.locator("html").getAttribute("dir")).toBe("rtl");
    expect(
      await wordsLeftToRight(page, {
        diagram: 0,
        line: "Rule 1:",
        words: ["Rule", ":"],
      }),
    ).toEqual(["Rule", ":"]);
    expect(
      await wordsLeftToRight(page, {
        diagram: 0,
        line: "Rule 1: the first match",
        words: ["Rule", "match"],
      }),
    ).toEqual(["Rule", "match"]);
  });

  test("ends in the last theme, every label drawn, when the theme is switched twice in a row", async ({
    page,
  }: {
    page: Page;
  }) => {
    const errors: Array<string> = recordConsoleErrors(page);

    await page.goto("/docs");
    await expect(diagramsIn(page)).toHaveCount(2);

    await page.evaluate(() => {
      document.documentElement.classList.add("dark");
      window.dispatchEvent(new Event("docs:themechange"));
      document.documentElement.classList.remove("dark");
      window.dispatchEvent(new Event("docs:themechange"));
    });

    // The third draw (the page's own, then two switches) is the one shown.
    await expect(
      page.locator('.docs-diagram .mermaid svg[id^="docs-diagram-3-"]'),
    ).toHaveCount(2);
    await page.waitForTimeout(300);
    await expect(diagramsIn(page)).toHaveCount(2);

    expect(await styleOf(diagramsIn(page).first())).toMatch(DOCS_LIGHT_FILL);
    await expect(diagramsIn(page).first().locator("math")).toHaveCount(1);
    await expect(diagramsIn(page).first()).toContainText("Plain label");
    await expect(diagramsIn(page).nth(1)).toContainText("Hello Bob");
    expect(await mermaidLeftovers(page)).toEqual([]);
    expect(
      errors.filter((text: string): boolean => {
        return text.includes("Mermaid");
      }),
    ).toEqual([]);
  });

  test("keeps a diagram it could not draw as it is when the theme changes", async ({
    page,
  }: {
    page: Page;
  }) => {
    const errors: Array<string> = recordConsoleErrors(page);

    await page.goto("/docs?diagrams=broken");
    await expect(page.locator(".docs-diagram .mermaid svg")).toHaveCount(2);
    await expect(page.locator(".docs-diagram__note")).toHaveCount(1);

    await page.evaluate(() => {
      document.documentElement.classList.add("dark");
      window.dispatchEvent(new Event("docs:themechange"));
    });

    await expect
      .poll(async () => {
        return styleOf(page.locator(".docs-diagram .mermaid svg").first());
      })
      .toMatch(DOCS_DARK_FILL);

    await expect(page.locator(".docs-diagram__note")).toHaveCount(1);
    expect(
      await page.locator(".docs-diagram .mermaid").first().textContent(),
    ).toBe("graph LR\n  A -->");
    expect(await mermaidLeftovers(page)).toEqual([]);
    // It was reported once, when the page was drawn.
    expect(
      errors.filter((text: string): boolean => {
        return text.includes("Mermaid could not render a diagram");
      }),
    ).toHaveLength(1);
  });

  test("shows every diagram's source when mermaid cannot be loaded, and says so once", async ({
    page,
  }: {
    page: Page;
  }) => {
    const errors: Array<string> = recordConsoleErrors(page);
    const pageErrors: Array<string> = recordPageErrors(page);

    // A server whose image did not build mermaid answers 404 here.
    await page.route("**/oneuptime-assets/mermaid/**", (route: Route) => {
      return route.fulfill({ status: 404, body: "" });
    });

    await page.goto("/docs");

    // The failed import is reported, as a console error and nothing else.
    await expect
      .poll(() => {
        return (
          pageErrors.length +
          errors.filter((text: string): boolean => {
            return text.includes("Mermaid could not be loaded");
          }).length
        );
      })
      .toBeGreaterThan(0);
    expect(pageErrors).toEqual([]);

    const blocks: Locator = page.locator(".docs-diagram .mermaid");

    await expect(page.locator(".docs-diagram__note")).toHaveCount(2);
    await expect(blocks).toHaveCount(2);
    await expect(blocks.locator("svg")).toHaveCount(0);
    expect(await blocks.first().textContent()).toContain(
      'A["$$x^2 + y^2 = z^2$$"] --> B[Plain label]',
    );
    expect(await blocks.nth(1).textContent()).toContain(
      "Alice->>Bob: Hello Bob",
    );

    await expect
      .poll(() => {
        return errors.filter((text: string): boolean => {
          return text.includes("Mermaid could not be loaded");
        }).length;
      })
      .toBe(1);
    // No unhandled rejection, and nothing per diagram.
    expect(pageErrors).toEqual([]);
    expect(
      errors.filter((text: string): boolean => {
        return text.includes("Mermaid could not render a diagram");
      }),
    ).toEqual([]);
  });

  test("fetches no mermaid on a page without a diagram", async ({
    page,
  }: {
    page: Page;
  }) => {
    const responses: Array<Response> = recordResponses(page);

    await page.goto("/docs?diagrams=none");
    await expect(page.getByText("Text after them.")).toBeVisible();
    await page.waitForTimeout(500);

    expect(
      responses.map(pathOf).filter((urlPath: string): boolean => {
        return urlPath.includes("mermaid");
      }),
    ).toEqual([]);
  });

  test("draws in the reader's dark theme, and redraws when it changes", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.addInitScript(() => {
      window.localStorage.setItem("oneuptime-docs-theme", "dark");
    });
    await page.goto("/docs");
    await expect(diagramsIn(page)).toHaveCount(2);

    await expect
      .poll(async () => {
        return styleOf(diagramsIn(page).first());
      })
      .toMatch(DOCS_DARK_FILL);

    // What the docs' theme switch does (Docs/Views/Partials/Scripts.ejs).
    await page.evaluate(() => {
      document.documentElement.classList.remove("dark");
      window.dispatchEvent(new Event("docs:themechange"));
    });

    await expect
      .poll(async () => {
        return styleOf(diagramsIn(page).first());
      })
      .toMatch(DOCS_LIGHT_FILL);
    await expect(diagramsIn(page).first().locator("math")).toHaveCount(1);
  });
});

test.describe("the blog", () => {
  const diagramsIn: (page: Page) => Locator = (page: Page): Locator => {
    return page.locator(".blog-body .mermaid svg");
  };

  test("turns each mermaid block into a diagram, in a post with no h2 heading", async ({
    page,
  }: {
    page: Page;
  }) => {
    const responses: Array<Response> = recordResponses(page);

    await page.goto("/blog");

    await expect(diagramsIn(page)).toHaveCount(2);
    await expect(diagramsIn(page).first()).toContainText("Plain label");
    await expect(diagramsIn(page).nth(1)).toContainText("Hello Bob");
    await expect(diagramsIn(page).first().locator("math")).toHaveCount(1);

    // No mermaid source is left showing as code; other code blocks stay.
    await expect(page.locator(".blog-body pre")).toHaveCount(1);
    await expect(page.locator(".blog-body pre")).toContainText(
      "const answer = 42;",
    );

    await expectSourceBuild(responses, { katex: true });
  });

  test("imports the build from /oneuptime-assets/mermaid/, every file found", async ({
    page,
  }: {
    page: Page;
  }) => {
    const responses: Array<Response> = recordResponses(page);

    await page.goto("/blog");
    await expect(diagramsIn(page)).toHaveCount(2);

    const mermaid: Array<Response> = responses.filter(
      (response: Response): boolean => {
        return pathOf(response).startsWith("/oneuptime-assets/mermaid/");
      },
    );

    expect(mermaid.map(pathOf)).toContain(
      "/oneuptime-assets/mermaid/mermaid.mjs",
    );
    expect(
      mermaid
        .filter((response: Response): boolean => {
          return response.status() !== 200;
        })
        .map(pathOf),
    ).toEqual([]);
  });

  test("puts a diagram that does not parse back as its code block, under a short note, and draws the others", async ({
    page,
  }: {
    page: Page;
  }) => {
    const errors: Array<string> = recordConsoleErrors(page);

    await page.goto("/blog?diagrams=broken");

    await expect(diagramsIn(page)).toHaveCount(2);
    await expect(diagramsIn(page).first()).toContainText("Plain label");
    await expect(diagramsIn(page).nth(1)).toContainText("Hello Bob");

    const note: Locator = page.locator(".blog-body .blog-diagram-note");

    await expect(note).toHaveCount(1);
    await expect(note).toHaveText("This diagram could not be drawn.");
    await expect(note).toBeVisible();

    /*
     * The one that does not parse is the code block it was: labelled
     * Mermaid, with its copy button, and its source as it was written.
     */
    const codeBlock: Locator = page.locator(".blog-body pre").first();

    await expect(page.locator(".blog-body pre")).toHaveCount(2);
    expect(await codeBlock.locator("code").textContent()).toBe(
      "graph LR\n  A -->",
    );
    await expect(codeBlock.locator(".code-lang-label")).toHaveText("Mermaid");
    await expect(
      codeBlock.getByRole("button", { name: "Copy code" }),
    ).toBeVisible();

    // Where the diagram was: the note right above its code, then the two drawn.
    expect(
      await page.locator(".blog-body").evaluate((body: Element) => {
        return Array.from(body.children)
          .map((child: Element): string => {
            if (child.classList.contains("blog-diagram-note")) {
              return "note";
            }
            if (child.classList.contains("mermaid")) {
              return child.querySelector("svg") ? "diagram" : "not drawn";
            }
            return child.tagName.toLowerCase();
          })
          .filter((kind: string): boolean => {
            return ["note", "pre", "diagram", "not drawn"].includes(kind);
          });
      }),
    ).toEqual(["note", "pre", "diagram", "diagram", "pre"]);

    // Set close above the block it is about.
    const [noteBox, codeBox] = await boxesInOneFrame([note, codeBlock]);
    const gap: number =
      (codeBox?.y || 0) - ((noteBox?.y || 0) + (noteBox?.height || 0));

    expect(gap).toBeGreaterThanOrEqual(0);
    expect(gap).toBeLessThanOrEqual(10);

    // mermaid's syntax error graphic is drawn nowhere.
    expect(await mermaidLeftovers(page)).toEqual([]);
    await expect(page.getByText(MERMAID_SYNTAX_ERROR)).toHaveCount(0);

    await expect
      .poll(() => {
        return errors.filter((text: string): boolean => {
          return text.includes(
            "Mermaid could not render the diagrams in this post",
          );
        }).length;
      })
      .toBe(1);
  });

  test("shows the source of a diagram the post writes as HTML, under the note, when it does not parse", async ({
    page,
  }: {
    page: Page;
  }) => {
    const errors: Array<string> = recordConsoleErrors(page);

    await page.goto("/blog?html=broken");

    // The fenced blocks are drawn as usual.
    await expect(diagramsIn(page)).toHaveCount(2);
    await expect(page.locator(".blog-body pre")).toHaveCount(1);

    const source: Locator = page.locator(
      '.blog-body .mermaid[data-diagram="source"]',
    );

    await expect(source).toHaveCount(1);
    await expect(source.locator("svg")).toHaveCount(0);
    expect(await source.textContent()).toBe("graph LR\n  A -->");
    // Its line breaks and indentation kept.
    expect(
      await source.evaluate((element: Element) => {
        return getComputedStyle(element).whiteSpace;
      }),
    ).toBe("pre-wrap");

    const note: Locator = page.locator(".blog-body .blog-diagram-note");

    await expect(note).toHaveCount(1);
    await expect(note).toHaveText("This diagram could not be drawn.");
    expect(
      await note.evaluate((element: Element) => {
        return element.nextElementSibling?.getAttribute("data-diagram") || "";
      }),
    ).toBe("source");

    expect(await mermaidLeftovers(page)).toEqual([]);
    await expect
      .poll(() => {
        return errors.filter((text: string): boolean => {
          return text.includes(
            "Mermaid could not render the diagrams in this post",
          );
        }).length;
      })
      .toBe(1);
  });

  test("keeps every diagram as code, under the note, when mermaid cannot be loaded, and says so once", async ({
    page,
  }: {
    page: Page;
  }) => {
    const errors: Array<string> = recordConsoleErrors(page);
    const pageErrors: Array<string> = recordPageErrors(page);

    // A server whose image did not build mermaid answers 404 here.
    await page.route("**/oneuptime-assets/mermaid/**", (route: Route) => {
      return route.fulfill({ status: 404, body: "" });
    });

    await page.goto("/blog?html=broken");

    await expect
      .poll(() => {
        return errors.filter((text: string): boolean => {
          return text.includes("Mermaid could not be loaded");
        }).length;
      })
      .toBe(1);

    await expect(diagramsIn(page)).toHaveCount(0);
    await expect(page.locator(".blog-body .blog-diagram-note")).toHaveCount(3);

    // Both fenced blocks are the code blocks they were, each under its note.
    const mermaidCode: Locator = page.locator(".blog-body pre", {
      has: page.locator(".code-lang-label", { hasText: "Mermaid" }),
    });

    await expect(mermaidCode).toHaveCount(2);
    expect(
      await mermaidCode.evaluateAll((blocks: Array<Element>) => {
        return blocks.map((block: Element): boolean => {
          return Boolean(
            block.previousElementSibling?.classList.contains(
              "blog-diagram-note",
            ),
          );
        });
      }),
    ).toEqual([true, true]);
    expect(await mermaidCode.first().locator("code").textContent()).toContain(
      'A["$$x^2 + y^2 = z^2$$"] --> B[Plain label]',
    );

    // The one written as HTML shows its source.
    await expect(
      page.locator('.blog-body .mermaid[data-diagram="source"]'),
    ).toHaveText("graph LR\n  A -->");

    // No unhandled rejection, and nothing reported per diagram.
    expect(pageErrors).toEqual([]);
    expect(
      errors.filter((text: string): boolean => {
        return text.includes("Mermaid could not render");
      }),
    ).toEqual([]);
  });

  test("draws in mermaid's strict mode: no page function runs from a click, no javascript: link", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.addInitScript(() => {
      (window as unknown as { diagramCallback: () => void }).diagramCallback =
        (): void => {
          (
            window as unknown as { diagramCallbackRan: boolean }
          ).diagramCallbackRan = true;
        };
    });

    await page.goto("/blog?diagrams=interactive");
    await expect(diagramsIn(page)).toHaveCount(1);

    const diagram: Locator = diagramsIn(page).first();

    // The HTML mermaid allows in a label either way is still drawn.
    await expect(diagram.locator("b")).toHaveText("Bold");
    await expect(diagram).toContainText("Line one");
    await expect(diagram).toContainText("Line two");

    // 'loose' bound the click to window.diagramCallback; 'strict' does not.
    await diagram.locator("g.node", { hasText: "Bold start" }).click();
    await page.waitForTimeout(300);

    expect(
      await page.evaluate(() => {
        return Boolean(
          (window as unknown as { diagramCallbackRan?: boolean })
            .diagramCallbackRan,
        );
      }),
    ).toBe(false);

    // 'loose' kept the javascript: URL as the node's link; 'strict' drops it.
    const links: Array<string> = await diagram
      .locator("a")
      .evaluateAll((anchors: Array<Element>) => {
        return anchors.map((anchor: Element): string => {
          return (
            anchor.getAttribute("href") ||
            anchor.getAttribute("xlink:href") ||
            ""
          );
        });
      });

    expect(
      links.filter((href: string): boolean => {
        return href.trim().toLowerCase().startsWith("javascript:");
      }),
    ).toEqual([]);
  });

  test("runs the rest of the page script on a post with no h2 heading", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.goto("/blog");
    await expect(diagramsIn(page)).toHaveCount(2);

    // Heading links and image hints come after the table of contents.
    const heading: Locator = page.locator(".blog-body h3");

    await expect(heading).toHaveAttribute("id", "how-it-is-drawn");
    await expect(heading.locator("a.heading-anchor")).toHaveAttribute(
      "href",
      "#how-it-is-drawn",
    );
    await expect(page.locator(".blog-body img")).toHaveAttribute(
      "decoding",
      "async",
    );
  });

  test("fetches no mermaid for a post without a diagram", async ({
    page,
  }: {
    page: Page;
  }) => {
    const responses: Array<Response> = recordResponses(page);

    await page.goto("/blog?diagrams=none");
    await expect(page.getByText("The end.")).toBeVisible();
    await page.waitForTimeout(500);

    expect(
      responses.map(pathOf).filter((urlPath: string): boolean => {
        return urlPath.includes("mermaid");
      }),
    ).toEqual([]);
  });

  test.describe("in a dark color scheme", () => {
    test.use({ colorScheme: "dark" });

    test("draws with mermaid's dark theme", async ({
      page,
    }: {
      page: Page;
    }) => {
      await page.goto("/blog");
      await expect(diagramsIn(page)).toHaveCount(2);

      await expect
        .poll(async () => {
          return styleOf(diagramsIn(page).first());
        })
        .toMatch(DARK_THEME_FILL);
    });
  });
});
