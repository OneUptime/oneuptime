import {
  ClassifiedStorageArrayError,
  StorageArrayCollectionError,
  classifyStorageArrayError,
} from "../../StorageArrayCollectionErrors";
import { StorageArrayPoller } from "../../StorageArrayPoller";
import {
  DEFAULT_STORAGE_ARRAY_POLLER_DEPENDENCIES,
  StorageArrayPollerDependencies,
  StorageArrayTransportHandle,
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
  StorageArrayCollectionReport,
  StorageArrayCollectionSummary,
  StorageArrayConnectionTestJob,
  StorageArrayConnectionTestReport,
} from "Common/Types/StorageArray/Collection/StorageArrayProbeCollection";
import HPE_NIMBLE_PROBE_COLLECTOR from "Common/Types/StorageArray/Platforms/HPE/Nimble/HpeNimbleProbeCollector";
import {
  HPE_NIMBLE_CONTROLLER_KIND,
  HPE_NIMBLE_DISK_KIND,
  HPE_NIMBLE_ENDPOINTS,
  HPE_NIMBLE_PORT_KIND,
  HPE_NIMBLE_SHELF_KIND,
  HpeNimbleKind,
} from "Common/Types/StorageArray/Platforms/HPE/Nimble/HpeNimbleSeries";
import StorageArrayResourceKind from "Common/Types/StorageArray/StorageArrayResourceKind";
import StorageArrayConnectionAddress, {
  StorageArrayAddress,
  StorageArrayAddressResult,
} from "Common/Utils/StorageArray/StorageArrayConnectionAddress";

/*
 * HPE ALLETRA 6000 / 5000 & HPE NIMBLE STORAGE PROBE POLLER (#11856).
 *
 * Connects directly to a Nimble OS / Alletra 6000 group over pinned,
 * SSRF-checked HTTPS (default port 5392), authenticates via `POST /v1/tokens`
 * with a read-only `guest` user, reads group/array identity, capacity, pools,
 * volumes (with 5-minute performance averages), initiator groups, controllers,
 * physical drives, drive shelves, network/FC ports, replication partners, and
 * open alarms, and ALWAYS deletes its session token on exit.
 */

export const HPE_NIMBLE_MAX_VOLUMES: number = 10_000;
export const HPE_NIMBLE_MAX_ALARMS: number = 500;
export const HPE_NIMBLE_COLLECTION_TIMEOUT_IN_MS: number = 5 * 60_000;
export const HPE_NIMBLE_TEST_TIMEOUT_IN_MS: number = 60_000;

interface ConnectedSession {
  client: HpeNimbleClient;
  address: StorageArrayAddress;
  close: () => void;
}

function isStatus(error: unknown, ...statuses: Array<number>): boolean {
  return error instanceof HpeNimbleHttpError && statuses.includes(error.status);
}

function describeError(error: unknown): string {
  if (error instanceof HpeNimbleHttpError) {
    return error.serverMessage || `HTTP ${error.status}`;
  }
  return error instanceof Error ? error.message : String(error);
}

export class HpeNimblePoller implements StorageArrayPoller {
  public readonly storageSystem: string =
    HPE_NIMBLE_PROBE_COLLECTOR.storageSystem;

  private readonly dependencies: StorageArrayPollerDependencies;
  private readonly collectionTimeoutInMs: number;
  private readonly testTimeoutInMs: number;
  private readonly maxPayloadBytes: number;

  public constructor(options?: {
    dependencies?: Partial<StorageArrayPollerDependencies> | undefined;
    collectionTimeoutInMs?: number | undefined;
    testTimeoutInMs?: number | undefined;
    maxPayloadBytes?: number | undefined;
  }) {
    this.dependencies = {
      ...DEFAULT_STORAGE_ARRAY_POLLER_DEPENDENCIES,
      ...(options?.dependencies || {}),
    };
    this.collectionTimeoutInMs =
      options?.collectionTimeoutInMs ?? HPE_NIMBLE_COLLECTION_TIMEOUT_IN_MS;
    this.testTimeoutInMs =
      options?.testTimeoutInMs ?? HPE_NIMBLE_TEST_TIMEOUT_IN_MS;
    this.maxPayloadBytes =
      options?.maxPayloadBytes ?? STORAGE_ARRAY_COLLECTION_MAX_PAYLOAD_BYTES;
  }

  private async connect(data: {
    address: string;
    username: string;
    password: string;
    trustedCertificateFingerprint?: string | undefined;
  }): Promise<ConnectedSession> {
    const normalized: StorageArrayAddressResult =
      StorageArrayConnectionAddress.normalize(
        data.address,
        HPE_NIMBLE_PROBE_COLLECTOR,
      );
    if (!normalized.address) {
      throw new StorageArrayCollectionError(
        StorageArrayCollectionErrorCode.InvalidAddress,
        normalized.error,
      );
    }

    const address: StorageArrayAddress = normalized.address;
    const pinnedAddresses: Array<string> = await this.dependencies.resolve(
      address.url,
    );
    const handle: StorageArrayTransportHandle =
      this.dependencies.createTransport({
        address: address,
        pinnedAddresses: pinnedAddresses,
        trustedFingerprint: data.trustedCertificateFingerprint || null,
      });

    const client: HpeNimbleClient = new HpeNimbleClient({
      transport: handle.transport,
    });

    try {
      try {
        await client.login(data.username, data.password);
      } catch (error: unknown) {
        if (isStatus(error, 401)) {
          throw new StorageArrayCollectionError(
            StorageArrayCollectionErrorCode.InvalidLogin,
            `HPE Nimble OS REST API at ${address.host}:${address.port} refused login for user "${data.username}".`,
          );
        }
        if (isStatus(error, 403)) {
          throw new StorageArrayCollectionError(
            StorageArrayCollectionErrorCode.MissingRole,
            `User "${data.username}" does not have permission to log in to the Nimble OS REST API at ${address.host}:${address.port}.`,
          );
        }
        if (
          error instanceof HpeNimbleNotRestApiError ||
          isStatus(error, 404, 405)
        ) {
          throw new StorageArrayCollectionError(
            StorageArrayCollectionErrorCode.NotManagementServer,
            `${address.host}:${address.port} did not answer as HPE Nimble OS REST API (/v1/tokens): ${describeError(error)}`,
          );
        }
        throw error;
      }

      return {
        client,
        address,
        close: handle.close,
      };
    } catch (error: unknown) {
      await client.logout();
      handle.close();
      throw error;
    }
  }

  private async readGroupRequired(
    client: HpeNimbleClient,
    address: StorageArrayAddress,
    username: string,
  ): Promise<{
    identity: HpeNimbleGroupIdentity;
    capacity: HpeNimbleCapacity;
  }> {
    let groups: Array<JSONObject> = [];
    let arrays: Array<JSONObject> = [];

    try {
      groups = await client.getGroups();
    } catch (error: unknown) {
      if (isStatus(error, 403)) {
        throw new StorageArrayCollectionError(
          StorageArrayCollectionErrorCode.MissingRole,
          `User "${username}" may not read /v1/groups/detail on ${address.host}:${address.port}. Assign the guest or operator role.`,
        );
      }
      if (error instanceof HpeNimbleNotRestApiError || isStatus(error, 404)) {
        throw new StorageArrayCollectionError(
          StorageArrayCollectionErrorCode.NotManagementServer,
          `${address.host}:${address.port} did not serve /v1/groups/detail: ${describeError(error)}`,
        );
      }
      throw error;
    }

    try {
      arrays = await client.getArrays();
    } catch (error: unknown) {
      if (isStatus(error, 403)) {
        throw new StorageArrayCollectionError(
          StorageArrayCollectionErrorCode.MissingRole,
          `User "${username}" may not read /v1/arrays/detail on ${address.host}:${address.port}. Assign the guest or operator role.`,
        );
      }
      throw error;
    }

    if (groups.length === 0 && arrays.length === 0) {
      throw new StorageArrayCollectionError(
        StorageArrayCollectionErrorCode.NoArrays,
        `GET /v1/arrays/detail at ${address.host}:${address.port} returned no arrays.`,
      );
    }

    const parsed: {
      identity: HpeNimbleGroupIdentity;
      capacity: HpeNimbleCapacity;
    } | null = readGroupAndCapacity(groups, arrays);
    if (!parsed) {
      throw new StorageArrayCollectionError(
        StorageArrayCollectionErrorCode.NoArrays,
        `Nimble OS REST API at ${address.host}:${address.port} returned no valid array serial or group ID.`,
      );
    }

    return parsed;
  }

  private async readOptional<T>(
    label: string,
    warnings: Array<string>,
    fn: () => Promise<T>,
    options?: { ignoreNotFound?: boolean | undefined },
  ): Promise<{ ok: true; value: T } | { ok: false }> {
    try {
      return { ok: true, value: await fn() };
    } catch (error: unknown) {
      if (isStatus(error, 403)) {
        warnings.push(
          `Could not read ${label}: account lacks permission (HTTP 403).`,
        );
      } else if (isStatus(error, 404, 501)) {
        if (!options?.ignoreNotFound) {
          warnings.push(
            `${label} is not exposed by this Nimble OS release (HTTP ${
              (error as HpeNimbleHttpError).status
            }).`,
          );
        }
      } else {
        warnings.push(`Could not read ${label}: ${describeError(error)}.`);
      }
      return { ok: false };
    }
  }

  private classify(
    error: unknown,
    data: { address: string; username: string },
  ): ClassifiedStorageArrayError {
    const normalized: StorageArrayAddressResult =
      StorageArrayConnectionAddress.normalize(
        data.address,
        HPE_NIMBLE_PROBE_COLLECTOR,
      );
    const host: string = normalized.address?.host || data.address;
    const port: number =
      normalized.address?.port || HPE_NIMBLE_PROBE_COLLECTOR.defaultPort;

    if (error instanceof HpeNimbleHttpError) {
      return {
        code: StorageArrayCollectionErrorCode.ApiError,
        message: error.message,
      };
    }

    if (error instanceof HpeNimbleNotRestApiError) {
      return {
        code: StorageArrayCollectionErrorCode.NotManagementServer,
        message: error.message,
      };
    }

    return classifyStorageArrayError(error, {
      host,
      port,
      username: data.username,
      serverName: HPE_NIMBLE_PROBE_COLLECTOR.serverShortName,
    });
  }

  private assertWithinBudget(startedAtMs: number, budgetMs: number): void {
    if (this.dependencies.now().getTime() - startedAtMs > budgetMs) {
      throw new StorageArrayCollectionError(
        StorageArrayCollectionErrorCode.TimedOut,
        `Reading the HPE Nimble array took longer than ${Math.round(budgetMs / 1000)} seconds.`,
      );
    }
  }

  public async test(
    job: StorageArrayConnectionTestJob,
  ): Promise<StorageArrayConnectionTestReport> {
    const startedAtMs: number = this.dependencies.now().getTime();
    let session: ConnectedSession | null = null;

    try {
      session = await this.connect(job);
      const parsed: {
        identity: HpeNimbleGroupIdentity;
        capacity: HpeNimbleCapacity;
      } = await this.readGroupRequired(
        session.client,
        session.address,
        job.username,
      );

      this.assertWithinBudget(startedAtMs, this.testTimeoutInMs);

      const arrayWarnings: Array<string> = [];
      const counts: Record<string, number> = {};

      const poolsResult:
        | { ok: true; value: Array<JSONObject> }
        | { ok: false } = await this.readOptional(
        "pools",
        arrayWarnings,
        async () => {
          return await session!.client.getPools();
        },
      );
      if (poolsResult.ok) {
        counts[HpeNimbleKind.Pool] = poolsResult.value.length;
      }

      let isPerformanceCollected: boolean | null = null;
      const volumesResult:
        | { ok: true; value: Array<JSONObject> }
        | { ok: false } = await this.readOptional(
        "volumes",
        arrayWarnings,
        async () => {
          return await session!.client.getVolumes();
        },
      );
      if (volumesResult.ok) {
        const volumes: Array<HpeNimbleVolume> = volumesResult.value
          .map(readVolume)
          .filter((item: HpeNimbleVolume | null): item is HpeNimbleVolume => {
            return item !== null;
          });
        counts[StorageArrayResourceKind.Volume] = volumes.length;
        isPerformanceCollected = aggregateArrayPerformance(volumes) !== null;
      }

      const arraySummary: StorageArrayCollectionArraySummary = {
        id: parsed.identity.identifier,
        model: parsed.identity.model || undefined,
        osVersion: parsed.identity.osVersion || undefined,
        isLocal: true,
        isCollected: true,
        isPerformanceCollected,
        counts,
        warnings: arrayWarnings,
      };

      const summary: StorageArrayCollectionSummary = {
        serverProductName: HPE_NIMBLE_PROBE_COLLECTOR.serverProductName,
        serverVersion: parsed.identity.osVersion || "v1",
        apiVersion: "v1",
        arrays: [arraySummary],
        warnings: [],
      };

      return {
        storageArrayConnectionTestId: job.storageArrayConnectionTestId,
        status: "Succeeded",
        summary,
        durationInMs: Math.max(
          0,
          this.dependencies.now().getTime() - startedAtMs,
        ),
      };
    } catch (error: unknown) {
      const classified: ClassifiedStorageArrayError = this.classify(error, job);
      return {
        storageArrayConnectionTestId: job.storageArrayConnectionTestId,
        status: "Failed",
        errorCode: classified.code,
        errorMessage: classified.message,
        presentedCertificate: classified.presentedCertificate,
        durationInMs: Math.max(
          0,
          this.dependencies.now().getTime() - startedAtMs,
        ),
      };
    } finally {
      if (session) {
        await session.client.logout();
        session.close();
      }
    }
  }

  public async collect(
    job: StorageArrayCollectionJob,
  ): Promise<StorageArrayCollectionReport> {
    const startedAt: Date = this.dependencies.now();
    const startedAtMs: number = startedAt.getTime();
    let session: ConnectedSession | null = null;

    try {
      session = await this.connect(job);
      const parsed: {
        identity: HpeNimbleGroupIdentity;
        capacity: HpeNimbleCapacity;
      } = await this.readGroupRequired(
        session.client,
        session.address,
        job.username,
      );

      this.assertWithinBudget(startedAtMs, this.collectionTimeoutInMs);

      const arrayWarnings: Array<string> = [];
      const listedEndpoints: Array<string> = [];
      const multiArray: boolean = parsed.identity.arrayCount > 1;

      // ---- Storage Pools ----
      let pools: Array<HpeNimblePool> = [];
      const rawPools: { ok: true; value: Array<JSONObject> } | { ok: false } =
        await this.readOptional("pools", arrayWarnings, async () => {
          return await session!.client.getPools();
        });
      if (rawPools.ok) {
        pools = rawPools.value
          .map(readPool)
          .filter((item: HpeNimblePool | null): item is HpeNimblePool => {
            return item !== null;
          });
        listedEndpoints.push(HPE_NIMBLE_ENDPOINTS.pools);
      }

      // ---- Volumes (with 5-minute performance averages & ACL mappings) ----
      let volumes: Array<HpeNimbleVolume> = [];
      const rawVolumes: { ok: true; value: Array<JSONObject> } | { ok: false } =
        await this.readOptional("volumes", arrayWarnings, async () => {
          return await session!.client.getVolumes();
        });
      if (rawVolumes.ok) {
        volumes = rawVolumes.value
          .map(readVolume)
          .filter((item: HpeNimbleVolume | null): item is HpeNimbleVolume => {
            return item !== null;
          })
          .slice(0, HPE_NIMBLE_MAX_VOLUMES);
        listedEndpoints.push(HPE_NIMBLE_ENDPOINTS.volumes);
      }

      const arrayPerf: HpeNimbleArrayPerf | null =
        aggregateArrayPerformance(volumes);
      const volumeCountsByIg: Map<string, number> =
        countVolumesByInitiatorGroup(volumes);

      this.assertWithinBudget(startedAtMs, this.collectionTimeoutInMs);

      // ---- Initiator Groups (Hosts) ----
      let hosts: Array<HpeNimbleHost> = [];
      const rawHosts: { ok: true; value: Array<JSONObject> } | { ok: false } =
        await this.readOptional("initiator groups", arrayWarnings, async () => {
          return await session!.client.getInitiatorGroups();
        });
      if (rawHosts.ok) {
        hosts = rawHosts.value
          .map((item: JSONObject): HpeNimbleHost | null => {
            return readHost(item, volumeCountsByIg);
          })
          .filter((item: HpeNimbleHost | null): item is HpeNimbleHost => {
            return item !== null;
          });
        listedEndpoints.push(HPE_NIMBLE_ENDPOINTS.hosts);
      }

      // ---- Controllers ----
      let controllers: Array<HpeNimbleController> = [];
      const rawControllers:
        | { ok: true; value: Array<JSONObject> }
        | { ok: false } = await this.readOptional(
        "controllers",
        arrayWarnings,
        async () => {
          return await session!.client.getControllers();
        },
      );
      if (rawControllers.ok) {
        controllers = rawControllers.value
          .map((item: JSONObject): HpeNimbleController | null => {
            return readController(item, multiArray);
          })
          .filter(
            (item: HpeNimbleController | null): item is HpeNimbleController => {
              return item !== null;
            },
          );
        listedEndpoints.push(HPE_NIMBLE_ENDPOINTS.controllers);
      }

      // ---- Physical Disks ----
      let disks: Array<HpeNimbleDisk> = [];
      const rawDisks: { ok: true; value: Array<JSONObject> } | { ok: false } =
        await this.readOptional("physical disks", arrayWarnings, async () => {
          return await session!.client.getDisks();
        });
      if (rawDisks.ok) {
        disks = rawDisks.value
          .map((item: JSONObject): HpeNimbleDisk | null => {
            return readDisk(item, multiArray);
          })
          .filter((item: HpeNimbleDisk | null): item is HpeNimbleDisk => {
            return item !== null;
          });
        listedEndpoints.push(HPE_NIMBLE_ENDPOINTS.disks);
      }

      // ---- Drive Shelves ----
      let shelves: Array<HpeNimbleShelf> = [];
      const rawShelves: { ok: true; value: Array<JSONObject> } | { ok: false } =
        await this.readOptional("drive shelves", arrayWarnings, async () => {
          return await session!.client.getShelves();
        });
      if (rawShelves.ok) {
        shelves = rawShelves.value
          .map((item: JSONObject): HpeNimbleShelf | null => {
            return readShelf(item, multiArray);
          })
          .filter((item: HpeNimbleShelf | null): item is HpeNimbleShelf => {
            return item !== null;
          });
        listedEndpoints.push(HPE_NIMBLE_ENDPOINTS.shelves);
      }

      this.assertWithinBudget(startedAtMs, this.collectionTimeoutInMs);

      // ---- Network Interfaces & Fibre Channel Ports ----
      const ports: Array<HpeNimblePort> = [];
      const rawNics: { ok: true; value: Array<JSONObject> } | { ok: false } =
        await this.readOptional(
          "network interfaces",
          arrayWarnings,
          async () => {
            return await session!.client.getNetworkInterfaces();
          },
        );
      const rawFcPorts: { ok: true; value: Array<JSONObject> } | { ok: false } =
        await this.readOptional(
          "Fibre Channel ports",
          arrayWarnings,
          async () => {
            return await session!.client.getFibreChannelPorts();
          },
          { ignoreNotFound: true },
        );
      if (rawNics.ok || rawFcPorts.ok) {
        if (rawNics.ok) {
          for (const raw of rawNics.value) {
            const port: HpeNimblePort | null = readNetworkInterface(
              raw,
              multiArray,
            );
            if (port) {
              ports.push(port);
            }
          }
        }
        if (rawFcPorts.ok) {
          for (const raw of rawFcPorts.value) {
            const port: HpeNimblePort | null = readFibreChannelPort(
              raw,
              multiArray,
            );
            if (port) {
              ports.push(port);
            }
          }
        }
        listedEndpoints.push(HPE_NIMBLE_ENDPOINTS.ports);
      }

      // ---- Replication Partners ----
      let replicationPartners: Array<HpeNimbleReplicationPartner> = [];
      const rawPartners:
        | { ok: true; value: Array<JSONObject> }
        | { ok: false } = await this.readOptional(
        "replication partners",
        arrayWarnings,
        async () => {
          return await session!.client.getReplicationPartners();
        },
      );
      if (rawPartners.ok) {
        replicationPartners = rawPartners.value
          .map(readReplicationPartner)
          .filter(
            (
              item: HpeNimbleReplicationPartner | null,
            ): item is HpeNimbleReplicationPartner => {
              return item !== null;
            },
          );
        listedEndpoints.push(HPE_NIMBLE_ENDPOINTS.replicationPartners);
      }

      // ---- Active Alarms ----
      let alarms: Array<HpeNimbleAlarm> = [];
      const rawAlarms: { ok: true; value: Array<JSONObject> } | { ok: false } =
        await this.readOptional("alarms", arrayWarnings, async () => {
          return await session!.client.getAlarms();
        });
      if (rawAlarms.ok) {
        alarms = rawAlarms.value
          .map(readAlarm)
          .filter((item: HpeNimbleAlarm | null): item is HpeNimbleAlarm => {
            return item !== null;
          })
          .slice(0, HPE_NIMBLE_MAX_ALARMS);
        listedEndpoints.push(HPE_NIMBLE_ENDPOINTS.array);
      }

      this.assertWithinBudget(startedAtMs, this.collectionTimeoutInMs);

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
        timeMs: startedAtMs,
        scopeVersion: this.dependencies.scopeVersion,
        maxPayloadBytes: this.maxPayloadBytes,
      });

      if (built.droppedKinds.length > 0) {
        arrayWarnings.push(
          `Left out ${built.droppedKinds.join(" and ")} to stay within the upload size limit.`,
        );
      }

      const payloadBytes: number = Buffer.byteLength(
        JSON.stringify([built.resourceMetric]),
        "utf8",
      );
      if (payloadBytes > this.maxPayloadBytes) {
        throw new StorageArrayCollectionError(
          StorageArrayCollectionErrorCode.PayloadTooLarge,
          `Collected data (${Math.round(payloadBytes / (1024 * 1024))} MiB) exceeds the ${Math.round(this.maxPayloadBytes / (1024 * 1024))} MiB upload limit.`,
        );
      }

      const arraySummary: StorageArrayCollectionArraySummary = {
        id: parsed.identity.identifier,
        model: parsed.identity.model || undefined,
        osVersion: parsed.identity.osVersion || undefined,
        isLocal: true,
        isCollected: true,
        isPerformanceCollected: arrayPerf !== null,
        counts: {
          [HpeNimbleKind.Pool]: pools.length,
          [StorageArrayResourceKind.Volume]: volumes.length,
          [StorageArrayResourceKind.Host]: hosts.length,
          [HPE_NIMBLE_CONTROLLER_KIND]: controllers.length,
          [HPE_NIMBLE_DISK_KIND]: disks.length,
          [HPE_NIMBLE_SHELF_KIND]: shelves.length,
          [HPE_NIMBLE_PORT_KIND]: ports.length,
          [HpeNimbleKind.ReplicationPartner]: replicationPartners.length,
        },
        warnings: arrayWarnings,
      };

      const summary: StorageArrayCollectionSummary = {
        serverProductName: HPE_NIMBLE_PROBE_COLLECTOR.serverProductName,
        serverVersion: parsed.identity.osVersion || "v1",
        apiVersion: "v1",
        arrays: [arraySummary],
        resourceCount: 1,
        datapointCount: built.datapointCount,
        warnings: [],
      };

      return {
        storageArrayConnectionId: job.storageArrayConnectionId,
        settingsVersion: job.settingsVersion,
        collectedAt: startedAt.toISOString(),
        status: "Succeeded",
        summary,
        resourceMetrics: [built.resourceMetric],
        durationInMs: Math.max(
          0,
          this.dependencies.now().getTime() - startedAtMs,
        ),
      };
    } catch (error: unknown) {
      const classified: ClassifiedStorageArrayError = this.classify(error, job);
      return {
        storageArrayConnectionId: job.storageArrayConnectionId,
        settingsVersion: job.settingsVersion,
        collectedAt: startedAt.toISOString(),
        status: "Failed",
        errorCode: classified.code,
        errorMessage: classified.message,
        presentedCertificate: classified.presentedCertificate,
        durationInMs: Math.max(
          0,
          this.dependencies.now().getTime() - startedAtMs,
        ),
      };
    } finally {
      if (session) {
        await session.client.logout();
        session.close();
      }
    }
  }
}

const defaultHpeNimblePoller: HpeNimblePoller = new HpeNimblePoller();

export default defaultHpeNimblePoller;
