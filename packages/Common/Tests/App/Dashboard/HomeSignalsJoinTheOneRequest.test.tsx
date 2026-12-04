import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { cleanup, render, renderHook, waitFor } from "@testing-library/react";
import React from "react";

/*
 * HOME'S PRODUCT SIGNALS JOIN ITS ONE REQUEST, AND NONE HOLDS IT BACK (#12726).
 *
 * A project that uses Security Events, Data Security, Data Observability,
 * Exceptions and AI Insights opened Home with nine requests: Home's own,
 * the security case status and priority lists, then the open cases, the
 * playbook runs waiting for approval, the data security issues, Data
 * Observability's issues, the unresolved exceptions and the AI insights -
 * and Home waited for every one of them before it showed anything.
 *
 * Now the signals are read in Home's one request, on the server, and Data
 * Observability's issues - worked out from every table a project watches -
 * beside it. Nothing holds Home back: it shows when its request answers; a
 * signal the server was still reading comes back late and is read again on
 * its own; Data Observability's issues land when they are read. Only the
 * headline waits for a signal with nothing on screen yet - and only when
 * it would say all is well, and at most HOME_SIGNALS_HEADLINE_WAIT_MS.
 *
 * Everything below the hook is real - the batch, the request, the server's
 * code that answers it (HomeOverviewServerStandIn), down to the database,
 * which stands in for the server's, answering from what it holds.
 */

jest.mock("../../../UI/Utils/LiveConnection", () => {
  return {
    __esModule: true,
    getOpenLiveConnection: () => {
      return {
        listenToModelEvent: (): (() => void) => {
          return (): void => {};
        },
      };
    },
  };
});

import useHomeOverview, {
  HOME_SIGNALS_HEADLINE_WAIT_MS,
  UseHomeOverviewResult,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Home/UseHomeOverview";
import {
  getHomeCounts,
  HomeCounts,
  HomeOverviewData,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Home/HomeOverviewData";
import ProjectHealthCard from "../../../../App/FeatureSet/Dashboard/src/Components/Home/ProjectHealthCard";
import { ProjectHealthKind } from "../../../../App/FeatureSet/Dashboard/src/Components/Home/ProjectHealth";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import ModelListCache from "../../../UI/Utils/ModelListCache";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import SecurityCase from "../../../Models/DatabaseModels/SecurityCase";
import SecurityCaseStatus from "../../../Models/DatabaseModels/SecurityCaseStatus";
import TelemetryException from "../../../Models/DatabaseModels/TelemetryException";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import {
  HOME_OVERVIEW_PARTS,
  HOME_OVERVIEW_SIGNALS,
  HOME_OVERVIEW_TOTALS,
  HomeOverviewSignal,
} from "../../../Types/Dashboard/DashboardHomeOverview";
import NotAuthorizedException from "../../../Types/Exception/NotAuthorizedException";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import ProductKey from "../../../Types/Product/ProductKey";
import {
  HomeOverviewRequestSeen,
  HomeOverviewServerStandIn,
  HomeOverviewTableRead,
  standInForHomeOverviewServer,
} from "../../Helpers/HomeOverviewServerStandIn";

const PROJECT_ID: string = "65f00000000000000000eeee";

const EVERY_PRODUCT: Array<ProductKey> = [
  ProductKey.SecurityEvents,
  ProductKey.DataSecurity,
  ProductKey.DataObservability,
  ProductKey.Exceptions,
  ProductKey.AIInsights,
];

// How many of each signal's records the project holds open.
const OPEN: Record<string, number> = {
  SecurityCase: 4,
  SecurityPlaybookRun: 2,
  DataSecurityIssue: 12,
  TelemetryException: 230,
  AIInsight: 3,
};

// What the server answers of a read of one table; held back or failed by a test.
interface TableRule {
  // Each read of the table's rows waits for the next of these, in turn; counts do not.
  heldFinds?: Array<Promise<void>> | undefined;
  failWith?: Error | undefined;
}

let rules: Record<string, TableRule> = {};
let standIn: HomeOverviewServerStandIn;
let requests: Array<HomeOverviewRequestSeen> = [];

// Data Observability's issues: how many, when they are answered, and whether they fail.
let dataObservabilityCount: number = 0;
let dataObservabilityHeldUntil: Promise<void> | null = null;
let dataObservabilityRequests: number = 0;
let dataObservabilityFails: boolean = false;

const gate: () => { held: Promise<void>; release: () => void } = (): {
  held: Promise<void>;
  release: () => void;
} => {
  let release: () => void = (): void => {};
  const held: Promise<void> = new Promise<void>((resolve: () => void) => {
    release = resolve;
  });

  return { held, release };
};

const rowsOf: (
  modelType: { new (): BaseModel },
  count: number,
  limit: number,
) => Array<BaseModel> = (
  modelType: { new (): BaseModel },
  count: number,
  limit: number,
): Array<BaseModel> => {
  const rows: Array<BaseModel> = [];

  for (let index: number = 0; index < Math.min(count, limit); index++) {
    const row: BaseModel = new modelType();
    row._id = new ObjectID(
      `65f000000000000000${String(index).padStart(6, "0")}`,
    ).toString();
    rows.push(row);
  }

  return rows;
};

const answerFor: <T>(
  table: string,
  kind: "find" | "count",
  answer: () => T,
) => Promise<T> = async <T,>(
  table: string,
  kind: "find" | "count",
  answer: () => T,
): Promise<T> => {
  const rule: TableRule = rules[table] || {};
  const hold: Promise<void> | undefined =
    kind === "find" ? rule.heldFinds?.shift() : undefined;

  if (hold) {
    await hold;
  }

  if (rule.failWith) {
    throw rule.failWith;
  }

  return answer();
};

const openCaseStatus: () => SecurityCaseStatus = (): SecurityCaseStatus => {
  const status: SecurityCaseStatus = new SecurityCaseStatus();
  status._id = "66666666-6666-4666-8666-666666666661";
  status.name = "New";
  status.order = 1;
  status.isNewStatus = true;
  status.isClosedStatus = false;
  status.isArchived = false;
  return status;
};

const mountHome: (
  products: Array<ProductKey>,
) => ReturnType<
  typeof renderHook<UseHomeOverviewResult, { products: Array<ProductKey> }>
> = (
  products: Array<ProductKey>,
): ReturnType<
  typeof renderHook<UseHomeOverviewResult, { products: Array<ProductKey> }>
> => {
  return renderHook(
    (props: { products: Array<ProductKey> }): UseHomeOverviewResult => {
      return useHomeOverview(new ObjectID(PROJECT_ID), props.products);
    },
    { initialProps: { products: products } },
  );
};

// Home is on screen: its first load answered.
const shown: (
  rendered: ReturnType<typeof mountHome>,
) => Promise<HomeOverviewData> = async (
  rendered: ReturnType<typeof mountHome>,
): Promise<HomeOverviewData> => {
  await waitFor(() => {
    expect(rendered.result.current.isLoading).toBe(false);
    expect(rendered.result.current.data).not.toBeNull();
  });

  return rendered.result.current.data!;
};

// Everything that lands after it has landed.
const settled: (
  rendered: ReturnType<typeof mountHome>,
) => Promise<void> = async (
  rendered: ReturnType<typeof mountHome>,
): Promise<void> => {
  await waitFor(() => {
    expect(rendered.result.current.isAwaitingSignals).toBe(false);
  });
  // And any read still in flight.
  await new Promise((resolve: (value: unknown) => void) => {
    setTimeout(resolve, 20);
  });
};

beforeEach(() => {
  jest.restoreAllMocks();
  ModelListCache.invalidateAll();
  rules = {};
  dataObservabilityCount = 5;
  dataObservabilityHeldUntil = null;
  dataObservabilityRequests = 0;
  dataObservabilityFails = false;

  standIn = standInForHomeOverviewServer(
    {
      caseStatuses: (): Array<BaseModel> => {
        return [openCaseStatus()];
      },
      findBy: (read: HomeOverviewTableRead): Promise<Array<BaseModel>> => {
        const table: string = new read.modelType().tableName || "";

        return answerFor<Array<BaseModel>>(
          table,
          "find",
          (): Array<BaseModel> => {
            return rowsOf(read.modelType, OPEN[table] || 0, read.limit || 5);
          },
        );
      },
      countBy: (read: HomeOverviewTableRead): Promise<number> => {
        const table: string = new read.modelType().tableName || "";

        return answerFor<number>(table, "count", (): number => {
          return OPEN[table] || 0;
        });
      },
    },
    {
      otherPost: async (
        requestOptions: JSONObject,
      ): Promise<HTTPResponse<JSONObject>> => {
        const url: string = String(requestOptions["url"]);

        if (!url.includes("/data-observability/issues")) {
          throw new Error(`Unexpected POST in a Home test: ${url}`);
        }

        dataObservabilityRequests += 1;
        const count: number = dataObservabilityCount;

        if (dataObservabilityHeldUntil) {
          await dataObservabilityHeldUntil;
        }

        if (dataObservabilityFails) {
          throw new Error("The server is unavailable.");
        }

        return new HTTPResponse<JSONObject>(
          200,
          {
            items: Array.from(
              { length: Math.min(count, 5) },
              (_value: unknown, index: number): JSONObject => {
                return { kind: "TableLate", title: `schema.table_${index}` };
              },
            ),
            totalCount: count,
          },
          {},
        );
      },
    },
  );
  requests = standIn.requests;

  // Home reads through its one request: a list beside it is a bug.
  jest.spyOn(ModelAPI, "getList").mockImplementation((() => {
    throw new Error("Home read a list past its one request.");
  }) as never);
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

interface HomeOpen {
  // What the test is called: the products, and what they send.
  name: string;
  products: Array<ProductKey>;
  signals: Array<HomeOverviewSignal> | undefined;
  dataObservability: number;
}

describe("Home's requests on open, by the products a project uses (#12726)", () => {
  const OPENS: Array<HomeOpen> = [
    {
      name: "no product: one request",
      products: [],
      signals: undefined,
      dataObservability: 0,
    },
    {
      name: "Security Events: one request, where it sent five",
      products: [ProductKey.SecurityEvents],
      signals: [
        HomeOverviewSignal.OpenSecurityCases,
        HomeOverviewSignal.PendingSecurityApprovals,
      ],
      dataObservability: 0,
    },
    {
      name: "Data Security: one request, where it sent two",
      products: [ProductKey.DataSecurity],
      signals: [HomeOverviewSignal.OpenDataSecurityIssues],
      dataObservability: 0,
    },
    {
      name: "Exceptions: one request, where it sent two",
      products: [ProductKey.Exceptions],
      signals: [HomeOverviewSignal.UnresolvedExceptions],
      dataObservability: 0,
    },
    {
      name: "AI Insights: one request, where it sent two",
      products: [ProductKey.AIInsights],
      signals: [HomeOverviewSignal.NewAiInsights],
      dataObservability: 0,
    },
    {
      name: "Data Observability: one request, and its issues beside it",
      products: [ProductKey.DataObservability],
      signals: undefined,
      dataObservability: 1,
    },
    {
      name: "all five: one request with every signal, and Data Observability's issues beside it",
      products: EVERY_PRODUCT,
      signals: [...HOME_OVERVIEW_SIGNALS],
      dataObservability: 1,
    },
  ];

  test.each(OPENS)("$name", async (open: HomeOpen) => {
    const rendered: ReturnType<typeof mountHome> = mountHome(open.products);

    await shown(rendered);
    await settled(rendered);

    // Home's one request: every part, both totals, and the signals of the products in use.
    expect(requests).toEqual([
      {
        parts: [...HOME_OVERVIEW_PARTS],
        totals: [...HOME_OVERVIEW_TOTALS],
        signals: open.signals,
        tenantId: PROJECT_ID,
        at: expect.any(Number),
      },
    ]);
    expect(dataObservabilityRequests).toBe(open.dataObservability);
    // No list read beside it: no status list, no signal of its own.
    expect(ModelAPI.getList).not.toHaveBeenCalled();
  });

  test("a project that uses all five opens Home with two requests, where it sent nine", async () => {
    const rendered: ReturnType<typeof mountHome> = mountHome(EVERY_PRODUCT);

    await shown(rendered);
    await settled(rendered);

    expect(requests.length + dataObservabilityRequests).toBe(2);
  });

  test("each signal's rows and count come in the one answer, as models", async () => {
    const rendered: ReturnType<typeof mountHome> = mountHome(EVERY_PRODUCT);

    await shown(rendered);
    await settled(rendered);

    const data: HomeOverviewData = rendered.result.current.data!;

    expect(data.openSecurityCases?.count).toBe(4);
    expect(data.openSecurityCases?.items).toHaveLength(4);
    expect(data.openSecurityCases?.items[0]).toBeInstanceOf(SecurityCase);
    expect(data.pendingSecurityApprovals?.count).toBe(2);
    expect(data.openDataSecurityIssues?.count).toBe(12);
    expect(data.openDataSecurityIssues?.items).toHaveLength(5);
    expect(data.unresolvedExceptions?.count).toBe(230);
    expect(data.unresolvedExceptions?.items[0]).toBeInstanceOf(
      TelemetryException,
    );
    expect(data.newAiInsights?.count).toBe(3);
    expect(data.openDataObservabilityIssues?.count).toBe(5);
    expect(data.openDataObservabilityIssues?.items).toHaveLength(5);
  });
});

describe("no signal holds Home back (#12726)", () => {
  test("Data Observability's issues: Home shows without them, and they land when they are read", async () => {
    const dataObservability: { held: Promise<void>; release: () => void } =
      gate();
    dataObservabilityHeldUntil = dataObservability.held;

    const rendered: ReturnType<typeof mountHome> = mountHome(EVERY_PRODUCT);
    const data: HomeOverviewData = await shown(rendered);

    // On screen: the parts, the totals and every other signal.
    expect(data.activeIncidents).toBeDefined();
    expect(data.unresolvedExceptions?.count).toBe(230);
    expect(data.openDataObservabilityIssues).toBeUndefined();
    // The headline waits for it: nothing of it is on screen yet.
    expect(rendered.result.current.isAwaitingSignals).toBe(true);

    dataObservability.release();

    await waitFor(() => {
      expect(
        rendered.result.current.data?.openDataObservabilityIssues?.count,
      ).toBe(5);
    });
    await waitFor(() => {
      expect(rendered.result.current.isAwaitingSignals).toBe(false);
    });
    expect(requests).toHaveLength(1);
  });

  test("a signal the server is still reading when the rest is read comes back late: Home shows the rest, and reads it again on its own", async () => {
    // The first read of the exceptions sticks; the one after waits to be let go.
    const stuck: { held: Promise<void>; release: () => void } = gate();
    const again: { held: Promise<void>; release: () => void } = gate();
    rules["TelemetryException"] = { heldFinds: [stuck.held, again.held] };

    const rendered: ReturnType<typeof mountHome> = mountHome([
      ProductKey.Exceptions,
      ProductKey.AIInsights,
    ]);

    const data: HomeOverviewData = await shown(rendered);

    // Shown without it: the AI insights read in time, the exceptions late.
    expect(data.newAiInsights?.count).toBe(3);
    expect(data.unresolvedExceptions).toBeUndefined();
    // Nothing of it on screen yet: the headline waits for it.
    expect(rendered.result.current.isAwaitingSignals).toBe(true);

    // Read again, alone: a request naming that signal and nothing else.
    await waitFor(() => {
      expect(requests).toHaveLength(2);
    });
    expect(requests[1]).toEqual({
      parts: [],
      totals: [],
      signals: [HomeOverviewSignal.UnresolvedExceptions],
      tenantId: PROJECT_ID,
      at: expect.any(Number),
    });

    again.release();

    await waitFor(() => {
      expect(rendered.result.current.data?.unresolvedExceptions?.count).toBe(
        230,
      );
    });
    await settled(rendered);
    expect(requests).toHaveLength(2);
    stuck.release();
  });

  test("a signal the reader may not read is none, and Home shows the rest", async () => {
    rules["SecurityCase"] = {
      failWith: new NotAuthorizedException(
        "You do not have permission to read security cases.",
      ),
    };

    const rendered: ReturnType<typeof mountHome> = mountHome([
      ProductKey.SecurityEvents,
      ProductKey.Exceptions,
    ]);
    const data: HomeOverviewData = await shown(rendered);

    expect(rendered.result.current.error).toBe("");
    expect(data.openSecurityCases).toEqual({ items: [], count: 0 });
    expect(data.pendingSecurityApprovals?.count).toBe(2);
    expect(data.unresolvedExceptions?.count).toBe(230);
  });

  test("Data Observability's issues failing are none, and Home shows the rest", async () => {
    dataObservabilityFails = true;

    const rendered: ReturnType<typeof mountHome> = mountHome([
      ProductKey.DataObservability,
      ProductKey.AIInsights,
    ]);

    await shown(rendered);
    await settled(rendered);

    expect(rendered.result.current.error).toBe("");
    expect(rendered.result.current.data?.newAiInsights?.count).toBe(3);
    expect(rendered.result.current.data?.openDataObservabilityIssues).toEqual({
      items: [],
      count: 0,
    });
  });

  test(`the headline waits for a signal with nothing on screen at most ${HOME_SIGNALS_HEADLINE_WAIT_MS} ms, then says what it knows`, async () => {
    // Data Observability's issues never come.
    dataObservabilityHeldUntil = new Promise<void>(() => {});

    const rendered: ReturnType<typeof mountHome> = mountHome([
      ProductKey.DataObservability,
    ]);
    await shown(rendered);

    expect(rendered.result.current.isAwaitingSignals).toBe(true);

    const startedAt: number = Date.now();

    await waitFor(
      () => {
        expect(rendered.result.current.isAwaitingSignals).toBe(false);
      },
      { timeout: HOME_SIGNALS_HEADLINE_WAIT_MS + 2000 },
    );

    expect(Date.now() - startedAt).toBeGreaterThan(
      HOME_SIGNALS_HEADLINE_WAIT_MS - 1000,
    );
    expect(rendered.result.current.data?.openDataObservabilityIssues).toBe(
      undefined,
    );
  }, 15000);

  test("Refresh keeps what was on screen for Data Observability until its new answer lands, and the headline does not wait for it", async () => {
    const rendered: ReturnType<typeof mountHome> = mountHome([
      ProductKey.DataObservability,
    ]);

    await shown(rendered);
    await settled(rendered);
    expect(
      rendered.result.current.data?.openDataObservabilityIssues?.count,
    ).toBe(5);

    // The next answer says 9, once it is let go.
    const next: { held: Promise<void>; release: () => void } = gate();
    dataObservabilityCount = 9;
    dataObservabilityHeldUntil = next.held;

    rendered.result.current.refresh();

    await waitFor(() => {
      expect(requests).toHaveLength(2);
      expect(rendered.result.current.isRefreshing).toBe(false);
    });

    expect(
      rendered.result.current.data?.openDataObservabilityIssues?.count,
    ).toBe(5);
    expect(rendered.result.current.isAwaitingSignals).toBe(false);

    next.release();

    await waitFor(() => {
      expect(
        rendered.result.current.data?.openDataObservabilityIssues?.count,
      ).toBe(9);
    });
  });
});

describe("products found in use after Home's load (#12726)", () => {
  test("their signals are read without the parts, in one request, and Data Observability's issues on their own", async () => {
    const rendered: ReturnType<typeof mountHome> = mountHome([]);

    await shown(rendered);
    expect(requests).toHaveLength(1);

    // The project's products answered after Home did.
    rendered.rerender({
      products: [ProductKey.Exceptions, ProductKey.DataObservability],
    });

    await waitFor(() => {
      expect(rendered.result.current.data?.unresolvedExceptions?.count).toBe(
        230,
      );
      expect(
        rendered.result.current.data?.openDataObservabilityIssues?.count,
      ).toBe(5);
    });
    await settled(rendered);

    expect(requests).toHaveLength(2);
    expect(requests[1]).toEqual({
      parts: [],
      totals: [],
      signals: [HomeOverviewSignal.UnresolvedExceptions],
      tenantId: PROJECT_ID,
      at: expect.any(Number),
    });
    expect(dataObservabilityRequests).toBe(1);
    expect(ModelAPI.getList).not.toHaveBeenCalled();
  });
});

describe("the headline while a signal is still being read (#12726)", () => {
  const countsWith: (overrides: Partial<HomeCounts>) => HomeCounts = (
    overrides: Partial<HomeCounts>,
  ): HomeCounts => {
    return {
      ...getHomeCounts({
        activeIncidents: { items: [], count: 0 },
        activeAlerts: { items: [], count: 0 },
        notOperationalMonitors: { items: [], count: 0 },
        ongoingMaintenance: { items: [], count: 0 },
        slosNeedingAttention: { items: [], count: 0 },
        totalMonitors: 3,
        totalSlos: 0,
      }),
      ...overrides,
    };
  };

  const healthOf: (counts: HomeCounts, isAwaitingSignals: boolean) => string = (
    counts: HomeCounts,
    isAwaitingSignals: boolean,
  ): string => {
    const card: ReturnType<typeof render> = render(
      <ProjectHealthCard
        counts={counts}
        isLoading={false}
        isRefreshing={false}
        error=""
        loadedAt={new Date()}
        now={new Date()}
        onRefresh={(): void => {}}
        isAwaitingSignals={isAwaitingSignals}
      />,
    );
    const health: string =
      card.getByTestId("home-project-health").getAttribute("data-health") || "";
    card.unmount();
    return health;
  };

  test("with nothing found open it waits - never all systems operational a moment before Data Observability's issues land", () => {
    expect(healthOf(countsWith({}), true)).toBe("loading");
    expect(healthOf(countsWith({}), false)).toBe(ProjectHealthKind.Operational);
  });

  test("incidents or issues already found are said at once: a signal can only add work", () => {
    expect(healthOf(countsWith({ activeIncidents: 1 }), true)).toBe(
      ProjectHealthKind.Incidents,
    );
    expect(healthOf(countsWith({ activeAlerts: 2 }), true)).toBe(
      ProjectHealthKind.NeedsAttention,
    );
  });
});
