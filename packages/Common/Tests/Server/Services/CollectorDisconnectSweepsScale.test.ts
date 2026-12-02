import CephClusterService from "../../../Server/Services/CephClusterService";
import CloudResourceService, {
  CLOUD_ENVIRONMENT_DISCONNECTED_MINUTES,
} from "../../../Server/Services/CloudResourceService";
import DockerHostService from "../../../Server/Services/DockerHostService";
import DockerSwarmClusterService from "../../../Server/Services/DockerSwarmClusterService";
import HostService from "../../../Server/Services/HostService";
import IoTFleetService from "../../../Server/Services/IoTFleetService";
import KubernetesClusterService from "../../../Server/Services/KubernetesClusterService";
import OpenStackCloudService from "../../../Server/Services/OpenStackCloudService";
import PodmanHostService from "../../../Server/Services/PodmanHostService";
import ProxmoxClusterService from "../../../Server/Services/ProxmoxClusterService";
import RumApplicationService from "../../../Server/Services/RumApplicationService";
import ServerlessFunctionService from "../../../Server/Services/ServerlessFunctionService";
import StorageArrayService from "../../../Server/Services/StorageArrayService";
import VMwareVCenterService from "../../../Server/Services/VMwareVCenterService";
import XcpNgPoolService from "../../../Server/Services/XcpNgPoolService";
import ReceivingCoverage from "../../../Server/Utils/Telemetry/ReceivingCoverage";
import { CloudResourceKind } from "../../../Types/Cloud/CloudResourceKind";
import { RUM_APPLICATION_NO_RECENT_TRAFFIC_AFTER_MINUTES } from "../../../Types/Rum/RumApplicationStatus";
import { SERVERLESS_FUNCTION_NO_RECENT_INVOCATIONS_AFTER_MINUTES } from "../../../Types/Serverless/ServerlessFunctionStatus";
import { afterEach, describe, expect, test } from "@jest/globals";

/*
 * Regression suite for issues #12030 and #12047: all 15 collector disconnect
 * sweepers must use a single atomic conditional bulk UPDATE instead of an
 * unpaginated `findBy({ limit: LIMIT_MAX })` + sequential `updateOneById` loop.
 *
 * This guarantees:
 *   1. No 1,000-row ceiling (no LIMIT clause in the SQL UPDATE).
 *   2. Single round-trip per sweep instead of 1 + N sequential queries.
 *   3. No TOCTOU race overwriting a freshly arriving heartbeat, because the
 *      `otelCollectorStatus = 'connected' AND lastSeenAt < cutoff` predicate
 *      is checked atomically inside Postgres.
 */

const CUTOFF: Date = new Date("2026-12-02T10:00:00.000Z");

interface CollectorSweeperCase {
  name: string;
  tableName: string;
  expectedSilenceMinutes: number;
  expectedParams: Array<unknown>;
  extraWhereFragment?: string | undefined;
  skipUpdatedAt?: boolean | undefined;
  service: {
    getRepository: () => unknown;
    findBy: (...args: Array<unknown>) => Promise<unknown>;
    updateOneById: (...args: Array<unknown>) => Promise<unknown>;
  };
  run: () => Promise<void>;
}

const COLLECTOR_SWEEPERS: Array<CollectorSweeperCase> = [
  {
    name: "HostService.markDisconnectedHosts",
    tableName: "Host",
    expectedSilenceMinutes: 15,
    expectedParams: [CUTOFF],
    service: HostService as unknown as CollectorSweeperCase["service"],
    run: (): Promise<void> => {
      return HostService.markDisconnectedHosts();
    },
  },
  {
    name: "KubernetesClusterService.markDisconnectedClusters",
    tableName: "KubernetesCluster",
    expectedSilenceMinutes: 15,
    expectedParams: [CUTOFF],
    service:
      KubernetesClusterService as unknown as CollectorSweeperCase["service"],
    run: (): Promise<void> => {
      return KubernetesClusterService.markDisconnectedClusters();
    },
  },
  {
    name: "DockerHostService.markDisconnectedHosts",
    tableName: "DockerHost",
    expectedSilenceMinutes: 15,
    expectedParams: [CUTOFF],
    service: DockerHostService as unknown as CollectorSweeperCase["service"],
    run: (): Promise<void> => {
      return DockerHostService.markDisconnectedHosts();
    },
  },
  {
    name: "PodmanHostService.markDisconnectedHosts",
    tableName: "PodmanHost",
    expectedSilenceMinutes: 15,
    expectedParams: [CUTOFF],
    service: PodmanHostService as unknown as CollectorSweeperCase["service"],
    run: (): Promise<void> => {
      return PodmanHostService.markDisconnectedHosts();
    },
  },
  {
    name: "CephClusterService.markDisconnectedClusters",
    tableName: "CephCluster",
    expectedSilenceMinutes: 15,
    expectedParams: [CUTOFF],
    service: CephClusterService as unknown as CollectorSweeperCase["service"],
    run: (): Promise<void> => {
      return CephClusterService.markDisconnectedClusters();
    },
  },
  {
    name: "StorageArrayService.markDisconnectedArrays",
    tableName: "StorageArray",
    expectedSilenceMinutes: 15,
    expectedParams: [CUTOFF],
    service: StorageArrayService as unknown as CollectorSweeperCase["service"],
    run: (): Promise<void> => {
      return StorageArrayService.markDisconnectedArrays();
    },
  },
  {
    name: "CloudResourceService.markDisconnectedResources",
    tableName: "CloudResource",
    expectedSilenceMinutes: CLOUD_ENVIRONMENT_DISCONNECTED_MINUTES,
    expectedParams: [CloudResourceKind.Environment, CUTOFF],
    extraWhereFragment: '"cloudResourceKind" = $1',
    service: CloudResourceService as unknown as CollectorSweeperCase["service"],
    run: (): Promise<void> => {
      return CloudResourceService.markDisconnectedResources();
    },
  },
  {
    name: "ServerlessFunctionService.markDisconnectedFunctions",
    tableName: "ServerlessFunction",
    expectedSilenceMinutes:
      SERVERLESS_FUNCTION_NO_RECENT_INVOCATIONS_AFTER_MINUTES,
    expectedParams: [CUTOFF],
    service:
      ServerlessFunctionService as unknown as CollectorSweeperCase["service"],
    run: (): Promise<void> => {
      return ServerlessFunctionService.markDisconnectedFunctions();
    },
  },
  {
    name: "VMwareVCenterService.markDisconnectedVCenters",
    tableName: "VMwareVCenter",
    expectedSilenceMinutes: 15,
    expectedParams: [CUTOFF],
    service: VMwareVCenterService as unknown as CollectorSweeperCase["service"],
    run: (): Promise<void> => {
      return VMwareVCenterService.markDisconnectedVCenters();
    },
  },
  {
    name: "ProxmoxClusterService.markDisconnectedClusters",
    tableName: "ProxmoxCluster",
    expectedSilenceMinutes: 15,
    expectedParams: [CUTOFF],
    service:
      ProxmoxClusterService as unknown as CollectorSweeperCase["service"],
    run: (): Promise<void> => {
      return ProxmoxClusterService.markDisconnectedClusters();
    },
  },
  {
    name: "XcpNgPoolService.markDisconnectedPools",
    tableName: "XcpNgPool",
    expectedSilenceMinutes: 15,
    expectedParams: [CUTOFF],
    service: XcpNgPoolService as unknown as CollectorSweeperCase["service"],
    run: (): Promise<void> => {
      return XcpNgPoolService.markDisconnectedPools();
    },
  },
  {
    name: "OpenStackCloudService.markDisconnectedClouds",
    tableName: "OpenStackCloud",
    expectedSilenceMinutes: 15,
    expectedParams: [CUTOFF],
    service:
      OpenStackCloudService as unknown as CollectorSweeperCase["service"],
    run: (): Promise<void> => {
      return OpenStackCloudService.markDisconnectedClouds();
    },
  },
  {
    name: "DockerSwarmClusterService.markDisconnectedClusters",
    tableName: "DockerSwarmCluster",
    expectedSilenceMinutes: 15,
    expectedParams: [CUTOFF],
    service:
      DockerSwarmClusterService as unknown as CollectorSweeperCase["service"],
    run: (): Promise<void> => {
      return DockerSwarmClusterService.markDisconnectedClusters();
    },
  },
  {
    name: "IoTFleetService.markDisconnectedFleets",
    tableName: "IoTFleet",
    expectedSilenceMinutes: 15,
    expectedParams: [CUTOFF],
    service: IoTFleetService as unknown as CollectorSweeperCase["service"],
    run: (): Promise<void> => {
      return IoTFleetService.markDisconnectedFleets();
    },
  },
  {
    name: "RumApplicationService.markDisconnectedApplications",
    tableName: "RumApplication",
    expectedSilenceMinutes: RUM_APPLICATION_NO_RECENT_TRAFFIC_AFTER_MINUTES,
    expectedParams: [CUTOFF],
    skipUpdatedAt: true,
    service:
      RumApplicationService as unknown as CollectorSweeperCase["service"],
    run: (): Promise<void> => {
      return RumApplicationService.markDisconnectedApplications();
    },
  },
];

afterEach(() => {
  jest.restoreAllMocks();
});

describe("Collector disconnect sweepers execute single unbounded bulk UPDATEs (#12030, #12047)", () => {
  test("covers all 15 collector disconnect sweepers", () => {
    expect(COLLECTOR_SWEEPERS).toHaveLength(15);
  });

  test.each(
    COLLECTOR_SWEEPERS.map(
      (sweeper: CollectorSweeperCase): [string, CollectorSweeperCase] => {
        return [sweeper.name, sweeper];
      },
    ),
  )(
    "%s runs one atomic bulk UPDATE with no LIMIT_MAX cap and no findBy/updateOneById loop",
    async (_name: string, sweeper: CollectorSweeperCase) => {
      const cutoffSpy: jest.SpyInstance = jest
        .spyOn(ReceivingCoverage, "getSilenceCutoff")
        .mockResolvedValue(CUTOFF);

      const query: jest.Mock<
        Promise<unknown>,
        [string, Array<unknown>]
      > = jest.fn(
        async (_sql: string, _params: Array<unknown>): Promise<unknown> => {
          return [];
        },
      );

      jest.spyOn(sweeper.service, "getRepository").mockReturnValue({
        manager: { query },
      });

      const findBySpy: jest.SpyInstance = jest.spyOn(sweeper.service, "findBy");
      const updateOneByIdSpy: jest.SpyInstance = jest.spyOn(
        sweeper.service,
        "updateOneById",
      );

      await sweeper.run();

      expect(cutoffSpy).toHaveBeenCalledWith({
        silenceInMinutes: sweeper.expectedSilenceMinutes,
      });
      expect(findBySpy).not.toHaveBeenCalled();
      expect(updateOneByIdSpy).not.toHaveBeenCalled();
      expect(query).toHaveBeenCalledTimes(1);

      const sql: string = query.mock.calls[0]![0];
      const params: Array<unknown> = query.mock.calls[0]![1];

      expect(sql).toContain(`UPDATE "${sweeper.tableName}"`);
      expect(sql).toContain(`SET "otelCollectorStatus" = 'disconnected'`);
      if (sweeper.skipUpdatedAt) {
        expect(sql).not.toContain(`"updatedAt"`);
      } else {
        expect(sql).toContain(`"updatedAt" = CURRENT_TIMESTAMP`);
      }
      expect(sql).toContain(`"otelCollectorStatus" = 'connected'`);
      expect(sql).toContain(`"deletedAt" IS NULL`);
      expect(sql).not.toMatch(/\bLIMIT\b/i);

      if (sweeper.extraWhereFragment) {
        expect(sql).toContain(sweeper.extraWhereFragment);
        expect(sql).toContain(`"lastSeenAt" < $2`);
      } else {
        expect(sql).toContain(`"lastSeenAt" < $1`);
      }

      expect(params).toEqual(sweeper.expectedParams);
    },
  );
});
