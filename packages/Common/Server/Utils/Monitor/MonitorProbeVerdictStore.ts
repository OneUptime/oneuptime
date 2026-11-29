import GlobalCache from "../../Infrastructure/GlobalCache";
import Redis from "../../Infrastructure/Redis";
import { CheckOn, CriteriaFilter } from "../../../Types/Monitor/CriteriaFilter";
import MonitorCriteriaInstance from "../../../Types/Monitor/MonitorCriteriaInstance";
import MonitorStep from "../../../Types/Monitor/MonitorStep";
import ObjectID from "../../../Types/ObjectID";
import logger from "../Logger";
import { createHash } from "crypto";

/*
 * Compact per-probe evaluation verdict stored in Redis so multi-probe
 * agreement (MonitorResource.checkProbeAgreement) compares O(P) compact
 * verdicts fetched in a single Redis MGET instead of detoasting and
 * re-evaluating all P-1 other probes' raw MonitorProbe.lastMonitoringLog
 * payloads from scratch on every check (#11746).
 *
 * A verdict is tagged with `criteriaHash`, a SHA-256 fingerprint of the
 * step's criteria definition. Whenever the monitor's criteria change, older
 * verdicts do not match `criteriaHash` and checkProbeAgreement falls back
 * seamlessly to re-evaluating raw lastMonitoringLog payloads.
 *
 * Steps with time-dependent / stateful criteria (evaluateOverTime,
 * recoveryFilters, activeHours, or expiry countdowns) are excluded from
 * verdict reuse and always re-evaluate against the live state.
 *
 * Everything here is best-effort and never throws: when Redis is disconnected
 * or fails, callers seamlessly fall back to raw lastMonitoringLog evaluation.
 */

export interface CompactProbeVerdict {
  probeId: string;
  monitorId: string;
  stepId: string;
  criteriaHash: string;
  // False when the probe has no recorded result for this step yet.
  hasResult: boolean;
  criteriaMetId: string | null;
  statusCriteriaId: string | null;
  rootCause: string | null;
  statusRootCause: string | null;
  checkedAt: number;
}

const TIME_RELATIVE_CHECK_ONS: ReadonlySet<CheckOn> = new Set<CheckOn>([
  CheckOn.ExpiresInHours,
  CheckOn.ExpiresInDays,
]);

export default class MonitorProbeVerdictStore {
  public static readonly NAMESPACE: string = "monitor-probe-verdict";

  // 24 hours: outlives long monitoring intervals while letting deleted probes age out.
  public static readonly TTL_SECONDS: number = 24 * 60 * 60;

  private static readonly criteriaHashByStep: WeakMap<MonitorStep, string> =
    new WeakMap<MonitorStep, string>();

  /*
   * Whether a MonitorStep's criteria verdict for a probe depends solely on
   * that probe's response and the step's criteria configuration (no over-time
   * windows, recovery conditions, active-hours schedules, or wall-clock
   * expiry countdowns). Only pure per-response steps reuse cached verdicts.
   */
  public static canReuseCompactVerdict(
    monitorStep: MonitorStep | undefined,
  ): boolean {
    if (!monitorStep) {
      return false;
    }

    const criteriaInstances: Array<MonitorCriteriaInstance> =
      monitorStep.data?.monitorCriteria?.data?.monitorCriteriaInstanceArray ||
      [];

    for (const instance of criteriaInstances) {
      if (instance.data?.isEnabled === false) {
        continue;
      }

      if (instance.data?.activeHours) {
        return false;
      }

      if (
        instance.data?.recoveryFilters &&
        instance.data.recoveryFilters.length > 0
      ) {
        return false;
      }

      for (const filter of instance.data?.filters || []) {
        if (!filter) {
          continue;
        }

        if (this.isTimeDependentFilter(filter)) {
          return false;
        }
      }
    }

    return true;
  }

  private static isTimeDependentFilter(filter: CriteriaFilter): boolean {
    if (filter.evaluateOverTime) {
      return true;
    }

    if (TIME_RELATIVE_CHECK_ONS.has(filter.checkOn)) {
      return true;
    }

    return false;
  }

  /*
   * Deterministic fingerprint of a step's criteria configuration so a criteria
   * edit automatically invalidates previously cached verdicts without extra
   * coordination.
   */
  public static getCriteriaHash(monitorStep: MonitorStep): string {
    const cached: string | undefined = this.criteriaHashByStep.get(monitorStep);

    if (cached) {
      return cached;
    }

    const criteria: unknown = monitorStep.data?.monitorCriteria;
    const serialized: unknown =
      criteria &&
      typeof (criteria as { toJSON?: unknown }).toJSON === "function"
        ? (criteria as { toJSON: () => unknown }).toJSON()
        : (criteria ?? null);

    const hash: string = createHash("sha256")
      .update(JSON.stringify(serialized))
      .digest("hex")
      .slice(0, 24);

    this.criteriaHashByStep.set(monitorStep, hash);

    return hash;
  }

  public static isEnabled(): boolean {
    return Redis.isConnected();
  }

  public static async setVerdict(verdict: CompactProbeVerdict): Promise<void> {
    if (!this.isEnabled()) {
      return;
    }

    try {
      await GlobalCache.setString(
        this.NAMESPACE,
        this.getKey({
          monitorId: verdict.monitorId,
          stepId: verdict.stepId,
          probeId: verdict.probeId,
        }),
        JSON.stringify(verdict),
        {
          expiresInSeconds: this.TTL_SECONDS,
        },
      );
    } catch (err) {
      logger.debug("Could not store compact probe verdict in cache.");
      logger.debug(err);
    }
  }

  public static async setVerdicts(
    verdicts: Array<CompactProbeVerdict>,
  ): Promise<void> {
    if (!this.isEnabled() || verdicts.length === 0) {
      return;
    }

    try {
      await GlobalCache.setStrings(
        this.NAMESPACE,
        verdicts.map((verdict: CompactProbeVerdict) => {
          return {
            key: this.getKey({
              monitorId: verdict.monitorId,
              stepId: verdict.stepId,
              probeId: verdict.probeId,
            }),
            value: JSON.stringify(verdict),
            expiresInSeconds: this.TTL_SECONDS,
          };
        }),
        {
          expiresInSeconds: this.TTL_SECONDS,
        },
      );
    } catch (err) {
      logger.debug("Could not store compact probe verdicts in cache.");
      logger.debug(err);
    }
  }

  /*
   * Batch-reads compact verdicts for the given probes in a single Redis MGET,
   * returning only entries matching `expectedCriteriaHash`. Never throws.
   */
  public static async getVerdicts(input: {
    monitorId: ObjectID | string;
    stepId: string;
    probeIds: Array<ObjectID | string>;
    expectedCriteriaHash: string;
  }): Promise<Map<string, CompactProbeVerdict>> {
    const result: Map<string, CompactProbeVerdict> = new Map<
      string,
      CompactProbeVerdict
    >();

    if (!this.isEnabled() || input.probeIds.length === 0) {
      return result;
    }

    const normalizedProbeIds: Array<string> = Array.from(
      new Set(
        input.probeIds
          .map((probeId: ObjectID | string): string => {
            return probeId.toString().trim().toLowerCase();
          })
          .filter((probeId: string): boolean => {
            return probeId.length > 0;
          }),
      ),
    );

    if (normalizedProbeIds.length === 0) {
      return result;
    }

    const monitorIdStr: string = input.monitorId.toString();

    try {
      const rawValues: Array<string | null> = await GlobalCache.getStrings(
        this.NAMESPACE,
        normalizedProbeIds.map((probeId: string): string => {
          return this.getKey({
            monitorId: monitorIdStr,
            stepId: input.stepId,
            probeId: probeId,
          });
        }),
      );

      normalizedProbeIds.forEach((probeId: string, index: number): void => {
        const raw: string | null | undefined = rawValues[index];

        if (!raw) {
          return;
        }

        const parsed: CompactProbeVerdict | null = this.parseVerdict(raw);

        if (
          parsed &&
          parsed.criteriaHash === input.expectedCriteriaHash &&
          parsed.stepId === input.stepId
        ) {
          result.set(probeId, parsed);
        }
      });
    } catch (err) {
      logger.debug("Could not read compact probe verdicts from cache.");
      logger.debug(err);
    }

    return result;
  }

  public static async getVerdict(input: {
    monitorId: ObjectID | string;
    stepId: string;
    probeId: ObjectID | string;
    expectedCriteriaHash: string;
  }): Promise<CompactProbeVerdict | null> {
    const probeIdStr: string = input.probeId.toString().trim().toLowerCase();
    const map: Map<string, CompactProbeVerdict> = await this.getVerdicts({
      monitorId: input.monitorId,
      stepId: input.stepId,
      probeIds: [probeIdStr],
      expectedCriteriaHash: input.expectedCriteriaHash,
    });

    return map.get(probeIdStr) || null;
  }

  private static parseVerdict(raw: string): CompactProbeVerdict | null {
    try {
      const parsed: unknown = JSON.parse(raw);

      if (!parsed || typeof parsed !== "object") {
        return null;
      }

      const record: Record<string, unknown> = parsed as Record<string, unknown>;

      if (
        typeof record["probeId"] !== "string" ||
        typeof record["monitorId"] !== "string" ||
        typeof record["stepId"] !== "string" ||
        typeof record["criteriaHash"] !== "string" ||
        typeof record["hasResult"] !== "boolean" ||
        typeof record["checkedAt"] !== "number"
      ) {
        return null;
      }

      return {
        probeId: record["probeId"],
        monitorId: record["monitorId"],
        stepId: record["stepId"],
        criteriaHash: record["criteriaHash"],
        hasResult: record["hasResult"],
        criteriaMetId:
          typeof record["criteriaMetId"] === "string"
            ? record["criteriaMetId"]
            : null,
        statusCriteriaId:
          typeof record["statusCriteriaId"] === "string"
            ? record["statusCriteriaId"]
            : null,
        rootCause:
          typeof record["rootCause"] === "string" ? record["rootCause"] : null,
        statusRootCause:
          typeof record["statusRootCause"] === "string"
            ? record["statusRootCause"]
            : null,
        checkedAt: record["checkedAt"],
      };
    } catch {
      return null;
    }
  }

  private static getKey(input: {
    monitorId: string;
    stepId: string;
    probeId: string;
  }): string {
    return `${input.monitorId.trim().toLowerCase()}:${input.stepId.trim().toLowerCase()}:${input.probeId.trim().toLowerCase()}`;
  }
}
