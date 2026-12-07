import { STATUS_PAGE_API_URL } from "./Config";
import URL from "Common/Types/API/URL";

/*
 * A status page's images - its logo, the logo made for its dark theme and
 * its cover image - are each read from their own route of the status page
 * API (StatusPageAPI.serveStatusPageImage). The browser keeps each one with
 * its ETag and gets 304 once it has it, and a cache in front of OneUptime
 * keeps it only for a page that is for everyone. The page's settings
 * (/master-page) name each image's file and never carry its bytes: they
 * used to, as arrays of numbers several times the image's size, sent again
 * on every view (#12390).
 */
export type StatusPageImageRoute = "logo" | "dark-theme-logo" | "cover-image";

/*
 * Where one of a page's images is read from. The file's id goes with it, so
 * a new upload - a new file - is an address no browser has kept, and shows
 * on the page's next view, as it did when the settings carried the bytes,
 * rather than once the old image's few minutes in the browser are over.
 * Every part of the page asks for an image at the same address, so the
 * browser fetches each once.
 */
export const getStatusPageImageUrl: (data: {
  route: StatusPageImageRoute;
  statusPageId: string;
  fileId?: string | null | undefined;
}) => string = (data: {
  route: StatusPageImageRoute;
  statusPageId: string;
  fileId?: string | null | undefined;
}): string => {
  const url: URL = URL.fromString(STATUS_PAGE_API_URL.toString()).addRoute(
    `/${data.route}/${data.statusPageId}`,
  );

  const fileId: string = (data.fileId || "").trim();

  if (fileId) {
    url.addQueryParam("v", fileId, true);
  }

  return url.toString();
};
