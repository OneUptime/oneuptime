import { ExpressResponse, RequestHandler } from "Common/Server/Utils/Express";
import PrecompressedFiles from "Common/Server/Utils/PrecompressedFiles";

/*
 * How a frontend's own files - its build under dist/, its assets under
 * assets/ - are sent (Index.ts, registerFrontendApp).
 *
 * Each script and stylesheet goes as its build compressed it, brotli or
 * gzip, whichever the browser takes (Common/Server/Utils/PrecompressedFiles.ts),
 * rather than compressed again by the ingress for every visitor (#12392).
 * What a browser and a CDN may keep is decided by the file's own name, never
 * by the .br or .gz sent for it: a content-hashed chunk - a production
 * build's entry, Index-<HASH>.js, among them (#12411) - an image or font the
 * build wrote as a file named for its content, dist/assets/<name>-<HASH>.svg
 * (Common/UI/esbuild-config.js, #12421), and a versioned asset for a year;
 * anything else - a development build's Index.js and build.json among them -
 * only after asking again.
 */

export const IMMUTABLE_DIST_CHUNK_PATTERN: RegExp =
  /[\\/]dist[\\/].+-[A-Z0-9]{8,}\.(js|css|png|jpe?g|gif|svg|woff2?|eot|ttf|otf)$/;
export const IMMUTABLE_VERSIONED_ASSET_PATTERN: RegExp =
  /[\\/]assets[\\/](js[\\/]tailwind-[0-9.]+\.js|fonts[\\/].+\.woff2)$/;

export const IMMUTABLE_CACHE_CONTROL: string =
  "public, max-age=31536000, immutable";
export const REVALIDATED_CACHE_CONTROL: string =
  "public, max-age=0, must-revalidate";

export const setFrontendStaticFileHeaders: (
  res: ExpressResponse,
  filePath: string,
) => void = (res: ExpressResponse, filePath: string): void => {
  if (
    IMMUTABLE_DIST_CHUNK_PATTERN.test(filePath) ||
    IMMUTABLE_VERSIONED_ASSET_PATTERN.test(filePath)
  ) {
    res.setHeader("Cache-Control", IMMUTABLE_CACHE_CONTROL);
    return;
  }

  res.setHeader("Cache-Control", REVALIDATED_CACHE_CONTROL);
};

// The files in a frontend's public folder, sent as above.
export const getFrontendStaticFilesHandler: (
  publicPath: string,
) => RequestHandler = (publicPath: string): RequestHandler => {
  return PrecompressedFiles.getStaticFilesHandler({
    root: publicPath,
    setHeaders: setFrontendStaticFileHeaders,
  });
};
