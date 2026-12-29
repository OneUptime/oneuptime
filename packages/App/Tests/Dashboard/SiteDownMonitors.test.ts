import { afterEach, describe, expect, jest, test } from "@jest/globals";
import MonitorStatusTimeline from "Common/Models/DatabaseModels/MonitorStatusTimeline";
import Route from "Common/Types/API/Route";
import Includes from "Common/Types/BaseDatabase/Includes";
import ObjectID from "Common/Types/ObjectID";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import { getGlobalTranslator } from "Common/UI/Utils/TranslateTemplate";
import {
  ResourceAttentionItem,
  ResourceAttentionSeverity,
} from "../../FeatureSet/Dashboard/src/Components/ResourcePart/ResourceAttention";
import { ResourceAttentionDialogRead } from "../../FeatureSet/Dashboard/src/Components/ResourcePart/ResourceAttentionDialogProps";
import { loadSiteDownMonitors } from "../../FeatureSet/Dashboard/src/Components/NetworkSite/SiteDownMonitors";
import {
  SiteMonitorHealthResponse,
  UnhealthyMonitorView,
} from "../../FeatureSet/Dashboard/src/Components/NetworkSite/SiteHierarchyTypes";

/*
 * WHICH MONITORS AT A SITE ARE NOT OPERATIONAL (#22009): what "1 offline"
 * on a site's Monitors tile opens. The server says which they are; why, and
 * since when, is read from their open status events when it is asked.
 */

const SERVER: string = "55555555-5555-4555-8555-555555555551";
const TILL: string = "55555555-5555-4555-8555-555555555552";

function monitor(data: {
  id: string;
  name: string;
  statusName: string;
  isOfflineState: boolean;
}): UnhealthyMonitorView {
  return {
    id: data.id,
    name: data.name,
    currentMonitorStatus: {
      id: "66666666-6666-4666-8666-666666666666",
      name: data.statusName,
      color: "#ff0000",
      isOperationalState: false,
      isOfflineState: data.isOfflineState,
    } as UnhealthyMonitorView["currentMonitorStatus"],
  };
}

function health(
  notOperational: Array<UnhealthyMonitorView>,
  isTruncated: boolean = false,
): SiteMonitorHealthResponse {
  return {
    monitorStats: {
      total: notOperational.length,
      healthy: 0,
      down: notOperational.length,
      degraded: 0,
      unknown: 0,
    },
    notOperational,
    isTruncated,
  };
}

function open(
  siteHealth: SiteMonitorHealthResponse,
): Promise<ResourceAttentionDialogRead> {
  return loadSiteDownMonitors({
    health: siteHealth,
    translator: getGlobalTranslator(),
    getMonitorRoute: (monitorId: string): Route => {
      return new Route(`/monitors/${monitorId}`);
    },
  });
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("loadSiteDownMonitors", () => {
  test("each with its status, what set it, since when, and a way to it: the worst first", async () => {
    const event: MonitorStatusTimeline = new MonitorStatusTimeline();
    event.monitorId = new ObjectID(SERVER);
    event.startsAt = new Date("2026-12-29T18:02:00.000Z");
    event.rootCause = "The server at the counter does not answer.";
    const getList: ReturnType<typeof jest.spyOn> = jest
      .spyOn(ModelAPI, "getList")
      .mockResolvedValue({
        data: [event],
        count: 1,
        skip: 0,
        limit: 4,
      } as never);

    const read: ResourceAttentionDialogRead = await open(
      health([
        monitor({
          id: TILL,
          name: "Till 3",
          statusName: "Degraded",
          isOfflineState: false,
        }),
        monitor({
          id: SERVER,
          name: "Store server",
          statusName: "Offline",
          isOfflineState: true,
        }),
      ]),
    );

    expect(
      read.items.map((item: ResourceAttentionItem): Array<unknown> => {
        return [item.name, item.severity, item.route?.toString()];
      }),
    ).toEqual([
      [
        "Store server",
        ResourceAttentionSeverity.Critical,
        `/monitors/${SERVER}`,
      ],
      ["Till 3", ResourceAttentionSeverity.Warning, `/monitors/${TILL}`],
    ]);
    expect(read.items[0]!.explanation).toContain("does not answer");
    expect(read.items[0]!.since?.at).toEqual(
      new Date("2026-12-29T18:02:00.000Z"),
    );
    expect(read.items[1]!.since).toBeUndefined();
    expect(read.isTruncated).toBe(false);

    // One read for all of them, and only of what is open now.
    expect(getList).toHaveBeenCalledTimes(1);
    const query: Record<string, unknown> = (
      getList.mock.calls[0]![0] as { query: Record<string, unknown> }
    ).query;
    expect((query["monitorId"] as Includes).values).toEqual([TILL, SERVER]);
  });

  test("a read of the events that fails still names the monitors", async () => {
    jest.spyOn(ModelAPI, "getList").mockRejectedValue(new Error("offline"));

    const read: ResourceAttentionDialogRead = await open(
      health([
        monitor({
          id: SERVER,
          name: "Store server",
          statusName: "Offline",
          isOfflineState: true,
        }),
      ]),
    );

    expect(read.items).toHaveLength(1);
    expect(read.items[0]!.explanation).toBeUndefined();
  });

  test("with every monitor operational nothing is read", async () => {
    const getList: ReturnType<typeof jest.spyOn> = jest.spyOn(
      ModelAPI,
      "getList",
    );

    expect((await open(health([]))).items).toEqual([]);
    expect(getList).not.toHaveBeenCalled();
  });

  test("a list the server cut short says so", async () => {
    jest
      .spyOn(ModelAPI, "getList")
      .mockResolvedValue({ data: [], count: 0, skip: 0, limit: 4 } as never);

    const read: ResourceAttentionDialogRead = await open(
      health(
        [
          monitor({
            id: SERVER,
            name: "Store server",
            statusName: "Offline",
            isOfflineState: true,
          }),
        ],
        true,
      ),
    );

    expect(read.isTruncated).toBe(true);
  });
});
