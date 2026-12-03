/*
 * Inter as the pages ask for it (#12399): split by script, each subset named
 * for its content, at /oneuptime-assets/fonts/inter/<file> on every host.
 * Common/Server/Views/Partials/InterFontFaces.ejs declares them, one
 * @font-face a subset, and InterFontPreload.ejs preloads latin; every page
 * template includes the two. A fixture that renders a page's own template
 * serves the files here, the ones the App serves, so the page draws in Inter
 * as it does in production:
 *
 *   const { serveInterSubset } = require("../../SuiteHelpers/InterSubsets.js");
 *
 *   if (serveInterSubset(url.pathname, response)) {
 *     return;
 *   }
 *
 * A fixture that writes its own page takes the same faces from
 * interFontFaces(), the CSS for inside its <style>.
 *
 * CommonJS that needs nothing but Node's own modules.
 */
const fs = require("fs");
const path = require("path");

const INTER_SUBSETS_ROUTE = "/oneuptime-assets/fonts/inter/";

const INTER_SUBSETS_DIRECTORY = path.resolve(
  __dirname,
  "../../Common/Server/Static/Vendor/fonts/inter",
);

const INTER_FACES_PARTIAL = path.resolve(
  __dirname,
  "../../Common/Server/Views/Partials/InterFontFaces.ejs",
);

// A subset's name, and nothing else: no other file, no other folder.
const SUBSET_NAME = /^inter-[a-z-]+\.[0-9a-f]{10}\.woff2$/;

/*
 * Answers a request for `pathname` when it is under the subsets' address -
 * with the file, or a 404 for a name the folder does not have - and says
 * whether it did.
 */
function serveInterSubset(pathname, response) {
  if (!pathname.startsWith(INTER_SUBSETS_ROUTE)) {
    return false;
  }

  const name = pathname.slice(INTER_SUBSETS_ROUTE.length);
  const file = path.join(INTER_SUBSETS_DIRECTORY, name);

  if (!SUBSET_NAME.test(name) || !fs.existsSync(file)) {
    response.writeHead(404).end();
    return true;
  }

  response.writeHead(200, { "Content-Type": "font/woff2" });
  fs.createReadStream(file).pipe(response);
  return true;
}

// The @font-face rules InterFontFaces.ejs declares, without its EJS comment.
function interFontFaces() {
  return fs
    .readFileSync(INTER_FACES_PARTIAL, "utf8")
    .replace(/^<%#[\s\S]*?-%>\n/, "");
}

module.exports = {
  INTER_SUBSETS_DIRECTORY,
  INTER_SUBSETS_ROUTE,
  interFontFaces,
  serveInterSubset,
};
