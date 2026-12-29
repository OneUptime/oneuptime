import { JSONArray, JSONObject, JSONValue } from "Common/Types/JSON";
import URL from "Common/Types/API/URL";
import API from "Common/UI/Utils/API/API";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import { APP_API_URL } from "Common/UI/Config";
import ObjectID from "Common/Types/ObjectID";
import {
  SiteMonitorHealthResponse,
  parseSiteMonitorHealthResponse,
} from "../NetworkSite/SiteHierarchyTypes";

/*
 * The dashboard's door to the Network area's aggregate endpoints.
 *
 * Every one of these numbers used to be worked out in the browser from the
 * rows behind it — the device strip fetched up to ten thousand devices to add
 * up their down interfaces, the site strip fetched every site to see how many
 * were unhealthy, and the overview fetched both. On an eighty-thousand-device
 * fleet that is megabytes on the wire and hundreds of milliseconds of blocked
 * main thread turning JSON into model objects, to render four integers. It is
 * also silently wrong past the ten-thousand-row cap those fetches carried.
 *
 * These calls return the integers. See App/FeatureSet/BaseAPI/API/NetworkSummary.
 */

async function postSummary(route: string): Promise<JSONObject> {
  const url: URL = URL.fromString(APP_API_URL.toString()).addRoute(route);

  const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
    await API.post<JSONObject>({
      url: url,
      data: {},
      headers: { ...ModelAPI.getCommonHeaders() },
    });

  if (response instanceof HTTPErrorResponse) {
    throw response;
  }

  return response.data || {};
}

/*
 * A field of the response as a number.
 *
 * Tolerant of a string on purpose: these are COUNT and SUM columns, and
 * Postgres reports those as bigint/numeric — which node-postgres hands back
 * as strings. The server parses them, but a value that ever slipped through
 * unparsed would render fine and then sort and add wrongly, which is the
 * worst way for a number to be broken.
 */
function readNumber(json: JSONObject, key: string): number {
  const value: JSONValue | undefined = json[key];

  if (typeof value === "number") {
    return Number.isFinite(value) ? value : 0;
  }

  if (typeof value === "string") {
    const parsed: number = Number(value);
    return Number.isFinite(parsed) ? parsed : 0;
  }

  return 0;
}

function readString(json: JSONObject, key: string): string {
  const value: JSONValue | undefined = json[key];
  return typeof value === "string" ? value : "";
}

function readObjectArray(json: JSONObject, key: string): Array<JSONObject> {
  const value: JSONValue | undefined = json[key];

  if (!Array.isArray(value)) {
    return [];
  }

  return (value as JSONArray).filter(
    (entry: JSONValue): entry is JSONObject => {
      return (
        Boolean(entry) && typeof entry === "object" && !Array.isArray(entry)
      );
    },
  );
}

export interface DeviceSummaryCounts {
  devicesUp: number;
  devicesDown: number;
  devicesPending: number;
  // Interfaces, not devices — one switch with three dark ports counts three.
  interfacesDown: number;
  totalDevices: number;
  devicesWithoutSite: number;
}

export async function fetchDeviceSummary(): Promise<DeviceSummaryCounts> {
  const json: JSONObject = await postSummary("/network-device/summary");

  return {
    devicesUp: readNumber(json, "devicesUp"),
    devicesDown: readNumber(json, "devicesDown"),
    devicesPending: readNumber(json, "devicesPending"),
    interfacesDown: readNumber(json, "interfacesDown"),
    totalDevices: readNumber(json, "totalDevices"),
    devicesWithoutSite: readNumber(json, "devicesWithoutSite"),
  };
}

export interface SiteSummaryCounts {
  totalSites: number;
  unhealthySites: number;
  sitesWithNoData: number;
  devicesWithoutSite: number;
  /*
   * The non-operational statuses the counted sites are ACTUALLY rolling up,
   * so the chip the "Unhealthy" tile sets selects exactly the sites behind
   * the number on it rather than every non-operational status the project
   * happens to define.
   */
  unhealthyStatusIds: Array<string>;
}

export async function fetchSiteSummary(): Promise<SiteSummaryCounts> {
  const json: JSONObject = await postSummary("/network-site/summary");

  const statusIds: JSONValue | undefined = json["unhealthyStatusIds"];

  return {
    totalSites: readNumber(json, "totalSites"),
    unhealthySites: readNumber(json, "unhealthySites"),
    sitesWithNoData: readNumber(json, "sitesWithNoData"),
    devicesWithoutSite: readNumber(json, "devicesWithoutSite"),
    unhealthyStatusIds: Array.isArray(statusIds)
      ? (statusIds as JSONArray).reduce(
          (ids: Array<string>, id: JSONValue): Array<string> => {
            if (typeof id === "string" && id.length > 0) {
              ids.push(id);
            }
            return ids;
          },
          [],
        )
      : [],
  };
}

export interface OverviewFleet {
  total: number;
  up: number;
  down: number;
  pending: number;
  interfacesDown: number;
  /*
   * Devices that answer ping while their SNMP walk fails, counted whole
   * (the attention list shows at most eight). Zero from an older server.
   */
  snmpFailing: number;
}

export interface OverviewAttentionDevice {
  id: string;
  name: string;
  lastSeenAt: string | null;
  interfacesDown: number;
  /*
   * Down devices lead the list; the rest are up devices whose SNMP walk is
   * failing, or that carry dark ports.
   */
  isDown: boolean;
  /*
   * Whether a bound monitor, rather than a probe's poll, is what judged this
   * device — so the row can say "Monitor reports offline" instead of
   * "Never answered" (which is what a NULL lastSeenAt reads as on a device
   * nothing polls).
   */
  isMonitorBacked: boolean;
  /*
   * An Up device whose last SNMP walk failed: it answers ping, so it is
   * reachable, but its interfaces and inventory have stopped refreshing.
   * The row says "SNMP failing" for it rather than counting ports the walk
   * has not seen lately.
   */
  isSnmpFailing: boolean;
}

export interface OverviewAttentionSite {
  id: string;
  name: string;
  siteType: string | null;
  statusName: string | null;
  statusColor: string | null;
}

export interface OverviewVendor {
  vendor: string;
  count: number;
}

export interface NetworkOverviewSummary {
  fleet: OverviewFleet;
  siteCount: number;
  unhealthySiteCount: number;
  endpointCount: number;
  vendors: Array<OverviewVendor>;
  attentionDevices: Array<OverviewAttentionDevice>;
  attentionSites: Array<OverviewAttentionSite>;
}

export async function fetchNetworkOverview(): Promise<NetworkOverviewSummary> {
  const json: JSONObject = await postSummary("/network-device/overview");

  /*
   * `typeof [] === "object"`, so the array check is not redundant — an array
   * would read every field as undefined and produce the same zeroed fleet, but
   * saying so here keeps this guard the same shape as readObjectArray's.
   */
  const fleetValue: JSONValue | undefined = json["fleet"];
  const fleetJson: JSONObject =
    fleetValue && typeof fleetValue === "object" && !Array.isArray(fleetValue)
      ? (fleetValue as JSONObject)
      : {};

  return {
    fleet: {
      total: readNumber(fleetJson, "total"),
      up: readNumber(fleetJson, "up"),
      down: readNumber(fleetJson, "down"),
      pending: readNumber(fleetJson, "pending"),
      interfacesDown: readNumber(fleetJson, "interfacesDown"),
      snmpFailing: readNumber(fleetJson, "snmpFailing"),
    },
    siteCount: readNumber(json, "siteCount"),
    unhealthySiteCount: readNumber(json, "unhealthySiteCount"),
    endpointCount: readNumber(json, "endpointCount"),
    vendors: readObjectArray(json, "vendors").map(
      (entry: JSONObject): OverviewVendor => {
        return {
          vendor: readString(entry, "vendor"),
          count: readNumber(entry, "count"),
        };
      },
    ),
    /*
     * Entries with no id are dropped, not rendered as blanks.
     *
     * The page keys these rows on `id` and builds a link out of it, so an
     * entry that arrived without one would give two rows the same React key
     * and send both to a device view with an empty modelId — a broken link
     * that looks like a real row. Nothing the server sends today can produce
     * that; this is the boundary's job regardless.
     */
    attentionDevices: readObjectArray(json, "attentionDevices")
      .map((entry: JSONObject): OverviewAttentionDevice => {
        return {
          id: readString(entry, "_id"),
          name: readString(entry, "name"),
          lastSeenAt: readString(entry, "lastSeenAt") || null,
          interfacesDown: readNumber(entry, "interfacesDown"),
          isDown: entry["isDown"] === true,
          isMonitorBacked: entry["isMonitorBacked"] === true,
          // Absent from an older server's row reads as "the walk is fine".
          isSnmpFailing: entry["isSnmpFailing"] === true,
        };
      })
      .filter((device: OverviewAttentionDevice): boolean => {
        return device.id.length > 0;
      }),
    attentionSites: readObjectArray(json, "attentionSites")
      .map((entry: JSONObject): OverviewAttentionSite => {
        return {
          id: readString(entry, "_id"),
          name: readString(entry, "name"),
          siteType: readString(entry, "siteType") || null,
          statusName: readString(entry, "statusName") || null,
          statusColor: readString(entry, "statusColor") || null,
        };
      })
      .filter((site: OverviewAttentionSite): boolean => {
        return site.id.length > 0;
      }),
  };
}

// How many devices and monitors the sites have, keyed by site id.
export interface SiteCounts {
  // The devices attached to each site itself.
  devices: Record<string, number>;
  /*
   * The monitors at each site and at every site below it (#22009). The server
   * adds them up: a monitor that stands for a device is not counted at the
   * sites that count that device.
   */
  monitors: Record<string, number>;
}

/**
 * How many devices are attached to each site, and how many monitors are at it
 * or below it.
 *
 * Sites with none are absent rather than zero — the tree already reads this
 * with a `|| 0` fallback, and sending a row per empty site would put back a
 * payload proportional to the estate for no information.
 */
export async function fetchSiteCounts(): Promise<SiteCounts> {
  const json: JSONObject = await postSummary("/network-site/device-counts");

  const countsOf: (list: string, count: string) => Record<string, number> = (
    list: string,
    count: string,
  ): Record<string, number> => {
    const counts: Record<string, number> = {};

    for (const entry of readObjectArray(json, list)) {
      const siteId: string = readString(entry, "siteId");

      if (siteId) {
        counts[siteId] = readNumber(entry, count);
      }
    }

    return counts;
  };

  return {
    devices: countsOf("counts", "deviceCount"),
    monitors: countsOf("monitorCounts", "monitorCount"),
  };
}

/**
 * How the monitors at one site itself are, and which are not operational
 * (#22009), for the site's Overview.
 *
 * None for somebody who may not read monitors, and no error.
 */
export async function fetchSiteMonitorHealth(
  siteId: ObjectID,
): Promise<SiteMonitorHealthResponse> {
  return parseSiteMonitorHealthResponse(
    await postSummary(`/network-site/${siteId.toString()}/monitor-health`),
  );
}
