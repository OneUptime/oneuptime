import NormalizedSecurityEvent from "../../../../Types/SecurityEvent/NormalizedSecurityEvent";
import { ArrivalPlace } from "../ArrivalPaging";

// What one read of a window - one page of it, for the kinds that page - found.
export interface TelemetryWindowRead {
  events: Array<NormalizedSecurityEvent>;
  // Every row the database returned for it.
  recordsRead: number;
  // The rows of the paged read alone. 0 for a kind that reads a window whole.
  pageRows: number;
  // A page came back full: the window has more to read after it.
  hasMore: boolean;
  /*
   * The place of a full page's last row: the next page starts after it
   * (#12358). null when the window has no more to read, and for a kind
   * that reads a window whole.
   */
  last: ArrivalPlace | null;
}

/*
 * Which page of a window to read: the one after `after`, the last row the
 * page before read - none for a window's first page.
 */
export interface TelemetryPageRequest {
  after?: ArrivalPlace | null | undefined;
  /*
   * Rows of the window to pass over first. Only where a scan from before
   * #12358 stopped part way through a window, which kept how many rows it
   * had read and not the last of them: its window's first page, once. 0
   * otherwise.
   */
  offset: number;
  pageSize: number;
}
