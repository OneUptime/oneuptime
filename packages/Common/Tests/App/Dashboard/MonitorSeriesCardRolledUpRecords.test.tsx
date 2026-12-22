/** @timezone UTC */

import "@testing-library/jest-dom";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import {
  cleanup,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import React from "react";
import { MemoryRouter } from "react-router-dom";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * A SERIES THAT AN INCIDENT OR ALERT STANDING FOR THE REST HOLDS SHOWS IT ON
 * THE SERIES CARD (#12680).
 *
 * One evaluation opens records of their own for at most 50 series of a
 * criteria, and one more that stands for the rest (#12327), keeping their
 * fingerprints. The card read the open records by their own series alone
 * (seriesFingerprint IN the listed series), so a series such a record stood
 * for showed none, though the monitor counted it as having one open. The
 * card asks the server now - POST /monitor/series-open-records, once for
 * each kind - and is answered each record with the listed series it is
 * open for. Rendered for real, the card and its hook, over the server's
 * stand-in.
 */

const postMock: MockFunction = getJestMockFunction();
const getListMock: MockFunction = getJestMockFunction();
let mockReadableKinds: Array<string> = ["Incident", "Alert"];

jest.mock("../../../UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      post: (...args: Array<unknown>): unknown => {
        return postMock(...args);
      },
    },
  };
});

// The card's old read: every list read here fails, so it showed nothing.
jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: (...args: Array<unknown>): unknown => {
        return getListMock(...args);
      },
      getCommonHeaders: (): Record<string, string> => {
        return {};
      },
    },
  };
});

jest.mock("../../../UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      getCurrentProjectId: (): unknown => {
        const { default: ObjectIDType } = jest.requireActual(
          "../../../Types/ObjectID",
        ) as { default: new (id: string) => unknown };
        return new ObjectIDType("12680000-0000-4000-8000-000000000000");
      },
    },
  };
});

jest.mock("../../../UI/Utils/PermissionGate", () => {
  return {
    __esModule: true,
    default: {
      check: (model: {
        constructor: { name: string };
      }): { isAllowed: boolean; disabledReason?: string | undefined } => {
        return mockReadableKinds.includes(model.constructor.name)
          ? { isAllowed: true }
          : {
              isAllowed: false,
              disabledReason: "You do not have permission to read these.",
            };
      },
    },
    ModelAction: {
      Create: "create",
      Read: "read",
      Update: "update",
      Delete: "delete",
    },
  };
});

import MonitorSeriesCard from "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/Overview/MonitorSeriesCard";
import PageMap from "../../../../App/FeatureSet/Dashboard/src/Utils/PageMap";
import RouteMap, {
  RouteUtil,
} from "../../../../App/FeatureSet/Dashboard/src/Utils/RouteMap";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import Route from "../../../Types/API/Route";
import { JSONObject } from "../../../Types/JSON";
import MonitorEvaluationSummary, {
  MonitorEvaluationSeriesRow,
  MonitorEvaluationSeriesValueKind,
} from "../../../Types/Monitor/MonitorEvaluationSummary";
import {
  MONITOR_SERIES_OPEN_RECORDS_PATH,
  MonitorSeriesOpenRecordJSON,
} from "../../../Types/Monitor/MonitorSeriesOpenRecords";
import ObjectID from "../../../Types/ObjectID";

const MONITOR_ID: ObjectID = new ObjectID(
  "12680000-0000-4000-8000-0000000000a1",
);
const OWN_INCIDENT_ID: string = "12680000-0000-4000-8000-0000000000d1";
const ROLLED_UP_INCIDENT_ID: string = "12680000-0000-4000-8000-0000000000d2";
const ROLLED_UP_ALERT_ID: string = "12680000-0000-4000-8000-0000000000e1";

interface PostedRequest {
  url: { toString: () => string };
  data: JSONObject;
}

// The pods the last check read, as the card lists them.
const PODS: Array<string> = ["pod-1", "pod-51", "pod-52", "pod-99"];

function summary(): MonitorEvaluationSummary {
  return {
    evaluatedAt: new Date("2026-12-04T09:00:00.000Z"),
    criteriaResults: [],
    events: [],
    series: {
      count: 3000,
      rows: PODS.map((pod: string): MonitorEvaluationSeriesRow => {
        return {
          fingerprint: `fingerprint-of-${pod}`,
          labels: { pod },
          valueKind: MonitorEvaluationSeriesValueKind.Metric,
          metCriteriaIds: [],
          value: 97,
          unit: "%",
        };
      }),
    },
  };
}

// What the server answers each kind with.
function arrange(answers: {
  Incident?: Array<MonitorSeriesOpenRecordJSON> | "fails" | undefined;
  Alert?: Array<MonitorSeriesOpenRecordJSON> | "fails" | undefined;
}): void {
  postMock.mockImplementation(async (...args: Array<unknown>) => {
    const request: PostedRequest = args[0] as PostedRequest;
    const kind: "Incident" | "Alert" = request.data["kind"] as
      | "Incident"
      | "Alert";
    const records: Array<MonitorSeriesOpenRecordJSON> | "fails" =
      answers[kind] || [];

    if (records === "fails") {
      return new HTTPErrorResponse(500, { error: "Server error." }, {});
    }

    return new HTTPResponse(
      200,
      { records: records as unknown as Array<JSONObject> },
      {},
    );
  });
}

function renderCard(): void {
  render(
    <MemoryRouter>
      <MonitorSeriesCard
        monitorId={MONITOR_ID}
        evaluationSummary={summary()}
        refreshToken="1"
      />
    </MemoryRouter>,
  );
}

// The row of the card that lists a pod.
function rowOf(pod: string): HTMLElement {
  const row: HTMLElement | null = screen
    .getAllByText(pod)[0]!
    .closest("tr") as HTMLElement | null;

  if (!row) {
    throw new Error(`No row lists ${pod}.`);
  }

  return row;
}

function hrefOf(kind: "Incident" | "Alert", id: string): string {
  return RouteUtil.populateRouteParams(
    RouteMap[
      kind === "Incident" ? PageMap.INCIDENT_VIEW : PageMap.ALERT_VIEW
    ] as Route,
    { modelId: new ObjectID(id) },
  ).toString();
}

afterEach(() => {
  cleanup();
  postMock.mockReset();
  getListMock.mockReset();
  mockReadableKinds = ["Incident", "Alert"];
});

describe("A series that a record standing for the rest holds, on the Series card (#12680)", () => {
  test("shows that incident's number, linked, as a series with its own incident shows its own", async () => {
    getListMock.mockImplementation(async () => {
      throw new Error("The card reads no list of records.");
    });
    arrange({
      Incident: [
        {
          _id: ROLLED_UP_INCIDENT_ID,
          number: "INC-7",
          fingerprints: ["fingerprint-of-pod-51", "fingerprint-of-pod-52"],
        },
        {
          _id: OWN_INCIDENT_ID,
          number: "INC-1",
          fingerprints: ["fingerprint-of-pod-1"],
        },
      ],
    });

    renderCard();

    const rolledUp: HTMLElement = await within(rowOf("pod-51")).findByRole(
      "link",
      { name: "Incident INC-7" },
    );
    expect(rolledUp.getAttribute("href")).toBe(
      hrefOf("Incident", ROLLED_UP_INCIDENT_ID),
    );

    expect(
      within(rowOf("pod-52"))
        .getByRole("link", { name: "Incident INC-7" })
        .getAttribute("href"),
    ).toBe(hrefOf("Incident", ROLLED_UP_INCIDENT_ID));

    // The same way as a series' own incident.
    expect(
      within(rowOf("pod-1"))
        .getByRole("link", { name: "Incident INC-1" })
        .getAttribute("href"),
    ).toBe(hrefOf("Incident", OWN_INCIDENT_ID));

    // A pod nothing is open for shows none.
    expect(within(rowOf("pod-99")).queryAllByRole("link")).toHaveLength(0);
    expect(within(rowOf("pod-1")).queryByText("Incident INC-7")).toBeNull();
  });

  test("asks once for each kind, for exactly the listed series, and reads no list of records", async () => {
    arrange({});

    renderCard();

    await waitFor(() => {
      expect(postMock).toHaveBeenCalledTimes(2);
    });

    const requests: Array<PostedRequest> = postMock.mock.calls.map(
      (call: Array<unknown>): PostedRequest => {
        return call[0] as PostedRequest;
      },
    );

    expect(
      requests.map((request: PostedRequest): unknown => {
        return request.data["kind"];
      }),
    ).toEqual(["Incident", "Alert"]);

    for (const request of requests) {
      expect(request.url.toString()).toMatch(
        new RegExp(`/monitor${MONITOR_SERIES_OPEN_RECORDS_PATH}$`),
      );
      expect(request.data["monitorId"]).toBe(MONITOR_ID.toString());
      expect(request.data["fingerprints"]).toEqual(
        PODS.map((pod: string): string => {
          return `fingerprint-of-${pod}`;
        }),
      );
    }

    expect(getListMock).not.toHaveBeenCalled();
  });

  test("an alert standing for the rest shows on each series it holds, though the incidents could not be read", async () => {
    arrange({
      Incident: "fails",
      Alert: [
        {
          _id: ROLLED_UP_ALERT_ID,
          number: "#31",
          fingerprints: ["fingerprint-of-pod-52", "fingerprint-of-pod-99"],
        },
      ],
    });

    renderCard();

    expect(
      (
        await within(rowOf("pod-99")).findByRole("link", { name: "Alert #31" })
      ).getAttribute("href"),
    ).toBe(hrefOf("Alert", ROLLED_UP_ALERT_ID));
    expect(
      within(rowOf("pod-52")).getByRole("link", { name: "Alert #31" }),
    ).toBeInTheDocument();
    expect(within(rowOf("pod-51")).queryAllByRole("link")).toHaveLength(0);
  });

  test("a reader who may not read alerts is not asked about them", async () => {
    mockReadableKinds = ["Incident"];
    arrange({});

    renderCard();

    await waitFor(() => {
      expect(postMock).toHaveBeenCalledTimes(1);
    });

    expect((postMock.mock.calls[0]![0] as PostedRequest).data["kind"]).toBe(
      "Incident",
    );
  });
});
