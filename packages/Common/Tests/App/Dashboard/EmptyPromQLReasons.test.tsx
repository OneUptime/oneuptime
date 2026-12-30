// UX rule: Docs/ux/README.md#empty-states-and-suggestions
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
  RenderResult,
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import * as React from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * The note under a query that came back empty (issue #22007), where it is
 * written: a widget's settings, the Metrics page's PromQL tab and a monitor's
 * form. It says every reason, and a metric it suggests is one press away.
 */

const postMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      post: (...args: Array<any>) => {
        return postMock(...args);
      },
    },
  };
});

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getCommonHeaders: () => {
        return {};
      },
    },
  };
});

jest.mock("../../../UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      getCurrentProjectId: () => {
        return "10000000-0000-4000-8000-000000022007";
      },
    },
  };
});

import EmptyPromQLReasons, {
  EMPTY_PROMQL_REASONS_TEST_ID,
  SUGGESTED_METRIC_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Metrics/PromQL/EmptyPromQLReasons";
import { EmptyPromQLQuery } from "../../../../App/FeatureSet/Dashboard/src/Utils/EmptyPromQLQuery";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import { JSONObject } from "../../../Types/JSON";

const UNKNOWN: JSONObject = {
  kind: "UnknownMetric",
  metric: "http_requsts_total",
  suggestions: ["http_requests_total", "http_request_size_bytes"],
};

const MISSING: JSONObject = {
  kind: "MissingLabels",
  metric: "up",
  missing: ["env"],
  labels: ["job", "instance"],
  moreLabels: 0,
};

// Each test asks about a run of its own, as what is said of one is kept.
let run: number = 0;

const emptyQuery: (
  query: string,
  more?: Partial<EmptyPromQLQuery>,
) => EmptyPromQLQuery = (
  query: string,
  more?: Partial<EmptyPromQLQuery>,
): EmptyPromQLQuery => {
  return {
    query,
    startDate: new Date("2026-12-29T09:00:00.000Z"),
    endDate: new Date("2026-12-29T10:00:00.000Z"),
    run,
    ...more,
  };
};

const answerWith: (...reasons: Array<JSONObject>) => void = (
  ...reasons: Array<JSONObject>
): void => {
  postMock.mockImplementation(async () => {
    return new HTTPResponse<JSONObject>(200, { reasons }, {});
  });
};

const settle: () => Promise<void> = async (): Promise<void> => {
  await act(async () => {
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 0);
    });
  });
};

const note: () => HTMLElement = (): HTMLElement => {
  return screen.getByTestId(EMPTY_PROMQL_REASONS_TEST_ID);
};

beforeEach(() => {
  run += 1;
  postMock.mockReset();
  answerWith(UNKNOWN);
});

afterEach(() => {
  cleanup();
});

describe("the note under an empty query", () => {
  test("says every reason, each on a line of its own", async () => {
    answerWith(UNKNOWN, MISSING);

    const query: string = 'rate(http_requsts_total[5m]) / up{env="prod"}';

    render(
      <EmptyPromQLReasons
        query={emptyQuery(query)}
        writtenQuery={query}
        onQueryCorrected={getJestMockFunction()}
      />,
    );

    await waitFor(() => {
      expect(note()).toBeInTheDocument();
    });

    const lines: Array<string | null> = Array.from(
      note().querySelectorAll("p"),
    ).map((line: Element): string | null => {
      return line.textContent;
    });

    expect(lines).toEqual([
      "There is no metric called http_requsts_total. Did you mean http_requests_total http_request_size_bytes?",
      "up has no label env. It has job, instance.",
    ]);
    // It is told to a screen reader when it comes, without taking the focus.
    expect(note()).toHaveAttribute("role", "status");
  });

  test("is not there for a query with results, and while nothing is known", async () => {
    const result: RenderResult = render(
      <EmptyPromQLReasons
        query={null}
        writtenQuery="up"
        onQueryCorrected={getJestMockFunction()}
      />,
    );

    await settle();
    expect(postMock).not.toHaveBeenCalled();
    expect(result.container).toBeEmptyDOMElement();

    let tell: (reasons: Array<JSONObject>) => void = (): void => {
      // Set when it is asked.
    };

    postMock.mockImplementation(() => {
      return new Promise((resolve: (value: unknown) => void) => {
        tell = (reasons: Array<JSONObject>): void => {
          resolve(new HTTPResponse<JSONObject>(200, { reasons }, {}));
        };
      });
    });
    result.rerender(
      <EmptyPromQLReasons
        query={emptyQuery("up")}
        writtenQuery="up"
        onQueryCorrected={getJestMockFunction()}
      />,
    );
    await settle();
    expect(postMock).toHaveBeenCalledTimes(1);
    expect(result.container).toBeEmptyDOMElement();

    await act(async () => {
      tell([]);
    });
    // Nothing to tell is nothing said.
    expect(result.container).toBeEmptyDOMElement();
  });

  test("a metric it suggests is put into the query in the place of the one that is not there", async () => {
    const onQueryCorrected: MockFunction = getJestMockFunction();
    const query: string =
      'sum by (job) (rate(http_requsts_total{path="/http_requsts_total"}[5m]))';

    render(
      <EmptyPromQLReasons
        query={emptyQuery(query)}
        writtenQuery={query}
        onQueryCorrected={onQueryCorrected as any}
      />,
    );

    await waitFor(() => {
      expect(screen.getAllByTestId(SUGGESTED_METRIC_TEST_ID)).toHaveLength(2);
    });

    fireEvent.click(
      screen.getByRole("button", { name: "http_requests_total" }),
    );

    expect(onQueryCorrected).toHaveBeenCalledTimes(1);
    expect(onQueryCorrected).toHaveBeenCalledWith(
      'sum by (job) (rate(http_requests_total{path="/http_requsts_total"}[5m]))',
    );
  });

  test("a query that names its metric by a variable has no name to change: the names are words", async () => {
    render(
      <EmptyPromQLReasons
        query={emptyQuery("rate(http_requsts_total[5m])")}
        writtenQuery="rate({{metric}}[5m])"
        onQueryCorrected={getJestMockFunction()}
      />,
    );

    await waitFor(() => {
      expect(note()).toHaveTextContent(
        "Did you mean http_requests_total, http_request_size_bytes?",
      );
    });
    expect(screen.queryAllByRole("button")).toEqual([]);
  });

  test("what a query is written with stands apart from the words, and reads from the left", async () => {
    answerWith(MISSING);
    render(
      <EmptyPromQLReasons
        query={emptyQuery('up{env="prod"}')}
        writtenQuery='up{env="prod"}'
        onQueryCorrected={getJestMockFunction()}
      />,
    );

    await waitFor(() => {
      expect(note()).toBeInTheDocument();
    });

    const code: Array<HTMLElement> = Array.from(
      note().querySelectorAll<HTMLElement>(".font-mono"),
    );

    expect(
      code.map((part: HTMLElement): string | null => {
        return part.textContent;
      }),
    ).toEqual(["up", "env", "job, instance"]);

    for (const part of code) {
      expect(part).toHaveAttribute("dir", "ltr");
    }
  });

  test("a table's query is told of the end of the time range", async () => {
    answerWith({ kind: "NoData", metric: "up" });
    render(
      <EmptyPromQLReasons
        query={emptyQuery("up", { isInstant: true })}
        writtenQuery="up"
        onQueryCorrected={getJestMockFunction()}
      />,
    );

    await waitFor(() => {
      expect(note()).toHaveTextContent(
        "up exists, but has no data at the end of this time range.",
      );
    });
  });

  test("a query that is run next is not told what was said of the last", async () => {
    const result: RenderResult = render(
      <EmptyPromQLReasons
        query={emptyQuery("http_requsts_total")}
        writtenQuery="http_requsts_total"
        onQueryCorrected={getJestMockFunction()}
      />,
    );

    await waitFor(() => {
      expect(note()).toHaveTextContent("There is no metric called");
    });

    // The answer for the next one takes its time.
    postMock.mockImplementation(() => {
      return new Promise(() => {
        // Never.
      });
    });
    result.rerender(
      <EmptyPromQLReasons
        query={emptyQuery("up == 2")}
        writtenQuery="up == 2"
        onQueryCorrected={getJestMockFunction()}
      />,
    );
    await settle();

    expect(result.container).toBeEmptyDOMElement();
  });
});
