import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import ObjectID from "../../../Types/ObjectID";
/*
 * The count joins the connection the app opened (LiveConnection, through
 * UseLiveRefresh), so a page that draws a side menu and opens none - a
 * status page - does not load Realtime and socket.io with it.
 */
import useLiveRefresh from "../../Utils/UseLiveRefresh";

/*
 * A SIDE-MENU COUNT THAT KEEPS ITSELF CURRENT.
 *
 * The list beside a side menu keeps itself current (UseLiveRows), and so do
 * the header's counts: the server announces every record of a table such as
 * Alert or Incident that is created, changed or deleted, and both read again.
 * The count beside "Active Alerts" did not hear those announcements. A
 * teammate resolving an alert, a monitor raising one, an episode closing on
 * its own, the alerts a bulk action deleted - the list followed, and the
 * count beside it kept saying "4" until the page was reloaded (#6856).
 *
 * It hears them now, for the project it is drawn in, and counts again:
 *
 *   - at once for the first change, then at most once every
 *     LIVE_ROWS_MIN_INTERVAL_IN_MS however many follow (CoalescedRefresh) -
 *     the pace of the list and the header. A bulk action that resolves
 *     thousands of alerts announces every one, and must not turn into
 *     thousands of count requests; the last change is always counted;
 *   - not while the tab is hidden: it counts once when the tab is looked
 *     at again, if anything changed meanwhile;
 *   - only on the live connection the app keeps open (the Dashboard opens it
 *     as it starts, before anything is drawn). A page drawn without one - a
 *     preview, an offline check - opens none on a count's account, and does
 *     not even load one: the count asks LiveConnection, so a status page's
 *     subscribe menu does not download socket.io to draw its side menu.
 *
 * A table the server announces nothing for (a model without
 * enableRealtimeEventsOn, such as StatusPage) is not heard: its count
 * follows what the page asks (SideMenuCountRefresh).
 */

export interface UseLiveCountOptions {
  // The table the count counts. None, nothing is heard.
  modelType: { new (): BaseModel } | undefined;
  // False hears nothing: there is no question to count yet.
  isEnabled: boolean;
  /*
   * The project whose changes are heard; none, nothing is heard. Asked only
   * when the count can be heard - a kind the server announces, on the app's
   * live connection - and on every render then, so a count drawn for
   * another project listens to that one.
   */
  getTenantId: () => ObjectID | null | undefined;
  // Counts again, keeping the count on show while it does.
  recount: () => Promise<void>;
  /*
   * How close together two counts may come: LIVE_ROWS_MIN_INTERVAL_IN_MS,
   * unless the menu asks for a calmer pace for a table that changes all the
   * time in an outage, as the Monitors menu does (#12671).
   */
  minIntervalInMs?: number | undefined;
}

// No kind: nothing is heard. One list, so a count without one is no new list.
const NO_MODEL_TYPES: ReadonlyArray<{ new (): BaseModel }> = [];

/*
 * The count hears its one kind the way any part of a page hears what it
 * shows (UseLiveRefresh): one coalesced recount for every change, nothing
 * while the tab is hidden, nothing without the app's live connection.
 */
const useLiveCount: (options: UseLiveCountOptions) => void = (
  options: UseLiveCountOptions,
): void => {
  useLiveRefresh({
    modelTypes: options.modelType ? [options.modelType] : NO_MODEL_TYPES,
    isEnabled: options.isEnabled,
    getTenantId: options.getTenantId,
    refresh: options.recount,
    minIntervalInMs: options.minIntervalInMs,
  });
};

export default useLiveCount;
