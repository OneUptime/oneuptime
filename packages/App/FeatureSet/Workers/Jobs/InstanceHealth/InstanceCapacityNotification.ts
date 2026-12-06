import {
  InstanceHealthCheckResult,
  notApplicable,
  serializeForMetadata,
} from "./InstanceHealthNotification";
import { Host } from "Common/Server/EnvironmentConfig";
import { getServerTranslator } from "Common/Server/Utils/ServerTranslation";
import InstanceCapacityUtil, {
  CLICKHOUSE_DISK_NEAR_LIMIT_PERCENT,
  INSTANCE_CAPACITY_VALKEY_NAMES,
  InstanceCapacityResult,
  InstanceCapacityState,
  InstanceCapacityWords,
} from "Common/Types/InstanceCapacity/InstanceCapacity";
import {
  CLICKHOUSE_DISK_FORECAST_NEAR_LIMIT_DAYS,
  InstanceCapacityForecast,
} from "Common/Types/InstanceCapacity/InstanceCapacityForecast";
import { PGBOUNCER_WAIT_NEAR_LIMIT_MS } from "Common/Types/InstanceCapacity/PgBouncerPools";
import { JSONObject } from "Common/Types/JSON";
import { Translator } from "Common/Types/Translator";

/*
 * WHAT THIS SERVER IS ABOUT TO RUN OUT OF, AS AN INSTANCE HEALTH
 * NOTIFICATION (Types/InstanceCapacity holds the rules and the words).
 *
 * Each capacity check keeps one InstanceHealthLog stream of its own, moved
 * by the shared state machine (InstanceHealthNotification): one email to
 * the master admins when a check gets near its limit, nothing more while
 * it stays there, and a Resolved row once it is healthy again. Whether a
 * stream is open is also what the checks' hysteresis reads: a check near
 * its limit stays so until it falls below its lower line.
 *
 * Nothing here schedules anything: the job is EvaluateInstanceCapacity.
 * What it acts on, it reads as the API's route /api/admin/health/capacity
 * (App/API/AdminHealth.ts) does, from Common's InstanceCapacityReader, so
 * the API loads none of this.
 */

// Where the email's button opens: OneUptime Health > Capacity.
export const INSTANCE_CAPACITY_HEALTH_ROUTE: string = "/health/capacity";
export const INSTANCE_CAPACITY_HEALTH_PAGE_BUTTON_TEXT: string =
  "View Capacity";

const withHost: (subject: string) => string = (subject: string): string => {
  return Host ? `${subject} on ${Host}` : subject;
};

/*
 * The email's subject: what is running out, and how close it is, in a
 * line. English, as the other instance health emails are.
 */
export function getCapacitySubject(
  result: InstanceCapacityResult,
  translator: Translator,
): string {
  if (result.valkey) {
    const name: string = INSTANCE_CAPACITY_VALKEY_NAMES[result.valkey.instance];

    return withHost(
      result.valkey.percent === null
        ? `ACTION REQUIRED: ${name} has no memory limit`
        : `ACTION REQUIRED: ${name} is near its memory limit (${InstanceCapacityUtil.formatPercent(result.valkey.percent, translator)} used)`,
    );
  }

  if (result.queue) {
    return withHost(
      `ACTION REQUIRED: Background jobs are falling behind (the ${result.queue.queue} queue's oldest job has waited ${InstanceCapacityUtil.formatDuration(result.queue.oldestWaitingMs, translator)})`,
    );
  }

  if (result.postgres) {
    return withHost(
      `ACTION REQUIRED: PostgreSQL is near its connection limit (${InstanceCapacityUtil.formatPercent(result.postgres.percent, translator)} in use)`,
    );
  }

  // Behind PgBouncer (#12913): statements waiting in its pool.
  if (result.pgbouncer) {
    return withHost(
      result.pgbouncer.maxWaitMs >= PGBOUNCER_WAIT_NEAR_LIMIT_MS
        ? `ACTION REQUIRED: Statements wait in PgBouncer for a PostgreSQL connection (the longest for ${InstanceCapacityUtil.formatDuration(result.pgbouncer.maxWaitMs, translator)})`
        : "ACTION REQUIRED: Statements wait in PgBouncer for a PostgreSQL connection",
    );
  }

  // PostgreSQL's disk (#12766): almost full from POSTGRES_DISK_CRITICAL_PERCENT.
  if (result.postgresDisk) {
    const used: string = InstanceCapacityUtil.formatPercent(
      result.postgresDisk.percent,
      translator,
    );

    return withHost(
      InstanceCapacityUtil.isCritical(result)
        ? `ACTION REQUIRED: PostgreSQL's disk is almost full (${used} used)`
        : `ACTION REQUIRED: PostgreSQL's disk is near its limit (${used} used)`,
    );
  }

  if (result.clickhouseDisk) {
    const used: string = InstanceCapacityUtil.formatPercent(
      result.clickhouseDisk.percent,
      translator,
    );
    const forecast: InstanceCapacityForecast | undefined =
      result.clickhouseDisk.forecast;

    /*
     * Forecast to fill within two weeks, and not yet critically full
     * (#12799): when it fills says more than how full it is.
     */
    if (
      forecast?.state === "days" &&
      forecast.days < CLICKHOUSE_DISK_FORECAST_NEAR_LIMIT_DAYS &&
      result.clickhouseDisk.percent <
        InstanceCapacityUtil.getCriticalPercent(
          InstanceCapacityUtil.getNearLimitPercent(result.check, result) ??
            CLICKHOUSE_DISK_NEAR_LIMIT_PERCENT,
        )
    ) {
      return withHost(
        `ACTION REQUIRED: ClickHouse's disk fills in about ${InstanceCapacityUtil.formatForecastDays(forecast.days, translator)} (${used} used)`,
      );
    }

    return withHost(
      InstanceCapacityUtil.isCritical(result)
        ? `ACTION REQUIRED: ClickHouse's disk is almost full (${used} used)`
        : `ACTION REQUIRED: ClickHouse's disk is near its limit (${used} used)`,
    );
  }

  if (result.probe) {
    return withHost(
      `ACTION REQUIRED: Global probe ${result.probe.probeName || result.probe.probeId} is falling behind its monitors (${InstanceCapacityUtil.formatPercent(result.probe.percent, translator)} late)`,
    );
  }

  return withHost("ACTION REQUIRED: This server is near one of its limits");
}

// A setting's sentence, with its setting names and figures put in.
export function getSettingSentence(
  words: InstanceCapacityWords,
  translator: Translator,
): string {
  return translator.translateTemplate(words.setting.template, {
    ...words.setting.values,
    ...words.setting.slots,
  });
}

/*
 * A capacity check's outcome as the shared state machine takes it: null
 * when its datastore could not be read (the stream holds where it is), a
 * result that resolves an open notification when nothing is left to
 * measure, and otherwise breaching or clear, with the email's words -
 * what is running out, how close it is, where its limit is, and the
 * setting that gives it more room - and the log row's English.
 */
export function toInstanceHealthCheckResult(
  result: InstanceCapacityResult,
): InstanceHealthCheckResult | null {
  // Words a person reads in a mail client hold a figure to its unit.
  const emailTranslator: Translator = getServerTranslator("en", {
    readByAPerson: true,
  });
  // Words written into a record keep their plain spaces.
  const recordTranslator: Translator = getServerTranslator("en");
  const email: InstanceCapacityWords = InstanceCapacityUtil.getWords(
    result,
    emailTranslator,
  );
  const record: InstanceCapacityWords = InstanceCapacityUtil.getWords(
    result,
    recordTranslator,
  );
  const metadata: JSONObject = {
    capacityCheck: serializeForMetadata(result),
  };

  if (result.state === InstanceCapacityState.Unknown) {
    if (!result.isNotApplicable) {
      return null;
    }

    return notApplicable({
      subject: withHost(
        `${record.title} capacity notification no longer applies`,
      ),
      resolvedMessage: `The ${record.title} capacity notification was resolved: ${record.measure}`,
      snapshot: result,
    });
  }

  const setting: string = getSettingSentence(email, emailTranslator);
  const isCritical: boolean = InstanceCapacityUtil.isCritical(result);

  return {
    isBreaching: result.state === InstanceCapacityState.NearLimit,
    isCritical: isCritical,
    subject: getCapacitySubject(result, emailTranslator),
    badgeText: isCritical ? "Capacity Critical" : "Capacity Warning",
    details: [
      { title: "What is running out: ", text: email.title },
      { title: "How close it is: ", text: email.measure },
      // When it runs out, where that was read (#12799).
      ...(email.forecast
        ? [{ title: "When it runs out: ", text: email.forecast }]
        : []),
      { title: "Its limit: ", text: email.limits.join(" ") },
      { title: "The setting to change: ", text: setting },
    ],
    remediation: setting,
    breachMessage: record.forecast
      ? `${record.title}: near the limit. ${record.measure} ${record.forecast}`
      : `${record.title}: near the limit. ${record.measure}`,
    resolvedMessage: `${record.title}: healthy again. ${record.measure}`,
    // The email that says it is over (#12788).
    resolvedSubject: withHost(`Healthy again: ${email.title}`),
    observedPercent: InstanceCapacityUtil.getObservedPercent(result),
    thresholdPercent: InstanceCapacityUtil.getNearLimitPercent(
      result.check,
      result,
    ),
    metadata: metadata,
  };
}
