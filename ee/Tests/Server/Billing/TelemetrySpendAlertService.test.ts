import Project from "Common/Models/DatabaseModels/Project";
import TelemetryUsageBilling from "Common/Models/DatabaseModels/TelemetryUsageBilling";
import User from "Common/Models/DatabaseModels/User";
import GlobalCache from "Common/Server/Infrastructure/GlobalCache";
import MailService from "Common/Server/Services/MailService";
import ProjectService from "Common/Server/Services/ProjectService";
import TelemetryUsageBillingService from "Common/Server/Services/TelemetryUsageBillingService";
import TelemetryUsageResourceNames from "Common/Server/Utils/TelemetryUsage/TelemetryUsageResourceNames";
import Decimal from "Common/Types/Decimal";
import Email from "Common/Types/Email";
import EmailTemplateType from "Common/Types/Email/EmailTemplateType";
import ProductType from "Common/Types/MeteredPlan/ProductType";
import ObjectID from "Common/Types/ObjectID";
import ServiceType from "Common/Types/Telemetry/ServiceType";
import { getJestSpyOn } from "Common/Tests/Spy";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import TelemetrySpendAlertService, {
  evaluateTelemetrySpendAlert,
  formatTopSourcesText,
  TELEMETRY_SPEND_ALERT_CACHE_NAMESPACE,
  TelemetrySpendEvaluation,
  TelemetrySpendRowInput,
} from "../../../Server/Billing/TelemetrySpendAlertService";

jest.mock("Common/Server/EnvironmentConfig", () => {
  return {
    ...(jest.requireActual("Common/Server/EnvironmentConfig") as Record<
      string,
      unknown
    >),
    __esModule: true,
    IsBillingEnabled: true,
    DashboardClientUrl: {
      toString: (): string => {
        return "https://oneuptime.example.test";
      },
    },
  };
});

const PROJECT_ID: string = "11111111-1111-1111-1111-111111111111";
const HOST_ID: string = "22222222-2222-2222-2222-222222222222";
const SERVICE_ID: string = "33333333-3333-3333-3333-333333333333";

function makeBillingRow(data: {
  utcDay: string;
  productType: ProductType;
  primaryEntityId: string;
  primaryEntityType?: ServiceType | null;
  dataIngestedInGB: number;
  totalCostInUSD: number;
}): TelemetryUsageBilling {
  const row: TelemetryUsageBilling = new TelemetryUsageBilling();
  row.createdAt = new Date(`${data.utcDay}T12:00:00.000Z`);
  row.productType = data.productType;
  row.primaryEntityId = new ObjectID(data.primaryEntityId);
  if (data.primaryEntityType) {
    row.primaryEntityType = data.primaryEntityType;
  }
  row.dataIngestedInGB = new Decimal(data.dataIngestedInGB);
  row.totalCostInUSD = new Decimal(data.totalCostInUSD);
  return row;
}

describe("evaluateTelemetrySpendAlert", () => {
  test("does not trigger below the $50 milestone and without a daily spike", () => {
    const rows: Array<TelemetrySpendRowInput> = [
      {
        utcDay: "2026-04-01",
        productType: ProductType.Logs,
        primaryEntityId: HOST_ID,
        primaryEntityType: ServiceType.Host,
        dataIngestedInGB: 20,
        totalCostInUSD: 5,
      },
      {
        utcDay: "2026-04-02",
        productType: ProductType.Logs,
        primaryEntityId: HOST_ID,
        primaryEntityType: ServiceType.Host,
        dataIngestedInGB: 25,
        totalCostInUSD: 6,
      },
    ];

    const result: TelemetrySpendEvaluation = evaluateTelemetrySpendAlert({
      projectId: PROJECT_ID,
      now: new Date("2026-04-02T18:00:00.000Z"),
      rows,
    });

    expect(result.monthKey).toBe("2026-04");
    expect(result.monthToDateCostInUSD).toBeCloseTo(11, 5);
    expect(result.milestoneTrigger).toBeNull();
    expect(result.spikeTrigger).toBeNull();
  });

  test("triggers the highest crossed monthly milestone and ranks top signal and top 3 sources", () => {
    const rows: Array<TelemetrySpendRowInput> = [
      {
        utcDay: "2026-04-05",
        productType: ProductType.Metrics,
        primaryEntityId: HOST_ID,
        primaryEntityType: ServiceType.Host,
        dataIngestedInGB: 400,
        totalCostInUSD: 120,
      },
      {
        utcDay: "2026-04-06",
        productType: ProductType.Metrics,
        primaryEntityId: HOST_ID,
        primaryEntityType: ServiceType.Host,
        dataIngestedInGB: 500,
        totalCostInUSD: 150,
      },
      {
        utcDay: "2026-04-06",
        productType: ProductType.Logs,
        primaryEntityId: SERVICE_ID,
        primaryEntityType: ServiceType.OpenTelemetry,
        dataIngestedInGB: 80,
        totalCostInUSD: 16,
      },
      {
        utcDay: "2026-04-06",
        productType: ProductType.Traces,
        primaryEntityId: "44444444-4444-4444-4444-444444444444",
        primaryEntityType: ServiceType.KubernetesCluster,
        dataIngestedInGB: 40,
        totalCostInUSD: 8,
      },
      {
        utcDay: "2026-04-06",
        productType: ProductType.Profiles,
        primaryEntityId: "55555555-5555-5555-5555-555555555555",
        primaryEntityType: ServiceType.DockerHost,
        dataIngestedInGB: 10,
        totalCostInUSD: 2,
      },
    ];

    const result: TelemetrySpendEvaluation = evaluateTelemetrySpendAlert({
      projectId: PROJECT_ID,
      now: new Date("2026-04-06T20:00:00.000Z"),
      rows,
    });

    expect(result.monthToDateCostInUSD).toBeCloseTo(296, 5);
    expect(result.milestoneTrigger).not.toBeNull();
    expect(result.milestoneTrigger?.thresholdInUSD).toBe(200);
    expect(result.milestoneTrigger?.dedupKey).toBe(
      `milestone:${PROJECT_ID}:2026-04:200`,
    );
    expect(result.topSignal).toEqual({
      productType: ProductType.Metrics,
      dataIngestedInGB: 900,
      totalCostInUSD: 270,
    });
    expect(result.topSources).toHaveLength(3);
    expect(result.topSources[0]?.primaryEntityId).toBe(HOST_ID);
    expect(result.topSources[1]?.primaryEntityId).toBe(SERVICE_ID);
  });

  test("triggers a daily spike when latest day is >= $10 and >= 3x trailing 7-day average across >= 3 prior days (including prior month)", () => {
    const rows: Array<TelemetrySpendRowInput> = [
      {
        utcDay: "2026-03-29",
        productType: ProductType.Metrics,
        primaryEntityId: HOST_ID,
        primaryEntityType: ServiceType.Host,
        dataIngestedInGB: 10,
        totalCostInUSD: 2,
      },
      {
        utcDay: "2026-03-30",
        productType: ProductType.Metrics,
        primaryEntityId: HOST_ID,
        primaryEntityType: ServiceType.Host,
        dataIngestedInGB: 10,
        totalCostInUSD: 2,
      },
      {
        utcDay: "2026-03-31",
        productType: ProductType.Metrics,
        primaryEntityId: HOST_ID,
        primaryEntityType: ServiceType.Host,
        dataIngestedInGB: 10,
        totalCostInUSD: 2,
      },
      {
        utcDay: "2026-04-01",
        productType: ProductType.Metrics,
        primaryEntityId: HOST_ID,
        primaryEntityType: ServiceType.Host,
        dataIngestedInGB: 120,
        totalCostInUSD: 18,
      },
    ];

    const result: TelemetrySpendEvaluation = evaluateTelemetrySpendAlert({
      projectId: PROJECT_ID,
      now: new Date("2026-04-01T15:00:00.000Z"),
      rows,
    });

    expect(result.monthToDateCostInUSD).toBeCloseTo(18, 5);
    expect(result.milestoneTrigger).toBeNull();
    expect(result.spikeTrigger).not.toBeNull();
    expect(result.spikeTrigger?.latestDay).toBe("2026-04-01");
    expect(result.spikeTrigger?.baselineDailyCostInUSD).toBeCloseTo(2, 5);
    expect(result.spikeTrigger?.ratio).toBeCloseTo(9, 5);
    expect(result.spikeTrigger?.dedupKey).toBe(
      `spike:${PROJECT_ID}:2026-04-01`,
    );
  });

  test("does not trigger a daily spike when prior baseline is below $1 or fewer than 3 prior days", () => {
    const lowBaselineRows: Array<TelemetrySpendRowInput> = [
      {
        utcDay: "2026-04-01",
        productType: ProductType.Logs,
        primaryEntityId: HOST_ID,
        primaryEntityType: ServiceType.Host,
        dataIngestedInGB: 1,
        totalCostInUSD: 0.5,
      },
      {
        utcDay: "2026-04-02",
        productType: ProductType.Logs,
        primaryEntityId: HOST_ID,
        primaryEntityType: ServiceType.Host,
        dataIngestedInGB: 1,
        totalCostInUSD: 0.5,
      },
      {
        utcDay: "2026-04-03",
        productType: ProductType.Logs,
        primaryEntityId: HOST_ID,
        primaryEntityType: ServiceType.Host,
        dataIngestedInGB: 1,
        totalCostInUSD: 0.5,
      },
      {
        utcDay: "2026-04-04",
        productType: ProductType.Logs,
        primaryEntityId: HOST_ID,
        primaryEntityType: ServiceType.Host,
        dataIngestedInGB: 50,
        totalCostInUSD: 15,
      },
    ];

    const lowBaseline: TelemetrySpendEvaluation = evaluateTelemetrySpendAlert({
      projectId: PROJECT_ID,
      now: new Date("2026-04-04T15:00:00.000Z"),
      rows: lowBaselineRows,
    });

    expect(lowBaseline.spikeTrigger).toBeNull();

    const tooFewDays: TelemetrySpendEvaluation = evaluateTelemetrySpendAlert({
      projectId: PROJECT_ID,
      now: new Date("2026-04-03T15:00:00.000Z"),
      rows: [
        {
          utcDay: "2026-04-01",
          productType: ProductType.Logs,
          primaryEntityId: HOST_ID,
          primaryEntityType: ServiceType.Host,
          dataIngestedInGB: 10,
          totalCostInUSD: 2,
        },
        {
          utcDay: "2026-04-02",
          productType: ProductType.Logs,
          primaryEntityId: HOST_ID,
          primaryEntityType: ServiceType.Host,
          dataIngestedInGB: 10,
          totalCostInUSD: 2,
        },
        {
          utcDay: "2026-04-03",
          productType: ProductType.Logs,
          primaryEntityId: HOST_ID,
          primaryEntityType: ServiceType.Host,
          dataIngestedInGB: 100,
          totalCostInUSD: 25,
        },
      ],
    });

    expect(tooFewDays.spikeTrigger).toBeNull();
  });
});

describe("formatTopSourcesText", () => {
  test("formats resolved names, Unknown Service, and unresolved entity fallbacks", () => {
    const resolvedNames: Map<string, string> = new Map([[HOST_ID, "srv03"]]);

    const formatted: string = formatTopSourcesText({
      sources: [
        {
          primaryEntityId: HOST_ID,
          primaryEntityType: ServiceType.Host,
          dataIngestedInGB: 250.45,
          totalCostInUSD: 120.5,
        },
        {
          primaryEntityId: PROJECT_ID,
          primaryEntityType: ServiceType.Unknown,
          dataIngestedInGB: 12.34,
          totalCostInUSD: 4.2,
        },
        {
          primaryEntityId: SERVICE_ID,
          primaryEntityType: ServiceType.KubernetesCluster,
          dataIngestedInGB: 5,
          totalCostInUSD: 1.5,
        },
      ],
      resolvedNames,
      projectId: PROJECT_ID,
    });

    expect(formatted).toContain("srv03 (Host): 250.5 GB ($120.50)");
    expect(formatted).toContain("Unknown Service: 12.34 GB ($4.20)");
    expect(formatted).toContain("Kubernetes Cluster: 5.00 GB ($1.50)");
  });
});

describe("TelemetrySpendAlertService.evaluateAndNotify", () => {
  let cacheKeys: Set<string>;
  let sendMailSpy: jest.SpyInstance;
  let setIfNotExistsSpy: jest.SpyInstance;

  beforeEach(() => {
    cacheKeys = new Set();
    setIfNotExistsSpy = getJestSpyOn(
      GlobalCache,
      "setStringIfNotExists",
    ).mockImplementation(async (namespace: string, key: string) => {
      const fullKey: string = `${namespace}:${key}`;
      if (cacheKeys.has(fullKey)) {
        return false;
      }
      cacheKeys.add(fullKey);
      return true;
    });

    const project: Project = new Project();
    project._id = PROJECT_ID;
    project.name = "Webplus Production";
    project.financeAccountingEmail =
      "finance@webplus.example, owner@webplus.example";

    getJestSpyOn(ProjectService, "findOneById").mockResolvedValue(project);

    const owner: User = new User();
    owner._id = "99999999-9999-9999-9999-999999999999";
    owner.email = new Email("owner@webplus.example");
    getJestSpyOn(ProjectService, "getOwners").mockResolvedValue([owner]);

    getJestSpyOn(TelemetryUsageResourceNames, "resolve").mockResolvedValue(
      new Map([[HOST_ID, "srv03.webplus"]]),
    );

    sendMailSpy = getJestSpyOn(MailService, "sendMail").mockResolvedValue(
      undefined,
    );
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("emails deduplicated owners and finance contacts once per milestone, then falls back to spike if milestone already alerted", async () => {
    const rows: Array<TelemetryUsageBilling> = [
      makeBillingRow({
        utcDay: "2026-04-01",
        productType: ProductType.Metrics,
        primaryEntityId: HOST_ID,
        primaryEntityType: ServiceType.Host,
        dataIngestedInGB: 10,
        totalCostInUSD: 2,
      }),
      makeBillingRow({
        utcDay: "2026-04-02",
        productType: ProductType.Metrics,
        primaryEntityId: HOST_ID,
        primaryEntityType: ServiceType.Host,
        dataIngestedInGB: 10,
        totalCostInUSD: 2,
      }),
      makeBillingRow({
        utcDay: "2026-04-03",
        productType: ProductType.Metrics,
        primaryEntityId: HOST_ID,
        primaryEntityType: ServiceType.Host,
        dataIngestedInGB: 10,
        totalCostInUSD: 2,
      }),
      makeBillingRow({
        utcDay: "2026-04-04",
        productType: ProductType.Metrics,
        primaryEntityId: HOST_ID,
        primaryEntityType: ServiceType.Host,
        dataIngestedInGB: 300,
        totalCostInUSD: 60,
      }),
    ];

    getJestSpyOn(TelemetryUsageBillingService, "findBy").mockResolvedValue(
      rows,
    );

    const now: Date = new Date("2026-04-04T20:00:00.000Z");

    // First run fires the $50 milestone alert (preferred over simultaneous spike).
    const firstSent: boolean =
      await TelemetrySpendAlertService.evaluateAndNotify(
        new ObjectID(PROJECT_ID),
        { now },
      );

    expect(firstSent).toBe(true);
    expect(sendMailSpy).toHaveBeenCalledTimes(2); // owner + finance (deduplicated)
    expect(setIfNotExistsSpy).toHaveBeenCalledWith(
      TELEMETRY_SPEND_ALERT_CACHE_NAMESPACE,
      `milestone:${PROJECT_ID}:2026-04:50`,
      now.toISOString(),
      expect.objectContaining({ expiresInSeconds: expect.any(Number) }),
    );

    const firstMailCall: Record<string, unknown> = sendMailSpy.mock
      .calls[0]![0] as Record<string, unknown>;
    expect(firstMailCall["templateType"]).toBe(
      EmailTemplateType.TelemetrySpendAlert,
    );
    expect(String(firstMailCall["subject"])).toContain("crossed $50");
    const vars: Record<string, string> = firstMailCall["vars"] as Record<
      string,
      string
    >;
    expect(vars["projectName"]).toBe("Webplus Production");
    expect(vars["topSources"]).toContain("srv03.webplus (Host)");
    expect(vars["usageLink"]).toBe(
      `https://oneuptime.example.test/dashboard/${PROJECT_ID}/settings/usage-history`,
    );
    expect(vars["billingLink"]).toBe(
      `https://oneuptime.example.test/dashboard/${PROJECT_ID}/settings/billing`,
    );

    // Second run on the same day: milestone is already fenced, falls back to spike fence.
    sendMailSpy.mockClear();
    const secondSent: boolean =
      await TelemetrySpendAlertService.evaluateAndNotify(
        new ObjectID(PROJECT_ID),
        { now },
      );

    expect(secondSent).toBe(true);
    expect(sendMailSpy).toHaveBeenCalledTimes(2);
    const spikeCall: Record<string, unknown> = sendMailSpy.mock
      .calls[0]![0] as Record<string, unknown>;
    expect(String(spikeCall["subject"])).toContain("Telemetry Spend Spike");

    // Third run: both milestone and spike are fenced, nothing sent.
    sendMailSpy.mockClear();
    const thirdSent: boolean =
      await TelemetrySpendAlertService.evaluateAndNotify(
        new ObjectID(PROJECT_ID),
        { now },
      );

    expect(thirdSent).toBe(false);
    expect(sendMailSpy).not.toHaveBeenCalled();
  });

  test("fails closed when Valkey cache is unavailable so no duplicate alerts can spam", async () => {
    getJestSpyOn(TelemetryUsageBillingService, "findBy").mockResolvedValue([
      makeBillingRow({
        utcDay: "2026-04-04",
        productType: ProductType.Logs,
        primaryEntityId: HOST_ID,
        primaryEntityType: ServiceType.Host,
        dataIngestedInGB: 400,
        totalCostInUSD: 80,
      }),
    ]);

    setIfNotExistsSpy.mockRejectedValue(new Error("Valkey unavailable"));

    const sent: boolean = await TelemetrySpendAlertService.evaluateAndNotify(
      new ObjectID(PROJECT_ID),
      { now: new Date("2026-04-04T20:00:00.000Z") },
    );

    expect(sent).toBe(false);
    expect(sendMailSpy).not.toHaveBeenCalled();
  });
});
