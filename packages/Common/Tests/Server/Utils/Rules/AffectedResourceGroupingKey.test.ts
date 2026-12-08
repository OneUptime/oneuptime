import { afterEach, describe, expect, jest, test } from "@jest/globals";
import Alert from "../../../../Models/DatabaseModels/Alert";
import Incident from "../../../../Models/DatabaseModels/Incident";
import Monitor from "../../../../Models/DatabaseModels/Monitor";
import ObjectID from "../../../../Types/ObjectID";
import MonitorService from "../../../../Server/Services/MonitorService";
import FindBy from "../../../../Server/Types/Database/FindBy";
import NetworkDeviceOwnerUserService from "../../../../Server/Services/NetworkDeviceOwnerUserService";
import LinkedAffectedResources, {
  LinkedAffectedResourceType,
} from "../../../../Server/Utils/AffectedResources/LinkedAffectedResources";
import AffectedResourceGroupingKey, {
  NO_AFFECTED_RESOURCE_KEY_PART,
} from "../../../../Server/Utils/Rules/AffectedResourceGroupingKey";

describe("AffectedResourceGroupingKey", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  describe("collectResourceKeys", () => {
    test("excludes Monitor resources, lowercases ids, deduplicates, and sorts canonically", () => {
      const keys: Array<string> =
        AffectedResourceGroupingKey.collectResourceKeys({
          resources: [
            {
              type: LinkedAffectedResourceType.Monitor,
              id: "mon-1",
              name: "ICMP Check",
            },
            {
              type: LinkedAffectedResourceType.Service,
              id: "SVC-2",
              name: "Payments",
            },
            {
              type: LinkedAffectedResourceType.NetworkDevice,
              id: "DEV-1",
              name: "core-sw-01",
            },
            {
              type: LinkedAffectedResourceType.NetworkDevice,
              id: "dev-1",
              name: "core-sw-01",
            },
            {
              type: LinkedAffectedResourceType.Host,
              id: "HOST-9",
              name: "web-09",
            },
          ],
          extraNetworkDeviceIds: [
            new ObjectID("00000000-0000-0000-0000-000000000001"),
          ],
        });

      expect(keys).toEqual([
        "Host:host-9",
        "NetworkDevice:00000000-0000-0000-0000-000000000001",
        "NetworkDevice:dev-1",
        "Service:svc-2",
      ]);
    });

    test("ignores empty or blank ids", () => {
      const keys: Array<string> =
        AffectedResourceGroupingKey.collectResourceKeys({
          resources: [
            { type: LinkedAffectedResourceType.Host, id: "   ", name: "Blank" },
          ],
          extraNetworkDeviceIds: [null, undefined, ""],
        });

      expect(keys).toEqual([]);
    });
  });

  describe("getGroupingKeyPart", () => {
    test("uses resources:<sorted keys> when affected resources are present", () => {
      const part: string = AffectedResourceGroupingKey.getGroupingKeyPart({
        resourceKeys: ["NetworkDevice:dev-1"],
        monitorId: ObjectID.generate(),
        groupsByMonitor: false,
      });

      expect(part).toBe("resources:NetworkDevice:dev-1");
    });

    test("falls back to monitor:<id> when no affected resources exist and rule does not group by monitor", () => {
      const monitorId: ObjectID = ObjectID.generate();
      const part: string = AffectedResourceGroupingKey.getGroupingKeyPart({
        resourceKeys: [],
        monitorId: monitorId,
        groupsByMonitor: false,
      });

      expect(part).toBe(`monitor:${monitorId.toString()}`);
    });

    test("returns NO_AFFECTED_RESOURCE_KEY_PART when no resources exist and rule already groups by monitor", () => {
      const part: string = AffectedResourceGroupingKey.getGroupingKeyPart({
        resourceKeys: [],
        monitorId: ObjectID.generate(),
        groupsByMonitor: true,
      });

      expect(part).toBe(NO_AFFECTED_RESOURCE_KEY_PART);
    });

    test("returns NO_AFFECTED_RESOURCE_KEY_PART when neither resources nor monitor exist", () => {
      const part: string = AffectedResourceGroupingKey.getGroupingKeyPart({
        resourceKeys: [],
        monitorId: undefined,
        groupsByMonitor: false,
      });

      expect(part).toBe(NO_AFFECTED_RESOURCE_KEY_PART);
    });
  });

  describe("readKeysForAlert (network device multi-monitor correlation)", () => {
    test("alerts from different monitors targeting the same network device via autoProvisionedNetworkDeviceId, networkDeviceId, or monitorSteps produce the exact same grouping key", async () => {
      const projectId: ObjectID = ObjectID.generate();
      const deviceId: ObjectID = ObjectID.generate();

      const monitorIcmp: Monitor = new Monitor();
      monitorIcmp._id = ObjectID.generate().toString();
      monitorIcmp.autoProvisionedNetworkDeviceId = deviceId;

      const monitorSnmp: Monitor = new Monitor();
      monitorSnmp._id = ObjectID.generate().toString();
      monitorSnmp.networkDeviceId = deviceId;

      const monitorStepDevice: Monitor = new Monitor();
      monitorStepDevice._id = ObjectID.generate().toString();

      jest.spyOn(LinkedAffectedResources, "readForAlert").mockResolvedValue([]);
      jest
        .spyOn(LinkedAffectedResources, "readForMonitors")
        .mockResolvedValue([]);

      jest
        .spyOn(MonitorService, "findBy")
        .mockImplementation(async (args: FindBy<Monitor>) => {
          const queryIds: unknown = (args.query as Record<string, unknown>)?.[
            "_id"
          ];
          const raw: string = JSON.stringify(queryIds);
          if (raw.includes(monitorIcmp.id!.toString())) {
            return [monitorIcmp];
          }
          if (raw.includes(monitorSnmp.id!.toString())) {
            return [monitorSnmp];
          }
          return [monitorStepDevice];
        });

      jest
        .spyOn(NetworkDeviceOwnerUserService, "getDeviceIdForMonitor")
        .mockImplementation(({ monitor }: { monitor: Monitor }) => {
          if (monitor.id?.toString() === monitorStepDevice.id?.toString()) {
            return deviceId;
          }
          return null;
        });

      const alert1: Alert = new Alert();
      alert1._id = ObjectID.generate().toString();
      alert1.projectId = projectId;
      alert1.monitorId = monitorIcmp.id!;

      const alert2: Alert = new Alert();
      alert2._id = ObjectID.generate().toString();
      alert2.projectId = projectId;
      alert2.monitorId = monitorSnmp.id!;

      const alert3: Alert = new Alert();
      alert3._id = ObjectID.generate().toString();
      alert3.projectId = projectId;
      alert3.monitorId = monitorStepDevice.id!;

      const [key1, key2, key3]: [string, string, string] = await Promise.all([
        AffectedResourceGroupingKey.getKeyPartForAlert({
          alert: alert1,
          groupsByMonitor: false,
        }),
        AffectedResourceGroupingKey.getKeyPartForAlert({
          alert: alert2,
          groupsByMonitor: false,
        }),
        AffectedResourceGroupingKey.getKeyPartForAlert({
          alert: alert3,
          groupsByMonitor: false,
        }),
      ]);

      const expected: string = `resources:NetworkDevice:${deviceId.toString().toLowerCase()}`;
      expect(key1).toBe(expected);
      expect(key2).toBe(expected);
      expect(key3).toBe(expected);
    });

    test("falls back cleanly to monitor key if resource lookup throws", async () => {
      const projectId: ObjectID = ObjectID.generate();
      const monitorId: ObjectID = ObjectID.generate();
      const alert: Alert = new Alert();
      alert._id = ObjectID.generate().toString();
      alert.projectId = projectId;
      alert.monitorId = monitorId;

      jest
        .spyOn(LinkedAffectedResources, "readForAlert")
        .mockRejectedValue(new Error("transient read failure"));

      const key: string = await AffectedResourceGroupingKey.getKeyPartForAlert({
        alert: alert,
        groupsByMonitor: false,
      });

      expect(key).toBe(`monitor:${monitorId.toString()}`);
    });
  });

  describe("getKeyPartForIncident", () => {
    test("merges incident affected resources and monitor linked resources", async () => {
      const projectId: ObjectID = ObjectID.generate();
      const incidentId: ObjectID = ObjectID.generate();
      const monitorId: ObjectID = ObjectID.generate();
      const hostId: ObjectID = ObjectID.generate();
      const serviceId: ObjectID = ObjectID.generate();

      const monitor: Monitor = new Monitor();
      monitor._id = monitorId.toString();

      const incident: Incident = new Incident();
      incident._id = incidentId.toString();
      incident.projectId = projectId;
      incident.monitors = [monitor];

      jest.spyOn(LinkedAffectedResources, "readForIncident").mockResolvedValue([
        {
          type: LinkedAffectedResourceType.Host,
          id: hostId.toString(),
          name: "db-01",
        },
      ]);
      jest.spyOn(LinkedAffectedResources, "readForMonitors").mockResolvedValue([
        {
          type: LinkedAffectedResourceType.Service,
          id: serviceId.toString(),
          name: "checkout",
        },
      ]);
      jest.spyOn(MonitorService, "findBy").mockResolvedValue([]);

      const key: string =
        await AffectedResourceGroupingKey.getKeyPartForIncident({
          incident: incident,
          groupsByMonitor: false,
        });

      expect(key).toBe(
        `resources:Host:${hostId.toString().toLowerCase()},Service:${serviceId.toString().toLowerCase()}`,
      );
    });
  });
});
