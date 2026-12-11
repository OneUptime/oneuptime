/*
 * typeorm in a browser build: TypeOrmInBrowser.ts (#13475).
 *
 * Every model declares its table with typeorm's decorators, and every
 * frontend draws models, so every page of every frontend loaded typeorm's
 * whole browser build before it could draw, and the packages it brings -
 * about 38 KiB of brotli of each first load, none of which a browser ran
 * (packages/Common/Scripts/first-load-budgets.js). A browser build answers
 * an import of "typeorm" with TypeOrmInBrowser.ts instead: the decorators
 * the models use, recording nothing, and the few names more that the code
 * a browser runs takes from typeorm, which does there what typeorm's
 * browser build did (it says what, and why). Node.js - the server, and
 * every test - loads typeorm itself: this is a plugin of the frontends'
 * builds alone (esbuild-config.js).
 *
 * Every import of "typeorm" is answered so, whichever code makes it:
 * Common's models, a frontend's own code or ee/'s. An import of a module
 * inside typeorm ("typeorm/find-options/FindOperator") that the build has
 * to load fails it, saying why: it would bring that part of typeorm back
 * into the page. One that imports a type alone never reaches the build, as
 * TypeScript's imports of types are left out of the code.
 */
const path = require("path");

// The module a browser build loads for "typeorm".
const TYPEORM_IN_BROWSER = path.join(__dirname, "TypeOrmInBrowser.ts");

// The import the module stands in for, and an import of a module inside typeorm.
const TYPEORM_IMPORT = /^typeorm$/;
const TYPEORM_SUBPATH_IMPORT = /^typeorm\//;

// Why the build refuses an import of a module inside typeorm.
function describeSubpathImport(specifier) {
  return `"${specifier}" is a module of typeorm's, which a browser build does not load: it loads Common/UI/TypeOrmInBrowser.ts for "typeorm" (Common/UI/esbuild-typeorm.js, #13475). Import a type alone with "import type", import a decorator from "typeorm", or keep the code that needs more of typeorm out of what a page loads.`;
}

function createTypeormInBrowserPlugin() {
  return {
    name: "oneuptime-typeorm-in-browser",
    setup(build) {
      build.onResolve({ filter: TYPEORM_IMPORT }, () => {
        return { path: TYPEORM_IN_BROWSER };
      });

      build.onResolve({ filter: TYPEORM_SUBPATH_IMPORT }, (args) => {
        return { errors: [{ text: describeSubpathImport(args.path) }] };
      });
    },
  };
}

module.exports = {
  TYPEORM_IN_BROWSER,
  createTypeormInBrowserPlugin,
  describeSubpathImport,
};
