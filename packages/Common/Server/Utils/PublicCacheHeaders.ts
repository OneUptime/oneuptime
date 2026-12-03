import { ExpressResponse } from "./Express";

/*
 * WHAT A RESPONSE THAT ANY CACHE MAY KEEP CARRIES: NOTHING ABOUT WHO ASKED.
 *
 * UserMiddleware sends a signed-in member their permission snapshots on a
 * response whenever their browser's copy is out of date, and the browser
 * keeps what it is sent (Common/UI/Utils/API). The public routes run it too
 * - a status page's settings, overview and lists, a public dashboard's
 * images - and read on OneUptime's own host they carry the member's session
 * cookie. A response that a cache in front of OneUptime keeps (a CDN, the
 * ingress's status page micro-cache) is handed, headers and all, to everyone
 * who asks after them: one member's projects and permissions to every
 * visitor of the page, and into the dashboard of every member who reads the
 * page on that host. So a response any cache may keep is sent without them;
 * the member's browser gets them with their next request of the dashboard.
 */
export default class PublicCacheHeaders {
  // What UserMiddleware sends a signed-in member about themselves.
  public static readonly HEADERS_ABOUT_WHO_ASKED: ReadonlyArray<string> = [
    "global-permissions",
    "global-permissions-hash",
    "project-permissions",
    "project-permissions-hash",
  ];

  /*
   * Whether a cache shared by everyone may keep a response sent with
   * `cacheControl`: unless it says private or no-store, it may - "public",
   * "s-maxage" and a bare "max-age" alike.
   */
  public static isKeptForEveryone(cacheControl: string): boolean {
    return !cacheControl.split(",").some((directive: string): boolean => {
      const name: string = (directive.split("=")[0] || "").trim().toLowerCase();

      return name === "private" || name === "no-store";
    });
  }

  /*
   * Sends `res` with `cacheControl`, and without the no-cache headers an
   * earlier middleware set: a body that says both "max-age" and "no-cache"
   * is asked for again every time. One that any cache may keep is sent
   * without anything about who asked, too.
   */
  public static setCacheControl(
    res: ExpressResponse,
    cacheControl: string,
  ): void {
    if (typeof res.removeHeader === "function") {
      res.removeHeader("Pragma");
      res.removeHeader("Expires");

      if (PublicCacheHeaders.isKeptForEveryone(cacheControl)) {
        for (const header of PublicCacheHeaders.HEADERS_ABOUT_WHO_ASKED) {
          res.removeHeader(header);
        }
      }
    }

    res.setHeader("Cache-Control", cacheControl);
  }
}
