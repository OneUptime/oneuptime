import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import ServiceModel from "../../../Models/DatabaseModels/Service";
import { Service as ServiceDatabaseService } from "../../../Server/Services/ServiceService";
import DiscoveredResourceUpdate from "../../../Server/Utils/Telemetry/DiscoveredResourceUpdate";
import ValueTakenException from "../../../Types/Exception/ValueTakenException";
import ObjectID from "../../../Types/ObjectID";
import CreateBy from "../../../Server/Types/Database/CreateBy";
import UpdateBy from "../../../Server/Types/Database/UpdateBy";

type TestableService = ServiceDatabaseService & {
  onBeforeCreateUniqueCheck(createBy: CreateBy<ServiceModel>): Promise<void>;
  onBeforeUpdateUniqueCheck(updateBy: UpdateBy<ServiceModel>): Promise<void>;
  findRowsAndHoldUpdateToThem(
    updateBy: UpdateBy<ServiceModel>,
    select: Record<string, boolean>,
  ): Promise<Array<ServiceModel>>;
};

describe("ServiceService telemetryServiceName rename safety (#11677)", () => {
  let service: TestableService;
  let findOneBySpy: ReturnType<typeof jest.spyOn>;
  let findRowsSpy: ReturnType<typeof jest.spyOn>;
  let checkMatchColumnSpy: ReturnType<typeof jest.spyOn>;

  beforeEach(() => {
    service = new ServiceDatabaseService() as TestableService;
    findOneBySpy = jest
      .spyOn(service, "findOneBy")
      .mockResolvedValue(null as never);
    findRowsSpy = jest
      .spyOn(service, "findRowsAndHoldUpdateToThem")
      .mockResolvedValue([]);
    checkMatchColumnSpy = jest
      .spyOn(DiscoveredResourceUpdate, "checkMatchColumn")
      .mockResolvedValue();
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("preserves original name into telemetryServiceName when renaming a legacy service without telemetryServiceName", async () => {
    const projectId: ObjectID = ObjectID.generate();
    const serviceId: ObjectID = ObjectID.generate();

    const legacyRow: ServiceModel = new ServiceModel();
    legacyRow._id = serviceId.toString();
    legacyRow.projectId = projectId;
    legacyRow.name = "checkout-api";

    findRowsSpy.mockResolvedValue([legacyRow]);

    const updateBy: UpdateBy<ServiceModel> = {
      query: { _id: serviceId },
      data: { name: "Checkout Service" },
      props: { tenantId: projectId },
      limit: 1,
      skip: 0,
    };

    await service.onBeforeUpdateUniqueCheck(updateBy);

    expect(updateBy.data.telemetryServiceName).toBe("checkout-api");
  });

  test("still preserves original name when edit form sends empty telemetryServiceName alongside a display name rename", async () => {
    const projectId: ObjectID = ObjectID.generate();
    const serviceId: ObjectID = ObjectID.generate();

    const legacyRow: ServiceModel = new ServiceModel();
    legacyRow._id = serviceId.toString();
    legacyRow.projectId = projectId;
    legacyRow.name = "checkout-api";

    findRowsSpy.mockResolvedValue([legacyRow]);

    const updateBy: UpdateBy<ServiceModel> = {
      query: { _id: serviceId },
      data: { name: "Checkout Service", telemetryServiceName: "" },
      props: { tenantId: projectId },
      limit: 1,
      skip: 0,
    };

    await service.onBeforeUpdateUniqueCheck(updateBy);

    expect(updateBy.data.telemetryServiceName).toBe("checkout-api");
  });

  test("keeps existing telemetryServiceName untouched when renaming display name of an already-decoupled service", async () => {
    const projectId: ObjectID = ObjectID.generate();
    const serviceId: ObjectID = ObjectID.generate();

    const row: ServiceModel = new ServiceModel();
    row._id = serviceId.toString();
    row.projectId = projectId;
    row.name = "Checkout API";
    row.telemetryServiceName = "checkout-api";

    findRowsSpy.mockResolvedValue([row]);

    const updateBy: UpdateBy<ServiceModel> = {
      query: { _id: serviceId },
      data: { name: "Checkout Platform API" },
      props: { tenantId: projectId },
      limit: 1,
      skip: 0,
    };

    await service.onBeforeUpdateUniqueCheck(updateBy);

    expect(updateBy.data.telemetryServiceName).toBeUndefined();
    expect(checkMatchColumnSpy).toHaveBeenCalledTimes(1);
  });

  test("rejects duplicate telemetryServiceName on update with ValueTakenException", async () => {
    const projectId: ObjectID = ObjectID.generate();
    const serviceId: ObjectID = ObjectID.generate();
    const otherId: ObjectID = ObjectID.generate();

    const row: ServiceModel = new ServiceModel();
    row._id = serviceId.toString();
    row.projectId = projectId;
    row.name = "Billing";
    row.telemetryServiceName = "billing-api";

    const clash: ServiceModel = new ServiceModel();
    clash._id = otherId.toString();
    clash.isArchived = false;

    findRowsSpy.mockResolvedValue([row]);
    findOneBySpy.mockResolvedValueOnce(clash as never);

    const updateBy: UpdateBy<ServiceModel> = {
      query: { _id: serviceId },
      data: { telemetryServiceName: "checkout-api" },
      props: { tenantId: projectId },
      limit: 1,
      skip: 0,
    };

    await expect(
      service.onBeforeUpdateUniqueCheck(updateBy),
    ).rejects.toBeInstanceOf(ValueTakenException);
  });

  test("rejects duplicate telemetryServiceName on create with ValueTakenException", async () => {
    const projectId: ObjectID = ObjectID.generate();
    const clash: ServiceModel = new ServiceModel();
    clash._id = ObjectID.generate().toString();
    clash.isArchived = true;

    findOneBySpy.mockResolvedValueOnce(clash as never);

    const createBy: CreateBy<ServiceModel> = {
      data: Object.assign(new ServiceModel(), {
        projectId,
        name: "Checkout v2",
        telemetryServiceName: "checkout-api",
      }),
      props: { tenantId: projectId },
    };

    await expect(
      service.onBeforeCreateUniqueCheck(createBy),
    ).rejects.toMatchObject({
      field: "telemetryServiceName",
      isTakenByArchived: true,
    });
  });
});
