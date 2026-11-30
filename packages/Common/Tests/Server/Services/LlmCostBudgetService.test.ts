import LlmCostBudget from "../../../Models/DatabaseModels/LlmCostBudget";
import Service from "../../../Models/DatabaseModels/Service";
import BadDataException from "../../../Types/Exception/BadDataException";
import LlmBudgetSpendSource from "../../../Types/LlmObservability/LlmBudgetSpendSource";
import ObjectID from "../../../Types/ObjectID";
import LlmCostBudgetService from "../../../Server/Services/LlmCostBudgetService";
import CreateBy from "../../../Server/Types/Database/CreateBy";
import UpdateBy from "../../../Server/Types/Database/UpdateBy";
import { stubProjectDirectory } from "../TestingUtils/ProjectDirectory";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * The create/update hooks are protected; reach them the way the DatabaseService
 * pipeline does, through the instance. They are pure validation (no DB access),
 * so no mocking is needed.
 */
type HookAccess = {
  onBeforeCreate: (
    createBy: CreateBy<LlmCostBudget>,
  ) => Promise<{ createBy: CreateBy<LlmCostBudget> }>;
  onBeforeUpdate: (
    updateBy: UpdateBy<LlmCostBudget>,
  ) => Promise<{ updateBy: UpdateBy<LlmCostBudget> }>;
};

const service: HookAccess = LlmCostBudgetService as unknown as HookAccess;

function makeCreateBy(data: Partial<LlmCostBudget>): CreateBy<LlmCostBudget> {
  const budget: LlmCostBudget = new LlmCostBudget();
  Object.assign(budget, data);

  return {
    data: budget,
    props: { isRoot: true },
  } as CreateBy<LlmCostBudget>;
}

function makeUpdateBy(data: Record<string, unknown>): UpdateBy<LlmCostBudget> {
  return {
    query: {},
    data: data,
    props: { isRoot: true },
  } as unknown as UpdateBy<LlmCostBudget>;
}

describe("LlmCostBudgetService.onBeforeCreate — dailyBudgetInUSD", () => {
  test("accepts a positive number", async () => {
    const result: { createBy: CreateBy<LlmCostBudget> } =
      await service.onBeforeCreate(makeCreateBy({ dailyBudgetInUSD: 250 }));

    expect(result.createBy.data.dailyBudgetInUSD).toBe(250);
  });

  test("accepts a fractional budget", async () => {
    const result: { createBy: CreateBy<LlmCostBudget> } =
      await service.onBeforeCreate(makeCreateBy({ dailyBudgetInUSD: 0.5 }));

    expect(result.createBy.data.dailyBudgetInUSD).toBe(0.5);
  });

  test("coerces a numeric string to a number", async () => {
    const result: { createBy: CreateBy<LlmCostBudget> } =
      await service.onBeforeCreate(
        makeCreateBy({
          dailyBudgetInUSD: "99.50" as unknown as number,
        }),
      );

    expect(result.createBy.data.dailyBudgetInUSD).toBe(99.5);
    expect(typeof result.createBy.data.dailyBudgetInUSD).toBe("number");
  });

  test.each([
    ["zero", 0],
    ["negative", -5],
    ["NaN string", "not-a-number"],
    ["empty string", ""],
    ["missing", undefined],
  ])("rejects %s", async (_label: string, value: unknown) => {
    await expect(
      service.onBeforeCreate(
        makeCreateBy({ dailyBudgetInUSD: value as number }),
      ),
    ).rejects.toThrow(BadDataException);
  });
});

describe("LlmCostBudgetService.onBeforeUpdate", () => {
  test("coerces and validates an updated budget", async () => {
    const result: { updateBy: UpdateBy<LlmCostBudget> } =
      await service.onBeforeUpdate(makeUpdateBy({ dailyBudgetInUSD: "500" }));

    expect(result.updateBy.data.dailyBudgetInUSD).toBe(500);
  });

  test("rejects an invalid updated budget", async () => {
    await expect(
      service.onBeforeUpdate(makeUpdateBy({ dailyBudgetInUSD: -1 })),
    ).rejects.toThrow(BadDataException);
  });

  test("an update not touching the budget passes through", async () => {
    const result: { updateBy: UpdateBy<LlmCostBudget> } =
      await service.onBeforeUpdate(makeUpdateBy({ name: "renamed" }));

    expect(result.updateBy.data["name"]).toBe("renamed");
  });
});

describe("LlmCostBudgetService — clearing service on Provider accounts budgets (#6557)", () => {
  const PROJECT_ID: ObjectID = ObjectID.generate();
  const SERVICE_ID: ObjectID = ObjectID.generate();
  const OTHER_PROJECT_SERVICE_ID: ObjectID = ObjectID.generate();

  beforeEach(() => {
    stubProjectDirectory({
      projectId: PROJECT_ID,
      records: {
        Service: [SERVICE_ID.toString()],
      },
    });
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  function makeServiceRef(id: ObjectID = SERVICE_ID): Service {
    const svc: Service = new Service();
    svc._id = id.toString();
    return svc;
  }

  function makeProjectCreateBy(
    data: Partial<LlmCostBudget>,
  ): CreateBy<LlmCostBudget> {
    const budget: LlmCostBudget = new LlmCostBudget();
    budget.projectId = PROJECT_ID;
    Object.assign(budget, data);

    return {
      data: budget,
      props: { tenantId: PROJECT_ID },
    } as CreateBy<LlmCostBudget>;
  }

  function makeProjectUpdateBy(
    data: Record<string, unknown>,
  ): UpdateBy<LlmCostBudget> {
    return {
      query: { projectId: PROJECT_ID },
      data: data,
      props: { tenantId: PROJECT_ID },
    } as unknown as UpdateBy<LlmCostBudget>;
  }

  test("onBeforeCreate clears serviceId and service when spendSource is Providers", async () => {
    const bothResult: { createBy: CreateBy<LlmCostBudget> } =
      await service.onBeforeCreate(
        makeProjectCreateBy({
          dailyBudgetInUSD: 100,
          spendSource: LlmBudgetSpendSource.Providers,
          serviceId: SERVICE_ID,
          service: makeServiceRef(),
        }),
      );

    expect(bothResult.createBy.data.serviceId).toBeNull();
    expect(bothResult.createBy.data.service).toBeUndefined();
    expect("service" in bothResult.createBy.data).toBe(false);

    // Dashboard forms send the relation object alone (no serviceId).
    const relationOnlyResult: { createBy: CreateBy<LlmCostBudget> } =
      await service.onBeforeCreate(
        makeProjectCreateBy({
          dailyBudgetInUSD: 100,
          spendSource: LlmBudgetSpendSource.Providers,
          service: makeServiceRef(),
        }),
      );

    expect(relationOnlyResult.createBy.data.serviceId).toBeNull();
    expect("service" in relationOnlyResult.createBy.data).toBe(false);

    // API callers send serviceId alone.
    const idOnlyResult: { createBy: CreateBy<LlmCostBudget> } =
      await service.onBeforeCreate(
        makeProjectCreateBy({
          dailyBudgetInUSD: 100,
          spendSource: LlmBudgetSpendSource.Providers,
          serviceId: SERVICE_ID,
        }),
      );

    expect(idOnlyResult.createBy.data.serviceId).toBeNull();
    expect("service" in idOnlyResult.createBy.data).toBe(false);
  });

  test("onBeforeCreate keeps serviceId and service when spendSource is Calls or unset", async () => {
    const svc: Service = makeServiceRef();
    const callsResult: { createBy: CreateBy<LlmCostBudget> } =
      await service.onBeforeCreate(
        makeProjectCreateBy({
          dailyBudgetInUSD: 100,
          spendSource: LlmBudgetSpendSource.Calls,
          serviceId: SERVICE_ID,
          service: svc,
        }),
      );

    expect(callsResult.createBy.data.serviceId).toEqual(SERVICE_ID);
    expect(callsResult.createBy.data.service).toBe(svc);

    const defaultResult: { createBy: CreateBy<LlmCostBudget> } =
      await service.onBeforeCreate(
        makeProjectCreateBy({
          dailyBudgetInUSD: 100,
          serviceId: SERVICE_ID,
        }),
      );

    expect(defaultResult.createBy.data.serviceId).toEqual(SERVICE_ID);
  });

  test("onBeforeCreate still rejects a cross-project service before clearing", async () => {
    await expect(
      service.onBeforeCreate(
        makeProjectCreateBy({
          dailyBudgetInUSD: 100,
          spendSource: LlmBudgetSpendSource.Providers,
          serviceId: OTHER_PROJECT_SERVICE_ID,
        }),
      ),
    ).rejects.toThrow(BadDataException);
  });

  test("onBeforeUpdate clears serviceId and drops service when switching spendSource to Providers", async () => {
    // Switching from Calls to Providers when the form hides the service field (omitted).
    const hiddenFieldResult: { updateBy: UpdateBy<LlmCostBudget> } =
      await service.onBeforeUpdate(
        makeProjectUpdateBy({
          spendSource: LlmBudgetSpendSource.Providers,
        }),
      );

    expect(hiddenFieldResult.updateBy.data["serviceId"]).toBeNull();
    expect("service" in hiddenFieldResult.updateBy.data).toBe(false);

    // Switching when the payload still carries both serviceId and service relation.
    const carriedResult: { updateBy: UpdateBy<LlmCostBudget> } =
      await service.onBeforeUpdate(
        makeProjectUpdateBy({
          spendSource: LlmBudgetSpendSource.Providers,
          serviceId: SERVICE_ID,
          service: makeServiceRef(),
        }),
      );

    expect(carriedResult.updateBy.data["serviceId"]).toBeNull();
    expect("service" in carriedResult.updateBy.data).toBe(false);

    // Switching when the Dashboard form sends only the service relation object.
    const relationOnlyResult: { updateBy: UpdateBy<LlmCostBudget> } =
      await service.onBeforeUpdate(
        makeProjectUpdateBy({
          spendSource: LlmBudgetSpendSource.Providers,
          service: makeServiceRef(),
        }),
      );

    expect(relationOnlyResult.updateBy.data["serviceId"]).toBeNull();
    expect("service" in relationOnlyResult.updateBy.data).toBe(false);
  });

  test("onBeforeUpdate keeps service when spendSource is Calls", async () => {
    const svc: Service = makeServiceRef();
    const result: { updateBy: UpdateBy<LlmCostBudget> } =
      await service.onBeforeUpdate(
        makeProjectUpdateBy({
          spendSource: LlmBudgetSpendSource.Calls,
          serviceId: SERVICE_ID,
          service: svc,
        }),
      );

    expect(result.updateBy.data["serviceId"]).toEqual(SERVICE_ID);
    expect(result.updateBy.data["service"]).toBe(svc);
  });

  test("onBeforeUpdate leaves service alone when spendSource is not touched", async () => {
    const renameResult: { updateBy: UpdateBy<LlmCostBudget> } =
      await service.onBeforeUpdate(makeProjectUpdateBy({ name: "renamed" }));

    expect("serviceId" in renameResult.updateBy.data).toBe(false);
    expect("service" in renameResult.updateBy.data).toBe(false);

    const serviceUpdateResult: { updateBy: UpdateBy<LlmCostBudget> } =
      await service.onBeforeUpdate(
        makeProjectUpdateBy({ serviceId: SERVICE_ID }),
      );

    expect(serviceUpdateResult.updateBy.data["serviceId"]).toEqual(SERVICE_ID);
  });
});
