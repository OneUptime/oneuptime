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
import HpeWsapiClient, {
  HpeWsapiHttpError,
  HpeWsapiNotRestApiError,
  HpeWsapiVersion,
} from "./HpeWsapiClient";
import HpeWsapiOtlpBuilder, {
  BuiltHpeWsapiResource,
} from "./HpeWsapiOtlpBuilder";
import {
  HpeWsapiAlert,
  HpeWsapiArrayPerf,
  HpeWsapiArrayReading,
  HpeWsapiCapacity,
  HpeWsapiCpg,
  HpeWsapiDisk,
  HpeWsapiHost,
  HpeWsapiNode,
  HpeWsapiPort,
  HpeWsapiPortPerf,
  HpeWsapiRemoteCopyGroup,
  HpeWsapiSystem,
  HpeWsapiVolume,
  HpeWsapiVolumePerf,
  countVlunsByHost,
  readAlert,
  readCapacity,
  readCpg,
  readCpuStatistics,
  readDisk,
  readHost,
  readNodes,
  readPort,
  readPortStatistics,
  readRemoteCopyGroup,
  readSystem,
  readVlunStatistics,
  readVolume,
} from "./HpeWsapiReading";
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
import HPE_WSAPI_PROBE_COLLECTOR from "Common/Types/StorageArray/Platforms/HPE/Wsapi/HpeWsapiProbeCollector";
import {
  HPE_WSAPI_DISK_KIND,
  HPE_WSAPI_ENDPOINTS,
  HPE_WSAPI_NODE_KIND,
  HPE_WSAPI_PORT_KIND,
  HpeWsapiKind,
} from "Common/Types/StorageArray/Platforms/HPE/Wsapi/HpeWsapiSeries";
import StorageArrayResourceKind from "Common/Types/StorageArray/StorageArrayResourceKind";
import StorageArrayConnectionAddress, {
  StorageArrayAddress,
  StorageArrayAddressResult,
} from "Common/Utils/StorageArray/StorageArrayConnectionAddress";

/*
 * HPE 3PAR / PRIMERA / ALLETRA 9000 (WSAPI) POLLER (#11842).
 *
 * Connects directly to an HPE array's native WSAPI (`/api/v1`) over pinned,
 * SSRF-checked HTTPS, authenticates with a read-only `browse` user, reads
 * system info, capacity, CPGs, virtual volumes, hosts, VLUNs, controller
 * nodes, physical drives, ports, Remote Copy groups, open alerts and System
 * Reporter performance, and ALWAYS deletes its WSAPI session key on exit.
 *
 * Older 3PAR OS releases that do not expose optional endpoints (`/nodes`,
 * `/physicaldisks`, `/alerts`, `/remotecopygroups`, or System Reporter) are
 * handled gracefully with clear informational warnings rather than failing.
 */

export const HPE_WSAPI_MAX_VOLUMES_PER_ARRAY: number = 10_000;
export const HPE_WSAPI_MAX_ALERTS_PER_ARRAY: number = 500;
export const HPE_WSAPI_COLLECTION_TIMEOUT_IN_MS: number = 5 * 60_000;
export const HPE_WSAPI_TEST_TIMEOUT_IN_MS: number = 60_000;

interface ConnectedSession {
  client: HpeWsapiClient;
  address: StorageArrayAddress;
  version: HpeWsapiVersion;
  close: () => void;
}

function isStatus(error: unknown, ...statuses: Array<number>): boolean {
  return error instanceof HpeWsapiHttpError && statuses.includes(error.status);
}

function describeError(error: unknown): string {
  if (error instanceof HpeWsapiHttpError) {
    return error.serverMessage || `HTTP ${error.status}`;
  }
  return error instanceof Error ? error.message : String(error);
}

export class HpeWsapiPoller implements StorageArrayPoller {
  public readonly storageSystem: string =
    HPE_WSAPI_PROBE_COLLECTOR.storageSystem;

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
      options?.collectionTimeoutInMs ?? HPE_WSAPI_COLLECTION_TIMEOUT_IN_MS;
    this.testTimeoutInMs =
      options?.testTimeoutInMs ?? HPE_WSAPI_TEST_TIMEOUT_IN_MS;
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
        HPE_WSAPI_PROBE_COLLECTOR,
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

    const client: HpeWsapiClient = new HpeWsapiClient({
      transport: handle.transport,
    });

    try {
      let version: HpeWsapiVersion;
      try {
        version = await client.getVersion();
      } catch (error: unknown) {
        if (
          error instanceof HpeWsapiNotRestApiError ||
          isStatus(error, 404, 405)
        ) {
          throw new StorageArrayCollectionError(
            StorageArrayCollectionErrorCode.NotManagementServer,
            `${address.host}:${address.port} did not answer as HPE WSAPI (/api/v1): ${describeError(error)}`,
          );
        }
        throw error;
      }

      if (version.major < 1) {
        throw new StorageArrayCollectionError(
          StorageArrayCollectionErrorCode.UnsupportedVersion,
          `HPE WSAPI version ${version.version} is not supported (WSAPI v1 or later is required).`,
        );
      }

      try {
        await client.login(data.username, data.password);
      } catch (error: unknown) {
        if (isStatus(error, 401, 403)) {
          throw new StorageArrayCollectionError(
            StorageArrayCollectionErrorCode.InvalidLogin,
            `HPE WSAPI at ${address.host}:${address.port} refused login for user "${data.username}".`,
          );
        }
        if (error instanceof HpeWsapiNotRestApiError || isStatus(error, 404)) {
          throw new StorageArrayCollectionError(
            StorageArrayCollectionErrorCode.NotManagementServer,
            `${address.host}:${address.port} did not accept WSAPI credentials at /api/v1/credentials: ${describeError(error)}`,
          );
        }
        throw error;
      }

      return {
        client,
        address,
        version,
        close: handle.close,
      };
    } catch (error: unknown) {
      await client.logout();
      handle.close();
      throw error;
    }
  }

  private async readSystemRequired(
    client: HpeWsapiClient,
    address: StorageArrayAddress,
    username: string,
  ): Promise<HpeWsapiSystem> {
    let raw: JSONObject;
    try {
      raw = await client.getSystem();
    } catch (error: unknown) {
      if (isStatus(error, 403)) {
        throw new StorageArrayCollectionError(
          StorageArrayCollectionErrorCode.MissingRole,
          `User "${username}" logged in to ${address.host}:${address.port} but was denied GET /api/v1/system. Assign the browse role.`,
        );
      }
      if (isStatus(error, 401)) {
        throw new StorageArrayCollectionError(
          StorageArrayCollectionErrorCode.InvalidLogin,
          `WSAPI session for "${username}" was rejected by ${address.host}:${address.port}.`,
        );
      }
      throw error;
    }

    const system: HpeWsapiSystem | null = readSystem(raw);
    if (!system) {
      throw new StorageArrayCollectionError(
        StorageArrayCollectionErrorCode.NoArrays,
        `GET /api/v1/system at ${address.host}:${address.port} returned no array serial number or name.`,
      );
    }
    return system;
  }

  private async readOptional<T>(
    label: string,
    warnings: Array<string>,
    fn: () => Promise<T>,
  ): Promise<{ ok: true; value: T } | { ok: false }> {
    try {
      return { ok: true, value: await fn() };
    } catch (error: unknown) {
      if (isStatus(error, 403)) {
        warnings.push(
          `Could not read ${label}: account lacks permission (HTTP 403).`,
        );
      } else if (isStatus(error, 404, 501)) {
        warnings.push(
          `${label} is not exposed by this array's WSAPI version (HTTP ${
            (error as HpeWsapiHttpError).status
          }).`,
        );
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
        HPE_WSAPI_PROBE_COLLECTOR,
      );
    const host: string = normalized.address?.host || data.address;
    const port: number =
      normalized.address?.port || HPE_WSAPI_PROBE_COLLECTOR.defaultPort;

    if (error instanceof HpeWsapiHttpError) {
      return {
        code: StorageArrayCollectionErrorCode.ApiError,
        message: error.message,
      };
    }

    if (error instanceof HpeWsapiNotRestApiError) {
      return {
        code: StorageArrayCollectionErrorCode.NotManagementServer,
        message: error.message,
      };
    }

    return classifyStorageArrayError(error, {
      host,
      port,
      username: data.username,
      serverName: HPE_WSAPI_PROBE_COLLECTOR.serverShortName,
    });
  }

  private assertWithinBudget(startedAtMs: number, budgetMs: number): void {
    if (this.dependencies.now().getTime() - startedAtMs > budgetMs) {
      throw new StorageArrayCollectionError(
        StorageArrayCollectionErrorCode.TimedOut,
        `Reading the HPE array took longer than ${Math.round(budgetMs / 1000)} seconds.`,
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
      const system: HpeWsapiSystem = await this.readSystemRequired(
        session.client,
        session.address,
        job.username,
      );

      const arrayWarnings: Array<string> = [];
      const counts: Record<string, number> = {};

      const cpgsResult: { ok: true; value: Array<JSONObject> } | { ok: false } =
        await this.readOptional("CPGs", arrayWarnings, async () => {
          return await session!.client.getCpgs();
        });
      if (cpgsResult.ok) {
        counts[HpeWsapiKind.Cpg] = cpgsResult.value
          .map(readCpg)
          .filter(Boolean).length;
      }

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
        const emptyPerf: Map<string, HpeWsapiVolumePerf> = new Map();
        counts[StorageArrayResourceKind.Volume] = volumesResult.value
          .slice(0, HPE_WSAPI_MAX_VOLUMES_PER_ARRAY)
          .map((raw: JSONObject) => {
            return readVolume(raw, emptyPerf);
          })
          .filter(Boolean).length;
      }

      const hostsResult:
        | { ok: true; value: Array<JSONObject> }
        | { ok: false } = await this.readOptional(
        "hosts",
        arrayWarnings,
        async () => {
          return await session!.client.getHosts();
        },
      );
      if (hostsResult.ok) {
        counts[StorageArrayResourceKind.Host] = hostsResult.value.length;
      }

      const portsResult:
        | { ok: true; value: Array<JSONObject> }
        | { ok: false } = await this.readOptional(
        "ports",
        arrayWarnings,
        async () => {
          return await session!.client.getPorts();
        },
      );
      if (portsResult.ok) {
        counts[HPE_WSAPI_PORT_KIND] = portsResult.value.length;
      }

      // Probe System Reporter availability without failing the connection test.
      let isPerformanceCollected: boolean = false;
      const perfWarnings: Array<string> = [];
      const vlunStats: { ok: true; value: JSONObject } | { ok: false } =
        await this.readOptional(
          "System Reporter VLUN statistics",
          perfWarnings,
          async () => {
            return await session!.client.getVlunStatistics();
          },
        );
      if (vlunStats.ok) {
        isPerformanceCollected = true;
      } else {
        const cpuStats: { ok: true; value: JSONObject } | { ok: false } =
          await this.readOptional(
            "System Reporter CPU statistics",
            perfWarnings,
            async () => {
              return await session!.client.getCpuStatistics();
            },
          );
        if (cpuStats.ok) {
          isPerformanceCollected = true;
        } else {
          arrayWarnings.push(
            "System Reporter performance endpoints were unavailable; inventory and capacity will still be collected.",
          );
        }
      }

      this.assertWithinBudget(startedAtMs, this.testTimeoutInMs);

      const arraySummary: StorageArrayCollectionArraySummary = {
        id: system.identifier,
        model: system.model || undefined,
        osVersion: system.systemVersion || undefined,
        isLocal: true,
        isCollected: true,
        isPerformanceCollected,
        counts,
        warnings: arrayWarnings,
      };

      const summary: StorageArrayCollectionSummary = {
        serverProductName: HPE_WSAPI_PROBE_COLLECTOR.serverProductName,
        serverVersion: session.version.version,
        apiVersion: session.version.version,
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
      const system: HpeWsapiSystem = await this.readSystemRequired(
        session.client,
        session.address,
        job.username,
      );

      const arrayWarnings: Array<string> = [];
      const listedEndpoints: Array<string> = [];

      // ---- Capacity ----
      const rawCapacityRes: { ok: true; value: JSONObject } | { ok: false } =
        await this.readOptional("overall capacity", arrayWarnings, async () => {
          return await session!.client.getCapacity();
        });
      const capacity: HpeWsapiCapacity = readCapacity(
        rawCapacityRes.ok ? rawCapacityRes.value : null,
        system,
      );

      this.assertWithinBudget(startedAtMs, this.collectionTimeoutInMs);

      // ---- System Reporter Performance (optional; degrades cleanly) ----
      const perfWarnings: Array<string> = [];
      const vlunStatsRes: { ok: true; value: JSONObject } | { ok: false } =
        await this.readOptional(
          "System Reporter VLUN statistics",
          perfWarnings,
          async () => {
            return await session!.client.getVlunStatistics();
          },
        );
      const portStatsRes: { ok: true; value: JSONObject } | { ok: false } =
        await this.readOptional(
          "System Reporter port statistics",
          perfWarnings,
          async () => {
            return await session!.client.getPortStatistics();
          },
        );
      const cpuStatsRes: { ok: true; value: JSONObject } | { ok: false } =
        await this.readOptional(
          "System Reporter CPU statistics",
          perfWarnings,
          async () => {
            return await session!.client.getCpuStatistics();
          },
        );

      const vlunPerf: {
        byVolume: Map<string, HpeWsapiVolumePerf>;
        arrayPerf: HpeWsapiArrayPerf | null;
      } = readVlunStatistics(vlunStatsRes.ok ? vlunStatsRes.value : null);
      const portPerf: Map<string, HpeWsapiPortPerf> = readPortStatistics(
        portStatsRes.ok ? portStatsRes.value : null,
      );
      const cpuPerf: {
        byNode: Map<string, number>;
        peakCpuPercent: number | null;
      } = readCpuStatistics(cpuStatsRes.ok ? cpuStatsRes.value : null);

      const isPerformanceCollected: boolean =
        vlunStatsRes.ok || portStatsRes.ok || cpuStatsRes.ok;
      if (!isPerformanceCollected) {
        arrayWarnings.push(
          "System Reporter performance endpoints were unavailable; inventory and capacity were collected without performance charts.",
        );
      }

      this.assertWithinBudget(startedAtMs, this.collectionTimeoutInMs);

      // ---- CPGs ----
      let cpgs: Array<HpeWsapiCpg> = [];
      const rawCpgs: { ok: true; value: Array<JSONObject> } | { ok: false } =
        await this.readOptional("CPGs", arrayWarnings, async () => {
          return await session!.client.getCpgs();
        });
      if (rawCpgs.ok) {
        cpgs = rawCpgs.value
          .map(readCpg)
          .filter((item: HpeWsapiCpg | null): item is HpeWsapiCpg => {
            return item !== null;
          });
        listedEndpoints.push(HPE_WSAPI_ENDPOINTS.cpgs);
      }

      // ---- Volumes ----
      let volumes: Array<HpeWsapiVolume> = [];
      const rawVolumes: { ok: true; value: Array<JSONObject> } | { ok: false } =
        await this.readOptional("volumes", arrayWarnings, async () => {
          return await session!.client.getVolumes();
        });
      if (rawVolumes.ok) {
        const sliced: Array<JSONObject> = rawVolumes.value.slice(
          0,
          HPE_WSAPI_MAX_VOLUMES_PER_ARRAY,
        );
        if (rawVolumes.value.length > HPE_WSAPI_MAX_VOLUMES_PER_ARRAY) {
          arrayWarnings.push(
            `Volume list capped at ${HPE_WSAPI_MAX_VOLUMES_PER_ARRAY} of ${rawVolumes.value.length} volumes.`,
          );
        }
        volumes = sliced
          .map((item: JSONObject): HpeWsapiVolume | null => {
            return readVolume(item, vlunPerf.byVolume);
          })
          .filter((item: HpeWsapiVolume | null): item is HpeWsapiVolume => {
            return item !== null;
          });
        if (rawVolumes.value.length <= HPE_WSAPI_MAX_VOLUMES_PER_ARRAY) {
          listedEndpoints.push(HPE_WSAPI_ENDPOINTS.volumes);
        }
      }

      // ---- Hosts & VLUNs ----
      const rawVluns: { ok: true; value: Array<JSONObject> } | { ok: false } =
        await this.readOptional("VLUNs", arrayWarnings, async () => {
          return await session!.client.getVluns();
        });
      const vlunCounts: Map<string, number> = rawVluns.ok
        ? countVlunsByHost(rawVluns.value)
        : new Map();

      let hosts: Array<HpeWsapiHost> = [];
      const rawHosts: { ok: true; value: Array<JSONObject> } | { ok: false } =
        await this.readOptional("hosts", arrayWarnings, async () => {
          return await session!.client.getHosts();
        });
      if (rawHosts.ok) {
        hosts = rawHosts.value
          .map((item: JSONObject): HpeWsapiHost | null => {
            return readHost(item, vlunCounts);
          })
          .filter((item: HpeWsapiHost | null): item is HpeWsapiHost => {
            return item !== null;
          });
        listedEndpoints.push(HPE_WSAPI_ENDPOINTS.hosts);
      }

      this.assertWithinBudget(startedAtMs, this.collectionTimeoutInMs);

      // ---- Controller Nodes (falls back cleanly to /api/v1/system) ----
      const nodeWarnings: Array<string> = [];
      const rawNodes: { ok: true; value: Array<JSONObject> } | { ok: false } =
        await this.readOptional("controller nodes", nodeWarnings, async () => {
          return await session!.client.getNodes();
        });
      const nodes: Array<HpeWsapiNode> = readNodes(
        rawNodes.ok ? rawNodes.value : null,
        system,
        cpuPerf.byNode,
      );
      if (nodes.length > 0 || rawNodes.ok) {
        listedEndpoints.push(HPE_WSAPI_ENDPOINTS.nodes);
      }

      // ---- Physical Disks (optional on older 3PAR OS) ----
      let disks: Array<HpeWsapiDisk> = [];
      const rawDisks: { ok: true; value: Array<JSONObject> } | { ok: false } =
        await this.readOptional("physical disks", arrayWarnings, async () => {
          return await session!.client.getPhysicalDisks();
        });
      if (rawDisks.ok) {
        disks = rawDisks.value
          .map(readDisk)
          .filter((item: HpeWsapiDisk | null): item is HpeWsapiDisk => {
            return item !== null;
          });
        listedEndpoints.push(HPE_WSAPI_ENDPOINTS.disks);
      }

      // ---- Ports ----
      let ports: Array<HpeWsapiPort> = [];
      const rawPorts: { ok: true; value: Array<JSONObject> } | { ok: false } =
        await this.readOptional("ports", arrayWarnings, async () => {
          return await session!.client.getPorts();
        });
      if (rawPorts.ok) {
        ports = rawPorts.value
          .map((item: JSONObject): HpeWsapiPort | null => {
            return readPort(item, portPerf);
          })
          .filter((item: HpeWsapiPort | null): item is HpeWsapiPort => {
            return item !== null;
          });
        listedEndpoints.push(HPE_WSAPI_ENDPOINTS.ports);
      }

      // ---- Remote Copy Groups (optional) ----
      let remoteCopyGroups: Array<HpeWsapiRemoteCopyGroup> = [];
      const rawRcg: { ok: true; value: Array<JSONObject> } | { ok: false } =
        await this.readOptional(
          "Remote Copy groups",
          arrayWarnings,
          async () => {
            return await session!.client.getRemoteCopyGroups();
          },
        );
      if (rawRcg.ok) {
        remoteCopyGroups = rawRcg.value
          .map(readRemoteCopyGroup)
          .filter(
            (
              item: HpeWsapiRemoteCopyGroup | null,
            ): item is HpeWsapiRemoteCopyGroup => {
              return item !== null;
            },
          );
        listedEndpoints.push(HPE_WSAPI_ENDPOINTS.remoteCopyGroups);
      }

      // ---- Alerts (optional on older 3PAR OS) ----
      let alerts: Array<HpeWsapiAlert> = [];
      const rawAlerts: { ok: true; value: Array<JSONObject> } | { ok: false } =
        await this.readOptional("alerts", arrayWarnings, async () => {
          return await session!.client.getAlerts();
        });
      if (rawAlerts.ok) {
        alerts = rawAlerts.value
          .map(readAlert)
          .filter((item: HpeWsapiAlert | null): item is HpeWsapiAlert => {
            return item !== null;
          })
          .slice(0, HPE_WSAPI_MAX_ALERTS_PER_ARRAY);
        listedEndpoints.push(HPE_WSAPI_ENDPOINTS.array);
      }

      this.assertWithinBudget(startedAtMs, this.collectionTimeoutInMs);

      const reading: HpeWsapiArrayReading = {
        wsapiVersion: session.version.version,
        system,
        capacity,
        cpgs,
        volumes,
        hosts,
        nodes,
        disks,
        ports,
        remoteCopyGroups,
        alerts,
        arrayPerf: vlunPerf.arrayPerf,
        peakCpuPercent: cpuPerf.peakCpuPercent,
        isPerformanceCollected,
        listedEndpoints,
      };

      const built: BuiltHpeWsapiResource = HpeWsapiOtlpBuilder.build({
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
        id: system.identifier,
        model: system.model || undefined,
        osVersion: system.systemVersion || undefined,
        isLocal: true,
        isCollected: true,
        isPerformanceCollected,
        counts: {
          [HpeWsapiKind.Cpg]: cpgs.length,
          [StorageArrayResourceKind.Volume]: volumes.length,
          [StorageArrayResourceKind.Host]: hosts.length,
          [HPE_WSAPI_NODE_KIND]: nodes.length,
          [HPE_WSAPI_DISK_KIND]: disks.length,
          [HPE_WSAPI_PORT_KIND]: ports.length,
          [HpeWsapiKind.RemoteCopyGroup]: remoteCopyGroups.length,
        },
        warnings: arrayWarnings,
      };

      const summary: StorageArrayCollectionSummary = {
        serverProductName: HPE_WSAPI_PROBE_COLLECTOR.serverProductName,
        serverVersion: session.version.version,
        apiVersion: session.version.version,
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

const defaultHpeWsapiPoller: HpeWsapiPoller = new HpeWsapiPoller();

export default defaultHpeWsapiPoller;
