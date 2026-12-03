import CloudCostWriter, {
  CloudCostSeriesPoint,
  CloudCostWriteTarget,
  getCloudCostPointAmountInUsd,
  hasCloudCostPointsInUsd,
} from "../../../../Server/Utils/CloudConnection/CloudCostWriter";
import { CloudCostRecord } from "../../../../Server/Utils/CloudConnection/CloudConnectorTypes";
import { Statement } from "../../../../Server/Utils/AnalyticsDatabase/Statement";
import { CloudAccountCostSummary } from "../../../../Types/Cloud/CloudCost";
import {
  CLOUD_COST_BASES,
  CloudCostBasis,
} from "../../../../Types/Cloud/CloudCostBasis";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import { describe, expect, test } from "@jest/globals";

/*
 * The writer in US dollars (#12585): each cost billed in another currency
 * keeps what its cloud converted it to - Azure's CostUSD, a Google Cloud
 * export's rate - beside its own figures, on every basis, by the same
 * difference-append. A cost billed in dollars is its own figure in them
 * and carries no second copy. Nothing is converted here: where the cloud
 * gave no dollars, there are none, and the account's summary says it has
 * none rather than counting it as costing nothing. The real ClickHouse
 * runs the same in CloudCostUsdClickhouseIntegration.
 */

const PROJECT: ObjectID = new ObjectID("10000000-0000-4000-8000-0000000000a1");
const CONNECTION: ObjectID = new ObjectID(
  "10000000-0000-4000-8000-0000000000c1",
);
const ACCOUNT_ROW: ObjectID = new ObjectID(
  "10000000-0000-4000-8000-0000000000b1",
);
const SUBSCRIPTION: string = "11111111-2222-4333-8444-555555555555";
const NOW: Date = new Date("2026-11-20T12:00:00.000Z");
const WINDOW: { start: Date; end: Date } = {
  start: new Date("2026-11-13T00:00:00.000Z"),
  end: new Date("2026-11-21T00:00:00.000Z"),
};

const TARGET: CloudCostWriteTarget = {
  projectId: PROJECT,
  connectionId: CONNECTION,
  provider: "azure",
  accountRows: new Map([[SUBSCRIPTION, ACCOUNT_ROW]]),
};

// A series point of the subscription, billed in euros unless said.
function point(overrides: Partial<CloudCostSeriesPoint>): CloudCostSeriesPoint {
  return {
    cloudAccountId: ACCOUNT_ROW.toString(),
    accountId: SUBSCRIPTION,
    day: "2026-11-19",
    service: "Virtual Machines",
    region: "westeurope",
    resourceId: "",
    currency: "EUR",
    tags: {},
    amount: 10,
    amortizedAmount: 10,
    netAmount: 10,
    ...overrides,
  };
}

function record(overrides: Partial<CloudCostRecord>): CloudCostRecord {
  return {
    accountId: SUBSCRIPTION,
    day: "2026-11-19",
    service: "Virtual Machines",
    region: "westeurope",
    resourceId: "",
    currency: "EUR",
    amount: 10,
    ...overrides,
  };
}

// A series' stored sum in US dollars on a basis.
function sumInUsd(
  stored: Array<CloudCostSeriesPoint>,
  basis: CloudCostBasis,
): number {
  return stored.reduce((sum: number, entry: CloudCostSeriesPoint): number => {
    return sum + getCloudCostPointAmountInUsd(entry, basis);
  }, 0);
}

describe("a point's figure in US dollars on each basis", () => {
  test("billed in dollars: its own figures, a basis with none of its own its billed one", () => {
    const usd: CloudCostSeriesPoint = point({
      currency: "usd",
      amount: 12,
      amortizedAmount: 7.5,
      netAmount: undefined,
    });

    expect(getCloudCostPointAmountInUsd(usd, CloudCostBasis.Billed)).toBe(12);
    expect(getCloudCostPointAmountInUsd(usd, CloudCostBasis.Amortized)).toBe(
      7.5,
    );
    expect(getCloudCostPointAmountInUsd(usd, CloudCostBasis.Net)).toBe(12);
  });

  test("billed in another currency: what its cloud converted it to, and nothing where it gave none", () => {
    const converted: CloudCostSeriesPoint = point({
      amount: 92,
      amortizedAmount: 80,
      netAmount: 75,
      amountInUsd: 100,
      amortizedAmountInUsd: 86.96,
      netAmountInUsd: 81.52,
    });

    expect(getCloudCostPointAmountInUsd(converted, CloudCostBasis.Billed)).toBe(
      100,
    );
    expect(
      getCloudCostPointAmountInUsd(converted, CloudCostBasis.Amortized),
    ).toBe(86.96);
    expect(getCloudCostPointAmountInUsd(converted, CloudCostBasis.Net)).toBe(
      81.52,
    );

    // A basis with no figure of its own is billed in dollars too.
    const billedOnly: CloudCostSeriesPoint = point({
      amount: 92,
      amortizedAmount: undefined,
      netAmount: undefined,
      amountInUsd: 100,
    });

    expect(
      getCloudCostPointAmountInUsd(billedOnly, CloudCostBasis.Amortized),
    ).toBe(100);
    expect(getCloudCostPointAmountInUsd(billedOnly, CloudCostBasis.Net)).toBe(
      100,
    );

    // A basis with a figure of its own and no dollars for it: none, never its billed dollars.
    expect(
      getCloudCostPointAmountInUsd(
        point({ amount: 92, amortizedAmount: 80, amountInUsd: 100 }),
        CloudCostBasis.Amortized,
      ),
    ).toBe(0);

    // No dollars at all: nothing, never its euros.
    for (const basis of CLOUD_COST_BASES) {
      expect(getCloudCostPointAmountInUsd(point({ amount: 92 }), basis)).toBe(
        0,
      );
    }
  });
});

describe("the cloud's records as points, in US dollars too", () => {
  test("records of one series add up in dollars on every basis; a cost billed in dollars carries no second copy", () => {
    const { points } = CloudCostWriter.toSeriesPoints({
      target: TARGET,
      records: [
        record({
          amount: 50,
          amortizedAmount: 40,
          netAmount: 30,
          amountInUsd: 54.35,
          amortizedAmountInUsd: 43.48,
          netAmountInUsd: 32.61,
        }),
        record({ amount: 42, amountInUsd: 45.65 }),
        record({ service: "Support", currency: "USD", amount: 3 }),
      ],
    });

    expect(points).toHaveLength(2);
    expect(points[0]).toMatchObject({
      currency: "EUR",
      amount: 92,
      amortizedAmount: 82,
      netAmount: 72,
    });
    expect(points[0]!.amountInUsd).toBeCloseTo(100, 6);
    // The second record's dollars on every basis: it had no amortized or net figure of its own.
    expect(points[0]!.amortizedAmountInUsd).toBeCloseTo(89.13, 6);
    expect(points[0]!.netAmountInUsd).toBeCloseTo(78.26, 6);
    expect(points[1]).toEqual({
      cloudAccountId: ACCOUNT_ROW.toString(),
      accountId: SUBSCRIPTION,
      day: "2026-11-19",
      service: "Support",
      region: "westeurope",
      resourceId: "",
      currency: "USD",
      tags: {},
      amount: 3,
      amortizedAmount: 3,
      netAmount: 3,
    });
  });
});

describe("the differences in US dollars", () => {
  test("a first read writes every basis in its currency and in dollars", () => {
    expect(
      CloudCostWriter.computeDeltas({
        desired: [
          point({
            amount: 92,
            amortizedAmount: 80,
            netAmount: 75,
            amountInUsd: 100,
            amortizedAmountInUsd: 86.96,
            netAmountInUsd: 81.52,
          }),
        ],
        stored: [],
        window: WINDOW,
      }),
    ).toEqual([
      point({
        amount: 92,
        amortizedAmount: 80,
        netAmount: 75,
        amountInUsd: 100,
        amortizedAmountInUsd: 86.96,
        netAmountInUsd: 81.52,
      }),
    ]);
  });

  test("a day kept before dollars were - nothing in them, as their DEFAULT reads - takes its dollars, its euros as they are", () => {
    expect(
      CloudCostWriter.computeDeltas({
        desired: [
          point({
            amount: 92,
            amortizedAmount: 80,
            netAmount: 75,
            amountInUsd: 100,
            amortizedAmountInUsd: 86.96,
            netAmountInUsd: 81.52,
          }),
        ],
        stored: [
          point({
            amount: 92,
            amortizedAmount: 80,
            netAmount: 75,
            amountInUsd: 0,
            amortizedAmountInUsd: 0,
            netAmountInUsd: 0,
          }),
        ],
        window: WINDOW,
      }),
    ).toEqual([
      point({
        amount: 0,
        amortizedAmount: 0,
        netAmount: 0,
        amountInUsd: 100,
        amortizedAmountInUsd: 86.96,
        netAmountInUsd: 81.52,
      }),
    ]);
  });

  test("a rate the cloud corrected moves the dollars alone; dollars it no longer gives are taken back", () => {
    const stored: CloudCostSeriesPoint = point({
      amount: 92,
      amortizedAmount: 92,
      netAmount: 92,
      amountInUsd: 100,
      amortizedAmountInUsd: 100,
      netAmountInUsd: 100,
    });

    expect(
      CloudCostWriter.computeDeltas({
        desired: [
          point({
            amount: 92,
            amortizedAmount: 92,
            netAmount: 92,
            amountInUsd: 101,
            amortizedAmountInUsd: 101,
            netAmountInUsd: 101,
          }),
        ],
        stored: [stored],
        window: WINDOW,
      }),
    ).toEqual([
      point({
        amount: 0,
        amortizedAmount: 0,
        netAmount: 0,
        amountInUsd: 1,
        amortizedAmountInUsd: 1,
        netAmountInUsd: 1,
      }),
    ]);

    // Read again where the cloud gave none: never a figure in euros said to be one in dollars.
    expect(
      CloudCostWriter.computeDeltas({
        desired: [point({ amount: 92, amortizedAmount: 92, netAmount: 92 })],
        stored: [stored],
        window: WINDOW,
      }),
    ).toEqual([
      point({
        amount: 0,
        amortizedAmount: 0,
        netAmount: 0,
        amountInUsd: -100,
        amortizedAmountInUsd: -100,
        netAmountInUsd: -100,
      }),
    ]);
  });

  test("a read of amortized and net alone leaves billed as it is, in dollars too", () => {
    expect(
      CloudCostWriter.computeDeltas({
        // Actual cost not read: nothing billed, in euros or dollars.
        desired: [
          point({
            amount: 0,
            amortizedAmount: 81,
            netAmount: 81,
            amortizedAmountInUsd: 88.04,
            netAmountInUsd: 88.04,
          }),
        ],
        stored: [
          point({
            amount: 92,
            amortizedAmount: 80,
            netAmount: 80,
            amountInUsd: 100,
            amortizedAmountInUsd: 86.96,
            netAmountInUsd: 86.96,
          }),
        ],
        window: WINDOW,
        bases: [CloudCostBasis.Amortized, CloudCostBasis.Net],
      }),
    ).toEqual([
      point({
        amount: 0,
        amortizedAmount: 1,
        netAmount: 1,
        amountInUsd: 0,
        amortizedAmountInUsd: expect.closeTo(1.08, 6) as unknown as number,
        netAmountInUsd: expect.closeTo(1.08, 6) as unknown as number,
      }),
    ]);
  });

  test("a series billed in dollars is written as before: no second copy", () => {
    expect(
      CloudCostWriter.computeDeltas({
        desired: [
          point({
            currency: "USD",
            amount: 12,
            amortizedAmount: 7.5,
            netAmount: 7.5,
          }),
        ],
        stored: [
          point({
            currency: "USD",
            amount: 10,
            amortizedAmount: 7.5,
            netAmount: 7.5,
          }),
        ],
        window: WINDOW,
      }),
    ).toEqual([
      point({ currency: "USD", amount: 2, amortizedAmount: 0, netAmount: 0 }),
    ]);
  });

  test("a whole-service figure's dollars go to the series not billed to a resource, as its figures do", () => {
    const deltas: Array<CloudCostSeriesPoint> = CloudCostWriter.computeDeltas({
      desired: [
        point({
          isServiceTotal: true,
          amount: 50,
          amortizedAmount: 50,
          netAmount: 50,
          amountInUsd: 54,
          amortizedAmountInUsd: 54,
          netAmountInUsd: 54,
        }),
      ],
      stored: [
        point({
          resourceId: "vm-1",
          amount: 30,
          amortizedAmount: 30,
          netAmount: 30,
          amountInUsd: 32.4,
          amortizedAmountInUsd: 32.4,
          netAmountInUsd: 32.4,
        }),
      ],
      window: WINDOW,
    });

    expect(deltas).toHaveLength(1);
    expect(deltas[0]).toMatchObject({ resourceId: "", amount: 20 });
    expect(deltas[0]!.amountInUsd).toBeCloseTo(21.6, 6);
    expect(deltas[0]!.netAmountInUsd).toBeCloseTo(21.6, 6);
  });
});

describe("a day read ten times, at rates that move", () => {
  test("its stored dollars are the cloud's latest after every read, on every basis, its euros too", () => {
    let stored: Array<CloudCostSeriesPoint> = [];

    for (let read: number = 1; read <= 10; read++) {
      // The cost grows through the day; the rate is corrected on some reads.
      const rate: number = read % 3 === 0 ? 1.0875 : 1.0861;
      const amount: number = 10 * read;
      const desired: Array<CloudCostSeriesPoint> = [
        point({
          amount,
          amortizedAmount: amount - 2,
          netAmount: amount - 3,
          amountInUsd: amount * rate,
          amortizedAmountInUsd: (amount - 2) * rate,
          netAmountInUsd: (amount - 3) * rate,
        }),
        // Some reads give no dollars for a series: they are taken back, then given again.
        point({
          service: "Bandwidth",
          amount: 1,
          amortizedAmount: 1,
          netAmount: 1,
          ...(read === 4
            ? {}
            : {
                amountInUsd: rate,
                amortizedAmountInUsd: rate,
                netAmountInUsd: rate,
              }),
        }),
      ];

      stored = [
        ...stored,
        ...CloudCostWriter.computeDeltas({ desired, stored, window: WINDOW }),
      ];

      for (const basis of CLOUD_COST_BASES) {
        expect(sumInUsd(stored, basis)).toBeCloseTo(
          sumInUsd(desired, basis),
          6,
        );
      }
    }

    expect(
      stored.reduce((sum: number, entry: CloudCostSeriesPoint): number => {
        return sum + entry.amount;
      }, 0),
    ).toBeCloseTo(101, 6);
  });
});

describe("the stored sums and the rows written, in US dollars", () => {
  test("the stored-sums query sums each basis's dollars", () => {
    const statement: Statement = CloudCostWriter.buildStoredSumsStatement({
      projectId: PROJECT,
      cloudAccountIds: [ACCOUNT_ROW.toString()],
      window: WINDOW,
    });

    expect(statement.query).toContain("sum(costInUsd) AS totalInUsd");
    expect(statement.query).toContain(
      "sum(amortizedCostInUsd) AS amortizedTotalInUsd",
    );
    expect(statement.query).toContain("sum(netCostInUsd) AS netTotalInUsd");
  });

  test("stored dollars are read back for a series billed in another currency; one billed in dollars is its own", () => {
    const row: (overrides: JSONObject) => JSONObject = (
      overrides: JSONObject,
    ): JSONObject => {
      return {
        accountRowId: ACCOUNT_ROW.toString(),
        cloudAccountName: SUBSCRIPTION,
        dayText: "2026-11-19",
        serviceName: "Virtual Machines",
        regionName: "westeurope",
        resourceKey: "",
        currencyCode: "EUR",
        tagMap: {},
        total: "92",
        amortizedTotal: "80",
        netTotal: "75",
        ...overrides,
      };
    };

    const points: Array<CloudCostSeriesPoint> = CloudCostWriter.readStoredSums(
      [
        row({
          totalInUsd: "100",
          amortizedTotalInUsd: "86.96",
          netTotalInUsd: "81.52",
        }),
        // From a table without the columns yet: nothing in dollars, as their DEFAULT reads.
        row({ serviceName: "Bandwidth" }),
        row({
          serviceName: "Support",
          currencyCode: "USD",
          totalInUsd: "92",
          amortizedTotalInUsd: "80",
          netTotalInUsd: "75",
        }),
      ],
    );

    expect(points[0]).toMatchObject({
      amountInUsd: 100,
      amortizedAmountInUsd: 86.96,
      netAmountInUsd: 81.52,
    });
    expect(points[1]).toMatchObject({
      amountInUsd: 0,
      amortizedAmountInUsd: 0,
      netAmountInUsd: 0,
    });
    expect(points[2]!.amountInUsd).toBeUndefined();
    expect(getCloudCostPointAmountInUsd(points[2]!, CloudCostBasis.Net)).toBe(
      75,
    );
  });

  test("each row carries its difference in dollars: a row billed in dollars its own figures", () => {
    const rows: Array<JSONObject> = CloudCostWriter.buildRows({
      target: TARGET,
      deltas: [
        point({
          amount: 0,
          amortizedAmount: 0,
          netAmount: 0,
          amountInUsd: 100,
          amortizedAmountInUsd: 86.96,
          netAmountInUsd: 81.52,
        }),
        point({
          currency: "USD",
          amount: 4,
          amortizedAmount: 2.5,
          netAmount: -1,
        }),
        // Billed in euros with no dollars: nothing in them.
        point({ amount: 7, amortizedAmount: undefined, netAmount: undefined }),
      ],
      now: NOW,
    });

    expect(rows[0]).toMatchObject({
      cost: 0,
      currency: "EUR",
      costInUsd: 100,
      amortizedCostInUsd: 86.96,
      netCostInUsd: 81.52,
    });
    expect(rows[1]).toMatchObject({
      cost: 4,
      currency: "USD",
      costInUsd: 4,
      amortizedCostInUsd: 2.5,
      netCostInUsd: -1,
    });
    expect(rows[2]).toMatchObject({
      cost: 7,
      amortizedCost: 7,
      netCost: 7,
      costInUsd: 0,
      amortizedCostInUsd: 0,
      netCostInUsd: 0,
    });
  });
});

describe("whether an account's points say what they came to in US dollars", () => {
  const converted: Partial<CloudCostSeriesPoint> = {
    amount: 92,
    amortizedAmount: 80,
    netAmount: 75,
    amountInUsd: 100,
    amortizedAmountInUsd: 86.96,
    netAmountInUsd: 81.52,
  };

  test("every figure billed in another currency, on every basis, has its cloud's dollars", () => {
    expect(
      hasCloudCostPointsInUsd([
        point(converted),
        point({ service: "Support", currency: "USD", amount: 3 }),
        // A fraction of a cent may convert to nothing.
        point({
          service: "Bandwidth",
          amount: 0.004,
          amortizedAmount: 0.004,
          netAmount: 0.004,
          amountInUsd: 0,
          amortizedAmountInUsd: 0,
          netAmountInUsd: 0,
        }),
        // A series that adds up to nothing has nothing to convert.
        point({ service: "Refunded", amount: 0, amortizedAmount: 0, netAmount: 0 }),
      ]),
    ).toBe(true);
    // Billed in dollars, or nothing read: nothing to convert.
    expect(hasCloudCostPointsInUsd([point({ currency: "USD" })])).toBe(true);
    expect(hasCloudCostPointsInUsd([])).toBe(true);
  });

  test("a day read before dollars were kept, a basis without them, or dollars of the other sign: not", () => {
    // Read before: nothing in dollars.
    expect(
      hasCloudCostPointsInUsd([
        point(converted),
        point({
          day: "2026-11-02",
          amountInUsd: 0,
          amortizedAmountInUsd: 0,
          netAmountInUsd: 0,
        }),
      ]),
    ).toBe(false);
    // Billed has its dollars; net does not.
    expect(
      hasCloudCostPointsInUsd([
        point({ ...converted, netAmountInUsd: 0 }),
      ]),
    ).toBe(false);
    // A refund of euros is not dollars charged.
    expect(
      hasCloudCostPointsInUsd([
        point({
          amount: -5,
          amortizedAmount: -5,
          netAmount: -5,
          amountInUsd: 5.43,
          amortizedAmountInUsd: 5.43,
          netAmountInUsd: 5.43,
        }),
      ]),
    ).toBe(false);
    // Costs in euros whose cloud gave no dollars at all, however small.
    expect(
      hasCloudCostPointsInUsd([
        point({ amount: 0.004, amortizedAmount: 0.004, netAmount: 0.004 }),
      ]),
    ).toBe(false);
  });
});

describe("an account's summary in US dollars", () => {
  function summaryOf(
    points: Array<CloudCostSeriesPoint>,
  ): CloudAccountCostSummary {
    return CloudCostWriter.summarizePoints({
      points,
      cloudAccountIds: [ACCOUNT_ROW.toString()],
      now: NOW,
    }).get(ACCOUNT_ROW.toString())!;
  }

  test("billed in euros and converted by its cloud: its figures in euros, and the same in dollars beside them", () => {
    const points: Array<CloudCostSeriesPoint> = [];

    for (let day: number = 1; day <= 19; day++) {
      points.push(
        point({
          day: `2026-11-${String(day).padStart(2, "0")}`,
          amount: 46,
          amortizedAmount: 40,
          netAmount: 37,
          amountInUsd: 50,
          amortizedAmountInUsd: 43.5,
          netAmountInUsd: 40.2,
        }),
      );
    }

    // Last month, at its own rate.
    points.push(
      point({
        day: "2026-10-15",
        service: "Storage",
        amount: 460,
        amortizedAmount: 460,
        netAmount: 460,
        amountInUsd: 530,
        amortizedAmountInUsd: 530,
        netAmountInUsd: 530,
      }),
    );

    const summary: CloudAccountCostSummary = summaryOf(points);

    // Its own page: in euros, as its invoice.
    expect(summary.currency).toBe("EUR");
    expect(summary.monthToDate).toBeCloseTo(19 * 46, 6);
    expect(summary.lastMonth).toBeCloseTo(460, 6);
    // Beside them: the dollars its cloud converted them to.
    expect(summary.inUsd!.monthToDate).toBeCloseTo(19 * 50, 6);
    expect(summary.inUsd!.lastMonth).toBeCloseTo(530, 6);
    expect(summary.inUsd!.topServices[0]).toMatchObject({
      service: "Virtual Machines",
    });
    expect(summary.inUsd!.topServices[0]!.amount).toBeCloseTo(19 * 50, 6);
    expect(summary.inUsd!.bases!.amortized!.monthToDate).toBeCloseTo(
      19 * 43.5,
      6,
    );
    expect(summary.inUsd!.bases!.net!.monthToDate).toBeCloseTo(19 * 40.2, 6);
  });

  test("days read before dollars were kept, or a cloud that gives none: no figures in dollars, never nothing for them", () => {
    const summary: CloudAccountCostSummary = summaryOf([
      point({
        day: "2026-11-18",
        amountInUsd: 10.86,
        amortizedAmountInUsd: 10.86,
        netAmountInUsd: 10.86,
      }),
      point({
        day: "2026-11-02",
        amountInUsd: 0,
        amortizedAmountInUsd: 0,
        netAmountInUsd: 0,
      }),
    ]);

    expect(summary.currency).toBe("EUR");
    expect(summary.monthToDate).toBe(20);
    expect(summary.inUsd).toBeUndefined();
  });

  test("billed in dollars: its figures are in them already, nothing beside them", () => {
    expect(
      summaryOf([point({ currency: "USD", amount: 12 })]).inUsd,
    ).toBeUndefined();
  });

  test("billed mostly in euros with a charge in dollars: the charge counts as itself in the dollars", () => {
    const summary: CloudAccountCostSummary = summaryOf([
      point({
        amount: 92,
        amortizedAmount: 92,
        netAmount: 92,
        amountInUsd: 100,
        amortizedAmountInUsd: 100,
        netAmountInUsd: 100,
      }),
      point({
        service: "Marketplace",
        currency: "USD",
        amount: 5,
        amortizedAmount: 5,
        netAmount: 5,
      }),
    ]);

    // In euros, the euros alone, as before.
    expect(summary.currency).toBe("EUR");
    expect(summary.monthToDate).toBe(92);
    // In dollars, every cost.
    expect(summary.inUsd!.monthToDate).toBeCloseTo(105, 6);
  });
});
