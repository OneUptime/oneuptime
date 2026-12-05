import crypto from "crypto";
import fs from "fs";
import path from "path";
import { StaticPath } from "./Config";

/*
 * Content-versioned URLs for files under Static/.
 *
 * Static files are served with "Cache-Control: public, max-age=31536000,
 * immutable" (see Routes.ts), so a file whose content changes under the same
 * URL stays stale in browsers and CDNs for a year. Appending a hash of the
 * content gives every revision its own URL. The hash is recomputed when the
 * file's size or modification time changes, so development picks up edits.
 */

interface CachedVersion {
  mtimeMs: number;
  size: number;
  version: string;
}

const versions: Map<string, CachedVersion> = new Map<string, CachedVersion>();

// A file's version: the first twelve hex digits of the SHA-256 of its bytes.
const versionOfFile: (filePath: string) => string = (
  filePath: string,
): string => {
  const stat: fs.Stats = fs.statSync(filePath);
  const cached: CachedVersion | undefined = versions.get(filePath);

  if (cached && cached.mtimeMs === stat.mtimeMs && cached.size === stat.size) {
    return cached.version;
  }

  const version: string = crypto
    .createHash("sha256")
    .update(fs.readFileSync(filePath))
    .digest("hex")
    .slice(0, 12);

  versions.set(filePath, { mtimeMs: stat.mtimeMs, size: stat.size, version });
  return version;
};

export const versionedStaticPath: (
  assetPath: string,
  staticRoot?: string,
) => string = (assetPath: string, staticRoot: string = StaticPath): string => {
  const root: string = path.resolve(staticRoot);
  const filePath: string = path.resolve(root, `.${assetPath}`);

  if (!filePath.startsWith(`${root}${path.sep}`)) {
    return assetPath;
  }

  try {
    return `${assetPath}?v=${versionOfFile(filePath)}`;
  } catch {
    // A missing file still gets its plain URL; the page should not fail to render.
    return assetPath;
  }
};

// How long a browser or CDN keeps one of the site's files (Routes.ts).
export const STATIC_FILE_CACHE_CONTROL: string =
  "public,max-age=31536000,immutable";

// An address that names content the file no longer has: kept by nothing without asking.
export const STALE_STATIC_FILE_CACHE_CONTROL: string = "public, max-age=0";

/*
 * The Cache-Control a request for one of the site's files is answered with:
 * a year, as always, unless its ?v= names content the file no longer has.
 * Around a release, a page rendered by the release before can ask for a
 * script at its earlier version's address and get this release's, and a
 * page rendered by the new release can reach a pod the rollout has not
 * replaced yet and get the earlier one at the new address. Kept a year,
 * either would be the script at that address for every page that names it
 * (#12711). An address without ?v= is answered as before.
 */
export const getStaticCacheControl: (data: {
  filePath: string;
  version: unknown;
}) => string = (data: { filePath: string; version: unknown }): string => {
  if (data.version === undefined) {
    return STATIC_FILE_CACHE_CONTROL;
  }

  try {
    return typeof data.version === "string" &&
      data.version === versionOfFile(data.filePath)
      ? STATIC_FILE_CACHE_CONTROL
      : STALE_STATIC_FILE_CACHE_CONTROL;
  } catch {
    return STALE_STATIC_FILE_CACHE_CONTROL;
  }
};

export interface BookPageAssets {
  css: string;
  coreJs: string;
  readerJs: string;
  pageJs: string;
}

export const getBookPageAssets: (staticRoot?: string) => BookPageAssets = (
  staticRoot: string = StaticPath,
): BookPageAssets => {
  return {
    css: versionedStaticPath("/css/books.css", staticRoot),
    coreJs: versionedStaticPath("/js/book-reader-core.js", staticRoot),
    readerJs: versionedStaticPath("/js/book-reader.js", staticRoot),
    pageJs: versionedStaticPath("/js/books.js", staticRoot),
  };
};
