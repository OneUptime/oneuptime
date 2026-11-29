/*
 * THE LINK THAT OPENS A CONNECTION'S EDIT CONNECTION (#11316).
 *
 * An API token's expiry notice sends people to the connection's page with
 * this query, and the page opens its Edit Connection dialog as it loads, for
 * one who may edit the connection: the new token is typed in at once,
 * rather than looked for. Shared, so the server writes the link the page
 * reads.
 */
export const XCP_NG_EDIT_CONNECTION_QUERY_NAME: string = "edit";
export const XCP_NG_EDIT_CONNECTION_QUERY_VALUE: string = "connection";

// Whether a page's query asks for Edit Connection: "?edit=connection".
export function isEditConnectionAsked(
  queryValue: string | null | undefined,
): boolean {
  return (
    (queryValue || "").trim().toLowerCase() ===
    XCP_NG_EDIT_CONNECTION_QUERY_VALUE
  );
}
