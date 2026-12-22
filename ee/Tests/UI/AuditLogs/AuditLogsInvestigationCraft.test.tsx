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
  waitFor,
  within,
} from "@testing-library/react";
import * as React from "react";
import { MemoryRouter } from "react-router-dom";
import getJestMockFunction, { MockFunction } from "Common/Tests/MockType";

let billingEnabledForTest: boolean = false;

jest.mock("Common/UI/Config", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "Common/UI/Config",
  ) as Record<string, unknown>;
  const mocked: Record<string, unknown> = { ...actual };
  Object.defineProperty(mocked, "BILLING_ENABLED", {
    get: (): boolean => {
      return billingEnabledForTest;
    },
  });
  return mocked;
});

const mockLicenseFetch: MockFunction = getJestMockFunction();

jest.mock("Common/UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      fetch: (...args: Array<unknown>): unknown => {
        return mockLicenseFetch(...args);
      },
      getFriendlyMessage: (): string => {
        return "";
      },
    },
  };
});

type CapturedColumn = {
  title: string;
  getElement?: ((item: AuditLog) => React.ReactElement) | undefined;
};

type CapturedTableProps = {
  query?: Record<string, unknown>;
  topContent?: React.ReactElement | undefined;
  onFetchSuccess?:
    | ((items: Array<AuditLog>, total: number) => void)
    | undefined;
  columns?: Array<CapturedColumn>;
  filters?: Array<{ title: string; field: Record<string, boolean> }>;
};

let capturedTableProps: CapturedTableProps | null = null;
const getItemMock: MockFunction = getJestMockFunction();

jest.mock("Common/UI/Components/ModelTable/AnalyticsModelTable", () => {
  return {
    __esModule: true,
    default: (props: CapturedTableProps): React.ReactElement => {
      capturedTableProps = props;
      const react: typeof React = jest.requireActual("react") as typeof React;
      return react.createElement(
        "div",
        { "data-testid": "audit-logs-analytics-table" },
        props.topContent || null,
      );
    },
  };
});

jest.mock("Common/UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getItem: (...args: Array<unknown>): unknown => {
        return getItemMock(...args);
      },
    },
  };
});

import AuditLogsTable from "../../../Dashboard/AuditLogs/AuditLogsTable";
import AuditLogChangesModal from "../../../Dashboard/AuditLogs/AuditLogChangesModal";
import {
  formatAuditLogsAsCsv,
  formatAuditLogsAsJson,
} from "@oneuptime/dashboard/Components/AuditLogs/AuditLogsTableUtils";
import AuditLog from "Common/Models/AnalyticsModels/AuditLog";
import Project from "Common/Models/DatabaseModels/Project";
import AuditLogAction from "Common/Types/AuditLog/AuditLogAction";
import Route from "Common/Types/API/Route";
import ObjectID from "Common/Types/ObjectID";
import Clipboard from "Common/UI/Utils/Clipboard";
import ProjectUtil from "Common/UI/Utils/Project";

const PROJECT_ID: ObjectID = new ObjectID(
  "12003000-0000-4000-8000-000000000099",
);
const USER_ID: ObjectID = new ObjectID("12003000-0000-4000-8000-000000000111");
const API_KEY_ID: ObjectID = new ObjectID(
  "12003000-0000-4000-8000-000000000222",
);
const WORKFLOW_ID: ObjectID = new ObjectID(
  "12003000-0000-4000-8000-000000000333",
);

describe("Audit Logs Investigation Craft (#12003)", () => {
  beforeEach(() => {
    capturedTableProps = null;
    billingEnabledForTest = false;
    mockLicenseFetch.mockResolvedValue({
      isSuccess: (): boolean => {
        return true;
      },
      data: { status: "valid", licenseValid: true },
    });
    const project: Project = new Project();
    project._id = PROJECT_ID.toString();
    project.enableAuditLogs = true;
    getItemMock.mockResolvedValue(project);
    jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);
    jest.spyOn(Clipboard, "copyToClipboard").mockResolvedValue(true);
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
  });

  test("renders clickable Actor links (User, API Key, Workflow, MCP) and Filter by this actor button", async () => {
    render(
      <MemoryRouter>
        <AuditLogsTable title="Audit Logs" description="Project audit trail" />
      </MemoryRouter>,
    );

    await waitFor(() => {
      expect(capturedTableProps).not.toBeNull();
    });

    const actorCol: CapturedColumn | undefined =
      capturedTableProps?.columns?.find((c: CapturedColumn): boolean => {
        return c.title === "Actor";
      });
    expect(actorCol?.getElement).toBeDefined();

    // User with MCP client
    const userEntry: AuditLog = new AuditLog();
    userEntry.userType = "User";
    userEntry.userId = USER_ID;
    userEntry.userName = "Ada Lovelace";
    userEntry.userEmail = "ada@example.com";
    userEntry.mcpClientName = "Claude Code";

    const userRender: RenderResult = render(
      <MemoryRouter>{actorCol!.getElement!(userEntry)}</MemoryRouter>,
    );
    expect(
      userRender.getByRole("link", { name: "Ada Lovelace" }),
    ).toHaveAttribute(
      "href",
      `/dashboard/${PROJECT_ID.toString()}/users/${USER_ID.toString()}`,
    );
    expect(userRender.getByTestId("audit-actor-credential")).toHaveAttribute(
      "href",
      `/dashboard/${PROJECT_ID.toString()}/settings/mcp-server`,
    );

    // Clicking "Filter by this actor" updates query & displays active actor chip.
    fireEvent.click(userRender.getByTestId("audit-log-filter-by-actor"));
    await waitFor(() => {
      expect(capturedTableProps?.query?.["userId"]).toEqual(USER_ID);
    });
    expect(
      screen.getByTestId("audit-log-active-actor-filter"),
    ).toHaveTextContent("Actor: Ada Lovelace");

    userRender.unmount();

    // API Key actor link
    const apiEntry: AuditLog = new AuditLog();
    apiEntry.userType = "API";
    apiEntry.apiKeyId = API_KEY_ID;
    apiEntry.apiKeyName = "CI Deploy Key";
    const apiRender: RenderResult = render(
      <MemoryRouter>{actorCol!.getElement!(apiEntry)}</MemoryRouter>,
    );
    expect(
      apiRender.getByRole("link", { name: "CI Deploy Key" }),
    ).toHaveAttribute(
      "href",
      `/dashboard/${PROJECT_ID.toString()}/settings/api-keys/${API_KEY_ID.toString()}`,
    );
    apiRender.unmount();

    // Workflow actor link
    const wfEntry: AuditLog = new AuditLog();
    wfEntry.userType = "Workflow";
    wfEntry.workflowId = WORKFLOW_ID;
    wfEntry.workflowName = "Auto Escalate";
    const wfRender: RenderResult = render(
      <MemoryRouter>{actorCol!.getElement!(wfEntry)}</MemoryRouter>,
    );
    expect(
      wfRender.getByRole("link", { name: "Auto Escalate" }),
    ).toHaveAttribute(
      "href",
      `/dashboard/${PROJECT_ID.toString()}/workflows/${WORKFLOW_ID.toString()}`,
    );
    wfRender.unmount();
  });

  test("quick presets update query cleanly and User Type filter is declared", async () => {
    render(
      <MemoryRouter>
        <AuditLogsTable title="Audit Logs" description="Project audit trail" />
      </MemoryRouter>,
    );

    await waitFor(() => {
      expect(capturedTableProps).not.toBeNull();
    });

    expect(
      capturedTableProps?.filters?.some((f: { title?: string }): boolean => {
        return f.title === "User Type";
      }),
    ).toBe(true);

    // Deletes preset
    fireEvent.click(screen.getByTestId("audit-log-preset-deletes"));
    await waitFor(() => {
      expect(capturedTableProps?.query?.["action"]).toBe(AuditLogAction.Delete);
    });

    // Auth & Sessions preset
    fireEvent.click(screen.getByTestId("audit-log-preset-auth"));
    await waitFor(() => {
      expect(capturedTableProps?.query?.["action"]).toBeDefined();
    });

    // API & Automation preset
    fireEvent.click(screen.getByTestId("audit-log-preset-api-automation"));
    await waitFor(() => {
      expect(capturedTableProps?.query?.["userType"]).toBeDefined();
    });

    // Last 24h preset
    fireEvent.click(screen.getByTestId("audit-log-preset-last-24h"));
    await waitFor(() => {
      expect(capturedTableProps?.query?.["createdAt"]).toBeDefined();
    });

    // Back to All clears preset constraints
    fireEvent.click(screen.getByTestId("audit-log-preset-all"));
    await waitFor(() => {
      expect(capturedTableProps?.query?.["createdAt"]).toBeUndefined();
      expect(capturedTableProps?.query?.["action"]).toBeUndefined();
    });
  });

  test("formats CSV safely (formula escaping) and JSON for on-demand export", () => {
    const entry: AuditLog = new AuditLog();
    entry._id = new ObjectID("12003000-0000-4000-8000-000000000999");
    entry.action = AuditLogAction.Update;
    entry.resourceType = "Monitor";
    entry.resourceName = "=SUM(A1:A2)";
    entry.userType = "User";
    entry.userName = "Ada";
    entry.userEmail = "ada@example.com";
    entry.createdAt = new Date("2026-12-02T10:00:00.000Z");
    entry.changes = [{ field: "name", oldValue: "Old", newValue: "New" }];

    const csv: string = formatAuditLogsAsCsv([entry]);
    expect(csv).toContain("Timestamp,Action,Resource Type");
    // Formula prefix is neutralized with leading apostrophe.
    expect(csv).toContain("'=SUM(A1:A2)");

    const json: string = formatAuditLogsAsJson([entry]);
    const parsed: Array<Record<string, unknown>> = JSON.parse(json) as Array<
      Record<string, unknown>
    >;
    expect(parsed).toHaveLength(1);
    expect(parsed[0]?.["action"]).toBe("Update");
    expect(parsed[0]?.["resourceName"]).toBe("=SUM(A1:A2)");
  });

  test("AuditLogChangesModal renders as a right-hand SideOver drawer with metadata, Copy JSON, and Prev/Next keyboard stepping", async () => {
    const onPrevious: ReturnType<typeof jest.fn> = jest.fn();
    const onNext: ReturnType<typeof jest.fn> = jest.fn();

    render(
      <MemoryRouter>
        <AuditLogChangesModal
          isOpen={true}
          onClose={jest.fn()}
          action="Update"
          resourceType="Monitor"
          resourceName="Checkout API"
          changes={[
            { field: "name", oldValue: "Old", newValue: "Checkout API" },
          ]}
          actorLabel="Ada Lovelace"
          actorSubLabel="ada@example.com"
          actorRoute={new Route(`/dashboard/${PROJECT_ID}/users/${USER_ID}`)}
          resourceRoute={new Route(`/dashboard/${PROJECT_ID}/monitors/mon-1`)}
          timestamp={new Date("2026-12-02T10:00:00.000Z")}
          currentIndex={1}
          totalCount={5}
          hasPrevious={true}
          hasNext={true}
          onPrevious={onPrevious}
          onNext={onNext}
        />
      </MemoryRouter>,
    );

    const drawer: HTMLElement = screen.getByTestId("side-over");
    expect(drawer).toBeInTheDocument();

    const meta: HTMLElement = within(drawer).getByTestId(
      "audit-log-drawer-metadata",
    );
    expect(
      within(meta).getByRole("link", { name: "Ada Lovelace" }),
    ).toHaveAttribute(
      "href",
      `/dashboard/${PROJECT_ID.toString()}/users/${USER_ID.toString()}`,
    );
    expect(
      within(meta).getByRole("link", { name: "Checkout API" }),
    ).toHaveAttribute(
      "href",
      `/dashboard/${PROJECT_ID.toString()}/monitors/mon-1`,
    );

    // Copy JSON copies through Clipboard.copyToClipboard.
    await act(async () => {
      fireEvent.click(within(meta).getByRole("button", { name: "Copy JSON" }));
    });
    expect(Clipboard.copyToClipboard).toHaveBeenCalledTimes(1);
    expect(
      (Clipboard.copyToClipboard as jest.Mock).mock.calls[0]![0],
    ).toContain("Checkout API");

    // Position indicator and Prev/Next button + keyboard stepping (j/k and ArrowDown/ArrowUp).
    expect(screen.getByTestId("audit-log-drawer-position")).toHaveTextContent(
      "2 / 5",
    );

    fireEvent.keyDown(window, { key: "ArrowDown" });
    fireEvent.keyDown(window, { key: "j" });
    expect(onNext).toHaveBeenCalledTimes(2);

    fireEvent.keyDown(window, { key: "ArrowUp" });
    fireEvent.keyDown(window, { key: "k" });
    expect(onPrevious).toHaveBeenCalledTimes(2);
  });
});
