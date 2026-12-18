import {
  KEPT_NO_PAYMENT_METHOD_MAX_AGE_IN_MS,
  KEPT_PAYMENT_METHOD_MAX_AGE_IN_MS,
} from "../../../../Server/Services/PayAsYouGoBillingService";
import BillingService from "../../../../Server/Services/BillingService";
import ProjectService from "../../../../Server/Services/ProjectService";
import PromoCodeService from "../../../../Server/Services/PromoCodeService";
import TrialFeatureGate, {
  getHeldBackMonitorUse,
  getTrialHeldBackFeatureMessage,
  runbookStepsRunCode,
  TrialHeldBackFeature,
  workflowGraphCallsOut,
} from "../../../../Server/Utils/Billing/TrialFeatureGate";
import { CheckOn } from "../../../../Types/Monitor/CriteriaFilter";
import MonitorType from "../../../../Types/Monitor/MonitorType";
import RunbookStepType from "../../../../Types/Runbook/RunbookStepType";
import ComponentID from "../../../../Types/Workflow/ComponentID";
import { setTestBillingEnabled } from "../../Enterprise/TestBillingFlag";
import Project from "../../../../Models/DatabaseModels/Project";
import PromoCode from "../../../../Models/DatabaseModels/PromoCode";
import SubscriptionPlan, {
  PlanType,
} from "../../../../Types/Billing/SubscriptionPlan";
import SubscriptionStatus from "../../../../Types/Billing/SubscriptionStatus";
import BadDataException from "../../../../Types/Exception/BadDataException";
import PaymentRequiredException from "../../../../Types/Exception/PaymentRequiredException";
import ObjectID from "../../../../Types/ObjectID";
import { getJestSpyOn } from "../../../Spy";
import { afterEach, beforeEach, describe, expect, it } from "@jest/globals";

/*
 * Every other suite's project pays (Tests/jest.setup.ts); this one tests
 * the real gate.
 */
jest.unmock("../../../../Server/Utils/Billing/TrialFeatureGate");

jest.mock("../../../../Server/EnvironmentConfig", () => {
  const flag: typeof import("../../Enterprise/TestBillingFlag") =
    jest.requireActual(
      "../../Enterprise/TestBillingFlag",
    ) as typeof import("../../Enterprise/TestBillingFlag");

  return flag.withLiveBillingFlag(
    jest.requireActual("../../../../Server/EnvironmentConfig") as Record<
      string,
      unknown
    >,
  );
});

jest.mock("../../../../Server/Services/BillingService", () => {
  return {
    __esModule: true,
    default: {
      isBillingEnabled: jest.fn(),
      hasPaymentMethods: jest.fn(),
    },
  };
});

jest.mock("../../../../Server/Services/ProjectService", () => {
  return {
    __esModule: true,
    default: {
      findOneById: jest.fn(),
      findOneBy: jest.fn(),
      compareAndSetColumnsByIdWithoutHooks: jest.fn(),
    },
  };
});

jest.mock("../../../../Server/Services/PromoCodeService", () => {
  return {
    __esModule: true,
    default: { findOneBy: jest.fn() },
  };
});

jest.mock("../../../../Server/Infrastructure/GlobalCache", () => {
  return {
    __esModule: true,
    default: {
      getStrings: jest.fn(),
      setString: jest.fn(),
      incrementWithExpiry: jest.fn(),
      deleteKey: jest.fn(),
    },
  };
});

jest.mock("../../../../Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

/*
 * FEATURES A TRIAL WITHOUT A CARD IS HELD BACK FROM, ON ONEUPTIME CLOUD
 * (Server/Utils/Billing/TrialFeatureGate, PayAsYouGoBillingService.
 * paysForHeldBackFeatures).
 *
 * A project that pays - a paid plan in force, a reseller or marketplace
 * agreement, a card on file - uses them; a trial or Free project without a
 * card is refused with the words that say to add one. A self-hosted server,
 * OneUptime's own writes and a master admin's are never asked.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const NOW: number = Date.UTC(2026, 11, 17, 20, 0, 0);

interface Row {
  plan?: string | undefined;
  status?: SubscriptionStatus | undefined;
  customerId?: string | undefined;
  hasPaymentMethod?: boolean | undefined;
  readAgoInMs?: number | undefined;
  marketplace?: boolean | undefined;
  resellerId?: string | undefined;
  resellerPlanId?: string | undefined;
}

function projectIs(row: Row | null): void {
  if (!row) {
    getJestSpyOn(ProjectService, "findOneById").mockResolvedValue(
      null as never,
    );
    return;
  }

  const project: Project = new Project();
  project.id = PROJECT_ID;
  if (row.plan !== undefined) {
    project.paymentProviderPlanId = row.plan;
  }
  if (row.status !== undefined) {
    project.paymentProviderSubscriptionStatus = row.status;
  }
  if (row.customerId !== undefined) {
    project.paymentProviderCustomerId = row.customerId;
  }
  if (row.hasPaymentMethod !== undefined) {
    project.paymentProviderHasPaymentMethod = row.hasPaymentMethod;
  }
  if (row.readAgoInMs !== undefined) {
    project.paymentProviderPaymentMethodReadAt = new Date(
      NOW - row.readAgoInMs,
    );
  }
  project.billingMarketplace = row.marketplace as never;
  if (row.resellerId) {
    project.resellerId = new ObjectID(row.resellerId);
  }
  if (row.resellerPlanId) {
    project.resellerPlanId = new ObjectID(row.resellerPlanId);
  }

  getJestSpyOn(ProjectService, "findOneById").mockResolvedValue(
    project as never,
  );
}

async function refusalOf(
  data?: Partial<Parameters<typeof TrialFeatureGate.assertMayUse>[0]>,
): Promise<unknown> {
  try {
    await TrialFeatureGate.assertMayUse({
      projectId: PROJECT_ID,
      feature: TrialHeldBackFeature.DataSources,
      props: { tenantId: PROJECT_ID },
      ...data,
    });
    return null;
  } catch (err) {
    return err;
  }
}

beforeEach(() => {
  setTestBillingEnabled(true);
  jest.spyOn(Date, "now").mockReturnValue(NOW);
  getJestSpyOn(BillingService, "isBillingEnabled").mockReturnValue(true);
  getJestSpyOn(BillingService, "hasPaymentMethods").mockResolvedValue(false);
  getJestSpyOn(PromoCodeService, "findOneBy").mockResolvedValue(null as never);
  getJestSpyOn(
    ProjectService,
    "compareAndSetColumnsByIdWithoutHooks",
  ).mockResolvedValue(true as never);
  getJestSpyOn(SubscriptionPlan, "getSubscriptionPlanById").mockImplementation(
    ((planId: string) => {
      return planId === "growth"
        ? new SubscriptionPlan(
            "growth",
            "growth_yearly",
            PlanType.Growth,
            20,
            200,
            1,
            14,
          )
        : new SubscriptionPlan(
            "free",
            "free_yearly",
            PlanType.Free,
            0,
            0,
            0,
            0,
          );
    }) as never,
  );
});

afterEach(() => {
  jest.restoreAllMocks();
  jest.clearAllMocks();
  setTestBillingEnabled(false);
});

describe("TrialFeatureGate.assertMayUse - a project that does not pay", () => {
  it("refuses a trial with no card, saying to add one (the regression)", async () => {
    projectIs({
      plan: "growth",
      status: SubscriptionStatus.Trialing,
      customerId: "cus_trial",
    });

    const refusal: unknown = await refusalOf();

    expect(refusal).toBeInstanceOf(PaymentRequiredException);
    expect((refusal as PaymentRequiredException).message).toBe(
      getTrialHeldBackFeatureMessage(TrialHeldBackFeature.DataSources),
    );
    expect(BillingService.hasPaymentMethods).toHaveBeenCalledWith("cus_trial");
  });

  it("names the feature it holds back", () => {
    expect(
      getTrialHeldBackFeatureMessage(TrialHeldBackFeature.BiConnections),
    ).toBe(
      "Add a payment method in Project Settings > Billing and Invoices > Billing to use BI connections. Projects on a trial or the Free plan need a card on file for this feature.",
    );
  });

  it("refuses the Free plan with no card", async () => {
    projectIs({
      plan: "free",
      status: SubscriptionStatus.Active,
      customerId: "cus_free",
    });

    expect(await refusalOf()).toBeInstanceOf(PaymentRequiredException);
  });

  it("refuses a project with no plan or no customer, without asking the provider", async () => {
    projectIs({ status: SubscriptionStatus.Trialing });

    expect(await refusalOf()).toBeInstanceOf(PaymentRequiredException);
    expect(BillingService.hasPaymentMethods).not.toHaveBeenCalled();
  });

  it("refuses a project it cannot find", async () => {
    projectIs(null);

    expect(await refusalOf()).toBeInstanceOf(PaymentRequiredException);
  });

  it("answers a recent 'no card' from what is kept, without asking the provider again", async () => {
    projectIs({
      plan: "growth",
      status: SubscriptionStatus.Trialing,
      customerId: "cus_trial",
      hasPaymentMethod: false,
      readAgoInMs: KEPT_NO_PAYMENT_METHOD_MAX_AGE_IN_MS - 1000,
    });

    expect(await refusalOf()).toBeInstanceOf(PaymentRequiredException);
    expect(BillingService.hasPaymentMethods).not.toHaveBeenCalled();
  });

  it("refuses a lapsed marketplace purchase", async () => {
    projectIs({
      plan: "growth",
      status: SubscriptionStatus.Canceled,
      marketplace: true,
    });

    expect(await refusalOf()).toBeInstanceOf(PaymentRequiredException);
  });

  it("refuses when no project is named", async () => {
    projectIs(null);

    expect(await refusalOf({ projectId: undefined, props: {} })).toBeInstanceOf(
      BadDataException,
    );
  });
});

describe("TrialFeatureGate.assertMayUse - a project that pays", () => {
  it("lets a paid plan in force through, without asking the provider", async () => {
    projectIs({
      plan: "growth",
      status: SubscriptionStatus.Active,
      customerId: "cus_paid",
    });

    expect(await refusalOf()).toBeNull();
    expect(BillingService.hasPaymentMethods).not.toHaveBeenCalled();
  });

  it("lets a trial with a card on file through, as the provider says, and keeps the answer", async () => {
    projectIs({
      plan: "growth",
      status: SubscriptionStatus.Trialing,
      customerId: "cus_card",
    });
    getJestSpyOn(BillingService, "hasPaymentMethods").mockResolvedValue(true);

    expect(await refusalOf()).toBeNull();
    expect(
      ProjectService.compareAndSetColumnsByIdWithoutHooks,
    ).toHaveBeenCalled();
  });

  it("lets a trial whose card is kept through, without asking the provider", async () => {
    projectIs({
      plan: "growth",
      status: SubscriptionStatus.Trialing,
      customerId: "cus_card",
      hasPaymentMethod: true,
      readAgoInMs: KEPT_PAYMENT_METHOD_MAX_AGE_IN_MS - 1000,
    });

    expect(await refusalOf()).toBeNull();
    expect(BillingService.hasPaymentMethods).not.toHaveBeenCalled();
  });

  it("asks the provider again once a kept 'no card' is old: a card added since opens the features", async () => {
    projectIs({
      plan: "growth",
      status: SubscriptionStatus.Trialing,
      customerId: "cus_card",
      hasPaymentMethod: false,
      readAgoInMs: KEPT_NO_PAYMENT_METHOD_MAX_AGE_IN_MS + 1000,
    });
    getJestSpyOn(BillingService, "hasPaymentMethods").mockResolvedValue(true);

    expect(await refusalOf()).toBeNull();
    expect(BillingService.hasPaymentMethods).toHaveBeenCalledWith("cus_card");
  });

  it("lets the Free plan with a card on file through", async () => {
    projectIs({
      plan: "free",
      status: SubscriptionStatus.Active,
      customerId: "cus_free",
    });
    getJestSpyOn(BillingService, "hasPaymentMethods").mockResolvedValue(true);

    expect(await refusalOf()).toBeNull();
  });

  it("lets a verified reseller agreement through", async () => {
    projectIs({
      plan: "growth",
      status: SubscriptionStatus.Trialing,
      resellerId: "33333333-3333-4333-8333-333333333333",
      resellerPlanId: "44444444-4444-4444-8444-444444444444",
    });
    getJestSpyOn(PromoCodeService, "findOneBy").mockResolvedValue(
      new PromoCode() as never,
    );

    expect(await refusalOf()).toBeNull();
  });

  it("lets a marketplace purchase in force through", async () => {
    projectIs({
      plan: "growth",
      status: SubscriptionStatus.Active,
      marketplace: true,
    });

    expect(await refusalOf()).toBeNull();
  });
});

describe("TrialFeatureGate.assertMayUse - who is never asked", () => {
  it("holds nothing back on a self-hosted server", async () => {
    setTestBillingEnabled(false);
    projectIs({ status: SubscriptionStatus.Trialing });

    expect(await refusalOf()).toBeNull();
    expect(ProjectService.findOneById).not.toHaveBeenCalled();
  });

  it("does not ask OneUptime's own writes", async () => {
    projectIs({ status: SubscriptionStatus.Trialing });

    expect(await refusalOf({ props: { isRoot: true } })).toBeNull();
    expect(ProjectService.findOneById).not.toHaveBeenCalled();
  });

  it("does not ask a master admin", async () => {
    projectIs({ status: SubscriptionStatus.Trialing });

    expect(
      await refusalOf({
        props: { tenantId: PROJECT_ID, isMasterAdmin: true },
      }),
    ).toBeNull();
    expect(ProjectService.findOneById).not.toHaveBeenCalled();
  });
});

describe("what is held back, by what it holds", () => {
  const graphOf: (...componentIds: Array<string>) => unknown = (
    ...componentIds: Array<string>
  ): unknown => {
    return {
      nodes: componentIds.map((metadataId: string, index: number) => {
        return { id: `n${index}`, data: { metadataId: metadataId } };
      }),
    };
  };

  it("a workflow with a step that runs code or calls a URL or a server the project names", () => {
    expect(workflowGraphCallsOut(graphOf(ComponentID.JavaScriptCode))).toBe(
      true,
    );
    expect(
      workflowGraphCallsOut(graphOf(ComponentID.Manual, ComponentID.ApiPost)),
    ).toBe(true);
    expect(
      workflowGraphCallsOut(graphOf(ComponentID.SlackSendMessageToChannel)),
    ).toBe(true);
    expect(workflowGraphCallsOut(graphOf(ComponentID.SendEmail))).toBe(true);
    expect(
      workflowGraphCallsOut(graphOf(ComponentID.IRCSendMessageToChannel)),
    ).toBe(true);
  });

  it("not a workflow whose steps stay inside OneUptime, nor a graph it cannot read", () => {
    expect(
      workflowGraphCallsOut(
        graphOf(ComponentID.Manual, ComponentID.Log, ComponentID.IfElse),
      ),
    ).toBe(false);
    expect(workflowGraphCallsOut(undefined)).toBe(false);
    expect(workflowGraphCallsOut({ nodes: "not a list" })).toBe(false);
  });

  it("a runbook with any step but a Manual or an AI one", () => {
    const stepsOf: (...types: Array<string>) => Array<unknown> = (
      ...types: Array<string>
    ): Array<unknown> => {
      return types.map((type: string, index: number) => {
        return { id: `s${index}`, order: index + 1, type: type };
      });
    };

    expect(runbookStepsRunCode(stepsOf(RunbookStepType.Manual) as never)).toBe(
      false,
    );
    expect(
      runbookStepsRunCode(
        stepsOf(RunbookStepType.Manual, RunbookStepType.AI) as never,
      ),
    ).toBe(false);
    expect(
      runbookStepsRunCode(stepsOf(RunbookStepType.JavaScript) as never),
    ).toBe(true);
    expect(
      runbookStepsRunCode(stepsOf(RunbookStepType.HttpRequest) as never),
    ).toBe(true);
    expect(
      runbookStepsRunCode(stepsOf(RunbookStepType.Kubernetes) as never),
    ).toBe(true);
    expect(runbookStepsRunCode(stepsOf("Unknown") as never)).toBe(true);
    expect(runbookStepsRunCode(undefined)).toBe(false);
  });

  it("a monitor that runs code, connects to a database, or checks a JavaScript expression", () => {
    expect(
      getHeldBackMonitorUse({
        monitorType: MonitorType.CustomJavaScriptCode,
        monitorSteps: undefined,
      }),
    ).toBe(TrialHeldBackFeature.CustomCodeMonitors);
    expect(
      getHeldBackMonitorUse({
        monitorType: MonitorType.SyntheticMonitor,
        monitorSteps: undefined,
      }),
    ).toBe(TrialHeldBackFeature.CustomCodeMonitors);
    expect(
      getHeldBackMonitorUse({
        monitorType: MonitorType.SQLQuery,
        monitorSteps: undefined,
      }),
    ).toBe(TrialHeldBackFeature.DatabaseMonitors);
    expect(
      getHeldBackMonitorUse({
        monitorType: MonitorType.Website,
        monitorSteps: {
          monitorStepsInstanceArray: [
            {
              monitorCriteria: {
                monitorCriteriaInstanceArray: [
                  {
                    filters: [
                      {
                        checkOn: CheckOn.JavaScriptExpression,
                        value: "true",
                      },
                    ],
                  },
                ],
              },
            },
          ],
        },
      }),
    ).toBe(TrialHeldBackFeature.JavaScriptCriteria);
  });

  it("not a website monitor with ordinary criteria", () => {
    expect(
      getHeldBackMonitorUse({
        monitorType: MonitorType.Website,
        monitorSteps: {
          monitorStepsInstanceArray: [
            { monitorCriteria: { filters: [{ checkOn: CheckOn.IsOnline }] } },
          ],
        },
      }),
    ).toBeNull();
  });
});
