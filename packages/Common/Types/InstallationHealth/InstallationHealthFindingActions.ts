import {
  InstallationHealthAnswer,
  InstallationHealthFinding,
  InstallationHealthFindingId,
} from "./InstallationHealth";
import {
  getInstallationHealthAction,
  INSTALLATION_HEALTH_ACTION_FIELDS,
  InstallationHealthAction,
  InstallationHealthActionKind,
} from "./InstallationHealthActions";
import { ServerSetupCheckId } from "../ServerSetup/ServerSetupChecklist";

/*
 * WHICH FINDING OFFERS WHICH FIX OF ONEUPTIME'S OWN (#12802).
 *
 * A finding offers its action only where it would do what it says, as the
 * server that serves the Admin Dashboard reads it when it answers - it is
 * the server that runs it:
 *
 *   - ClickHouse's disk filling, or forecast to fill: automatic pruning,
 *     while it is off;
 *   - the server's email set up, and failing or never tried: a test email.
 *     With nothing set up a test cannot go out: the checklist's page is the
 *     fix then;
 *   - a queue's jobs failing, while the queue keeps failed jobs: retry them;
 *   - migrations pending, or failed, on a server that applies them when it
 *     starts: run them again. Where a migrate Job applies them, running the
 *     Job is the fix, and the finding says so;
 *   - ENCRYPTION_SECRET not the database's key: adopt it, for when the key
 *     the data was written with is lost for good (#13026) - never while
 *     ENCRYPTION_SECRET_PREVIOUS is set, as a rotation then marks the
 *     database as the new key's itself.
 *
 * What could not be read offers nothing: never a button that cannot work.
 * The Enterprise Edition's kill and end actions are offered on the rows of
 * the ClickHouse and PostgreSQL pages, one a mutation or a process, never on
 * a finding that counts them.
 */

// What the server read to offer the actions; null for what it could not read.
export interface InstallationHealthActionContext {
  isClickhousePruningOn: boolean | null;
  // Whether the server's email has settings a test can go out through.
  isEmailSetUp: boolean | null;
  // The failed jobs each queue asked about keeps; a queue left out was not read.
  failedJobsKept: Record<string, number>;
  // Whether this server applies the migrations when it starts (RUN_DATABASE_MIGRATIONS_ON_BOOT).
  appliesMigrations: boolean;
  /*
   * Whether ENCRYPTION_SECRET_PREVIOUS is set: a rotation is under way
   * (#12875). Left out, as by a reader from before it: not offered.
   */
  isEncryptionSecretRotating?: boolean | null | undefined;
}

// What the server has to read to offer the actions of these findings.
export interface InstallationHealthActionNeeds {
  clickhousePruning: boolean;
  email: boolean;
  queues: Array<string>;
}

// The server setup checklist's email step, as a finding.
export const SETUP_EMAIL_FINDING_ID: string = `setup-${ServerSetupCheckId.Email}`;

const CLICKHOUSE_DISK_FINDINGS: ReadonlyArray<string> = [
  InstallationHealthFindingId.ClickhouseDisk,
  InstallationHealthFindingId.ClickhouseDiskForecast,
];

const MIGRATION_FINDINGS: ReadonlyArray<string> = [
  InstallationHealthFindingId.MigrationsPending,
  InstallationHealthFindingId.MigrationFailed,
];

// The queue a failing jobs finding names.
const failingQueueOf: (finding: InstallationHealthFinding) => string | null = (
  finding: InstallationHealthFinding,
): string | null => {
  if (finding.id !== InstallationHealthFindingId.BackgroundJobsFailing) {
    return null;
  }

  return finding.values["queue"] || null;
};

export default class InstallationHealthFindingActions {
  public static getNeeds(
    findings: ReadonlyArray<InstallationHealthFinding>,
  ): InstallationHealthActionNeeds {
    const queues: Set<string> = new Set<string>();

    for (const finding of findings) {
      const queue: string | null = failingQueueOf(finding);

      if (queue) {
        queues.add(queue);
      }
    }

    return {
      clickhousePruning: findings.some(
        (finding: InstallationHealthFinding): boolean => {
          return CLICKHOUSE_DISK_FINDINGS.includes(finding.id);
        },
      ),
      email: findings.some((finding: InstallationHealthFinding): boolean => {
        return finding.id === SETUP_EMAIL_FINDING_ID;
      }),
      queues: Array.from(queues),
    };
  }

  // Whether anything has to be read: most answers offer nothing.
  public static needsAnything(needs: InstallationHealthActionNeeds): boolean {
    return needs.clickhousePruning || needs.email || needs.queues.length > 0;
  }

  // The action a finding offers, or null.
  public static getAction(
    finding: InstallationHealthFinding,
    context: InstallationHealthActionContext,
  ): InstallationHealthAction | null {
    if (CLICKHOUSE_DISK_FINDINGS.includes(finding.id)) {
      return context.isClickhousePruningOn === false
        ? getInstallationHealthAction(
            InstallationHealthActionKind.EnableClickhousePruning,
          )
        : null;
    }

    if (finding.id === SETUP_EMAIL_FINDING_ID) {
      return context.isEmailSetUp === true
        ? getInstallationHealthAction(
            InstallationHealthActionKind.SendTestEmail,
          )
        : null;
    }

    if (MIGRATION_FINDINGS.includes(finding.id)) {
      return context.appliesMigrations
        ? getInstallationHealthAction(
            InstallationHealthActionKind.RerunPendingMigrations,
          )
        : null;
    }

    if (finding.id === InstallationHealthFindingId.EncryptionSecretMismatch) {
      return context.isEncryptionSecretRotating === false
        ? getInstallationHealthAction(
            InstallationHealthActionKind.AdoptEncryptionSecret,
          )
        : null;
    }

    const queue: string | null = failingQueueOf(finding);

    if (queue && (context.failedJobsKept[queue] || 0) > 0) {
      return getInstallationHealthAction(
        InstallationHealthActionKind.RetryFailedJobs,
        { [INSTALLATION_HEALTH_ACTION_FIELDS.queue]: queue },
      );
    }

    return null;
  }

  // The answer, each finding with the action it offers.
  public static withActions(
    answer: InstallationHealthAnswer,
    context: InstallationHealthActionContext,
  ): InstallationHealthAnswer {
    return {
      ...answer,
      findings: answer.findings.map(
        (finding: InstallationHealthFinding): InstallationHealthFinding => {
          const action: InstallationHealthAction | null =
            InstallationHealthFindingActions.getAction(finding, context);

          if (!action) {
            // One the answer carried, from a server that offered it then, is not offered now.
            if (finding.action) {
              const withoutAction: InstallationHealthFinding = { ...finding };
              delete withoutAction.action;
              return withoutAction;
            }

            return finding;
          }

          return { ...finding, action: action };
        },
      ),
    };
  }
}
