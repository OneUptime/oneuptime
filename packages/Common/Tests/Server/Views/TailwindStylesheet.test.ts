import { describe, expect, test } from "@jest/globals";
import ejs from "ejs";
import fs from "fs";
import { JSDOM } from "jsdom";
import path from "path";

/*
 * A frontend's Tailwind stylesheet, linked in place of the runtime (#12407):
 * Common/Server/Views/Partials/TailwindStylesheet.ejs, and the index.ejs of
 * every frontend that includes it.
 *
 * Every frontend's <head> loaded Tailwind's Play CDN runtime: a 684 KB
 * script that blocked the page's HTML, then compiled the page's CSS in the
 * browser. Each now links the stylesheet its build compiled
 * (Common/UI/esbuild-tailwind.js) where the server found one
 * (App/FeatureSet/Frontend/FrontendTailwindStylesheet.ts) - and loads the
 * runtime as before where it did not, or where the stylesheet does not load.
 */

const PARTIAL_PATH: string = path.resolve(
  __dirname,
  "..",
  "..",
  "..",
  "Server",
  "Views",
  "Partials",
  "TailwindStylesheet.ejs",
);

const FEATURE_SETS: string = path.resolve(
  __dirname,
  "..",
  "..",
  "..",
  "..",
  "App",
  "FeatureSet",
);

// Each frontend, and where it serves the runtime from.
const FRONTENDS: Array<[string, string]> = [
  ["Dashboard", "/dashboard"],
  ["Accounts", "/accounts"],
  ["AdminDashboard", "/admin"],
  ["StatusPage", "/status-page"],
  ["PublicDashboard", "/public-dashboard"],
];

const renderIndex: (
  frontend: string,
  variables: Record<string, unknown>,
) => string = (
  frontend: string,
  variables: Record<string, unknown>,
): string => {
  const file: string = path.join(FEATURE_SETS, frontend, "views", "index.ejs");

  return ejs.render(fs.readFileSync(file, "utf8"), variables, {
    filename: file,
  });
};

const renderPartial: (locals: Record<string, unknown>) => string = (
  locals: Record<string, unknown>,
): string => {
  return ejs.render(fs.readFileSync(PARTIAL_PATH, "utf8"), locals, {
    filename: PARTIAL_PATH,
  });
};

const headOf: (html: string) => Document = (html: string): Document => {
  // Parsed, never run: what the page's markup says.
  return new JSDOM(html).window.document;
};

const RUNTIME_FILES: Array<string> = [
  "tailwind-3.4.5.js",
  "tailwind-reading-direction.js",
];

const runtimeScriptsIn: (document: Document) => Array<string> = (
  document: Document,
): Array<string> => {
  return Array.from(document.querySelectorAll("script[src]"))
    .map((script: Element): string => {
      return script.getAttribute("src") || "";
    })
    .filter((src: string): boolean => {
      return RUNTIME_FILES.some((file: string): boolean => {
        return src.endsWith(`/${file}`);
      });
    });
};

const STYLESHEET_HREF: (prefix: string) => string = (
  prefix: string,
): string => {
  return `${prefix}/dist/tailwind-0123456789AB.css`;
};

describe.each(FRONTENDS)(
  "%s's index.ejs",
  (frontend: string, prefix: string) => {
    test("links the stylesheet last in <head>, and loads no runtime, when it has one", () => {
      const document: Document = headOf(
        renderIndex(frontend, {
          tailwindStylesheetHref: STYLESHEET_HREF(prefix),
        }),
      );
      const links: Array<Element> = Array.from(
        document.querySelectorAll("link[data-oneuptime-tailwind]"),
      );

      expect(links).toHaveLength(1);
      expect(links[0]!.getAttribute("rel")).toBe("stylesheet");
      expect(links[0]!.getAttribute("href")).toBe(STYLESHEET_HREF(prefix));
      expect(links[0]!.parentElement).toBe(document.head);
      // After every <style> the page writes: where the runtime put its own.
      expect(document.head.lastElementChild).toBe(links[0]);

      expect(runtimeScriptsIn(document)).toEqual([]);
      expect(
        document.querySelector(`link[rel="preload"][href*="tailwind-3.4.5"]`),
      ).toBeNull();

      // The runtime's configuration stays, for a page that needs it after all.
      const config: Element | null = document.getElementById(
        "oneuptime-tailwind-config",
      );

      expect(config?.textContent).toContain("tailwind.config");
    });

    test.each([
      ["none", {}],
      ["null", { tailwindStylesheetHref: null }],
      ["an empty one", { tailwindStylesheetHref: "" }],
      [
        "a full address",
        { tailwindStylesheetHref: "https://cdn.example/x.css" },
      ],
      ["another host's", { tailwindStylesheetHref: "//cdn.example/x.css" }],
      ["one with a quote", { tailwindStylesheetHref: '/x.css" onload="y' }],
      ["a script", { tailwindStylesheetHref: "javascript:alert(1)" }],
      ["not a stylesheet", { tailwindStylesheetHref: "/dashboard/dist/x.js" }],
    ])(
      "loads the runtime as before, and links nothing, given %s",
      (_name: string, variables: Record<string, unknown>) => {
        const html: string = renderIndex(frontend, variables);
        const document: Document = headOf(html);

        expect(runtimeScriptsIn(document)).toEqual(
          RUNTIME_FILES.map((file: string): string => {
            return `${prefix}/assets/js/${file}`;
          }),
        );
        expect(
          document.querySelector(
            `link[rel="preload"][href="${prefix}/assets/js/tailwind-3.4.5.js"]`,
          ),
        ).not.toBeNull();
        expect(document.querySelector("link[data-oneuptime-tailwind]")).toBe(
          null,
        );
        expect(html).not.toContain("oneUptimeLoadTailwindRuntime");
      },
    );
  },
);

/*
 * The partial in a page: run as a browser runs it, with the page's own
 * configuration script after it, as each index.ejs has it. jsdom fetches
 * nothing here, so a script "loads" when the test says so.
 */
interface RuntimePage {
  window: Window & {
    tailwind?: { config?: unknown } | undefined;
    oneUptimeLoadTailwindRuntime?: (() => void) | undefined;
  };
  document: Document;
  link: HTMLLinkElement;
  addedScripts: () => Array<HTMLScriptElement>;
}

const openRuntimePage: () => RuntimePage = (): RuntimePage => {
  const partial: string = renderPartial({
    href: "/dashboard/dist/tailwind-0123456789AB.css",
    runtimeDirectory: "/dashboard/assets/js/",
  });
  const page: JSDOM = new JSDOM(
    `<!DOCTYPE html><html><head><style id="page-style">.page{}</style>${partial}</head><body><img id="broken" src="/missing.png"><script id="oneuptime-tailwind-config">if (window.tailwind) tailwind.config = { darkMode: 'class', theme: { extend: { colors: { primary: '#000000' } } } };</script></body></html>`,
    { runScripts: "dangerously", url: "https://oneuptime.example/dashboard/" },
  );
  const document: Document = page.window.document;

  return {
    window: page.window as unknown as RuntimePage["window"],
    document: document,
    link: document.querySelector(
      "link[data-oneuptime-tailwind]",
    ) as HTMLLinkElement,
    addedScripts: (): Array<HTMLScriptElement> => {
      return Array.from(document.head.querySelectorAll("script")).filter(
        (script: HTMLScriptElement): boolean => {
          return (
            script.src.length > 0 || script.text.includes("tailwind.config")
          );
        },
      ) as Array<HTMLScriptElement>;
    },
  };
};

const failToLoad: (element: Element) => void = (element: Element): void => {
  // As a browser reports a stylesheet, script or image that did not load.
  element.dispatchEvent(new element.ownerDocument.defaultView!.Event("error"));
};

const finishLoading: (script: HTMLScriptElement) => void = (
  script: HTMLScriptElement,
): void => {
  script.dispatchEvent(new script.ownerDocument.defaultView!.Event("load"));
};

const flushMutations: () => Promise<void> = async (): Promise<void> => {
  await new Promise<void>((resolve: () => void): void => {
    setTimeout(resolve, 0);
  });
};

describe("the partial, in a page", () => {
  test("draws nothing without a stylesheet, or a place for the runtime, that is a path", () => {
    for (const locals of [
      {},
      { href: "", runtimeDirectory: "/dashboard/assets/js/" },
      { href: "/a.css", runtimeDirectory: "" },
      { href: "/a.css", runtimeDirectory: "/dashboard/assets/js" },
      { href: "/a.css", runtimeDirectory: "https://cdn.example/js/" },
      { href: "/a.css", runtimeDirectory: "/js/'; alert(1); '/" },
      { href: "//cdn.example/a.css", runtimeDirectory: "/js/" },
      { href: "/a b.css", runtimeDirectory: "/js/" },
    ]) {
      expect(renderPartial(locals).trim()).toBe("");
    }
  });

  test("loads nothing while the stylesheet does", () => {
    const page: RuntimePage = openRuntimePage();

    expect(page.addedScripts()).toEqual([]);
    expect(typeof page.window.oneUptimeLoadTailwindRuntime).toBe("function");
    // The loader is defined ahead of the link, so it hears the link fail.
    expect(
      page.document.head.lastElementChild === page.link &&
        page.link.previousElementSibling?.tagName,
    ).toBe("SCRIPT");
  });

  test("loads the runtime and its reading direction, in order, when the stylesheet does not load", () => {
    const page: RuntimePage = openRuntimePage();

    failToLoad(page.link);

    const scripts: Array<HTMLScriptElement> = page.addedScripts();

    expect(
      scripts.map((script: HTMLScriptElement): string => {
        return new URL(script.src).pathname;
      }),
    ).toEqual([
      "/dashboard/assets/js/tailwind-3.4.5.js",
      "/dashboard/assets/js/tailwind-reading-direction.js",
    ]);
    // Run in the order they were added, as the page's own <script> tags were.
    expect(
      scripts.map((script: HTMLScriptElement): boolean => {
        return script.async;
      }),
    ).toEqual([false, false]);
  });

  test("configures the runtime as the page's own script says, once the reading direction has loaded", () => {
    const page: RuntimePage = openRuntimePage();

    failToLoad(page.link);

    // The runtime arrives: what tailwind-3.4.5.js defines.
    page.window.tailwind = {};
    finishLoading(page.addedScripts()[1]!);

    expect(page.window.tailwind.config).toEqual({
      darkMode: "class",
      theme: { extend: { colors: { primary: "#000000" } } },
    });
  });

  test("puts the runtime's <style> right after the stylesheet, where the runtime's own was", async () => {
    const page: RuntimePage = openRuntimePage();

    page.window.oneUptimeLoadTailwindRuntime!();

    // What the runtime appends to <head> each time it compiles.
    const runtimeStyle: HTMLStyleElement = page.document.createElement("style");
    runtimeStyle.textContent =
      "/* ! tailwindcss v3.4.5 | MIT License | https://tailwindcss.com */.ml-3{margin-inline-start:0.75rem}";
    page.document.head.appendChild(runtimeStyle);

    // Anyone else's <style> stays where it is put.
    const otherStyle: HTMLStyleElement = page.document.createElement("style");
    otherStyle.setAttribute("data-emotion", "css");
    otherStyle.textContent = "/*! tailwindcss v3.4.5 */ .x{}";
    page.document.head.appendChild(otherStyle);

    await flushMutations();

    expect(page.link.nextElementSibling).toBe(runtimeStyle);
    expect(page.document.head.lastElementChild).toBe(otherStyle);
    // The page's own styles stay ahead of both.
    const pageNode: typeof Node = (
      page.window as unknown as { Node: typeof Node }
    ).Node;

    expect(
      page.document
        .getElementById("page-style")!
        .compareDocumentPosition(page.link) &
        pageNode.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
  });

  test("loads the runtime once, however often it is asked for", () => {
    const page: RuntimePage = openRuntimePage();

    failToLoad(page.link);
    failToLoad(page.link);
    page.window.oneUptimeLoadTailwindRuntime!();
    page.window.oneUptimeLoadTailwindRuntime!();

    expect(page.addedScripts()).toHaveLength(2);
  });

  test("leaves a page whose runtime is already there alone", () => {
    const page: RuntimePage = openRuntimePage();

    page.window.tailwind = {};
    page.window.oneUptimeLoadTailwindRuntime!();
    failToLoad(page.link);

    expect(page.addedScripts()).toEqual([]);
  });

  test("an image, or any other file, that does not load is not the stylesheet", () => {
    const page: RuntimePage = openRuntimePage();

    failToLoad(page.document.getElementById("broken")!);

    const script: HTMLScriptElement = page.document.createElement("script");
    page.document.head.appendChild(script);
    failToLoad(script);

    expect(
      page.addedScripts().filter((added: HTMLScriptElement): boolean => {
        return added !== script;
      }),
    ).toEqual([]);

    // And the stylesheet failing afterwards still loads the runtime.
    failToLoad(page.link);

    expect(
      page.addedScripts().filter((added: HTMLScriptElement): boolean => {
        return added !== script;
      }),
    ).toHaveLength(2);
  });
});
