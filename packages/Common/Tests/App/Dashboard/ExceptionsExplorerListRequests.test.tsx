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
import { act, cleanup, render, RenderResult } from "@testing-library/react";
import * as React from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * Issue #4709, on the exceptions explorer: one read of the list, the chart,
 * the facets and the error-class counts per page load and per real change.
 *
 * It read every one of them twice on every load. The list query, the chart
 * and the facet requests were all keyed on the `@service:` resolution, an
 * object rebuilt when the project's service list landed a moment after
 * mount - with no `@service:` token it resolved to the same nothing, but a
 * new nothing. A link with an attribute filter (or an embed scoped by
 * entity key) read everything a third time: once with the no-match sentinel
 * while the instance scope's fingerprints were still out. And an embedding
 * page re-rendering with an equal scope (an ObjectID read from the URL in
 * the render, a stored query re-read on a background refresh) read it all
 * again.
 *
 * The real ExceptionsViewer runs with TelemetryViewer captured and the data
 * layer mocked, so each read can be counted where it leaves.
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
const updateByIdMock: MockFunction = getJestMockFunction();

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
      updateById: (...args: Array<any>) => {
        return updateByIdMock(...args);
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
import { EXCEPTION_LIST_SELECT } from "../../../../App/FeatureSet/Dashboard/src/Components/Exceptions/ExceptionListRead";
import TelemetryFirstStepsEmptyState from "../../../../App/FeatureSet/Dashboard/src/Components/Telemetry/TelemetryFirstStepsEmptyState";
import { NO_MATCH_FINGERPRINT } from "../../../../App/FeatureSet/Dashboard/src/Utils/ExceptionsAttributeScope";
import { NO_MATCH_ENTITY_ID } from "../../../../App/FeatureSet/Dashboard/src/Utils/ExceptionsSearchQuery";
import ExceptionInstance from "../../../Models/AnalyticsModels/ExceptionInstance";
import Service from "../../../Models/DatabaseModels/Service";
import TelemetryException from "../../../Models/DatabaseModels/TelemetryException";
import InBetween from "../../../Types/BaseDatabase/InBetween";
import Includes from "../../../Types/BaseDatabase/Includes";
import ObjectID from "../../../Types/ObjectID";
import TimeRange from "../../../Types/Time/TimeRange";
import {
  FacetValue,
  HistogramBucket,
} from "../../../UI/Components/TelemetryViewer/types";
import ProjectUtil from "../../../UI/Utils/Project";

const NOW: Date = new Date("2026-09-28T12:00:00.000Z");
const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const SERVICE_ID: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const OTHER_SERVICE_ID: string = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
const FINGERPRINTS: Array<string> = ["fp-checkout-timeout", "fp-db-deadlock"];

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

// When set, the project's service list waits for it.
let serviceListGate: Deferred | null = null;

// When set, the fingerprint resolution waits for it.
let fingerprintGate: Deferred | null = null;

type ModelType = { new (): unknown };

interface ListArgs {
  modelType: ModelType;
  query: Record<string, unknown>;
  select?: unknown;
  skip: number;
  limit: number;
}

function callsOf(mock: MockFunction, modelType: ModelType): Array<ListArgs> {
  return mock.mock.calls
    .map((call: Array<unknown>): ListArgs => {
      return call[0] as ListArgs;
    })
    .filter((args: ListArgs): boolean => {
      return args.modelType === modelType;
    });
}

function listReads(): Array<ListArgs> {
  return callsOf(getListMock, TelemetryException);
}

function fingerprintReads(): Array<ListArgs> {
  return callsOf(analyticsGetListMock, ExceptionInstance);
}

interface CountCall {
  modelType: ModelType;
  query: Record<string, unknown>;
}

function countCalls(): Array<CountCall> {
  return countMock.mock.calls.map((call: Array<unknown>): CountCall => {
    return call[0] as CountCall;
  });
}

// The Error Class facet's count: one grouped read of the classes (#12442).
function errorClassCounts(): number {
  return countByGroupMock.mock.calls.filter((call: Array<unknown>): boolean => {
    return (call[0] as { groupBy: Array<string> }).groupBy.includes(
      "errorClass",
    );
  }).length;
}

/*
 * The count of the project's exceptions a scrub rule split, which offers
 * the list's Split by a scrub rule (#11026): it reads nothing the reader
 * set, so it goes out once per page load, held by nothing.
 */
function splitPairCounts(): number {
  return countCalls().filter((call: CountCall): boolean => {
    return (
      call.modelType === TelemetryException &&
      "splitFromTelemetryExceptionId" in call.query &&
      !("errorClass" in call.query)
    );
  }).length;
}

function postsTo(path: string): Array<Record<string, unknown>> {
  return postMock.mock.calls
    .filter((call: Array<unknown>): boolean => {
      return String((call[0] as { url: unknown }).url).endsWith(path);
    })
    .map((call: Array<unknown>): Record<string, unknown> => {
      return (call[0] as { data: Record<string, unknown> }).data;
    });
}

function histogramReads(): Array<Record<string, unknown>> {
  return postsTo("/telemetry/exceptions/histogram");
}

function facetRequests(): Array<Record<string, unknown>> {
  return postsTo("/telemetry/exceptions/facets");
}

/*
 * The facet reads. A read is one request for every facet nothing is chosen
 * in, carrying every filter, sent after one request per facet with a value
 * chosen, which leaves that facet's own selection out (FacetCountPlan): a
 * read is counted by the former.
 */
function facetReads(): Array<Record<string, unknown>> {
  return facetRequests().filter((body: Record<string, unknown>): boolean => {
    return (body["facetKeys"] as Array<string>).length > 1;
  });
}

// The requests that count one chosen facet without its own selection.
function ownSelectionCounts(facetKey: string): Array<Record<string, unknown>> {
  return facetRequests().filter((body: Record<string, unknown>): boolean => {
    const keys: Array<string> = body["facetKeys"] as Array<string>;
    return keys.length === 1 && keys[0] === facetKey;
  });
}

// Every read, in one string, for "nothing more went out" assertions.
function readCounts(): string {
  return JSON.stringify({
    list: listReads().length,
    histogram: histogramReads().length,
    facets: facetReads().length,
    errorClassCounts: errorClassCounts(),
    splitPairCounts: splitPairCounts(),
    fingerprints: fingerprintReads().length,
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

async function openAt(search: string): Promise<RenderResult> {
  window.history.replaceState({}, "", `/dashboard/project/exceptions${search}`);
  return mount(<ExceptionsViewer />);
}

function service(id: string, name: string): Service {
  const item: Service = new Service();
  item.id = new ObjectID(id);
  item.name = name;
  return item;
}

beforeEach(() => {
  jest.useFakeTimers();
  jest.setSystemTime(NOW);
  window.history.replaceState({}, "", "/");
  viewerProps = null;
  serviceListGate = null;
  fingerprintGate = null;

  jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);

  getListMock.mockReset();
  countMock.mockReset();
  countByGroupMock.mockReset();
  postMock.mockReset();
  analyticsGetListMock.mockReset();
  updateByIdMock.mockReset();
  updateByIdMock.mockImplementation(async () => {
    return undefined;
  });

  getListMock.mockImplementation(async (args: unknown) => {
    const modelType: ModelType = (args as ListArgs).modelType;
    if (modelType === Service) {
      if (serviceListGate) {
        await serviceListGate.promise;
      }
      return {
        data: [
          service(SERVICE_ID, "checkout-api"),
          service(OTHER_SERVICE_ID, "billing-worker"),
        ],
        count: 2,
      };
    }
    if (modelType === TelemetryException) {
      const exception: TelemetryException = new TelemetryException();
      exception.fingerprint = FINGERPRINTS[0]!;
      exception.message = "checkout timed out";
      return { data: [exception], count: 40 };
    }
    return { data: [], count: 0 };
  });
  countMock.mockImplementation(async () => {
    return 3;
  });
  countByGroupMock.mockImplementation(async () => {
    return {
      groups: [{ values: { errorClass: "code-fault" }, count: 3 }],
      hasMore: false,
    };
  });
  analyticsGetListMock.mockImplementation(async () => {
    if (fingerprintGate) {
      await fingerprintGate.promise;
    }
    return {
      data: FINGERPRINTS.map((fingerprint: string): ExceptionInstance => {
        const instance: ExceptionInstance = new ExceptionInstance();
        instance.fingerprint = fingerprint;
        return instance;
      }),
      count: FINGERPRINTS.length,
    };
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

describe("a page load reads everything once (#4709)", () => {
  test("REGRESSION: the service list landing after the first reads does not read them again", async () => {
    serviceListGate = defer();

    await openAt("?range=Past%201%20Day&page=2");

    expect(listReads()).toHaveLength(1);
    expect(listReads()[0]!.skip).toBe(listReads()[0]!.limit);
    expect(histogramReads()).toHaveLength(1);
    expect(facetReads()).toHaveLength(1);
    const before: string = readCounts();

    await act(async () => {
      serviceListGate!.resolve();
    });
    await settle();

    // Before the fix: the list, the chart and the facets all over again.
    expect(readCounts()).toBe(before);
    expect(new URLSearchParams(window.location.search).get("page")).toBe("2");
  });

  test("a plain open: one list, one chart, one facet read, one grouped count of the classes", async () => {
    await openAt("");

    expect(listReads()).toHaveLength(1);
    expect(histogramReads()).toHaveLength(1);
    expect(facetReads()).toHaveLength(1);
    // One grouped count of the error classes, once: it was one per class.
    expect(errorClassCounts()).toBe(1);
    await settle();
    expect(errorClassCounts()).toBe(1);
    expect(countByGroupMock.mock.calls).toHaveLength(1);
    expect(fingerprintReads()).toHaveLength(0);
    /*
     * And two counts: the project's split pairs, and the list's own split
     * exceptions, the Split toggle's figure - every count accounted for.
     */
    expect(splitPairCounts()).toBe(1);
    expect(countMock.mock.calls).toHaveLength(2);
    expect(
      countCalls().filter((call: CountCall): boolean => {
        return (
          "splitFromTelemetryExceptionId" in call.query &&
          "errorClass" in call.query
        );
      }),
    ).toHaveLength(1);
  });

  test("the project's split pairs are counted once per page load, never again for a change of the list", async () => {
    await openAt("?range=Past%201%20Day");
    expect(splitPairCounts()).toBe(1);

    await act(async () => {
      viewerProps.onTimeRangeChange({ range: TimeRange.PAST_ONE_WEEK });
    });
    await settle();
    await act(async () => {
      viewerProps.onFacetInclude("exceptionType", "TypeError");
    });
    await settle();
    await act(async () => {
      viewerProps.onPageChange(2);
    });
    await settle();

    expect(listReads()).toHaveLength(4);
    expect(splitPairCounts()).toBe(1);
  });

  test("a `@service:` token waits for the service names, then reads once with the real id", async () => {
    serviceListGate = defer();

    await openAt(`?search=${encodeURIComponent("@service:checkout-api")}`);

    /*
     * Nothing is read for a token that cannot resolve yet - but the count
     * of the project's split pairs, which no token changes.
     */
    expect(readCounts()).toBe(
      JSON.stringify({
        list: 0,
        histogram: 0,
        facets: 0,
        errorClassCounts: 0,
        splitPairCounts: 1,
        fingerprints: 0,
      }),
    );
    /*
     * Every part reads as loading meanwhile - the list, the chart and the
     * facets - so nothing says "no exceptions" for a read not yet sent.
     */
    expect(viewerProps.isLoading).toBe(true);
    expect(viewerProps.histogramLoading).toBe(true);
    expect(viewerProps.facetLoading).toBe(true);
    /*
     * No facet key either - not even the error classes this explorer counts
     * itself: the sidebar reads a key as an answer, and would list every
     * facet as "No values in this time range" instead of its loader.
     */
    expect(viewerProps.facetData).toEqual({});

    await act(async () => {
      serviceListGate!.resolve();
    });
    await settle();

    // The answer is in: the error classes join the facets.
    expect(Object.keys(viewerProps.facetData)).toContain("errorClass");
    expect(listReads()).toHaveLength(1);
    expect(listReads()[0]!.query["primaryEntityId"]).toBe(SERVICE_ID);
    expect(histogramReads()).toHaveLength(1);
    expect(histogramReads()[0]!["serviceIds"]).toEqual([SERVICE_ID]);
    expect(facetReads()).toHaveLength(1);
    // No read ever asked for the "no such service" stand-in.
    expect(JSON.stringify(postMock.mock.calls)).not.toContain(
      NO_MATCH_ENTITY_ID,
    );
    // And the split pairs were counted once, the names landing or not.
    expect(splitPairCounts()).toBe(1);
  });

  test("an attribute named constructor is filtered by like any other, typed and as a chip", async () => {
    await openAt(
      `?search=${encodeURIComponent(
        "@constructor:Check*",
      )}&filters=${encodeURIComponent(
        JSON.stringify([
          ["attributes.constructor", "Checkout"],
          ["!attributes.constructor", "Check-in"],
        ]),
      )}`,
    );

    expect(fingerprintReads()).toHaveLength(1);
    expect(
      JSON.parse(JSON.stringify(fingerprintReads()[0]!.query["attributes"])),
    ).toEqual({
      constructor: [
        { _type: "EqualTo", value: "Checkout" },
        { _type: "Wildcard", value: ["Check*"] },
        { _type: "NotEqual", value: "Check-in" },
      ],
    });
  });

  test("an attribute chip waits for its fingerprints, then reads once with them, never the sentinel", async () => {
    fingerprintGate = defer();

    await openAt(
      `?filters=${encodeURIComponent(
        JSON.stringify([["attributes.http.route", "/checkout"]]),
      )}`,
    );

    expect(fingerprintReads()).toHaveLength(1);
    expect(listReads()).toHaveLength(0);
    expect(histogramReads()).toHaveLength(0);
    expect(facetReads()).toHaveLength(0);
    expect(errorClassCounts()).toBe(0);
    // The project's split pairs need no fingerprint: counted already.
    expect(splitPairCounts()).toBe(1);
    // Reported as loading - not as "no exceptions".
    expect(viewerProps.isLoading).toBe(true);
    expect(viewerProps.histogramLoading).toBe(true);
    expect(viewerProps.facetLoading).toBe(true);

    await act(async () => {
      fingerprintGate!.resolve();
    });
    await settle();

    expect(fingerprintReads()).toHaveLength(1);
    expect(listReads()).toHaveLength(1);
    expect(listReads()[0]!.query["fingerprint"]).toEqual(
      new Includes(FINGERPRINTS),
    );
    expect(histogramReads()).toHaveLength(1);
    expect(histogramReads()[0]!["fingerprints"]).toEqual(FINGERPRINTS);
    expect(facetReads()).toHaveLength(1);
    expect(JSON.stringify(postMock.mock.calls)).not.toContain(
      NO_MATCH_FINGERPRINT,
    );
    expect(
      JSON.stringify(
        listReads().map((read: ListArgs): Record<string, unknown> => {
          return read.query;
        }),
      ),
    ).not.toContain(NO_MATCH_FINGERPRINT);
  });
});

describe("an embedded explorer reads once, and only on a real change of its scope", () => {
  // An Inventory item's exceptions, as its page renders them.
  function inventoryExceptions(keys: Array<string>): React.ReactElement {
    return (
      <ExceptionsViewer
        primaryEntityId={new ObjectID(SERVICE_ID)}
        entityKeysFilter={keys}
        defaultClassScope="all"
        disableUrlSync={true}
      />
    );
  }

  test("one resolution, then one read each, with the fingerprints", async () => {
    await mount(inventoryExceptions(["key-1"]));

    // An inventory item's exceptions offer no Split by a scrub rule.
    expect(splitPairCounts()).toBe(0);
    expect(fingerprintReads()).toHaveLength(1);
    expect(listReads()).toHaveLength(1);
    expect(histogramReads()).toHaveLength(1);
    expect(facetReads()).toHaveLength(1);
    expect(listReads()[0]!.query["fingerprint"]).toEqual(
      new Includes(FINGERPRINTS),
    );
  });

  test("the page re-rendering with an equal scope (a new ObjectID, a new array) reads nothing again", async () => {
    const view: RenderResult = await mount(inventoryExceptions(["key-1"]));
    const before: string = readCounts();

    for (let index: number = 0; index < 3; index++) {
      await act(async () => {
        view.rerender(inventoryExceptions(["key-1"]));
      });
      await settle();
    }

    expect(readCounts()).toBe(before);
  });

  test("a new entity key: one resolution and one read each", async () => {
    const view: RenderResult = await mount(inventoryExceptions(["key-1"]));

    await act(async () => {
      view.rerender(inventoryExceptions(["key-2"]));
    });
    await settle();

    expect(fingerprintReads()).toHaveLength(2);
    expect(listReads()).toHaveLength(2);
    expect(histogramReads()).toHaveLength(2);
    expect(facetReads()).toHaveLength(2);
  });

  test("an incident's stored query re-read on a background refresh reads nothing again", async () => {
    const stored: () => React.ReactElement = (): React.ReactElement => {
      return (
        <ExceptionsViewer
          defaultClassScope="all"
          exceptionInstanceQuery={
            {
              exceptionType: "TimeoutError",
              time: new InBetween<Date>(
                new Date("2026-09-20T08:00:00.000Z"),
                new Date("2026-09-20T09:30:00.000Z"),
              ),
            } as any
          }
        />
      );
    };

    const view: RenderResult = await mount(stored());
    expect(listReads()).toHaveLength(1);
    const before: string = readCounts();

    await act(async () => {
      view.rerender(stored());
    });
    await settle();

    expect(readCounts()).toBe(before);
  });
});

describe("a real change reads once", () => {
  test("a new range: one read each, for that range", async () => {
    await openAt("");
    const listBefore: number = listReads().length;

    await act(async () => {
      viewerProps.onTimeRangeChange({ range: TimeRange.PAST_ONE_WEEK });
    });
    await settle();

    expect(listReads()).toHaveLength(listBefore + 1);
    expect(histogramReads()).toHaveLength(2);
    expect(facetReads()).toHaveLength(2);
    expect(histogramReads()[1]!["startTime"]).toBe("2026-09-21T12:00:00.000Z");
  });

  test("a facet click: one read each, carrying it", async () => {
    await openAt("");

    await act(async () => {
      viewerProps.onFacetInclude("exceptionType", "TypeError");
    });
    await settle();

    expect(listReads()).toHaveLength(2);
    expect(listReads()[1]!.query["exceptionType"]).toBe("TypeError");
    expect(histogramReads()).toHaveLength(2);
    expect(facetReads()).toHaveLength(2);
    expect(facetReads()[1]!["exceptionTypes"]).toEqual(["TypeError"]);
    // Exception Type is counted without its own chip: the other types stay.
    expect(ownSelectionCounts("exceptionType")).toHaveLength(1);
    expect(ownSelectionCounts("exceptionType")[0]!["exceptionTypes"]).toBe(
      undefined,
    );
    expect(facetRequests()).toHaveLength(3);
  });

  test("paging: one list read per page, and the chart and facets stay", async () => {
    await openAt("");

    await act(async () => {
      viewerProps.onPageChange(2);
    });
    await settle();

    expect(listReads()).toHaveLength(2);
    expect(histogramReads()).toHaveLength(1);
    expect(facetReads()).toHaveLength(1);
  });

  // An old link, or a list that got shorter while the page was open (#22017).
  test("a page past the end: the last page with exceptions, in one step", async () => {
    const exceptionsInList: number = 120;
    getListMock.mockImplementation(async (args: unknown) => {
      const { modelType, skip, limit }: ListArgs = args as ListArgs;

      if (modelType !== TelemetryException) {
        return { data: [], count: 0 };
      }

      return {
        data: Array.from(
          { length: Math.max(Math.min(limit, exceptionsInList - skip), 0) },
          (): TelemetryException => {
            const exception: TelemetryException = new TelemetryException();
            exception.message = "checkout timed out";
            return exception;
          },
        ),
        count: exceptionsInList,
      };
    });

    await openAt("?page=4000");

    const pageSize: number = listReads()[0]!.limit;
    const lastPage: number = Math.ceil(exceptionsInList / pageSize);

    expect(
      listReads().map((read: ListArgs): number => {
        return read.skip;
      }),
    ).toEqual([3999 * pageSize, (lastPage - 1) * pageSize]);
    expect(viewerProps.page).toBe(lastPage);
    expect(viewerProps.items.length).toBeGreaterThan(0);
    expect(viewerProps.isLoading).toBe(false);
    expect(new URLSearchParams(window.location.search).get("page")).toBe(
      String(lastPage),
    );
  });
});

describe("the Unresolved page asks whether the project has any exception only of a list that came back empty", () => {
  /*
   * The Unresolved page offers exception tracking's setup guide when its
   * list is empty, nothing narrows it, and the project has no exception at
   * all - one count over everything it ever had (useProjectHasExceptions).
   *
   * The list was judged empty before its first read went out: on the first
   * render nothing is loading yet and there are no rows. So every load of
   * the page sent that count, rows or not - a seventh count where the
   * offline suite pins six (ExplorerListRequests.spec.ts).
   */

  // The explorer as Pages/Exceptions/Unresolved renders it.
  async function openUnresolved(search: string = ""): Promise<RenderResult> {
    window.history.replaceState(
      {},
      "",
      `/dashboard/project/exceptions/unresolved${search}`,
    );
    return mount(
      <ExceptionsViewer
        defaultStatus="unresolved"
        offersSetupWhenEmpty={true}
      />,
    );
  }

  interface CountArgs {
    modelType: ModelType;
    query: Record<string, unknown>;
  }

  /*
   * When each count over every exception the project ever had (no state,
   * time or class) went out, in the mocks' shared call order.
   */
  function projectWideCounts(): Array<number> {
    const orders: Array<number> = [];
    countMock.mock.calls.forEach((call: Array<unknown>, index: number) => {
      const args: CountArgs = call[0] as CountArgs;
      if (
        args.modelType === TelemetryException &&
        Object.keys(args.query).length === 0
      ) {
        orders.push(countMock.mock.invocationCallOrder[index]!);
      }
    });
    return orders;
  }

  // When each read of the exception list went out, in the same order.
  function listReadOrders(): Array<number> {
    const orders: Array<number> = [];
    getListMock.mock.calls.forEach((call: Array<unknown>, index: number) => {
      if ((call[0] as ListArgs).modelType === TelemetryException) {
        orders.push(getListMock.mock.invocationCallOrder[index]!);
      }
    });
    return orders;
  }

  function offersSetupGuide(): boolean {
    return (
      Boolean(viewerProps.emptyContent) &&
      viewerProps.emptyContent.type === TelemetryFirstStepsEmptyState
    );
  }

  function row(): TelemetryException {
    const exception: TelemetryException = new TelemetryException();
    exception.fingerprint = FINGERPRINTS[0]!;
    exception.message = "checkout timed out";
    return exception;
  }

  /*
   * The exception list answers with `rows` - after `gate` opens, when one is
   * given - or fails; every other list reads as the suite's default.
   */
  function exceptionListAnswers(answer: {
    rows: Array<TelemetryException>;
    gate?: Deferred | undefined;
    fails?: boolean | undefined;
  }): void {
    const fallback: ((...args: Array<any>) => any) | undefined =
      getListMock.getMockImplementation();
    getListMock.mockImplementation(async (args: unknown) => {
      if ((args as ListArgs).modelType !== TelemetryException) {
        return fallback!(args);
      }
      if (answer.gate) {
        await answer.gate.promise;
      }
      if (answer.fails) {
        throw new Error("The exceptions could not be read");
      }
      return { data: answer.rows, count: answer.rows.length };
    });
  }

  // How many exceptions the project ever had, as the project-wide count says.
  function projectHasEver(total: number): void {
    countMock.mockImplementation(async (args: unknown) => {
      return Object.keys((args as CountArgs).query).length === 0 ? total : 0;
    });
  }

  test("REGRESSION: a list with rows never asks, not even on the render before its read goes out", async () => {
    exceptionListAnswers({ rows: [row()] });

    await openUnresolved("?range=Past%201%20Day");
    await settle();

    expect(listReads()).toHaveLength(1);
    // Before the fix: one count over everything, on every page load.
    expect(projectWideCounts()).toHaveLength(0);
    expect(offersSetupGuide()).toBe(false);
  });

  test("while the first list read is out nothing asks, and the list reads as loading, not as empty", async () => {
    const gate: Deferred = defer();
    exceptionListAnswers({ rows: [row()], gate });

    await openUnresolved();

    expect(listReads()).toHaveLength(1);
    expect(viewerProps.isLoading).toBe(true);
    expect(projectWideCounts()).toHaveLength(0);
    expect(offersSetupGuide()).toBe(false);

    await act(async () => {
      gate.resolve();
    });
    await settle();

    expect(viewerProps.isLoading).toBe(false);
    expect(projectWideCounts()).toHaveLength(0);
    expect(offersSetupGuide()).toBe(false);
  });

  test("a list that comes back empty asks once, after it answers: a project without a single exception gets the setup guide", async () => {
    const gate: Deferred = defer();
    exceptionListAnswers({ rows: [], gate });
    projectHasEver(0);

    await openUnresolved();

    expect(projectWideCounts()).toHaveLength(0);
    expect(offersSetupGuide()).toBe(false);

    await act(async () => {
      gate.resolve();
    });
    await settle();

    expect(projectWideCounts()).toHaveLength(1);
    expect(projectWideCounts()[0]!).toBeGreaterThan(listReadOrders()[0]!);
    expect(offersSetupGuide()).toBe(true);

    await settle();
    expect(projectWideCounts()).toHaveLength(1);
  });

  test("a list that comes back empty on a project with exceptions asks once and keeps its own message: nothing unresolved is good news", async () => {
    exceptionListAnswers({ rows: [] });
    projectHasEver(12);

    await openUnresolved();

    expect(projectWideCounts()).toHaveLength(1);
    expect(offersSetupGuide()).toBe(false);
    expect(viewerProps.emptyContent).toBeUndefined();
    expect(viewerProps.emptyMessage).toBe("No exceptions found");
  });

  test("a list read that fails asks nothing: the error says why, not a setup guide", async () => {
    exceptionListAnswers({ rows: [], fails: true });
    projectHasEver(0);

    await openUnresolved();

    expect(listReads()).toHaveLength(1);
    expect(viewerProps.error).toBe("The exceptions could not be read");
    expect(projectWideCounts()).toHaveLength(0);
    expect(offersSetupGuide()).toBe(false);
  });

  test("a list a filter chip or a search emptied asks nothing", async () => {
    exceptionListAnswers({ rows: [] });
    projectHasEver(0);

    await openUnresolved(
      `?filters=${encodeURIComponent(
        JSON.stringify([["exceptionType", "TypeError"]]),
      )}`,
    );

    expect(listReads()).toHaveLength(1);
    expect(projectWideCounts()).toHaveLength(0);
    expect(offersSetupGuide()).toBe(false);

    cleanup();
    getListMock.mockClear();

    await openUnresolved("?search=timeout");

    expect(listReads()).toHaveLength(1);
    expect(projectWideCounts()).toHaveLength(0);
    expect(offersSetupGuide()).toBe(false);
  });

  test("an embed never asks, even when its list comes back empty", async () => {
    exceptionListAnswers({ rows: [] });
    projectHasEver(0);

    await mount(<ExceptionsViewer defaultStatus="unresolved" />);

    expect(listReads()).toHaveLength(1);
    expect(projectWideCounts()).toHaveLength(0);
    expect(offersSetupGuide()).toBe(false);
  });

  test("a list with rows that a new range empties asks once, after that read answers, and never again", async () => {
    let rows: Array<TelemetryException> = [row()];
    const fallback: ((...args: Array<any>) => any) | undefined =
      getListMock.getMockImplementation();
    getListMock.mockImplementation(async (args: unknown) => {
      if ((args as ListArgs).modelType !== TelemetryException) {
        return fallback!(args);
      }
      return { data: rows, count: rows.length };
    });
    projectHasEver(4);

    await openUnresolved();
    expect(projectWideCounts()).toHaveLength(0);

    rows = [];
    await act(async () => {
      viewerProps.onTimeRangeChange({ range: TimeRange.PAST_ONE_HOUR });
    });
    await settle();

    expect(listReads()).toHaveLength(2);
    expect(projectWideCounts()).toHaveLength(1);
    expect(projectWideCounts()[0]!).toBeGreaterThan(listReadOrders()[1]!);
    expect(offersSetupGuide()).toBe(false);

    await act(async () => {
      viewerProps.onTimeRangeChange({ range: TimeRange.PAST_ONE_DAY });
    });
    await settle();

    expect(listReads()).toHaveLength(3);
    expect(projectWideCounts()).toHaveLength(1);
  });
});

describe("REGRESSION #13476: only the newest read lands on the list, the chart and the facets", () => {
  /*
   * Two quick filter changes put two reads of the list out at once, and
   * each landed as it came back: the older one, back last, put its rows -
   * for a filter no longer selected - and their total over the newer
   * list's, or put its error in their place. The chart's bars and the
   * facets' counts were read the same way. The Split toggle's count and
   * the Error Class counts already dropped an answer for a list no longer
   * shown (isCancelled); now the list, the chart and the facets do too.
   */

  // A read of the list's page, out until the test answers it.
  interface HeldListRead {
    query: Record<string, unknown>;
    answer: (rows: Array<TelemetryException>, count: number) => Promise<void>;
    fail: (message: string) => Promise<void>;
  }

  /*
   * From now on each read of the list's page waits for the test to answer
   * it, in whatever order it likes. Every other read answers as before.
   */
  function holdListReads(): Array<HeldListRead> {
    const held: Array<HeldListRead> = [];
    const fallback: ((...args: Array<any>) => any) | undefined =
      getListMock.getMockImplementation();

    getListMock.mockImplementation((args: unknown): Promise<unknown> => {
      const read: ListArgs = args as ListArgs;

      if (
        read.modelType !== TelemetryException ||
        read.select !== EXCEPTION_LIST_SELECT
      ) {
        return fallback!(args);
      }

      return new Promise<unknown>(
        (
          resolve: (value: unknown) => void,
          reject: (reason: Error) => void,
        ): void => {
          held.push({
            query: read.query,
            answer: async (
              rows: Array<TelemetryException>,
              count: number,
            ): Promise<void> => {
              await act(async () => {
                resolve({ data: rows, count: count });
              });
              await settle();
            },
            fail: async (message: string): Promise<void> => {
              await act(async () => {
                reject(new Error(message));
              });
              await settle();
            },
          });
        },
      );
    });

    return held;
  }

  function exceptionOf(type: string, message: string): TelemetryException {
    const exception: TelemetryException = new TelemetryException();
    exception.exceptionType = type;
    exception.message = message;
    exception.fingerprint = `fp-${message}`;
    return exception;
  }

  // The rows the list shows, by their messages.
  function shownMessages(): Array<string> {
    return (viewerProps.items as Array<TelemetryException>).map(
      (exception: TelemetryException): string => {
        return exception.message || "";
      },
    );
  }

  // Exception Type is `type`, in place of any type chosen before: one change.
  async function filterByType(type: string): Promise<void> {
    await act(async () => {
      for (const chip of viewerProps.activeFilters as Array<{
        facetKey: string;
        value: string;
      }>) {
        if (chip.facetKey === "exceptionType") {
          viewerProps.onRemoveFilter(chip.facetKey, chip.value);
        }
      }
      viewerProps.onFacetInclude("exceptionType", type);
    });
    await settle();
  }

  function typesAskedFor(held: Array<HeldListRead>): Array<unknown> {
    return held.map((read: HeldListRead): unknown => {
      return read.query["exceptionType"];
    });
  }

  // A request of the chart or the facets, out until the test answers it.
  interface HeldPost {
    body: Record<string, unknown>;
    answer: (data: Record<string, unknown>) => Promise<void>;
    fail: (message: string) => Promise<void>;
  }

  /*
   * From now on each request to `path` waits for the test to answer it, in
   * whatever order it likes. Every other request answers as before.
   */
  function holdPosts(path: string): Array<HeldPost> {
    const held: Array<HeldPost> = [];
    const fallback: ((...args: Array<any>) => any) | undefined =
      postMock.getMockImplementation();

    postMock.mockImplementation((args: unknown): Promise<unknown> => {
      const request: { url: unknown; data: Record<string, unknown> } = args as {
        url: unknown;
        data: Record<string, unknown>;
      };

      if (!String(request.url).endsWith(path)) {
        return fallback!(args);
      }

      return new Promise<unknown>(
        (
          resolve: (value: unknown) => void,
          reject: (reason: Error) => void,
        ): void => {
          held.push({
            body: request.data,
            answer: async (data: Record<string, unknown>): Promise<void> => {
              await act(async () => {
                resolve({ data: data });
              });
              await settle();
            },
            fail: async (message: string): Promise<void> => {
              await act(async () => {
                reject(new Error(message));
              });
              await settle();
            },
          });
        },
      );
    });

    return held;
  }

  function heldCharts(): Array<HeldPost> {
    return holdPosts("/telemetry/exceptions/histogram");
  }

  function heldFacets(): Array<HeldPost> {
    return holdPosts("/telemetry/exceptions/facets");
  }

  // A search, submitted: one change.
  async function searchFor(text: string): Promise<void> {
    await act(async () => {
      viewerProps.onSearchChange(text);
    });
    await act(async () => {
      viewerProps.onSearchSubmit();
    });
    await settle();
  }

  function searchedFor(held: Array<HeldPost>): Array<unknown> {
    return held.map((request: HeldPost): unknown => {
      return request.body["messageSearchText"];
    });
  }

  function bars(count: number): Array<HistogramBucket> {
    return [{ time: "2026-09-28T11:00:00.000Z", series: "unhandled", count }];
  }

  function typeCounts(type: string, count: number): Array<FacetValue> {
    return [{ value: type, count }];
  }

  // A row its menu can change: one with an id.
  function clickableRow(): TelemetryException {
    const row: TelemetryException = exceptionOf(
      "RangeError",
      "x is out of range",
    );
    row.id = new ObjectID("cccccccc-cccc-4ccc-8ccc-cccccccccccc");
    return row;
  }

  // Resolve, clicked in a row's menu, its write out until `write` resolves.
  interface HeldResolve {
    write: Deferred;
    isDone: () => boolean;
  }

  async function resolveWithWriteHeld(
    row: TelemetryException,
  ): Promise<HeldResolve> {
    const write: Deferred = defer();
    let isDone: boolean = false;
    updateByIdMock.mockImplementation(async () => {
      await write.promise;
    });
    const resolve: any = viewerProps
      .renderRow(row)
      .props.actionButtons.find((button: { title: string }): boolean => {
        return button.title === "Resolve";
      });
    await act(async () => {
      void resolve.onClick(
        row,
        (): void => {
          isDone = true;
        },
        (): void => {},
      );
    });
    return {
      write,
      isDone: (): boolean => {
        return isDone;
      },
    };
  }

  test("two quick filter changes, the older read back last: the list keeps the newer one's rows and their total", async () => {
    await openAt("");
    const held: Array<HeldListRead> = holdListReads();

    await filterByType("TypeError");
    await filterByType("RangeError");

    // Both out at once.
    expect(typesAskedFor(held)).toEqual(["TypeError", "RangeError"]);

    await held[1]!.answer([exceptionOf("RangeError", "x is out of range")], 3);

    expect(shownMessages()).toEqual(["x is out of range"]);
    expect(viewerProps.totalCount).toBe(3);

    // Before the fix: TypeError's two rows, and its total of 12.
    await held[0]!.answer(
      [
        exceptionOf("TypeError", "x is undefined"),
        exceptionOf("TypeError", "y is not a function"),
      ],
      12,
    );

    expect(shownMessages()).toEqual(["x is out of range"]);
    expect(viewerProps.totalCount).toBe(3);
    expect(viewerProps.isLoading).toBe(false);
    expect(viewerProps.error).toBeUndefined();
  });

  test("the older read failing after the newer one landed says nothing over the newer list", async () => {
    await openAt("");
    const held: Array<HeldListRead> = holdListReads();

    await filterByType("TypeError");
    await filterByType("RangeError");
    await held[1]!.answer([exceptionOf("RangeError", "x is out of range")], 3);

    // Before the fix: its error, in place of the newer list's rows.
    await held[0]!.fail("The exceptions could not be read");

    expect(viewerProps.error).toBeUndefined();
    expect(shownMessages()).toEqual(["x is out of range"]);
    expect(viewerProps.totalCount).toBe(3);
    expect(viewerProps.isLoading).toBe(false);
  });

  test("the older read back first, the newer still out: nothing of it lands, and the list reads as loading until the newer one does", async () => {
    await openAt("");
    const held: Array<HeldListRead> = holdListReads();

    await filterByType("TypeError");
    await filterByType("RangeError");

    // Before the fix: TypeError's row and total, and no longer loading.
    await held[0]!.answer([exceptionOf("TypeError", "x is undefined")], 12);

    expect(viewerProps.isLoading).toBe(true);
    expect(shownMessages()).toEqual(["checkout timed out"]);
    expect(viewerProps.totalCount).toBe(40);

    await held[1]!.answer([exceptionOf("RangeError", "x is out of range")], 3);

    expect(viewerProps.isLoading).toBe(false);
    expect(shownMessages()).toEqual(["x is out of range"]);
    expect(viewerProps.totalCount).toBe(3);
  });

  test("a change whose read is held - a `@service:` token waiting for its names - drops the read still out for the list before it", async () => {
    await openAt("");
    const held: Array<HeldListRead> = holdListReads();

    await filterByType("TypeError");
    expect(held).toHaveLength(1);

    // The new list's read waits for the service names: none goes out.
    serviceListGate = defer();
    await act(async () => {
      viewerProps.onSearchChange("@service:checkout-api");
    });
    await act(async () => {
      viewerProps.onSearchSubmit();
    });
    await settle();

    expect(held).toHaveLength(1);

    // Before the fix: TypeError's row and total, from every service.
    await held[0]!.answer([exceptionOf("TypeError", "x is undefined")], 12);

    expect(shownMessages()).toEqual(["checkout timed out"]);
    expect(viewerProps.totalCount).toBe(40);
    expect(viewerProps.isLoading).toBe(true);

    // The names are in: the new list's read goes out, and lands.
    await act(async () => {
      serviceListGate!.resolve();
    });
    await settle();

    expect(held).toHaveLength(2);
    expect(held[1]!.query["primaryEntityId"]).toBe(SERVICE_ID);
    expect(held[1]!.query["exceptionType"]).toBe("TypeError");

    await held[1]!.answer([exceptionOf("TypeError", "cart is undefined")], 2);

    expect(shownMessages()).toEqual(["cart is undefined"]);
    expect(viewerProps.totalCount).toBe(2);
    expect(viewerProps.isLoading).toBe(false);
  });

  test("a row's Resolve, its write back after a filter change, reads the list the filter shows - not the one it was clicked on", async () => {
    const held: Array<HeldListRead> = holdListReads();
    await openAt("");

    const clicked: TelemetryException = clickableRow();
    await held[0]!.answer([clicked], 1);

    // Resolve, in the row's menu: its write is out.
    const resolve: HeldResolve = await resolveWithWriteHeld(clicked);

    // Meanwhile, a filter.
    await filterByType("TypeError");
    expect(typesAskedFor(held)).toEqual([undefined, "TypeError"]);

    // The write is back, and the list is read again.
    await act(async () => {
      resolve.write.resolve();
    });
    await settle();

    expect(resolve.isDone()).toBe(true);
    expect(updateByIdMock).toHaveBeenCalledTimes(1);
    // Before the fix: read again without the filter, as the list it was clicked on.
    expect(typesAskedFor(held)).toEqual([undefined, "TypeError", "TypeError"]);

    await held[2]!.answer([exceptionOf("TypeError", "x is undefined")], 1);
    await held[1]!.answer([], 0);

    expect(shownMessages()).toEqual(["x is undefined"]);
    expect(viewerProps.totalCount).toBe(1);
  });

  test("two quick searches, the older chart read back last: the chart keeps the newer one's bars", async () => {
    await openAt("");
    const charts: Array<HeldPost> = heldCharts();

    await searchFor("timeout");
    await searchFor("deadlock");

    // Both out at once.
    expect(searchedFor(charts)).toEqual(["timeout", "deadlock"]);

    await charts[1]!.answer({ buckets: bars(3) });

    expect(viewerProps.histogramBuckets).toEqual(bars(3));

    // Before the fix: the older search's bars.
    await charts[0]!.answer({ buckets: bars(12) });

    expect(viewerProps.histogramBuckets).toEqual(bars(3));
    expect(viewerProps.histogramLoading).toBe(false);
    expect(viewerProps.histogramError).toBeUndefined();
  });

  test("two quick searches, the older facets read back last: the sidebar keeps the newer one's counts", async () => {
    await openAt("");
    const facets: Array<HeldPost> = heldFacets();

    await searchFor("timeout");
    await searchFor("deadlock");

    // Both out at once.
    expect(searchedFor(facets)).toEqual(["timeout", "deadlock"]);

    await facets[1]!.answer({
      facets: { exceptionType: typeCounts("DeadlockError", 3) },
    });

    expect(viewerProps.facetData["exceptionType"]).toEqual(
      typeCounts("DeadlockError", 3),
    );

    // Before the fix: the older search's counts, and the facet it timed out on.
    await facets[0]!.answer({
      facets: { exceptionType: typeCounts("TimeoutError", 12) },
      timedOutFacets: ["environment"],
    });

    expect(viewerProps.facetData["exceptionType"]).toEqual(
      typeCounts("DeadlockError", 3),
    );
    expect(viewerProps.timedOutFacets).toEqual([]);
    expect(viewerProps.facetLoading).toBe(false);
    expect(viewerProps.facetError).toBeUndefined();
  });

  test("the older chart and facets reads failing while the newer ones are out: no error, and both read as loading until the newer ones land", async () => {
    await openAt("");
    const charts: Array<HeldPost> = heldCharts();
    const facets: Array<HeldPost> = heldFacets();

    await searchFor("timeout");
    await searchFor("deadlock");

    // Before the fix: each said why it failed, and stopped loading.
    await charts[0]!.fail("The chart could not be read");
    await facets[0]!.fail("The facets could not be read");

    expect(viewerProps.histogramError).toBeUndefined();
    expect(viewerProps.histogramLoading).toBe(true);
    expect(viewerProps.facetError).toBeUndefined();
    expect(viewerProps.facetLoading).toBe(true);

    await charts[1]!.answer({ buckets: bars(3) });
    await facets[1]!.answer({
      facets: { exceptionType: typeCounts("DeadlockError", 3) },
    });

    expect(viewerProps.histogramBuckets).toEqual(bars(3));
    expect(viewerProps.histogramLoading).toBe(false);
    expect(viewerProps.facetData["exceptionType"]).toEqual(
      typeCounts("DeadlockError", 3),
    );
    expect(viewerProps.facetLoading).toBe(false);
  });

  test("a change whose reads are held - a `@service:` token waiting for its names - drops the chart and facets reads still out for the list before it", async () => {
    await openAt("");
    const charts: Array<HeldPost> = heldCharts();
    const facets: Array<HeldPost> = heldFacets();

    await searchFor("timeout");
    expect(charts).toHaveLength(1);
    expect(facets).toHaveLength(1);

    // The new reads wait for the service names: none goes out.
    serviceListGate = defer();
    await searchFor("timeout @service:checkout-api");

    expect(charts).toHaveLength(1);
    expect(facets).toHaveLength(1);

    // Before the fix: the bars and the counts of every service.
    await charts[0]!.answer({ buckets: bars(12) });
    await facets[0]!.answer({
      facets: { exceptionType: typeCounts("TimeoutError", 12) },
    });

    expect(viewerProps.histogramBuckets).toEqual([]);
    expect(viewerProps.facetData["exceptionType"]).toBeUndefined();

    // The names are in: the new reads go out, for the one service, and land.
    await act(async () => {
      serviceListGate!.resolve();
    });
    await settle();

    expect(charts).toHaveLength(2);
    expect(charts[1]!.body["serviceIds"]).toEqual([SERVICE_ID]);
    expect(facets).toHaveLength(2);
    expect(facets[1]!.body["serviceIds"]).toEqual([SERVICE_ID]);

    await charts[1]!.answer({ buckets: bars(2) });
    await facets[1]!.answer({
      facets: { exceptionType: typeCounts("TimeoutError", 2) },
    });

    expect(viewerProps.histogramBuckets).toEqual(bars(2));
    expect(viewerProps.histogramLoading).toBe(false);
    expect(viewerProps.facetData["exceptionType"]).toEqual(
      typeCounts("TimeoutError", 2),
    );
    expect(viewerProps.facetLoading).toBe(false);
  });

  test("a row's Resolve, its write back after a filter change, reads the chart the filter shows, and the filter's own chart read back last never replaces it", async () => {
    const rows: Array<HeldListRead> = holdListReads();
    await openAt("");
    const clicked: TelemetryException = clickableRow();
    await rows[0]!.answer([clicked], 1);
    const charts: Array<HeldPost> = heldCharts();

    // Resolve, in the row's menu: its write is out.
    const resolve: HeldResolve = await resolveWithWriteHeld(clicked);

    // Meanwhile, a filter: the chart is read for it.
    await filterByType("TypeError");
    expect(
      charts.map((request: HeldPost): unknown => {
        return request.body["exceptionTypes"];
      }),
    ).toEqual([["TypeError"]]);

    // The write is back, and the chart is read again.
    await act(async () => {
      resolve.write.resolve();
    });
    await settle();

    expect(resolve.isDone()).toBe(true);
    // Before the fix: read again without the filter, as the chart it was clicked on.
    expect(
      charts.map((request: HeldPost): unknown => {
        return request.body["exceptionTypes"];
      }),
    ).toEqual([["TypeError"], ["TypeError"]]);

    await charts[1]!.answer({ buckets: bars(1) });
    // Before the fix: the bars from before Resolve.
    await charts[0]!.answer({ buckets: bars(5) });

    expect(viewerProps.histogramBuckets).toEqual(bars(1));
    expect(viewerProps.histogramLoading).toBe(false);
  });
});
