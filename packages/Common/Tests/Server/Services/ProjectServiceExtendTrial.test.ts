import ProjectService from "../../../Server/Services/ProjectService";
import BillingService from "../../../Server/Services/BillingService";
import BillingInvoiceService from "../../../Server/Services/BillingInvoiceService";
import TeamMemberService from "../../../Server/Services/TeamMemberService";
import Project from "../../../Models/DatabaseModels/Project";
import { ExtendTrialResult } from "../../../Types/Billing/ExtendTrialResult";
import SubscriptionPlan from "../../../Types/Billing/SubscriptionPlan";
import SubscriptionStatus from "../../../Types/Billing/SubscriptionStatus";
import OneUptimeDate from "../../../Types/Date";
import ObjectID from "../../../Types/ObjectID";
import ProjectsServedAgain from "../../../Server/Utils/Probe/ProjectsServedAgain";
import { describe, expect, it, afterEach } from "@jest/globals";

/*
 * ProjectService.extendTrial is the orchestration layer: the payment provider
 * is the source of truth for what the customer is charged, so these tests pin
 * the ordering (Stripe first, project row second) and the fact that a failed
 * push leaves the stored trial date alone. Everything below the service
 * boundary is spied - no database, no Stripe.
 */

jest.mock("../../../Server/EnvironmentConfig", () => {
  return {
    ...jest.requireActual("../../../Server/EnvironmentConfig"),
    IsBillingEnabled: true,

    /*
     * config.env carries a real incoming webhook URL, and reactiveSubscription
     * announces every plan change on it. Blanked so the suite cannot post to
     * Slack.
     */
    NotificationSlackWebhookOnSubscriptionUpdate: "",
  };
});

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const SUBSCRIPTION_ID: string = "sub_main_123";
const METERED_SUBSCRIPTION_ID: string = "sub_metered_456";
const EXTEND_CUSTOMER_ID: string = "cus_extend_123";

function fakeProject(overrides?: Record<string, unknown>): Project {
  return {
    id: PROJECT_ID,
    _id: PROJECT_ID.toString(),
    trialEndsAt: OneUptimeDate.getSomeDaysAfter(2),
    paymentProviderCustomerId: EXTEND_CUSTOMER_ID,
    paymentProviderSubscriptionId: SUBSCRIPTION_ID,
    paymentProviderMeteredSubscriptionId: METERED_SUBSCRIPTION_ID,
    ...overrides,
  } as unknown as Project;
}

describe("ProjectService.extendTrial", () => {
  const newTrialEndDate: Date = OneUptimeDate.getSomeDaysAfter(30);

  afterEach(() => {
    jest.restoreAllMocks();
  });

  interface ExtendTrialSpies {
    findOneById: jest.SpyInstance;
    extendTrial: jest.SpyInstance;
    getSubscriptionStatus: jest.SpyInstance;
    updateOneById: jest.SpyInstance;
  }

  function setup(data?: {
    project?: Project | null;
    extendTrialError?: Error;
  }): ExtendTrialSpies {
    const findOneById: jest.SpyInstance = jest
      .spyOn(ProjectService, "findOneById")
      .mockResolvedValue(
        data && data.project !== undefined ? data.project : fakeProject(),
      );

    const extendTrial: jest.SpyInstance = jest.spyOn(
      BillingService,
      "extendTrial",
    );

    if (data?.extendTrialError) {
      extendTrial.mockRejectedValue(data.extendTrialError as never);
    } else {
      extendTrial.mockResolvedValue(undefined as never);
    }

    const getSubscriptionStatus: jest.SpyInstance = jest
      .spyOn(BillingService, "getSubscriptionStatus")
      .mockResolvedValue(SubscriptionStatus.Trialing as never);

    const updateOneById: jest.SpyInstance = jest
      .spyOn(ProjectService, "updateOneById")
      .mockResolvedValue(undefined as never);

    return { findOneById, extendTrial, getSubscriptionStatus, updateOneById };
  }

  describe("guards", () => {
    it("should throw Project not found when the project does not exist", async () => {
      const spies: ExtendTrialSpies = setup({ project: null });

      await expect(
        ProjectService.extendTrial({
          projectId: PROJECT_ID,
          trialEndsAt: newTrialEndDate,
        }),
      ).rejects.toThrow(
        "is not on this server any more, so nothing was changed or charged.",
      );

      expect(spies.extendTrial).not.toHaveBeenCalled();
      expect(spies.updateOneById).not.toHaveBeenCalled();
    });

    it("should throw when the project has no payment provider subscription", async () => {
      const spies: ExtendTrialSpies = setup({
        project: fakeProject({ paymentProviderSubscriptionId: undefined }),
      });

      await expect(
        ProjectService.extendTrial({
          projectId: PROJECT_ID,
          trialEndsAt: newTrialEndDate,
        }),
      ).rejects.toThrow(
        "This project has no subscription with the payment provider, so nothing was changed or charged. Contact support to set up the project's billing.",
      );

      expect(spies.extendTrial).not.toHaveBeenCalled();
    });

    it("should throw when the project has no metered subscription", async () => {
      /*
       * Every billed project gets both subscriptions at creation. A row with
       * only one is broken, and extending half of it would bill usage during
       * the trial - so fail loudly rather than partially apply.
       */
      const spies: ExtendTrialSpies = setup({
        project: fakeProject({
          paymentProviderMeteredSubscriptionId: undefined,
        }),
      });

      await expect(
        ProjectService.extendTrial({
          projectId: PROJECT_ID,
          trialEndsAt: newTrialEndDate,
        }),
      ).rejects.toThrow(
        "This project has no usage subscription with the payment provider, so nothing was changed or charged. Contact support to set up the project's billing.",
      );

      expect(spies.extendTrial).not.toHaveBeenCalled();
      expect(spies.updateOneById).not.toHaveBeenCalled();
    });
  });

  describe("reading the project", () => {
    it("should select the trial date, customer id and both subscription ids as root", async () => {
      const spies: ExtendTrialSpies = setup();

      await ProjectService.extendTrial({
        projectId: PROJECT_ID,
        trialEndsAt: newTrialEndDate,
      });

      expect(spies.findOneById).toHaveBeenCalledWith({
        id: PROJECT_ID,
        select: {
          _id: true,
          trialEndsAt: true,
          paymentProviderCustomerId: true,
          paymentProviderSubscriptionId: true,
          paymentProviderMeteredSubscriptionId: true,
        },
        props: {
          isRoot: true,
        },
      });
    });
  });

  describe("pushing to the payment provider", () => {
    it("should send both subscription ids and the new date", async () => {
      const spies: ExtendTrialSpies = setup();

      await ProjectService.extendTrial({
        projectId: PROJECT_ID,
        trialEndsAt: newTrialEndDate,
      });

      expect(spies.extendTrial).toHaveBeenCalledWith({
        subscriptionId: SUBSCRIPTION_ID,
        meteredSubscriptionId: METERED_SUBSCRIPTION_ID,
        trialEndsAt: newTrialEndDate,
      });
    });

    it("should not require the customer to have a payment method", async () => {
      /*
       * A trial extension is most useful for a customer who has not entered a
       * card yet, so it deliberately does not gate on one the way changePlan
       * does.
       */
      setup();

      const hasPaymentMethods: jest.SpyInstance = jest.spyOn(
        BillingService,
        "hasPaymentMethods",
      );

      await ProjectService.extendTrial({
        projectId: PROJECT_ID,
        trialEndsAt: newTrialEndDate,
      });

      expect(hasPaymentMethods).not.toHaveBeenCalled();
    });

    it("should call the payment provider before writing the project row", async () => {
      const callOrder: Array<string> = [];

      jest
        .spyOn(ProjectService, "findOneById")
        .mockResolvedValue(fakeProject());
      jest
        .spyOn(BillingService, "getSubscriptionStatus")
        .mockResolvedValue(SubscriptionStatus.Trialing as never);

      jest.spyOn(BillingService, "extendTrial").mockImplementation((():
        | Promise<void>
        | undefined => {
        callOrder.push("stripe");
        return Promise.resolve();
      }) as never);

      jest.spyOn(ProjectService, "updateOneById").mockImplementation((():
        | Promise<void>
        | undefined => {
        callOrder.push("database");
        return Promise.resolve();
      }) as never);

      await ProjectService.extendTrial({
        projectId: PROJECT_ID,
        trialEndsAt: newTrialEndDate,
      });

      expect(callOrder).toEqual(["stripe", "database"]);
    });

    it("should not write to the project row when the payment provider rejects", async () => {
      /*
       * If Stripe refuses, the stored trial date has to stay put - otherwise
       * the customer sees a trial in the dashboard that they are actually
       * being billed for.
       */
      const spies: ExtendTrialSpies = setup({
        extendTrialError: new Error("Stripe API error"),
      });

      await expect(
        ProjectService.extendTrial({
          projectId: PROJECT_ID,
          trialEndsAt: newTrialEndDate,
        }),
      ).rejects.toThrow("Stripe API error");

      expect(spies.updateOneById).not.toHaveBeenCalled();
    });
  });

  describe("persisting the result", () => {
    it("should persist the trial date with isRoot and ignoreHooks", async () => {
      /*
       * Project.trialEndsAt has an empty update ACL, so nothing but a root
       * write can set it. ignoreHooks matches how changePlan persists.
       */
      const spies: ExtendTrialSpies = setup();

      await ProjectService.extendTrial({
        projectId: PROJECT_ID,
        trialEndsAt: newTrialEndDate,
      });

      expect(spies.updateOneById).toHaveBeenCalledWith({
        id: PROJECT_ID,
        data: {
          trialEndsAt: newTrialEndDate,
          paymentProviderSubscriptionStatus: SubscriptionStatus.Trialing,
          paymentProviderMeteredSubscriptionStatus: SubscriptionStatus.Trialing,
        },
        props: {
          isRoot: true,
          ignoreHooks: true,
        },
      });
    });

    it("should read both subscription statuses back from the payment provider", async () => {
      const spies: ExtendTrialSpies = setup();

      await ProjectService.extendTrial({
        projectId: PROJECT_ID,
        trialEndsAt: newTrialEndDate,
      });

      expect(spies.getSubscriptionStatus).toHaveBeenCalledWith(SUBSCRIPTION_ID);
      expect(spies.getSubscriptionStatus).toHaveBeenCalledWith(
        METERED_SUBSCRIPTION_ID,
      );
    });

    it("should persist whatever statuses the payment provider reports", async () => {
      /*
       * The statuses are read back rather than assumed to be Trialing: the
       * project row drives the customer's trial banner and the paywall, so it
       * has to match Stripe even when Stripe disagrees with what we expected.
       */
      const spies: ExtendTrialSpies = setup();

      spies.getSubscriptionStatus
        .mockResolvedValueOnce(SubscriptionStatus.Trialing as never)
        .mockResolvedValueOnce(SubscriptionStatus.Active as never);

      await ProjectService.extendTrial({
        projectId: PROJECT_ID,
        trialEndsAt: newTrialEndDate,
      });

      expect(spies.updateOneById).toHaveBeenCalledWith(
        expect.objectContaining({
          data: {
            trialEndsAt: newTrialEndDate,
            paymentProviderSubscriptionStatus: SubscriptionStatus.Trialing,
            paymentProviderMeteredSubscriptionStatus: SubscriptionStatus.Active,
          },
        }),
      );
    });
  });

  describe("voiding open invoices alongside the extension", () => {
    it("should leave open invoices untouched when voidOpenInvoices is omitted or false", async () => {
      setup();
      const voidOpenSpy: jest.SpyInstance = jest.spyOn(
        BillingInvoiceService,
        "voidOpenInvoicesForProject",
      );

      const omittedResult: ExtendTrialResult = await ProjectService.extendTrial(
        {
          projectId: PROJECT_ID,
          trialEndsAt: newTrialEndDate,
        },
      );
      const falseResult: ExtendTrialResult = await ProjectService.extendTrial({
        projectId: PROJECT_ID,
        trialEndsAt: newTrialEndDate,
        voidOpenInvoices: false,
      });

      expect(voidOpenSpy).not.toHaveBeenCalled();
      expect(omittedResult).toEqual({
        voidedInvoiceIds: [],
        failedToVoidInvoices: [],
      });
      expect(falseResult).toEqual({
        voidedInvoiceIds: [],
        failedToVoidInvoices: [],
      });
    });

    it("should extend the trial first, then void open invoices, then read statuses and persist", async () => {
      const order: Array<string> = [];
      const adminUserId: ObjectID = ObjectID.generate();

      jest
        .spyOn(ProjectService, "findOneById")
        .mockResolvedValue(fakeProject());
      jest.spyOn(BillingService, "extendTrial").mockImplementation((():
        | Promise<void>
        | undefined => {
        order.push("extendTrial");
        return Promise.resolve();
      }) as never);

      const voidOpenSpy: jest.SpyInstance = jest
        .spyOn(BillingInvoiceService, "voidOpenInvoicesForProject")
        .mockImplementation((async () => {
          order.push("voidOpenInvoices");
          return {
            voidedInvoiceIds: ["in_open_1"],
            failedToVoidInvoices: [],
          };
        }) as never);

      jest
        .spyOn(BillingService, "getSubscriptionStatus")
        .mockImplementation((async () => {
          order.push("getSubscriptionStatus");
          return SubscriptionStatus.Trialing;
        }) as never);

      jest
        .spyOn(ProjectService, "updateOneById")
        .mockImplementation((async () => {
          order.push("updateOneById");
          return 1;
        }) as never);

      const result: ExtendTrialResult = await ProjectService.extendTrial({
        projectId: PROJECT_ID,
        trialEndsAt: newTrialEndDate,
        extendedByUserId: adminUserId,
        voidOpenInvoices: true,
      });

      expect(order).toEqual([
        "extendTrial",
        "voidOpenInvoices",
        "getSubscriptionStatus",
        "getSubscriptionStatus",
        "updateOneById",
      ]);
      expect(voidOpenSpy).toHaveBeenCalledWith({
        projectId: PROJECT_ID,
        paymentProviderCustomerId: EXTEND_CUSTOMER_ID,
        voidedByUserId: adminUserId,
      });
      expect(result).toEqual({
        voidedInvoiceIds: ["in_open_1"],
        failedToVoidInvoices: [],
      });
    });

    it("should NOT void any invoice when BillingService.extendTrial fails", async () => {
      setup({ extendTrialError: new Error("Stripe refused trial_end") });
      const voidOpenSpy: jest.SpyInstance = jest.spyOn(
        BillingInvoiceService,
        "voidOpenInvoicesForProject",
      );

      await expect(
        ProjectService.extendTrial({
          projectId: PROJECT_ID,
          trialEndsAt: newTrialEndDate,
          voidOpenInvoices: true,
        }),
      ).rejects.toThrow("Stripe refused trial_end");

      expect(voidOpenSpy).not.toHaveBeenCalled();
    });

    it("should skip voiding cleanly when the project has no paymentProviderCustomerId", async () => {
      const spies: ExtendTrialSpies = setup({
        project: fakeProject({ paymentProviderCustomerId: undefined }),
      });
      const voidOpenSpy: jest.SpyInstance = jest.spyOn(
        BillingInvoiceService,
        "voidOpenInvoicesForProject",
      );

      const result: ExtendTrialResult = await ProjectService.extendTrial({
        projectId: PROJECT_ID,
        trialEndsAt: newTrialEndDate,
        voidOpenInvoices: true,
      });

      expect(voidOpenSpy).not.toHaveBeenCalled();
      expect(spies.updateOneById).toHaveBeenCalled();
      expect(result).toEqual({
        voidedInvoiceIds: [],
        failedToVoidInvoices: [],
      });
    });

    it("should persist the extended trial and return partial void failures without aborting", async () => {
      const spies: ExtendTrialSpies = setup();
      jest
        .spyOn(BillingInvoiceService, "voidOpenInvoicesForProject")
        .mockResolvedValue({
          voidedInvoiceIds: ["in_open_1"],
          failedToVoidInvoices: [
            {
              invoiceId: "in_open_2",
              invoiceNumber: "ACME-0009",
              error: "Rate limited",
            },
          ],
        });

      const result: ExtendTrialResult = await ProjectService.extendTrial({
        projectId: PROJECT_ID,
        trialEndsAt: newTrialEndDate,
        voidOpenInvoices: true,
      });

      expect(spies.updateOneById).toHaveBeenCalled();
      expect(result).toEqual({
        voidedInvoiceIds: ["in_open_1"],
        failedToVoidInvoices: [
          {
            invoiceId: "in_open_2",
            invoiceNumber: "ACME-0009",
            error: "Rate limited",
          },
        ],
      });
    });

    it("should persist the extended trial and report voidOpenInvoicesError when reading invoices fails", async () => {
      const spies: ExtendTrialSpies = setup();
      jest
        .spyOn(BillingInvoiceService, "voidOpenInvoicesForProject")
        .mockRejectedValue(new Error("Stripe invoices endpoint unavailable"));

      const result: ExtendTrialResult = await ProjectService.extendTrial({
        projectId: PROJECT_ID,
        trialEndsAt: newTrialEndDate,
        voidOpenInvoices: true,
      });

      expect(spies.updateOneById).toHaveBeenCalled();
      expect(result).toEqual({
        voidedInvoiceIds: [],
        failedToVoidInvoices: [],
        voidOpenInvoicesError: "Stripe invoices endpoint unavailable",
      });
    });
  });
});

const CUSTOMER_ID: string = "cus_789";
const PLAN_ID: string = "monthly_growth_plan_id";
const REACTIVATED_SUBSCRIPTION_ID: string = "sub_main_new_789";
const REACTIVATED_METERED_SUBSCRIPTION_ID: string = "sub_metered_new_012";

function fakeReactivationProject(overrides?: Record<string, unknown>): Project {
  return {
    id: PROJECT_ID,
    _id: PROJECT_ID.toString(),
    trialEndsAt: OneUptimeDate.getSomeDaysAfter(20),
    paymentProviderCustomerId: CUSTOMER_ID,
    paymentProviderSubscriptionId: SUBSCRIPTION_ID,
    paymentProviderMeteredSubscriptionId: METERED_SUBSCRIPTION_ID,
    paymentProviderSubscriptionSeats: 4,
    paymentProviderPlanId: PLAN_ID,
    ...overrides,
  } as unknown as Project;
}

/*
 * reactiveSubscription puts a project back on its plan after payment recovers.
 * It goes through BillingService.changePlan, which cancels both subscriptions
 * and creates replacements - so a trial the project still has to run exists
 * only if it is handed to those replacements and then written back.
 *
 * These tests pin that, because dropping it bills a customer whose trial a
 * master admin extended as a goodwill gesture on the spot.
 */
/*
 * Pushing a trial's end out puts lapsed subscriptions back into `trialing`,
 * which serves the project again: which projects were served is read before
 * the hook-free write, and the project resumed after it, so the probe work
 * its probes' claims set aside is made due now (ProjectsServedAgain, #12697).
 */
describe("ProjectService.extendTrial: a project the trial serves again", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  it("is read before the write and resumed after it", async () => {
    const order: Array<string> = [];
    const servedBefore: Set<string> = new Set();

    jest.spyOn(ProjectService, "findOneById").mockResolvedValue(fakeProject());
    jest
      .spyOn(BillingService, "extendTrial")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(BillingService, "getSubscriptionStatus")
      .mockResolvedValue(SubscriptionStatus.Trialing as never);

    const updateOneById: jest.SpyInstance = jest
      .spyOn(ProjectService, "updateOneById")
      .mockImplementation(async (): Promise<number> => {
        order.push("write");
        return 1;
      });

    const readServedBefore: jest.SpyInstance = jest
      .spyOn(ProjectsServedAgain, "readServedBefore")
      .mockImplementation(async (): Promise<Set<string>> => {
        order.push("read");
        return servedBefore;
      });

    const resume: jest.SpyInstance = jest
      .spyOn(ProjectsServedAgain, "resume")
      .mockImplementation(async (): Promise<void> => {
        order.push("resume");
      });

    const trialEndsAt: Date = OneUptimeDate.getSomeDaysAfter(30);

    await ProjectService.extendTrial({
      projectId: PROJECT_ID,
      trialEndsAt: trialEndsAt,
    });

    const written: unknown = (
      updateOneById.mock.calls[0]![0] as { data: unknown }
    ).data;

    expect(order).toEqual(["read", "write", "resume"]);
    expect(readServedBefore).toHaveBeenCalledWith([PROJECT_ID], written);
    expect(written).toEqual({
      trialEndsAt: trialEndsAt,
      paymentProviderSubscriptionStatus: SubscriptionStatus.Trialing,
      paymentProviderMeteredSubscriptionStatus: SubscriptionStatus.Trialing,
    });
    expect(resume).toHaveBeenCalledWith({
      projectIds: [PROJECT_ID],
      servedBefore: servedBefore,
    });
  });
});

describe("ProjectService.reactiveSubscription", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  interface ReactivationSpies {
    findOneById: jest.SpyInstance;
    getUniqueTeamMemberCountInProject: jest.SpyInstance;
    changePlan: jest.SpyInstance;
    getSubscriptionStatus: jest.SpyInstance;
    updateOneById: jest.SpyInstance;
  }

  function setupReactivation(data?: {
    project?: Project;

    /*
     * The trial the payment provider reports on the subscriptions it created.
     * Omitted means it reported none.
     */
    billingTrialEndsAt?: Date | undefined;
  }): ReactivationSpies {
    const findOneById: jest.SpyInstance = jest
      .spyOn(ProjectService, "findOneById")
      .mockResolvedValue(data?.project || fakeReactivationProject());

    const getUniqueTeamMemberCountInProject: jest.SpyInstance = jest
      .spyOn(TeamMemberService, "getUniqueTeamMemberCountInProject")
      .mockResolvedValue(6);

    jest
      .spyOn(SubscriptionPlan, "getSubscriptionPlanById")
      .mockReturnValue(
        new SubscriptionPlan(
          PLAN_ID,
          "yearly_growth_plan_id",
          "Growth",
          25,
          250,
          2,
          14,
        ),
      );

    const changePlan: jest.SpyInstance = jest
      .spyOn(BillingService, "changePlan")
      .mockResolvedValue({
        subscriptionId: REACTIVATED_SUBSCRIPTION_ID,
        meteredSubscriptionId: REACTIVATED_METERED_SUBSCRIPTION_ID,
        trialEndsAt: data?.billingTrialEndsAt,
        subscriptionIdsPendingCancellation: [],
      } as never);

    const getSubscriptionStatus: jest.SpyInstance = jest
      .spyOn(BillingService, "getSubscriptionStatus")
      .mockResolvedValue(SubscriptionStatus.Active as never);

    const updateOneById: jest.SpyInstance = jest
      .spyOn(ProjectService, "updateOneById")
      .mockResolvedValue(undefined as never);

    return {
      findOneById,
      getUniqueTeamMemberCountInProject,
      changePlan,
      getSubscriptionStatus,
      updateOneById,
    };
  }

  function getUpdatedData(spies: ReactivationSpies): Record<string, unknown> {
    return (
      spies.updateOneById.mock.calls[0]![0] as {
        data: Record<string, unknown>;
      }
    ).data;
  }

  describe("reading the project", () => {
    it("should select the trial date", async () => {
      /*
       * Without this column in the select the trial date reads back undefined
       * and every extension is silently dropped - which is the bug this
       * suite exists for.
       */
      const spies: ReactivationSpies = setupReactivation();

      await ProjectService.reactiveSubscription(PROJECT_ID);

      expect(spies.findOneById).toHaveBeenCalledWith(
        expect.objectContaining({
          select: expect.objectContaining({
            trialEndsAt: true,
          }),
        }),
      );
    });
  });

  describe("recovering a pending seat synchronization", () => {
    it.each([null, undefined])(
      "uses persisted memberships when acknowledged seats are %s",
      async (seats: null | undefined) => {
        const spies: ReactivationSpies = setupReactivation({
          project: fakeReactivationProject({
            paymentProviderSubscriptionSeats: seats,
          }),
        });

        await ProjectService.reactiveSubscription(PROJECT_ID);

        expect(spies.getUniqueTeamMemberCountInProject).toHaveBeenCalledWith(
          PROJECT_ID,
        );
        expect(spies.changePlan).toHaveBeenCalledWith(
          expect.objectContaining({ quantity: 6 }),
        );
      },
    );

    it("retains an existing positive seat count", async () => {
      const spies: ReactivationSpies = setupReactivation();

      await ProjectService.reactiveSubscription(PROJECT_ID);

      expect(spies.getUniqueTeamMemberCountInProject).not.toHaveBeenCalled();
      expect(spies.changePlan).toHaveBeenCalledWith(
        expect.objectContaining({ quantity: 4 }),
      );
    });

    it("does not contact the provider when reading memberships fails", async () => {
      const spies: ReactivationSpies = setupReactivation({
        project: fakeReactivationProject({
          paymentProviderSubscriptionSeats: null,
        }),
      });
      const failure: Error = new Error("Membership lookup unavailable");
      spies.getUniqueTeamMemberCountInProject.mockRejectedValue(failure);

      await expect(
        ProjectService.reactiveSubscription(PROJECT_ID),
      ).rejects.toThrow(failure);

      expect(spies.changePlan).not.toHaveBeenCalled();
      expect(spies.getSubscriptionStatus).not.toHaveBeenCalled();
      expect(spies.updateOneById).not.toHaveBeenCalled();
    });

    it.each([null, undefined])(
      "rejects a project without members when acknowledged seats are %s",
      async (seats: null | undefined) => {
        const spies: ReactivationSpies = setupReactivation({
          project: fakeReactivationProject({
            paymentProviderSubscriptionSeats: seats,
          }),
        });
        spies.getUniqueTeamMemberCountInProject.mockResolvedValue(0);

        await expect(
          ProjectService.reactiveSubscription(PROJECT_ID),
        ).rejects.toThrow(
          "This project's subscription does not say how many seats it has, so nothing was changed or charged. Contact support to set up the project's billing.",
        );

        expect(spies.changePlan).not.toHaveBeenCalled();
        expect(spies.updateOneById).not.toHaveBeenCalled();
      },
    );

    it("preserves the existing rejection of an acknowledged zero count", async () => {
      const spies: ReactivationSpies = setupReactivation({
        project: fakeReactivationProject({
          paymentProviderSubscriptionSeats: 0,
        }),
      });

      await expect(
        ProjectService.reactiveSubscription(PROJECT_ID),
      ).rejects.toThrow(
        "This project's subscription does not say how many seats it has, so nothing was changed or charged. Contact support to set up the project's billing.",
      );

      expect(spies.getUniqueTeamMemberCountInProject).not.toHaveBeenCalled();
      expect(spies.changePlan).not.toHaveBeenCalled();
      expect(spies.updateOneById).not.toHaveBeenCalled();
    });
  });

  describe("carrying the trial onto the new subscriptions", () => {
    it("should send a trial that is still running as endTrialAt", async () => {
      const trialEndsAt: Date = OneUptimeDate.getSomeDaysAfter(30);

      const spies: ReactivationSpies = setupReactivation({
        project: fakeReactivationProject({ trialEndsAt: trialEndsAt }),
      });

      await ProjectService.reactiveSubscription(PROJECT_ID);

      expect(spies.changePlan).toHaveBeenCalledWith(
        expect.objectContaining({
          endTrialAt: trialEndsAt,
        }),
      );
    });

    it("should not send a trial that has already lapsed", async () => {
      /*
       * Reactivation is not the place to hand out free service: a project
       * whose trial ran out months ago goes back onto its plan billing.
       */
      const spies: ReactivationSpies = setupReactivation({
        project: fakeReactivationProject({
          trialEndsAt: OneUptimeDate.getSomeDaysAgo(30),
        }),
      });

      await ProjectService.reactiveSubscription(PROJECT_ID);

      expect(spies.changePlan).toHaveBeenCalledWith(
        expect.objectContaining({
          endTrialAt: undefined,
        }),
      );
    });

    it("should not send a trial when the project has none", async () => {
      const spies: ReactivationSpies = setupReactivation({
        project: fakeReactivationProject({ trialEndsAt: null }),
      });

      await ProjectService.reactiveSubscription(PROJECT_ID);

      expect(spies.changePlan).toHaveBeenCalledWith(
        expect.objectContaining({
          endTrialAt: undefined,
        }),
      );
    });
  });

  describe("persisting the result", () => {
    it("should persist the trial date the payment provider reports", async () => {
      /*
       * The payment provider is what actually charges the customer, so the
       * date it puts on the new subscriptions wins over the one requested.
       */
      const billingTrialEndsAt: Date = OneUptimeDate.getSomeDaysAfter(45);

      const spies: ReactivationSpies = setupReactivation({
        project: fakeReactivationProject({
          trialEndsAt: OneUptimeDate.getSomeDaysAfter(20),
        }),
        billingTrialEndsAt: billingTrialEndsAt,
      });

      await ProjectService.reactiveSubscription(PROJECT_ID);

      expect(getUpdatedData(spies)["trialEndsAt"]).toEqual(billingTrialEndsAt);
    });

    it("should fall back to the trial it sent when the provider reports none", async () => {
      const trialEndsAt: Date = OneUptimeDate.getSomeDaysAfter(30);

      const spies: ReactivationSpies = setupReactivation({
        project: fakeReactivationProject({ trialEndsAt: trialEndsAt }),
      });

      await ProjectService.reactiveSubscription(PROJECT_ID);

      expect(getUpdatedData(spies)["trialEndsAt"]).toEqual(trialEndsAt);
    });

    it("should leave the stored trial date alone when there is no trial", async () => {
      /*
       * A project that stopped trialing long ago keeps the date it ended on
       * rather than being stamped with a fresh one by an unrelated
       * reactivation.
       */
      const spies: ReactivationSpies = setupReactivation({
        project: fakeReactivationProject({
          trialEndsAt: OneUptimeDate.getSomeDaysAgo(30),
        }),
      });

      await ProjectService.reactiveSubscription(PROJECT_ID);

      expect(Object.keys(getUpdatedData(spies))).not.toContain("trialEndsAt");
    });

    it("should still persist the new subscription ids and statuses", async () => {
      const spies: ReactivationSpies = setupReactivation();

      spies.getSubscriptionStatus
        .mockResolvedValueOnce(SubscriptionStatus.Trialing as never)
        .mockResolvedValueOnce(SubscriptionStatus.Active as never);

      await ProjectService.reactiveSubscription(PROJECT_ID);

      expect(getUpdatedData(spies)).toEqual(
        expect.objectContaining({
          paymentProviderSubscriptionId: REACTIVATED_SUBSCRIPTION_ID,
          paymentProviderMeteredSubscriptionId:
            REACTIVATED_METERED_SUBSCRIPTION_ID,
          paymentProviderSubscriptionStatus: SubscriptionStatus.Trialing,
          paymentProviderMeteredSubscriptionStatus: SubscriptionStatus.Active,
        }),
      );
    });

    it("should write the project row as root", async () => {
      // Project.trialEndsAt has an empty update ACL - only a root write sets it.
      const spies: ReactivationSpies = setupReactivation();

      await ProjectService.reactiveSubscription(PROJECT_ID);

      expect(spies.updateOneById).toHaveBeenCalledWith(
        expect.objectContaining({
          id: PROJECT_ID,
          props: {
            isRoot: true,
          },
        }),
      );
    });
  });

  describe("the goodwill extension it exists to protect", () => {
    it("should keep an extended trial across a reactivation", async () => {
      /*
       * The end-to-end shape of the bug: support extends a customer's trial,
       * their subscription is later reactivated, and the extension has to
       * still be there afterwards - on the new subscriptions and on the row.
       */
      const extendedTrialEndsAt: Date = OneUptimeDate.getSomeDaysAfter(60);

      const spies: ReactivationSpies = setupReactivation({
        project: fakeReactivationProject({
          trialEndsAt: extendedTrialEndsAt,
        }),
        billingTrialEndsAt: extendedTrialEndsAt,
      });

      await ProjectService.reactiveSubscription(PROJECT_ID);

      expect(spies.changePlan).toHaveBeenCalledWith(
        expect.objectContaining({
          endTrialAt: extendedTrialEndsAt,
        }),
      );

      expect(getUpdatedData(spies)["trialEndsAt"]).toEqual(extendedTrialEndsAt);
    });
  });
});
