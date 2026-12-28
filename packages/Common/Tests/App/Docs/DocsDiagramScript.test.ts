import { afterEach, describe, expect, test } from "@jest/globals";
import ejs from "ejs";
import fs from "fs";
import { DOMWindow, JSDOM, VirtualConsole } from "jsdom";
import path from "path";

/*
 * The docs' diagram script - App/FeatureSet/Docs/Static/js/diagrams.js, the
 * module the docs' head links (#12600) - run in jsdom against a
 * stand-in for mermaid. jsdom lays nothing out, so mermaid itself cannot
 * draw here; the offline Playwright suite (E2E/Diagrams) draws with the real
 * one. This pins what the page does around it: where mermaid draws, what a
 * reader sees when a diagram does not parse or mermaid cannot be loaded, and
 * what a redraw keeps.
 */

const DOCS_ROOT: string = path.join(
  __dirname,
  "..",
  "..",
  "..",
  "..",
  "App",
  "FeatureSet",
  "Docs",
);
const HEAD_TEMPLATE: string = path.join(
  DOCS_ROOT,
  "Views",
  "Partials",
  "Head.ejs",
);
const DIAGRAM_SCRIPT: string = path.join(
  DOCS_ROOT,
  "Static",
  "js",
  "diagrams.js",
);
// How the head links it: a module, by its content's address where the server gives one.
const DIAGRAM_MODULE_TAG: RegExp =
  /<script type="module" src="\/docs\/static\/js\/diagrams\.js(?:\?v=[0-9a-f]{12})?"><\/script>/g;
const MERMAID_IMPORT: string =
  "await import('/oneuptime-assets/mermaid/mermaid.mjs')";
const NOTE_META: RegExp =
  /<meta name="oneuptime-docs-diagram-not-drawn" content="[^"]*">/;

const FLOWCHART: string = "graph LR\n  A[Start] --> B[Plain label]";
const SEQUENCE: string = "sequenceDiagram\n  Alice->>Bob: Hello Bob";
// Does not parse.
const BROKEN: string = "graph LR\n  A -->";
const ENGLISH_NOTE: string = "This diagram could not be drawn.";
// How the docs lay out a sequence diagram (diagrams.js).
const SEQUENCE_LAYOUT: {
  diagramMarginX: number;
  actorMargin: number;
  width: number;
} = { diagramMarginX: 8, actorMargin: 20, width: 100 };

type LocaleStrings = Record<string, Record<string, unknown>>;

const stringsIn: (lang: string) => LocaleStrings = (
  lang: string,
): LocaleStrings => {
  return JSON.parse(
    fs.readFileSync(path.join(DOCS_ROOT, "Locales", `${lang}.json`), "utf8"),
  ) as LocaleStrings;
};

// The docs' <head> as a page in that language gets it.
const renderHead: (lang: string) => string = (lang: string): string => {
  const strings: LocaleStrings = stringsIn(lang);

  return ejs.render(
    fs.readFileSync(HEAD_TEMPLATE, "utf8"),
    {
      t: (key: string): string => {
        const [section, name] = key.split(".");
        const value: unknown =
          section && name ? strings[section]?.[name] : undefined;
        return typeof value === "string" ? value : key;
      },
      lang,
      enableGoogleTagManager: false,
    },
    { filename: HEAD_TEMPLATE },
  );
};

/*
 * The diagram module the head links, with its import of the mermaid build
 * pointed at the stand-in, as the body of an async function: a module may
 * await at its top level, and the test waits for it to finish.
 */
const diagramScriptOf: (head: string) => string = (head: string): string => {
  expect(head.match(DIAGRAM_MODULE_TAG) || []).toHaveLength(1);

  const code: string = fs.readFileSync(DIAGRAM_SCRIPT, "utf8");

  expect(code).toContain(MERMAID_IMPORT);

  return `(async () => {\n${code.replace(
    MERMAID_IMPORT,
    "await window.__loadMermaid()",
  )}\n})()`;
};

const escapeHtml: (text: string) => string = (text: string): string => {
  return text
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;");
};

// What Common/Server/Types/Markdown.ts writes for a ```mermaid fence.
const pageWith: (head: string, definitions: Array<string>) => string = (
  head: string,
  definitions: Array<string>,
): string => {
  const diagrams: string = definitions
    .map((definition: string): string => {
      return `<div class="docs-diagram"><div class="mermaid">${escapeHtml(definition)}</div></div>`;
    })
    .join("\n");

  return `<!doctype html><html lang="en"><head>${head}</head><body><article class="docs-article"><h1>Diagrams</h1>${diagrams}<p>Text after them.</p></article></body></html>`;
};

interface RenderCall {
  id: string;
  definition: string;
  // Where mermaid was asked to draw, and how that element looked then.
  container: HTMLElement | undefined;
  containerOnPage: boolean;
  containerHidden: string | null;
  containerVisibility: string;
  containerPosition: string;
  theme: string;
}

interface RenderResult {
  svg: string;
}

type RenderBehaviour = (
  call: RenderCall,
  window: DOMWindow,
) => Promise<RenderResult>;

// What mermaid answers: an SVG naming its id and theme, or a parse error.
const drawsWhatParses: RenderBehaviour = async (
  call: RenderCall,
): Promise<RenderResult> => {
  if (call.definition === BROKEN) {
    throw new Error("Parse error on line 2: Expecting 'NODE_STRING'");
  }

  return {
    svg: `<svg id="${call.id}" data-theme="${call.theme}" viewBox="0 0 640 120"><text>${escapeHtml(call.definition)}</text></svg>`,
  };
};

interface DocsPage {
  window: DOMWindow;
  document: Document;
  errors: Array<string>;
  initialized: Array<Record<string, unknown>>;
  renders: Array<RenderCall>;
  loads: () => number;
  bodyChildren: () => number;
  diagrams: () => Array<HTMLElement>;
  notes: () => Array<HTMLElement>;
  switchTheme: (dark: boolean) => void;
}

interface OpenOptions {
  lang?: string;
  withoutNoteText?: boolean;
  mermaidMissing?: boolean;
  render?: RenderBehaviour;
  // The page's web fonts, settled when this does (jsdom has no document.fonts).
  fontsReady?: Promise<void>;
}

/*
 * The theme a draw is in. The docs draw on mermaid's "base" theme, in the
 * light or the dark of their own colours (diagrams.js).
 */
const themeOf: (config: Record<string, unknown>) => string = (
  config: Record<string, unknown>,
): string => {
  const variables: { darkMode?: unknown } | undefined = config[
    "themeVariables"
  ] as { darkMode?: unknown } | undefined;

  if (config["theme"] === "base" && variables) {
    return variables.darkMode === true ? "dark" : "light";
  }

  return String(config["theme"]);
};

let opened: DocsPage | null = null;

afterEach(() => {
  if (opened) {
    opened.window.close();
    opened = null;
  }
});

const settle: () => Promise<void> = (): Promise<void> => {
  return new Promise((resolve: () => void) => {
    setTimeout(resolve, 10);
  });
};

// A docs page with these diagrams, its diagram script run to the end.
const openDocsPage: (
  definitions: Array<string>,
  options?: OpenOptions,
) => Promise<DocsPage> = async (
  definitions: Array<string>,
  options: OpenOptions = {},
): Promise<DocsPage> => {
  let head: string = renderHead(options.lang || "en");

  if (options.withoutNoteText) {
    expect(head).toMatch(NOTE_META);
    head = head.replace(NOTE_META, "");
  }

  const errors: Array<string> = [];
  const initialized: Array<Record<string, unknown>> = [];
  const renders: Array<RenderCall> = [];
  let loads: number = 0;
  let theme: string = "";

  const virtualConsole: VirtualConsole = new VirtualConsole();
  virtualConsole.on("error", (...args: Array<unknown>) => {
    errors.push(args.map(String).join(" "));
  });
  virtualConsole.on("jsdomError", (error: Error) => {
    errors.push(`script error: ${error.message}`);
  });

  const dom: JSDOM = new JSDOM(pageWith(head, definitions), {
    runScripts: "outside-only",
    pretendToBeVisual: true,
    virtualConsole,
  });
  const window: DOMWindow = dom.window;
  const render: RenderBehaviour = options.render || drawsWhatParses;

  const mermaid: {
    initialize: (config: Record<string, unknown>) => void;
    render: (
      id: string,
      definition: string,
      container?: HTMLElement,
    ) => Promise<RenderResult>;
  } = {
    initialize: (config: Record<string, unknown>): void => {
      initialized.push(config);
      theme = themeOf(config);
    },
    render: (
      id: string,
      definition: string,
      container?: HTMLElement,
    ): Promise<RenderResult> => {
      const call: RenderCall = {
        id,
        definition,
        container,
        containerOnPage: Boolean(
          container && container.parentElement === window.document.body,
        ),
        containerHidden: container
          ? container.getAttribute("aria-hidden")
          : null,
        containerVisibility: container ? container.style.visibility : "",
        containerPosition: container ? container.style.position : "",
        theme,
      };
      renders.push(call);
      return render(call, window);
    },
  };

  if (options.fontsReady) {
    Object.defineProperty(window.document, "fonts", {
      configurable: true,
      value: { ready: options.fontsReady },
    });
  }

  Object.defineProperty(window, "__loadMermaid", {
    configurable: true,
    value: (): Promise<{ default: typeof mermaid }> => {
      loads++;
      if (options.mermaidMissing) {
        return Promise.reject(
          new TypeError(
            "Failed to fetch dynamically imported module: /oneuptime-assets/mermaid/mermaid.mjs",
          ),
        );
      }
      return Promise.resolve({ default: mermaid });
    },
  });

  await (window.eval(diagramScriptOf(head)) as Promise<void>);

  opened = {
    window,
    document: window.document,
    errors,
    initialized,
    renders,
    loads: (): number => {
      return loads;
    },
    bodyChildren: (): number => {
      return window.document.body.children.length;
    },
    diagrams: (): Array<HTMLElement> => {
      return Array.from(
        window.document.querySelectorAll<HTMLElement>(".docs-diagram .mermaid"),
      );
    },
    notes: (): Array<HTMLElement> => {
      return Array.from(
        window.document.querySelectorAll<HTMLElement>(".docs-diagram__note"),
      );
    },
    // What the docs' theme switch does (Docs/Static/js/docs.js).
    switchTheme: (dark: boolean): void => {
      window.document.documentElement.classList.toggle("dark", dark);
      window.dispatchEvent(new window.Event("docs:themechange"));
    },
  };

  return opened;
};

const noteAbove: (diagram: HTMLElement) => HTMLElement | null = (
  diagram: HTMLElement,
): HTMLElement | null => {
  const previous: Element | null = diagram.previousElementSibling;

  return previous && previous.classList.contains("docs-diagram__note")
    ? (previous as HTMLElement)
    : null;
};

const reported: (page: DocsPage, text: string) => Array<string> = (
  page: DocsPage,
  text: string,
): Array<string> => {
  return page.errors.filter((error: string): boolean => {
    return error.includes(text);
  });
};

describe("the docs' diagram script", () => {
  test("draws each diagram in a hidden container of its own, gone once it is drawn", async () => {
    const page: DocsPage = await openDocsPage([FLOWCHART, SEQUENCE]);

    expect(page.errors).toEqual([]);
    expect(
      page.renders.map((call: RenderCall): Array<string> => {
        return [call.id, call.definition];
      }),
    ).toEqual([
      ["docs-diagram-1-0", FLOWCHART],
      ["docs-diagram-1-1", SEQUENCE],
    ]);

    // On the page while mermaid measured in it, never seen, then removed.
    for (const call of page.renders) {
      expect(call.containerOnPage).toBe(true);
      expect(call.containerHidden).toBe("true");
      expect(call.containerVisibility).toBe("hidden");
      expect(call.containerPosition).toBe("absolute");
      expect(call.container?.isConnected).toBe(false);
    }
    expect(page.bodyChildren()).toBe(1);

    /*
     * Each diagram holds its drawing at the size mermaid laid it out (640px
     * here), shrinking to fit a narrower column down to 3/4 of it (480px).
     */
    for (const [index, diagram] of page.diagrams().entries()) {
      expect(diagram.getAttribute("data-diagram")).toBe("drawn");

      const svg: SVGElement | null = diagram.querySelector("svg");

      expect(svg?.getAttribute("id")).toBe(`docs-diagram-1-${index}`);
      expect(svg?.style.width).toBe("640px");
      expect(svg?.style.maxWidth).toBe("100%");
      expect(svg?.style.minWidth).toBe("480px");
    }
    expect(page.notes()).toEqual([]);
  });

  /*
   * The script used to set every diagram to the column's full width (and
   * never below its own): a narrow top-to-bottom diagram, 263px wide, was
   * drawn 590px wide, its 16px labels at 36px. Now a diagram is never drawn
   * larger than mermaid laid it out, and a wide one is drawn smaller to fit
   * the column only down to 3/4 of its size - its 16px labels no smaller
   * than 12px, a callout label's size - and past that its box scrolls.
   */
  test.each([
    // A narrow diagram: its own size, never stretched.
    [263, "263px", "198px"],
    // About the column's width.
    [590, "590px", "443px"],
    // Shrinks to the 590px column (at 0.91), no scrolling.
    [649, "649px", "487px"],
    // The widest that still fits the column: 786 x 3/4 = 589.5.
    [786, "786px", "590px"],
    // Too wide to fit even at 3/4: drawn at 3/4 in a box that scrolls.
    [1061, "1061px", "796px"],
    // A fractional width is rounded up, never cut.
    [480.5, "481px", "361px"],
  ])(
    "draws a diagram mermaid laid out %spx wide at most %s, and no narrower than %s",
    async (natural: number, width: string, minWidth: string) => {
      const page: DocsPage = await openDocsPage([FLOWCHART], {
        render: async (call: RenderCall): Promise<RenderResult> => {
          return {
            svg: `<svg id="${call.id}" viewBox="0 0 ${natural} 300"><text>${escapeHtml(call.definition)}</text></svg>`,
          };
        },
      });
      const svg: SVGElement | null = (
        page.diagrams()[0] as HTMLElement
      ).querySelector("svg");

      expect(page.errors).toEqual([]);
      expect(svg?.style.width).toBe(width);
      // Never wider than the column it sits in...
      expect(svg?.style.maxWidth).toBe("100%");
      // ...unless that would draw it below 3/4 of its size.
      expect(svg?.style.minWidth).toBe(minWidth);
      expect(parseFloat(minWidth) / parseFloat(width)).toBeGreaterThanOrEqual(
        3 / 4,
      );
    },
  );

  test("leaves a drawing with no width in its viewBox at mermaid's own size", async () => {
    const page: DocsPage = await openDocsPage([FLOWCHART], {
      render: async (call: RenderCall): Promise<RenderResult> => {
        return {
          svg: `<svg id="${call.id}" style="max-width: 300px;"><text>${escapeHtml(call.definition)}</text></svg>`,
        };
      },
    });
    const svg: SVGElement | null = (
      page.diagrams()[0] as HTMLElement
    ).querySelector("svg");

    expect(page.errors).toEqual([]);
    expect(svg?.style.maxWidth).toBe("300px");
    expect(svg?.style.width).toBe("");
    expect(svg?.style.minWidth).toBe("");
  });

  test("keeps the sizes on a redraw in the other theme", async () => {
    const page: DocsPage = await openDocsPage([FLOWCHART]);

    page.switchTheme(true);
    await settle();

    const svg: SVGElement | null = (
      page.diagrams()[0] as HTMLElement
    ).querySelector("svg");

    expect(svg?.getAttribute("data-theme")).toBe("dark");
    expect(svg?.style.width).toBe("640px");
    expect(svg?.style.maxWidth).toBe("100%");
    expect(svg?.style.minWidth).toBe("480px");
  });

  test("asks mermaid to draw no error graphic, in the page's theme, with sequence diagrams laid out for the column", async () => {
    const page: DocsPage = await openDocsPage([FLOWCHART]);

    expect(page.initialized).toEqual([
      {
        startOnLoad: false,
        suppressErrorRendering: true,
        theme: "base",
        themeVariables: expect.objectContaining({ darkMode: false }),
        sequence: SEQUENCE_LAYOUT,
      },
    ]);
  });

  /*
   * mermaid's stock themes drew the docs' diagrams in yellow and lavender
   * with grey patches behind every label. The docs draw on its "base"
   * theme in their own colours: the diagram box's ground under each label,
   * in Inter, the page's font, which mermaid measures every label in.
   */
  test("draws in the docs' own colours, each label on the diagram box's ground, light and dark", async () => {
    const page: DocsPage = await openDocsPage([FLOWCHART]);

    page.switchTheme(true);
    await settle();

    const [light, dark] = page.initialized.map(
      (config: Record<string, unknown>): Record<string, unknown> => {
        return config["themeVariables"] as Record<string, unknown>;
      },
    ) as [Record<string, unknown>, Record<string, unknown>];

    expect(light["darkMode"]).toBe(false);
    expect(dark["darkMode"]).toBe(true);

    const stylesheet: string = fs.readFileSync(
      path.join(DOCS_ROOT, "Static", "css", "style.css"),
      "utf8",
    );
    const boxGround: (block: RegExp) => string = (block: RegExp): string => {
      const tokens: string = (stylesheet.match(block) || [""])[0];
      const ground: RegExpMatchArray | null = tokens.match(
        /--docs-bg-raised:\s*(#[0-9a-f]{6})/i,
      );

      expect(ground).not.toBeNull();

      return (ground as RegExpMatchArray)[1]!.toLowerCase();
    };

    expect(light["edgeLabelBackground"]).toBe(boxGround(/:root\s*\{[^}]*\}/));
    expect(dark["edgeLabelBackground"]).toBe(
      boxGround(/html\.dark\s*\{[^}]*\}/),
    );

    for (const colours of [light, dark]) {
      expect(colours["background"]).toBe(colours["edgeLabelBackground"]);
      expect(String(colours["fontFamily"])).toMatch(/^Inter,/);
      // Colours mermaid can work others out from: six-digit hex, nothing else.
      for (const [name, value] of Object.entries(colours)) {
        if (name === "darkMode" || name === "fontFamily") {
          continue;
        }
        expect([name, value]).toEqual([
          name,
          expect.stringMatching(/^#[0-9a-f]{6}$/),
        ]);
      }
    }

    // Not mermaid's stock lavender boxes, in either theme.
    expect(light["mainBkg"]).not.toBe("#ececff");
    expect(dark["mainBkg"]).not.toBe("#1f2020");
  });

  test("waits for the page's fonts before it draws, so a label is measured in the font it is drawn in", async () => {
    let fontsIn: boolean = false;
    const drawnWithFontsIn: Array<boolean> = [];

    const page: DocsPage = await openDocsPage([FLOWCHART, SEQUENCE], {
      fontsReady: new Promise((resolve: () => void) => {
        setTimeout(() => {
          fontsIn = true;
          resolve();
        }, 20);
      }),
      render: (call: RenderCall, window: DOMWindow): Promise<RenderResult> => {
        drawnWithFontsIn.push(fontsIn);
        return drawsWhatParses(call, window);
      },
    });

    expect(drawnWithFontsIn).toEqual([true, true]);
    expect(page.errors).toEqual([]);
  });

  /*
   * mermaid's own sequence spacing (50px margins, 50px between
   * participants, boxes at least 150px wide) made three participants 650px
   * wide before a word of their messages, past the article's 590px column:
   * every sequence diagram of the docs scrolled sideways. The docs' layout
   * is 8px margins, as a flowchart has, 20px between participants and 100px
   * boxes - three participants in 356px, four in 476px.
   */
  test("lays out sequence diagrams so three participants fit the 590px column, on every draw", async () => {
    const page: DocsPage = await openDocsPage([SEQUENCE]);

    page.switchTheme(true);
    await settle();

    expect(page.initialized).toHaveLength(2);

    for (const config of page.initialized) {
      expect(config["sequence"]).toEqual(SEQUENCE_LAYOUT);
    }

    const layout: {
      diagramMarginX: number;
      actorMargin: number;
      width: number;
    } = SEQUENCE_LAYOUT;

    expect(
      2 * layout.diagramMarginX + 3 * layout.width + 2 * layout.actorMargin,
    ).toBeLessThanOrEqual(590);
    expect(themeOf(page.initialized[1] as Record<string, unknown>)).toBe(
      "dark",
    );
  });

  test("shows a diagram that does not parse as its source, under one short note, and draws the rest", async () => {
    const page: DocsPage = await openDocsPage([BROKEN, FLOWCHART, SEQUENCE]);
    const [broken, flowchart, sequence] = page.diagrams() as [
      HTMLElement,
      HTMLElement,
      HTMLElement,
    ];

    expect(broken.getAttribute("data-diagram")).toBe("source");
    expect(broken.textContent).toBe(BROKEN);
    expect(broken.querySelector("svg")).toBeNull();

    const note: HTMLElement | null = noteAbove(broken);

    expect(note?.textContent).toBe(ENGLISH_NOTE);
    // Read in its own language's direction, inside a box that is always left to right.
    expect(note?.getAttribute("dir")).toBe("auto");
    expect(page.notes()).toHaveLength(1);

    expect(flowchart.getAttribute("data-diagram")).toBe("drawn");
    expect(sequence.getAttribute("data-diagram")).toBe("drawn");
    expect(page.bodyChildren()).toBe(1);

    expect(page.errors).toEqual([
      expect.stringContaining(
        "Mermaid could not render a diagram on this page",
      ),
    ]);
  });

  test("redraws in the new theme with new ids, leaving one that did not parse as it is", async () => {
    const page: DocsPage = await openDocsPage([BROKEN, FLOWCHART]);

    page.switchTheme(true);
    await settle();

    expect(
      page.renders.map((call: RenderCall): Array<string> => {
        return [call.id, call.theme];
      }),
    ).toEqual([
      ["docs-diagram-1-0", "light"],
      ["docs-diagram-1-1", "light"],
      // The second draw does not try the one that did not parse again.
      ["docs-diagram-2-1", "dark"],
    ]);

    const [broken, flowchart] = page.diagrams() as [HTMLElement, HTMLElement];

    expect(flowchart.querySelector("svg")?.getAttribute("data-theme")).toBe(
      "dark",
    );
    expect(broken.textContent).toBe(BROKEN);
    expect(page.notes()).toHaveLength(1);
    // Reported once, when the page was drawn.
    expect(
      reported(page, "Mermaid could not render a diagram on this page"),
    ).toHaveLength(1);
    expect(page.bodyChildren()).toBe(1);
  });

  test("keeps the last drawing of a diagram whose redraw fails", async () => {
    const page: DocsPage = await openDocsPage([FLOWCHART, SEQUENCE], {
      render: async (call: RenderCall): Promise<RenderResult> => {
        if (call.id === "docs-diagram-2-0") {
          throw new Error("Could not measure the label");
        }
        return drawsWhatParses(call, {} as DOMWindow);
      },
    });

    page.switchTheme(true);
    await settle();

    const [flowchart, sequence] = page.diagrams() as [HTMLElement, HTMLElement];

    // Still the first drawing, not its source and no note.
    expect(flowchart.getAttribute("data-diagram")).toBe("drawn");
    expect(flowchart.querySelector("svg")?.getAttribute("id")).toBe(
      "docs-diagram-1-0",
    );
    expect(page.notes()).toEqual([]);
    // The one after it is still redrawn.
    expect(sequence.querySelector("svg")?.getAttribute("id")).toBe(
      "docs-diagram-2-1",
    );
    expect(
      reported(page, "Mermaid could not render a diagram on this page"),
    ).toHaveLength(1);
  });

  test("stops a draw a newer one overtook, so the newest drawing is what stays", async () => {
    const releases: Array<() => void> = [];

    const page: DocsPage = await openDocsPage([FLOWCHART, SEQUENCE], {
      render: (call: RenderCall): Promise<RenderResult> => {
        if (!call.id.startsWith("docs-diagram-2-")) {
          return drawsWhatParses(call, {} as DOMWindow);
        }
        // The second draw is slow to come back.
        return new Promise((resolve: (result: RenderResult) => void): void => {
          releases.push((): void => {
            resolve({
              svg: `<svg id="${call.id}" viewBox="0 0 640 120"></svg>`,
            });
          });
        });
      },
    });

    // The theme switched twice in a row: the second draw is still waiting when the third starts.
    page.switchTheme(true);
    page.switchTheme(false);
    await settle();

    expect(releases).toHaveLength(1);
    releases.forEach((release: () => void) => {
      release();
    });
    await settle();

    // The overtaken draw neither placed its drawing nor went on to the next diagram.
    expect(
      page.renders.map((call: RenderCall): string => {
        return call.id;
      }),
    ).toEqual([
      "docs-diagram-1-0",
      "docs-diagram-1-1",
      "docs-diagram-2-0",
      "docs-diagram-3-0",
      "docs-diagram-3-1",
    ]);
    expect(
      page.diagrams().map((diagram: HTMLElement): string | null => {
        return diagram.querySelector("svg")?.getAttribute("id") || null;
      }),
    ).toEqual(["docs-diagram-3-0", "docs-diagram-3-1"]);
    expect(page.errors).toEqual([]);
  });

  test("removes mermaid's working container even when it throws something unexpected", async () => {
    const page: DocsPage = await openDocsPage([FLOWCHART], {
      render: async (
        call: RenderCall,
        window: DOMWindow,
      ): Promise<RenderResult> => {
        // What mermaid leaves when it gives up part way: its working element and error graphic.
        const working: HTMLElement = window.document.createElement("div");
        working.id = `d${call.id}`;
        working.innerHTML = "<svg><text>Syntax error in text</text></svg>";
        call.container?.appendChild(working);
        throw new TypeError(
          "Cannot read properties of undefined (reading 'getBBox')",
        );
      },
    });

    expect(page.bodyChildren()).toBe(1);
    expect(
      page.document.querySelectorAll('[id^="ddocs-diagram-"]'),
    ).toHaveLength(0);
    expect(page.document.body.textContent).not.toContain(
      "Syntax error in text",
    );

    const [flowchart] = page.diagrams() as [HTMLElement];

    expect(flowchart.getAttribute("data-diagram")).toBe("source");
    expect(noteAbove(flowchart)?.textContent).toBe(ENGLISH_NOTE);
    expect(
      reported(page, "Mermaid could not render a diagram on this page"),
    ).toHaveLength(1);
  });

  test("shows every diagram's source under the note when mermaid cannot be loaded, and says so once", async () => {
    const page: DocsPage = await openDocsPage([FLOWCHART, SEQUENCE], {
      mermaidMissing: true,
    });

    expect(page.loads()).toBe(1);
    expect(
      page.diagrams().map((diagram: HTMLElement): Array<string | null> => {
        return [
          diagram.getAttribute("data-diagram"),
          diagram.textContent,
          noteAbove(diagram)?.textContent || null,
        ];
      }),
    ).toEqual([
      ["source", FLOWCHART, ENGLISH_NOTE],
      ["source", SEQUENCE, ENGLISH_NOTE],
    ]);
    expect(page.errors).toEqual([
      expect.stringContaining(
        "Mermaid could not be loaded, so the diagrams on this page are shown as text",
      ),
    ]);

    // Nothing to redraw with, and nothing more to say.
    page.switchTheme(true);
    await settle();
    expect(page.notes()).toHaveLength(2);
    expect(page.errors).toHaveLength(1);
  });

  test("does not load mermaid on a page without a diagram", async () => {
    const page: DocsPage = await openDocsPage([]);

    expect(page.loads()).toBe(0);
    expect(page.renders).toEqual([]);
    expect(page.errors).toEqual([]);
  });

  test("says it in the page's language", async () => {
    const persian: string = stringsIn("fa")["ui"]?.[
      "diagramNotDrawn"
    ] as string;
    const page: DocsPage = await openDocsPage([BROKEN], { lang: "fa" });

    expect(persian).toBeTruthy();
    expect(persian).not.toBe(ENGLISH_NOTE);
    expect(
      page.notes().map((note: HTMLElement): string | null => {
        return note.textContent;
      }),
    ).toEqual([persian]);
  });

  test("falls back to English when the page carries no note text", async () => {
    const page: DocsPage = await openDocsPage([BROKEN], {
      lang: "de",
      withoutNoteText: true,
    });

    expect(
      page.notes().map((note: HTMLElement): string | null => {
        return note.textContent;
      }),
    ).toEqual([ENGLISH_NOTE]);
  });
});
