import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  resolveInventoryRowViewRoute,
  resolveTypedRowLink,
  TypedRowLink,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Inventory/ResolveTypedRowLink";
import InventoryItem from "../../../Models/DatabaseModels/InventoryItem";
import Service from "../../../Models/DatabaseModels/Service";
import Route from "../../../Types/API/Route";
import ObjectID from "../../../Types/ObjectID";
import EntityType from "../../../Types/Telemetry/EntityType";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "../../../UI/Utils/Project";

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const SERVICE_ID: string = "22222222-2222-4222-8222-222222222222";
const INVENTORY_ID: string = "33333333-3333-4333-8333-333333333333";

describe("Canonical Service navigation from Inventory (#11677)", () => {
  beforeEach(() => {
    jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("resolveInventoryRowViewRoute navigates Service rows directly to canonical /service/:id", async () => {
    const serviceRow: InventoryItem = new InventoryItem();
    serviceRow._id = INVENTORY_ID;
    serviceRow.entityType = EntityType.Service;
    serviceRow.resourceType = "Service";
    serviceRow.resourceId = new ObjectID(SERVICE_ID);
    serviceRow.displayName = "Checkout API";

    const route: Route = await resolveInventoryRowViewRoute(serviceRow);

    expect(route.toString()).toBe(
      `/dashboard/${PROJECT_ID.toString()}/service/${SERVICE_ID}`,
    );
  });

  test("resolveInventoryRowViewRoute keeps non-Service rows on /inventory/:id", async () => {
    const hostRow: InventoryItem = new InventoryItem();
    hostRow._id = INVENTORY_ID;
    hostRow.entityType = EntityType.Host;
    hostRow.resourceType = "Host";
    hostRow.resourceId = new ObjectID(SERVICE_ID);

    const route: Route = await resolveInventoryRowViewRoute(hostRow);

    expect(route.toString()).toBe(
      `/dashboard/${PROJECT_ID.toString()}/inventory/item/${INVENTORY_ID}`,
    );
  });

  test("resolveInventoryRowViewRoute falls back to /inventory/item/:id for manual Service rows without a Service record", async () => {
    jest.spyOn(ModelAPI, "getList").mockResolvedValue({
      data: [],
      count: 0,
      skip: 0,
      limit: 1,
    } as never);

    const manualServiceRow: InventoryItem = new InventoryItem();
    manualServiceRow._id = INVENTORY_ID;
    manualServiceRow.entityType = EntityType.Service;
    manualServiceRow.displayName = "Manual Vendor Service";

    const route: Route = await resolveInventoryRowViewRoute(manualServiceRow);

    expect(route.toString()).toBe(
      `/dashboard/${PROJECT_ID.toString()}/inventory/item/${INVENTORY_ID}`,
    );
  });

  test("resolveTypedRowLink resolves renamed Service rows by telemetryServiceName first", async () => {
    const matchedService: Service = new Service();
    matchedService._id = SERVICE_ID;

    const getListSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(ModelAPI, "getList")
      .mockResolvedValueOnce({
        data: [matchedService],
        count: 1,
        skip: 0,
        limit: 1,
      } as never);

    const item: InventoryItem = new InventoryItem();
    item._id = INVENTORY_ID;
    item.entityType = EntityType.Service;
    item.displayName = "checkout-api";

    const link: TypedRowLink | null = await resolveTypedRowLink(item);

    expect(link).not.toBeNull();
    expect(link!.route.toString()).toBe(
      `/dashboard/${PROJECT_ID.toString()}/service/${SERVICE_ID}`,
    );
    expect(getListSpy).toHaveBeenCalledTimes(1);
    expect(
      (getListSpy.mock.calls[0] as Array<Record<string, unknown>>)[0]?.[
        "query"
      ],
    ).toEqual({
      projectId: PROJECT_ID,
      telemetryServiceName: "checkout-api",
    });
  });
});
