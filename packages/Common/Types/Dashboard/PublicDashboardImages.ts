/*
 * A public dashboard's images - its favicon, its logo and the logo made for
 * its dark theme - each from its own route of the public dashboard API
 * (/dashboard/favicon/:id, /dashboard/logo/:id and
 * /dashboard/dark-theme-logo/:id). Each answers with an ETag, so a browser
 * that has the image gets 304, and with a Cache-Control that lets a cache in
 * front of OneUptime keep it only for a dashboard open to everyone.
 *
 * The app's first two answers, the dashboard's metadata and its view config,
 * name each image by its file (faviconFileId, logoFileId,
 * darkThemeLogoFileId), and the app draws it from its route.
 */
export type PublicDashboardImageRoute = "favicon" | "logo" | "dark-theme-logo";

/*
 * { "images": "routes" } in the body of a request for /metadata and
 * /view-config. The server no longer reads it. One from before may still
 * answer while OneUptime is updated, and sends the bytes of each image in
 * both answers to a request without it (#12479), so the app goes on asking
 * for one more release.
 */
export const PUBLIC_DASHBOARD_IMAGES_FIELD: string = "images";

export const PUBLIC_DASHBOARD_IMAGES_BY_ROUTE: string = "routes";
