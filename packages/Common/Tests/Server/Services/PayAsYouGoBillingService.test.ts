import {
  LiveUsageAuthorization,
  MeteredReportAuthorization,
  Service,
} from "../../../Server/Services/PayAsYouGoBillingService";
import BillingService from "../../../Server/Services/BillingService";
import ProjectService from "../../../Server/Services/ProjectService";
import PromoCodeService from "../../../Server/Services/PromoCodeService";
import Project from "../../../Models/DatabaseModels/Project";
import PromoCode from "../../../Models/DatabaseModels/PromoCode";
import SubscriptionPlan, {
  PlanType,
} from "../../../Types/Billing/SubscriptionPlan";
import PaymentRequiredException from "../../../Types/Exception/PaymentRequiredException";
import ObjectID from "../../../Types/ObjectID";
import SubscriptionStatus from "../../../Types/Billing/SubscriptionStatus";
import CloudMarketplace from "../../../Types/Marketplace/CloudMarketplace";
import Stripe from "stripe";
import { getJestSpyOn } from "../../Spy";
import logger from "../../../Server/Utils/Logger";
import { afterEach, beforeEach, describe, expect, it } from "@jest/globals";

const PROJECT_ID: ObjectID = ObjectID.generate();
const OTHER_PROJECT_ID: ObjectID = ObjectID.generate();

const GROWTH_PLAN: SubscriptionPlan = new SubscriptionPlan(
  "growth",
  "growth_yearly",
  PlanType.Growth,
  20,
  200,
  1,
  14,
);

const ACTIVE_INVOICE_AGREEMENT: Partial<Stripe.Subscription> = {
  customer: "cus_project",
  status: "active",
  collection_method: "send_invoice",
};

jest.mock("../../../Server/Services/BillingService", () => {
  return {
    __esModule: true,
    default: {
      isBillingEnabled: jest.fn(),
      hasPaymentMethods: jest.fn(),
      getSubscription: jest.fn(),
      getMeteredBillingStartDate: jest.fn(),
    },
  };
});
jest.mock("../../../Server/Services/ProjectService", () => {
  return {
    __esModule: true,
    default: {
      findOneById: jest.fn(),
      findOneBy: jest.fn(),
      updateColumnsByIdWithoutHooks: jest.fn(),
    },
  };
});
jest.mock("../../../Server/Services/PromoCodeService", () => {
  return {
    __esModule: true,
    default: { findOneBy: jest.fn() },
  };
});

describe("PayAsYouGoBillingService", () => {
  let service: Service;
  let project: Project;
  let findProject: jest.SpyInstance;
  let hasPaymentMethods: jest.SpyInstance;
  let getSubscription: jest.SpyInstance;
  let getPlan: jest.SpyInstance;
  let keepBillingStart: jest.SpyInstance;

  beforeEach(() => {
    jest.clearAllMocks();
    service = new Service();
    project = Object.assign(new Project(), {
      paymentProviderPlanId: "free",
      paymentProviderCustomerId: "cus_project",
      paymentProviderSubscriptionId: "sub_project",
    });
    findProject = getJestSpyOn(ProjectService, "findOneById").mockResolvedValue(
      project,
    );
    /*
     * The project row's copy of its billing start
     * (Project.meteredBillingStartsAt), written as the real statement writes
     * it: only while the row has none.
     */
    keepBillingStart = getJestSpyOn(
      ProjectService,
      "updateColumnsByIdWithoutHooks",
    ).mockImplementation((async (input: {
      data: { meteredBillingStartsAt: Date };
    }): Promise<void> => {
      if (!project.meteredBillingStartsAt) {
        project.meteredBillingStartsAt = input.data.meteredBillingStartsAt;
      }
    }) as never);
    hasPaymentMethods = getJestSpyOn(
      BillingService,
      "hasPaymentMethods",
    ).mockResolvedValue(false);
    getJestSpyOn(BillingService, "isBillingEnabled").mockReturnValue(true);
    getJestSpyOn(PromoCodeService, "findOneBy").mockResolvedValue(null);
    getPlan = getJestSpyOn(
      SubscriptionPlan,
      "getSubscriptionPlanById",
    ).mockReturnValue(
      new SubscriptionPlan("free", "free_yearly", PlanType.Free, 0, 0, 0, 0),
    );
    getSubscription = getJestSpyOn(
      BillingService,
      "getSubscription",
    ).mockResolvedValue({
      customer: "cus_project",
      status: "active",
      collection_method: "charge_automatically",
    });
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  it("allows self-hosted use without consulting projects or payment providers", async () => {
    getJestSpyOn(BillingService, "isBillingEnabled").mockReturnValue(false);
    await expect(
      service.requirePayAsYouGo(PROJECT_ID),
    ).resolves.toBeUndefined();
    expect(findProject).not.toHaveBeenCalled();
    expect(hasPaymentMethods).not.toHaveBeenCalled();
  });

  it("rejects a Free account with a signup subscription but no card", async () => {
    await expect(service.canUsePayAsYouGo(PROJECT_ID)).resolves.toBe(false);
    await expect(service.requirePayAsYouGo(PROJECT_ID)).rejects.toBeInstanceOf(
      PaymentRequiredException,
    );
    await expect(service.requirePayAsYouGo(PROJECT_ID)).rejects.toThrow(
      "Project Settings > Billing and Invoices > Billing",
    );
    expect(getSubscription).not.toHaveBeenCalled();
    expect(findProject).toHaveBeenCalledWith(
      expect.objectContaining({
        id: PROJECT_ID,
        props: { isRoot: true, ignoreHooks: true },
      }),
    );
  });

  it("allows a Free project after a payment method has been added", async () => {
    hasPaymentMethods.mockResolvedValue(true);
    await expect(
      service.requirePayAsYouGo(PROJECT_ID),
    ).resolves.toBeUndefined();
    expect(hasPaymentMethods).toHaveBeenCalledWith("cus_project");
  });

  describe.each([PlanType.Growth, PlanType.Scale, PlanType.Enterprise])(
    "%s plan payment-method exemption",
    (planType: PlanType) => {
      beforeEach(() => {
        getPlan.mockRestore();
        getJestSpyOn(SubscriptionPlan, "getSubscriptionPlans").mockReturnValue([
          new SubscriptionPlan(
            "paid_monthly",
            "paid_yearly",
            planType,
            20,
            200,
            1,
            14,
          ),
        ]);
        hasPaymentMethods.mockRejectedValue(
          new Error("Payment provider unavailable"),
        );
        getSubscription.mockRejectedValue(
          new Error("Payment provider unavailable"),
        );
      });

      it.each(["paid_monthly", "paid_yearly"])(
        "allows %s without consulting the payment provider",
        async (planId: string) => {
          project.paymentProviderPlanId = planId;
          await expect(
            service.canUsePayAsYouGo(PROJECT_ID, { useCache: false }),
          ).resolves.toBe(true);
          await expect(
            service.requirePayAsYouGo(PROJECT_ID),
          ).resolves.toBeUndefined();
          expect(hasPaymentMethods).not.toHaveBeenCalled();
          expect(getSubscription).not.toHaveBeenCalled();
        },
      );

      it("does not require a Stripe customer or subscription for admission", async () => {
        project.paymentProviderPlanId = "paid_monthly";
        delete project.paymentProviderCustomerId;
        delete project.paymentProviderSubscriptionId;
        await expect(service.canUsePayAsYouGo(PROJECT_ID)).resolves.toBe(true);
        expect(hasPaymentMethods).not.toHaveBeenCalled();
        expect(getSubscription).not.toHaveBeenCalled();
      });

      it("authorizes direct metered usage for the subscription's paid project", async () => {
        project.paymentProviderPlanId = "paid_yearly";
        const owner: Project = new Project();
        owner.id = PROJECT_ID;
        getJestSpyOn(ProjectService, "findOneBy").mockResolvedValue(owner);
        const subscription: Stripe.Subscription = {
          customer: "cus_project",
        } as Stripe.Subscription;
        await expect(
          service.requireMeteredSubscriptionPayment(subscription),
        ).resolves.toBeUndefined();
        const authorization: LiveUsageAuthorization | null =
          await service.authorizeUsageNow(PROJECT_ID);
        expect(authorization).not.toBeNull();
        expect(
          service.isLiveAuthorizationFor(
            authorization || undefined,
            PROJECT_ID,
          ),
        ).toBe(true);
        expect(hasPaymentMethods).not.toHaveBeenCalled();
        expect(getSubscription).not.toHaveBeenCalled();
      });
    },
  );

  it("does not cache a rejection, so adding a payment method takes effect immediately", async () => {
    await expect(service.canUsePayAsYouGo(PROJECT_ID)).resolves.toBe(false);
    hasPaymentMethods.mockResolvedValue(true);
    await expect(service.canUsePayAsYouGo(PROJECT_ID)).resolves.toBe(true);
    expect(hasPaymentMethods).toHaveBeenCalledTimes(2);
  });

  /*
   * The telemetry admission path re-checks billing for every ingested batch.
   * With denials uncached that was a payment-provider read per batch for every
   * unpaid project, which is enough to hold the whole Stripe account at its
   * rate limit and take the billing page down with it.
   */
  describe("denial caching on the admission path", () => {
    it("still reads through a denial for ordinary callers", async () => {
      hasPaymentMethods.mockResolvedValue(false);
      await expect(service.canUsePayAsYouGo(PROJECT_ID)).resolves.toBe(false);
      hasPaymentMethods.mockResolvedValue(true);
      await expect(service.canUsePayAsYouGo(PROJECT_ID)).resolves.toBe(true);
      expect(hasPaymentMethods).toHaveBeenCalledTimes(2);
    });

    it("answers a repeat admission check from the cached denial", async () => {
      hasPaymentMethods.mockResolvedValue(false);
      await expect(
        service.canUsePayAsYouGo(PROJECT_ID, { allowStaleDenial: true }),
      ).resolves.toBe(false);
      await expect(
        service.canUsePayAsYouGo(PROJECT_ID, { allowStaleDenial: true }),
      ).resolves.toBe(false);
      await expect(
        service.canUsePayAsYouGo(PROJECT_ID, { allowStaleDenial: true }),
      ).resolves.toBe(false);
      // One provider read for three admission checks, not three.
      expect(hasPaymentMethods).toHaveBeenCalledTimes(1);
    });

    it("stops trusting a denial after ten seconds", async () => {
      const now: jest.SpyInstance = getJestSpyOn(Date, "now").mockReturnValue(
        100_000,
      );
      hasPaymentMethods.mockResolvedValue(false);
      await service.canUsePayAsYouGo(PROJECT_ID, { allowStaleDenial: true });
      await service.canUsePayAsYouGo(PROJECT_ID, { allowStaleDenial: true });
      expect(hasPaymentMethods).toHaveBeenCalledTimes(1);

      now.mockReturnValue(110_001);
      hasPaymentMethods.mockResolvedValue(true);
      await expect(
        service.canUsePayAsYouGo(PROJECT_ID, { allowStaleDenial: true }),
      ).resolves.toBe(true);
      expect(hasPaymentMethods).toHaveBeenCalledTimes(2);
    });

    it("honours a card added a moment ago once the payment methods are re-read", async () => {
      hasPaymentMethods.mockResolvedValue(false);
      await expect(
        service.canUsePayAsYouGo(PROJECT_ID, { allowStaleDenial: true }),
      ).resolves.toBe(false);

      /*
       * What BillingPaymentMethodService does after syncing the project's
       * payment methods from the provider - which is what the billing page
       * triggers immediately after a card is added.
       */
      service.invalidate(PROJECT_ID);
      hasPaymentMethods.mockResolvedValue(true);

      await expect(
        service.canUsePayAsYouGo(PROJECT_ID, { allowStaleDenial: true }),
      ).resolves.toBe(true);
      expect(hasPaymentMethods).toHaveBeenCalledTimes(2);
    });

    it("keeps a cached denial project-scoped", async () => {
      hasPaymentMethods.mockResolvedValue(false);
      await service.canUsePayAsYouGo(PROJECT_ID, { allowStaleDenial: true });
      await service.canUsePayAsYouGo(OTHER_PROJECT_ID, {
        allowStaleDenial: true,
      });
      expect(hasPaymentMethods).toHaveBeenCalledTimes(2);
    });

    it("still refuses admission from a cached denial", async () => {
      hasPaymentMethods.mockResolvedValue(false);
      await expect(
        service.requirePayAsYouGo(PROJECT_ID, { allowStaleDenial: true }),
      ).rejects.toBeInstanceOf(PaymentRequiredException);
      await expect(
        service.requirePayAsYouGo(PROJECT_ID, { allowStaleDenial: true }),
      ).rejects.toBeInstanceOf(PaymentRequiredException);
      expect(hasPaymentMethods).toHaveBeenCalledTimes(1);
    });
  });

  it("caches positive admission checks for at most sixty seconds", async () => {
    const now: jest.SpyInstance = getJestSpyOn(Date, "now").mockReturnValue(
      100_000,
    );
    hasPaymentMethods.mockResolvedValue(true);
    await service.canUsePayAsYouGo(PROJECT_ID);
    await service.canUsePayAsYouGo(PROJECT_ID);
    expect(findProject).toHaveBeenCalledTimes(1);
    now.mockReturnValue(160_001);
    hasPaymentMethods.mockResolvedValue(false);
    await expect(service.canUsePayAsYouGo(PROJECT_ID)).resolves.toBe(false);
    expect(findProject).toHaveBeenCalledTimes(2);
  });

  it("never shares cached eligibility between projects", async () => {
    hasPaymentMethods.mockResolvedValueOnce(true).mockResolvedValue(false);
    await service.canUsePayAsYouGo(PROJECT_ID);
    await expect(service.canUsePayAsYouGo(OTHER_PROJECT_ID)).resolves.toBe(
      false,
    );
  });

  it("fresh billing checks bypass and invalidate positive admission cache", async () => {
    hasPaymentMethods.mockResolvedValueOnce(true).mockResolvedValue(false);
    await service.canUsePayAsYouGo(PROJECT_ID);
    await expect(
      service.canUsePayAsYouGo(PROJECT_ID, { useCache: false }),
    ).resolves.toBe(false);
    await expect(service.canUsePayAsYouGo(PROJECT_ID)).resolves.toBe(false);
    expect(hasPaymentMethods).toHaveBeenCalledTimes(3);
  });

  it.each(["paymentProviderPlanId", "paymentProviderCustomerId"])(
    "denies incomplete onboarding without %s",
    async (field: string) => {
      (project as unknown as Record<string, unknown>)[field] = undefined;
      await expect(service.canUsePayAsYouGo(PROJECT_ID)).resolves.toBe(false);
      expect(hasPaymentMethods).not.toHaveBeenCalled();
    },
  );

  it("denies a missing project", async () => {
    findProject.mockResolvedValue(null);
    await expect(service.canUsePayAsYouGo(PROJECT_ID)).resolves.toBe(false);
  });

  it("denies an unrecognized plan even when the caller has a card", async () => {
    getPlan.mockReturnValue(undefined);
    hasPaymentMethods.mockResolvedValue(true);
    await expect(service.canUsePayAsYouGo(PROJECT_ID)).resolves.toBe(false);
  });

  it("preserves explicit reseller billing agreements", async () => {
    project.resellerId = ObjectID.generate();
    project.resellerPlanId = ObjectID.generate();
    delete project.paymentProviderCustomerId;
    getJestSpyOn(PromoCodeService, "findOneBy").mockResolvedValue(
      new PromoCode(),
    );
    await expect(service.canUsePayAsYouGo(PROJECT_ID)).resolves.toBe(true);
    expect(hasPaymentMethods).not.toHaveBeenCalled();
    expect(PromoCodeService.findOneBy).toHaveBeenCalledWith(
      expect.objectContaining({
        query: {
          projectId: PROJECT_ID,
          resellerId: project.resellerId,
          isPromoCodeUsed: true,
        },
      }),
    );
  });

  it("requires a redeemed license bound to this project before granting a reseller exemption", async () => {
    project.resellerId = ObjectID.generate();
    project.resellerPlanId = ObjectID.generate();
    await expect(service.canUsePayAsYouGo(PROJECT_ID)).resolves.toBe(false);
  });

  it("does not treat an incomplete reseller reference as payment authorization", async () => {
    project.resellerId = ObjectID.generate();
    await expect(service.canUsePayAsYouGo(PROJECT_ID)).resolves.toBe(false);
  });

  describe("projects billed by a cloud marketplace", () => {
    beforeEach(() => {
      // A project created for a marketplace purchase: no card customer, no card subscription.
      project.billingMarketplace = CloudMarketplace.AWS;
      delete project.paymentProviderCustomerId;
      delete project.paymentProviderSubscriptionId;
    });

    it("may incur usage while the purchase is in force, without a card", async () => {
      project.paymentProviderSubscriptionStatus = SubscriptionStatus.Active;

      await expect(service.canUsePayAsYouGo(PROJECT_ID)).resolves.toBe(true);
      expect(hasPaymentMethods).not.toHaveBeenCalled();
    });

    it("counts a project with no status yet as in force, like every other project", async () => {
      delete project.paymentProviderSubscriptionStatus;

      await expect(service.canUsePayAsYouGo(PROJECT_ID)).resolves.toBe(true);
    });

    it("may not once the marketplace has suspended or cancelled the purchase", async () => {
      for (const status of [
        SubscriptionStatus.Unpaid,
        SubscriptionStatus.Canceled,
        SubscriptionStatus.Incomplete,
      ]) {
        project.paymentProviderSubscriptionStatus = status;
        service.invalidate(PROJECT_ID);

        await expect(service.canUsePayAsYouGo(PROJECT_ID)).resolves.toBe(false);
      }

      expect(hasPaymentMethods).not.toHaveBeenCalled();
    });

    it("has no Stripe telemetry cutoff: the marketplace bills every day of it", async () => {
      project.paymentProviderSubscriptionStatus = SubscriptionStatus.Active;
      const start: jest.SpyInstance = getJestSpyOn(
        BillingService,
        "getMeteredBillingStartDate",
      );

      await expect(
        service.getTelemetryBillingStartDate(PROJECT_ID),
      ).resolves.toBeUndefined();
      expect(start).not.toHaveBeenCalled();
    });
  });

  describe("paid subscriptions without a stored payment method", () => {
    beforeEach(() => {
      getPlan.mockReturnValue(GROWTH_PLAN);
    });

    it("preserves already authorized invoice history without a new cutoff", async () => {
      getSubscription.mockResolvedValue(ACTIVE_INVOICE_AGREEMENT);
      const start: jest.SpyInstance = getJestSpyOn(
        BillingService,
        "getMeteredBillingStartDate",
      );
      await expect(
        service.getTelemetryBillingStartDate(PROJECT_ID),
      ).resolves.toBeUndefined();
      expect(start).not.toHaveBeenCalled();
      expect(hasPaymentMethods).not.toHaveBeenCalled();
    });

    it.each([
      "active",
      "trialing",
      "unpaid",
      "canceled",
      "past_due",
      "incomplete",
    ])(
      "leaves %s subscription enforcement to the existing subscription checks",
      async (status: string) => {
        getSubscription.mockResolvedValue({
          customer: "cus_project",
          status,
          collection_method: "send_invoice",
        });
        await expect(service.canUsePayAsYouGo(PROJECT_ID)).resolves.toBe(true);
        expect(hasPaymentMethods).not.toHaveBeenCalled();
        expect(getSubscription).not.toHaveBeenCalled();
      },
    );
  });

  describe("plan changes", () => {
    it("allows an upgrade immediately on a fresh check after a cached Free denial", async () => {
      await expect(
        service.canUsePayAsYouGo(PROJECT_ID, { allowStaleDenial: true }),
      ).resolves.toBe(false);
      getPlan.mockReturnValue(GROWTH_PLAN);
      project.paymentProviderPlanId = "growth";
      await expect(
        service.canUsePayAsYouGo(PROJECT_ID, { useCache: false }),
      ).resolves.toBe(true);
      await expect(
        service.canUsePayAsYouGo(PROJECT_ID, { allowStaleDenial: true }),
      ).resolves.toBe(true);
      expect(hasPaymentMethods).toHaveBeenCalledTimes(1);
    });

    it("requires a card after a downgrade on the next fresh check", async () => {
      getPlan.mockReturnValueOnce(GROWTH_PLAN);
      await expect(service.canUsePayAsYouGo(PROJECT_ID)).resolves.toBe(true);
      await expect(
        service.canUsePayAsYouGo(PROJECT_ID, { useCache: false }),
      ).resolves.toBe(false);
      await expect(
        service.requirePayAsYouGo(PROJECT_ID),
      ).rejects.toBeInstanceOf(PaymentRequiredException);
    });

    it("does not keep a paid exemption past the admission cache lifetime", async () => {
      const now: jest.SpyInstance = getJestSpyOn(Date, "now").mockReturnValue(
        100_000,
      );
      getPlan.mockReturnValueOnce(GROWTH_PLAN);
      await expect(service.canUsePayAsYouGo(PROJECT_ID)).resolves.toBe(true);
      now.mockReturnValue(160_001);
      await expect(service.canUsePayAsYouGo(PROJECT_ID)).resolves.toBe(false);
      expect(hasPaymentMethods).toHaveBeenCalledTimes(1);
    });

    it("rechecks the plan after invalidation", async () => {
      getPlan.mockReturnValueOnce(GROWTH_PLAN);
      await expect(service.canUsePayAsYouGo(PROJECT_ID)).resolves.toBe(true);
      service.invalidate(PROJECT_ID);
      await expect(service.canUsePayAsYouGo(PROJECT_ID)).resolves.toBe(false);
    });
  });

  it("propagates provider failures rather than granting usage or treating debt as waived", async () => {
    hasPaymentMethods.mockRejectedValue(
      new Error("Payment provider unavailable"),
    );
    await expect(service.canUsePayAsYouGo(PROJECT_ID)).rejects.toThrow(
      "Payment provider unavailable",
    );
  });

  it("starts telemetry on the next complete UTC day after durable authorization", async () => {
    hasPaymentMethods.mockResolvedValue(true);
    getJestSpyOn(
      BillingService,
      "getMeteredBillingStartDate",
    ).mockResolvedValue(new Date("2026-09-08T23:59:00Z"));
    await expect(
      service.getTelemetryBillingStartDate(PROJECT_ID),
    ).resolves.toEqual(new Date("2026-09-09T00:00:00Z"));
  });

  it("does not create a billing start marker before a card is added", async () => {
    const start: jest.SpyInstance = getJestSpyOn(
      BillingService,
      "getMeteredBillingStartDate",
    );
    await expect(
      service.getTelemetryBillingStartDate(PROJECT_ID),
    ).rejects.toBeInstanceOf(PaymentRequiredException);
    expect(start).not.toHaveBeenCalled();
  });

  it("leaves self-hosted and reseller telemetry without a Stripe cutoff", async () => {
    project.resellerId = ObjectID.generate();
    project.resellerPlanId = ObjectID.generate();
    getJestSpyOn(PromoCodeService, "findOneBy").mockResolvedValue(
      new PromoCode(),
    );
    const start: jest.SpyInstance = getJestSpyOn(
      BillingService,
      "getMeteredBillingStartDate",
    );
    await expect(
      service.getTelemetryBillingStartDate(PROJECT_ID),
    ).resolves.toBeUndefined();
    getJestSpyOn(BillingService, "isBillingEnabled").mockReturnValue(false);
    await expect(
      service.getTelemetryBillingStartDate(PROJECT_ID),
    ).resolves.toBeUndefined();
    expect(start).not.toHaveBeenCalled();
  });

  it("resolves the project from the Stripe customer before authorizing a direct metered write", async () => {
    const owner: Project = new Project();
    owner.id = PROJECT_ID;
    const findOwner: jest.SpyInstance = getJestSpyOn(
      ProjectService,
      "findOneBy",
    ).mockResolvedValue(owner);
    const subscription: Stripe.Subscription = {
      customer: { id: "cus_project" },
    } as Stripe.Subscription;
    await expect(
      service.requireMeteredSubscriptionPayment(subscription),
    ).rejects.toBeInstanceOf(PaymentRequiredException);
    expect(findOwner).toHaveBeenCalledWith(
      expect.objectContaining({
        query: { paymentProviderCustomerId: "cus_project" },
      }),
    );
    hasPaymentMethods.mockResolvedValue(true);
    await expect(
      service.requireMeteredSubscriptionPayment(subscription),
    ).resolves.toBeUndefined();
  });

  it("rejects a direct metered write for an unrecognized billing customer", async () => {
    getJestSpyOn(ProjectService, "findOneBy").mockResolvedValue(null);
    await expect(
      service.requireMeteredSubscriptionPayment({
        customer: "cus_unknown",
      } as Stripe.Subscription),
    ).rejects.toBeInstanceOf(PaymentRequiredException);
    expect(hasPaymentMethods).not.toHaveBeenCalled();
  });

  it("refuses a no-card Free project even with an invoice-looking subscription", async () => {
    getSubscription.mockResolvedValue(ACTIVE_INVOICE_AGREEMENT);
    await expect(service.canUsePayAsYouGo(PROJECT_ID)).resolves.toBe(false);
    expect(hasPaymentMethods).toHaveBeenCalledTimes(1);
    expect(getSubscription).not.toHaveBeenCalled();
  });

  it("does not cache a failed Free-plan payment-method read", async () => {
    hasPaymentMethods.mockRejectedValueOnce(
      new Error("Payment provider unavailable"),
    );
    await expect(
      service.canUsePayAsYouGo(PROJECT_ID, { allowStaleDenial: true }),
    ).rejects.toThrow("Payment provider unavailable");
    expect(getSubscription).not.toHaveBeenCalled();
    hasPaymentMethods.mockResolvedValue(true);
    await expect(
      service.canUsePayAsYouGo(PROJECT_ID, { allowStaleDenial: true }),
    ).resolves.toBe(true);
    expect(hasPaymentMethods).toHaveBeenCalledTimes(2);
  });

  /*
   * Paid-plan authorization must not change an invoice customer's existing
   * metered billing cutoff: a cutoff waives every unreported telemetry cost
   * before it, which their invoice agreement already bills.
   */
  describe("telemetry cutoff for a card holder who also has an agreement", () => {
    let meteredBillingStart: jest.SpyInstance;

    beforeEach(() => {
      getPlan.mockReturnValue(GROWTH_PLAN);
      hasPaymentMethods.mockResolvedValue(true);
      meteredBillingStart = getJestSpyOn(
        BillingService,
        "getMeteredBillingStartDate",
      ).mockResolvedValue(new Date("2026-09-08T23:59:00Z"));
    });

    it("never stamps a cutoff on an invoice customer who also has a card", async () => {
      getSubscription.mockResolvedValue(ACTIVE_INVOICE_AGREEMENT);
      await expect(
        service.getTelemetryBillingStartDate(PROJECT_ID),
      ).resolves.toBeUndefined();
      expect(meteredBillingStart).not.toHaveBeenCalled();
    });

    it("still starts a card holder without an agreement on the next complete UTC day", async () => {
      await expect(
        service.getTelemetryBillingStartDate(PROJECT_ID),
      ).resolves.toEqual(new Date("2026-09-09T00:00:00Z"));
      expect(meteredBillingStart).toHaveBeenCalledWith("cus_project");
    });

    it.each([PlanType.Growth, PlanType.Scale, PlanType.Enterprise])(
      "preserves the durable billing cutoff for a %s project without a card",
      async (planType: PlanType) => {
        getPlan.mockReturnValue(
          new SubscriptionPlan("paid", "paid_yearly", planType, 20, 200, 1, 14),
        );
        hasPaymentMethods.mockResolvedValue(false);
        await expect(
          service.getTelemetryBillingStartDate(PROJECT_ID),
        ).resolves.toEqual(new Date("2026-09-09T00:00:00Z"));
        expect(meteredBillingStart).toHaveBeenCalledWith("cus_project");
        expect(hasPaymentMethods).not.toHaveBeenCalled();
      },
    );

    it.each(["trialing", "unpaid", "canceled", "past_due", "incomplete"])(
      "does not waive billing history for a %s invoice subscription",
      async (status: string) => {
        getSubscription.mockResolvedValue({
          ...ACTIVE_INVOICE_AGREEMENT,
          status,
        });
        await expect(service.canUsePayAsYouGo(PROJECT_ID)).resolves.toBe(true);
        await expect(
          service.getTelemetryBillingStartDate(PROJECT_ID),
        ).resolves.toEqual(new Date("2026-09-09T00:00:00Z"));
        expect(meteredBillingStart).toHaveBeenCalledWith("cus_project");
      },
    );

    it("does not waive billing history using another customer's invoice subscription", async () => {
      getSubscription.mockResolvedValue({
        ...ACTIVE_INVOICE_AGREEMENT,
        customer: { id: "cus_other" },
      });
      await expect(service.canUsePayAsYouGo(PROJECT_ID)).resolves.toBe(true);
      await expect(
        service.getTelemetryBillingStartDate(PROJECT_ID),
      ).resolves.toEqual(new Date("2026-09-09T00:00:00Z"));
      expect(meteredBillingStart).toHaveBeenCalledWith("cus_project");
    });

    it("asks a Free card holder for no subscription before its cutoff", async () => {
      getPlan.mockReturnValue(
        new SubscriptionPlan("free", "free_yearly", PlanType.Free, 0, 0, 0, 0),
      );
      await expect(
        service.getTelemetryBillingStartDate(PROJECT_ID),
      ).resolves.toEqual(new Date("2026-09-09T00:00:00Z"));
      expect(getSubscription).not.toHaveBeenCalled();
    });

    it("decides a reseller's exemption from the license itself, not from what authorization happened to be cached", async () => {
      project.resellerId = ObjectID.generate();
      project.resellerPlanId = ObjectID.generate();
      getJestSpyOn(PromoCodeService, "findOneBy").mockResolvedValue(
        new PromoCode(),
      );
      // Admitted without leaving an authorization behind in the cache.
      getJestSpyOn(service, "canUsePayAsYouGo").mockResolvedValue(true);
      await expect(
        service.getTelemetryBillingStartDate(PROJECT_ID),
      ).resolves.toBeUndefined();
      expect(meteredBillingStart).not.toHaveBeenCalled();
      expect(getSubscription).not.toHaveBeenCalled();
    });

    it("stamps no cutoff and caches nothing when the agreement cannot be read", async () => {
      getSubscription.mockRejectedValueOnce(new Error("Stripe rate limited"));
      await expect(
        service.getTelemetryBillingStartDate(PROJECT_ID),
      ).rejects.toThrow("Stripe rate limited");
      expect(meteredBillingStart).not.toHaveBeenCalled();

      await expect(
        service.getTelemetryBillingStartDate(PROJECT_ID),
      ).resolves.toEqual(new Date("2026-09-09T00:00:00Z"));
      expect(getSubscription).toHaveBeenCalledTimes(2);
    });

    it("reads the agreement and the provider's start once for a billing pass that asks fourteen times", async () => {
      // Seven product types, each asking from the report and from staging.
      for (let call: number = 0; call < 14; call++) {
        await expect(
          service.getTelemetryBillingStartDate(PROJECT_ID),
        ).resolves.toEqual(new Date("2026-09-09T00:00:00Z"));
      }
      expect(getSubscription).toHaveBeenCalledTimes(1);
      // Kept on the project the first time, and read from there after.
      expect(meteredBillingStart).toHaveBeenCalledTimes(1);
    });

    it("keeps the agreement answer no longer than the positive authorization cache", async () => {
      const now: jest.SpyInstance = getJestSpyOn(Date, "now").mockReturnValue(
        100_000,
      );
      await service.getTelemetryBillingStartDate(PROJECT_ID);
      now.mockReturnValue(160_000);
      await service.getTelemetryBillingStartDate(PROJECT_ID);
      expect(getSubscription).toHaveBeenCalledTimes(1);

      now.mockReturnValue(160_001);
      await service.getTelemetryBillingStartDate(PROJECT_ID);
      expect(getSubscription).toHaveBeenCalledTimes(2);
    });

    it("forgets the agreement answer on invalidate", async () => {
      await expect(
        service.getTelemetryBillingStartDate(PROJECT_ID),
      ).resolves.toEqual(new Date("2026-09-09T00:00:00Z"));

      service.invalidate(PROJECT_ID);
      getSubscription.mockResolvedValue(ACTIVE_INVOICE_AGREEMENT);

      await expect(
        service.getTelemetryBillingStartDate(PROJECT_ID),
      ).resolves.toBeUndefined();
      expect(getSubscription).toHaveBeenCalledTimes(2);
    });
  });

  /*
   * A metered report used to check the owner's payment setup live up to three
   * times in a few seconds. It now checks once and hands the answer on; every
   * guard that receives it still refuses to trust it for anything but the
   * project it was made for, inside the positive-cache window.
   */
  describe("live usage authorization", () => {
    const subscription: Stripe.Subscription = {
      customer: { id: "cus_project" },
    } as Stripe.Subscription;
    let findOwner: jest.SpyInstance;

    const mint: (
      projectId: ObjectID,
    ) => Promise<LiveUsageAuthorization> = async (
      projectId: ObjectID,
    ): Promise<LiveUsageAuthorization> => {
      const authorization: LiveUsageAuthorization | null =
        await service.authorizeUsageNow(projectId);
      expect(authorization).not.toBeNull();
      return authorization!;
    };

    beforeEach(() => {
      const owner: Project = new Project();
      owner.id = PROJECT_ID;
      findOwner = getJestSpyOn(ProjectService, "findOneBy").mockResolvedValue(
        owner,
      );
      hasPaymentMethods.mockResolvedValue(true);
    });

    it("reads live even over a fresh positive cache, and says which project and when", async () => {
      getJestSpyOn(Date, "now").mockReturnValue(100_000);
      await service.canUsePayAsYouGo(PROJECT_ID);
      await expect(service.authorizeUsageNow(PROJECT_ID)).resolves.toEqual({
        projectId: PROJECT_ID.toString(),
        decidedAt: 100_000,
      });
      expect(hasPaymentMethods).toHaveBeenCalledTimes(2);
    });

    it("gives no authorization to a project that may not incur charges", async () => {
      hasPaymentMethods.mockResolvedValue(false);
      await expect(service.authorizeUsageNow(PROJECT_ID)).resolves.toBeNull();
    });

    it("propagates a provider failure rather than authorizing or denying", async () => {
      hasPaymentMethods.mockRejectedValue(
        new Error("Payment provider unavailable"),
      );
      await expect(service.authorizeUsageNow(PROJECT_ID)).rejects.toThrow(
        "Payment provider unavailable",
      );
    });

    it("lets the subscription owner's fresh authorization stand in for a second check", async () => {
      const liveAuthorization: LiveUsageAuthorization = await mint(PROJECT_ID);
      const canUse: jest.SpyInstance = getJestSpyOn(
        service,
        "canUsePayAsYouGo",
      );
      await expect(
        service.requireMeteredSubscriptionPayment(subscription, {
          liveAuthorization,
        }),
      ).resolves.toBeUndefined();
      expect(canUse).not.toHaveBeenCalled();
      expect(hasPaymentMethods).toHaveBeenCalledTimes(1);
      expect(findOwner).toHaveBeenCalledWith(
        expect.objectContaining({
          query: { paymentProviderCustomerId: "cus_project" },
        }),
      );
    });

    it("checks the owner live when the authorization was made for another project", async () => {
      const liveAuthorization: LiveUsageAuthorization =
        await mint(OTHER_PROJECT_ID);
      const canUse: jest.SpyInstance = getJestSpyOn(
        service,
        "canUsePayAsYouGo",
      );
      hasPaymentMethods.mockResolvedValue(false);
      await expect(
        service.requireMeteredSubscriptionPayment(subscription, {
          liveAuthorization,
        }),
      ).rejects.toBeInstanceOf(PaymentRequiredException);
      expect(canUse).toHaveBeenCalledTimes(1);
      expect(canUse).toHaveBeenCalledWith(PROJECT_ID, { useCache: false });
    });

    it("checks live once the authorization is older than the positive cache allows", async () => {
      const now: jest.SpyInstance = getJestSpyOn(Date, "now").mockReturnValue(
        100_000,
      );
      const liveAuthorization: LiveUsageAuthorization = await mint(PROJECT_ID);
      const canUse: jest.SpyInstance = getJestSpyOn(
        service,
        "canUsePayAsYouGo",
      );

      now.mockReturnValue(160_000);
      await service.requireMeteredSubscriptionPayment(subscription, {
        liveAuthorization,
      });
      expect(canUse).not.toHaveBeenCalled();

      now.mockReturnValue(160_001);
      hasPaymentMethods.mockResolvedValue(false);
      await expect(
        service.requireMeteredSubscriptionPayment(subscription, {
          liveAuthorization,
        }),
      ).rejects.toBeInstanceOf(PaymentRequiredException);
      expect(canUse).toHaveBeenCalledWith(PROJECT_ID, { useCache: false });
    });

    it("checks live without an authorization, as it always has", async () => {
      const canUse: jest.SpyInstance = getJestSpyOn(
        service,
        "canUsePayAsYouGo",
      );
      await expect(
        service.requireMeteredSubscriptionPayment(subscription),
      ).resolves.toBeUndefined();
      expect(canUse).toHaveBeenCalledWith(PROJECT_ID, { useCache: false });
    });

    it("refuses an unrecognized billing customer even with a fresh authorization", async () => {
      const liveAuthorization: LiveUsageAuthorization = await mint(PROJECT_ID);
      findOwner.mockResolvedValue(null);
      const canUse: jest.SpyInstance = getJestSpyOn(
        service,
        "canUsePayAsYouGo",
      );
      await expect(
        service.requireMeteredSubscriptionPayment(subscription, {
          liveAuthorization,
        }),
      ).rejects.toBeInstanceOf(PaymentRequiredException);
      expect(canUse).not.toHaveBeenCalled();
    });

    it("vouches only for its own project inside the reuse window", async () => {
      const now: jest.SpyInstance = getJestSpyOn(Date, "now").mockReturnValue(
        100_000,
      );
      const liveAuthorization: LiveUsageAuthorization = await mint(PROJECT_ID);

      expect(
        service.isLiveAuthorizationFor(liveAuthorization, PROJECT_ID),
      ).toBe(true);
      expect(
        service.isLiveAuthorizationFor(liveAuthorization, OTHER_PROJECT_ID),
      ).toBe(false);
      expect(service.isLiveAuthorizationFor(undefined, PROJECT_ID)).toBe(false);

      // A clock that has stepped backwards proves nothing about the answer.
      now.mockReturnValue(99_999);
      expect(
        service.isLiveAuthorizationFor(liveAuthorization, PROJECT_ID),
      ).toBe(false);

      now.mockReturnValue(160_001);
      expect(
        service.isLiveAuthorizationFor(liveAuthorization, PROJECT_ID),
      ).toBe(false);
    });
  });

  /*
   * The billing start is write-once metadata on the project's Stripe
   * customer. The daily report read it from Stripe for every product of
   * every paying project, and once more for every day it staged (#12351). It
   * is kept on the project row the first time, and read from there after.
   */
  describe("the billing start kept on the project", () => {
    let meteredBillingStart: jest.SpyInstance;

    beforeEach(() => {
      hasPaymentMethods.mockResolvedValue(true);
      meteredBillingStart = getJestSpyOn(
        BillingService,
        "getMeteredBillingStartDate",
      ).mockResolvedValue(new Date("2026-09-08T23:59:00Z"));
    });

    it("is read from the project once kept, with no payment-provider read", async () => {
      project.meteredBillingStartsAt = new Date("2026-10-01T12:00:00Z");

      await expect(
        service.getTelemetryBillingStartDate(PROJECT_ID),
      ).resolves.toEqual(new Date("2026-10-02T00:00:00Z"));

      expect(meteredBillingStart).not.toHaveBeenCalled();
      expect(keepBillingStart).not.toHaveBeenCalled();
      expect(findProject).toHaveBeenCalledWith(
        expect.objectContaining({
          id: PROJECT_ID,
          select: {
            paymentProviderCustomerId: true,
            meteredBillingStartsAt: true,
          },
        }),
      );
    });

    it("is read from the provider the first time, and kept only while the project has none", async () => {
      await expect(
        service.getTelemetryBillingStartDate(PROJECT_ID),
      ).resolves.toEqual(new Date("2026-09-09T00:00:00Z"));

      expect(meteredBillingStart).toHaveBeenCalledTimes(1);
      expect(meteredBillingStart).toHaveBeenCalledWith("cus_project");
      expect(keepBillingStart).toHaveBeenCalledTimes(1);
      expect(keepBillingStart).toHaveBeenCalledWith({
        id: PROJECT_ID,
        data: { meteredBillingStartsAt: new Date("2026-09-08T23:59:00Z") },
        // Once: a start another report kept first stays.
        expectedData: { meteredBillingStartsAt: null },
        skipUpdateDateColumn: true,
      });

      // Every read after that is the project's.
      await service.getTelemetryBillingStartDate(PROJECT_ID);
      await service.getTelemetryBillingStartDate(PROJECT_ID);
      expect(meteredBillingStart).toHaveBeenCalledTimes(1);
      expect(keepBillingStart).toHaveBeenCalledTimes(1);
    });

    it("still bills from the provider's start when it cannot be kept, and reads it again next time", async () => {
      keepBillingStart.mockRejectedValue(new Error("Database unavailable"));

      await expect(
        service.getTelemetryBillingStartDate(PROJECT_ID),
      ).resolves.toEqual(new Date("2026-09-09T00:00:00Z"));
      await expect(
        service.getTelemetryBillingStartDate(PROJECT_ID),
      ).resolves.toEqual(new Date("2026-09-09T00:00:00Z"));

      expect(meteredBillingStart).toHaveBeenCalledTimes(2);
    });

    it("reads a start the database hands back as text", async () => {
      project.meteredBillingStartsAt =
        "2026-10-01T12:00:00.000Z" as unknown as Date;

      await expect(
        service.getTelemetryBillingStartDate(PROJECT_ID),
      ).resolves.toEqual(new Date("2026-10-02T00:00:00Z"));
      expect(meteredBillingStart).not.toHaveBeenCalled();
    });

    it("reads the provider's when the kept one is not a date", async () => {
      project.meteredBillingStartsAt = "not a date" as unknown as Date;

      await expect(
        service.getTelemetryBillingStartDate(PROJECT_ID),
      ).resolves.toEqual(new Date("2026-09-09T00:00:00Z"));
      expect(meteredBillingStart).toHaveBeenCalledTimes(1);
    });

    it("gives an invoice agreement no cutoff, whatever start was kept", async () => {
      getPlan.mockReturnValue(GROWTH_PLAN);
      getSubscription.mockResolvedValue(ACTIVE_INVOICE_AGREEMENT);
      project.meteredBillingStartsAt = new Date("2026-10-01T12:00:00Z");

      await expect(
        service.getTelemetryBillingStartDate(PROJECT_ID),
      ).resolves.toBeUndefined();
    });

    it("is never read for a project that may not incur charges", async () => {
      hasPaymentMethods.mockResolvedValue(false);

      await expect(
        service.getTelemetryBillingStartDate(PROJECT_ID),
      ).rejects.toBeInstanceOf(PaymentRequiredException);
      expect(meteredBillingStart).not.toHaveBeenCalled();
      expect(keepBillingStart).not.toHaveBeenCalled();
    });
  });

  /*
   * The daily report checks a project's payment setup once for all of its
   * plans, with its billing cutoff, and hands that check to each plan. Each
   * plan used to check on its own (#12351).
   */
  describe("the metered report's check of a project", () => {
    let meteredBillingStart: jest.SpyInstance;
    let now: jest.SpyInstance;

    beforeEach(() => {
      hasPaymentMethods.mockResolvedValue(true);
      meteredBillingStart = getJestSpyOn(
        BillingService,
        "getMeteredBillingStartDate",
      ).mockResolvedValue(new Date("2026-09-08T23:59:00Z"));
      now = getJestSpyOn(Date, "now").mockReturnValue(100_000);
    });

    it("checks live once, and reads the cutoff with it", async () => {
      // A fresh positive cache is no answer: the report checks live.
      await service.canUsePayAsYouGo(PROJECT_ID);
      hasPaymentMethods.mockClear();

      await expect(service.authorizeMeteredReport(PROJECT_ID)).resolves.toEqual(
        {
          projectId: PROJECT_ID.toString(),
          decidedAt: 100_000,
          liveAuthorization: {
            projectId: PROJECT_ID.toString(),
            decidedAt: 100_000,
          },
          telemetryBillingStartsAt: new Date("2026-09-09T00:00:00Z"),
        },
      );
      expect(hasPaymentMethods).toHaveBeenCalledTimes(1);
      expect(meteredBillingStart).toHaveBeenCalledTimes(1);
    });

    it("reads no cutoff for a project that may not incur charges", async () => {
      hasPaymentMethods.mockResolvedValue(false);

      await expect(service.authorizeMeteredReport(PROJECT_ID)).resolves.toEqual(
        {
          projectId: PROJECT_ID.toString(),
          decidedAt: 100_000,
          liveAuthorization: null,
          telemetryBillingStartsAt: undefined,
        },
      );
      expect(hasPaymentMethods).toHaveBeenCalledTimes(1);
      expect(meteredBillingStart).not.toHaveBeenCalled();
      expect(findProject).toHaveBeenCalledTimes(1);
    });

    it("gives a reseller no cutoff and reads no start", async () => {
      project.resellerId = ObjectID.generate();
      project.resellerPlanId = ObjectID.generate();
      getJestSpyOn(PromoCodeService, "findOneBy").mockResolvedValue(
        new PromoCode(),
      );

      const authorization: MeteredReportAuthorization =
        await service.authorizeMeteredReport(PROJECT_ID);

      expect(authorization.liveAuthorization).not.toBeNull();
      expect(authorization.telemetryBillingStartsAt).toBeUndefined();
      expect(meteredBillingStart).not.toHaveBeenCalled();
    });

    it("hands back the check it was handed while it answers for the project, reading nothing", async () => {
      const authorization: MeteredReportAuthorization =
        await service.authorizeMeteredReport(PROJECT_ID);
      hasPaymentMethods.mockClear();
      findProject.mockClear();

      now.mockReturnValue(160_000);
      await expect(
        service.authorizeMeteredReport(PROJECT_ID, authorization),
      ).resolves.toBe(authorization);
      await expect(
        service.authorizeUsageForReport(PROJECT_ID, authorization),
      ).resolves.toBe(authorization.liveAuthorization);

      expect(hasPaymentMethods).not.toHaveBeenCalled();
      expect(findProject).not.toHaveBeenCalled();
      expect(meteredBillingStart).toHaveBeenCalledTimes(1);
    });

    it("checks again once the last check is older than the reuse window", async () => {
      const authorization: MeteredReportAuthorization =
        await service.authorizeMeteredReport(PROJECT_ID);

      now.mockReturnValue(160_001);
      const again: MeteredReportAuthorization =
        await service.authorizeMeteredReport(PROJECT_ID, authorization);

      expect(again).not.toBe(authorization);
      expect(again.decidedAt).toBe(160_001);
      expect(again.liveAuthorization).toEqual({
        projectId: PROJECT_ID.toString(),
        decidedAt: 160_001,
      });
      expect(hasPaymentMethods).toHaveBeenCalledTimes(2);
    });

    it("lets a refusal age out the same way, so a card added since is honoured", async () => {
      hasPaymentMethods.mockResolvedValue(false);
      const refusal: MeteredReportAuthorization =
        await service.authorizeMeteredReport(PROJECT_ID);
      expect(refusal.liveAuthorization).toBeNull();

      hasPaymentMethods.mockResolvedValue(true);
      now.mockReturnValue(130_000);
      await expect(
        service.authorizeMeteredReport(PROJECT_ID, refusal),
      ).resolves.toBe(refusal);
      await expect(
        service.authorizeUsageForReport(PROJECT_ID, refusal),
      ).resolves.toBeNull();

      now.mockReturnValue(160_001);
      const again: MeteredReportAuthorization =
        await service.authorizeMeteredReport(PROJECT_ID, refusal);
      expect(again.liveAuthorization).not.toBeNull();
      expect(again.telemetryBillingStartsAt).toEqual(
        new Date("2026-09-09T00:00:00Z"),
      );
    });

    it("never hands one project's check to another", async () => {
      const authorization: MeteredReportAuthorization =
        await service.authorizeMeteredReport(PROJECT_ID);
      hasPaymentMethods.mockResolvedValue(false);

      const other: MeteredReportAuthorization =
        await service.authorizeMeteredReport(OTHER_PROJECT_ID, authorization);

      expect(other.projectId).toBe(OTHER_PROJECT_ID.toString());
      expect(other.liveAuthorization).toBeNull();
      await expect(
        service.authorizeUsageForReport(OTHER_PROJECT_ID, authorization),
      ).resolves.toBeNull();
      expect(hasPaymentMethods).toHaveBeenCalledTimes(3);
    });

    it("answers for its own project, inside the reuse window, and nothing else", async () => {
      const authorization: MeteredReportAuthorization =
        await service.authorizeMeteredReport(PROJECT_ID);

      expect(
        service.isMeteredReportAuthorizationFor(authorization, PROJECT_ID),
      ).toBe(true);
      expect(
        service.isMeteredReportAuthorizationFor(
          authorization,
          OTHER_PROJECT_ID,
        ),
      ).toBe(false);
      expect(
        service.isMeteredReportAuthorizationFor(undefined, PROJECT_ID),
      ).toBe(false);

      // A token made for another project is no answer, whatever it is wrapped in.
      expect(
        service.isMeteredReportAuthorizationFor(
          {
            ...authorization,
            liveAuthorization: {
              projectId: OTHER_PROJECT_ID.toString(),
              decidedAt: 100_000,
            } as LiveUsageAuthorization,
          },
          PROJECT_ID,
        ),
      ).toBe(false);

      // A clock that has stepped backwards proves nothing about the answer.
      now.mockReturnValue(99_999);
      expect(
        service.isMeteredReportAuthorizationFor(authorization, PROJECT_ID),
      ).toBe(false);

      now.mockReturnValue(160_001);
      expect(
        service.isMeteredReportAuthorizationFor(authorization, PROJECT_ID),
      ).toBe(false);
    });

    it("checks live for a plan handed nothing, and reads no cutoff for it", async () => {
      await expect(
        service.authorizeUsageForReport(PROJECT_ID),
      ).resolves.toEqual({
        projectId: PROJECT_ID.toString(),
        decidedAt: 100_000,
      });
      expect(hasPaymentMethods).toHaveBeenCalledTimes(1);
      expect(meteredBillingStart).not.toHaveBeenCalled();
    });

    it("propagates a provider failure of the live check rather than authorizing or refusing", async () => {
      hasPaymentMethods.mockRejectedValue(
        new Error("Payment provider unavailable"),
      );
      await expect(service.authorizeMeteredReport(PROJECT_ID)).rejects.toThrow(
        "Payment provider unavailable",
      );
    });

    /*
     * The cutoff unread is kept on the answer: the project's usage is still
     * staged, so the usage pages show it, and none of it is charged.
     */
    it("keeps a failure to read the cutoff on an authorization with no cutoff", async () => {
      const warn: jest.SpyInstance = getJestSpyOn(
        logger,
        "warn",
      ).mockImplementation((() => {
        return undefined;
      }) as never);
      const failure: Error = new Error("Stripe rate limited");
      meteredBillingStart.mockRejectedValue(failure);

      await expect(service.authorizeMeteredReport(PROJECT_ID)).resolves.toEqual(
        {
          projectId: PROJECT_ID.toString(),
          decidedAt: 100_000,
          liveAuthorization: {
            projectId: PROJECT_ID.toString(),
            decidedAt: 100_000,
          },
          telemetryBillingStartsAt: undefined,
          telemetryBillingStartError: failure,
        },
      );
      expect(warn).toHaveBeenCalledWith(
        expect.stringContaining("Stripe rate limited"),
      );
    });
  });

  describe("single-flight deduplication on cache miss / expiry", () => {
    const flushAsyncWork: () => Promise<void> = async (): Promise<void> => {
      await new Promise<void>((resolve: () => void) => {
        setTimeout(resolve, 0);
      });
    };

    it("coalesces concurrent canUsePayAsYouGo calls for the same project into one Postgres + Stripe check", async () => {
      let resolvePaymentMethods!: (value: boolean) => void;
      hasPaymentMethods.mockImplementation(() => {
        return new Promise<boolean>((resolve: (value: boolean) => void) => {
          resolvePaymentMethods = resolve;
        });
      });

      const calls: Array<Promise<boolean>> = [
        service.canUsePayAsYouGo(PROJECT_ID, { allowStaleDenial: true }),
        service.canUsePayAsYouGo(PROJECT_ID, { allowStaleDenial: true }),
        service.canUsePayAsYouGo(PROJECT_ID, { allowStaleDenial: true }),
        service.canUsePayAsYouGo(PROJECT_ID),
      ];

      await flushAsyncWork();
      resolvePaymentMethods(true);

      const results: Array<boolean> = await Promise.all(calls);
      expect(results).toEqual([true, true, true, true]);
      expect(findProject).toHaveBeenCalledTimes(1);
      expect(hasPaymentMethods).toHaveBeenCalledTimes(1);
    });

    it("coalesces concurrent checks after cache TTL expiry without stampeding", async () => {
      const now: jest.SpyInstance = getJestSpyOn(Date, "now").mockReturnValue(
        100_000,
      );
      hasPaymentMethods.mockResolvedValue(true);
      await expect(service.canUsePayAsYouGo(PROJECT_ID)).resolves.toBe(true);
      expect(findProject).toHaveBeenCalledTimes(1);

      // Advance past 60s TTL; 10 concurrent arrivals share one refresh.
      now.mockReturnValue(160_001);
      let resolveRefresh!: (value: boolean) => void;
      hasPaymentMethods.mockImplementationOnce(() => {
        return new Promise<boolean>((resolve: (value: boolean) => void) => {
          resolveRefresh = resolve;
        });
      });

      const arrivals: Array<Promise<boolean>> = Array.from(
        { length: 10 },
        () => {
          return service.canUsePayAsYouGo(PROJECT_ID, {
            allowStaleDenial: true,
          });
        },
      );

      await flushAsyncWork();
      resolveRefresh(false);

      expect(await Promise.all(arrivals)).toEqual(Array(10).fill(false));
      expect(findProject).toHaveBeenCalledTimes(2);
      expect(hasPaymentMethods).toHaveBeenCalledTimes(2);
    });

    it("keeps concurrent single-flight checks isolated across different projects", async () => {
      let resolveFirst!: (value: boolean) => void;
      let resolveSecond!: (value: boolean) => void;
      let callCount: number = 0;

      hasPaymentMethods.mockImplementation(() => {
        callCount++;
        if (callCount === 1) {
          return new Promise<boolean>((resolve: (value: boolean) => void) => {
            resolveFirst = resolve;
          });
        }
        return new Promise<boolean>((resolve: (value: boolean) => void) => {
          resolveSecond = resolve;
        });
      });

      const p1: Promise<boolean> = service.canUsePayAsYouGo(PROJECT_ID);
      const p2: Promise<boolean> = service.canUsePayAsYouGo(OTHER_PROJECT_ID);

      await flushAsyncWork();
      resolveFirst(true);
      resolveSecond(false);

      expect(await Promise.all([p1, p2])).toEqual([true, false]);
      expect(findProject).toHaveBeenCalledTimes(2);
    });

    it("cleans up the single-flight map on provider failure so subsequent calls retry", async () => {
      let rejectCheck!: (err: Error) => void;
      hasPaymentMethods.mockImplementationOnce(() => {
        return new Promise<boolean>(
          (
            _resolve: (value: boolean) => void,
            reject: (err: Error) => void,
          ) => {
            rejectCheck = reject;
          },
        );
      });

      const first: Promise<boolean> = service.canUsePayAsYouGo(PROJECT_ID);
      const second: Promise<boolean> = service.canUsePayAsYouGo(PROJECT_ID);

      await flushAsyncWork();
      rejectCheck(new Error("Stripe timeout"));

      await expect(first).rejects.toThrow("Stripe timeout");
      await expect(second).rejects.toThrow("Stripe timeout");
      expect(hasPaymentMethods).toHaveBeenCalledTimes(1);

      // Next call retries cleanly.
      hasPaymentMethods.mockResolvedValueOnce(true);
      await expect(service.canUsePayAsYouGo(PROJECT_ID)).resolves.toBe(true);
      expect(hasPaymentMethods).toHaveBeenCalledTimes(2);
    });

    it("does not let a check invalidated while in flight poison the cache", async () => {
      let resolveStale!: (value: boolean) => void;
      hasPaymentMethods.mockImplementationOnce(() => {
        return new Promise<boolean>((resolve: (value: boolean) => void) => {
          resolveStale = resolve;
        });
      });

      const staleCheck: Promise<boolean> = service.canUsePayAsYouGo(
        PROJECT_ID,
        { allowStaleDenial: true },
      );

      await flushAsyncWork();

      // Card added while the stale check is still pending.
      service.invalidate(PROJECT_ID);
      resolveStale(false);
      await expect(staleCheck).resolves.toBe(false);

      // The stale denial must NOT have been cached.
      hasPaymentMethods.mockResolvedValueOnce(true);
      await expect(
        service.canUsePayAsYouGo(PROJECT_ID, { allowStaleDenial: true }),
      ).resolves.toBe(true);
      expect(hasPaymentMethods).toHaveBeenCalledTimes(2);
    });

    it("bypasses an older in-flight check when useCache is false", async () => {
      let resolveFirst!: (value: boolean) => void;
      let resolveFresh!: (value: boolean) => void;
      let callCount: number = 0;

      hasPaymentMethods.mockImplementation(() => {
        callCount++;
        if (callCount === 1) {
          return new Promise<boolean>((resolve: (value: boolean) => void) => {
            resolveFirst = resolve;
          });
        }
        return new Promise<boolean>((resolve: (value: boolean) => void) => {
          resolveFresh = resolve;
        });
      });

      const cachedCheck: Promise<boolean> =
        service.canUsePayAsYouGo(PROJECT_ID);

      /*
       * Older: its payment-method read is under way (the cached path asks
       * the shared answer first, #12353) before the live check starts.
       */
      await flushAsyncWork();
      expect(callCount).toBe(1);

      const freshCheck: Promise<boolean> = service.canUsePayAsYouGo(
        PROJECT_ID,
        { useCache: false },
      );

      await flushAsyncWork();
      resolveFresh(true);
      resolveFirst(false);

      expect(await freshCheck).toBe(true);
      expect(await cachedCheck).toBe(false);
      expect(hasPaymentMethods).toHaveBeenCalledTimes(2);

      // Cache holds the fresher live result, not the superseded stale denial.
      await expect(
        service.canUsePayAsYouGo(PROJECT_ID, { allowStaleDenial: true }),
      ).resolves.toBe(true);
      expect(hasPaymentMethods).toHaveBeenCalledTimes(2);
    });
  });
});
