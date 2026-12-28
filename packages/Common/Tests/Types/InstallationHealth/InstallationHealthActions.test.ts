import { describe, expect, test } from "@jest/globals";
import InstallationHealthUtil, {
  InstallationHealthAnswer,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
} from "../../../Types/InstallationHealth/InstallationHealth";
import {
  getInstallationHealthAction,
  getInstallationHealthActionRoute,
  getInstallationHealthActionTypedConfirmation,
  INSTALLATION_HEALTH_ACTION_WORDS,
  InstallationHealthAction,
  InstallationHealthActionKind,
  isEnterpriseInstallationHealthAction,
  parseInstallationHealthAction,
  parseInstallationHealthActionAnswer,
  SUGGESTED_CLICKHOUSE_PRUNING,
} from "../../../Types/InstallationHealth/InstallationHealthActions";
import InstallationHealthFindingActions, {
  InstallationHealthActionContext,
  SETUP_EMAIL_FINDING_ID,
} from "../../../Types/InstallationHealth/InstallationHealthFindingActions";
import {
  ENCRYPTION_SECRET_ADOPTION_CONFIRMATION_WORD,
  ENCRYPTION_SECRET_ADOPTION_MOST_LISTED,
  ENCRYPTION_SECRET_ADOPTION_WORDS,
  parseEncryptionSecretAdoptionAnswer,
} from "../../../Types/InstallationHealth/EncryptionSecretAdoption";
import { QueueFailedJobsAction } from "../../../Types/InstallationHealth/QueueFailedJobsHealth";
import { ServerSendingChannel } from "../../../Types/ServerSending/ServerSendingStatus";
import { ServerTestSendResult } from "../../../Types/ServerSetup/ServerTestSend";

/*
 * The fixes OneUptime Health runs itself, when a master admin presses them
 * (#12802): which finding offers which, as the server reads it, and the
 * action and answer a browser reads.
 */

const findingOf: (
  id: string,
  values?: Record<string, string>,
) => InstallationHealthFinding = (
  id: string,
  values: Record<string, string> = {},
): InstallationHealthFinding => {
  return InstallationHealthUtil.finding({
    id: id,
    level: InstallationHealthLevel.Warn,
    title: "A finding",
    words: "What it found.",
    fix: null,
    values: values,
  });
};

// A server that read nothing a fix needs.
const NOTHING_READ: InstallationHealthActionContext = {
  isClickhousePruningOn: null,
  isEmailSetUp: null,
  failedJobsKept: {},
  appliesMigrations: false,
};

describe("which finding offers which fix", () => {
  test("a ClickHouse disk filling, or forecast to, offers automatic pruning while it is off, and only then", () => {
    for (const id of [
      InstallationHealthFindingId.ClickhouseDisk,
      InstallationHealthFindingId.ClickhouseDiskForecast,
    ]) {
      expect(
        InstallationHealthFindingActions.getAction(findingOf(id), {
          ...NOTHING_READ,
          isClickhousePruningOn: false,
        }),
      ).toEqual({
        kind: InstallationHealthActionKind.EnableClickhousePruning,
        label: "Turn On Automatic Pruning",
        confirm:
          INSTALLATION_HEALTH_ACTION_WORDS[
            InstallationHealthActionKind.EnableClickhousePruning
          ].confirm,
      });

      // On already, or not read: never a button that cannot do what it says.
      for (const isClickhousePruningOn of [true, null]) {
        expect(
          InstallationHealthFindingActions.getAction(findingOf(id), {
            ...NOTHING_READ,
            isClickhousePruningOn: isClickhousePruningOn,
          }),
        ).toBeNull();
      }
    }
  });

  test("the server's email, set up and failing, offers a test email; with nothing set up, the checklist's page is the fix", () => {
    expect(SETUP_EMAIL_FINDING_ID).toBe("setup-email");

    expect(
      InstallationHealthFindingActions.getAction(
        findingOf(SETUP_EMAIL_FINDING_ID),
        { ...NOTHING_READ, isEmailSetUp: true },
      )?.kind,
    ).toBe(InstallationHealthActionKind.SendTestEmail);

    for (const isEmailSetUp of [false, null]) {
      expect(
        InstallationHealthFindingActions.getAction(
          findingOf(SETUP_EMAIL_FINDING_ID),
          { ...NOTHING_READ, isEmailSetUp: isEmailSetUp },
        ),
      ).toBeNull();
    }
  });

  test("a queue's jobs failing offers to retry the failed jobs it keeps, naming the queue, and nothing when it keeps none", () => {
    const failing: InstallationHealthFinding = findingOf(
      InstallationHealthFindingId.BackgroundJobsFailing,
      { queue: "Worker", job: "SendEmail", reason: "ECONNREFUSED" },
    );

    expect(
      InstallationHealthFindingActions.getAction(failing, {
        ...NOTHING_READ,
        failedJobsKept: { Worker: 4 },
      }),
    ).toEqual(
      getInstallationHealthAction(
        InstallationHealthActionKind.RetryFailedJobs,
        { queue: "Worker" },
      ),
    );

    // None kept, or the queue not read.
    for (const failedJobsKept of [{ Worker: 0 }, {}]) {
      expect(
        InstallationHealthFindingActions.getAction(failing, {
          ...NOTHING_READ,
          failedJobsKept: failedJobsKept,
        }),
      ).toBeNull();
    }
  });

  test("migrations pending or failed offer to run them on a server that applies them when it starts, and never where a migrate Job does", () => {
    for (const id of [
      InstallationHealthFindingId.MigrationsPending,
      InstallationHealthFindingId.MigrationFailed,
    ]) {
      expect(
        InstallationHealthFindingActions.getAction(findingOf(id), {
          ...NOTHING_READ,
          appliesMigrations: true,
        })?.kind,
      ).toBe(InstallationHealthActionKind.RerunPendingMigrations);
      expect(
        InstallationHealthFindingActions.getAction(findingOf(id), NOTHING_READ),
      ).toBeNull();
    }
  });

  test("ENCRYPTION_SECRET not the database's key offers to adopt it while no rotation is under way, and never during one, or where the server did not say (#13026)", () => {
    const mismatch: InstallationHealthFinding = findingOf(
      InstallationHealthFindingId.EncryptionSecretMismatch,
    );

    expect(
      InstallationHealthFindingActions.getAction(mismatch, {
        ...NOTHING_READ,
        isEncryptionSecretRotating: false,
      })?.kind,
    ).toBe(InstallationHealthActionKind.AdoptEncryptionSecret);

    // ENCRYPTION_SECRET_PREVIOUS set: the rotation marks the database as the new key's itself.
    expect(
      InstallationHealthFindingActions.getAction(mismatch, {
        ...NOTHING_READ,
        isEncryptionSecretRotating: true,
      }),
    ).toBeNull();
    // A reader from before it, or one that could not tell.
    expect(
      InstallationHealthFindingActions.getAction(mismatch, NOTHING_READ),
    ).toBeNull();
    expect(
      InstallationHealthFindingActions.getAction(mismatch, {
        ...NOTHING_READ,
        isEncryptionSecretRotating: null,
      }),
    ).toBeNull();

    // No other finding offers it: not the one that says the key could not be checked.
    for (const id of Object.values(InstallationHealthFindingId)) {
      if (id === InstallationHealthFindingId.EncryptionSecretMismatch) {
        continue;
      }

      expect(
        InstallationHealthFindingActions.getAction(findingOf(id), {
          ...NOTHING_READ,
          isEncryptionSecretRotating: false,
        })?.kind,
      ).not.toBe(InstallationHealthActionKind.AdoptEncryptionSecret);
    }
  });

  test("no finding offers the Enterprise Edition's kill or end: those are on the rows that show what they end", () => {
    const context: InstallationHealthActionContext = {
      isClickhousePruningOn: false,
      isEmailSetUp: true,
      failedJobsKept: { Worker: 1 },
      appliesMigrations: true,
    };

    for (const id of Object.values(InstallationHealthFindingId)) {
      const action: InstallationHealthAction | null =
        InstallationHealthFindingActions.getAction(
          findingOf(id, { queue: "Worker" }),
          context,
        );

      expect(
        action ? isEnterpriseInstallationHealthAction(action.kind) : false,
      ).toBe(false);
    }
  });

  test("the server reads only what the findings listed need", () => {
    expect(
      InstallationHealthFindingActions.getNeeds([
        findingOf(InstallationHealthFindingId.MigrationsPending),
      ]),
    ).toEqual({ clickhousePruning: false, email: false, queues: [] });
    expect(
      InstallationHealthFindingActions.needsAnything(
        InstallationHealthFindingActions.getNeeds([]),
      ),
    ).toBe(false);

    expect(
      InstallationHealthFindingActions.getNeeds([
        findingOf(InstallationHealthFindingId.ClickhouseDiskForecast),
        findingOf(SETUP_EMAIL_FINDING_ID),
        findingOf(InstallationHealthFindingId.BackgroundJobsFailing, {
          queue: "Telemetry",
        }),
      ]),
    ).toEqual({ clickhousePruning: true, email: true, queues: ["Telemetry"] });
  });

  test("an answer gets each finding's fix, and loses one it is not offered any more, without changing the answer it was given", () => {
    const answer: InstallationHealthAnswer = {
      findings: [
        findingOf(InstallationHealthFindingId.ClickhouseDisk),
        {
          ...findingOf(InstallationHealthFindingId.MigrationsPending),
          action: getInstallationHealthAction(
            InstallationHealthActionKind.RerunPendingMigrations,
          ),
        },
      ],
      checked: [],
      version: {
        current: "10.0.0",
        latest: null,
        isUpdateAvailable: false,
        isUpdateCheckDisabled: false,
      },
      products: [],
      addressProof: null,
      checkedAt: "2026-12-06T10:00:00.000Z",
      installKind: null,
    } as unknown as InstallationHealthAnswer;

    const served: InstallationHealthAnswer =
      InstallationHealthFindingActions.withActions(answer, {
        ...NOTHING_READ,
        isClickhousePruningOn: false,
      });

    expect(served.findings[0]!.action?.kind).toBe(
      InstallationHealthActionKind.EnableClickhousePruning,
    );
    expect(served.findings[1]!.action).toBeUndefined();
    expect("action" in served.findings[1]!).toBe(false);

    expect(answer.findings[0]!.action).toBeUndefined();
    expect(answer.findings[1]!.action?.kind).toBe(
      InstallationHealthActionKind.RerunPendingMigrations,
    );
  });
});

describe("an action, as a browser reads it", () => {
  test("keeps its kind and what it acts on, and always says it in the catalogue's words", () => {
    expect(
      parseInstallationHealthAction({
        kind: "retry-failed-jobs",
        label: "Delete Everything",
        confirm: "Sure?",
        values: {
          queue: "Worker",
          count: 3,
          nested: { a: 1 },
          long: "x".repeat(600),
        },
      }),
    ).toEqual({
      kind: InstallationHealthActionKind.RetryFailedJobs,
      label: "Retry Failed Jobs",
      confirm:
        "Retry the failed jobs the {{queue}} queue keeps? Each runs once more, now. Fix what made them fail first, or they fail again.",
      values: { queue: "Worker", count: "3", long: "x".repeat(500) },
    });
  });

  test("is none for a kind this page does not know, or no action at all", () => {
    for (const value of [
      undefined,
      null,
      "retry-failed-jobs",
      [],
      { kind: "drop-database" },
      { label: "Retry Failed Jobs" },
    ]) {
      expect(parseInstallationHealthAction(value)).toBeUndefined();
    }
  });

  test("survives a finding read from the server's answer", () => {
    const answer: InstallationHealthAnswer | null =
      InstallationHealthUtil.parseAnswer({
        findings: [
          {
            id: InstallationHealthFindingId.ClickhouseDisk,
            level: InstallationHealthLevel.Fix,
            title: "ClickHouse disk is almost full",
            words: "What it found.",
            fix: null,
            values: {},
            action: {
              kind: "enable-clickhouse-pruning",
              label: "Turn On Automatic Pruning",
              confirm: "Something else",
            },
          },
          {
            id: InstallationHealthFindingId.MigrationsPending,
            level: InstallationHealthLevel.Warn,
            title: "Migrations pending",
            words: "What it found.",
            fix: null,
            values: {},
          },
        ],
        version: {},
      });

    const pruning: InstallationHealthFinding | undefined =
      answer?.findings.find((finding: InstallationHealthFinding): boolean => {
        return finding.id === InstallationHealthFindingId.ClickhouseDisk;
      });
    const migrations: InstallationHealthFinding | undefined =
      answer?.findings.find((finding: InstallationHealthFinding): boolean => {
        return finding.id === InstallationHealthFindingId.MigrationsPending;
      });

    expect(pruning?.action).toEqual(
      getInstallationHealthAction(
        InstallationHealthActionKind.EnableClickhousePruning,
      ),
    );
    expect(migrations && "action" in migrations).toBe(false);
  });

  test("the Enterprise Edition's kill and end are typed out first: the mutation's ID, the process's ID", () => {
    expect(
      getInstallationHealthActionTypedConfirmation(
        getInstallationHealthAction(
          InstallationHealthActionKind.KillClickhouseMutation,
          { database: "oneuptime", table: "Log", mutation: "mutation_12.txt" },
        ),
      ),
    ).toBe("mutation_12.txt");
    expect(
      getInstallationHealthActionTypedConfirmation(
        getInstallationHealthAction(
          InstallationHealthActionKind.TerminatePostgresBackend,
          { pid: "4242" },
        ),
      ),
    ).toBe("4242");

    for (const kind of [
      InstallationHealthActionKind.EnableClickhousePruning,
      InstallationHealthActionKind.SendTestEmail,
      InstallationHealthActionKind.RetryFailedJobs,
      InstallationHealthActionKind.RerunPendingMigrations,
    ]) {
      expect(isEnterpriseInstallationHealthAction(kind)).toBe(false);
      expect(
        getInstallationHealthActionTypedConfirmation(
          getInstallationHealthAction(kind),
        ),
      ).toBeNull();
    }

    expect(
      isEnterpriseInstallationHealthAction(
        InstallationHealthActionKind.KillClickhouseMutation,
      ),
    ).toBe(true);
    expect(
      isEnterpriseInstallationHealthAction(
        InstallationHealthActionKind.TerminatePostgresBackend,
      ),
    ).toBe(true);
  });

  test("adopting ENCRYPTION_SECRET is typed out first, in every edition, and says when to do it (#13026)", () => {
    const action: InstallationHealthAction = getInstallationHealthAction(
      InstallationHealthActionKind.AdoptEncryptionSecret,
    );

    expect(getInstallationHealthActionTypedConfirmation(action)).toBe("adopt");
    expect(ENCRYPTION_SECRET_ADOPTION_CONFIRMATION_WORD).toBe("adopt");
    expect(
      isEnterpriseInstallationHealthAction(
        InstallationHealthActionKind.AdoptEncryptionSecret,
      ),
    ).toBe(false);
    expect(action.label).toBe("Adopt ENCRYPTION_SECRET");
    expect(action.confirm).toBe(
      INSTALLATION_HEALTH_ACTION_WORDS[
        InstallationHealthActionKind.AdoptEncryptionSecret
      ].confirm,
    );
    expect(action.confirm).toContain(
      "Do this only when the key the data was written with is lost for good",
    );
    expect(action.confirm).toContain(
      "If you can still find that key, set ENCRYPTION_SECRET back to it instead.",
    );
    expect(
      getInstallationHealthActionRoute(
        InstallationHealthActionKind.AdoptEncryptionSecret,
      ),
    ).toBe("/admin/health/actions/adopt-encryption-secret");
  });

  test("each is posted to its own route, and pruning is suggested at GlobalConfig's own 90% and 80%", () => {
    expect(
      getInstallationHealthActionRoute(
        InstallationHealthActionKind.RerunPendingMigrations,
      ),
    ).toBe("/admin/health/actions/rerun-pending-migrations");
    expect(SUGGESTED_CLICKHOUSE_PRUNING).toEqual({
      triggerPercent: 90,
      targetPercent: 80,
    });
  });
});

describe("what a run answered, as a browser reads it", () => {
  test("reads what it did, with a retry's or a test email's own answer", () => {
    expect(
      parseInstallationHealthActionAnswer({
        kind: "retry-failed-jobs",
        isDone: true,
        words: null,
        values: { queue: "Worker" },
        failedJobs: {
          queue: "Worker",
          job: null,
          action: "retry",
          count: 3,
        },
      }),
    ).toEqual({
      kind: InstallationHealthActionKind.RetryFailedJobs,
      isDone: true,
      words: null,
      values: { queue: "Worker" },
      failedJobs: {
        queue: "Worker",
        job: null,
        action: QueueFailedJobsAction.Retry,
        count: 3,
      },
    });

    expect(
      parseInstallationHealthActionAnswer({
        kind: "send-test-email",
        isDone: false,
        words: "The test email was not sent.",
        values: { email: "admin@example.com" },
        testSend: {
          channel: ServerSendingChannel.Email,
          result: ServerTestSendResult.Refused,
          to: "admin@example.com",
          sentThrough: "smtp.example.com",
          message: "535 Authentication failed",
        },
      })?.testSend?.result,
    ).toBe(ServerTestSendResult.Refused);
  });

  test("reads what adopting ENCRYPTION_SECRET listed, each column with the first of its rows (#13026)", () => {
    const rows: Array<{ id: string; name?: string; projectId?: string }> =
      Array.from(
        { length: ENCRYPTION_SECRET_ADOPTION_MOST_LISTED + 5 },
        (_: unknown, index: number): { id: string } => {
          return { id: `row-${index}` };
        },
      );

    const answer: ReturnType<typeof parseInstallationHealthActionAnswer> =
      parseInstallationHealthActionAnswer({
        kind: "adopt-encryption-secret",
        isDone: true,
        words: ENCRYPTION_SECRET_ADOPTION_WORDS.adopted,
        values: { seconds: "20" },
        adoption: {
          isWritten: true,
          isComplete: false,
          undecryptable: [
            {
              table: "ProjectSMTPConfig",
              column: "password",
              count: 2,
              rows: [
                {
                  id: "a1",
                  name: "Mail relay",
                  projectId: "p1",
                },
                // Not a row: no id.
                { name: "nameless" },
              ],
            },
            {
              table: "MonitorSecret",
              column: "secretValue",
              count: 60,
              rows: rows,
            },
            // Not a column: nothing does not decrypt in it.
            { table: "Probe", column: "key", count: 0, rows: [] },
            "not a column",
          ],
        },
      });

    expect(answer?.kind).toBe(
      InstallationHealthActionKind.AdoptEncryptionSecret,
    );
    expect(answer?.adoption?.isWritten).toBe(true);
    expect(answer?.adoption?.isComplete).toBe(false);
    expect(answer?.adoption?.undecryptable).toHaveLength(2);
    expect(answer?.adoption?.undecryptable[0]).toEqual({
      table: "ProjectSMTPConfig",
      column: "password",
      count: 2,
      rows: [{ id: "a1", name: "Mail relay", projectId: "p1" }],
    });
    expect(answer?.adoption?.undecryptable[1]?.count).toBe(60);
    expect(answer?.adoption?.undecryptable[1]?.rows).toHaveLength(
      ENCRYPTION_SECRET_ADOPTION_MOST_LISTED,
    );

    // An adoption that is not one is left out; the rest of the answer is read.
    const withoutAdoption: ReturnType<
      typeof parseInstallationHealthActionAnswer
    > = parseInstallationHealthActionAnswer({
      kind: "adopt-encryption-secret",
      isDone: false,
      words: ENCRYPTION_SECRET_ADOPTION_WORDS.alreadyTheKey,
      values: {},
      adoption: { isWritten: "yes", undecryptable: [] },
    });

    expect(withoutAdoption?.isDone).toBe(false);
    expect(withoutAdoption && "adoption" in withoutAdoption).toBe(false);
    expect(parseEncryptionSecretAdoptionAnswer(null)).toBeNull();
    expect(
      parseEncryptionSecretAdoptionAnswer({
        isWritten: false,
        isComplete: true,
        undecryptable: "none",
      }),
    ).toBeNull();
  });

  test("is null for what is not an answer of a run", () => {
    for (const value of [
      null,
      { kind: "retry-failed-jobs" },
      { kind: "drop-database", isDone: true },
      { kind: "retry-failed-jobs", isDone: "yes" },
    ]) {
      expect(parseInstallationHealthActionAnswer(value)).toBeNull();
    }
  });
});
