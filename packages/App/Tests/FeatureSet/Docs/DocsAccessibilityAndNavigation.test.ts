import {
  SUPPORTED_DOCS_LANGUAGES,
  getDocsLanguageDirection,
  getLocalizedNav,
  makeT,
} from "../../../FeatureSet/Docs/Utils/I18n";
import { LocalizedNavGroup } from "../../../FeatureSet/Docs/Utils/Nav";
import DocsRender from "../../../FeatureSet/Docs/Utils/Render";
import { describe, expect, it } from "@jest/globals";
import ejs from "ejs";
import fs from "fs";
import path from "path";
import vm from "vm";

const DOCS_ROOT: string = path.resolve(__dirname, "../../../FeatureSet/Docs");
const VIEWS_ROOT: string = path.join(DOCS_ROOT, "Views");
// The page's scripts, which every page links as files (#12600).
const PAGE_SCRIPT_PATH: string = path.join(
  DOCS_ROOT,
  "Static",
  "js",
  "docs.js",
);
const CODE_HIGHLIGHT_PATH: string = path.join(
  DOCS_ROOT,
  "Static",
  "js",
  "code-highlight.js",
);
const VENDOR_HLJS: string = path.resolve(
  __dirname,
  "../../../../Common/Server/Static/Vendor/highlight/highlight.min.js",
);

async function renderDocsTemplate(
  template: "Index.ejs" | "NotFound.ejs" | "ServerError.ejs",
  lang: string = "en",
): Promise<string> {
  const nav: Array<LocalizedNavGroup> = getLocalizedNav(lang);
  const category: LocalizedNavGroup = nav.find((group: LocalizedNavGroup) => {
    return group.key === "Terraform Provider";
  })!;
  const link: { title: string; url: string } | undefined = category.links[1];

  return (await ejs.renderFile(path.join(VIEWS_ROOT, template), {
    t: makeT(lang),
    lang: lang,
    dir: getDocsLanguageDirection(lang),
    supportedLanguages: SUPPORTED_DOCS_LANGUAGES,
    enableGoogleTagManager: false,
    nav: nav,
    category: category,
    link: template === "Index.ejs" ? link : null,
    content: "<h2 id='setup'>Setup</h2><h2 id='usage'>Usage</h2>",
    githubPath: "terraform/quick-start",
    currentPath: link?.url || "/docs/en/terraform/quick-start",
    prevLink: null,
    nextLink: null,
  })) as string;
}

describe("Docs landmarks, accessibility, and navigation regressions (#11967)", () => {
  it.each(["Index.ejs", "NotFound.ejs", "ServerError.ejs"] as const)(
    "%s renders exactly one <main> landmark",
    async (template: "Index.ejs" | "NotFound.ejs" | "ServerError.ejs") => {
      const html: string = await renderDocsTemplate(template);
      const mainCount: number = (html.match(/<main[\s>]/g) || []).length;

      expect(mainCount).toBe(1);
    },
  );

  it("renders a clickable category breadcrumb, aria-current='page', and localized nav label", async () => {
    const html: string = await renderDocsTemplate("Index.ejs", "de");
    const nav: Array<LocalizedNavGroup> = getLocalizedNav("de");
    const category: LocalizedNavGroup = nav.find((group: LocalizedNavGroup) => {
      return group.key === "Terraform Provider";
    })!;

    expect(html).toContain(`aria-label="${makeT("de")("ui.breadcrumbAria")}"`);
    expect(html).toContain(
      `<a href="${category.links[0]!.url}">${category.title}</a>`,
    );
    expect(html).toContain('<li aria-current="page">');
  });

  it("includes a localized API Reference link in the mobile drawer", async () => {
    const html: string = await renderDocsTemplate("Index.ejs", "fr");

    expect(html).toContain('href="/reference/fr/introduction"');
    expect(html).toContain("data-docs-mobile-api-ref");
  });

  it("gives #search-input an aria-label, adds clear and close buttons, and avoids 10px kbd labels", async () => {
    const html: string = await renderDocsTemplate("Index.ejs", "en");

    expect(html).toMatch(
      /<input id="search-input"[^>]*aria-label="Search documentation\.\.\."/,
    );
    expect(html).toContain('id="search-clear"');
    expect(html).toContain("data-search-clear");
    expect(html).toContain("data-search-close");
    expect(html).not.toContain("text-[10px]");
  });

  it("points Back to top at #top with data-back-to-top rather than sticky #docs-header", async () => {
    const html: string = await renderDocsTemplate("Index.ejs", "en");

    expect(html).toContain('id="top"');
    expect(html).toContain('href="#top" data-back-to-top');
    expect(html).not.toContain('href="#docs-header"');
  });

  it("closes search before same-page navigation and traps focus inside the mobile drawer", () => {
    const scripts: string = fs.readFileSync(PAGE_SCRIPT_PATH, "utf8");

    expect(scripts).toContain("closeSearch({ restoreFocus: false })");
    expect(scripts).toContain("isDrawerOpen() && event.key === 'Tab'");
  });

  it("registers an HCL/Terraform grammar in the code highlighting that highlights Terraform blocks cleanly", () => {
    const head: string = fs.readFileSync(CODE_HIGHLIGHT_PATH, "utf8");
    const fnMatch: RegExpMatchArray | null = head.match(
      /function registerHclLanguage\(\)\s*\{[\s\S]*?\n {4}\}/,
    );

    expect(fnMatch).not.toBeNull();
    expect(head).toContain("'hcl': 'hcl'");
    expect(head).toContain("'terraform': 'hcl'");
    expect(head).toContain("'markdown': 'markdown'");

    const hljsSource: string = fs.readFileSync(VENDOR_HLJS, "utf8");
    const sandbox: Record<string, unknown> = {
      window: {},
      self: {},
      globalThis: {},
    };
    vm.runInNewContext(hljsSource, sandbox);
    const hljs: {
      registerLanguage: (name: string, fn: unknown) => void;
      getLanguage: (name: string) => unknown;
      highlight: (
        code: string,
        opts: { language: string },
      ) => { value: string };
    } = (sandbox["hljs"] ||
      (sandbox["window"] as Record<string, unknown>)["hljs"]) as never;

    vm.runInNewContext(`${fnMatch![0]}; registerHclLanguage();`, { hljs });

    expect(hljs.getLanguage("hcl")).toBeDefined();
    expect(hljs.getLanguage("terraform")).toBeDefined();
    expect(hljs.getLanguage("markdown")).toBeDefined();

    const highlighted: { value: string } = hljs.highlight(
      'resource "oneuptime_monitor" "api" {\n  name = "API ${var.env}"\n  enabled = true\n}',
      { language: "terraform" },
    );
    expect(highlighted.value).toContain(
      '<span class="hljs-keyword">resource</span>',
    );
    expect(highlighted.value).toContain('<span class="hljs-attr">name</span>');
    expect(highlighted.value).toContain(
      '<span class="hljs-literal">true</span>',
    );
  });

  it("renders unified github-dark code theme, segmented Docs/API switcher, 3-state theme toggle, Sign in CTA, and footer (#11968)", async () => {
    const html: string = await renderDocsTemplate("Index.ejs", "en");

    expect(html).toContain(
      "/oneuptime-assets/highlight/styles/github-dark.min.css",
    );
    expect(html).toContain("docs-switcher");
    expect(html).toContain("docs-theme-icon-system");
    expect(html).toContain('href="/dashboard"');
    expect(html).toContain("data-shortcut-kbd");
    expect(html).toContain('<footer class="docs-footer"');
    expect(html).toContain('href="/docs/llms.txt"');
  });

  it("renders the Docs Hub Hero and 5-tab Quick-Launch bar on Getting Started (#11969)", async () => {
    const nav: Array<LocalizedNavGroup> = getLocalizedNav("en");
    const intro: LocalizedNavGroup = nav.find((group: LocalizedNavGroup) => {
      return group.key === "Introduction";
    })!;
    const gettingStarted: { title: string; url: string } = intro.links[0]!;

    const html: string = (await ejs.renderFile(
      path.join(VIEWS_ROOT, "Index.ejs"),
      {
        t: makeT("en"),
        lang: "en",
        dir: getDocsLanguageDirection("en"),
        supportedLanguages: SUPPORTED_DOCS_LANGUAGES,
        enableGoogleTagManager: false,
        nav: nav,
        category: { title: intro.title, url: intro.links[0]!.url },
        link: gettingStarted,
        content: "<h2>What do you want to do?</h2>",
        githubPath: "introduction/getting-started",
        markdownUrl: "/docs/as-markdown/en/introduction/getting-started.md",
        currentPath: gettingStarted.url,
        prevLink: null,
        nextLink: {
          link: intro.links[1]!,
          category: { title: intro.title },
        },
      },
    )) as string;

    expect(html).toContain('class="docs-hub-hero');
    expect(html).toContain("data-quicklaunch");
    expect(html).toContain('id="ql-tab-docker"');
    expect(html).toContain('id="ql-tab-helm"');
    expect(html).toContain('id="ql-tab-cli"');
    expect(html).toContain('id="ql-tab-terraform"');
    expect(html).toContain('id="ql-tab-mcp"');
    expect((html.match(/<h1 class="docs-title">/g) || []).length).toBe(1);
    expect((html.match(/<main[\s>]/g) || []).length).toBe(1);
  });

  it("renders mobile TOC, one sidebar filter the drawer borrows, and cross-category pagination (#11969, #12600)", async () => {
    const nav: Array<LocalizedNavGroup> = getLocalizedNav("en");
    const intro: LocalizedNavGroup = nav.find((group: LocalizedNavGroup) => {
      return group.key === "Introduction";
    })!;
    const guides: LocalizedNavGroup = nav.find((group: LocalizedNavGroup) => {
      return group.key === "Guides";
    })!;

    const html: string = (await ejs.renderFile(
      path.join(VIEWS_ROOT, "Index.ejs"),
      {
        t: makeT("en"),
        lang: "en",
        dir: getDocsLanguageDirection("en"),
        supportedLanguages: SUPPORTED_DOCS_LANGUAGES,
        enableGoogleTagManager: false,
        nav: nav,
        category: { title: intro.title, url: intro.links[0]!.url },
        link: intro.links[1]!,
        content: "<h2 id='step-1'>Step 1</h2>",
        githubPath: "introduction/quickstart",
        markdownUrl: "/docs/as-markdown/en/introduction/quickstart.md",
        currentPath: intro.links[1]!.url,
        prevLink: {
          link: intro.links[0]!,
          category: { title: intro.title },
        },
        nextLink: {
          link: guides.links[0]!,
          category: { title: guides.title },
        },
      },
    )) as string;

    expect(html).not.toContain('class="docs-hub-hero');
    expect(html).toContain('<details id="mobile-toc"');
    expect(html).toContain('id="sidebar-nav-filter"');
    // The drawer shows the sidebar's nav, filter and all, rather than a copy (#12600).
    expect(html).not.toContain('id="drawer-nav-filter"');
    expect(html).toContain("<div data-mobile-menu-nav></div>");
    expect(html).toContain(`Next &middot; ${guides.title}`);
    expect(html).not.toContain(`Previous &middot; ${intro.title}`);
    expect(html).toContain(
      `<a href="${intro.links[0]!.url}">${intro.title}</a>`,
    );

    // Verify no duplicate element IDs exist across the rendered page
    const ids: Array<string> = [];
    const seen: Set<string> = new Set();
    const dupes: Array<string> = [];
    const idRegex: RegExp = /\bid="([^"]+)"/g;
    let match: RegExpExecArray | null = idRegex.exec(html);
    while (match !== null) {
      const id: string = match[1]!;
      ids.push(id);
      if (seen.has(id)) {
        dupes.push(id);
      }
      seen.add(id);
      match = idRegex.exec(html);
    }
    expect(ids.length).toBeGreaterThan(0);
    expect(dupes).toEqual([]);
  });

  it("assigns distinct domain icons to Getting Started guide cards instead of repeating one icon (#11969)", async () => {
    const markdown: string = [
      ":::cards",
      "- [Know When Your Website or API Is Down](/docs/guides/website-down): Watch an endpoint.",
      "- [Start Paging Your Team](/docs/guides/paging): Set up on-call schedules.",
      "- [Launch a Public Status Page](/docs/guides/status-page): Share uptime publicly.",
      "- [Quickstart](/docs/introduction/quickstart): Five-minute tour.",
      "- [Core Concepts](/docs/introduction/core-concepts): How the pieces fit.",
      "- [Glossary](/docs/introduction/glossary): Key terms.",
      "- [Which One Do I Use?](/docs/introduction/which-one): Choose a tool.",
      "- [Home Page & Shortcuts](/docs/introduction/home): Navigate fast.",
      ":::",
    ].join("\n");

    const rendered: string = await DocsRender.render(markdown, { lang: "en" });
    const iconMatches: Array<string> =
      rendered.match(/<span class="docs-card__icon"[\s\S]*?<\/span>/g) || [];

    expect(iconMatches.length).toBe(8);
    expect(new Set(iconMatches).size).toBe(8);
  });

  it("wires sidebar persistence, code wrap toggle, anchor copy, and image lightbox in the page script (#11969)", () => {
    const scripts: string = fs.readFileSync(PAGE_SCRIPT_PATH, "utf8");

    expect(scripts).toContain("oneuptime-docs-nav-state");
    expect(scripts).toContain("data-nav-filter");
    expect(scripts).toContain("mobile-toc");
    expect(scripts).toContain("oneuptime-docs-code-wrap");
    expect(scripts).toContain("data-quicklaunch");
    expect(scripts).toContain("docs-lightbox");
  });

  it("renders scope filter pills and wires recent searches + cross-site API Reference hits in Cmd+K (#11970)", async () => {
    const html: string = await renderDocsTemplate("Index.ejs", "en");

    expect(html).toContain('id="search-filters"');
    expect(html).toContain('data-search-scope="all"');
    expect(html).toContain('data-search-scope="docs"');
    expect(html).toContain('data-search-scope="api"');

    // The page script the page links does the rest (#12600).
    const scripts: string = fs.readFileSync(PAGE_SCRIPT_PATH, "utf8");

    expect(html).toContain('<script src="/docs/static/js/docs.js"></script>');
    expect(scripts).toContain("oneuptime-docs-recent-searches");
    expect(scripts).toContain("/reference/search-index/");
  });
});
