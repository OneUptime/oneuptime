import { Service as BillingPaymentMethodService } from "../../../Server/Services/BillingPaymentMethodService";
import BillingService, {
  PaymentMethod,
} from "../../../Server/Services/BillingService";
import PayAsYouGoBillingService from "../../../Server/Services/PayAsYouGoBillingService";
import ProjectService from "../../../Server/Services/ProjectService";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import { customDomainCaller } from "../API/CustomDomainCallers";
import { ON_HIGHEST_PLAN } from "../TestingUtils/RequestPlan";
import { getJestSpyOn } from "../../Spy";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  it,
  jest,
} from "@jest/globals";

const PROJECT_ID: ObjectID = ObjectID.generate();
const CUSTOMER_ID: string = "cus_autosync_test";

const DEFAULT_CARD: PaymentMethod = {
  id: "pm_default",
  type: "visa",
  last4Digits: "4242",
  isDefault: true,
};

const NON_DEFAULT_CARD: PaymentMethod = {
  id: "pm_secondary",
  type: "mastercard",
  last4Digits: "1111",
  isDefault: false,
};

describe("BillingPaymentMethodService automatic Stripe subscription autopay pin sync", () => {
  let service: BillingPaymentMethodService;
  let now: number;
  let syncSubscriptionsSpy: jest.Spied<
    typeof BillingService.syncSubscriptionPaymentMethodsWithCustomerDefault
  >;

  beforeEach(() => {
    jest.restoreAllMocks();
    now = Date.UTC(2026, 10, 29, 12, 0, 0);
    jest.spyOn(Date, "now").mockImplementation((): number => {
      return now;
    });

    service = new BillingPaymentMethodService();

    getJestSpyOn(ProjectService, "findOneById").mockResolvedValue({
      id: PROJECT_ID,
      paymentProviderCustomerId: CUSTOMER_ID,
    } as never);

    getJestSpyOn(service, "deleteBy").mockResolvedValue(undefined as never);
    getJestSpyOn(service, "create").mockResolvedValue(undefined as never);
    getJestSpyOn(PayAsYouGoBillingService, "invalidate").mockImplementation(
      () => {},
    );

    syncSubscriptionsSpy = jest
      .spyOn(
        BillingService,
        "syncSubscriptionPaymentMethodsWithCustomerDefault",
      )
      .mockResolvedValue(undefined as never);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  type OnBeforeFind = (findBy: unknown) => Promise<unknown>;

  const findPaymentMethods: () => Promise<unknown> = (): Promise<unknown> => {
    return (service as unknown as { onBeforeFind: OnBeforeFind }).onBeforeFind({
      props: {
        ...customDomainCaller({
          permissions: [Permission.ProjectOwner],
          projectId: PROJECT_ID,
        }),
        ...ON_HIGHEST_PLAN,
      },
    });
  };

  it("auto-clears stale Stripe subscription payment-method pins when a default card exists, throttled to 10 minutes", async () => {
    getJestSpyOn(BillingService, "getPaymentMethods").mockResolvedValue([
      DEFAULT_CARD,
    ]);

    await findPaymentMethods();
    expect(syncSubscriptionsSpy).toHaveBeenCalledTimes(1);
    expect(syncSubscriptionsSpy).toHaveBeenCalledWith(CUSTOMER_ID);

    // Within the 10-minute throttle window, a second read skips extra Stripe calls.
    now += 5 * 60 * 1000;
    await findPaymentMethods();
    expect(syncSubscriptionsSpy).toHaveBeenCalledTimes(1);

    // After 10 minutes, it syncs again automatically.
    now += 6 * 60 * 1000;
    await findPaymentMethods();
    expect(syncSubscriptionsSpy).toHaveBeenCalledTimes(2);
  });

  it("does not call subscription pin sync when the customer has no default payment method", async () => {
    getJestSpyOn(BillingService, "getPaymentMethods").mockResolvedValue([
      NON_DEFAULT_CARD,
    ]);

    await findPaymentMethods();

    expect(syncSubscriptionsSpy).not.toHaveBeenCalled();
  });

  it("still returns payment methods when subscription pin sync fails transiently", async () => {
    getJestSpyOn(BillingService, "getPaymentMethods").mockResolvedValue([
      DEFAULT_CARD,
    ]);
    syncSubscriptionsSpy.mockRejectedValueOnce(
      new Error("Stripe rate limited"),
    );

    const result: {
      carryForward: Array<PaymentMethod>;
    } = (await findPaymentMethods()) as {
      carryForward: Array<PaymentMethod>;
    };

    expect(result.carryForward).toEqual([DEFAULT_CARD]);
    expect(syncSubscriptionsSpy).toHaveBeenCalledTimes(1);
  });
});
