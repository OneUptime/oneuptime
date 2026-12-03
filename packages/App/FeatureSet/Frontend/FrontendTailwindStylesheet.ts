import fs from "fs";
import path from "path";

/*
 * A frontend's Tailwind stylesheet (#12407): the one file its build wrote
 * beside its bundle (Common/UI/esbuild-tailwind.js), which its index.ejs
 * links in <head> in place of Tailwind's Play CDN runtime.
 *
 * The file is named for its content in the shape of esbuild's own chunks,
 * tailwind-<12 upper-case hex digits>.css, so the static files this server
 * sends from the frontend's public directory cache it for a year as they do
 * every chunk (IMMUTABLE_DIST_CHUNK_PATTERN, Frontend/Index.ts), Nginx does
 * the same, and a page that names one a deploy removed gets a 404 - and
 * loads the runtime instead (Common/Server/Views/Partials/
 * TailwindStylesheet.ejs).
 *
 * Where nothing was built - a frontend's directory without the file, or
 * with two, which no build leaves - its pages load the runtime as they
 * always did.
 */
export const TAILWIND_STYLESHEET_FILE_PATTERN: RegExp =
  /^tailwind-[0-9A-F]{12}\.css$/;

export interface FrontendTailwindStylesheet {
  // tailwind-<HASH>.css
  fileName: string;
  filePath: string;
  // The address the frontend's pages link: its route prefix, /dist/, the file.
  href: string;
}

export const findFrontendTailwindStylesheet: (data: {
  distDirectory: string;
  hrefPrefix: string;
}) => FrontendTailwindStylesheet | null = (data: {
  distDirectory: string;
  hrefPrefix: string;
}): FrontendTailwindStylesheet | null => {
  let names: Array<string>;

  try {
    names = fs.readdirSync(data.distDirectory);
  } catch {
    return null;
  }

  const builds: Array<string> = names.filter((name: string): boolean => {
    return TAILWIND_STYLESHEET_FILE_PATTERN.test(name);
  });

  if (builds.length !== 1) {
    return null;
  }

  const fileName: string = builds[0]!;

  return {
    fileName: fileName,
    filePath: path.join(data.distDirectory, fileName),
    href: `${data.hrefPrefix}${fileName}`,
  };
};

// How long a frontend without a stylesheet goes before its directory is read again.
export const TAILWIND_STYLESHEET_RETRY_MS: number = 10 * 1000;

export type FrontendTailwindStylesheetLocator =
  () => FrontendTailwindStylesheet | null;

/*
 * A frontend's stylesheet as its pages are rendered: found once, and kept
 * while its file is there. Development rebuilds it on every save (watch
 * mode writes a new file and takes the old one away), and a frontend built
 * after the server started gets one, so a stylesheet that is gone, or not
 * found, is looked for again - at most every TAILWIND_STYLESHEET_RETRY_MS
 * while there is none.
 */
export const createFrontendTailwindStylesheetLocator: (data: {
  distDirectory: string;
  hrefPrefix: string;
  now?: () => number;
}) => FrontendTailwindStylesheetLocator = (data: {
  distDirectory: string;
  hrefPrefix: string;
  now?: () => number;
}): FrontendTailwindStylesheetLocator => {
  const now: () => number = data.now || Date.now;
  let found: FrontendTailwindStylesheet | null = null;
  let lookedAt: number | null = null;

  return (): FrontendTailwindStylesheet | null => {
    if (found && fs.existsSync(found.filePath)) {
      return found;
    }

    if (
      !found &&
      lookedAt !== null &&
      now() - lookedAt < TAILWIND_STYLESHEET_RETRY_MS
    ) {
      return null;
    }

    lookedAt = now();
    found = findFrontendTailwindStylesheet({
      distDirectory: data.distDirectory,
      hrefPrefix: data.hrefPrefix,
    });

    return found;
  };
};
