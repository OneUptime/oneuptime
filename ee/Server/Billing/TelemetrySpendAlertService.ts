import Project from "Common/Models/DatabaseModels/Project";
import TelemetryUsageBilling from "Common/Models/DatabaseModels/TelemetryUsageBilling";
import User from "Common/Models/DatabaseModels/User";
import {
  DashboardClientUrl,
  IsBillingEnabled,
} from "Common/Server/EnvironmentConfig";
import GlobalCache from "Common/Server/Infrastructure/GlobalCache";
import MailService from "Common/Server/Services/MailService";
import ProjectService from "Common/Server/Services/ProjectService";
import TelemetryUsageBillingService from "Common/Server/Services/TelemetryUsageBillingService";
import QueryHelper from "Common/Server/Types/Database/QueryHelper";
import logger from "Common/Server/Utils/Logger";
import TelemetryUsageResourceNames from "Common/Server/Utils/TelemetryUsage/TelemetryUsageResourceNames";
import LIMIT_MAX from "Common/Types/Database/LimitMax";
import OneUptimeDate from "Common/Types/Date";
import Email from "Common/Types/Email";
import EmailTemplateType from "Common/Types/Email/EmailTemplateType";
import ProductType from "Common/Types/MeteredPlan/ProductType";
import ObjectID from "Common/Types/ObjectID";
import ServiceType from "Common/Types/Telemetry/ServiceType";

/*
 * Automatic metered telemetry spend alerts for OneUptime Cloud projects.
 *
 * Runs at the end of a project's daily metered report pass (MeteredReportPass)
 * so project owners and finance/accounting contacts are notified as soon as
 * telemetry spend crosses a monthly milestone ($50, $200, $500, $1,000, ...)
 * or spikes sharply (>3x recent daily run rate) — rather than discovering a
 * surprise charge at the end of the billing cycle.
 *
 * Deduplication uses atomic Valkey SET NX EX fences and fails closed if Valkey
 * is unavailable, so transient cache outages never spam duplicate emails.
 */

export const TELEMETRY_SPEND_ALERT_MILESTONES_IN_USD: ReadonlyArray<number> = [
  50, 200, 500, 1000, 2500, 5000,
];

export const TELEMETRY_SPEND_SPIKE_MIN_DAILY_USD: number = 10;
export const TELEMETRY_SPEND_SPIKE_MIN_BASELINE_USD: number = 1;
export const TELEMETRY_SPEND_SPIKE_MIN_BASELINE_DAYS: number = 3;
export const TELEMETRY_SPEND_SPIKE_MULTIPLIER: number = 3;
export const TELEMETRY_SPEND_SPIKE_BASELINE_WINDOW_DAYS: number = 7;

export const TELEMETRY_SPEND_ALERT_CACHE_NAMESPACE: string =
  "Billing.TelemetrySpendAlert";
export const TELEMETRY_SPEND_MILESTONE_TTL_SECONDS: number = 45 * 24 * 60 * 60;
export const TELEMETRY_SPEND_SPIKE_TTL_SECONDS: number = 14 * 24 * 60 * 60;

export interface TelemetrySpendRowInput {
  utcDay: string; // YYYY-MM-DD
  productType: ProductType;
  primaryEntityId: string;
  primaryEntityType: ServiceType | null;
  dataIngestedInGB: number;
  totalCostInUSD: number;
}

export interface TelemetrySpendTopSource {
  primaryEntityId: string;
  primaryEntityType: ServiceType | null;
  dataIngestedInGB: number;
  totalCostInUSD: number;
}

export interface TelemetrySpendTopSignal {
  productType: ProductType;
  dataIngestedInGB: number;
  totalCostInUSD: number;
}

export type TelemetrySpendAlertTrigger =
  | {
      kind: "milestone";
      thresholdInUSD: number;
      monthKey: string; // YYYY-MM
      dedupKey: string;
      ttlSeconds: number;
    }
  | {
      kind: "spike";
      latestDay: string; // YYYY-MM-DD
      latestDayCostInUSD: number;
      baselineDailyCostInUSD: number;
      ratio: number;
      dedupKey: string;
      ttlSeconds: number;
    };

export interface TelemetrySpendEvaluation {
  monthKey: string;
  monthToDateCostInUSD: number;
  latestDay: string | null;
  latestDayCostInUSD: number;
  baselineDailyCostInUSD: number | null;
  topSignal: TelemetrySpendTopSignal | null;
  topSources: Array<TelemetrySpendTopSource>;
  milestoneTrigger: Extract<
    TelemetrySpendAlertTrigger,
    { kind: "milestone" }
  > | null;
  spikeTrigger: Extract<TelemetrySpendAlertTrigger, { kind: "spike" }> | null;
}

const formatUsd: (amount: number) => string = (amount: number): string => {
  return `$${amount.toLocaleString("en-US", {
    minimumFractionDigits: 2,
    maximumFractionDigits: 2,
  })}`;
};

const formatWholeUsd: (amount: number) => string = (amount: number): string => {
  return `$${amount.toLocaleString("en-US", {
    maximumFractionDigits: 0,
  })}`;
};

const formatGb: (gb: number) => string = (gb: number): string => {
  return `${gb.toLocaleString("en-US", {
    minimumFractionDigits: gb >= 100 ? 1 : 2,
    maximumFractionDigits: gb >= 100 ? 1 : 2,
  })} GB`;
};

const toUtcDayKey: (date: Date) => string = (date: Date): string => {
  return date.toISOString().slice(0, 10);
};

const addUtcDays: (utcDay: string, deltaDays: number) => string = (
  utcDay: string,
  deltaDays: number,
): string => {
  const date: Date = new Date(`${utcDay}T00:00:00.000Z`);
  date.setUTCDate(date.getUTCDate() + deltaDays);
  return toUtcDayKey(date);
};

export const evaluateTelemetrySpendAlert: (data: {
  projectId: string;
  now: Date;
  rows: ReadonlyArray<TelemetrySpendRowInput>;
}) => TelemetrySpendEvaluation = (data: {
  projectId: string;
  now: Date;
  rows: ReadonlyArray<TelemetrySpendRowInput>;
}): TelemetrySpendEvaluation => {
  const monthKey: string = data.now.toISOString().slice(0, 7); // YYYY-MM
  const monthPrefix: string = `${monthKey}-`;

  interface SourceAccumulator {
    primaryEntityId: string;
    primaryEntityType: ServiceType | null;
    gb: number;
    usd: number;
  }

  const costByDay: Map<string, number> = new Map();
  const signalTotals: Map<ProductType, { gb: number; usd: number }> = new Map();
  const sourceTotals: Map<string, SourceAccumulator> = new Map();

  let monthToDateCostInUSD: number = 0;

  for (const row of data.rows) {
    if (!Number.isFinite(row.totalCostInUSD) || row.totalCostInUSD <= 0) {
      continue;
    }

    costByDay.set(
      row.utcDay,
      (costByDay.get(row.utcDay) || 0) + row.totalCostInUSD,
    );

    if (row.utcDay.startsWith(monthPrefix)) {
      monthToDateCostInUSD += row.totalCostInUSD;

      const signalAcc: { gb: number; usd: number } = signalTotals.get(
        row.productType,
      ) || { gb: 0, usd: 0 };
      signalAcc.gb += Number.isFinite(row.dataIngestedInGB)
        ? row.dataIngestedInGB
        : 0;
      signalAcc.usd += row.totalCostInUSD;
      signalTotals.set(row.productType, signalAcc);

      const sourceAcc: SourceAccumulator = sourceTotals.get(
        row.primaryEntityId,
      ) || {
        primaryEntityId: row.primaryEntityId,
        primaryEntityType: row.primaryEntityType,
        gb: 0,
        usd: 0,
      };
      sourceAcc.gb += Number.isFinite(row.dataIngestedInGB)
        ? row.dataIngestedInGB
        : 0;
      sourceAcc.usd += row.totalCostInUSD;
      if (!sourceAcc.primaryEntityType && row.primaryEntityType) {
        sourceAcc.primaryEntityType = row.primaryEntityType;
      }
      sourceTotals.set(row.primaryEntityId, sourceAcc);
    }
  }

  // Latest UTC day with billable usage inside the current month.
  const currentMonthDays: Array<string> = Array.from(costByDay.keys())
    .filter((day: string): boolean => {
      return day.startsWith(monthPrefix);
    })
    .sort();

  const latestDay: string | null =
    currentMonthDays.length > 0
      ? currentMonthDays[currentMonthDays.length - 1]!
      : null;
  const latestDayCostInUSD: number = latestDay
    ? costByDay.get(latestDay) || 0
    : 0;

  // Compute trailing 7-day baseline immediately prior to latestDay.
  let baselineDailyCostInUSD: number | null = null;
  if (latestDay) {
    const windowStart: string = addUtcDays(
      latestDay,
      -TELEMETRY_SPEND_SPIKE_BASELINE_WINDOW_DAYS,
    );
    const priorCosts: Array<number> = [];
    for (const [day, cost] of costByDay.entries()) {
      if (day >= windowStart && day < latestDay && cost > 0) {
        priorCosts.push(cost);
      }
    }

    if (priorCosts.length >= TELEMETRY_SPEND_SPIKE_MIN_BASELINE_DAYS) {
      const sum: number = priorCosts.reduce((a: number, b: number): number => {
        return a + b;
      }, 0);
      baselineDailyCostInUSD = sum / priorCosts.length;
    }
  }

  let topSignal: TelemetrySpendTopSignal | null = null;
  for (const [productType, totals] of signalTotals.entries()) {
    if (!topSignal || totals.usd > topSignal.totalCostInUSD) {
      topSignal = {
        productType,
        dataIngestedInGB: totals.gb,
        totalCostInUSD: totals.usd,
      };
    }
  }

  const topSources: Array<TelemetrySpendTopSource> = Array.from(
    sourceTotals.values(),
  )
    .sort((a: SourceAccumulator, b: SourceAccumulator): number => {
      return b.usd - a.usd;
    })
    .slice(0, 3)
    .map((entry: SourceAccumulator): TelemetrySpendTopSource => {
      return {
        primaryEntityId: entry.primaryEntityId,
        primaryEntityType: entry.primaryEntityType,
        dataIngestedInGB: entry.gb,
        totalCostInUSD: entry.usd,
      };
    });

  // Highest crossed milestone this month.
  let crossedMilestone: number | null = null;
  for (const milestone of TELEMETRY_SPEND_ALERT_MILESTONES_IN_USD) {
    if (monthToDateCostInUSD >= milestone) {
      crossedMilestone = milestone;
    }
  }

  const milestoneTrigger: TelemetrySpendEvaluation["milestoneTrigger"] =
    crossedMilestone !== null
      ? {
          kind: "milestone",
          thresholdInUSD: crossedMilestone,
          monthKey: monthKey,
          dedupKey: `milestone:${data.projectId}:${monthKey}:${crossedMilestone}`,
          ttlSeconds: TELEMETRY_SPEND_MILESTONE_TTL_SECONDS,
        }
      : null;

  const spikeTrigger: TelemetrySpendEvaluation["spikeTrigger"] =
    latestDay &&
    baselineDailyCostInUSD !== null &&
    latestDayCostInUSD >= TELEMETRY_SPEND_SPIKE_MIN_DAILY_USD &&
    baselineDailyCostInUSD >= TELEMETRY_SPEND_SPIKE_MIN_BASELINE_USD &&
    latestDayCostInUSD >=
      baselineDailyCostInUSD * TELEMETRY_SPEND_SPIKE_MULTIPLIER
      ? {
          kind: "spike",
          latestDay: latestDay,
          latestDayCostInUSD: latestDayCostInUSD,
          baselineDailyCostInUSD: baselineDailyCostInUSD,
          ratio: latestDayCostInUSD / baselineDailyCostInUSD,
          dedupKey: `spike:${data.projectId}:${latestDay}`,
          ttlSeconds: TELEMETRY_SPEND_SPIKE_TTL_SECONDS,
        }
      : null;

  return {
    monthKey,
    monthToDateCostInUSD,
    latestDay,
    latestDayCostInUSD,
    baselineDailyCostInUSD,
    topSignal,
    topSources,
    milestoneTrigger,
    spikeTrigger,
  };
};

const SERVICE_TYPE_LABELS: Readonly<Record<string, string>> = {
  [ServiceType.OpenTelemetry]: "Service",
  [ServiceType.RealUserMonitor]: "RUM Application",
  [ServiceType.Host]: "Host",
  [ServiceType.DockerHost]: "Docker Host",
  [ServiceType.PodmanHost]: "Podman Host",
  [ServiceType.KubernetesCluster]: "Kubernetes Cluster",
  [ServiceType.ProxmoxCluster]: "Proxmox Cluster",
  [ServiceType.OpenStackCloud]: "OpenStack Cloud",
  [ServiceType.CephCluster]: "Ceph Cluster",
  [ServiceType.StorageArray]: "Storage Array",
  [ServiceType.DockerSwarmCluster]: "Docker Swarm Cluster",
  [ServiceType.VMwareVCenter]: "vCenter",
  [ServiceType.XcpNgPool]: "XCP-ng Pool",
  [ServiceType.IoTDevice]: "IoT Fleet",
  [ServiceType.ServerlessFunction]: "Serverless Function",
  [ServiceType.CloudResource]: "Cloud Resource",
  [ServiceType.DatabaseServer]: "Database",
  [ServiceType.NetworkDevice]: "Network Device",
  [ServiceType.ScheduledMaintenance]: "Scheduled Maintenance",
};

const getServiceTypeLabel: (entityType: ServiceType | null) => string | null = (
  entityType: ServiceType | null,
): string | null => {
  if (!entityType) {
    return null;
  }

  return SERVICE_TYPE_LABELS[entityType] || entityType;
};

export const formatTopSourcesText: (data: {
  sources: ReadonlyArray<TelemetrySpendTopSource>;
  resolvedNames: Map<string, string>;
  projectId: string;
}) => string = (data: {
  sources: ReadonlyArray<TelemetrySpendTopSource>;
  resolvedNames: Map<string, string>;
  projectId: string;
}): string => {
  if (data.sources.length === 0) {
    return "";
  }

  return data.sources
    .map((source: TelemetrySpendTopSource): string => {
      const resolvedName: string | undefined = data.resolvedNames.get(
        source.primaryEntityId,
      );
      const isUnknown: boolean =
        source.primaryEntityType === ServiceType.Unknown ||
        source.primaryEntityId === data.projectId;
      const typeLabel: string | null = getServiceTypeLabel(
        source.primaryEntityType,
      );
      const name: string = resolvedName
        ? resolvedName
        : isUnknown
          ? "Unknown Service"
          : typeLabel || source.primaryEntityId;
      const typePart: string =
        resolvedName && typeLabel ? ` (${typeLabel})` : "";

      return `${name}${typePart}: ${formatGb(source.dataIngestedInGB)} (${formatUsd(source.totalCostInUSD)})`;
    })
    .join(" · ");
};

const readNumericDecimal: (value: unknown) => number = (
  value: unknown,
): number => {
  if (typeof value === "number") {
    return Number.isFinite(value) ? value : 0;
  }

  if (
    value &&
    typeof value === "object" &&
    "value" in (value as Record<string, unknown>)
  ) {
    const num: number = Number((value as Record<string, unknown>)["value"]);
    return Number.isFinite(num) ? num : 0;
  }

  const num: number = Number(value);
  return Number.isFinite(num) ? num : 0;
};

export default class TelemetrySpendAlertService {
  public static async evaluateAndNotify(
    projectId: ObjectID,
    options?: { now?: Date | undefined },
  ): Promise<boolean> {
    if (!IsBillingEnabled) {
      return false;
    }

    if (
      typeof TelemetryUsageBillingService.findBy !== "function" ||
      typeof GlobalCache.setStringIfNotExists !== "function"
    ) {
      return false;
    }

    const now: Date = options?.now || OneUptimeDate.getCurrentDate();
    const monthStart: Date = new Date(
      Date.UTC(now.getUTCFullYear(), now.getUTCMonth(), 1, 0, 0, 0, 0),
    );
    const lookbackStart: Date = new Date(monthStart.getTime());
    lookbackStart.setUTCDate(
      lookbackStart.getUTCDate() -
        (TELEMETRY_SPEND_SPIKE_BASELINE_WINDOW_DAYS + 1),
    );

    const billingRows: Array<TelemetryUsageBilling> =
      await TelemetryUsageBillingService.findBy({
        query: {
          projectId: projectId,
          createdAt: QueryHelper.greaterThanEqualTo(lookbackStart),
          totalCostInUSD: QueryHelper.greaterThan(0),
        },
        select: {
          createdAt: true,
          productType: true,
          primaryEntityId: true,
          primaryEntityType: true,
          dataIngestedInGB: true,
          totalCostInUSD: true,
        },
        skip: 0,
        limit: LIMIT_MAX,
        props: {
          isRoot: true,
        },
      });

    if (!billingRows || billingRows.length === 0) {
      return false;
    }

    const normalizedRows: Array<TelemetrySpendRowInput> = [];
    for (const row of billingRows) {
      if (!row.createdAt || !row.productType || !row.primaryEntityId) {
        continue;
      }

      const createdDate: Date = OneUptimeDate.fromString(row.createdAt);
      normalizedRows.push({
        utcDay: toUtcDayKey(createdDate),
        productType: row.productType,
        primaryEntityId: row.primaryEntityId.toString(),
        primaryEntityType: row.primaryEntityType || null,
        dataIngestedInGB: readNumericDecimal(row.dataIngestedInGB),
        totalCostInUSD: readNumericDecimal(row.totalCostInUSD),
      });
    }

    const evaluation: TelemetrySpendEvaluation = evaluateTelemetrySpendAlert({
      projectId: projectId.toString(),
      now: now,
      rows: normalizedRows,
    });

    /*
     * Prefer the milestone alert when both a milestone and a daily spike fire
     * on the same day so the customer receives one concise email instead of
     * two back-to-back alerts. Fall back to the spike trigger if the milestone
     * was already sent earlier in the month.
     */
    const candidates: Array<TelemetrySpendAlertTrigger> = [];
    if (evaluation.milestoneTrigger) {
      candidates.push(evaluation.milestoneTrigger);
    }
    if (evaluation.spikeTrigger) {
      candidates.push(evaluation.spikeTrigger);
    }

    if (candidates.length === 0) {
      return false;
    }

    let acquiredTrigger: TelemetrySpendAlertTrigger | null = null;
    for (const trigger of candidates) {
      try {
        const acquired: boolean = await GlobalCache.setStringIfNotExists(
          TELEMETRY_SPEND_ALERT_CACHE_NAMESPACE,
          trigger.dedupKey,
          now.toISOString(),
          { expiresInSeconds: trigger.ttlSeconds },
        );

        if (acquired) {
          acquiredTrigger = trigger;
          break;
        }
      } catch (err) {
        // Fail closed when cache is unavailable so we never spam duplicate emails.
        logger.warn(
          `TelemetrySpendAlertService: cache unavailable while checking dedup fence for project ${projectId.toString()}; skipping spend alert.`,
        );
        logger.warn(err);
        return false;
      }
    }

    if (!acquiredTrigger) {
      return false;
    }

    const project: Project | null = await ProjectService.findOneById({
      id: projectId,
      select: {
        _id: true,
        name: true,
        financeAccountingEmail: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!project) {
      return false;
    }

    const recipients: Array<{ email: Email; userId?: ObjectID | undefined }> =
      [];
    const seenEmails: Set<string> = new Set();

    const addRecipient: (
      email: Email,
      userId?: ObjectID | undefined,
    ) => void = (email: Email, userId?: ObjectID | undefined): void => {
      const normalized: string = email.toString().trim().toLowerCase();
      if (!normalized || seenEmails.has(normalized)) {
        return;
      }
      seenEmails.add(normalized);
      recipients.push({ email, userId });
    };

    const owners: Array<User> = await ProjectService.getOwners(projectId);
    for (const owner of owners) {
      if (owner.email) {
        addRecipient(owner.email, owner.id || undefined);
      }
    }

    if (project.financeAccountingEmail) {
      try {
        const financeEmails: Array<Email> = Email.parseList(
          project.financeAccountingEmail,
        );
        for (const financeEmail of financeEmails) {
          addRecipient(financeEmail);
        }
      } catch (err) {
        logger.warn(
          `TelemetrySpendAlertService: could not parse financeAccountingEmail for project ${projectId.toString()}: ${err}`,
        );
      }
    }

    if (recipients.length === 0) {
      return false;
    }

    let resolvedNames: Map<string, string> = new Map();
    if (evaluation.topSources.length > 0) {
      try {
        resolvedNames = await TelemetryUsageResourceNames.resolve({
          projectId: projectId,
          resources: evaluation.topSources.map(
            (source: TelemetrySpendTopSource) => {
              return {
                primaryEntityId: source.primaryEntityId,
                primaryEntityType: source.primaryEntityType,
              };
            },
          ),
          props: {
            isRoot: true,
          },
        });
      } catch (err) {
        logger.debug(
          `TelemetrySpendAlertService: could not resolve top resource names for project ${projectId.toString()}: ${err}`,
        );
      }
    }

    const projectName: string = project.name || "Project";
    const usageLink: string = DashboardClientUrl
      ? `${DashboardClientUrl.toString()}/dashboard/${projectId.toString()}/settings/usage-history`
      : "";
    const billingLink: string = DashboardClientUrl
      ? `${DashboardClientUrl.toString()}/dashboard/${projectId.toString()}/settings/billing`
      : "";

    const monthToDateSpend: string = formatUsd(evaluation.monthToDateCostInUSD);
    const latestDaySpend: string = evaluation.latestDay
      ? `${formatUsd(evaluation.latestDayCostInUSD)} (${evaluation.latestDay} UTC)`
      : formatUsd(evaluation.latestDayCostInUSD);
    const topSignal: string = evaluation.topSignal
      ? `${evaluation.topSignal.productType}: ${formatGb(evaluation.topSignal.dataIngestedInGB)} (${formatUsd(evaluation.topSignal.totalCostInUSD)})`
      : "";
    const topSources: string = formatTopSourcesText({
      sources: evaluation.topSources,
      resolvedNames: resolvedNames,
      projectId: projectId.toString(),
    });

    let title: string = "";
    let subject: string = "";
    let summary: string = "";

    if (acquiredTrigger.kind === "milestone") {
      title = `Telemetry spend crossed ${formatWholeUsd(acquiredTrigger.thresholdInUSD)} this month`;
      subject = `[Telemetry Spend Alert] ${projectName} crossed ${formatWholeUsd(acquiredTrigger.thresholdInUSD)} this month`;
      summary = `Your "${projectName}" project's metered telemetry spend for ${evaluation.monthKey} has reached ${monthToDateSpend}, crossing the ${formatWholeUsd(acquiredTrigger.thresholdInUSD)} alert milestone.`;
    } else {
      title = `Daily telemetry spend spiked (${acquiredTrigger.ratio.toFixed(1)}x recent average)`;
      subject = `[Telemetry Spend Spike] ${projectName} daily telemetry spend reached ${formatUsd(acquiredTrigger.latestDayCostInUSD)}`;
      summary = `Your "${projectName}" project's metered telemetry spend on ${acquiredTrigger.latestDay} UTC reached ${formatUsd(acquiredTrigger.latestDayCostInUSD)} — ${acquiredTrigger.ratio.toFixed(1)}x your recent daily average of ${formatUsd(acquiredTrigger.baselineDailyCostInUSD)}.`;
    }

    for (const recipient of recipients) {
      try {
        await MailService.sendMail(
          {
            toEmail: recipient.email,
            templateType: EmailTemplateType.TelemetrySpendAlert,
            vars: {
              title,
              summary,
              projectName,
              monthToDateSpend,
              latestDaySpend,
              topSignal,
              topSources,
              usageLink,
              billingLink,
            },
            subject,
            isSubjectLiteral: true,
          },
          {
            projectId: projectId,
            userId: recipient.userId,
          },
        );
      } catch (err) {
        logger.error(
          `TelemetrySpendAlertService: failed to send telemetry spend alert to ${recipient.email.toString()} for project ${projectId.toString()}: ${err}`,
        );
      }
    }

    return true;
  }
}
