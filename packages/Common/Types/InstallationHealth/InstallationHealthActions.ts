import { translationKey } from "../Translator";
import {
  ENCRYPTION_SECRET_ADOPTION_CONFIRMATION_WORD,
  ENCRYPTION_SECRET_ADOPTION_WORDS,
  EncryptionSecretAdoptionAnswer,
  parseEncryptionSecretAdoptionAnswer,
} from "./EncryptionSecretAdoption";
import {
  parseQueueFailedJobsActionAnswer,
  QueueFailedJobsActionAnswer,
} from "./QueueFailedJobsHealth";
import {
  parseServerTestSendAnswer,
  ServerTestSendAnswer,
} from "../ServerSetup/ServerTestSend";

/*
 * WHAT ONEUPTIME HEALTH FIXES ITSELF, WHEN A MASTER ADMIN PRESSES IT (#12802).
 *
 * Some findings have a fix OneUptime can apply itself, and the page only
 * described it, often on another page. A finding that has one carries it as
 * its `action`: a button on the finding, which first asks - what it does, to
 * what - and then runs it on the server (POST /api/admin/health/actions/
 * <kind>):
 *
 *   - enable-clickhouse-pruning: a ClickHouse disk filling up while
 *     automatic pruning is off. Opens the pruning policy filled in at the
 *     trigger and target OneUptime suggests (90% and 80%), with its warning:
 *     saving turns pruning on.
 *   - send-test-email: the server's email set up, and failing or never
 *     tried. A test email to the master admin who presses it.
 *   - retry-failed-jobs: a queue whose jobs keep failing, and that keeps
 *     failed jobs: each runs once more. At most the failed jobs the queue
 *     keeps, as Background Queues retries them (QueueFailedJobs).
 *   - rerun-pending-migrations: migrations pending on a server that applies
 *     them when it starts. Runs them now, as a start would.
 *   - adopt-encryption-secret: ENCRYPTION_SECRET is not the key the
 *     database was encrypted with, and no rotation is under way. Makes it
 *     the database's key, for when the old one is lost for good, behind a
 *     typed confirmation, and lists what still does not decrypt with it
 *     (#13026, EncryptionSecretAdoption).
 *
 * And two that only the Enterprise Edition runs, each behind a typed
 * confirmation, from the rows of the ClickHouse and PostgreSQL pages that
 * show what they end - every edition shows the statement to run by hand:
 *
 *   - kill-clickhouse-mutation: a failed mutation, killed.
 *   - terminate-postgres-backend: the PostgreSQL process that holds a lock
 *     other queries wait on, ended.
 *
 * Nothing runs unless a master admin presses it: the server offers an
 * action, and never runs one by itself. Each run asks for the master
 * admin's password again when their session has not confirmed it's them in
 * the last minutes (MasterAdminAuthorization.assertSessionConfirmed), and is
 * recorded in OneUptime Health > Instance Logs. Then the page checks again,
 * so a finding the action fixed goes.
 *
 * Pure, with no Node or browser APIs: the server and the Admin Dashboard
 * read it. It never reads InstallationHealth, which reads it.
 */

export enum InstallationHealthActionKind {
  EnableClickhousePruning = "enable-clickhouse-pruning",
  SendTestEmail = "send-test-email",
  RetryFailedJobs = "retry-failed-jobs",
  RerunPendingMigrations = "rerun-pending-migrations",
  AdoptEncryptionSecret = "adopt-encryption-secret",
  KillClickhouseMutation = "kill-clickhouse-mutation",
  TerminatePostgresBackend = "terminate-postgres-backend",
}

// A finding's fix that OneUptime applies itself, when a master admin presses it.
export interface InstallationHealthAction {
  kind: InstallationHealthActionKind;
  // The button, a key of the Admin Dashboard's locales.
  label: string;
  // What it asks first: a sentence, with the {{placeholders}} of `values`.
  confirm: string;
  // What it acts on, as the request names it: the queue, the mutation.
  values?: Record<string, string> | undefined;
}

// The fields of a request, each a text or a number.
export const INSTALLATION_HEALTH_ACTION_FIELDS: {
  queue: string;
  triggerPercent: string;
  targetPercent: string;
  database: string;
  table: string;
  mutation: string;
  pid: string;
  email: string;
} = {
  queue: "queue",
  triggerPercent: "triggerPercent",
  targetPercent: "targetPercent",
  database: "database",
  table: "table",
  mutation: "mutation",
  pid: "pid",
  // Who a test email went to: an answer's value, never a request's.
  email: "email",
};

/*
 * The pruning trigger and target the button fills in: GlobalConfig's own
 * defaults. Pruning starts once a disk is this full, and deletes the oldest
 * telemetry until it is down to the target. OneUptime Health says a disk
 * needs fixing below 10% free, so pruning keeps it out of that.
 */
export const SUGGESTED_CLICKHOUSE_PRUNING: Readonly<{
  triggerPercent: number;
  targetPercent: number;
}> = {
  triggerPercent: 90,
  targetPercent: 80,
};

// Those only the Enterprise Edition runs, each behind a typed confirmation.
export const ENTERPRISE_INSTALLATION_HEALTH_ACTIONS: ReadonlyArray<InstallationHealthActionKind> =
  [
    InstallationHealthActionKind.KillClickhouseMutation,
    InstallationHealthActionKind.TerminatePostgresBackend,
  ];

// Each action's button, and what it asks before it runs.
export const INSTALLATION_HEALTH_ACTION_WORDS: Readonly<
  Record<InstallationHealthActionKind, { label: string; confirm: string }>
> = {
  [InstallationHealthActionKind.EnableClickhousePruning]: {
    label: translationKey("Turn On Automatic Pruning"),
    confirm: translationKey(
      "Automatic pruning deletes the oldest telemetry once a ClickHouse disk is as full as the pruning trigger, until it is down to the pruning target.",
    ),
  },
  [InstallationHealthActionKind.SendTestEmail]: {
    label: translationKey("Send Test Email"),
    confirm: translationKey(
      "Send a test email to {{email}}? It goes out through this server's email settings, as every email OneUptime sends does.",
    ),
  },
  [InstallationHealthActionKind.RetryFailedJobs]: {
    label: translationKey("Retry Failed Jobs"),
    confirm: translationKey(
      "Retry the failed jobs the {{queue}} queue keeps? Each runs once more, now. Fix what made them fail first, or they fail again.",
    ),
  },
  [InstallationHealthActionKind.RerunPendingMigrations]: {
    label: translationKey("Run Pending Migrations"),
    confirm: translationKey(
      "Run the pending migrations now? This server runs them as it does when it starts, one at a time. On a large database that can take a while.",
    ),
  },
  [InstallationHealthActionKind.AdoptEncryptionSecret]: {
    label: translationKey("Adopt ENCRYPTION_SECRET"),
    confirm: translationKey(
      "Make the ENCRYPTION_SECRET this server runs with the key this database is encrypted with? Do this only when the key the data was written with is lost for good: what that key encrypted stays unreadable, and is listed once this is done, for you to enter again. If you can still find that key, set ENCRYPTION_SECRET back to it instead.",
    ),
  },
  [InstallationHealthActionKind.KillClickhouseMutation]: {
    label: translationKey("Kill Mutation"),
    confirm: translationKey(
      "Kill mutation {{mutation}} of {{database}}.{{table}}? ClickHouse stops it for good: the parts it has not changed stay as they are, and the mutations after it on the table can run.",
    ),
  },
  [InstallationHealthActionKind.TerminatePostgresBackend]: {
    label: translationKey("End Blocking Query"),
    confirm: translationKey(
      "End PostgreSQL process {{pid}}? Its connection closes and its transaction is rolled back, so the queries that wait on its locks can run. What it was doing is lost.",
    ),
  },
};

/*
 * What an action did, in words the Admin Dashboard's locales hold: said in
 * a toast once it is done, in its dialog when it did not do it.
 */
export const INSTALLATION_HEALTH_ACTION_DONE_WORDS: {
  pruningOn: string;
  testEmailNotSent: string;
  migrationsRunning: string;
  migrationsAlreadyRunning: string;
  mutationKilled: string;
  mutationNotFailing: string;
  processEnded: string;
  processNotBlocking: string;
  encryptionSecretAdopted: string;
  encryptionSecretAlreadyTheKey: string;
  notAnswered: string;
} = {
  pruningOn: translationKey(
    "Automatic pruning is on. Once a ClickHouse disk is {{trigger}}% full, OneUptime deletes its oldest telemetry until it is {{target}}% full.",
  ),
  testEmailNotSent: translationKey("The test email was not sent."),
  // The run records itself in the Migrations page's latest run (MigrationRunBlock).
  migrationsRunning: translationKey(
    "The pending migrations are running. See how they go under Latest migration run on the Migrations page.",
  ),
  migrationsAlreadyRunning: translationKey(
    "The pending migrations are already running. See how they go under Latest migration run on the Migrations page.",
  ),
  mutationKilled: translationKey(
    "Mutation {{mutation}} of {{database}}.{{table}} killed.",
  ),
  mutationNotFailing: translationKey(
    "Mutation {{mutation}} of {{database}}.{{table}} is no longer failing: it finished or was killed in the meantime, and nothing was killed.",
  ),
  processEnded: translationKey("PostgreSQL process {{pid}} ended."),
  processNotBlocking: translationKey(
    "PostgreSQL process {{pid}} no longer holds a lock any query waits on, so it was left running.",
  ),
  // Adopting ENCRYPTION_SECRET (#13026), as a terminal says it too.
  encryptionSecretAdopted: ENCRYPTION_SECRET_ADOPTION_WORDS.adopted,
  encryptionSecretAlreadyTheKey: ENCRYPTION_SECRET_ADOPTION_WORDS.alreadyTheKey,
  notAnswered: translationKey("The server did not say what it did."),
};

// What a run answers.
export interface InstallationHealthActionAnswer {
  kind: InstallationHealthActionKind;
  /*
   * Whether it did what it is for. A test email the mail server refused,
   * or a mutation that had finished in the meantime, did not.
   */
  isDone: boolean;
  // What it did: a sentence of INSTALLATION_HEALTH_ACTION_DONE_WORDS, or null.
  words: string | null;
  values: Record<string, string>;
  // retry-failed-jobs: what the queue's failed jobs got, as Background Queues says it.
  failedJobs?: QueueFailedJobsActionAnswer | undefined;
  // send-test-email: how the test went, as Settings > Emails says it.
  testSend?: ServerTestSendAnswer | undefined;
  // adopt-encryption-secret: what still does not decrypt with the key (#13026).
  adoption?: EncryptionSecretAdoptionAnswer | undefined;
}

/*
 * The route of an action, under the API's /api: the server's, which the
 * button posts to, and no page of the Admin Dashboard a finding links.
 */
export const INSTALLATION_HEALTH_ACTIONS_API_ROUTE: string =
  "/admin/health/actions";

export const getInstallationHealthActionRoute: (
  kind: InstallationHealthActionKind,
) => string = (kind: InstallationHealthActionKind): string => {
  return `${INSTALLATION_HEALTH_ACTIONS_API_ROUTE}/${kind}`;
};

const isObject: (value: unknown) => value is Record<string, unknown> = (
  value: unknown,
): value is Record<string, unknown> => {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
};

export const isInstallationHealthActionKind: (
  value: unknown,
) => value is InstallationHealthActionKind = (
  value: unknown,
): value is InstallationHealthActionKind => {
  return Object.values(InstallationHealthActionKind).includes(
    value as InstallationHealthActionKind,
  );
};

export const isEnterpriseInstallationHealthAction: (
  kind: InstallationHealthActionKind,
) => boolean = (kind: InstallationHealthActionKind): boolean => {
  return ENTERPRISE_INSTALLATION_HEALTH_ACTIONS.includes(kind);
};

// An action of `kind`, with its words, acting on `values`.
export const getInstallationHealthAction: (
  kind: InstallationHealthActionKind,
  values?: Record<string, string> | undefined,
) => InstallationHealthAction = (
  kind: InstallationHealthActionKind,
  values?: Record<string, string> | undefined,
): InstallationHealthAction => {
  const words: { label: string; confirm: string } =
    INSTALLATION_HEALTH_ACTION_WORDS[kind];

  return {
    kind: kind,
    label: words.label,
    confirm: words.confirm,
    ...(values && Object.keys(values).length > 0 ? { values: values } : {}),
  };
};

/*
 * What a master admin types before an Enterprise action runs: the
 * mutation's ID, the process's ID; and adopt, before ENCRYPTION_SECRET is
 * made the database's key (#13026). Null for an action that asks no typing.
 */
export const getInstallationHealthActionTypedConfirmation: (
  action: InstallationHealthAction,
) => string | null = (action: InstallationHealthAction): string | null => {
  switch (action.kind) {
    case InstallationHealthActionKind.KillClickhouseMutation:
      return (
        action.values?.[INSTALLATION_HEALTH_ACTION_FIELDS.mutation] || null
      );
    case InstallationHealthActionKind.TerminatePostgresBackend:
      return action.values?.[INSTALLATION_HEALTH_ACTION_FIELDS.pid] || null;
    case InstallationHealthActionKind.AdoptEncryptionSecret:
      return ENCRYPTION_SECRET_ADOPTION_CONFIRMATION_WORD;
    default:
      return null;
  }
};

const readValues: (value: unknown) => Record<string, string> = (
  value: unknown,
): Record<string, string> => {
  const values: Record<string, string> = {};

  if (!isObject(value)) {
    return values;
  }

  for (const [key, entry] of Object.entries(value)) {
    if (typeof entry === "string" || typeof entry === "number") {
      values[key] = String(entry).slice(0, 500);
    }
  }

  return values;
};

/*
 * A finding's action, read in a browser: undefined for none, or for one of
 * a kind this page does not know. Its words are always the catalogue's,
 * never what the answer said.
 */
export const parseInstallationHealthAction: (
  value: unknown,
) => InstallationHealthAction | undefined = (
  value: unknown,
): InstallationHealthAction | undefined => {
  if (!isObject(value) || !isInstallationHealthActionKind(value["kind"])) {
    return undefined;
  }

  return getInstallationHealthAction(
    value["kind"],
    readValues(value["values"]),
  );
};

// What a run answered, read in a browser, or null when it is not one.
export const parseInstallationHealthActionAnswer: (
  value: unknown,
) => InstallationHealthActionAnswer | null = (
  value: unknown,
): InstallationHealthActionAnswer | null => {
  if (
    !isObject(value) ||
    !isInstallationHealthActionKind(value["kind"]) ||
    typeof value["isDone"] !== "boolean"
  ) {
    return null;
  }

  const words: string | null =
    typeof value["words"] === "string" && value["words"].trim()
      ? value["words"]
      : null;
  const failedJobs: QueueFailedJobsActionAnswer | null =
    value["failedJobs"] === undefined
      ? null
      : parseQueueFailedJobsActionAnswer(value["failedJobs"]);
  const testSend: ServerTestSendAnswer | null =
    value["testSend"] === undefined
      ? null
      : parseServerTestSendAnswer(value["testSend"]);
  const adoption: EncryptionSecretAdoptionAnswer | null =
    value["adoption"] === undefined
      ? null
      : parseEncryptionSecretAdoptionAnswer(value["adoption"]);

  return {
    kind: value["kind"],
    isDone: value["isDone"],
    words: words,
    values: readValues(value["values"]),
    ...(failedJobs ? { failedJobs: failedJobs } : {}),
    ...(testSend ? { testSend: testSend } : {}),
    ...(adoption ? { adoption: adoption } : {}),
  };
};
