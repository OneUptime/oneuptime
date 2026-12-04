/*
 * A public dashboard's images - its favicon, its logo and the logo made for
 * its dark theme - each from its own route of the public dashboard API
 * (/dashboard/favicon/:id, /dashboard/logo/:id and
 * /dashboard/dark-theme-logo/:id). Each answers with an ETag, so a browser
 * that has the image gets 304, and with a Cache-Control that lets a cache in
 * front of OneUptime keep it only for a dashboard open to everyone
 * (DashboardAPI.serveDashboardImage).
 *
 * The public app's first two answers, the dashboard's metadata and its view
 * config, used to carry each image's bytes as base64 on every load, the
 * logo in both (#12479): with a 300 KB logo, about 920 KB of JSON before the
 * board was drawn, read from Postgres and encoded again for every visitor.
 * Asked the way the app asks now, they name each image by its file instead
 * (faviconFileId, logoFileId, darkThemeLogoFileId), and the app draws it
 * from its route.
 */
export type PublicDashboardImageRoute = "favicon" | "logo" | "dark-theme-logo";

/*
 * How the app asks /metadata and /view-config to name the images by their
 * files: { "images": "routes" } in the request's body. A request without
 * it, from a tab still running the app from before #12479, is answered as
 * it was: each image's bytes in faviconFile, logoFile and darkThemeLogoFile.
 */
export const PUBLIC_DASHBOARD_IMAGES_FIELD: string = "images";

export const PUBLIC_DASHBOARD_IMAGES_BY_ROUTE: string = "routes";

// Whether a request's body asks for the images by their routes.
export function isPublicDashboardImagesByRouteRequest(body: unknown): boolean {
  return Boolean(
    body &&
      typeof body === "object" &&
      !Array.isArray(body) &&
      (body as Record<string, unknown>)[PUBLIC_DASHBOARD_IMAGES_FIELD] ===
        PUBLIC_DASHBOARD_IMAGES_BY_ROUTE,
  );
}
