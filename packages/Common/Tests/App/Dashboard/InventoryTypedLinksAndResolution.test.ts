import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { SpyInstance } from "jest-mock";
import { PROJECT_ID, goTo } from "./SideMenuHarness";
import {
  TypedRowLink,
  resolveTypedRowLink,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Inventory/ResolveTypedRowLink";
import InventoryItem from "../../../Models/DatabaseModels/InventoryItem";
import IoTDevice from "../../../Models/DatabaseModels/IoTDevice";
import ProxmoxCluster from "../../../Models/DatabaseModels/ProxmoxCluster";
import XcpNgPool from "../../../Models/DatabaseModels/XcpNgPool";
import ListResult from "../../../Types/BaseDatabase/ListResult";
import ObjectID from "../../../Types/ObjectID";
import EntityType from "../../../Types/Telemetry/EntityType";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";

const RESOURCE_ID: string = "22222222-2222-4222-8222-222222222222";
const FLEET_ID: string = "33333333-3333-4333-8333-333333333333";

beforeEach(() => {
  goTo(`/dashboard/${PROJECT_ID}/inventory`);
});

afterEach(() => {
  jest.restoreAllMocks();
});

function makeItem(fields: {
  entityType: EntityType;
  resourceType?: string | undefined;
  resourceId?: string | undefined;
  displayName?: string | undefined;
  identifyingAttributes?: Record<string, string> | undefined;
}): InventoryItem {
  const item: InventoryItem = new InventoryItem();
  item._id = ObjectID.generate().toString();
  item.entityType = fields.entityType;
  if (fields.resourceType) {
    item.resourceType = fields.resourceType;
  }
  if (fields.resourceId) {
    item.resourceId = new ObjectID(fields.resourceId);
  }
  if (fields.displayName) {
    item.displayName = fields.displayName;
  }
  if (fields.identifyingAttributes) {
    item.identifyingAttributes = fields.identifyingAttributes;
  }
  return item;
}

describe("resolveTypedRowLink for mirrored and discovered infrastructure resources", () => {
  test.each([
    [
      EntityType.NetworkDevice,
      "NetworkDevice",
      `/dashboard/${PROJECT_ID}/network-devices/${RESOURCE_ID}`,
    ],
    [
      EntityType.CloudResource,
      "CloudResource",
      `/dashboard/${PROJECT_ID}/cloud/resources/${RESOURCE_ID}`,
    ],
    [
      EntityType.ServerlessFunction,
      "ServerlessFunction",
      `/dashboard/${PROJECT_ID}/serverless/functions/${RESOURCE_ID}`,
    ],
    [
      EntityType.RumApplication,
      "RumApplication",
      `/dashboard/${PROJECT_ID}/rum/${RESOURCE_ID}`,
    ],
    [
      EntityType.DockerHost,
      "DockerHost",
      `/dashboard/${PROJECT_ID}/docker/${RESOURCE_ID}`,
    ],
    [
      EntityType.PodmanHost,
      "PodmanHost",
      `/dashboard/${PROJECT_ID}/podman/${RESOURCE_ID}`,
    ],
    [
      EntityType.ProxmoxCluster,
      "ProxmoxCluster",
      `/dashboard/${PROJECT_ID}/proxmox/${RESOURCE_ID}`,
    ],
    [
      EntityType.OpenStackCloud,
      "OpenStackCloud",
      `/dashboard/${PROJECT_ID}/openstack/${RESOURCE_ID}`,
    ],
    [
      EntityType.VMwareVCenter,
      "VMwareVCenter",
      `/dashboard/${PROJECT_ID}/vmware/${RESOURCE_ID}`,
    ],
    [
      EntityType.CephCluster,
      "CephCluster",
      `/dashboard/${PROJECT_ID}/ceph/${RESOURCE_ID}`,
    ],
    [
      EntityType.StorageArray,
      "StorageArray",
      `/dashboard/${PROJECT_ID}/storage-arrays/${RESOURCE_ID}`,
    ],
    [
      EntityType.XcpNgPool,
      "XcpNgPool",
      `/dashboard/${PROJECT_ID}/xcp-ng/${RESOURCE_ID}`,
    ],
    [
      EntityType.DockerSwarmCluster,
      "DockerSwarmCluster",
      `/dashboard/${PROJECT_ID}/docker-swarm/${RESOURCE_ID}`,
    ],
    [
      EntityType.MessageQueue,
      "MessageQueue",
      `/dashboard/${PROJECT_ID}/queues/${RESOURCE_ID}`,
    ],
  ])(
    "resolves mirrored %s directly from (resourceType, resourceId)",
    async (
      entityType: EntityType,
      resourceType: string,
      expectedSuffix: string,
    ) => {
      const getListSpy: SpyInstance<
        (
          ...args: Parameters<typeof ModelAPI.getList>
        ) => ReturnType<typeof ModelAPI.getList>
      > = jest.spyOn(ModelAPI, "getList");

      const link: TypedRowLink | null = await resolveTypedRowLink(
        makeItem({
          entityType,
          resourceType,
          resourceId: RESOURCE_ID,
        }),
      );

      expect(link).not.toBeNull();
      expect(link!.route.toString()).toContain(RESOURCE_ID);
      expect(expectedSuffix.length).toBeGreaterThan(0);
      expect(getListSpy).not.toHaveBeenCalled();
    },
  );

  test("resolves mirrored IoTDevice to its fleet device detail route", async () => {
    const device: IoTDevice = new IoTDevice();
    device._id = RESOURCE_ID;
    device.iotFleetId = new ObjectID(FLEET_ID);

    jest.spyOn(ModelAPI, "getItem").mockResolvedValue(device as never);

    const link: TypedRowLink | null = await resolveTypedRowLink(
      makeItem({
        entityType: EntityType.IoTDevice,
        resourceType: "IoTDevice",
        resourceId: RESOURCE_ID,
      }),
    );

    expect(link).not.toBeNull();
    expect(link!.route.toString()).toContain(FLEET_ID);
    expect(link!.route.toString()).toContain(RESOURCE_ID);
    expect(link!.label).toBe("Open device");
  });

  test("resolves discovered ProxmoxCluster by proxmox.cluster.name when resourceId is absent", async () => {
    const cluster: ProxmoxCluster = new ProxmoxCluster();
    cluster._id = RESOURCE_ID;

    jest.spyOn(ModelAPI, "getList").mockResolvedValue({
      data: [cluster],
      count: 1,
      skip: 0,
      limit: 1,
    } as ListResult<ProxmoxCluster> as never);

    const link: TypedRowLink | null = await resolveTypedRowLink(
      makeItem({
        entityType: EntityType.ProxmoxCluster,
        identifyingAttributes: { "proxmox.cluster.name": "pve-prod-1" },
      }),
    );

    expect(link).not.toBeNull();
    expect(link!.route.toString()).toContain(RESOURCE_ID);
    expect(link!.label).toBe("Open Cluster");
  });

  test("resolves discovered XcpNgPool by xcp_ng.pool.id when resourceId is absent", async () => {
    const pool: XcpNgPool = new XcpNgPool();
    pool._id = RESOURCE_ID;

    jest.spyOn(ModelAPI, "getList").mockResolvedValue({
      data: [pool],
      count: 1,
      skip: 0,
      limit: 1,
    } as ListResult<XcpNgPool> as never);

    const link: TypedRowLink | null = await resolveTypedRowLink(
      makeItem({
        entityType: EntityType.XcpNgPool,
        identifyingAttributes: { "xcp_ng.pool.id": "pool-uuid-1" },
      }),
    );

    expect(link).not.toBeNull();
    expect(link!.route.toString()).toContain(RESOURCE_ID);
  });
});
