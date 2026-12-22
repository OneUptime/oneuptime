import { PUBLIC_DASHBOARD_API_URL } from "./Config";
import URL from "Common/Types/API/URL";
import { PublicDashboardImageRoute } from "Common/Types/Dashboard/PublicDashboardImages";

/*
 * Where one of a dashboard's images is read from (#12479): its own route of
 * the public dashboard API, on this page's own host - a custom domain's too -
 * so the visitor's unlock cookie or sign-in session goes with it. The
 * file's id goes with it as well: a new upload is a new file, at an address
 * no browser has kept, so it shows on the dashboard's next load rather than
 * once the old image's few minutes in the browser are over. Every part of
 * the page asks for an image at the same address, so the browser fetches
 * each once.
 *
 * Null for an image the dashboard does not have: the answer names no file.
 */
export const getDashboardImageUrl: (data: {
  route: PublicDashboardImageRoute;
  dashboardId: string;
  fileId: unknown;
}) => string | null = (data: {
  route: PublicDashboardImageRoute;
  dashboardId: string;
  fileId: unknown;
}): string | null => {
  const fileId: string =
    typeof data.fileId === "string" ? data.fileId.trim() : "";

  if (!fileId || !data.dashboardId) {
    return null;
  }

  return URL.fromString(PUBLIC_DASHBOARD_API_URL.toString())
    .addRoute(`/${data.route}/${data.dashboardId}`)
    .addQueryParam("v", fileId, true)
    .toString();
};
