import "@testing-library/jest-dom";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import React from "react";
import { MemoryRouter } from "react-router-dom";
import { JSONObject } from "../../../Types/JSON";
import { FleetLogLevelFilter } from "../../../Types/Fleet/FleetLog";
import { FleetRole } from "../../../Types/Fleet/FleetRole";
import DiagnosticLogs from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/DiagnosticLogs";
import {
  DEFAULT_FLEET_LOG_FILTERS,
  fleetLogFiltersToQuery,
} from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/FleetLogLines";

/*
 * ONEUPTIME HEALTH > DIAGNOSTIC LOGS SHOWS EVERY ONEUPTIME PROCESS'S
 * WARNINGS AND ERRORS (#12827).
 *
 * Each line says which process and which replica (its pod or container)
 * wrote it, and the reference of the request it was written in; an
 * error's stack folds under it. A filter or a search asks the server again
 * for the processes' lines alone. Opened from an error's "Open the
 * matching log lines", the page searches that reference at once. When
 * Valkey cannot be read, it says the lines are only those of the app
 * process that answered.
 */

const mockApiGet: jest.Mock = jest.fn();

jest.mock("../../../UI/Utils/API/API", () => {
  const ErrorResponse: typeof import("../../../Types/API/HTTPErrorResponse").default =
    (
      jest.requireActual("../../../Types/API/HTTPErrorResponse") as {
        default: typeof import("../../../Types/API/HTTPErrorResponse").default;
      }
    ).default;

  return {
    __esModule: true,
    default: {
      get: (...args: Array<unknown>): unknown => {
        return mockApiGet(...args);
      },
      getFriendlyMessage: (err: unknown): string => {
        return err instanceof ErrorResponse ? err.message : String(err);
      },
    },
  };
});

const STACK: string =
  "Error: Twilio answered 503\n    at send (Sms.ts:10:5)\n    at notify (Notify.ts:4:2)";

const application: (patch?: JSONObject) => JSONObject = (
  patch?: JSONObject,
): JSONObject => {
  return {
    source: "fleet",
    count: 2,
    isTruncated: false,
    keptForHours: 24,
    answeredBy: { role: "app", replica: "oneuptime-app-6f7-q2" },
    unavailableReason: null,
    replicas: [
      { role: "worker", replica: "oneuptime-worker-7d9f8-abcde" },
      { role: "probe", replica: "oneuptime-probe-1-6c9d" },
    ],
    entries: [
      {
        id: "worker-1764849598000-0",
        time: "2026-12-04T11:59:58.000Z",
        level: "ERROR",
        role: "worker",
        replica: "oneuptime-worker-7d9f8-abcde",
        reference: "1a2b3c4d",
        message: "Could not send the SMS for incident 42",
        stack: STACK,
      },
      {
        id: "probe-1764849590000-0",
        time: "2026-12-04T11:59:50.000Z",
        level: "WARN",
        role: "probe",
        replica: "oneuptime-probe-1-6c9d",
        reference: null,
        message: "A check took longer than its interval.",
        stack: null,
      },
    ],
    ...patch,
  };
};

const answer: (data: JSONObject) => { data: JSONObject } = (
  data: JSONObject,
): { data: JSONObject } => {
  return { data };
};

const everyLog: (patch?: JSONObject) => { data: JSONObject } = (
  patch?: JSONObject,
): { data: JSONObject } => {
  return answer({
    application: application(patch),
    postgres: {},
    clickhouse: {},
    redis: {},
    containerLogsNote: "",
  });
};

// The address each request asked.
const askedUrls: () => Array<string> = (): Array<string> => {
  return mockApiGet.mock.calls.map((call: Array<unknown>): string => {
    return String((call[0] as { url: unknown }).url);
  });
};

const renderLogs: () => void = (): void => {
  render(
    <MemoryRouter>
      <DiagnosticLogs />
    </MemoryRouter>,
  );
};

beforeEach(() => {
  mockApiGet.mockReset();
  mockApiGet.mockResolvedValue(everyLog());
  window.history.replaceState({}, "", "/admin/health/logs");
});

afterEach(() => {
  cleanup();
});

describe("Diagnostic Logs' lines of every process", () => {
  test("each line says its process, its replica and its reference, and folds its stack under it", async () => {
    renderLogs();
    fireEvent.click(screen.getByRole("button", { name: "Load logs" }));

    await waitFor(() => {
      expect(screen.getAllByTestId("fleet-log-line")).toHaveLength(2);
    });

    const [workerLine, probeLine] = screen.getAllByTestId("fleet-log-line");

    expect(
      within(workerLine!).getByTestId("fleet-log-line-role"),
    ).toHaveTextContent("Worker");
    expect(
      within(workerLine!).getByTestId("fleet-log-line-replica"),
    ).toHaveTextContent("oneuptime-worker-7d9f8-abcde");
    expect(workerLine).toHaveTextContent(
      "Could not send the SMS for incident 42",
    );
    expect(workerLine).toHaveTextContent("Reference 1a2b3c4d");

    const stack: HTMLElement = within(workerLine!).getByTestId(
      "fleet-log-line-stack",
    );

    expect(stack.textContent).toBe(STACK);
    expect(stack.closest("details")).not.toBeNull();
    expect(stack.closest("details")!.hasAttribute("open")).toBe(false);

    expect(
      within(probeLine!).getByTestId("fleet-log-line-role"),
    ).toHaveTextContent("Global probes");
    expect(
      within(probeLine!).getByTestId("fleet-log-line-replica"),
    ).toHaveTextContent("oneuptime-probe-1-6c9d");
    expect(
      within(probeLine!).queryByTestId("fleet-log-line-stack"),
    ).not.toBeInTheDocument();
    expect(probeLine).not.toHaveTextContent("Reference");

    expect(askedUrls()[0]).toContain("/admin/health/logs?");
    expect(askedUrls()[0]).toContain("level=warnings");
    expect(askedUrls()[0]).toContain("minutes=1440");
    expect(askedUrls()[0]).not.toContain("part=application");
  });

  test("a search asks the server again for the processes' lines alone", async () => {
    renderLogs();
    fireEvent.click(screen.getByRole("button", { name: "Load logs" }));

    await waitFor(() => {
      expect(screen.getAllByTestId("fleet-log-line")).toHaveLength(2);
    });

    mockApiGet.mockResolvedValue(
      answer({
        application: application({
          count: 1,
          entries: [(application()["entries"] as Array<JSONObject>)[0]!],
        }),
      }),
    );

    fireEvent.change(screen.getByTestId("fleet-log-search"), {
      target: { value: " Twilio & SMS " },
    });
    fireEvent.click(screen.getByTestId("fleet-log-search-button"));

    await waitFor(() => {
      expect(screen.getAllByTestId("fleet-log-line")).toHaveLength(1);
    });

    expect(askedUrls()).toHaveLength(2);
    expect(askedUrls()[1]).toContain("part=application");
    expect(askedUrls()[1]).toContain(
      `search=${encodeURIComponent("Twilio & SMS")}`,
    );
    // The other surfaces are kept as they were read.
    expect(screen.getByTestId("fleet-log-lines")).toBeInTheDocument();
  });

  test("opened for an error's reference, it searches that reference's lines at once", async () => {
    window.history.replaceState(
      {},
      "",
      "/admin/health/logs?reference=1A2B3C4D",
    );

    renderLogs();

    await waitFor(() => {
      expect(mockApiGet).toHaveBeenCalledTimes(1);
    });
    await waitFor(() => {
      expect(screen.getAllByTestId("fleet-log-line")).toHaveLength(2);
    });

    expect(askedUrls()[0]).toContain("search=1a2b3c4d");
    expect(screen.getByTestId("fleet-log-search")).toHaveValue("1a2b3c4d");
  });

  test("a reference that is not one opens the page as it always did", () => {
    window.history.replaceState(
      {},
      "",
      "/admin/health/logs?reference=not-a-reference",
    );

    renderLogs();

    expect(mockApiGet).not.toHaveBeenCalled();
    expect(
      screen.getByRole("button", { name: "Load logs" }),
    ).toBeInTheDocument();
  });

  test("when Valkey cannot be read, it says the lines are only the answering process's", async () => {
    mockApiGet.mockResolvedValue(
      everyLog({
        source: "this-process",
        unavailableReason: "Valkey is not connected.",
        replicas: [{ role: "app", replica: "oneuptime-app-6f7-q2" }],
      }),
    );

    renderLogs();
    fireEvent.click(screen.getByRole("button", { name: "Load logs" }));

    await waitFor(() => {
      expect(
        screen.getByTestId("fleet-log-this-process-only"),
      ).toHaveTextContent("oneuptime-app-6f7-q2");
    });
  });

  test("a server without Valkey says whose lines they are, not that something failed", async () => {
    mockApiGet.mockResolvedValue(
      everyLog({
        source: "this-process",
        unavailableReason: null,
        answeredBy: { role: "app", replica: "oneuptime-app" },
      }),
    );

    renderLogs();
    fireEvent.click(screen.getByRole("button", { name: "Load logs" }));

    await waitFor(() => {
      expect(screen.getByTestId("fleet-log-without-valkey")).toHaveTextContent(
        "This OneUptime runs without Valkey, so these are the warnings and errors oneuptime-app logged since it started, and those its global probes sent it.",
      );
    });
    expect(
      screen.queryByTestId("fleet-log-this-process-only"),
    ).not.toBeInTheDocument();
  });

  test("the Valkey tab says that the server runs without one, and only of one that does not answer that it is not reachable", async () => {
    const valkeyTab: (redis: JSONObject) => Promise<void> = async (
      redis: JSONObject,
    ): Promise<void> => {
      const logs: { data: JSONObject } = everyLog();
      mockApiGet.mockResolvedValue(answer({ ...logs.data, redis }));
      renderLogs();
      fireEvent.click(screen.getByRole("button", { name: "Load logs" }));
      fireEvent.click(await screen.findByRole("button", { name: "Valkey" }));
    };

    await valkeyTab({ connected: false, configured: false });
    expect(
      await screen.findByText("This OneUptime runs without Valkey."),
    ).toBeInTheDocument();

    cleanup();
    await valkeyTab({ connected: false });
    expect(
      await screen.findByText("Valkey is not reachable from this instance."),
    ).toBeInTheDocument();
  });

  test("no line matching says so", async () => {
    mockApiGet.mockResolvedValue(everyLog({ count: 0, entries: [] }));

    renderLogs();
    fireEvent.click(screen.getByRole("button", { name: "Load logs" }));

    await waitFor(() => {
      expect(screen.getByTestId("fleet-log-no-lines")).toHaveTextContent(
        "No lines match these filters.",
      );
    });
  });
});

describe("fleetLogFiltersToQuery", () => {
  test("says each filter as the logs route reads it, each value encoded", () => {
    expect(fleetLogFiltersToQuery(DEFAULT_FLEET_LOG_FILTERS)).toEqual({
      level: "warnings",
      minutes: "1440",
    });

    expect(
      fleetLogFiltersToQuery({
        level: FleetLogLevelFilter.Errors,
        role: FleetRole.TelemetryWriter,
        replica: "oneuptime telemetry/0",
        minutes: 60,
        search: "  a&b=c  ",
      }),
    ).toEqual({
      level: "errors",
      minutes: "60",
      role: "telemetry-writer",
      replica: "oneuptime%20telemetry%2F0",
      search: "a%26b%3Dc",
    });
  });
});
