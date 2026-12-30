import { RaisedLogLevelService } from "../AdminDashboard/RaisedLogLevel";
import InstanceCapacityUtil, {
  InstanceCapacityResult,
  InstanceCapacityWords,
} from "../InstanceCapacity/InstanceCapacity";
import { JSONObject } from "../JSON";
import {
  ComposedValue,
  PluralTemplate,
  SentenceOptions,
  TemplateValue,
  TemplateValues,
  TranslatableTerm,
  Translator,
  createTranslator,
  translationKey,
} from "../Translator";

/*
 * A HEALTH-LOG ROW'S WORDS, IN THE LANGUAGE OF WHOEVER READS IT (#12803).
 *
 * OneUptime Health > Instance Logs lists what was done to this install and
 * what its checks found. Each row's `message` is the server's sentence, in
 * English, written once: a German master admin read English there. A row
 * now keeps its sentence as well as one of the templates below - its
 * English, a key the Admin Dashboard's locales word - and the values that
 * fill it (InstanceHealthLog's messageTemplate and messageValues), and the
 * page writes it in the reader's language. `message` stays as it was: the
 * server's log says it, and a row written before, or with a sentence this
 * file does not hold (an Enterprise check's own), shows it as it always did.
 *
 * A value is what goes into the sentence: a string or a number, drawn as it
 * is (an ID, a queue's name, what a datastore answered); a term
 * ({ translatableTerm }), translated with the sentence; a sentence of its
 * own ({ template, values }), written in the same language first; or what a
 * capacity check found ({ capacityCheck, part }), worded as OneUptime
 * Health > Capacity words it. Each is JSON, as the row keeps it.
 */

export interface InstanceHealthLogWords {
  // One of this file's templates.
  template: string;
  values?: Record<string, InstanceHealthLogValue> | undefined;
}

export interface InstanceHealthLogCapacityValue {
  // The capacity check's result, as InstanceCapacityUtil.parseResult reads it.
  capacityCheck: JSONObject;
  part: "measure" | "forecast";
}

export type InstanceHealthLogValue =
  | string
  | number
  | TranslatableTerm
  | InstanceHealthLogWords
  | InstanceHealthLogCapacityValue;

// Who did it, as a sentence starts with them: {{who}}.
export const INSTANCE_HEALTH_LOG_WHO: Readonly<{
  masterAdmin: string;
  aMasterAdmin: string;
}> = {
  masterAdmin: translationKey("Master admin {{userId}}"),
  aMasterAdmin: translationKey("A master admin"),
};

/*
 * The fixes a master admin runs from OneUptime Health (#12802,
 * InstallationHealthActionAudit).
 */
export const INSTALLATION_HEALTH_ACTION_AUDIT_WORDS: Readonly<{
  pruningOn: string;
  testEmailAccepted: string;
  testEmailRefused: string;
  testEmailNotSetUp: string;
  migrationsStarted: string;
  mutationKilled: string;
  processEnded: string;
  encryptionSecretAdopted: string;
  failed: string;
  // What stands in for what the server did not say.
  theMailServer: string;
  noReason: string;
}> = {
  pruningOn: translationKey(
    "{{who}} turned on automatic pruning of ClickHouse from OneUptime Health: it starts once a disk is {{trigger}}% full, and deletes the oldest telemetry until it is {{target}}% full.",
  ),
  testEmailAccepted: translationKey(
    "{{who}} sent a test email to {{email}} from OneUptime Health, and {{sentThrough}} took it.",
  ),
  testEmailRefused: translationKey(
    "{{who}} sent a test email to {{email}} from OneUptime Health, and {{sentThrough}} refused it: {{reason}}",
  ),
  testEmailNotSetUp: translationKey(
    "{{who}} sent a test email to {{email}} from OneUptime Health, and nothing was sent: {{reason}}",
  ),
  migrationsStarted: translationKey(
    "{{who}} ran the pending migrations from OneUptime Health, on this server.",
  ),
  mutationKilled: translationKey(
    "{{who}} killed mutation {{mutation}} of {{database}}.{{table}} in ClickHouse from OneUptime Health.",
  ),
  processEnded: translationKey(
    "{{who}} ended PostgreSQL process {{pid}}, which held a lock other queries waited on, from OneUptime Health.",
  ),
  // #13026: {{undecryptable}} is how many stored values it lists, a number.
  encryptionSecretAdopted: translationKey(
    "{{who}} made the ENCRYPTION_SECRET this server runs with the key the database is encrypted with, from OneUptime Health. Stored values that do not decrypt with it: {{undecryptable}}.",
  ),
  failed: translationKey(
    "{{who}} ran {{action}} from OneUptime Health, and it failed: {{reason}}",
  ),
  theMailServer: translationKey("the mail server"),
  noReason: translationKey("No reason was given."),
};

// A queue's failed jobs retried or discarded (#12933, QueueFailedJobsAudit).
export const QUEUE_FAILED_JOBS_AUDIT_WORDS: Readonly<{
  retried: PluralTemplate;
  retriedOfJob: PluralTemplate;
  discarded: PluralTemplate;
  discardedOfJob: PluralTemplate;
}> = {
  retried: {
    one: translationKey(
      "{{who}} retried {{count}} failed job of the {{queue}} queue: it runs once more.",
    ),
    other: translationKey(
      "{{who}} retried {{count}} failed jobs of the {{queue}} queue: each runs once more.",
    ),
  },
  retriedOfJob: {
    one: translationKey(
      "{{who}} retried {{count}} failed {{job}} job of the {{queue}} queue: it runs once more.",
    ),
    other: translationKey(
      "{{who}} retried {{count}} failed {{job}} jobs of the {{queue}} queue: each runs once more.",
    ),
  },
  discarded: {
    one: translationKey(
      "{{who}} discarded {{count}} failed job of the {{queue}} queue: it was removed with its data.",
    ),
    other: translationKey(
      "{{who}} discarded {{count}} failed jobs of the {{queue}} queue: each was removed with its data.",
    ),
  },
  discardedOfJob: {
    one: translationKey(
      "{{who}} discarded {{count}} failed {{job}} job of the {{queue}} queue: it was removed with its data.",
    ),
    other: translationKey(
      "{{who}} discarded {{count}} failed {{job}} jobs of the {{queue}} queue: each was removed with its data.",
    ),
  },
};

/*
 * A service's log level raised for a while (#12835, RaisedLogLevelAudit):
 * {{service}} is one of RAISED_LOG_LEVEL_AUDIT_SERVICES.
 */
export const RAISED_LOG_LEVEL_AUDIT_WORDS: Readonly<{
  raised: string;
  ended: string;
  ranOut: string;
}> = {
  raised: translationKey(
    "{{who}} raised the log level of {{service}} to {{level}} until {{until}}. It goes back to LOG_LEVEL by itself then.",
  ),
  ended: translationKey(
    "{{who}} ended the raise of the log level of {{service}} to {{level}} before {{until}}: back to LOG_LEVEL.",
  ),
  ranOut: translationKey(
    "The raise of the log level of {{service}} to {{level}} ran out at {{until}}: back to LOG_LEVEL.",
  ),
};

/*
 * The service whose level was raised, with its article, which a language
 * puts as its grammar wants: RAISED_LOG_LEVEL_SERVICE_NAMES, as a sentence
 * says them.
 */
export const RAISED_LOG_LEVEL_AUDIT_SERVICES: Readonly<
  Record<RaisedLogLevelService, string>
> = {
  [RaisedLogLevelService.App]: translationKey("the app"),
  [RaisedLogLevelService.Worker]: translationKey("the worker"),
  [RaisedLogLevelService.TelemetryWriter]: translationKey(
    "the telemetry writer",
  ),
  [RaisedLogLevelService.Probe]: translationKey("the global probes"),
  [RaisedLogLevelService.Runner]: translationKey("the global Runner"),
};

// Monitor This OneUptime turned on or off (#12833, SelfMonitoringSetup).
export const SELF_MONITORING_AUDIT_WORDS: Readonly<{
  turnedOn: string;
  turnedOff: string;
}> = {
  turnedOn: translationKey(
    "Master admin {{userId}} turned on Monitor This OneUptime: OneUptime's own services send their metrics, traces and logs (INFO and above) to project {{projectId}} within a minute.",
  ),
  turnedOff: translationKey(
    "Master admin {{userId}} turned off Monitor This OneUptime: OneUptime's own services stop sending their telemetry within a minute. Its project, dashboard and monitors are kept.",
  ),
};

/*
 * How a check's notification went (InstanceHealthNotification): {{breach}}
 * is what the check found, in its own words.
 */
export const INSTANCE_HEALTH_NOTIFICATION_WORDS: Readonly<{
  disabled: string;
  toldElsewhere: string;
  pending: string;
  pendingCritical: string;
  noneDelivered: string;
  delivered: string;
  deliveredThenNotRecorded: string;
  notDelivered: string;
}> = {
  disabled: translationKey(
    "This instance-health notification state was resolved because the notification was disabled.",
  ),
  toldElsewhere: translationKey(
    "{{breach}} Not emailed: another notification already told the master admins of it.",
  ),
  pending: translationKey("{{breach}} Notification delivery is pending."),
  pendingCritical: translationKey(
    "{{breach}} It is critical now, so the master admins are told again. Notification delivery is pending.",
  ),
  noneDelivered: translationKey(
    "{{breach}} No notification email was delivered; retrying after a cooldown.",
  ),
  delivered: translationKey(
    "{{breach}} Notification email delivery: {{succeeded}} succeeded, {{failed}} failed.",
  ),
  deliveredThenNotRecorded: translationKey(
    "{{breach}} Notification email delivery: {{succeeded}} succeeded, {{failed}} failed. Recording the result then failed: {{error}}",
  ),
  notDelivered: translationKey(
    "{{breach}} Notification delivery failed before any confirmed email: {{error}}",
  ),
};

/*
 * What a capacity check found (InstanceCapacityNotification): {{title}} is
 * what is running out, {{measure}} how close it is, {{forecast}} when it
 * runs out.
 */
export const INSTANCE_CAPACITY_LOG_WORDS: Readonly<{
  nearLimit: string;
  nearLimitWithForecast: string;
  healthyAgain: string;
  noLongerApplies: string;
}> = {
  nearLimit: translationKey("{{title}}: near the limit. {{measure}}"),
  nearLimitWithForecast: translationKey(
    "{{title}}: near the limit. {{measure}} {{forecast}}",
  ),
  healthyAgain: translationKey("{{title}}: healthy again. {{measure}}"),
  noLongerApplies: translationKey(
    "The {{title}} capacity notification was resolved: {{measure}}",
  ),
};

/*
 * A batch of ClickHouse's automatic pruning, from its start to its end
 * (#13128, clickhouse_pruning.rs). The capacity before and after, the trigger
 * and the target stand beside the sentence, and what was deleted under Work
 * details.
 */
export const CLICKHOUSE_PRUNING_LOG_WORDS: Readonly<{
  deleting: string;
  deleted: string;
  refused: string;
  interrupted: string;
  notFreedYet: string;
  notChecked: string;
  atTarget: string;
  aboveTarget: string;
  nothingLeft: string;
  notRead: string;
  turnedOff: string;
}> = {
  deleting: translationKey(
    "Deleting the oldest telemetry to make room on the fullest disk.",
  ),
  deleted: translationKey(
    "Deleted the oldest telemetry to make room on the fullest disk. ClickHouse frees the space within minutes.",
  ),
  refused: translationKey(
    "ClickHouse answered with an error while the oldest telemetry was being deleted. Before more is deleted, OneUptime checks what is gone. The error: {{error}}",
  ),
  interrupted: translationKey(
    "OneUptime stopped while it was deleting the oldest telemetry. Before more is deleted, it checks what is gone.",
  ),
  notFreedYet: translationKey(
    "ClickHouse has not freed all the space of the deleted telemetry yet. Nothing more is deleted until it has.",
  ),
  notChecked: translationKey(
    "OneUptime could not check whether ClickHouse has freed the space of the deleted telemetry. Nothing more is deleted until it can.",
  ),
  atTarget: translationKey(
    "The oldest telemetry was deleted, and the fullest disk is down to the target.",
  ),
  aboveTarget: translationKey(
    "The oldest telemetry was deleted, and the fullest disk is still above the target.",
  ),
  nothingLeft: translationKey(
    "No telemetry that may be deleted is left on the fullest disk: the newest day of each table is kept.",
  ),
  notRead: translationKey(
    "Nothing was deleted, as ClickHouse did not say what telemetry it holds. The error: {{error}}",
  ),
  turnedOff: translationKey(
    "Automatic pruning was turned off. Nothing more is deleted.",
  ),
};

// The templates written with a count, by their other form.
const PLURALS: ReadonlyMap<string, PluralTemplate> = new Map<
  string,
  PluralTemplate
>(
  Object.values(QUEUE_FAILED_JOBS_AUDIT_WORDS).map(
    (plural: PluralTemplate): [string, PluralTemplate] => {
      return [plural.other, plural];
    },
  ),
);

// Every template a row may name: one it does not is shown as `message`.
export const INSTANCE_HEALTH_LOG_TEMPLATES: ReadonlySet<string> =
  new Set<string>([
    ...Object.values(INSTANCE_HEALTH_LOG_WHO),
    ...Object.values(INSTALLATION_HEALTH_ACTION_AUDIT_WORDS),
    ...Array.from(PLURALS.keys()),
    ...Object.values(RAISED_LOG_LEVEL_AUDIT_WORDS),
    ...Object.values(SELF_MONITORING_AUDIT_WORDS),
    ...Object.values(INSTANCE_HEALTH_NOTIFICATION_WORDS),
    ...Object.values(INSTANCE_CAPACITY_LOG_WORDS),
    ...Object.values(CLICKHOUSE_PRUNING_LOG_WORDS),
  ]);

// A term of this file, translated with the sentence it goes into.
export const getInstanceHealthLogTerm: (
  text: string,
  inSentence?: boolean,
) => TranslatableTerm = (
  text: string,
  inSentence?: boolean,
): TranslatableTerm => {
  return { translatableTerm: text, inSentence: Boolean(inSentence) };
};

// Who did it: master admin <id>, or a master admin.
export const getInstanceHealthLogWho: (
  userId: string | null | undefined,
) => InstanceHealthLogWords = (
  userId: string | null | undefined,
): InstanceHealthLogWords => {
  return userId
    ? { template: INSTANCE_HEALTH_LOG_WHO.masterAdmin, values: { userId } }
    : { template: INSTANCE_HEALTH_LOG_WHO.aMasterAdmin };
};

const isObject: (value: unknown) => value is Record<string, unknown> = (
  value: unknown,
): value is Record<string, unknown> => {
  return typeof value === "object" && value !== null && !Array.isArray(value);
};

const isWords: (value: unknown) => value is InstanceHealthLogWords = (
  value: unknown,
): value is InstanceHealthLogWords => {
  return (
    isObject(value) &&
    typeof value["template"] === "string" &&
    INSTANCE_HEALTH_LOG_TEMPLATES.has(value["template"]) &&
    (value["values"] === undefined || isObject(value["values"]))
  );
};

const isTerm: (value: unknown) => value is TranslatableTerm = (
  value: unknown,
): value is TranslatableTerm => {
  return isObject(value) && typeof value["translatableTerm"] === "string";
};

const isCapacityValue: (
  value: unknown,
) => value is InstanceHealthLogCapacityValue = (
  value: unknown,
): value is InstanceHealthLogCapacityValue => {
  return (
    isObject(value) &&
    isObject(value["capacityCheck"]) &&
    (value["part"] === "measure" || value["part"] === "forecast")
  );
};

// What a capacity check found, in `translator`'s language: "" when unread.
const writeCapacityPart: (
  value: InstanceHealthLogCapacityValue,
  translator: Translator,
) => string = (
  value: InstanceHealthLogCapacityValue,
  translator: Translator,
): string => {
  const result: InstanceCapacityResult | null =
    InstanceCapacityUtil.parseResult(value.capacityCheck);

  if (!result) {
    return "";
  }

  const words: InstanceCapacityWords = InstanceCapacityUtil.getWords(
    result,
    translator,
  );

  return (value.part === "measure" ? words.measure : words.forecast) || "";
};

/*
 * A row's sentence in `translator`'s language, each value in it too. A
 * value this file cannot read is left out, as an empty string.
 */
export function writeInstanceHealthLogWords(
  words: InstanceHealthLogWords,
  translator: Translator,
  options?: SentenceOptions,
): string {
  const values: TemplateValues = {};

  for (const [name, value] of Object.entries(words.values || {})) {
    values[name] = toTemplateValue(value, options);
  }

  const plural: PluralTemplate | undefined = PLURALS.get(words.template);
  const count: TemplateValue | undefined = values["count"];

  if (plural && typeof count === "number") {
    return translator.translatePlural(plural, count, values, options);
  }

  return translator.translateTemplate(words.template, values, options);
}

// A value as the sentence takes it: a sentence of its own is composed in its language.
function toTemplateValue(
  value: InstanceHealthLogValue,
  options: SentenceOptions | undefined,
): TemplateValue {
  if (typeof value === "string" || typeof value === "number") {
    return value;
  }

  if (isTerm(value)) {
    return {
      translatableTerm: value.translatableTerm,
      inSentence: Boolean(value.inSentence),
    };
  }

  if (isWords(value)) {
    const composed: ComposedValue = {
      compose: (translator: Translator): string => {
        return writeInstanceHealthLogWords(value, translator, options);
      },
    };

    return composed;
  }

  if (isCapacityValue(value)) {
    const composed: ComposedValue = {
      compose: (translator: Translator): string => {
        return writeCapacityPart(value, translator);
      },
    };

    return composed;
  }

  return "";
}

// English, as the server writes a record: the row's `message`.
const ENGLISH: Translator = createTranslator(undefined);

export const getInstanceHealthLogEnglish: (
  words: InstanceHealthLogWords,
) => string = (words: InstanceHealthLogWords): string => {
  return writeInstanceHealthLogWords(words, ENGLISH);
};

// The row's columns that keep its words: its template, and its values as JSON.
export const getInstanceHealthLogColumns: (words: InstanceHealthLogWords) => {
  messageTemplate: string;
  messageValues: JSONObject;
} = (
  words: InstanceHealthLogWords,
): { messageTemplate: string; messageValues: JSONObject } => {
  return {
    messageTemplate: words.template,
    messageValues: JSON.parse(JSON.stringify(words.values || {})) as JSONObject,
  };
};

/*
 * A row's template and values as the API answers them: null unless the
 * template is one of this file's, and its values an object.
 */
export const parseInstanceHealthLogWords: (
  template: unknown,
  values: unknown,
) => InstanceHealthLogWords | null = (
  template: unknown,
  values: unknown,
): InstanceHealthLogWords | null => {
  const words: unknown = {
    template: template,
    values: values === null || values === undefined ? undefined : values,
  };

  return isWords(words) ? words : null;
};
