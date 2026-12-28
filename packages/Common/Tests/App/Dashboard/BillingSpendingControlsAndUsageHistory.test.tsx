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
import type { SpyInstance } from "jest-mock";
import React from "react";
import { MemoryRouter } from "react-router-dom";
import TelemetrySpendingGuardrailsCard, {
  DailyBudgetCapSummary,
  summarizeActiveDailyBudgets,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Billing/TelemetrySpendingGuardrailsCard";
import * as ProjectTelemetryIngestionBudget from "../../../../App/FeatureSet/Dashboard/src/Components/TelemetryIngestionBudget/ProjectTelemetryIngestionBudget";
import UsageHistoryResourceCell, {
  extractNonServiceEntityLookup,
  getUsageHistoryResourceTypeOptions,
  UsageHistoryEntityLookupInput,
} from "../../../../App/FeatureSet/Dashboard/src/Components/TelemetryUsage/UsageHistoryResourceCell";
import Service from "../../../Models/DatabaseModels/Service";
import TelemetryUsageBilling from "../../../Models/DatabaseModels/TelemetryUsageBilling";
import ProductType from "../../../Types/MeteredPlan/ProductType";
import ObjectID from "../../../Types/ObjectID";
import ServiceType from "../../../Types/Telemetry/ServiceType";
import {
  TELEMETRY_INGESTION_BUDGET_BYTES_PER_GB,
  TelemetryIngestionBudgetLimitSource,
  TelemetryIngestionBudgetScope,
  TelemetryIngestionBudgetSignal,
  TelemetryIngestionBudgetSignalStatus,
  TelemetryIngestionBudgetState,
  TelemetryIngestionBudgetStatus,
} from "../../../Types/Telemetry/TelemetryIngestionBudget";
import { DropdownOption } from "../../../UI/Components/Dropdown/Dropdown";
import Navigation from "../../../UI/Utils/Navigation";
import ProjectUtil from "../../../UI/Utils/Project";
import { createTranslator } from "../../../UI/Utils/TranslateTemplate";
import { Translator } from "../../../Types/Translator";

const PROJECT_ID: ObjectID = new ObjectID(
  "671eece5-2301-4b44-b5e2-6b615cb88837",
);
const HOST_ID: ObjectID = new ObjectID("22222222-2222-2222-2222-222222222222");
const DOCKER_ID: ObjectID = new ObjectID(
  "33333333-3333-3333-3333-333333333333",
);
const SERVICE_ID: ObjectID = new ObjectID(
  "44444444-4444-4444-4444-444444444444",
);

const ENGLISH_TRANSLATOR: Translator = createTranslator(undefined, "en");

function makeBudgetStatus(options: {
  projectTotalGB?: number | null;
  logsGB?: number | null;
  metricsGB?: number | null;
}): TelemetryIngestionBudgetStatus {
  const signalRow: (
    signal: TelemetryIngestionBudgetSignal,
    gb: number | null,
  ) => TelemetryIngestionBudgetSignalStatus = (
    signal: TelemetryIngestionBudgetSignal,
    gb: number | null,
  ): TelemetryIngestionBudgetSignalStatus => {
    const bytes: number | null =
      gb !== null ? gb * TELEMETRY_INGESTION_BUDGET_BYTES_PER_GB : null;
    return {
      signal,
      dailyBudgetBytes: bytes,
      dailyBudgetSource:
        bytes !== null ? TelemetryIngestionBudgetLimitSource.Project : null,
      rateLimitBytesPerSecond: null,
      rateLimitSource: null,
      usedBytes: 0,
      droppedBytes: 0,
      droppedRequests: 0,
      throttledRequests: 0,
      percentUsed: null,
      state:
        bytes !== null
          ? TelemetryIngestionBudgetState.Ok
          : TelemetryIngestionBudgetState.NoBudget,
      warningCrossedAt: null,
      exhaustedAt: null,
    };
  };

  const totalBytes: number | null =
    options.projectTotalGB !== undefined && options.projectTotalGB !== null
      ? options.projectTotalGB * TELEMETRY_INGESTION_BUDGET_BYTES_PER_GB
      : null;

  return {
    dayStartsAt: "2026-04-05T00:00:00.000Z",
    resetsAt: "2026-04-06T00:00:00.000Z",
    resetTime: "00:00",
    timezone: "UTC",
    warningPercent: 80,
    countersAvailable: true,
    projectTotal: {
      dailyBudgetBytes: totalBytes,
      dailyBudgetSource:
        totalBytes !== null
          ? TelemetryIngestionBudgetLimitSource.Project
          : null,
      rateLimitBytesPerSecond: null,
      rateLimitSource: null,
      usedBytes: 0,
      droppedBytes: 0,
      droppedRequests: 0,
      throttledRequests: 0,
      percentUsed: null,
      state:
        totalBytes !== null
          ? TelemetryIngestionBudgetState.Ok
          : TelemetryIngestionBudgetState.NoBudget,
      warningCrossedAt: null,
      exhaustedAt: null,
    },
    project: {
      scope: TelemetryIngestionBudgetScope.Project,
      signals: [
        signalRow(ProductType.Logs, options.logsGB ?? null),
        signalRow(ProductType.Traces, null),
        signalRow(ProductType.Metrics, options.metricsGB ?? null),
        signalRow(ProductType.Profiles, null),
        signalRow(ProductType.SecurityEvents, null),
      ],
    },
    ingestionKeys: [],
    teamsAndLabels: [],
  };
}

describe("UsageHistoryResourceCell and lookup helpers", () => {
  beforeEach(() => {
    jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
  });

  test("extractNonServiceEntityLookup skips Service rows, Unknown rows, and projectId, and deduplicates sorted IDs with typeHints", () => {
    const serviceRow: TelemetryUsageBilling = new TelemetryUsageBilling();
    const svc: Service = new Service();
    svc._id = SERVICE_ID.toString();
    svc.name = "checkout-api";
    serviceRow.service = svc;
    serviceRow.primaryEntityId = SERVICE_ID;
    serviceRow.primaryEntityType = ServiceType.OpenTelemetry;

    const hostRow1: TelemetryUsageBilling = new TelemetryUsageBilling();
    hostRow1.primaryEntityId = HOST_ID;
    hostRow1.primaryEntityType = ServiceType.Host;

    const hostRow2: TelemetryUsageBilling = new TelemetryUsageBilling();
    hostRow2.primaryEntityId = HOST_ID;
    hostRow2.primaryEntityType = ServiceType.Host;

    const dockerRow: TelemetryUsageBilling = new TelemetryUsageBilling();
    dockerRow.primaryEntityId = DOCKER_ID;
    dockerRow.primaryEntityType = ServiceType.DockerHost;

    const unknownRow: TelemetryUsageBilling = new TelemetryUsageBilling();
    unknownRow.primaryEntityId = PROJECT_ID;
    unknownRow.primaryEntityType = ServiceType.Unknown;

    const lookup: UsageHistoryEntityLookupInput = extractNonServiceEntityLookup(
      [serviceRow, hostRow1, hostRow2, dockerRow, unknownRow],
      PROJECT_ID.toString(),
    );

    expect(lookup.ids).toEqual([HOST_ID.toString(), DOCKER_ID.toString()]);
    expect(lookup.typeHints).toEqual({
      [HOST_ID.toString()]: ServiceType.Host,
      [DOCKER_ID.toString()]: ServiceType.DockerHost,
    });
  });

  test("getUsageHistoryResourceTypeOptions lists Host, DockerHost, KubernetesCluster, and Service", () => {
    const options: Array<DropdownOption> = getUsageHistoryResourceTypeOptions();
    const values: Array<string> = options.map((opt: DropdownOption): string => {
      return String(opt.value);
    });

    expect(values).toContain(ServiceType.OpenTelemetry);
    expect(values).toContain(ServiceType.Host);
    expect(values).toContain(ServiceType.DockerHost);
    expect(values).toContain(ServiceType.KubernetesCluster);
  });

  test("renders resolved Host name with link and type label", () => {
    const hostRow: TelemetryUsageBilling = new TelemetryUsageBilling();
    hostRow.primaryEntityId = HOST_ID;
    hostRow.primaryEntityType = ServiceType.Host;

    render(
      <MemoryRouter>
        <UsageHistoryResourceCell
          item={hostRow}
          projectId={PROJECT_ID}
          resolvedEntities={{
            [HOST_ID.toString()]: {
              id: HOST_ID.toString(),
              name: "srv03.webplus",
              entityType: ServiceType.Host,
              typeLabel: "Host",
            },
          }}
        />
      </MemoryRouter>,
    );

    expect(
      screen.getByTestId("usage-history-resolved-resource"),
    ).toBeInTheDocument();
    const link: HTMLElement = screen.getByTestId("usage-history-resource-link");
    expect(link).toHaveTextContent("srv03.webplus");
    expect(link.getAttribute("href")).toContain(HOST_ID.toString());
    expect(screen.getByText("Host")).toBeInTheDocument();
  });

  test("falls back to translated resource type when non-Service entity is not resolved", () => {
    const dockerRow: TelemetryUsageBilling = new TelemetryUsageBilling();
    dockerRow.primaryEntityId = DOCKER_ID;
    dockerRow.primaryEntityType = ServiceType.DockerHost;

    render(
      <MemoryRouter>
        <UsageHistoryResourceCell
          item={dockerRow}
          projectId={PROJECT_ID}
          resolvedEntities={{}}
        />
      </MemoryRouter>,
    );

    expect(screen.getByTestId("usage-history-type-fallback")).toHaveTextContent(
      "Docker Host",
    );
  });

  test("renders Unknown Service via ServiceElement when primaryEntityType is Unknown", () => {
    const unknownRow: TelemetryUsageBilling = new TelemetryUsageBilling();
    unknownRow.primaryEntityId = PROJECT_ID;
    unknownRow.primaryEntityType = ServiceType.Unknown;

    render(
      <MemoryRouter>
        <UsageHistoryResourceCell
          item={unknownRow}
          projectId={PROJECT_ID}
          resolvedEntities={{}}
        />
      </MemoryRouter>,
    );

    expect(screen.getByText("Unknown Service")).toBeInTheDocument();
  });
});

describe("summarizeActiveDailyBudgets and TelemetrySpendingGuardrailsCard", () => {
  beforeEach(() => {
    jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
  });

  test("summarizeActiveDailyBudgets reports no cap when neither project total nor signals have budgets", () => {
    const summary: DailyBudgetCapSummary = summarizeActiveDailyBudgets(
      makeBudgetStatus({}),
      ENGLISH_TRANSLATOR,
    );

    expect(summary.hasAnyCap).toBe(false);
    expect(summary.summaryText).toContain("No daily ingestion cap configured");
  });

  test("summarizeActiveDailyBudgets lists project total and per-signal daily caps", () => {
    const summary: DailyBudgetCapSummary = summarizeActiveDailyBudgets(
      makeBudgetStatus({ projectTotalGB: 100, logsGB: 50, metricsGB: 25 }),
      ENGLISH_TRANSLATOR,
    );

    expect(summary.hasAnyCap).toBe(true);
    expect(summary.summaryText).toContain("All signals: 100\u00A0GB per day");
    expect(summary.summaryText).toContain("Logs: 50\u00A0GB per day");
    expect(summary.summaryText).toContain("Metrics: 25\u00A0GB per day");
  });

  test("TelemetrySpendingGuardrailsCard shows Active status, Auto Recharge clarification, and navigation buttons", async () => {
    jest
      .spyOn(
        ProjectTelemetryIngestionBudget,
        "fetchProjectTelemetryIngestionBudgetStatus",
      )
      .mockResolvedValue(makeBudgetStatus({ logsGB: 50 }));

    const navigateSpy: SpyInstance<typeof Navigation.navigate> = jest
      .spyOn(Navigation, "navigate")
      .mockImplementation(() => {});

    render(
      <MemoryRouter>
        <TelemetrySpendingGuardrailsCard />
      </MemoryRouter>,
    );

    await waitFor(() => {
      expect(screen.getByText("Active")).toBeInTheDocument();
    });

    expect(screen.getByText("Logs: 50 GB per day")).toBeInTheDocument();
    expect(screen.getByText("Automatic Spend Alerts")).toBeInTheDocument();
    expect(screen.getByText("Enabled")).toBeInTheDocument();
    expect(
      screen.getByText("Metered Billing vs. Auto Recharge"),
    ).toBeInTheDocument();

    fireEvent.click(screen.getByText("Manage Usage & Budgets"));
    expect(navigateSpy).toHaveBeenCalledTimes(1);

    fireEvent.click(screen.getByText("Ingestion Key Limits"));
    expect(navigateSpy).toHaveBeenCalledTimes(2);
  });

  test("TelemetrySpendingGuardrailsCard shows No cap set when no daily budgets exist", async () => {
    jest
      .spyOn(
        ProjectTelemetryIngestionBudget,
        "fetchProjectTelemetryIngestionBudgetStatus",
      )
      .mockResolvedValue(makeBudgetStatus({}));

    render(
      <MemoryRouter>
        <TelemetrySpendingGuardrailsCard />
      </MemoryRouter>,
    );

    await waitFor(() => {
      expect(screen.getByText("No cap set")).toBeInTheDocument();
    });
  });
});
