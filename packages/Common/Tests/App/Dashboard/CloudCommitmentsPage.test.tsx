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
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import * as React from "react";
import { MemoryRouter } from "react-router-dom";
import CloudAccount from "../../../Models/DatabaseModels/CloudAccount";
import CloudCommitment from "../../../Models/DatabaseModels/CloudCommitment";
import CloudCostRecommendation from "../../../Models/DatabaseModels/CloudCostRecommendation";
import CloudCostSetting from "../../../Models/DatabaseModels/CloudCostSetting";
import Route from "../../../Types/API/Route";
import {
  CloudCommitmentPaymentOption,
  CloudCommitmentState,
} from "../../../Types/Cloud/CloudCommitmentInventory";
import { CloudCommitmentKind } from "../../../Types/Cloud/CloudCommitments";
import {
  CloudCostState,
  CloudSavingKind,
} from "../../../Types/Cloud/CloudCost";
import { CloudProvider } from "../../../Types/Cloud/CloudPlatform";
import OneUptimeDate from "../../../Types/Date";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import { createTranslator, Translator } from "../../../Types/Translator";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import Navigation from "../../../UI/Utils/Navigation";
import PermissionUtil from "../../../UI/Utils/Permission";
import ProjectUtil from "../../../UI/Utils/Project";
import { getJestSpyOn } from "../../Spy";
import { PROJECT_ID, goTo } from "./SideMenuHarness";
import {
  PLAN_COSTS_MORE,
  PLAN_NO_FIGURES,
  getCloudCommitmentPlanLines,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Cloud/CloudCommitmentWords";
import englishLocale from "../../../../App/FeatureSet/Dashboard/src/Locales/en.json";
import CloudCommitments, {
  getRenewalPlanOf,
} from "../../../../App/FeatureSet/Dashboard/src/Pages/Cloud/Commitments";
import PageComponentProps from "../../../../App/FeatureSet/Dashboard/src/Pages/PageComponentProps";

/*
 * Cloud > Spend > Commitments (issue #12056):
 *
 *   - external cloud console links ("Renew in Console" and "Buy in Console")
 *     use URL, never Route, so Azure Portal (#view/Microsoft_Azure_Reservations/
 *     CreateBlade, #browse/...), AWS Console and Google Cloud Console links
 *     render without crashing and open safely in a new tab;
 *   - Azure Advisor purchase recommendations (which report monthlySavings
 *     without monthlyCost) still show what they save instead of the
 *     renewal-only "no figures" note;
 *   - AWS Reserved Instance purchase plans link to the right service's
 *     console page (RDS, ElastiCache, OpenSearch, Redshift, EC2);
 *   - Google Cloud renewal and purchase links pass the GCP project ID
 *     (account.accountId), not the account's human display name;
 *   - empty cells draw TableEmptyValue and load failures offer Try again.
 */

const AZURE_ACCOUNT_ROW: string = "10000000-0000-4000-8000-0000000000a1";
const AWS_ACCOUNT_ROW: string = "10000000-0000-4000-8000-0000000000a2";
const GCP_ACCOUNT_ROW: string = "10000000-0000-4000-8000-0000000000a3";
const CONNECTION_ROW: string = "10000000-0000-4000-8000-0000000000c1";
const FIXED_NOW: Date = new Date("2026-12-01T12:00:00.000Z");

const english: Translator = createTranslator(
  (text: string): string | undefined => {
    return (englishLocale as unknown as Record<string, string>)[text];
  },
  "en",
);

function daysFromNow(days: number): Date {
  return new Date(FIXED_NOW.getTime() + days * 24 * 60 * 60 * 1000);
}

function makeAccount(data: Record<string, unknown>): CloudAccount {
  const model: CloudAccount = new CloudAccount();
  Object.assign(model, {
    cloudConnectionId: new ObjectID(CONNECTION_ROW),
    lastSeenAt: FIXED_NOW,
    resourceCount: 12,
    costSummary: null,
    savingsSummary: null,
    ...data,
  });
  return model;
}

function makeCommitment(data: Record<string, unknown>): CloudCommitment {
  const model: CloudCommitment = new CloudCommitment();
  Object.assign(model, {
    state: CloudCommitmentState.Active,
    isAutoRenew: false,
    currency: "USD",
    ...data,
  });
  return model;
}

function makeRecommendation(
  data: Record<string, unknown>,
): CloudCostRecommendation {
  const model: CloudCostRecommendation = new CloudCostRecommendation();
  Object.assign(model, {
    kind: CloudSavingKind.Commitment,
    currency: "USD",
    ...data,
  });
  return model;
}

function listResult<T>(data: Array<T>): {
  data: Array<T>;
  count: number;
  skip: number;
  limit: number;
} {
  return { data, count: data.length, skip: 0, limit: 100 };
}

let accountsForTest: Array<CloudAccount> = [];
let commitmentsForTest: Array<CloudCommitment> | Error = [];
let recommendationsForTest: Array<CloudCostRecommendation> = [];
let settingsForTest: Array<CloudCostSetting> = [];
let navigateSpy: jest.Spied<typeof Navigation.navigate>;

const pageProps: PageComponentProps = {
  pageRoute: new Route(`/dashboard/${PROJECT_ID}/cloud/commitments`),
  currentProject: null,
  hasPaymentMethod: true,
};

function renderCommitmentsPage(): ReturnType<typeof render> {
  return render(
    <MemoryRouter
      initialEntries={[`/dashboard/${PROJECT_ID}/cloud/commitments`]}
    >
      <CloudCommitments {...pageProps} />
    </MemoryRouter>,
  );
}

beforeEach(() => {
  goTo(`/dashboard/${PROJECT_ID}/cloud/commitments`);

  accountsForTest = [];
  commitmentsForTest = [];
  recommendationsForTest = [];
  settingsForTest = [];

  getJestSpyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(
    new ObjectID(PROJECT_ID),
  );
  getJestSpyOn(PermissionUtil, "getAllPermissions").mockReturnValue([
    Permission.ProjectOwner,
  ]);
  getJestSpyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(FIXED_NOW);
  navigateSpy = jest.spyOn(Navigation, "navigate").mockImplementation(() => {});

  getJestSpyOn(ModelAPI, "getList").mockImplementation(
    async (request: { modelType: unknown }): Promise<unknown> => {
      if (request.modelType === CloudAccount) {
        return listResult(accountsForTest);
      }

      if (request.modelType === CloudCommitment) {
        if (commitmentsForTest instanceof Error) {
          throw commitmentsForTest;
        }
        return listResult(commitmentsForTest);
      }

      if (request.modelType === CloudCostRecommendation) {
        return listResult(recommendationsForTest);
      }

      if (request.modelType === CloudCostSetting) {
        return listResult(settingsForTest);
      }

      return listResult([]);
    },
  );
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("Cloud Commitments page", () => {
  test("loads without crashing when an Azure account has ending-soon commitments and Advisor purchase plans (#12056)", async () => {
    accountsForTest = [
      makeAccount({
        _id: AZURE_ACCOUNT_ROW,
        name: "Azure Production",
        provider: CloudProvider.Azure,
        accountId: "11111111-2222-3333-4444-555555555555",
        savingsSummary: {
          state: CloudCostState.Reading,
          count: 2,
          monthlySavings: 260,
          byKind: {
            [CloudSavingKind.Commitment]: { count: 2, monthlySavings: 260 },
          },
          currency: "USD",
          commitments: {
            state: CloudCostState.Reading,
            currency: "USD",
            days: 30,
            kinds: [
              {
                kind: CloudCommitmentKind.Reservations,
                coveredSpend: 1200,
                onDemandSpend: 800,
                commitmentSpend: null,
                unusedSpend: null,
              },
            ],
            readAt: FIXED_NOW.toISOString(),
          },
          readAt: FIXED_NOW.toISOString(),
        },
      }),
    ];
    commitmentsForTest = [
      makeCommitment({
        _id: "20000000-0000-4000-8000-000000000001",
        cloudAccountId: new ObjectID(AZURE_ACCOUNT_ROW),
        provider: CloudProvider.Azure,
        kind: CloudCommitmentKind.Reservations,
        name: "Prod VM Reservation",
        commitmentType: "VirtualMachines",
        covers: "2 × Standard_D4s_v5",
        region: "eastus",
        termMonths: 12,
        paymentOption: CloudCommitmentPaymentOption.AllUpfront,
        endsAt: daysFromNow(20),
        utilizationPercent: 94,
        figures: null,
      }),
      makeCommitment({
        _id: "20000000-0000-4000-8000-000000000002",
        cloudAccountId: new ObjectID(AZURE_ACCOUNT_ROW),
        provider: CloudProvider.Azure,
        kind: CloudCommitmentKind.SavingsPlans,
        name: "Prod Compute Savings Plan",
        commitmentType: "Compute_Savings_Plan",
        region: "global",
        termMonths: 36,
        paymentOption: CloudCommitmentPaymentOption.NoUpfront,
        endsAt: daysFromNow(45),
        utilizationPercent: 88,
        figures: null,
      }),
    ];
    recommendationsForTest = [
      makeRecommendation({
        _id: "30000000-0000-4000-8000-000000000001",
        cloudAccountId: new ObjectID(AZURE_ACCOUNT_ROW),
        provider: CloudProvider.Azure,
        region: "eastus",
        action:
          "Consider virtual machine reserved instance to save over your on-demand costs",
        resourceType: "Microsoft.Compute/virtualMachines",
        recommendedConfiguration: "Standard_D4s_v5",
        monthlySavings: 185,
        monthlyCost: null,
        commitmentDetails: null,
      }),
      makeRecommendation({
        _id: "30000000-0000-4000-8000-000000000002",
        cloudAccountId: new ObjectID(AZURE_ACCOUNT_ROW),
        provider: CloudProvider.Azure,
        region: "eastus",
        action: "Consider Azure savings plan for compute",
        resourceType: "Microsoft.Compute/virtualMachines",
        recommendedConfiguration: "Compute Savings Plan",
        monthlySavings: 75,
        monthlyCost: null,
        commitmentDetails: null,
      }),
    ];

    renderCommitmentsPage();

    const renewLinks: Array<HTMLElement> = await screen.findAllByTestId(
      "cloud-commitment-renew-link",
    );
    expect(renewLinks).toHaveLength(2);
    expect(renewLinks[0]).toHaveAttribute(
      "href",
      "https://portal.azure.com/#view/Microsoft_Azure_Reservations/CreateBlade",
    );
    expect(renewLinks[0]).toHaveAttribute("target", "_blank");
    expect(renewLinks[0]).toHaveAttribute("rel", "noopener noreferrer");

    expect(renewLinks[1]).toHaveAttribute(
      "href",
      "https://portal.azure.com/#browse/Microsoft.BillingBenefits%2FsavingsPlanOrders",
    );
    expect(renewLinks[1]).toHaveAttribute("target", "_blank");
    expect(renewLinks[1]).toHaveAttribute("rel", "noopener noreferrer");

    const buyLinks: Array<HTMLElement> = screen.getAllByTestId(
      "cloud-commitment-buy-link",
    );
    expect(buyLinks).toHaveLength(2);
    expect(buyLinks[0]).toHaveAttribute(
      "href",
      "https://portal.azure.com/#view/Microsoft_Azure_Reservations/CreateBlade",
    );
    expect(buyLinks[0]).toHaveAttribute("target", "_blank");
    expect(buyLinks[0]).toHaveAttribute("rel", "noopener noreferrer");

    expect(buyLinks[1]).toHaveAttribute(
      "href",
      "https://portal.azure.com/#browse/Microsoft.BillingBenefits%2FsavingsPlanOrders",
    );

    /*
     * Azure Advisor purchase plans report monthlySavings without monthlyCost:
     * they show the monthly savings instead of the renewal-only no-figures line.
     */
    const planLists: Array<HTMLElement> = screen.getAllByTestId(
      "cloud-commitment-purchase-plan-lines",
    );
    expect(planLists[0]).toHaveTextContent("Saves $185.00 a month");
    expect(planLists[0]).not.toHaveTextContent(PLAN_NO_FIGURES);
    expect(planLists[1]).toHaveTextContent("Saves $75.00 a month");

    /*
     * Clicking an external console link lets the browser handle target="_blank"
     * rather than routing it through internal Navigation.navigate.
     */
    fireEvent.click(buyLinks[0]!);
    expect(navigateSpy).not.toHaveBeenCalled();

    // Commitments without money figures draw TableEmptyValue instead of a raw dash.
    const emptyCells: Array<HTMLElement> =
      await screen.findAllByTestId("table-empty-value");
    expect(emptyCells.length).toBeGreaterThan(0);
  });

  test("renders AWS renewal and purchase console links for Savings Plans and service-specific Reserved Instances", async () => {
    accountsForTest = [
      makeAccount({
        _id: AWS_ACCOUNT_ROW,
        name: "AWS Prod",
        provider: CloudProvider.AWS,
        accountId: "123456789012",
      }),
    ];
    commitmentsForTest = [
      makeCommitment({
        _id: "20000000-0000-4000-8000-000000000011",
        cloudAccountId: new ObjectID(AWS_ACCOUNT_ROW),
        provider: CloudProvider.AWS,
        kind: CloudCommitmentKind.SavingsPlans,
        name: "sp-012345",
        commitmentType: "Compute Savings Plans",
        region: "us-east-1",
        termMonths: 12,
        paymentOption: CloudCommitmentPaymentOption.NoUpfront,
        hourlyCommitment: 2.5,
        endsAt: daysFromNow(15),
        utilizationPercent: 95,
        figures: {
          days: 30,
          commitmentCost: 1800,
          usedCost: 1710,
          unusedCost: 90,
          coveredOnDemandCost: 2400,
          netSavings: 600,
          weekCommitmentCost: 420,
          weekUnusedCost: 21,
        },
      }),
      makeCommitment({
        _id: "20000000-0000-4000-8000-000000000012",
        cloudAccountId: new ObjectID(AWS_ACCOUNT_ROW),
        provider: CloudProvider.AWS,
        kind: CloudCommitmentKind.Reservations,
        name: "ri-rds-01",
        commitmentType: "Amazon Relational Database Service",
        covers: "2 × db.r6g.large",
        region: "eu-west-1",
        termMonths: 12,
        paymentOption: CloudCommitmentPaymentOption.AllUpfront,
        quantity: 2,
        endsAt: daysFromNow(25),
        utilizationPercent: 100,
        figures: null,
      }),
    ];
    recommendationsForTest = [
      makeRecommendation({
        _id: "30000000-0000-4000-8000-000000000011",
        cloudAccountId: new ObjectID(AWS_ACCOUNT_ROW),
        provider: CloudProvider.AWS,
        region: "us-east-1",
        action: "Purchase Savings Plans",
        resourceType: "Compute Savings Plans",
        recommendedConfiguration: "$1.50/hr, 1 year, No upfront",
        monthlySavings: 310,
        monthlyCost: 1095,
        commitmentDetails: {
          termMonths: 12,
          paymentOption: CloudCommitmentPaymentOption.NoUpfront,
          hourlyCommitment: 1.5,
          monthlyCost: 1095,
          upfrontCost: 0,
          monthlyRecurringCost: 1095,
        },
      }),
      makeRecommendation({
        _id: "30000000-0000-4000-8000-000000000012",
        cloudAccountId: new ObjectID(AWS_ACCOUNT_ROW),
        provider: CloudProvider.AWS,
        region: "eu-west-1",
        action: "Purchase Reserved Instances",
        resourceType: "RDS Reserved Instances",
        recommendedConfiguration: "db.r6g.xlarge",
        monthlySavings: 220,
        monthlyCost: 440,
      }),
      makeRecommendation({
        _id: "30000000-0000-4000-8000-000000000013",
        cloudAccountId: new ObjectID(AWS_ACCOUNT_ROW),
        provider: CloudProvider.AWS,
        region: "us-west-2",
        action: "Purchase Reserved Instances",
        resourceType: "ElastiCache Reserved Instances",
        recommendedConfiguration: "cache.r6g.large",
        monthlySavings: 95,
        monthlyCost: 190,
      }),
    ];

    renderCommitmentsPage();

    const renewLinks: Array<HTMLElement> = await screen.findAllByTestId(
      "cloud-commitment-renew-link",
    );
    expect(renewLinks).toHaveLength(2);
    expect(renewLinks[0]).toHaveAttribute(
      "href",
      "https://console.aws.amazon.com/costmanagement/home#/savings-plans/purchase",
    );
    expect(renewLinks[1]).toHaveAttribute(
      "href",
      "https://console.aws.amazon.com/rds/home?region=eu-west-1#reserved-instances:",
    );

    const buyLinks: Array<HTMLElement> = screen.getAllByTestId(
      "cloud-commitment-buy-link",
    );
    expect(buyLinks).toHaveLength(3);
    expect(buyLinks[0]).toHaveAttribute(
      "href",
      "https://console.aws.amazon.com/costmanagement/home#/savings-plans/purchase",
    );
    expect(buyLinks[1]).toHaveAttribute(
      "href",
      "https://console.aws.amazon.com/rds/home?region=eu-west-1#reserved-instances:",
    );
    expect(buyLinks[2]).toHaveAttribute(
      "href",
      "https://console.aws.amazon.com/elasticache/home?region=us-west-2#/reserved-nodes",
    );
  });

  test("passes the GCP project ID (accountId), not the display name, to Google Cloud console links", async () => {
    accountsForTest = [
      makeAccount({
        _id: GCP_ACCOUNT_ROW,
        name: "Production Analytics",
        provider: CloudProvider.GCP,
        accountId: "acme-prod-gcp-42",
      }),
    ];
    commitmentsForTest = [
      makeCommitment({
        _id: "20000000-0000-4000-8000-000000000021",
        cloudAccountId: new ObjectID(GCP_ACCOUNT_ROW),
        provider: CloudProvider.GCP,
        kind: CloudCommitmentKind.CommittedUseDiscounts,
        name: "prod-n2-cud",
        commitmentType: "GENERAL_PURPOSE_N2",
        covers: "64 vCPU",
        region: "us-central1",
        termMonths: 12,
        paymentOption: CloudCommitmentPaymentOption.NoUpfront,
        endsAt: daysFromNow(30),
        figures: null,
      }),
    ];
    recommendationsForTest = [
      makeRecommendation({
        _id: "30000000-0000-4000-8000-000000000021",
        cloudAccountId: new ObjectID(GCP_ACCOUNT_ROW),
        provider: CloudProvider.GCP,
        region: "us-central1",
        action: "Purchase committed use discount",
        resourceType: "Compute Engine",
        recommendedConfiguration: "32 vCPU N2",
        monthlySavings: 410,
        monthlyCost: null,
      }),
    ];

    renderCommitmentsPage();

    const renewLink: HTMLElement = await screen.findByTestId(
      "cloud-commitment-renew-link",
    );
    expect(renewLink).toHaveAttribute(
      "href",
      "https://console.cloud.google.com/compute/commitments?project=acme-prod-gcp-42",
    );

    const buyLink: HTMLElement = screen.getByTestId(
      "cloud-commitment-buy-link",
    );
    expect(buyLink).toHaveAttribute(
      "href",
      "https://console.cloud.google.com/compute/commitments?project=acme-prod-gcp-42",
    );
  });

  test("shows the connect callout when no cloud account is connected", async () => {
    accountsForTest = [];

    renderCommitmentsPage();

    await waitFor(() => {
      expect(screen.queryByTestId("page-skeleton")).not.toBeInTheDocument();
    });
    expect(
      screen.queryByTestId("cloud-commitments-strip"),
    ).not.toBeInTheDocument();
    expect(screen.getAllByText(/connect/i).length).toBeGreaterThan(0);
  });

  test("offers retry when loading commitments fails, and recovers on retry", async () => {
    accountsForTest = [
      makeAccount({
        _id: AZURE_ACCOUNT_ROW,
        name: "Azure Production",
        provider: CloudProvider.Azure,
        accountId: "11111111-2222-3333-4444-555555555555",
      }),
    ];
    commitmentsForTest = new Error("Temporary outage");

    renderCommitmentsPage();

    const retryButton: HTMLElement = await screen.findByRole("button", {
      name: /try again|refresh/i,
    });

    commitmentsForTest = [];
    fireEvent.click(retryButton);

    await screen.findByTestId("cloud-commitments-strip");
    expect(
      within(screen.getByTestId("cloud-commitments-ending-soon")).getByText(
        "No commitment ends within 90 days.",
      ),
    ).toBeInTheDocument();
  });
});

describe("getRenewalPlanOf and getCloudCommitmentPlanLines", () => {
  test("getRenewalPlanOf keeps null numeric fields as null instead of turning them into 0", () => {
    const commitment: CloudCommitment = makeCommitment({
      _id: "20000000-0000-4000-8000-000000000031",
      cloudAccountId: new ObjectID(AZURE_ACCOUNT_ROW),
      provider: CloudProvider.Azure,
      kind: CloudCommitmentKind.Reservations,
      termMonths: 12,
      paymentOption: CloudCommitmentPaymentOption.AllUpfront,
      hourlyCommitment: null,
      quantity: null,
      upfrontCost: null,
      utilizationPercent: 90,
      figures: {
        days: 30,
        commitmentCost: 1000,
        usedCost: 900,
        unusedCost: 100,
        coveredOnDemandCost: 1500,
        netSavings: 500,
        weekCommitmentCost: 230,
        weekUnusedCost: 23,
      },
    });

    const plan: ReturnType<typeof getRenewalPlanOf> = getRenewalPlanOf({
      commitment,
      accounts: [],
    });

    expect(plan).not.toBeNull();
    expect(plan!.hourlyCommitment).toBeNull();
    expect(plan!.quantity).toBeNull();
    expect(plan!.upfrontCost).toBeNull();
  });

  test("purchase plans with monthlySavings and null monthlyCost show monthly savings instead of renewal wording", () => {
    const lines: Array<string> = getCloudCommitmentPlanLines({
      plan: {
        kind: "purchase",
        termMonths: null,
        paymentOption: null,
        hourlyCommitment: null,
        quantity: null,
        upfrontCost: null,
        monthlyCost: null,
        monthlyOnDemandCost: null,
        monthlySavings: 185,
        breakEvenMonths: null,
        breakEvenUtilizationPercent: null,
        coverageNowPercent: null,
        coverageAfterPercent: null,
        currency: "USD",
      },
      translator: english,
    });

    expect(lines).toEqual(["Saves $185.00 a month"]);
  });

  test("purchase plans with zero savings and null monthlyCost do not emit renewal-only messages", () => {
    const lines: Array<string> = getCloudCommitmentPlanLines({
      plan: {
        kind: "purchase",
        termMonths: 12,
        paymentOption: CloudCommitmentPaymentOption.NoUpfront,
        hourlyCommitment: null,
        quantity: null,
        upfrontCost: null,
        monthlyCost: null,
        monthlyOnDemandCost: null,
        monthlySavings: 0,
        breakEvenMonths: null,
        breakEvenUtilizationPercent: null,
        coverageNowPercent: null,
        coverageAfterPercent: null,
        currency: "USD",
      },
      translator: english,
    });

    expect(lines).toEqual(["1 year, No upfront"]);
    expect(lines).not.toContain(PLAN_COSTS_MORE);
    expect(lines).not.toContain(PLAN_NO_FIGURES);
  });

  test("renewal plans without cost figures still show PLAN_NO_FIGURES, and losing renewals show PLAN_COSTS_MORE", () => {
    const noFiguresLines: Array<string> = getCloudCommitmentPlanLines({
      plan: {
        kind: "renewal",
        termMonths: 12,
        paymentOption: CloudCommitmentPaymentOption.AllUpfront,
        hourlyCommitment: null,
        quantity: 2,
        upfrontCost: null,
        monthlyCost: null,
        monthlyOnDemandCost: null,
        monthlySavings: null,
        breakEvenMonths: null,
        breakEvenUtilizationPercent: null,
        coverageNowPercent: null,
        coverageAfterPercent: null,
        currency: "USD",
      },
      quantityOf: "Standard_D4s_v5",
      translator: english,
    });

    expect(noFiguresLines).toEqual([
      "2 × Standard_D4s_v5 · 1 year, All upfront",
      PLAN_NO_FIGURES,
    ]);

    const losingRenewalLines: Array<string> = getCloudCommitmentPlanLines({
      plan: {
        kind: "renewal",
        termMonths: 12,
        paymentOption: CloudCommitmentPaymentOption.NoUpfront,
        hourlyCommitment: 1,
        quantity: null,
        upfrontCost: 0,
        monthlyCost: 730,
        monthlyOnDemandCost: 600,
        monthlySavings: -130,
        breakEvenMonths: null,
        breakEvenUtilizationPercent: 100,
        coverageNowPercent: null,
        coverageAfterPercent: null,
        currency: "USD",
      },
      translator: english,
    });

    expect(losingRenewalLines).toContain(PLAN_COSTS_MORE);
  });
});
