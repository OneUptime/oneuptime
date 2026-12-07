import {
  InstanceHealthCheckResult,
  InstanceHealthEmailWords,
  notApplicable,
  serializeForMetadata,
} from "./InstanceHealthNotification";
import { Host } from "Common/Server/EnvironmentConfig";
import { getServerTranslator } from "Common/Server/Utils/ServerTranslation";
import {
  INSTANCE_CAPACITY_LOG_WORDS,
  InstanceHealthLogCapacityValue,
  getInstanceHealthLogTerm,
} from "Common/Types/InstallationHealth/InstanceHealthLogWords";
import InstanceCapacityUtil, {
  CLICKHOUSE_DISK_NEAR_LIMIT_PERCENT,
  INSTANCE_CAPACITY_TITLES,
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
import { Translator, translationKey } from "Common/Types/Translator";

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
  translationKey("View Capacity");

/*
 * The email's own words, in the language of the master admin it is sent
 * to (#12803): its subject, badge and detail rows. What the check found is
 * worded by Types/InstanceCapacity, as OneUptime Health > Capacity words it.
 */
export const INSTANCE_CAPACITY_EMAIL_WORDS: Readonly<{
  onHost: string;
  valkeyNoLimit: string;
  valkeyNearLimit: string;
  queueBehind: string;
  postgresNearLimit: string;
  pgbouncerWaitsFor: string;
  pgbouncerWaits: string;
  postgresDiskAlmostFull: string;
  postgresDiskNearLimit: string;
  clickhouseFillsIn: string;
  clickhouseAlmostFull: string;
  clickhouseNearLimit: string;
  probeBehind: string;
  nearALimit: string;
  noLongerApplies: string;
  healthyAgain: string;
  noLongerAppliesMessage: string;
  healthyAgainMessage: string;
  critical: string;
  warning: string;
  whatIsRunningOut: string;
  howCloseItIs: string;
  whenItRunsOut: string;
  itsLimit: string;
  settingToChange: string;
}> = {
  onHost: translationKey("{{subject}} on {{host}}"),
  valkeyNoLimit: translationKey(
    "ACTION REQUIRED: {{name}} has no memory limit",
  ),
  valkeyNearLimit: translationKey(
    "ACTION REQUIRED: {{name}} is near its memory limit ({{percent}} used)",
  ),
  queueBehind: translationKey(
    "ACTION REQUIRED: Background jobs are falling behind (the {{queue}} queue's oldest job has waited {{duration}})",
  ),
  postgresNearLimit: translationKey(
    "ACTION REQUIRED: PostgreSQL is near its connection limit ({{percent}} in use)",
  ),
  // Behind PgBouncer (#12913): statements waiting in its pool.
  pgbouncerWaitsFor: translationKey(
    "ACTION REQUIRED: Statements wait in PgBouncer for a PostgreSQL connection (the longest for {{duration}})",
  ),
  pgbouncerWaits: translationKey(
    "ACTION REQUIRED: Statements wait in PgBouncer for a PostgreSQL connection",
  ),
  // PostgreSQL's disk (#12766).
  postgresDiskAlmostFull: translationKey(
    "ACTION REQUIRED: PostgreSQL's disk is almost full ({{percent}} used)",
  ),
  postgresDiskNearLimit: translationKey(
    "ACTION REQUIRED: PostgreSQL's disk is near its limit ({{percent}} used)",
  ),
  clickhouseFillsIn: translationKey(
    "ACTION REQUIRED: ClickHouse's disk fills in about {{days}} ({{percent}} used)",
  ),
  clickhouseAlmostFull: translationKey(
    "ACTION REQUIRED: ClickHouse's disk is almost full ({{percent}} used)",
  ),
  clickhouseNearLimit: translationKey(
    "ACTION REQUIRED: ClickHouse's disk is near its limit ({{percent}} used)",
  ),
  probeBehind: translationKey(
    "ACTION REQUIRED: Global probe {{probe}} is falling behind its monitors ({{percent}} late)",
  ),
  nearALimit: translationKey(
    "ACTION REQUIRED: This server is near one of its limits",
  ),
  noLongerApplies: translationKey(
    "{{title}} capacity notification no longer applies",
  ),
  healthyAgain: translationKey("Healthy again: {{title}}"),
  // What the email that says it is over says, as the health log says it.
  noLongerAppliesMessage: translationKey(
    "The {{title}} capacity notification was resolved: {{measure}}",
  ),
  healthyAgainMessage: translationKey("{{title}}: healthy again. {{measure}}"),
  critical: translationKey("Capacity Critical"),
  warning: translationKey("Capacity Warning"),
  whatIsRunningOut: translationKey("What is running out:"),
  howCloseItIs: translationKey("How close it is:"),
  whenItRunsOut: translationKey("When it runs out:"),
  itsLimit: translationKey("Its limit:"),
  settingToChange: translationKey("The setting to change:"),
};

const withHost: (subject: string, translator: Translator) => string = (
  subject: string,
  translator: Translator,
): string => {
  return Host
    ? translator.translateTemplate(INSTANCE_CAPACITY_EMAIL_WORDS.onHost, {
        subject: subject,
        host: Host,
      })
    : subject;
};

/*
 * The email's subject: what is running out, and how close it is, in a
 * line, in `translator`'s language.
 */
export function getCapacitySubject(
  result: InstanceCapacityResult,
  translator: Translator,
): string {
  const percent: (value: number) => string = (value: number): string => {
    return InstanceCapacityUtil.formatPercent(value, translator);
  };

  if (result.valkey) {
    const name: string = translator.translateTerm(
      INSTANCE_CAPACITY_VALKEY_NAMES[result.valkey.instance],
    );

    return withHost(
      result.valkey.percent === null
        ? translator.translateTemplate(
            INSTANCE_CAPACITY_EMAIL_WORDS.valkeyNoLimit,
            { name: name },
          )
        : translator.translateTemplate(
            INSTANCE_CAPACITY_EMAIL_WORDS.valkeyNearLimit,
            { name: name, percent: percent(result.valkey.percent) },
          ),
      translator,
    );
  }

  if (result.queue) {
    return withHost(
      translator.translateTemplate(INSTANCE_CAPACITY_EMAIL_WORDS.queueBehind, {
        queue: result.queue.queue,
        duration: InstanceCapacityUtil.formatDuration(
          result.queue.oldestWaitingMs,
          translator,
        ),
      }),
      translator,
    );
  }

  if (result.postgres) {
    return withHost(
      translator.translateTemplate(
        INSTANCE_CAPACITY_EMAIL_WORDS.postgresNearLimit,
        { percent: percent(result.postgres.percent) },
      ),
      translator,
    );
  }

  // Behind PgBouncer (#12913): statements waiting in its pool.
  if (result.pgbouncer) {
    return withHost(
      result.pgbouncer.maxWaitMs >= PGBOUNCER_WAIT_NEAR_LIMIT_MS
        ? translator.translateTemplate(
            INSTANCE_CAPACITY_EMAIL_WORDS.pgbouncerWaitsFor,
            {
              duration: InstanceCapacityUtil.formatDuration(
                result.pgbouncer.maxWaitMs,
                translator,
              ),
            },
          )
        : translator.translateTemplate(
            INSTANCE_CAPACITY_EMAIL_WORDS.pgbouncerWaits,
          ),
      translator,
    );
  }

  // PostgreSQL's disk (#12766): almost full from POSTGRES_DISK_CRITICAL_PERCENT.
  if (result.postgresDisk) {
    return withHost(
      translator.translateTemplate(
        InstanceCapacityUtil.isCritical(result)
          ? INSTANCE_CAPACITY_EMAIL_WORDS.postgresDiskAlmostFull
          : INSTANCE_CAPACITY_EMAIL_WORDS.postgresDiskNearLimit,
        { percent: percent(result.postgresDisk.percent) },
      ),
      translator,
    );
  }

  if (result.clickhouseDisk) {
    const used: string = percent(result.clickhouseDisk.percent);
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
        translator.translateTemplate(
          INSTANCE_CAPACITY_EMAIL_WORDS.clickhouseFillsIn,
          {
            days: InstanceCapacityUtil.formatForecastDays(
              forecast.days,
              translator,
            ),
            percent: used,
          },
        ),
        translator,
      );
    }

    return withHost(
      translator.translateTemplate(
        InstanceCapacityUtil.isCritical(result)
          ? INSTANCE_CAPACITY_EMAIL_WORDS.clickhouseAlmostFull
          : INSTANCE_CAPACITY_EMAIL_WORDS.clickhouseNearLimit,
        { percent: used },
      ),
      translator,
    );
  }

  if (result.probe) {
    return withHost(
      translator.translateTemplate(INSTANCE_CAPACITY_EMAIL_WORDS.probeBehind, {
        probe: result.probe.probeName || result.probe.probeId,
        percent: percent(result.probe.percent),
      }),
      translator,
    );
  }

  return withHost(
    translator.translateTemplate(INSTANCE_CAPACITY_EMAIL_WORDS.nearALimit),
    translator,
  );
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
 * Words a person reads in a mail client, in `language`: they hold a figure
 * to its unit.
 */
const getEmailTranslator: (language: string) => Translator = (
  language: string,
): Translator => {
  return getServerTranslator(language, { readByAPerson: true });
};

/*
 * The email that says a check is near its limit, in `translator`'s
 * language (#12803): what is running out, how close it is, when it runs
 * out, where its limit is, and the setting that gives it more room.
 */
export function getCapacityEmailWords(
  result: InstanceCapacityResult,
  translator: Translator,
): InstanceHealthEmailWords {
  const words: InstanceCapacityWords = InstanceCapacityUtil.getWords(
    result,
    translator,
  );
  const setting: string = getSettingSentence(words, translator);
  const label: (text: string) => string = (text: string): string => {
    return translator.translateText(text) || text;
  };

  return {
    subject: getCapacitySubject(result, translator),
    badgeText: label(
      InstanceCapacityUtil.isCritical(result)
        ? INSTANCE_CAPACITY_EMAIL_WORDS.critical
        : INSTANCE_CAPACITY_EMAIL_WORDS.warning,
    ),
    details: [
      {
        title: label(INSTANCE_CAPACITY_EMAIL_WORDS.whatIsRunningOut),
        text: label(words.title),
      },
      {
        title: label(INSTANCE_CAPACITY_EMAIL_WORDS.howCloseItIs),
        text: words.measure,
      },
      // When it runs out, where that was read (#12799).
      ...(words.forecast
        ? [
            {
              title: label(INSTANCE_CAPACITY_EMAIL_WORDS.whenItRunsOut),
              text: words.forecast,
            },
          ]
        : []),
      {
        title: label(INSTANCE_CAPACITY_EMAIL_WORDS.itsLimit),
        text: words.limits.join(" "),
      },
      {
        title: label(INSTANCE_CAPACITY_EMAIL_WORDS.settingToChange),
        text: setting,
      },
    ],
    remediation: setting,
    healthPageButtonText: label(INSTANCE_CAPACITY_HEALTH_PAGE_BUTTON_TEXT),
  };
}

// What the check found, as the health log keeps it and words it (#12803).
const getCapacityPart: (
  result: InstanceCapacityResult,
  part: InstanceHealthLogCapacityValue["part"],
) => InstanceHealthLogCapacityValue = (
  result: InstanceCapacityResult,
  part: InstanceHealthLogCapacityValue["part"],
): InstanceHealthLogCapacityValue => {
  return {
    capacityCheck: serializeForMetadata(result) as JSONObject,
    part: part,
  };
};

/*
 * A capacity check's outcome as the shared state machine takes it: null
 * when its datastore could not be read (the stream holds where it is), a
 * result that resolves an open notification when nothing is left to
 * measure, and otherwise breaching or clear, with the email's words -
 * what is running out, how close it is, where its limit is, and the
 * setting that gives it more room - and the log row's English. The
 * emails come in each master admin's language too, and the log row keeps
 * its words for each reader's (#12803).
 */
export function toInstanceHealthCheckResult(
  result: InstanceCapacityResult,
): InstanceHealthCheckResult | null {
  const emailTranslator: Translator = getEmailTranslator("en");
  // Words written into a record keep their plain spaces.
  const recordTranslator: Translator = getServerTranslator("en");
  const email: InstanceHealthEmailWords = getCapacityEmailWords(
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
  const title: string = INSTANCE_CAPACITY_TITLES[result.check];

  // The email that says it is over (#12788), in a reader's language.
  const getResolvedEmail: (
    subject: string,
    language: string,
  ) => { subject: string; message: string } = (
    subject: string,
    language: string,
  ): { subject: string; message: string } => {
    const translator: Translator = getEmailTranslator(language);
    const words: InstanceCapacityWords = InstanceCapacityUtil.getWords(
      result,
      translator,
    );

    return {
      subject: withHost(
        translator.translateTemplate(subject, {
          title: translator.translateText(title) || title,
        }),
        translator,
      ),
      message: translator.translateTemplate(
        subject === INSTANCE_CAPACITY_EMAIL_WORDS.noLongerApplies
          ? INSTANCE_CAPACITY_EMAIL_WORDS.noLongerAppliesMessage
          : INSTANCE_CAPACITY_EMAIL_WORDS.healthyAgainMessage,
        {
          title: translator.translateText(title) || title,
          measure: words.measure,
        },
      ),
    };
  };

  if (result.state === InstanceCapacityState.Unknown) {
    if (!result.isNotApplicable) {
      return null;
    }

    return {
      ...notApplicable({
        subject: withHost(
          `${record.title} capacity notification no longer applies`,
          recordTranslator,
        ),
        resolvedMessage: `The ${record.title} capacity notification was resolved: ${record.measure}`,
        snapshot: result,
      }),
      resolvedWords: {
        template: INSTANCE_CAPACITY_LOG_WORDS.noLongerApplies,
        values: {
          title: getInstanceHealthLogTerm(title),
          measure: getCapacityPart(result, "measure"),
        },
      },
      resolvedEmailIn: (
        language: string,
      ): { subject: string; message: string } => {
        return getResolvedEmail(
          INSTANCE_CAPACITY_EMAIL_WORDS.noLongerApplies,
          language,
        );
      },
    };
  }

  return {
    isBreaching: result.state === InstanceCapacityState.NearLimit,
    isCritical: InstanceCapacityUtil.isCritical(result),
    subject: email.subject,
    badgeText: email.badgeText,
    details: email.details,
    remediation: email.remediation,
    // Each master admin's in the language on their account (#12803).
    emailIn: (language: string): InstanceHealthEmailWords => {
      return getCapacityEmailWords(result, getEmailTranslator(language));
    },
    breachMessage: record.forecast
      ? `${record.title}: near the limit. ${record.measure} ${record.forecast}`
      : `${record.title}: near the limit. ${record.measure}`,
    resolvedMessage: `${record.title}: healthy again. ${record.measure}`,
    breachWords: record.forecast
      ? {
          template: INSTANCE_CAPACITY_LOG_WORDS.nearLimitWithForecast,
          values: {
            title: getInstanceHealthLogTerm(title),
            measure: getCapacityPart(result, "measure"),
            forecast: getCapacityPart(result, "forecast"),
          },
        }
      : {
          template: INSTANCE_CAPACITY_LOG_WORDS.nearLimit,
          values: {
            title: getInstanceHealthLogTerm(title),
            measure: getCapacityPart(result, "measure"),
          },
        },
    resolvedWords: {
      template: INSTANCE_CAPACITY_LOG_WORDS.healthyAgain,
      values: {
        title: getInstanceHealthLogTerm(title),
        measure: getCapacityPart(result, "measure"),
      },
    },
    // The email that says it is over (#12788).
    resolvedSubject: withHost(
      emailTranslator.translateTemplate(
        INSTANCE_CAPACITY_EMAIL_WORDS.healthyAgain,
        { title: emailTranslator.translateText(title) || title },
      ),
      emailTranslator,
    ),
    resolvedEmailIn: (
      language: string,
    ): { subject: string; message: string } => {
      return getResolvedEmail(
        INSTANCE_CAPACITY_EMAIL_WORDS.healthyAgain,
        language,
      );
    },
    observedPercent: InstanceCapacityUtil.getObservedPercent(result),
    thresholdPercent: InstanceCapacityUtil.getNearLimitPercent(
      result.check,
      result,
    ),
    metadata: metadata,
  };
}
