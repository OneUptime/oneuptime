import {
  StorageArrayCollectionResult,
  StorageArrayConnectionTestResult,
  StorageArrayPoller,
} from "../../StorageArrayPoller";
import {
  StorageArrayTransport,
  StorageArrayTransportError,
  createStorageArrayTransport,
} from "../../StorageArrayTransport";
import HpeNimbleClient, {
  HpeNimbleHttpError,
  HpeNimbleNotRestApiError,
} from "./HpeNimbleClient";
import HpeNimbleOtlpBuilder, {
  BuiltHpeNimbleResource,
} from "./HpeNimbleOtlpBuilder";
import {
  HpeNimbleAlarm,
  HpeNimbleArrayPerf,
  HpeNimbleCapacity,
  HpeNimbleController,
  HpeNimbleDisk,
  HpeNimbleGroupIdentity,
  HpeNimbleGroupReading,
  HpeNimbleHost,
  HpeNimblePool,
  HpeNimblePort,
  HpeNimbleReplicationPartner,
  HpeNimbleShelf,
  HpeNimbleVolume,
  aggregateArrayPerformance,
  countVolumesByInitiatorGroup,
  readAlarm,
  readController,
  readDisk,
  readFibreChannelPort,
  readGroupAndCapacity,
  readHost,
  readNetworkInterface,
  readPool,
  readReplicationPartner,
  readShelf,
  readVolume,
} from "./HpeNimbleReading";
import { JSONObject } from "Common/Types/JSON";
import StorageArrayCollectionErrorCode from "Common/Types/StorageArray/Collection/StorageArrayCollectionErrorCode";
import {
  STORAGE_ARRAY_COLLECTION_MAX_PAYLOAD_BYTES,
  StorageArrayCollectionArraySummary,
  StorageArrayCollectionJob,
  StorageArrayCollectionSummary,
  StorageArrayConnectionTestJob,
  StorageArrayPresentedCertificate,
} from "Common/Types/StorageArray/Collection/StorageArrayProbeCollection";
import { StorageArrayProbeCollector } from "Common/Types/StorageArray/Collection/StorageArrayProbeCollector";
import HPE_NIMBLE_PROBE_COLLECTOR from "Common/Types/StorageArray/Platforms/HPE/Nimble/HpeNimbleProbeCollector";
import {
  HPE_NIMBLE_ENDPOINTS,
  HpeNimbleKind,
} from "Common/Types/StorageArray/Platforms/HPE/Nimble/HpeNimbleSeries";
import StorageArrayResourceKind from "Common/Types/StorageArray/StorageArrayResourceKind";
import StorageSystem from "Common/Types/StorageArray/StorageSystem";
import StorageArrayConnectionAddress, {
  StorageArrayAddressResult,
} from "Common/Utils/StorageArray/StorageArrayConnectionAddress";

/*
 * HPE ALLETRA 6000 / 5000 & HPE NIMBLE STORAGE PROBE POLLER (#11856).
 *
 * Authenticates via `POST /v1/tokens` (`X-Auth-Token`) over HTTPS port 5392,
 * reads group/array identity, capacity, pools, volumes (with 5-minute
 * performance stats), initiator groups, controllers, disks, shelves,
 * network/FC ports, replication partners, and active alarms, always deletes
 * its session token in `finally`, and emits an OTLP metrics payload.
 */

export const HPE_NIMBLE_COLLECTION_TIMEOUT_IN_MS: number = 120 * 1000;
export const HPE_NIMBLE_TEST_TIMEOUT_IN_MS: number = 30 * 1000;
const PROBE_SCOPE_VERSION: string = "1.0.0";

export interface HpeNimblePollerOptions {
  transportFactory?:
    | ((data: {
        address: StorageArrayAddressResult & { address: NonNullable<StorageArrayAddressResult["address"]> };
        trustedCertificateFingerprint?: string | null | undefined;
        timeoutInMs: number;
      }) => StorageArrayTransport)
    | undefined;
  collectionTimeoutInMs?: number | undefined;
  testTimeoutInMs?: number | undefined;
  maxPayloadBytes?: number | undefined;
  now?: (() => number) | undefined;
}

interface ClassifiedError {
  errorCode: StorageArrayCollectionErrorCode;
  error: string;
  presentedCertificate?: StorageArrayPresentedCertificate | undefined;
}

class HpeNimbleNoArraysError extends Error {
  public constructor(message: string) {
    super(message);
    this.name = "HpeNimbleNoArraysError";
  }
}

function classifyError(error: unknown): ClassifiedError {
  if (error instanceof StorageArrayTransportError) {
    return {
      errorCode: error.errorCode,
      error: error.message,
      presentedCertificate: error.presentedCertificate,
    };
  }
  if (error instanceof HpeNimbleNoArraysError) {
    return {
      errorCode: StorageArrayCollectionErrorCode.NoArrays,
      error: error.message,
    };
  }
  if (error instanceof HpeNimbleNotRestApiError) {
    return {
      errorCode: StorageArrayCollectionErrorCode.NotManagementServer,
      error: error.message,
    };
  }
  if (error instanceof HpeNimbleHttpError) {
    if (error.status === 401) {
      return {
        errorCode: StorageArrayCollectionErrorCode.InvalidLogin,
        error:
          "HPE Nimble OS REST API rejected the username or password (HTTP 401).",
      };
    }
    if (error.status === 403) {
      return {
        errorCode: StorageArrayCollectionErrorCode.MissingRole,
        error:
          "HPE Nimble OS REST API refused access (HTTP 403). Confirm the user has the guest or operator role.",
      };
    }
    if (error.status === 404 && error.path.includes("/v1/tokens")) {
      return {
        errorCode: StorageArrayCollectionErrorCode.NotManagementServer,
        error:
          "This address did not serve the HPE Nimble OS REST API /v1/tokens endpoint (HTTP 404).",
      };
    }
    return {
      errorCode: StorageArrayCollectionErrorCode.ApiError,
      error: error.message,
    };
  }
  return {
    errorCode: StorageArrayCollectionErrorCode.Unknown,
    error: error instanceof Error ? error.message : String(error),
  };
}

function normalizeAddress(
  rawAddress: string,
  collector: StorageArrayProbeCollector,
): StorageArrayAddressResult {
  return StorageArrayConnectionAddress.normalize(rawAddress, {
    defaultPort: collector.defaultPort,
    acceptedPaths: collector.acceptedPaths,
  });
}

async function readOptionalList(
  fn: () => Promise<Array<JSONObject>>,
  label: string,
  warnings: Array<string>,
  options?: { ignoreNotFound?: boolean | undefined },
): Promise<Array<JSONObject> | null> {
  try {
    return await fn();
  } catch (err: unknown) {
    if (
      err instanceof HpeNimbleHttpError &&
      (err.status === 404 || err.status === 501 || err.status === 400)
    ) {
      if (!options?.ignoreNotFound) {
        warnings.push(
          `${label} endpoint unavailable (HTTP ${err.status}); continuing without it.`,
        );
      }
      return null;
    }
    warnings.push(
      `Could not read ${label}: ${err instanceof Error ? err.message : String(err)}`,
    );
    return null;
  }
}

function buildArraySummary(data: {
  identity: HpeNimbleGroupIdentity;
  poolCount: number;
  volumeCount: number;
  hasPerformance: boolean;
}): StorageArrayCollectionArraySummary {
  return {
    id: data.identity.identifier,
    model: data.identity.model || "HPE Alletra 6000 / Nimble",
    version: data.identity.osVersion || "",
    isLocal: true,
    countsByKind: {
      [HpeNimbleKind.Pool]: data.poolCount,
      [StorageArrayResourceKind.Volume]: data.volumeCount,
    },
    performance: {
      registered: data.hasPerformance,
      realTime: data.hasPerformance,
    },
  };
}

export class HpeNimblePoller implements StorageArrayPoller {
  public readonly storageSystem: string = StorageSystem.HpeNimble;
  private readonly collector: StorageArrayProbeCollector =
    HPE_NIMBLE_PROBE_COLLECTOR;
  private readonly transportFactory: NonNullable<
    HpeNimblePollerOptions["transportFactory"]
  >;
  private readonly collectionTimeoutInMs: number;
  private readonly testTimeoutInMs: number;
  private readonly maxPayloadBytes: number;
  private readonly now: () => number;

  public constructor(options?: HpeNimblePollerOptions) {
    this.transportFactory =
      options?.transportFactory ||
      ((data: {
        address: StorageArrayAddressResult & {
          address: NonNullable<StorageArrayAddressResult["address"]>;
        };
        trustedCertificateFingerprint?: string | null | undefined;
        timeoutInMs: number;
      }): StorageArrayTransport => {
        return createStorageArrayTransport({
          address: data.address.address,
          trustedCertificateFingerprint: data.trustedCertificateFingerprint,
          timeoutInMs: data.timeoutInMs,
        });
      });
    this.collectionTimeoutInMs =
      options?.collectionTimeoutInMs ?? HPE_NIMBLE_COLLECTION_TIMEOUT_IN_MS;
    this.testTimeoutInMs =
      options?.testTimeoutInMs ?? HPE_NIMBLE_TEST_TIMEOUT_IN_MS;
    this.maxPayloadBytes =
      options?.maxPayloadBytes ?? STORAGE_ARRAY_COLLECTION_MAX_PAYLOAD_BYTES;
    this.now =
      options?.now ||
      ((): number => {
        return Date.now();
      });
  }

  public async test(
    job: StorageArrayConnectionTestJob,
  ): Promise<StorageArrayConnectionTestResult> {
    const normalized: StorageArrayAddressResult = normalizeAddress(
      job.address,
      this.collector,
    );
    if (!normalized.address) {
      return {
        succeeded: false,
        errorCode: StorageArrayCollectionErrorCode.InvalidAddress,
        error: normalized.error || "Invalid address.",
      };
    }

    const transport: StorageArrayTransport = this.transportFactory({
      address: { address: normalized.address },
      trustedCertificateFingerprint: job.trustedCertificateFingerprint,
      timeoutInMs: this.testTimeoutInMs,
    });
    const client: HpeNimbleClient = new HpeNimbleClient({ transport });

    try {
      await client.login(job.username, job.password);

      const groups: Array<JSONObject> = await client.getGroups();
      const arrays: Array<JSONObject> = await client.getArrays();
      if (arrays.length === 0 && groups.length === 0) {
        throw new HpeNimbleNoArraysError(
          "The Nimble OS REST API returned no group or member arrays.",
        );
      }

      const parsed: {
        identity: HpeNimbleGroupIdentity;
        capacity: HpeNimbleCapacity;
      } | null = readGroupAndCapacity(groups, arrays);
      if (!parsed) {
        throw new HpeNimbleNoArraysError(
          "The Nimble OS REST API returned no valid array serial or group ID.",
        );
      }

      const warnings: Array<string> = [];
      const rawPools: Array<JSONObject> =
        (await readOptionalList(
          () => {
            return client.getPools();
          },
          "pools",
          warnings,
        )) || [];
      const rawVolumes: Array<JSONObject> =
        (await readOptionalList(
          () => {
            return client.getVolumes();
          },
          "volumes",
          warnings,
        )) || [];

      const volumes: Array<HpeNimbleVolume> = rawVolumes
        .map(readVolume)
        .filter((v: HpeNimbleVolume | null): v is HpeNimbleVolume => {
          return v !== null;
        });
      const hasPerformance: boolean =
        aggregateArrayPerformance(volumes) !== null;

      const summary: StorageArrayCollectionSummary = {
        serverVersion: parsed.identity.osVersion || "v1",
        arrays: [
          buildArraySummary({
            identity: parsed.identity,
            poolCount: rawPools.length,
            volumeCount: volumes.length,
            hasPerformance,
          }),
        ],
        ...(warnings.length > 0 ? { warnings } : {}),
      };

      return { succeeded: true, summary };
    } catch (error: unknown) {
      const classified: ClassifiedError = classifyError(error);
      return {
        succeeded: false,
        errorCode: classified.errorCode,
        error: classified.error,
        presentedCertificate: classified.presentedCertificate,
      };
    } finally {
      await client.logout();
    }
  }

  public async collect(
    job: StorageArrayCollectionJob,
  ): Promise<StorageArrayCollectionResult> {
    const normalized: StorageArrayAddressResult = normalizeAddress(
      job.address,
      this.collector,
    );
    if (!normalized.address) {
      return {
        succeeded: false,
        errorCode: StorageArrayCollectionErrorCode.InvalidAddress,
        error: normalized.error || "Invalid address.",
      };
    }

    const transport: StorageArrayTransport = this.transportFactory({
      address: { address: normalized.address },
      trustedCertificateFingerprint: job.trustedCertificateFingerprint,
      timeoutInMs: this.collectionTimeoutInMs,
    });
    const client: HpeNimbleClient = new HpeNimbleClient({ transport });

    try {
      await client.login(job.username, job.password);

      const groups: Array<JSONObject> = await client.getGroups();
      const arrays: Array<JSONObject> = await client.getArrays();
      if (arrays.length === 0 && groups.length === 0) {
        throw new HpeNimbleNoArraysError(
          "The Nimble OS REST API returned no group or member arrays.",
        );
      }

      const parsed: {
        identity: HpeNimbleGroupIdentity;
        capacity: HpeNimbleCapacity;
      } | null = readGroupAndCapacity(groups, arrays);
      if (!parsed) {
        throw new HpeNimbleNoArraysError(
          "The Nimble OS REST API returned no valid array serial or group ID.",
        );
      }

      const warnings: Array<string> = [];
      const listedEndpoints: Array<string> = [HPE_NIMBLE_ENDPOINTS.array];
      const multiArray: boolean = parsed.identity.arrayCount > 1;

      const rawPools: Array<JSONObject> | null = await readOptionalList(
        () => {
          return client.getPools();
        },
        "pools",
        warnings,
      );
      const pools: Array<HpeNimblePool> = [];
      if (rawPools !== null) {
        listedEndpoints.push(HPE_NIMBLE_ENDPOINTS.pools);
        for (const raw of rawPools) {
          const pool: HpeNimblePool | null = readPool(raw);
          if (pool) {
            pools.push(pool);
          }
        }
      }

      const rawVolumes: Array<JSONObject> | null = await readOptionalList(
        () => {
          return client.getVolumes();
        },
        "volumes",
        warnings,
      );
      const volumes: Array<HpeNimbleVolume> = [];
      if (rawVolumes !== null) {
        listedEndpoints.push(HPE_NIMBLE_ENDPOINTS.volumes);
        for (const raw of rawVolumes) {
          const vol: HpeNimbleVolume | null = readVolume(raw);
          if (vol) {
            volumes.push(vol);
          }
        }
      }

      const arrayPerf: HpeNimbleArrayPerf | null =
        aggregateArrayPerformance(volumes);
      const volumeCountsByIg: Map<string, number> =
        countVolumesByInitiatorGroup(volumes);

      const rawHosts: Array<JSONObject> | null = await readOptionalList(
        () => {
          return client.getInitiatorGroups();
        },
        "initiator_groups",
        warnings,
      );
      const hosts: Array<HpeNimbleHost> = [];
      if (rawHosts !== null) {
        listedEndpoints.push(HPE_NIMBLE_ENDPOINTS.hosts);
        for (const raw of rawHosts) {
          const host: HpeNimbleHost | null = readHost(raw, volumeCountsByIg);
          if (host) {
            hosts.push(host);
          }
        }
      }

      const rawControllers: Array<JSONObject> | null = await readOptionalList(
        () => {
          return client.getControllers();
        },
        "controllers",
        warnings,
      );
      const controllers: Array<HpeNimbleController> = [];
      if (rawControllers !== null) {
        listedEndpoints.push(HPE_NIMBLE_ENDPOINTS.controllers);
        for (const raw of rawControllers) {
          const ctrl: HpeNimbleController | null = readController(
            raw,
            multiArray,
          );
          if (ctrl) {
            controllers.push(ctrl);
          }
        }
      }

      const rawDisks: Array<JSONObject> | null = await readOptionalList(
        () => {
          return client.getDisks();
        },
        "disks",
        warnings,
      );
      const disks: Array<HpeNimbleDisk> = [];
      if (rawDisks !== null) {
        listedEndpoints.push(HPE_NIMBLE_ENDPOINTS.disks);
        for (const raw of rawDisks) {
          const disk: HpeNimbleDisk | null = readDisk(raw, multiArray);
          if (disk) {
            disks.push(disk);
          }
        }
      }

      const rawShelves: Array<JSONObject> | null = await readOptionalList(
        () => {
          return client.getShelves();
        },
        "shelves",
        warnings,
      );
      const shelves: Array<HpeNimbleShelf> = [];
      if (rawShelves !== null) {
        listedEndpoints.push(HPE_NIMBLE_ENDPOINTS.shelves);
        for (const raw of rawShelves) {
          const shelf: HpeNimbleShelf | null = readShelf(raw, multiArray);
          if (shelf) {
            shelves.push(shelf);
          }
        }
      }

      const rawNics: Array<JSONObject> | null = await readOptionalList(
        () => {
          return client.getNetworkInterfaces();
        },
        "network_interfaces",
        warnings,
      );
      const rawFcPorts: Array<JSONObject> | null = await readOptionalList(
        () => {
          return client.getFibreChannelPorts();
        },
        "fibre_channel_ports",
        warnings,
        { ignoreNotFound: true },
      );
      const ports: Array<HpeNimblePort> = [];
      if (rawNics !== null || rawFcPorts !== null) {
        listedEndpoints.push(HPE_NIMBLE_ENDPOINTS.ports);
        if (rawNics !== null) {
          for (const raw of rawNics) {
            const port: HpeNimblePort | null = readNetworkInterface(
              raw,
              multiArray,
            );
            if (port) {
              ports.push(port);
            }
          }
        }
        if (rawFcPorts !== null) {
          for (const raw of rawFcPorts) {
            const port: HpeNimblePort | null = readFibreChannelPort(
              raw,
              multiArray,
            );
            if (port) {
              ports.push(port);
            }
          }
        }
      }

      const rawPartners: Array<JSONObject> | null = await readOptionalList(
        () => {
          return client.getReplicationPartners();
        },
        "replication_partners",
        warnings,
      );
      const replicationPartners: Array<HpeNimbleReplicationPartner> = [];
      if (rawPartners !== null) {
        listedEndpoints.push(HPE_NIMBLE_ENDPOINTS.replicationPartners);
        for (const raw of rawPartners) {
          const partner: HpeNimbleReplicationPartner | null =
            readReplicationPartner(raw);
          if (partner) {
            replicationPartners.push(partner);
          }
        }
      }

      const rawAlarms: Array<JSONObject> | null = await readOptionalList(
        () => {
          return client.getAlarms();
        },
        "alarms",
        warnings,
      );
      const alarms: Array<HpeNimbleAlarm> = [];
      if (rawAlarms !== null) {
        for (const raw of rawAlarms) {
          const alarm: HpeNimbleAlarm | null = readAlarm(raw);
          if (alarm) {
            alarms.push(alarm);
          }
        }
      }

      const reading: HpeNimbleGroupReading = {
        identity: parsed.identity,
        capacity: parsed.capacity,
        pools,
        volumes,
        hosts,
        controllers,
        disks,
        shelves,
        ports,
        replicationPartners,
        alarms,
        arrayPerf,
        listedEndpoints,
      };

      const built: BuiltHpeNimbleResource = HpeNimbleOtlpBuilder.build({
        reading,
        timeMs: this.now(),
        scopeVersion: PROBE_SCOPE_VERSION,
        maxPayloadBytes: this.maxPayloadBytes,
      });

      if (built.droppedKinds.length > 0) {
        warnings.push(
          `Trimmed ${built.droppedKinds.join(" and ")} series to fit within the telemetry upload limit.`,
        );
      }

      const payload: JSONObject = {
        resourceMetrics: [built.resourceMetric],
      };

      if (
        Buffer.byteLength(JSON.stringify(payload), "utf8") >
        this.maxPayloadBytes
      ) {
        return {
          succeeded: false,
          errorCode: StorageArrayCollectionErrorCode.PayloadTooLarge,
          error:
            "Telemetry payload still exceeds the upload limit after trimming volume and disk series.",
        };
      }

      const summary: StorageArrayCollectionSummary = {
        serverVersion: parsed.identity.osVersion || "v1",
        arrays: [
          buildArraySummary({
            identity: parsed.identity,
            poolCount: pools.length,
            volumeCount: volumes.length,
            hasPerformance: arrayPerf !== null,
          }),
        ],
        ...(warnings.length > 0 ? { warnings } : {}),
      };

      return {
        succeeded: true,
        summary,
        otlpMetrics: payload,
      };
    } catch (error: unknown) {
      const classified: ClassifiedError = classifyError(error);
      return {
        succeeded: false,
        errorCode: classified.errorCode,
        error: classified.error,
        presentedCertificate: classified.presentedCertificate,
      };
    } finally {
      await client.logout();
    }
  }
}

const defaultPoller: HpeNimblePoller = new HpeNimblePoller();
export default defaultPoller;
