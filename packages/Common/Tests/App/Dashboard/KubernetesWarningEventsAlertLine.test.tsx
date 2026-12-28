import "@testing-library/jest-dom";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { cleanup, render, screen, waitFor } from "@testing-library/react";
import * as React from "react";
import { MemoryRouter } from "react-router-dom";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * Follow-up of #5201: the last line of a cluster's Events page says whether
 * its warnings raise alerts - and, when nothing alerts on them, offers the
 * cluster's Warning Events recommendation, selected, on its
 * Recommendations page. Rendered for real over a fake monitor list, which
 * the server's stand-in matches as the server does (#12433: the page asks
 * POST /monitor/kubernetes-warning-events-monitors, and reads no monitor's
 * steps itself).
 */

const getListMock: MockFunction = getJestMockFunction();
const postMock: MockFunction = getJestMockFunction();

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (key: string, opts?: { defaultValue?: string }): string => {
          return opts?.defaultValue ?? key;
        },
      };
    },
  };
});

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

jest.mock("../../../UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      getCurrentProjectId: (): unknown => {
        const { default: ObjectIDType } = jest.requireActual(
          "../../../Types/ObjectID",
        ) as { default: new (id: string) => unknown };
        return new ObjectIDType("aaaaaaaa-0000-4000-8000-000000000001");
      },
    },
  };
});

import { CARD_RULED_BODY_CLASS_NAME } from "../../../UI/Components/Card/CardSurface";
import KubernetesWarningEventsAlertLine, {
  KUBERNETES_WARNING_ALERTS_LINE_CLASS_NAME,
  KUBERNETES_WARNING_ALERTS_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Kubernetes/KubernetesWarningEventsAlertLine";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import { JSONObject } from "../../../Types/JSON";
import { buildKubernetesWarningEventsLogMonitor } from "../../../Types/Monitor/KubernetesEventAlertTemplates";
import {
  KUBERNETES_WARNING_EVENTS_MONITORS_PATH,
  findKubernetesWarningEventsMonitors,
} from "../../../Types/Monitor/KubernetesWarningEventsMonitors";
import MonitorStepLogMonitor from "../../../Types/Monitor/MonitorStepLogMonitor";
import MonitorSteps from "../../../Types/Monitor/MonitorSteps";
import MonitorStep from "../../../Types/Monitor/MonitorStep";
import MonitorType from "../../../Types/Monitor/MonitorType";
import ObjectID from "../../../Types/ObjectID";

const CLUSTER_ID: ObjectID = new ObjectID(
  "cccccccc-0000-4000-8000-000000000003",
);
const CLUSTER: string = "aks-prod-westeurope";

function logsMonitor(data: {
  id: string;
  name: string;
  logMonitor: MonitorStepLogMonitor;
  disabled?: boolean;
}): Monitor {
  const monitor: Monitor = new Monitor();
  monitor._id = data.id;
  monitor.name = data.name;
  monitor.monitorType = MonitorType.Logs;
  monitor.disableActiveMonitoring = data.disabled ?? false;

  const step: MonitorStep = new MonitorStep();
  step.data = { logMonitor: data.logMonitor } as MonitorStep["data"];

  const steps: MonitorSteps = new MonitorSteps();
  steps.data = {
    monitorStepsInstanceArray: [step],
    defaultMonitorStatusId: ObjectID.generate(),
  };
  monitor.monitorSteps = steps;

  return monitor;
}

// What the page sends, as API.post is handed it.
interface PostedRequest {
  url: { toString: () => string };
  data: JSONObject;
}

/*
 * The project's monitors, as the server's stand-in reads them: it matches
 * them as the server does (the shared matcher) and answers each match's id
 * and name, by name.
 */
function arrange(monitors: Array<Monitor>): void {
  postMock.mockImplementation(async (...args: Array<unknown>) => {
    const request: PostedRequest = args[0] as PostedRequest;
    const matched: Array<Monitor> = findKubernetesWarningEventsMonitors(
      monitors,
      String(request.data["clusterIdentifier"]),
    ).sort((a: Monitor, b: Monitor): number => {
      return (a.name || "").localeCompare(b.name || "");
    });

    return new HTTPResponse(
      200,
      {
        monitors: matched.map((monitor: Monitor): JSONObject => {
          return { _id: monitor._id!.toString(), name: monitor.name || "" };
        }),
      },
      {},
    );
  });
}

function renderLine(clusterIdentifier: string = CLUSTER): void {
  render(
    <MemoryRouter>
      <KubernetesWarningEventsAlertLine
        clusterId={CLUSTER_ID}
        clusterIdentifier={clusterIdentifier}
      />
    </MemoryRouter>,
  );
}

afterEach(() => {
  cleanup();
  jest.clearAllMocks();
});

describe("nothing alerts on the cluster's warnings", () => {
  test("offers to turn the warning alerts on, on the cluster's Recommendations with them selected", async () => {
    arrange([]);
    renderLine();

    const line: HTMLElement = await screen.findByTestId(
      KUBERNETES_WARNING_ALERTS_TEST_ID,
    );
    expect(line).toHaveTextContent(
      "Get an alert when Kubernetes reports a warning. Turn on warning alerts",
    );

    const link: HTMLElement = screen.getByTestId(
      `${KUBERNETES_WARNING_ALERTS_TEST_ID}-turn-on`,
    );
    const href: string = link.getAttribute("href") || "";
    const url: URL = new URL(href, "https://oneuptime.example.com");

    expect(url.pathname).toContain(
      `/kubernetes/${CLUSTER_ID.toString()}/recommendations`,
    );
    expect(url.searchParams.get("select")).toBe(
      "Kubernetes:k8s-warning-events",
    );
  });

  test("another cluster's alert, or one that is turned off, is not this cluster's", async () => {
    arrange([
      logsMonitor({
        id: "dddddddd-0000-4000-8000-000000000001",
        name: "Staging warnings",
        logMonitor: buildKubernetesWarningEventsLogMonitor("eks-staging"),
      }),
      logsMonitor({
        id: "dddddddd-0000-4000-8000-000000000002",
        name: "Paused warnings",
        logMonitor: buildKubernetesWarningEventsLogMonitor(CLUSTER),
        disabled: true,
      }),
    ]);
    renderLine();

    expect(
      await screen.findByTestId(`${KUBERNETES_WARNING_ALERTS_TEST_ID}-turn-on`),
    ).toBeInTheDocument();
    expect(screen.queryByText("Staging warnings")).not.toBeInTheDocument();
    expect(screen.queryByText("Paused warnings")).not.toBeInTheDocument();
  });
});

describe("a monitor alerts on the cluster's warnings", () => {
  test("names it, linked to its page, and offers nothing more", async () => {
    arrange([
      logsMonitor({
        id: "dddddddd-0000-4000-8000-000000000010",
        name: "aks-prod-westeurope - Warning Events",
        logMonitor: buildKubernetesWarningEventsLogMonitor(CLUSTER),
      }),
    ]);
    renderLine();

    const line: HTMLElement = await screen.findByTestId(
      KUBERNETES_WARNING_ALERTS_TEST_ID,
    );
    expect(line).toHaveTextContent(
      "Warnings raise alerts through aks-prod-westeurope - Warning Events.",
    );

    const link: HTMLElement = screen.getByTestId(
      `${KUBERNETES_WARNING_ALERTS_TEST_ID}-monitor`,
    );
    expect(
      new URL(link.getAttribute("href") || "", "https://oneuptime.example.com")
        .pathname,
    ).toContain("/monitors/dddddddd-0000-4000-8000-000000000010");
    expect(
      screen.queryByTestId(`${KUBERNETES_WARNING_ALERTS_TEST_ID}-turn-on`),
    ).not.toBeInTheDocument();
  });

  test("several: names the first by name and counts the rest", async () => {
    arrange([
      logsMonitor({
        id: "dddddddd-0000-4000-8000-000000000011",
        name: "OOM kills",
        logMonitor: {
          ...buildKubernetesWarningEventsLogMonitor(CLUSTER),
          attributes: {
            ...buildKubernetesWarningEventsLogMonitor(CLUSTER).attributes,
            "k8s.event.reason": "OOMKilling",
          },
        },
      }),
      logsMonitor({
        id: "dddddddd-0000-4000-8000-000000000012",
        name: "All warnings",
        logMonitor: buildKubernetesWarningEventsLogMonitor(CLUSTER),
      }),
    ]);
    renderLine();

    // The server answers them by name, as the page's own read sorted them.
    expect(
      await screen.findByTestId(KUBERNETES_WARNING_ALERTS_TEST_ID),
    ).toHaveTextContent(
      "Warnings raise alerts through All warnings and 1 other monitor.",
    );
  });
});

describe("what it reads, and when it says nothing", () => {
  test("asks the server once, with the cluster's identifier, and reads no monitor's steps (#12433)", async () => {
    arrange([]);
    renderLine();

    await screen.findByTestId(KUBERNETES_WARNING_ALERTS_TEST_ID);

    expect(postMock).toHaveBeenCalledTimes(1);
    const request: PostedRequest = postMock.mock.calls[0]![0] as PostedRequest;
    expect(request.url.toString()).toMatch(
      new RegExp(`/monitor${KUBERNETES_WARNING_EVENTS_MONITORS_PATH}$`),
    );
    expect(request.data).toEqual({ clusterIdentifier: CLUSTER });
    // The monitors and their steps stay on the server.
    expect(getListMock).not.toHaveBeenCalled();
  });

  test("a monitor the server names is linked by its id and named by its name, whatever else it holds", async () => {
    postMock.mockImplementation(async () => {
      return new HTTPResponse(
        200,
        {
          monitors: [
            {
              _id: "dddddddd-0000-4000-8000-000000000020",
              name: "Night shift",
            },
            { _id: "not-an-id", name: "Dropped" },
          ],
        },
        {},
      );
    });
    renderLine();

    const link: HTMLElement = await screen.findByTestId(
      `${KUBERNETES_WARNING_ALERTS_TEST_ID}-monitor`,
    );
    expect(link).toHaveTextContent("Night shift");
    expect(
      new URL(link.getAttribute("href") || "", "https://oneuptime.example.com")
        .pathname,
    ).toContain("/monitors/dddddddd-0000-4000-8000-000000000020");
    // An entry that is not a monitor is not counted as another.
    expect(
      screen.getByTestId(KUBERNETES_WARNING_ALERTS_TEST_ID),
    ).toHaveTextContent("Warnings raise alerts through Night shift.");
  });

  test("a read that fails - no permission, no network - draws nothing", async () => {
    postMock.mockImplementation(async () => {
      return new HTTPErrorResponse(
        403,
        {
          error: "You do not have permission to read this project's monitors.",
        },
        {},
      );
    });
    renderLine();

    await waitFor(() => {
      expect(postMock).toHaveBeenCalledTimes(1);
    });
    await new Promise((resolve: (value: unknown) => void) => {
      setTimeout(resolve, 0);
    });

    expect(
      screen.queryByTestId(KUBERNETES_WARNING_ALERTS_TEST_ID),
    ).not.toBeInTheDocument();
  });

  test("no cluster identifier yet: reads nothing and draws nothing", async () => {
    arrange([]);
    renderLine("");

    await new Promise((resolve: (value: unknown) => void) => {
      setTimeout(resolve, 0);
    });

    expect(postMock).not.toHaveBeenCalled();
    expect(getListMock).not.toHaveBeenCalled();
    expect(
      screen.queryByTestId(KUBERNETES_WARNING_ALERTS_TEST_ID),
    ).not.toBeInTheDocument();
  });
});

/*
 * #5298's UI review: the line sat 6px under the events list's pager, in the
 * pager's grey, and read as part of it. It is the card's footer now, under
 * the pager, in either state: a rule across the card as the pager's own,
 * the card's padding, ending the card as the pager did.
 */
describe("the Events card's footer, under the pager", () => {
  function classesOf(element: HTMLElement): Array<string> {
    return element.className.split(" ").filter(Boolean);
  }

  // The card's ruled body (CardSurface) and the line's own classes.
  const DRAWN: Array<string> = [
    ...CARD_RULED_BODY_CLASS_NAME.split(" "),
    ...KUBERNETES_WARNING_ALERTS_LINE_CLASS_NAME.split(" "),
  ];

  test("its edges are the card's ruled body: a rule across the card in the pager's grey, the card's end", () => {
    const ruled: Array<string> = CARD_RULED_BODY_CLASS_NAME.split(" ");

    expect(ruled).toEqual(
      expect.arrayContaining([
        "-mx-5",
        "md:-mx-6",
        "-mb-6",
        "border-t",
        "border-gray-200",
      ]),
    );
  });

  test("its own classes: right under the pager, the card's padding, no box", () => {
    const classes: Array<string> =
      KUBERNETES_WARNING_ALERTS_LINE_CLASS_NAME.split(" ");

    // Right under the pager (which ends its card, -mb-6).
    expect(classes).toEqual(expect.arrayContaining(["mt-6", "py-3"]));
    // Its words where the pager's start: the card's padding.
    expect(classes).toEqual(expect.arrayContaining(["px-5", "md:px-6"]));
    // Its words and icon side by side, the icon on the first line.
    expect(classes).toEqual(
      expect.arrayContaining(["flex", "items-start", "gap-2"]),
    );
    /*
     * A line, not a box: no background, no rounded border of its own, and
     * no edges of its own - CardSurface gives them.
     */
    for (const className of classes) {
      expect(className).not.toMatch(
        /^(bg-|rounded|shadow|border|-mx-|md:-mx-|-mb-)/,
      );
    }
  });

  test("offering to turn the alerts on, it is drawn that way", async () => {
    arrange([]);
    renderLine();

    const line: HTMLElement = await screen.findByTestId(
      KUBERNETES_WARNING_ALERTS_TEST_ID,
    );
    expect(classesOf(line)).toEqual(DRAWN);
  });

  test("naming the monitor that alerts, it is drawn the same way", async () => {
    arrange([
      logsMonitor({
        id: "dddddddd-0000-4000-8000-000000000011",
        name: "AKS Production - Warning Events",
        logMonitor: buildKubernetesWarningEventsLogMonitor(CLUSTER),
      }),
    ]);
    renderLine();

    const monitorLink: HTMLElement = await screen.findByTestId(
      KUBERNETES_WARNING_ALERTS_TEST_ID + "-monitor",
    );
    expect(monitorLink).toHaveTextContent("AKS Production - Warning Events");
    expect(
      classesOf(screen.getByTestId(KUBERNETES_WARNING_ALERTS_TEST_ID)),
    ).toEqual(DRAWN);
  });
});
