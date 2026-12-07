/*
 * The overview's timeline rows: `monitorStatusTimelines`, every status
 * change of the page's monitors over its uptime history, newest first, at
 * most 10,000 for the whole page (LIMIT_MAX).
 *
 * The status page draws nothing from them. Its bars and uptime figures are
 * the server's day buckets (uptimeDailyAggregate and
 * monitorGroupUptimeDailyAggregate), with a bucket for every day of every
 * monitor and monitor group it draws; a resource's status is its monitor's
 * current status, or its monitor group's (monitorGroupCurrentStatuses).
 * Yet on a page with flapping monitors the rows were most of the overview:
 * about half a kilobyte of JSON each, read from Postgres on every build of
 * the overview, sent on every view and every refresh, and turned into
 * models in the browser each time (issue #12393).
 *
 * They are documented, so they stay in the overview for every reader that
 * does not say otherwise. The status page says otherwise: it asks with
 * `?monitorStatusTimelines=false`, and a POST may send
 * `{"monitorStatusTimelines": false}`. The overview every visitor shares is
 * built without them; they are read only when a reader asks for them, once
 * per overview (StatusPageOverviewCache).
 */
export default class StatusPageOverviewTimelines {
  // The query parameter, and the key of a POST's body, that leaves them out.
  public static readonly PARAMETER: string = "monitorStatusTimelines";

  // Its value that leaves them out, as the status page sends it.
  public static readonly LEAVE_OUT: string = "false";

  /*
   * Whether a request asks for the rows. Every request does, as every
   * request did before they could be left out, but one that says false:
   * the string "false" (a query parameter, in any case) or false (a JSON
   * body). Anything else - nothing, "true", a list - asks for them.
   */
  public static areAskedFor(value: unknown): boolean {
    if (value === false) {
      return false;
    }

    if (typeof value === "string") {
      return value.trim().toLowerCase() !== this.LEAVE_OUT;
    }

    return true;
  }
}
