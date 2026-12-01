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
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import React from "react";
import ProjectSignalBudgetsCard, {
  EDIT_SIGNAL_BUDGETS_BUTTON_TITLE,
  PROJECT_SIGNAL_BUDGETS_MODAL_TEST_ID,
  PROJECT_SIGNAL_BUDGETS_TEST_ID,
  SAVE_SIGNAL_BUDGETS_BUTTON_TITLE,
} from "../../../../App/FeatureSet/Dashboard/src/Components/TelemetryIngestionBudget/ProjectSignalBudgetsCard";
import TelemetryIngestionBudgetBanner, {
  getTelemetryIngestionBudgetBannerNotice,
} from "../../../UI/Components/TelemetryIngestionBudget/TelemetryIngestionBudgetBanner";
import TelemetryIngestionBudgetStatusCard from "../../../UI/Components/TelemetryIngestionBudget/TelemetryIngestionBudgetStatusCard";
import { AlertType } from "../../../UI/Components/Alerts/Alert";
import Project from "../../../Models/DatabaseModels/Project";
import ProductType from "../../../Types/MeteredPlan/ProductType";
import ObjectID from "../../../Types/ObjectID";
import {
  TELEMETRY_INGESTION_BUDGET_BYTES_PER_GB,
  TelemetryIngestionBudgetLimitSource,
  TelemetryIngestionBudgetScope,
  TelemetryIngestionBudgetState,
  TelemetryIngestionBudgetStatus,
} from "../../../Types/Telemetry/TelemetryIngestionBudget";
import { Translator } from "../../../Types/Translator";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import PermissionGate from "../../../UI/Utils/PermissionGate";
import ProjectUtil from "../../../UI/Utils/Project";
import { createTranslator } from "../../../UI/Utils/TranslateTemplate";

const PROJECT_ID: ObjectID = new ObjectID(
  "44444444-4444-4444-8444-4444444444a1",
);
const GB: number = TELEMETRY_INGESTION_BUDGET_BYTES_PER_GB;
const english: Translator = createTranslator(undefined, "en");

const makeStatus: (
  overrides?: Partial<TelemetryIngestionBudgetStatus>,
) => TelemetryIngestionBudgetStatus = (
  overrides: Partial<TelemetryIngestionBudgetStatus> = {},
): TelemetryIngestionBudgetStatus => {
  return {
    dayStartsAt: "2026-12-01T00:00:00.000Z",
    resetsAt: "2026-12-02T00:00:00.000Z",
    resetTime: "00:00",
    timezone: "UTC",
    warningPercent: 80,
    countersAvailable: true,
    projectTotal: {
      dailyBudgetBytes: 10 * GB,
      dailyBudgetSource: TelemetryIngestionBudgetLimitSource.Project,
      rateLimitBytesPerSecond: null,
      rateLimitSource: null,
      usedBytes: 4 * GB,
      percentUsed: 40,
      droppedBytes: 0,
      droppedRequests: 0,
      throttledRequests: 0,
      state: TelemetryIngestionBudgetState.Ok,
      warningCrossedAt: null,
      exhaustedAt: null,
    },
    project: {
      scope: TelemetryIngestionBudgetScope.Project,
      signals: [
        {
          signal: ProductType.Logs,
          dailyBudgetBytes: 5 * GB,
          dailyBudgetSource: TelemetryIngestionBudgetLimitSource.ProjectShare,
          adminDailyBudgetBytes: 8 * GB,
          rateLimitBytesPerSecond: null,
          rateLimitSource: null,
          usedBytes: 2 * GB,
          percentUsed: 40,
          droppedBytes: 0,
          droppedRequests: 0,
          throttledRequests: 0,
          state: TelemetryIngestionBudgetState.Ok,
          warningCrossedAt: null,
          exhaustedAt: null,
        },
        {
          signal: ProductType.Traces,
          dailyBudgetBytes: null,
          dailyBudgetSource: null,
          adminDailyBudgetBytes: null,
          rateLimitBytesPerSecond: null,
          rateLimitSource: null,
          usedBytes: 2 * GB,
          percentUsed: null,
          droppedBytes: 0,
          droppedRequests: 0,
          throttledRequests: 0,
          state: TelemetryIngestionBudgetState.NoBudget,
          warningCrossedAt: null,
          exhaustedAt: null,
        },
      ],
    },
    ingestionKeys: [],
    teamsAndLabels: [],
    ...overrides,
  };
};

beforeEach(() => {
  jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);
  jest.spyOn(PermissionGate, "checkColumnUpdate").mockReturnValue({
    isAllowed: true,
    reason: null,
    missingPermission: null,
  } as never);
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("ProjectSignalBudgetsCard & ProjectSignalBudgetsModal", () => {
  test("displays saved signal shares, opens modal, validates against ceilings, shows over-allocation notice, and saves", async () => {
    const project: Project = new Project();
    project.id = PROJECT_ID;
    project.projectLogsDailyIngestionBudgetInGB = 5;

    jest.spyOn(ModelAPI, "getItem").mockResolvedValue(project);
    const updateSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(ModelAPI, "updateById")
      .mockResolvedValue(undefined as never);
    const onCountChange: ReturnType<typeof jest.fn> = jest.fn();
    const onSaved: ReturnType<typeof jest.fn> = jest.fn();

    render(
      <ProjectSignalBudgetsCard
        projectId={PROJECT_ID}
        budgetStatus={makeStatus()}
        onCountChange={onCountChange}
        onSaved={onSaved}
      />,
    );

    const card: HTMLElement = await screen.findByTestId(
      PROJECT_SIGNAL_BUDGETS_TEST_ID,
    );
    await waitFor(() => {
      expect(card).toHaveTextContent("Project total daily budget: 10 GB");
    });
    expect(
      screen.getByTestId(`project-signal-budget-row-${ProductType.Logs}`),
    ).toHaveTextContent("5 GB per day");
    expect(
      screen.getByTestId(`project-signal-budget-row-${ProductType.Traces}`),
    ).toHaveTextContent("Shared pool");
    expect(onCountChange).toHaveBeenCalledWith(1);

    // Open modal.
    fireEvent.click(
      screen.getByRole("button", { name: EDIT_SIGNAL_BUDGETS_BUTTON_TITLE }),
    );
    expect(
      screen.getByTestId(PROJECT_SIGNAL_BUDGETS_MODAL_TEST_ID),
    ).toBeInTheDocument();

    // Logs ceiling is admin 8 GB (tighter than total 10 GB): entering 9 GB shows inline error and disables Save.
    const logsInput: HTMLElement = screen.getByTestId(
      `project-signal-budget-input-${ProductType.Logs}`,
    );
    fireEvent.change(logsInput, { target: { value: "9" } });
    expect(
      screen.getByTestId(`project-signal-budget-error-${ProductType.Logs}`),
    ).toHaveTextContent("Cannot exceed the project limit of 8 GB");

    // Set Logs to 6 GB and Traces to 7 GB (sum = 13 GB > 10 GB total, both valid -> calm info note, Save enabled!).
    fireEvent.change(logsInput, { target: { value: "6" } });
    const tracesInput: HTMLElement = screen.getByTestId(
      `project-signal-budget-input-${ProductType.Traces}`,
    );
    fireEvent.change(tracesInput, { target: { value: "7" } });

    expect(
      screen.getByTestId(PROJECT_SIGNAL_BUDGETS_MODAL_TEST_ID),
    ).toHaveTextContent("Signal caps add up to more than 10 GB");

    fireEvent.click(
      screen.getByRole("button", { name: SAVE_SIGNAL_BUDGETS_BUTTON_TITLE }),
    );

    await waitFor(() => {
      expect(updateSpy).toHaveBeenCalledWith({
        modelType: Project,
        id: PROJECT_ID,
        data: {
          projectLogsDailyIngestionBudgetInGB: 6,
          projectTracesDailyIngestionBudgetInGB: 7,
          projectMetricsDailyIngestionBudgetInGB: null,
          projectProfilesDailyIngestionBudgetInGB: null,
          projectSecurityEventsDailyIngestionBudgetInGB: null,
        },
      });
    });
    expect(onSaved).toHaveBeenCalledTimes(1);
    expect(onCountChange).toHaveBeenLastCalledWith(2);
  });

  test("hides Edit button when caller lacks update permission on signal share columns", async () => {
    jest.spyOn(PermissionGate, "checkColumnUpdate").mockReturnValue({
      isAllowed: false,
      reason: "Only Project Owners and Admins can edit this.",
      missingPermission: null,
    } as never);
    jest.spyOn(ModelAPI, "getItem").mockResolvedValue(new Project());

    render(
      <ProjectSignalBudgetsCard
        projectId={PROJECT_ID}
        budgetStatus={makeStatus()}
      />,
    );

    await screen.findByTestId(PROJECT_SIGNAL_BUDGETS_TEST_ID);
    expect(
      screen.queryByRole("button", { name: EDIT_SIGNAL_BUDGETS_BUTTON_TITLE }),
    ).not.toBeInTheDocument();
  });
});

describe("TelemetryIngestionBudgetStatusCard and Banner with total budget", () => {
  test("StatusCard renders All Signals total row and ProjectShare source label", async () => {
    render(
      <TelemetryIngestionBudgetStatusCard
        fetchStatus={async () => {
          return makeStatus();
        }}
      />,
    );

    const totalRow: HTMLElement = await screen.findByTestId(
      "telemetry-ingestion-budget-row-project-total",
    );
    expect(totalRow).toHaveTextContent("All Signals");
    expect(totalRow).toHaveTextContent("4 GB(40%)");
    expect(totalRow).toHaveTextContent("10 GB");
    expect(totalRow).toHaveTextContent("Set for this project");

    const logsRow: HTMLElement = screen.getByTestId(
      `telemetry-ingestion-budget-row-project-${ProductType.Logs}`,
    );
    expect(logsRow).toHaveTextContent("Set by project admin");
  });

  test("Banner displays total exhaustion/warning notices and respects hideProjectTotal", async () => {
    const exhaustedTotal: TelemetryIngestionBudgetStatus = makeStatus({
      projectTotal: {
        dailyBudgetBytes: 10 * GB,
        dailyBudgetSource: TelemetryIngestionBudgetLimitSource.Project,
        rateLimitBytesPerSecond: null,
        rateLimitSource: null,
        usedBytes: 10 * GB,
        percentUsed: 100,
        droppedBytes: GB,
        droppedRequests: 5,
        throttledRequests: 0,
        state: TelemetryIngestionBudgetState.Exhausted,
        warningCrossedAt: null,
        exhaustedAt: null,
      },
    });

    const notice: ReturnType<typeof getTelemetryIngestionBudgetBannerNotice> =
      getTelemetryIngestionBudgetBannerNotice({
        status: exhaustedTotal,
        signal: ProductType.Traces,
        translator: english,
      });
    expect(notice?.type).toBe(AlertType.DANGER);
    expect(notice?.text).toContain("today's total ingestion budget");

    // When hideProjectTotal is true (used by SecurityEventsReadBudgetBanners), total banner is suppressed.
    const hiddenNotice: ReturnType<
      typeof getTelemetryIngestionBudgetBannerNotice
    > = getTelemetryIngestionBudgetBannerNotice({
      status: exhaustedTotal,
      signal: ProductType.Traces,
      translator: english,
      hideProjectTotal: true,
    });
    expect(hiddenNotice).toBeNull();

    // Warning total notice.
    const warningTotal: TelemetryIngestionBudgetStatus = makeStatus({
      projectTotal: {
        dailyBudgetBytes: 10 * GB,
        dailyBudgetSource: TelemetryIngestionBudgetLimitSource.Instance,
        rateLimitBytesPerSecond: null,
        rateLimitSource: null,
        usedBytes: 8.5 * GB,
        percentUsed: 85,
        droppedBytes: 0,
        droppedRequests: 0,
        throttledRequests: 0,
        state: TelemetryIngestionBudgetState.Warning,
        warningCrossedAt: null,
        exhaustedAt: null,
      },
    });
    render(
      <TelemetryIngestionBudgetBanner
        signal={ProductType.Traces}
        fetchStatus={async () => {
          return warningTotal;
        }}
      />,
    );
    expect(
      await screen.findByText(/85% of today's total ingestion budget/),
    ).toBeInTheDocument();
  });
});
