import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../Utils/Express";

/*
 * AN API ANSWER THAT SAYS NOTHING ABOUT CACHING IS KEPT BY NOTHING (#12732).
 *
 * A signed-in member's API answers - lists, items, counts, errors - carried
 * no Cache-Control at all. Nothing kept one for anyone else: the ingress's
 * /api has no proxy cache, a browser does not reuse an answer without a
 * Last-Modified, and a CDN with its default settings keeps no JSON. But a
 * CDN or proxy set to keep everything in front of an installation (a "Cache
 * Everything" rule) would have kept a member's answer - a cookie-signed
 * request carries no Authorization header for it to stop at - and handed it
 * to the next visitor of the address.
 *
 * So an answer under /api whose headers are written without a Cache-Control
 * is sent as Response.setNoCacheHeaders sends one: no-store, with the
 * HTTP/1.0 Pragma and Expires beside it unless the route set its own. An
 * answer that says what may be kept keeps exactly what it says: a status
 * page's or a public dashboard's answer for everyone, an image, a calendar
 * feed. Its route sets its Cache-Control before its headers are written,
 * or names it in writeHead's own headers, which this reads too.
 */
export const NO_STORE_BY_DEFAULT_HEADERS: ReadonlyArray<[string, string]> = [
  ["Cache-Control", "no-store, no-cache, must-revalidate"],
  ["Pragma", "no-cache"],
  ["Expires", "0"],
];

// Whether writeHead's own headers - an object, or a flat [name, value, ...] list - name a Cache-Control.
const namesCacheControl: (headers: unknown) => boolean = (
  headers: unknown,
): boolean => {
  if (Array.isArray(headers)) {
    return headers.some((entry: unknown, index: number): boolean => {
      const name: unknown = Array.isArray(entry)
        ? entry[0]
        : index % 2 === 0
          ? entry
          : undefined;

      return typeof name === "string" && name.toLowerCase() === "cache-control";
    });
  }

  if (headers && typeof headers === "object") {
    return Object.keys(headers).some((name: string): boolean => {
      return name.toLowerCase() === "cache-control";
    });
  }

  return false;
};

export default class NoStoreByDefault {
  /*
   * Watches the answer's headers: written without a Cache-Control, the
   * no-store ones are added first (see above).
   */
  public static middleware(
    _req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): void {
    const writeHead: ExpressResponse["writeHead"] = res.writeHead;

    res.writeHead = function writeHeadKeptByNothing(
      this: ExpressResponse,
      ...args: Array<unknown>
    ): ExpressResponse {
      const saysWhatMayBeKept: boolean =
        res.hasHeader("Cache-Control") ||
        args.slice(1).some((arg: unknown): boolean => {
          return namesCacheControl(arg);
        });

      if (!saysWhatMayBeKept) {
        for (const [name, value] of NO_STORE_BY_DEFAULT_HEADERS) {
          if (!res.hasHeader(name)) {
            res.setHeader(name, value);
          }
        }
      }

      return (
        writeHead as unknown as (...headArgs: Array<unknown>) => ExpressResponse
      ).apply(this, args);
    } as ExpressResponse["writeHead"];

    next();
  }
}
