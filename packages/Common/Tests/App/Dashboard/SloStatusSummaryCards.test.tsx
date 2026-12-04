import "@testing-library/jest-dom";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import React from "react";
import { Mock } from "jest-mock";
import SloStatusSummaryCards, {
  hasAnySlo,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Slo/SloStatusSummaryCards";
import {
  getSloSummaryHadSlosKey,
  rememberProjectHasSlos,
  SLO_ENABLED_FACET_KEY,
  SLO_STATUS_FACET_KEY,
  SLO_STATUS_SUMMARY_TILES,
  SloEnabledFacetValue,
  SloStatusSummaryTile,
  SloStatusSummaryTileKey,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Slo/SloStatusSummaryTiles";
import ServiceLevelObjective from "../../../Models/DatabaseModels/ServiceLevelObjective";
import {
  CountByGroupResult,
  CountByGroupRow,
} from "../../../Types/Database/CountByGroup";
import ObjectID from "../../../Types/ObjectID";
import SloStatus from "../../../Types/ServiceLevelObjective/SloStatus";

/*
 * The strip above the SLO list. Its counting rules are pinned without a
 * renderer in App/Tests/Dashboard/SloStatusSummaryTiles.test.ts, and how its
 * one grouped count adds up to each tile's old count, and how often it reads,
 * in SloStatusSummaryGroupedCount; what is left here is behaviour only a
 * render shows: one grouped count scoped to the project, inert tiles until
 * the numbers land, the pressed state following the chips, hiding on
 * failure, and a slow old count never overwriting a fresh one.
 *
 * And no skeletons where there is nothing to count: while the counts load,
 * the strip holds its place with skeleton tiles only on a project this
 * browser last saw with an SLO. On a new project they flashed six grey boxes
 * over the empty list for the moment the counts took, then vanished.
 */

interface CountByGroupArgs {
  modelType: unknown;
  query: Record<string, unknown>;
  groupBy: Array<string>;
}

interface Deferred<T> {
  promise: Promise<T>;
  resolve: (value: T) => void;
}

const countByGroupMock: Mock<
  (args: CountByGroupArgs) => Promise<CountByGroupResult>
> = jest.fn<(args: CountByGroupArgs) => Promise<CountByGroupResult>>();

// The strip asks no count of its own: one would be a tile's old request.
const countMock: Mock<() => Promise<number>> = jest.fn<() => Promise<number>>();

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      countByGroup: (args: CountByGroupArgs): Promise<CountByGroupResult> => {
        return countByGroupMock(args);
      },
      count: (): Promise<number> => {
        return countMock();
      },
    },
  };
});

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (value: string): string => {
          return value;
        },
      };
    },
  };
});

const PROJECT_ID: ObjectID = new ObjectID(
  "0193c0de-5555-4aaa-8bbb-000000000005",
);

const OTHER_PROJECT_ID: ObjectID = new ObjectID(
  "0193c0de-5555-4aaa-8bbb-000000000006",
);

const COUNTS: Record<SloStatusSummaryTileKey, number> = {
  [SloStatusSummaryTileKey.Healthy]: 12,
  [SloStatusSummaryTileKey.AtRisk]: 3,
  [SloStatusSummaryTileKey.BudgetExhausted]: 1,
  [SloStatusSummaryTileKey.Waiting]: 5,
  [SloStatusSummaryTileKey.Misconfigured]: 2,
  [SloStatusSummaryTileKey.Paused]: 0,
  [SloStatusSummaryTileKey.Disabled]: 4,
};

function zeroCounts(): Record<SloStatusSummaryTileKey, number> {
  return {
    [SloStatusSummaryTileKey.Healthy]: 0,
    [SloStatusSummaryTileKey.AtRisk]: 0,
    [SloStatusSummaryTileKey.BudgetExhausted]: 0,
    [SloStatusSummaryTileKey.Waiting]: 0,
    [SloStatusSummaryTileKey.Misconfigured]: 0,
    [SloStatusSummaryTileKey.Paused]: 0,
    [SloStatusSummaryTileKey.Disabled]: 0,
  };
}

function everyTile(count: number): Record<SloStatusSummaryTileKey, number> {
  const counts: Record<SloStatusSummaryTileKey, number> = zeroCounts();

  for (const key of Object.values(SloStatusSummaryTileKey)) {
    counts[key] = count;
  }

  return counts;
}

function deferred<T>(): Deferred<T> {
  let resolvePromise: (value: T) => void = (): void => {};
  const promise: Promise<T> = new Promise<T>((resolve: (value: T) => void) => {
    resolvePromise = resolve;
  });

  return { promise: promise, resolve: resolvePromise };
}

/*
 * The grouped count the server answers for SLOs that many in each tile: a
 * turned-on group per status tile, and the Disabled tile's SLOs turned off,
 * in a status of their own (any status counts there).
 */
function groupsFor(
  table: Record<SloStatusSummaryTileKey, number>,
): CountByGroupResult {
  const groups: Array<CountByGroupRow> = [];

  for (const tile of SLO_STATUS_SUMMARY_TILES) {
    if (table[tile.key] <= 0) {
      continue;
    }

    groups.push({
      values: {
        isEnabled: tile.isEnabled,
        sloStatus: tile.sloStatus || SloStatus.BudgetExhausted,
      },
      count: table[tile.key],
    });
  }

  return { groups: groups, hasMore: false };
}

function answersWith(
  table: Record<SloStatusSummaryTileKey, number>,
): () => Promise<CountByGroupResult> {
  return (): Promise<CountByGroupResult> => {
    return Promise.resolve(groupsFor(table));
  };
}

interface RenderOptions {
  facetSelections?: Record<string, Array<string>> | undefined;
  onTileClick?: ((tile: SloStatusSummaryTile) => void) | undefined;
  refreshToken?: string | undefined;
  projectId?: ObjectID | undefined;
}

function renderStrip(options: RenderOptions = {}): ReturnType<typeof render> {
  return render(
    <SloStatusSummaryCards
      projectId={options.projectId || PROJECT_ID}
      facetSelections={options.facetSelections || {}}
      facetOperators={{}}
      onTileClick={options.onTileClick}
      refreshToken={options.refreshToken}
    />,
  );
}

async function waitForCounts(): Promise<void> {
  await screen.findByTestId(
    `slo-status-count-${SloStatusSummaryTileKey.Healthy}`,
  );
}

function tileButton(label: string, count: number): HTMLElement {
  return screen.getByRole("button", {
    name: new RegExp(`^${label}: ${count}\\.`),
  });
}

// Each grouped count answering only when the test says so.
function holdCounts(): Array<Deferred<CountByGroupResult>> {
  const held: Array<Deferred<CountByGroupResult>> = [];

  countByGroupMock.mockImplementation((): Promise<CountByGroupResult> => {
    const pending: Deferred<CountByGroupResult> =
      deferred<CountByGroupResult>();
    held.push(pending);
    return pending.promise;
  });

  return held;
}

// Answers what is held with that many SLOs in every tile.
async function answer(
  held: Array<Deferred<CountByGroupResult>>,
  count: number,
): Promise<void> {
  await act(async () => {
    for (const pending of held) {
      pending.resolve(groupsFor(everyTile(count)));
    }
    await Promise.all(
      held.map((pending: Deferred<CountByGroupResult>) => {
        return pending.promise;
      }),
    );
  });
}

// A skeleton tile: its title is drawn, its count is not yet.
function isShowingSkeletons(): boolean {
  return (
    screen.queryByTestId("slo-status-summary-cards") !== null &&
    screen.queryByTestId(
      `slo-status-count-${SloStatusSummaryTileKey.Healthy}`,
    ) === null
  );
}

beforeEach(() => {
  countByGroupMock.mockReset().mockImplementation(answersWith(COUNTS));
  countMock.mockReset().mockRejectedValue(new Error("no count is asked"));
  window.localStorage.clear();
  // The memory of every project the tests use starts empty.
  rememberProjectHasSlos(PROJECT_ID.toString(), false);
  rememberProjectHasSlos(OTHER_PROJECT_ID.toString(), false);
});

afterEach(() => {
  cleanup();
});

describe("SloStatusSummaryCards", () => {
  test("counts every tile in one grouped read, scoped to the project and to live SLOs", async () => {
    renderStrip({ onTileClick: jest.fn() });
    await waitForCounts();

    expect(countByGroupMock).toHaveBeenCalledTimes(1);
    expect(countMock).not.toHaveBeenCalled();

    const args: CountByGroupArgs = countByGroupMock.mock.calls[0]![0];

    expect(args.modelType).toBe(ServiceLevelObjective);
    expect(args.groupBy).toEqual(["isEnabled", "sloStatus"]);
    expect(args.query).toEqual({ isArchived: false, projectId: PROJECT_ID });
  });

  test("renders every tile's count, with non-zero counts coloured and zeros quiet", async () => {
    renderStrip();
    await waitForCounts();

    for (const tile of SLO_STATUS_SUMMARY_TILES) {
      expect(
        screen.getByTestId(`slo-status-count-${tile.key}`),
      ).toHaveTextContent(String(COUNTS[tile.key]));
      expect(screen.getByText(tile.caption)).toBeInTheDocument();
    }

    expect(
      screen.getByTestId(`slo-status-count-${SloStatusSummaryTileKey.Healthy}`),
    ).toHaveClass("text-emerald-600");
    expect(
      screen.getByTestId(
        `slo-status-count-${SloStatusSummaryTileKey.BudgetExhausted}`,
      ),
    ).toHaveClass("text-red-600");
    expect(
      screen.getByTestId(`slo-status-count-${SloStatusSummaryTileKey.Paused}`),
    ).toHaveClass("text-gray-500");
  });

  test("keeps the tiles inert until the counts land", async () => {
    // Skeleton tiles are drawn only for a project seen with an SLO before.
    rememberProjectHasSlos(PROJECT_ID.toString(), true);
    const pending: Deferred<CountByGroupResult> =
      deferred<CountByGroupResult>();
    countByGroupMock.mockReturnValue(pending.promise);
    const onTileClick: Mock<(tile: SloStatusSummaryTile) => void> =
      jest.fn<(tile: SloStatusSummaryTile) => void>();

    renderStrip({ onTileClick: onTileClick });

    expect(screen.getByText("Healthy")).toBeInTheDocument();
    expect(screen.queryAllByRole("button")).toHaveLength(0);

    fireEvent.click(screen.getByText("Healthy"));
    expect(onTileClick).not.toHaveBeenCalled();

    await act(async () => {
      pending.resolve(groupsFor(everyTile(5)));
      await pending.promise;
    });

    expect(screen.getAllByRole("button")).toHaveLength(
      SLO_STATUS_SUMMARY_TILES.length,
    );
  });

  test("hands the page the tile the user activated, by click or keyboard", async () => {
    const onTileClick: Mock<(tile: SloStatusSummaryTile) => void> =
      jest.fn<(tile: SloStatusSummaryTile) => void>();

    renderStrip({ onTileClick: onTileClick });
    await waitForCounts();

    fireEvent.click(tileButton("Budget Exhausted", 1));
    expect(onTileClick).toHaveBeenCalledTimes(1);
    expect(onTileClick.mock.calls[0]![0].key).toBe(
      SloStatusSummaryTileKey.BudgetExhausted,
    );

    fireEvent.keyDown(tileButton("Disabled", 4), { key: "Enter" });
    expect(onTileClick).toHaveBeenCalledTimes(2);
    expect(onTileClick.mock.calls[1]![0].key).toBe(
      SloStatusSummaryTileKey.Disabled,
    );
  });

  test("without a click handler the tiles are plain counts, not buttons", async () => {
    renderStrip();
    await waitForCounts();

    expect(screen.queryAllByRole("button")).toHaveLength(0);
  });

  test("a tile is pressed exactly while the chips show what it describes", async () => {
    renderStrip({
      onTileClick: jest.fn(),
      facetSelections: {
        [SLO_ENABLED_FACET_KEY]: [SloEnabledFacetValue.Enabled],
        [SLO_STATUS_FACET_KEY]: [SloStatus.AtRisk],
      },
    });
    await waitForCounts();

    expect(tileButton("At Risk", 3)).toHaveAttribute("aria-pressed", "true");
    expect(tileButton("At Risk", 3)).toHaveAccessibleName(
      /Filtering the SLO list below/,
    );
    expect(tileButton("Healthy", 12)).toHaveAttribute("aria-pressed", "false");
    expect(tileButton("Disabled", 4)).toHaveAttribute("aria-pressed", "false");
  });

  test("the Disabled tile is pressed when only the Enabled chip is set to disabled", async () => {
    renderStrip({
      onTileClick: jest.fn(),
      facetSelections: {
        [SLO_ENABLED_FACET_KEY]: [SloEnabledFacetValue.Disabled],
      },
    });
    await waitForCounts();

    expect(tileButton("Disabled", 4)).toHaveAttribute("aria-pressed", "true");
  });

  test("a failed count hides the strip rather than showing numbers nobody can trust", async () => {
    countByGroupMock.mockRejectedValue(new Error("count failed"));

    renderStrip();

    await waitFor(() => {
      expect(
        screen.queryByTestId("slo-status-summary-cards"),
      ).not.toBeInTheDocument();
    });
  });

  /*
   * A project without a live SLO has nothing to count. Six zeros - Budget
   * Exhausted, Misconfigured, Paused, each with what it means - sat above the
   * empty list's one next step before there was anything to be healthy or
   * not.
   */
  test("a project without a live SLO shows no strip: nothing to count yet", async () => {
    countByGroupMock.mockImplementation(answersWith(zeroCounts()));

    renderStrip({ onTileClick: jest.fn() });

    await waitFor(() => {
      expect(countByGroupMock).toHaveBeenCalledTimes(1);
    });
    await waitFor(() => {
      expect(
        screen.queryByTestId("slo-status-summary-cards"),
      ).not.toBeInTheDocument();
    });
    expect(screen.queryByText("Budget Exhausted")).toBeNull();
  });

  test("one SLO in any tile brings the whole strip, zeros and all", async () => {
    const counts: Record<SloStatusSummaryTileKey, number> = zeroCounts();
    counts[SloStatusSummaryTileKey.Paused] = 1;
    countByGroupMock.mockImplementation(answersWith(counts));

    renderStrip();
    await waitForCounts();

    expect(screen.getByTestId("slo-status-summary-cards")).toBeInTheDocument();
    expect(
      screen.getByTestId(`slo-status-count-${SloStatusSummaryTileKey.Paused}`),
    ).toHaveTextContent("1");
    expect(
      screen.getByTestId(`slo-status-count-${SloStatusSummaryTileKey.Healthy}`),
    ).toHaveTextContent("0");
  });

  test("an SLO turned on with no status yet is in no tile, as no tile's count counted it", async () => {
    countByGroupMock.mockResolvedValue({
      groups: [
        { values: { isEnabled: true, sloStatus: null }, count: 6 },
        { values: { isEnabled: true, sloStatus: SloStatus.Healthy }, count: 2 },
      ],
      hasMore: false,
    });

    renderStrip();
    await waitForCounts();

    expect(
      screen.getByTestId(`slo-status-count-${SloStatusSummaryTileKey.Healthy}`),
    ).toHaveTextContent("2");

    for (const tile of SLO_STATUS_SUMMARY_TILES) {
      if (tile.key !== SloStatusSummaryTileKey.Healthy) {
        expect(
          screen.getByTestId(`slo-status-count-${tile.key}`),
        ).toHaveTextContent("0");
      }
    }
  });

  test("a new project draws nothing while it counts: no skeletons flash over the empty list", async () => {
    const held: Array<Deferred<CountByGroupResult>> = holdCounts();

    renderStrip({ onTileClick: jest.fn() });

    expect(held).toHaveLength(1);
    expect(screen.queryByTestId("slo-status-summary-cards")).toBeNull();
    expect(screen.queryByText("Healthy")).toBeNull();
    expect(screen.queryByText("Budget Exhausted")).toBeNull();

    await answer(held, 0);

    expect(screen.queryByTestId("slo-status-summary-cards")).toBeNull();
    expect(screen.queryByText("Healthy")).toBeNull();
  });

  test("a project this browser saw with an SLO holds the strip's place with skeletons while it counts", async () => {
    rememberProjectHasSlos(PROJECT_ID.toString(), true);
    const held: Array<Deferred<CountByGroupResult>> = holdCounts();

    renderStrip({ onTileClick: jest.fn() });

    expect(isShowingSkeletons()).toBe(true);
    for (const tile of SLO_STATUS_SUMMARY_TILES) {
      expect(screen.getByText(tile.label)).toBeInTheDocument();
    }

    await answer(held, 2);

    expect(isShowingSkeletons()).toBe(false);
    expect(
      screen.getByTestId(`slo-status-count-${SloStatusSummaryTileKey.Healthy}`),
    ).toHaveTextContent("2");
  });

  test("a project with SLOs this browser has not seen yet shows its tiles once the counts land", async () => {
    const held: Array<Deferred<CountByGroupResult>> = holdCounts();

    renderStrip();

    expect(screen.queryByTestId("slo-status-summary-cards")).toBeNull();

    await answer(held, 3);

    expect(screen.getByTestId("slo-status-summary-cards")).toBeInTheDocument();
    expect(
      screen.getByTestId(`slo-status-count-${SloStatusSummaryTileKey.AtRisk}`),
    ).toHaveTextContent("3");
  });

  test("the strip remembers what it found, project by project", async () => {
    const key: string = getSloSummaryHadSlosKey(PROJECT_ID.toString());

    renderStrip();
    await waitForCounts();
    expect(window.localStorage.getItem(key)).toBe("1");
    cleanup();

    // Another project is not this one: nothing remembered for it.
    holdCounts();
    renderStrip({ projectId: OTHER_PROJECT_ID });
    expect(screen.queryByTestId("slo-status-summary-cards")).toBeNull();
    cleanup();

    // Every SLO archived since: the memory goes with them.
    countByGroupMock.mockImplementation(answersWith(zeroCounts()));
    renderStrip();
    expect(isShowingSkeletons()).toBe(true);
    await waitFor(() => {
      expect(screen.queryByTestId("slo-status-summary-cards")).toBeNull();
    });
    expect(window.localStorage.getItem(key)).toBeNull();
    cleanup();

    holdCounts();
    renderStrip();
    expect(screen.queryByTestId("slo-status-summary-cards")).toBeNull();
  });

  test("a failed count keeps what the strip remembered", async () => {
    rememberProjectHasSlos(PROJECT_ID.toString(), true);
    countByGroupMock.mockRejectedValue(new Error("count failed"));

    renderStrip();

    await waitFor(() => {
      expect(screen.queryByTestId("slo-status-summary-cards")).toBeNull();
    });
    expect(
      window.localStorage.getItem(
        getSloSummaryHadSlosKey(PROJECT_ID.toString()),
      ),
    ).toBe("1");
  });

  test("hasAnySlo adds the tiles up", () => {
    expect(hasAnySlo({})).toBe(false);
    expect(hasAnySlo(zeroCounts())).toBe(false);
    expect(hasAnySlo({ [SloStatusSummaryTileKey.Disabled]: 2 })).toBe(true);
  });

  test("a new refresh token recounts; a rebuilt project id with the same value does not", async () => {
    const view: ReturnType<typeof render> = renderStrip({
      refreshToken: "0",
    });
    await waitForCounts();
    expect(countByGroupMock).toHaveBeenCalledTimes(1);

    view.rerender(
      <SloStatusSummaryCards
        projectId={new ObjectID(PROJECT_ID.toString())}
        facetSelections={{}}
        facetOperators={{}}
        refreshToken="0"
      />,
    );
    expect(countByGroupMock).toHaveBeenCalledTimes(1);

    countByGroupMock.mockImplementation(
      answersWith({ ...COUNTS, [SloStatusSummaryTileKey.Healthy]: 11 }),
    );

    view.rerender(
      <SloStatusSummaryCards
        projectId={PROJECT_ID}
        facetSelections={{}}
        facetOperators={{}}
        refreshToken="1"
      />,
    );

    await waitFor(() => {
      expect(
        screen.getByTestId(
          `slo-status-count-${SloStatusSummaryTileKey.Healthy}`,
        ),
      ).toHaveTextContent("11");
    });
    expect(countByGroupMock).toHaveBeenCalledTimes(2);
    expect(countMock).not.toHaveBeenCalled();
  });

  test("a slow earlier count never overwrites a newer one", async () => {
    const slowFirstRound: Array<Deferred<CountByGroupResult>> = holdCounts();

    const view: ReturnType<typeof render> = renderStrip({
      refreshToken: "0",
    });

    expect(slowFirstRound).toHaveLength(1);

    countByGroupMock.mockImplementation(
      answersWith({ ...COUNTS, [SloStatusSummaryTileKey.Healthy]: 7 }),
    );

    view.rerender(
      <SloStatusSummaryCards
        projectId={PROJECT_ID}
        facetSelections={{}}
        facetOperators={{}}
        refreshToken="1"
      />,
    );

    await waitFor(() => {
      expect(
        screen.getByTestId(
          `slo-status-count-${SloStatusSummaryTileKey.Healthy}`,
        ),
      ).toHaveTextContent("7");
    });

    await answer(slowFirstRound, 99);

    expect(
      screen.getByTestId(`slo-status-count-${SloStatusSummaryTileKey.Healthy}`),
    ).toHaveTextContent("7");
  });
});
