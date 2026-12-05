import { StaticPath } from "./Config";
import { ExpressRequest, ExpressResponse } from "Common/Server/Utils/Express";
import crypto from "crypto";
import fs from "fs";
import path from "path";

/*
 * THE DOCS' OWN FILES, AT ADDRESSES THAT NAME THEIR CONTENT (#12398).
 *
 * Every docs page loads the stylesheet, two fonts and two logos from
 * /docs/static. They were served with serve-static's default, `public,
 * max-age=0`, so a reader's browser asked the App about each of them again
 * on every page it opened: a conditional request each, answered 304, but a
 * round trip before the stylesheet could be used, on the pods that answer
 * the API.
 *
 * The pages now link each by an address that names its content: its path
 * and `?v=`, the first twelve hex digits of the SHA-256 of its bytes. A
 * request that names a file's current content is answered with a year's
 * immutable Cache-Control; a build that changes a file changes its
 * address, so no browser or CDN keeps a stale copy. A request without the
 * version, or with one that is no longer the file's content - a page the
 * build before rendered, during a rolling deploy - is answered as before,
 * kept by nothing without asking.
 *
 * The pictures (images/: the screenshots, 27.5 MB, and the pages' other
 * images) keep their addresses: the Markdown the docs hand out
 * (/docs/as-markdown, llms-full.txt) names them, and a picture changes
 * with a release at most. A browser or CDN keeps one a day, then asks.
 *
 * The installers (scripts/) are never versioned, and keep their short
 * life: an install command names them, and must get the current one.
 */

// Where the docs' own files are served.
export const DOCS_STATIC_URL: string = "/docs/static";

// The query parameter that names a file's content.
export const DOCS_STATIC_VERSION_PARAMETER: string = "v";

// A file whose address names its content: kept a year, never asked about.
export const DOCS_STATIC_IMMUTABLE_CACHE_CONTROL: string =
  "public, max-age=31536000, immutable";

// A picture at its plain address: kept a day, then asked about.
export const DOCS_STATIC_PICTURE_CACHE_CONTROL: string =
  "public, max-age=86400";

/*
 * The folders whose files the pages link by their content: the page's
 * scripts among them (js/, #12600).
 */
const VERSIONED_FOLDERS: ReadonlyArray<string> = [
  "css",
  "fonts",
  "images",
  "js",
];

// The folder of pictures kept a day at their plain address.
const PICTURE_FOLDER: string = "images";

const VERSION_LENGTH: number = 12;

interface KnownVersion {
  size: number;
  mtimeMs: number;
  version: string;
}

/*
 * Each file's version, recomputed when its size or modification time
 * changes, so `npm run dev` picks up an edit (as the marketing site's
 * versionedStaticPath does, packages/Home/Utils/StaticAssets.ts).
 */
const versions: Map<string, KnownVersion> = new Map<string, KnownVersion>();

// A file under the root, or null for a path that leaves it.
const resolveInside: (root: string, relativePath: string) => string | null = (
  root: string,
  relativePath: string,
): string | null => {
  const resolvedRoot: string = path.resolve(root);
  const filePath: string = path.resolve(
    resolvedRoot,
    `.${path.sep}${relativePath.replace(/^[/\\]+/, "")}`,
  );

  return filePath.startsWith(`${resolvedRoot}${path.sep}`) ? filePath : null;
};

// The file's version, or null when it cannot be read.
const versionOfFile: (filePath: string) => string | null = (
  filePath: string,
): string | null => {
  try {
    const stat: fs.Stats = fs.statSync(filePath);

    if (!stat.isFile()) {
      return null;
    }

    const known: KnownVersion | undefined = versions.get(filePath);

    if (known && known.size === stat.size && known.mtimeMs === stat.mtimeMs) {
      return known.version;
    }

    const version: string = crypto
      .createHash("sha256")
      .update(fs.readFileSync(filePath))
      .digest("hex")
      .slice(0, VERSION_LENGTH);

    versions.set(filePath, {
      size: stat.size,
      mtimeMs: stat.mtimeMs,
      version: version,
    });

    return version;
  } catch {
    return null;
  }
};

// Whether a path under the root is in a folder whose files are versioned.
const folderOf: (root: string, filePath: string) => string = (
  root: string,
  filePath: string,
): string => {
  return path.relative(path.resolve(root), filePath).split(path.sep)[0] || "";
};

/*
 * The address a page links one of the docs' files by, from its path under
 * Static/ ("/css/style.css"): with its version where it is in a versioned
 * folder and can be read, and its plain address otherwise - a page is
 * never worth failing to render.
 */
export const docsStaticUrl: (
  assetPath: string,
  staticRoot?: string,
) => string = (assetPath: string, staticRoot: string = StaticPath): string => {
  const plain: string = `${DOCS_STATIC_URL}/${assetPath.replace(/^\/+/, "")}`;
  const filePath: string | null = resolveInside(staticRoot, assetPath);

  if (
    !filePath ||
    !VERSIONED_FOLDERS.includes(folderOf(staticRoot, filePath))
  ) {
    return plain;
  }

  const version: string | null = versionOfFile(filePath);

  return version
    ? `${plain}?${DOCS_STATIC_VERSION_PARAMETER}=${version}`
    : plain;
};

/*
 * The Cache-Control a request for one of the docs' files is answered
 * with: a year where it names the file's current content, a day for a
 * picture at its plain address, and null - serve-static's own, `public,
 * max-age=0` - for anything else.
 */
export const getDocsStaticCacheControl: (data: {
  filePath: string;
  version: unknown;
  staticRoot?: string | undefined;
}) => string | null = (data: {
  filePath: string;
  version: unknown;
  staticRoot?: string | undefined;
}): string | null => {
  const staticRoot: string = data.staticRoot || StaticPath;
  const filePath: string = path.resolve(data.filePath);

  if (!filePath.startsWith(`${path.resolve(staticRoot)}${path.sep}`)) {
    return null;
  }

  const folder: string = folderOf(staticRoot, filePath);

  if (!VERSIONED_FOLDERS.includes(folder)) {
    return null;
  }

  if (
    typeof data.version === "string" &&
    data.version.length === VERSION_LENGTH &&
    data.version === versionOfFile(filePath)
  ) {
    return DOCS_STATIC_IMMUTABLE_CACHE_CONTROL;
  }

  return folder === PICTURE_FOLDER ? DOCS_STATIC_PICTURE_CACHE_CONTROL : null;
};

/*
 * serve-static's setHeaders for /docs/static. It runs before serve-static
 * writes its own Cache-Control, which it then leaves alone.
 *
 * The installers are sent as text: Windows PowerShell's Invoke-RestMethod
 * hands a .ps1 back as a string only when it is sent as text, which the
 * one-line Windows install command relies on.
 */
// serve-static's own, for a file it has no maxAge for.
export const DOCS_STATIC_DEFAULT_CACHE_CONTROL: string = "public, max-age=0";

export const setDocsStaticHeaders: (
  res: ExpressResponse,
  filePath: string,
) => void = (res: ExpressResponse, filePath: string): void => {
  if (filePath.endsWith(".ps1") || filePath.endsWith(".sh")) {
    res.setHeader("Content-Type", "text/plain; charset=utf-8");
  }

  // Express hands serve-static its own response, which knows its request.
  const request: ExpressRequest | undefined = (
    res as ExpressResponse & { req?: ExpressRequest | undefined }
  ).req;

  const cacheControl: string | null = getDocsStaticCacheControl({
    filePath: filePath,
    version: request ? request.query[DOCS_STATIC_VERSION_PARAMETER] : undefined,
  });

  /*
   * The rest as serve-static has always sent them, said here too for a file
   * sent as the image compressed it, which serve-static does not send.
   */
  res.setHeader(
    "Cache-Control",
    cacheControl || DOCS_STATIC_DEFAULT_CACHE_CONTROL,
  );
};
