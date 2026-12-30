import { describe, expect, test } from "@jest/globals";
import { RaisedLogLevelService } from "../../../Types/AdminDashboard/RaisedLogLevel";
import {
  CLICKHOUSE_PRUNING_LOG_WORDS,
  INSTALLATION_HEALTH_ACTION_AUDIT_WORDS,
  INSTANCE_CAPACITY_LOG_WORDS,
  INSTANCE_HEALTH_LOG_TEMPLATES,
  INSTANCE_HEALTH_LOG_WHO,
  INSTANCE_HEALTH_NOTIFICATION_WORDS,
  InstanceHealthLogWords,
  QUEUE_FAILED_JOBS_AUDIT_WORDS,
  RAISED_LOG_LEVEL_AUDIT_SERVICES,
  RAISED_LOG_LEVEL_AUDIT_WORDS,
  getInstanceHealthLogColumns,
  getInstanceHealthLogEnglish,
  getInstanceHealthLogTerm,
  getInstanceHealthLogWho,
  parseInstanceHealthLogWords,
  writeInstanceHealthLogWords,
} from "../../../Types/InstallationHealth/InstanceHealthLogWords";
import InstanceCapacityUtil, {
  InstanceCapacityResult,
} from "../../../Types/InstanceCapacity/InstanceCapacity";
import { JSONObject } from "../../../Types/JSON";
import { Translator, createTranslator } from "../../../Types/Translator";

/*
 * A HEALTH-LOG ROW'S WORDS, IN THE LANGUAGE OF WHOEVER READS IT (#12803).
 *
 * A row keeps its sentence as a template and the values that fill it, as
 * JSON: written in English, it is the message the server always wrote;
 * written with a German translator, every piece of it is German - who did
 * it, the term in it, the sentence it wraps, the count's form.
 */

const GERMAN: Record<string, string> = {
  [INSTANCE_HEALTH_LOG_WHO.masterAdmin]: "Master-Admin {{userId}}",
  [INSTALLATION_HEALTH_ACTION_AUDIT_WORDS.testEmailAccepted]:
    "{{who}} hat eine Test-E-Mail an {{email}} gesendet, und {{sentThrough}} hat sie angenommen.",
  [INSTALLATION_HEALTH_ACTION_AUDIT_WORDS.theMailServer]: "der Mailserver",
  [QUEUE_FAILED_JOBS_AUDIT_WORDS.retried.other]:
    "{{who}} hat {{count}} fehlgeschlagene Jobs der Warteschlange {{queue}} erneut gestartet.",
  [`${QUEUE_FAILED_JOBS_AUDIT_WORDS.retried.other}_one`]:
    "{{who}} hat {{count}} fehlgeschlagenen Job der Warteschlange {{queue}} erneut gestartet.",
  [INSTANCE_HEALTH_NOTIFICATION_WORDS.pending]:
    "{{breach}} Die Benachrichtigung wird zugestellt.",
  [INSTANCE_CAPACITY_LOG_WORDS.nearLimit]:
    "{{title}}: nahe am Limit. {{measure}}",
  "Valkey memory": "Valkey-Speicher",
  [RAISED_LOG_LEVEL_AUDIT_WORDS.raised]:
    "{{who}} hat die Protokollstufe {{service}} bis {{until}} auf {{level}} angehoben. Danach gilt wieder LOG_LEVEL.",
  [RAISED_LOG_LEVEL_AUDIT_SERVICES[RaisedLogLevelService.Worker]]:
    "des Workers",
};

const german: Translator = createTranslator((text: string) => {
  return GERMAN[text];
}, "de");

const english: Translator = createTranslator(undefined);

describe("a health-log row's words", () => {
  test("in English, are the message the server wrote before (#12933)", () => {
    expect(
      getInstanceHealthLogEnglish({
        template: QUEUE_FAILED_JOBS_AUDIT_WORDS.retried.other,
        values: {
          who: getInstanceHealthLogWho("abc"),
          count: 12,
          queue: "AuditLogWrite",
        },
      }),
    ).toBe(
      "Master admin abc retried 12 failed jobs of the AuditLogWrite queue: each runs once more.",
    );

    expect(
      getInstanceHealthLogEnglish({
        template: QUEUE_FAILED_JOBS_AUDIT_WORDS.discardedOfJob.other,
        values: {
          who: getInstanceHealthLogWho(null),
          count: 1,
          queue: "Workflow",
          job: "Workflow:1",
        },
      }),
    ).toBe(
      "A master admin discarded 1 failed Workflow:1 job of the Workflow queue: it was removed with its data.",
    );
  });

  test("in German, are German throughout: who did it, its terms, its count's form", () => {
    expect(
      writeInstanceHealthLogWords(
        {
          template: INSTALLATION_HEALTH_ACTION_AUDIT_WORDS.testEmailAccepted,
          values: {
            who: getInstanceHealthLogWho("abc"),
            email: "admin@example.com",
            sentThrough: getInstanceHealthLogTerm(
              INSTALLATION_HEALTH_ACTION_AUDIT_WORDS.theMailServer,
              true,
            ),
          },
        },
        german,
      ),
    ).toBe(
      "Master-Admin abc hat eine Test-E-Mail an admin@example.com gesendet, und der Mailserver hat sie angenommen.",
    );

    const retried: (count: number) => string = (count: number): string => {
      return writeInstanceHealthLogWords(
        {
          template: QUEUE_FAILED_JOBS_AUDIT_WORDS.retried.other,
          values: {
            who: getInstanceHealthLogWho("abc"),
            count: count,
            queue: "Workflow",
          },
        },
        german,
      );
    };

    expect(retried(1)).toBe(
      "Master-Admin abc hat 1 fehlgeschlagenen Job der Warteschlange Workflow erneut gestartet.",
    );
    expect(retried(3)).toBe(
      "Master-Admin abc hat 3 fehlgeschlagene Jobs der Warteschlange Workflow erneut gestartet.",
    );
  });

  test("name the service whose log level was raised as the reader's language does", () => {
    const words: InstanceHealthLogWords = {
      template: RAISED_LOG_LEVEL_AUDIT_WORDS.raised,
      values: {
        who: getInstanceHealthLogWho("abc"),
        service: getInstanceHealthLogTerm(
          RAISED_LOG_LEVEL_AUDIT_SERVICES[RaisedLogLevelService.Worker],
          true,
        ),
        level: "DEBUG",
        until: "2026-12-04T10:15:00.000Z",
      },
    };

    // The message the server wrote before (#12835).
    expect(getInstanceHealthLogEnglish(words)).toBe(
      "Master admin abc raised the log level of the worker to DEBUG until 2026-12-04T10:15:00.000Z. It goes back to LOG_LEVEL by itself then.",
    );
    expect(writeInstanceHealthLogWords(words, german)).toBe(
      "Master-Admin abc hat die Protokollstufe des Workers bis 2026-12-04T10:15:00.000Z auf DEBUG angehoben. Danach gilt wieder LOG_LEVEL.",
    );
  });

  test("wrap what a check found, worded as OneUptime Health > Capacity words it", () => {
    const result: InstanceCapacityResult =
      InstanceCapacityUtil.evaluatePostgres({
        reading: { inUse: 90, max: 100 },
        wasNearLimit: false,
      });

    expect(result.postgres).toBeTruthy();

    const words: InstanceHealthLogWords = {
      template: INSTANCE_HEALTH_NOTIFICATION_WORDS.pending,
      values: {
        breach: {
          template: INSTANCE_CAPACITY_LOG_WORDS.nearLimit,
          values: {
            title: getInstanceHealthLogTerm("Valkey memory"),
            measure: {
              capacityCheck: JSON.parse(JSON.stringify(result)) as JSONObject,
              part: "measure",
            },
          },
        },
      },
    };

    const measure: string = InstanceCapacityUtil.getWords(
      result,
      english,
    ).measure;

    expect(getInstanceHealthLogEnglish(words)).toBe(
      `Valkey memory: near the limit. ${measure} Notification delivery is pending.`,
    );
    expect(writeInstanceHealthLogWords(words, german)).toContain(
      "Valkey-Speicher: nahe am Limit.",
    );
    expect(writeInstanceHealthLogWords(words, german)).toContain(
      "Die Benachrichtigung wird zugestellt.",
    );
  });

  test("are kept as JSON, and read back only with a template of their own", () => {
    const words: InstanceHealthLogWords = {
      template: INSTALLATION_HEALTH_ACTION_AUDIT_WORDS.testEmailAccepted,
      values: {
        who: getInstanceHealthLogWho("abc"),
        email: "admin@example.com",
        sentThrough: "SendGrid",
      },
    };
    const columns: { messageTemplate: string; messageValues: JSONObject } =
      getInstanceHealthLogColumns(words);

    expect(
      parseInstanceHealthLogWords(
        columns.messageTemplate,
        JSON.parse(JSON.stringify(columns.messageValues)),
      ),
    ).toEqual(words);

    // A sentence this file does not hold: the row shows its message.
    expect(parseInstanceHealthLogWords("Some other {{thing}}", {})).toBeNull();
    expect(parseInstanceHealthLogWords(null, null)).toBeNull();
    expect(
      parseInstanceHealthLogWords(
        INSTANCE_HEALTH_NOTIFICATION_WORDS.disabled,
        null,
      ),
    ).toEqual({ template: INSTANCE_HEALTH_NOTIFICATION_WORDS.disabled });
  });

  test("of ClickHouse's automatic pruning keep the error ClickHouse gave", () => {
    const words: InstanceHealthLogWords = {
      template: CLICKHOUSE_PRUNING_LOG_WORDS.notRead,
      values: { error: "Code: 241. Memory limit exceeded" },
    };
    const columns: { messageTemplate: string; messageValues: JSONObject } =
      getInstanceHealthLogColumns(words);

    expect(
      parseInstanceHealthLogWords(
        columns.messageTemplate,
        JSON.parse(JSON.stringify(columns.messageValues)),
      ),
    ).toEqual(words);
    expect(getInstanceHealthLogEnglish(words)).toBe(
      "Nothing was deleted, as ClickHouse did not say what telemetry it holds. The error: Code: 241. Memory limit exceeded",
    );
  });

  test("leave out a value they cannot read, and a sentence they do not hold", () => {
    expect(
      writeInstanceHealthLogWords(
        {
          template: INSTANCE_HEALTH_NOTIFICATION_WORDS.pending,
          values: {
            breach: { template: "Not one of them", values: {} },
          },
        },
        english,
      ),
    ).toBe(" Notification delivery is pending.");
  });

  test("every template is a key of the set the page reads", () => {
    for (const template of [
      ...Object.values(INSTALLATION_HEALTH_ACTION_AUDIT_WORDS),
      ...Object.values(INSTANCE_HEALTH_NOTIFICATION_WORDS),
      ...Object.values(INSTANCE_CAPACITY_LOG_WORDS),
      ...Object.values(CLICKHOUSE_PRUNING_LOG_WORDS),
      ...Object.values(RAISED_LOG_LEVEL_AUDIT_WORDS),
      QUEUE_FAILED_JOBS_AUDIT_WORDS.retried.other,
      QUEUE_FAILED_JOBS_AUDIT_WORDS.discardedOfJob.other,
    ]) {
      expect(INSTANCE_HEALTH_LOG_TEMPLATES.has(template)).toBe(true);
    }
  });
});
