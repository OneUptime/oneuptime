import fs from "fs";
import path from "path";

/*
 * A frontend's entry script (#12411): the module its index.ejs loads, which
 * imports every chunk the frontend's first page draws with. The server that
 * renders the page names it, as entryScriptSrc: the App
 * (App/FeatureSet/Frontend/Index.ts) and a frontend's standalone server
 * (StartServer.ts).
 *
 * A production build names it for its content, as esbuild names every
 * chunk - Index-<HASH>.js - and says so in the build.json it writes beside
 * it last (Common/UI/esbuild-config.js). The App sends such a file to be
 * kept for a year, as it does every chunk (IMMUTABLE_DIST_CHUNK_PATTERN,
 * App/FeatureSet/Frontend/FrontendStaticFiles.ts), and Nginx does the same,
 * so a page loads its entry from the browser's cache until a deploy names
 * another. The page itself is never kept: it always names the entry the
 * server has.
 *
 * A development build keeps Index.js, and its build.json names that or,
 * from watch(), which rewrites it on every save, nothing. There, and where
 * there is no build.json, the page loads Index.js, which a browser asks for
 * again on every load, as every page did before.
 */

export const UNHASHED_ENTRY_SCRIPT_FILE_NAME: string = "Index.js";

// Index.js, or Index-<HASH>.js in esbuild's hash alphabet: nothing else is named.
export const ENTRY_SCRIPT_FILE_PATTERN: RegExp =
  /^Index(?:-[A-Z0-9]{8,})?\.js$/;

// Where a build says which build it is, and which file its entry is.
export const BUILD_MANIFEST_FILE_NAME: string = "build.json";

/*
 * The entry a build.json names, or Index.js where it names none, or none that
 * is the name of an entry (ENTRY_SCRIPT_FILE_PATTERN), or is not there or
 * not JSON.
 */
export const readFrontendEntryScriptFileName: (
  manifestPath: string,
) => string = (manifestPath: string): string => {
  try {
    const manifest: unknown = JSON.parse(fs.readFileSync(manifestPath, "utf8"));
    const entry: unknown =
      manifest && typeof manifest === "object"
        ? (manifest as Record<string, unknown>)["entry"]
        : undefined;

    if (typeof entry === "string" && ENTRY_SCRIPT_FILE_PATTERN.test(entry)) {
      return entry;
    }
  } catch {
    // No build.json, or none a build finished writing.
  }

  return UNHASHED_ENTRY_SCRIPT_FILE_NAME;
};

// The address a frontend's pages load their entry from, as they are rendered.
export type FrontendEntryScriptLocator = () => string;

/*
 * A frontend's entry as its pages are rendered: read from its build.json,
 * and read again only when a build has written that file since - a
 * development build's watch() at its start, or a frontend built after the
 * server started. Each page costs one look at the file's size and time.
 */
export const createFrontendEntryScriptLocator: (data: {
  distDirectory: string;
  srcPrefix: string;
}) => FrontendEntryScriptLocator = (data: {
  distDirectory: string;
  srcPrefix: string;
}): FrontendEntryScriptLocator => {
  const manifestPath: string = path.join(
    data.distDirectory,
    BUILD_MANIFEST_FILE_NAME,
  );
  // The build.json the address was read from: its time and size, "" for none.
  let readFrom: string | null = null;
  let src: string = `${data.srcPrefix}${UNHASHED_ENTRY_SCRIPT_FILE_NAME}`;

  return (): string => {
    const stats: fs.Stats | undefined = fs.statSync(manifestPath, {
      throwIfNoEntry: false,
    });
    const written: string = stats ? `${stats.mtimeMs}:${stats.size}` : "";

    if (written !== readFrom) {
      readFrom = written;
      src = `${data.srcPrefix}${
        stats
          ? readFrontendEntryScriptFileName(manifestPath)
          : UNHASHED_ENTRY_SCRIPT_FILE_NAME
      }`;
    }

    return src;
  };
};
