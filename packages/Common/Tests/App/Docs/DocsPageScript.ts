import fs from "fs";
import path from "path";

/*
 * The docs' page script, for the tests that run it in jsdom.
 *
 * A docs page links its script as a file (App/FeatureSet/Docs/Static/js/
 * docs.js, #12600), after the bootstrap Views/Partials/Scripts.ejs draws.
 * jsdom runs a page's inline scripts and fetches none it links, so a test
 * page carries the file inline, where the page links it.
 */

export const DOCS_ROOT: string = path.join(
  __dirname,
  "..",
  "..",
  "..",
  "..",
  "App",
  "FeatureSet",
  "Docs",
);

export const DOCS_PAGE_SCRIPT: string = path.join(
  DOCS_ROOT,
  "Static",
  "js",
  "docs.js",
);

// How Scripts.ejs links it, with or without its version.
const PAGE_SCRIPT_TAG: RegExp =
  /<script src="\/docs\/static\/js\/docs\.js(?:\?v=[0-9a-f]{12})?"><\/script>/;

// Scripts.ejs as rendered, with the page script it links inline in its place.
export function withPageScriptInline(renderedScripts: string): string {
  if (!PAGE_SCRIPT_TAG.test(renderedScripts)) {
    throw new Error("Scripts.ejs does not link the docs' page script");
  }

  const pageScript: string = fs.readFileSync(DOCS_PAGE_SCRIPT, "utf8");

  return renderedScripts.replace(PAGE_SCRIPT_TAG, (): string => {
    return `<script>${pageScript}</script>`;
  });
}
