/** @timezone UTC */

import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock } from "jest-mock";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/react";
import * as React from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";

const getListMock: MockFunction = getJestMockFunction();
const analyticsGetListMock: MockFunction = getJestMockFunction();
const analyticsCountMock: MockFunction = getJestMockFunction();
const postMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: (...args: Array<unknown>) => {
        return getListMock(...args);
      },
      getCommonHeaders: () => {
        return {};
      },
    },
  };
});

jest.mock("../../../UI/Utils/AnalyticsModelAPI/AnalyticsModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: (...args: Array<unknown>) => {
        return analyticsGetListMock(...args);
      },
      count: (...args: Array<unknown>) => {
        return analyticsCountMock(...args);
      },
    },
  };
});

jest.mock("../../../UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      post: (...args: Array<unknown>) => {
        return postMock(...args);
      },
      getFriendlyMessage: (error: unknown) => {
        return error instanceof Error ? error.message : "Something went wrong";
      },
    },
  };
});

jest.mock("../../../UI/Utils/Telemetry/UseTelemetryEntityNames", () => {
  return {
    __esModule: true,
    default: () => {
      return {};
    },
    useTelemetryEntityLookup: () => {
      return { names: {}, notFound: new Set<string>() };
    },
  };
});

jest.mock("recharts", () => {
  return {
    __esModule: true,
    ResponsiveContainer: () => {
      return null;
    },
    BarChart: () => {
      return null;
    },
    Bar: () => {
      return null;
    },
    XAxis: () => {
      return null;
    },
    YAxis: () => {
      return null;
    },
    Tooltip: () => {
      return null;
    },
    ReferenceArea: () => {
      return null;
    },
  };
});

import TracesViewer from "../../../../App/FeatureSet/Dashboard/src/Components/Traces/TracesViewer";
import TraceListHeader, {
  TRACES_LIST_HEADER_TEST_ID,
  TRACES_SORT_DURATION_TEST_ID,
  TRACES_SORT_TIME_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Traces/TraceListHeader";
import Span, {
  SpanKind,
  SpanStatus,
} from "../../../Models/AnalyticsModels/Span";
import TraceSavedView from "../../../Models/DatabaseModels/TraceSavedView";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import { TraceSortField } from "../../../Types/Telemetry/TraceSort";
import ObjectID from "../../../Types/ObjectID";
import ProjectUtil from "../../../UI/Utils/Project";
import i18next, { i18n } from "i18next";
import { I18nextProvider } from "react-i18next";

const NOW: Date = new Date("2026-12-07T06:14:00.000Z");
const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);

interface SpanListArgs {
  modelType: unknown;
  query: Record<string, unknown>;
  skip: number;
  limit: number;
  sort: Record<string, SortOrder>;
}

function makeSpan(options: {
  id: string;
  name: string;
  durationMs: number;
  startIso: string;
}): Span {
  const span: Span = new Span();
  span.spanId = options.id;
  span.traceId = `trace-${options.id}`;
  span.name = options.name;
  span.durationUnixNano = options.durationMs * 1_000_000;
  span.startTime = new Date(options.startIso);
  span.statusCode = SpanStatus.Ok;
  span.kind = SpanKind.Server;
  return span;
}

function spanReads(): Array<SpanListArgs> {
  return analyticsGetListMock.mock.calls
    .map((call: Array<unknown>): SpanListArgs => {
      return call[0] as SpanListArgs;
    })
    .filter((args: SpanListArgs): boolean => {
      return args.modelType === Span;
    });
}

function lastSpanRead(): SpanListArgs {
  const reads: Array<SpanListArgs> = spanReads();
  expect(reads.length).toBeGreaterThan(0);
  return reads[reads.length - 1]!;
}

function postsTo(path: string): number {
  return postMock.mock.calls.filter((call: Array<unknown>): boolean => {
    return String((call[0] as { url: unknown }).url).endsWith(path);
  }).length;
}

async function settle(): Promise<void> {
  for (let round: number = 0; round < 8; round++) {
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
      await Promise.resolve();
    });
  }
}

beforeEach(() => {
  jest.useFakeTimers();
  jest.setSystemTime(NOW);
  window.history.replaceState({}, "", "/dashboard/project/traces");

  jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);

  getListMock.mockReset();
  analyticsGetListMock.mockReset();
  analyticsCountMock.mockReset();
  postMock.mockReset();

  getListMock.mockImplementation(async () => {
    return { data: [], count: 0 };
  });

  analyticsGetListMock.mockImplementation(async (args: unknown) => {
    const skip: number = Number((args as SpanListArgs).skip || 0);
    const spans: Array<Span> = [
      makeSpan({
        id: "span-1",
        name: "GET /checkout",
        durationMs: 5460,
        startIso: "2026-12-07T06:13:08.000Z",
      }),
      makeSpan({
        id: "span-2",
        name: "POST /payments",
        durationMs: 210,
        startIso: "2026-12-07T06:12:30.000Z",
      }),
    ];
    return { data: spans, count: skip + 100, hasMore: true };
  });

  analyticsCountMock.mockImplementation(async () => {
    return 1244622;
  });

  postMock.mockImplementation(async () => {
    return { data: { buckets: [], facets: {}, attributes: [] } };
  });
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
  jest.useRealTimers();
  window.history.replaceState({}, "", "/");
});

describe("TraceListHeader component", () => {
  test("renders Span, Duration, and Time with accessible button semantics and aria-sort", () => {
    const onSortChange: Mock<(field: TraceSortField) => void> =
      jest.fn<(field: TraceSortField) => void>();

    render(
      <TraceListHeader
        sortField={TraceSortField.StartTime}
        sortOrder={SortOrder.Descending}
        onSortChange={onSortChange}
      />,
    );

    const header: HTMLElement = screen.getByTestId(TRACES_LIST_HEADER_TEST_ID);
    expect(within(header).getByText("Span")).toBeInTheDocument();

    const durationBtn: HTMLElement = screen.getByTestId(
      TRACES_SORT_DURATION_TEST_ID,
    );
    const timeBtn: HTMLElement = screen.getByTestId(TRACES_SORT_TIME_TEST_ID);

    expect(durationBtn.tagName).toBe("BUTTON");
    expect(durationBtn).toHaveAttribute("type", "button");
    expect(durationBtn).toHaveAttribute("aria-sort", "none");

    expect(timeBtn.tagName).toBe("BUTTON");
    expect(timeBtn).toHaveAttribute("type", "button");
    expect(timeBtn).toHaveAttribute("aria-sort", "descending");

    fireEvent.click(durationBtn);
    expect(onSortChange).toHaveBeenCalledWith(TraceSortField.Duration);

    fireEvent.click(timeBtn);
    expect(onSortChange).toHaveBeenCalledWith(TraceSortField.StartTime);
  });

  test("reflects ascending and descending aria-sort states on Duration", () => {
    const { rerender } = render(
      <TraceListHeader
        sortField={TraceSortField.Duration}
        sortOrder={SortOrder.Descending}
        onSortChange={jest.fn()}
      />,
    );

    expect(screen.getByTestId(TRACES_SORT_DURATION_TEST_ID)).toHaveAttribute(
      "aria-sort",
      "descending",
    );
    expect(screen.getByTestId(TRACES_SORT_TIME_TEST_ID)).toHaveAttribute(
      "aria-sort",
      "none",
    );

    rerender(
      <TraceListHeader
        sortField={TraceSortField.Duration}
        sortOrder={SortOrder.Ascending}
        onSortChange={jest.fn()}
      />,
    );

    expect(screen.getByTestId(TRACES_SORT_DURATION_TEST_ID)).toHaveAttribute(
      "aria-sort",
      "ascending",
    );
  });

  test("renders localized column labels in the reader's language", async () => {
    const german: i18n = i18next.createInstance();
    await german.init({
      lng: "de",
      fallbackLng: "de",
      resources: {
        de: {
          translation: {
            Span: "Span",
            Duration: "Dauer",
            Time: "Zeit",
          },
        },
      },
      interpolation: { escapeValue: false },
    });

    render(
      <I18nextProvider i18n={german}>
        <TraceListHeader
          sortField={TraceSortField.Duration}
          sortOrder={SortOrder.Descending}
          onSortChange={jest.fn()}
        />
      </I18nextProvider>,
    );

    expect(screen.getByTestId(TRACES_SORT_DURATION_TEST_ID)).toHaveTextContent(
      "Dauer",
    );
    expect(screen.getByTestId(TRACES_SORT_TIME_TEST_ID)).toHaveTextContent(
      "Zeit",
    );
  });
});

describe("TracesViewer sorting by duration and time", () => {
  test("defaults to Time descending and toggles Duration DESC -> ASC -> Time DESC -> Time ASC with backend sort and URL sync", async () => {
    await act(async () => {
      render(<TracesViewer />);
    });
    await settle();

    // Initial load: startTime DESC, no sort params in URL.
    expect(lastSpanRead().sort).toEqual({ startTime: SortOrder.Descending });
    expect(screen.getByTestId(TRACES_SORT_TIME_TEST_ID)).toHaveAttribute(
      "aria-sort",
      "descending",
    );
    expect(screen.getByTestId(TRACES_SORT_DURATION_TEST_ID)).toHaveAttribute(
      "aria-sort",
      "none",
    );
    expect(
      new URLSearchParams(window.location.search).get("sortBy"),
    ).toBeNull();
    expect(
      new URLSearchParams(window.location.search).get("sortOrder"),
    ).toBeNull();

    const initialHistogramPosts: number = postsTo(
      "/telemetry/traces/histogram",
    );
    const initialFacetsPosts: number = postsTo("/telemetry/traces/facets");
    const initialCountCalls: number = analyticsCountMock.mock.calls.length;

    // 1. Click Duration -> slowest spans first (durationUnixNano DESC)
    await act(async () => {
      fireEvent.click(screen.getByTestId(TRACES_SORT_DURATION_TEST_ID));
    });
    await settle();

    expect(lastSpanRead().sort).toEqual({
      durationUnixNano: SortOrder.Descending,
    });
    expect(screen.getByTestId(TRACES_SORT_DURATION_TEST_ID)).toHaveAttribute(
      "aria-sort",
      "descending",
    );
    expect(screen.getByTestId(TRACES_SORT_TIME_TEST_ID)).toHaveAttribute(
      "aria-sort",
      "none",
    );
    expect(new URLSearchParams(window.location.search).get("sortBy")).toBe(
      "duration",
    );
    expect(new URLSearchParams(window.location.search).get("sortOrder")).toBe(
      "DESC",
    );

    // Changing sort must NOT re-fetch histogram, facets, or total count.
    expect(postsTo("/telemetry/traces/histogram")).toBe(initialHistogramPosts);
    expect(postsTo("/telemetry/traces/facets")).toBe(initialFacetsPosts);
    expect(analyticsCountMock.mock.calls.length).toBe(initialCountCalls);

    // 2. Click Duration again -> fastest spans first (durationUnixNano ASC)
    await act(async () => {
      fireEvent.click(screen.getByTestId(TRACES_SORT_DURATION_TEST_ID));
    });
    await settle();

    expect(lastSpanRead().sort).toEqual({
      durationUnixNano: SortOrder.Ascending,
    });
    expect(screen.getByTestId(TRACES_SORT_DURATION_TEST_ID)).toHaveAttribute(
      "aria-sort",
      "ascending",
    );
    expect(new URLSearchParams(window.location.search).get("sortBy")).toBe(
      "duration",
    );
    expect(new URLSearchParams(window.location.search).get("sortOrder")).toBe(
      "ASC",
    );

    // 3. Click Time -> back to newest first (startTime DESC), sort params cleared from URL
    await act(async () => {
      fireEvent.click(screen.getByTestId(TRACES_SORT_TIME_TEST_ID));
    });
    await settle();

    expect(lastSpanRead().sort).toEqual({ startTime: SortOrder.Descending });
    expect(screen.getByTestId(TRACES_SORT_TIME_TEST_ID)).toHaveAttribute(
      "aria-sort",
      "descending",
    );
    expect(
      new URLSearchParams(window.location.search).get("sortBy"),
    ).toBeNull();
    expect(
      new URLSearchParams(window.location.search).get("sortOrder"),
    ).toBeNull();

    // 4. Click Time again -> oldest first (startTime ASC)
    await act(async () => {
      fireEvent.click(screen.getByTestId(TRACES_SORT_TIME_TEST_ID));
    });
    await settle();

    expect(lastSpanRead().sort).toEqual({ startTime: SortOrder.Ascending });
    expect(screen.getByTestId(TRACES_SORT_TIME_TEST_ID)).toHaveAttribute(
      "aria-sort",
      "ascending",
    );
    expect(new URLSearchParams(window.location.search).get("sortBy")).toBe(
      "startTime",
    );
    expect(new URLSearchParams(window.location.search).get("sortOrder")).toBe(
      "ASC",
    );
  });

  test("resets pagination to page 1 when changing sort", async () => {
    window.history.replaceState({}, "", "/dashboard/project/traces?page=3");

    await act(async () => {
      render(<TracesViewer />);
    });
    await settle();

    // Started on page 3 (skip = 2 * pageSize)
    expect(lastSpanRead().skip).toBe(2 * lastSpanRead().limit);

    await act(async () => {
      fireEvent.click(screen.getByTestId(TRACES_SORT_DURATION_TEST_ID));
    });
    await settle();

    expect(lastSpanRead().skip).toBe(0);
    expect(lastSpanRead().sort).toEqual({
      durationUnixNano: SortOrder.Descending,
    });
    expect(new URLSearchParams(window.location.search).get("page")).toBeNull();
  });

  test("initializes sort from URL deep links and falls back safely on malformed params", async () => {
    window.history.replaceState(
      {},
      "",
      "/dashboard/project/traces?sortBy=duration&sortOrder=DESC",
    );

    await act(async () => {
      render(<TracesViewer />);
    });
    await settle();

    expect(lastSpanRead().sort).toEqual({
      durationUnixNano: SortOrder.Descending,
    });
    expect(screen.getByTestId(TRACES_SORT_DURATION_TEST_ID)).toHaveAttribute(
      "aria-sort",
      "descending",
    );

    cleanup();
    analyticsGetListMock.mockClear();

    window.history.replaceState(
      {},
      "",
      "/dashboard/project/traces?sortBy=invalid&sortOrder=broken",
    );

    await act(async () => {
      render(<TracesViewer />);
    });
    await settle();

    expect(lastSpanRead().sort).toEqual({ startTime: SortOrder.Descending });
    expect(screen.getByTestId(TRACES_SORT_TIME_TEST_ID)).toHaveAttribute(
      "aria-sort",
      "descending",
    );
  });

  test("turns off Live mode when sorting by Duration, and enabling Live snaps back to Time DESC", async () => {
    await act(async () => {
      render(<TracesViewer disableUrlSync={true} />);
    });
    await settle();

    const liveButton: HTMLElement = screen.getByRole("button", {
      name: /live/i,
    });

    // Enable Live mode
    await act(async () => {
      fireEvent.click(liveButton);
    });
    await settle();
    expect(liveButton).toHaveAttribute("aria-pressed", "true");

    // Sort by Duration -> Live turns off automatically
    await act(async () => {
      fireEvent.click(screen.getByTestId(TRACES_SORT_DURATION_TEST_ID));
    });
    await settle();
    expect(liveButton).toHaveAttribute("aria-pressed", "false");
    expect(lastSpanRead().sort).toEqual({
      durationUnixNano: SortOrder.Descending,
    });

    // Re-enable Live -> sort snaps back to newest first (startTime DESC)
    await act(async () => {
      fireEvent.click(liveButton);
    });
    await settle();
    expect(liveButton).toHaveAttribute("aria-pressed", "true");
    expect(lastSpanRead().sort).toEqual({ startTime: SortOrder.Descending });
    expect(screen.getByTestId(TRACES_SORT_TIME_TEST_ID)).toHaveAttribute(
      "aria-sort",
      "descending",
    );
  });

  test("applies saved view sort order on select and resets sort to default when saved view is cleared", async () => {
    const slowSpansView: TraceSavedView = new TraceSavedView();
    slowSpansView.id = new ObjectID("22222222-2222-4222-8222-222222222222");
    slowSpansView.name = "Slowest Spans";
    slowSpansView.isDefault = false;
    slowSpansView.query = {
      search: "",
      filters: [],
      sortField: TraceSortField.Duration,
      sortOrder: SortOrder.Descending,
    };

    getListMock.mockImplementation(async (args: unknown) => {
      if ((args as { modelType: unknown }).modelType === TraceSavedView) {
        return { data: [slowSpansView], count: 1 };
      }
      return { data: [], count: 0 };
    });

    await act(async () => {
      render(<TracesViewer />);
    });
    await settle();

    // Open Saved Views dropdown and pick "Slowest Spans"
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: /saved views/i }));
    });
    await settle();

    await act(async () => {
      fireEvent.click(screen.getByText("Slowest Spans"));
    });
    await settle();

    expect(lastSpanRead().sort).toEqual({
      durationUnixNano: SortOrder.Descending,
    });
    expect(screen.getByTestId(TRACES_SORT_DURATION_TEST_ID)).toHaveAttribute(
      "aria-sort",
      "descending",
    );

    // Clear the saved view -> sort returns to default Time DESC
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: /slowest spans/i }));
    });
    await settle();

    const clearButton: HTMLElement = screen.getByRole("button", {
      name: "Clear view",
    });
    await act(async () => {
      fireEvent.click(clearButton);
    });
    await settle();

    expect(lastSpanRead().sort).toEqual({ startTime: SortOrder.Descending });
    expect(screen.getByTestId(TRACES_SORT_TIME_TEST_ID)).toHaveAttribute(
      "aria-sort",
      "descending",
    );
  });
});
