/*
 * Contract under test — the network device auto-import rule engine (issue
 * #3378): the automatic path that consumes one completed discovery scan
 * (processCompletedScan) and the manual "Run Now" / dry run
 * (applyRuleToCompletedScans).
 *
 * What these tests pin is the bookkeeping that makes automatic imports safe
 * to run every worker tick, because each piece fails silently on its own:
 *
 *   - the autoImportProcessedAt marker protocol: a stamped scan is never
 *     re-processed, every stamp is a compare-and-set on (status,
 *     completedAt), and a truncated pass that made PROGRESS leaves the
 *     marker NULL so the next tick resumes — while a truncated pass that
 *     created nothing stamps anyway, or the sweep would repeat the same
 *     doomed pass forever;
 *   - the sweep lock: a real Run Now holds the same Redis lock as the
 *     worker sweep (the check-then-create idempotency has no DB backstop),
 *     dry runs never touch it, and the lock is released even when the run
 *     body throws;
 *   - idempotency: an address already in the inventory is skipped, and a
 *     create that loses a race reads as "already registered", never as a
 *     renamed twin;
 *   - the name-collision retry: same device, fallback name, exactly once;
 *   - the stored hosts are never written back (issue #9906): which host is
 *     a device is worked out on every read, so the engine's one write to
 *     the scan is the marker;
 *   - staleness: results older than MAX_RESULT_AGE_IN_HOURS are retired
 *     without importing (Run Now stays the deliberate path to old results);
 *   - a dry run evaluates everything, writes nothing, and is bounded by the
 *     SAME attempt budget as the real run it predicts.
 *
 * The collaborating singleton services — and the Semaphore module, which
 * would otherwise reach Redis — are stubbed at the MODULE level before the
 * engine is imported: their real files reach Postgres through
 * DatabaseService (and PasswordHash, the local-only ts-jest compile
 * failure), and nothing here should touch any of it. Pure in-memory rows.
 */

jest.mock("../../../Server/Services/NetworkDeviceService", () => {
  return {
    __esModule: true,
    default: {
      create: jest.fn(),
      findBy: jest.fn(),
      findOneBy: jest.fn(),
      getDevicesByHostnames: jest.fn(),
      // The rename-after-completion step (issue #3677).
      updateOneById: jest.fn(),
      countBy: jest.fn(),
    },
  };
});

jest.mock("../../../Server/Services/NetworkDeviceDiscoveryScanService", () => {
  return {
    __esModule: true,
    default: {
      findOneBy: jest.fn(),
      findBy: jest.fn(),
      updateColumnsByIdWithoutHooks: jest.fn(),
    },
  };
});

jest.mock("../../../Server/Services/NetworkDeviceAutoImportRuleService", () => {
  return {
    __esModule: true,
    default: {
      findOneBy: jest.fn(),
      findBy: jest.fn(),
    },
  };
});

jest.mock("../../../Server/Services/MonitorService", () => {
  return {
    __esModule: true,
    default: {
      create: jest.fn(),
      findBy: jest.fn(),
      findOneBy: jest.fn(),
    },
  };
});

jest.mock("../../../Server/Services/MonitorTemplateService", () => {
  return {
    __esModule: true,
    default: {
      findBy: jest.fn(),
    },
  };
});

/*
 * The monitors whose steps watch a device (issue #10990), which the shared
 * duplicate check reads beside the ones made for, tied to and bound to it.
 */
jest.mock("../../../Server/Services/MonitorNetworkDeviceService", () => {
  return {
    __esModule: true,
    default: {
      findMonitorIdsWatching: jest.fn(),
    },
  };
});

jest.mock("../../../Server/Infrastructure/Semaphore", () => {
  return {
    __esModule: true,
    default: {
      lock: jest.fn(),
      release: jest.fn(),
    },
  };
});

jest.mock("../../../Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
      trace: jest.fn(),
    },
  };
});

import NetworkDeviceAutoImportRuleEngineService, {
  AUTO_IMPORT_SCAN_BUILDER_SELECT,
  AUTO_IMPORT_SWEEP_LOCK_KEY,
  AUTO_IMPORT_SWEEP_LOCK_NAMESPACE,
  AUTO_IMPORT_SWEEP_LOCK_TIMEOUT_MS,
  ExistingHostnamesByProjectId,
  ExistingMonitorsByProjectId,
  ImportAttemptBudgetsByProjectId,
  MAX_CONSECUTIVE_MONITOR_CREATE_FAILURES,
  MAX_DEVICE_RENAMES_PER_SCAN_PASS,
  MAX_DEVICES_PER_AUTO_IMPORT_RUN,
  MAX_MONITORS_PER_AUTO_IMPORT_RUN,
  MAX_RESULT_AGE_IN_HOURS,
  MAX_SCANS_PER_AUTO_IMPORT_RULE_RUN,
  MONITORS_MADE_FOR_DEVICES_CHUNK_SIZE,
  RUN_IMPORTED_DEVICE_LOOKUP_CHUNK_SIZE,
} from "../../../Server/Services/NetworkDeviceAutoImportRuleEngineService";
import NetworkDeviceAutoImportRuleService from "../../../Server/Services/NetworkDeviceAutoImportRuleService";
import NetworkDeviceDiscoveryScanService from "../../../Server/Services/NetworkDeviceDiscoveryScanService";
import NetworkDeviceService from "../../../Server/Services/NetworkDeviceService";
import MonitorService from "../../../Server/Services/MonitorService";
import MonitorTemplateService from "../../../Server/Services/MonitorTemplateService";
import MonitorNetworkDeviceService from "../../../Server/Services/MonitorNetworkDeviceService";
import Semaphore from "../../../Server/Infrastructure/Semaphore";
import logger from "../../../Server/Utils/Logger";
import NetworkDevice from "../../../Models/DatabaseModels/NetworkDevice";
import NetworkDeviceMonitoringMethod from "../../../Types/NetworkDevice/NetworkDeviceMonitoringMethod";
import { DeviceNameSource } from "../../../Types/NetworkDevice/DeviceNameSource";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import MonitorTemplate from "../../../Models/DatabaseModels/MonitorTemplate";
import NetworkDeviceAutoImportRule from "../../../Models/DatabaseModels/NetworkDeviceAutoImportRule";
import NetworkDeviceDiscoveryScan, {
  DiscoveredNetworkDevice,
} from "../../../Models/DatabaseModels/NetworkDeviceDiscoveryScan";
import { DiscoveryScanSnmpConfig } from "../../../Utils/NetworkDiscovery/SnmpScanConfigUtil";
import * as DiscoveredDeviceBuilder from "../../../Utils/NetworkDiscovery/DiscoveredDeviceBuilder";
import BadDataException from "../../../Types/Exception/BadDataException";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import LIMIT_MAX from "../../../Types/Database/LimitMax";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import PositiveNumber from "../../../Types/PositiveNumber";
import OneUptimeDate from "../../../Types/Date";
import MonitorSteps from "../../../Types/Monitor/MonitorSteps";
import MonitorStep from "../../../Types/Monitor/MonitorStep";
import MonitorType from "../../../Types/Monitor/MonitorType";
import {
  AutoImportRuleRunResult,
  MAX_MATCHED_IP_SAMPLE,
} from "../../../Types/NetworkAutomation/RuleRunResult";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import WriteSource from "../../../Types/BaseDatabase/WriteSource";
import { PlanType } from "../../../Types/Billing/SubscriptionPlan";
import Permission from "../../../Types/Permission";
import UserType from "../../../Types/UserType";
import OnBehalfOfProps from "../../../Server/Utils/AuditLog/OnBehalfOfProps";
import { SeededRandom, seededRandom } from "../../Helpers/SeededRandom";
import { WhenReachUnknown } from "../../../Utils/NetworkDevice/DeviceAddressScope";
import { afterEach, describe, expect, it, beforeEach } from "@jest/globals";

/*
 * The engine yields the event loop between scans via setImmediate — a Node
 * global that jsdom (this repo's jest environment) does not provide, though
 * every real runtime for Server code does. Polyfilled here so the yield
 * stays a yield.
 */
if (typeof globalThis.setImmediate === "undefined") {
  (globalThis as Record<string, unknown>)["setImmediate"] = ((
    callback: () => void,
  ): ReturnType<typeof setTimeout> => {
    return setTimeout(callback, 0);
  }) as unknown as typeof globalThis.setImmediate;
}

const PROJECT_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const PROBE_ID: ObjectID = new ObjectID("11111111-1111-4111-8111-111111111111");
const SCAN_ID: ObjectID = new ObjectID("33333333-3333-4333-8333-333333333333");
const RULE_ID: ObjectID = new ObjectID("77777777-7777-4777-8777-777777777777");
const TEMPLATE_ID: ObjectID = new ObjectID(
  "88888888-8888-4888-8888-888888888888",
);
const TEMPLATE_DEVICE_ID: string = "99999999-9999-4999-8999-999999999999";

// What the mocked Semaphore.lock hands back and release must get back.
const FAKE_MUTEX: { id: string } = { id: "fake-sweep-mutex" };

const createMock: jest.Mock =
  NetworkDeviceService.create as unknown as jest.Mock;
const deviceFindByMock: jest.Mock =
  NetworkDeviceService.findBy as unknown as jest.Mock;
const deviceFindOneByMock: jest.Mock =
  NetworkDeviceService.findOneBy as unknown as jest.Mock;
/*
 * "Which of THESE addresses already have a device", asked of the database per
 * scan. It replaced a paged walk of every device in the project — which sorted
 * by `createdAt`, a value a bulk import stamps identically on every row it
 * creates, so its pages overlapped and skipped and a missed hostname created a
 * DUPLICATE device.
 *
 * Backed by the same `deviceFindByMock` fixtures every case already sets up, so
 * a test still says "the inventory contains these devices" and this narrows
 * them the way the real query does.
 */
const devicesByHostnamesMock: jest.Mock =
  NetworkDeviceService.getDevicesByHostnames as unknown as jest.Mock;
const monitorCreateMock: jest.Mock =
  MonitorService.create as unknown as jest.Mock;
const monitorFindByMock: jest.Mock =
  MonitorService.findBy as unknown as jest.Mock;
const monitorFindOneByMock: jest.Mock =
  MonitorService.findOneBy as unknown as jest.Mock;
const monitorsWatchingMock: jest.Mock =
  MonitorNetworkDeviceService.findMonitorIdsWatching as unknown as jest.Mock;
const monitorTemplateFindByMock: jest.Mock =
  MonitorTemplateService.findBy as unknown as jest.Mock;
const scanFindOneByMock: jest.Mock =
  NetworkDeviceDiscoveryScanService.findOneBy as unknown as jest.Mock;
const scanFindByMock: jest.Mock =
  NetworkDeviceDiscoveryScanService.findBy as unknown as jest.Mock;
const scanUpdateMock: jest.Mock =
  NetworkDeviceDiscoveryScanService.updateColumnsByIdWithoutHooks as unknown as jest.Mock;
const ruleFindOneByMock: jest.Mock =
  NetworkDeviceAutoImportRuleService.findOneBy as unknown as jest.Mock;
const ruleFindByMock: jest.Mock =
  NetworkDeviceAutoImportRuleService.findBy as unknown as jest.Mock;
const semaphoreLockMock: jest.Mock = Semaphore.lock as unknown as jest.Mock;
const semaphoreReleaseMock: jest.Mock =
  Semaphore.release as unknown as jest.Mock;
const loggerErrorMock: jest.Mock = logger.error as unknown as jest.Mock;
const loggerWarnMock: jest.Mock = logger.warn as unknown as jest.Mock;

const RECENT_COMPLETED_AT: Date = OneUptimeDate.getCurrentDate();

/*
 * The values behind a QueryHelper.any() filter.
 *
 * QueryHelper.any builds a raw TypeORM FindOperator whose parameters hold the
 * list, so a status filter cannot be compared to a string any more. Reading
 * the values back out is what lets a test still say WHICH statuses a query
 * accepts rather than merely that it is some operator.
 */
function statusesMatchedBy(filter: unknown): Array<string> {
  const parameters: Record<string, Array<string>> = (
    filter as { _objectLiteralParameters?: Record<string, Array<string>> }
  )._objectLiteralParameters!;

  return Object.values(parameters)[0]!;
}

/*
 * The scan's credential sets (issue #3458), and the ids the probe stamps onto
 * a discovered host to record which one answered it. Opaque literals, because
 * that is how they are really used — written into the scan's jsonb by the
 * form, copied onto a host by the probe, and looked up again here, in another
 * process, out of a list the operator may have reordered since. Nothing may
 * treat them as positions.
 *
 * The two sets share no credential value, so a device built with the wrong one
 * shows up as a wrong value rather than as a coincidence that still passes.
 */
const ACCESS_SNMP_CONFIG_ID: string = "access-switches-v2c";
const CORE_SNMP_CONFIG_ID: string = "core-routers-v3";

const ACCESS_SNMP_CONFIG: DiscoveryScanSnmpConfig = {
  id: ACCESS_SNMP_CONFIG_ID,
  name: "Access switches",
  snmpVersion: "V2c",
  snmpCommunityString: "public",
  snmpPort: 161,
};

const CORE_SNMP_CONFIG: DiscoveryScanSnmpConfig = {
  id: CORE_SNMP_CONFIG_ID,
  name: "Core routers",
  snmpVersion: "V3",
  snmpPort: 1161,
  snmpV3SecurityLevel: "authPriv",
  snmpV3Username: "core-observer",
  snmpV3AuthProtocol: "SHA",
  snmpV3AuthKey: "core-auth-key",
  snmpV3PrivProtocol: "AES",
  snmpV3PrivKey: "core-priv-key",
};

/*
 * The scan as the engine selects it: identity, results, and the credential
 * columns the builder copies onto every SNMP device it creates.
 *
 * It carries BOTH halves of the credential story, exactly as a saved scan
 * does: the ordered `snmpConfigs` list, and the flattened mirror of its FIRST
 * entry. The service writes that mirror on every save so a probe deployed a
 * version behind still has something to sweep with — which also means a
 * fixture with only the flattened half could not tell an engine that resolves
 * each host's own credentials from one that just copies the scan row.
 */
function makeScan(
  overrides: Record<string, unknown> = {},
): NetworkDeviceDiscoveryScan {
  return {
    id: SCAN_ID,
    _id: SCAN_ID.toString(),
    projectId: PROJECT_ID,
    status: "Completed",
    completedAt: RECENT_COMPLETED_AT,
    autoImportProcessedAt: undefined,
    discoveredDevices: [],
    probeId: PROBE_ID,
    snmpConfigs: [ACCESS_SNMP_CONFIG],
    snmpVersion: "V2c",
    snmpCommunityString: "public",
    snmpPort: 161,
    ...overrides,
  } as unknown as NetworkDeviceDiscoveryScan;
}

function makeRule(
  overrides: Record<string, unknown> = {},
): NetworkDeviceAutoImportRule {
  return {
    id: RULE_ID,
    _id: RULE_ID.toString(),
    projectId: PROJECT_ID,
    name: "Import the management subnet",
    isEnabled: true,
    isExclusion: false,
    ipMatchTarget: "10.0.0.0/24",
    ...overrides,
  } as unknown as NetworkDeviceAutoImportRule;
}

function makeHost(
  overrides: Partial<DiscoveredNetworkDevice> = {},
): DiscoveredNetworkDevice {
  return {
    ipAddress: "10.0.0.5",
    sysName: "core-switch-01",
    sysDescr: "Cisco IOS Software, C2960X",
    ...overrides,
  };
}

function makeMonitorSteps(
  networkDeviceId: string = TEMPLATE_DEVICE_ID,
): MonitorSteps {
  const step: MonitorStep = new MonitorStep();
  step.data!.networkDeviceMonitor = {
    networkDeviceId: networkDeviceId,
    monitorInterfaces: true,
    collectEndpoints: true,
    oids: [
      {
        oid: "1.3.6.1.2.1.1.3.0",
        name: "sysUpTime",
        description: "System uptime",
      },
    ],
  };

  const monitorSteps: MonitorSteps = new MonitorSteps();
  monitorSteps.data = {
    monitorStepsInstanceArray: [step],
    defaultMonitorStatusId: new ObjectID(
      "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
    ),
  };
  return monitorSteps;
}

function makeTemplate(
  overrides: Record<string, unknown> = {},
): MonitorTemplate {
  const template: MonitorTemplate = new MonitorTemplate();
  template.id = TEMPLATE_ID;
  template.projectId = PROJECT_ID;
  template.templateName = "Core switch health";
  template.monitorName = "SNMP health";
  template.monitorDescription = "Provisioned from discovery";
  template.monitorType = MonitorType.NetworkDevice;
  template.monitorSteps = makeMonitorSteps();
  template.monitoringInterval = "*/5 * * * *";
  template.minimumProbeAgreement = 2;
  template.customFields = { source: "auto-import" };
  Object.assign(template, overrides);
  return template;
}

function makeExistingDevice(
  overrides: Record<string, unknown> = {},
): NetworkDevice {
  const device: NetworkDevice = new NetworkDevice();
  device.id = new ObjectID("44444444-4444-4444-8444-444444444444");
  device.projectId = PROJECT_ID;
  device.name = "core-switch-01";
  device.hostname = "10.0.0.5";
  Object.assign(device, overrides);
  return device;
}

function provisionedMonitor(callIndex: number): Monitor {
  return monitorCreateMock.mock.calls[callIndex]![0].data as Monitor;
}

/*
 * The monitors a project has, as each read asks for them (issue #10990):
 * the ones made for the scan's devices, as a pass reads them before its
 * hosts (primed, #12376), and, as a device's own read before a create asks,
 * the ones made for the device (autoProvisionedNetworkDeviceId), the ones
 * tied to it (networkDeviceId), and the ones read by id - the monitors
 * watching it, whose ids MonitorNetworkDevice lists. Each answers only for
 * the devices it names, as the database would. Kept apart so a test can say
 * a monitor was made between the two reads.
 */
interface ProjectMonitors {
  primed?: Array<Monitor>;
  madeFor?: Array<Monitor>;
  tiedTo?: Array<Monitor>;
  watching?: Array<Monitor>;
}

/*
 * The list behind a QueryHelper.any() filter - a scan's devices, as the
 * read of the monitors made for them names them - or null for a filter on
 * one value, as a device's own read names its device.
 */
function idsMatchedBy(filter: unknown): Array<string> | null {
  const parameters: Record<string, unknown> | undefined = (
    filter as { _objectLiteralParameters?: Record<string, unknown> }
  )?._objectLiteralParameters;
  const values: unknown = parameters ? Object.values(parameters)[0] : null;

  if (!Array.isArray(values)) {
    return null;
  }

  return values.map((id: unknown): string => {
    return String(id).toLowerCase();
  });
}

// The value behind a QueryHelper.greaterThan() filter: where a page starts.
function valueAbove(filter: unknown): string | null {
  const parameters: Record<string, unknown> | undefined = (
    filter as { _objectLiteralParameters?: Record<string, unknown> }
  )?._objectLiteralParameters;

  return parameters ? String(Object.values(parameters)[0]) : null;
}

// The reads of the monitors made for a scan's devices, in the order made.
function primeReads(): Array<{
  query: Record<string, unknown>;
  select: Record<string, unknown>;
  sort: Record<string, unknown>;
  limit: number;
  skip: number;
}> {
  return monitorFindByMock.mock.calls
    .map((call: Array<any>) => {
      return call[0];
    })
    .filter((read: { query: Record<string, unknown> }): boolean => {
      return (
        idsMatchedBy(read.query["autoProvisionedNetworkDeviceId"]) !== null
      );
    });
}

// The devices each of those reads named.
function devicesPrimed(): Array<Array<string>> {
  return primeReads().map(
    (read: { query: Record<string, unknown> }): Array<string> => {
      return idsMatchedBy(read.query["autoProvisionedNetworkDeviceId"])!;
    },
  );
}

/*
 * The reads of one device's own monitors made for it, before a create
 * (DeviceMonitorDuplicateCheck) - one per device asked.
 */
function ownMonitorReads(): number {
  return monitorFindByMock.mock.calls.filter((call: Array<any>): boolean => {
    const filter: unknown = call[0].query["autoProvisionedNetworkDeviceId"];
    return Boolean(filter) && idsMatchedBy(filter) === null;
  }).length;
}

// Whether a monitor's steps name the device, as MonitorNetworkDevice records.
function watchesDevice(monitor: Monitor, deviceId: string): boolean {
  return (monitor.monitorSteps?.data?.monitorStepsInstanceArray || []).some(
    (step: MonitorStep): boolean => {
      return step.data?.networkDeviceMonitor?.networkDeviceId === deviceId;
    },
  );
}

function answerMonitorReads(monitors: ProjectMonitors): void {
  /*
   * The ids the last watching lookup answered with: the read by id that
   * follows it names exactly those.
   */
  let lastWatchingIds: Array<string> = [];

  monitorsWatchingMock.mockImplementation(
    async (data: { deviceIds: Array<string> }): Promise<Array<string>> => {
      lastWatchingIds = (monitors.watching || [])
        .filter((monitor: Monitor): boolean => {
          return data.deviceIds.some((deviceId: string): boolean => {
            return watchesDevice(monitor, deviceId);
          });
        })
        .map((monitor: Monitor): string => {
          return monitor.id!.toString();
        });

      return lastWatchingIds;
    },
  );

  monitorFindByMock.mockImplementation(
    async (data: {
      query: Record<string, unknown>;
    }): Promise<Array<Monitor>> => {
      const query: Record<string, unknown> = data.query;

      const scanDeviceIds: Array<string> | null = idsMatchedBy(
        query["autoProvisionedNetworkDeviceId"],
      );

      if (scanDeviceIds) {
        return (monitors.primed || []).filter((monitor: Monitor): boolean => {
          return scanDeviceIds.includes(
            monitor.autoProvisionedNetworkDeviceId?.toString().toLowerCase() ||
              "",
          );
        });
      }

      if (query["autoProvisionedNetworkDeviceId"]) {
        const deviceId: string = String(
          query["autoProvisionedNetworkDeviceId"],
        );

        return (monitors.madeFor || []).filter((monitor: Monitor): boolean => {
          return (
            monitor.autoProvisionedNetworkDeviceId?.toString() === deviceId
          );
        });
      }

      if (query["networkDeviceId"]) {
        const deviceId: string = String(query["networkDeviceId"]);

        return (monitors.tiedTo || []).filter((monitor: Monitor): boolean => {
          return monitor.networkDeviceId?.toString() === deviceId;
        });
      }

      if (query["_id"]) {
        return (monitors.watching || []).filter((monitor: Monitor): boolean => {
          return lastWatchingIds.includes(monitor.id!.toString());
        });
      }

      return [];
    },
  );
}

// A Network Device monitor watching the device, as a person might make one.
function makeDeviceMonitor(data: {
  deviceId: ObjectID;
  monitorTemplateId?: ObjectID | undefined;
  madeForDeviceId?: ObjectID | undefined;
  tiedToDeviceId?: ObjectID | undefined;
}): Monitor {
  const monitor: Monitor = new Monitor();
  monitor.id = ObjectID.generate();
  monitor.name = "core-switch-01 CPU";
  monitor.monitorType = MonitorType.NetworkDevice;
  monitor.monitorSteps = makeMonitorSteps(data.deviceId.toString());

  if (data.monitorTemplateId) {
    monitor.monitorTemplateId = data.monitorTemplateId;
  }

  if (data.madeForDeviceId) {
    monitor.autoProvisionedNetworkDeviceId = data.madeForDeviceId;
  }

  if (data.tiedToDeviceId) {
    monitor.networkDeviceId = data.tiedToDeviceId;
  }

  return monitor;
}

// Enough unique in-target addresses to overrun the attempt budget.
function makeHostsBeyondTheCap(): Array<DiscoveredNetworkDevice> {
  const hosts: Array<DiscoveredNetworkDevice> = [];

  for (let i: number = 0; i < MAX_DEVICES_PER_AUTO_IMPORT_RUN + 2; i++) {
    hosts.push(
      makeHost({
        ipAddress: `10.0.${Math.floor(i / 256)}.${i % 256}`,
        sysName: `switch-${i}`,
      }),
    );
  }

  return hosts;
}

/*
 * Run Now reads scans in two phases: an {_id}-only stub listing, then one
 * full re-read per stub — so only one multi-megabyte result set is ever
 * resident. This wires both phases: findBy answers with stubs, findOneBy
 * hands the full rows out one per call (null entries model a scan that
 * vanished between the phases).
 */
function mockRunNowScans(
  scans: Array<NetworkDeviceDiscoveryScan | null>,
): void {
  scanFindByMock.mockResolvedValue(
    scans.map((_scan: NetworkDeviceDiscoveryScan | null, index: number) => {
      const suffix: string = index.toString(16).padStart(12, "0");
      return {
        id: new ObjectID(`00000000-0000-4000-8000-${suffix}`),
      } as unknown as NetworkDeviceDiscoveryScan;
    }),
  );

  let nextScanIndex: number = 0;
  scanFindOneByMock.mockImplementation(() => {
    return Promise.resolve(scans[nextScanIndex++] ?? null);
  });
}

function processScan(): Promise<AutoImportRuleRunResult | null> {
  const cache: ExistingHostnamesByProjectId = new Map();
  return NetworkDeviceAutoImportRuleEngineService.processCompletedScan({
    scanId: SCAN_ID,
    existingHostnamesByProjectId: cache,
  });
}

function runRule(isDryRun: boolean): Promise<AutoImportRuleRunResult> {
  return NetworkDeviceAutoImportRuleEngineService.applyRuleToCompletedScans({
    ruleId: RULE_ID,
    projectId: PROJECT_ID,
    isDryRun: isDryRun,
  });
}

// The device the engine handed to NetworkDeviceService.create, per call.
function createdDevice(callIndex: number): NetworkDevice {
  return createMock.mock.calls[callIndex]![0].data as NetworkDevice;
}

beforeEach(() => {
  jest.clearAllMocks();

  /*
   * An empty inventory, a working create, a working stamp, an acquirable
   * lock — the happy defaults each test narrows as needed.
   */
  deviceFindByMock.mockResolvedValue([]);
  devicesByHostnamesMock.mockImplementation(
    async (data: {
      hostnames: Array<string>;
    }): Promise<Map<string, NetworkDevice>> => {
      const wanted: Set<string> = new Set<string>(data.hostnames);
      const inventory: Array<NetworkDevice> =
        (await deviceFindByMock.mock.results[
          deviceFindByMock.mock.results.length - 1
        ]?.value) || (await deviceFindByMock());
      const found: Map<string, NetworkDevice> = new Map<
        string,
        NetworkDevice
      >();
      for (const device of inventory) {
        if (device.hostname && wanted.has(device.hostname)) {
          found.set(device.hostname, device);
        }
      }
      return found;
    },
  );
  deviceFindOneByMock.mockResolvedValue(null);
  createMock.mockImplementation(
    ({ data }: { data: NetworkDevice }): Promise<NetworkDevice> => {
      data.id = data.id || ObjectID.generate();
      return Promise.resolve(data);
    },
  );
  monitorFindByMock.mockResolvedValue([]);
  monitorFindOneByMock.mockResolvedValue(null);
  monitorsWatchingMock.mockResolvedValue([]);
  monitorTemplateFindByMock.mockResolvedValue([]);
  monitorCreateMock.mockImplementation(
    ({ data }: { data: Monitor }): Promise<Monitor> => {
      data.id = data.id || ObjectID.generate();
      return Promise.resolve(data);
    },
  );
  scanUpdateMock.mockResolvedValue(undefined);
  ruleFindByMock.mockResolvedValue([makeRule()]);
  semaphoreLockMock.mockResolvedValue(FAKE_MUTEX);
  semaphoreReleaseMock.mockResolvedValue(undefined);
});

describe("NetworkDeviceAutoImportRuleEngineService.processCompletedScan", () => {
  /*
   * The marker is the "these exact results were already consumed" signal;
   * re-processing a stamped scan every tick would re-evaluate (and re-log)
   * the same results forever.
   */
  it("does nothing for a scan whose marker is already stamped", async () => {
    scanFindOneByMock.mockResolvedValue(
      makeScan({ autoImportProcessedAt: OneUptimeDate.getCurrentDate() }),
    );

    const result: AutoImportRuleRunResult | null = await processScan();

    expect(result).toBeNull();
    expect(ruleFindByMock).not.toHaveBeenCalled();
    expect(createMock).not.toHaveBeenCalled();
    expect(scanUpdateMock).not.toHaveBeenCalled();
  });

  it("does nothing when the scan is gone", async () => {
    scanFindOneByMock.mockResolvedValue(null);

    const result: AutoImportRuleRunResult | null = await processScan();

    expect(result).toBeNull();
    expect(createMock).not.toHaveBeenCalled();
    expect(scanUpdateMock).not.toHaveBeenCalled();
  });

  /*
   * With no import rules nothing can ever import, so the results are
   * retired (stamped) rather than left to accumulate as an ever-growing
   * unprocessed backlog — and the stamp is a compare-and-set on the exact
   * (status, completedAt) this pass read, so it can never retire results it
   * did not see.
   */
  it("stamps the marker and creates nothing when the project has no import rules", async () => {
    scanFindOneByMock.mockResolvedValue(
      makeScan({ discoveredDevices: [makeHost()] }),
    );
    // Only an exclusion rule: vetoes exist, nothing can import.
    ruleFindByMock.mockResolvedValue([makeRule({ isExclusion: true })]);

    const result: AutoImportRuleRunResult | null = await processScan();

    expect(result).toBeNull();
    expect(createMock).not.toHaveBeenCalled();

    expect(scanUpdateMock).toHaveBeenCalledTimes(1);
    const updateCall: any = scanUpdateMock.mock.calls[0]![0];
    expect(updateCall.id.toString()).toBe(SCAN_ID.toString());
    expect(updateCall.data.autoImportProcessedAt).toBeInstanceOf(Date);
    // Nothing was created, so the stored results are not rewritten.
    expect(Object.keys(updateCall.data)).toEqual(["autoImportProcessedAt"]);
    /*
     * The compare-and-set is over the run state this pass READ, not over the
     * literal "Completed" it used to pin: a scan that is still sweeping is
     * importable now (issue #3599), and its status is exactly what changes
     * when its run ends. The version and the responded count ride along
     * because they are what a running scan's uploads of hosts move, so hosts
     * landing between the read and the stamp are caught the way a completion
     * is.
     */
    expect(updateCall.expectedData).toEqual({
      status: "Completed",
      completedAt: RECENT_COMPLETED_AT,
      version: null,
      respondedHostCount: null,
    });
  });

  it("imports the matching host and writes back nothing but the marker", async () => {
    /*
     * The stored hosts (junk included) stay exactly what the probe sent:
     * whether a host is a device is worked out on every read (issue #9906),
     * so the engine never writes a copy of the answer into the jsonb.
     */
    const junkRow: DiscoveredNetworkDevice =
      null as unknown as DiscoveredNetworkDevice;
    const matchingRow: DiscoveredNetworkDevice = makeHost();
    const unmatchedRow: DiscoveredNetworkDevice = makeHost({
      ipAddress: "192.168.1.5",
      sysName: "printer-01",
      isAlreadyRegistered: true,
    });

    scanFindOneByMock.mockResolvedValue(
      makeScan({ discoveredDevices: [junkRow, matchingRow, unmatchedRow] }),
    );

    const result: AutoImportRuleRunResult | null = await processScan();

    // The junk row is dropped from evaluation, not from storage.
    expect(result).toMatchObject({
      hostsEvaluated: 2,
      hostsMatched: 1,
      hostsExcluded: 0,
      hostsSkippedAlreadyRegistered: 0,
      devicesCreated: 1,
      devicesFailed: 0,
      isTruncated: false,
      isDryRun: false,
      matchedIpAddressSample: ["10.0.0.5"],
    });

    expect(createMock).toHaveBeenCalledTimes(1);
    expect(monitorFindByMock).not.toHaveBeenCalled();
    expect(monitorTemplateFindByMock).not.toHaveBeenCalled();
    expect(scanFindOneByMock.mock.calls[0]![0].props).toEqual({
      isRoot: true,
      ignoreHooks: true,
    });
    const device: NetworkDevice = createdDevice(0);
    // The address is the hostname AND the dedup key downstream.
    expect(device.hostname).toBe("10.0.0.5");
    expect(device.name).toBe("core-switch-01");
    expect(device.projectId?.toString()).toBe(PROJECT_ID.toString());
    /*
     * Zero-touch pipeline: nobody reviews an auto-imported device, so the
     * vendor-template banner would never be clicked — the engine opts the
     * device into the poll-time auto-apply instead.
     */
    expect(device.autoApplyVendorHealthTemplate).toBe(true);
    /*
     * Built from THIS scan: the scan's credentials rode along. The host is
     * unstamped, so the credentials are the scan's FIRST config — see the
     * per-host case below for the stamped ones.
     */
    expect(device.snmpVersion).toBe("V2c");
    expect(device.snmpCommunityString).toBe("public");
    expect(createMock.mock.calls[0]![0].props).toEqual({ isRoot: true });

    expect(scanUpdateMock).toHaveBeenCalledTimes(1);
    const updateCall: any = scanUpdateMock.mock.calls[0]![0];
    expect(Object.keys(updateCall.data)).toEqual(["autoImportProcessedAt"]);
    expect(updateCall.data.autoImportProcessedAt).toBeInstanceOf(Date);
    // Nor is a row the engine read changed in memory.
    expect(matchingRow.isAlreadyRegistered).toBeUndefined();
    expect(unmatchedRow.isAlreadyRegistered).toBe(true);
  });

  /*
   * The multi-credential guarantee (issue #3458) on the AUTOMATIC path, which
   * is where it matters most.
   *
   * A scan now tries several credential sets per host and the probe records
   * which one answered. An import that copied the scan's first set regardless
   * would create every host found by any other set with credentials its agent
   * rejects — and on this path nobody is looking: there is no Review dialog, no
   * human reading the list, and no error at create time. The devices simply
   * appear, poll red, and report "SNMP timeout", with nothing on them to say
   * the right community string is sitting one entry further down the scan's own
   * list.
   *
   * The engine has no credential logic of its own — it hands the scan and the
   * host to DiscoveredDeviceBuilder — so what this pins is that it hands over
   * the WHOLE scan (list included, not just the flattened columns its select
   * used to carry) and the host row with its stamp intact.
   */
  it("imports each matched host with the credential set that actually answered it", async () => {
    const accessSwitch: DiscoveredNetworkDevice = makeHost({
      ipAddress: "10.0.0.5",
      sysName: "access-switch-01",
      snmpConfigId: ACCESS_SNMP_CONFIG_ID,
    });
    const coreRouter: DiscoveredNetworkDevice = makeHost({
      ipAddress: "10.0.0.6",
      sysName: "core-router-01",
      snmpConfigId: CORE_SNMP_CONFIG_ID,
    });
    /*
     * No stamp: a result from a probe that predates the field, or one stored
     * before it existed. Neither is an error, and both have to import as
     * something that can poll — so they take the first config, which is
     * exactly the credential set such a probe was handed through the mirror.
     */
    const unstampedHost: DiscoveredNetworkDevice = makeHost({
      ipAddress: "10.0.0.7",
      sysName: "unstamped-host-01",
    });

    scanFindOneByMock.mockResolvedValue(
      makeScan({
        discoveredDevices: [accessSwitch, coreRouter, unstampedHost],
        snmpConfigs: [ACCESS_SNMP_CONFIG, CORE_SNMP_CONFIG],
      }),
    );

    const result: AutoImportRuleRunResult | null = await processScan();

    expect(result).toMatchObject({
      hostsEvaluated: 3,
      hostsMatched: 3,
      devicesCreated: 3,
      devicesFailed: 0,
    });
    expect(createMock).toHaveBeenCalledTimes(3);

    // Hosts are imported in the order the scan reported them.
    const accessDevice: NetworkDevice = createdDevice(0);
    expect(accessDevice.hostname).toBe("10.0.0.5");
    expect(accessDevice.snmpVersion).toBe("V2c");
    expect(accessDevice.snmpCommunityString).toBe("public");
    expect(accessDevice.snmpPort).toBe(161);

    const coreDevice: NetworkDevice = createdDevice(1);
    expect(coreDevice.hostname).toBe("10.0.0.6");
    expect(coreDevice.snmpVersion).toBe("V3");
    expect(coreDevice.snmpPort).toBe(1161);
    expect(coreDevice.snmpV3SecurityLevel).toBe("authPriv");
    expect(coreDevice.snmpV3Username).toBe("core-observer");
    expect(coreDevice.snmpV3AuthProtocol).toBe("SHA");
    expect(coreDevice.snmpV3AuthKey).toBe("core-auth-key");
    expect(coreDevice.snmpV3PrivProtocol).toBe("AES");
    expect(coreDevice.snmpV3PrivKey).toBe("core-priv-key");
    /*
     * The v3 config has no community string, so neither may the device — this
     * is the assertion that catches the first config leaking in through the
     * flattened columns the scan row still mirrors it onto.
     */
    expect(coreDevice.snmpCommunityString).toBeUndefined();

    const fallbackDevice: NetworkDevice = createdDevice(2);
    expect(fallbackDevice.hostname).toBe("10.0.0.7");
    expect(fallbackDevice.snmpVersion).toBe("V2c");
    expect(fallbackDevice.snmpCommunityString).toBe("public");
    expect(fallbackDevice.snmpV3Username).toBeUndefined();
  });

  /*
   * Recurring scans re-report the same hosts every interval; seeing the
   * same results twice must create nothing twice.
   */
  it("skips a host whose address is already in the inventory", async () => {
    scanFindOneByMock.mockResolvedValue(
      makeScan({ discoveredDevices: [makeHost()] }),
    );
    deviceFindByMock.mockResolvedValue([
      { hostname: "10.0.0.5" } as unknown as NetworkDevice,
    ]);

    const result: AutoImportRuleRunResult | null = await processScan();

    expect(result).toMatchObject({
      hostsEvaluated: 1,
      hostsMatched: 1,
      hostsSkippedAlreadyRegistered: 1,
      devicesCreated: 0,
    });
    expect(createMock).not.toHaveBeenCalled();

    // Nothing created, so the stamp carries the marker alone.
    const updateCall: any = scanUpdateMock.mock.calls[0]![0];
    expect(Object.keys(updateCall.data)).toEqual(["autoImportProcessedAt"]);
  });

  describe("monitor-template provisioning", () => {
    it("creates an active monitor from the selected template and rebinds it to the new device", async () => {
      const template: MonitorTemplate = makeTemplate();
      scanFindOneByMock.mockResolvedValue(
        makeScan({ discoveredDevices: [makeHost()] }),
      );
      ruleFindByMock.mockResolvedValue([
        makeRule({ monitorTemplateId: TEMPLATE_ID }),
      ]);
      monitorTemplateFindByMock.mockResolvedValue([template]);

      const result: AutoImportRuleRunResult | null = await processScan();

      expect(result).toMatchObject({
        devicesCreated: 1,
        monitorsCreated: 1,
        monitorsWouldCreate: 0,
        monitorsFailed: 0,
      });
      expect(monitorCreateMock).toHaveBeenCalledTimes(1);

      const device: NetworkDevice = createdDevice(0);
      const monitor: Monitor = provisionedMonitor(0);
      expect(monitor.name).toBe("core-switch-01 - SNMP health");
      expect(monitor.description).toBe("Provisioned from discovery");
      expect(monitor.monitorType).toBe(MonitorType.NetworkDevice);
      expect(monitor.monitorTemplateId?.toString()).toBe(
        TEMPLATE_ID.toString(),
      );
      expect(monitor.autoProvisionedNetworkDeviceId?.toString()).toBe(
        device.id?.toString(),
      );
      expect(
        monitor.monitorSteps?.data?.monitorStepsInstanceArray[0]?.data
          ?.networkDeviceMonitor?.networkDeviceId,
      ).toBe(device.id?.toString());
      expect(monitor.monitoringInterval).toBe("*/5 * * * *");
      expect(monitor.minimumProbeAgreement).toBe(2);
      expect(monitor.customFields).toEqual({ source: "auto-import" });
      expect(monitorCreateMock.mock.calls[0]![0].props).toEqual({
        isRoot: true,
        tenantId: PROJECT_ID,
      });

      // A cached template is reused across an estate and must never mutate.
      expect(
        template.monitorSteps?.data?.monitorStepsInstanceArray[0]?.data
          ?.networkDeviceMonitor?.networkDeviceId,
      ).toBe(TEMPLATE_DEVICE_ID);
    });

    /*
     * ISSUE #3548. A template's custom fields are the DEFAULTS its monitors
     * are born with, and this is the path that made that worth having: a
     * discovery scan importing a thousand devices used to leave a thousand
     * monitors with every custom field empty, fillable only one monitor at a
     * time.
     *
     * Driven through the engine rather than the builder alone for the same
     * reason as the name test above — the values only reach the create call if
     * `customFields` is still in this service's template select, and a dropped
     * select column is indistinguishable from a template nobody set defaults
     * on. Two hosts, because the cached template serves the whole estate: a
     * shallow copy would hand every monitor in the run the same jsonb object,
     * so one later edit would reach the rest of the fleet and the template.
     */
    it("gives every monitor in one run its own copy of the template's custom field defaults", async () => {
      const template: MonitorTemplate = makeTemplate({
        customFields: { Vendor: "Cisco", Thresholds: { cpu: 80 } },
      });
      scanFindOneByMock.mockResolvedValue(
        makeScan({
          discoveredDevices: [
            makeHost(),
            makeHost({ ipAddress: "10.0.0.6", sysName: "core-switch-02" }),
          ],
        }),
      );
      ruleFindByMock.mockResolvedValue([
        makeRule({ monitorTemplateId: TEMPLATE_ID }),
      ]);
      monitorTemplateFindByMock.mockResolvedValue([template]);

      const result: AutoImportRuleRunResult | null = await processScan();

      expect(result).toMatchObject({ devicesCreated: 2, monitorsCreated: 2 });

      const firstMonitor: Monitor = provisionedMonitor(0);
      const secondMonitor: Monitor = provisionedMonitor(1);

      for (const monitor of [firstMonitor, secondMonitor]) {
        expect(monitor.customFields).toEqual({
          Vendor: "Cisco",
          Thresholds: { cpu: 80 },
        });
      }

      expect(firstMonitor.customFields).not.toBe(secondMonitor.customFields);
      expect(firstMonitor.customFields?.["Thresholds"]).not.toBe(
        secondMonitor.customFields?.["Thresholds"],
      );

      (firstMonitor.customFields!["Thresholds"] as JSONObject)["cpu"] = 10;
      expect(
        (secondMonitor.customFields!["Thresholds"] as JSONObject)["cpu"],
      ).toBe(80);
      expect((template.customFields!["Thresholds"] as JSONObject)["cpu"]).toBe(
        80,
      );
    });

    /*
     * ISSUE #3486. "Default Monitor Name" is optional, and a template that
     * leaves it blank names what it provisions after the DEVICE and nothing
     * else - the whole complaint being that every auto-imported device came
     * back carrying the same fixed suffix.
     *
     * Driven end to end through the engine rather than through
     * NetworkDeviceMonitorTemplateUtil alone, because the name only survives
     * to the create call if `monitorName` is still in this service's template
     * select; a dropped select column looks exactly like a blank stored value
     * and would silently un-suffix every project's monitors.
     */
    it("names the provisioned monitor after the device alone when the template has no default name", async () => {
      scanFindOneByMock.mockResolvedValue(
        makeScan({ discoveredDevices: [makeHost()] }),
      );
      ruleFindByMock.mockResolvedValue([
        makeRule({ monitorTemplateId: TEMPLATE_ID }),
      ]);
      monitorTemplateFindByMock.mockResolvedValue([
        makeTemplate({ monitorName: undefined }),
      ]);

      const result: AutoImportRuleRunResult | null = await processScan();

      expect(result).toMatchObject({ monitorsCreated: 1, monitorsFailed: 0 });

      const monitor: Monitor = provisionedMonitor(0);
      expect(monitor.name).toBe("core-switch-01");
      expect(monitor.name).not.toContain(" - ");

      // The read that makes the suffix possible at all.
      expect(monitorTemplateFindByMock.mock.calls[0]![0].select).toMatchObject({
        monitorName: true,
      });
    });

    it("names the provisioned monitor after the device alone when the stored default name is empty", async () => {
      scanFindOneByMock.mockResolvedValue(
        makeScan({ discoveredDevices: [makeHost()] }),
      );
      ruleFindByMock.mockResolvedValue([
        makeRule({ monitorTemplateId: TEMPLATE_ID }),
      ]);
      /*
       * Reachable without any migration backfill: the dashboard's edit form
       * PUTs an empty string, not null, when the operator clears the box.
       */
      monitorTemplateFindByMock.mockResolvedValue([
        makeTemplate({ monitorName: "" }),
      ]);

      await processScan();

      expect(provisionedMonitor(0).name).toBe("core-switch-01");
    });

    it("backfills a selected template monitor for an already-registered matching device", async () => {
      const existingDevice: NetworkDevice = makeExistingDevice();
      scanFindOneByMock.mockResolvedValue(
        makeScan({
          discoveredDevices: [makeHost({ isAlreadyRegistered: true })],
        }),
      );
      deviceFindByMock.mockResolvedValue([existingDevice]);
      ruleFindByMock.mockResolvedValue([
        makeRule({ monitorTemplateId: TEMPLATE_ID }),
      ]);
      monitorTemplateFindByMock.mockResolvedValue([makeTemplate()]);

      const result: AutoImportRuleRunResult | null = await processScan();

      expect(result).toMatchObject({
        hostsSkippedAlreadyRegistered: 1,
        devicesCreated: 0,
        monitorsCreated: 1,
      });
      expect(createMock).not.toHaveBeenCalled();
      expect(devicesByHostnamesMock.mock.calls[0]![0].select.projectId).toBe(
        true,
      );
      expect(
        provisionedMonitor(0).autoProvisionedNetworkDeviceId?.toString(),
      ).toBe(existingDevice.id?.toString());
    });

    /*
     * ISSUE #10990. A device that already has a Network Device monitor a
     * person made - for one OID, say - has no monitor from the rule's
     * template, and gets one. The engine used to count ANY Network Device
     * monitor watching the device as "already monitored" and skip every
     * template for it, unlike the rest of the product, where only the same
     * template is a duplicate (DeviceMonitorDuplicates).
     */
    it("gives a device the template's monitor beside a monitor a person made with no template (#10990)", async () => {
      const existingDevice: NetworkDevice = makeExistingDevice();
      const handMade: Monitor = makeDeviceMonitor({
        deviceId: existingDevice.id!,
      });

      scanFindOneByMock.mockResolvedValue(
        makeScan({ discoveredDevices: [makeHost()] }),
      );
      deviceFindByMock.mockResolvedValue([existingDevice]);
      answerMonitorReads({ primed: [handMade], watching: [handMade] });
      ruleFindByMock.mockResolvedValue([
        makeRule({ monitorTemplateId: TEMPLATE_ID }),
      ]);
      monitorTemplateFindByMock.mockResolvedValue([makeTemplate()]);

      const result: AutoImportRuleRunResult | null = await processScan();

      expect(result).toMatchObject({
        hostsSkippedAlreadyRegistered: 1,
        devicesCreated: 0,
        monitorsCreated: 1,
        monitorsSkippedAlreadyExisting: 0,
      });
      expect(monitorCreateMock).toHaveBeenCalledTimes(1);
      expect(
        provisionedMonitor(0).autoProvisionedNetworkDeviceId?.toString(),
      ).toBe(existingDevice.id!.toString());
      expect(provisionedMonitor(0).monitorTemplateId?.toString()).toBe(
        TEMPLATE_ID.toString(),
      );
      // Read by the device, through MonitorNetworkDevice.
      expect(monitorsWatchingMock).toHaveBeenCalledWith({
        projectId: PROJECT_ID,
        deviceIds: [existingDevice.id!.toString()],
      });
    });

    it("never duplicates a monitor a person made from the same template that watches the device (#10990)", async () => {
      const existingDevice: NetworkDevice = makeExistingDevice();
      // Create from template on the Monitors page: linked, never "made for".
      const fromTheTemplate: Monitor = makeDeviceMonitor({
        deviceId: existingDevice.id!,
        monitorTemplateId: TEMPLATE_ID,
      });

      scanFindOneByMock.mockResolvedValue(
        makeScan({ discoveredDevices: [makeHost()] }),
      );
      deviceFindByMock.mockResolvedValue([existingDevice]);
      answerMonitorReads({
        primed: [fromTheTemplate],
        watching: [fromTheTemplate],
      });
      ruleFindByMock.mockResolvedValue([
        makeRule({ monitorTemplateId: TEMPLATE_ID }),
      ]);
      monitorTemplateFindByMock.mockResolvedValue([makeTemplate()]);

      const result: AutoImportRuleRunResult | null = await processScan();

      expect(result).toMatchObject({
        monitorsCreated: 0,
        monitorsSkippedAlreadyExisting: 1,
        monitorsFailed: 0,
      });
      expect(monitorCreateMock).not.toHaveBeenCalled();
    });

    it("never duplicates a monitor from the same template a person tied to the device (#10990)", async () => {
      const existingDevice: NetworkDevice = makeExistingDevice();
      const tied: Monitor = makeDeviceMonitor({
        deviceId: existingDevice.id!,
        monitorTemplateId: TEMPLATE_ID,
        tiedToDeviceId: existingDevice.id!,
      });

      scanFindOneByMock.mockResolvedValue(
        makeScan({ discoveredDevices: [makeHost()] }),
      );
      deviceFindByMock.mockResolvedValue([existingDevice]);
      answerMonitorReads({ tiedTo: [tied] });
      ruleFindByMock.mockResolvedValue([
        makeRule({ monitorTemplateId: TEMPLATE_ID }),
      ]);
      monitorTemplateFindByMock.mockResolvedValue([makeTemplate()]);

      const result: AutoImportRuleRunResult | null = await processScan();

      expect(result).toMatchObject({
        monitorsCreated: 0,
        monitorsSkippedAlreadyExisting: 1,
      });
      expect(monitorCreateMock).not.toHaveBeenCalled();
    });

    it("never duplicates the template's monitor bound to the device as its status monitor (#10990)", async () => {
      const boundMonitor: Monitor = makeDeviceMonitor({
        deviceId: new ObjectID("44444444-4444-4444-8444-444444444444"),
        monitorTemplateId: TEMPLATE_ID,
      });
      const existingDevice: NetworkDevice = makeExistingDevice({
        monitorId: boundMonitor.id,
      });

      scanFindOneByMock.mockResolvedValue(
        makeScan({ discoveredDevices: [makeHost()] }),
      );
      deviceFindByMock.mockResolvedValue([existingDevice]);
      answerMonitorReads({});
      monitorFindOneByMock.mockResolvedValue(boundMonitor);
      ruleFindByMock.mockResolvedValue([
        makeRule({ monitorTemplateId: TEMPLATE_ID }),
      ]);
      monitorTemplateFindByMock.mockResolvedValue([makeTemplate()]);

      const result: AutoImportRuleRunResult | null = await processScan();

      expect(result).toMatchObject({
        monitorsCreated: 0,
        monitorsSkippedAlreadyExisting: 1,
      });
      expect(monitorCreateMock).not.toHaveBeenCalled();
    });

    it("gives a device a Network Device template's monitor beside its Ping monitor (#10990)", async () => {
      const ping: Monitor = new Monitor();
      ping.id = ObjectID.generate();
      ping.name = "core-switch-01";
      ping.monitorType = MonitorType.Ping;
      const existingDevice: NetworkDevice = makeExistingDevice();
      ping.networkDeviceId = existingDevice.id!;

      scanFindOneByMock.mockResolvedValue(
        makeScan({ discoveredDevices: [makeHost()] }),
      );
      deviceFindByMock.mockResolvedValue([existingDevice]);
      answerMonitorReads({ tiedTo: [ping] });
      ruleFindByMock.mockResolvedValue([
        makeRule({ monitorTemplateId: TEMPLATE_ID }),
      ]);
      monitorTemplateFindByMock.mockResolvedValue([makeTemplate()]);

      const result: AutoImportRuleRunResult | null = await processScan();

      expect(result).toMatchObject({
        monitorsCreated: 1,
        monitorsSkippedAlreadyExisting: 0,
      });
    });

    it("lets a dry run predict the monitor a hand-made one does not stop, and skip the one the template already made (#10990)", async () => {
      const handMadeDevice: NetworkDevice = makeExistingDevice();
      const monitoredDevice: NetworkDevice = makeExistingDevice({
        id: new ObjectID("55555555-5555-4555-8555-555555555555"),
        name: "core-switch-02",
        hostname: "10.0.0.6",
      });

      mockRunNowScans([
        makeScan({
          discoveredDevices: [
            makeHost(),
            makeHost({ ipAddress: "10.0.0.6", sysName: "core-switch-02" }),
          ],
        }),
      ]);
      deviceFindByMock.mockResolvedValue([handMadeDevice, monitoredDevice]);
      answerMonitorReads({
        watching: [makeDeviceMonitor({ deviceId: handMadeDevice.id! })],
        madeFor: [
          makeDeviceMonitor({
            deviceId: monitoredDevice.id!,
            monitorTemplateId: TEMPLATE_ID,
            madeForDeviceId: monitoredDevice.id!,
          }),
        ],
      });
      ruleFindOneByMock.mockResolvedValue(
        makeRule({ monitorTemplateId: TEMPLATE_ID }),
      );
      ruleFindByMock.mockResolvedValue([]);
      monitorTemplateFindByMock.mockResolvedValue([makeTemplate()]);

      const result: AutoImportRuleRunResult = await runRule(true);

      expect(result).toMatchObject({
        isDryRun: true,
        hostsSkippedAlreadyRegistered: 2,
        monitorsWouldCreate: 1,
        monitorsSkippedAlreadyExisting: 1,
      });
      expect(monitorCreateMock).not.toHaveBeenCalled();
    });

    it("uses provenance to skip an automatic monitor that already exists", async () => {
      const existingDevice: NetworkDevice = makeExistingDevice();
      const existingMonitor: Monitor = new Monitor();
      existingMonitor.id = ObjectID.generate();
      existingMonitor.monitorType = MonitorType.NetworkDevice;
      existingMonitor.monitorTemplateId = TEMPLATE_ID;
      existingMonitor.autoProvisionedNetworkDeviceId = existingDevice.id!;
      existingMonitor.monitorSteps = makeMonitorSteps(
        existingDevice.id!.toString(),
      );

      scanFindOneByMock.mockResolvedValue(
        makeScan({ discoveredDevices: [makeHost()] }),
      );
      deviceFindByMock.mockResolvedValue([existingDevice]);
      monitorFindByMock.mockResolvedValue([existingMonitor]);
      ruleFindByMock.mockResolvedValue([
        makeRule({ monitorTemplateId: TEMPLATE_ID }),
      ]);
      monitorTemplateFindByMock.mockResolvedValue([makeTemplate()]);

      const result: AutoImportRuleRunResult | null = await processScan();

      expect(result).toMatchObject({
        monitorsCreated: 0,
        monitorsSkippedAlreadyExisting: 1,
      });
      expect(monitorCreateMock).not.toHaveBeenCalled();
      expect(monitorFindByMock).toHaveBeenCalledTimes(1);
    });

    /*
     * Issues #11260 and #11266: a person moved the rule's monitor to a
     * better template, or unlinked it, and the rule must never make the old
     * template's monitor for the device again - nor fight the person's
     * choice by putting it back. The monitor keeps the template it was
     * created from (Monitor.createdFromMonitorTemplateId), which the read
     * of the scan's devices' monitors and the shared duplicate rule read.
     */
    function movedMonitor(data: {
      deviceId: ObjectID;
      linkedTo?: ObjectID | undefined;
      createdFrom: ObjectID;
    }): Monitor {
      const monitor: Monitor = new Monitor();
      monitor.id = ObjectID.generate();
      monitor.name = "core-switch-01";
      monitor.monitorType = MonitorType.NetworkDevice;
      monitor.autoProvisionedNetworkDeviceId = data.deviceId;
      monitor.createdFromMonitorTemplateId = data.createdFrom;
      monitor.monitorSteps = makeMonitorSteps(data.deviceId.toString());

      if (data.linkedTo) {
        monitor.monitorTemplateId = data.linkedTo;
      }

      return monitor;
    }

    const BETTER_TEMPLATE_ID: ObjectID = new ObjectID(
      "abababab-abab-4bab-8bab-abababababab",
    );

    it("never makes the rule's template's monitor again for a device whose monitor a person moved to a better template (#11260)", async () => {
      const existingDevice: NetworkDevice = makeExistingDevice();

      scanFindOneByMock.mockResolvedValue(
        makeScan({ discoveredDevices: [makeHost()] }),
      );
      deviceFindByMock.mockResolvedValue([existingDevice]);
      monitorFindByMock.mockResolvedValue([
        movedMonitor({
          deviceId: existingDevice.id!,
          linkedTo: BETTER_TEMPLATE_ID,
          createdFrom: TEMPLATE_ID,
        }),
      ]);
      ruleFindByMock.mockResolvedValue([
        makeRule({ monitorTemplateId: TEMPLATE_ID }),
      ]);
      monitorTemplateFindByMock.mockResolvedValue([makeTemplate()]);

      const result: AutoImportRuleRunResult | null = await processScan();

      expect(result).toMatchObject({
        monitorsCreated: 0,
        monitorsSkippedAlreadyExisting: 1,
        monitorsFailed: 0,
      });
      expect(monitorCreateMock).not.toHaveBeenCalled();
      /*
       * Settled by the read of the scan's devices' monitors: no read of the
       * device's own.
       */
      expect(monitorFindByMock).toHaveBeenCalledTimes(1);
      expect(ownMonitorReads()).toBe(0);
    });

    it("never puts back a monitor a person unlinked from the rule's template (#11266)", async () => {
      const existingDevice: NetworkDevice = makeExistingDevice();

      scanFindOneByMock.mockResolvedValue(
        makeScan({ discoveredDevices: [makeHost()] }),
      );
      deviceFindByMock.mockResolvedValue([existingDevice]);
      monitorFindByMock.mockResolvedValue([
        movedMonitor({
          deviceId: existingDevice.id!,
          createdFrom: TEMPLATE_ID,
        }),
      ]);
      ruleFindByMock.mockResolvedValue([
        makeRule({ monitorTemplateId: TEMPLATE_ID }),
      ]);
      monitorTemplateFindByMock.mockResolvedValue([makeTemplate()]);

      const result: AutoImportRuleRunResult | null = await processScan();

      expect(result).toMatchObject({
        monitorsCreated: 0,
        monitorsSkippedAlreadyExisting: 1,
      });
      expect(monitorCreateMock).not.toHaveBeenCalled();
    });

    it("finds the moved monitor among the device's own when the read before the hosts did not see it, on a dry run too", async () => {
      const existingDevice: NetworkDevice = makeExistingDevice();
      const moved: Monitor = movedMonitor({
        deviceId: existingDevice.id!,
        linkedTo: BETTER_TEMPLATE_ID,
        createdFrom: TEMPLATE_ID,
      });

      mockRunNowScans([makeScan({ discoveredDevices: [makeHost()] })]);
      deviceFindByMock.mockResolvedValue([existingDevice]);
      /*
       * Made for the device after the run read the scan's devices'
       * monitors: only the device's own read before a create sees it.
       */
      answerMonitorReads({ primed: [], madeFor: [moved] });
      ruleFindOneByMock.mockResolvedValue(
        makeRule({ monitorTemplateId: TEMPLATE_ID }),
      );
      ruleFindByMock.mockResolvedValue([]);
      monitorTemplateFindByMock.mockResolvedValue([makeTemplate()]);

      const result: AutoImportRuleRunResult = await runRule(true);

      expect(result).toMatchObject({
        isDryRun: true,
        monitorsWouldCreate: 0,
        monitorsSkippedAlreadyExisting: 1,
      });
      expect(monitorCreateMock).not.toHaveBeenCalled();
    });

    it("still gives the device the rule's template's monitor when the one a person moved was created from another", async () => {
      const existingDevice: NetworkDevice = makeExistingDevice();

      scanFindOneByMock.mockResolvedValue(
        makeScan({ discoveredDevices: [makeHost()] }),
      );
      deviceFindByMock.mockResolvedValue([existingDevice]);
      monitorFindByMock.mockResolvedValue([
        movedMonitor({
          deviceId: existingDevice.id!,
          linkedTo: BETTER_TEMPLATE_ID,
          createdFrom: new ObjectID("cdcdcdcd-cdcd-4dcd-8dcd-cdcdcdcdcdcd"),
        }),
      ]);
      ruleFindByMock.mockResolvedValue([
        makeRule({ monitorTemplateId: TEMPLATE_ID }),
      ]);
      monitorTemplateFindByMock.mockResolvedValue([makeTemplate()]);

      const result: AutoImportRuleRunResult | null = await processScan();

      expect(result).toMatchObject({
        monitorsCreated: 1,
        monitorsSkippedAlreadyExisting: 0,
      });
    });

    it("deduplicates two matching rules that select the same template", async () => {
      scanFindOneByMock.mockResolvedValue(
        makeScan({ discoveredDevices: [makeHost()] }),
      );
      ruleFindByMock.mockResolvedValue([
        makeRule({ monitorTemplateId: TEMPLATE_ID }),
        makeRule({
          id: ObjectID.generate(),
          ipMatchTarget: undefined,
          sysNamePattern: "core-switch",
          monitorTemplateId: TEMPLATE_ID,
        }),
      ]);
      monitorTemplateFindByMock.mockResolvedValue([makeTemplate()]);

      const result: AutoImportRuleRunResult | null = await processScan();

      expect(result?.monitorsCreated).toBe(1);
      expect(monitorCreateMock).toHaveBeenCalledTimes(1);
      expect(monitorTemplateFindByMock).toHaveBeenCalledTimes(1);
    });

    it("creates one monitor per distinct template selected by matching rules", async () => {
      const secondTemplateId: ObjectID = new ObjectID(
        "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb",
      );
      scanFindOneByMock.mockResolvedValue(
        makeScan({ discoveredDevices: [makeHost()] }),
      );
      ruleFindByMock.mockResolvedValue([
        makeRule({ monitorTemplateId: TEMPLATE_ID }),
        makeRule({
          id: ObjectID.generate(),
          ipMatchTarget: undefined,
          sysNamePattern: "core-switch",
          monitorTemplateId: secondTemplateId,
        }),
      ]);
      monitorTemplateFindByMock.mockResolvedValue([
        makeTemplate(),
        makeTemplate({
          id: secondTemplateId,
          monitorName: "Interface health",
        }),
      ]);

      const result: AutoImportRuleRunResult | null = await processScan();

      expect(result?.monitorsCreated).toBe(2);
      expect(monitorCreateMock).toHaveBeenCalledTimes(2);
      expect(
        monitorCreateMock.mock.calls.map((call: Array<any>): string => {
          return call[0].data.monitorTemplateId.toString();
        }),
      ).toEqual([TEMPLATE_ID.toString(), secondTemplateId.toString()]);
    });

    it("reports monitor failures separately and leaves them retryable", async () => {
      scanFindOneByMock.mockResolvedValue(
        makeScan({ discoveredDevices: [makeHost()] }),
      );
      ruleFindByMock.mockResolvedValue([
        makeRule({ monitorTemplateId: TEMPLATE_ID }),
      ]);
      monitorTemplateFindByMock.mockResolvedValue([makeTemplate()]);
      monitorCreateMock.mockRejectedValueOnce(new Error("plan limit reached"));

      const firstResult: AutoImportRuleRunResult | null = await processScan();

      expect(firstResult).toMatchObject({
        devicesCreated: 1,
        monitorsCreated: 0,
        monitorsFailed: 1,
      });

      const created: NetworkDevice = createdDevice(0);
      jest.clearAllMocks();
      deviceFindByMock.mockResolvedValue([created]);
      monitorFindByMock.mockResolvedValue([]);
      monitorFindOneByMock.mockResolvedValue(null);
      monitorTemplateFindByMock.mockResolvedValue([makeTemplate()]);
      ruleFindByMock.mockResolvedValue([
        makeRule({ monitorTemplateId: TEMPLATE_ID }),
      ]);
      scanFindOneByMock.mockResolvedValue(
        makeScan({ discoveredDevices: [makeHost()] }),
      );
      scanUpdateMock.mockResolvedValue(undefined);
      monitorCreateMock.mockImplementation(
        ({ data }: { data: Monitor }): Promise<Monitor> => {
          return Promise.resolve(data);
        },
      );

      const retryResult: AutoImportRuleRunResult | null = await processScan();

      expect(retryResult).toMatchObject({
        devicesCreated: 0,
        monitorsCreated: 1,
        monitorsFailed: 0,
      });
    });

    /*
     * A ping-only host imports as a Probe device under ping-first polling —
     * pinged on schedule, walked once credentials arrive — so a Network
     * Device monitor on it is fed from its first poll: the reachability
     * criteria evaluate from the ping while the OID and interface criteria
     * wait, unevaluated, for a walk. It used to import monitor-backed with
     * polling off, and the engine skipped its monitor as inert.
     */
    it("provisions a Network Device monitor for a ping-only host, which imports as a Probe device", async () => {
      scanFindOneByMock.mockResolvedValue(
        makeScan({
          discoveredDevices: [makeHost({ snmpReachable: false })],
        }),
      );
      ruleFindByMock.mockResolvedValue([
        makeRule({
          includePingOnlyHosts: true,
          monitorTemplateId: TEMPLATE_ID,
        }),
      ]);
      monitorTemplateFindByMock.mockResolvedValue([makeTemplate()]);

      const result: AutoImportRuleRunResult | null = await processScan();

      expect(createdDevice(0).monitoringMethod).toBe(
        NetworkDeviceMonitoringMethod.Probe,
      );
      expect(result).toMatchObject({
        devicesCreated: 1,
        monitorsCreated: 1,
        monitorsSkippedUnsupportedHost: 0,
      });
      expect(monitorCreateMock).toHaveBeenCalledTimes(1);
    });

    /*
     * The DEVICE's method is the whole test, never the host's SNMP answer:
     * a Probe device the sweep happened to find without SNMP this time is
     * still polled, and still gets its monitor.
     */
    it("judges by the device's method, not by whether the host answered SNMP", async () => {
      const existingDevice: NetworkDevice = makeExistingDevice({
        monitoringMethod: NetworkDeviceMonitoringMethod.Probe,
      });
      scanFindOneByMock.mockResolvedValue(
        makeScan({ discoveredDevices: [makeHost({ snmpReachable: false })] }),
      );
      deviceFindByMock.mockResolvedValue([existingDevice]);
      ruleFindByMock.mockResolvedValue([
        makeRule({
          includePingOnlyHosts: true,
          monitorTemplateId: TEMPLATE_ID,
        }),
      ]);
      monitorTemplateFindByMock.mockResolvedValue([makeTemplate()]);

      const result: AutoImportRuleRunResult | null = await processScan();

      expect(result).toMatchObject({
        devicesCreated: 0,
        monitorsCreated: 1,
        monitorsSkippedUnsupportedHost: 0,
      });
      expect(monitorCreateMock).toHaveBeenCalledTimes(1);
    });

    it("does not backfill an SNMP monitor onto an existing monitor-backed device", async () => {
      const existingDevice: NetworkDevice = makeExistingDevice({
        monitoringMethod: "Monitor",
      });
      scanFindOneByMock.mockResolvedValue(
        makeScan({ discoveredDevices: [makeHost({ snmpReachable: true })] }),
      );
      deviceFindByMock.mockResolvedValue([existingDevice]);
      ruleFindByMock.mockResolvedValue([
        makeRule({ monitorTemplateId: TEMPLATE_ID }),
      ]);
      monitorTemplateFindByMock.mockResolvedValue([makeTemplate()]);

      const result: AutoImportRuleRunResult | null = await processScan();

      expect(result).toMatchObject({
        monitorsCreated: 0,
        monitorsSkippedUnsupportedHost: 1,
      });
      expect(monitorCreateMock).not.toHaveBeenCalled();
    });

    /*
     * The monitors made for a scan's devices are read once per sweep, before
     * its hosts; a monitor a person made from the template - made for no
     * device, so never among them - is seen all the same, because the
     * device's own monitors are read right before anything is made for it.
     */
    it("sees a monitor from the template a person made, which is made for no device", async () => {
      const existingDevice: NetworkDevice = makeExistingDevice();
      const madeLater: Monitor = makeDeviceMonitor({
        deviceId: existingDevice.id!,
        monitorTemplateId: TEMPLATE_ID,
      });

      scanFindOneByMock.mockResolvedValue(
        makeScan({ discoveredDevices: [makeHost()] }),
      );
      deviceFindByMock.mockResolvedValue([existingDevice]);
      answerMonitorReads({ primed: [madeLater], watching: [madeLater] });
      ruleFindByMock.mockResolvedValue([
        makeRule({ monitorTemplateId: TEMPLATE_ID }),
      ]);
      monitorTemplateFindByMock.mockResolvedValue([makeTemplate()]);

      const result: AutoImportRuleRunResult | null = await processScan();

      expect(result).toMatchObject({
        monitorsCreated: 0,
        monitorsSkippedAlreadyExisting: 1,
      });
      expect(monitorCreateMock).not.toHaveBeenCalled();
      // The monitors read by id are read with what tells a duplicate.
      const readById: { select: Record<string, unknown> } | undefined =
        monitorFindByMock.mock.calls
          .map((call: Array<unknown>) => {
            return call[0] as {
              query: Record<string, unknown>;
              select: Record<string, unknown>;
            };
          })
          .find((call: { query: Record<string, unknown> }): boolean => {
            return Boolean(call.query["_id"]);
          });
      expect(readById?.select).toMatchObject({
        monitorType: true,
        monitorTemplateId: true,
        monitorSteps: true,
      });
    });

    it("reports a conflicting drifted provenance row instead of treating it as a successful race winner", async () => {
      const existingDevice: NetworkDevice = makeExistingDevice();
      const otherDeviceId: ObjectID = new ObjectID(
        "cccccccc-cccc-4ccc-8ccc-cccccccccccc",
      );
      const driftedMonitor: Monitor = new Monitor();
      driftedMonitor.monitorType = MonitorType.NetworkDevice;
      driftedMonitor.monitorTemplateId = TEMPLATE_ID;
      driftedMonitor.autoProvisionedNetworkDeviceId = existingDevice.id!;
      driftedMonitor.monitorSteps = makeMonitorSteps(otherDeviceId.toString());

      scanFindOneByMock.mockResolvedValue(
        makeScan({ discoveredDevices: [makeHost()] }),
      );
      deviceFindByMock.mockResolvedValue([existingDevice]);
      /*
       * Neither among the scan's devices' monitors nor among the device's
       * own when they were read: another writer made it after both, and a
       * person has pointed it at another device since.
       */
      answerMonitorReads({});
      monitorCreateMock.mockRejectedValue(new Error("duplicate key"));
      monitorFindOneByMock.mockResolvedValue(driftedMonitor);
      ruleFindByMock.mockResolvedValue([
        makeRule({ monitorTemplateId: TEMPLATE_ID }),
      ]);
      monitorTemplateFindByMock.mockResolvedValue([makeTemplate()]);

      const result: AutoImportRuleRunResult | null = await processScan();

      expect(result).toMatchObject({
        monitorsCreated: 0,
        monitorsSkippedAlreadyExisting: 0,
        monitorsFailed: 1,
      });
      expect(monitorCreateMock).toHaveBeenCalledTimes(1);
      expect(monitorFindOneByMock.mock.calls[0]![0].select).toMatchObject({
        monitorType: true,
        monitorSteps: true,
        monitorTemplateId: true,
        autoProvisionedNetworkDeviceId: true,
      });
    });

    it("classifies a valid concurrent automatic create as an idempotent skip", async () => {
      const existingDevice: NetworkDevice = makeExistingDevice();
      const concurrentMonitor: Monitor = new Monitor();
      concurrentMonitor.monitorType = MonitorType.NetworkDevice;
      concurrentMonitor.monitorTemplateId = TEMPLATE_ID;
      concurrentMonitor.autoProvisionedNetworkDeviceId = existingDevice.id!;
      concurrentMonitor.monitorSteps = makeMonitorSteps(
        existingDevice.id!.toString(),
      );

      scanFindOneByMock.mockResolvedValue(
        makeScan({ discoveredDevices: [makeHost()] }),
      );
      deviceFindByMock.mockResolvedValue([existingDevice]);
      monitorFindByMock.mockResolvedValue([]);
      monitorCreateMock.mockRejectedValue(new Error("duplicate key"));
      monitorFindOneByMock.mockResolvedValue(concurrentMonitor);
      ruleFindByMock.mockResolvedValue([
        makeRule({ monitorTemplateId: TEMPLATE_ID }),
      ]);
      monitorTemplateFindByMock.mockResolvedValue([makeTemplate()]);

      const result: AutoImportRuleRunResult | null = await processScan();

      expect(result).toMatchObject({
        monitorsCreated: 0,
        monitorsSkippedAlreadyExisting: 1,
        monitorsFailed: 0,
      });
    });

    /*
     * ISSUE #10990. Deleting a template unlinks its monitors (the foreign key
     * sets monitorTemplateId to NULL), and the engine used to read such a
     * monitor as one a person configured - so every device an old template
     * had monitored was skipped by every new template, for good.
     */
    it("gives a device whose earlier template was deleted the rule's template's monitor (#10990)", async () => {
      const existingDevice: NetworkDevice = makeExistingDevice();
      const orphanedMonitor: Monitor = makeDeviceMonitor({
        deviceId: existingDevice.id!,
        madeForDeviceId: existingDevice.id!,
      });

      scanFindOneByMock.mockResolvedValue(
        makeScan({ discoveredDevices: [makeHost()] }),
      );
      deviceFindByMock.mockResolvedValue([existingDevice]);
      answerMonitorReads({
        primed: [orphanedMonitor],
        madeFor: [orphanedMonitor],
        watching: [orphanedMonitor],
      });
      ruleFindByMock.mockResolvedValue([
        makeRule({ monitorTemplateId: TEMPLATE_ID }),
      ]);
      monitorTemplateFindByMock.mockResolvedValue([makeTemplate()]);

      const result: AutoImportRuleRunResult | null = await processScan();

      expect(result).toMatchObject({
        monitorsCreated: 1,
        monitorsSkippedAlreadyExisting: 0,
      });
      expect(provisionedMonitor(0).monitorTemplateId?.toString()).toBe(
        TEMPLATE_ID.toString(),
      );
    });

    it("still skips a device that has the template's monitor made for it", async () => {
      const existingDevice: NetworkDevice = makeExistingDevice();
      const fromTheTemplate: Monitor = makeDeviceMonitor({
        deviceId: existingDevice.id!,
        monitorTemplateId: TEMPLATE_ID,
        madeForDeviceId: existingDevice.id!,
      });

      scanFindOneByMock.mockResolvedValue(
        makeScan({ discoveredDevices: [makeHost()] }),
      );
      deviceFindByMock.mockResolvedValue([existingDevice]);
      // Made after the read of the scan's devices' monitors.
      answerMonitorReads({ primed: [], madeFor: [fromTheTemplate] });
      ruleFindByMock.mockResolvedValue([
        makeRule({ monitorTemplateId: TEMPLATE_ID }),
      ]);
      monitorTemplateFindByMock.mockResolvedValue([makeTemplate()]);

      const result: AutoImportRuleRunResult | null = await processScan();

      expect(result).toMatchObject({
        monitorsCreated: 0,
        monitorsSkippedAlreadyExisting: 1,
      });
      expect(monitorCreateMock).not.toHaveBeenCalled();
    });

    it("attempts one failed device-template key only once per run even when the host is duplicated", async () => {
      scanFindOneByMock.mockResolvedValue(
        makeScan({ discoveredDevices: [makeHost(), makeHost()] }),
      );
      ruleFindByMock.mockResolvedValue([
        makeRule({ monitorTemplateId: TEMPLATE_ID }),
      ]);
      monitorTemplateFindByMock.mockResolvedValue([makeTemplate()]);
      monitorCreateMock.mockRejectedValue(new Error("plan limit reached"));

      const result: AutoImportRuleRunResult | null = await processScan();

      expect(result).toMatchObject({
        monitorsCreated: 0,
        monitorsFailed: 1,
      });
      expect(monitorCreateMock).toHaveBeenCalledTimes(1);
    });

    it("reports a missing template consistently instead of promising it in a dry run", async () => {
      ruleFindOneByMock.mockResolvedValue(
        makeRule({ monitorTemplateId: TEMPLATE_ID }),
      );
      ruleFindByMock.mockResolvedValue([]);
      monitorTemplateFindByMock.mockResolvedValue([]);
      mockRunNowScans([makeScan({ discoveredDevices: [makeHost()] })]);

      const result: AutoImportRuleRunResult = await runRule(true);

      expect(result).toMatchObject({
        monitorsWouldCreate: 0,
        monitorsFailed: 1,
      });
      expect(monitorCreateMock).not.toHaveBeenCalled();
    });

    /*
     * OneUptime/oneuptime#3643, the report this whole block exists for.
     *
     * An estate of 501 devices that a previous run already imported, and a
     * rule whose Monitor Template no longer resolves. The template is a
     * property of the RULE: it fails for the first device and for all 500
     * after it, and no amount of running again changes that.
     *
     * What the customer saw was the engine re-proving that 500 times, one
     * wasted monitor budget slot at a time, until the budget ran out — then
     * reporting "Stopped at the run cap - run again to continue", with no hint
     * of what was actually wrong. What it must do instead is settle the
     * verdict once, count every monitor that is genuinely missing, and say
     * why.
     */
    it("settles an unresolvable template once instead of re-failing it per device", async () => {
      const hosts: Array<DiscoveredNetworkDevice> = Array.from(
        { length: MAX_MONITORS_PER_AUTO_IMPORT_RUN + 1 },
        (_value: unknown, index: number): DiscoveredNetworkDevice => {
          return makeHost({
            ipAddress: `10.2.${Math.floor(index / 256)}.${index % 256}`,
            sysName: `missing-template-switch-${index}`,
          });
        },
      );
      const devices: Array<NetworkDevice> = hosts.map(
        (host: DiscoveredNetworkDevice): NetworkDevice => {
          return makeExistingDevice({
            id: ObjectID.generate(),
            hostname: host.ipAddress,
            name: host.sysName,
          });
        },
      );

      ruleFindOneByMock.mockResolvedValue(
        makeRule({
          ipMatchTarget: "10.0.0.0/8",
          monitorTemplateId: TEMPLATE_ID,
        }),
      );
      ruleFindByMock.mockResolvedValue([]);
      deviceFindByMock.mockResolvedValue(devices);
      monitorTemplateFindByMock.mockResolvedValue([]);
      mockRunNowScans([makeScan({ discoveredDevices: hosts })]);

      const result: AutoImportRuleRunResult = await runRule(false);

      expect(result).toMatchObject({
        hostsMatched: hosts.length,
        hostsSkippedAlreadyRegistered: hosts.length,
        devicesCreated: 0,
        monitorsCreated: 0,
        // Every device really is missing its monitor, so every one is counted.
        monitorsFailed: hosts.length,
        monitorProvisioningHalted: true,
        /*
         * Nothing was cut short by a cap, so nothing is waiting for another
         * run. This is the misleading half of the customer's dialog.
         */
        isTruncated: false,
      });

      expect(result.monitorFailureReasons).toEqual([
        "This rule's Monitor Template could not be loaded. It may have been deleted, moved to another project, or changed to a kind of monitor that cannot check a device. Edit the rule and pick a Network Device, Ping, IP, Port, NTP, Website, API or SSL Certificate template.",
      ]);
      expect(monitorCreateMock).not.toHaveBeenCalled();

      /*
       * And it costs one log line and one budget slot, not 500 of each. The
       * per-device race check is an unindexed search of the monitor step
       * payload; running it 500 times to reach the same verdict is the other
       * half of what made this run expensive.
       */
      expect(
        loggerErrorMock.mock.calls.filter((call: Array<unknown>): boolean => {
          return String(call[0]).includes("is missing, deleted, or not a");
        }),
      ).toHaveLength(1);
      expect(monitorFindByMock.mock.calls.length).toBeLessThanOrEqual(2);
    });

    it("reports the same unresolvable template on a dry run without a cap", async () => {
      const hosts: Array<DiscoveredNetworkDevice> = Array.from(
        { length: MAX_MONITORS_PER_AUTO_IMPORT_RUN + 1 },
        (_value: unknown, index: number): DiscoveredNetworkDevice => {
          return makeHost({
            ipAddress: `10.2.${Math.floor(index / 256)}.${index % 256}`,
            sysName: `missing-template-switch-${index}`,
          });
        },
      );
      const devices: Array<NetworkDevice> = hosts.map(
        (host: DiscoveredNetworkDevice): NetworkDevice => {
          return makeExistingDevice({
            id: ObjectID.generate(),
            hostname: host.ipAddress,
            name: host.sysName,
          });
        },
      );

      ruleFindOneByMock.mockResolvedValue(
        makeRule({
          ipMatchTarget: "10.0.0.0/8",
          monitorTemplateId: TEMPLATE_ID,
        }),
      );
      ruleFindByMock.mockResolvedValue([]);
      deviceFindByMock.mockResolvedValue(devices);
      monitorTemplateFindByMock.mockResolvedValue([]);
      mockRunNowScans([makeScan({ discoveredDevices: hosts })]);

      const result: AutoImportRuleRunResult = await runRule(true);

      expect(result).toMatchObject({
        monitorsWouldCreate: 0,
        monitorsFailed: hosts.length,
        monitorProvisioningHalted: true,
        isTruncated: false,
        isDryRun: true,
      });
      expect(monitorCreateMock).not.toHaveBeenCalled();
    });

    /*
     * The other shape of the same report: the template resolves fine, and
     * every create fails the same way anyway — a plan limit, criteria naming
     * a monitor status that no longer exists, a database refusing writes.
     * Indistinguishable from a per-host failure on the first device, so the
     * engine tries, and stops once the evidence is decisive.
     */
    it("stops provisioning after the same create failure repeats for every device", async () => {
      const hosts: Array<DiscoveredNetworkDevice> = Array.from(
        { length: MAX_MONITORS_PER_AUTO_IMPORT_RUN + 1 },
        (_value: unknown, index: number): DiscoveredNetworkDevice => {
          return makeHost({
            ipAddress: `10.3.${Math.floor(index / 256)}.${index % 256}`,
            sysName: `systemic-switch-${index}`,
          });
        },
      );
      const devices: Array<NetworkDevice> = hosts.map(
        (host: DiscoveredNetworkDevice): NetworkDevice => {
          return makeExistingDevice({
            id: ObjectID.generate(),
            hostname: host.ipAddress,
            name: host.sysName,
          });
        },
      );

      ruleFindOneByMock.mockResolvedValue(
        makeRule({
          ipMatchTarget: "10.0.0.0/8",
          monitorTemplateId: TEMPLATE_ID,
        }),
      );
      ruleFindByMock.mockResolvedValue([]);
      deviceFindByMock.mockResolvedValue(devices);
      monitorFindByMock.mockResolvedValue([]);
      monitorFindOneByMock.mockResolvedValue(null);
      monitorTemplateFindByMock.mockResolvedValue([makeTemplate()]);
      monitorCreateMock.mockRejectedValue(
        new BadDataException(
          "You have reached the maximum allowed monitor limit for the free plan.",
        ),
      );
      mockRunNowScans([makeScan({ discoveredDevices: hosts })]);

      const result: AutoImportRuleRunResult = await runRule(false);

      expect(monitorCreateMock).toHaveBeenCalledTimes(
        MAX_CONSECUTIVE_MONITOR_CREATE_FAILURES,
      );
      expect(result).toMatchObject({
        monitorsCreated: 0,
        monitorsFailed: hosts.length,
        monitorProvisioningHalted: true,
        isTruncated: false,
      });
      expect(result.monitorFailureReasons).toEqual([
        "You have reached the maximum allowed monitor limit for the free plan.",
      ]);
    });

    /*
     * The guard has to stay narrow, or it becomes a new way to lose monitors.
     * Failures that differ are per-host failures: every device still gets its
     * try.
     */
    it("keeps trying every device when the failures are not identical", async () => {
      const hosts: Array<DiscoveredNetworkDevice> = Array.from(
        { length: 30 },
        (_value: unknown, index: number): DiscoveredNetworkDevice => {
          return makeHost({
            ipAddress: `10.4.0.${index}`,
            sysName: `varied-switch-${index}`,
          });
        },
      );
      const devices: Array<NetworkDevice> = hosts.map(
        (host: DiscoveredNetworkDevice): NetworkDevice => {
          return makeExistingDevice({
            id: ObjectID.generate(),
            hostname: host.ipAddress,
            name: host.sysName,
          });
        },
      );

      ruleFindOneByMock.mockResolvedValue(
        makeRule({
          ipMatchTarget: "10.0.0.0/8",
          monitorTemplateId: TEMPLATE_ID,
        }),
      );
      ruleFindByMock.mockResolvedValue([]);
      deviceFindByMock.mockResolvedValue(devices);
      monitorFindByMock.mockResolvedValue([]);
      monitorFindOneByMock.mockResolvedValue(null);
      monitorTemplateFindByMock.mockResolvedValue([makeTemplate()]);

      let attempt: number = 0;
      monitorCreateMock.mockImplementation((): Promise<Monitor> => {
        attempt++;
        return Promise.reject(new Error(`name collision on device ${attempt}`));
      });
      mockRunNowScans([makeScan({ discoveredDevices: hosts })]);

      const result: AutoImportRuleRunResult = await runRule(false);

      expect(monitorCreateMock).toHaveBeenCalledTimes(hosts.length);
      expect(result).toMatchObject({
        monitorsFailed: hosts.length,
        monitorProvisioningHalted: false,
      });
      // Distinct reasons are reported, bounded.
      expect(result.monitorFailureReasons).toHaveLength(3);
    });

    /*
     * The guard must never cost an established estate its monitors. Once this
     * run has provisioned even one, the create pipeline is known to work, and
     * everything after it is a per-host failure however many of them there are
     * and however alike they read.
     */
    it("never gives up once the run has created a monitor at all", async () => {
      const hosts: Array<DiscoveredNetworkDevice> = Array.from(
        { length: MAX_CONSECUTIVE_MONITOR_CREATE_FAILURES * 3 },
        (_value: unknown, index: number): DiscoveredNetworkDevice => {
          return makeHost({
            ipAddress: `10.7.0.${index}`,
            sysName: `established-switch-${index}`,
          });
        },
      );
      const devices: Array<NetworkDevice> = hosts.map(
        (host: DiscoveredNetworkDevice): NetworkDevice => {
          return makeExistingDevice({
            id: ObjectID.generate(),
            hostname: host.ipAddress,
            name: host.sysName,
          });
        },
      );

      ruleFindOneByMock.mockResolvedValue(
        makeRule({
          ipMatchTarget: "10.0.0.0/8",
          monitorTemplateId: TEMPLATE_ID,
        }),
      );
      ruleFindByMock.mockResolvedValue([]);
      deviceFindByMock.mockResolvedValue(devices);
      monitorFindByMock.mockResolvedValue([]);
      monitorFindOneByMock.mockResolvedValue(null);
      monitorTemplateFindByMock.mockResolvedValue([makeTemplate()]);

      let call: number = 0;
      monitorCreateMock.mockImplementation(
        ({ data }: { data: Monitor }): Promise<Monitor> => {
          call++;
          if (call === 1) {
            return Promise.resolve(data);
          }
          return Promise.reject(new Error("name already in use"));
        },
      );
      mockRunNowScans([makeScan({ discoveredDevices: hosts })]);

      const result: AutoImportRuleRunResult = await runRule(false);

      expect(monitorCreateMock).toHaveBeenCalledTimes(hosts.length);
      expect(result).toMatchObject({
        monitorsCreated: 1,
        monitorsFailed: hosts.length - 1,
        monitorProvisioningHalted: false,
      });
    });

    it("lets one success reset the systemic-failure streak", async () => {
      const hosts: Array<DiscoveredNetworkDevice> = Array.from(
        { length: MAX_CONSECUTIVE_MONITOR_CREATE_FAILURES * 2 - 1 },
        (_value: unknown, index: number): DiscoveredNetworkDevice => {
          return makeHost({
            ipAddress: `10.5.0.${index}`,
            sysName: `recovering-switch-${index}`,
          });
        },
      );
      const devices: Array<NetworkDevice> = hosts.map(
        (host: DiscoveredNetworkDevice): NetworkDevice => {
          return makeExistingDevice({
            id: ObjectID.generate(),
            hostname: host.ipAddress,
            name: host.sysName,
          });
        },
      );

      ruleFindOneByMock.mockResolvedValue(
        makeRule({
          ipMatchTarget: "10.0.0.0/8",
          monitorTemplateId: TEMPLATE_ID,
        }),
      );
      ruleFindByMock.mockResolvedValue([]);
      deviceFindByMock.mockResolvedValue(devices);
      monitorFindByMock.mockResolvedValue([]);
      monitorFindOneByMock.mockResolvedValue(null);
      monitorTemplateFindByMock.mockResolvedValue([makeTemplate()]);

      /*
       * Fail one short of the threshold, succeed once, then fail one short
       * again. Without the reset the second stretch would inherit the first
       * and halt the run.
       */
      let call: number = 0;
      monitorCreateMock.mockImplementation(
        ({ data }: { data: Monitor }): Promise<Monitor> => {
          call++;
          if (call === MAX_CONSECUTIVE_MONITOR_CREATE_FAILURES) {
            return Promise.resolve(data);
          }
          return Promise.reject(new Error("transient write failure"));
        },
      );
      mockRunNowScans([makeScan({ discoveredDevices: hosts })]);

      const result: AutoImportRuleRunResult = await runRule(false);

      expect(monitorCreateMock).toHaveBeenCalledTimes(hosts.length);
      expect(result).toMatchObject({
        monitorsCreated: 1,
        monitorsFailed: hosts.length - 1,
        monitorProvisioningHalted: false,
      });
    });

    /*
     * Overlapping scans of the same subnet are normal, and a host in both is
     * ONE device with one missing monitor. The short circuit has to keep the
     * same (device, template) bookkeeping a real attempt does, or the report
     * inflates itself once per scan that mentions the host.
     */
    it("counts a halted device once even when two scans carry the same host", async () => {
      const host: DiscoveredNetworkDevice = makeHost({
        ipAddress: "10.6.0.1",
        sysName: "overlapping-switch",
      });
      const device: NetworkDevice = makeExistingDevice({
        id: ObjectID.generate(),
        hostname: host.ipAddress,
        name: host.sysName,
      });

      ruleFindOneByMock.mockResolvedValue(
        makeRule({
          ipMatchTarget: "10.0.0.0/8",
          monitorTemplateId: TEMPLATE_ID,
        }),
      );
      ruleFindByMock.mockResolvedValue([]);
      deviceFindByMock.mockResolvedValue([device]);
      monitorTemplateFindByMock.mockResolvedValue([]);
      mockRunNowScans([
        makeScan({ discoveredDevices: [host] }),
        makeScan({ discoveredDevices: [host] }),
      ]);

      const result: AutoImportRuleRunResult = await runRule(false);

      expect(result).toMatchObject({
        hostsMatched: 2,
        monitorsFailed: 1,
        monitorProvisioningHalted: true,
      });
    });

    it("records why a device could not be imported", async () => {
      scanFindOneByMock.mockResolvedValue(
        makeScan({ discoveredDevices: [makeHost()] }),
      );
      ruleFindByMock.mockResolvedValue([makeRule()]);
      deviceFindOneByMock.mockResolvedValue(null);
      createMock.mockRejectedValue(
        new BadDataException("Network device name is too long."),
      );

      const result: AutoImportRuleRunResult | null = await processScan();

      expect(result).toMatchObject({ devicesCreated: 0, devicesFailed: 1 });
      expect(result?.deviceFailureReasons).toEqual([
        "Network device name is too long.",
      ]);
    });
  });

  /*
   * An over-long "address" is junk that would fail the varchar(100)
   * hostname on every pass, identically, forever — so it is refused before
   * any counting rather than logged as a devicesFailed per worker tick.
   */
  it("skips a host whose address could never be a hostname, before any counting", async () => {
    scanFindOneByMock.mockResolvedValue(
      makeScan({
        discoveredDevices: [
          makeHost({ ipAddress: "9".repeat(101) }),
          makeHost(),
        ],
      }),
    );

    const result: AutoImportRuleRunResult | null = await processScan();

    // The junk row was never evaluated, let alone matched or attempted.
    expect(result).toMatchObject({
      hostsEvaluated: 1,
      hostsMatched: 1,
      devicesCreated: 1,
      devicesFailed: 0,
    });
    expect(createMock).toHaveBeenCalledTimes(1);
    expect(createdDevice(0).hostname).toBe("10.0.0.5");
  });

  describe("the create-failure protocol", () => {
    /*
     * Names are unique per project while addresses are not, and two devices
     * legitimately sharing a sysName is common on real estates. When the
     * ADDRESS is still free after a failed create, the name was the problem
     * — one retry under the address-suffixed fallback settles it.
     */
    it("retries a name collision once under the fallback name", async () => {
      scanFindOneByMock.mockResolvedValue(
        makeScan({ discoveredDevices: [makeHost()] }),
      );
      createMock
        .mockRejectedValueOnce(
          new BadDataException("Network Device with this name already exists."),
        )
        .mockResolvedValueOnce({});
      // The address re-check finds nothing: the name really was the problem.
      deviceFindOneByMock.mockResolvedValue(null);

      const result: AutoImportRuleRunResult | null = await processScan();

      expect(createMock).toHaveBeenCalledTimes(2);
      // Same device both times; only the name changed.
      expect(createdDevice(0).name).toBe("core-switch-01");
      expect(createdDevice(1).name).toBe("core-switch-01 (10.0.0.5)");
      expect(createdDevice(1).name!.endsWith(" (10.0.0.5)")).toBe(true);
      expect(createdDevice(1).hostname).toBe("10.0.0.5");

      expect(result).toMatchObject({
        devicesCreated: 1,
        devicesFailed: 0,
        hostsSkippedAlreadyRegistered: 0,
      });
    });

    /*
     * Losing a race to a concurrent import of the SAME host must read as
     * "already registered" — retrying under a new name here would spawn a
     * renamed twin of a device that now exists.
     */
    it("reads a lost create race as already-registered, with no rename retry", async () => {
      scanFindOneByMock.mockResolvedValue(
        makeScan({ discoveredDevices: [makeHost()] }),
      );
      createMock.mockRejectedValueOnce(
        new BadDataException("Network Device with this name already exists."),
      );
      // The address re-check finds a device: someone imported it meanwhile.
      devicesByHostnamesMock
        .mockResolvedValueOnce(new Map<string, NetworkDevice>())
        .mockResolvedValueOnce(
          new Map<string, NetworkDevice>([
            [
              "10.0.0.5",
              {
                id: new ObjectID("44444444-4444-4444-8444-444444444444"),
                hostname: "10.0.0.5",
              } as unknown as NetworkDevice,
            ],
          ]),
        );

      const result: AutoImportRuleRunResult | null = await processScan();

      expect(createMock).toHaveBeenCalledTimes(1);

      // Asked as the scan's probe sees the address (issue #9677).
      const recheck: {
        hostnames: Array<string>;
        select: Record<string, unknown>;
        seenFrom: { probeIds: Array<unknown>; whenReachUnknown: string };
      } = devicesByHostnamesMock.mock.calls[1]![0];
      expect(recheck.hostnames).toEqual(["10.0.0.5"]);
      expect(recheck.select["projectId"]).toBe(true);
      expect(recheck.seenFrom).toEqual({
        probeIds: [PROBE_ID],
        whenReachUnknown: WhenReachUnknown.OnlyDeviceAnywhere,
      });
      expect(result).toMatchObject({
        hostsMatched: 1,
        hostsSkippedAlreadyRegistered: 1,
        devicesCreated: 0,
        devicesFailed: 0,
      });
    });

    /*
     * Two branches can each have a router called "core-switch-01" at
     * 10.0.0.5 (issue #9677). Branch C's create collides with branch A's
     * name - but branch A's router is not at the address branch C's probe
     * sees, so the name was the problem: the fallback name settles it, and
     * branch C's router is not left out as "already registered".
     */
    it("retries a name another branch's device at the same address holds, never reading it as a lost race", async () => {
      const BRANCH_A_PROBE: ObjectID = new ObjectID(
        "a2000000-0000-4000-8000-000000000001",
      );
      const branchARouter: NetworkDevice = {
        id: new ObjectID("a3000000-0000-4000-8000-000000000001"),
        hostname: "10.0.0.5",
        name: "core-switch-01",
        probeId: BRANCH_A_PROBE,
      } as unknown as NetworkDevice;

      // The lookup answers the devices the scan's probe polls.
      devicesByHostnamesMock.mockImplementation(
        async (data: {
          hostnames: Array<string>;
          seenFrom?: { probeIds: Array<{ toString(): string }> };
        }): Promise<Map<string, NetworkDevice>> => {
          const probeIds: Array<string> = (data.seenFrom?.probeIds || []).map(
            (probeId: { toString(): string }): string => {
              return probeId.toString();
            },
          );

          return probeIds.includes(BRANCH_A_PROBE.toString()) &&
            data.hostnames.includes("10.0.0.5")
            ? new Map<string, NetworkDevice>([["10.0.0.5", branchARouter]])
            : new Map<string, NetworkDevice>();
        },
      );
      scanFindOneByMock.mockResolvedValue(
        makeScan({ discoveredDevices: [makeHost()] }),
      );
      createMock
        .mockRejectedValueOnce(
          new BadDataException("Network Device with this name already exists."),
        )
        .mockResolvedValueOnce({});

      const result: AutoImportRuleRunResult | null = await processScan();

      expect(createMock).toHaveBeenCalledTimes(2);
      expect(createdDevice(1).name).toBe("core-switch-01 (10.0.0.5)");
      expect(result).toMatchObject({
        devicesCreated: 1,
        hostsSkippedAlreadyRegistered: 0,
      });
    });

    it("leaves out a host whose address holds devices its probe cannot tell apart, giving none a monitor", async () => {
      devicesByHostnamesMock.mockImplementation(
        async (data: {
          ambiguousHostnames?: Set<string>;
        }): Promise<Map<string, NetworkDevice>> => {
          data.ambiguousHostnames?.add("10.0.0.5");
          return new Map<string, NetworkDevice>();
        },
      );
      scanFindOneByMock.mockResolvedValue(
        makeScan({ discoveredDevices: [makeHost()] }),
      );

      const result: AutoImportRuleRunResult | null = await processScan();

      expect(createMock).not.toHaveBeenCalled();
      expect(monitorCreateMock).not.toHaveBeenCalled();
      expect(result).toMatchObject({
        hostsMatched: 1,
        hostsSkippedAlreadyRegistered: 1,
        devicesCreated: 0,
        devicesFailed: 0,
      });
    });
  });

  /*
   * The cap turns "a typo'd rule meets a huge subnet" into a few paced
   * worker ticks instead of one burst of thousands of creates — and the
   * UNSTAMPED marker is what makes the next tick resume where this one
   * stopped, with idempotency skipping everything already created.
   */
  it("stops at the device cap and leaves the marker unstamped so the next tick resumes", async () => {
    const hosts: Array<DiscoveredNetworkDevice> = makeHostsBeyondTheCap();

    scanFindOneByMock.mockResolvedValue(makeScan({ discoveredDevices: hosts }));
    ruleFindByMock.mockResolvedValue([
      makeRule({ ipMatchTarget: "10.0.0.0/8" }),
    ]);

    const result: AutoImportRuleRunResult | null = await processScan();

    expect(createMock).toHaveBeenCalledTimes(MAX_DEVICES_PER_AUTO_IMPORT_RUN);
    expect(result).toMatchObject({
      devicesCreated: MAX_DEVICES_PER_AUTO_IMPORT_RUN,
      isTruncated: true,
    });

    /*
     * The marker stays NULL - this scan is not done - and with the hosts
     * never written back (issue #9906) nothing else is written either.
     */
    expect(scanUpdateMock).not.toHaveBeenCalled();
  });

  it("does not stamp a later scan when an earlier scan exactly exhausted the shared project budget", async () => {
    scanFindOneByMock.mockResolvedValue(
      makeScan({ discoveredDevices: [makeHost()] }),
    );
    ruleFindByMock.mockResolvedValue([
      makeRule({ ipMatchTarget: "10.0.0.0/8" }),
    ]);
    const attemptBudgets: ImportAttemptBudgetsByProjectId = new Map([
      [
        PROJECT_ID.toString(),
        {
          deviceCount: MAX_DEVICES_PER_AUTO_IMPORT_RUN,
          monitorCount: 0,
        },
      ],
    ]);

    const result: AutoImportRuleRunResult | null =
      await NetworkDeviceAutoImportRuleEngineService.processCompletedScan({
        scanId: SCAN_ID,
        existingHostnamesByProjectId: new Map(),
        attemptBudgetsByProjectId: attemptBudgets,
      });

    expect(result).toMatchObject({
      devicesCreated: 0,
      devicesFailed: 0,
      isTruncated: true,
    });
    expect(createMock).not.toHaveBeenCalled();
    // This scan contains unattempted work. The next sweep must see it again.
    expect(scanUpdateMock).not.toHaveBeenCalled();
    expect(
      loggerErrorMock.mock.calls.some((call: Array<unknown>) => {
        return String(call[0]).includes("without making progress");
      }),
    ).toBe(false);
  });

  it("does not read a device's monitors after the inherited monitor budget is exhausted", async () => {
    const existingDevice: NetworkDevice = makeExistingDevice();
    scanFindOneByMock.mockResolvedValue(
      makeScan({ discoveredDevices: [makeHost()] }),
    );
    deviceFindByMock.mockResolvedValue([existingDevice]);
    ruleFindByMock.mockResolvedValue([
      makeRule({ monitorTemplateId: TEMPLATE_ID }),
    ]);
    monitorTemplateFindByMock.mockResolvedValue([makeTemplate()]);
    const attemptBudgets: ImportAttemptBudgetsByProjectId = new Map([
      [
        PROJECT_ID.toString(),
        {
          deviceCount: 0,
          monitorCount: MAX_MONITORS_PER_AUTO_IMPORT_RUN,
        },
      ],
    ]);

    const result: AutoImportRuleRunResult | null =
      await NetworkDeviceAutoImportRuleEngineService.processCompletedScan({
        scanId: SCAN_ID,
        existingHostnamesByProjectId: new Map(),
        existingMonitorsByProjectId: new Map(),
        attemptBudgetsByProjectId: attemptBudgets,
      });

    expect(result).toMatchObject({
      monitorsCreated: 0,
      monitorsFailed: 0,
      isTruncated: true,
    });
    /*
     * Only the monitors made for the scan's one device, read before its
     * hosts; the host's own monitors are never read.
     */
    expect(monitorFindByMock).toHaveBeenCalledTimes(1);
    expect(devicesPrimed()).toEqual([[makeExistingDevice().id!.toString()]]);
    expect(ownMonitorReads()).toBe(0);
    expect(monitorsWatchingMock).not.toHaveBeenCalled();
    expect(monitorCreateMock).not.toHaveBeenCalled();
    expect(scanUpdateMock).not.toHaveBeenCalled();
  });

  it("does not retire unattempted hosts when a partial inherited budget is exhausted by failures", async () => {
    scanFindOneByMock.mockResolvedValue(
      makeScan({
        discoveredDevices: [
          makeHost(),
          makeHost({ ipAddress: "10.0.0.6", sysName: "core-switch-02" }),
        ],
      }),
    );
    ruleFindByMock.mockResolvedValue([
      makeRule({ ipMatchTarget: "10.0.0.0/8" }),
    ]);
    createMock.mockRejectedValue(new BadDataException("create is broken"));
    deviceFindOneByMock.mockResolvedValue(null);
    const attemptBudgets: ImportAttemptBudgetsByProjectId = new Map([
      [
        PROJECT_ID.toString(),
        {
          deviceCount: MAX_DEVICES_PER_AUTO_IMPORT_RUN - 1,
          monitorCount: 0,
        },
      ],
    ]);

    const result: AutoImportRuleRunResult | null =
      await NetworkDeviceAutoImportRuleEngineService.processCompletedScan({
        scanId: SCAN_ID,
        existingHostnamesByProjectId: new Map(),
        attemptBudgetsByProjectId: attemptBudgets,
      });

    expect(result).toMatchObject({
      hostsEvaluated: 2,
      hostsMatched: 2,
      devicesCreated: 0,
      devicesFailed: 1,
      isTruncated: true,
    });
    expect(createMock).toHaveBeenCalledTimes(2); // primary + fallback name
    expect(scanUpdateMock).not.toHaveBeenCalled();
  });

  /*
   * The resume protocol's other half: a truncated pass that created NOTHING
   * — every attempt failed — is stamped anyway. Leaving the marker NULL
   * would have the sweep repeat the identical doomed pass every tick
   * forever; the operator gets an error log and Run Now instead.
   */
  it("stamps a zero-progress truncated pass instead of retrying it forever", async () => {
    scanFindOneByMock.mockResolvedValue(
      makeScan({ discoveredDevices: makeHostsBeyondTheCap() }),
    );
    ruleFindByMock.mockResolvedValue([
      makeRule({ ipMatchTarget: "10.0.0.0/8" }),
    ]);
    // Every create fails, first attempt and fallback-name retry alike…
    createMock.mockRejectedValue(new BadDataException("create is broken"));
    // …and the address re-check keeps saying the host is NOT registered.
    deviceFindOneByMock.mockResolvedValue(null);

    const result: AutoImportRuleRunResult | null = await processScan();

    expect(result).toMatchObject({
      devicesCreated: 0,
      devicesFailed: MAX_DEVICES_PER_AUTO_IMPORT_RUN,
      isTruncated: true,
    });

    // The marker IS stamped: this pass is retired, not resumed.
    expect(scanUpdateMock).toHaveBeenCalledTimes(1);
    const updateCall: any = scanUpdateMock.mock.calls[0]![0];
    expect(Object.keys(updateCall.data)).toEqual(["autoImportProcessedAt"]);

    // And the operator is told, loudly, why nothing imported.
    expect(
      loggerErrorMock.mock.calls.some((call: Array<unknown>) => {
        return String(call[0]).includes("without making progress");
      }),
    ).toBe(true);
  });

  /*
   * A late result can land on a reaper-Failed scan hours after its sweep,
   * and a worker outage leaves a backlog; silently importing an hours-old
   * host list is the wrong surprise. Old results are retired unimported —
   * Run Now remains the deliberate way to reach them.
   */
  it("stamps results older than MAX_RESULT_AGE_IN_HOURS without importing", async () => {
    scanFindOneByMock.mockResolvedValue(
      makeScan({
        discoveredDevices: [makeHost()],
        completedAt: OneUptimeDate.getSomeHoursAgo(MAX_RESULT_AGE_IN_HOURS + 1),
      }),
    );

    const result: AutoImportRuleRunResult | null = await processScan();

    expect(result).toBeNull();
    expect(createMock).not.toHaveBeenCalled();

    expect(scanUpdateMock).toHaveBeenCalledTimes(1);
    const updateCall: any = scanUpdateMock.mock.calls[0]![0];
    expect(Object.keys(updateCall.data)).toEqual(["autoImportProcessedAt"]);
  });
});

describe("NetworkDeviceAutoImportRuleEngineService.applyRuleToCompletedScans", () => {
  it("evaluates everything and writes nothing on a dry run", async () => {
    ruleFindOneByMock.mockResolvedValue(makeRule());
    /*
     * The project's enabled rules: an exclusion that must still veto, and
     * an UNRELATED import rule that must NOT ride along — Run Now applies
     * ONE rule, not the whole rule set.
     */
    ruleFindByMock.mockResolvedValue([
      makeRule({
        id: new ObjectID("55555555-5555-4555-8555-555555555555"),
        isExclusion: true,
        ipMatchTarget: "10.0.0.9",
      }),
      makeRule({
        id: new ObjectID("66666666-6666-4666-8666-666666666666"),
        ipMatchTarget: "192.168.0.0/16",
      }),
    ]);
    mockRunNowScans([
      makeScan({
        discoveredDevices: [
          makeHost(),
          makeHost({ ipAddress: "10.0.0.9", sysName: "phone-01" }),
          makeHost({ ipAddress: "192.168.1.5", sysName: "printer-01" }),
        ],
      }),
    ]);

    const result: AutoImportRuleRunResult = await runRule(true);

    expect(result).toMatchObject({
      hostsEvaluated: 3,
      // Only the run rule's subnet — the other import rule did not apply.
      hostsMatched: 1,
      // "Run Now" is not a way around a veto.
      hostsExcluded: 1,
      devicesCreated: 0,
      isDryRun: true,
      isTruncated: false,
      hasMoreScans: false,
    });
    // The operator's "which hosts would this claim" answer.
    expect(result.matchedIpAddressSample).toEqual(["10.0.0.5"]);

    expect(createMock).not.toHaveBeenCalled();
    // No creates, so no write-back either: a dry run touches no row.
    expect(scanUpdateMock).not.toHaveBeenCalled();
    // And no lock: a run that writes nothing has nothing to serialize.
    expect(semaphoreLockMock).not.toHaveBeenCalled();
  });

  it("dry-runs monitor reconciliation without creating a device or monitor", async () => {
    ruleFindOneByMock.mockResolvedValue(
      makeRule({ monitorTemplateId: TEMPLATE_ID }),
    );
    ruleFindByMock.mockResolvedValue([]);
    monitorTemplateFindByMock.mockResolvedValue([makeTemplate()]);
    mockRunNowScans([
      makeScan({ discoveredDevices: [makeHost(), makeHost()] }),
    ]);

    const result: AutoImportRuleRunResult = await runRule(true);

    expect(result).toMatchObject({
      hostsMatched: 2,
      hostsSkippedAlreadyRegistered: 1,
      devicesCreated: 0,
      monitorsWouldCreate: 1,
      monitorsCreated: 0,
      monitorsSkippedAlreadyExisting: 1,
      monitorsFailed: 0,
      isDryRun: true,
    });
    expect(createMock).not.toHaveBeenCalled();
    expect(monitorCreateMock).not.toHaveBeenCalled();
    expect(scanUpdateMock).not.toHaveBeenCalled();
  });

  it("caps monitor backfill work even when every matching device already exists", async () => {
    const hosts: Array<DiscoveredNetworkDevice> = Array.from(
      { length: MAX_MONITORS_PER_AUTO_IMPORT_RUN + 1 },
      (_value: unknown, index: number): DiscoveredNetworkDevice => {
        return makeHost({
          ipAddress: `10.1.${Math.floor(index / 256)}.${index % 256}`,
          sysName: `existing-switch-${index}`,
        });
      },
    );
    const devices: Array<NetworkDevice> = hosts.map(
      (host: DiscoveredNetworkDevice): NetworkDevice => {
        return makeExistingDevice({
          id: ObjectID.generate(),
          hostname: host.ipAddress,
          name: host.sysName,
        });
      },
    );

    ruleFindOneByMock.mockResolvedValue(
      makeRule({
        ipMatchTarget: "10.0.0.0/8",
        monitorTemplateId: TEMPLATE_ID,
      }),
    );
    ruleFindByMock.mockResolvedValue([]);
    deviceFindByMock.mockResolvedValue(devices);
    monitorTemplateFindByMock.mockResolvedValue([makeTemplate()]);
    mockRunNowScans([makeScan({ discoveredDevices: hosts })]);

    const result: AutoImportRuleRunResult = await runRule(true);

    expect(result).toMatchObject({
      devicesCreated: 0,
      monitorsWouldCreate: MAX_MONITORS_PER_AUTO_IMPORT_RUN,
      isTruncated: true,
      isDryRun: true,
    });
    expect(monitorCreateMock).not.toHaveBeenCalled();
  });

  /*
   * The two-phase scan read: the listing is {_id} stubs only, and each scan
   * is re-read individually with its status re-checked — so one manual run
   * never holds every scan's multi-megabyte jsonb at once, and never
   * evaluates a scan that was re-queued after the listing.
   */
  it("lists scan stubs first and re-reads each scan with a status re-check", async () => {
    ruleFindOneByMock.mockResolvedValue(makeRule());
    ruleFindByMock.mockResolvedValue([]);
    mockRunNowScans([makeScan({ discoveredDevices: [makeHost()] })]);

    await runRule(true);

    expect(scanFindByMock).toHaveBeenCalledTimes(1);
    const listCall: any = scanFindByMock.mock.calls[0]![0];
    expect(listCall.select).toEqual({ _id: true });
    // One extra row settles "were there more scans" honestly.
    expect(listCall.limit).toBe(MAX_SCANS_PER_AUTO_IMPORT_RULE_RUN + 1);

    expect(scanFindOneByMock).toHaveBeenCalledTimes(1);
    const rereadCall: any = scanFindOneByMock.mock.calls[0]![0];
    /*
     * The status filter is a SET now, not the single "Completed" it used to
     * be: a scan that is still sweeping already holds real results, and
     * refusing to look at them is what left 527 discovered switches
     * unimportable for a day (issue #3599).
     */
    expect(statusesMatchedBy(rereadCall.query.status)).toEqual([
      "Completed",
      "In Progress",
    ]);
    expect(rereadCall.query.projectId.toString()).toBe(PROJECT_ID.toString());
    expect(rereadCall.select.discoveredDevices).toBe(true);
    expect(rereadCall.props).toEqual({ isRoot: true, ignoreHooks: true });
    expect(listCall.props).toEqual({ isRoot: true });
  });

  it("skips a scan that vanished between the stub listing and the re-read", async () => {
    ruleFindOneByMock.mockResolvedValue(makeRule());
    ruleFindByMock.mockResolvedValue([]);
    // First stub's re-read finds nothing; the second still evaluates.
    mockRunNowScans([null, makeScan({ discoveredDevices: [makeHost()] })]);

    const result: AutoImportRuleRunResult = await runRule(true);

    expect(scanFindOneByMock).toHaveBeenCalledTimes(2);
    expect(result).toMatchObject({
      hostsEvaluated: 1,
      hostsMatched: 1,
    });
  });

  /*
   * Scan-count truncation is its own flag, not isTruncated: the advice
   * differs (re-running re-reads the same newest scans; only the device cap
   * is resumable by running again).
   */
  it("reports hasMoreScans, not isTruncated, when the project has more scans than one run reads", async () => {
    ruleFindOneByMock.mockResolvedValue(makeRule());
    ruleFindByMock.mockResolvedValue([]);
    mockRunNowScans(
      Array.from(
        { length: MAX_SCANS_PER_AUTO_IMPORT_RULE_RUN + 1 },
        (): NetworkDeviceDiscoveryScan => {
          return makeScan({ discoveredDevices: [] });
        },
      ),
    );

    const result: AutoImportRuleRunResult = await runRule(true);

    expect(result.hasMoreScans).toBe(true);
    expect(result.isTruncated).toBe(false);
    // The extra row was only a probe: it is not read as a scan.
    expect(scanFindOneByMock).toHaveBeenCalledTimes(
      MAX_SCANS_PER_AUTO_IMPORT_RULE_RUN,
    );
  });

  /*
   * A dry run must promise what a real run would DO — and a host listed on
   * duplicate rows (or in two overlapping scans) imports once, so the dry
   * run counts it once and reads its later appearances as already
   * registered.
   */
  it("counts a host listed twice as one import and one skip on a dry run", async () => {
    ruleFindOneByMock.mockResolvedValue(makeRule());
    ruleFindByMock.mockResolvedValue([]);
    mockRunNowScans([
      makeScan({ discoveredDevices: [makeHost(), makeHost()] }),
    ]);

    const result: AutoImportRuleRunResult = await runRule(true);

    expect(result).toMatchObject({
      hostsEvaluated: 2,
      hostsMatched: 2,
      hostsSkippedAlreadyRegistered: 1,
      devicesCreated: 0,
      isDryRun: true,
    });
    expect(result.matchedIpAddressSample).toEqual(["10.0.0.5"]);
  });

  /*
   * The attempt budget bounds dry runs too: a dry run over a /16 walks the
   * same capped amount of work inside its API request as the real run it
   * predicts, and says so through the same flag.
   */
  it("bounds a dry run by the device cap and reports the truncation", async () => {
    ruleFindOneByMock.mockResolvedValue(
      makeRule({ ipMatchTarget: "10.0.0.0/8" }),
    );
    ruleFindByMock.mockResolvedValue([]);
    mockRunNowScans([makeScan({ discoveredDevices: makeHostsBeyondTheCap() })]);

    const result: AutoImportRuleRunResult = await runRule(true);

    expect(result).toMatchObject({
      isTruncated: true,
      devicesCreated: 0,
      isDryRun: true,
    });
    expect(result.matchedIpAddressSample).toHaveLength(MAX_MATCHED_IP_SAMPLE);
    expect(createMock).not.toHaveBeenCalled();
    expect(scanUpdateMock).not.toHaveBeenCalled();
  });

  describe("a real run and the sweep lock", () => {
    /*
     * The engine's idempotency is check-then-create with no DB backstop, so
     * a real Run Now must hold the SAME Redis lock as the worker sweep —
     * manual-vs-sweep and manual-vs-manual can never interleave.
     */
    it("creates devices under the sweep lock and releases it after", async () => {
      ruleFindOneByMock.mockResolvedValue(makeRule());
      ruleFindByMock.mockResolvedValue([]);
      mockRunNowScans([makeScan({ discoveredDevices: [makeHost()] })]);

      const result: AutoImportRuleRunResult = await runRule(false);

      expect(result).toMatchObject({
        hostsMatched: 1,
        devicesCreated: 1,
        isDryRun: false,
        hasMoreScans: false,
      });
      expect(createMock).toHaveBeenCalledTimes(1);

      // The worker's lock, by the shared constants — never a lookalike.
      expect(semaphoreLockMock).toHaveBeenCalledTimes(1);
      expect(semaphoreLockMock.mock.calls[0]![0]).toMatchObject({
        key: AUTO_IMPORT_SWEEP_LOCK_KEY,
        namespace: AUTO_IMPORT_SWEEP_LOCK_NAMESPACE,
        lockTimeout: AUTO_IMPORT_SWEEP_LOCK_TIMEOUT_MS,
      });
      expect(semaphoreReleaseMock).toHaveBeenCalledTimes(1);
      expect(semaphoreReleaseMock).toHaveBeenCalledWith(FAKE_MUTEX);

      /*
       * Nothing is written to the scan. The MARKER is deliberately not
       * stamped: a manual run of one rule has not done what the full rule
       * set would, so the automatic path must still get its turn at these
       * results. And the imported host is not flipped in the stored hosts
       * (issue #9906): Review Results reads it as Already added from the
       * inventory.
       */
      expect(scanUpdateMock).not.toHaveBeenCalled();
    });

    /*
     * A held lock means the sweep is importing right now; failing fast with
     * an explanation beats blocking an API request behind a sweep that may
     * run for minutes.
     */
    it("refuses a real run when the sweep lock cannot be acquired", async () => {
      ruleFindOneByMock.mockResolvedValue(makeRule());
      semaphoreLockMock.mockRejectedValue(new Error("lock is held"));

      await expect(runRule(false)).rejects.toThrow(BadDataException);
      await expect(runRule(false)).rejects.toThrow(
        /automatic import sweep is currently running/,
      );

      expect(scanFindByMock).not.toHaveBeenCalled();
      expect(createMock).not.toHaveBeenCalled();
      // No lock was acquired, so there is nothing to release.
      expect(semaphoreReleaseMock).not.toHaveBeenCalled();
    });

    // A leaked sweep lock blocks every future run AND the worker sweep.
    it("releases the lock even when the run body throws", async () => {
      ruleFindOneByMock.mockResolvedValue(makeRule());
      // The first thing the run body does is load the exclusion rules.
      ruleFindByMock.mockRejectedValue(new Error("database is down"));

      await expect(runRule(false)).rejects.toThrow("database is down");

      expect(semaphoreLockMock).toHaveBeenCalledTimes(1);
      expect(semaphoreReleaseMock).toHaveBeenCalledTimes(1);
      expect(semaphoreReleaseMock).toHaveBeenCalledWith(FAKE_MUTEX);
    });
  });

  describe("rule resolution", () => {
    /*
     * The point of a dry run: answer "what would this rule import" BEFORE
     * enabling it against live scans. Only a real run of a disabled rule
     * contradicts the toggle next to the button.
     */
    it("dry-runs a disabled rule", async () => {
      ruleFindOneByMock.mockResolvedValue(makeRule({ isEnabled: false }));
      ruleFindByMock.mockResolvedValue([]);
      mockRunNowScans([makeScan({ discoveredDevices: [makeHost()] })]);

      const result: AutoImportRuleRunResult = await runRule(true);

      expect(result).toMatchObject({
        hostsEvaluated: 1,
        hostsMatched: 1,
        devicesCreated: 0,
        isDryRun: true,
      });
      expect(createMock).not.toHaveBeenCalled();
      expect(scanUpdateMock).not.toHaveBeenCalled();
      expect(semaphoreLockMock).not.toHaveBeenCalled();
    });

    it("refuses a REAL run of a disabled rule, pointing at Dry Run", async () => {
      ruleFindOneByMock.mockResolvedValue(makeRule({ isEnabled: false }));

      await expect(runRule(false)).rejects.toThrow(
        "This auto-import rule is disabled. Enable it before running it, or use Dry Run to preview what it would import.",
      );
      expect(scanFindByMock).not.toHaveBeenCalled();
      expect(semaphoreLockMock).not.toHaveBeenCalled();
    });

    /*
     * An exclusion rule imports nothing by itself, so "running" it can only
     * mislead — the refusal explains what to run instead.
     */
    it("refuses to run an exclusion rule", async () => {
      ruleFindOneByMock.mockResolvedValue(makeRule({ isExclusion: true }));

      await expect(runRule(false)).rejects.toThrow(BadDataException);
      expect(scanFindByMock).not.toHaveBeenCalled();
      expect(createMock).not.toHaveBeenCalled();
      expect(semaphoreLockMock).not.toHaveBeenCalled();
    });

    it("rejects a rule id that does not resolve in the project", async () => {
      ruleFindOneByMock.mockResolvedValue(null);

      await expect(runRule(false)).rejects.toThrow(
        "Auto-import rule not found.",
      );
    });

    it("rejects a rule whose template changed after the caller authorized it", async () => {
      ruleFindOneByMock.mockResolvedValue(
        makeRule({ monitorTemplateId: TEMPLATE_ID }),
      );

      await expect(
        NetworkDeviceAutoImportRuleEngineService.applyRuleToCompletedScans({
          ruleId: RULE_ID,
          projectId: PROJECT_ID,
          isDryRun: true,
          expectedMonitorTemplateId: null,
        }),
      ).rejects.toThrow("changed while the run was being authorized");

      expect(scanFindByMock).not.toHaveBeenCalled();
      expect(monitorCreateMock).not.toHaveBeenCalled();
    });
  });
});

describe("re-import after deleting discovered devices or monitors (issue #3560)", () => {
  it.each([false, true])(
    "uses current inventory when a processed scan still marks a deleted device registered (dry run: %s)",
    async (isDryRun: boolean) => {
      ruleFindOneByMock.mockResolvedValue(
        makeRule({ monitorTemplateId: TEMPLATE_ID }),
      );
      ruleFindByMock.mockResolvedValue([]);
      monitorTemplateFindByMock.mockResolvedValue([makeTemplate()]);
      mockRunNowScans([
        makeScan({
          completedAt: new Date("2020-01-01T00:00:00.000Z"),
          autoImportProcessedAt: OneUptimeDate.getCurrentDate(),
          discoveredDevices: [makeHost({ isAlreadyRegistered: true })],
        }),
      ]);

      const result: AutoImportRuleRunResult = await runRule(isDryRun);

      expect(result).toMatchObject({
        hostsMatched: 1,
        hostsSkippedAlreadyRegistered: 0,
        devicesCreated: isDryRun ? 0 : 1,
        monitorsCreated: isDryRun ? 0 : 1,
        monitorsWouldCreate: isDryRun ? 1 : 0,
        devicesFailed: 0,
        monitorsFailed: 0,
        matchedIpAddressSample: ["10.0.0.5"],
        isTruncated: false,
        isDryRun,
      });
      expect(createMock).toHaveBeenCalledTimes(isDryRun ? 0 : 1);
      expect(monitorCreateMock).toHaveBeenCalledTimes(isDryRun ? 0 : 1);
      // A manual run writes nothing to the scan (issue #9906).
      expect(scanUpdateMock).not.toHaveBeenCalled();

      if (!isDryRun) {
        const device: NetworkDevice = createdDevice(0);
        expect(device.hostname).toBe("10.0.0.5");
        expect(device.snmpCommunityString).toBe("public");
        expect(device.projectId?.toString()).toBe(PROJECT_ID.toString());
        expect(
          provisionedMonitor(0).autoProvisionedNetworkDeviceId?.toString(),
        ).toBe(device.id?.toString());
      }
    },
  );

  it("imports a deleted device from fresh automatic results with a stale registration flag", async () => {
    scanFindOneByMock.mockResolvedValue(
      makeScan({
        discoveredDevices: [makeHost({ isAlreadyRegistered: true })],
      }),
    );

    const result: AutoImportRuleRunResult | null = await processScan();

    expect(result).toMatchObject({
      devicesCreated: 1,
      hostsSkippedAlreadyRegistered: 0,
    });
    expect(
      scanUpdateMock.mock.calls[0]![0].data.autoImportProcessedAt,
    ).toBeInstanceOf(Date);
  });

  it.each([false, true])(
    "restores a deleted template monitor while retaining its registered device (dry run: %s)",
    async (isDryRun: boolean) => {
      const existingDevice: NetworkDevice = makeExistingDevice();
      deviceFindByMock.mockResolvedValue([existingDevice]);
      ruleFindOneByMock.mockResolvedValue(
        makeRule({ monitorTemplateId: TEMPLATE_ID }),
      );
      ruleFindByMock.mockResolvedValue([]);
      monitorTemplateFindByMock.mockResolvedValue([makeTemplate()]);
      mockRunNowScans([
        makeScan({
          autoImportProcessedAt: OneUptimeDate.getCurrentDate(),
          discoveredDevices: [makeHost({ isAlreadyRegistered: true })],
        }),
      ]);

      const result: AutoImportRuleRunResult = await runRule(isDryRun);

      expect(result).toMatchObject({
        hostsSkippedAlreadyRegistered: 1,
        devicesCreated: 0,
        monitorsCreated: isDryRun ? 0 : 1,
        monitorsWouldCreate: isDryRun ? 1 : 0,
        monitorsSkippedAlreadyExisting: 0,
      });
      expect(createMock).not.toHaveBeenCalled();
      expect(scanUpdateMock).not.toHaveBeenCalled();
      if (!isDryRun) {
        expect(
          provisionedMonitor(0).autoProvisionedNetworkDeviceId?.toString(),
        ).toBe(existingDevice.id?.toString());
      }
    },
  );

  it.each([false, true])(
    "deduplicates stale registered rows within and across scans (dry run: %s)",
    async (isDryRun: boolean) => {
      ruleFindOneByMock.mockResolvedValue(
        makeRule({ monitorTemplateId: TEMPLATE_ID }),
      );
      ruleFindByMock.mockResolvedValue([]);
      monitorTemplateFindByMock.mockResolvedValue([makeTemplate()]);
      mockRunNowScans([
        makeScan({
          discoveredDevices: [
            makeHost({ isAlreadyRegistered: true }),
            makeHost({ ipAddress: " 10.0.0.5 ", isAlreadyRegistered: false }),
          ],
        }),
        makeScan({
          id: ObjectID.generate(),
          discoveredDevices: [makeHost({ isAlreadyRegistered: true })],
        }),
      ]);

      const result: AutoImportRuleRunResult = await runRule(isDryRun);

      expect(result).toMatchObject({
        hostsMatched: 3,
        hostsSkippedAlreadyRegistered: 2,
        devicesCreated: isDryRun ? 0 : 1,
        monitorsCreated: isDryRun ? 0 : 1,
        monitorsWouldCreate: isDryRun ? 1 : 0,
        monitorsSkippedAlreadyExisting: 2,
        matchedIpAddressSample: ["10.0.0.5"],
      });
      expect(createMock).toHaveBeenCalledTimes(isDryRun ? 0 : 1);
      expect(monitorCreateMock).toHaveBeenCalledTimes(isDryRun ? 0 : 1);
    },
  );

  it("still honors exclusions when the registered device has been deleted", async () => {
    ruleFindOneByMock.mockResolvedValue(makeRule());
    ruleFindByMock.mockResolvedValue([
      makeRule({
        id: ObjectID.generate(),
        isExclusion: true,
        ipMatchTarget: "10.0.0.5",
      }),
    ]);
    mockRunNowScans([
      makeScan({
        discoveredDevices: [makeHost({ isAlreadyRegistered: true })],
      }),
    ]);

    const result: AutoImportRuleRunResult = await runRule(false);

    expect(result).toMatchObject({
      hostsExcluded: 1,
      hostsMatched: 0,
      devicesCreated: 0,
    });
    expect(createMock).not.toHaveBeenCalled();
    expect(scanUpdateMock).not.toHaveBeenCalled();
  });

  it("resumes re-importing a deleted 903-device fleet across the run cap without duplicates", async () => {
    const hosts: Array<DiscoveredNetworkDevice> = Array.from(
      { length: 903 },
      (_value: unknown, index: number): DiscoveredNetworkDevice => {
        return makeHost({
          ipAddress: `10.0.${Math.floor(index / 256)}.${index % 256}`,
          sysName: `switch-${index}`,
          isAlreadyRegistered: true,
        });
      },
    );
    const scan: NetworkDeviceDiscoveryScan = makeScan({
      autoImportProcessedAt: OneUptimeDate.getCurrentDate(),
      discoveredDevices: hosts,
    });
    const inventory: Map<string, NetworkDevice> = new Map();
    devicesByHostnamesMock.mockImplementation(
      async (data: {
        hostnames: Array<string>;
      }): Promise<Map<string, NetworkDevice>> => {
        const found: Map<string, NetworkDevice> = new Map();
        for (const hostname of data.hostnames) {
          const device: NetworkDevice | undefined = inventory.get(hostname);
          if (device) {
            found.set(hostname, device);
          }
        }
        return found;
      },
    );
    createMock.mockImplementation(
      async ({ data }: { data: NetworkDevice }): Promise<NetworkDevice> => {
        data.id = ObjectID.generate();
        inventory.set(data.hostname!, data);
        return data;
      },
    );
    ruleFindOneByMock.mockResolvedValue(
      makeRule({ ipMatchTarget: "10.0.0.0/8" }),
    );
    ruleFindByMock.mockResolvedValue([]);

    mockRunNowScans([scan]);
    const firstRun: AutoImportRuleRunResult = await runRule(false);
    expect(firstRun).toMatchObject({
      devicesCreated: MAX_DEVICES_PER_AUTO_IMPORT_RUN,
      hostsSkippedAlreadyRegistered: 0,
      isTruncated: true,
    });

    mockRunNowScans([scan]);
    const secondRun: AutoImportRuleRunResult = await runRule(false);
    expect(secondRun).toMatchObject({
      devicesCreated: hosts.length - MAX_DEVICES_PER_AUTO_IMPORT_RUN,
      hostsSkippedAlreadyRegistered: MAX_DEVICES_PER_AUTO_IMPORT_RUN,
      isTruncated: false,
    });

    mockRunNowScans([scan]);
    const thirdRun: AutoImportRuleRunResult = await runRule(false);
    expect(thirdRun).toMatchObject({
      devicesCreated: 0,
      hostsSkippedAlreadyRegistered: hosts.length,
      isTruncated: false,
    });
    expect(inventory.size).toBe(hosts.length);
    expect(createMock).toHaveBeenCalledTimes(hosts.length);
    // Each run resumed from the inventory alone: nothing was written back.
    expect(scanUpdateMock).not.toHaveBeenCalled();
  });
});

/*
 * github.com/OneUptime/oneuptime/issues/3599 — "Auto Import Rule can't see
 * already-discovered devices while the Discovery Scan is still running".
 *
 * A discovery sweep reports incrementally now: the probe uploads what it has
 * found every 30 seconds, so an In Progress scan's row already holds real
 * hosts. The engine used to read only Completed scans, which meant that on the
 * 24-hour sweep of #3598 the 527 switches it had already found — stored,
 * visible in the product, correct — were unimportable for the whole day.
 *
 * These tests pin that a running scan's results are treated as first-class,
 * and that the marker protocol still holds when the row underneath is moving.
 */
describe("auto-import from a scan that is still sweeping (issue #3599)", () => {
  /*
   * A scan mid-sweep: no completedAt (the run has not ended), and the
   * version and counters its partial uploads have been moving.
   */
  function makeInProgressScan(
    overrides: Record<string, unknown> = {},
  ): NetworkDeviceDiscoveryScan {
    return makeScan({
      status: "In Progress",
      completedAt: undefined,
      version: 7,
      scannedHostCount: 4096,
      respondedHostCount: 12,
      ...overrides,
    });
  }

  it("imports the hosts a running sweep has already found", async () => {
    scanFindOneByMock.mockResolvedValue(
      makeInProgressScan({ discoveredDevices: [makeHost()] }),
    );
    ruleFindByMock.mockResolvedValue([makeRule()]);

    const result: AutoImportRuleRunResult | null = await processScan();

    expect(result).toMatchObject({ hostsMatched: 1, devicesCreated: 1 });
    expect(createdDevice(0).hostname).toBe("10.0.0.5");
  });

  it("asks for a running scan as well as a finished one", async () => {
    scanFindOneByMock.mockResolvedValue(makeInProgressScan());
    ruleFindByMock.mockResolvedValue([makeRule()]);

    await processScan();

    const query: any = scanFindOneByMock.mock.calls[0]![0].query;

    expect(statusesMatchedBy(query.status)).toEqual([
      "Completed",
      "In Progress",
    ]);
  });

  /*
   * The freshness horizon retires results older than MAX_RESULT_AGE_IN_HOURS
   * without importing them. It is keyed on completedAt, which a running scan
   * does not have — and must not be read as "infinitely old". A sweep that has
   * been running for two hours is the opposite of stale.
   */
  it("never treats a running scan's results as too old to import", async () => {
    scanFindOneByMock.mockResolvedValue(
      makeInProgressScan({ discoveredDevices: [makeHost()] }),
    );
    ruleFindByMock.mockResolvedValue([makeRule()]);

    const result: AutoImportRuleRunResult | null = await processScan();

    expect(result).toMatchObject({ devicesCreated: 1 });
    expect(loggerWarnMock).not.toHaveBeenCalledWith(
      expect.stringContaining("stamping it processed without importing"),
      expect.anything(),
    );
  });

  /*
   * The marker protocol, on a row that is still moving.
   *
   * A running scan's status and completedAt do not change between uploads, so
   * they cannot by themselves tell "the results I evaluated" from "the results
   * that landed while I was evaluating". The row's version can: every upload
   * that carries hosts moves it on (issue #12375).
   */
  it("guards the stamp on the run state it actually read, its version included", async () => {
    scanFindOneByMock.mockResolvedValue(
      makeInProgressScan({ discoveredDevices: [makeHost()] }),
    );
    ruleFindByMock.mockResolvedValue([makeRule()]);

    await processScan();

    const stamp: any = scanUpdateMock.mock.calls[0]![0];

    expect(stamp.expectedData).toEqual({
      status: "In Progress",
      completedAt: null,
      version: 7,
      respondedHostCount: 12,
    });
  });

  /*
   * Not the swept-address count (issue #12375). Every progress report moves
   * it, hosts or none, and a report of progress alone changes nothing the
   * pass evaluated: held to that count, the stamp of a pass that one landed
   * during missed, and the next tick evaluated the same hosts again.
   */
  it("never holds the stamp to the swept-address count, which a report of progress alone moves", async () => {
    scanFindOneByMock.mockResolvedValue(
      makeInProgressScan({ discoveredDevices: [makeHost()] }),
    );
    ruleFindByMock.mockResolvedValue([makeRule()]);

    await processScan();

    const stamp: any = scanUpdateMock.mock.calls[0]![0];

    expect(Object.keys(stamp.expectedData)).not.toContain("scannedHostCount");
    expect(
      scanFindOneByMock.mock.calls[0]![0].select.scannedHostCount,
    ).toBeUndefined();
  });

  // The token is only a token if it is actually read.
  it("selects what it guards on", async () => {
    scanFindOneByMock.mockResolvedValue(makeInProgressScan());
    ruleFindByMock.mockResolvedValue([makeRule()]);

    await processScan();

    const select: any = scanFindOneByMock.mock.calls[0]![0].select;

    expect(select.version).toBe(true);
    expect(select.respondedHostCount).toBe(true);
    expect(select.status).toBe(true);
    expect(select.completedAt).toBe(true);
  });

  /*
   * The hosts a pass imported are never flipped in the stored jsonb (issue
   * #9906) - on a running scan just as on a finished one. Review Results
   * reads them as Already added from the inventory, and the next tick skips
   * them the same way (below).
   */
  it("leaves the stored hosts of a running scan as the probe reported them", async () => {
    scanFindOneByMock.mockResolvedValue(
      makeInProgressScan({
        discoveredDevices: [makeHost(), makeHost({ ipAddress: "10.0.0.99" })],
      }),
    );
    ruleFindByMock.mockResolvedValue([makeRule({ ipMatchTarget: "10.0.0.5" })]);

    await processScan();

    expect(createMock).toHaveBeenCalledTimes(1);
    expect(scanUpdateMock).toHaveBeenCalledTimes(1);
    expect(Object.keys(scanUpdateMock.mock.calls[0]![0].data)).toEqual([
      "autoImportProcessedAt",
    ]);
  });

  /*
   * A running scan is offered again on the next tick — its next partial upload
   * clears the marker — so an address it already imported must read as
   * registered rather than being created twice.
   */
  it("skips an address it already imported when the scan is offered again", async () => {
    const alreadyImported: NetworkDevice = {
      id: new ObjectID("55555555-5555-4555-8555-555555555555"),
      projectId: PROJECT_ID,
      hostname: "10.0.0.5",
    } as unknown as NetworkDevice;

    deviceFindByMock.mockResolvedValue([alreadyImported]);
    scanFindOneByMock.mockResolvedValue(
      makeInProgressScan({ discoveredDevices: [makeHost()] }),
    );
    ruleFindByMock.mockResolvedValue([makeRule()]);

    const result: AutoImportRuleRunResult | null = await processScan();

    expect(createMock).not.toHaveBeenCalled();
    expect(result).toMatchObject({
      hostsMatched: 1,
      devicesCreated: 0,
      hostsSkippedAlreadyRegistered: 1,
    });
  });

  /*
   * The manual path, which is where the report came from: "Run Now" said it
   * had checked 25 hosts while 527 sat in the Devices list, because the scan
   * that found them had not finished.
   */
  it("Run Now reads a running scan's results too", async () => {
    ruleFindOneByMock.mockResolvedValue(makeRule());
    ruleFindByMock.mockResolvedValue([]);
    mockRunNowScans([makeInProgressScan({ discoveredDevices: [makeHost()] })]);

    const result: AutoImportRuleRunResult = await runRule(true);

    expect(result).toMatchObject({ hostsEvaluated: 1, hostsMatched: 1 });

    const listQuery: any = scanFindByMock.mock.calls[0]![0].query;
    expect(statusesMatchedBy(listQuery.status)).toEqual([
      "Completed",
      "In Progress",
    ]);
  });
});

/*
 * OneUptime issue #3642: a discovery scan found 909 routers, the operator ran
 * the auto-import rule, "500+" arrived, and the remaining 400-odd were
 * "simply missing, with no error shown".
 *
 * The per-run caps were doing their job. What made them read as silence is
 * that a capped run used to STOP EVALUATING at the cap, so every number it
 * reported described only the part of the estate it happened to reach: 909
 * became "matched 500 out of the 500 discovered hosts it looked at", and
 * nothing in the answer said how many were left or that the monitor half of
 * the work has its own separate ceiling.
 *
 * These pin the fix at the engine: writes stop at the cap, counting does not.
 */
describe("a capped run reports the remainder (issue #3642)", () => {
  // A fleet whose hosts all match, addressed so no two collide.
  function makeFleet(size: number): Array<DiscoveredNetworkDevice> {
    return Array.from(
      { length: size },
      (_value: unknown, index: number): DiscoveredNetworkDevice => {
        return makeHost({
          ipAddress: `10.5.${Math.floor(index / 256)}.${index % 256}`,
          sysName: `WANRTR-${index}`,
        });
      },
    );
  }

  function makeInventoryFor(
    hosts: Array<DiscoveredNetworkDevice>,
  ): Array<NetworkDevice> {
    return hosts.map((host: DiscoveredNetworkDevice): NetworkDevice => {
      return makeExistingDevice({
        id: ObjectID.generate(),
        hostname: host.ipAddress,
        name: host.sysName,
      });
    });
  }

  it("counts the hosts the device cap left un-imported, and still evaluates them all", async () => {
    const hosts: Array<DiscoveredNetworkDevice> = makeFleet(909);

    scanFindOneByMock.mockResolvedValue(makeScan({ discoveredDevices: hosts }));
    ruleFindByMock.mockResolvedValue([
      makeRule({ ipMatchTarget: "10.0.0.0/8" }),
    ]);

    const result: AutoImportRuleRunResult | null = await processScan();

    // Writes stop at the cap…
    expect(createMock).toHaveBeenCalledTimes(MAX_DEVICES_PER_AUTO_IMPORT_RUN);
    expect(result).toMatchObject({
      devicesCreated: MAX_DEVICES_PER_AUTO_IMPORT_RUN,
      isTruncated: true,
      // …counting does not: the whole scan is accounted for.
      hostsEvaluated: 909,
      hostsMatched: 909,
      hostsPendingImport: 909 - MAX_DEVICES_PER_AUTO_IMPORT_RUN,
      monitorsPendingCreation: 0,
    });
  });

  /*
   * The reporter's own shape: 909 devices already in the inventory, zero
   * monitors, and a rule that has since had a Monitor Template attached. No
   * device is created at all, so the DEVICE cap is never even approached —
   * only the separate monitor cap stops the run.
   */
  it("counts the devices the monitor cap left unmonitored", async () => {
    const hosts: Array<DiscoveredNetworkDevice> = makeFleet(909);

    scanFindOneByMock.mockResolvedValue(makeScan({ discoveredDevices: hosts }));
    deviceFindByMock.mockResolvedValue(makeInventoryFor(hosts));
    ruleFindByMock.mockResolvedValue([
      makeRule({ ipMatchTarget: "10.0.0.0/8", monitorTemplateId: TEMPLATE_ID }),
    ]);
    monitorTemplateFindByMock.mockResolvedValue([makeTemplate()]);

    const result: AutoImportRuleRunResult | null = await processScan();

    expect(monitorCreateMock).toHaveBeenCalledTimes(
      MAX_MONITORS_PER_AUTO_IMPORT_RUN,
    );
    expect(result).toMatchObject({
      devicesCreated: 0,
      monitorsCreated: MAX_MONITORS_PER_AUTO_IMPORT_RUN,
      isTruncated: true,
      hostsEvaluated: 909,
      hostsMatched: 909,
      hostsSkippedAlreadyRegistered: 909,
      // The number the report was missing.
      monitorsPendingCreation: 909 - MAX_MONITORS_PER_AUTO_IMPORT_RUN,
      hostsPendingImport: 0,
    });
  });

  /*
   * A device cap reached first must not be reported as a monitor shortfall:
   * the hosts past it have no device yet, so what they are waiting on is the
   * import, not a monitor.
   */
  it("does not double-count un-imported hosts as unmonitored devices", async () => {
    const hosts: Array<DiscoveredNetworkDevice> = makeFleet(600);

    scanFindOneByMock.mockResolvedValue(makeScan({ discoveredDevices: hosts }));
    ruleFindByMock.mockResolvedValue([
      makeRule({ ipMatchTarget: "10.0.0.0/8", monitorTemplateId: TEMPLATE_ID }),
    ]);
    monitorTemplateFindByMock.mockResolvedValue([makeTemplate()]);

    const result: AutoImportRuleRunResult | null = await processScan();

    expect(result).toMatchObject({
      devicesCreated: MAX_DEVICES_PER_AUTO_IMPORT_RUN,
      hostsPendingImport: 600 - MAX_DEVICES_PER_AUTO_IMPORT_RUN,
      monitorsPendingCreation: 0,
      isTruncated: true,
    });
  });

  /*
   * Where the issue actually lands for an operator: pressing "Run Rule"
   * twice must finish the 909, and the second press must report nothing
   * left. (The dashboard now chains these passes itself — see
   * AutoImportRunChain — so this is the server half of one button press.)
   */
  it("finishes the 909-device monitor backfill over two manual runs", async () => {
    const hosts: Array<DiscoveredNetworkDevice> = makeFleet(909);
    const devices: Array<NetworkDevice> = makeInventoryFor(hosts);
    const scan: NetworkDeviceDiscoveryScan = makeScan({
      discoveredDevices: hosts,
    });

    /*
     * Monitors accumulate across the two runs the way the database would:
     * the second run's read of the scan's devices' monitors sees what the
     * first created, and their provenance keys are what make the resume
     * idempotent.
     */
    const provisioned: Array<Monitor> = [];
    monitorCreateMock.mockImplementation(
      ({ data }: { data: Monitor }): Promise<Monitor> => {
        data.id = data.id || ObjectID.generate();
        provisioned.push(data);
        return Promise.resolve(data);
      },
    );
    monitorFindByMock.mockImplementation(
      (data: { query: Record<string, unknown> }): Promise<Array<Monitor>> => {
        const madeFor: unknown = data.query["autoProvisionedNetworkDeviceId"];
        const scanDeviceIds: Array<string> | null = idsMatchedBy(madeFor);

        // The read before the hosts names the scan's devices.
        if (scanDeviceIds) {
          return Promise.resolve(
            provisioned.filter((monitor: Monitor): boolean => {
              return scanDeviceIds.includes(
                monitor.autoProvisionedNetworkDeviceId!.toString(),
              );
            }),
          );
        }

        // A device's own read names the device.
        if (madeFor) {
          return Promise.resolve(
            provisioned.filter((monitor: Monitor): boolean => {
              return (
                monitor.autoProvisionedNetworkDeviceId?.toString() ===
                String(madeFor)
              );
            }),
          );
        }

        // None tied to a device or watching one.
        return Promise.resolve([]);
      },
    );

    ruleFindOneByMock.mockResolvedValue(
      makeRule({ ipMatchTarget: "10.0.0.0/8", monitorTemplateId: TEMPLATE_ID }),
    );
    ruleFindByMock.mockResolvedValue([]);
    deviceFindByMock.mockResolvedValue(devices);
    monitorTemplateFindByMock.mockResolvedValue([makeTemplate()]);

    mockRunNowScans([scan]);
    const firstRun: AutoImportRuleRunResult = await runRule(false);

    expect(firstRun).toMatchObject({
      monitorsCreated: MAX_MONITORS_PER_AUTO_IMPORT_RUN,
      monitorsPendingCreation: 909 - MAX_MONITORS_PER_AUTO_IMPORT_RUN,
      isTruncated: true,
    });

    monitorFindByMock.mockClear();
    mockRunNowScans([scan]);
    const secondRun: AutoImportRuleRunResult = await runRule(false);

    expect(secondRun).toMatchObject({
      monitorsCreated: 909 - MAX_MONITORS_PER_AUTO_IMPORT_RUN,
      monitorsSkippedAlreadyExisting: MAX_MONITORS_PER_AUTO_IMPORT_RUN,
      monitorsPendingCreation: 0,
      isTruncated: false,
    });

    /*
     * The 500 the first run made are settled by one read of the scan's 909
     * devices, in two lists; only the 409 still missing theirs are asked
     * about their own monitors before a create.
     */
    expect(
      devicesPrimed().map((deviceIds: Array<string>): number => {
        return deviceIds.length;
      }),
    ).toEqual([
      MONITORS_MADE_FOR_DEVICES_CHUNK_SIZE,
      909 - MONITORS_MADE_FOR_DEVICES_CHUNK_SIZE,
    ]);
    expect(ownMonitorReads()).toBe(909 - MAX_MONITORS_PER_AUTO_IMPORT_RUN);

    // Every router ends up monitored exactly once.
    expect(provisioned).toHaveLength(909);
    expect(
      new Set(
        provisioned.map((monitor: Monitor): string => {
          return monitor.autoProvisionedNetworkDeviceId!.toString();
        }),
      ).size,
    ).toBe(909);
  });

  /*
   * A capped manual run stops OPENING scans — each is a multi-megabyte jsonb
   * read it could not act on anyway — so the remainder it counted is a floor.
   * Reporting it as a total would have the operator run again and watch more
   * than the promised number appear.
   */
  it("says the remainder is a floor when a cap left scans unread", async () => {
    const hosts: Array<DiscoveredNetworkDevice> = makeFleet(600);

    ruleFindOneByMock.mockResolvedValue(
      makeRule({ ipMatchTarget: "10.0.0.0/8" }),
    );
    ruleFindByMock.mockResolvedValue([]);
    mockRunNowScans([
      makeScan({ discoveredDevices: hosts }),
      makeScan({ discoveredDevices: makeFleet(5) }),
    ]);

    const result: AutoImportRuleRunResult = await runRule(false);

    expect(result).toMatchObject({
      isTruncated: true,
      hostsPendingImport: 600 - MAX_DEVICES_PER_AUTO_IMPORT_RUN,
      hasUnevaluatedScans: true,
    });
    // The second scan was never opened.
    expect(scanFindOneByMock).toHaveBeenCalledTimes(1);
  });

  it("reports an exact remainder when the capped scan was the last one", async () => {
    ruleFindOneByMock.mockResolvedValue(
      makeRule({ ipMatchTarget: "10.0.0.0/8" }),
    );
    ruleFindByMock.mockResolvedValue([]);
    mockRunNowScans([makeScan({ discoveredDevices: makeFleet(600) })]);

    const result: AutoImportRuleRunResult = await runRule(false);

    expect(result).toMatchObject({
      isTruncated: true,
      hostsPendingImport: 600 - MAX_DEVICES_PER_AUTO_IMPORT_RUN,
      hasUnevaluatedScans: false,
    });
  });

  /*
   * The dry run predicts the real run, so it must predict the leftovers too
   * — otherwise "what would this rule import" answers with the cap instead
   * of with the estate.
   */
  it("lets a dry run predict what a real run would leave over", async () => {
    ruleFindOneByMock.mockResolvedValue(
      makeRule({ ipMatchTarget: "10.0.0.0/8" }),
    );
    ruleFindByMock.mockResolvedValue([]);
    mockRunNowScans([makeScan({ discoveredDevices: makeFleet(909) })]);

    const result: AutoImportRuleRunResult = await runRule(true);

    expect(result).toMatchObject({
      isDryRun: true,
      isTruncated: true,
      hostsEvaluated: 909,
      hostsMatched: 909,
      hostsPendingImport: 909 - MAX_DEVICES_PER_AUTO_IMPORT_RUN,
    });
    expect(createMock).not.toHaveBeenCalled();
  });

  /*
   * Counting past the cap must not start issuing per-device queries again:
   * the unindexed monitor JSON search is exactly what the budget check
   * guards, and running it for every host past the cap would turn a capped
   * pass into the full-table walk the cap exists to avoid.
   */
  it("issues no per-device monitor searches for the hosts it only counted", async () => {
    const hosts: Array<DiscoveredNetworkDevice> = makeFleet(600);

    scanFindOneByMock.mockResolvedValue(makeScan({ discoveredDevices: hosts }));
    deviceFindByMock.mockResolvedValue(makeInventoryFor(hosts));
    ruleFindByMock.mockResolvedValue([
      makeRule({ ipMatchTarget: "10.0.0.0/8", monitorTemplateId: TEMPLATE_ID }),
    ]);
    monitorTemplateFindByMock.mockResolvedValue([makeTemplate()]);

    await processScan();

    /*
     * One read of the monitors made for the scan's 600 devices, in lists of
     * MONITORS_MADE_FOR_DEVICES_CHUNK_SIZE, plus one read of each attempted
     * device's own monitors (DeviceMonitorDuplicateCheck: the ones made for
     * it and the ones tied to it, two indexed reads, and the ones watching
     * it, one lookup) — and none for the 100 it merely counted.
     */
    expect(monitorFindByMock).toHaveBeenCalledTimes(
      Math.ceil(600 / MONITORS_MADE_FOR_DEVICES_CHUNK_SIZE) +
        2 * MAX_MONITORS_PER_AUTO_IMPORT_RUN,
    );
    expect(ownMonitorReads()).toBe(MAX_MONITORS_PER_AUTO_IMPORT_RUN);
    expect(monitorsWatchingMock).toHaveBeenCalledTimes(
      MAX_MONITORS_PER_AUTO_IMPORT_RUN,
    );
  });

  /*
   * A stored result lists duplicate rows often enough that the import path
   * has a bucket for them. Counting rows rather than distinct work would
   * inflate the very number this fix exists to make trustworthy.
   */
  it("counts a duplicated un-imported host once", async () => {
    const overflow: DiscoveredNetworkDevice = makeHost({
      ipAddress: "10.9.9.9",
      sysName: "WANRTR-overflow",
    });
    const hosts: Array<DiscoveredNetworkDevice> = [
      ...makeFleet(MAX_DEVICES_PER_AUTO_IMPORT_RUN),
      overflow,
      { ...overflow },
      { ...overflow },
    ];

    scanFindOneByMock.mockResolvedValue(makeScan({ discoveredDevices: hosts }));
    ruleFindByMock.mockResolvedValue([
      makeRule({ ipMatchTarget: "10.0.0.0/8" }),
    ]);

    const result: AutoImportRuleRunResult | null = await processScan();

    expect(result).toMatchObject({
      isTruncated: true,
      // Three rows, one address, one host still to import.
      hostsPendingImport: 1,
      hostsEvaluated: MAX_DEVICES_PER_AUTO_IMPORT_RUN + 3,
    });
  });

  it("counts a duplicated unmonitored device once", async () => {
    const hosts: Array<DiscoveredNetworkDevice> = makeFleet(
      MAX_MONITORS_PER_AUTO_IMPORT_RUN,
    );
    const overflow: DiscoveredNetworkDevice = makeHost({
      ipAddress: "10.9.9.9",
      sysName: "WANRTR-overflow",
    });
    const withDuplicates: Array<DiscoveredNetworkDevice> = [
      ...hosts,
      overflow,
      { ...overflow },
    ];

    scanFindOneByMock.mockResolvedValue(
      makeScan({ discoveredDevices: withDuplicates }),
    );
    deviceFindByMock.mockResolvedValue(makeInventoryFor(withDuplicates));
    ruleFindByMock.mockResolvedValue([
      makeRule({ ipMatchTarget: "10.0.0.0/8", monitorTemplateId: TEMPLATE_ID }),
    ]);
    monitorTemplateFindByMock.mockResolvedValue([makeTemplate()]);

    const result: AutoImportRuleRunResult | null = await processScan();

    expect(result).toMatchObject({
      isTruncated: true,
      monitorsPendingCreation: 1,
    });
  });

  /*
   * The resume protocol is unchanged by the new accounting: a capped pass
   * that made progress still leaves the marker NULL so the next worker tick
   * continues, and the counting past the cap must not accidentally stamp it.
   */
  it("still leaves a capped pass's marker unstamped so the sweep resumes", async () => {
    const hosts: Array<DiscoveredNetworkDevice> = makeFleet(600);

    scanFindOneByMock.mockResolvedValue(makeScan({ discoveredDevices: hosts }));
    ruleFindByMock.mockResolvedValue([
      makeRule({ ipMatchTarget: "10.0.0.0/8" }),
    ]);

    await processScan();

    // No marker, and no hosts written back (issue #9906): no write at all.
    expect(scanUpdateMock).not.toHaveBeenCalled();
  });
});

/*
 * WHICH MONITORS A PASS READS BEFORE ITS HOSTS (#12376).
 *
 * A pass whose rules can give a host a monitor settles the (device,
 * template) pairs that have theirs already from the monitors made for the
 * devices at the scan's addresses: read once a sweep, by those devices'
 * ids, and never a monitor's steps. It used to read every Network Device
 * monitor of the project, steps and all, paged by OFFSET, on every pass -
 * every minute while one of the project's scans was sweeping - to answer
 * that question for the few hosts the scan found.
 */
describe("the monitors a pass reads before its hosts (#12376)", () => {
  const FIRST_DEVICE_ID: string = "a1a1a1a1-a1a1-4a1a-8a1a-a1a1a1a1a1a1";
  const SECOND_DEVICE_ID: string = "b2b2b2b2-b2b2-4b2b-8b2b-b2b2b2b2b2b2";
  const THIRD_DEVICE_ID: string = "c3c3c3c3-c3c3-4c3c-8c3c-c3c3c3c3c3c3";

  function deviceAt(address: string, id: string): NetworkDevice {
    return makeExistingDevice({
      id: new ObjectID(id),
      hostname: address,
      name: `switch-${address}`,
    });
  }

  function hostAt(address: string): DiscoveredNetworkDevice {
    return makeHost({ ipAddress: address, sysName: `switch-${address}` });
  }

  // The template's monitor an import made for the device, watching it.
  function madeFor(device: NetworkDevice): Monitor {
    return makeDeviceMonitor({
      deviceId: device.id!,
      monitorTemplateId: TEMPLATE_ID,
      madeForDeviceId: device.id!,
    });
  }

  // Scans of one project in one sweep share what they have read.
  function startSweep(): (
    hosts: Array<DiscoveredNetworkDevice>,
  ) => Promise<AutoImportRuleRunResult | null> {
    const existingHostnamesByProjectId: ExistingHostnamesByProjectId =
      new Map();
    const existingMonitorsByProjectId: ExistingMonitorsByProjectId = new Map();

    return (
      hosts: Array<DiscoveredNetworkDevice>,
    ): Promise<AutoImportRuleRunResult | null> => {
      scanFindOneByMock.mockResolvedValue(
        makeScan({ discoveredDevices: hosts }),
      );

      return NetworkDeviceAutoImportRuleEngineService.processCompletedScan({
        scanId: SCAN_ID,
        existingHostnamesByProjectId: existingHostnamesByProjectId,
        existingMonitorsByProjectId: existingMonitorsByProjectId,
      });
    };
  }

  beforeEach(() => {
    ruleFindByMock.mockResolvedValue([
      makeRule({ monitorTemplateId: TEMPLATE_ID }),
    ]);
    monitorTemplateFindByMock.mockResolvedValue([makeTemplate()]);
  });

  it("reads only the monitors made for the devices at the scan's addresses, by their ids, and none of their steps", async () => {
    const first: NetworkDevice = deviceAt("10.0.0.5", FIRST_DEVICE_ID);
    const second: NetworkDevice = deviceAt("10.0.0.6", SECOND_DEVICE_ID);
    const third: NetworkDevice = deviceAt("10.0.0.7", THIRD_DEVICE_ID);

    deviceFindByMock.mockResolvedValue([first, second, third]);
    answerMonitorReads({ primed: [madeFor(first)] });

    const result: AutoImportRuleRunResult | null = await startSweep()([
      hostAt("10.0.0.5"),
      hostAt("10.0.0.6"),
      hostAt("10.0.0.7"),
      // No device at this one yet: the pass creates it.
      hostAt("10.0.0.8"),
    ]);

    expect(result).toMatchObject({
      devicesCreated: 1,
      monitorsCreated: 3,
      monitorsSkippedAlreadyExisting: 1,
      monitorsFailed: 0,
    });

    // One read, of the three devices the scan found: none of the project's others.
    expect(devicesPrimed()).toEqual([
      [FIRST_DEVICE_ID, SECOND_DEVICE_ID, THIRD_DEVICE_ID],
    ]);

    const read: {
      query: Record<string, unknown>;
      select: Record<string, unknown>;
      sort: Record<string, unknown>;
      limit: number;
      skip: number;
    } = primeReads()[0]!;

    expect(read.query["projectId"]).toEqual(PROJECT_ID);
    // Of any kind: a Ping template's monitor settles its device as well.
    expect(read.query).not.toHaveProperty("monitorType");
    expect(read.select).toEqual({
      _id: true,
      monitorTemplateId: true,
      createdFromMonitorTemplateId: true,
      autoProvisionedNetworkDeviceId: true,
    });
    expect(read.sort).toEqual({ _id: SortOrder.Ascending });
    expect(read.skip).toBe(0);
    expect(read.limit).toBe(LIMIT_MAX);

    // Every read of monitors in the pass names the devices it is about.
    for (const call of monitorFindByMock.mock.calls) {
      const query: Record<string, unknown> = (
        call[0] as { query: Record<string, unknown> }
      ).query;

      expect(
        Boolean(
          query["autoProvisionedNetworkDeviceId"] ||
            query["networkDeviceId"] ||
            query["_id"],
        ),
      ).toBe(true);
    }

    /*
     * The first device is settled without a read of its own; the second, the
     * third and the new one are each asked before their monitor is made.
     */
    expect(ownMonitorReads()).toBe(3);
  });

  /*
   * A person pointed the monitor an import made for the device at another
   * device. The device's own read before a create counts it as the
   * device's monitor from the template all the same - it is made for the
   * device - so the pass settles the pair from it without that read.
   */
  it("settles a pair from a monitor made for the device whatever its steps watch now, as the device's own read would, without that read", async () => {
    const device: NetworkDevice = makeExistingDevice();
    const repointed: Monitor = makeDeviceMonitor({
      deviceId: new ObjectID("cccccccc-cccc-4ccc-8ccc-cccccccccccc"),
      monitorTemplateId: TEMPLATE_ID,
      madeForDeviceId: device.id!,
    });

    deviceFindByMock.mockResolvedValue([device]);
    answerMonitorReads({ primed: [repointed], madeFor: [repointed] });

    const settled: AutoImportRuleRunResult | null = await startSweep()([
      makeHost(),
    ]);

    expect(settled).toMatchObject({
      monitorsCreated: 0,
      monitorsSkippedAlreadyExisting: 1,
      monitorsFailed: 0,
    });
    expect(ownMonitorReads()).toBe(0);
    expect(monitorsWatchingMock).not.toHaveBeenCalled();

    // Had the read before the hosts missed it, the device's own read agrees.
    monitorFindByMock.mockClear();
    answerMonitorReads({ primed: [], madeFor: [repointed] });

    const asked: AutoImportRuleRunResult | null = await startSweep()([
      makeHost(),
    ]);

    expect(asked).toMatchObject({
      monitorsCreated: 0,
      monitorsSkippedAlreadyExisting: 1,
      monitorsFailed: 0,
    });
    expect(ownMonitorReads()).toBe(1);
    expect(monitorCreateMock).not.toHaveBeenCalled();
  });

  it("reads a device's monitors once a sweep: a later scan of its address reads only the devices it adds", async () => {
    const first: NetworkDevice = deviceAt("10.0.0.5", FIRST_DEVICE_ID);
    const second: NetworkDevice = deviceAt("10.0.0.6", SECOND_DEVICE_ID);

    deviceFindByMock.mockResolvedValue([first, second]);
    answerMonitorReads({ primed: [madeFor(first), madeFor(second)] });

    const sweep: (
      hosts: Array<DiscoveredNetworkDevice>,
    ) => Promise<AutoImportRuleRunResult | null> = startSweep();

    await sweep([hostAt("10.0.0.5")]);
    // An overlapping subnet's scan from the same probe.
    await sweep([hostAt("10.0.0.5"), hostAt("10.0.0.6")]);
    await sweep([hostAt("10.0.0.6"), hostAt("10.0.0.5")]);

    expect(devicesPrimed()).toEqual([[FIRST_DEVICE_ID], [SECOND_DEVICE_ID]]);
    // Every pass settled both from what the sweep read.
    expect(ownMonitorReads()).toBe(0);
    expect(monitorCreateMock).not.toHaveBeenCalled();
  });

  it("never reads the monitors of a device the sweep created, when a later scan finds it", async () => {
    answerMonitorReads({});

    const sweep: (
      hosts: Array<DiscoveredNetworkDevice>,
    ) => Promise<AutoImportRuleRunResult | null> = startSweep();

    const made: AutoImportRuleRunResult | null = await sweep([
      hostAt("10.0.0.9"),
    ]);
    const again: AutoImportRuleRunResult | null = await sweep([
      hostAt("10.0.0.9"),
    ]);

    expect(made).toMatchObject({ devicesCreated: 1, monitorsCreated: 1 });
    // The device and the monitor the sweep made, found without a read.
    expect(again).toMatchObject({
      devicesCreated: 0,
      hostsSkippedAlreadyRegistered: 1,
      monitorsCreated: 0,
      monitorsSkippedAlreadyExisting: 1,
    });
    expect(devicesPrimed()).toEqual([]);
    expect(createMock).toHaveBeenCalledTimes(1);
    expect(monitorCreateMock).toHaveBeenCalledTimes(1);
  });

  it("never reads the monitors of a device a dry run only pretended to create", async () => {
    answerMonitorReads({});
    ruleFindOneByMock.mockResolvedValue(
      makeRule({ monitorTemplateId: TEMPLATE_ID }),
    );
    ruleFindByMock.mockResolvedValue([]);
    mockRunNowScans([
      makeScan({ discoveredDevices: [hostAt("10.0.0.9")] }),
      makeScan({ discoveredDevices: [hostAt("10.0.0.9")] }),
    ]);

    const result: AutoImportRuleRunResult = await runRule(true);

    expect(result).toMatchObject({
      isDryRun: true,
      monitorsWouldCreate: 1,
    });
    expect(devicesPrimed()).toEqual([]);
    expect(createMock).not.toHaveBeenCalled();
  });

  it("has Run Now read the monitors of each scan's devices once, and none of the project's others", async () => {
    const first: NetworkDevice = deviceAt("10.0.0.5", FIRST_DEVICE_ID);
    const second: NetworkDevice = deviceAt("10.0.0.6", SECOND_DEVICE_ID);

    deviceFindByMock.mockResolvedValue([first, second]);
    answerMonitorReads({ primed: [madeFor(first)] });
    ruleFindOneByMock.mockResolvedValue(
      makeRule({ monitorTemplateId: TEMPLATE_ID }),
    );
    ruleFindByMock.mockResolvedValue([]);
    mockRunNowScans([
      makeScan({ discoveredDevices: [hostAt("10.0.0.5")] }),
      makeScan({
        discoveredDevices: [hostAt("10.0.0.5"), hostAt("10.0.0.6")],
      }),
    ]);

    const result: AutoImportRuleRunResult = await runRule(false);

    expect(devicesPrimed()).toEqual([[FIRST_DEVICE_ID], [SECOND_DEVICE_ID]]);
    // Only the second device is missing its monitor, and only it is asked.
    expect(result.monitorsCreated).toBe(1);
    expect(
      provisionedMonitor(0).autoProvisionedNetworkDeviceId?.toString(),
    ).toBe(SECOND_DEVICE_ID);
    expect(ownMonitorReads()).toBe(1);
  });

  it("names at most MONITORS_MADE_FOR_DEVICES_CHUNK_SIZE devices a read, and pages past a full page of monitors by id", async () => {
    const hosts: Array<DiscoveredNetworkDevice> = Array.from(
      { length: MONITORS_MADE_FOR_DEVICES_CHUNK_SIZE + 1 },
      (_value: unknown, index: number): DiscoveredNetworkDevice => {
        return hostAt(`10.6.${Math.floor(index / 256)}.${index % 256}`);
      },
    );
    const devices: Array<NetworkDevice> = hosts.map(
      (host: DiscoveredNetworkDevice): NetworkDevice => {
        return deviceAt(host.ipAddress, ObjectID.generate().toString());
      },
    );
    const otherTemplateId: ObjectID = new ObjectID(
      "dededede-dede-4ded-8ded-dededededede",
    );

    /*
     * The first list's devices have a full page of monitors from another
     * template; the rule's template's monitor of the first device is the
     * one after it, on the next page.
     */
    const fullPage: Array<Monitor> = Array.from(
      { length: LIMIT_MAX },
      (_value: unknown, index: number): Monitor => {
        return {
          id: new ObjectID(
            `00000000-0000-4000-8000-${index.toString(16).padStart(12, "0")}`,
          ),
          monitorTemplateId: otherTemplateId,
          autoProvisionedNetworkDeviceId:
            devices[index % MONITORS_MADE_FOR_DEVICES_CHUNK_SIZE]!.id,
        } as unknown as Monitor;
      },
    );
    const onTheNextPage: Monitor = {
      id: new ObjectID("ffffffff-0000-4000-8000-000000000001"),
      monitorTemplateId: TEMPLATE_ID,
      autoProvisionedNetworkDeviceId: devices[0]!.id,
    } as unknown as Monitor;
    const lastOfFullPage: string = fullPage[LIMIT_MAX - 1]!.id!.toString();

    ruleFindByMock.mockResolvedValue([
      makeRule({ ipMatchTarget: "10.0.0.0/8", monitorTemplateId: TEMPLATE_ID }),
    ]);
    deviceFindByMock.mockResolvedValue(devices);
    monitorFindByMock.mockImplementation(
      async (data: {
        query: Record<string, unknown>;
      }): Promise<Array<Monitor>> => {
        const deviceIds: Array<string> | null = idsMatchedBy(
          data.query["autoProvisionedNetworkDeviceId"],
        );

        if (!deviceIds || !deviceIds.includes(devices[0]!.id!.toString())) {
          return [];
        }

        const after: string | null = valueAbove(data.query["_id"]);

        if (!after) {
          return fullPage;
        }

        return after === lastOfFullPage ? [onTheNextPage] : [];
      },
    );

    const result: AutoImportRuleRunResult | null = await startSweep()(hosts);

    const reads: Array<{ query: Record<string, unknown> }> = primeReads();

    expect(
      devicesPrimed().map((deviceIds: Array<string>): number => {
        return deviceIds.length;
      }),
    ).toEqual([
      MONITORS_MADE_FOR_DEVICES_CHUNK_SIZE,
      MONITORS_MADE_FOR_DEVICES_CHUNK_SIZE,
      1,
    ]);
    expect(reads[0]!.query["_id"]).toBeUndefined();
    // The second page starts after the first one's last monitor.
    expect(valueAbove(reads[1]!.query["_id"])).toBe(lastOfFullPage);
    // A new list starts at its beginning.
    expect(reads[2]!.query["_id"]).toBeUndefined();

    // The pair on the second page settled its device: no second monitor.
    expect(result).toMatchObject({
      monitorsSkippedAlreadyExisting: 1,
      monitorsCreated: MONITORS_MADE_FOR_DEVICES_CHUNK_SIZE,
    });
    expect(
      monitorCreateMock.mock.calls.some((call: Array<any>): boolean => {
        return (
          call[0].data.autoProvisionedNetworkDeviceId.toString() ===
          devices[0]!.id!.toString()
        );
      }),
    ).toBe(false);
  });

  it("leaves the devices of a read that failed to the next scan of the sweep", async () => {
    const first: NetworkDevice = deviceAt("10.0.0.5", FIRST_DEVICE_ID);

    deviceFindByMock.mockResolvedValue([first]);
    answerMonitorReads({ primed: [madeFor(first)] });
    monitorFindByMock.mockRejectedValueOnce(new Error("connection reset"));

    const sweep: (
      hosts: Array<DiscoveredNetworkDevice>,
    ) => Promise<AutoImportRuleRunResult | null> = startSweep();

    await expect(sweep([hostAt("10.0.0.5")])).rejects.toThrow(
      "connection reset",
    );

    const next: AutoImportRuleRunResult | null = await sweep([
      hostAt("10.0.0.5"),
    ]);

    expect(devicesPrimed()).toEqual([[FIRST_DEVICE_ID], [FIRST_DEVICE_ID]]);
    expect(next).toMatchObject({
      monitorsCreated: 0,
      monitorsSkippedAlreadyExisting: 1,
    });
  });

  it("reads no monitors when no rule gives a host one, an exclusion rule's template included", async () => {
    deviceFindByMock.mockResolvedValue([deviceAt("10.0.0.5", FIRST_DEVICE_ID)]);
    ruleFindByMock.mockResolvedValue([
      makeRule(),
      makeRule({
        id: ObjectID.generate(),
        isExclusion: true,
        ipMatchTarget: "10.9.0.0/16",
        monitorTemplateId: TEMPLATE_ID,
      }),
    ]);

    const result: AutoImportRuleRunResult | null = await startSweep()([
      hostAt("10.0.0.5"),
    ]);

    expect(result).toMatchObject({ hostsSkippedAlreadyRegistered: 1 });
    expect(monitorFindByMock).not.toHaveBeenCalled();
  });
});

/*
 * OneUptime issue #3678: discovered devices were named by their full FQDN
 * ("wb-0660-kds01.wbhq.com") and the operator wanted the short hostname, with
 * the FQDN kept separately.
 *
 * The naming decision itself lives in DiscoveredDeviceBuilder and is tested
 * there. What these pin is the part only the ENGINE can get wrong, all of it
 * silently:
 *
 *   - the scan's `useShortDeviceNames` column has to be SELECTED on both of
 *     the engine's scan reads, or it arrives undefined and the builder reads
 *     that as "off" — every host then imports under its FQDN on the path
 *     nobody reviews;
 *   - the collision retry has to name the device under the same choice, or
 *     only the hosts that happened to collide come back as FQDNs;
 *   - a dry run has to preview what the real run will create;
 *   - the full reverse-DNS name has to land on the device as `dnsName`
 *     whatever the choice, because with short names on it is the only place
 *     the FQDN survives.
 *
 * Unlike the rest of this file, the scan reads here are PROJECTED THROUGH THE
 * ENGINE'S OWN `select`. A stub that handed back the whole fixture would carry
 * `useShortDeviceNames: true` into the builder whether or not the engine asked
 * for the column, and every test below would pass against an engine that
 * imports FQDNs in production.
 */
describe("short device names on auto-import (issue #3678)", () => {
  const PTR_NAME: string = "wb-0660-kds01.wbhq.com";
  const SHORT_NAME: string = "wb-0660-kds01";

  /*
   * The row as the database would return it for a given select: only the
   * selected columns, everything else absent. `id` rides along with `_id`
   * because on a real model it is a getter over `_id`.
   */
  function projectThroughSelect(
    scan: NetworkDeviceDiscoveryScan,
    select: Record<string, unknown> | undefined,
  ): NetworkDeviceDiscoveryScan {
    const stored: Record<string, unknown> = scan as unknown as Record<
      string,
      unknown
    >;
    const projected: Record<string, unknown> = {};

    for (const column of Object.keys(select || {})) {
      if (column in stored) {
        projected[column] = stored[column];
      }
    }

    if ("_id" in projected) {
      projected["id"] = stored["id"];
    }

    return projected as unknown as NetworkDeviceDiscoveryScan;
  }

  // The automatic path's single scan read, honouring its select.
  function mockProcessedScan(scan: NetworkDeviceDiscoveryScan): void {
    scanFindOneByMock.mockImplementation(
      (args: { select?: Record<string, unknown> }) => {
        return Promise.resolve(projectThroughSelect(scan, args.select));
      },
    );
  }

  // Run Now's two-phase read, with the per-scan re-read honouring its select.
  function mockRunNowScan(scan: NetworkDeviceDiscoveryScan): void {
    scanFindByMock.mockResolvedValue([
      { id: SCAN_ID } as unknown as NetworkDeviceDiscoveryScan,
    ]);
    scanFindOneByMock.mockImplementation(
      (args: { select?: Record<string, unknown> }) => {
        return Promise.resolve(projectThroughSelect(scan, args.select));
      },
    );
  }

  /*
   * A host with no sysName, named only by its PTR record — the reporter's
   * case: SNMP was not answering, so reverse DNS is the only name there is.
   */
  function makePtrNamedHost(
    overrides: Partial<DiscoveredNetworkDevice> = {},
  ): DiscoveredNetworkDevice {
    return {
      ipAddress: "10.0.0.5",
      dnsHostname: PTR_NAME,
      ...overrides,
    };
  }

  /*
   * The builder spy the dry-run cases install, put back after each test so
   * the real builder is what every later test in this file runs against.
   * Tracked and restored by name, so nothing else this file mocks is touched.
   */
  let builderSpy: jest.SpyInstance | null = null;

  function spyOnDeviceBuilder(): jest.SpyInstance {
    builderSpy = jest.spyOn(
      DiscoveredDeviceBuilder,
      "buildNetworkDeviceFromDiscoveredHost",
    );
    return builderSpy;
  }

  afterEach(() => {
    builderSpy?.mockRestore();
    builderSpy = null;
  });

  describe("the scan reads", () => {
    it("selects the whole builder select, naming choice included, on the automatic path", async () => {
      mockProcessedScan(
        makeScan({
          useShortDeviceNames: true,
          discoveredDevices: [makePtrNamedHost()],
        }),
      );

      await processScan();

      const select: Record<string, unknown> =
        scanFindOneByMock.mock.calls[0]![0].select;

      expect(select["useShortDeviceNames"]).toBe(true);
      expect(select).toMatchObject(AUTO_IMPORT_SCAN_BUILDER_SELECT);
    });

    it("selects the whole builder select, naming choice included, on Run Now's re-read", async () => {
      ruleFindOneByMock.mockResolvedValue(makeRule());
      ruleFindByMock.mockResolvedValue([]);
      mockRunNowScan(
        makeScan({
          useShortDeviceNames: true,
          discoveredDevices: [makePtrNamedHost()],
        }),
      );

      await runRule(true);

      const select: Record<string, unknown> =
        scanFindOneByMock.mock.calls[0]![0].select;

      expect(select["useShortDeviceNames"]).toBe(true);
      expect(select).toMatchObject(AUTO_IMPORT_SCAN_BUILDER_SELECT);
    });
  });

  describe("the automatic path", () => {
    it("imports a PTR-named host under its short name when the scan asks for short names", async () => {
      mockProcessedScan(
        makeScan({
          useShortDeviceNames: true,
          discoveredDevices: [makePtrNamedHost()],
        }),
      );

      const result: AutoImportRuleRunResult | null = await processScan();

      expect(result).toMatchObject({ devicesCreated: 1, devicesFailed: 0 });
      expect(createMock).toHaveBeenCalledTimes(1);

      const device: NetworkDevice = createdDevice(0);
      expect(device.name).toBe(SHORT_NAME);
      // The FQDN the name no longer carries is kept on the device.
      expect(device.dnsName).toBe(PTR_NAME);
      expect(device.hostname).toBe("10.0.0.5");
    });

    it("imports a PTR-named host under its full name when the scan's flag is off", async () => {
      mockProcessedScan(
        makeScan({
          useShortDeviceNames: false,
          discoveredDevices: [makePtrNamedHost()],
        }),
      );

      await processScan();

      const device: NetworkDevice = createdDevice(0);
      expect(device.name).toBe(PTR_NAME);
      /*
       * Set with the flag off too: it is a fact about the host, and it is what
       * keeps the device findable (and site-rule-matchable) by its DNS name
       * after somebody renames it.
       */
      expect(device.dnsName).toBe(PTR_NAME);
    });

    /*
     * Every scan that existed before the column did, and any scan row written
     * without it, reads as off — nothing about an existing estate's naming
     * changes on deploy.
     */
    it("imports the full name from a scan that never set the flag", async () => {
      mockProcessedScan(makeScan({ discoveredDevices: [makePtrNamedHost()] }));

      await processScan();

      expect(createdDevice(0).name).toBe(PTR_NAME);
      expect(createdDevice(0).dnsName).toBe(PTR_NAME);
    });

    /*
     * The column is boolean NOT NULL, but the value still comes out of a row
     * the engine did not write. Only an exact `true` turns renaming on.
     */
    it("does not treat a truthy non-boolean flag as on", async () => {
      mockProcessedScan(
        makeScan({
          useShortDeviceNames: "true",
          discoveredDevices: [makePtrNamedHost()],
        }),
      );

      await processScan();

      expect(createdDevice(0).name).toBe(PTR_NAME);
    });

    /*
     * Network gear routinely reports its FQDN as sysName, so short names apply
     * to the sysName winner as well — and shortening never changes WHICH name
     * wins. The PTR name here is a DHCP-style one that would make a poor
     * device name; it is still what goes into `dnsName`, because that column
     * is what DNS says, not what the device says.
     */
    it("shortens an FQDN sysName, keeps sysName ahead of the PTR name, and stores the PTR name as dnsName", async () => {
      mockProcessedScan(
        makeScan({
          useShortDeviceNames: true,
          discoveredDevices: [
            makeHost({
              sysName: "core-sw01.corp.example.com",
              dnsHostname: "10-0-0-5.dhcp.corp.example.com",
            }),
          ],
        }),
      );

      await processScan();

      const device: NetworkDevice = createdDevice(0);
      expect(device.name).toBe("core-sw01");
      expect(device.dnsName).toBe("10-0-0-5.dhcp.corp.example.com");
    });

    // A device's own name is never passed off as a DNS name.
    it("never fills dnsName from sysName when the host has no PTR record", async () => {
      mockProcessedScan(
        makeScan({
          useShortDeviceNames: true,
          discoveredDevices: [
            makeHost({ sysName: "core-sw01.corp.example.com" }),
          ],
        }),
      );

      await processScan();

      const device: NetworkDevice = createdDevice(0);
      expect(device.name).toBe("core-sw01");
      expect(device.dnsName).toBeUndefined();
    });

    it("leaves a single-label sysName exactly as the device reported it", async () => {
      mockProcessedScan(
        makeScan({
          useShortDeviceNames: true,
          discoveredDevices: [makeHost()],
        }),
      );

      await processScan();

      expect(createdDevice(0).name).toBe("core-switch-01");
    });

    /*
     * The address is the last-resort name, and "10.0.0.5" has the shape of a
     * four-label hostname. Cutting it to "10" would give every nameless host
     * in a /8 the same name.
     */
    it("never shortens a host named only by its address", async () => {
      mockProcessedScan(
        makeScan({
          useShortDeviceNames: true,
          discoveredDevices: [{ ipAddress: "10.0.0.5" }],
        }),
      );

      await processScan();

      const device: NetworkDevice = createdDevice(0);
      expect(device.name).toBe("10.0.0.5");
      expect(device.dnsName).toBeUndefined();
    });

    it("stores the PTR name without its root label", async () => {
      mockProcessedScan(
        makeScan({
          useShortDeviceNames: true,
          discoveredDevices: [
            makePtrNamedHost({ dnsHostname: `${PTR_NAME}.` }),
          ],
        }),
      );

      await processScan();

      expect(createdDevice(0).name).toBe(SHORT_NAME);
      expect(createdDevice(0).dnsName).toBe(PTR_NAME);
    });

    it("stores no dnsName for a blank PTR name rather than an empty string", async () => {
      mockProcessedScan(
        makeScan({
          discoveredDevices: [makeHost({ dnsHostname: "   " })],
        }),
      );

      await processScan();

      expect(createdDevice(0).name).toBe("core-switch-01");
      expect(createdDevice(0).dnsName).toBeUndefined();
    });
  });

  describe("the name-collision retry", () => {
    /*
     * Short names collide far more often than FQDNs — "sw01" in two sites is
     * ordinary — so this retry is the common path for short names, not an edge
     * case. It must keep the naming choice: a fallback of
     * "wb-0660-kds01.wbhq.com (10.0.0.5)" would bring the FQDN back for
     * exactly the devices that collided.
     */
    it("retries under the short name plus the address when short names are on", async () => {
      mockProcessedScan(
        makeScan({
          useShortDeviceNames: true,
          discoveredDevices: [makePtrNamedHost()],
        }),
      );
      createMock
        .mockRejectedValueOnce(
          new BadDataException("Network Device with this name already exists."),
        )
        .mockResolvedValueOnce({});
      deviceFindOneByMock.mockResolvedValue(null);

      const result: AutoImportRuleRunResult | null = await processScan();

      expect(createMock).toHaveBeenCalledTimes(2);
      expect(createdDevice(0).name).toBe(SHORT_NAME);
      expect(createdDevice(1).name).toBe(`${SHORT_NAME} (10.0.0.5)`);
      // Same device both times: the FQDN is kept on the retry too.
      expect(createdDevice(1).dnsName).toBe(PTR_NAME);
      expect(createdDevice(1).hostname).toBe("10.0.0.5");
      expect(result).toMatchObject({ devicesCreated: 1, devicesFailed: 0 });
    });

    it("retries under the full name plus the address when short names are off", async () => {
      mockProcessedScan(
        makeScan({
          useShortDeviceNames: false,
          discoveredDevices: [makePtrNamedHost()],
        }),
      );
      createMock
        .mockRejectedValueOnce(
          new BadDataException("Network Device with this name already exists."),
        )
        .mockResolvedValueOnce({});
      deviceFindOneByMock.mockResolvedValue(null);

      await processScan();

      expect(createdDevice(0).name).toBe(PTR_NAME);
      expect(createdDevice(1).name).toBe(`${PTR_NAME} (10.0.0.5)`);
    });
  });

  describe("Run Now", () => {
    /*
     * A dry run reports counts rather than names, so what it would create is
     * read off the builder call itself — the same in-memory device the real
     * run's create would have been handed. The spy calls through.
     */
    it("previews the short name on a dry run", async () => {
      const spy: jest.SpyInstance = spyOnDeviceBuilder();

      ruleFindOneByMock.mockResolvedValue(makeRule());
      ruleFindByMock.mockResolvedValue([]);
      mockRunNowScan(
        makeScan({
          useShortDeviceNames: true,
          discoveredDevices: [makePtrNamedHost()],
        }),
      );

      const result: AutoImportRuleRunResult = await runRule(true);

      expect(result).toMatchObject({
        hostsMatched: 1,
        devicesCreated: 0,
        isDryRun: true,
      });
      expect(createMock).not.toHaveBeenCalled();

      expect(spy).toHaveBeenCalledTimes(1);
      const previewed: NetworkDevice = spy.mock.results[0]!
        .value as NetworkDevice;
      expect(previewed.name).toBe(SHORT_NAME);
      expect(previewed.dnsName).toBe(PTR_NAME);
    });

    it("previews the full name on a dry run of a scan without short names", async () => {
      const spy: jest.SpyInstance = spyOnDeviceBuilder();

      ruleFindOneByMock.mockResolvedValue(makeRule());
      ruleFindByMock.mockResolvedValue([]);
      mockRunNowScan(makeScan({ discoveredDevices: [makePtrNamedHost()] }));

      await runRule(true);

      expect(spy).toHaveBeenCalledTimes(1);
      const previewed: NetworkDevice = spy.mock.results[0]!
        .value as NetworkDevice;
      expect(previewed.name).toBe(PTR_NAME);
    });

    it("imports the short name on a real run", async () => {
      ruleFindOneByMock.mockResolvedValue(makeRule());
      ruleFindByMock.mockResolvedValue([]);
      mockRunNowScan(
        makeScan({
          useShortDeviceNames: true,
          discoveredDevices: [makePtrNamedHost()],
        }),
      );

      const result: AutoImportRuleRunResult = await runRule(false);

      expect(result).toMatchObject({ devicesCreated: 1, isDryRun: false });
      expect(createdDevice(0).name).toBe(SHORT_NAME);
      expect(createdDevice(0).dnsName).toBe(PTR_NAME);
    });
  });

  describe("monitors provisioned onto a short-named device", () => {
    /*
     * The engine names no monitor itself — a template monitor is named after
     * the device it watches — so a short-named device must yield a
     * short-named monitor without any naming code of the engine's own. Driven
     * through a ping-only host, which is exactly the reporter's estate: no
     * SNMP answer, a PTR record, and a rule with includePingOnlyHosts.
     */
    it("names a ping-only host's template monitor after the short device name", async () => {
      mockProcessedScan(
        makeScan({
          useShortDeviceNames: true,
          discoveredDevices: [makePtrNamedHost({ snmpReachable: false })],
        }),
      );
      ruleFindByMock.mockResolvedValue([
        makeRule({
          includePingOnlyHosts: true,
          monitorTemplateId: TEMPLATE_ID,
        }),
      ]);
      monitorTemplateFindByMock.mockResolvedValue([makeTemplate()]);

      const result: AutoImportRuleRunResult | null = await processScan();

      expect(result).toMatchObject({ devicesCreated: 1, monitorsCreated: 1 });
      expect(createdDevice(0).name).toBe(SHORT_NAME);
      expect(provisionedMonitor(0).name).toBe(`${SHORT_NAME} - SNMP health`);
      expect(provisionedMonitor(0).name).not.toContain("wbhq.com");
    });

    it("names the monitor after the full device name when short names are off", async () => {
      mockProcessedScan(
        makeScan({
          discoveredDevices: [makePtrNamedHost({ snmpReachable: false })],
        }),
      );
      ruleFindByMock.mockResolvedValue([
        makeRule({
          includePingOnlyHosts: true,
          monitorTemplateId: TEMPLATE_ID,
        }),
      ]);
      monitorTemplateFindByMock.mockResolvedValue([
        makeTemplate({ monitorName: undefined }),
      ]);

      await processScan();

      expect(provisionedMonitor(0).name).toBe(PTR_NAME);
    });
  });
});

describe("renaming devices imported during the run (issue #3677)", () => {
  /*
   * The bug: auto-import (and an operator in the Review dialog) imports from
   * a running sweep's partial snapshots, which never carry reverse-DNS names —
   * the probe resolves those after the sweep, for the final upload only. A
   * host with no sysName therefore imports named by its address, and when the
   * Completed result lands with the PTR name, the import skips the host as
   * already registered. Without this step the device is "10.0.0.5" forever.
   *
   * These cases pin the step's wiring into the automatic path — when it runs
   * and when it must not, how it resolves names against the rest of the
   * project, and that nothing it does can cost the scan its import or its
   * processed stamp. The per-device decision rules are pinned in
   * Tests/Utils/NetworkDiscovery/RunImportedDeviceNaming.test.ts.
   */
  const deviceUpdateMock: jest.Mock =
    NetworkDeviceService.updateOneById as unknown as jest.Mock;
  const deviceCountByMock: jest.Mock =
    NetworkDeviceService.countBy as unknown as jest.Mock;
  const loggerInfoMock: jest.Mock = logger.info as unknown as jest.Mock;

  const PTR_NAME: string = "kds01.wbhq.com";
  const RUN_STARTED_AT: Date = new Date(
    RECENT_COMPLETED_AT.getTime() - 20 * 60 * 1000,
  );
  const DURING_RUN: Date = new Date(RUN_STARTED_AT.getTime() + 5 * 60 * 1000);
  const BEFORE_RUN: Date = new Date(
    RUN_STARTED_AT.getTime() - 24 * 60 * 60 * 1000,
  );

  // The row a finished run uploads: the host now carries its PTR name.
  function makeNamedHost(
    overrides: Partial<DiscoveredNetworkDevice> = {},
  ): DiscoveredNetworkDevice {
    return {
      ipAddress: "10.0.0.5",
      dnsHostname: PTR_NAME,
      snmpReachable: false,
      ...overrides,
    };
  }

  function makeCompletedRunScan(
    overrides: Record<string, unknown> = {},
  ): NetworkDeviceDiscoveryScan {
    return makeScan({
      startedAt: RUN_STARTED_AT,
      discoveredDevices: [makeNamedHost()],
      ...overrides,
    });
  }

  let nextDeviceNumber: number = 0;

  // A device imported from a partial snapshot of this run: named by address.
  function makeRunImportedDevice(
    overrides: Record<string, unknown> = {},
  ): NetworkDevice {
    nextDeviceNumber++;
    const suffix: string = nextDeviceNumber.toString(16).padStart(12, "0");
    const hostname: string = (overrides["hostname"] as string) || "10.0.0.5";

    return makeExistingDevice({
      id: new ObjectID(`66666666-6666-4666-8666-${suffix}`),
      name: hostname,
      hostname: hostname,
      createdAt: DURING_RUN,
      ...overrides,
    });
  }

  // The text a QueryHelper.findWithSameText filter compares against.
  function sameTextValue(filter: unknown): string {
    const parameters: Record<string, string> = (
      filter as { _objectLiteralParameters?: Record<string, string> }
    )._objectLiteralParameters!;

    return Object.values(parameters)[0]!;
  }

  /*
   * The project's device table, for every read the engine makes of it. The
   * name count deliberately does NOT see this pass's renames — the update
   * mock records them without touching the rows — so a test about two
   * devices wanting the same name proves the engine remembers what it handed
   * out, rather than leaning on a read-after-write the database need not give.
   */
  function useInventory(
    devices: Array<NetworkDevice>,
    otherDeviceNames: Array<string> = [],
  ): void {
    deviceFindByMock.mockImplementation(
      (args?: {
        query?: { hostname?: unknown };
      }): Promise<Array<NetworkDevice>> => {
        if (!args?.query?.hostname) {
          return Promise.resolve(devices);
        }

        const wanted: Set<string> = new Set<string>(
          statusesMatchedBy(args.query.hostname),
        );

        return Promise.resolve(
          devices.filter((device: NetworkDevice): boolean => {
            return wanted.has(device.hostname || "");
          }),
        );
      },
    );

    devicesByHostnamesMock.mockImplementation(
      (data: {
        hostnames: Array<string>;
      }): Promise<Map<string, NetworkDevice>> => {
        const wanted: Set<string> = new Set<string>(data.hostnames);
        const found: Map<string, NetworkDevice> = new Map<
          string,
          NetworkDevice
        >();

        for (const device of devices) {
          if (device.hostname && wanted.has(device.hostname)) {
            found.set(device.hostname, device);
          }
        }

        return Promise.resolve(found);
      },
    );

    deviceCountByMock.mockImplementation(
      (args: { query: { name: unknown } }): Promise<PositiveNumber> => {
        const wanted: string = sameTextValue(args.query.name);
        const holders: number = [
          ...devices.map((device: NetworkDevice): string => {
            return device.name || "";
          }),
          ...otherDeviceNames,
        ].filter((name: string): boolean => {
          return name.trim().toLowerCase() === wanted;
        }).length;

        return Promise.resolve(new PositiveNumber(holders));
      },
    );
  }

  // The engine's rename lookups, told apart from the import's by their filter.
  function renameLookupCalls(): Array<any> {
    return deviceFindByMock.mock.calls
      .map((call: Array<any>): any => {
        return call[0];
      })
      .filter((args: any): boolean => {
        return Boolean(args?.query?.createdAt);
      });
  }

  function renameUpdates(): Array<{
    id: string;
    data: JSONObject;
    props: any;
  }> {
    return deviceUpdateMock.mock.calls.map(
      (call: Array<any>): { id: string; data: JSONObject; props: any } => {
        return {
          id: call[0].id.toString(),
          data: call[0].data,
          props: call[0].props,
        };
      },
    );
  }

  beforeEach(() => {
    nextDeviceNumber = 0;
    deviceUpdateMock.mockResolvedValue(1);
    deviceCountByMock.mockResolvedValue(new PositiveNumber(0));
    // Only a rule that imports nothing here, unless a case says otherwise.
    ruleFindByMock.mockResolvedValue([
      makeRule({ ipMatchTarget: "192.168.99.0/24" }),
    ]);
  });

  describe("on a Completed result", () => {
    it("renames a device the run imported by address to the name the result resolved", async () => {
      const device: NetworkDevice = makeRunImportedDevice();
      useInventory([device]);
      scanFindOneByMock.mockResolvedValue(makeCompletedRunScan());

      await processScan();

      expect(renameUpdates()).toEqual([
        {
          id: device.id!.toString(),
          /*
           * The new name is recorded as the name discovery gave the device,
           * with its source, so a later scan can improve it (issue #4518).
           */
          data: {
            name: PTR_NAME,
            discoveredName: PTR_NAME,
            discoveredNameSource: DeviceNameSource.DnsName,
            dnsName: PTR_NAME,
          },
          props: { isRoot: true },
        },
      ]);
    });

    it("selects startedAt on the scan read, since it is what the step compares against", async () => {
      useInventory([]);
      scanFindOneByMock.mockResolvedValue(makeCompletedRunScan());

      await processScan();

      expect(scanFindOneByMock.mock.calls[0]![0].select.startedAt).toBe(true);
    });

    it("asks only for this project's devices at the named addresses, created since the run started, and only the columns it needs", async () => {
      useInventory([makeRunImportedDevice()]);
      scanFindOneByMock.mockResolvedValue(
        makeCompletedRunScan({
          discoveredDevices: [
            makeNamedHost(),
            // No name yet: nothing to rename it to, so it is not asked about.
            makeNamedHost({ ipAddress: "10.0.0.6", dnsHostname: undefined }),
          ],
        }),
      );

      await processScan();

      const lookups: Array<any> = renameLookupCalls();

      expect(lookups).toHaveLength(1);
      expect(lookups[0].query.projectId).toBe(PROJECT_ID);
      expect(statusesMatchedBy(lookups[0].query.hostname)).toEqual([
        "10.0.0.5",
      ]);
      expect(
        Object.values(
          (
            lookups[0].query.createdAt as {
              _objectLiteralParameters: Record<string, unknown>;
            }
          )._objectLiteralParameters,
        ),
      ).toEqual([RUN_STARTED_AT]);
      expect(lookups[0].select).toEqual({
        _id: true,
        projectId: true,
        name: true,
        hostname: true,
        dnsName: true,
        createdAt: true,
        // A device that records its source is the upgrade planner's (#4518).
        discoveredNameSource: true,
      });
      expect(lookups[0].props).toEqual({ isRoot: true });
    });

    it("checks the new name the way the create-time uniqueness check does: case-insensitively, within the project", async () => {
      useInventory([makeRunImportedDevice()]);
      scanFindOneByMock.mockResolvedValue(
        makeCompletedRunScan({
          discoveredDevices: [makeNamedHost({ dnsHostname: "KDS01.WbHq.com" })],
        }),
      );

      await processScan();

      expect(deviceCountByMock).toHaveBeenCalled();
      const countArgs: any = deviceCountByMock.mock.calls[0]![0];
      expect(countArgs.query.projectId).toBe(PROJECT_ID);
      expect(sameTextValue(countArgs.query.name)).toBe("kds01.wbhq.com");
      expect(countArgs.props).toEqual({ isRoot: true });
      // Case as the reverse zone wrote it.
      expect(renameUpdates()[0]!.data["name"]).toBe("KDS01.WbHq.com");
    });

    it("runs even when the project has no import rules at all, and still stamps the result", async () => {
      const device: NetworkDevice = makeRunImportedDevice();
      useInventory([device]);
      ruleFindByMock.mockResolvedValue([]);
      scanFindOneByMock.mockResolvedValue(makeCompletedRunScan());

      const result: AutoImportRuleRunResult | null = await processScan();

      expect(result).toBeNull();
      expect(renameUpdates()).toHaveLength(1);
      expect(renameUpdates()[0]!.data["name"]).toBe(PTR_NAME);
      expect(scanUpdateMock).toHaveBeenCalledTimes(1);
      expect(
        scanUpdateMock.mock.calls[0]![0].data.autoImportProcessedAt,
      ).toBeInstanceOf(Date);
    });

    it("runs when the project's only rules are exclusions", async () => {
      useInventory([makeRunImportedDevice()]);
      ruleFindByMock.mockResolvedValue([makeRule({ isExclusion: true })]);
      scanFindOneByMock.mockResolvedValue(makeCompletedRunScan());

      await processScan();

      expect(renameUpdates()).toHaveLength(1);
    });

    it("renames before the import re-reads the devices, so a monitor built in the same pass sees the new name", async () => {
      useInventory([makeRunImportedDevice()]);
      ruleFindByMock.mockResolvedValue([
        makeRule({ includePingOnlyHosts: true }),
      ]);
      scanFindOneByMock.mockResolvedValue(makeCompletedRunScan());

      await processScan();

      expect(deviceUpdateMock).toHaveBeenCalledTimes(1);
      expect(devicesByHostnamesMock).toHaveBeenCalled();
      expect(deviceUpdateMock.mock.invocationCallOrder[0]!).toBeLessThan(
        devicesByHostnamesMock.mock.invocationCallOrder[0]!,
      );
    });

    it("still imports the result's new hosts in the same pass", async () => {
      useInventory([makeRunImportedDevice()]);
      ruleFindByMock.mockResolvedValue([
        makeRule({ includePingOnlyHosts: true }),
      ]);
      scanFindOneByMock.mockResolvedValue(
        makeCompletedRunScan({
          discoveredDevices: [
            makeNamedHost(),
            makeNamedHost({
              ipAddress: "10.0.0.9",
              dnsHostname: "new.wbhq.com",
            }),
          ],
        }),
      );

      const result: AutoImportRuleRunResult | null = await processScan();

      expect(renameUpdates()).toHaveLength(1);
      expect(result).toMatchObject({
        devicesCreated: 1,
        hostsSkippedAlreadyRegistered: 1,
      });
      expect(createdDevice(0).name).toBe("new.wbhq.com");
    });

    it("renames to the short hostname when the scan asks for short names, keeping the FQDN as dnsName", async () => {
      useInventory([makeRunImportedDevice()]);
      scanFindOneByMock.mockResolvedValue(
        makeCompletedRunScan({ useShortDeviceNames: true }),
      );

      await processScan();

      expect(renameUpdates()[0]!.data).toEqual({
        name: "kds01",
        discoveredName: "kds01",
        discoveredNameSource: DeviceNameSource.DnsName,
        dnsName: PTR_NAME,
      });
    });

    it("renames a device whose name is its address in a different case or with whitespace", async () => {
      useInventory([makeRunImportedDevice({ name: " 10.0.0.5 " })]);
      scanFindOneByMock.mockResolvedValue(makeCompletedRunScan());

      await processScan();

      expect(renameUpdates()).toHaveLength(1);
    });

    it("renames by sysName when the final result carries one", async () => {
      useInventory([makeRunImportedDevice()]);
      scanFindOneByMock.mockResolvedValue(
        makeCompletedRunScan({
          discoveredDevices: [
            makeNamedHost({ sysName: "core-sw-01", dnsHostname: undefined }),
          ],
        }),
      );

      await processScan();

      // No PTR record, so nothing to store as a DNS name.
      expect(renameUpdates()[0]!.data).toEqual({
        name: "core-sw-01",
        discoveredName: "core-sw-01",
        discoveredNameSource: DeviceNameSource.SystemName,
      });
    });

    it("logs how many devices it named, with the project attached", async () => {
      useInventory([makeRunImportedDevice()]);
      scanFindOneByMock.mockResolvedValue(makeCompletedRunScan());

      await processScan();

      expect(loggerInfoMock).toHaveBeenCalledWith(
        expect.stringContaining("named 1 device(s)"),
        { projectId: PROJECT_ID.toString() },
      );
    });
  });

  describe("when it must not run", () => {
    it("does not run for a scan that is still In Progress", async () => {
      useInventory([makeRunImportedDevice()]);
      scanFindOneByMock.mockResolvedValue(
        makeCompletedRunScan({
          status: "In Progress",
          completedAt: undefined,
        }),
      );

      await processScan();

      expect(renameLookupCalls()).toHaveLength(0);
      expect(deviceUpdateMock).not.toHaveBeenCalled();
    });

    it("does not run for a Failed scan, whatever its rows say", async () => {
      useInventory([makeRunImportedDevice()]);
      scanFindOneByMock.mockResolvedValue(
        makeCompletedRunScan({ status: "Failed" }),
      );

      await processScan();

      expect(renameLookupCalls()).toHaveLength(0);
      expect(deviceUpdateMock).not.toHaveBeenCalled();
    });

    it("does not run for a Completed result too old to auto-import, and still stamps it", async () => {
      const startedAt: Date = OneUptimeDate.getSomeHoursAgo(
        MAX_RESULT_AGE_IN_HOURS + 2,
      );
      useInventory([
        makeRunImportedDevice({
          createdAt: new Date(startedAt.getTime() + 60 * 1000),
        }),
      ]);
      scanFindOneByMock.mockResolvedValue(
        makeCompletedRunScan({
          startedAt: startedAt,
          completedAt: OneUptimeDate.getSomeHoursAgo(
            MAX_RESULT_AGE_IN_HOURS + 1,
          ),
        }),
      );

      const result: AutoImportRuleRunResult | null = await processScan();

      expect(result).toBeNull();
      expect(renameLookupCalls()).toHaveLength(0);
      expect(deviceUpdateMock).not.toHaveBeenCalled();
      expect(scanUpdateMock).toHaveBeenCalledTimes(1);
      expect(loggerWarnMock).toHaveBeenCalledWith(
        expect.stringContaining("stamping it processed without importing"),
        expect.anything(),
      );
    });

    it("does not run for a too-old result in a project with no import rules either", async () => {
      const startedAt: Date = OneUptimeDate.getSomeHoursAgo(
        MAX_RESULT_AGE_IN_HOURS + 2,
      );
      useInventory([
        makeRunImportedDevice({
          createdAt: new Date(startedAt.getTime() + 60 * 1000),
        }),
      ]);
      ruleFindByMock.mockResolvedValue([]);
      scanFindOneByMock.mockResolvedValue(
        makeCompletedRunScan({
          startedAt: startedAt,
          completedAt: OneUptimeDate.getSomeHoursAgo(
            MAX_RESULT_AGE_IN_HOURS + 1,
          ),
        }),
      );

      await processScan();

      expect(deviceUpdateMock).not.toHaveBeenCalled();
      expect(scanUpdateMock).toHaveBeenCalledTimes(1);
      // A rule-less project still retires old results without the warning.
      expect(loggerWarnMock).not.toHaveBeenCalled();
    });

    /*
     * A Completed result is processed again when saving an auto-import rule
     * re-arms recent scans. A device added AFTER the run finished — typed in
     * by hand as its address, or deleted and re-added — was never imported
     * from this run's partial snapshot, so the re-armed pass must leave it
     * alone.
     */
    it("does not rename a device created after the run completed, when the result is re-processed", async () => {
      useInventory([
        makeRunImportedDevice({
          createdAt: new Date(RECENT_COMPLETED_AT.getTime() + 60 * 1000),
        }),
      ]);
      scanFindOneByMock.mockResolvedValue(makeCompletedRunScan());

      await processScan();

      expect(deviceUpdateMock).not.toHaveBeenCalled();
    });

    it("does nothing, and reads no devices, when the scan has no completedAt", async () => {
      useInventory([makeRunImportedDevice()]);
      scanFindOneByMock.mockResolvedValue(
        makeCompletedRunScan({ completedAt: undefined }),
      );

      await processScan();

      expect(renameLookupCalls()).toHaveLength(0);
      expect(deviceUpdateMock).not.toHaveBeenCalled();
    });

    it("does nothing, and reads no devices, when the scan has no startedAt", async () => {
      useInventory([makeRunImportedDevice()]);
      scanFindOneByMock.mockResolvedValue(
        makeCompletedRunScan({ startedAt: undefined }),
      );

      await processScan();

      expect(renameLookupCalls()).toHaveLength(0);
      expect(deviceUpdateMock).not.toHaveBeenCalled();
    });

    it("does not run for a result already stamped processed", async () => {
      useInventory([makeRunImportedDevice()]);
      scanFindOneByMock.mockResolvedValue(
        makeCompletedRunScan({ autoImportProcessedAt: RECENT_COMPLETED_AT }),
      );

      await processScan();

      expect(deviceUpdateMock).not.toHaveBeenCalled();
    });

    it("does not rename a device created before the run started", async () => {
      useInventory([makeRunImportedDevice({ createdAt: BEFORE_RUN })]);
      scanFindOneByMock.mockResolvedValue(makeCompletedRunScan());

      await processScan();

      expect(deviceUpdateMock).not.toHaveBeenCalled();
      expect(deviceCountByMock).not.toHaveBeenCalled();
    });

    it("does not rename a device someone has already named", async () => {
      useInventory([makeRunImportedDevice({ name: "KDS till 1" })]);
      scanFindOneByMock.mockResolvedValue(makeCompletedRunScan());

      await processScan();

      expect(deviceUpdateMock).not.toHaveBeenCalled();
    });

    it("does not rename a device whose host still has no name in the final result", async () => {
      useInventory([makeRunImportedDevice()]);
      scanFindOneByMock.mockResolvedValue(
        makeCompletedRunScan({
          discoveredDevices: [makeNamedHost({ dnsHostname: undefined })],
        }),
      );

      await processScan();

      expect(renameLookupCalls()).toHaveLength(0);
      expect(deviceUpdateMock).not.toHaveBeenCalled();
    });

    it("never renames on a real Run Now", async () => {
      useInventory([makeRunImportedDevice()]);
      ruleFindOneByMock.mockResolvedValue(
        makeRule({ includePingOnlyHosts: true }),
      );
      ruleFindByMock.mockResolvedValue([]);
      mockRunNowScans([makeCompletedRunScan()]);

      await runRule(false);

      expect(renameLookupCalls()).toHaveLength(0);
      expect(deviceCountByMock).not.toHaveBeenCalled();
      expect(deviceUpdateMock).not.toHaveBeenCalled();
    });

    it("never renames on a dry run", async () => {
      useInventory([makeRunImportedDevice()]);
      ruleFindOneByMock.mockResolvedValue(
        makeRule({ includePingOnlyHosts: true }),
      );
      ruleFindByMock.mockResolvedValue([]);
      mockRunNowScans([makeCompletedRunScan()]);

      await runRule(true);

      expect(renameLookupCalls()).toHaveLength(0);
      expect(deviceCountByMock).not.toHaveBeenCalled();
      expect(deviceUpdateMock).not.toHaveBeenCalled();
    });
  });

  describe("name collisions", () => {
    it("falls back to the address-suffixed name when another device already has the name", async () => {
      useInventory([makeRunImportedDevice()], [PTR_NAME.toUpperCase()]);
      scanFindOneByMock.mockResolvedValue(makeCompletedRunScan());

      await processScan();

      expect(renameUpdates()[0]!.data).toEqual({
        name: `${PTR_NAME} (10.0.0.5)`,
        discoveredName: `${PTR_NAME} (10.0.0.5)`,
        discoveredNameSource: DeviceNameSource.DnsName,
        dnsName: PTR_NAME,
      });
    });

    it("skips the device when the fallback name is taken too, and still imports and stamps", async () => {
      useInventory(
        [makeRunImportedDevice()],
        [PTR_NAME, `${PTR_NAME} (10.0.0.5)`],
      );
      ruleFindByMock.mockResolvedValue([
        makeRule({ includePingOnlyHosts: true }),
      ]);
      scanFindOneByMock.mockResolvedValue(
        makeCompletedRunScan({
          discoveredDevices: [
            makeNamedHost(),
            makeNamedHost({
              ipAddress: "10.0.0.9",
              dnsHostname: "new.wbhq.com",
            }),
          ],
        }),
      );

      const result: AutoImportRuleRunResult | null = await processScan();

      expect(deviceCountByMock).toHaveBeenCalledTimes(2);
      expect(deviceUpdateMock).not.toHaveBeenCalled();
      expect(result).toMatchObject({ devicesCreated: 1 });
      expect(scanUpdateMock).toHaveBeenCalledTimes(1);
      expect(loggerInfoMock).toHaveBeenCalledWith(
        expect.stringContaining("1 kept their address"),
        { projectId: PROJECT_ID.toString() },
      );
    });

    it("gives the second of two devices wanting the same name in one pass the fallback name", async () => {
      // A wildcard reverse zone: two hosts, one PTR answer.
      const first: NetworkDevice = makeRunImportedDevice({
        hostname: "10.0.0.5",
        createdAt: DURING_RUN,
      });
      const second: NetworkDevice = makeRunImportedDevice({
        hostname: "10.0.0.6",
        createdAt: new Date(DURING_RUN.getTime() + 1000),
      });
      useInventory([second, first]);
      scanFindOneByMock.mockResolvedValue(
        makeCompletedRunScan({
          discoveredDevices: [
            makeNamedHost({ ipAddress: "10.0.0.6" }),
            makeNamedHost({ ipAddress: "10.0.0.5" }),
          ],
        }),
      );

      await processScan();

      expect(renameUpdates()).toEqual([
        {
          id: first.id!.toString(),
          data: {
            name: PTR_NAME,
            discoveredName: PTR_NAME,
            discoveredNameSource: DeviceNameSource.DnsName,
            dnsName: PTR_NAME,
          },
          props: { isRoot: true },
        },
        {
          id: second.id!.toString(),
          data: {
            name: `${PTR_NAME} (10.0.0.6)`,
            discoveredName: `${PTR_NAME} (10.0.0.6)`,
            discoveredNameSource: DeviceNameSource.DnsName,
            dnsName: PTR_NAME,
          },
          props: { isRoot: true },
        },
      ]);
    });

    it("skips the second of two devices at the same address when this pass already took both of its names", async () => {
      // Two devices at one address can only tell each other apart so far.
      const first: NetworkDevice = makeRunImportedDevice();
      const second: NetworkDevice = makeRunImportedDevice({
        createdAt: new Date(DURING_RUN.getTime() + 1000),
      });
      const third: NetworkDevice = makeRunImportedDevice({
        createdAt: new Date(DURING_RUN.getTime() + 2000),
      });
      useInventory([first, second, third]);
      scanFindOneByMock.mockResolvedValue(makeCompletedRunScan());

      await processScan();

      expect(renameUpdates()).toEqual([
        {
          id: first.id!.toString(),
          data: {
            name: PTR_NAME,
            discoveredName: PTR_NAME,
            discoveredNameSource: DeviceNameSource.DnsName,
            dnsName: PTR_NAME,
          },
          props: { isRoot: true },
        },
        {
          id: second.id!.toString(),
          data: {
            name: `${PTR_NAME} (10.0.0.5)`,
            discoveredName: `${PTR_NAME} (10.0.0.5)`,
            discoveredNameSource: DeviceNameSource.DnsName,
            dnsName: PTR_NAME,
          },
          props: { isRoot: true },
        },
      ]);
    });
  });

  describe("dnsName", () => {
    it("is written when the device has none", async () => {
      useInventory([makeRunImportedDevice()]);
      scanFindOneByMock.mockResolvedValue(makeCompletedRunScan());

      await processScan();

      expect(renameUpdates()[0]!.data["dnsName"]).toBe(PTR_NAME);
    });

    it("is left alone on a device that already has one, while the name is still fixed", async () => {
      useInventory([
        makeRunImportedDevice({ dnsName: "kds01.old-zone.wbhq.com" }),
      ]);
      scanFindOneByMock.mockResolvedValue(makeCompletedRunScan());

      await processScan();

      expect(renameUpdates()[0]!.data).toEqual({
        name: PTR_NAME,
        discoveredName: PTR_NAME,
        discoveredNameSource: DeviceNameSource.DnsName,
      });
    });
  });

  describe("failures", () => {
    it("logs a failed rename and carries on with the other devices, the import and the stamp", async () => {
      const failing: NetworkDevice = makeRunImportedDevice({
        hostname: "10.0.0.5",
      });
      const fine: NetworkDevice = makeRunImportedDevice({
        hostname: "10.0.0.6",
        createdAt: new Date(DURING_RUN.getTime() + 1000),
      });
      useInventory([failing, fine]);
      deviceUpdateMock.mockImplementation(
        (args: { id: ObjectID }): Promise<number> => {
          if (args.id.toString() === failing.id!.toString()) {
            return Promise.reject(new Error("deadlock detected"));
          }
          return Promise.resolve(1);
        },
      );
      ruleFindByMock.mockResolvedValue([
        makeRule({ includePingOnlyHosts: true }),
      ]);
      scanFindOneByMock.mockResolvedValue(
        makeCompletedRunScan({
          discoveredDevices: [
            makeNamedHost({ ipAddress: "10.0.0.5", dnsHostname: "a.wbhq.com" }),
            makeNamedHost({ ipAddress: "10.0.0.6", dnsHostname: "b.wbhq.com" }),
            makeNamedHost({ ipAddress: "10.0.0.9", dnsHostname: "c.wbhq.com" }),
          ],
        }),
      );

      const result: AutoImportRuleRunResult | null = await processScan();

      expect(deviceUpdateMock).toHaveBeenCalledTimes(2);
      expect(renameUpdates()[1]).toMatchObject({
        id: fine.id!.toString(),
        data: { name: "b.wbhq.com" },
      });
      expect(loggerErrorMock).toHaveBeenCalledWith(
        expect.stringContaining(
          `could not rename Network Device ${failing.id!.toString()}`,
        ),
        { projectId: PROJECT_ID.toString() },
      );
      expect(result).toMatchObject({ devicesCreated: 1 });
      expect(createdDevice(0).hostname).toBe("10.0.0.9");
      expect(scanUpdateMock).toHaveBeenCalledTimes(1);
      expect(
        scanUpdateMock.mock.calls[0]![0].data.autoImportProcessedAt,
      ).toBeInstanceOf(Date);
    });

    it("does not hand a failed rename's name out as taken", async () => {
      // Same PTR answer for both: the first write fails, so the second may have it.
      const failing: NetworkDevice = makeRunImportedDevice({
        hostname: "10.0.0.5",
      });
      const fine: NetworkDevice = makeRunImportedDevice({
        hostname: "10.0.0.6",
        createdAt: new Date(DURING_RUN.getTime() + 1000),
      });
      useInventory([failing, fine]);
      deviceUpdateMock.mockRejectedValueOnce(new Error("deadlock detected"));
      scanFindOneByMock.mockResolvedValue(
        makeCompletedRunScan({
          discoveredDevices: [
            makeNamedHost({ ipAddress: "10.0.0.5" }),
            makeNamedHost({ ipAddress: "10.0.0.6" }),
          ],
        }),
      );

      await processScan();

      expect(renameUpdates()[1]).toMatchObject({
        id: fine.id!.toString(),
        data: { name: PTR_NAME },
      });
    });

    it("logs a failed name check for one device and carries on with the next", async () => {
      const first: NetworkDevice = makeRunImportedDevice({
        hostname: "10.0.0.5",
      });
      const second: NetworkDevice = makeRunImportedDevice({
        hostname: "10.0.0.6",
        createdAt: new Date(DURING_RUN.getTime() + 1000),
      });
      useInventory([first, second]);
      deviceCountByMock.mockRejectedValueOnce(new Error("connection reset"));
      scanFindOneByMock.mockResolvedValue(
        makeCompletedRunScan({
          discoveredDevices: [
            makeNamedHost({ ipAddress: "10.0.0.5", dnsHostname: "a.wbhq.com" }),
            makeNamedHost({ ipAddress: "10.0.0.6", dnsHostname: "b.wbhq.com" }),
          ],
        }),
      );

      await processScan();

      expect(renameUpdates()).toHaveLength(1);
      expect(renameUpdates()[0]!.id).toBe(second.id!.toString());
      expect(loggerErrorMock).toHaveBeenCalledWith(
        expect.stringContaining("connection reset"),
        { projectId: PROJECT_ID.toString() },
      );
    });

    it("logs and swallows a failure of the whole step, and the import and stamp still happen", async () => {
      useInventory([]);
      // The rename lookup is the only device findBy this pass makes.
      deviceFindByMock.mockRejectedValue(new Error("statement timeout"));
      ruleFindByMock.mockResolvedValue([
        makeRule({ includePingOnlyHosts: true }),
      ]);
      scanFindOneByMock.mockResolvedValue(makeCompletedRunScan());

      const result: AutoImportRuleRunResult | null = await processScan();

      expect(loggerErrorMock).toHaveBeenCalledWith(
        expect.stringContaining("statement timeout"),
        { projectId: PROJECT_ID.toString() },
      );
      expect(result).toMatchObject({ devicesCreated: 1 });
      expect(scanUpdateMock).toHaveBeenCalledTimes(1);
    });
  });

  describe("bounds", () => {
    function makeManyRunImportedDevices(count: number): {
      hosts: Array<DiscoveredNetworkDevice>;
      devices: Array<NetworkDevice>;
    } {
      const hosts: Array<DiscoveredNetworkDevice> = [];
      const devices: Array<NetworkDevice> = [];

      for (let i: number = 0; i < count; i++) {
        const address: string = `10.1.${Math.floor(i / 256)}.${i % 256}`;
        hosts.push(
          makeNamedHost({
            ipAddress: address,
            dnsHostname: `host-${i}.wbhq.com`,
          }),
        );
        devices.push(
          makeRunImportedDevice({
            hostname: address,
            createdAt: new Date(DURING_RUN.getTime() + i),
          }),
        );
      }

      return { hosts, devices };
    }

    it("stops at the per-pass rename cap and says how many devices were left", async () => {
      const many: {
        hosts: Array<DiscoveredNetworkDevice>;
        devices: Array<NetworkDevice>;
      } = makeManyRunImportedDevices(MAX_DEVICE_RENAMES_PER_SCAN_PASS + 3);
      useInventory(many.devices);
      ruleFindByMock.mockResolvedValue([]);
      scanFindOneByMock.mockResolvedValue(
        makeCompletedRunScan({ discoveredDevices: many.hosts }),
      );

      await processScan();

      expect(deviceUpdateMock).toHaveBeenCalledTimes(
        MAX_DEVICE_RENAMES_PER_SCAN_PASS,
      );
      // Oldest first, so the cap leaves the newest imports over.
      expect(renameUpdates()[0]!.data["name"]).toBe("host-0.wbhq.com");
      expect(loggerWarnMock).toHaveBeenCalledWith(
        expect.stringContaining(
          `cap of ${MAX_DEVICE_RENAMES_PER_SCAN_PASS} device renames`,
        ),
        { projectId: PROJECT_ID.toString() },
      );
      expect(loggerWarnMock).toHaveBeenCalledWith(
        expect.stringContaining("3 device(s)"),
        expect.anything(),
      );
      // The result is still retired.
      expect(scanUpdateMock).toHaveBeenCalledTimes(1);
    }, 60000);

    it("looks devices up in bounded chunks of addresses", async () => {
      const many: {
        hosts: Array<DiscoveredNetworkDevice>;
        devices: Array<NetworkDevice>;
      } = makeManyRunImportedDevices(RUN_IMPORTED_DEVICE_LOOKUP_CHUNK_SIZE + 1);
      useInventory(many.devices);
      ruleFindByMock.mockResolvedValue([]);
      scanFindOneByMock.mockResolvedValue(
        makeCompletedRunScan({ discoveredDevices: many.hosts }),
      );

      await processScan();

      const lookups: Array<any> = renameLookupCalls();

      expect(
        lookups.map((args: any): number => {
          return statusesMatchedBy(args.query.hostname).length;
        }),
      ).toEqual([RUN_IMPORTED_DEVICE_LOOKUP_CHUNK_SIZE, 1]);
      expect(deviceUpdateMock).toHaveBeenCalledTimes(
        RUN_IMPORTED_DEVICE_LOOKUP_CHUNK_SIZE + 1,
      );
      expect(loggerWarnMock).not.toHaveBeenCalled();
    });
  });

  /*
   * OneUptime issue #4518: a device a discovery import named records where
   * its name came from, and a later Completed result that finds a better
   * name for it — its own name instead of its DNS name, any name instead of
   * its address — renames it, on any scan, not only the run that imported it.
   * A device a person renamed never matches. The per-device rules are pinned
   * in Tests/Utils/NetworkDiscovery/DiscoveredNameUpgrade.test.ts; these pin
   * the wiring: the read, the write, and the collision check.
   */
  describe("improving a name discovery gave a device (issue #4518)", () => {
    const NETBIOS_NAME: string = "KDS01-WIN";

    // A device an earlier scan imported under its DNS name, long before this run.
    function makeDnsNamedDevice(
      overrides: Record<string, unknown> = {},
    ): NetworkDevice {
      return makeRunImportedDevice({
        name: PTR_NAME,
        dnsName: PTR_NAME,
        discoveredName: PTR_NAME,
        discoveredNameSource: DeviceNameSource.DnsName,
        createdAt: BEFORE_RUN,
        ...overrides,
      });
    }

    // The engine's upgrade lookups, told apart by the source filter.
    function upgradeLookupCalls(): Array<any> {
      return deviceFindByMock.mock.calls
        .map((call: Array<any>): any => {
          return call[0];
        })
        .filter((args: any): boolean => {
          return Boolean(args?.query?.discoveredNameSource);
        });
    }

    it("renames a device named by DNS to the NetBIOS name a later scan found, and records the new source", async () => {
      const device: NetworkDevice = makeDnsNamedDevice();
      useInventory([device]);
      scanFindOneByMock.mockResolvedValue(
        makeCompletedRunScan({
          discoveredDevices: [makeNamedHost({ netbiosName: NETBIOS_NAME })],
        }),
      );

      await processScan();

      expect(renameUpdates()).toEqual([
        {
          id: device.id!.toString(),
          // The device already has its DNS name, so it is not rewritten.
          data: {
            name: NETBIOS_NAME,
            discoveredName: NETBIOS_NAME,
            discoveredNameSource: DeviceNameSource.NetbiosName,
          },
          props: { isRoot: true },
        },
      ]);
    });

    it("renames a long-standing device named by its address once a scan names it, unlike one that records no source", async () => {
      const recorded: NetworkDevice = makeRunImportedDevice({
        discoveredName: "10.0.0.5",
        discoveredNameSource: DeviceNameSource.Address,
        createdAt: BEFORE_RUN,
      });
      const legacy: NetworkDevice = makeRunImportedDevice({
        hostname: "10.0.0.6",
        createdAt: BEFORE_RUN,
      });
      useInventory([recorded, legacy]);
      scanFindOneByMock.mockResolvedValue(
        makeCompletedRunScan({
          discoveredDevices: [
            makeNamedHost(),
            makeNamedHost({
              ipAddress: "10.0.0.6",
              dnsHostname: "kds02.wbhq.com",
            }),
          ],
        }),
      );

      await processScan();

      expect(renameUpdates()).toEqual([
        {
          id: recorded.id!.toString(),
          data: {
            name: PTR_NAME,
            discoveredName: PTR_NAME,
            discoveredNameSource: DeviceNameSource.DnsName,
            dnsName: PTR_NAME,
          },
          props: { isRoot: true },
        },
      ]);
    });

    it("never renames a device after the machine that took its address over, nor on a result with no PTR name for it", async () => {
      useInventory([
        // Its DHCP lease went to a laptop, which DNS now names.
        makeDnsNamedDevice(),
        // Its reverse-DNS lookup timed out on this run.
        makeDnsNamedDevice({ hostname: "10.0.0.6" }),
      ]);
      scanFindOneByMock.mockResolvedValue(
        makeCompletedRunScan({
          discoveredDevices: [
            makeNamedHost({
              dnsHostname: "laptop-xyz.wbhq.com",
              netbiosName: "LAPTOP-XYZ",
            }),
            makeNamedHost({
              ipAddress: "10.0.0.6",
              dnsHostname: undefined,
              netbiosName: NETBIOS_NAME,
            }),
          ],
        }),
      );

      await processScan();

      // Both were looked up: the result names both addresses better...
      expect(statusesMatchedBy(upgradeLookupCalls()[0].query.hostname)).toEqual(
        ["10.0.0.5", "10.0.0.6"],
      );
      // ...but neither result row still reports the DNS name the device has.
      expect(deviceUpdateMock).not.toHaveBeenCalled();
    });

    it("looks both kinds of device up in one pass, and renames each by its own planner", async () => {
      const upgraded: NetworkDevice = makeDnsNamedDevice();
      // Imported mid-run by an older engine: no source recorded.
      const runImported: NetworkDevice = makeRunImportedDevice({
        hostname: "10.0.0.6",
      });
      useInventory([upgraded, runImported]);
      scanFindOneByMock.mockResolvedValue(
        makeCompletedRunScan({
          discoveredDevices: [
            makeNamedHost({ netbiosName: NETBIOS_NAME }),
            makeNamedHost({
              ipAddress: "10.0.0.6",
              dnsHostname: "kds02.wbhq.com",
            }),
          ],
        }),
      );

      await processScan();

      expect(upgradeLookupCalls()).toHaveLength(1);
      expect(renameLookupCalls()).toHaveLength(1);
      expect(renameUpdates()).toEqual([
        {
          id: upgraded.id!.toString(),
          data: {
            name: NETBIOS_NAME,
            discoveredName: NETBIOS_NAME,
            discoveredNameSource: DeviceNameSource.NetbiosName,
          },
          props: { isRoot: true },
        },
        {
          id: runImported.id!.toString(),
          data: {
            name: "kds02.wbhq.com",
            discoveredName: "kds02.wbhq.com",
            discoveredNameSource: DeviceNameSource.DnsName,
            dnsName: "kds02.wbhq.com",
          },
          props: { isRoot: true },
        },
      ]);
    });

    it("never renames a device a person renamed", async () => {
      useInventory([makeDnsNamedDevice({ name: "Kitchen display 1" })]);
      scanFindOneByMock.mockResolvedValue(
        makeCompletedRunScan({
          discoveredDevices: [makeNamedHost({ netbiosName: NETBIOS_NAME })],
        }),
      );

      await processScan();

      expect(deviceUpdateMock).not.toHaveBeenCalled();
    });

    it("never trades a name for one from the same or a worse source", async () => {
      useInventory([
        makeDnsNamedDevice({
          name: NETBIOS_NAME,
          discoveredName: NETBIOS_NAME,
          discoveredNameSource: DeviceNameSource.NetbiosName,
        }),
        makeDnsNamedDevice({ hostname: "10.0.0.6" }),
      ]);
      scanFindOneByMock.mockResolvedValue(
        makeCompletedRunScan({
          discoveredDevices: [
            // This run got no NetBIOS reply: DNS only.
            makeNamedHost(),
            // A changed PTR record is the same source: no rename either.
            makeNamedHost({
              ipAddress: "10.0.0.6",
              dnsHostname: "kds01-new.wbhq.com",
            }),
          ],
        }),
      );

      await processScan();

      expect(deviceUpdateMock).not.toHaveBeenCalled();
    });

    it("asks only for this project's devices at the addresses the result names, recorded as named from a source it can beat", async () => {
      useInventory([makeDnsNamedDevice()]);
      scanFindOneByMock.mockResolvedValue(
        makeCompletedRunScan({
          discoveredDevices: [
            makeNamedHost({ netbiosName: NETBIOS_NAME }),
            // Named by nothing but its address: nothing to improve it to.
            makeNamedHost({ ipAddress: "10.0.0.9", dnsHostname: undefined }),
          ],
        }),
      );

      await processScan();

      const lookups: Array<any> = upgradeLookupCalls();

      expect(lookups).toHaveLength(1);
      expect(lookups[0].query.projectId).toBe(PROJECT_ID);
      expect(statusesMatchedBy(lookups[0].query.hostname)).toEqual([
        "10.0.0.5",
      ]);
      // Never an SNMP-named device: nothing beats its name.
      expect(statusesMatchedBy(lookups[0].query.discoveredNameSource)).toEqual([
        DeviceNameSource.NetbiosName,
        DeviceNameSource.DnsName,
        DeviceNameSource.Address,
      ]);
      expect(lookups[0].select).toEqual({
        _id: true,
        projectId: true,
        name: true,
        hostname: true,
        dnsName: true,
        discoveredName: true,
        discoveredNameSource: true,
        // A device a naming rule named is left to the rules (issue #6619).
        ruleAssignedName: true,
        createdAt: true,
      });
      expect(lookups[0].props).toEqual({ isRoot: true });
    });

    it("leaves the device itself out of the name check, so a rename that only changes the case goes through", async () => {
      const device: NetworkDevice = makeDnsNamedDevice({
        name: "kds01",
        discoveredName: "kds01",
      });
      useInventory([device]);
      deviceCountByMock.mockImplementation(
        (args: {
          query: { name: unknown; _id?: unknown };
        }): Promise<PositiveNumber> => {
          const wanted: string = sameTextValue(args.query.name);
          const excluded: string | undefined = args.query._id
            ? sameTextValue(args.query._id)
            : undefined;

          const holders: number = [device]
            .filter((holder: NetworkDevice): boolean => {
              return holder.id!.toString() !== excluded;
            })
            .filter((holder: NetworkDevice): boolean => {
              return (holder.name || "").toLowerCase() === wanted;
            }).length;

          return Promise.resolve(new PositiveNumber(holders));
        },
      );
      scanFindOneByMock.mockResolvedValue(
        makeCompletedRunScan({
          useShortDeviceNames: true,
          discoveredDevices: [makeNamedHost({ netbiosName: "KDS01" })],
        }),
      );

      await processScan();

      expect(renameUpdates()[0]!.data).toEqual({
        name: "KDS01",
        discoveredName: "KDS01",
        discoveredNameSource: DeviceNameSource.NetbiosName,
      });

      const countArgs: any = deviceCountByMock.mock.calls[0]![0];
      expect(sameTextValue(countArgs.query._id)).toBe(device.id!.toString());
    });

    it("falls back to the address-qualified name when another device holds the better name", async () => {
      useInventory([makeDnsNamedDevice()], [NETBIOS_NAME.toLowerCase()]);
      scanFindOneByMock.mockResolvedValue(
        makeCompletedRunScan({
          discoveredDevices: [makeNamedHost({ netbiosName: NETBIOS_NAME })],
        }),
      );

      await processScan();

      expect(renameUpdates()[0]!.data).toEqual({
        name: `${NETBIOS_NAME} (10.0.0.5)`,
        discoveredName: `${NETBIOS_NAME} (10.0.0.5)`,
        discoveredNameSource: DeviceNameSource.NetbiosName,
      });
    });

    it("plans a device that records a source once, even when it was created during this run", async () => {
      const device: NetworkDevice = makeRunImportedDevice({
        discoveredName: "10.0.0.5",
        discoveredNameSource: DeviceNameSource.Address,
        createdAt: DURING_RUN,
      });
      useInventory([device]);
      scanFindOneByMock.mockResolvedValue(makeCompletedRunScan());

      await processScan();

      expect(renameUpdates()).toHaveLength(1);
      expect(renameUpdates()[0]!.data["discoveredNameSource"]).toBe(
        DeviceNameSource.DnsName,
      );
    });

    it("improves names on a result whose scan has no startedAt, which the run-imported renames need", async () => {
      useInventory([makeDnsNamedDevice()]);
      scanFindOneByMock.mockResolvedValue(
        makeCompletedRunScan({
          startedAt: undefined,
          discoveredDevices: [makeNamedHost({ netbiosName: NETBIOS_NAME })],
        }),
      );

      await processScan();

      expect(renameUpdates()).toHaveLength(1);
      expect(renameUpdates()[0]!.data["name"]).toBe(NETBIOS_NAME);
    });

    it("does nothing for a scan that is still sweeping", async () => {
      useInventory([makeDnsNamedDevice()]);
      scanFindOneByMock.mockResolvedValue(
        makeCompletedRunScan({
          status: "In Progress",
          discoveredDevices: [makeNamedHost({ netbiosName: NETBIOS_NAME })],
        }),
      );

      await processScan();

      expect(upgradeLookupCalls()).toHaveLength(0);
      expect(deviceUpdateMock).not.toHaveBeenCalled();
    });
  });
});

/*
 * "Check every" on an auto import rule (issue #4811): how often the devices
 * it imports are polled. The first matching rule that says decides, in the
 * same order the OID template is chosen; a rule that says nothing leaves the
 * device's own default (5 minutes), as every auto-imported device had
 * before the rule could say.
 */
describe("how often an auto-imported device is polled", () => {
  const SECOND_RULE_ID: ObjectID = new ObjectID(
    "88888888-8888-4888-8888-888888888888",
  );

  it("is the matching rule's interval", async () => {
    ruleFindByMock.mockResolvedValue([
      makeRule({ pollingIntervalInMinutes: 1 }),
    ]);
    scanFindOneByMock.mockResolvedValue(
      makeScan({ discoveredDevices: [makeHost()] }),
    );

    await processScan();

    expect(createMock).toHaveBeenCalledTimes(1);
    expect(createdDevice(0).pollingIntervalInMinutes).toBe(1);
  });

  it("is read with the rules", async () => {
    scanFindOneByMock.mockResolvedValue(
      makeScan({ discoveredDevices: [makeHost()] }),
    );

    await processScan();

    expect(
      ruleFindByMock.mock.calls[0]![0].select.pollingIntervalInMinutes,
    ).toBe(true);
  });

  it("is the device's default when the rule says nothing", async () => {
    scanFindOneByMock.mockResolvedValue(
      makeScan({ discoveredDevices: [makeHost()] }),
    );

    await processScan();

    expect(createdDevice(0).pollingIntervalInMinutes).toBeUndefined();
  });

  it("is the first matching rule's that says, whatever the later ones say", async () => {
    ruleFindByMock.mockResolvedValue([
      makeRule(),
      makeRule({
        id: SECOND_RULE_ID,
        _id: SECOND_RULE_ID.toString(),
        pollingIntervalInMinutes: 10,
      }),
      makeRule({
        id: ObjectID.generate(),
        pollingIntervalInMinutes: 60,
      }),
    ]);
    scanFindOneByMock.mockResolvedValue(
      makeScan({ discoveredDevices: [makeHost()] }),
    );

    await processScan();

    expect(createdDevice(0).pollingIntervalInMinutes).toBe(10);
  });

  it("ignores a stored value the rule form could never have written", async () => {
    ruleFindByMock.mockResolvedValue([
      makeRule({ pollingIntervalInMinutes: 7 }),
    ]);
    scanFindOneByMock.mockResolvedValue(
      makeScan({ discoveredDevices: [makeHost()] }),
    );

    await processScan();

    expect(createMock).toHaveBeenCalledTimes(1);
    expect(createdDevice(0).pollingIntervalInMinutes).toBeUndefined();
  });

  it("applies to a ping-only host the rule imports: its ping is its poll", async () => {
    ruleFindByMock.mockResolvedValue([
      makeRule({ includePingOnlyHosts: true, pollingIntervalInMinutes: 2 }),
    ]);
    scanFindOneByMock.mockResolvedValue(
      makeScan({
        discoveredDevices: [
          makeHost({ snmpReachable: false, sysName: undefined }),
        ],
      }),
    );

    await processScan();

    expect(createMock).toHaveBeenCalledTimes(1);
    expect(createdDevice(0).isPollingEnabled).toBe(true);
    expect(createdDevice(0).pollingIntervalInMinutes).toBe(2);
  });

  it("is the run rule's on Run Now, and the rule is read with it", async () => {
    ruleFindOneByMock.mockResolvedValue(
      makeRule({ pollingIntervalInMinutes: 30 }),
    );
    ruleFindByMock.mockResolvedValue([]);
    mockRunNowScans([makeScan({ discoveredDevices: [makeHost()] })]);

    await runRule(false);

    expect(
      ruleFindOneByMock.mock.calls[0]![0].select.pollingIntervalInMinutes,
    ).toBe(true);
    expect(createMock).toHaveBeenCalledTimes(1);
    expect(createdDevice(0).pollingIntervalInMinutes).toBe(30);
  });
});

/*
 * WHO THE DEVICES AND MONITORS AN IMPORT CREATES ARE BY (issue #6323).
 *
 * Both paths create as root: who may run a rule is asked at its route. Run
 * Now names who ran it, and every device and monitor it creates is written
 * on their behalf (RuleRunWriteProps) - root still, with their identity
 * and none of their permissions - so the audit log records them as theirs,
 * kept whether or not the project stores system events. What the automatic
 * sweep imports names nobody, and stays OneUptime's own.
 */
describe("who an import's devices and monitors are by (issue #6323)", () => {
  const RUNNER_ID: ObjectID = new ObjectID(
    "12121212-1212-4212-8212-121212121212",
  );
  const KEY_ID: ObjectID = new ObjectID("34343434-3434-4434-8434-343434343434");
  const GRANT_ID: ObjectID = new ObjectID(
    "56565656-5656-4656-8656-565656565656",
  );

  // A person who ran the rule from the dashboard, as the route has them.
  const RUNNER: DatabaseCommonInteractionProps = {
    tenantId: PROJECT_ID,
    userId: RUNNER_ID,
    userType: UserType.User,
    userTenantAccessPermission: {
      [PROJECT_ID.toString()]: {
        _type: "UserTenantAccessPermission",
        projectId: PROJECT_ID,
        permissions: [{ permission: Permission.ProjectOwner } as never],
      } as never,
    },
    currentPlan: PlanType.Enterprise,
    isMultiTenantRequest: false,
  };

  // What each device they import is written with: who they are, as root.
  const ON_THEIR_BEHALF: DatabaseCommonInteractionProps = {
    isRoot: true,
    userId: RUNNER_ID,
    userType: UserType.User,
  };

  // And each monitor, which MonitorService creates only in a project.
  const IN_THE_PROJECT_ON_THEIR_BEHALF: DatabaseCommonInteractionProps = {
    ...ON_THEIR_BEHALF,
    tenantId: PROJECT_ID,
  };

  function runRuleAs(
    props: DatabaseCommonInteractionProps | undefined,
    isDryRun: boolean = false,
  ): Promise<AutoImportRuleRunResult> {
    return NetworkDeviceAutoImportRuleEngineService.applyRuleToCompletedScans({
      ruleId: RULE_ID,
      projectId: PROJECT_ID,
      isDryRun: isDryRun,
      props: props,
    });
  }

  function deviceCreateProps(): Array<unknown> {
    return createMock.mock.calls.map((call: Array<any>): unknown => {
      return call[0].props;
    });
  }

  function monitorCreateProps(): Array<unknown> {
    return monitorCreateMock.mock.calls.map((call: Array<any>): unknown => {
      return call[0].props;
    });
  }

  // A run rule importing two hosts, with a monitor template when asked.
  function twoHostsToImport(withTemplate: boolean): void {
    ruleFindOneByMock.mockResolvedValue(
      makeRule(withTemplate ? { monitorTemplateId: TEMPLATE_ID } : {}),
    );
    ruleFindByMock.mockResolvedValue([]);
    monitorTemplateFindByMock.mockResolvedValue(
      withTemplate ? [makeTemplate()] : [],
    );
    mockRunNowScans([
      makeScan({
        discoveredDevices: [
          makeHost(),
          makeHost({ ipAddress: "10.0.0.6", sysName: "core-switch-02" }),
        ],
      }),
    ]);
  }

  describe("Run Now", () => {
    it("creates each device on the behalf of whoever ran it, carrying nothing they may do", async () => {
      twoHostsToImport(false);

      const result: AutoImportRuleRunResult = await runRuleAs(RUNNER);

      expect(result.devicesCreated).toBe(2);
      expect(deviceCreateProps()).toEqual([ON_THEIR_BEHALF, ON_THEIR_BEHALF]);

      for (const props of deviceCreateProps()) {
        const written: DatabaseCommonInteractionProps =
          props as DatabaseCommonInteractionProps;
        // No project on the write: DatabaseService keeps the person it names.
        expect(written.tenantId).toBeUndefined();
        expect(written.userTenantAccessPermission).toBeUndefined();
        expect(written.currentPlan).toBeUndefined();
      }
    });

    it("creates each monitor from the rule's template in the rule's project, on their behalf", async () => {
      twoHostsToImport(true);

      const result: AutoImportRuleRunResult = await runRuleAs(RUNNER);

      expect(result).toMatchObject({ devicesCreated: 2, monitorsCreated: 2 });
      expect(deviceCreateProps()).toEqual([ON_THEIR_BEHALF, ON_THEIR_BEHALF]);
      expect(monitorCreateProps()).toEqual([
        IN_THE_PROJECT_ON_THEIR_BEHALF,
        IN_THE_PROJECT_ON_THEIR_BEHALF,
      ]);
    });

    it("creates a monitor for a device that is already there on their behalf too", async () => {
      ruleFindOneByMock.mockResolvedValue(
        makeRule({ monitorTemplateId: TEMPLATE_ID }),
      );
      ruleFindByMock.mockResolvedValue([]);
      monitorTemplateFindByMock.mockResolvedValue([makeTemplate()]);
      deviceFindByMock.mockResolvedValue([makeExistingDevice()]);
      mockRunNowScans([makeScan({ discoveredDevices: [makeHost()] })]);

      const result: AutoImportRuleRunResult = await runRuleAs(RUNNER);

      expect(result).toMatchObject({
        devicesCreated: 0,
        hostsSkippedAlreadyRegistered: 1,
        monitorsCreated: 1,
      });
      expect(createMock).not.toHaveBeenCalled();
      expect(monitorCreateProps()).toEqual([IN_THE_PROJECT_ON_THEIR_BEHALF]);
    });

    it("retries a name that is taken under the fallback name, on their behalf", async () => {
      ruleFindOneByMock.mockResolvedValue(makeRule());
      ruleFindByMock.mockResolvedValue([]);
      mockRunNowScans([makeScan({ discoveredDevices: [makeHost()] })]);
      createMock.mockRejectedValueOnce(
        new BadDataException("A device with this name already exists."),
      );

      const result: AutoImportRuleRunResult = await runRuleAs(RUNNER);

      expect(result.devicesCreated).toBe(1);
      expect(createMock).toHaveBeenCalledTimes(2);
      expect(createdDevice(1).name).not.toBe(createdDevice(0).name);
      expect(deviceCreateProps()).toEqual([ON_THEIR_BEHALF, ON_THEIR_BEHALF]);
    });

    it("an API key that runs the rule is credited as the key", async () => {
      twoHostsToImport(true);

      await runRuleAs({
        tenantId: PROJECT_ID,
        userType: UserType.API,
        apiKeyId: KEY_ID,
        apiKeyName: "Terraform",
        userTenantAccessPermission: {},
      });

      const asTheKey: DatabaseCommonInteractionProps = {
        isRoot: true,
        userType: UserType.API,
        apiKeyId: KEY_ID,
        apiKeyName: "Terraform",
      };

      expect(deviceCreateProps()).toEqual([asTheKey, asTheKey]);
      expect(monitorCreateProps()).toEqual([
        { ...asTheKey, tenantId: PROJECT_ID },
        { ...asTheKey, tenantId: PROJECT_ID },
      ]);
    });

    it("a dry run by whoever ran it still writes nothing", async () => {
      twoHostsToImport(true);

      const result: AutoImportRuleRunResult = await runRuleAs(RUNNER, true);

      expect(result).toMatchObject({
        isDryRun: true,
        hostsMatched: 2,
        devicesCreated: 0,
        monitorsCreated: 0,
        monitorsWouldCreate: 2,
      });
      expect(createMock).not.toHaveBeenCalled();
      expect(monitorCreateMock).not.toHaveBeenCalled();
      expect(scanUpdateMock).not.toHaveBeenCalled();
      expect(semaphoreLockMock).not.toHaveBeenCalled();
    });

    it("reads as root, as before: who ran it is on the writes only", async () => {
      twoHostsToImport(true);

      await runRuleAs(RUNNER);

      expect(ruleFindOneByMock.mock.calls[0]![0].props).toEqual({
        isRoot: true,
      });
      expect(scanFindByMock.mock.calls[0]![0].props).toEqual({
        isRoot: true,
      });
      expect(scanFindOneByMock.mock.calls[0]![0].props).toEqual({
        isRoot: true,
        ignoreHooks: true,
      });
      expect(monitorTemplateFindByMock.mock.calls[0]![0].props).toEqual({
        isRoot: true,
      });
    });

    it("a person's run writes nothing to the scan, so nothing there carries anyone", async () => {
      twoHostsToImport(false);

      await runRuleAs(RUNNER);

      expect(deviceCreateProps()).toHaveLength(2);
      expect(scanUpdateMock).not.toHaveBeenCalled();
    });

    it("a run that names nobody is OneUptime's own", async () => {
      twoHostsToImport(true);

      await runRule(false);

      expect(deviceCreateProps()).toEqual([{ isRoot: true }, { isRoot: true }]);
      expect(monitorCreateProps()).toEqual([
        { isRoot: true, tenantId: PROJECT_ID },
        { isRoot: true, tenantId: PROJECT_ID },
      ]);
    });
  });

  describe("the automatic sweep", () => {
    it("imports as OneUptime's own: by nobody, a system event", async () => {
      ruleFindByMock.mockResolvedValue([
        makeRule({ monitorTemplateId: TEMPLATE_ID }),
      ]);
      monitorTemplateFindByMock.mockResolvedValue([makeTemplate()]);
      scanFindOneByMock.mockResolvedValue(
        makeScan({
          discoveredDevices: [
            makeHost(),
            makeHost({ ipAddress: "10.0.0.6", sysName: "core-switch-02" }),
          ],
        }),
      );

      const result: AutoImportRuleRunResult | null = await processScan();

      expect(result).toMatchObject({ devicesCreated: 2, monitorsCreated: 2 });
      expect(deviceCreateProps()).toEqual([{ isRoot: true }, { isRoot: true }]);
      expect(monitorCreateProps()).toEqual([
        { isRoot: true, tenantId: PROJECT_ID },
        { isRoot: true, tenantId: PROJECT_ID },
      ]);
    });

    it("stays OneUptime's own after someone has run the rule by hand", async () => {
      // Someone's Run Now first...
      twoHostsToImport(false);
      await runRuleAs(RUNNER);
      expect(deviceCreateProps()).toEqual([ON_THEIR_BEHALF, ON_THEIR_BEHALF]);

      // ...then the sweep, over a new result: nothing of theirs carries over.
      createMock.mockClear();
      ruleFindByMock.mockResolvedValue([makeRule()]);
      deviceFindByMock.mockResolvedValue([]);
      scanFindOneByMock.mockReset();
      scanFindOneByMock.mockResolvedValue(
        makeScan({
          discoveredDevices: [
            makeHost({ ipAddress: "10.0.0.7", sysName: "edge-01" }),
          ],
        }),
      );

      await processScan();

      expect(deviceCreateProps()).toEqual([{ isRoot: true }]);
    });
  });

  /*
   * Whoever runs the rule - a person, an API key, a member through an MCP
   * client or Ask AI, a master admin - and whatever else their request
   * carries, every device the run creates carries exactly who that is, as
   * root, and every monitor the same in the rule's project. Never their
   * project, permissions, plan or teams.
   */
  it("whoever runs it and whatever their request carries, each write carries only who ran it", async () => {
    const random: SeededRandom = seededRandom(6323);

    const identities: Array<DatabaseCommonInteractionProps> = [
      { userId: RUNNER_ID, userType: UserType.User },
      { userType: UserType.API, apiKeyId: KEY_ID, apiKeyName: "Deploy bot" },
      {
        userId: RUNNER_ID,
        userType: UserType.User,
        mcpOAuthGrantId: GRANT_ID,
        mcpClientName: "Claude",
      },
      {
        userId: RUNNER_ID,
        userType: UserType.User,
        writeSource: WriteSource.AskAi,
      },
      { userId: RUNNER_ID, userType: UserType.MasterAdmin },
    ];

    const extras: Array<DatabaseCommonInteractionProps> = [
      { tenantId: PROJECT_ID },
      { tenantId: new ObjectID("78787878-7878-4878-8878-787878787878") },
      { isRoot: false },
      { isMasterAdmin: true },
      { userTeamIds: [RUNNER_ID] },
      { currentPlan: PlanType.Free },
      { isSubscriptionUnpaid: true },
      { isMultiTenantRequest: false },
      { isReadOnlyCredential: true },
      { userTenantAccessPermission: RUNNER.userTenantAccessPermission },
    ];

    for (let draw: number = 0; draw < 60; draw++) {
      const identity: DatabaseCommonInteractionProps =
        identities[random(identities.length)]!;
      let props: DatabaseCommonInteractionProps = { ...identity };

      for (const extra of extras) {
        if (random(2) === 1) {
          props = { ...props, ...extra };
        }
      }

      createMock.mockClear();
      monitorCreateMock.mockClear();
      twoHostsToImport(random(2) === 1);

      await runRuleAs(props);

      const expected: DatabaseCommonInteractionProps = {
        isRoot: true,
        ...identity,
      };

      expect(OnBehalfOfProps.get(props)).toEqual(expected);
      expect(createMock).toHaveBeenCalledTimes(2);

      for (const written of deviceCreateProps()) {
        expect([draw, written]).toEqual([draw, expected]);
      }

      for (const written of monitorCreateProps()) {
        expect([draw, written]).toEqual([
          draw,
          { ...expected, tenantId: PROJECT_ID },
        ]);
      }
    }
  });
});
