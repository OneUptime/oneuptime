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
  render,
  RenderResult,
  screen,
} from "@testing-library/react";
import * as React from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * Issue #4709, on the traces explorer: one read of the span list, the chart
 * and the facets per page load and per real change.
 *
 * The explorer's own state never re-read on load, but its list query and
 * its chart / facet request were keyed on the host's scope props by
 * identity - and hosts hand those over anew on every render: a service page
 * reads its id from the URL in the render (a new ObjectID each time), the
 * Host / Kubernetes / Docker pages pass `attributeFilters={{...}}` and
 * `entityScope={{...}}` inline, an incident page re-reads its stored span
 * query on every background refresh. Each such render read the list, the
 * chart and the facets again, the same scope over the same window.
 *
 * The real TracesViewer runs with TelemetryViewer captured and the data
 * layer mocked.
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
const analyticsGetListMock: MockFunction = getJestMockFunction();
const analyticsCountMock: MockFunction = getJestMockFunction();
const postMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: (...args: Array<any>) => {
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
      getList: (...args: Array<any>) => {
        return analyticsGetListMock(...args);
      },
      count: (...args: Array<any>) => {
        return analyticsCountMock(...args);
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

import TracesViewer from "../../../../App/FeatureSet/Dashboard/src/Components/Traces/TracesViewer";
import Span from "../../../Models/AnalyticsModels/Span";
import InBetween from "../../../Types/BaseDatabase/InBetween";
import ObjectID from "../../../Types/ObjectID";
import TimeRange from "../../../Types/Time/TimeRange";
import ProjectUtil from "../../../UI/Utils/Project";

const NOW: Date = new Date("2026-09-28T12:00:00.000Z");
const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const SERVICE_ID: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const OTHER_SERVICE_ID: string = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";

interface ListArgs {
  modelType: unknown;
  query: Record<string, unknown>;
  skip: number;
  limit: number;
}

function spanReads(): Array<ListArgs> {
  return analyticsGetListMock.mock.calls
    .map((call: Array<unknown>): ListArgs => {
      return call[0] as ListArgs;
    })
    .filter((args: ListArgs): boolean => {
      return args.modelType === Span;
    });
}

function postsTo(path: string): number {
  return bodiesTo(path).length;
}

function bodiesTo(path: string): Array<Record<string, unknown>> {
  return postMock.mock.calls
    .filter((call: Array<unknown>): boolean => {
      return String((call[0] as { url: unknown }).url).endsWith(path);
    })
    .map((call: Array<unknown>): Record<string, unknown> => {
      return (call[0] as { data: Record<string, unknown> }).data;
    });
}

function readCounts(): string {
  return JSON.stringify({
    spans: spanReads().length,
    histogram: postsTo("/telemetry/traces/histogram"),
    facets: postsTo("/telemetry/traces/facets"),
    counts: analyticsCountMock.mock.calls.length,
  });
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

async function mount(element: React.ReactElement): Promise<RenderResult> {
  let result: RenderResult | null = null;
  await act(async () => {
    result = render(element);
  });
  await settle();
  return result!;
}

// Renders `make()` again and again, as a page that re-renders does.
async function rerenderEqual(
  view: RenderResult,
  make: () => React.ReactElement,
): Promise<void> {
  for (let index: number = 0; index < 3; index++) {
    await act(async () => {
      view.rerender(make());
    });
    await settle();
  }
}

beforeEach(() => {
  jest.useFakeTimers();
  jest.setSystemTime(NOW);
  window.history.replaceState({}, "", "/");
  viewerProps = null;

  jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);

  getListMock.mockReset();
  analyticsGetListMock.mockReset();
  analyticsCountMock.mockReset();
  postMock.mockReset();

  getListMock.mockImplementation(async () => {
    return { data: [], count: 0 };
  });
  analyticsGetListMock.mockImplementation(async (args: unknown) => {
    const skip: number = Number((args as ListArgs).skip || 0);
    const span: Span = new Span();
    span.name = "GET /orders";
    return { data: [span], count: skip + 2, hasMore: true };
  });
  analyticsCountMock.mockImplementation(async () => {
    return 4000;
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

describe("a page load reads everything once (#4709)", () => {
  test("a reload with a relative range and a page: one list read for that page, one chart, one facet read, one count", async () => {
    window.history.replaceState(
      {},
      "",
      "/dashboard/project/traces?range=Past%201%20Day&page=2",
    );

    await mount(<TracesViewer />);

    expect(spanReads()).toHaveLength(1);
    expect(spanReads()[0]!.skip).toBe(spanReads()[0]!.limit);
    expect(postsTo("/telemetry/traces/histogram")).toBe(1);
    expect(postsTo("/telemetry/traces/facets")).toBe(1);
    expect(analyticsCountMock).toHaveBeenCalledTimes(1);
    expect(new URLSearchParams(window.location.search).get("page")).toBe("2");
  });
});

describe("every filter on one attribute applies, to all the page shows (#18819)", () => {
  const RANGE: Array<Record<string, unknown>> = [
    { _type: "GreaterThanOrEqual", value: 500 },
    { _type: "LessThanOrEqual", value: 599 },
  ];

  // The attributes the list, the chart and the counts last asked for, as they were sent.
  function lastAskedAttributes(): Array<unknown> {
    return [
      spanReads().pop()!.query,
      bodiesTo("/telemetry/traces/histogram").pop()!,
      bodiesTo("/telemetry/traces/facets").pop()!,
    ].map((asked: Record<string, unknown>): unknown => {
      return JSON.parse(JSON.stringify(asked["attributes"]));
    });
  }

  async function askedAttributes(link: {
    search: string;
    filters?: Array<[string, string]> | undefined;
  }): Promise<Array<unknown>> {
    window.history.replaceState(
      {},
      "",
      `/dashboard/project/traces?${new URLSearchParams({
        search: link.search,
        filters: JSON.stringify(link.filters || []),
      }).toString()}`,
    );
    await mount(<TracesViewer />);

    return lastAskedAttributes();
  }

  test("a typed range: the list, the chart and the counts hold both halves", async () => {
    const range: Record<string, unknown> = { "http.status_code": RANGE };

    expect(
      await askedAttributes({
        search: "@http.status_code:>=500 @http.status_code:<=599",
      }),
    ).toEqual([range, range, range]);
  });

  test("half of it a chip, and half typed: the same spans", async () => {
    const range: Record<string, unknown> = { "http.status_code": RANGE };

    expect(
      await askedAttributes({
        search: "@http.status_code:<=599",
        filters: [["attributes.http.status_code", ">=500"]],
      }),
    ).toEqual([range, range, range]);
  });

  test("an attribute named constructor is filtered by like any other", async () => {
    const both: Record<string, unknown> = {
      constructor: [
        { _type: "EqualTo", value: "Checkout" },
        { _type: "Wildcard", value: ["Check*"] },
      ],
    };

    expect(
      await askedAttributes({
        search: "@constructor:Check*",
        filters: [["attributes.constructor", "Checkout"]],
      }),
    ).toEqual([both, both, both]);
  });

  test("a filter typed before the one Enter makes a chip of applies as well", async () => {
    window.history.replaceState({}, "", "/dashboard/project/traces");
    await mount(<TracesViewer />);
    const listsBefore: number = spanReads().length;

    // What the search bar does on Enter (TelemetrySearchBar.test.tsx).
    await act(async () => {
      viewerProps.onSearchFieldValueSelect("http.method", "GET");
      viewerProps.onSearchChange("@http.status_code:>=500 ");
      viewerProps.onSearchSubmit("@http.status_code:>=500");
    });
    await settle();

    const both: Record<string, unknown> = {
      "http.status_code": RANGE[0],
      "http.method": "GET",
    };
    expect(lastAskedAttributes()).toEqual([both, both, both]);
    expect(spanReads()).toHaveLength(listsBefore + 1);
  });

  test("a column's value left out that only the list can leave out is named under the chart", async () => {
    window.history.replaceState(
      {},
      "",
      `/dashboard/project/traces?filters=${encodeURIComponent(
        JSON.stringify([["!traceId", "abc"]]),
      )}`,
    );
    await mount(<TracesViewer />);

    expect(
      screen.getByText(
        "The chart and facet counts above are not narrowed by: excluded values. The list is.",
      ),
    ).toBeInTheDocument();
  });
});

describe("an embedding page re-rendering with an equal scope reads nothing again", () => {
  test("REGRESSION: a service page's id, a new ObjectID on every render", async () => {
    const servicePage: () => React.ReactElement = (): React.ReactElement => {
      return (
        <TracesViewer
          primaryEntityId={new ObjectID(SERVICE_ID)}
          disableUrlSync={true}
        />
      );
    };

    const view: RenderResult = await mount(servicePage());
    expect(spanReads()).toHaveLength(1);
    const before: string = readCounts();

    await rerenderEqual(view, servicePage);

    expect(readCounts()).toBe(before);
  });

  test("REGRESSION: a resource page's inline attribute filters, entity keys and entity scope", async () => {
    const hostPage: () => React.ReactElement = (): React.ReactElement => {
      return (
        <TracesViewer
          attributeFilters={{ "resource.host.name": "web-01" }}
          entityKeysFilter={["host-key-1"]}
          entityScope={{
            entityKeys: ["host-key-1"],
            attributeKey: "resource.host.name",
            attributeValue: "web-01",
          }}
          disableUrlSync={true}
        />
      );
    };

    const view: RenderResult = await mount(hostPage());
    expect(spanReads()).toHaveLength(1);
    const before: string = readCounts();

    await rerenderEqual(view, hostPage);

    expect(readCounts()).toBe(before);
  });

  test("REGRESSION: an incident's stored span query, re-read on a background refresh", async () => {
    const incidentPage: () => React.ReactElement = (): React.ReactElement => {
      return (
        <TracesViewer
          spanQuery={
            {
              name: "POST /checkout",
              startTime: new InBetween<Date>(
                new Date("2026-09-20T08:00:00.000Z"),
                new Date("2026-09-20T09:30:00.000Z"),
              ),
            } as any
          }
          limit={10}
        />
      );
    };

    const view: RenderResult = await mount(incidentPage());
    expect(spanReads()).toHaveLength(1);
    const before: string = readCounts();

    await rerenderEqual(view, incidentPage);

    expect(readCounts()).toBe(before);
  });

  test("REGRESSION: an exception page's span scope", async () => {
    const exceptionPage: () => React.ReactElement = (): React.ReactElement => {
      return (
        <TracesViewer
          exceptionScope={{
            fingerprint: "fp-checkout-timeout",
            primaryEntityId: SERVICE_ID,
          }}
          disableUrlSync={true}
        />
      );
    };

    const view: RenderResult = await mount(exceptionPage());
    expect(spanReads()).toHaveLength(1);
    const before: string = readCounts();

    await rerenderEqual(view, exceptionPage);

    expect(readCounts()).toBe(before);
  });
});

describe("a real change reads once", () => {
  test("a new host scope: one list read, one chart, one facet read, for it", async () => {
    const servicePage: (id: string) => React.ReactElement = (
      id: string,
    ): React.ReactElement => {
      return (
        <TracesViewer
          primaryEntityId={new ObjectID(id)}
          disableUrlSync={true}
        />
      );
    };

    const view: RenderResult = await mount(servicePage(SERVICE_ID));

    await act(async () => {
      view.rerender(servicePage(OTHER_SERVICE_ID));
    });
    await settle();

    expect(spanReads()).toHaveLength(2);
    expect(spanReads()[1]!.query["primaryEntityId"]).toEqual(
      new ObjectID(OTHER_SERVICE_ID),
    );
    expect(postsTo("/telemetry/traces/histogram")).toBe(2);
    expect(postsTo("/telemetry/traces/facets")).toBe(2);
  });

  test("a new range: one read each", async () => {
    await mount(<TracesViewer disableUrlSync={true} />);

    await act(async () => {
      viewerProps.onTimeRangeChange({ range: TimeRange.PAST_ONE_WEEK });
    });
    await settle();

    expect(spanReads()).toHaveLength(2);
    expect(postsTo("/telemetry/traces/histogram")).toBe(2);
    expect(postsTo("/telemetry/traces/facets")).toBe(2);
  });

  test("paging: one list read, and the chart and facets stay", async () => {
    await mount(<TracesViewer disableUrlSync={true} />);

    await act(async () => {
      viewerProps.onPageChange(2);
    });
    await settle();

    expect(spanReads()).toHaveLength(2);
    expect(postsTo("/telemetry/traces/histogram")).toBe(1);
    expect(postsTo("/telemetry/traces/facets")).toBe(1);
  });
});

/*
 * An old link, or a page number typed too high: the list used to be empty
 * there, under "No spans", with nothing on screen to say why (#22017).
 */
describe("a page past the end", () => {
  const SPANS_IN_WINDOW: number = 120;

  // What the analytics list endpoint answers, whichever page is asked for.
  function answerSpans(args: ListArgs): {
    data: Array<Span>;
    count: number;
    hasMore: boolean;
  } {
    const rows: number = Math.max(
      Math.min(args.limit, SPANS_IN_WINDOW - args.skip),
      0,
    );
    const hasMore: boolean = args.skip + rows < SPANS_IN_WINDOW;

    return {
      data: Array.from({ length: rows }, (): Span => {
        const span: Span = new Span();
        span.name = "GET /orders";
        return span;
      }),
      count:
        rows === 0 && args.skip > 0
          ? SPANS_IN_WINDOW
          : args.skip + rows + (hasMore ? 1 : 0),
      hasMore: hasMore,
    };
  }

  test("shows the last page with spans, in one step", async () => {
    analyticsGetListMock.mockImplementation(async (args: unknown) => {
      return answerSpans(args as ListArgs);
    });
    window.history.replaceState(
      {},
      "",
      "/dashboard/project/traces?range=Past%201%20Day&page=4000",
    );

    await mount(<TracesViewer />);

    const pageSize: number = spanReads()[0]!.limit;
    const lastPage: number = Math.ceil(SPANS_IN_WINDOW / pageSize);

    expect(
      spanReads().map((read: ListArgs): number => {
        return read.skip;
      }),
    ).toEqual([3999 * pageSize, (lastPage - 1) * pageSize]);
    expect(viewerProps.page).toBe(lastPage);
    expect(viewerProps.items).toHaveLength(
      SPANS_IN_WINDOW - (lastPage - 1) * pageSize,
    );
    expect(viewerProps.isLoading).toBe(false);
    expect(new URLSearchParams(window.location.search).get("page")).toBe(
      String(lastPage),
    );
    // Neither the chart nor the facets are read again for it.
    expect(postsTo("/telemetry/traces/histogram")).toBe(1);
    expect(postsTo("/telemetry/traces/facets")).toBe(1);
    // The last page proves the total: nothing is counted.
    expect(analyticsCountMock).not.toHaveBeenCalled();
  });

  test("goes on loading until the last page is there, never through an empty list", async () => {
    let answerLastPage: () => void = (): void => {};
    analyticsGetListMock.mockImplementation(async (args: unknown) => {
      if (spanReads().length > 1) {
        await new Promise<void>((resolve: () => void) => {
          answerLastPage = resolve;
        });
      }

      return answerSpans(args as ListArgs);
    });

    await mount(<TracesViewer disableUrlSync={true} />);
    answerLastPage();
    await settle();

    await act(async () => {
      viewerProps.onPageChange(4000);
    });
    await settle();
    // The far page answers: no rows. The last page is on its way.
    answerLastPage();
    await settle();

    expect(spanReads()).toHaveLength(3);
    expect(viewerProps.isLoading).toBe(true);

    answerLastPage();
    await settle();

    expect(viewerProps.isLoading).toBe(false);
    expect(viewerProps.items.length).toBeGreaterThan(0);
  });
});

describe("smart live mode in TracesViewer", () => {
  test("live poll refreshes histogram silently, gates on page 1, and auto-pauses when inspecting a span", async () => {
    const sampleSpan: Span = new Span();
    sampleSpan.spanId = "span-live-1";
    sampleSpan.traceId = "trace-live-1";
    sampleSpan.name = "GET /checkout";
    sampleSpan.startTime = NOW;

    analyticsGetListMock.mockResolvedValue({
      data: [sampleSpan],
      count: 1,
      skip: 0,
      limit: 50,
      hasMore: true,
    } as never);

    await mount(<TracesViewer disableUrlSync={true} />);

    expect(spanReads()).toHaveLength(1);
    expect(postsTo("/telemetry/traces/histogram")).toBe(1);
    expect(viewerProps.live.isLive).toBe(false);
    expect(viewerProps.live.isAutoPaused).toBe(false);

    // Turn live mode on
    await act(async () => {
      viewerProps.live.onToggle(true);
    });
    await settle();
    expect(viewerProps.live.isLive).toBe(true);

    // Advance past one jittered live interval (±10% around 10s): both spans AND histogram refresh silently
    await act(async () => {
      jest.advanceTimersByTime(12000);
    });
    await settle();
    expect(spanReads().length).toBeGreaterThanOrEqual(2);
    expect(postsTo("/telemetry/traces/histogram")).toBeGreaterThanOrEqual(2);
    expect(viewerProps.histogramLoading).toBe(false);

    // Inspecting a span auto-pauses live polling
    const spansBeforeInspect: number = spanReads().length;
    const histBeforeInspect: number = postsTo("/telemetry/traces/histogram");
    const rowElement: React.ReactElement = viewerProps.renderRow(sampleSpan);
    const traceRowProps: any = rowElement.props.children[0].props;
    await act(async () => {
      traceRowProps.onToggle();
    });
    expect(viewerProps.isInspecting).toBe(true);
    expect(viewerProps.live.isAutoPaused).toBe(true);

    // Interval ticks do NOT poll while inspecting
    await act(async () => {
      jest.advanceTimersByTime(30000);
    });
    await settle();
    expect(spanReads()).toHaveLength(spansBeforeInspect);
    expect(postsTo("/telemetry/traces/histogram")).toBe(histBeforeInspect);

    // If a refresh drops the expanded span from the visible page, pinnedDetailContent keeps it open
    analyticsGetListMock.mockResolvedValue({
      data: [],
      count: 0,
      skip: 0,
      limit: 50,
      hasMore: false,
    } as never);
    await act(async () => {
      viewerProps.live.onResume();
    });
    await act(async () => {
      jest.advanceTimersByTime(12000);
    });
    await settle();
    expect(viewerProps.pinnedDetailContent).toBeDefined();

    // Navigating away from page 1 disables live mode and stops polling
    await act(async () => {
      viewerProps.onPageChange(2);
    });
    await settle();
    expect(viewerProps.live.isLive).toBe(false);
    const spansOnPage2: number = spanReads().length;
    await act(async () => {
      jest.advanceTimersByTime(30000);
    });
    await settle();
    expect(spanReads()).toHaveLength(spansOnPage2);
  });
});
