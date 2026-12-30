import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { act, cleanup, renderHook, waitFor } from "@testing-library/react";
import getJestMockFunction, { MockFunction } from "../../MockType";
import {
  advance,
  resetTabVisibility,
  setTabVisibility,
  tickOnTheInterval,
} from "./SlowLoadHarness";

/*
 * useSloOverviewData — the SLO overview's single poll.
 *
 * It replaced three independent fetches of the same SLO row per minute, so
 * the tests count requests: one SLO read per load, a poll that does not run
 * in a hidden tab, and a background failure that keeps the last numbers
 * instead of blanking the page. The notice fingerprint that decides when the
 * banner re-reads is covered too.
 *
 * #12692: the poll runs through useVisibilityAwareInterval. Its own
 * setInterval skipped hidden ticks by hand, read on every return to the tab
 * however short the glance away, and started a read on every tick, one
 * still running or not.
 */

const getItemMock: MockFunction = getJestMockFunction();
const getListMock: MockFunction = getJestMockFunction();
const countMock: MockFunction = getJestMockFunction();

// Lazy wrappers: jest.mock is hoisted above the mocks' own declarations.
jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getItem: (...args: Array<unknown>): unknown => {
        return getItemMock(...args);
      },
      getList: (...args: Array<unknown>): unknown => {
        return getListMock(...args);
      },
      count: (...args: Array<unknown>): unknown => {
        return countMock(...args);
      },
    },
  };
});

import useSloOverviewData, {
  getSloNoticeFingerprint,
  SLO_OVERVIEW_REFRESH_INTERVAL_MS,
  SLO_OVERVIEW_SELECT,
  UseSloOverviewDataResult,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Slo/useSloOverviewData";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import ServiceLevelObjective from "../../../Models/DatabaseModels/ServiceLevelObjective";
import ServiceLevelObjectiveBurnRateRule from "../../../Models/DatabaseModels/ServiceLevelObjectiveBurnRateRule";
import ServiceLevelObjectiveErrorBudgetPolicyTier from "../../../Models/DatabaseModels/ServiceLevelObjectiveErrorBudgetPolicyTier";
import ServiceLevelObjectiveMonitorRule from "../../../Models/DatabaseModels/ServiceLevelObjectiveMonitorRule";
import ServiceLevelObjectiveOwnerTeam from "../../../Models/DatabaseModels/ServiceLevelObjectiveOwnerTeam";
import ServiceLevelObjectiveOwnerUser from "../../../Models/DatabaseModels/ServiceLevelObjectiveOwnerUser";
import Team from "../../../Models/DatabaseModels/Team";
import User from "../../../Models/DatabaseModels/User";
import ObjectID from "../../../Types/ObjectID";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import { announceModelSwitchSaved } from "../../../UI/Components/ModelSwitch/ModelSwitchEvents";
import SloMultiMonitorMode from "../../../Types/ServiceLevelObjective/SloMultiMonitorMode";
import SloStatus from "../../../Types/ServiceLevelObjective/SloStatus";
import SloWindowType from "../../../Types/ServiceLevelObjective/SloWindowType";

// A real UUID: ProjectUtil ignores a URL project id that is not one.
const PROJECT_ID: ObjectID = new ObjectID(
  "7d3f1a2b-4c5d-4e6f-8a9b-0c1d2e3f4a5b",
);
const SLO_ID: ObjectID = new ObjectID("5f8b7c1e2d3a4b5c6d7e8f90");

interface ModelRequest {
  modelType: unknown;
  id?: ObjectID;
  query?: Record<string, unknown>;
  select?: Record<string, unknown>;
}

// Partial<T> under exactOptionalPropertyTypes forbids the explicit undefined of an unset column.
type SloOverrides = {
  [K in keyof ServiceLevelObjective]?: ServiceLevelObjective[K] | undefined;
};

type BuildSloFunction = (overrides: SloOverrides) => ServiceLevelObjective;

const buildSlo: BuildSloFunction = (
  overrides: SloOverrides,
): ServiceLevelObjective => {
  const slo: ServiceLevelObjective = new ServiceLevelObjective();
  slo._id = SLO_ID.toString();
  slo.isEnabled = true;
  slo.isArchived = false;
  slo.sloStatus = SloStatus.Healthy;
  slo.targetPercentage = 99.9;
  slo.windowType = SloWindowType.Rolling;
  slo.windowDays = 30;
  slo.multiMonitorMode = SloMultiMonitorMode.AnyDown;
  slo.errorBudgetTotalSeconds = 2592;
  slo.currentSliPercentage = 99.95;
  slo.lastEvaluatedAt = new Date("2026-09-15T11:58:00.000Z");
  slo.monitors = [];
  Object.assign(slo, overrides);
  return slo;
};

const burnRule: ServiceLevelObjectiveBurnRateRule =
  new ServiceLevelObjectiveBurnRateRule();
burnRule._id = "5f8b7c1e2d3a4b5c6d7e6001";
burnRule.name = "Fast burn";
burnRule.isEnabled = true;
burnRule.burnRateThreshold = 14.4;

const policyTier: ServiceLevelObjectiveErrorBudgetPolicyTier =
  new ServiceLevelObjectiveErrorBudgetPolicyTier();
policyTier._id = "5f8b7c1e2d3a4b5c6d7e8001";
policyTier.name = "Reliability first";
policyTier.thresholdPercentage = 25;
policyTier.whatWeDo = "Only reliability work ships.";
policyTier.isEnabled = true;

const ownerUser: ServiceLevelObjectiveOwnerUser =
  new ServiceLevelObjectiveOwnerUser();
ownerUser.user = new User();
ownerUser.user._id = "5f8b7c1e2d3a4b5c6d7e7001";

const ownerTeam: ServiceLevelObjectiveOwnerTeam =
  new ServiceLevelObjectiveOwnerTeam();
ownerTeam.team = new Team();
ownerTeam.team._id = "5f8b7c1e2d3a4b5c6d7e7002";
ownerTeam.team.name = "Payments";

type ListResultOfFunction = (data: Array<unknown>) => {
  data: Array<unknown>;
  count: number;
  skip: number;
  limit: number;
};

const listResultOf: ListResultOfFunction = (
  data: Array<unknown>,
): { data: Array<unknown>; count: number; skip: number; limit: number } => {
  return { data: data, count: data.length, skip: 0, limit: data.length };
};

type StubApiFunction = (options: {
  slo?: ServiceLevelObjective | null;
  rulesError?: Error | undefined;
  tiersError?: Error | undefined;
  countError?: Error | undefined;
  ownersError?: Error | undefined;
}) => void;

const stubApi: StubApiFunction = (options: {
  slo?: ServiceLevelObjective | null;
  rulesError?: Error | undefined;
  tiersError?: Error | undefined;
  countError?: Error | undefined;
  ownersError?: Error | undefined;
}): void => {
  getItemMock.mockResolvedValue(
    options.slo === undefined ? buildSlo({}) : options.slo,
  );

  getListMock.mockImplementation((...args: Array<unknown>): unknown => {
    const request: ModelRequest = args[0] as ModelRequest;

    if (request.modelType === ServiceLevelObjectiveBurnRateRule) {
      return options.rulesError
        ? Promise.reject(options.rulesError)
        : Promise.resolve(listResultOf([burnRule]));
    }

    if (request.modelType === ServiceLevelObjectiveErrorBudgetPolicyTier) {
      return options.tiersError
        ? Promise.reject(options.tiersError)
        : Promise.resolve(listResultOf([policyTier]));
    }

    if (options.ownersError) {
      return Promise.reject(options.ownersError);
    }

    if (request.modelType === ServiceLevelObjectiveOwnerUser) {
      return Promise.resolve(listResultOf([ownerUser]));
    }

    return Promise.resolve(listResultOf([ownerTeam]));
  });

  countMock.mockImplementation((...args: Array<unknown>): unknown => {
    if (options.countError) {
      return Promise.reject(options.countError);
    }

    const request: ModelRequest = args[0] as ModelRequest;
    return Promise.resolve(request.query && request.query["isEnabled"] ? 1 : 2);
  });
};

const MINUTE_MS: number = 60 * 1000;

type RenderDataHookFunction = () => {
  result: { current: UseSloOverviewDataResult };
  unmount: () => void;
};

const renderDataHook: RenderDataHookFunction = (): {
  result: { current: UseSloOverviewDataResult };
  unmount: () => void;
} => {
  return renderHook((): UseSloOverviewDataResult => {
    return useSloOverviewData({ sloId: SLO_ID });
  });
};

/*
 * One tick of the poll: a minute on the fake clock. The jitter is pinned
 * (tickOnTheInterval), so the minute is exact.
 */
type TickFunction = () => Promise<void>;

const tick: TickFunction = async (): Promise<void> => {
  await advance(SLO_OVERVIEW_REFRESH_INTERVAL_MS);
};

beforeEach(() => {
  window.history.pushState(
    {},
    "",
    `/dashboard/${PROJECT_ID.toString()}/slos/${SLO_ID.toString()}`,
  );
  getItemMock.mockReset();
  getListMock.mockReset();
  countMock.mockReset();
  jest.useFakeTimers();
  tickOnTheInterval();
});

afterEach(() => {
  cleanup();
  jest.useRealTimers();
  jest.restoreAllMocks();
  resetTabVisibility();
});

describe("useSloOverviewData", () => {
  test("loads the SLO row once, with every column the overview reads, plus rules, counts and owners", async () => {
    stubApi({});

    const { result } = renderDataHook();

    await waitFor(() => {
      expect(result.current.hasLoaded).toBe(true);
    });

    expect(getItemMock).toHaveBeenCalledTimes(1);

    const itemRequest: ModelRequest = getItemMock.mock.calls[0]![0];
    expect(itemRequest.modelType).toBe(ServiceLevelObjective);
    expect(itemRequest.id).toBe(SLO_ID);
    expect(itemRequest.select).toBe(SLO_OVERVIEW_SELECT);

    const rulesRequest: ModelRequest = getListMock.mock.calls
      .map((args: Array<unknown>) => {
        return args[0] as ModelRequest;
      })
      .find((request: ModelRequest) => {
        return request.modelType === ServiceLevelObjectiveBurnRateRule;
      })!;
    expect(rulesRequest.query!["serviceLevelObjectiveId"]).toBe(SLO_ID);
    expect(rulesRequest.select).toEqual(
      expect.objectContaining({
        onCallDutyPolicies: { _id: true, name: true },
        incidentOnCallDutyPolicies: { _id: true, name: true },
      }),
    );

    const countQueries: Array<Record<string, unknown>> =
      countMock.mock.calls.map((args: Array<unknown>) => {
        const request: ModelRequest = args[0] as ModelRequest;
        expect(request.modelType).toBe(ServiceLevelObjectiveMonitorRule);
        return request.query!;
      });
    expect(countQueries).toHaveLength(2);
    expect(
      countQueries.filter((query: Record<string, unknown>) => {
        return query["isEnabled"] === true;
      }),
    ).toHaveLength(1);

    expect(result.current.slo!.sloStatus).toBe(SloStatus.Healthy);
    expect(result.current.burnRateRules).toEqual([burnRule]);
    expect(result.current.burnRateRulesError).toBe("");
    expect(result.current.monitorRuleCount).toBe(2);
    expect(result.current.enabledMonitorRuleCount).toBe(1);
    expect(result.current.refreshCount).toBe(1);
    expect(result.current.error).toBe("");

    await waitFor(() => {
      expect(result.current.isLoadingOwners).toBe(false);
    });
    expect(result.current.owners).toEqual([
      { kind: "user", user: ownerUser.user },
      { kind: "team", team: ownerTeam.team },
    ]);
  });

  test("the select covers what the cards read, and never the deprecated monitorLabels", () => {
    expect(Object.keys(SLO_OVERVIEW_SELECT)).toEqual(
      expect.arrayContaining([
        "description",
        "labels",
        "isEnabled",
        "isArchived",
        "sliType",
        "multiMonitorMode",
        "targetPercentage",
        "windowType",
        "windowDays",
        "timezone",
        "atRiskThresholdPercentage",
        "currentSliPercentage",
        "errorBudgetRemainingPercentage",
        "errorBudgetRemainingSeconds",
        "errorBudgetTotalSeconds",
        "currentBurnRate",
        "sloStatus",
        "lastEvaluatedAt",
        "monitors",
        "downtimeMonitorStatuses",
        "serviceHours",
        "serviceHoursTimezone",
        "serviceHoursHolidayCalendarId",
      ]),
    );
    expect(SLO_OVERVIEW_SELECT).not.toHaveProperty("monitorLabels");
  });

  test("polls once a minute, bumping the refresh count every time", async () => {
    stubApi({});

    const { result } = renderDataHook();

    await waitFor(() => {
      expect(result.current.refreshCount).toBe(1);
    });

    getItemMock.mockResolvedValue(buildSlo({ sloStatus: SloStatus.AtRisk }));
    await tick();

    await waitFor(() => {
      expect(result.current.refreshCount).toBe(2);
    });
    expect(getItemMock).toHaveBeenCalledTimes(2);
    expect(result.current.slo!.sloStatus).toBe(SloStatus.AtRisk);
    // Owners are not part of the poll.
    expect(
      getListMock.mock.calls.filter((args: Array<unknown>) => {
        return (
          (args[0] as ModelRequest).modelType === ServiceLevelObjectiveOwnerUser
        );
      }),
    ).toHaveLength(1);
  });

  test("hidden for an hour it reads nothing; shown again, once at once, and again a minute later", async () => {
    stubApi({});

    const { result } = renderDataHook();

    await waitFor(() => {
      expect(result.current.refreshCount).toBe(1);
    });

    await setTabVisibility("hidden");
    await advance(60 * MINUTE_MS);
    expect(getItemMock).toHaveBeenCalledTimes(1);

    getItemMock.mockResolvedValue(buildSlo({ sloStatus: SloStatus.AtRisk }));
    await setTabVisibility("visible");
    expect(getItemMock).toHaveBeenCalledTimes(2);
    expect(result.current.refreshCount).toBe(2);
    expect(result.current.slo!.sloStatus).toBe(SloStatus.AtRisk);

    await advance(MINUTE_MS - 1_000);
    expect(getItemMock).toHaveBeenCalledTimes(2);
    await advance(1_000);
    expect(getItemMock).toHaveBeenCalledTimes(3);
  });

  test("shown again within the minute it reads nothing extra: the poll keeps its minute", async () => {
    stubApi({});

    const { result } = renderDataHook();

    await waitFor(() => {
      expect(result.current.refreshCount).toBe(1);
    });

    // Away for twenty seconds, twenty seconds into the minute.
    await advance(20 * 1000);
    await setTabVisibility("hidden");
    await advance(20 * 1000);
    await setTabVisibility("visible");
    expect(getItemMock).toHaveBeenCalledTimes(1);

    // The minute's read still comes when the minute is up.
    await advance(20 * 1000 - 1_000);
    expect(getItemMock).toHaveBeenCalledTimes(1);
    await advance(1_000);
    expect(getItemMock).toHaveBeenCalledTimes(2);
  });

  test("a read that outlasts the minute is left to land: no read starts on top of it", async () => {
    stubApi({});

    const { result } = renderDataHook();

    await waitFor(() => {
      expect(result.current.refreshCount).toBe(1);
    });

    let release: () => void = (): void => {};

    getItemMock.mockReturnValueOnce(
      new Promise<ServiceLevelObjective>(
        (resolve: (slo: ServiceLevelObjective) => void) => {
          release = (): void => {
            resolve(buildSlo({ sloStatus: SloStatus.AtRisk }));
          };
        },
      ),
    );

    await tick();
    expect(getItemMock).toHaveBeenCalledTimes(2);
    expect(result.current.isRefreshing).toBe(true);

    // Three minutes go by while it runs: not a read among them.
    await advance(3 * MINUTE_MS);
    expect(getItemMock).toHaveBeenCalledTimes(2);

    await act(async () => {
      release();
    });
    await advance(0);
    expect(result.current.slo!.sloStatus).toBe(SloStatus.AtRisk);
    expect(result.current.isRefreshing).toBe(false);

    // The next minute reads once more, not the three it skipped.
    await tick();
    expect(getItemMock).toHaveBeenCalledTimes(3);
  });

  test("a failed background refresh keeps the last numbers and reports itself", async () => {
    stubApi({});

    const { result } = renderDataHook();

    await waitFor(() => {
      expect(result.current.refreshCount).toBe(1);
    });

    getItemMock.mockRejectedValue(new Error("Network error."));
    await tick();

    await waitFor(() => {
      expect(result.current.refreshError).toBe("Network error.");
    });

    expect(result.current.slo!.sloStatus).toBe(SloStatus.Healthy);
    expect(result.current.error).toBe("");
    expect(result.current.hasLoaded).toBe(true);
    expect(result.current.isRefreshing).toBe(false);

    // The next good refresh clears it.
    getItemMock.mockResolvedValue(buildSlo({}));
    act(() => {
      result.current.refresh();
    });

    await waitFor(() => {
      expect(result.current.refreshError).toBe("");
    });
  });

  test("a failed first load is an error, with nothing to show", async () => {
    stubApi({});
    getItemMock.mockRejectedValue(new Error("Forbidden."));

    const { result } = renderDataHook();

    await waitFor(() => {
      expect(result.current.hasLoaded).toBe(true);
    });

    expect(result.current.error).toBe("Forbidden.");
    expect(result.current.slo).toBeNull();
    expect(result.current.refreshError).toBe("");
  });

  test("a deleted SLO says so", async () => {
    stubApi({ slo: null });

    const { result } = renderDataHook();

    await waitFor(() => {
      expect(result.current.error).toBe(
        "This SLO could not be found. It may have been deleted.",
      );
    });
  });

  test("a rules failure blanks only the rules; a count failure is unknown, never zero", async () => {
    stubApi({
      rulesError: new Error("Rules are unavailable."),
      countError: new Error("Counts are unavailable."),
    });

    const { result } = renderDataHook();

    await waitFor(() => {
      expect(result.current.hasLoaded).toBe(true);
    });

    expect(result.current.slo).not.toBeNull();
    expect(result.current.error).toBe("");
    expect(result.current.burnRateRules).toEqual([]);
    expect(result.current.burnRateRulesError).toBe("Rules are unavailable.");
    expect(result.current.monitorRuleCount).toBeNull();
    expect(result.current.enabledMonitorRuleCount).toBeNull();
  });

  test("loads the error budget policy's tiers with the rules, highest threshold first, on every poll", async () => {
    stubApi({});

    const { result } = renderDataHook();

    await waitFor(() => {
      expect(result.current.refreshCount).toBe(1);
    });

    const tierRequests: Array<
      ModelRequest & { sort?: Record<string, unknown> }
    > = getListMock.mock.calls
      .map((args: Array<unknown>) => {
        return args[0] as ModelRequest & { sort?: Record<string, unknown> };
      })
      .filter((request: ModelRequest) => {
        return request.modelType === ServiceLevelObjectiveErrorBudgetPolicyTier;
      });

    expect(tierRequests).toHaveLength(1);
    expect(tierRequests[0]!.query!["serviceLevelObjectiveId"]).toBe(SLO_ID);
    // Disabled tiers too: the page decides what each card shows.
    expect(tierRequests[0]!.query).not.toHaveProperty("isEnabled");
    expect(tierRequests[0]!.select).toEqual(
      expect.objectContaining({
        name: true,
        thresholdPercentage: true,
        whatWeDo: true,
        isEnabled: true,
      }),
    );
    expect(tierRequests[0]!.sort).toEqual({
      thresholdPercentage: SortOrder.Descending,
    });
    expect(result.current.policyTiers).toEqual([policyTier]);
    expect(result.current.policyTiersError).toBe("");

    // The SLO row carries the tier it is in, and the deploy gate's answer.
    expect(Object.keys(SLO_OVERVIEW_SELECT)).toEqual(
      expect.arrayContaining([
        "currentErrorBudgetPolicyTierId",
        "currentErrorBudgetPolicyTierName",
        "currentErrorBudgetPolicyTierEnteredAt",
        "deploymentsAllowed",
        "deploymentsFrozenAt",
      ]),
    );

    await tick();

    await waitFor(() => {
      expect(result.current.refreshCount).toBe(2);
    });

    expect(
      getListMock.mock.calls.filter((args: Array<unknown>) => {
        return (
          (args[0] as ModelRequest).modelType ===
          ServiceLevelObjectiveErrorBudgetPolicyTier
        );
      }),
    ).toHaveLength(2);
  });

  test("a tiers failure blanks only the tiers", async () => {
    stubApi({ tiersError: new Error("Tiers are unavailable.") });

    const { result } = renderDataHook();

    await waitFor(() => {
      expect(result.current.hasLoaded).toBe(true);
    });

    expect(result.current.slo).not.toBeNull();
    expect(result.current.error).toBe("");
    expect(result.current.burnRateRules).toEqual([burnRule]);
    expect(result.current.policyTiers).toEqual([]);
    expect(result.current.policyTiersError).toBe("Tiers are unavailable.");
  });

  test("an owners failure leaves owners unknown rather than empty", async () => {
    stubApi({ ownersError: new Error("Owners are unavailable.") });

    const { result } = renderDataHook();

    await waitFor(() => {
      expect(result.current.isLoadingOwners).toBe(false);
    });

    expect(result.current.owners).toBeUndefined();
  });

  test("a slow response that lands after a newer refresh is ignored", async () => {
    stubApi({});

    let resolveFirst: (slo: ServiceLevelObjective) => void = () => {};

    getItemMock.mockReturnValueOnce(
      new Promise<ServiceLevelObjective>(
        (resolve: (slo: ServiceLevelObjective) => void) => {
          resolveFirst = resolve;
        },
      ),
    );
    getItemMock.mockResolvedValueOnce(
      buildSlo({ sloStatus: SloStatus.BudgetExhausted }),
    );

    const { result } = renderDataHook();

    act(() => {
      result.current.refresh();
    });

    await waitFor(() => {
      expect(result.current.slo?.sloStatus).toBe(SloStatus.BudgetExhausted);
    });

    await act(async () => {
      resolveFirst(buildSlo({ sloStatus: SloStatus.Healthy }));
    });

    expect(result.current.slo!.sloStatus).toBe(SloStatus.BudgetExhausted);
  });

  test("unmounting stops the poll", async () => {
    stubApi({});

    const { result, unmount } = renderDataHook();

    await waitFor(() => {
      expect(result.current.hasLoaded).toBe(true);
    });

    unmount();

    await advance(10 * MINUTE_MS);
    await setTabVisibility("hidden");
    await setTabVisibility("visible");

    expect(getItemMock).toHaveBeenCalledTimes(1);
  });
});

describe("getSloNoticeFingerprint", () => {
  const monitor: Monitor = new Monitor();
  monitor._id = "5f8b7c1e2d3a4b5c6d7e1001";

  const base: string = getSloNoticeFingerprint(buildSlo({}));

  test("ignores the numbers that change on every evaluation", () => {
    expect(
      getSloNoticeFingerprint(
        buildSlo({
          currentSliPercentage: 98,
          errorBudgetRemainingPercentage: 12,
          currentBurnRate: 9,
          lastEvaluatedAt: new Date("2026-09-15T12:03:00.000Z"),
        }),
      ),
    ).toBe(base);
  });

  test.each([
    ["the status", { sloStatus: SloStatus.Misconfigured }],
    ["enabled", { isEnabled: false }],
    ["archived", { isArchived: true }],
    ["the target", { targetPercentage: 100 }],
    ["the first evaluation", { lastEvaluatedAt: undefined }],
    ["the monitor count", { monitors: [monitor] }],
    ["the window type", { windowType: SloWindowType.CalendarMonth }],
    ["the window filling", { errorBudgetTotalSeconds: 600 }],
  ])("changes with %s", (_label: string, overrides: SloOverrides) => {
    expect(getSloNoticeFingerprint(buildSlo(overrides))).not.toBe(base);
  });
});

/*
 * The banner's "Turn evaluation on" (and the Evaluation switch, wherever it
 * is) announce the save; the overview reads the SLO again at once, so its
 * hero stops saying "Disabled" without waiting for the next poll.
 */
describe("useSloOverviewData hears evaluation switched on or off", () => {
  test("reads the SLO again at once, in the background", async () => {
    stubApi({ slo: buildSlo({ isEnabled: false }) });

    const { result } = renderDataHook();

    await waitFor(() => {
      expect(result.current.hasLoaded).toBe(true);
    });
    expect(getItemMock).toHaveBeenCalledTimes(1);
    expect(result.current.slo!.isEnabled).toBe(false);

    getItemMock.mockResolvedValue(buildSlo({ isEnabled: true }));

    act(() => {
      announceModelSwitchSaved({
        modelType: ServiceLevelObjective,
        modelId: SLO_ID,
        column: "isEnabled",
        value: true,
      });
    });

    await waitFor(() => {
      expect(result.current.slo!.isEnabled).toBe(true);
    });
    expect(getItemMock).toHaveBeenCalledTimes(2);
    // Not a fresh load: the page keeps its numbers while it reads.
    expect(result.current.hasLoaded).toBe(true);

    // Nor a new poll: the minute's read comes once, when the minute is up.
    await tick();
    expect(getItemMock).toHaveBeenCalledTimes(3);
  });

  test("another SLO's, another column's or another table's save reads nothing", async () => {
    stubApi({});

    const { result } = renderDataHook();

    await waitFor(() => {
      expect(result.current.hasLoaded).toBe(true);
    });

    act(() => {
      announceModelSwitchSaved({
        modelType: ServiceLevelObjective,
        modelId: new ObjectID("5f8b7c1e2d3a4b5c6d7e8f91"),
        column: "isEnabled",
        value: false,
      });
      announceModelSwitchSaved({
        modelType: ServiceLevelObjective,
        modelId: SLO_ID,
        column: "isArchived",
        value: true,
      });
      announceModelSwitchSaved({
        modelType: Monitor,
        modelId: SLO_ID,
        column: "isEnabled",
        value: false,
      });
    });

    await act(async () => {
      await Promise.resolve();
    });

    expect(getItemMock).toHaveBeenCalledTimes(1);
  });

  test("after the page is gone it no longer reads", async () => {
    stubApi({});

    const { result, unmount } = renderDataHook();

    await waitFor(() => {
      expect(result.current.hasLoaded).toBe(true);
    });

    unmount();

    act(() => {
      announceModelSwitchSaved({
        modelType: ServiceLevelObjective,
        modelId: SLO_ID,
        column: "isEnabled",
        value: false,
      });
    });

    expect(getItemMock).toHaveBeenCalledTimes(1);
  });
});
