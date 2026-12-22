/*
 * The URL namespaces of the lists other pages link into with filters set.
 *
 * A list keeps its chips in its address under its own key
 * (TableFilterUrlState: "<key>-facets"), and a link that opens it filtered
 * - Home's numbers and View all, filtered by owner - writes that very
 * parameter. The key is the list's and the link's in one place, so renaming
 * one can never leave the other opening the list unfiltered.
 *
 * Plain strings, importable from a page without pulling the tables in.
 */

// Incidents: Active Incidents and every incident list without a key of its own.
export const INCIDENTS_LIST_URL_STATE_KEY: string = "incidents-table";

// Alerts: Active Alerts and every alert list without a key of its own.
export const ALERTS_LIST_URL_STATE_KEY: string = "alerts-table";

// Monitors: Not Operational and every monitor list without a key of its own.
export const MONITORS_LIST_URL_STATE_KEY: string = "monitors-table";

// Ongoing Maintenance Events, and every maintenance list without a key of its own.
export const SCHEDULED_MAINTENANCE_LIST_URL_STATE_KEY: string =
  "scheduled-maintenance-table";

// Scheduled Maintenance's front list: every event.
export const ALL_SCHEDULED_MAINTENANCE_EVENTS_LIST_URL_STATE_KEY: string =
  "all-scheduled-maintenance-events-table";
