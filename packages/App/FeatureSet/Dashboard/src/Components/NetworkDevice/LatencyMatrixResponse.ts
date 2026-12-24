import { JSONArray, JSONObject } from "Common/Types/JSON";
import LatencyMatrix, {
  LatencyMatrixAxisItem,
  LatencyMatrixCell,
} from "Common/Types/Monitor/LatencyMatrix";

/*
 * What /network-device/latency-matrix answers, and the parser that reads it.
 * Kept out of the page so that a test can read the server's answers with it.
 */

// Narrow an untyped axis payload into LatencyMatrixAxisItem[], dropping bad rows.
const parseAxis: (raw: unknown) => Array<LatencyMatrixAxisItem> = (
  raw: unknown,
): Array<LatencyMatrixAxisItem> => {
  const rawItems: JSONArray = Array.isArray(raw) ? (raw as JSONArray) : [];
  return rawItems
    .map((row: unknown): LatencyMatrixAxisItem | null => {
      const item: JSONObject = (row || {}) as JSONObject;
      if (!item["id"]) {
        return null;
      }
      return {
        id: item["id"] as string,
        name: (item["name"] as string) || (item["id"] as string),
      };
    })
    .filter((i: LatencyMatrixAxisItem | null): i is LatencyMatrixAxisItem => {
      return i !== null;
    });
};

// Narrow an untyped API payload into a LatencyMatrix, dropping malformed rows.
export const parseLatencyMatrixResponse: (
  data: JSONObject | undefined,
) => LatencyMatrix = (data: JSONObject | undefined): LatencyMatrix => {
  const monitors: Array<LatencyMatrixAxisItem> = parseAxis(data?.["monitors"]);
  const probes: Array<LatencyMatrixAxisItem> = parseAxis(data?.["probes"]);

  const rawCells: JSONObject =
    data?.["cells"] && typeof data["cells"] === "object"
      ? (data["cells"] as JSONObject)
      : {};

  const cells: Record<string, Record<string, LatencyMatrixCell>> = {};

  for (const monitorId of Object.keys(rawCells)) {
    const rawRow: JSONObject =
      rawCells[monitorId] && typeof rawCells[monitorId] === "object"
        ? (rawCells[monitorId] as JSONObject)
        : {};
    const row: Record<string, LatencyMatrixCell> = {};

    for (const probeId of Object.keys(rawRow)) {
      const rawCell: JSONObject = (rawRow[probeId] || {}) as JSONObject;
      row[probeId] = {
        monitorId: (rawCell["monitorId"] as string) || monitorId,
        probeId: (rawCell["probeId"] as string) || probeId,
        hasData: Boolean(rawCell["hasData"]),
        latencyInMs: rawCell["latencyInMs"] as number | undefined,
        isOnline: rawCell["isOnline"] as boolean | undefined,
        ageInSeconds: rawCell["ageInSeconds"] as number | undefined,
      };
    }

    cells[monitorId] = row;
  }

  return { monitors, probes, cells };
};
