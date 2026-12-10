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
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import * as React from "react";
import { MemoryRouter } from "react-router-dom";
import CloudCost from "../../../Models/AnalyticsModels/CloudCost";
import CloudCostSetting from "../../../Models/DatabaseModels/CloudCostSetting";
import AggregateBy from "../../../Types/BaseDatabase/AggregateBy";
import { JSONValue } from "../../../Types/JSON";
import AggregateModel from "../../../Types/BaseDatabase/AggregatedModel";
import AggregatedResult from "../../../Types/BaseDatabase/AggregatedResult";
import AggregationInterval from "../../../Types/BaseDatabase/AggregationInterval";
import Route from "../../../Types/API/Route";
import {
  CloudAccountCostSummary,
  CloudCostState,
  readCloudAccountCostSummary,
} from "../../../Types/Cloud/CloudCost";
import OneUptimeDate from "../../../Types/Date";
import ObjectID from "../../../Types/ObjectID";
import AnalyticsModelAPI from "../../../UI/Utils/AnalyticsModelAPI/AnalyticsModelAPI";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import { writeReaderMoment } from "../../../UI/Utils/ReaderMoments";
import { getJestSpyOn } from "../../Spy";
import { PROJECT_ID, goTo } from "./SideMenuHarness";
import { CloudCostPoint } from "../../../../App/FeatureSet/Dashboard/src/Components/Cloud/CloudCostReads";
import CloudCostsView, {
  BREAKDOWN_DESCRIPTION,
  BREAKDOWN_DESCRIPTION_ONE_ACCOUNT,
  BREAKDOWN_RESOURCES_NOTE,
  BREAKDOWN_SHOWN,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Cloud/CloudCostsView";
import { CloudAccountRow } from "../../../../App/FeatureSet/Dashboard/src/Components/Cloud/UseCloudAccounts";
import { COSTS_CONVERTED_NOTE } from "../../../../App/FeatureSet/Dashboard/src/Components/Cloud/CloudCostWords";
import {
  ANOTHER_CURRENCY_CONVERTED_NOTE,
  COST_GAPS_DESCRIPTION,
  COST_GAPS_NONE_READ_DESCRIPTION,
  COST_GAPS_NONE_READ_TITLE,
  COST_GAPS_TITLE,
  SAVINGS_GAPS_DESCRIPTION,
  SAVINGS_GAPS_NONE_READ_DESCRIPTION,
  SAVINGS_GAPS_TITLE,
  getCloudCostGapsDescription,
  getCloudCostGapsTitle,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Cloud/CloudCostGapsCard";
import { QUIET_DASH_TEXT } from "../../Helpers/QuietDash";

/*
 * WHAT THE CLOUD COSTS - Cloud > Costs over every account and an account's
 * own Costs tab - with the network stubbed and the chart replaced by a
 * marker of the days it was handed:
 *
 *   - the strip: the month so far, where it is heading, last month, what
 *     could be saved;
 *   - each of the last 30 days, read summed by day;
 *   - where the money goes: by service, Region, account (linked to that
 *     account's Costs) or resource, in a period - the first ten, then the
 *     rest on asking - and what a breakdown by resource can name;
 *   - an account's tab reads its own costs, with no breakdown by account;
 *   - the accounts left out of the figures, each with why and what to do;
 *   - before any cost is read, what each cloud needs.
 */

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Cloud/CloudDailySpendChart",
  () => {
    const actual: Record<string, unknown> = jest.requireActual(
      "../../../../App/FeatureSet/Dashboard/src/Components/Cloud/CloudDailySpendChart",
    ) as Record<string, unknown>;

    return {
      __esModule: true,
      ...actual,
      default: (props?: {
        points: Array<CloudCostPoint>;
        currency: string;
        markers?: Array<{ label: string; subtitle?: string }>;
      }): React.ReactElement => {
        const ReactActual: typeof React = jest.requireActual(
          "react",
        ) as typeof React;

        return ReactActual.createElement("div", {
          "data-testid": "daily-spend-chart-stub",
          "data-days": String(props?.points.length ?? 0),
          "data-total": String(
            (props?.points || []).reduce(
              (sum: number, point: CloudCostPoint): number => {
                return sum + point.y;
              },
              0,
            ),
          ),
          "data-currency": props?.currency || "",
          // The unusual days marked above their bars: each mark's words.
          "data-marks": JSON.stringify(
            (props?.markers || []).map(
              (marker: { label: string; subtitle?: string }) => {
                return [marker.label, marker.subtitle || ""];
              },
            ),
          ),
        });
      },
    };
  },
);

const PROJECT: ObjectID = new ObjectID(PROJECT_ID);
const WEB_ROW: string = "10000000-0000-4000-8000-0000000000b1";
const DATA_ROW: string = "10000000-0000-4000-8000-0000000000b2";
const EUROPE_ROW: string = "10000000-0000-4000-8000-0000000000b3";
const NEW_ROW: string = "10000000-0000-4000-8000-0000000000b4";
const NOW: Date = new Date("2026-11-20T15:00:00.000Z");

function summary(
  overrides: Record<string, unknown> = {},
): CloudAccountCostSummary {
  return readCloudAccountCostSummary({
    state: CloudCostState.Reading,
    currency: "USD",
    monthToDate: 2000,
    lastMonth: 4000,
    monthFullDays: 2000,
    lastMonthToDate: 1600,
    projectedMonth: 3900,
    last30Days: 3800,
    topServices: [],
    readAt: new Date().toISOString(),
    ...overrides,
  })!;
}

function row(
  overrides: Omit<Partial<CloudAccountRow>, "id"> & { id: string },
): CloudAccountRow {
  return {
    name: "",
    provider: "aws",
    accountId: "",
    lastSeenAt: new Date(),
    hasConnection: true,
    resourceCount: 10,
    costSummary: summary(),
    savingsSummary: null,
    ...overrides,
    id: new ObjectID(overrides.id),
  };
}

const WEB: CloudAccountRow = row({
  id: WEB_ROW,
  name: "web-prod",
  accountId: "123456789012",
});
const DATA: CloudAccountRow = row({
  id: DATA_ROW,
  name: "data-lake",
  accountId: "210987654321",
  costSummary: summary({ monthToDate: 1000 }),
});

let trendForTest: Array<AggregateModel> | Error = [];
let sharesForTest: Array<AggregateModel> | Error = [];

/*
 * A row of a sum, as AnalyticsModelAPI.aggregate answers it. The breakdown
 * reads a row's columns and its value, never its time: each is stamped NOW.
 */
function sumRow(columns: {
  value: number;
  [column: string]: JSONValue;
}): AggregateModel {
  return { ...columns, timestamp: NOW };
}
let aggregateSpy: jest.Spied<typeof AnalyticsModelAPI.aggregate>;

beforeEach(() => {
  goTo(`/dashboard/${PROJECT_ID}/cloud/costs`);

  // The view reads up to now: the same now, whatever day the suite runs.
  getJestSpyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(NOW);

  trendForTest = [
    { timestamp: new Date("2026-11-20T00:00:00.000Z"), value: 120 },
    { timestamp: new Date("2026-11-19T00:00:00.000Z"), value: 80 },
  ];
  sharesForTest = [
    sumRow({ service: "Amazon EC2", value: 1700 }),
    sumRow({ service: "Amazon RDS", value: 900 }),
    sumRow({ service: "", value: 400 }),
  ];

  aggregateSpy = jest
    .spyOn(AnalyticsModelAPI, "aggregate")
    .mockImplementation(
      async (request: {
        aggregateBy: AggregateBy<CloudCost>;
      }): Promise<AggregatedResult> => {
        if (
          request.aggregateBy.aggregationInterval === AggregationInterval.Day
        ) {
          if (trendForTest instanceof Error) {
            throw trendForTest;
          }
          return { data: trendForTest };
        }

        if (sharesForTest instanceof Error) {
          throw sharesForTest;
        }
        return { data: sharesForTest };
      },
    );

  /*
   * The project's cost basis, which Costs opens on (#11007): the project
   * has no cloud cost settings yet, so it opens on the default, amortized.
   */
  getJestSpyOn(ModelAPI, "getList").mockImplementation(
    async (request: { modelType: unknown }): Promise<unknown> => {
      if (request.modelType === CloudCostSetting) {
        return { data: [], count: 0 };
      }
      throw new Error("Not stubbed");
    },
  );
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

async function openView(
  props: Partial<React.ComponentProps<typeof CloudCostsView>> = {},
): Promise<void> {
  await act(async () => {
    render(
      <MemoryRouter>
        <CloudCostsView
          projectId={PROJECT}
          accounts={[WEB, DATA]}
          savingsRoute={new Route(`/dashboard/${PROJECT_ID}/cloud/savings`)}
          {...props}
        />
      </MemoryRouter>,
    );
  });
}

function breakdownCalls(): Array<AggregateBy<CloudCost>> {
  return aggregateSpy.mock.calls
    .map((call: Array<any>): AggregateBy<CloudCost> => {
      return call[0].aggregateBy;
    })
    .filter((aggregateBy: AggregateBy<CloudCost>): boolean => {
      return aggregateBy.aggregationInterval === AggregationInterval.Total;
    });
}

describe("every account's costs", () => {
  test("the strip: the month so far, its projection, last month, what could be saved", async () => {
    await openView();

    const strip: HTMLElement = screen.getByTestId("cloud-costs-strip");
    const values: Array<string> = within(strip)
      .getAllByTestId("cloud-stat-tile-value")
      .map((element: HTMLElement): string => {
        return element.textContent || "";
      });

    // Nothing to save yet: the quiet dash, "Not set" to a screen reader (#8264).
    expect(values).toEqual(["$3,000", "$7,800", "$8,000", QUIET_DASH_TEXT]);
  });

  test("unusual days: under the daily spend and before where the money goes, when an account had one", async () => {
    await openView({
      accounts: [
        row({
          ...WEB,
          id: WEB_ROW,
          costSummary: summary({
            anomalies: [
              {
                day: "2026-11-19",
                service: "AWS Lambda",
                amount: 412,
                usual: 180,
              },
            ],
          }),
        }),
        DATA,
      ],
    });

    const unusual: HTMLElement = screen.getByTestId("cloud-unusual-days");
    expect(within(unusual).getAllByTestId("cloud-unusual-day")).toHaveLength(1);
    expect(unusual).toHaveTextContent("AWS Lambda");
    expect(unusual).toHaveTextContent("web-prod");
    expect(
      screen.getByTestId("cloud-daily-spend").compareDocumentPosition(unusual) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(
      unusual.compareDocumentPosition(
        screen.getByTestId("cloud-cost-breakdown"),
      ) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
  });

  test("no account had an unusual day: no card", async () => {
    await openView();

    expect(screen.queryByTestId("cloud-unusual-days")).toBeNull();
    // Nor a mark on the daily spend.
    expect(screen.getByTestId("cloud-daily-spend")).toHaveAttribute(
      "data-unusual-days",
      "",
    );
    expect(await screen.findByTestId("daily-spend-chart-stub")).toHaveAttribute(
      "data-marks",
      "[]",
    );
  });

  test("the unusual days marked on the daily spend, where their bars are: a mark a line of the card, naming its account", async () => {
    await openView({
      accounts: [
        row({
          ...WEB,
          id: WEB_ROW,
          costSummary: summary({
            anomalies: [
              {
                day: "2026-11-19",
                service: "AWS Lambda",
                amount: 412,
                usual: 180,
              },
              { day: "2026-11-17", service: "", amount: 2400, usual: 1500 },
            ],
          }),
        }),
        DATA,
      ],
    });

    expect(screen.getByTestId("cloud-daily-spend")).toHaveAttribute(
      "data-unusual-days",
      "2026-11-19,2026-11-17",
    );

    const marks: Array<[string, string]> = JSON.parse(
      (await screen.findByTestId("daily-spend-chart-stub")).getAttribute(
        "data-marks",
      ) || "[]",
    ) as Array<[string, string]>;

    expect(marks).toEqual([
      ["AWS Lambda cost $412.00", "web-prod · 2.3 times its usual $180.00"],
      [
        "The whole account cost $2,400",
        "web-prod · 1.6 times its usual $1,500",
      ],
    ]);
    expect(marks).toHaveLength(
      within(screen.getByTestId("cloud-unusual-days")).getAllByTestId(
        "cloud-unusual-day",
      ).length,
    );
  });

  test("each of the last 30 days, read summed by day for every account", async () => {
    await openView();

    const chart: HTMLElement = await screen.findByTestId(
      "daily-spend-chart-stub",
    );
    expect(chart).toHaveAttribute("data-days", "30");
    expect(chart).toHaveAttribute("data-total", "200");
    expect(chart).toHaveAttribute("data-currency", "USD");

    const trend: AggregateBy<CloudCost> = aggregateSpy.mock.calls
      .map((call: Array<any>): AggregateBy<CloudCost> => {
        return call[0].aggregateBy;
      })
      .find((aggregateBy: AggregateBy<CloudCost>): boolean => {
        return aggregateBy.aggregationInterval === AggregationInterval.Day;
      })!;
    expect(trend.query).not.toHaveProperty("cloudAccountId");
    expect(trend.query).toMatchObject({ projectId: PROJECT });
    // In US dollars: every cost's dollars, none left out by its currency (#12585).
    expect(trend.query).not.toHaveProperty("currency");
    // On the basis Costs opens on, amortized.
    expect(trend.aggregateColumnName).toBe("amortizedCostInUsd");
  });

  test("where the money goes: by service this month, the costliest first, a cost of no service named so", async () => {
    await openView();

    const breakdown: HTMLElement = screen.getByTestId("cloud-cost-breakdown");

    await waitFor(() => {
      expect(
        within(breakdown).getByTestId("cloud-cost-breakdown-total"),
      ).toHaveTextContent("$3,000 in all");
    });

    const text: string = breakdown.textContent || "";
    expect(text.indexOf("Amazon EC2")).toBeLessThan(text.indexOf("Amazon RDS"));
    expect(breakdown).toHaveTextContent("Unnamed service");
    expect(breakdown).toHaveTextContent("$1,700");
    expect(breakdownCalls()[0]!.groupBy).toEqual({ service: true });
  });

  test("by account: each named and linked to its own Costs; one since removed said so", async () => {
    sharesForTest = [
      sumRow({ cloudAccountId: DATA_ROW, value: 1000 }),
      sumRow({ cloudAccountId: WEB_ROW, value: 2000 }),
      sumRow({
        cloudAccountId: "10000000-0000-4000-8000-0000000000ff",
        value: 5,
      }),
    ];

    await openView();

    await act(async () => {
      fireEvent.click(
        screen.getByTestId("cloud-cost-breakdown-dimension-cloudAccountId"),
      );
    });

    const breakdown: HTMLElement = screen.getByTestId("cloud-cost-breakdown");
    await waitFor(() => {
      expect(breakdown).toHaveAttribute("data-dimension", "cloudAccountId");
      expect(
        within(breakdown).getByRole("link", { name: /web-prod/ }),
      ).toBeInTheDocument();
    });

    expect(
      within(breakdown).getByRole("link", { name: /web-prod/ }),
    ).toHaveAttribute(
      "href",
      expect.stringContaining(`/cloud/accounts/${WEB_ROW}/costs`),
    );
    expect(breakdown).toHaveTextContent("An account since removed");
    expect(breakdownCalls().pop()!.groupBy).toEqual({ cloudAccountId: true });
  });

  test("last month: the whole of last month is read", async () => {
    await openView();

    await act(async () => {
      fireEvent.click(
        screen.getByTestId("cloud-cost-breakdown-period-last-month"),
      );
    });

    await waitFor(() => {
      expect(breakdownCalls().pop()).toMatchObject({
        startTimestamp: new Date("2026-10-01T00:00:00.000Z"),
        endTimestamp: new Date("2026-10-31T23:59:59.999Z"),
      });
    });
  });

  test("the first ten, then the rest on asking", async () => {
    sharesForTest = Array.from({ length: BREAKDOWN_SHOWN + 3 }).map(
      (_: unknown, index: number): AggregateModel => {
        return sumRow({ service: `Service ${index + 1}`, value: 100 - index });
      },
    );

    await openView();

    const breakdown: HTMLElement = screen.getByTestId("cloud-cost-breakdown");
    const toggle: HTMLElement = await within(breakdown).findByTestId(
      "cloud-cost-breakdown-toggle",
    );

    expect(toggle).toHaveTextContent("Show 3 more");
    expect(breakdown).not.toHaveTextContent("Service 13");

    await act(async () => {
      fireEvent.click(toggle);
    });

    expect(breakdown).toHaveTextContent("Service 13");
    expect(toggle).toHaveAttribute("aria-expanded", "true");
  });

  test("by resource: the resource's name, and what each cloud can name", async () => {
    sharesForTest = [
      sumRow({
        resourceId:
          "/subscriptions/0000/resourceGroups/web/providers/Microsoft.Compute/virtualMachines/web-1",
        value: 300,
      }),
      sumRow({ resourceId: "", value: 100 }),
    ];

    await openView();

    await act(async () => {
      fireEvent.click(
        screen.getByTestId("cloud-cost-breakdown-dimension-resourceId"),
      );
    });

    const breakdown: HTMLElement = screen.getByTestId("cloud-cost-breakdown");
    await waitFor(() => {
      expect(breakdown).toHaveTextContent("web-1");
    });
    expect(breakdown).toHaveTextContent("Not billed to a resource");
    expect(breakdown).toHaveTextContent(BREAKDOWN_RESOURCES_NOTE);
  });

  test("a read that fails says so, and Refresh reads again", async () => {
    sharesForTest = new Error("ClickHouse is busy");

    await openView();

    const breakdown: HTMLElement = screen.getByTestId("cloud-cost-breakdown");
    await waitFor(() => {
      expect(breakdown).toHaveTextContent("ClickHouse is busy");
    });

    sharesForTest = [sumRow({ service: "Amazon EC2", value: 10 })];

    await act(async () => {
      fireEvent.click(within(breakdown).getByTestId("refresh-button"));
    });

    await waitFor(() => {
      expect(breakdown).toHaveTextContent("Amazon EC2");
    });
  });
});

describe("one account's Costs tab", () => {
  test("its own costs only, and no breakdown by account", async () => {
    await openView({ accounts: [WEB], cloudAccountId: WEB.id });

    await screen.findByTestId("daily-spend-chart-stub");

    for (const call of aggregateSpy.mock.calls) {
      expect(call[0].aggregateBy.query).toMatchObject({
        cloudAccountId: WEB.id,
      });
    }
    expect(
      screen.queryByTestId("cloud-cost-breakdown-dimension-cloudAccountId"),
    ).toBeNull();
    expect(
      within(screen.getByTestId("cloud-costs-strip")).getAllByTestId(
        "cloud-stat-tile-value",
      )[0],
    ).toHaveTextContent("$2,000");
  });

  test("its unusual days name no account: they are all its own", async () => {
    const web: CloudAccountRow = row({
      ...WEB,
      id: WEB_ROW,
      costSummary: summary({
        anomalies: [
          { day: "2026-11-19", service: "AWS Lambda", amount: 412, usual: 180 },
        ],
      }),
    });

    await openView({ accounts: [web], cloudAccountId: web.id });

    const unusual: HTMLElement = screen.getByTestId("cloud-unusual-days");
    expect(unusual).toHaveTextContent("AWS Lambda");
    expect(
      within(unusual).queryByTestId("cloud-unusual-day-account"),
    ).toBeNull();

    // Nor do its marks on the daily spend.
    expect(
      JSON.parse(
        (await screen.findByTestId("daily-spend-chart-stub")).getAttribute(
          "data-marks",
        ) || "[]",
      ),
    ).toEqual([["AWS Lambda cost $412.00", "2.3 times its usual $180.00"]]);
  });

  /*
   * #5702's review: an account's own breakdown offers no Accounts choice,
   * so its card no longer says it breaks costs down by account.
   */
  test("its breakdown says what it breaks down by: never by account", async () => {
    await openView({ accounts: [WEB], cloudAccountId: WEB.id });

    await screen.findByTestId("cloud-cost-breakdown");

    expect(screen.getByText(BREAKDOWN_DESCRIPTION_ONE_ACCOUNT)).toBeTruthy();
    expect(screen.queryByText(BREAKDOWN_DESCRIPTION)).toBeNull();
    expect(BREAKDOWN_DESCRIPTION_ONE_ACCOUNT).not.toMatch(/account/i);
    expect(BREAKDOWN_DESCRIPTION).toContain("account");
  });
});

describe("the breakdown's description over every account", () => {
  test("names every way it breaks costs down, accounts too", async () => {
    await openView();

    await screen.findByTestId("cloud-cost-breakdown");

    expect(screen.getByText(BREAKDOWN_DESCRIPTION)).toBeTruthy();
    expect(screen.queryByText(BREAKDOWN_DESCRIPTION_ONE_ACCOUNT)).toBeNull();
    expect(
      screen.getByTestId("cloud-cost-breakdown-dimension-cloudAccountId"),
    ).toBeTruthy();
  });
});

describe("the accounts left out", () => {
  test("each with why: not allowed (with what to do), another currency, not read yet", async () => {
    await openView({
      accounts: [
        WEB,
        DATA,
        row({
          id: EUROPE_ROW,
          name: "eu-shop",
          provider: "azure",
          costSummary: summary({ currency: "EUR", monthToDate: 700 }),
        }),
        row({
          id: NEW_ROW,
          name: "analytics",
          provider: "gcp",
          costSummary: summary({
            state: CloudCostState.NotAllowed,
            message: "Permission bigquery.jobs.create denied.",
          }),
        }),
        row({
          id: "10000000-0000-4000-8000-0000000000b5",
          name: "staging",
          costSummary: null,
        }),
      ],
    });

    const gaps: Array<HTMLElement> = within(
      screen.getByTestId("cloud-costs-gaps"),
    ).getAllByTestId("cloud-cost-gap");

    expect(
      gaps.map((gap: HTMLElement) => {
        return gap.getAttribute("data-reason");
      }),
    ).toEqual(["currency", CloudCostState.NotAllowed, "waiting"]);

    expect(gaps[0]).toHaveTextContent("eu-shop");
    expect(gaps[0]).toHaveTextContent("Billed in EUR");
    expect(screen.getByTestId("cloud-costs-gaps")).toHaveTextContent(
      "The figures above are in USD",
    );
    // Left out of the figures above, which there are.
    expect(screen.getByText(COST_GAPS_DESCRIPTION)).toBeInTheDocument();
    /*
     * Left out, not "not read": eu-shop's costs are read, in euros, and
     * only kept out of figures in dollars.
     */
    expect(screen.getByText(COST_GAPS_TITLE)).toBeInTheDocument();
    expect(screen.queryByText(COST_GAPS_NONE_READ_TITLE)).toBeNull();

    expect(gaps[1]).toHaveTextContent(
      "Permission bigquery.jobs.create denied.",
    );
    // The cloud's own words in their own direction: cut at their end on any page.
    expect(
      within(gaps[1]!).getByTestId("cloud-cost-gap-message"),
    ).toHaveAttribute("dir", "auto");
    expect(gaps[1]).toHaveTextContent("BigQuery");
    expect(
      within(gaps[1]!).getByRole("link", { name: "Read the guide" }),
    ).toHaveAttribute(
      "href",
      expect.stringContaining("/docs/telemetry/cloud-costs#google-cloud"),
    );
    expect(
      within(gaps[1]!).getByRole("link", { name: "analytics" }),
    ).toHaveAttribute(
      "href",
      expect.stringContaining(`/cloud/accounts/${NEW_ROW}/costs`),
    );

    expect(gaps[2]).toHaveTextContent("Waiting for the first read");
  });

  test("every account read in one currency: no card", async () => {
    await openView();

    expect(screen.queryByTestId("cloud-costs-gaps")).toBeNull();
    // Nor a word of converted costs: there are none.
    expect(screen.queryByTestId("cloud-cost-basis-note-converted")).toBeNull();
  });

  /*
   * #12585: an Azure subscription billed in euros whose cloud gave its
   * costs in US dollars too is counted in the figures in dollars - never
   * left out - and the page says once, beside the basis, that its costs
   * are its cloud's conversion. One whose cloud gave no dollars is left
   * out, the card saying when an account is counted.
   */
  test("an account billed in euros its cloud converted: counted in US dollars and said so; one with no dollars left out, and why", async () => {
    await openView({
      accounts: [
        WEB,
        DATA,
        row({
          id: EUROPE_ROW,
          name: "eu-shop",
          provider: "azure",
          costSummary: summary({
            currency: "EUR",
            monthToDate: 700,
            projectedMonth: 1365,
            lastMonth: 1400,
            inUsd: {
              monthToDate: 760,
              lastMonth: 1520,
              monthFullDays: 760,
              lastMonthToDate: 608,
              projectedMonth: 1482,
              last30Days: 1444,
              topServices: [{ service: "Virtual Machines", amount: 760 }],
            },
          }),
        }),
        row({
          id: NEW_ROW,
          name: "analytics-eu",
          provider: "gcp",
          costSummary: summary({ currency: "EUR", monthToDate: 300 }),
        }),
      ],
    });

    const values: Array<string> = within(
      screen.getByTestId("cloud-costs-strip"),
    )
      .getAllByTestId("cloud-stat-tile-value")
      .map((element: HTMLElement): string => {
        return element.textContent || "";
      });

    // web-prod, data-lake and eu-shop's dollars; analytics-eu's euros are not added.
    expect(values).toEqual(["$3,760", "$9,282", "$9,520", QUIET_DASH_TEXT]);
    expect(
      screen.getByTestId("cloud-cost-basis-note-converted"),
    ).toHaveTextContent(COSTS_CONVERTED_NOTE);

    const gaps: Array<HTMLElement> = within(
      screen.getByTestId("cloud-costs-gaps"),
    ).getAllByTestId("cloud-cost-gap");

    expect(gaps).toHaveLength(1);
    expect(gaps[0]).toHaveAttribute("data-reason", "currency");
    expect(gaps[0]).toHaveTextContent("analytics-eu");
    expect(gaps[0]).toHaveTextContent("Billed in EUR");
    expect(screen.getByTestId("cloud-costs-gaps")).not.toHaveTextContent(
      "eu-shop",
    );
    expect(
      screen.getByTestId("cloud-cost-gaps-currency-note"),
    ).toHaveTextContent(ANOTHER_CURRENCY_CONVERTED_NOTE);
  });

  /*
   * #10295: an Azure subscription its tenant's Cost Management limits put
   * off is waiting its turn, not failing - grey, with why it waits and when
   * it is read in the reader's words and time, never "read again shortly".
   */
  test("a queued account: grey, with why it waits and when it is read", async () => {
    const nextReadAt: Date = new Date("2026-11-20T15:05:00.000Z");

    await openView({
      accounts: [
        WEB,
        row({
          id: EUROPE_ROW,
          name: "sub-finance",
          provider: "azure",
          costSummary: summary({
            state: CloudCostState.Queued,
            message:
              "Azure Cost Management limits how fast the tenant's costs are read: these are read from 2026-11-20T15:02:10.000Z.",
            nextReadAt: nextReadAt.toISOString(),
            monthToDate: 0,
          }),
        }),
      ],
    });

    const gap: HTMLElement = within(
      screen.getByTestId("cloud-costs-gaps"),
    ).getByTestId("cloud-cost-gap");

    expect(gap).toHaveAttribute("data-reason", CloudCostState.Queued);
    expect(gap).toHaveTextContent("sub-finance");
    expect(gap).toHaveTextContent("Queued");
    expect(within(gap).getByTestId("cloud-cost-gap-queued")).toHaveTextContent(
      `Your cloud limits how fast costs can be read, so these are read next, at about ${writeReaderMoment(nextReadAt)}.`,
    );
    // The server's English is not drawn: the reader's words are.
    expect(within(gap).queryByTestId("cloud-cost-gap-message")).toBeNull();
    // Nothing to set up while it waits.
    expect(
      within(gap).queryByRole("link", { name: "Read the guide" }),
    ).toBeNull();
    // Queued is no failure: the figures above count the other account.
    expect(screen.getByTestId("cloud-costs-strip")).toBeInTheDocument();
  });

  test("a queued account whose time has passed: read with the connection's next read", async () => {
    await openView({
      accounts: [
        WEB,
        row({
          id: EUROPE_ROW,
          name: "sub-finance",
          provider: "azure",
          costSummary: summary({
            state: CloudCostState.Queued,
            nextReadAt: "2026-11-20T14:55:00.000Z",
          }),
        }),
      ],
    });

    expect(screen.getByTestId("cloud-cost-gap-queued")).toHaveTextContent(
      "Your cloud limits how fast costs can be read, so these are read with the connection's next read.",
    );
  });
});

describe("before any cost is read", () => {
  test("what each cloud needs, and nothing read of the costs", async () => {
    await openView({
      accounts: [
        row({
          id: WEB_ROW,
          name: "web-prod",
          costSummary: summary({ state: CloudCostState.NotSetUp }),
        }),
        row({
          id: DATA_ROW,
          name: "data",
          provider: "azure",
          costSummary: null,
        }),
      ],
    });

    const steps: Array<HTMLElement> = within(
      screen.getByTestId("cloud-costs-not-read"),
    ).getAllByTestId("cloud-cost-setup-step");

    expect(
      steps.map((step: HTMLElement) => {
        return step.getAttribute("data-provider");
      }),
    ).toEqual(["aws", "azure"]);
    expect(steps[1]).toHaveTextContent("Cost Management Reader");
    expect(screen.queryByTestId("cloud-costs-strip")).toBeNull();
    expect(aggregateSpy).not.toHaveBeenCalled();

    // Still listed with why.
    expect(
      within(screen.getByTestId("cloud-costs-gaps")).getAllByTestId(
        "cloud-cost-gap",
      ),
    ).toHaveLength(2);
    // No figures above to be left out of: the card says what it holds.
    expect(
      screen.getByText(COST_GAPS_NONE_READ_DESCRIPTION),
    ).toBeInTheDocument();
    expect(screen.queryByText(COST_GAPS_DESCRIPTION)).toBeNull();
    expect(screen.getByText(COST_GAPS_NONE_READ_TITLE)).toBeInTheDocument();
    expect(screen.queryByText(COST_GAPS_TITLE)).toBeNull();
  });

  test("every account queued: no step to take, only that they are read in turn", async () => {
    await openView({
      accounts: [
        row({
          id: WEB_ROW,
          name: "sub-web",
          provider: "azure",
          costSummary: summary({
            state: CloudCostState.Queued,
            nextReadAt: "2026-11-20T15:05:00.000Z",
          }),
        }),
        row({
          id: DATA_ROW,
          name: "sub-data",
          provider: "azure",
          costSummary: summary({
            state: CloudCostState.Queued,
            nextReadAt: "2026-11-20T15:10:00.000Z",
          }),
        }),
      ],
    });

    const notRead: HTMLElement = screen.getByTestId("cloud-costs-not-read");

    expect(within(notRead).queryAllByTestId("cloud-cost-setup-step")).toEqual(
      [],
    );
    expect(
      within(notRead).getByTestId("cloud-costs-queued-note"),
    ).toHaveTextContent(
      "Your accounts' costs are read in turn, as fast as their cloud allows.",
    );
    // Each listed, with when.
    expect(screen.getAllByTestId("cloud-cost-gap-queued")).toHaveLength(2);
  });

  test("some queued, some to set up: the steps of the clouds that need one", async () => {
    await openView({
      accounts: [
        row({
          id: WEB_ROW,
          name: "web-prod",
          costSummary: summary({ state: CloudCostState.NotSetUp }),
        }),
        row({
          id: DATA_ROW,
          name: "sub-data",
          provider: "azure",
          costSummary: summary({
            state: CloudCostState.Queued,
            nextReadAt: "2026-11-20T15:10:00.000Z",
          }),
        }),
      ],
    });

    expect(
      within(screen.getByTestId("cloud-costs-not-read"))
        .getAllByTestId("cloud-cost-setup-step")
        .map((step: HTMLElement) => {
          return step.getAttribute("data-provider");
        }),
    ).toEqual(["aws"]);
    expect(screen.queryByTestId("cloud-costs-queued-note")).toBeNull();
  });
});

describe("the left-out accounts card's words", () => {
  test("its title: accounts left out of figures, or not read when nothing is", () => {
    expect(getCloudCostGapsTitle({ kind: "costs", isNothingRead: false })).toBe(
      "Accounts left out",
    );
    expect(getCloudCostGapsTitle({ kind: "costs", isNothingRead: true })).toBe(
      "Accounts whose costs are not read",
    );
    // An account's recommendations are left out only when not read.
    for (const isNothingRead of [true, false]) {
      expect(getCloudCostGapsTitle({ kind: "savings", isNothingRead })).toBe(
        SAVINGS_GAPS_TITLE,
      );
    }
    expect(COST_GAPS_DESCRIPTION).toBe(
      "Their costs are not in the figures above. Each says why.",
    );
  });

  test("say the figures above only when there are some", () => {
    expect(
      getCloudCostGapsDescription({ kind: "costs", isNothingRead: false }),
    ).toBe(COST_GAPS_DESCRIPTION);
    expect(
      getCloudCostGapsDescription({ kind: "costs", isNothingRead: true }),
    ).toBe(COST_GAPS_NONE_READ_DESCRIPTION);
    expect(
      getCloudCostGapsDescription({ kind: "savings", isNothingRead: false }),
    ).toBe(SAVINGS_GAPS_DESCRIPTION);
    expect(
      getCloudCostGapsDescription({ kind: "savings", isNothingRead: true }),
    ).toBe(SAVINGS_GAPS_NONE_READ_DESCRIPTION);
  });
});
