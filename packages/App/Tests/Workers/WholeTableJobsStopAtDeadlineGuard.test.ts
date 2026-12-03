import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import ts from "typescript";

/*
 * A JOB THAT GOES THROUGH A WHOLE TABLE STOPS AT ITS DEADLINE (#12154).
 *
 * When a job's time limit passes, the job is marked failed and its lock is
 * given back (CronLock), but its work goes on unless it checks its deadline:
 * the next run then starts beside it. A job that goes through every project,
 * budget or cloud is the job that outgrows its limit as a server grows, and
 * so the one that ends up running two or three times at once, just when the
 * server is slow. So such a job takes its run's deadline (JobDeadline) and
 * starts nothing once it has passed, and where a pass cannot finish in one
 * run its next run carries on where it stopped (JobRotation).
 *
 * Read from the jobs' syntax trees: every RunCron(name, options, run) call in
 * the App's Workers jobs and, where ee/ is checked out, in ee/Server's. A job
 * reads a whole table when its file calls a service's findAllBy, or reads
 * with `limit: LIMIT_MAX`. Its run must then take the run's deadline - a
 * parameter it uses - or the file is listed below with why it need not. A
 * job whose whole-table read is in Common (Cloud:EvaluateCloudBudgets, say)
 * is not seen here; the jobs #12154 named are checked by name below.
 *
 * The list only shrinks: a listed job that takes its deadline, or no longer
 * reads a whole table, fails until it is taken off.
 */

const APP_DIRECTORY: string = path.join(__dirname, "..", "..");
const REPOSITORY_DIRECTORY: string = path.join(APP_DIRECTORY, "..", "..");
const JOBS_DIRECTORY: string = path.join(
  APP_DIRECTORY,
  "FeatureSet",
  "Workers",
  "Jobs",
);
const EE_SERVER_DIRECTORY: string = path.join(
  REPOSITORY_DIRECTORY,
  "ee",
  "Server",
);
const HAS_EE: boolean = fs.existsSync(path.join(REPOSITORY_DIRECTORY, "ee"));

const DUE_SUBSCRIBER_NOTIFICATIONS: string =
  "Reads only what is still due to be announced to subscribers (Pending, or a reminder now due), every minute, and marks what it announces: a read of what is due, not of every tenant.";

// Jobs that read a whole table and do not take their deadline, and why.
const WHOLE_TABLE_JOBS_WITHOUT_A_DEADLINE: Record<string, string> = {
  "packages/App/FeatureSet/Workers/Jobs/AIAgent/UpdateConnectionStatus.ts":
    "Reads the install's AI agents - a few, not a table that grows with tenants - keyset-paged, to mark the ones that stopped calling in.",
  "packages/App/FeatureSet/Workers/Jobs/DataObservability/DataObservabilityJobs.ts":
    "Its one whole-table read is DataObservability:CountWatchedTables: every project with a data store, daily and on hosted billing only, with a 30-minute limit of its 24-hour period, so a run cannot meet its next.",
  "packages/App/FeatureSet/Workers/Jobs/Incident/SendNotificationToSubscribers.ts":
    DUE_SUBSCRIBER_NOTIFICATIONS,
  "packages/App/FeatureSet/Workers/Jobs/Incident/SendPostmortemNotificationToSubscribers.ts":
    DUE_SUBSCRIBER_NOTIFICATIONS,
  "packages/App/FeatureSet/Workers/Jobs/IncidentEpisode/SendNotificationToSubscribers.ts":
    DUE_SUBSCRIBER_NOTIFICATIONS,
  "packages/App/FeatureSet/Workers/Jobs/IncidentEpisodePublicNote/SendNotificationToSubscribers.ts":
    DUE_SUBSCRIBER_NOTIFICATIONS,
  "packages/App/FeatureSet/Workers/Jobs/IncidentEpisodeStateTimeline/SendNotificationToSubscribers.ts":
    DUE_SUBSCRIBER_NOTIFICATIONS,
  "packages/App/FeatureSet/Workers/Jobs/IncidentPublicNote/SendNotificationToSubscribers.ts":
    DUE_SUBSCRIBER_NOTIFICATIONS,
  "packages/App/FeatureSet/Workers/Jobs/IncidentStateTimeline/SendNotificationToSubscribers.ts":
    DUE_SUBSCRIBER_NOTIFICATIONS,
  "packages/App/FeatureSet/Workers/Jobs/ScheduledMaintenance/SendNotificationToSubscribers.ts":
    DUE_SUBSCRIBER_NOTIFICATIONS,
  "packages/App/FeatureSet/Workers/Jobs/ScheduledMaintenance/SendSubscriberRemindersOnEventScheduled.ts":
    DUE_SUBSCRIBER_NOTIFICATIONS,
  "packages/App/FeatureSet/Workers/Jobs/InstanceHealth/EvaluateClickhouseCapacity.ts":
    "Its whole-table read is of the instance's master admins - a few - to tell them ClickHouse is running short; nothing per tenant.",
  "packages/App/FeatureSet/Workers/Jobs/NetworkDeviceDiscovery/RequeueRecurringScans.ts":
    "Reads only the discovery scans that are due: stranded In Progress past two hours, or recurring and due again. A read of what is due, not of every tenant.",
  "packages/App/FeatureSet/Workers/Jobs/Probe/UpdateBehind.ts":
    "Reads the install's probes - tens, not a table that grows with tenants - keyset-paged, to mark the ones running behind.",
  "packages/App/FeatureSet/Workers/Jobs/Probe/UpdateConnectionStatus.ts":
    "Reads the install's probes - tens, not a table that grows with tenants - keyset-paged, to mark the ones that stopped calling in.",
  "packages/App/FeatureSet/Workers/Jobs/Rum/MaterializePinnedSessions.ts":
    "Its LIMIT_MAX read is of the pins of one page of sessions already read from ClickHouse, bounded by that page, not a read of every tenant.",
  "packages/App/FeatureSet/Workers/Jobs/Rum/ProcessSessionErasureRequests.ts":
    "Its LIMIT_MAX is a delete of one erasure request's session pins, bounded by that request; the job has a 60-minute limit of its own.",
  "packages/App/FeatureSet/Workers/Jobs/ServerAlerts/TellMasterAdmins.ts":
    "Its whole-table reads are of the instance's master admins and their push devices - a few - to tell them the server needs them; nothing per tenant.",
  "ee/Server/Billing/Jobs/PopulatePlanNameInProject.ts":
    "Weekly, on hosted billing only: the projects with no plan name yet, a backfill that shrinks to nothing. A run cannot meet its next a week later.",
  "ee/Server/Billing/Jobs/SendDailyEmailsToOwnersIfSubscriptionIsOverdue.ts":
    "Daily, on hosted billing only: the projects whose subscription is past due, a few. A run cannot meet its next a day later.",
  "ee/Server/Billing/Jobs/UpdateTeamMembersIfNull.ts":
    "Its per-project seat recount is replaced by one SQL diff in #12371, which owns this job's cost.",
  "ee/Server/License/Jobs/ReportUserCount.ts":
    "Daily, on a self-hosted install: reads its own users, keyset-paged, to report its seat count to its license. One install's users, not every tenant's.",
  "ee/Server/LicenseServer/Jobs/ReconcileInstanceUsage.ts":
    "Hourly, on hosted billing only: every enterprise license (hundreds), each reconciled under its lock in a few queries; a run takes seconds. Left for a follow-up of #12154.",
  "ee/Server/LicenseServer/Jobs/SendLicenseNotificationEmails.ts":
    "Daily, on hosted billing only: every enterprise license (hundreds), to email the ones about to expire. A run cannot meet its next a day later.",
};

const SKIPPED_DIRECTORIES: Array<string> = [
  "node_modules",
  "build",
  "dist",
  "Tests",
];

function codeFiles(directory: string): Array<string> {
  return fs
    .readdirSync(directory, { withFileTypes: true })
    .flatMap((entry: fs.Dirent): Array<string> => {
      const full: string = path.join(directory, entry.name);

      if (entry.isDirectory()) {
        return SKIPPED_DIRECTORIES.includes(entry.name) ? [] : codeFiles(full);
      }

      return entry.name.endsWith(".ts") ? [full] : [];
    });
}

function relative(file: string): string {
  return path.relative(REPOSITORY_DIRECTORY, file).split(path.sep).join("/");
}

interface RunCall {
  // The run function's first parameter, when it has one.
  deadlineName: string | null;
  // Whether that parameter is used in the run.
  usesDeadline: boolean;
  /*
   * Whether the run function could be read: written in the call, a function
   * of the file's own named there, or either handed to a wrapper such as
   * SubscriberNotificationRunLimit.limit(name, run).
   */
  readable: boolean;
  timeoutInMS: boolean;
}

type RunFunction =
  | ts.ArrowFunction
  | ts.FunctionExpression
  | ts.FunctionDeclaration;

// A file's top-level functions and constants, by name.
function declarationsOf(sourceFile: ts.SourceFile): Map<string, ts.Node> {
  const declared: Map<string, ts.Node> = new Map();

  for (const statement of sourceFile.statements) {
    if (ts.isFunctionDeclaration(statement) && statement.name) {
      declared.set(statement.name.text, statement);
    }

    if (ts.isVariableStatement(statement)) {
      for (const declaration of statement.declarationList.declarations) {
        if (ts.isIdentifier(declaration.name) && declaration.initializer) {
          declared.set(declaration.name.text, declaration.initializer);
        }
      }
    }
  }

  return declared;
}

// The function a RunCron call runs, or null where the reader cannot tell.
function runFunctionOf(
  node: ts.Node | undefined,
  declared: Map<string, ts.Node>,
  depth: number = 0,
): RunFunction | null {
  if (!node || depth > 5) {
    return null;
  }

  if (
    ts.isArrowFunction(node) ||
    ts.isFunctionExpression(node) ||
    ts.isFunctionDeclaration(node)
  ) {
    return node;
  }

  if (ts.isParenthesizedExpression(node)) {
    return runFunctionOf(node.expression, declared, depth + 1);
  }

  if (ts.isIdentifier(node)) {
    return runFunctionOf(declared.get(node.text), declared, depth + 1);
  }

  // A wrapper: the run is the last of its arguments that is one.
  if (ts.isCallExpression(node)) {
    for (const argument of [...node.arguments].reverse()) {
      const run: RunFunction | null = runFunctionOf(
        argument,
        declared,
        depth + 1,
      );

      if (run) {
        return run;
      }
    }
  }

  return null;
}

interface ReadJob {
  file: string;
  runs: Array<RunCall>;
  readsWholeTable: boolean;
}

function propertyNamed(
  options: ts.Expression | undefined,
  name: string,
): ts.ObjectLiteralElementLike | undefined {
  if (!options || !ts.isObjectLiteralExpression(options)) {
    return undefined;
  }

  return options.properties.find(
    (property: ts.ObjectLiteralElementLike): boolean => {
      return (
        property.name !== undefined &&
        (ts.isIdentifier(property.name) || ts.isStringLiteral(property.name)) &&
        property.name.text === name
      );
    },
  );
}

function uses(body: ts.Node, name: string): boolean {
  let found: boolean = false;

  const visit: (node: ts.Node) => void = (node: ts.Node): void => {
    if (found) {
      return;
    }

    if (ts.isIdentifier(node) && node.text === name) {
      found = true;
      return;
    }

    ts.forEachChild(node, visit);
  };

  visit(body);

  return found;
}

function readRun(
  call: ts.CallExpression,
  declared: Map<string, ts.Node>,
): RunCall {
  const run: RunFunction | null = runFunctionOf(call.arguments[2], declared);
  const timeoutInMS: boolean = Boolean(
    propertyNamed(call.arguments[1], "timeoutInMS"),
  );

  if (!run || !run.body) {
    return {
      deadlineName: null,
      usesDeadline: false,
      readable: false,
      timeoutInMS: timeoutInMS,
    };
  }

  const parameter: ts.ParameterDeclaration | undefined = run.parameters[0];
  const deadlineName: string | null =
    parameter && ts.isIdentifier(parameter.name) ? parameter.name.text : null;

  return {
    deadlineName: deadlineName,
    usesDeadline: deadlineName !== null && uses(run.body, deadlineName),
    readable: true,
    timeoutInMS: timeoutInMS,
  };
}

function readJob(file: string, source: string): ReadJob {
  const sourceFile: ts.SourceFile = ts.createSourceFile(
    file,
    source,
    ts.ScriptTarget.Latest,
    true,
  );
  const declared: Map<string, ts.Node> = declarationsOf(sourceFile);
  const runs: Array<RunCall> = [];
  let readsWholeTable: boolean = false;

  const visit: (node: ts.Node) => void = (node: ts.Node): void => {
    if (ts.isCallExpression(node)) {
      const callee: ts.Expression = node.expression;

      if (ts.isIdentifier(callee) && callee.text === "RunCron") {
        runs.push(readRun(node, declared));
      }

      if (
        ts.isPropertyAccessExpression(callee) &&
        callee.name.text === "findAllBy"
      ) {
        readsWholeTable = true;
      }
    }

    if (
      ts.isPropertyAssignment(node) &&
      ts.isIdentifier(node.name) &&
      node.name.text === "limit" &&
      ts.isIdentifier(node.initializer) &&
      node.initializer.text === "LIMIT_MAX"
    ) {
      readsWholeTable = true;
    }

    ts.forEachChild(node, visit);
  };

  visit(sourceFile);

  return { file: file, runs: runs, readsWholeTable: readsWholeTable };
}

function readJobsIn(directory: string): Array<ReadJob> {
  return codeFiles(directory)
    .map((file: string): ReadJob => {
      return readJob(relative(file), fs.readFileSync(file, "utf8"));
    })
    .filter((job: ReadJob): boolean => {
      return job.runs.length > 0;
    });
}

const JOBS: Array<ReadJob> = [
  ...readJobsIn(JOBS_DIRECTORY),
  ...(HAS_EE ? readJobsIn(EE_SERVER_DIRECTORY) : []),
];

function takesItsDeadline(job: ReadJob): boolean {
  return job.runs.every((run: RunCall): boolean => {
    return run.usesDeadline;
  });
}

function jobOf(file: string): ReadJob | undefined {
  return JOBS.find((job: ReadJob): boolean => {
    return job.file === file;
  });
}

// The jobs #12154 named, whose whole-table read may be in Common.
const JOBS_THAT_STOP_AT_THEIR_DEADLINE: Array<string> = [
  "packages/App/FeatureSet/Workers/Jobs/TelemetryEntity/ComputeServiceDependencies.ts",
  "packages/App/FeatureSet/Workers/Jobs/OpenStack/RefreshCapacity.ts",
  "packages/App/FeatureSet/Workers/Jobs/OpenStack/RefreshUsage.ts",
  "packages/App/FeatureSet/Workers/Jobs/TelemetryEntity/PruneStaleEntities.ts",
  "packages/App/FeatureSet/Workers/Jobs/ScheduledMaintenance/ScheduleRecurringEvents.ts",
  "packages/App/FeatureSet/Workers/Jobs/Cloud/EvaluateCloudBudgets.ts",
  "packages/App/FeatureSet/Workers/Jobs/Cloud/EvaluateCloudCommitments.ts",
  "packages/App/FeatureSet/Workers/Jobs/Cloud/MakeCloudCostGroups.ts",
  "packages/App/FeatureSet/Workers/Jobs/AIAgent/SyncPullRequestStates.ts",
  "packages/App/FeatureSet/Workers/Jobs/TelemetryUsage/DeleteOldTelemetryUsage.ts",
  "packages/App/FeatureSet/Workers/Jobs/VideoCall/KeepVideoCallSignInsAlive.ts",
  "packages/App/FeatureSet/Workers/Jobs/OnCallDutyPolicy/WeeklyReadinessDigest.ts",
];

describe("a job that goes through a whole table stops at its deadline", () => {
  test("the jobs are read: the run of every job that reads a whole table", () => {
    // 246 files registered jobs when this was written (with ee/).
    expect(JOBS.length).toBeGreaterThan(HAS_EE ? 200 : 150);

    const unreadable: Array<string> = JOBS.filter((job: ReadJob): boolean => {
      return (
        job.readsWholeTable &&
        job.runs.some((run: RunCall): boolean => {
          return !run.readable;
        })
      );
    }).map((job: ReadJob): string => {
      return job.file;
    });

    expect(unreadable).toEqual([]);
  });

  test("a job that reads a whole table takes its run's deadline, or is listed with why it need not", () => {
    const offenders: Array<string> = JOBS.filter((job: ReadJob): boolean => {
      return (
        job.readsWholeTable &&
        !takesItsDeadline(job) &&
        !(job.file in WHOLE_TABLE_JOBS_WITHOUT_A_DEADLINE)
      );
    }).map((job: ReadJob): string => {
      return job.file;
    });

    expect(offenders).toEqual([]);
  });

  test("the list holds only jobs that still need it, each with a reason", () => {
    const stale: Array<string> = Object.keys(
      WHOLE_TABLE_JOBS_WITHOUT_A_DEADLINE,
    ).filter((file: string): boolean => {
      if (file.startsWith("ee/") && !HAS_EE) {
        return false;
      }

      const job: ReadJob | undefined = jobOf(file);

      return !job || !job.readsWholeTable || takesItsDeadline(job);
    });

    expect(stale).toEqual([]);

    for (const reason of Object.values(WHOLE_TABLE_JOBS_WITHOUT_A_DEADLINE)) {
      expect(reason.length).toBeGreaterThan(40);
    }
  });

  test.each(JOBS_THAT_STOP_AT_THEIR_DEADLINE)(
    "%s takes its deadline, with a time limit of its own",
    (file: string) => {
      const job: ReadJob | undefined = jobOf(file);

      expect(job).toBeDefined();
      expect(takesItsDeadline(job!)).toBe(true);
      expect(
        job!.runs.every((run: RunCall): boolean => {
          return run.timeoutInMS;
        }),
      ).toBe(true);
    },
  );
});

describe("the guard's reader", () => {
  function read(source: string): ReadJob {
    return readJob("Example.ts", source);
  }

  test("a run that takes its deadline and hands it on", () => {
    const job: ReadJob = read(`
      RunCron("A", { schedule: EVERY_HOUR, runOnStartup: false, timeoutInMS: 1 },
        async (deadline: JobDeadline = JobDeadline.none()) => {
          const rows = await Service.findAllBy({ query: {} });
          await work(rows, deadline);
        });
    `);

    expect(job.readsWholeTable).toBe(true);
    expect(takesItsDeadline(job)).toBe(true);
    expect(job.runs[0]!.timeoutInMS).toBe(true);
  });

  test("a run with no parameter, or one it never uses, does not", () => {
    expect(
      takesItsDeadline(
        read(
          `RunCron("A", { schedule: EVERY_HOUR }, async () => { await go(); });`,
        ),
      ),
    ).toBe(false);
    expect(
      takesItsDeadline(
        read(
          `RunCron("A", { schedule: EVERY_HOUR }, async (deadline: JobDeadline) => { await go(); });`,
        ),
      ),
    ).toBe(false);
  });

  test("a read with limit: LIMIT_MAX is a whole-table read; a bounded one is not", () => {
    expect(
      read(`
        RunCron("A", { schedule: EVERY_HOUR }, async () => {});
        Service.findBy({ query: {}, limit: LIMIT_MAX, skip: 0 });
      `).readsWholeTable,
    ).toBe(true);
    expect(
      read(`
        RunCron("A", { schedule: EVERY_HOUR }, async () => {});
        Service.findBy({ query: {}, limit: 100, skip: 0 });
      `).readsWholeTable,
    ).toBe(false);
  });

  test("a run named, or handed to a wrapper, is read where the file has it", () => {
    const named: ReadJob = read(`
      async function sweep(deadline: JobDeadline): Promise<void> {
        await go(deadline);
      }
      RunCron("A", { schedule: EVERY_HOUR }, sweep);
    `);
    const wrapped: ReadJob = read(`
      const sweep = async (): Promise<void> => { await go(); };
      RunCron("A", { schedule: EVERY_HOUR }, Limit.limit("A", sweep));
    `);

    expect(named.runs[0]!.readable).toBe(true);
    expect(takesItsDeadline(named)).toBe(true);
    expect(wrapped.runs[0]!.readable).toBe(true);
    expect(takesItsDeadline(wrapped)).toBe(false);
  });

  test("a run imported from elsewhere cannot be read", () => {
    expect(
      read(`
        import { sweep } from "./Sweep";
        RunCron("A", { schedule: EVERY_HOUR }, sweep);
      `).runs[0]!.readable,
    ).toBe(false);
  });
});
