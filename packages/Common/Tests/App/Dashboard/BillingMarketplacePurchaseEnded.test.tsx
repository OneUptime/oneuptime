import "@testing-library/jest-dom";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
} from "@testing-library/react";
import React, { ReactNode } from "react";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  it,
  jest,
} from "@jest/globals";
import getJestMockFunction, { MockFunction } from "../../MockType";
import { getJestSpyOn } from "../../Spy";

/*
 * The Billing page of a project whose cloud marketplace purchase has ended:
 * it says so, and what can be done, and the project goes on by card from
 * there (#18285). The page is then that of a project billed by card - its
 * payment methods, a payment method asked for before a plan, monthly and
 * yearly prices - whose plan, also the one it was on, is saved to
 * /billing/pay-by-card. A purchase that is only suspended is settled on the
 * marketplace, and the page stays as it is for one in force.
 *
 * The real page and its plan field; ModelAPI, API, the rest of the plan
 * editor (BillingPlanEditorStandIn), the payment methods table and Stripe
 * are test boundaries, as in BillingChangePlanTrial.test.tsx.
 */

const getListMock: MockFunction = getJestMockFunction();
const countMock: MockFunction = getJestMockFunction();
const getItemMock: MockFunction = getJestMockFunction();

const CLOUD_PLAN_ENV: Record<string, string> = {
  SUBSCRIPTION_PLAN_BASIC: "Free,price_free_month,price_free_year,0,0,1,0",
  SUBSCRIPTION_PLAN_GROWTH:
    "Growth,price_growth_month,price_growth_year,22,20,2,14",
};

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: (...args: Array<unknown>) => {
        return getListMock(...args);
      },
      count: (...args: Array<unknown>) => {
        return countMock(...args);
      },
      getItem: (...args: Array<unknown>) => {
        return getItemMock(...args);
      },
      getCommonHeaders: () => {
        return {};
      },
    },
  };
});

jest.mock("../../../UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      get: async () => {
        return { data: { balance: 0 } };
      },
      post: async () => {
        return { data: {} };
      },
      getFriendlyMessage: (error: Error) => {
        return error.message;
      },
    },
  };
});

jest.mock("../../../UI/Utils/Analytics", () => {
  return {
    __esModule: true,
    default: {
      capture: () => {},
      captureRevenueEvent: () => {},
      capturePurchase: () => {},
    },
  };
});

jest.mock("../../../UI/Config", () => {
  const config: Record<string, unknown> = {
    ...(jest.requireActual("../../../UI/Config") as Record<string, unknown>),
  };
  Object.defineProperty(config, "BILLING_ENABLED", {
    get: () => {
      return true;
    },
  });
  config["getAllEnvVars"] = (): Record<string, string> => {
    return CLOUD_PLAN_ENV;
  };
  return config;
});

jest.mock(
  "@stripe/stripe-js/pure",
  () => {
    return {
      loadStripe: async () => {
        return {};
      },
    };
  },
  { virtual: true },
);

jest.mock(
  "@stripe/react-stripe-js",
  () => {
    return {
      Elements: (props: { children: ReactNode }) => {
        return <>{props.children}</>;
      },
      PaymentElement: () => {
        return <div>Payment details</div>;
      },
      useStripe: () => {
        return {};
      },
      useElements: () => {
        return {};
      },
    };
  },
  { virtual: true },
);

jest.mock("../../../UI/Components/ModelDetail/CardModelDetail", () => {
  return jest.requireActual("./BillingPlanEditorStandIn");
});

jest.mock("../../../UI/Components/ModelTable/ModelTable", () => {
  return {
    __esModule: true,
    default: () => {
      return <div data-testid="payment-methods-table" />;
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Billing/MarketplaceUsageCard",
  () => {
    return {
      __esModule: true,
      default: (props: { marketplace: string }) => {
        return <div data-testid="marketplace-usage">{props.marketplace}</div>;
      },
    };
  },
);

import Billing from "../../../../App/FeatureSet/Dashboard/src/Pages/Settings/Billing";
import {
  getEndedPurchaseMarketplace,
  MarketplacePurchaseEndedCopy,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Billing/MarketplacePurchaseEnded";
import { setPlanEditorProjectPlan } from "./BillingPlanEditorStandIn";
import Route from "../../../Types/API/Route";
import URL from "../../../Types/API/URL";
import SubscriptionStatus from "../../../Types/Billing/SubscriptionStatus";
import CloudMarketplace from "../../../Types/Marketplace/CloudMarketplace";
import ObjectID from "../../../Types/ObjectID";
import Navigation from "../../../UI/Utils/Navigation";
import ProjectUtil from "../../../UI/Utils/Project";

const PROJECT_ID: ObjectID = new ObjectID(
  "83000000-0000-4000-8000-000000000003",
);

let reload: MockFunction;

async function renderBilling(project: {
  billingMarketplace?: CloudMarketplace | undefined;
  paymentProviderSubscriptionStatus: SubscriptionStatus;
}): Promise<void> {
  getItemMock.mockResolvedValue({
    paymentProviderPlanId: "price_growth_month",
    ...project,
  });
  setPlanEditorProjectPlan("price_growth_month");

  await act(async () => {
    render(
      <Billing
        pageRoute={new Route("/settings/billing")}
        currentProject={null}
        hasPaymentMethod={false}
      />,
    );
  });

  await screen.findByTestId("plan-editor");

  await act(async () => {
    for (let i: number = 0; i < 10; i++) {
      await Promise.resolve();
    }
  });
}

function saveUrl(): string {
  return screen.getByTestId("plan-editor").getAttribute("data-save-url") || "";
}

beforeEach(() => {
  getListMock.mockReset().mockResolvedValue({ data: [], count: 1 });
  countMock.mockReset().mockResolvedValue(1);
  getItemMock.mockReset();

  getJestSpyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);
  getJestSpyOn(Navigation, "getCurrentURL").mockReturnValue(
    URL.fromString("https://example.com/dashboard/project/settings/billing"),
  );
  reload = getJestMockFunction();
  getJestSpyOn(Navigation, "reload").mockImplementation(reload);
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("a project whose marketplace purchase has ended", () => {
  it("is told so, and that it can pay by card or buy again", async () => {
    await renderBilling({
      billingMarketplace: CloudMarketplace.AWS,
      paymentProviderSubscriptionStatus: SubscriptionStatus.Canceled,
    });

    expect(
      screen.getByText("Your purchase on AWS Marketplace has ended"),
    ).toBeInTheDocument();
    expect(
      screen.getByText(
        MarketplacePurchaseEndedCopy.buyAgainOrPayByCard.replace(
          "{{marketplace}}",
          "AWS Marketplace",
        ),
      ),
    ).toBeInTheDocument();
    // Nothing is billed through it any more, nor cancelled there.
    expect(screen.queryByText("Billed through AWS Marketplace")).toBeNull();
    expect(screen.queryByText("Cancel Plan")).toBeNull();
    // What its last months were made of can still be read.
    expect(screen.getByTestId("marketplace-usage")).toHaveTextContent("AWS");
  });

  it("is not told to buy again on Vercel, where a purchase makes its own project", async () => {
    await renderBilling({
      billingMarketplace: CloudMarketplace.Vercel,
      paymentProviderSubscriptionStatus: SubscriptionStatus.Canceled,
    });

    expect(
      screen.getByText("Your purchase on Vercel Marketplace has ended"),
    ).toBeInTheDocument();
    expect(
      screen.getByText(MarketplacePurchaseEndedCopy.payByCardOnly),
    ).toBeInTheDocument();
  });

  it("chooses the plan it pays for by card, also the one it was on", async () => {
    await renderBilling({
      billingMarketplace: CloudMarketplace.AWS,
      paymentProviderSubscriptionStatus: SubscriptionStatus.Canceled,
    });

    expect(screen.getByTestId("payment-methods-table")).toBeInTheDocument();
    expect(screen.getByTestId("plan-editor-open")).toHaveTextContent(
      "Pay by Card",
    );
    expect(screen.getByTestId("plan-editor")).toHaveAttribute(
      "data-title",
      "Pay by Card",
    );
    expect(saveUrl()).toMatch(/\/billing\/pay-by-card$/);
    expect(screen.getByTestId("plan-editor-value")).toHaveTextContent(
      "price_growth_month",
    );
    expect(screen.getByTestId("plan-editor-error")).toHaveTextContent("");
    expect(screen.getByTestId("plan-picker-period-yearly")).toBeInTheDocument();
    expect(screen.getByTestId("plan-footer")).toHaveTextContent(
      MarketplacePurchaseEndedCopy.billedToCardTitle,
    );
    expect(screen.getByTestId("plan-footer")).toHaveTextContent(
      MarketplacePurchaseEndedCopy.billedToCardDescription,
    );

    fireEvent.click(screen.getByTestId("plan-editor-open"));

    expect(screen.getByTestId("plan-editor-open")).toHaveAttribute(
      "data-opened",
      "true",
    );
  });

  it("adds a payment method first", async () => {
    getListMock.mockResolvedValue({ data: [], count: 0 });
    await renderBilling({
      billingMarketplace: CloudMarketplace.Azure,
      paymentProviderSubscriptionStatus: SubscriptionStatus.Canceled,
    });

    fireEvent.click(screen.getByTestId("plan-editor-open"));

    expect(screen.getByTestId("plan-editor-open")).toHaveAttribute(
      "data-opened",
      "false",
    );
    expect(screen.getByText("Add a Payment Method")).toBeInTheDocument();
  });

  it("is read again by the whole Dashboard once it is paid by card", async () => {
    await renderBilling({
      billingMarketplace: CloudMarketplace.GoogleCloud,
      paymentProviderSubscriptionStatus: SubscriptionStatus.Canceled,
    });

    await act(async () => {
      fireEvent.click(screen.getByTestId("plan-editor-saved"));
    });

    expect(reload).toHaveBeenCalledTimes(1);
  });
});

describe("any other project", () => {
  it("is billed through the marketplace while its purchase is suspended", async () => {
    await renderBilling({
      billingMarketplace: CloudMarketplace.AWS,
      paymentProviderSubscriptionStatus: SubscriptionStatus.Unpaid,
    });

    expect(
      screen.getByText("Billed through AWS Marketplace"),
    ).toBeInTheDocument();
    expect(
      screen.queryByText("Your purchase on AWS Marketplace has ended"),
    ).toBeNull();
    expect(screen.queryByTestId("payment-methods-table")).toBeNull();
    expect(saveUrl()).toMatch(/\/change-plan$/);
  });

  it("changes its plan as before when it is billed by card", async () => {
    await renderBilling({
      paymentProviderSubscriptionStatus: SubscriptionStatus.Canceled,
    });

    expect(screen.getByTestId("plan-editor-open")).toHaveTextContent(
      "Change Plan",
    );
    expect(saveUrl()).toMatch(/\/change-plan$/);
    expect(screen.queryByTestId("marketplace-usage")).toBeNull();

    await act(async () => {
      fireEvent.click(screen.getByTestId("plan-editor-saved"));
    });

    expect(reload).not.toHaveBeenCalled();
  });

  it("has no ended purchase without a marketplace, or with one in force", () => {
    const { Active, Canceled, Unpaid } = SubscriptionStatus;
    const AWS: CloudMarketplace = CloudMarketplace.AWS;

    for (const project of [
      null,
      undefined,
      {},
      { paymentProviderSubscriptionStatus: Canceled },
      { billingMarketplace: AWS },
      { billingMarketplace: AWS, paymentProviderSubscriptionStatus: Active },
      { billingMarketplace: AWS, paymentProviderSubscriptionStatus: Unpaid },
    ]) {
      expect(getEndedPurchaseMarketplace(project)).toBeNull();
    }

    expect(
      getEndedPurchaseMarketplace({
        billingMarketplace: AWS,
        paymentProviderSubscriptionStatus: Canceled,
      }),
    ).toBe(AWS);
  });
});
