/*
 * Inter as the pages ask for it (#12399): split by script, each subset named
 * for its content, at /oneuptime-assets/fonts/inter/<file> on every host.
 * Common/Server/Views/Partials/InterFontFaces.ejs declares them, one
 * @font-face a subset, and InterFontPreload.ejs preloads latin; every page
 * template includes the two. Its Arabic and Persian letters are Vazirmatn's
 * (#12653): one file, named for its content too, at
 * /oneuptime-assets/fonts/vazirmatn/<file>, which ArabicScriptFontFace.ejs
 * declares as a face of Inter. A fixture that renders a page's own template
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
 * interFontFaces() and arabicScriptFontFace(), the CSS for inside its
 * <style>, or serves ARABIC_SCRIPT_FONT_FILE at an address of its own.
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

const ARABIC_SCRIPT_FONT_ROUTE = "/oneuptime-assets/fonts/vazirmatn/";

const ARABIC_SCRIPT_FONT_DIRECTORY = path.resolve(
  __dirname,
  "../../Common/Server/Static/Vendor/fonts/vazirmatn",
);

const ARABIC_SCRIPT_FACE_PARTIAL = path.resolve(
  __dirname,
  "../../Common/Server/Views/Partials/ArabicScriptFontFace.ejs",
);

// Vazirmatn's name, and nothing else.
const ARABIC_SCRIPT_FONT_NAME = /^vazirmatn-arabic\.[0-9a-f]{10}\.woff2$/;

// The one Vazirmatn file, whatever its content names it.
const ARABIC_SCRIPT_FONT_FILE = path.join(
  ARABIC_SCRIPT_FONT_DIRECTORY,
  fs.readdirSync(ARABIC_SCRIPT_FONT_DIRECTORY).find((name) => {
    return ARABIC_SCRIPT_FONT_NAME.test(name);
  }),
);

// A folder the pages name, and the names it may answer.
const FONT_FOLDERS = [
  [INTER_SUBSETS_ROUTE, INTER_SUBSETS_DIRECTORY, SUBSET_NAME],
  [
    ARABIC_SCRIPT_FONT_ROUTE,
    ARABIC_SCRIPT_FONT_DIRECTORY,
    ARABIC_SCRIPT_FONT_NAME,
  ],
];

/*
 * Answers a request for `pathname` when it is under Inter's subsets' address
 * or Vazirmatn's - with the file, or a 404 for a name the folder does not
 * have - and says whether it did.
 */
function serveInterSubset(pathname, response) {
  const folder = FONT_FOLDERS.find(([route]) => {
    return pathname.startsWith(route);
  });

  if (!folder) {
    return false;
  }

  const [route, directory, pattern] = folder;
  const name = pathname.slice(route.length);
  const file = path.join(directory, name);

  if (!pattern.test(name) || !fs.existsSync(file)) {
    response.writeHead(404).end();
    return true;
  }

  response.writeHead(200, { "Content-Type": "font/woff2" });
  fs.createReadStream(file).pipe(response);
  return true;
}

// A partial's CSS, without its EJS comment.
function partialCss(file) {
  return fs.readFileSync(file, "utf8").replace(/^<%#[\s\S]*?-%>\n/, "");
}

// The @font-face rules InterFontFaces.ejs declares.
function interFontFaces() {
  return partialCss(INTER_FACES_PARTIAL);
}

// The @font-face rule ArabicScriptFontFace.ejs declares.
function arabicScriptFontFace() {
  return partialCss(ARABIC_SCRIPT_FACE_PARTIAL);
}

module.exports = {
  ARABIC_SCRIPT_FONT_FILE,
  ARABIC_SCRIPT_FONT_ROUTE,
  INTER_SUBSETS_DIRECTORY,
  INTER_SUBSETS_ROUTE,
  arabicScriptFontFace,
  interFontFaces,
  serveInterSubset,
};
