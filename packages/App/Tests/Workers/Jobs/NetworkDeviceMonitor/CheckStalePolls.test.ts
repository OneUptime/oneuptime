import Monitor from "Common/Models/DatabaseModels/Monitor";
import NetworkDevice from "Common/Models/DatabaseModels/NetworkDevice";
import Probe, {
  ProbeConnectionStatus,
} from "Common/Models/DatabaseModels/Probe";
import Project from "Common/Models/DatabaseModels/Project";
import { CheckOn, FilterType } from "Common/Types/Monitor/CriteriaFilter";
import MonitorStep from "Common/Types/Monitor/MonitorStep";
import MonitorSteps from "Common/Types/Monitor/MonitorSteps";
import ObjectID from "Common/Types/ObjectID";
import ProbeMonitorResponse from "Common/Types/Probe/ProbeMonitorResponse";
import BadDataException from "Common/Types/Exception/BadDataException";
import ExceptionMessages from "Common/Types/Exception/ExceptionMessages";

/*
 * NetworkDeviceMonitor:CheckStalePolls. A Network Device monitor is
 * evaluated on its device's polls and on nothing else, so when the polls
 * stopped (the probe went down or fell behind, the device lost its probe)
 * it kept the status of its last poll and "Device unreachable" never fired.
 * The job evaluates such a monitor as a poll that found the device
 * unreachable, saying why none came - once per stale spell. What counts as
 * stale is pinned in Common (NetworkDeviceStalePoll.test.ts), the spell
 * stamps in NetworkDeviceStalePollReports.test.ts; this pins the job: that
 * it reads from the devices, in pages, which monitors it evaluates, what it
 * hands the evaluator, and that a stale device's monitors are evaluated once
 * per spell rather than on every run.
 *
 * The job registers itself through RunCron at import time, so the Cron util
 * is mocked to capture the handler, as the other job suites do. The spell
 * stamps live in a Map here.
 */

type CronHandler = (
  deadline?: JobDeadline,
  report?: CronRunReport,
) => Promise<void>;

const mockCapturedJobs: Record<string, CronHandler> = {};
const mockCronOptions: Record<string, unknown> = {};
const mockStamps: Map<string, string> = new Map();

jest.mock("../../../../FeatureSet/Workers/Utils/Cron", () => {
  return {
    __esModule: true,
    default: jest.fn(
      (jobName: string, options: unknown, runFunction: CronHandler): void => {
        mockCapturedJobs[jobName] = runFunction;
        mockCronOptions[jobName] = options;
      },
    ),
  };
});

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/NetworkDeviceService", () => {
  return {
    __esModule: true,
    default: { findBy: jest.fn() },
  };
});

jest.mock("Common/Server/Services/ProbeService", () => {
  return {
    __esModule: true,
    default: { findBy: jest.fn() },
  };
});

jest.mock("Common/Server/Services/ProjectService", () => {
  return {
    __esModule: true,
    default: { findBy: jest.fn(), getActiveProjectStatusQuery: jest.fn() },
  };
});

jest.mock("Common/Server/Services/MonitorNetworkDeviceService", () => {
  return {
    __esModule: true,
    default: { findRowsOfGoneDevices: jest.fn() },
  };
});

jest.mock("Common/Server/Utils/Monitor/NetworkDeviceWalkUtil", () => {
  return {
    __esModule: true,
    default: { findMonitorsWatchingDevices: jest.fn() },
  };
});

jest.mock("Common/Server/Utils/Monitor/NetworkDeviceStalePollReports", () => {
  const actual: {
    default: { spellOf: (device: unknown) => string };
  } = jest.requireActual(
    "Common/Server/Utils/Monitor/NetworkDeviceStalePollReports",
  );

  const key: (report: {
    monitorId: unknown;
    deviceId: string;
  }) => string = (report: { monitorId: unknown; deviceId: string }): string => {
    return `${String(report.monitorId)}:${report.deviceId}`;
  };

  return {
    __esModule: true,
    default: {
      spellOf: actual.default.spellOf,
      getKey: (monitorId: unknown, deviceId: string): string => {
        return key({ monitorId, deviceId });
      },
      getReported: jest.fn(
        async (
          reports: Array<{
            monitorId: unknown;
            deviceId: string;
            spell: string;
          }>,
        ): Promise<Set<string>> => {
          return new Set(
            reports
              .filter(
                (report: {
                  monitorId: unknown;
                  deviceId: string;
                  spell: string;
                }) => {
                  return mockStamps.get(key(report)) === report.spell;
                },
              )
              .map(key),
          );
        },
      ),
      markReported: jest.fn(
        async (
          reports: Array<{
            monitorId: unknown;
            deviceId: string;
            spell: string;
          }>,
        ): Promise<void> => {
          for (const report of reports) {
            mockStamps.set(key(report), report.spell);
          }
        },
      ),
    },
  };
});

// The evaluator loads the native `isolated-vm` addon; only its entry point is used.
jest.mock("Common/Server/Utils/Monitor/MonitorResource", () => {
  return {
    __esModule: true,
    default: { monitorResource: jest.fn() },
  };
});

/*
 * Telling a probe's owners once a spell is pinned in Common
 * (NetworkDeviceProbeBehindNotice.test.ts); this pins when the job asks.
 */
jest.mock("Common/Server/Utils/Monitor/NetworkDeviceProbeBehindNotice", () => {
  return {
    __esModule: true,
    default: { tellOnce: jest.fn() },
  };
});

import JobDeadline from "Common/Server/Utils/JobDeadline";
import MonitorNetworkDeviceService from "Common/Server/Services/MonitorNetworkDeviceService";
import NetworkDeviceService from "Common/Server/Services/NetworkDeviceService";
import ProbeService from "Common/Server/Services/ProbeService";
import ProjectService from "Common/Server/Services/ProjectService";
import logger from "Common/Server/Utils/Logger";
import MonitorResourceUtil from "Common/Server/Utils/Monitor/MonitorResource";
import NetworkDeviceProbeBehindNotice from "Common/Server/Utils/Monitor/NetworkDeviceProbeBehindNotice";
import NetworkDeviceStalePollReports from "Common/Server/Utils/Monitor/NetworkDeviceStalePollReports";
import NetworkDeviceWalkUtil from "Common/Server/Utils/Monitor/NetworkDeviceWalkUtil";
import ReceivingCoverage from "Common/Server/Utils/Telemetry/ReceivingCoverage";
import { EVERY_FIVE_MINUTE } from "Common/Utils/CronTime";
import {
  checkStalePolls,
  JOB_NAME,
  STALE_DEVICE_PAGE_SIZE,
  STALE_POLL_EVALUATION_CONCURRENCY,
  STALE_POLL_REPORT_FLUSH_BATCH_SIZE,
  StalePollSweepResult,
} from "../../../../FeatureSet/Workers/Jobs/NetworkDeviceMonitor/CheckStalePolls";
import CronRunReport from "../../../../FeatureSet/Workers/Utils/CronRunReport";

const deviceFindBy: jest.Mock =
  NetworkDeviceService.findBy as unknown as jest.Mock;
const probeFindBy: jest.Mock = ProbeService.findBy as unknown as jest.Mock;
const projectFindBy: jest.Mock = ProjectService.findBy as unknown as jest.Mock;
const goneRows: jest.Mock =
  MonitorNetworkDeviceService.findRowsOfGoneDevices as unknown as jest.Mock;
const findMonitors: jest.Mock =
  NetworkDeviceWalkUtil.findMonitorsWatchingDevices as unknown as jest.Mock;
const monitorResource: jest.Mock =
  MonitorResourceUtil.monitorResource as unknown as jest.Mock;
const markReported: jest.Mock =
  NetworkDeviceStalePollReports.markReported as unknown as jest.Mock;
const getReported: jest.Mock =
  NetworkDeviceStalePollReports.getReported as unknown as jest.Mock;
const tellOnce: jest.Mock =
  NetworkDeviceProbeBehindNotice.tellOnce as unknown as jest.Mock;
const mockedLogger: { error: jest.Mock; debug: jest.Mock } =
  logger as unknown as {
    error: jest.Mock;
    debug: jest.Mock;
  };

const PROJECT_ID: ObjectID = ObjectID.generate();
const PROBE_ID: ObjectID = ObjectID.generate();
const ACTIVE_PROJECT_QUERY: Record<string, unknown> = {
  isBlocked: false,
};

function minutesAgo(minutes: number): Date {
  return new Date(Date.now() - minutes * 60_000);
}

function deviceStep(input: {
  deviceId: string;
  checkOn?: CheckOn;
  filterType?: FilterType;
}): MonitorStep {
  return MonitorStep.fromJSON({
    _type: "MonitorStep",
    value: {
      id: ObjectID.generate().toString(),
      networkDeviceMonitor: { networkDeviceId: input.deviceId },
      monitorCriteria: {
        _type: "MonitorCriteria",
        value: {
          monitorCriteriaInstanceArray: [
            {
              _type: "MonitorCriteriaInstance",
              value: {
                id: ObjectID.generate().toString(),
                filterCondition: "Any",
                filters: [
                  {
                    checkOn: input.checkOn || CheckOn.SnmpIsOnline,
                    filterType: input.filterType || FilterType.False,
                    value: undefined,
                  },
                ],
                incidents: [],
                alerts: [],
              },
            },
          ],
        },
      },
    },
  } as never);
}

function monitorWith(...steps: Array<MonitorStep>): Monitor {
  const monitor: Monitor = new Monitor(ObjectID.generate());
  monitor.projectId = PROJECT_ID;
  monitor.createdAt = minutesAgo(60 * 24);
  monitor.isArchived = false;
  monitor.disableActiveMonitoring = false;
  const monitorSteps: MonitorSteps = new MonitorSteps();
  monitorSteps.data!.monitorStepsInstanceArray = steps;
  monitor.monitorSteps = monitorSteps;
  return monitor;
}

// What a test changes on a device; `lastPolledAt: undefined` is a device never polled.
type DeviceOverrides = Omit<Partial<NetworkDevice>, "lastPolledAt"> & {
  lastPolledAt?: Date | undefined;
};

function device(overrides: DeviceOverrides = {}): NetworkDevice {
  const value: NetworkDevice = new NetworkDevice(ObjectID.generate());
  value.projectId = PROJECT_ID;
  value.lastPolledAt = minutesAgo(1);
  value.pollingIntervalInMinutes = 5;
  value.isPollingEnabled = true;
  value.probeId = PROBE_ID;
  value.hostname = "10.0.0.1";
  value.createdAt = minutesAgo(60 * 24);
  Object.assign(value, overrides);
  return value;
}

// What the job reads: the devices it is handed and the monitors watching them.
let devices: Array<NetworkDevice> = [];
let monitors: Array<Monitor> = [];
let probes: Array<Probe> = [];
let activeProjects: Array<string> = [];

async function tick(): Promise<void> {
  await mockCapturedJobs[JOB_NAME]!();
}

function evaluated(): Array<ProbeMonitorResponse> {
  return monitorResource.mock.calls.map((call: Array<unknown>) => {
    return call[0] as ProbeMonitorResponse;
  });
}

beforeEach(() => {
  jest.clearAllMocks();
  mockStamps.clear();
  devices = [];
  monitors = [];
  probes = [];
  activeProjects = [PROJECT_ID.toString()];

  (ProjectService.getActiveProjectStatusQuery as jest.Mock).mockReturnValue(
    ACTIVE_PROJECT_QUERY,
  );

  // One page of every device handed to the job, in id order.
  deviceFindBy.mockImplementation(
    async (args: { query: Record<string, unknown> }) => {
      return args.query["_id"] ? [] : devices;
    },
  );

  projectFindBy.mockImplementation(async () => {
    return activeProjects.map((id: string): Project => {
      return new Project(new ObjectID(id));
    });
  });

  probeFindBy.mockImplementation(async () => {
    return probes;
  });

  goneRows.mockResolvedValue([]);

  findMonitors.mockImplementation(
    async (args: { projectId: ObjectID; deviceIds: Array<string> }) => {
      return monitors.filter((monitor: Monitor): boolean => {
        return (
          monitor.projectId!.toString() === args.projectId.toString() &&
          (monitor.monitorSteps?.data?.monitorStepsInstanceArray || []).some(
            (step: MonitorStep): boolean => {
              return args.deviceIds.includes(
                step.data?.networkDeviceMonitor?.networkDeviceId || "",
              );
            },
          )
        );
      });
    },
  );

  monitorResource.mockResolvedValue({});
  tellOnce.mockResolvedValue(true);
});

describe("NetworkDeviceMonitor:CheckStalePolls", () => {
  test("registers to run every five minutes", () => {
    expect(mockCapturedJobs[JOB_NAME]).toBeDefined();
    expect(mockCronOptions[JOB_NAME]).toMatchObject({
      schedule: EVERY_FIVE_MINUTE,
      runOnStartup: false,
    });
  });

  test("reads from the devices whose last poll is older than the shortest stale window, polled ones only, in id order, as root", async () => {
    await tick();

    const read: {
      query: Record<string, unknown>;
      sort: Record<string, unknown>;
      limit: number;
      props: { isRoot: boolean };
      select: Record<string, boolean>;
    } = deviceFindBy.mock.calls[0]![0];

    expect(read.query["isPollingEnabled"]).toBe(true);
    expect(read.query["lastPolledAt"]).toBeDefined();
    expect(read.query["_id"]).toBeUndefined();
    expect(read.sort).toEqual({ _id: "ASC" });
    expect(read.limit).toBe(STALE_DEVICE_PAGE_SIZE);
    expect(read.props.isRoot).toBe(true);
    expect(read.select).toMatchObject({
      lastPolledAt: true,
      pollingIntervalInMinutes: true,
      monitoringMethod: true,
      createdAt: true,
      probeId: true,
      hostname: true,
    });
  });

  test("no longer reads every Network Device monitor: monitors are looked up only for stale devices", async () => {
    devices = [device({ lastPolledAt: minutesAgo(12) })];

    await tick();

    // 12 minutes is within 3 x 5: not stale.
    expect(findMonitors).not.toHaveBeenCalled();
    expect(monitorResource).not.toHaveBeenCalled();
  });

  test("a device whose polls stopped has its monitors evaluated as unreachable, saying why", async () => {
    const stale: NetworkDevice = device({ lastPolledAt: minutesAgo(25) });
    devices = [stale];
    const step: MonitorStep = deviceStep({ deviceId: stale.id!.toString() });
    const monitor: Monitor = monitorWith(step);
    monitors = [monitor];

    await tick();

    expect(evaluated()).toHaveLength(1);
    const response: ProbeMonitorResponse = evaluated()[0]!;
    expect(response.isOnline).toBe(false);
    expect(response.monitorId.toString()).toBe(monitor.id!.toString());
    expect(response.monitorStepId.toString()).toBe(step.id.toString());
    expect(response.projectId.toString()).toBe(PROJECT_ID.toString());
    expect(response.probeId?.toString()).toBe(PROBE_ID.toString());
    expect(response.failureCause).toContain(
      "No poll of this device has arrived for 25 minutes",
    );
    // No walk ran: walk criteria see "not evaluated".
    expect(response.snmpResponse).toBeUndefined();
    /*
     * ...and no echo came back, so the ping's own checks judge it
     * unreachable as the device's do (issue #11071).
     */
    expect(response.pingResponse).toEqual({
      packetsSent: 0,
      packetsReceived: 0,
      packetLossPercent: 100,
      isReachable: false,
    });

    // Looked up by the device, in its project, with the monitor's creation time.
    expect(findMonitors).toHaveBeenCalledTimes(1);
    expect(findMonitors.mock.calls[0]![0]).toMatchObject({
      deviceIds: [stale.id!.toString()],
      select: { createdAt: true },
    });
  });

  /*
   * Issue #11071. A monitor whose Offline is "no answer to ping" - a fleet
   * that always answers ping - says so when its polls stop too, rather
   * than keeping the status of its last poll.
   */
  test("a monitor whose Offline is Device Is Reachable (ICMP) = False is evaluated as unreachable too", async () => {
    const stale: NetworkDevice = device({ lastPolledAt: minutesAgo(25) });
    devices = [stale];
    monitors = [
      monitorWith(
        deviceStep({
          deviceId: stale.id!.toString(),
          checkOn: CheckOn.IcmpIsReachable,
          filterType: FilterType.False,
        }),
      ),
    ];

    await tick();

    expect(evaluated()).toHaveLength(1);
    expect(evaluated()[0]!.pingResponse?.isReachable).toBe(false);
  });

  test("ONCE PER SPELL: the next runs leave it alone while the polls stay away", async () => {
    const stale: NetworkDevice = device({ lastPolledAt: minutesAgo(25) });
    devices = [stale];
    monitors = [monitorWith(deviceStep({ deviceId: stale.id!.toString() }))];

    await tick();
    await tick();
    await tick();

    expect(evaluated()).toHaveLength(1);
  });

  test("a poll ends the spell: when polls stop again, the monitor is evaluated again, once", async () => {
    const stale: NetworkDevice = device({ lastPolledAt: minutesAgo(25) });
    devices = [stale];
    monitors = [monitorWith(deviceStep({ deviceId: stale.id!.toString() }))];

    await tick();
    expect(evaluated()).toHaveLength(1);

    // A poll came, then the polls stopped again.
    stale.lastPolledAt = minutesAgo(16);

    await tick();
    await tick();

    expect(evaluated()).toHaveLength(2);
  });

  test("a probe outage: thousands of devices are evaluated on the first run and none on the next", async () => {
    devices = Array.from({ length: 1500 }, () => {
      return device({ lastPolledAt: minutesAgo(40) });
    });
    monitors = devices.map((each: NetworkDevice): Monitor => {
      return monitorWith(deviceStep({ deviceId: each.id!.toString() }));
    });

    await tick();
    expect(evaluated()).toHaveLength(1500);

    monitorResource.mockClear();
    await tick();
    expect(monitorResource).not.toHaveBeenCalled();
  });

  test("a monitor added to a device mid-spell is evaluated once too", async () => {
    const stale: NetworkDevice = device({ lastPolledAt: minutesAgo(60) });
    devices = [stale];
    monitors = [monitorWith(deviceStep({ deviceId: stale.id!.toString() }))];

    await tick();

    const added: Monitor = monitorWith(
      deviceStep({ deviceId: stale.id!.toString() }),
    );
    monitors.push(added);

    await tick();
    await tick();

    expect(evaluated()).toHaveLength(2);
    expect(evaluated()[1]!.monitorId.toString()).toBe(added.id!.toString());
  });

  test("an evaluation that fails is not recorded, and is tried again on the next run", async () => {
    const stale: NetworkDevice = device({ lastPolledAt: minutesAgo(30) });
    devices = [stale];
    monitors = [monitorWith(deviceStep({ deviceId: stale.id!.toString() }))];
    monitorResource.mockRejectedValueOnce(new Error("database is down"));

    await tick();
    expect(mockedLogger.error).toHaveBeenCalled();

    await tick();
    await tick();

    expect(monitorResource).toHaveBeenCalledTimes(2);
  });

  /*
   * A monitor paused, archived or disabled after the run read it is refused
   * by MonitorResource (issue #8069): logged at debug, never at error, and
   * the run goes on. It is not recorded for the spell, so a monitor that is
   * monitored again while its device is still stale is evaluated then.
   */
  test.each([
    ExceptionMessages.MonitorDisabledBecauseOfManualIncident,
    ExceptionMessages.MonitorDisabledBecauseOfScheduledMaintenanceEvent,
    ExceptionMessages.MonitorDisabled,
    ExceptionMessages.MonitorArchived,
    ExceptionMessages.MonitorNotFound,
  ])(
    "a monitor refused mid-check ('%s') is logged at debug, not error, the others go on, and it is not recorded",
    async (refusal: string) => {
      const first: NetworkDevice = device({ lastPolledAt: minutesAgo(30) });
      const second: NetworkDevice = device({ lastPolledAt: minutesAgo(30) });
      devices = [first, second];
      const paused: Monitor = monitorWith(
        deviceStep({ deviceId: first.id!.toString() }),
      );
      const watching: Monitor = monitorWith(
        deviceStep({ deviceId: second.id!.toString() }),
      );
      monitors = [paused, watching];

      monitorResource.mockImplementation(
        async (response: ProbeMonitorResponse) => {
          if (response.monitorId.toString() === paused.id!.toString()) {
            throw new BadDataException(refusal);
          }

          return {};
        },
      );

      await tick();

      expect(mockedLogger.error).not.toHaveBeenCalled();

      const refusalLines: Array<string> = mockedLogger.debug.mock.calls
        .map((call: Array<unknown>): string => {
          return String(call[0]);
        })
        .filter((line: string): boolean => {
          return line.includes(refusal);
        });

      expect(refusalLines).toHaveLength(1);
      expect(refusalLines[0]).toContain(paused.id!.toString());

      // The other monitor was evaluated and recorded; the refused one was not.
      expect(monitorResource).toHaveBeenCalledTimes(2);
      expect(
        markReported.mock.calls[0]![0].map(
          (report: { monitorId: ObjectID }): string => {
            return report.monitorId.toString();
          },
        ),
      ).toEqual([watching.id!.toString()]);

      // The run's summary counts it apart from the failures.
      const summary: string | undefined = mockedLogger.debug.mock.calls
        .map((call: Array<unknown>): string => {
          return String(call[0]);
        })
        .find((line: string): boolean => {
          return line.includes("whose polls may have stopped");
        });

      expect(summary).toContain("1 no longer monitored, 0 failed");
    },
  );

  test("any other evaluation failure is still logged at error", async () => {
    const stale: NetworkDevice = device({ lastPolledAt: minutesAgo(30) });
    devices = [stale];
    monitors = [monitorWith(deviceStep({ deviceId: stale.id!.toString() }))];
    const failure: Error = new Error("database is down");
    monitorResource.mockRejectedValueOnce(failure);

    await tick();

    expect(mockedLogger.error).toHaveBeenCalledWith(failure, {
      projectId: PROJECT_ID.toString(),
    });
  });

  test("a failure on one monitor does not stop the others", async () => {
    const first: NetworkDevice = device({ lastPolledAt: minutesAgo(30) });
    const second: NetworkDevice = device({ lastPolledAt: minutesAgo(30) });
    devices = [first, second];
    monitors = [
      monitorWith(deviceStep({ deviceId: first.id!.toString() })),
      monitorWith(deviceStep({ deviceId: second.id!.toString() })),
    ];
    monitorResource.mockRejectedValueOnce(new Error("database is down"));

    await tick();

    expect(monitorResource).toHaveBeenCalledTimes(2);
    expect(markReported.mock.calls[0]![0]).toHaveLength(1);
  });

  /*
   * The run goes on past it, and used to end as one that went fine, with
   * the failure only in the log, run after run (#13052).
   */
  test("an evaluation that fails fails the run, once the others were evaluated; a refused one does not", async () => {
    const stale: Array<NetworkDevice> = [0, 1, 2].map(() => {
      return device({ lastPolledAt: minutesAgo(30) });
    });
    devices = stale;
    monitors = stale.map((each: NetworkDevice): Monitor => {
      return monitorWith(deviceStep({ deviceId: each.id!.toString() }));
    });
    const failing: string = monitors[0]!.id!.toString();
    const refused: string = monitors[1]!.id!.toString();

    monitorResource.mockImplementation(
      async (response: ProbeMonitorResponse) => {
        if (response.monitorId.toString() === failing) {
          throw new Error("database is down");
        }

        if (response.monitorId.toString() === refused) {
          throw new BadDataException(ExceptionMessages.MonitorDisabled);
        }

        return {};
      },
    );

    const report: CronRunReport = new CronRunReport();
    await mockCapturedJobs[JOB_NAME]!(JobDeadline.none(), report);

    expect(monitorResource).toHaveBeenCalledTimes(3);
    expect(report.getFailure()?.message).toBe(
      "1 of 3 monitors of devices whose polls stopped failed",
    );

    // The next run evaluates it again, and goes fine.
    monitorResource.mockReset().mockResolvedValue({});
    const nextReport: CronRunReport = new CronRunReport();
    await mockCapturedJobs[JOB_NAME]!(JobDeadline.none(), nextReport);

    expect(nextReport.hasFailed()).toBe(false);
  });

  test("each step on the stale device is evaluated, and the monitor is recorded once", async () => {
    const stale: NetworkDevice = device({ lastPolledAt: minutesAgo(30) });
    const other: NetworkDevice = device({ lastPolledAt: minutesAgo(1) });
    devices = [stale, other];
    monitors = [
      monitorWith(
        deviceStep({ deviceId: stale.id!.toString() }),
        deviceStep({ deviceId: stale.id!.toString() }),
        deviceStep({ deviceId: other.id!.toString() }),
      ),
    ];

    await tick();

    expect(evaluated()).toHaveLength(2);
    expect(markReported.mock.calls[0]![0]).toHaveLength(1);
  });

  test("a device polled on time by its own interval is left to its polls", async () => {
    devices = [
      device({ lastPolledAt: minutesAgo(40), pollingIntervalInMinutes: 60 }),
    ];
    monitors = [
      monitorWith(deviceStep({ deviceId: devices[0]!.id!.toString() })),
    ];

    await tick();

    expect(monitorResource).not.toHaveBeenCalled();
  });

  test("a device with polling turned off, or monitor-backed, is left alone", async () => {
    devices = [
      device({ lastPolledAt: minutesAgo(600), isPollingEnabled: false }),
      device({ lastPolledAt: undefined, monitoringMethod: "Monitor" }),
    ];
    monitors = devices.map((each: NetworkDevice): Monitor => {
      return monitorWith(deviceStep({ deviceId: each.id!.toString() }));
    });

    await tick();

    expect(monitorResource).not.toHaveBeenCalled();
  });

  test("a device never polled is stale only once the newer of it and the monitor has existed long enough", async () => {
    const neverPolled: NetworkDevice = device({
      lastPolledAt: undefined,
      createdAt: minutesAgo(60),
    });
    devices = [neverPolled];
    const fresh: Monitor = monitorWith(
      deviceStep({ deviceId: neverPolled.id!.toString() }),
    );
    fresh.createdAt = minutesAgo(5);
    const old: Monitor = monitorWith(
      deviceStep({ deviceId: neverPolled.id!.toString() }),
    );
    monitors = [fresh, old];

    await tick();

    expect(evaluated()).toHaveLength(1);
    expect(evaluated()[0]!.monitorId.toString()).toBe(old.id!.toString());
    expect(evaluated()[0]!.failureCause).toContain("has not been polled");
  });

  test("a paused monitor, or a step that cannot say unreachable, is not evaluated", async () => {
    const stale: NetworkDevice = device({ lastPolledAt: minutesAgo(600) });
    devices = [stale];
    const paused: Monitor = monitorWith(
      deviceStep({ deviceId: stale.id!.toString() }),
    );
    paused.disableActiveMonitoring = true;
    const walkOnly: Monitor = monitorWith(
      deviceStep({
        deviceId: stale.id!.toString(),
        checkOn: CheckOn.SnmpWalkIsSucceeding,
        filterType: FilterType.False,
      }),
    );
    monitors = [paused, walkOnly];

    await tick();

    expect(monitorResource).not.toHaveBeenCalled();
    expect(markReported).not.toHaveBeenCalled();
  });

  test("a device in a project that is not active is left alone, and the project is read once per run", async () => {
    const stale: NetworkDevice = device({ lastPolledAt: minutesAgo(600) });
    const alsoStale: NetworkDevice = device({ lastPolledAt: minutesAgo(600) });
    devices = [stale, alsoStale];
    monitors = devices.map((each: NetworkDevice): Monitor => {
      return monitorWith(deviceStep({ deviceId: each.id!.toString() }));
    });
    activeProjects = [];

    await tick();

    expect(monitorResource).not.toHaveBeenCalled();
    expect(projectFindBy).toHaveBeenCalledTimes(1);
    expect(projectFindBy.mock.calls[0]![0].query).toMatchObject(
      ACTIVE_PROJECT_QUERY,
    );
  });

  test("devices are read page after page, each asked after the last one's id, in one pass", async () => {
    /*
     * In id order, as the database reads them: the second page's device
     * comes after the first page's last (a page that did not move on
     * fails the run, #12930).
     */
    const devices: Array<NetworkDevice> = Array.from(
      { length: STALE_DEVICE_PAGE_SIZE + 1 },
      () => {
        return device({ lastPolledAt: minutesAgo(1) });
      },
    ).sort((a: NetworkDevice, b: NetworkDevice) => {
      const aId: string = a.id!.toString();
      const bId: string = b.id!.toString();

      return aId < bId ? -1 : aId > bId ? 1 : 0;
    });
    const pageOne: Array<NetworkDevice> = devices.slice(
      0,
      STALE_DEVICE_PAGE_SIZE,
    );
    const last: NetworkDevice = pageOne[pageOne.length - 1]!;
    const pageTwo: Array<NetworkDevice> = devices.slice(STALE_DEVICE_PAGE_SIZE);

    deviceFindBy.mockImplementation(
      async (args: { query: Record<string, unknown> }) => {
        return args.query["_id"] ? pageTwo : pageOne;
      },
    );

    await tick();

    expect(deviceFindBy).toHaveBeenCalledTimes(2);
    expect(
      JSON.stringify(deviceFindBy.mock.calls[1]![0].query["_id"]),
    ).toContain(last.id!.toString());
  });

  test("a monitor watching a device that no longer exists is evaluated once, saying so", async () => {
    const goneDeviceId: string = ObjectID.generate().toString();
    const monitor: Monitor = monitorWith(
      deviceStep({ deviceId: goneDeviceId }),
    );
    monitors = [monitor];
    goneRows.mockImplementation(async (args: { afterId?: ObjectID }) => {
      return args.afterId
        ? []
        : [
            {
              id: ObjectID.generate(),
              monitorId: monitor.id!,
              networkDeviceId: new ObjectID(goneDeviceId),
              projectId: PROJECT_ID,
            },
          ];
    });

    await tick();
    await tick();

    expect(evaluated()).toHaveLength(1);
    expect(evaluated()[0]!.failureCause).toBe(
      "The network device this monitor watches no longer exists, so nothing polls it.",
    );
    expect(evaluated()[0]!.probeId).toBeUndefined();
  });

  test("a run whose deadline has passed reads nothing more, and the next run starts over", async () => {
    const stale: NetworkDevice = device({ lastPolledAt: minutesAgo(600) });
    devices = [stale];
    monitors = [monitorWith(deviceStep({ deviceId: stale.id!.toString() }))];

    const passed: JobDeadline = new JobDeadline();
    passed.end();
    await mockCapturedJobs[JOB_NAME]!(passed);

    expect(deviceFindBy).not.toHaveBeenCalled();
    expect(monitorResource).not.toHaveBeenCalled();

    await tick();
    expect(monitorResource).toHaveBeenCalledTimes(1);
  });

  test("a deadline that passes between pages stops the run at the next page", async () => {
    const deadline: JobDeadline = new JobDeadline();
    const pageOne: Array<NetworkDevice> = Array.from(
      { length: STALE_DEVICE_PAGE_SIZE },
      () => {
        return device({ lastPolledAt: minutesAgo(1) });
      },
    );

    deviceFindBy.mockImplementation(async () => {
      deadline.end();
      return pageOne;
    });

    await mockCapturedJobs[JOB_NAME]!(deadline);

    expect(deviceFindBy).toHaveBeenCalledTimes(1);
    expect(goneRows).not.toHaveBeenCalled();
  });

  test("a stamp that cannot be written is logged; the evaluations stand", async () => {
    const stale: NetworkDevice = device({ lastPolledAt: minutesAgo(30) });
    devices = [stale];
    monitors = [monitorWith(deviceStep({ deviceId: stale.id!.toString() }))];
    markReported.mockRejectedValueOnce(new Error("Redis went away"));

    await tick();

    expect(monitorResource).toHaveBeenCalledTimes(1);
    expect(mockedLogger.error).toHaveBeenCalled();
  });

  test("a deadline that passes mid-page stops evaluating, stamps completed monitors, and the next run finishes the rest", async () => {
    const totalDevices: number = STALE_POLL_EVALUATION_CONCURRENCY * 4;
    devices = Array.from({ length: totalDevices }, () => {
      return device({ lastPolledAt: minutesAgo(45) });
    });
    monitors = devices.map((each: NetworkDevice): Monitor => {
      return monitorWith(deviceStep({ deviceId: each.id!.toString() }));
    });

    const deadline: JobDeadline = new JobDeadline();
    let started: number = 0;

    monitorResource.mockImplementation(async () => {
      started++;
      if (started === 3) {
        deadline.end();
      }
      return {};
    });

    await mockCapturedJobs[JOB_NAME]!(deadline);

    const evaluatedFirstRun: number = monitorResource.mock.calls.length;
    /*
     * Only the workers already in flight when the deadline passed finish; the
     * remaining items in the page are never started.
     */
    expect(evaluatedFirstRun).toBeGreaterThanOrEqual(3);
    expect(evaluatedFirstRun).toBeLessThan(totalDevices);
    expect(goneRows).not.toHaveBeenCalled();

    // Completed evaluations from the interrupted page were checkpointed.
    expect(mockStamps.size).toBe(evaluatedFirstRun);

    const summary: string | undefined = mockedLogger.debug.mock.calls
      .map((call: Array<unknown>): string => {
        return String(call[0]);
      })
      .find((line: string): boolean => {
        return line.includes("whose polls may have stopped");
      });

    expect(summary).toContain("stopped at the job's deadline");

    // Next run skips already-checkpointed monitors and evaluates only the rest.
    monitorResource.mockClear();
    monitorResource.mockResolvedValue({});

    await tick();

    expect(monitorResource).toHaveBeenCalledTimes(
      totalDevices - evaluatedFirstRun,
    );
    expect(mockStamps.size).toBe(totalDevices);
  });

  test("completed stale-poll stamps are flushed incrementally in bounded batches within a page", async () => {
    const totalDevices: number = STALE_POLL_REPORT_FLUSH_BATCH_SIZE * 2 + 10;
    devices = Array.from({ length: totalDevices }, () => {
      return device({ lastPolledAt: minutesAgo(45) });
    });
    monitors = devices.map((each: NetworkDevice): Monitor => {
      return monitorWith(deviceStep({ deviceId: each.id!.toString() }));
    });

    await tick();

    expect(monitorResource).toHaveBeenCalledTimes(totalDevices);
    expect(markReported.mock.calls.length).toBeGreaterThanOrEqual(3);

    const stampedTotal: number = markReported.mock.calls.reduce(
      (sum: number, call: Array<unknown>): number => {
        return sum + (call[0] as Array<unknown>).length;
      },
      0,
    );

    expect(stampedTotal).toBe(totalDevices);
    expect(mockStamps.size).toBe(totalDevices);
  });

  test("a deadline that passes between steps of a multi-step monitor stops without stamping it as fully evaluated", async () => {
    const stale: NetworkDevice = device({ lastPolledAt: minutesAgo(45) });
    devices = [stale];
    monitors = [
      monitorWith(
        deviceStep({ deviceId: stale.id!.toString() }),
        deviceStep({ deviceId: stale.id!.toString() }),
      ),
    ];

    const deadline: JobDeadline = new JobDeadline();
    monitorResource.mockImplementationOnce(async () => {
      deadline.end();
      return {};
    });

    await mockCapturedJobs[JOB_NAME]!(deadline);

    expect(monitorResource).toHaveBeenCalledTimes(1);
    expect(mockStamps.size).toBe(0);

    // Next run evaluates both steps and records the monitor.
    monitorResource.mockClear();
    monitorResource.mockResolvedValue({});

    await tick();

    expect(monitorResource).toHaveBeenCalledTimes(2);
    expect(mockStamps.size).toBe(1);
  });

  test("a deadline that passes mid-page during gone-device evaluation stops and checkpoints completed monitors", async () => {
    const totalGone: number = STALE_POLL_EVALUATION_CONCURRENCY * 3;
    const rows: Array<{
      id: ObjectID;
      monitorId: ObjectID;
      networkDeviceId: ObjectID;
      projectId: ObjectID;
    }> = [];

    for (let i: number = 0; i < totalGone; i++) {
      const goneDeviceId: ObjectID = ObjectID.generate();
      const monitor: Monitor = monitorWith(
        deviceStep({ deviceId: goneDeviceId.toString() }),
      );
      monitors.push(monitor);
      rows.push({
        id: ObjectID.generate(),
        monitorId: monitor.id!,
        networkDeviceId: goneDeviceId,
        projectId: PROJECT_ID,
      });
    }

    goneRows.mockImplementation(async (args: { afterId?: ObjectID }) => {
      return args.afterId ? [] : rows;
    });

    const deadline: JobDeadline = new JobDeadline();
    let started: number = 0;

    monitorResource.mockImplementation(async () => {
      started++;
      if (started === 2) {
        deadline.end();
      }
      return {};
    });

    await mockCapturedJobs[JOB_NAME]!(deadline);

    const evaluatedFirstRun: number = monitorResource.mock.calls.length;
    expect(evaluatedFirstRun).toBeGreaterThanOrEqual(2);
    expect(evaluatedFirstRun).toBeLessThan(totalGone);
    expect(mockStamps.size).toBe(evaluatedFirstRun);

    monitorResource.mockClear();
    monitorResource.mockResolvedValue({});

    await tick();

    expect(monitorResource).toHaveBeenCalledTimes(
      totalGone - evaluatedFirstRun,
    );
    expect(mockStamps.size).toBe(totalGone);
  });

  test("keeps page size bounded so one page cannot monopolize the worker window", () => {
    expect(STALE_DEVICE_PAGE_SIZE).toBe(200);
    expect(STALE_POLL_REPORT_FLUSH_BATCH_SIZE).toBe(25);
  });

  test("a deadline that passes after loading active projects skips monitor lookup and evaluation", async () => {
    const stale: NetworkDevice = device({ lastPolledAt: minutesAgo(45) });
    devices = [stale];
    monitors = [monitorWith(deviceStep({ deviceId: stale.id!.toString() }))];

    const deadline: JobDeadline = new JobDeadline();
    projectFindBy.mockImplementationOnce(async () => {
      deadline.end();
      return [new Project(PROJECT_ID)];
    });

    await mockCapturedJobs[JOB_NAME]!(deadline);

    expect(findMonitors).not.toHaveBeenCalled();
    expect(getReported).not.toHaveBeenCalled();
    expect(monitorResource).not.toHaveBeenCalled();
    expect(goneRows).not.toHaveBeenCalled();
  });

  test("a deadline that passes between project monitor lookups stops before scanning remaining projects", async () => {
    const projectA: ObjectID = ObjectID.generate();
    const projectB: ObjectID = ObjectID.generate();
    const deviceA: NetworkDevice = device({
      projectId: projectA,
      lastPolledAt: minutesAgo(45),
    });
    const deviceB: NetworkDevice = device({
      projectId: projectB,
      lastPolledAt: minutesAgo(45),
    });
    devices = [deviceA, deviceB];
    activeProjects = [projectA.toString(), projectB.toString()];

    const monA: Monitor = monitorWith(
      deviceStep({ deviceId: deviceA.id!.toString() }),
    );
    monA.projectId = projectA;
    const monB: Monitor = monitorWith(
      deviceStep({ deviceId: deviceB.id!.toString() }),
    );
    monB.projectId = projectB;
    monitors = [monA, monB];

    const deadline: JobDeadline = new JobDeadline();
    findMonitors.mockImplementationOnce(async () => {
      deadline.end();
      return [monA];
    });

    await mockCapturedJobs[JOB_NAME]!(deadline);

    expect(findMonitors).toHaveBeenCalledTimes(1);
    expect(getReported).not.toHaveBeenCalled();
    expect(monitorResource).not.toHaveBeenCalled();
  });

  test("a deadline that passes during getReported stops before starting any evaluations", async () => {
    const stale: NetworkDevice = device({ lastPolledAt: minutesAgo(45) });
    devices = [stale];
    monitors = [monitorWith(deviceStep({ deviceId: stale.id!.toString() }))];

    const deadline: JobDeadline = new JobDeadline();
    getReported.mockImplementationOnce(async () => {
      deadline.end();
      return new Set<string>();
    });

    await mockCapturedJobs[JOB_NAME]!(deadline);

    expect(getReported).toHaveBeenCalledTimes(1);
    expect(monitorResource).not.toHaveBeenCalled();
    expect(markReported).not.toHaveBeenCalled();
  });

  test("an incremental flush failure logs the error and does not prevent subsequent batches from checkpointing", async () => {
    const totalDevices: number = STALE_POLL_REPORT_FLUSH_BATCH_SIZE * 2 + 5;
    devices = Array.from({ length: totalDevices }, () => {
      return device({ lastPolledAt: minutesAgo(45) });
    });
    monitors = devices.map((each: NetworkDevice): Monitor => {
      return monitorWith(deviceStep({ deviceId: each.id!.toString() }));
    });

    // Fail the very first incremental batch flush; later batches succeed.
    markReported.mockRejectedValueOnce(new Error("Valkey transient error"));

    await tick();

    expect(monitorResource).toHaveBeenCalledTimes(totalDevices);
    expect(mockedLogger.error).toHaveBeenCalled();
    // Subsequent batches were still flushed and recorded.
    expect(mockStamps.size).toBeGreaterThanOrEqual(
      totalDevices - STALE_POLL_REPORT_FLUSH_BATCH_SIZE,
    );
    expect(mockStamps.size).toBeLessThan(totalDevices);

    // Next run retries only the monitors whose batch failed to record.
    const missed: number = totalDevices - mockStamps.size;
    monitorResource.mockClear();

    await tick();

    expect(monitorResource).toHaveBeenCalledTimes(missed);
    expect(mockStamps.size).toBe(totalDevices);
  });

  test("mixed succeeded, refused, failed, and deadline-skipped monitors only checkpoint succeeded ones", async () => {
    const totalDevices: number = STALE_POLL_EVALUATION_CONCURRENCY * 3;
    devices = Array.from({ length: totalDevices }, () => {
      return device({ lastPolledAt: minutesAgo(45) });
    });
    monitors = devices.map((each: NetworkDevice): Monitor => {
      return monitorWith(deviceStep({ deviceId: each.id!.toString() }));
    });

    const refusedId: string = monitors[0]!.id!.toString();
    const failedId: string = monitors[1]!.id!.toString();
    const deadline: JobDeadline = new JobDeadline();
    let succeededCount: number = 0;

    monitorResource.mockImplementation(
      async (response: ProbeMonitorResponse) => {
        const id: string = response.monitorId.toString();

        if (id === refusedId) {
          throw new BadDataException(ExceptionMessages.MonitorDisabled);
        }

        if (id === failedId) {
          throw new Error("database connection reset");
        }

        succeededCount++;

        if (succeededCount === 4) {
          deadline.end();
        }

        return {};
      },
    );

    await mockCapturedJobs[JOB_NAME]!(deadline);

    // Neither refused nor failed monitors are stamped.
    expect(
      Array.from(mockStamps.keys()).some((k: string): boolean => {
        return k.startsWith(`${refusedId}:`) || k.startsWith(`${failedId}:`);
      }),
    ).toBe(false);
    // Every monitor that succeeded before the deadline IS stamped.
    expect(mockStamps.size).toBe(succeededCount);
    expect(succeededCount).toBeGreaterThanOrEqual(4);
    expect(succeededCount).toBeLessThan(totalDevices - 2);
  });

  test("drains a multi-page backlog cleanly across runs when a deadline fires mid-page-2 with zero duplicates", async () => {
    const totalDevices: number = STALE_DEVICE_PAGE_SIZE * 2 + 50;
    devices = Array.from({ length: totalDevices }, () => {
      return device({ lastPolledAt: minutesAgo(60) });
    }).sort((a: NetworkDevice, b: NetworkDevice) => {
      const aId: string = a.id!.toString();
      const bId: string = b.id!.toString();
      return aId < bId ? -1 : aId > bId ? 1 : 0;
    });
    monitors = devices.map((each: NetworkDevice): Monitor => {
      return monitorWith(deviceStep({ deviceId: each.id!.toString() }));
    });

    // Paginate by cursor id just like Postgres does.
    deviceFindBy.mockImplementation(
      async (args: {
        query: Record<string, unknown>;
        limit: number;
      }): Promise<Array<NetworkDevice>> => {
        const afterRaw:
          | { objectLiteralParameters?: Record<string, string> }
          | undefined = args.query["_id"] as
          | { objectLiteralParameters?: Record<string, string> }
          | undefined;
        const afterId: string | undefined = afterRaw?.objectLiteralParameters
          ? Object.values(afterRaw.objectLiteralParameters)[0]
          : undefined;
        const matching: Array<NetworkDevice> = afterId
          ? devices.filter((each: NetworkDevice): boolean => {
              return each.id!.toString() > afterId;
            })
          : devices;
        return matching.slice(0, args.limit);
      },
    );

    const deadline: JobDeadline = new JobDeadline();
    const evaluatedIdsRun1: Set<string> = new Set();

    monitorResource.mockImplementation(
      async (response: ProbeMonitorResponse) => {
        evaluatedIdsRun1.add(response.monitorId.toString());
        // Let page 1 finish completely, then fire deadline partway into page 2.
        if (evaluatedIdsRun1.size === STALE_DEVICE_PAGE_SIZE + 30) {
          deadline.end();
        }
        return {};
      },
    );

    await mockCapturedJobs[JOB_NAME]!(deadline);

    // Page 3 was never read on run 1.
    expect(deviceFindBy).toHaveBeenCalledTimes(2);
    expect(evaluatedIdsRun1.size).toBeGreaterThanOrEqual(
      STALE_DEVICE_PAGE_SIZE + 30,
    );
    expect(evaluatedIdsRun1.size).toBeLessThan(totalDevices);
    expect(mockStamps.size).toBe(evaluatedIdsRun1.size);

    // Run 2 drains the remaining monitors across page 2 and page 3 without re-evaluating any from run 1.
    const evaluatedIdsRun2: Set<string> = new Set();
    monitorResource.mockImplementation(
      async (response: ProbeMonitorResponse) => {
        const id: string = response.monitorId.toString();
        expect(evaluatedIdsRun1.has(id)).toBe(false);
        evaluatedIdsRun2.add(id);
        return {};
      },
    );

    await tick();

    expect(evaluatedIdsRun1.size + evaluatedIdsRun2.size).toBe(totalDevices);
    expect(mockStamps.size).toBe(totalDevices);

    // Run 3 finds every monitor already reported for this spell.
    monitorResource.mockClear();
    await tick();
    expect(monitorResource).not.toHaveBeenCalled();
  });

  test("a deadline firing between pages of gone-device rows checkpoints page 1 and resumes page 2 next run", async () => {
    type GoneRow = {
      id: ObjectID;
      monitorId: ObjectID;
      networkDeviceId: ObjectID;
      projectId: ObjectID;
    };

    const makeGoneBatch: (count: number) => Array<GoneRow> = (
      count: number,
    ): Array<GoneRow> => {
      return Array.from({ length: count }, (): GoneRow => {
        const goneDeviceId: ObjectID = ObjectID.generate();
        const monitor: Monitor = monitorWith(
          deviceStep({ deviceId: goneDeviceId.toString() }),
        );
        monitors.push(monitor);
        return {
          id: ObjectID.generate(),
          monitorId: monitor.id!,
          networkDeviceId: goneDeviceId,
          projectId: PROJECT_ID,
        };
      });
    };

    const page1: Array<GoneRow> = makeGoneBatch(STALE_DEVICE_PAGE_SIZE);
    const page2: Array<GoneRow> = makeGoneBatch(5);

    const deadline: JobDeadline = new JobDeadline();
    let gonePagesRequested: number = 0;

    goneRows.mockImplementation(async (args: { afterId?: ObjectID }) => {
      gonePagesRequested++;
      if (!args.afterId) {
        return page1;
      }
      return page2;
    });

    monitorResource.mockImplementation(async () => {
      // End deadline as soon as the final item of page 1 runs.
      if (monitorResource.mock.calls.length === STALE_DEVICE_PAGE_SIZE) {
        deadline.end();
      }
      return {};
    });

    await mockCapturedJobs[JOB_NAME]!(deadline);

    expect(gonePagesRequested).toBe(1);
    expect(mockStamps.size).toBe(STALE_DEVICE_PAGE_SIZE);

    // Next run skips page 1's stamped monitors and evaluates page 2's 5 monitors.
    monitorResource.mockClear();
    monitorResource.mockResolvedValue({});

    await tick();

    expect(monitorResource).toHaveBeenCalledTimes(5);
    expect(mockStamps.size).toBe(STALE_DEVICE_PAGE_SIZE + 5);
  });

  test("concurrent incremental flushes never submit duplicate stamps for the same monitor", async () => {
    const totalDevices: number = STALE_POLL_REPORT_FLUSH_BATCH_SIZE * 3 + 7;
    devices = Array.from({ length: totalDevices }, () => {
      return device({ lastPolledAt: minutesAgo(45) });
    });
    monitors = devices.map((each: NetworkDevice): Monitor => {
      return monitorWith(deviceStep({ deviceId: each.id!.toString() }));
    });

    // Yield inside markReported so multiple concurrent workers can race across flush boundaries.
    const seenKeys: Array<string> = [];
    markReported.mockImplementation(
      async (
        reports: Array<{
          monitorId: ObjectID;
          deviceId: string;
          spell: string;
        }>,
      ) => {
        await Promise.resolve();
        for (const report of reports) {
          const key: string = `${report.monitorId.toString()}:${report.deviceId}`;
          seenKeys.push(key);
          mockStamps.set(key, report.spell);
        }
      },
    );

    await tick();

    expect(seenKeys).toHaveLength(totalDevices);
    expect(new Set(seenKeys).size).toBe(totalDevices);
  });

  test("honors ReceivingCoverage.getSilenceCutoff outage grace so upgrades/restarts/lag do not mass-flag healthy devices offline (#12027)", async () => {
    const polledBeforeOutage: NetworkDevice = device({
      pollingIntervalInMinutes: 5, // stale window = 15 min
      lastPolledAt: minutesAgo(20), // wall-clock stale (20 >= 15), but inside a 15-min OneUptime outage
    });
    const genuinelyStale: NetworkDevice = device({
      pollingIntervalInMinutes: 5, // stale window = 15 min
      lastPolledAt: minutesAgo(40), // stale even after excluding the 15-min OneUptime outage
    });
    devices = [polledBeforeOutage, genuinelyStale];
    monitors = [
      monitorWith(deviceStep({ deviceId: polledBeforeOutage.id!.toString() })),
      monitorWith(deviceStep({ deviceId: genuinelyStale.id!.toString() })),
    ];

    // Simulate a 15-minute OneUptime receiving outage: cutoff shifts back 15 extra minutes.
    const cutoffSpy: jest.SpyInstance = jest
      .spyOn(ReceivingCoverage, "getSilenceCutoff")
      .mockImplementation(
        async (args: {
          silenceInMinutes: number;
          now?: Date | undefined;
        }): Promise<Date> => {
          const base: Date = args.now || new Date();
          return new Date(
            base.getTime() - (args.silenceInMinutes + 15) * 60_000,
          );
        },
      );

    await tick();

    expect(cutoffSpy).toHaveBeenCalledWith(
      expect.objectContaining({ silenceInMinutes: 10 }),
    );
    expect(cutoffSpy).toHaveBeenCalledWith(
      expect.objectContaining({ silenceInMinutes: 15 }),
    );
    // Only the genuinely stale device is evaluated; the one polled before the outage is protected.
    expect(monitorResource).toHaveBeenCalledTimes(1);
    const evaluatedResponse: ProbeMonitorResponse = monitorResource.mock
      .calls[0]![0] as ProbeMonitorResponse;
    expect(evaluatedResponse.monitorId.toString()).toBe(
      monitors[1]!.id!.toString(),
    );
  });

  test("attributes stale polls to a Disconnected assigned probe and caches probe lookup per sweep (#11880)", async () => {
    const staleA: NetworkDevice = device({ lastPolledAt: minutesAgo(30) });
    const staleB: NetworkDevice = device({ lastPolledAt: minutesAgo(35) });
    devices = [staleA, staleB];
    monitors = [
      monitorWith(deviceStep({ deviceId: staleA.id!.toString() })),
      monitorWith(deviceStep({ deviceId: staleB.id!.toString() })),
    ];

    const disconnectedProbe: Probe = new Probe(PROBE_ID);
    disconnectedProbe.name = "Edge-Site-Probe";
    disconnectedProbe.connectionStatus = ProbeConnectionStatus.Disconnected;
    disconnectedProbe.lastAlive = minutesAgo(28);
    probes = [disconnectedProbe];

    await tick();

    expect(evaluated()).toHaveLength(2);
    // Looked up once for both devices sharing PROBE_ID.
    expect(probeFindBy).toHaveBeenCalledTimes(1);
    for (const response of evaluated()) {
      expect(response.failureCause).toContain(
        'Assigned probe "Edge-Site-Probe" is disconnected',
      );
      expect(response.failureCause).toContain(
        "Check that the probe is running and able to reach OneUptime.",
      );
    }
  });

  test("attributes stale polls to a Connected probe falling behind on device polls (#11880)", async () => {
    const stale: NetworkDevice = device({ lastPolledAt: minutesAgo(30) });
    devices = [stale];
    monitors = [monitorWith(deviceStep({ deviceId: stale.id!.toString() }))];

    const behindProbe: Probe = new Probe(PROBE_ID);
    behindProbe.name = "Core-SNMP-Probe";
    behindProbe.connectionStatus = ProbeConnectionStatus.Connected;
    behindProbe.lastAlive = minutesAgo(1);
    behindProbe.devicePollsLateSince = minutesAgo(25);
    behindProbe.devicePollsLastLateDueAt = minutesAgo(20);
    probes = [behindProbe];

    await tick();

    expect(evaluated()).toHaveLength(1);
    expect(evaluated()[0]!.failureCause).toContain(
      'Assigned probe "Core-SNMP-Probe" is connected but falling behind on its network device polls',
    );
    expect(evaluated()[0]!.failureCause).toContain(
      "PROBE_NETWORK_DEVICE_POLL_CONCURRENCY",
    );
  });

  /*
   * Whether its probe is behind decides whether a device waits for it, so a
   * device whose probe cannot be read is not called unreachable on a guess:
   * it is left for the next run, five minutes on, which reads the probe
   * again.
   */
  test("a device whose probe cannot be read is left for the next run, which reads the probe again (#11880)", async () => {
    const stale: NetworkDevice = device({ lastPolledAt: minutesAgo(30) });
    devices = [stale];
    monitors = [monitorWith(deviceStep({ deviceId: stale.id!.toString() }))];
    probeFindBy.mockRejectedValueOnce(new Error("probe table timeout"));

    const firstRun: StalePollSweepResult = await checkStalePolls({
      now: new Date(),
      deadline: JobDeadline.none(),
    });

    expect(monitorResource).not.toHaveBeenCalled();
    expect(mockStamps.size).toBe(0);
    expect(firstRun.probeUnread).toBe(1);
    expect(mockedLogger.error).toHaveBeenCalled();

    await tick();

    expect(evaluated()).toHaveLength(1);
    expect(evaluated()[0]!.failureCause).toContain(
      "Its probe may be down or disconnected",
    );
  });
});

/*
 * A probe that cannot keep up polls the longest-waiting device first and the
 * rest wait their turn. A customer's devices, answering ping from every
 * probe replica, went offline for twenty minutes at a time - 32 incidents a
 * month on one device - because a 5-minute device whose probe was behind
 * was called unreachable at fifteen. Now a device waits as long as its
 * probe is behind, plus five minutes: its monitors keep their status, page
 * nobody, and the probe's owners are told once. What counts as waiting is
 * pinned in Common (NetworkDeviceStalePoll.test.ts); this pins the job.
 */
describe("NetworkDeviceMonitor:CheckStalePolls while a device's probe is behind", () => {
  // A connected probe whose device polls are `behindByMinutes` behind.
  function behindProbe(input: {
    behindByMinutes: number;
    lateSinceMinutesAgo?: number;
  }): Probe {
    const lastLateAt: Date = new Date();
    const probe: Probe = new Probe(PROBE_ID);
    probe.name = "Core-SNMP-Probe";
    probe.connectionStatus = ProbeConnectionStatus.Connected;
    probe.lastAlive = minutesAgo(1);
    probe.devicePollsLateSince = minutesAgo(input.lateSinceMinutesAgo ?? 40);
    probe.devicePollsLastLateAt = lastLateAt;
    probe.devicePollsLastLateDueAt = new Date(
      lastLateAt.getTime() - input.behindByMinutes * 60_000,
    );
    return probe;
  }

  function onTimeProbe(
    connectionStatus: ProbeConnectionStatus = ProbeConnectionStatus.Connected,
  ): Probe {
    const probe: Probe = new Probe(PROBE_ID);
    probe.name = "Core-SNMP-Probe";
    probe.connectionStatus = connectionStatus;
    probe.lastAlive = minutesAgo(
      connectionStatus === ProbeConnectionStatus.Connected ? 1 : 4,
    );
    return probe;
  }

  async function run(): Promise<StalePollSweepResult> {
    return await checkStalePolls({
      now: new Date(),
      deadline: JobDeadline.none(),
    });
  }

  let cutoffSpy: jest.SpyInstance;

  beforeEach(() => {
    // OneUptime was receiving throughout: silence is measured on the wall clock.
    cutoffSpy = jest
      .spyOn(ReceivingCoverage, "getSilenceCutoff")
      .mockImplementation(
        async (args: {
          silenceInMinutes: number;
          now?: Date | undefined;
        }): Promise<Date> => {
          const base: Date = args.now || new Date();
          return new Date(base.getTime() - args.silenceInMinutes * 60_000);
        },
      );
  });

  afterEach(() => {
    cutoffSpy.mockRestore();
  });

  test("the customer's device - 21 minutes without a poll on a 5-minute interval, its probe 16 minutes behind - is not evaluated: its monitors keep their status, and the probe's owners are told", async () => {
    const waiting: NetworkDevice = device({ lastPolledAt: minutesAgo(21) });
    devices = [waiting];
    monitors = [monitorWith(deviceStep({ deviceId: waiting.id!.toString() }))];
    probes = [behindProbe({ behindByMinutes: 16 })];

    const result: StalePollSweepResult = await run();

    expect(monitorResource).not.toHaveBeenCalled();
    // Not stamped: a later run evaluates it if the probe disconnects.
    expect(markReported).not.toHaveBeenCalled();
    expect(mockStamps.size).toBe(0);

    expect(tellOnce).toHaveBeenCalledTimes(1);
    expect(tellOnce.mock.calls[0]![0]).toMatchObject({
      probeId: PROBE_ID,
      waitingDeviceCount: 1,
      probe: {
        name: "Core-SNMP-Probe",
        connectionStatus: ProbeConnectionStatus.Connected,
      },
    });

    expect(result).toMatchObject({
      staleDevices: 1,
      waitingForProbe: 1,
      probesTold: 1,
      probeUnread: 0,
      evaluated: 0,
    });
  });

  test("a probe's waiting devices are counted once each, however many monitors watch them, in one notice", async () => {
    const first: NetworkDevice = device({ lastPolledAt: minutesAgo(21) });
    const second: NetworkDevice = device({ lastPolledAt: minutesAgo(30) });
    devices = [first, second];
    monitors = [
      monitorWith(deviceStep({ deviceId: first.id!.toString() })),
      monitorWith(deviceStep({ deviceId: first.id!.toString() })),
      monitorWith(
        deviceStep({ deviceId: second.id!.toString() }),
        deviceStep({
          deviceId: second.id!.toString(),
          checkOn: CheckOn.IcmpIsReachable,
        }),
      ),
    ];
    probes = [behindProbe({ behindByMinutes: 20 })];

    const result: StalePollSweepResult = await run();

    expect(monitorResource).not.toHaveBeenCalled();
    expect(tellOnce).toHaveBeenCalledTimes(1);
    expect(tellOnce.mock.calls[0]![0].waitingDeviceCount).toBe(2);
    expect(result.waitingForProbe).toBe(2);
  });

  test("whether the owners were told already is the notice's to say: the job asks on every run its devices wait", async () => {
    const waiting: NetworkDevice = device({ lastPolledAt: minutesAgo(21) });
    devices = [waiting];
    monitors = [monitorWith(deviceStep({ deviceId: waiting.id!.toString() }))];
    probes = [behindProbe({ behindByMinutes: 16 })];
    tellOnce.mockResolvedValue(false);

    expect((await run()).probesTold).toBe(0);
    expect((await run()).probesTold).toBe(0);

    expect(tellOnce).toHaveBeenCalledTimes(2);
    expect(monitorResource).not.toHaveBeenCalled();
  });

  test("a device the backlog does not explain is evaluated as unreachable, saying so, and nobody is told the probe is behind", async () => {
    const lost: NetworkDevice = device({ lastPolledAt: minutesAgo(60) });
    devices = [lost];
    monitors = [monitorWith(deviceStep({ deviceId: lost.id!.toString() }))];
    // 5 minutes behind: a 5-minute device may wait 15 + 5 + 5 = 25 minutes.
    probes = [behindProbe({ behindByMinutes: 5 })];

    await tick();

    expect(evaluated()).toHaveLength(1);
    expect(evaluated()[0]!.isOnline).toBe(false);
    expect(evaluated()[0]!.failureCause).toContain(
      "No poll of this device has arrived for 60 minutes",
    );
    expect(evaluated()[0]!.failureCause).toContain(
      'Assigned probe "Core-SNMP-Probe" is connected and 5 minutes behind on its network device polls',
    );
    expect(evaluated()[0]!.failureCause).toContain(
      "which does not explain a wait this long",
    );
    expect(tellOnce).not.toHaveBeenCalled();
  });

  test("a device past its probe's backlog is measured in receiving time against the longer wait", async () => {
    const lost: NetworkDevice = device({ lastPolledAt: minutesAgo(60) });
    devices = [lost];
    monitors = [monitorWith(deviceStep({ deviceId: lost.id!.toString() }))];
    // 20 minutes behind: 15 + 20 + 5 = 40 minutes.
    probes = [behindProbe({ behindByMinutes: 20 })];

    await tick();

    expect(cutoffSpy).toHaveBeenCalledWith(
      expect.objectContaining({ silenceInMinutes: 40 }),
    );
    expect(evaluated()).toHaveLength(1);
  });

  test("a disconnected probe still marks its devices unreachable after their own window", async () => {
    const stale: NetworkDevice = device({ lastPolledAt: minutesAgo(16) });
    devices = [stale];
    monitors = [monitorWith(deviceStep({ deviceId: stale.id!.toString() }))];
    probes = [onTimeProbe(ProbeConnectionStatus.Disconnected)];

    await tick();

    expect(evaluated()).toHaveLength(1);
    expect(evaluated()[0]!.failureCause).toContain(
      'Assigned probe "Core-SNMP-Probe" is disconnected',
    );
    expect(tellOnce).not.toHaveBeenCalled();
  });

  test("a device held while its probe was behind is evaluated once the probe disconnects", async () => {
    const waiting: NetworkDevice = device({ lastPolledAt: minutesAgo(21) });
    devices = [waiting];
    monitors = [monitorWith(deviceStep({ deviceId: waiting.id!.toString() }))];
    probes = [behindProbe({ behindByMinutes: 16 })];

    await tick();
    expect(monitorResource).not.toHaveBeenCalled();

    probes = [onTimeProbe(ProbeConnectionStatus.Disconnected)];
    await tick();

    expect(evaluated()).toHaveLength(1);
    expect(evaluated()[0]!.failureCause).toContain(
      'Assigned probe "Core-SNMP-Probe" is disconnected',
    );
  });

  test("once its probe catches up, a device still without a poll is evaluated", async () => {
    const waiting: NetworkDevice = device({ lastPolledAt: minutesAgo(21) });
    devices = [waiting];
    monitors = [monitorWith(deviceStep({ deviceId: waiting.id!.toString() }))];
    probes = [behindProbe({ behindByMinutes: 16 })];

    await tick();
    expect(monitorResource).not.toHaveBeenCalled();

    probes = [onTimeProbe()];
    await tick();

    expect(evaluated()).toHaveLength(1);
    expect(evaluated()[0]!.failureCause).toContain(
      "Its probe may be down or disconnected, or unable to poll all of its devices on time.",
    );
  });

  test("a device polled by another probe is not held for this one's backlog", async () => {
    const otherProbeId: ObjectID = ObjectID.generate();
    const waiting: NetworkDevice = device({ lastPolledAt: minutesAgo(21) });
    const elsewhere: NetworkDevice = device({
      lastPolledAt: minutesAgo(21),
      probeId: otherProbeId,
    });
    devices = [waiting, elsewhere];
    monitors = [
      monitorWith(deviceStep({ deviceId: waiting.id!.toString() })),
      monitorWith(deviceStep({ deviceId: elsewhere.id!.toString() })),
    ];
    const other: Probe = new Probe(otherProbeId);
    other.name = "Branch-Probe";
    other.connectionStatus = ProbeConnectionStatus.Connected;
    other.lastAlive = minutesAgo(1);
    probes = [behindProbe({ behindByMinutes: 16 }), other];

    await tick();

    expect(evaluated()).toHaveLength(1);
    expect(evaluated()[0]!.monitorId.toString()).toBe(
      monitors[1]!.id!.toString(),
    );
    expect(tellOnce).toHaveBeenCalledTimes(1);
    expect(tellOnce.mock.calls[0]![0].probeId.toString()).toBe(
      PROBE_ID.toString(),
    );
  });

  test("the owners are told even when the run stops at its deadline", async () => {
    const waiting: NetworkDevice = device({ lastPolledAt: minutesAgo(21) });
    devices = [waiting];
    monitors = [monitorWith(deviceStep({ deviceId: waiting.id!.toString() }))];

    const deadline: JobDeadline = new JobDeadline();
    probeFindBy.mockImplementation(async () => {
      deadline.end();
      return [behindProbe({ behindByMinutes: 16 })];
    });

    const result: StalePollSweepResult = await checkStalePolls({
      now: new Date(),
      deadline: deadline,
    });

    expect(result.stoppedAtDeadline).toBe(true);
    expect(result.waitingForProbe).toBe(1);
    expect(tellOnce).toHaveBeenCalledTimes(1);
  });

  test("in one run, a device that waits is held and a device that is stale is evaluated, whether or not the owners are told", async () => {
    const waiting: NetworkDevice = device({ lastPolledAt: minutesAgo(21) });
    // A device with no probe: nothing polls it, and it waits for nobody.
    const stale: NetworkDevice = device({ lastPolledAt: minutesAgo(30) });
    delete stale.probeId;
    devices = [waiting, stale];
    monitors = [
      monitorWith(deviceStep({ deviceId: waiting.id!.toString() })),
      monitorWith(deviceStep({ deviceId: stale.id!.toString() })),
    ];
    probes = [behindProbe({ behindByMinutes: 16 })];
    tellOnce.mockResolvedValue(false);

    const result: StalePollSweepResult = await run();

    expect(evaluated()).toHaveLength(1);
    expect(evaluated()[0]!.failureCause).toContain(
      "No probe is assigned to poll it.",
    );
    expect(result).toMatchObject({
      waitingForProbe: 1,
      probesTold: 0,
      evaluated: 1,
    });
  });
});
