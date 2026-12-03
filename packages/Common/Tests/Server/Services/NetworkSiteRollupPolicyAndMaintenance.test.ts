import NetworkSiteService from "../../../Server/Services/NetworkSiteService";
import NetworkSiteStatusTimelineService from "../../../Server/Services/NetworkSiteStatusTimelineService";
import NetworkDeviceService from "../../../Server/Services/NetworkDeviceService";
import MonitorStatusService from "../../../Server/Services/MonitorStatusService";
import NetworkSiteMaintenanceSuppression from "../../../Server/Utils/NetworkSite/NetworkSiteMaintenanceSuppression";
import NetworkSiteRollupQueue from "../../../Server/Utils/NetworkSite/NetworkSiteRollupQueue";
import logger from "../../../Server/Utils/Logger";
import NetworkSite from "../../../Models/DatabaseModels/NetworkSite";
import MonitorStatus from "../../../Models/DatabaseModels/MonitorStatus";
import { DeviceHealthGroup } from "../../../Server/Utils/NetworkDevice/DeviceHealthAggregation";
import NetworkDeviceMonitoringMethod from "../../../Types/NetworkDevice/NetworkDeviceMonitoringMethod";
import SiteHealthRollupPolicy from "../../../Types/NetworkSite/SiteHealthRollupPolicy";
import ObjectID from "../../../Types/ObjectID";
import { afterEach, beforeEach, describe, expect, it } from "@jest/globals";

/*
 * The rollup engine's two new inputs (issue #3431):
 *
 *   - the site's health rollup POLICY, and
 *   - which descendants a scheduled maintenance window is currently
 *     silencing.
 *
 * The maintenance rule is asymmetric on purpose and that asymmetry is the
 * thing most likely to be "simplified" wrongly later:
 *
 *   A site that is itself under maintenance suppresses NOTHING — not even
 *   its own maintained descendants — because its rollup is supposed to show
 *   the planned outage. Only an ancestor looking DOWN past a maintained
 *   subtree drops it.
 *
 * Both policies score the same devices, so before either can run they have to
 * agree on what one device's vote IS. For a probe-polled device — the
 * ordinary kind, and what an omitted monitoringMethod means — that is the
 * outcome of its last poll; a stamped MonitorStatus votes only on a
 * monitor-backed device. The fixtures below are built out of those two kinds
 * deliberately: an arithmetic case uses probe-polled devices because that is
 * what a real fleet is made of, and the precedence cases pin the rule itself.
 *
 * Everything below the service boundary is spied; no database.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const REGION_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const UNIT_ID: ObjectID = new ObjectID("33333333-3333-4333-8333-333333333333");
const OTHER_UNIT_ID: ObjectID = new ObjectID(
  "44444444-4444-4444-8444-444444444444",
);

const OPERATIONAL_STATUS_ID: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const DEGRADED_STATUS_ID: string = "dddddddd-dddd-4ddd-8ddd-dddddddddddd";
const OFFLINE_STATUS_ID: string = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
/*
 * A status that is neither operational nor offline AND outranks Offline.
 * Projects are free to define one; the ladder has to cope.
 */
const CRITICAL_STATUS_ID: string = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";

function statuses(): Array<MonitorStatus> {
  return [
    {
      id: new ObjectID(OPERATIONAL_STATUS_ID),
      name: "Operational",
      priority: 1,
      isOperationalState: true,
      isOfflineState: false,
    },
    {
      id: new ObjectID(DEGRADED_STATUS_ID),
      name: "Degraded",
      priority: 2,
      isOperationalState: false,
      isOfflineState: false,
    },
    {
      id: new ObjectID(OFFLINE_STATUS_ID),
      name: "Offline",
      priority: 3,
      isOperationalState: false,
      isOfflineState: true,
    },
  ] as unknown as Array<MonitorStatus>;
}

/*
 * A bucket of `deviceCount` PROBE-POLLED devices at one site — the ordinary
 * kind of device, and the default one: an omitted monitoringMethod parses to
 * Probe. Their vote is the OUTCOME of their last poll (`isReachable`), the
 * same fact their own row in the device list, the summary tiles and the
 * topology map read.
 *
 * `stampedMonitorStatusId` is a status a Network Device monitor has written
 * on them. Only the precedence cases pass one, because on a probe-polled
 * device that stamp is informational: an "interface down -> Offline"
 * criterion stamps Offline on a switch that answers every ping, and neither
 * policy may let it outrank the poll.
 */
function probePolledDevices(data: {
  siteId: ObjectID;
  isReachable: boolean;
  deviceCount: number;
  stampedMonitorStatusId?: string | undefined;
}): DeviceHealthGroup {
  return {
    siteId: data.siteId.toString(),
    monitorStatusId: data.stampedMonitorStatusId || null,
    monitoringMethod: null,
    isReachable: data.isReachable,
    hasBeenPolled: true,
    /*
     * Every device in these fixtures has answered at some point, so the last
     * poll's OUTCOME above is the only thing deciding its vote — never the
     * age of that answer.
     */
    hasBeenSeen: true,
    isStale: false,
    hasDownInterfaces: false,
    deviceCount: data.deviceCount,
    interfacesDownTotal: 0,
  };
}

/*
 * A bucket of `deviceCount` MONITOR-BACKED devices at one site: no probe
 * polls them, so every poll column is NULL forever and the status their bound
 * Monitor stamps is their entire verdict. This is the one kind of device
 * whose stamp votes.
 */
function monitorBackedDevices(data: {
  siteId: ObjectID;
  monitorStatusId: string;
  deviceCount: number;
}): DeviceHealthGroup {
  return {
    siteId: data.siteId.toString(),
    monitorStatusId: data.monitorStatusId,
    monitoringMethod: NetworkDeviceMonitoringMethod.Monitor,
    isReachable: null,
    hasBeenPolled: false,
    hasBeenSeen: false,
    isStale: false,
    hasDownInterfaces: false,
    deviceCount: data.deviceCount,
    interfacesDownTotal: 0,
  };
}

/*
 * A bucket of devices nothing has ever polled or seen. They are not evidence
 * of an outage, so both policies drop them from the vote AND from both sides
 * of the share.
 */
function neverPolledDevices(data: {
  siteId: ObjectID;
  deviceCount: number;
}): DeviceHealthGroup {
  return {
    siteId: data.siteId.toString(),
    monitorStatusId: null,
    monitoringMethod: null,
    isReachable: null,
    hasBeenPolled: false,
    hasBeenSeen: false,
    isStale: false,
    hasDownInterfaces: false,
    deviceCount: data.deviceCount,
    interfacesDownTotal: 0,
  };
}

interface Harness {
  updateColumns: jest.SpyInstance;
  healthGroups: jest.SpyInstance;
  timelineCreate: jest.SpyInstance;
}

function setup(data: {
  site: Partial<NetworkSite>;
  descendantIds?: Array<ObjectID> | undefined;
  maintainedSiteIds?: Array<ObjectID> | undefined;
  groupsBySite: (siteIds: Array<ObjectID>) => Array<DeviceHealthGroup>;
  // Overrides the project's MonitorStatus ladder for the odd-shaped cases.
  statuses?: Array<MonitorStatus> | undefined;
}): Harness {
  jest.spyOn(NetworkSiteService, "findOneById").mockResolvedValue({
    id: REGION_ID,
    _id: REGION_ID.toString(),
    projectId: PROJECT_ID,
    ...data.site,
  } as unknown as NetworkSite);

  jest
    .spyOn(NetworkSiteService, "getDescendantSiteIds")
    .mockResolvedValue(data.descendantIds || []);

  jest
    .spyOn(
      NetworkSiteMaintenanceSuppression,
      "getSiteIdsUnderOngoingMaintenance",
    )
    .mockResolvedValue(
      new Set<string>(
        (data.maintainedSiteIds || []).map((id: ObjectID) => {
          return id.toString();
        }),
      ),
    );

  const healthGroups: jest.SpyInstance = jest
    .spyOn(NetworkDeviceService, "getHealthGroupsForSites")
    .mockImplementation(
      (input: {
        siteIds: Array<ObjectID>;
      }): Promise<Array<DeviceHealthGroup>> => {
        return Promise.resolve(data.groupsBySite(input.siteIds));
      },
    );

  jest
    .spyOn(MonitorStatusService, "findBy")
    .mockResolvedValue(data.statuses || statuses());

  const updateColumns: jest.SpyInstance = jest
    .spyOn(NetworkSiteService, "updateColumnsByIdWithoutHooks")
    .mockResolvedValue(undefined as never);
  jest
    .spyOn(NetworkSiteStatusTimelineService, "updateBy")
    .mockResolvedValue(0 as never);
  const timelineCreate: jest.SpyInstance = jest
    .spyOn(NetworkSiteStatusTimelineService, "create")
    .mockResolvedValue({} as never);

  return { updateColumns, healthGroups, timelineCreate };
}

function persistedStatusId(harness: Harness): string | undefined {
  for (const call of harness.updateColumns.mock.calls) {
    const args: { data: { currentMonitorStatusId?: ObjectID } } = call[0] as {
      data: { currentMonitorStatusId?: ObjectID };
    };
    if (args.data.currentMonitorStatusId) {
      return args.data.currentMonitorStatusId.toString();
    }
  }
  return undefined;
}

function queriedSiteIds(harness: Harness): Array<string> {
  const args: { siteIds: Array<ObjectID> } = harness.healthGroups.mock
    .calls[0]![0] as { siteIds: Array<ObjectID> };
  return args.siteIds.map((id: ObjectID) => {
    return id.toString();
  });
}

describe("recomputeRollupForSite honours the site's rollup policy", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  it("WorstStatus (the default) turns a region offline for one dark switch", () => {
    /*
     * The behaviour the issue was filed about, kept as the default so that
     * upgrading changes nothing for anyone: one switch out of four hundred
     * stops answering its probe and the whole region reads Offline.
     */
    const harness: Harness = setup({
      site: { currentMonitorStatusId: new ObjectID(OPERATIONAL_STATUS_ID) },
      descendantIds: [UNIT_ID],
      groupsBySite: () => {
        return [
          probePolledDevices({
            siteId: REGION_ID,
            isReachable: true,
            deviceCount: 399,
          }),
          probePolledDevices({
            siteId: UNIT_ID,
            isReachable: false,
            deviceCount: 1,
          }),
        ];
      },
    });

    return NetworkSiteService.recomputeRollupForSite(REGION_ID).then(() => {
      expect(persistedStatusId(harness)).toBe(OFFLINE_STATUS_ID);
    });
  });

  it("PercentThreshold leaves that same region degraded", async () => {
    const harness: Harness = setup({
      site: {
        currentMonitorStatusId: new ObjectID(OPERATIONAL_STATUS_ID),
        healthRollupPolicy: SiteHealthRollupPolicy.PercentThreshold,
        offlineThresholdPercent: 50,
      },
      descendantIds: [UNIT_ID],
      groupsBySite: () => {
        return [
          probePolledDevices({
            siteId: REGION_ID,
            isReachable: true,
            deviceCount: 399,
          }),
          probePolledDevices({
            siteId: UNIT_ID,
            isReachable: false,
            deviceCount: 1,
          }),
        ];
      },
    });

    await NetworkSiteService.recomputeRollupForSite(REGION_ID);

    expect(persistedStatusId(harness)).toBe(DEGRADED_STATUS_ID);
  });

  it("PercentThreshold still goes offline once the threshold is crossed", async () => {
    const harness: Harness = setup({
      site: {
        currentMonitorStatusId: new ObjectID(OPERATIONAL_STATUS_ID),
        healthRollupPolicy: SiteHealthRollupPolicy.PercentThreshold,
        offlineThresholdPercent: 50,
      },
      descendantIds: [UNIT_ID],
      groupsBySite: () => {
        return [
          probePolledDevices({
            siteId: REGION_ID,
            isReachable: true,
            deviceCount: 100,
          }),
          probePolledDevices({
            siteId: UNIT_ID,
            isReachable: false,
            deviceCount: 100,
          }),
        ];
      },
    });

    await NetworkSiteService.recomputeRollupForSite(REGION_ID);

    expect(persistedStatusId(harness)).toBe(OFFLINE_STATUS_ID);
  });

  it("an unreadable policy string still produces a verdict", async () => {
    const harness: Harness = setup({
      site: {
        currentMonitorStatusId: new ObjectID(OPERATIONAL_STATUS_ID),
        healthRollupPolicy: "GarbageWrittenByHand" as SiteHealthRollupPolicy,
      },
      groupsBySite: () => {
        return [
          probePolledDevices({
            siteId: REGION_ID,
            isReachable: false,
            deviceCount: 1,
          }),
        ];
      },
    });

    await NetworkSiteService.recomputeRollupForSite(REGION_ID);

    expect(persistedStatusId(harness)).toBe(OFFLINE_STATUS_ID);
  });

  /*
   * Which devices' STAMPED status is their vote — the rule both policies have
   * to read the same way (health precedence, A.7).
   *
   * A Network Device monitor watches a switch's SNMP walk and stamps a status
   * on the device it watches. An "interface down -> Offline" criterion will
   * therefore stamp Offline on a switch that answers every ping. Letting that
   * stamp vote turned the site card and the topology node red while every
   * device row underneath them read Up; the device list pill, the site card
   * and the map now apply one rule, and it is the poll for a probe-polled
   * device.
   */
  it("PercentThreshold does not count an Offline stamp against a probe-polled device that answers", async () => {
    /*
     * Ten answering switches, every one of them stamped Offline by its own
     * monitor. Counting those stamps would put the share at 100% and hold the
     * region at Offline; the poll says all ten answer, so the region is
     * operational.
     */
    const harness: Harness = setup({
      site: {
        currentMonitorStatusId: new ObjectID(OFFLINE_STATUS_ID),
        healthRollupPolicy: SiteHealthRollupPolicy.PercentThreshold,
        offlineThresholdPercent: 50,
      },
      groupsBySite: () => {
        return [
          probePolledDevices({
            siteId: REGION_ID,
            isReachable: true,
            deviceCount: 10,
            stampedMonitorStatusId: OFFLINE_STATUS_ID,
          }),
        ];
      },
    });

    await NetworkSiteService.recomputeRollupForSite(REGION_ID);

    expect(persistedStatusId(harness)).toBe(OPERATIONAL_STATUS_ID);
  });

  it("PercentThreshold scores a monitor-backed device by its stamp", async () => {
    /*
     * The other side of the same rule. These devices have no poll columns at
     * all — nothing polls them — so reachability alone would call every one
     * of them Pending and leave the region with no verdict. Their bound
     * Monitor's stamp is what they contribute, and six offline out of ten
     * crosses a 50% threshold.
     */
    const harness: Harness = setup({
      site: {
        currentMonitorStatusId: new ObjectID(OPERATIONAL_STATUS_ID),
        healthRollupPolicy: SiteHealthRollupPolicy.PercentThreshold,
        offlineThresholdPercent: 50,
      },
      groupsBySite: () => {
        return [
          monitorBackedDevices({
            siteId: REGION_ID,
            monitorStatusId: OFFLINE_STATUS_ID,
            deviceCount: 6,
          }),
          monitorBackedDevices({
            siteId: REGION_ID,
            monitorStatusId: OPERATIONAL_STATUS_ID,
            deviceCount: 4,
          }),
        ];
      },
    });

    await NetworkSiteService.recomputeRollupForSite(REGION_ID);

    expect(persistedStatusId(harness)).toBe(OFFLINE_STATUS_ID);
  });
});

describe("recomputeRollupForSite and ongoing scheduled maintenance", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  it("drops a maintained descendant's devices from an ancestor's rollup", async () => {
    /*
     * The region is not itself under maintenance, so the maintained unit is
     * excluded from the device query entirely — the region stays green for
     * a cutover that was on the calendar.
     */
    const harness: Harness = setup({
      site: { currentMonitorStatusId: new ObjectID(OFFLINE_STATUS_ID) },
      descendantIds: [UNIT_ID, OTHER_UNIT_ID],
      maintainedSiteIds: [UNIT_ID],
      groupsBySite: (siteIds: Array<ObjectID>) => {
        const ids: Array<string> = siteIds.map((id: ObjectID) => {
          return id.toString();
        });
        const groups: Array<DeviceHealthGroup> = [
          probePolledDevices({
            siteId: OTHER_UNIT_ID,
            isReachable: true,
            deviceCount: 5,
          }),
        ];
        if (ids.includes(UNIT_ID.toString())) {
          groups.push(
            probePolledDevices({
              siteId: UNIT_ID,
              isReachable: false,
              deviceCount: 5,
            }),
          );
        }
        return groups;
      },
    });

    await NetworkSiteService.recomputeRollupForSite(REGION_ID);

    expect(queriedSiteIds(harness)).not.toContain(UNIT_ID.toString());
    expect(queriedSiteIds(harness)).toContain(OTHER_UNIT_ID.toString());
    expect(persistedStatusId(harness)).toBe(OPERATIONAL_STATUS_ID);
  });

  it("a maintained site keeps every device in its OWN rollup", async () => {
    /*
     * The site still reads Offline during planned work. Someone looking at
     * the unit needs to know it is off; only the arithmetic above it and
     * the uptime percentage change.
     */
    const harness: Harness = setup({
      site: {
        id: UNIT_ID,
        _id: UNIT_ID.toString(),
        currentMonitorStatusId: new ObjectID(OPERATIONAL_STATUS_ID),
      } as Partial<NetworkSite>,
      maintainedSiteIds: [UNIT_ID],
      groupsBySite: () => {
        return [
          probePolledDevices({
            siteId: UNIT_ID,
            isReachable: false,
            deviceCount: 5,
          }),
        ];
      },
    });

    await NetworkSiteService.recomputeRollupForSite(UNIT_ID);

    expect(queriedSiteIds(harness)).toContain(UNIT_ID.toString());
    expect(persistedStatusId(harness)).toBe(OFFLINE_STATUS_ID);
  });

  it("a maintained site does not suppress its own maintained descendants either", async () => {
    const harness: Harness = setup({
      site: {
        currentMonitorStatusId: new ObjectID(OPERATIONAL_STATUS_ID),
      },
      descendantIds: [UNIT_ID],
      // The whole subtree is covered — attaching a Region covers its units.
      maintainedSiteIds: [REGION_ID, UNIT_ID],
      groupsBySite: () => {
        return [
          probePolledDevices({
            siteId: UNIT_ID,
            isReachable: false,
            deviceCount: 5,
          }),
        ];
      },
    });

    await NetworkSiteService.recomputeRollupForSite(REGION_ID);

    expect(queriedSiteIds(harness).sort()).toEqual(
      [REGION_ID.toString(), UNIT_ID.toString()].sort(),
    );
    expect(persistedStatusId(harness)).toBe(OFFLINE_STATUS_ID);
  });

  it("changes nothing when no window is running", async () => {
    const harness: Harness = setup({
      site: { currentMonitorStatusId: new ObjectID(OPERATIONAL_STATUS_ID) },
      descendantIds: [UNIT_ID, OTHER_UNIT_ID],
      maintainedSiteIds: [],
      groupsBySite: () => {
        return [
          probePolledDevices({
            siteId: UNIT_ID,
            isReachable: false,
            deviceCount: 1,
          }),
        ];
      },
    });

    await NetworkSiteService.recomputeRollupForSite(REGION_ID);

    expect(queriedSiteIds(harness)).toHaveLength(3);
    expect(persistedStatusId(harness)).toBe(OFFLINE_STATUS_ID);
  });
});

/*
 * Valkey is not connected in this suite, so a maintenance change rolls its
 * sites up where it happened: the fallback of requestRollupsForSitesAndAncestors.
 * With Valkey up it marks them due for the project's rollup job instead
 * (the next describe, #12526).
 */
describe("NetworkSiteService.recomputeRollupsAfterMaintenanceChange", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  it("recomputes each attached site and its ancestors exactly once", async () => {
    /*
     * Two sites in the same chain must not walk their shared ancestors
     * twice — a regional window attaching a Region and one of its Markets
     * is an ordinary thing to do.
     */
    const recompute: jest.SpyInstance = jest
      .spyOn(NetworkSiteService, "recomputeRollupForSite")
      .mockResolvedValue(undefined as never);
    // Neither attached site has descendants in this scenario.
    jest
      .spyOn(NetworkSiteService, "getSubtreeSiteIds")
      .mockResolvedValue(
        new Set<string>([UNIT_ID.toString(), OTHER_UNIT_ID.toString()]),
      );
    jest
      .spyOn(NetworkSiteService, "getAncestorIds")
      .mockImplementation((siteId: ObjectID): Promise<Array<ObjectID>> => {
        if (siteId.toString() === UNIT_ID.toString()) {
          return Promise.resolve([REGION_ID]);
        }
        if (siteId.toString() === OTHER_UNIT_ID.toString()) {
          return Promise.resolve([REGION_ID]);
        }
        return Promise.resolve([]);
      });

    await NetworkSiteService.recomputeRollupsAfterMaintenanceChange({
      projectId: PROJECT_ID,
      siteIds: [UNIT_ID, OTHER_UNIT_ID],
    });

    const recomputedIds: Array<string> = recompute.mock.calls.map(
      (call: Array<ObjectID>) => {
        return call[0]!.toString();
      },
    );

    /*
     * Dedup is the point: both units share REGION_ID as an ancestor, and a
     * regional window attaching a Region and one of its Markets is an
     * ordinary thing to do. Order follows the subtree set, so assert the
     * SHAPE — every chain member once, and no repeats.
     */
    expect(recomputedIds.slice().sort()).toEqual(
      [
        UNIT_ID.toString(),
        OTHER_UNIT_ID.toString(),
        REGION_ID.toString(),
      ].sort(),
    );
    expect(new Set(recomputedIds).size).toBe(recomputedIds.length);
  });

  it("invalidates the suppression cache before recomputing", async () => {
    /*
     * The set is cached for a few seconds. A window that has just flipped
     * state would otherwise be scored against the previous answer, which is
     * exactly the answer it just stopped being.
     */
    const invalidate: jest.SpyInstance = jest
      .spyOn(NetworkSiteMaintenanceSuppression, "invalidateCache")
      .mockImplementation(() => {
        return undefined;
      });
    const recompute: jest.SpyInstance = jest
      .spyOn(NetworkSiteService, "recomputeRollupForSite")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(NetworkSiteService, "getSubtreeSiteIds")
      .mockResolvedValue(new Set<string>([UNIT_ID.toString()]));
    jest.spyOn(NetworkSiteService, "getAncestorIds").mockResolvedValue([]);

    await NetworkSiteService.recomputeRollupsAfterMaintenanceChange({
      projectId: PROJECT_ID,
      siteIds: [UNIT_ID],
    });

    expect(invalidate).toHaveBeenCalledTimes(1);
    expect(invalidate.mock.invocationCallOrder[0]!).toBeLessThan(
      recompute.mock.invocationCallOrder[0]!,
    );
  });

  it("keeps going when one site's rollup throws", async () => {
    /*
     * A maintenance event must not fail to start because one site's rollup
     * did; the five-minute sweep is the backstop.
     */
    const recompute: jest.SpyInstance = jest
      .spyOn(NetworkSiteService, "recomputeRollupForSite")
      .mockImplementation((siteId: ObjectID): Promise<void> => {
        if (siteId.toString() === UNIT_ID.toString()) {
          return Promise.reject(new Error("rollup exploded"));
        }
        return Promise.resolve();
      });
    jest
      .spyOn(NetworkSiteService, "getSubtreeSiteIds")
      .mockResolvedValue(
        new Set<string>([UNIT_ID.toString(), OTHER_UNIT_ID.toString()]),
      );
    jest.spyOn(NetworkSiteService, "getAncestorIds").mockResolvedValue([]);

    await expect(
      NetworkSiteService.recomputeRollupsAfterMaintenanceChange({
        projectId: PROJECT_ID,
        siteIds: [UNIT_ID, OTHER_UNIT_ID],
      }),
    ).resolves.toBeUndefined();

    expect(recompute).toHaveBeenCalledTimes(2);
  });

  it("does nothing at all for an event with no sites attached", async () => {
    const invalidate: jest.SpyInstance = jest
      .spyOn(NetworkSiteMaintenanceSuppression, "invalidateCache")
      .mockImplementation(() => {
        return undefined;
      });
    const recompute: jest.SpyInstance = jest
      .spyOn(NetworkSiteService, "recomputeRollupForSite")
      .mockResolvedValue(undefined as never);

    await NetworkSiteService.recomputeRollupsAfterMaintenanceChange({
      projectId: PROJECT_ID,
      siteIds: [],
    });

    expect(invalidate).not.toHaveBeenCalled();
    expect(recompute).not.toHaveBeenCalled();
  });
});

/*
 * With Valkey up, a maintenance window starting or ending and a rollup
 * policy edit only mark their sites due: the project's rollup job rolls
 * them up, and nothing else does, so no two rollups of a site run at once
 * (#12526).
 */
describe("maintenance and policy changes ask the project's rollup job for their sites", () => {
  let markDue: jest.SpyInstance;
  let rollup: jest.SpyInstance;
  let ancestors: jest.SpyInstance;

  beforeEach(() => {
    markDue = jest
      .spyOn(NetworkSiteRollupQueue, "markDue")
      .mockResolvedValue(true as never);
    rollup = jest.spyOn(NetworkSiteService, "recomputeRollupForSite");
    ancestors = jest.spyOn(NetworkSiteService, "getAncestorIds");
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  function markedSiteIds(): Array<string> {
    return markDue.mock.calls
      .flatMap((call: Array<any>): Array<ObjectID> => {
        return call[0].siteIds;
      })
      .map((siteId: ObjectID): string => {
        return siteId.toString();
      })
      .sort();
  }

  function policyEdit(data: Record<string, unknown>): {
    updateBy: Record<string, unknown>;
    carryForward: null;
  } {
    return {
      updateBy: {
        query: {},
        data: data,
        props: { tenantId: PROJECT_ID },
      },
      carryForward: null,
    };
  }

  it("a window starting or ending marks every site of its subtrees due, in its project, and rolls none up itself", async () => {
    jest
      .spyOn(NetworkSiteService, "getSubtreeSiteIds")
      .mockResolvedValue(
        new Set<string>([REGION_ID.toString(), UNIT_ID.toString()]),
      );
    const invalidate: jest.SpyInstance = jest.spyOn(
      NetworkSiteMaintenanceSuppression,
      "invalidateCache",
    );

    await NetworkSiteService.recomputeRollupsAfterMaintenanceChange({
      projectId: PROJECT_ID,
      siteIds: [REGION_ID],
    });

    expect(markDue).toHaveBeenCalledTimes(1);
    expect(markDue.mock.calls[0]![0].projectId.toString()).toBe(
      PROJECT_ID.toString(),
    );
    expect(markedSiteIds()).toEqual(
      [REGION_ID.toString(), UNIT_ID.toString()].sort(),
    );
    // This process's cached answer is dropped too; the job drops the worker's.
    expect(invalidate).toHaveBeenCalledWith(PROJECT_ID);
    expect(rollup).not.toHaveBeenCalled();
    expect(ancestors).not.toHaveBeenCalled();
  });

  it("a rollup policy edit marks the edited sites due, in their project, and rolls none up itself", async () => {
    const findBy: jest.SpyInstance = jest
      .spyOn(NetworkSiteService, "findBy")
      .mockResolvedValue([
        { id: REGION_ID, projectId: PROJECT_ID },
        { id: UNIT_ID, projectId: PROJECT_ID },
      ] as unknown as Array<NetworkSite>);

    await (NetworkSiteService as any).onUpdateSuccess(
      policyEdit({
        healthRollupPolicy: SiteHealthRollupPolicy.PercentThreshold,
      }),
      [REGION_ID, UNIT_ID],
    );

    // The edited sites' projects, read once.
    expect(findBy).toHaveBeenCalledTimes(1);
    expect(findBy.mock.calls[0]![0]).toEqual(
      expect.objectContaining({
        select: { _id: true, projectId: true },
        limit: 2,
        skip: 0,
        props: { isRoot: true },
      }),
    );

    expect(markDue).toHaveBeenCalledTimes(1);
    expect(markDue.mock.calls[0]![0].projectId.toString()).toBe(
      PROJECT_ID.toString(),
    );
    expect(markedSiteIds()).toEqual(
      [REGION_ID.toString(), UNIT_ID.toString()].sort(),
    );
    expect(rollup).not.toHaveBeenCalled();
  });

  it("an edit of the threshold alone marks the site due too", async () => {
    jest
      .spyOn(NetworkSiteService, "findBy")
      .mockResolvedValue([
        { id: UNIT_ID, projectId: PROJECT_ID },
      ] as unknown as Array<NetworkSite>);

    await (NetworkSiteService as any).onUpdateSuccess(
      policyEdit({ offlineThresholdPercent: 40 }),
      [UNIT_ID],
    );

    expect(markedSiteIds()).toEqual([UNIT_ID.toString()]);
    expect(rollup).not.toHaveBeenCalled();
  });

  it("an edit that leaves the policy alone, or matched no site, asks for nothing", async () => {
    const findBy: jest.SpyInstance = jest.spyOn(NetworkSiteService, "findBy");

    await (NetworkSiteService as any).onUpdateSuccess(
      policyEdit({ name: "Renamed" }),
      [UNIT_ID],
    );
    await (NetworkSiteService as any).onUpdateSuccess(
      policyEdit({
        healthRollupPolicy: SiteHealthRollupPolicy.PercentThreshold,
      }),
      [],
    );

    expect(findBy).not.toHaveBeenCalled();
    expect(markDue).not.toHaveBeenCalled();
    expect(rollup).not.toHaveBeenCalled();
  });

  it("a policy edit whose sites cannot be read is logged, and the save stands", async () => {
    jest
      .spyOn(NetworkSiteService, "findBy")
      .mockRejectedValue(new Error("database is down") as never);
    const errorLog: jest.SpyInstance = jest
      .spyOn(logger, "error")
      .mockImplementation((): void => {
        return undefined;
      });

    await expect(
      (NetworkSiteService as any).onUpdateSuccess(
        policyEdit({
          healthRollupPolicy: SiteHealthRollupPolicy.PercentThreshold,
        }),
        [UNIT_ID],
      ),
    ).resolves.toBeDefined();

    expect(errorLog).toHaveBeenCalledWith(
      expect.stringContaining(
        "could not ask for the rollups of the sites whose rollup policy changed: Error: database is down",
      ),
      { siteIds: UNIT_ID.toString() },
    );
    expect(markDue).not.toHaveBeenCalled();
  });
});

/*
 * Where the two features MEET (issue #3431, follow-up review).
 *
 * The policy and the maintenance suppression were each covered on their own
 * and their interaction was not — which is where the sharpest bug lived:
 * scheduling maintenance on a HEALTHY subtree escalated its parent, because
 * the suppressed devices left the denominator along with their votes.
 */
describe("PercentThreshold and maintenance together", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  it("a window over a HEALTHY subtree does not escalate the region", async () => {
    /*
     * Region R on PercentThreshold at 50%, over M1 (1,000 healthy) and M2
     * (6 of 10 dark). Untouched that is 6/1010 = 0.6% -> degraded. Attach a
     * window to the perfectly healthy M1 and, if its devices left the
     * denominator, the same 6 would read 60% and stamp R OFFLINE — a
     * calendar entry causing an outage.
     */
    const harness: Harness = setup({
      site: {
        currentMonitorStatusId: new ObjectID(DEGRADED_STATUS_ID),
        healthRollupPolicy: SiteHealthRollupPolicy.PercentThreshold,
        offlineThresholdPercent: 50,
      },
      descendantIds: [UNIT_ID, OTHER_UNIT_ID],
      maintainedSiteIds: [UNIT_ID],
      groupsBySite: (siteIds: Array<ObjectID>) => {
        const ids: Array<string> = siteIds.map((id: ObjectID) => {
          return id.toString();
        });
        // UNIT_ID is the healthy 1,000; OTHER_UNIT_ID holds the 6 dark of 10.
        if (ids.includes(UNIT_ID.toString())) {
          return [
            probePolledDevices({
              siteId: UNIT_ID,
              isReachable: true,
              deviceCount: 1000,
            }),
          ];
        }
        return [
          probePolledDevices({
            siteId: OTHER_UNIT_ID,
            isReachable: false,
            deviceCount: 6,
          }),
          probePolledDevices({
            siteId: OTHER_UNIT_ID,
            isReachable: true,
            deviceCount: 4,
          }),
        ];
      },
    });

    await NetworkSiteService.recomputeRollupForSite(REGION_ID);

    // Two calls: the voters, then a count of the suppressed subtree.
    expect(harness.healthGroups).toHaveBeenCalledTimes(2);
    // Unchanged from DEGRADED, so nothing is persisted at all.
    expect(persistedStatusId(harness)).toBeUndefined();
  });

  it("a region whose every unit is under maintenance reads operational, not stale", async () => {
    /*
     * Someone attached each unit individually rather than the region. The
     * region itself is therefore NOT under maintenance, so it must say
     * something — and "whatever it said when the window opened" (Offline,
     * here) for the entire window is the worst of the options.
     */
    const harness: Harness = setup({
      site: {
        currentMonitorStatusId: new ObjectID(OFFLINE_STATUS_ID),
        healthRollupPolicy: SiteHealthRollupPolicy.PercentThreshold,
        offlineThresholdPercent: 50,
      },
      descendantIds: [UNIT_ID, OTHER_UNIT_ID],
      maintainedSiteIds: [UNIT_ID, OTHER_UNIT_ID],
      groupsBySite: (siteIds: Array<ObjectID>) => {
        const ids: Array<string> = siteIds.map((id: ObjectID) => {
          return id.toString();
        });
        // The region itself owns no devices; both units are suppressed.
        if (ids.includes(UNIT_ID.toString())) {
          return [
            probePolledDevices({
              siteId: UNIT_ID,
              isReachable: false,
              deviceCount: 20,
            }),
          ];
        }
        return [];
      },
    });

    await NetworkSiteService.recomputeRollupForSite(REGION_ID);

    expect(persistedStatusId(harness)).toBe(OPERATIONAL_STATUS_ID);
  });

  it("the same is true under the default worst-of policy", async () => {
    const harness: Harness = setup({
      site: { currentMonitorStatusId: new ObjectID(OFFLINE_STATUS_ID) },
      descendantIds: [UNIT_ID],
      maintainedSiteIds: [UNIT_ID],
      groupsBySite: (siteIds: Array<ObjectID>) => {
        const ids: Array<string> = siteIds.map((id: ObjectID) => {
          return id.toString();
        });
        if (ids.includes(UNIT_ID.toString())) {
          return [
            probePolledDevices({
              siteId: UNIT_ID,
              isReachable: false,
              deviceCount: 20,
            }),
          ];
        }
        return [];
      },
    });

    await NetworkSiteService.recomputeRollupForSite(REGION_ID);

    expect(persistedStatusId(harness)).toBe(OPERATIONAL_STATUS_ID);
  });

  it("a genuine failure OUTSIDE the window still crosses the threshold", async () => {
    /*
     * The counterpart to the first case: keeping suppressed devices in the
     * denominator must not make real outages unreportable either.
     */
    const harness: Harness = setup({
      site: {
        currentMonitorStatusId: new ObjectID(OPERATIONAL_STATUS_ID),
        healthRollupPolicy: SiteHealthRollupPolicy.PercentThreshold,
        offlineThresholdPercent: 50,
      },
      descendantIds: [UNIT_ID, OTHER_UNIT_ID],
      maintainedSiteIds: [UNIT_ID],
      groupsBySite: (siteIds: Array<ObjectID>) => {
        const ids: Array<string> = siteIds.map((id: ObjectID) => {
          return id.toString();
        });
        if (ids.includes(UNIT_ID.toString())) {
          return [
            probePolledDevices({
              siteId: UNIT_ID,
              isReachable: true,
              deviceCount: 10,
            }),
          ];
        }
        // 60 of 70 unsuppressed devices dark: 60/80 = 75% >= 50.
        return [
          probePolledDevices({
            siteId: OTHER_UNIT_ID,
            isReachable: false,
            deviceCount: 60,
          }),
          probePolledDevices({
            siteId: OTHER_UNIT_ID,
            isReachable: true,
            deviceCount: 10,
          }),
        ];
      },
    });

    await NetworkSiteService.recomputeRollupForSite(REGION_ID);

    expect(persistedStatusId(harness)).toBe(OFFLINE_STATUS_ID);
  });

  it("skips the suppressed-count query entirely when nothing is maintained", async () => {
    /*
     * The overwhelmingly common path. A second aggregate on every rollup in
     * every project, forever, to learn that no window is running would be a
     * real cost for a feature almost nobody has switched on at that moment.
     */
    const harness: Harness = setup({
      site: { currentMonitorStatusId: new ObjectID(OPERATIONAL_STATUS_ID) },
      descendantIds: [UNIT_ID],
      maintainedSiteIds: [],
      groupsBySite: () => {
        return [
          probePolledDevices({
            siteId: UNIT_ID,
            isReachable: true,
            deviceCount: 5,
          }),
        ];
      },
    });

    await NetworkSiteService.recomputeRollupForSite(REGION_ID);

    expect(harness.healthGroups).toHaveBeenCalledTimes(1);
  });
});

describe("the degraded rung must rank below the offline rung", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  it("ignores a non-offline status that outranks Offline", async () => {
    /*
     * Nothing stops a project defining a status that is neither operational
     * nor offline and giving it a HIGHER priority than its offline row —
     * "Critical" at 4 beside Offline at 3. Picking the worst such row as the
     * middle rung turned the ladder upside down: a sub-threshold outage
     * stamped Critical while crossing the threshold stamped the milder
     * Offline.
     */
    const harness: Harness = setup({
      site: {
        currentMonitorStatusId: new ObjectID(OPERATIONAL_STATUS_ID),
        healthRollupPolicy: SiteHealthRollupPolicy.PercentThreshold,
        offlineThresholdPercent: 50,
      },
      groupsBySite: () => {
        return [
          probePolledDevices({
            siteId: REGION_ID,
            isReachable: true,
            deviceCount: 99,
          }),
          probePolledDevices({
            siteId: REGION_ID,
            isReachable: false,
            deviceCount: 1,
          }),
        ];
      },
      statuses: [
        {
          id: new ObjectID(OPERATIONAL_STATUS_ID),
          name: "Operational",
          priority: 1,
          isOperationalState: true,
          isOfflineState: false,
        },
        {
          id: new ObjectID(DEGRADED_STATUS_ID),
          name: "Degraded",
          priority: 2,
          isOperationalState: false,
          isOfflineState: false,
        },
        {
          id: new ObjectID(OFFLINE_STATUS_ID),
          name: "Offline",
          priority: 3,
          isOperationalState: false,
          isOfflineState: true,
        },
        {
          id: new ObjectID(CRITICAL_STATUS_ID),
          name: "Critical",
          priority: 4,
          isOperationalState: false,
          isOfflineState: false,
        },
      ] as unknown as Array<MonitorStatus>,
    });

    await NetworkSiteService.recomputeRollupForSite(REGION_ID);

    /*
     * 1% down is milder than the threshold, so it must land on the MILDER
     * middle rung, never on the one that outranks Offline.
     */
    expect(persistedStatusId(harness)).toBe(DEGRADED_STATUS_ID);
  });

  it("falls back to offline when every middle rung outranks it", async () => {
    const harness: Harness = setup({
      site: {
        currentMonitorStatusId: new ObjectID(OPERATIONAL_STATUS_ID),
        healthRollupPolicy: SiteHealthRollupPolicy.PercentThreshold,
        offlineThresholdPercent: 50,
      },
      groupsBySite: () => {
        return [
          probePolledDevices({
            siteId: REGION_ID,
            isReachable: true,
            deviceCount: 99,
          }),
          probePolledDevices({
            siteId: REGION_ID,
            isReachable: false,
            deviceCount: 1,
          }),
        ];
      },
      statuses: [
        {
          id: new ObjectID(OPERATIONAL_STATUS_ID),
          name: "Operational",
          priority: 1,
          isOperationalState: true,
          isOfflineState: false,
        },
        {
          id: new ObjectID(OFFLINE_STATUS_ID),
          name: "Offline",
          priority: 3,
          isOperationalState: false,
          isOfflineState: true,
        },
        {
          id: new ObjectID(CRITICAL_STATUS_ID),
          name: "Critical",
          priority: 4,
          isOperationalState: false,
          isOfflineState: false,
        },
      ] as unknown as Array<MonitorStatus>,
    });

    await NetworkSiteService.recomputeRollupForSite(REGION_ID);

    expect(persistedStatusId(harness)).toBe(OFFLINE_STATUS_ID);
  });
});

describe("recomputeRollupsAfterMaintenanceChange covers the whole subtree", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  it("re-rolls descendants of an attached site, not just its ancestors", async () => {
    /*
     * While a window on a Region runs, its Units are maintained and so
     * suppress nothing of their own. The moment it ends they stop being
     * maintained and start suppressing THEIR maintained descendants — a
     * different verdict from the same devices. Nested windows are ordinary
     * on a franchise estate, so leaving these to the five-minute sweep
     * leaves the tree visibly wrong for minutes.
     */
    jest
      .spyOn(NetworkSiteService, "getSubtreeSiteIds")
      .mockResolvedValue(
        new Set<string>([REGION_ID.toString(), UNIT_ID.toString()]),
      );
    const recompute: jest.SpyInstance = jest
      .spyOn(NetworkSiteService, "recomputeRollupForSite")
      .mockResolvedValue(undefined as never);
    jest.spyOn(NetworkSiteService, "getAncestorIds").mockResolvedValue([]);

    await NetworkSiteService.recomputeRollupsAfterMaintenanceChange({
      projectId: PROJECT_ID,
      siteIds: [REGION_ID],
    });

    const ids: Array<string> = recompute.mock.calls.map(
      (call: Array<ObjectID>) => {
        return call[0]!.toString();
      },
    );

    expect(ids).toContain(REGION_ID.toString());
    expect(ids).toContain(UNIT_ID.toString());
  });
});

describe("sizing the suppressed subtree", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  it("never-polled devices in the window do not dilute a real outage", async () => {
    /*
     * The trap in the denominator fix. A suppressed bucket of never-polled
     * devices carries a deviceCount like any other, but the share drops
     * never-reported devices from BOTH sides — so summing raw counts pads
     * the denominator with devices nothing was ever measuring. 200 of them
     * beside 6 dark out of 10 would read 2.9% and call the region Degraded
     * while more than half of everything that has answered is offline.
     */
    const harness: Harness = setup({
      site: {
        currentMonitorStatusId: new ObjectID(OPERATIONAL_STATUS_ID),
        healthRollupPolicy: SiteHealthRollupPolicy.PercentThreshold,
        offlineThresholdPercent: 50,
      },
      descendantIds: [UNIT_ID, OTHER_UNIT_ID],
      maintainedSiteIds: [UNIT_ID],
      groupsBySite: (siteIds: Array<ObjectID>) => {
        const ids: Array<string> = siteIds.map((id: ObjectID) => {
          return id.toString();
        });
        if (ids.includes(UNIT_ID.toString())) {
          // 200 devices that have never been polled or seen.
          return [neverPolledDevices({ siteId: UNIT_ID, deviceCount: 200 })];
        }
        return [
          probePolledDevices({
            siteId: OTHER_UNIT_ID,
            isReachable: false,
            deviceCount: 6,
          }),
          probePolledDevices({
            siteId: OTHER_UNIT_ID,
            isReachable: true,
            deviceCount: 4,
          }),
        ];
      },
    });

    await NetworkSiteService.recomputeRollupForSite(REGION_ID);

    // 6 of 10 that have ever answered is 60% — over the threshold.
    expect(persistedStatusId(harness)).toBe(OFFLINE_STATUS_ID);
  });

  it("reporting devices in the window DO hold the denominator open", async () => {
    /*
     * The other side of the same rule: suppressed devices that HAVE reported
     * stay in the denominator, which is what stops a window on a healthy
     * subtree escalating its parent.
     */
    const harness: Harness = setup({
      site: {
        currentMonitorStatusId: new ObjectID(OPERATIONAL_STATUS_ID),
        healthRollupPolicy: SiteHealthRollupPolicy.PercentThreshold,
        offlineThresholdPercent: 50,
      },
      descendantIds: [UNIT_ID, OTHER_UNIT_ID],
      maintainedSiteIds: [UNIT_ID],
      groupsBySite: (siteIds: Array<ObjectID>) => {
        const ids: Array<string> = siteIds.map((id: ObjectID) => {
          return id.toString();
        });
        if (ids.includes(UNIT_ID.toString())) {
          return [
            probePolledDevices({
              siteId: UNIT_ID,
              isReachable: true,
              deviceCount: 200,
            }),
          ];
        }
        return [
          probePolledDevices({
            siteId: OTHER_UNIT_ID,
            isReachable: false,
            deviceCount: 6,
          }),
          probePolledDevices({
            siteId: OTHER_UNIT_ID,
            isReachable: true,
            deviceCount: 4,
          }),
        ];
      },
    });

    await NetworkSiteService.recomputeRollupForSite(REGION_ID);

    // 6 of 210 is 2.9% — degraded, not offline.
    expect(persistedStatusId(harness)).toBe(DEGRADED_STATUS_ID);
  });
});
