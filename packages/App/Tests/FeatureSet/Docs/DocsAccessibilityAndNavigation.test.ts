import {
  SUPPORTED_DOCS_LANGUAGES,
  getDocsLanguageDirection,
  getLocalizedNav,
  makeT,
} from "../../../FeatureSet/Docs/Utils/I18n";
import { LocalizedNavGroup } from "../../../FeatureSet/Docs/Utils/Nav";
import { describe, expect, it } from "@jest/globals";
import ejs from "ejs";
import fs from "fs";
import path from "path";
import vm from "vm";

const DOCS_ROOT: string = path.resolve(__dirname, "../../../FeatureSet/Docs");
const VIEWS_ROOT: string = path.join(DOCS_ROOT, "Views");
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
    const scripts: string = fs.readFileSync(
      path.join(VIEWS_ROOT, "Partials", "Scripts.ejs"),
      "utf8",
    );

    expect(scripts).toContain("closeSearch({ restoreFocus: false })");
    expect(scripts).toContain("isDrawerOpen() && event.key === 'Tab'");
  });

  it("registers an HCL/Terraform grammar in Head.ejs that highlights Terraform blocks cleanly", () => {
    const head: string = fs.readFileSync(
      path.join(VIEWS_ROOT, "Partials", "Head.ejs"),
      "utf8",
    );
    const fnMatch: RegExpMatchArray | null = head.match(
      /function registerHclLanguage\(\)\s*\{[\s\S]*?\n {8}\}/,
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
});
