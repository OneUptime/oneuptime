import HostOtlpMetricBuilder, {
  HostHardwareMetricSnapshot,
  HostMetricsSnapshot,
  HostOtlpBuildResult,
} from "./HostOtlpMetricBuilder";
import {
  HostHttpClient,
  HostHttpResponse,
  MappedHostTlsError,
  createHostHttpClient,
  mapTlsOrNetworkError,
} from "./HostTlsHelper";
import HostCollectionErrorCode from "Common/Types/HostCollection/HostCollectionErrorCode";
import HostCollectionProtocol from "Common/Types/HostCollection/HostCollectionProtocol";
import {
  HostCollectionCredentials,
  HostCollectionJob,
  HostCollectionReport,
  HostCollectionSummary,
  HostConnectionTestJob,
  HostConnectionTestReport,
  HostPresentedIdentity,
} from "Common/Types/HostCollection/HostProbeCollection";

/*
 * Out-of-band bare-metal BMC collector via DMTF Redfish v1 (#13574).
 *
 * Works across Dell iDRAC, HPE iLO, Supermicro, Lenovo XCC, Cisco UCS, and any
 * DMTF Redfish-compliant BMC over HTTPS with strict TLS certificate pinning
 * (HostTlsHelper). Reads only standard GET endpoints under /redfish/v1/Systems
 * and /redfish/v1/Chassis — never sends power/reset POST actions.
 */

const REDFISH_SYSTEMS_PATH: string = "/redfish/v1/Systems";
const REDFISH_CHASSIS_PATH: string = "/redfish/v1/Chassis";
const MAX_STORAGE_CONTROLLERS: number = 8;
const MAX_DRIVES: number = 32;

export class RedfishFailure extends Error {
  public readonly errorCode: HostCollectionErrorCode;
  public readonly presentedIdentity?: HostPresentedIdentity | undefined;

  public constructor(data: {
    errorCode: HostCollectionErrorCode;
    message: string;
    presentedIdentity?: HostPresentedIdentity | undefined;
  }) {
    super(data.message);
    this.name = "RedfishFailure";
    this.errorCode = data.errorCode;
    this.presentedIdentity = data.presentedIdentity;
  }
}

type RedfishJson = Record<string, unknown>;

function asObject(val: unknown): RedfishJson | null {
  if (val && typeof val === "object" && !Array.isArray(val)) {
    return val as RedfishJson;
  }

  return null;
}

function asArray(val: unknown): Array<unknown> {
  return Array.isArray(val) ? val : [];
}

function asString(val: unknown): string | undefined {
  if (typeof val === "string") {
    const trimmed: string = val.trim();
    return trimmed.length > 0 ? trimmed : undefined;
  }

  return undefined;
}

function asNumber(val: unknown): number | undefined {
  if (typeof val === "number" && Number.isFinite(val)) {
    return val;
  }

  return undefined;
}

/*
 * Maps DMTF Redfish Status.Health ("OK", "Warning", "Critical") into a numeric
 * severity gauge: 0 = OK, 1 = Warning/Degraded, 2 = Critical/Failed.
 */
export function mapRedfishHealthCode(statusObj: unknown): number | undefined {
  const status: RedfishJson | null = asObject(statusObj);

  if (!status) {
    return undefined;
  }

  const state: string = (asString(status["State"]) || "").toLowerCase();

  if (state === "absent" || state === "unavailableoffline") {
    return undefined;
  }

  const health: string = (
    asString(status["Health"]) ||
    asString(status["HealthRollup"]) ||
    ""
  ).toLowerCase();

  switch (health) {
    case "ok":
      return 0;
    case "warning":
      return 1;
    case "critical":
      return 2;
    default:
      return undefined;
  }
}

export function mapRedfishPowerState(
  powerState: string | undefined,
): number | undefined {
  if (!powerState) {
    return undefined;
  }

  const lower: string = powerState.trim().toLowerCase();

  if (lower === "on" || lower === "poweringon") {
    return 1;
  }

  if (lower === "off" || lower === "poweringoff") {
    return 0;
  }

  return undefined;
}

function makeBasicAuthHeader(credentials: HostCollectionCredentials): string {
  const raw: string = `${credentials.username || ""}:${credentials.password || ""}`;
  return `Basic ${Buffer.from(raw, "utf8").toString("base64")}`;
}

async function fetchRedfishJson(params: {
  client: HostHttpClient;
  path: string;
  authHeader: string;
  required?: boolean | undefined;
}): Promise<RedfishJson | null> {
  if (!params.path.startsWith("/")) {
    return null;
  }

  const res: HostHttpResponse = await params.client.request({
    method: "GET",
    path: params.path,
    headers: {
      Accept: "application/json",
      Authorization: params.authHeader,
    },
  });

  if (res.statusCode === 401) {
    throw new RedfishFailure({
      errorCode: HostCollectionErrorCode.AuthenticationFailed,
      message:
        "Redfish BMC authentication was rejected (HTTP 401). Polling has been paused to prevent BMC lockout. Check the read-only BMC username and password and click Try again.",
    });
  }

  if (res.statusCode === 403) {
    throw new RedfishFailure({
      errorCode: HostCollectionErrorCode.PermissionDenied,
      message:
        "Redfish BMC denied access (HTTP 403). Grant the monitoring user the ReadOnly Redfish role.",
    });
  }

  if (res.statusCode < 200 || res.statusCode >= 300) {
    if (params.required) {
      throw new RedfishFailure({
        errorCode: HostCollectionErrorCode.ProtocolError,
        message: `Redfish endpoint ${params.path} returned HTTP ${res.statusCode}.`,
      });
    }

    return null;
  }

  try {
    const parsed: unknown = JSON.parse(res.body);
    return asObject(parsed);
  } catch {
    if (params.required) {
      throw new RedfishFailure({
        errorCode: HostCollectionErrorCode.ProtocolError,
        message: `Redfish endpoint ${params.path} did not return valid JSON.`,
      });
    }

    return null;
  }
}

function firstMemberOdataId(
  collection: RedfishJson | null,
): string | undefined {
  if (!collection) {
    return undefined;
  }

  for (const item of asArray(collection["Members"])) {
    const obj: RedfishJson | null = asObject(item);
    const id: string | undefined = asString(obj?.["@odata.id"]);

    if (id) {
      return id;
    }
  }

  return undefined;
}

export interface RedfishCollectedData {
  system?: RedfishJson | null | undefined;
  chassis?: RedfishJson | null | undefined;
  power?: RedfishJson | null | undefined;
  thermal?: RedfishJson | null | undefined;
  drives: Array<RedfishJson>;
}

export function buildRedfishHostSnapshot(params: {
  data: RedfishCollectedData;
  hostIdentifier: string;
  collectedAtMs: number;
}): {
  snapshot: HostMetricsSnapshot;
  summary: HostCollectionSummary;
} {
  const system: RedfishJson | null = params.data.system || null;
  const chassis: RedfishJson | null = params.data.chassis || null;
  const hardwareMetrics: Array<HostHardwareMetricSnapshot> = [];

  const hostname: string | undefined =
    asString(system?.["HostName"]) ||
    asString(system?.["Name"]) ||
    asString(chassis?.["Name"]);
  const manufacturer: string | undefined =
    asString(system?.["Manufacturer"]) || asString(chassis?.["Manufacturer"]);
  const model: string | undefined =
    asString(system?.["Model"]) || asString(chassis?.["Model"]);
  const serialNumber: string | undefined =
    asString(system?.["SerialNumber"]) || asString(chassis?.["SerialNumber"]);
  const firmwareVersion: string | undefined = asString(system?.["BiosVersion"]);

  const procSummary: RedfishJson | null = asObject(
    system?.["ProcessorSummary"],
  );
  const cpuCores: number | undefined =
    asNumber(procSummary?.["LogicalProcessorCount"]) ??
    asNumber(procSummary?.["CoreCount"]) ??
    asNumber(procSummary?.["Count"]);

  const memSummary: RedfishJson | null = asObject(system?.["MemorySummary"]);
  const totalMemGiB: number | undefined = asNumber(
    memSummary?.["TotalSystemMemoryGiB"],
  );
  const totalMemoryBytes: number | undefined =
    totalMemGiB && totalMemGiB > 0
      ? Math.round(totalMemGiB * 1024 * 1024 * 1024)
      : undefined;

  // Server power state & overall health
  const powerStateNum: number | undefined = mapRedfishPowerState(
    asString(system?.["PowerState"]),
  );

  if (powerStateNum !== undefined) {
    hardwareMetrics.push({
      name: "hw.host.power_state",
      unit: "1",
      description: "Bare-metal server power state (1=On, 0=Off).",
      value: powerStateNum,
    });
  }

  const systemHealth: number | undefined = mapRedfishHealthCode(
    system?.["Status"],
  );

  if (systemHealth !== undefined) {
    hardwareMetrics.push({
      name: "hw.host.health",
      unit: "1",
      description:
        "Bare-metal system health rollup (0=OK, 1=Warning, 2=Critical).",
      value: systemHealth,
    });
  }

  // Chassis power consumption & PSUs
  const power: RedfishJson | null = params.data.power || null;

  if (power) {
    for (const control of asArray(power["PowerControl"])) {
      const obj: RedfishJson | null = asObject(control);
      const watts: number | undefined = asNumber(obj?.["PowerConsumedWatts"]);

      if (watts !== undefined && watts >= 0) {
        const id: string =
          asString(obj?.["Name"]) || asString(obj?.["MemberId"]) || "chassis";
        hardwareMetrics.push({
          name: "hw.power",
          unit: "W",
          description: "Chassis power consumption in watts.",
          value: watts,
          attributes: { "hw.id": id },
        });
      }
    }

    for (const psu of asArray(power["PowerSupplies"])) {
      const obj: RedfishJson | null = asObject(psu);

      if (!obj) {
        continue;
      }

      const id: string =
        asString(obj["Name"]) || asString(obj["MemberId"]) || "psu";
      const healthCode: number | undefined = mapRedfishHealthCode(
        obj["Status"],
      );

      if (healthCode !== undefined) {
        hardwareMetrics.push({
          name: "hw.power_supply.status",
          unit: "1",
          description: "Power supply health (0=OK, 1=Warning, 2=Critical).",
          value: healthCode,
          attributes: { "hw.id": id },
        });
      }

      const outputWatts: number | undefined =
        asNumber(obj["PowerOutputWatts"]) ??
        asNumber(obj["LastPowerOutputWatts"]);

      if (outputWatts !== undefined && outputWatts >= 0) {
        hardwareMetrics.push({
          name: "hw.power_supply.output_watts",
          unit: "W",
          value: outputWatts,
          attributes: { "hw.id": id },
        });
      }
    }
  }

  // Chassis thermal sensors (temperatures & fans)
  const thermal: RedfishJson | null = params.data.thermal || null;

  if (thermal) {
    for (const temp of asArray(thermal["Temperatures"])) {
      const obj: RedfishJson | null = asObject(temp);

      if (!obj) {
        continue;
      }

      const id: string =
        asString(obj["Name"]) || asString(obj["MemberId"]) || "temp";
      const celsius: number | undefined = asNumber(obj["ReadingCelsius"]);
      const healthCode: number | undefined = mapRedfishHealthCode(
        obj["Status"],
      );

      if (celsius !== undefined) {
        hardwareMetrics.push({
          name: "hw.temperature",
          unit: "Cel",
          description: "Hardware temperature sensor reading in Celsius.",
          value: celsius,
          attributes: { "hw.id": id },
        });
      }

      if (healthCode !== undefined) {
        hardwareMetrics.push({
          name: "hw.temperature.status",
          unit: "1",
          description:
            "Hardware temperature sensor health (0=OK, 1=Warning, 2=Critical).",
          value: healthCode,
          attributes: { "hw.id": id },
        });
      }
    }

    for (const fan of asArray(thermal["Fans"])) {
      const obj: RedfishJson | null = asObject(fan);

      if (!obj) {
        continue;
      }

      const id: string =
        asString(obj["Name"]) ||
        asString(obj["FanName"]) ||
        asString(obj["MemberId"]) ||
        "fan";
      const reading: number | undefined = asNumber(obj["Reading"]);
      const healthCode: number | undefined = mapRedfishHealthCode(
        obj["Status"],
      );

      if (reading !== undefined && reading >= 0) {
        hardwareMetrics.push({
          name: "hw.fan.speed",
          unit: asString(obj["ReadingUnits"]) || "RPM",
          description: "Chassis fan speed reading.",
          value: reading,
          attributes: { "hw.id": id },
        });
      }

      if (healthCode !== undefined) {
        hardwareMetrics.push({
          name: "hw.fan.status",
          unit: "1",
          description: "Chassis fan health (0=OK, 1=Warning, 2=Critical).",
          value: healthCode,
          attributes: { "hw.id": id },
        });
      }
    }
  }

  // Physical storage drives
  for (const drive of params.data.drives) {
    const id: string =
      asString(drive["Name"]) || asString(drive["Id"]) || "drive";
    const healthCode: number | undefined = mapRedfishHealthCode(
      drive["Status"],
    );
    const attrs: Record<string, string> = { "hw.id": id };
    const driveModel: string | undefined = asString(drive["Model"]);
    const driveSerial: string | undefined = asString(drive["SerialNumber"]);

    if (driveModel) {
      attrs["hw.model"] = driveModel;
    }

    if (driveSerial) {
      attrs["hw.serial_number"] = driveSerial;
    }

    if (healthCode !== undefined) {
      hardwareMetrics.push({
        name: "hw.disk.status",
        unit: "1",
        description: "Physical drive health (0=OK, 1=Warning, 2=Critical).",
        value: healthCode,
        attributes: attrs,
      });
    }

    const capacityBytes: number | undefined = asNumber(drive["CapacityBytes"]);

    if (capacityBytes !== undefined && capacityBytes > 0) {
      hardwareMetrics.push({
        name: "hw.disk.capacity_bytes",
        unit: "By",
        value: capacityBytes,
        attributes: attrs,
      });
    }
  }

  const extraResourceAttributes: Record<string, string> = {};

  if (manufacturer) {
    extraResourceAttributes["hw.vendor"] = manufacturer;
  }

  if (model) {
    extraResourceAttributes["hw.model"] = model;
  }

  if (serialNumber) {
    extraResourceAttributes["hw.serial_number"] = serialNumber;
  }

  if (firmwareVersion) {
    extraResourceAttributes["hw.firmware.version"] = firmwareVersion;
  }

  const osDescription: string | undefined =
    [manufacturer, model]
      .filter((part: string | undefined): part is string => {
        return Boolean(part);
      })
      .join(" ") || undefined;

  const snapshot: HostMetricsSnapshot = {
    hostIdentifier: params.hostIdentifier,
    collectedAtMs: params.collectedAtMs,
    protocol: HostCollectionProtocol.Redfish,
    osType: "hardware",
    osDescription,
    osVersion: firmwareVersion,
    cpuCores,
    /*
     * Emit total installed physical RAM as `system.memory.usage` when reported
     * by the BMC so the standard Host Stopped Reporting heartbeat monitor
     * tracks BMC reachability automatically.
     */
    memory: totalMemoryBytes
      ? {
          totalBytes: totalMemoryBytes,
          usedBytes: 0,
          freeBytes: totalMemoryBytes,
        }
      : undefined,
    hardwareMetrics: hardwareMetrics.length > 0 ? hardwareMetrics : undefined,
    extraResourceAttributes:
      Object.keys(extraResourceAttributes).length > 0
        ? extraResourceAttributes
        : undefined,
  };

  const summary: HostCollectionSummary = {
    osType: "hardware",
  };

  if (hostname) {
    summary.hostname = hostname;
  }

  if (osDescription) {
    summary.osDescription = osDescription;
  }

  if (manufacturer) {
    summary.manufacturer = manufacturer;
  }

  if (model) {
    summary.model = model;
  }

  if (serialNumber) {
    summary.serialNumber = serialNumber;
  }

  if (firmwareVersion) {
    summary.firmwareVersion = firmwareVersion;
    summary.osVersion = firmwareVersion;
  }

  if (cpuCores !== undefined) {
    summary.cpuCores = cpuCores;
  }

  if (totalMemoryBytes !== undefined) {
    summary.totalMemoryBytes = totalMemoryBytes;
  }

  return { snapshot, summary };
}

export default class RedfishHostCollector {
  public static async collect(
    job: HostCollectionJob,
  ): Promise<HostCollectionReport> {
    const startedAtMs: number = Date.now();
    let client: HostHttpClient | undefined = undefined;

    try {
      if (!job.credentials.username || !job.credentials.password) {
        throw new RedfishFailure({
          errorCode: HostCollectionErrorCode.AuthenticationFailed,
          message: "Redfish BMC monitoring requires a username and password.",
        });
      }

      const authHeader: string = makeBasicAuthHeader(job.credentials);
      client = await createHostHttpClient({
        address: job.address,
        port: job.port,
        useTls: job.useTls,
        trustedIdentityFingerprint: job.trustedIdentityFingerprint,
      });

      const systemsCollection: RedfishJson | null = await fetchRedfishJson({
        client,
        path: REDFISH_SYSTEMS_PATH,
        authHeader,
        required: true,
      });
      const systemPath: string | undefined =
        firstMemberOdataId(systemsCollection);
      const system: RedfishJson | null = systemPath
        ? await fetchRedfishJson({
            client,
            path: systemPath,
            authHeader,
            required: false,
          })
        : null;

      // Read storage drives under the system's Storage collection.
      const drives: Array<RedfishJson> = [];
      const storageRef: string | undefined = asString(
        asObject(system?.["Storage"])?.["@odata.id"],
      );

      if (storageRef) {
        const storageCol: RedfishJson | null = await fetchRedfishJson({
          client,
          path: storageRef,
          authHeader,
        });

        let controllerCount: number = 0;

        for (const member of asArray(storageCol?.["Members"])) {
          if (
            controllerCount >= MAX_STORAGE_CONTROLLERS ||
            drives.length >= MAX_DRIVES
          ) {
            break;
          }

          const ctrlPath: string | undefined = asString(
            asObject(member)?.["@odata.id"],
          );

          if (!ctrlPath) {
            continue;
          }

          controllerCount += 1;
          const ctrl: RedfishJson | null = await fetchRedfishJson({
            client,
            path: ctrlPath,
            authHeader,
          });

          for (const driveRef of asArray(ctrl?.["Drives"])) {
            if (drives.length >= MAX_DRIVES) {
              break;
            }

            const drivePath: string | undefined = asString(
              asObject(driveRef)?.["@odata.id"],
            );

            if (!drivePath) {
              continue;
            }

            const drive: RedfishJson | null = await fetchRedfishJson({
              client,
              path: drivePath,
              authHeader,
            });

            if (drive) {
              drives.push(drive);
            }
          }
        }
      }

      // Read chassis Power and Thermal telemetry.
      const chassisCollection: RedfishJson | null = await fetchRedfishJson({
        client,
        path: REDFISH_CHASSIS_PATH,
        authHeader,
      });
      const chassisPath: string | undefined =
        firstMemberOdataId(chassisCollection);
      const chassis: RedfishJson | null = chassisPath
        ? await fetchRedfishJson({
            client,
            path: chassisPath,
            authHeader,
          })
        : null;

      const powerPath: string | undefined = asString(
        asObject(chassis?.["Power"])?.["@odata.id"],
      );
      const thermalPath: string | undefined = asString(
        asObject(chassis?.["Thermal"])?.["@odata.id"],
      );

      const power: RedfishJson | null = powerPath
        ? await fetchRedfishJson({ client, path: powerPath, authHeader })
        : null;
      const thermal: RedfishJson | null = thermalPath
        ? await fetchRedfishJson({ client, path: thermalPath, authHeader })
        : null;

      const finishedAtMs: number = Date.now();
      const { snapshot, summary } = buildRedfishHostSnapshot({
        data: { system, chassis, power, thermal, drives },
        hostIdentifier: job.hostIdentifier,
        collectedAtMs: finishedAtMs,
      });

      const built: HostOtlpBuildResult = HostOtlpMetricBuilder.build(snapshot);
      summary.resourceCount = built.resourceCount;
      summary.datapointCount = built.datapointCount;

      return {
        hostId: job.hostId,
        settingsVersion: job.settingsVersion,
        succeeded: true,
        collectedAt: new Date(finishedAtMs).toISOString(),
        durationMs: Math.max(0, finishedAtMs - startedAtMs),
        resourceMetrics: built.resourceMetrics,
        summary,
      };
    } catch (err) {
      const finishedAtMs: number = Date.now();
      const failure: MappedHostTlsError =
        err instanceof RedfishFailure
          ? {
              errorCode: err.errorCode,
              errorMessage: err.message,
              presentedIdentity: err.presentedIdentity,
            }
          : mapTlsOrNetworkError(err);

      const report: HostCollectionReport = {
        hostId: job.hostId,
        settingsVersion: job.settingsVersion,
        succeeded: false,
        collectedAt: new Date(finishedAtMs).toISOString(),
        durationMs: Math.max(0, finishedAtMs - startedAtMs),
        errorCode: failure.errorCode,
        errorMessage: failure.errorMessage,
      };

      if (failure.presentedIdentity) {
        report.presentedIdentity = failure.presentedIdentity;
      }

      return report;
    } finally {
      client?.destroy();
    }
  }

  public static async test(
    job: HostConnectionTestJob,
  ): Promise<HostConnectionTestReport> {
    const startedAtMs: number = Date.now();
    let client: HostHttpClient | undefined = undefined;

    try {
      if (!job.credentials.username || !job.credentials.password) {
        throw new RedfishFailure({
          errorCode: HostCollectionErrorCode.AuthenticationFailed,
          message: "Redfish BMC monitoring requires a username and password.",
        });
      }

      const authHeader: string = makeBasicAuthHeader(job.credentials);
      client = await createHostHttpClient({
        address: job.address,
        port: job.port,
        useTls: job.useTls,
        trustedIdentityFingerprint: job.trustedIdentityFingerprint,
      });

      const systemsCollection: RedfishJson | null = await fetchRedfishJson({
        client,
        path: REDFISH_SYSTEMS_PATH,
        authHeader,
        required: true,
      });
      const systemPath: string | undefined =
        firstMemberOdataId(systemsCollection);
      const system: RedfishJson | null = systemPath
        ? await fetchRedfishJson({
            client,
            path: systemPath,
            authHeader,
            required: false,
          })
        : null;

      const finishedAtMs: number = Date.now();
      const { summary } = buildRedfishHostSnapshot({
        data: { system, drives: [] },
        hostIdentifier: job.address,
        collectedAtMs: finishedAtMs,
      });

      return {
        hostConnectionTestId: job.hostConnectionTestId,
        succeeded: true,
        durationMs: Math.max(0, finishedAtMs - startedAtMs),
        summary,
      };
    } catch (err) {
      const finishedAtMs: number = Date.now();
      const failure: MappedHostTlsError =
        err instanceof RedfishFailure
          ? {
              errorCode: err.errorCode,
              errorMessage: err.message,
              presentedIdentity: err.presentedIdentity,
            }
          : mapTlsOrNetworkError(err);

      const report: HostConnectionTestReport = {
        hostConnectionTestId: job.hostConnectionTestId,
        succeeded: false,
        durationMs: Math.max(0, finishedAtMs - startedAtMs),
        errorCode: failure.errorCode,
        errorMessage: failure.errorMessage,
      };

      if (failure.presentedIdentity) {
        report.presentedIdentity = failure.presentedIdentity;
      }

      return report;
    } finally {
      client?.destroy();
    }
  }
}
