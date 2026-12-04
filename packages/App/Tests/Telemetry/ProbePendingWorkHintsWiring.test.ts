import { mockRouter } from "Common/Tests/Server/API/Helpers";
import Response from "Common/Server/Utils/Response";
import ProbePendingWorkHints from "Common/Server/Utils/Probe/ProbePendingWorkHints";
import {
  ALL_PROBE_PENDING_WORK_FEATURES,
  ProbePendingWorkFeature,
} from "Common/Types/Probe/ProbePendingWork";
import MonitorTestService from "Common/Server/Services/MonitorTestService";
import NetworkDeviceService from "Common/Server/Services/NetworkDeviceService";
import NetworkDeviceDiscoveryScanService from "Common/Server/Services/NetworkDeviceDiscoveryScanService";
import NetworkDeviceDiagnosticService from "Common/Server/Services/NetworkDeviceDiagnosticService";
import PacketCaptureService from "Common/Server/Services/PacketCaptureService";
import VMwareVCenterService from "Common/Server/Services/VMwareVCenterService";
import VMwareVCenterConnectionTestService from "Common/Server/Services/VMwareVCenterConnectionTestService";
import XcpNgConnectionService from "Common/Server/Services/XcpNgConnectionService";
import XcpNgConnectionTestService from "Common/Server/Services/XcpNgConnectionTestService";
import StorageArrayConnectionService from "Common/Server/Services/StorageArrayConnectionService";
import StorageArrayConnectionTestService from "Common/Server/Services/StorageArrayConnectionTestService";
import OpenStackCloudService from "Common/Server/Services/OpenStackCloudService";
import OpenStackCloudConnectionTestService from "Common/Server/Services/OpenStackCloudConnectionTestService";
import OpenStackCloudCheckService from "Common/Server/Services/OpenStackCloudCheckService";
import DataStoreService from "Common/Server/Services/DataStoreService";
import DataSecuritySettingService from "Common/Server/Services/DataSecuritySettingService";
import DataSecurityCustomDataTypeService from "Common/Server/Services/DataSecurityCustomDataTypeService";
import {
  claimDueDataStoresForProbe,
  getNextContentScanDueAt,
} from "Common/Server/Utils/DataSecurity/DataSecurityProbeClaim";
import {
  claimDueTableHealthStoresForProbe,
  getNextTableHealthCollectionDueAt,
} from "Common/Server/Utils/DataObservability/DataObservabilityProbeClaim";
import {
  DATA_SECURITY_PROBE_WORK_ROUTE,
  PROBE_SCANNABLE_KINDS,
  getProbeClaimableKinds,
} from "Common/Server/Utils/DataSecurity/DataSecurityProbeScan";
import TelemetryIngestionDisabled from "Common/Server/Middleware/TelemetryIngestionDisabled";
import Probe from "Common/Models/DatabaseModels/Probe";
import NetworkDeviceDiscoveryScan from "Common/Models/DatabaseModels/NetworkDeviceDiscoveryScan";
import ObjectID from "Common/Types/ObjectID";
import ProbeCapability from "Common/Types/Probe/ProbeCapability";
import { JSONObject } from "Common/Types/JSON";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "Common/Server/Utils/Express";
import { DATA_OBSERVABILITY_PROBE_WORK_ROUTE } from "Common/Server/Utils/DataObservability/DataObservabilityProbeCollect";
import { VMWARE_PROBE_COLLECTION_CONCURRENCY } from "Common/Types/VMware/VMwareProbeCollection";
import { XCP_NG_PROBE_COLLECTION_CONCURRENCY } from "Common/Types/XcpNg/XcpNgProbeCollection";
import { STORAGE_ARRAY_PROBE_COLLECTION_CONCURRENCY } from "Common/Types/StorageArray/Collection/StorageArrayProbeCollection";
import { OPENSTACK_PROBE_COLLECTION_CONCURRENCY } from "Common/Types/OpenStack/OpenStackProbeCollection";
import {
  OPENSTACK_PROBE_API_CHECK_CONCURRENCY,
  OPENSTACK_PROBE_LIFECYCLE_CHECK_CONCURRENCY,
} from "Common/Types/OpenStack/OpenStackCheck";
import fs from "fs";
import path from "path";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

/*
 * Regression suite for issue #12027: verifies that every ProbePendingWorkFeature
 * work endpoint calls ProbePendingWorkHints.recordPollOutcome() on both idle
 * (hasWork=false) and active (hasWork=true) polls, while avoiding false
 * hasWork=false hints when the probe itself had 0 claim capacity (or excluded
 * in-flight scans).
 */

jest.mock("Common/Server/Utils/Express", () => {
  return {
    __esModule: true,
    default: {
      getRouter: () => {
        return mockRouter;
      },
    },
  };
});

jest.mock("Common/Server/Utils/Response", () => {
  return {
    __esModule: true,
    default: {
      sendErrorResponse: jest.fn(),
      sendJsonObjectResponse: jest.fn(),
      sendEntityArrayResponse: jest.fn(),
    },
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
    getLogAttributesFromRequest: jest.fn(() => {
      return {};
    }),
  };
});

jest.mock("../../FeatureSet/Telemetry/Middleware/ProbeAuthorization", () => {
  return {
    __esModule: true,
    default: {
      isAuthorizedServiceMiddleware: jest.fn(),
    },
  };
});

jest.mock(
  "../../FeatureSet/Telemetry/Services/Queue/TelemetryQueueService",
  () => {
    return {
      __esModule: true,
      default: {
        addMetricIngestJob: jest.fn(),
        addNetworkDeviceWalkJob: jest.fn(),
        addNetworkDeviceWalkJobBatch: jest.fn(),
      },
    };
  },
);

jest.mock("Common/Server/Services/MonitorTestService", () => {
  return {
    __esModule: true,
    default: {
      claimMonitorTestsForProbing: jest.fn(),
      findBy: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/NetworkDeviceService", () => {
  return {
    __esModule: true,
    default: {
      claimDevicesForPolling: jest.fn(),
      findBy: jest.fn(),
      getNextPollDueAt: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/NetworkDeviceOidTemplateService", () => {
  return {
    __esModule: true,
    default: {
      findBy: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/NetworkDeviceDiscoveryScanService", () => {
  return {
    __esModule: true,
    default: {
      findBy: jest.fn(),
      updateColumnsByIdWithoutHooks: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/NetworkDeviceDiagnosticService", () => {
  return {
    __esModule: true,
    default: {
      claimPendingForProbe: jest.fn(),
      findBy: jest.fn(),
      recordReport: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/PacketCaptureService", () => {
  return {
    __esModule: true,
    default: {
      findCapturesToStop: jest.fn(),
      claimPendingForProbe: jest.fn(),
      recordFailure: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/VMwareVCenterService", () => {
  return {
    __esModule: true,
    default: {
      claimForCollection: jest.fn(),
      recordCollectionReport: jest.fn(),
      getNextCollectionDueAt: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/VMwareVCenterConnectionTestService", () => {
  return {
    __esModule: true,
    default: {
      claimPendingTests: jest.fn(),
      recordTestReport: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/XcpNgConnectionService", () => {
  return {
    __esModule: true,
    default: {
      claimForCollection: jest.fn(),
      recordCollectionReport: jest.fn(),
      getNextCollectionDueAt: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/XcpNgConnectionTestService", () => {
  return {
    __esModule: true,
    default: {
      claimPendingTests: jest.fn(),
      recordTestReport: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/StorageArrayConnectionService", () => {
  return {
    __esModule: true,
    default: {
      claimForCollection: jest.fn(),
      recordCollectionReport: jest.fn(),
      getNextCollectionDueAt: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/StorageArrayConnectionTestService", () => {
  return {
    __esModule: true,
    default: {
      claimPendingTests: jest.fn(),
      recordTestReport: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/OpenStackCloudService", () => {
  return {
    __esModule: true,
    default: {
      claimForCollection: jest.fn(),
      recordCollectionReport: jest.fn(),
      getNextCollectionDueAt: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/OpenStackCloudConnectionTestService", () => {
  return {
    __esModule: true,
    default: {
      claimPendingTests: jest.fn(),
      recordTestReport: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/OpenStackCloudCheckService", () => {
  return {
    __esModule: true,
    default: {
      claimApiChecks: jest.fn(),
      claimLifecycleChecks: jest.fn(),
      recordReport: jest.fn(),
      getNextCheckDueAt: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/DataStoreService", () => {
  return {
    __esModule: true,
    default: {
      findBy: jest.fn(),
      findOneBy: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/DataSecuritySettingService", () => {
  return {
    __esModule: true,
    default: {
      getOrCreateForProject: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/DataSecurityCustomDataTypeService", () => {
  return {
    __esModule: true,
    default: {
      findBy: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Utils/DataSecurity/DataSecurityProbeClaim", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "Common/Server/Utils/DataSecurity/DataSecurityProbeClaim",
  ) as Record<string, unknown>;
  return {
    ...actual,
    __esModule: true,
    claimDueDataStoresForProbe: jest.fn(),
    getNextContentScanDueAt: jest.fn(),
    isDataStoreContentScannableByProbe: jest.fn(),
  };
});

jest.mock(
  "Common/Server/Utils/DataObservability/DataObservabilityProbeClaim",
  () => {
    return {
      __esModule: true,
      claimDueTableHealthStoresForProbe: jest.fn(),
      getNextTableHealthCollectionDueAt: jest.fn(),
      buildProbeCollectWork: jest.fn(),
    };
  },
);

jest.mock("Common/Server/Utils/Monitor/NetworkDeviceHydrationUtil", () => {
  return {
    __esModule: true,
    default: {
      snmpConfigSelect: { _id: true, hostname: true },
      resolveSnmpCredentials: jest.fn().mockResolvedValue({
        byDeviceId: new Map(),
      } as never),
      hydrateNetworkDeviceMonitors: jest
        .fn()
        .mockResolvedValue(undefined as never),
    },
  };
});

// Load all 11 routers so their routes register on mockRouter.
import "../../FeatureSet/Telemetry/API/ProbeIngest/Monitor";
import "../../FeatureSet/Telemetry/API/ProbeIngest/NetworkDevicePoll";
import "../../FeatureSet/Telemetry/API/ProbeIngest/DiscoveryScan";
import "../../FeatureSet/Telemetry/API/ProbeIngest/NetworkDeviceDiagnostic";
import "../../FeatureSet/Telemetry/API/ProbeIngest/PacketCapture";
import "../../FeatureSet/Telemetry/API/ProbeIngest/VMwareCollection";
import "../../FeatureSet/Telemetry/API/ProbeIngest/XcpNgCollection";
import "../../FeatureSet/Telemetry/API/ProbeIngest/StorageArrayCollection";
import "../../FeatureSet/Telemetry/API/ProbeIngest/OpenStackCollection";
import "../../FeatureSet/Telemetry/API/ProbeIngest/OpenStackChecks";
import "../../FeatureSet/Telemetry/API/ProbeIngest/DataSecurity";
import "../../FeatureSet/Telemetry/API/ProbeIngest/DataObservability";

function makeRequest(probeId: ObjectID, body: JSONObject = {}): ExpressRequest {
  return {
    probe: new Probe(probeId),
    body,
  } as unknown as ExpressRequest;
}

async function invokeHandler(
  uri: string,
  probeId: ObjectID,
  body: JSONObject = {},
): Promise<void> {
  const next: NextFunction = jest.fn() as unknown as NextFunction;
  await mockRouter
    .match("post", uri)
    .handlerFunction(
      makeRequest(probeId, body),
      {} as unknown as ExpressResponse,
      next,
    );
  expect(next).not.toHaveBeenCalled();
}

// An empty poll's hint is written once its due-time read settles.
async function flushPromises(): Promise<void> {
  for (let i: number = 0; i < 10; i++) {
    await Promise.resolve();
  }
}

/*
 * A periodic route that claimed nothing: it reads when the probe's next
 * work comes due, from the time the poll started, and records that with
 * the empty outcome (#12300).
 */
async function expectEmptyPollWithNextDue(data: {
  recordSpy: SpyInstance<typeof ProbePendingWorkHints.recordPollOutcome>;
  readNextDueAt: jest.Mock;
  probeId: ObjectID;
  feature: ProbePendingWorkFeature;
  nextDueAt: Date | null;
}): Promise<void> {
  await flushPromises();

  expect(data.readNextDueAt).toHaveBeenCalledTimes(1);
  const read: { probeId: ObjectID; after: Date } = data.readNextDueAt.mock
    .calls[0]![0] as { probeId: ObjectID; after: Date };
  expect(read.probeId.toString()).toBe(data.probeId.toString());
  expect(read.after).toBeInstanceOf(Date);

  expect(data.recordSpy).toHaveBeenLastCalledWith(
    data.probeId,
    data.feature,
    false,
    { pollStartedAt: read.after, nextDueAt: data.nextDueAt },
  );
}

describe("ProbePendingWorkHints wiring across all ProbeIngest endpoints (#12027)", () => {
  const probeId: ObjectID = ObjectID.generate();
  let recordSpy: SpyInstance<typeof ProbePendingWorkHints.recordPollOutcome>;

  beforeEach(() => {
    jest.clearAllMocks();
    recordSpy = jest
      .spyOn(ProbePendingWorkHints, "recordPollOutcome")
      .mockResolvedValue(undefined);
    jest.spyOn(TelemetryIngestionDisabled, "isDisabled").mockReturnValue(false);
    (NetworkDeviceService.findBy as unknown as jest.Mock).mockResolvedValue(
      [] as never,
    );
    (
      NetworkDeviceDiagnosticService.findBy as unknown as jest.Mock
    ).mockResolvedValue([] as never);
    (DataStoreService.findBy as unknown as jest.Mock).mockResolvedValue(
      [] as never,
    );
    (
      DataSecuritySettingService.getOrCreateForProject as unknown as jest.Mock
    ).mockResolvedValue({} as never);
    (
      DataSecurityCustomDataTypeService.findBy as unknown as jest.Mock
    ).mockResolvedValue([] as never);
    (
      Response.sendJsonObjectResponse as unknown as jest.Mock
    ).mockImplementation(() => {});
    (
      Response.sendEntityArrayResponse as unknown as jest.Mock
    ).mockImplementation(() => {});
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("every ProbePendingWorkFeature enum value is referenced in ProbeIngest API source files", () => {
    const probeIngestDir: string = path.resolve(
      __dirname,
      "../../FeatureSet/Telemetry/API/ProbeIngest",
    );
    const combinedSource: string = fs
      .readdirSync(probeIngestDir)
      .filter((name: string) => {
        return name.endsWith(".ts");
      })
      .map((name: string) => {
        return fs.readFileSync(path.join(probeIngestDir, name), "utf8");
      })
      .join("\n");

    const featureEnumKeys: Array<string> = Object.keys(ProbePendingWorkFeature);
    expect(featureEnumKeys.length).toBe(ALL_PROBE_PENDING_WORK_FEATURES.length);

    for (const key of featureEnumKeys) {
      expect(combinedSource).toContain(`ProbePendingWorkFeature.${key}`);
    }
  });

  test("NetworkDevices (/probe/network-device/list) records false with the next device's due time when empty, and true when claimed", async () => {
    const nextDueAt: Date = new Date("2026-12-03T10:02:00.000Z");
    (
      NetworkDeviceService.claimDevicesForPolling as unknown as jest.Mock
    ).mockResolvedValueOnce([] as never);
    (
      NetworkDeviceService.getNextPollDueAt as unknown as jest.Mock
    ).mockResolvedValueOnce(nextDueAt as never);
    await invokeHandler("/probe/network-device/list", probeId, { limit: 25 });
    await expectEmptyPollWithNextDue({
      recordSpy,
      readNextDueAt:
        NetworkDeviceService.getNextPollDueAt as unknown as jest.Mock,
      probeId,
      feature: ProbePendingWorkFeature.NetworkDevices,
      nextDueAt,
    });

    (
      NetworkDeviceService.claimDevicesForPolling as unknown as jest.Mock
    ).mockResolvedValueOnce([ObjectID.generate()] as never);
    await invokeHandler("/probe/network-device/list", probeId, { limit: 25 });
    expect(recordSpy).toHaveBeenLastCalledWith(
      probeId,
      ProbePendingWorkFeature.NetworkDevices,
      true,
      { pollStartedAt: expect.any(Date) },
    );
    // A poll that handed devices out reads no due time.
    expect(NetworkDeviceService.getNextPollDueAt).toHaveBeenCalledTimes(1);
  });

  test("DiscoveryScans (/probe/discovery-scan/list) records false when empty, skips false when excludeScanIds is non-empty, and records true when scans exist", async () => {
    (
      NetworkDeviceDiscoveryScanService.findBy as unknown as jest.Mock
    ).mockResolvedValueOnce([] as never);
    await invokeHandler("/probe/discovery-scan/list", probeId, {});
    expect(recordSpy).toHaveBeenLastCalledWith(
      probeId,
      ProbePendingWorkFeature.DiscoveryScans,
      false,
      { pollStartedAt: expect.any(Date) },
    );

    recordSpy.mockClear();
    (
      NetworkDeviceDiscoveryScanService.findBy as unknown as jest.Mock
    ).mockResolvedValueOnce([] as never);
    await invokeHandler("/probe/discovery-scan/list", probeId, {
      excludeScanIds: [ObjectID.generate().toString()],
    });
    expect(recordSpy).not.toHaveBeenCalled();

    const scan: NetworkDeviceDiscoveryScan = new NetworkDeviceDiscoveryScan(
      ObjectID.generate(),
    );
    (
      NetworkDeviceDiscoveryScanService.findBy as unknown as jest.Mock
    ).mockResolvedValueOnce([scan] as never);
    (
      NetworkDeviceDiscoveryScanService.updateColumnsByIdWithoutHooks as unknown as jest.Mock
    ).mockResolvedValueOnce(undefined as never);
    await invokeHandler("/probe/discovery-scan/list", probeId, {});
    expect(recordSpy).toHaveBeenLastCalledWith(
      probeId,
      ProbePendingWorkFeature.DiscoveryScans,
      true,
      { pollStartedAt: expect.any(Date) },
    );
  });

  test("NetworkDeviceDiagnostics (/probe/network-device-diagnostic/list) records false when empty and true when claimed", async () => {
    (
      NetworkDeviceDiagnosticService.claimPendingForProbe as unknown as jest.Mock
    ).mockResolvedValueOnce([] as never);
    await invokeHandler("/probe/network-device-diagnostic/list", probeId, {});
    expect(recordSpy).toHaveBeenLastCalledWith(
      probeId,
      ProbePendingWorkFeature.NetworkDeviceDiagnostics,
      false,
      { pollStartedAt: expect.any(Date) },
    );

    (
      NetworkDeviceDiagnosticService.claimPendingForProbe as unknown as jest.Mock
    ).mockResolvedValueOnce([ObjectID.generate()] as never);
    await invokeHandler("/probe/network-device-diagnostic/list", probeId, {});
    expect(recordSpy).toHaveBeenLastCalledWith(
      probeId,
      ProbePendingWorkFeature.NetworkDeviceDiagnostics,
      true,
      { pollStartedAt: expect.any(Date) },
    );
  });

  test("PacketCaptures (/probe/packet-capture/list) records false when empty and true when claimed", async () => {
    (
      PacketCaptureService.claimPendingForProbe as unknown as jest.Mock
    ).mockResolvedValueOnce([] as never);
    await invokeHandler("/probe/packet-capture/list", probeId, { limit: 1 });
    expect(recordSpy).toHaveBeenLastCalledWith(
      probeId,
      ProbePendingWorkFeature.PacketCaptures,
      false,
      { pollStartedAt: expect.any(Date) },
    );

    (
      PacketCaptureService.claimPendingForProbe as unknown as jest.Mock
    ).mockResolvedValueOnce([
      {
        id: ObjectID.generate().toString(),
        interfaceName: "eth0",
        bpfFilter: "",
      },
    ] as never);
    await invokeHandler("/probe/packet-capture/list", probeId, { limit: 1 });
    expect(recordSpy).toHaveBeenLastCalledWith(
      probeId,
      ProbePendingWorkFeature.PacketCaptures,
      true,
      { pollStartedAt: expect.any(Date) },
    );
  });

  test("VMware (/probe/vmware/work) records false when idle, skips false at max concurrency, and records true when work exists", async () => {
    (
      VMwareVCenterService.claimForCollection as unknown as jest.Mock
    ).mockResolvedValueOnce([] as never);
    (
      VMwareVCenterConnectionTestService.claimPendingTests as unknown as jest.Mock
    ).mockResolvedValueOnce([] as never);
    const nextDueAt: Date = new Date("2026-12-03T10:02:00.000Z");
    (
      VMwareVCenterService.getNextCollectionDueAt as unknown as jest.Mock
    ).mockResolvedValueOnce(nextDueAt as never);
    await invokeHandler("/probe/vmware/work", probeId, {});
    await expectEmptyPollWithNextDue({
      recordSpy,
      readNextDueAt:
        VMwareVCenterService.getNextCollectionDueAt as unknown as jest.Mock,
      probeId,
      feature: ProbePendingWorkFeature.VMware,
      nextDueAt,
    });

    recordSpy.mockClear();
    const saturatedIds: Array<string> = Array.from(
      { length: VMWARE_PROBE_COLLECTION_CONCURRENCY },
      () => {
        return ObjectID.generate().toString();
      },
    );
    (
      VMwareVCenterService.claimForCollection as unknown as jest.Mock
    ).mockResolvedValueOnce([] as never);
    (
      VMwareVCenterConnectionTestService.claimPendingTests as unknown as jest.Mock
    ).mockResolvedValueOnce([] as never);
    await invokeHandler("/probe/vmware/work", probeId, {
      runningVMwareVCenterIds: saturatedIds,
    });
    expect(recordSpy).not.toHaveBeenCalled();

    (
      VMwareVCenterService.claimForCollection as unknown as jest.Mock
    ).mockResolvedValueOnce([{ vmwareVCenterId: "vc-1" }] as never);
    (
      VMwareVCenterConnectionTestService.claimPendingTests as unknown as jest.Mock
    ).mockResolvedValueOnce([] as never);
    await invokeHandler("/probe/vmware/work", probeId, {});
    expect(recordSpy).toHaveBeenLastCalledWith(
      probeId,
      ProbePendingWorkFeature.VMware,
      true,
      { pollStartedAt: expect.any(Date) },
    );
    // Only the poll that found nothing read a due time.
    expect(VMwareVCenterService.getNextCollectionDueAt).toHaveBeenCalledTimes(
      1,
    );
  });

  test("XcpNg (/probe/xcp-ng/work) records false when idle, skips false at max concurrency, and records true when work exists", async () => {
    (
      XcpNgConnectionService.claimForCollection as unknown as jest.Mock
    ).mockResolvedValueOnce([] as never);
    (
      XcpNgConnectionTestService.claimPendingTests as unknown as jest.Mock
    ).mockResolvedValueOnce([] as never);
    const nextDueAt: Date = new Date("2026-12-03T10:02:00.000Z");
    (
      XcpNgConnectionService.getNextCollectionDueAt as unknown as jest.Mock
    ).mockResolvedValueOnce(nextDueAt as never);
    await invokeHandler("/probe/xcp-ng/work", probeId, {});
    await expectEmptyPollWithNextDue({
      recordSpy,
      readNextDueAt:
        XcpNgConnectionService.getNextCollectionDueAt as unknown as jest.Mock,
      probeId,
      feature: ProbePendingWorkFeature.XcpNg,
      nextDueAt,
    });

    recordSpy.mockClear();
    const saturatedIds: Array<string> = Array.from(
      { length: XCP_NG_PROBE_COLLECTION_CONCURRENCY },
      () => {
        return ObjectID.generate().toString();
      },
    );
    (
      XcpNgConnectionService.claimForCollection as unknown as jest.Mock
    ).mockResolvedValueOnce([] as never);
    (
      XcpNgConnectionTestService.claimPendingTests as unknown as jest.Mock
    ).mockResolvedValueOnce([] as never);
    await invokeHandler("/probe/xcp-ng/work", probeId, {
      runningXcpNgConnectionIds: saturatedIds,
    });
    expect(recordSpy).not.toHaveBeenCalled();

    (
      XcpNgConnectionService.claimForCollection as unknown as jest.Mock
    ).mockResolvedValueOnce([] as never);
    (
      XcpNgConnectionTestService.claimPendingTests as unknown as jest.Mock
    ).mockResolvedValueOnce([{ id: "test-1" }] as never);
    await invokeHandler("/probe/xcp-ng/work", probeId, {});
    expect(recordSpy).toHaveBeenLastCalledWith(
      probeId,
      ProbePendingWorkFeature.XcpNg,
      true,
      { pollStartedAt: expect.any(Date) },
    );
    // Only the poll that found nothing read a due time.
    expect(XcpNgConnectionService.getNextCollectionDueAt).toHaveBeenCalledTimes(
      1,
    );
  });

  test("StorageArray (/probe/storage-array/work) records false when idle, skips false at max concurrency, and records true when work exists", async () => {
    (
      StorageArrayConnectionService.claimForCollection as unknown as jest.Mock
    ).mockResolvedValueOnce([] as never);
    (
      StorageArrayConnectionTestService.claimPendingTests as unknown as jest.Mock
    ).mockResolvedValueOnce([] as never);
    const nextDueAt: Date = new Date("2026-12-03T10:02:00.000Z");
    (
      StorageArrayConnectionService.getNextCollectionDueAt as unknown as jest.Mock
    ).mockResolvedValueOnce(nextDueAt as never);
    await invokeHandler("/probe/storage-array/work", probeId, {});
    await expectEmptyPollWithNextDue({
      recordSpy,
      readNextDueAt:
        StorageArrayConnectionService.getNextCollectionDueAt as unknown as jest.Mock,
      probeId,
      feature: ProbePendingWorkFeature.StorageArray,
      nextDueAt,
    });

    recordSpy.mockClear();
    const saturatedIds: Array<string> = Array.from(
      { length: STORAGE_ARRAY_PROBE_COLLECTION_CONCURRENCY },
      () => {
        return ObjectID.generate().toString();
      },
    );
    (
      StorageArrayConnectionService.claimForCollection as unknown as jest.Mock
    ).mockResolvedValueOnce([] as never);
    (
      StorageArrayConnectionTestService.claimPendingTests as unknown as jest.Mock
    ).mockResolvedValueOnce([] as never);
    await invokeHandler("/probe/storage-array/work", probeId, {
      runningStorageArrayConnectionIds: saturatedIds,
    });
    expect(recordSpy).not.toHaveBeenCalled();

    (
      StorageArrayConnectionService.claimForCollection as unknown as jest.Mock
    ).mockResolvedValueOnce([{ id: "sa-1" }] as never);
    (
      StorageArrayConnectionTestService.claimPendingTests as unknown as jest.Mock
    ).mockResolvedValueOnce([] as never);
    await invokeHandler("/probe/storage-array/work", probeId, {});
    expect(recordSpy).toHaveBeenLastCalledWith(
      probeId,
      ProbePendingWorkFeature.StorageArray,
      true,
      { pollStartedAt: expect.any(Date) },
    );
    // Only the poll that found nothing read a due time.
    expect(
      StorageArrayConnectionService.getNextCollectionDueAt,
    ).toHaveBeenCalledTimes(1);
  });

  test("OpenStackWork (/probe/openstack/work) records false when idle, skips false at max concurrency, and records true when work exists", async () => {
    (
      OpenStackCloudService.claimForCollection as unknown as jest.Mock
    ).mockResolvedValueOnce([] as never);
    (
      OpenStackCloudConnectionTestService.claimPendingTests as unknown as jest.Mock
    ).mockResolvedValueOnce([] as never);
    const nextDueAt: Date = new Date("2026-12-03T10:02:00.000Z");
    (
      OpenStackCloudService.getNextCollectionDueAt as unknown as jest.Mock
    ).mockResolvedValueOnce(nextDueAt as never);
    await invokeHandler("/probe/openstack/work", probeId, {});
    await expectEmptyPollWithNextDue({
      recordSpy,
      readNextDueAt:
        OpenStackCloudService.getNextCollectionDueAt as unknown as jest.Mock,
      probeId,
      feature: ProbePendingWorkFeature.OpenStackWork,
      nextDueAt,
    });

    recordSpy.mockClear();
    const saturatedIds: Array<string> = Array.from(
      { length: OPENSTACK_PROBE_COLLECTION_CONCURRENCY },
      () => {
        return ObjectID.generate().toString();
      },
    );
    (
      OpenStackCloudService.claimForCollection as unknown as jest.Mock
    ).mockResolvedValueOnce([] as never);
    (
      OpenStackCloudConnectionTestService.claimPendingTests as unknown as jest.Mock
    ).mockResolvedValueOnce([] as never);
    await invokeHandler("/probe/openstack/work", probeId, {
      runningOpenStackCloudIds: saturatedIds,
    });
    expect(recordSpy).not.toHaveBeenCalled();

    (
      OpenStackCloudService.claimForCollection as unknown as jest.Mock
    ).mockResolvedValueOnce([{ id: "os-1" }] as never);
    (
      OpenStackCloudConnectionTestService.claimPendingTests as unknown as jest.Mock
    ).mockResolvedValueOnce([] as never);
    await invokeHandler("/probe/openstack/work", probeId, {});
    expect(recordSpy).toHaveBeenLastCalledWith(
      probeId,
      ProbePendingWorkFeature.OpenStackWork,
      true,
      { pollStartedAt: expect.any(Date) },
    );
    // Only the poll that found nothing read a due time.
    expect(OpenStackCloudService.getNextCollectionDueAt).toHaveBeenCalledTimes(
      1,
    );
  });

  test("OpenStackChecks (/probe/openstack/checks/work) records false when idle or disabled, skips false when saturated, and records true when checks exist", async () => {
    (
      OpenStackCloudCheckService.claimApiChecks as unknown as jest.Mock
    ).mockResolvedValueOnce([] as never);
    (
      OpenStackCloudCheckService.claimLifecycleChecks as unknown as jest.Mock
    ).mockResolvedValueOnce([] as never);
    const nextDueAt: Date = new Date("2026-12-03T10:02:00.000Z");
    (
      OpenStackCloudCheckService.getNextCheckDueAt as unknown as jest.Mock
    ).mockResolvedValueOnce(nextDueAt as never);
    await invokeHandler("/probe/openstack/checks/work", probeId, {});
    await expectEmptyPollWithNextDue({
      recordSpy,
      readNextDueAt:
        OpenStackCloudCheckService.getNextCheckDueAt as unknown as jest.Mock,
      probeId,
      feature: ProbePendingWorkFeature.OpenStackChecks,
      nextDueAt,
    });

    recordSpy.mockClear();
    const saturatedApi: Array<string> = Array.from(
      { length: OPENSTACK_PROBE_API_CHECK_CONCURRENCY },
      () => {
        return ObjectID.generate().toString();
      },
    );
    const saturatedLifecycle: Array<string> = Array.from(
      { length: OPENSTACK_PROBE_LIFECYCLE_CHECK_CONCURRENCY },
      () => {
        return ObjectID.generate().toString();
      },
    );
    (
      OpenStackCloudCheckService.claimApiChecks as unknown as jest.Mock
    ).mockResolvedValueOnce([] as never);
    (
      OpenStackCloudCheckService.claimLifecycleChecks as unknown as jest.Mock
    ).mockResolvedValueOnce([] as never);
    await invokeHandler("/probe/openstack/checks/work", probeId, {
      runningApiCheckIds: saturatedApi,
      runningLifecycleCheckIds: saturatedLifecycle,
    });
    expect(recordSpy).not.toHaveBeenCalled();

    (
      OpenStackCloudCheckService.claimApiChecks as unknown as jest.Mock
    ).mockResolvedValueOnce([{ id: "api-1" }] as never);
    (
      OpenStackCloudCheckService.claimLifecycleChecks as unknown as jest.Mock
    ).mockResolvedValueOnce([] as never);
    await invokeHandler("/probe/openstack/checks/work", probeId, {});
    expect(recordSpy).toHaveBeenLastCalledWith(
      probeId,
      ProbePendingWorkFeature.OpenStackChecks,
      true,
      { pollStartedAt: expect.any(Date) },
    );

    jest.spyOn(TelemetryIngestionDisabled, "isDisabled").mockReturnValue(true);
    await invokeHandler("/probe/openstack/checks/work", probeId, {});
    expect(recordSpy).toHaveBeenLastCalledWith(
      probeId,
      ProbePendingWorkFeature.OpenStackChecks,
      false,
    );
    // Nothing is handed out with ingestion off: no due time is read.
    expect(OpenStackCloudCheckService.getNextCheckDueAt).toHaveBeenCalledTimes(
      1,
    );
  });

  test("DataSecurity (/probe/data-security/work) records false without capability, false with the next store's due time when empty, and true when claimed", async () => {
    await invokeHandler(DATA_SECURITY_PROBE_WORK_ROUTE, probeId, {
      probeCapabilities: [],
    });
    expect(recordSpy).toHaveBeenLastCalledWith(
      probeId,
      ProbePendingWorkFeature.DataSecurity,
      false,
    );
    // A probe that cannot scan is told of no store, and none is read for it.
    expect(getNextContentScanDueAt).not.toHaveBeenCalled();

    const nextDueAt: Date = new Date("2026-12-03T10:07:00.000Z");
    (claimDueDataStoresForProbe as unknown as jest.Mock).mockResolvedValueOnce(
      [] as never,
    );
    (getNextContentScanDueAt as unknown as jest.Mock).mockResolvedValueOnce(
      nextDueAt as never,
    );
    await invokeHandler(DATA_SECURITY_PROBE_WORK_ROUTE, probeId, {
      probeCapabilities: [ProbeCapability.DataSecurityScan],
    });
    await expectEmptyPollWithNextDue({
      recordSpy,
      readNextDueAt: getNextContentScanDueAt as unknown as jest.Mock,
      probeId,
      feature: ProbePendingWorkFeature.DataSecurity,
      nextDueAt,
    });

    // Read for the kinds the claim was asked for: no search cluster here.
    const claimedKinds: unknown = (
      (claimDueDataStoresForProbe as unknown as jest.Mock).mock
        .calls[0]![0] as { kinds: unknown }
    ).kinds;
    expect(claimedKinds).toEqual(
      getProbeClaimableKinds({ readsSearchClusters: false }),
    );
    expect(
      (
        (getNextContentScanDueAt as unknown as jest.Mock).mock.calls[0]![0] as {
          kinds: unknown;
        }
      ).kinds,
    ).toBe(claimedKinds);

    (claimDueDataStoresForProbe as unknown as jest.Mock).mockResolvedValueOnce([
      { _id: ObjectID.generate() },
    ] as never);
    await invokeHandler(DATA_SECURITY_PROBE_WORK_ROUTE, probeId, {
      probeCapabilities: [ProbeCapability.DataSecurityScan],
    });
    expect(recordSpy).toHaveBeenLastCalledWith(
      probeId,
      ProbePendingWorkFeature.DataSecurity,
      true,
      { pollStartedAt: expect.any(Date) },
    );
    // A poll that handed stores out reads no due time.
    expect(getNextContentScanDueAt).toHaveBeenCalledTimes(1);
  });

  test("DataSecurity (/probe/data-security/work): a probe that reads search clusters is told when its next one comes due too", async () => {
    (claimDueDataStoresForProbe as unknown as jest.Mock).mockResolvedValueOnce(
      [] as never,
    );
    (getNextContentScanDueAt as unknown as jest.Mock).mockResolvedValueOnce(
      null as never,
    );
    await invokeHandler(DATA_SECURITY_PROBE_WORK_ROUTE, probeId, {
      probeCapabilities: [
        ProbeCapability.DataSecurityScan,
        ProbeCapability.DataSecuritySearchScan,
      ],
    });
    await expectEmptyPollWithNextDue({
      recordSpy,
      readNextDueAt: getNextContentScanDueAt as unknown as jest.Mock,
      probeId,
      feature: ProbePendingWorkFeature.DataSecurity,
      nextDueAt: null,
    });

    const kinds: unknown = (
      (getNextContentScanDueAt as unknown as jest.Mock).mock.calls[0]![0] as {
        kinds: unknown;
      }
    ).kinds;
    expect(kinds).toEqual(
      getProbeClaimableKinds({ readsSearchClusters: true }),
    );
    expect(kinds).toEqual([...PROBE_SCANNABLE_KINDS]);
  });

  test("DataObservability (/probe/data-observability/work) records false without capability, false with the next store's due time when empty, and true when claimed", async () => {
    await invokeHandler(DATA_OBSERVABILITY_PROBE_WORK_ROUTE, probeId, {
      probeCapabilities: [],
    });
    expect(recordSpy).toHaveBeenLastCalledWith(
      probeId,
      ProbePendingWorkFeature.DataObservability,
      false,
    );
    expect(getNextTableHealthCollectionDueAt).not.toHaveBeenCalled();

    const nextDueAt: Date = new Date("2026-12-03T10:09:00.000Z");
    (
      claimDueTableHealthStoresForProbe as unknown as jest.Mock
    ).mockResolvedValueOnce([] as never);
    (
      getNextTableHealthCollectionDueAt as unknown as jest.Mock
    ).mockResolvedValueOnce(nextDueAt as never);
    await invokeHandler(DATA_OBSERVABILITY_PROBE_WORK_ROUTE, probeId, {
      probeCapabilities: [ProbeCapability.DataObservabilityCollect],
    });
    await expectEmptyPollWithNextDue({
      recordSpy,
      readNextDueAt: getNextTableHealthCollectionDueAt as unknown as jest.Mock,
      probeId,
      feature: ProbePendingWorkFeature.DataObservability,
      nextDueAt,
    });

    (
      claimDueTableHealthStoresForProbe as unknown as jest.Mock
    ).mockResolvedValueOnce([{ _id: ObjectID.generate() }] as never);
    await invokeHandler(DATA_OBSERVABILITY_PROBE_WORK_ROUTE, probeId, {
      probeCapabilities: [ProbeCapability.DataObservabilityCollect],
    });
    expect(recordSpy).toHaveBeenLastCalledWith(
      probeId,
      ProbePendingWorkFeature.DataObservability,
      true,
      { pollStartedAt: expect.any(Date) },
    );
    expect(getNextTableHealthCollectionDueAt).toHaveBeenCalledTimes(1);
  });

  /*
   * Work created from the dashboard is marked pending (#12300); a poll's
   * outcome is stamped with when the poll started, before its claim read
   * anything, so a poll whose claim ran before a Test Monitor was saved
   * cannot clear the mark however late its "nothing" lands.
   */
  test("MonitorTests (/monitor-test/list) records false when empty and true when claimed, stamped with when the poll started", async () => {
    const before: number = Date.now();

    (
      MonitorTestService.claimMonitorTestsForProbing as unknown as jest.Mock
    ).mockResolvedValueOnce([] as never);
    await invokeHandler("/monitor-test/list", probeId, { limit: 10 });
    expect(recordSpy).toHaveBeenLastCalledWith(
      probeId,
      ProbePendingWorkFeature.MonitorTests,
      false,
      { pollStartedAt: expect.any(Date) },
    );

    const emptyPollStartedAt: Date = (
      recordSpy.mock.calls[recordSpy.mock.calls.length - 1]![3] as {
        pollStartedAt: Date;
      }
    ).pollStartedAt;
    expect(emptyPollStartedAt.getTime()).toBeGreaterThanOrEqual(before);
    expect(emptyPollStartedAt.getTime()).toBeLessThanOrEqual(Date.now());

    (
      MonitorTestService.claimMonitorTestsForProbing as unknown as jest.Mock
    ).mockResolvedValueOnce([ObjectID.generate()] as never);
    (MonitorTestService.findBy as unknown as jest.Mock).mockResolvedValueOnce(
      [] as never,
    );
    await invokeHandler("/monitor-test/list", probeId, { limit: 10 });
    expect(recordSpy).toHaveBeenLastCalledWith(
      probeId,
      ProbePendingWorkFeature.MonitorTests,
      true,
      { pollStartedAt: expect.any(Date) },
    );
  });
});
