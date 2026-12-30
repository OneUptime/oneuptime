import "@testing-library/jest-dom";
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
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock } from "jest-mock";

/*
 * The two run pages - every run in the project (Workflows → Logs → Runs) and
 * one workflow's runs (a workflow's Logs → Runs) - are called "Runs" in the
 * menu, so the pages say runs too: the card is titled "Runs", its line says
 * what the list holds, and the row count reads "workflow runs" rather than
 * the model's own name, "Workflow Logs".
 *
 * The real pages are rendered, with a project admin's permissions and two
 * runs (or none) behind ModelAPI.
 *
 * Each run can be downloaded - its log as text or the whole run as JSON -
 * from its row's ⋯ menu and from the run's own modal. The browser's download
 * is replaced by a recorder of what would be saved.
 *
 * A test run - one a person started from the Builder while the workflow was
 * off ("Why do I have to enable a workflow in order to test run it?") - is
 * marked beside its status, can be filtered on, and says so when it is
 * opened and in its downloads.
 *
 * A run that kept what it started with can be run again, from its row's ⋯ menu
 * and from the run's own modal, which then follows the new run (issue #5944).
 *
 * What a workflow's runs wait for a person to approve is above their list,
 * with Approve and Dismiss: the page that Open in OneUptime opens from a
 * Request Approval step's message (issue #18296).
 */

interface RecordedListCall {
  tableName: string;
  query: Record<string, unknown>;
  select: Record<string, unknown>;
}

const listCalls: Array<RecordedListCall> = [];
let runsForTest: Array<unknown> = [];

interface DownloadCall {
  content: Blob | string;
  filename: string;
  mimeType?: string | undefined;
}

const mockDownloads: Array<DownloadCall> = [];

/*
 * Whether billing is on, as the pages read it (Common/UI/Config's
 * BILLING_ENABLED): the run lists say what they cover by it (#12500,
 * WorkflowRunListCopy). OneUptime Cloud, which keeps a run 30 days, unless a
 * test says otherwise, so the words checked are the same wherever the suite
 * runs: CI's config.env turns billing on, and config.example.env leaves it
 * off. Read each time a page draws, so a test can switch it.
 */
let mockBillingEnabled: boolean = true;

jest.mock("../../../UI/Config", () => {
  const mocked: Record<string, unknown> = {
    ...(jest.requireActual("../../../UI/Config") as Record<string, unknown>),
    __esModule: true,
  };

  Object.defineProperty(mocked, "BILLING_ENABLED", {
    enumerable: true,
    get: (): boolean => {
      return mockBillingEnabled;
    },
  });

  return mocked;
});

jest.mock("../../../UI/Utils/DownloadFile", () => {
  return {
    __esModule: true,
    default: (data: DownloadCall): void => {
      mockDownloads.push(data);
    },
  };
});

const mockSendRunAgain: Mock<(runId: string) => Promise<void>> = jest.fn(
  async (): Promise<void> => {
    return undefined;
  },
);

let mockLatestRun: { runId: string; logs: string } | null = null;

jest.mock("../../../UI/Components/Workflow/RunAgain/RunAgainSource", () => {
  return {
    __esModule: true,
    sendRunAgain: (runId: string): Promise<void> => {
      return mockSendRunAgain(runId);
    },
    fetchLatestWorkflowRun: async (): Promise<unknown> => {
      return mockLatestRun
        ? {
            ...mockLatestRun,
            status: "Running",
            stepTrace: { steps: [] },
            canRunAgain: true,
          }
        : null;
    },
  };
});

jest.mock("../../../UI/Utils/Permission", () => {
  return {
    __esModule: true,
    default: {
      getAllPermissions: (): Array<unknown> => {
        return ["ProjectAdmin"];
      },
      getProjectPermissions: (): null => {
        return null;
      },
      getGlobalPermissions: (): { globalPermissions: Array<unknown> } => {
        return { globalPermissions: ["ProjectAdmin"] };
      },
    },
  };
});

jest.mock("../../../UI/Utils/User", () => {
  return {
    __esModule: true,
    default: {
      isMasterAdmin: (): boolean => {
        return false;
      },
      getUserId: (): null => {
        return null;
      },
    },
  };
});

jest.mock("../../../UI/Utils/Translation", () => {
  return {
    __esModule: true,
    default: () => {
      return {
        translateString: (value: string | undefined): string | undefined => {
          return value;
        },
        translateValue: (value: unknown): unknown => {
          return value;
        },
      };
    },
  };
});

// Runs for the run table; nothing for anything else the page asks about.
jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: async (data: {
        modelType: new () => { tableName?: string };
        query: Record<string, unknown>;
        select: Record<string, unknown>;
      }): Promise<{
        data: Array<unknown>;
        count: number;
        skip: number;
        limit: number;
      }> => {
        const tableName: string = new data.modelType().tableName || "";
        listCalls.push({ tableName, query: data.query, select: data.select });

        if (tableName === "WorkflowLog") {
          return {
            data: runsForTest,
            count: runsForTest.length,
            skip: 0,
            limit: 10,
          };
        }

        return { data: [], count: 0, skip: 0, limit: 10 };
      },
      getItem: async (): Promise<null> => {
        return null;
      },
      count: async (): Promise<number> => {
        return 0;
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
      getCurrentProjectId: (): { toString: () => string } => {
        return {
          toString: (): string => {
            return "8f2a1b3c-4d5e-4f60-9a7b-1c2d3e4f5a6b";
          },
        };
      },
      getCurrentProject: (): null => {
        return null;
      },
      getCurrentPlan: (): null => {
        return null;
      },
    },
  };
});

import AllWorkflowRunsPage from "../../../../App/FeatureSet/Dashboard/src/Pages/Workflow/Logs";
import OneWorkflowRunsPage from "../../../../App/FeatureSet/Dashboard/src/Pages/Workflow/View/Logs";
import PageComponentProps from "../../../../App/FeatureSet/Dashboard/src/Pages/PageComponentProps";
import PageMap from "../../../../App/FeatureSet/Dashboard/src/Utils/PageMap";
import RouteMap from "../../../../App/FeatureSet/Dashboard/src/Utils/RouteMap";
import User from "../../../Models/DatabaseModels/User";
import Workflow from "../../../Models/DatabaseModels/Workflow";
import WorkflowLog from "../../../Models/DatabaseModels/WorkflowLog";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import Route from "../../../Types/API/Route";
import { JSONObject } from "../../../Types/JSON";
import Name from "../../../Types/Name";
import ObjectID from "../../../Types/ObjectID";
import WorkflowStatus from "../../../Types/Workflow/WorkflowStatus";
import API from "../../../UI/Utils/API/API";
import PermissionGate from "../../../UI/Utils/PermissionGate";
import TableFilterUrlState from "../../../UI/Utils/TableFilterUrlState";
import Toast, { ToastItem } from "../../../UI/Utils/Toast";
import { PROJECT_ID, goTo } from "./SideMenuHarness";
import { toHeadline } from "../../../UI/Components/Table/EmptyTableMessage";

const WORKFLOW_ID: string = "0193c0de-7777-4aaa-8bbb-000000000007";
const WORKFLOWS_PATH: string = `/dashboard/${PROJECT_ID}/workflows`;

function run(id: string, status: WorkflowStatus): WorkflowLog {
  const workflow: Workflow = new Workflow();
  workflow._id = WORKFLOW_ID;
  workflow.name = "Nightly sync";

  const log: WorkflowLog = new WorkflowLog();
  log._id = id;
  log.workflowId = new ObjectID(WORKFLOW_ID);
  log.workflow = workflow;
  log.workflowStatus = status;
  log.logs = `Run ${id} log line`;
  log.createdAt = new Date("2026-09-30T10:00:00.000Z");
  log.startedAt = new Date("2026-09-30T10:00:01.000Z");
  log.completedAt = new Date("2026-09-30T10:00:03.000Z");
  return log;
}

const TWO_RUNS: Array<WorkflowLog> = [
  run("0193c0de-1111-4aaa-8bbb-000000000001", WorkflowStatus.Success),
  run("0193c0de-2222-4aaa-8bbb-000000000002", WorkflowStatus.Error),
];

// A run Ada started from the Builder while the workflow was off.
function testRun(id: string): WorkflowLog {
  const person: User = new User();
  person.name = new Name("Ada Lovelace");

  const log: WorkflowLog = run(id, WorkflowStatus.Success);
  log.isTestRun = true;
  log.startedByUser = person;
  log.logs =
    "10:00:00: Test run, started by Ada Lovelace while this workflow is turned off.";
  return log;
}

// A test run first, then a run its trigger started.
const A_TEST_RUN_AND_A_REAL_ONE: Array<WorkflowLog> = [
  testRun("0193c0de-3333-4aaa-8bbb-000000000003"),
  run("0193c0de-4444-4aaa-8bbb-000000000004", WorkflowStatus.Success),
];

interface RunPage {
  name: string;
  path: string;
  pageKey: PageMap;
  render: () => React.ReactElement;
  // What it says it covers on OneUptime Cloud, and with no runs.
  description: string;
  emptySentence: string;
  // The same on a self-hosted server, which keeps runs as long as run logs.
  selfHosted: {
    description: string;
    emptySentence: string;
  };
}

function pageProps(pageKey: PageMap): PageComponentProps {
  return {
    pageRoute: RouteMap[pageKey] as Route,
    hasPaymentMethod: true,
    currentProject: null,
  } as unknown as PageComponentProps;
}

const RUN_PAGES: Array<RunPage> = [
  {
    name: "Every run in the project",
    path: `${WORKFLOWS_PATH}/logs`,
    pageKey: PageMap.WORKFLOWS_LOGS,
    render: (): React.ReactElement => {
      return <AllWorkflowRunsPage {...pageProps(PageMap.WORKFLOWS_LOGS)} />;
    },
    description:
      "Every run of every workflow in this project, from the last 30 days.",
    emptySentence: "Looks like no workflow ran so far in the last 30 days.",
    selfHosted: {
      description:
        "Every run of every workflow in this project, for as long as this server keeps run logs.",
      emptySentence:
        "Looks like no workflow ran in the time this server keeps run logs.",
    },
  },
  {
    name: "One workflow's runs",
    path: `${WORKFLOWS_PATH}/${WORKFLOW_ID}/logs`,
    pageKey: PageMap.WORKFLOW_LOGS,
    render: (): React.ReactElement => {
      return <OneWorkflowRunsPage {...pageProps(PageMap.WORKFLOW_LOGS)} />;
    },
    description: "Every run of this workflow, from the last 30 days.",
    emptySentence:
      "Looks like this workflow did not run so far in the last 30 days.",
    selfHosted: {
      description:
        "Every run of this workflow, for as long as this server keeps run logs.",
      emptySentence:
        "Looks like this workflow did not run in the time this server keeps run logs.",
    },
  },
];

type ApiAnswer = HTTPResponse<JSONObject> | HTTPErrorResponse;

interface PostCall {
  path: string;
  data: JSONObject;
}

const postCalls: Array<PostCall> = [];

// The approval inbox as the server answers it, and what it answers a decision.
let answerList: () => ApiAnswer;
let answerDecision: () => ApiAnswer;

function listing(items: Array<JSONObject>): ApiAnswer {
  return new HTTPResponse<JSONObject>(
    200,
    { items: items, totalCount: items.length, degradedEngines: [] },
    {},
  );
}

function postCallsTo(path: string): Array<JSONObject> {
  return postCalls
    .filter((call: PostCall): boolean => {
      return call.path === path;
    })
    .map((call: PostCall): JSONObject => {
      return call.data;
    });
}

function runListCalls(): Array<RecordedListCall> {
  return listCalls.filter((call: RecordedListCall): boolean => {
    return call.tableName === "WorkflowLog";
  });
}

// Opens the ⋯ menu of the run at that row.
async function openRowMenu(rowIndex: number): Promise<void> {
  const menuButtons: Array<HTMLElement> = await screen.findAllByTestId(
    "row-actions-more-button",
  );

  expect(menuButtons).toHaveLength(2);

  fireEvent.click(menuButtons[rowIndex]!);
}

async function renderRunPage(page: RunPage): Promise<void> {
  goTo(page.path);
  // A run's workflow name links to the workflow, which needs a router.
  render(
    <MemoryRouter initialEntries={[page.path]}>{page.render()}</MemoryRouter>,
  );
  await waitFor(
    () => {
      expect(runListCalls().length).toBeGreaterThan(0);
    },
    { timeout: 10000 },
  );
}

beforeEach(() => {
  listCalls.length = 0;
  mockDownloads.length = 0;
  mockBillingEnabled = true;
  runsForTest = TWO_RUNS;
  postCalls.length = 0;
  answerList = (): ApiAnswer => {
    return listing([]);
  };
  answerDecision = (): ApiAnswer => {
    return new HTTPResponse<JSONObject>(200, { status: "Approved" }, {});
  };
  jest.spyOn(API, "post").mockImplementation((async (call: {
    url: { toString: () => string };
    data: JSONObject;
  }): Promise<ApiAnswer> => {
    const path: string = call.url
      .toString()
      .replace(/^.*\/unified-approval/, "");
    postCalls.push({ path: path, data: call.data });

    return path === "/decide" ? answerDecision() : answerList();
  }) as unknown as typeof API.post);
  Toast.dismissAll();
  PermissionGate.clearPermissionPropsCache();
  TableFilterUrlState.resetClaimedKeys();
  window.localStorage.clear();
});

afterEach(() => {
  cleanup();
  Toast.dismissAll();
  jest.restoreAllMocks();
});

describe.each(RUN_PAGES)("$name", (page: RunPage) => {
  test("the card is titled Runs, like the menu entry that opens it", async () => {
    await renderRunPage(page);

    expect(screen.getByTestId("card-details-heading")).toHaveTextContent(
      /^Runs$/,
    );
    expect(screen.getByTestId("card-description")).toHaveTextContent(
      page.description,
    );
  });

  test("the page no longer calls itself Workflow Logs", async () => {
    await renderRunPage(page);
    await screen.findByText(/workflow runs/);

    const text: string = document.body.textContent || "";
    expect(text).not.toContain("Workflow Logs");
    expect(text).not.toContain("List of logs");
    expect(text).not.toContain("Runs & Logs");
  });

  test("the row count reads workflow runs", async () => {
    await renderRunPage(page);

    expect(
      await screen.findByText("Showing 1-2 of 2 workflow runs"),
    ).toBeInTheDocument();
  });

  test("a single run is counted as one workflow run", async () => {
    runsForTest = [TWO_RUNS[0]!];
    await renderRunPage(page);

    expect(
      await screen.findByText("Showing 1 of 1 workflow run"),
    ).toBeInTheDocument();
  });

  test("with no runs, it keeps saying that nothing ran in the last 30 days", async () => {
    runsForTest = [];
    await renderRunPage(page);

    // The page's sentence heads the table's empty state, without its stop.
    expect(
      await screen.findByText(toHeadline(page.emptySentence)),
    ).toBeInTheDocument();
  });

  test("on a self-hosted server, it says it covers as long as the server keeps run logs, and no number of days", async () => {
    mockBillingEnabled = false;
    await renderRunPage(page);

    expect(screen.getByTestId("card-description")).toHaveTextContent(
      page.selfHosted.description,
    );
  });

  test("with no runs on a self-hosted server, it says nothing ran in the time the server keeps run logs", async () => {
    mockBillingEnabled = false;
    runsForTest = [];
    await renderRunPage(page);

    expect(
      await screen.findByText(toHeadline(page.selfHosted.emptySentence)),
    ).toBeInTheDocument();
  });

  test("View Logs on a run still opens that run", async () => {
    await renderRunPage(page);

    const buttons: Array<HTMLElement> = await screen.findAllByRole("button", {
      name: "View Logs",
    });
    expect(buttons).toHaveLength(2);

    expect(screen.queryByTestId("modal")).toBeNull();

    fireEvent.click(buttons[0]!);

    /*
     * Only that it opens: what the run view shows inside is the run view's
     * own business, and it is tested with it (WorkflowLogModal.test.tsx).
     */
    expect(await screen.findByTestId("modal")).toBeInTheDocument();
  });

  test("View Logs stays the row's one button; the downloads wait in its ⋯ menu", async () => {
    await renderRunPage(page);

    const row: HTMLElement = (
      await screen.findAllByRole("button", { name: "View Logs" })
    )[0]!.closest("[data-testid='row-actions']") as HTMLElement;

    expect(
      within(row)
        .getAllByRole("button")
        .map((button: HTMLElement) => {
          return (
            button.textContent?.trim() || button.getAttribute("aria-label")
          );
        }),
    ).toEqual(["View Logs", expect.stringMatching(/^More actions/)]);

    fireEvent.click(within(row).getByTestId("row-actions-more-button"));

    expect(
      screen.getAllByRole("menuitem").map((item: HTMLElement) => {
        return item.textContent;
      }),
    ).toEqual(["Download log", "Download run as JSON"]);
  });

  test("Download log on a row saves that run's log, named after its workflow and the run", async () => {
    await renderRunPage(page);
    await openRowMenu(1);

    fireEvent.click(screen.getByRole("menuitem", { name: "Download log" }));

    expect(mockDownloads).toHaveLength(1);
    expect(mockDownloads[0]!.filename).toBe(
      `nightly-sync-run-${TWO_RUNS[1]!._id}-2026-09-30T10-00-01.txt`,
    );
    expect(mockDownloads[0]!.mimeType).toBe("text/plain;charset=utf-8");
    expect(mockDownloads[0]!.content).toBe(
      [
        "Workflow: Nightly sync",
        `Workflow ID: ${WORKFLOW_ID}`,
        `Run ID: ${TWO_RUNS[1]!._id}`,
        "Status: Error",
        "Scheduled at: 2026-09-30T10:00:00.000Z",
        "Started at: 2026-09-30T10:00:01.000Z",
        "Completed at: 2026-09-30T10:00:03.000Z",
        "",
        `Run ${TWO_RUNS[1]!._id} log line`,
        "",
      ].join("\n"),
    );
  });

  test("Download run as JSON on a row saves that run as data", async () => {
    await renderRunPage(page);
    await openRowMenu(0);

    fireEvent.click(
      screen.getByRole("menuitem", { name: "Download run as JSON" }),
    );

    expect(mockDownloads).toHaveLength(1);
    expect(mockDownloads[0]!.filename).toBe(
      `nightly-sync-run-${TWO_RUNS[0]!._id}-2026-09-30T10-00-01.json`,
    );
    expect(JSON.parse(mockDownloads[0]!.content as string)).toEqual({
      workflow: { id: WORKFLOW_ID, name: "Nightly sync" },
      run: {
        id: TWO_RUNS[0]!._id,
        status: "Success",
        isTestRun: false,
        startedBy: null,
        scheduledAt: "2026-09-30T10:00:00.000Z",
        startedAt: "2026-09-30T10:00:01.000Z",
        completedAt: "2026-09-30T10:00:03.000Z",
      },
      // These runs predate step tracing: no steps, and the log says it all.
      stepTrace: { steps: [] },
      log: [`Run ${TWO_RUNS[0]!._id} log line`],
    });
  });

  test("the run View Logs opens can be copied and downloaded, under the run's name", async () => {
    await renderRunPage(page);

    fireEvent.click(
      (await screen.findAllByRole("button", { name: "View Logs" }))[1]!,
    );

    const modal: HTMLElement = await screen.findByTestId("modal");

    expect(within(modal).getByTestId("workflow-run-copy-log")).toBeVisible();

    fireEvent.click(within(modal).getByTestId("workflow-run-download"));
    fireEvent.click(screen.getByRole("menuitem", { name: "Download log" }));

    expect(mockDownloads).toHaveLength(1);
    expect(mockDownloads[0]!.filename).toBe(
      `nightly-sync-run-${TWO_RUNS[1]!._id}-2026-09-30T10-00-01.txt`,
    );
    expect(mockDownloads[0]!.content).toContain("Status: Error");
  });

  test("the list asks for everything a download writes", async () => {
    await renderRunPage(page);

    const select: Record<string, unknown> = runListCalls()[0]!.select;

    expect(select["logs"]).toBe(true);
    expect(select["stepTrace"]).toBe(true);
    expect(select["workflowId"]).toBe(true);
    expect(select["workflow"]).toMatchObject({ name: true });
    expect(select["createdAt"]).toBe(true);
    expect(select["startedAt"]).toBe(true);
    expect(select["completedAt"]).toBe(true);
    expect(select["workflowStatus"]).toBe(true);
  });

  /*
   * resumeData holds a sleeping run's state, return values and all, and is
   * never readable through the API. The list must not ask for it, or for
   * anything else a download would have to leave out.
   */
  test("the list never asks for the run's internal resume state", async () => {
    await renderRunPage(page);

    const select: Record<string, unknown> = runListCalls()[0]!.select;

    expect(select["resumeData"]).toBeUndefined();
  });

  test("the list asks whether each run is a test run, and who started it", async () => {
    await renderRunPage(page);

    const select: Record<string, unknown> = runListCalls()[0]!.select;

    expect(select["isTestRun"]).toBe(true);
    expect(select["startedByUser"]).toEqual({ name: true, email: true });
  });

  test("a test run is marked beside its status; a run its trigger started is not", async () => {
    runsForTest = A_TEST_RUN_AND_A_REAL_ONE;
    await renderRunPage(page);

    const pills: Array<HTMLElement> = await screen.findAllByTestId(
      "workflow-test-run-pill",
    );

    expect(pills).toHaveLength(1);
    expect(pills[0]).toHaveTextContent("Test run");

    // It is in the first row, beside that run's Executed.
    const firstStatus: HTMLElement = pills[0]!.parentElement as HTMLElement;

    expect(firstStatus).toHaveTextContent("Executed");
    expect(firstStatus).toHaveTextContent("Test run");
  });

  test("a test run can be filtered on", async () => {
    await renderRunPage(page);

    fireEvent.click(await screen.findByTestId("model-table-filter-button"));

    expect(await screen.findByText("Test Run")).toBeInTheDocument();
  });

  test("a test run, opened, says it is one and who started it", async () => {
    runsForTest = A_TEST_RUN_AND_A_REAL_ONE;
    await renderRunPage(page);

    fireEvent.click(
      (await screen.findAllByRole("button", { name: "View Logs" }))[0]!,
    );

    const modal: HTMLElement = await screen.findByTestId("modal");

    expect(
      within(modal).getByTestId("workflow-run-test-run-note"),
    ).toHaveTextContent("Started by Ada Lovelace while this workflow was off.");
  });

  test("a run its trigger started, opened, says nothing of the kind", async () => {
    runsForTest = A_TEST_RUN_AND_A_REAL_ONE;
    await renderRunPage(page);

    fireEvent.click(
      (await screen.findAllByRole("button", { name: "View Logs" }))[1]!,
    );

    const modal: HTMLElement = await screen.findByTestId("modal");

    expect(
      within(modal).queryByTestId("workflow-run-test-run-note"),
    ).toBeNull();
  });

  test("a test run's downloaded log says it is one, and who started it", async () => {
    runsForTest = A_TEST_RUN_AND_A_REAL_ONE;
    await renderRunPage(page);
    await openRowMenu(0);

    fireEvent.click(screen.getByRole("menuitem", { name: "Download log" }));

    expect(mockDownloads[0]!.content).toContain(
      "Status: Executed\nTest run: Yes\nStarted by: Ada Lovelace\n",
    );
  });
});

describe.each(RUN_PAGES)("Run again, on $name", (page: RunPage) => {
  const CAN: string = "0193c0de-5555-4aaa-8bbb-000000000005";
  const CANNOT: string = "0193c0de-6666-4aaa-8bbb-000000000006";

  beforeEach(() => {
    const can: WorkflowLog = run(CAN, WorkflowStatus.Error);
    can.canRunAgain = true;

    const cannot: WorkflowLog = run(CANNOT, WorkflowStatus.Error);
    cannot.canRunAgain = false;

    runsForTest = [can, cannot];
    mockSendRunAgain.mockClear();
    mockLatestRun = { runId: "new-run", logs: "The new run's log line" };
    goTo(page.path);
  });

  type RowOfFunction = (index: number) => Promise<HTMLElement>;

  const rowOf: RowOfFunction = async (index: number): Promise<HTMLElement> => {
    const views: Array<HTMLElement> = await screen.findAllByRole("button", {
      name: "View Logs",
    });

    return views[index]!.closest("[data-testid='row-actions']") as HTMLElement;
  };

  type OpenMenuFunction = (index: number) => Promise<Array<string>>;

  const openMenuOf: OpenMenuFunction = async (
    index: number,
  ): Promise<Array<string>> => {
    fireEvent.click(
      within(await rowOf(index)).getByTestId("row-actions-more-button"),
    );

    return screen.getAllByRole("menuitem").map((item: HTMLElement) => {
      return item.textContent || "";
    });
  };

  type DrawFunction = () => void;

  const draw: DrawFunction = (): void => {
    render(<MemoryRouter>{page.render()}</MemoryRouter>);
  };

  test("the list asks which runs can be, and never what they started with", async () => {
    draw();
    await rowOf(0);

    const select: Record<string, unknown> = runListCalls()[0]!.select;

    expect(select["canRunAgain"]).toBe(true);
    expect(select["triggerValues"]).toBeUndefined();
  });

  test("a run that can be has it in its ⋯ menu, ahead of the downloads", async () => {
    draw();

    expect(await openMenuOf(0)).toEqual([
      "Run again",
      "Download log",
      "Download run as JSON",
    ]);
  });

  test("a run that cannot be does not", async () => {
    draw();

    expect(await openMenuOf(1)).toEqual([
      "Download log",
      "Download run as JSON",
    ]);
  });

  test("from the row: asks first, starts that run again and opens the new one", async () => {
    draw();
    await openMenuOf(0);

    fireEvent.click(screen.getByRole("menuitem", { name: "Run again" }));

    expect(
      await screen.findByText("Run this workflow again?"),
    ).toBeInTheDocument();
    expect(mockSendRunAgain).not.toHaveBeenCalled();

    fireEvent.click(screen.getByTestId("modal-footer-submit-button"));

    await waitFor(() => {
      expect(mockSendRunAgain).toHaveBeenCalledWith(CAN);
    });

    expect(
      await screen.findByText("This is the run you just started."),
    ).toBeInTheDocument();
    expect(screen.queryByText("Run this workflow again?")).toBeNull();
  });

  test("from the row: a refusal is said in the dialog, and nothing opens", async () => {
    mockSendRunAgain.mockRejectedValueOnce(new Error("Refused by the server"));

    draw();
    await openMenuOf(0);

    fireEvent.click(screen.getByRole("menuitem", { name: "Run again" }));
    fireEvent.click(await screen.findByTestId("modal-footer-submit-button"));

    await waitFor(() => {
      expect(mockSendRunAgain).toHaveBeenCalledTimes(1);
    });

    expect(screen.queryByText("This is the run you just started.")).toBeNull();
    expect(screen.getByText("Run this workflow again?")).toBeInTheDocument();
  });

  test("from the run's window: offered on a run that can be", async () => {
    draw();

    fireEvent.click(
      within(await rowOf(0)).getByRole("button", { name: "View Logs" }),
    );

    expect(await screen.findByTestId("workflow-run-again")).toBeInTheDocument();
  });

  test("from the run's window: not on a run that cannot be", async () => {
    draw();

    fireEvent.click(
      within(await rowOf(1)).getByRole("button", { name: "View Logs" }),
    );

    await screen.findByText("Workflow Run");

    expect(screen.queryByTestId("workflow-run-again")).toBeNull();
  });

  test("from the run's window: starts it, then shows the new run", async () => {
    draw();

    fireEvent.click(
      within(await rowOf(0)).getByRole("button", { name: "View Logs" }),
    );
    fireEvent.click(await screen.findByTestId("workflow-run-again"));
    fireEvent.click(await screen.findByTestId("modal-footer-submit-button"));

    await waitFor(() => {
      expect(mockSendRunAgain).toHaveBeenCalledWith(CAN);
    });

    expect(
      await screen.findByText("This is the run you just started."),
    ).toBeInTheDocument();
  });

  test("from the run's window: the list reads its rows again, to show the new run", async () => {
    draw();

    fireEvent.click(
      within(await rowOf(0)).getByRole("button", { name: "View Logs" }),
    );

    const readsBefore: number = runListCalls().length;

    fireEvent.click(await screen.findByTestId("workflow-run-again"));
    fireEvent.click(await screen.findByTestId("modal-footer-submit-button"));

    await waitFor(() => {
      expect(runListCalls().length).toBeGreaterThan(readsBefore);
    });
  });
});

describe("what a workflow's runs wait for a person to approve", () => {
  const REQUEST_ID: string = "0193c0de-9999-4aaa-8bbb-000000000009";
  const ITEM_ID: string = `Workflow:${REQUEST_ID}`;

  function request(overrides?: JSONObject): JSONObject {
    return {
      id: ITEM_ID,
      engine: "Workflow",
      engineLabel: "Workflow",
      sourceRecordId: REQUEST_ID,
      title: "Deploy checkout",
      summary: "Version 42 is ready for production.",
      riskLevel: "High",
      status: "AwaitingSecondApproval",
      requiredApprovals: 2,
      receivedApprovals: 1,
      planFingerprint: "fp1234567890abcd",
      createdAt: "2026-09-30T10:00:00.000Z",
      subjectId: WORKFLOW_ID,
      deepLinkPath: `${WORKFLOWS_PATH}/${WORKFLOW_ID}/logs`,
      canCurrentUserApprove: true,
      ...overrides,
    };
  }

  // The inbox holds the request until it is decided.
  function oneRequestWaits(): void {
    answerList = (): ApiAnswer => {
      return listing(postCallsTo("/decide").length === 0 ? [request()] : []);
    };
  }

  function toasts(): Array<string> {
    return Toast.getToasts().map((toast: ToastItem): string => {
      return toast.title;
    });
  }

  test("asks for the requests of that workflow, and draws nothing while none waits", async () => {
    await renderRunPage(RUN_PAGES[1]!);

    await waitFor(() => {
      expect(postCallsTo("/list")).toEqual([
        { engines: ["Workflow"], subjectId: WORKFLOW_ID, limit: 200 },
      ]);
    });
    await screen.findByText("Showing 1-2 of 2 workflow runs");

    expect(screen.queryByTestId("closed-loop-pending-approvals")).toBeNull();
    expect(screen.getAllByTestId("card-details-heading")).toHaveLength(1);
  });

  test("the project's Runs page asks for none", async () => {
    await renderRunPage(RUN_PAGES[0]!);
    await screen.findByText("Showing 1-2 of 2 workflow runs");

    expect(postCalls).toEqual([]);
  });

  test("a request that waits is above the runs, with what it asks and how many approved it", async () => {
    oneRequestWaits();
    await renderRunPage(RUN_PAGES[1]!);

    const card: HTMLElement = await screen.findByTestId(
      "closed-loop-pending-approvals",
    );

    expect(card).toHaveTextContent("Pending Approvals");
    expect(card).toHaveTextContent("Deploy checkout");
    expect(card).toHaveTextContent("Version 42 is ready for production.");
    expect(card).toHaveTextContent("1/2 approvals");

    const runs: HTMLElement = await screen.findByText(
      "Showing 1-2 of 2 workflow runs",
    );
    expect(
      card.compareDocumentPosition(runs) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();

    // It is this workflow's page: no link to it, and no word of what kind it is.
    expect(
      within(card).queryByTestId(`closed-loop-approval-open-${ITEM_ID}`),
    ).toBeNull();
    expect(within(card).queryByText("Workflow")).toBeNull();
  });

  test.each([
    ["Approve", "closed-loop-approve", "Approval recorded"],
    ["Dismiss", "closed-loop-dismiss", "Approval dismissed"],
  ])(
    "%s decides it, says so, and reads the requests and the runs again",
    async (action: string, button: string, said: string) => {
      oneRequestWaits();
      await renderRunPage(RUN_PAGES[1]!);

      const decide: HTMLElement = await screen.findByTestId(
        `${button}-${ITEM_ID}`,
      );
      const runReads: number = runListCalls().length;
      fireEvent.click(decide);

      await waitFor(() => {
        expect(
          screen.queryByTestId("closed-loop-pending-approvals"),
        ).toBeNull();
      });

      expect(postCallsTo("/decide")).toEqual([
        {
          engine: "Workflow",
          sourceRecordId: REQUEST_ID,
          action: action,
          planFingerprint: "fp1234567890abcd",
        },
      ]);
      expect(postCallsTo("/list")).toHaveLength(2);
      expect(toasts()).toEqual([said]);
      await waitFor(() => {
        expect(runListCalls().length).toBeGreaterThan(runReads);
      });
    },
  );

  test("who may not decide it is told why, and has no buttons", async () => {
    const why: string =
      "You do not have permission to run this workflow, so you cannot approve or reject its requests.";
    answerList = (): ApiAnswer => {
      return listing([
        request({ canCurrentUserApprove: false, cannotApproveReason: why }),
      ]);
    };
    await renderRunPage(RUN_PAGES[1]!);

    const card: HTMLElement = await screen.findByTestId(
      "closed-loop-pending-approvals",
    );

    expect(card).toHaveTextContent(why);
    expect(within(card).queryAllByRole("button")).toEqual([]);
  });

  test("a refused decision is said, and what still waits is read again", async () => {
    oneRequestWaits();
    answerDecision = (): ApiAnswer => {
      return new HTTPErrorResponse(
        400,
        { message: "Ada Lovelace approved this request already." },
        {},
      );
    };
    await renderRunPage(RUN_PAGES[1]!);

    fireEvent.click(
      await screen.findByTestId(`closed-loop-approve-${ITEM_ID}`),
    );

    expect(
      await screen.findByTestId("workflow-approval-decision-error"),
    ).toHaveTextContent("Ada Lovelace approved this request already.");
    await waitFor(() => {
      expect(screen.queryByTestId("closed-loop-pending-approvals")).toBeNull();
    });
    expect(toasts()).toEqual([]);
  });

  test.each([
    [
      "the server's failure",
      (): ApiAnswer => {
        return new HTTPErrorResponse(500, {}, {});
      },
    ],
    [
      "requests that the server could not read",
      (): ApiAnswer => {
        return new HTTPResponse<JSONObject>(
          200,
          {
            items: [],
            totalCount: 0,
            degradedEngines: [{ engine: "Workflow", error: "timed out" }],
          },
          {},
        );
      },
    ],
  ])(
    "%s is said in the card's place, and Try again reads them",
    async (_failure: string, fail: () => ApiAnswer) => {
      answerList = fail;
      await renderRunPage(RUN_PAGES[1]!);

      const again: HTMLElement = await screen.findByRole("button", {
        name: "Try again",
      });
      expect(screen.getByText("Pending Approvals")).toBeInTheDocument();
      expect(document.body).not.toHaveTextContent("timed out");

      oneRequestWaits();
      fireEvent.click(again);

      expect(
        await screen.findByTestId(`closed-loop-approve-${ITEM_ID}`),
      ).toBeInTheDocument();
      expect(screen.queryByRole("button", { name: "Try again" })).toBeNull();
    },
  );

  test("somebody who is not in the project, as a master admin may be, sees the runs alone", async () => {
    answerList = (): ApiAnswer => {
      return new HTTPErrorResponse(
        422,
        { message: "You are not authorized to access this project's data." },
        {},
      );
    };
    await renderRunPage(RUN_PAGES[1]!);
    await screen.findByText("Showing 1-2 of 2 workflow runs");

    expect(postCallsTo("/list")).toHaveLength(1);
    expect(screen.queryByText("Pending Approvals")).toBeNull();
    expect(document.body).not.toHaveTextContent("You are not authorized");
  });
});

describe("which runs each page lists", () => {
  test("a workflow's Runs page lists only that workflow's runs", async () => {
    await renderRunPage(RUN_PAGES[1]!);

    const query: Record<string, unknown> = runListCalls()[0]!.query;
    expect(String(query["workflowId"])).toBe(WORKFLOW_ID);
    expect(String(query["projectId"])).toBe(PROJECT_ID);
  });

  test("the project's Runs page names each run's workflow", async () => {
    await renderRunPage(RUN_PAGES[0]!);

    const names: Array<HTMLElement> =
      await screen.findAllByText("Nightly sync");
    expect(names.length).toBeGreaterThanOrEqual(2);
    expect(runListCalls()[0]!.query["workflowId"]).toBeUndefined();
  });
});
