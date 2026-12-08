import { getSupportQueue, runFailedJobsAction } from "./AdminHealthFailedJobs";
import {
  CH_DIAG_QUERY_SETTINGS,
  ClickhouseJsonResult,
  scrubSecretsFromMessage,
} from "./AdminHealthProbes";
import { ClickhouseAppInstance } from "Common/Server/Infrastructure/ClickhouseDatabase";
import PostgresAppInstance from "Common/Server/Infrastructure/PostgresDatabase";
import Queue, { QueueName } from "Common/Server/Infrastructure/Queue";
import EnterpriseEdition from "Common/Server/Enterprise/EnterpriseEdition";
import EnterpriseFeature from "Common/Server/Enterprise/EnterpriseFeature";
import { RunDatabaseMigrationsOnBoot } from "Common/Server/EnvironmentConfig";
import MasterAdminAuthorization from "Common/Server/Middleware/MasterAdminAuthorization";
import { readMasterAdminUserId } from "Common/Server/Middleware/MasterAdminUser";
import GlobalConfigService from "Common/Server/Services/GlobalConfigService";
import UserService from "Common/Server/Services/UserService";
import Encryption from "Common/Server/Utils/Encryption";
import EncryptionSecretAdoption, {
  ADOPTION_REFUSED_WHILE_ROTATING,
  AdoptionOutcome,
  AdoptionResult,
} from "Common/Server/Utils/EncryptionSecretRotation/EncryptionSecretAdoption";
import { ExpressRequest } from "Common/Server/Utils/Express";
import InstallationHealthActionAudit, {
  AuditedInstallationHealthActionKind,
} from "Common/Server/Utils/InstallationHealthActionAudit";
import {
  INSTALLATION_HEALTH_ACTION_AUDIT_WORDS,
  InstanceHealthLogValue,
  getInstanceHealthLogTerm,
} from "Common/Types/InstallationHealth/InstanceHealthLogWords";
import logger from "Common/Server/Utils/Logger";
import ServerChannelSetup from "Common/Server/Utils/ServerSending/ServerChannelSetup";
import ServerSendingStatus from "Common/Server/Utils/ServerSending/ServerSendingStatus";
import GlobalConfig from "Common/Models/DatabaseModels/GlobalConfig";
import User from "Common/Models/DatabaseModels/User";
import BadDataException from "Common/Types/Exception/BadDataException";
import NotAuthenticatedException from "Common/Types/Exception/NotAuthenticatedException";
import { quoteClickhouseString } from "Common/Types/InstallationHealth/ClickhouseMutations";
import { ENCRYPTION_SECRET_ADOPTION_HEALTH_READ_SECONDS } from "Common/Types/InstallationHealth/EncryptionSecretAdoption";
import { InstallationHealthAnswer } from "Common/Types/InstallationHealth/InstallationHealth";
import {
  INSTALLATION_HEALTH_ACTION_DONE_WORDS,
  INSTALLATION_HEALTH_ACTION_FIELDS,
  INSTALLATION_HEALTH_ACTION_WORDS,
  InstallationHealthActionAnswer,
  InstallationHealthActionKind,
  isEnterpriseInstallationHealthAction,
  isInstallationHealthActionKind,
} from "Common/Types/InstallationHealth/InstallationHealthActions";
import InstallationHealthFindingActions, {
  InstallationHealthActionContext,
  InstallationHealthActionNeeds,
} from "Common/Types/InstallationHealth/InstallationHealthFindingActions";
import { QueueFailedJobsAction } from "Common/Types/InstallationHealth/QueueFailedJobsHealth";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import {
  ServerTestSendAnswer,
  ServerTestSendResult,
} from "Common/Types/ServerSetup/ServerTestSend";

/*
 * THE FIXES ONEUPTIME HEALTH RUNS ITSELF, WHEN A MASTER ADMIN PRESSES THEM
 * (#12802, Common/Types/InstallationHealth/InstallationHealthActions).
 *
 *   POST /api/admin/health/actions/<kind>
 *
 * A master admin's own session only (the route's middleware), never the
 * master API key, and only once that session has confirmed it's its
 * person's: their password and second step again, when they have not
 * confirmed in the last minutes (MasterAdminAuthorization.
 * assertSessionConfirmed). The Admin Dashboard asks and sends the request
 * again. What a request would act on is read first, so one that names
 * nothing is refused before anyone is asked for a password.
 *
 * Each run is recorded in OneUptime Health > Instance Logs and the server's
 * log (InstallationHealthActionAudit; QueueFailedJobsAudit for a retry). The
 * kill and end actions are the Enterprise Edition's: anywhere else they are
 * refused with what the edition and license say, before anything is read.
 *
 * Which finding offers which action is decided as the Admin Dashboard reads
 * the findings (withInstallationHealthActions), by this server - the one
 * that runs it. The server never runs an action by itself.
 */

// Longest the read of what an action needs holds the answer up.
export const INSTALLATION_HEALTH_ACTION_READ_MS: number = 3000;

// What the server reads to offer the actions, so the tests can answer them.
export interface InstallationHealthActionReaders {
  isClickhousePruningOn: () => Promise<boolean>;
  isEmailSetUp: () => Promise<boolean>;
  countFailedJobs: (queue: QueueName) => Promise<number>;
  appliesMigrations: () => boolean;
  // Whether ENCRYPTION_SECRET_PREVIOUS is set: a rotation is under way (#13026).
  isEncryptionSecretRotating: () => boolean;
}

export const INSTALLATION_HEALTH_ACTION_READERS: InstallationHealthActionReaders =
  {
    isClickhousePruningOn: async (): Promise<boolean> => {
      const config: GlobalConfig | null = await GlobalConfigService.findOneById(
        {
          id: ObjectID.getZeroObjectID(),
          select: { clickhouseDataPruningEnabled: true },
          props: { isRoot: true },
        },
      );

      return Boolean(config?.clickhouseDataPruningEnabled);
    },
    // Settings a test can go out through, as a test send reads them.
    isEmailSetUp: async (): Promise<boolean> => {
      return (
        ServerChannelSetup.readEmailSetUpProblem(
          await ServerSendingStatus.readConfig(),
        ) === null
      );
    },
    countFailedJobs: async (queue: QueueName): Promise<number> => {
      return (await Queue.getQueueStats(queue)).failed || 0;
    },
    appliesMigrations: (): boolean => {
      return RunDatabaseMigrationsOnBoot;
    },
    isEncryptionSecretRotating: (): boolean => {
      return Encryption.getPreviousSecret() !== null;
    },
  };

// A read within its time, or null when it failed or took longer.
const readWithin: <T>(read: () => Promise<T>) => Promise<T | null> = async <T>(
  read: () => Promise<T>,
): Promise<T | null> => {
  let timer: ReturnType<typeof setTimeout> | undefined = undefined;

  try {
    return await Promise.race([
      read(),
      new Promise<null>((resolve: (value: null) => void): void => {
        timer = setTimeout((): void => {
          resolve(null);
        }, INSTALLATION_HEALTH_ACTION_READ_MS);
      }),
    ]);
  } catch (err) {
    logger.debug("OneUptime Health could not read what a fix needs.");
    logger.debug(err);
    return null;
  } finally {
    if (timer) {
      clearTimeout(timer);
    }
  }
};

/*
 * The answer, each finding with the fix this server runs for it, if any.
 * Reads only what the findings listed need - most answers need nothing -
 * and never fails the answer: what could not be read offers nothing.
 */
export async function withInstallationHealthActions(
  answer: InstallationHealthAnswer,
  readers: InstallationHealthActionReaders = INSTALLATION_HEALTH_ACTION_READERS,
): Promise<InstallationHealthAnswer> {
  try {
    const needs: InstallationHealthActionNeeds =
      InstallationHealthFindingActions.getNeeds(answer.findings);

    const [isClickhousePruningOn, isEmailSetUp, failedJobs] = await Promise.all(
      [
        needs.clickhousePruning
          ? readWithin<boolean>(readers.isClickhousePruningOn)
          : Promise.resolve(null),
        needs.email
          ? readWithin<boolean>(readers.isEmailSetUp)
          : Promise.resolve(null),
        Promise.all(
          needs.queues.map(async (queue: string): Promise<[string, number]> => {
            let queueName: QueueName;

            try {
              queueName = getSupportQueue(queue);
            } catch {
              return [queue, 0];
            }

            return [
              queue,
              (await readWithin<number>((): Promise<number> => {
                return readers.countFailedJobs(queueName);
              })) || 0,
            ];
          }),
        ),
      ],
    );

    const context: InstallationHealthActionContext = {
      isClickhousePruningOn: isClickhousePruningOn,
      isEmailSetUp: isEmailSetUp,
      failedJobsKept: Object.fromEntries(failedJobs),
      appliesMigrations: readers.appliesMigrations(),
      isEncryptionSecretRotating: readers.isEncryptionSecretRotating(),
    };

    return InstallationHealthFindingActions.withActions(answer, context);
  } catch (err) {
    logger.error("OneUptime Health could not tell which fixes it can run.");
    logger.error(err);
    return answer;
  }
}

// What a request asks to run, read and checked before anything is asked.
export type InstallationHealthActionRequest =
  | {
      kind: InstallationHealthActionKind.EnableClickhousePruning;
      triggerPercent: number;
      targetPercent: number;
    }
  | { kind: InstallationHealthActionKind.SendTestEmail }
  | { kind: InstallationHealthActionKind.RetryFailedJobs; queue: QueueName }
  | { kind: InstallationHealthActionKind.RerunPendingMigrations }
  | { kind: InstallationHealthActionKind.AdoptEncryptionSecret }
  | {
      kind: InstallationHealthActionKind.KillClickhouseMutation;
      database: string;
      table: string;
      mutation: string;
    }
  | {
      kind: InstallationHealthActionKind.TerminatePostgresBackend;
      pid: number;
    };

// The longest name of a database, a table or a mutation a request may name.
const NAME_MAX_LENGTH: number = 200;

const readPercent: (value: unknown, what: string) => number = (
  value: unknown,
  what: string,
): number => {
  const percent: number =
    typeof value === "number"
      ? value
      : typeof value === "string" && value.trim()
        ? Number(value.trim())
        : NaN;

  if (!Number.isInteger(percent) || percent < 1 || percent > 100) {
    throw new BadDataException(
      `The ${what} must be a whole number of percent from 1 to 100.`,
    );
  }

  return percent;
};

const readName: (value: unknown, what: string) => string = (
  value: unknown,
  what: string,
): string => {
  if (
    typeof value !== "string" ||
    !value.trim() ||
    value.length > NAME_MAX_LENGTH
  ) {
    throw new BadDataException(
      `Name the ${what}, as the ClickHouse page lists it, in text of at most ${NAME_MAX_LENGTH} characters.`,
    );
  }

  return value;
};

// The kind a path names, or a BadDataException that lists them.
export function readInstallationHealthActionKind(
  value: unknown,
): InstallationHealthActionKind {
  if (!isInstallationHealthActionKind(value)) {
    throw new BadDataException(
      `OneUptime Health runs no fix named ${String(value)}. Name one of: ${Object.values(
        InstallationHealthActionKind,
      ).join(", ")}.`,
    );
  }

  return value;
}

export function readInstallationHealthActionRequest(
  kind: InstallationHealthActionKind,
  body: JSONObject,
): InstallationHealthActionRequest {
  const fields: typeof INSTALLATION_HEALTH_ACTION_FIELDS =
    INSTALLATION_HEALTH_ACTION_FIELDS;

  switch (kind) {
    case InstallationHealthActionKind.EnableClickhousePruning: {
      const triggerPercent: number = readPercent(
        body[fields.triggerPercent],
        "pruning trigger",
      );
      const targetPercent: number = readPercent(
        body[fields.targetPercent],
        "pruning target",
      );

      if (targetPercent >= triggerPercent) {
        throw new BadDataException(
          "The pruning target must be lower than the pruning trigger.",
        );
      }

      return { kind, triggerPercent, targetPercent };
    }
    case InstallationHealthActionKind.RetryFailedJobs:
      return { kind, queue: getSupportQueue(body[fields.queue]) };
    case InstallationHealthActionKind.KillClickhouseMutation:
      return {
        kind,
        database: readName(body[fields.database], "database"),
        table: readName(body[fields.table], "table"),
        mutation: readName(body[fields.mutation], "mutation"),
      };
    case InstallationHealthActionKind.TerminatePostgresBackend: {
      const value: unknown = body[fields.pid];
      const pid: number =
        typeof value === "number"
          ? value
          : typeof value === "string" && value.trim()
            ? Number(value.trim())
            : NaN;

      if (!Number.isInteger(pid) || pid <= 0 || pid > 2147483647) {
        throw new BadDataException(
          "Name the PostgreSQL process to end by its process ID, as the PostgreSQL page lists it.",
        );
      }

      return { kind, pid };
    }
    case InstallationHealthActionKind.SendTestEmail:
      return { kind };
    case InstallationHealthActionKind.RerunPendingMigrations:
      return { kind };
    case InstallationHealthActionKind.AdoptEncryptionSecret:
      return { kind };
  }
}

/*
 * Refuses what this server cannot run, before anyone is asked for a
 * password: the migrations, where a migrate Job applies them; and adopting
 * ENCRYPTION_SECRET while a rotation is under way, which marks the
 * database as the new key's itself (#13026).
 */
export function assertInstallationHealthActionRunsHere(
  kind: InstallationHealthActionKind,
): void {
  if (
    kind === InstallationHealthActionKind.AdoptEncryptionSecret &&
    INSTALLATION_HEALTH_ACTION_READERS.isEncryptionSecretRotating()
  ) {
    throw new BadDataException(ADOPTION_REFUSED_WHILE_ROTATING);
  }

  if (
    kind === InstallationHealthActionKind.RerunPendingMigrations &&
    !INSTALLATION_HEALTH_ACTION_READERS.appliesMigrations()
  ) {
    throw new BadDataException(
      "This server does not apply the migrations: RUN_DATABASE_MIGRATIONS_ON_BOOT is false, so a migrate Job applies them. Run the Job again, as OneUptime Health's fix says.",
    );
  }
}

// The migrations a press started on this server, while they run.
let migrationRun: Promise<void> | null = null;

// Whether migrations a press started still run here: for the tests.
export function isMigrationRunGoing(): boolean {
  return migrationRun !== null;
}

/*
 * Records a run in Instance Logs and the server's log. A record Postgres
 * cannot take is logged, and the run stands: it was done.
 */
const record: (data: {
  kind: AuditedInstallationHealthActionKind;
  isSucceeded: boolean;
  words: string;
  values: Record<string, InstanceHealthLogValue>;
  userId: string | null;
}) => Promise<void> = async (data: {
  kind: AuditedInstallationHealthActionKind;
  isSucceeded: boolean;
  words: string;
  values: Record<string, InstanceHealthLogValue>;
  userId: string | null;
}): Promise<void> => {
  try {
    await InstallationHealthActionAudit.record(data);
  } catch (err) {
    logger.error(
      `Could not record in OneUptime Health > Instance Logs that a master admin ran ${data.kind}: the server's log above says so.`,
    );
    logger.error(err);
  }
};

const turnOnClickhousePruning: (data: {
  triggerPercent: number;
  targetPercent: number;
  userId: string | null;
}) => Promise<InstallationHealthActionAnswer> = async (data: {
  triggerPercent: number;
  targetPercent: number;
  userId: string | null;
}): Promise<InstallationHealthActionAnswer> => {
  /*
   * Saved as the master admin who pressed it, so OneUptime Health's record
   * of what changed on the server names them (#12800).
   */
  await GlobalConfigService.updateOneById({
    id: ObjectID.getZeroObjectID(),
    data: {
      clickhouseDataPruningEnabled: true,
      clickhouseDataPruningThresholdPercent: data.triggerPercent,
      clickhouseDataPruningTargetPercent: data.targetPercent,
    },
    props: {
      isRoot: true,
      ...(data.userId ? { userId: new ObjectID(data.userId) } : {}),
    },
  });

  // Read back: never said to be on when the save did not take.
  const config: GlobalConfig | null = await GlobalConfigService.findOneById({
    id: ObjectID.getZeroObjectID(),
    select: { clickhouseDataPruningEnabled: true },
    props: { isRoot: true },
  });

  if (!config?.clickhouseDataPruningEnabled) {
    throw new BadDataException(
      "Automatic pruning could not be turned on: the server's settings were not saved. Turn it on under ClickHouse capacity policy on the ClickHouse page of OneUptime Health.",
    );
  }

  const values: Record<string, string> = {
    trigger: String(data.triggerPercent),
    target: String(data.targetPercent),
  };

  await record({
    kind: InstallationHealthActionKind.EnableClickhousePruning,
    isSucceeded: true,
    words: INSTALLATION_HEALTH_ACTION_AUDIT_WORDS.pruningOn,
    values: values,
    userId: data.userId,
  });

  return {
    kind: InstallationHealthActionKind.EnableClickhousePruning,
    isDone: true,
    words: INSTALLATION_HEALTH_ACTION_DONE_WORDS.pruningOn,
    values: values,
  };
};

const sendTestEmail: (data: {
  userId: string | null;
}) => Promise<InstallationHealthActionAnswer> = async (data: {
  userId: string | null;
}): Promise<InstallationHealthActionAnswer> => {
  if (!data.userId) {
    throw new NotAuthenticatedException(
      "Sign in again to send a test email to your own address.",
    );
  }

  // To the master admin who pressed it: never an address a request names.
  const user: User | null = await UserService.findOneById({
    id: new ObjectID(data.userId),
    select: { email: true },
    props: { isRoot: true },
  });

  if (!user?.email) {
    throw new BadDataException(
      "Your account has no email address to send the test to. Send one to any address from Settings > Emails.",
    );
  }

  /*
   * The Notification feature set's: every role loads this API, so it is
   * loaded when a test is sent (Tests/Ops/AppRoleModuleGraph.test.js).
   */
  const { default: ServerTestSendService } = await import(
    "../FeatureSet/Notification/Services/ServerTestSendService"
  );

  const testSend: ServerTestSendAnswer = await ServerTestSendService.sendEmail(
    user.email,
  );
  const isDone: boolean = testSend.result === ServerTestSendResult.Accepted;
  const values: Record<string, string> = {
    [INSTALLATION_HEALTH_ACTION_FIELDS.email]: testSend.to,
  };

  await record({
    kind: InstallationHealthActionKind.SendTestEmail,
    isSucceeded: isDone,
    words: isDone
      ? INSTALLATION_HEALTH_ACTION_AUDIT_WORDS.testEmailAccepted
      : testSend.result === ServerTestSendResult.NotSetUp
        ? INSTALLATION_HEALTH_ACTION_AUDIT_WORDS.testEmailNotSetUp
        : INSTALLATION_HEALTH_ACTION_AUDIT_WORDS.testEmailRefused,
    values: {
      ...values,
      sentThrough:
        testSend.sentThrough ||
        getInstanceHealthLogTerm(
          INSTALLATION_HEALTH_ACTION_AUDIT_WORDS.theMailServer,
          true,
        ),
      reason:
        testSend.message ||
        getInstanceHealthLogTerm(
          INSTALLATION_HEALTH_ACTION_AUDIT_WORDS.noReason,
        ),
    },
    userId: data.userId,
  });

  return {
    kind: InstallationHealthActionKind.SendTestEmail,
    isDone: isDone,
    words: isDone
      ? null
      : INSTALLATION_HEALTH_ACTION_DONE_WORDS.testEmailNotSent,
    values: values,
    testSend: testSend,
  };
};

const retryFailedJobs: (data: {
  queue: QueueName;
  userId: string | null;
}) => Promise<InstallationHealthActionAnswer> = async (data: {
  queue: QueueName;
  userId: string | null;
}): Promise<InstallationHealthActionAnswer> => {
  // As Background Queues retries them, and recorded as it records them.
  const failedJobs: Awaited<ReturnType<typeof runFailedJobsAction>> =
    await runFailedJobsAction({
      action: QueueFailedJobsAction.Retry,
      queueName: data.queue,
      jobName: null,
      userId: data.userId,
    });

  return {
    kind: InstallationHealthActionKind.RetryFailedJobs,
    isDone: true,
    words: null,
    values: { [INSTALLATION_HEALTH_ACTION_FIELDS.queue]: data.queue },
    failedJobs: failedJobs,
  };
};

/*
 * The pending migrations, run now as a start of this server runs them
 * (the Workers' RunDatabaseMigrations): under the lock every server takes
 * for them, one at a time, each asked about again under it - another
 * server's run, or this one's start, is never raced. Only where this server
 * applies the migrations when it starts. Its schema migrations are all
 * applied: it does not start until they are (PostgresDatabase.connect), so
 * what a finding counts as pending here are data migrations.
 *
 * Started, and answered at once: on a large database they can take hours.
 * The Migrations page shows how they go, and a failure is recorded where it
 * shows, as at a start.
 */
const rerunPendingMigrations: (data: {
  userId: string | null;
}) => Promise<InstallationHealthActionAnswer> = async (data: {
  userId: string | null;
}): Promise<InstallationHealthActionAnswer> => {
  if (migrationRun) {
    return {
      kind: InstallationHealthActionKind.RerunPendingMigrations,
      isDone: true,
      words: INSTALLATION_HEALTH_ACTION_DONE_WORDS.migrationsAlreadyRunning,
      values: {},
    };
  }

  // The Workers' runner: every role loads this API, so it is loaded when pressed.
  const { default: runDatabaseMigrations } = await import(
    "../FeatureSet/Workers/Utils/DataMigration"
  );

  migrationRun = runDatabaseMigrations()
    .catch((err: unknown): void => {
      logger.error(
        "The pending migrations a master admin ran from OneUptime Health stopped: the Migrations page says which, and why.",
      );
      logger.error(err);
    })
    .finally((): void => {
      migrationRun = null;
    });

  await record({
    kind: InstallationHealthActionKind.RerunPendingMigrations,
    isSucceeded: true,
    words: INSTALLATION_HEALTH_ACTION_AUDIT_WORDS.migrationsStarted,
    values: {},
    userId: data.userId,
  });

  return {
    kind: InstallationHealthActionKind.RerunPendingMigrations,
    isDone: true,
    words: INSTALLATION_HEALTH_ACTION_DONE_WORDS.migrationsRunning,
    values: {},
  };
};

/*
 * Kills a failed mutation (Enterprise): the one the request names, by its
 * database, table and ID, as the statement the ClickHouse page shows does,
 * and only while ClickHouse still lists it as failed and unfinished.
 */
const killClickhouseMutation: (data: {
  database: string;
  table: string;
  mutation: string;
  userId: string | null;
}) => Promise<InstallationHealthActionAnswer> = async (data: {
  database: string;
  table: string;
  mutation: string;
  userId: string | null;
}): Promise<InstallationHealthActionAnswer> => {
  const client: ReturnType<typeof ClickhouseAppInstance.getDataSource> =
    ClickhouseAppInstance.getDataSource();

  if (!client) {
    throw new BadDataException(
      "ClickHouse is not connected, so no mutation could be killed.",
    );
  }

  const where: string = `database = ${quoteClickhouseString(data.database)} AND table = ${quoteClickhouseString(data.table)} AND mutation_id = ${quoteClickhouseString(data.mutation)}`;

  const failing: ClickhouseJsonResult = (await (
    await client.query({
      query:
        `SELECT count() AS failing FROM system.mutations WHERE ${where} AND is_done = 0 AND latest_fail_reason != ''` +
        CH_DIAG_QUERY_SETTINGS,
      format: "JSON",
    })
  ).json()) as ClickhouseJsonResult;

  const values: Record<string, string> = {
    [INSTALLATION_HEALTH_ACTION_FIELDS.mutation]: data.mutation,
    [INSTALLATION_HEALTH_ACTION_FIELDS.database]: data.database,
    [INSTALLATION_HEALTH_ACTION_FIELDS.table]: data.table,
  };

  if (!(Number(failing.data?.[0]?.["failing"]) > 0)) {
    return {
      kind: InstallationHealthActionKind.KillClickhouseMutation,
      isDone: false,
      words: INSTALLATION_HEALTH_ACTION_DONE_WORDS.mutationNotFailing,
      values: values,
    };
  }

  await client.command({ query: `KILL MUTATION WHERE ${where}` });

  await record({
    kind: InstallationHealthActionKind.KillClickhouseMutation,
    isSucceeded: true,
    words: INSTALLATION_HEALTH_ACTION_AUDIT_WORDS.mutationKilled,
    values: values,
    userId: data.userId,
  });

  return {
    kind: InstallationHealthActionKind.KillClickhouseMutation,
    isDone: true,
    words: INSTALLATION_HEALTH_ACTION_DONE_WORDS.mutationKilled,
    values: values,
  };
};

/*
 * Ends a PostgreSQL process (Enterprise): only one that holds a lock
 * another query waits on now, and never this server's own connection.
 * pg_terminate_backend closes its connection, and its transaction is
 * rolled back.
 */
const terminatePostgresBackend: (data: {
  pid: number;
  userId: string | null;
}) => Promise<InstallationHealthActionAnswer> = async (data: {
  pid: number;
  userId: string | null;
}): Promise<InstallationHealthActionAnswer> => {
  const dataSource: ReturnType<typeof PostgresAppInstance.getDataSource> =
    PostgresAppInstance.getDataSource();

  if (!dataSource) {
    throw new BadDataException(
      "PostgreSQL is not connected, so no process could be ended.",
    );
  }

  const values: Record<string, string> = {
    [INSTALLATION_HEALTH_ACTION_FIELDS.pid]: String(data.pid),
  };
  const notBlocking: InstallationHealthActionAnswer = {
    kind: InstallationHealthActionKind.TerminatePostgresBackend,
    isDone: false,
    words: INSTALLATION_HEALTH_ACTION_DONE_WORDS.processNotBlocking,
    values: values,
  };

  const blocking: Array<{ blocking: boolean }> = await dataSource.query(
    `SELECT EXISTS (
      SELECT 1 FROM pg_stat_activity w
      WHERE w.pid <> pg_backend_pid() AND $1::int = ANY(pg_blocking_pids(w.pid))
    ) AND $1::int <> pg_backend_pid() AS blocking`,
    [data.pid],
  );

  if (blocking[0]?.blocking !== true) {
    return notBlocking;
  }

  const ended: Array<{ ended: boolean }> = await dataSource.query(
    "SELECT pg_terminate_backend($1::int) AS ended",
    [data.pid],
  );

  // False: it ended on its own in the meantime.
  if (ended[0]?.ended !== true) {
    return notBlocking;
  }

  await record({
    kind: InstallationHealthActionKind.TerminatePostgresBackend,
    isSucceeded: true,
    words: INSTALLATION_HEALTH_ACTION_AUDIT_WORDS.processEnded,
    values: values,
    userId: data.userId,
  });

  return {
    kind: InstallationHealthActionKind.TerminatePostgresBackend,
    isDone: true,
    words: INSTALLATION_HEALTH_ACTION_DONE_WORDS.processEnded,
    values: values,
  };
};

/*
 * Makes the ENCRYPTION_SECRET this server runs with the database's key
 * (#13026, EncryptionSecretAdoption): the database's key check written with
 * it, and what still does not decrypt with it read - for
 * ENCRYPTION_SECRET_ADOPTION_HEALTH_READ_SECONDS at most, so the page gets
 * its answer - and listed in the answer. Recorded once it wrote the check;
 * a key that already was the database's changes nothing.
 */
// Recorded as written when it fails: no setting name with a word after it.
export const ADOPTION_REFUSED_UNCONNECTED: string =
  "PostgreSQL is not connected: the database's key was not changed.";

const adoptEncryptionSecret: (data: {
  userId: string | null;
}) => Promise<InstallationHealthActionAnswer> = async (data: {
  userId: string | null;
}): Promise<InstallationHealthActionAnswer> => {
  const dataSource: ReturnType<typeof PostgresAppInstance.getDataSource> =
    PostgresAppInstance.getDataSource();

  if (!dataSource) {
    throw new BadDataException(ADOPTION_REFUSED_UNCONNECTED);
  }

  const result: AdoptionResult = await EncryptionSecretAdoption.runOn(
    dataSource,
    {
      apply: true,
      readForMs: ENCRYPTION_SECRET_ADOPTION_HEALTH_READ_SECONDS * 1000,
    },
  );

  if (result.outcome === AdoptionOutcome.Refused) {
    throw new BadDataException(
      result.refusal || ADOPTION_REFUSED_WHILE_ROTATING,
    );
  }

  if (result.isWritten) {
    await record({
      kind: InstallationHealthActionKind.AdoptEncryptionSecret,
      isSucceeded: true,
      words: INSTALLATION_HEALTH_ACTION_AUDIT_WORDS.encryptionSecretAdopted,
      values: {
        undecryptable: result.undecryptable.reduce(
          (count: number, column: { count: number }): number => {
            return count + column.count;
          },
          0,
        ),
      },
      userId: data.userId,
    });
  }

  return {
    kind: InstallationHealthActionKind.AdoptEncryptionSecret,
    isDone: result.isWritten,
    words: result.isWritten
      ? INSTALLATION_HEALTH_ACTION_DONE_WORDS.encryptionSecretAdopted
      : INSTALLATION_HEALTH_ACTION_DONE_WORDS.encryptionSecretAlreadyTheKey,
    values: { seconds: String(ENCRYPTION_SECRET_ADOPTION_HEALTH_READ_SECONDS) },
    adoption: {
      isWritten: result.isWritten,
      undecryptable: result.undecryptable,
      isComplete: result.isComplete,
    },
  };
};

// Runs what the request asks, as the master admin `userId`.
export async function runInstallationHealthAction(
  request: InstallationHealthActionRequest,
  userId: string | null,
): Promise<InstallationHealthActionAnswer> {
  switch (request.kind) {
    case InstallationHealthActionKind.EnableClickhousePruning:
      return turnOnClickhousePruning({
        triggerPercent: request.triggerPercent,
        targetPercent: request.targetPercent,
        userId: userId,
      });
    case InstallationHealthActionKind.SendTestEmail:
      return sendTestEmail({ userId: userId });
    case InstallationHealthActionKind.RetryFailedJobs:
      return retryFailedJobs({ queue: request.queue, userId: userId });
    case InstallationHealthActionKind.RerunPendingMigrations:
      return rerunPendingMigrations({ userId: userId });
    case InstallationHealthActionKind.AdoptEncryptionSecret:
      return adoptEncryptionSecret({ userId: userId });
    case InstallationHealthActionKind.KillClickhouseMutation:
      return killClickhouseMutation({
        database: request.database,
        table: request.table,
        mutation: request.mutation,
        userId: userId,
      });
    case InstallationHealthActionKind.TerminatePostgresBackend:
      return terminatePostgresBackend({ pid: request.pid, userId: userId });
  }
}

// What a POST answers: the request read, the session confirmed, the action run.
export async function answerInstallationHealthAction(
  req: ExpressRequest,
): Promise<InstallationHealthActionAnswer> {
  const kind: InstallationHealthActionKind = readInstallationHealthActionKind(
    req.params["kind"],
  );

  // The Community Edition and license answers, with their own messages.
  if (isEnterpriseInstallationHealthAction(kind)) {
    await EnterpriseEdition.assertFeatureAvailable(
      EnterpriseFeature.InstanceHealth,
    );
  }

  const request: InstallationHealthActionRequest =
    readInstallationHealthActionRequest(
      kind,
      (req.body && typeof req.body === "object" ? req.body : {}) as JSONObject,
    );

  assertInstallationHealthActionRunsHere(kind);

  // Their password again, unless their session confirmed it's them lately.
  await MasterAdminAuthorization.assertSessionConfirmed(req);

  const userId: ObjectID | undefined = readMasterAdminUserId(req);
  const by: string | null = userId ? userId.toString() : null;

  try {
    return await runInstallationHealthAction(request, by);
  } catch (err) {
    // What failed is recorded too: a retry's failure by its own trail.
    if (kind !== InstallationHealthActionKind.RetryFailedJobs) {
      await record({
        kind: kind,
        isSucceeded: false,
        words: INSTALLATION_HEALTH_ACTION_AUDIT_WORDS.failed,
        values: {
          // The fix by its button's name, in the reader's language (#12803).
          action: getInstanceHealthLogTerm(
            INSTALLATION_HEALTH_ACTION_WORDS[kind].label,
          ),
          reason: scrubSecretsFromMessage(
            err instanceof Error ? err.message : String(err),
          ),
        },
        userId: by,
      });
    }

    throw err;
  }
}
