import MonitorProbeService from "../../../Server/Services/MonitorProbeService";
import MonitorTestService from "../../../Server/Services/MonitorTestService";
import NetworkDeviceDiagnosticService from "../../../Server/Services/NetworkDeviceDiagnosticService";
import NetworkDeviceDiscoveryScanService from "../../../Server/Services/NetworkDeviceDiscoveryScanService";
import NetworkDeviceService from "../../../Server/Services/NetworkDeviceService";
import OpenStackCloudConnectionTestService from "../../../Server/Services/OpenStackCloudConnectionTestService";
import OpenStackCloudService from "../../../Server/Services/OpenStackCloudService";
import PacketCaptureService from "../../../Server/Services/PacketCaptureService";
import StorageArrayConnectionService from "../../../Server/Services/StorageArrayConnectionService";
import StorageArrayConnectionTestService from "../../../Server/Services/StorageArrayConnectionTestService";
import VMwareVCenterConnectionTestService from "../../../Server/Services/VMwareVCenterConnectionTestService";
import VMwareVCenterService from "../../../Server/Services/VMwareVCenterService";
import XcpNgConnectionService from "../../../Server/Services/XcpNgConnectionService";
import XcpNgConnectionTestService from "../../../Server/Services/XcpNgConnectionTestService";
import ProbePendingWorkHints from "../../../Server/Utils/Probe/ProbePendingWorkHints";
import MonitorProbe from "../../../Models/DatabaseModels/MonitorProbe";
import MonitorTest from "../../../Models/DatabaseModels/MonitorTest";
import NetworkDevice from "../../../Models/DatabaseModels/NetworkDevice";
import NetworkDeviceDiagnostic from "../../../Models/DatabaseModels/NetworkDeviceDiagnostic";
import NetworkDeviceDiscoveryScan from "../../../Models/DatabaseModels/NetworkDeviceDiscoveryScan";
import OpenStackCloud from "../../../Models/DatabaseModels/OpenStackCloud";
import OpenStackCloudConnectionTest from "../../../Models/DatabaseModels/OpenStackCloudConnectionTest";
import PacketCapture from "../../../Models/DatabaseModels/PacketCapture";
import StorageArrayConnection from "../../../Models/DatabaseModels/StorageArrayConnection";
import StorageArrayConnectionTest from "../../../Models/DatabaseModels/StorageArrayConnectionTest";
import VMwareVCenter from "../../../Models/DatabaseModels/VMwareVCenter";
import VMwareVCenterConnectionTest from "../../../Models/DatabaseModels/VMwareVCenterConnectionTest";
import XcpNgConnection from "../../../Models/DatabaseModels/XcpNgConnection";
import XcpNgConnectionTest from "../../../Models/DatabaseModels/XcpNgConnectionTest";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import ObjectID from "../../../Types/ObjectID";
import { ProbePendingWorkFeature } from "../../../Types/Probe/ProbePendingWork";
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
 * WORK CREATED FOR A PROBE IS MARKED PENDING (OneUptime issue #12300).
 *
 * A probe told it has no work of a feature skips its polls of that feature
 * until its fallback poll, so work created from the dashboard - a Test
 * Monitor, a ping, a packet capture, a connection test, a discovery scan -
 * or a device, vCenter, XCP-ng connection, storage array or OpenStack cloud
 * added waited up to five minutes for it - and so would a probe added to a
 * monitor, now that a probe asks for its monitors only when the next one is
 * due (#12311). Each create path marks the feature pending for the probe
 * the work names, once it is saved, and the probe hears of it within
 * seconds.
 */

type CreateSuccessHook = (
  onCreate: unknown,
  createdItem: unknown,
) => Promise<unknown>;

interface CreatePath {
  what: string;
  service: unknown;
  makeItem: () => BaseModel;
  probeColumn: "probeId" | "collectionProbeId";
  feature: ProbePendingWorkFeature;
}

const CREATE_PATHS: Array<CreatePath> = [
  {
    what: "a Test Monitor",
    service: MonitorTestService,
    makeItem: () => {
      return new MonitorTest();
    },
    probeColumn: "probeId",
    feature: ProbePendingWorkFeature.MonitorTests,
  },
  {
    what: "a ping or traceroute",
    service: NetworkDeviceDiagnosticService,
    makeItem: () => {
      return new NetworkDeviceDiagnostic();
    },
    probeColumn: "probeId",
    feature: ProbePendingWorkFeature.NetworkDeviceDiagnostics,
  },
  {
    what: "a packet capture",
    service: PacketCaptureService,
    makeItem: () => {
      return new PacketCapture();
    },
    probeColumn: "probeId",
    feature: ProbePendingWorkFeature.PacketCaptures,
  },
  {
    what: "a vCenter connection test",
    service: VMwareVCenterConnectionTestService,
    makeItem: () => {
      return new VMwareVCenterConnectionTest();
    },
    probeColumn: "probeId",
    feature: ProbePendingWorkFeature.VMware,
  },
  {
    what: "an XCP-ng connection test",
    service: XcpNgConnectionTestService,
    makeItem: () => {
      return new XcpNgConnectionTest();
    },
    probeColumn: "probeId",
    feature: ProbePendingWorkFeature.XcpNg,
  },
  {
    what: "a storage array connection test",
    service: StorageArrayConnectionTestService,
    makeItem: () => {
      return new StorageArrayConnectionTest();
    },
    probeColumn: "probeId",
    feature: ProbePendingWorkFeature.StorageArray,
  },
  {
    what: "an OpenStack connection test",
    service: OpenStackCloudConnectionTestService,
    makeItem: () => {
      return new OpenStackCloudConnectionTest();
    },
    probeColumn: "probeId",
    feature: ProbePendingWorkFeature.OpenStackWork,
  },
  {
    what: "a discovery scan",
    service: NetworkDeviceDiscoveryScanService,
    makeItem: () => {
      return new NetworkDeviceDiscoveryScan();
    },
    probeColumn: "probeId",
    feature: ProbePendingWorkFeature.DiscoveryScans,
  },
  {
    what: "a device added",
    service: NetworkDeviceService,
    makeItem: () => {
      return new NetworkDevice();
    },
    probeColumn: "probeId",
    feature: ProbePendingWorkFeature.NetworkDevices,
  },
  {
    what: "a vCenter added",
    service: VMwareVCenterService,
    makeItem: () => {
      return new VMwareVCenter();
    },
    probeColumn: "collectionProbeId",
    feature: ProbePendingWorkFeature.VMware,
  },
  {
    what: "an XCP-ng connection added",
    service: XcpNgConnectionService,
    makeItem: () => {
      return new XcpNgConnection();
    },
    probeColumn: "collectionProbeId",
    feature: ProbePendingWorkFeature.XcpNg,
  },
  {
    what: "a storage array added",
    service: StorageArrayConnectionService,
    makeItem: () => {
      return new StorageArrayConnection();
    },
    probeColumn: "collectionProbeId",
    feature: ProbePendingWorkFeature.StorageArray,
  },
  {
    what: "an OpenStack cloud added",
    service: OpenStackCloudService,
    makeItem: () => {
      return new OpenStackCloud();
    },
    probeColumn: "collectionProbeId",
    feature: ProbePendingWorkFeature.OpenStackWork,
  },
  {
    // Due at once, sooner than its probe was told its next monitor is (#12311).
    what: "a probe added to a monitor",
    service: MonitorProbeService,
    makeItem: () => {
      return new MonitorProbe();
    },
    probeColumn: "probeId",
    feature: ProbePendingWorkFeature.Monitors,
  },
];

function onCreateSuccessOf(service: unknown): CreateSuccessHook {
  const hook: CreateSuccessHook = (
    service as { onCreateSuccess: CreateSuccessHook }
  ).onCreateSuccess;

  return hook.bind(service);
}

describe("Work created for a probe is marked pending for it (#12300)", () => {
  let markSpy: SpyInstance<
    typeof ProbePendingWorkHints.markPendingWithoutWaiting
  >;

  beforeEach(() => {
    markSpy = jest
      .spyOn(ProbePendingWorkHints, "markPendingWithoutWaiting")
      .mockImplementation(() => {});
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test.each(CREATE_PATHS)(
    "$what: for the probe it names, once saved",
    async (path: CreatePath) => {
      const probeId: ObjectID = ObjectID.generate();
      const item: BaseModel = path.makeItem();
      item.setValue(path.probeColumn, probeId);

      const returned: unknown = await onCreateSuccessOf(path.service)(
        {
          createBy: { data: item, props: { isRoot: true } },
          carryForward: null,
        },
        item,
      );

      expect(returned).toBe(item);
      expect(markSpy).toHaveBeenCalledTimes(1);
      expect(markSpy).toHaveBeenCalledWith(probeId, path.feature);
    },
  );

  test.each(CREATE_PATHS)(
    "$what naming no probe: nothing is marked",
    async (path: CreatePath) => {
      const item: BaseModel = path.makeItem();

      await onCreateSuccessOf(path.service)(
        {
          createBy: { data: item, props: { isRoot: true } },
          carryForward: null,
        },
        item,
      );

      // The helper is handed no probe, and marks nothing for one.
      expect(markSpy).toHaveBeenCalledWith(undefined, path.feature);
    },
  );

  test("the helper marks nothing without a probe, and does not wait for Redis", () => {
    markSpy.mockRestore();
    const markPending: SpyInstance<typeof ProbePendingWorkHints.markPending> =
      jest
        .spyOn(ProbePendingWorkHints, "markPending")
        .mockImplementation(() => {
          // Redis never answers: the caller must not be waiting.
          return new Promise<void>(() => {});
        });

    ProbePendingWorkHints.markPendingWithoutWaiting(
      undefined,
      ProbePendingWorkFeature.MonitorTests,
    );
    expect(markPending).not.toHaveBeenCalled();

    const probeId: ObjectID = ObjectID.generate();
    expect(
      ProbePendingWorkHints.markPendingWithoutWaiting(
        probeId,
        ProbePendingWorkFeature.MonitorTests,
      ),
    ).toBeUndefined();
    expect(markPending).toHaveBeenCalledWith(
      probeId,
      ProbePendingWorkFeature.MonitorTests,
    );
  });
});
