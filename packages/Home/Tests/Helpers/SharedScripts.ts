import fs from "fs";
import path from "path";

/*
 * The scripts every page of the marketing site shares, which it loads as
 * files under Static/js rather than inline (#12711): the header's menus
 * (nav.ejs), PostHog's loader with the page view and CTA tracking
 * (head-basic.ejs) and a blog post's features (Blog/Post.ejs).
 */
export const SHARED_SCRIPTS: ReadonlyArray<string> = [
  "/js/site-nav.js",
  "/js/site-analytics.js",
  "/js/blog-post.js",
];

const STATIC_FOLDER: string = path.join(__dirname, "..", "..", "Static");

// A page's tag for one of them: by its plain address or the one naming its content.
const SHARED_SCRIPT_TAG: RegExp =
  /<script src="(\/js\/[A-Za-z0-9-]+\.js)(?:\?v=[0-9a-f]{12})?"(?: defer)?><\/script>/g;

/*
 * A rendered page with the shared scripts put in where it loads them, for a
 * test that runs the page in jsdom, which fetches nothing. Each then runs
 * where its tag is, as it did when it was inline: a browser runs a deferred
 * one once the page is parsed instead, which the tests that run them do
 * not tell apart. Any other script tag is left as it is.
 */
export const withSharedScriptsInline: (html: string) => string = (
  html: string,
): string => {
  return html.replace(SHARED_SCRIPT_TAG, (tag: string, src: string): string => {
    if (!SHARED_SCRIPTS.includes(src)) {
      return tag;
    }

    const script: string = fs.readFileSync(
      path.join(STATIC_FOLDER, src),
      "utf-8",
    );

    return `<script>${script}</script>`;
  });
};
