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
import {
  act,
  cleanup,
  fireEvent,
  render,
  RenderResult,
  screen,
} from "@testing-library/react";
import * as React from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * Issue #13131, on the Exceptions list itself. The header bell counts every
 * unresolved exception, whenever it was last seen, and opened this list in
 * its default window, Past 1 Day: "12 unresolved exceptions" opened "No
 * exceptions found. Try adjusting filters or time range."
 *
 * The bell's link now says `range=all`: the list reads when the oldest
 * exception it matches was last seen, then reads once, in the shortest
 * window that holds it, and the address (and the time picker) say which.
 * And a list its window empties says how many exceptions lie outside it,
 * with Widen Time Range.
 *
 * The real ExceptionsViewer runs with TelemetryViewer captured and the data
 * layer mocked, so each read is seen where it leaves.
 */

let viewerProps: any = null;

jest.mock("../../../UI/Components/TelemetryViewer/TelemetryViewer", () => {
  return {
    __esModule: true,
    default: (props: any) => {
      viewerProps = props;
      return null;
    },
  };
});

const getListMock: MockFunction = getJestMockFunction();
const countMock: MockFunction = getJestMockFunction();
const countByGroupMock: MockFunction = getJestMockFunction();
const postMock: MockFunction = getJestMockFunction();
const analyticsGetListMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: (...args: Array<any>) => {
        return getListMock(...args);
      },
      count: (...args: Array<any>) => {
        return countMock(...args);
      },
      countByGroup: (...args: Array<any>) => {
        return countByGroupMock(...args);
      },
      getCommonHeaders: () => {
        return {};
      },
      updateById: () => {
        return Promise.resolve();
      },
    },
  };
});

jest.mock("../../../UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      post: (...args: Array<any>) => {
        return postMock(...args);
      },
      getFriendlyMessage: (error: unknown) => {
        return error instanceof Error ? error.message : "Something went wrong";
      },
    },
  };
});

jest.mock("../../../UI/Utils/AnalyticsModelAPI/AnalyticsModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: (...args: Array<any>) => {
        return analyticsGetListMock(...args);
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

import ExceptionsViewer from "../../../../App/FeatureSet/Dashboard/src/Components/Exceptions/ExceptionsViewer";
import ExceptionsOutsideWindowEmptyState, {
  EXCEPTIONS_OUTSIDE_WINDOW_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Exceptions/ExceptionsOutsideWindowEmptyState";
import { getUnresolvedExceptionsListRoute } from "../../../../App/FeatureSet/Dashboard/src/Utils/ExceptionsCoveringTimeRange";
import TelemetryException from "../../../Models/DatabaseModels/TelemetryException";
import InBetween from "../../../Types/BaseDatabase/InBetween";
import IncludesNone from "../../../Types/BaseDatabase/IncludesNone";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import OneUptimeDate from "../../../Types/Date";
import ObjectID from "../../../Types/ObjectID";
import TimeRange from "../../../Types/Time/TimeRange";
import { getUnresolvedExceptionsClauses } from "../../../Types/Telemetry/UnresolvedExceptions";
import ProjectUtil from "../../../UI/Utils/Project";

const NOW: Date = new Date("2026-12-08T12:00:00.000Z");
const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);

interface Deferred {
  promise: Promise<void>;
  resolve: () => void;
}

function defer(): Deferred {
  let resolve: () => void = (): void => {};
  const promise: Promise<void> = new Promise<void>((res: () => void) => {
    resolve = res;
  });
  return { promise, resolve };
}

type ModelType = { new (): unknown };

interface ListArgs {
  modelType: ModelType;
  query: Record<string, unknown>;
  sort?: Record<string, unknown> | undefined;
  skip: number;
  limit: number;
}

interface CountArgs {
  modelType: ModelType;
  query: Record<string, unknown>;
}

function daysAgo(days: number): Date {
  return OneUptimeDate.addRemoveHours(NOW, -days * 24);
}

// The read of when the oldest matching exception was last seen.
function isOldestRead(args: ListArgs): boolean {
  return (
    args.modelType === TelemetryException &&
    args.limit === 1 &&
    args.sort?.["lastSeenAt"] === SortOrder.Ascending
  );
}

function oldestReads(): Array<ListArgs> {
  return getListMock.mock.calls
    .map((call: Array<unknown>): ListArgs => {
      return call[0] as ListArgs;
    })
    .filter(isOldestRead);
}

// The list's own reads: of its page of exceptions.
function listReads(): Array<ListArgs> {
  return getListMock.mock.calls
    .map((call: Array<unknown>): ListArgs => {
      return call[0] as ListArgs;
    })
    .filter((args: ListArgs): boolean => {
      return args.modelType === TelemetryException && !isOldestRead(args);
    });
}

function histogramReads(): number {
  return postMock.mock.calls.filter((call: Array<unknown>): boolean => {
    return String((call[0] as { url: unknown }).url).endsWith(
      "/telemetry/exceptions/histogram",
    );
  }).length;
}

// Counts of the list's query without its window (no lastSeenAt, no split).
function outsideWindowCounts(): Array<CountArgs> {
  return countMock.mock.calls
    .map((call: Array<unknown>): CountArgs => {
      return call[0] as CountArgs;
    })
    .filter((args: CountArgs): boolean => {
      return (
        args.modelType === TelemetryException &&
        "projectId" in args.query &&
        !("lastSeenAt" in args.query) &&
        !("splitFromTelemetryExceptionId" in args.query)
      );
    });
}

function windowOfListRead(args: ListArgs): InBetween<Date> {
  const clause: unknown = args.query["lastSeenAt"];
  expect(clause).toBeInstanceOf(InBetween);
  return clause as InBetween<Date>;
}

function address(): URLSearchParams {
  return new URLSearchParams(window.location.search);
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

// The explorer as Pages/Exceptions/Unresolved renders it, at `path`.
async function openAt(path: string): Promise<RenderResult> {
  window.history.replaceState({}, "", path);
  let result: RenderResult | null = null;
  await act(async () => {
    result = render(
      <ExceptionsViewer
        defaultStatus="unresolved"
        offersSetupWhenEmpty={true}
      />,
    );
  });
  await settle();
  return result!;
}

// Where the header bell's unresolved exceptions open.
function bellPath(): string {
  return `/dashboard/project${getUnresolvedExceptionsListRoute()
    .toString()
    .replace(/^.*?(\/exceptions)/, "$1")}`;
}

// When the oldest matching exception was last seen; null for none.
let oldestLastSeenAt: Date | null = null;
let oldestGate: Deferred | null = null;
let oldestFails: boolean = false;
// The list's rows, and, when set, a gate its reads wait for.
let listRows: Array<TelemetryException> = [];
let listGate: Deferred | null = null;
// What the count of the list's matches outside its window answers.
let outsideWindowCount: number = 0;

function row(lastSeenAt: Date): TelemetryException {
  const exception: TelemetryException = new TelemetryException();
  exception.fingerprint = "fp-checkout-timeout";
  exception.message = "checkout timed out";
  exception.lastSeenAt = lastSeenAt;
  return exception;
}

beforeEach(() => {
  jest.useFakeTimers();
  jest.setSystemTime(NOW);
  window.history.replaceState({}, "", "/");
  viewerProps = null;
  oldestLastSeenAt = null;
  oldestGate = null;
  oldestFails = false;
  listRows = [];
  listGate = null;
  outsideWindowCount = 0;

  jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);

  getListMock.mockReset();
  countMock.mockReset();
  countByGroupMock.mockReset();
  postMock.mockReset();
  analyticsGetListMock.mockReset();

  getListMock.mockImplementation(async (args: unknown) => {
    const listArgs: ListArgs = args as ListArgs;
    if (isOldestRead(listArgs)) {
      if (oldestGate) {
        await oldestGate.promise;
      }
      if (oldestFails) {
        throw new Error("The exceptions could not be read");
      }
      return {
        data: oldestLastSeenAt ? [row(oldestLastSeenAt)] : [],
        count: oldestLastSeenAt ? 1 : 0,
      };
    }
    if (listArgs.modelType === TelemetryException) {
      if (listGate) {
        await listGate.promise;
      }
      return { data: listRows, count: listRows.length };
    }
    return { data: [], count: 0 };
  });
  countMock.mockImplementation(async (args: unknown) => {
    const query: Record<string, unknown> = (args as CountArgs).query;
    if (Object.keys(query).length === 0) {
      // The project has exceptions: no setup guide.
      return 40;
    }
    if (
      "projectId" in query &&
      !("lastSeenAt" in query) &&
      !("splitFromTelemetryExceptionId" in query)
    ) {
      return outsideWindowCount;
    }
    return 0;
  });
  countByGroupMock.mockImplementation(async () => {
    return { groups: [], hasMore: false };
  });
  analyticsGetListMock.mockImplementation(async () => {
    return { data: [], count: 0 };
  });
  postMock.mockImplementation(async () => {
    return { data: { facets: {}, buckets: [], attributes: [] } };
  });
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
  jest.useRealTimers();
  window.history.replaceState({}, "", "/");
});

describe("REGRESSION #13131: the bell's link opens on every unresolved exception it counted", () => {
  test("an exception last seen 9 days ago: one list read, in Past 2 Weeks, of every unresolved one, of every class", async () => {
    oldestLastSeenAt = daysAgo(9);
    listRows = [row(daysAgo(9))];

    await openAt(bellPath());

    // When the oldest was last seen, read once, before the list.
    expect(oldestReads()).toHaveLength(1);
    expect(oldestReads()[0]!.query).toEqual(
      expect.objectContaining({
        projectId: PROJECT_ID,
        isResolved: false,
        isArchived: false,
      }),
    );
    expect(oldestReads()[0]!.query["lastSeenAt"]).toBeUndefined();

    // Then the list, once, in a window holding it.
    expect(listReads()).toHaveLength(1);
    const window: InBetween<Date> = windowOfListRead(listReads()[0]!);
    expect(window.startValue.getTime()).toBeLessThanOrEqual(
      daysAgo(9).getTime(),
    );
    expect(window.endValue.getTime()).toBe(NOW.getTime());
    expect(histogramReads()).toBe(1);

    /*
     * The same exceptions the bell counts, but for the window: unresolved,
     * unarchived (merged ones are left out by the server, for both), and
     * no class left out - the bell counts user errors too.
     */
    const query: Record<string, unknown> = listReads()[0]!.query;
    const counted: Record<string, unknown> = {
      ...getUnresolvedExceptionsClauses(),
    };
    expect(query["isResolved"]).toBe(counted["isResolved"]);
    expect(query["isArchived"]).toBe(counted["isArchived"]);
    expect(query["errorClass"]).toBeUndefined();

    // The address, and so the time picker, say the window it reads.
    expect(address().get("range")).toBe(TimeRange.PAST_TWO_WEEKS);
    expect(address().get("class")).toBe("all");
    expect(viewerProps.timeRange).toEqual({ range: TimeRange.PAST_TWO_WEEKS });
    expect(viewerProps.items).toHaveLength(1);
  });

  test("while the oldest is read, nothing else is: the list reads as loading, not as empty, and the address keeps range=all", async () => {
    oldestLastSeenAt = daysAgo(3);
    oldestGate = defer();

    await openAt(bellPath());

    expect(oldestReads()).toHaveLength(1);
    expect(listReads()).toHaveLength(0);
    expect(histogramReads()).toBe(0);
    expect(viewerProps.isLoading).toBe(true);
    expect(address().get("range")).toBe("all");

    await act(async () => {
      oldestGate!.resolve();
    });
    await settle();

    expect(listReads()).toHaveLength(1);
    expect(histogramReads()).toBe(1);
    expect(address().get("range")).toBe(TimeRange.PAST_ONE_WEEK);
    await settle();
    expect(oldestReads()).toHaveLength(1);
    expect(listReads()).toHaveLength(1);
  });

  test("older than every preset: a Custom range from that minute to now, in the address", async () => {
    oldestLastSeenAt = new Date("2025-06-01T09:30:15.000Z");

    await openAt(bellPath());

    expect(address().get("range")).toBe(TimeRange.CUSTOM);
    expect(address().get("start")).toBe("2025-06-01T09:30:00.000Z");
    expect(address().get("end")).toBe(NOW.toISOString());
    const window: InBetween<Date> = windowOfListRead(listReads()[0]!);
    expect(window.startValue.toISOString()).toBe("2025-06-01T09:30:00.000Z");
  });

  test("nothing unresolved: the list's default window", async () => {
    oldestLastSeenAt = null;

    await openAt(bellPath());

    expect(listReads()).toHaveLength(1);
    expect(address().get("range")).toBe(TimeRange.PAST_ONE_DAY);
  });

  test("the oldest cannot be read: the list still reads, once, in its default window", async () => {
    oldestFails = true;

    await openAt(bellPath());

    expect(listReads()).toHaveLength(1);
    expect(address().get("range")).toBe(TimeRange.PAST_ONE_DAY);
  });

  test("a link that names a window is read in it, with no read of the oldest", async () => {
    oldestLastSeenAt = daysAgo(30);

    await openAt(
      "/dashboard/project/exceptions/unresolved?range=Past%201%20Day",
    );

    expect(oldestReads()).toHaveLength(0);
    expect(listReads()).toHaveLength(1);
    expect(address().get("range")).toBe(TimeRange.PAST_ONE_DAY);
    // The default lens, Issues, as before.
    expect(listReads()[0]!.query["errorClass"]).toBeInstanceOf(IncludesNone);
  });
});

describe("an empty list says what its window hides (#13131)", () => {
  function outsideWindowState(): React.ReactElement | null {
    const content: unknown = viewerProps.emptyContent;
    return React.isValidElement(content) &&
      content.type === ExceptionsOutsideWindowEmptyState
      ? content
      : null;
  }

  test("exceptions outside the window: it says how many, and Widen Time Range opens on every one", async () => {
    listRows = [];
    outsideWindowCount = 12;
    oldestLastSeenAt = daysAgo(5);

    await openAt(
      "/dashboard/project/exceptions/unresolved?range=Past%201%20Day",
    );

    // Counted once, with the list's own query, but for the window.
    expect(outsideWindowCounts()).toHaveLength(1);
    expect(outsideWindowCounts()[0]!.query).toEqual(
      expect.objectContaining({
        projectId: PROJECT_ID,
        isResolved: false,
        isArchived: false,
      }),
    );
    expect(outsideWindowCounts()[0]!.query["errorClass"]).toBeInstanceOf(
      IncludesNone,
    );

    const state: React.ReactElement | null = outsideWindowState();
    expect(state).not.toBeNull();
    expect(
      (state!.props as { countOutsideWindow: number }).countOutsideWindow,
    ).toBe(12);

    // Drawn, it says so, and offers to widen the window.
    const drawn: RenderResult = render(state!);
    expect(
      drawn.getByTestId(`${EXCEPTIONS_OUTSIDE_WINDOW_TEST_ID}-title`),
    ).toHaveTextContent("No exceptions in this time range");
    expect(
      drawn.getByTestId(`${EXCEPTIONS_OUTSIDE_WINDOW_TEST_ID}-description`),
    ).toHaveTextContent(
      "12 exceptions were last seen outside this time range.",
    );
    listRows = [row(daysAgo(5))];
    await act(async () => {
      fireEvent.click(
        screen.getByTestId(`${EXCEPTIONS_OUTSIDE_WINDOW_TEST_ID}-widen`),
      );
    });
    await settle();

    expect(oldestReads()).toHaveLength(1);
    expect(address().get("range")).toBe(TimeRange.PAST_ONE_WEEK);
    expect(viewerProps.timeRange).toEqual({ range: TimeRange.PAST_ONE_WEEK });
    const reads: Array<ListArgs> = listReads();
    const lastWindow: InBetween<Date> = windowOfListRead(
      reads[reads.length - 1]!,
    );
    expect(lastWindow.startValue.getTime()).toBeLessThanOrEqual(
      daysAgo(5).getTime(),
    );
    expect(viewerProps.items).toHaveLength(1);
    expect(viewerProps.emptyContent).toBeUndefined();
  });

  test("one outside: said in the singular", async () => {
    listRows = [];
    outsideWindowCount = 1;

    await openAt(
      "/dashboard/project/exceptions/unresolved?range=Past%201%20Day",
    );

    const drawn: RenderResult = render(outsideWindowState()!);
    expect(
      drawn.getByTestId(`${EXCEPTIONS_OUTSIDE_WINDOW_TEST_ID}-description`),
    ).toHaveTextContent("1 exception was last seen outside this time range.");
  });

  test("nothing outside the window either: the list's own empty message, as before", async () => {
    listRows = [];
    outsideWindowCount = 0;

    await openAt(
      "/dashboard/project/exceptions/unresolved?range=Past%201%20Day",
    );

    expect(outsideWindowCounts()).toHaveLength(1);
    expect(viewerProps.emptyContent).toBeUndefined();
    expect(viewerProps.emptyMessage).toBe("No exceptions found");
  });

  test("a filter on an empty list: counted once more, for the new list, once its read is back - never on the last list's answer", async () => {
    listRows = [];
    outsideWindowCount = 12;

    await openAt(
      "/dashboard/project/exceptions/unresolved?range=Past%201%20Day",
    );
    expect(outsideWindowCounts()).toHaveLength(1);

    // The new list's read is held: out, not back.
    listGate = defer();
    await act(async () => {
      viewerProps.onFacetInclude("exceptionType", "TypeError");
    });
    await settle();

    expect(listReads()).toHaveLength(2);
    expect(outsideWindowCounts()).toHaveLength(1);

    await act(async () => {
      listGate!.resolve();
    });
    await settle();

    // Back empty: once, with the filter, without the window.
    expect(outsideWindowCounts()).toHaveLength(2);
    expect(outsideWindowCounts()[1]!.query["exceptionType"]).toBe("TypeError");
    expect(outsideWindowState()).not.toBeNull();
  });

  test("a list with rows counts nothing outside its window", async () => {
    listRows = [row(daysAgo(0.5))];
    outsideWindowCount = 7;

    await openAt(
      "/dashboard/project/exceptions/unresolved?range=Past%201%20Day",
    );

    expect(outsideWindowCounts()).toHaveLength(0);
    expect(viewerProps.emptyContent).toBeUndefined();
  });

  test("a view its host owns (an incident's) never counts outside its window", async () => {
    listRows = [];
    outsideWindowCount = 7;
    window.history.replaceState({}, "", "/dashboard/project/incidents/1");

    await act(async () => {
      render(<ExceptionsViewer disableUrlSync={true} />);
    });
    await settle();

    expect(outsideWindowCounts()).toHaveLength(0);
    expect(viewerProps.emptyContent).toBeUndefined();
  });
});
