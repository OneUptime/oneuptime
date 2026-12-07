import { afterEach, describe, expect, jest, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import ts from "typescript";

/*
 * EVERY JOB STARTS AT A SECOND, AND AN HOURLY ONE AT A MINUTE, OF ITS OWN
 * (#11749, #12150).
 *
 * RunCron hands every schedule that is not life-critical to
 * staggerCronSchedule, which moves it to a second - and, for an hourly or
 * daily one, a minute - worked out from the job's name, so the jobs of one
 * schedule do not all start at the same instant on every install. It moves
 * the schedules that leave the time to it: every minute, every N minutes,
 * and those at minute 0 (":00"). A schedule at any other minute names that
 * minute on purpose and keeps it.
 *
 * EVERY_HOUR used to be "1 * * * *": a minute past, which the stagger kept,
 * so the 21 jobs that run hourly - retention deletes and ClickHouse scans
 * among them - all started at hh:01:00, every hour. It is "0 * * * *" now,
 * and each of them starts at a second of the hour of its own.
 *
 * Read from the jobs' syntax trees, as FrequentJobsGuard.test.ts reads them:
 * every RunCron(name, { schedule }, ...) call in the App's Workers jobs and,
 * where ee/ is checked out, in ee/Server's, the name and each schedule to
 * their text - a string, a constant of the file's own or one it imports, and
 * behind `IsDevelopment ? a : b` the production side (both sides of any
 * other condition). A name or schedule the reader cannot read fails "the
 * jobs are read". App Test deletes ee/ first; the Enterprise Edition Test
 * workflow (test.ee.yaml) runs this with ee/ present.
 */

jest.mock("Common/Server/Infrastructure/Queue", () => {
  return {
    __esModule: true,
    QueueName: {
      Worker: "Worker",
      WorkerCritical: "WorkerCritical",
      WorkerNotifications: "WorkerNotifications",
    },
    default: {
      addJob: jest.fn(async () => {}),
      removeRepeatableByName: jest.fn(async () => {
        return 0;
      }),
    },
  };
});

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

import RunCron, {
  CRITICAL_CRON_JOB_NAMES,
  hashCronJobName,
  staggerCronSchedule,
} from "../../FeatureSet/Workers/Utils/Cron";
import Queue from "Common/Server/Infrastructure/Queue";
import * as CronTime from "Common/Utils/CronTime";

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

/*
 * The jobs whose schedule names its minute on purpose, and why. Each must be
 * one of the jobs read (where its file is checked out), and keep its minute.
 */
const ON_THEIR_OWN_MINUTE: Record<string, { file: string; why: string }> = {
  "Marketplace:ReportUsage": {
    file: "ee/Server/CloudMarketplace/Jobs/ReportMarketplaceUsage.ts",
    why: "Reports each hour to the marketplace that bills it a minute after the hour ends: Google Cloud asks for usage within an hour of it happening. Marketplace:VercelBilling bills that hour at a quarter past.",
  },
  "Marketplace:VercelBilling": {
    file: "ee/Server/CloudMarketplace/Jobs/BillVercelMarketplace.ts",
    why: "Bills the hour Marketplace:ReportUsage wrote a minute past: a quarter past, so that report has run.",
  },
};

// Where an import names a package by its root rather than a relative path.
const MODULE_ROOTS: Array<[string, string]> = [
  ["Common/", path.join(REPOSITORY_DIRECTORY, "packages", "Common")],
  ["App/", APP_DIRECTORY],
];

const CRON_FIELDS: RegExp = /\s+/;
const WHOLE_NUMBER: RegExp = /^\d+$/;
const SECOND_OF_ITS_OWN: RegExp = /^([1-9]|[1-5]\d)$/;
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

// A file of the repository an import names, or null for a package's.
function resolveModule(fromFile: string, specifier: string): string | null {
  let base: string | null = null;

  if (specifier.startsWith("./") || specifier.startsWith("../")) {
    base = path.resolve(path.dirname(fromFile), specifier);
  } else {
    for (const [prefix, root] of MODULE_ROOTS) {
      if (specifier.startsWith(prefix)) {
        base = path.join(root, specifier.slice(prefix.length));
      }
    }
  }

  if (!base) {
    return null;
  }

  for (const candidate of [
    `${base}.ts`,
    path.join(base, "Index.ts"),
    path.join(base, "index.ts"),
  ]) {
    if (fs.existsSync(candidate)) {
      return candidate;
    }
  }

  return null;
}

// What a file declares at its top level, and what it imports by name.
interface Scope {
  file: string;
  constants: Map<string, ts.Expression>;
  imports: Map<string, { module: string; name: string }>;
}

const SCOPES: Map<string, Scope> = new Map();

function scopeOf(file: string): Scope {
  const known: Scope | undefined = SCOPES.get(file);

  if (known) {
    return known;
  }

  const sourceFile: ts.SourceFile = ts.createSourceFile(
    file,
    fs.readFileSync(file, "utf8"),
    ts.ScriptTarget.Latest,
    true,
  );
  const scope: Scope = { file, constants: new Map(), imports: new Map() };

  for (const statement of sourceFile.statements) {
    if (ts.isVariableStatement(statement)) {
      for (const declaration of statement.declarationList.declarations) {
        if (ts.isIdentifier(declaration.name) && declaration.initializer) {
          scope.constants.set(declaration.name.text, declaration.initializer);
        }
      }
    }

    if (
      ts.isImportDeclaration(statement) &&
      ts.isStringLiteral(statement.moduleSpecifier)
    ) {
      const bindings: ts.NamedImportBindings | undefined =
        statement.importClause?.namedBindings;

      if (bindings && ts.isNamedImports(bindings)) {
        for (const element of bindings.elements) {
          scope.imports.set(element.name.text, {
            module: statement.moduleSpecifier.text,
            name: (element.propertyName || element.name).text,
          });
        }
      }
    }
  }

  SCOPES.set(file, scope);

  return scope;
}

interface Resolved {
  expression: ts.Expression;
  scope: Scope;
}

// An expression with its wrappers taken off and its constants looked up.
function resolve(
  expression: ts.Expression,
  scope: Scope,
  depth: number = 0,
): Resolved | null {
  if (depth > 20) {
    return null;
  }

  if (
    ts.isParenthesizedExpression(expression) ||
    ts.isAsExpression(expression) ||
    ts.isSatisfiesExpression(expression) ||
    ts.isNonNullExpression(expression) ||
    ts.isTypeAssertionExpression(expression)
  ) {
    return resolve(expression.expression, scope, depth + 1);
  }

  if (ts.isIdentifier(expression)) {
    const own: ts.Expression | undefined = scope.constants.get(expression.text);

    if (own) {
      return resolve(own, scope, depth + 1);
    }

    const imported: { module: string; name: string } | undefined =
      scope.imports.get(expression.text);
    const file: string | null = imported
      ? resolveModule(scope.file, imported.module)
      : null;

    if (!imported || !file) {
      return null;
    }

    const exporting: Scope = scopeOf(file);
    const exported: ts.Expression | undefined = exporting.constants.get(
      imported.name,
    );

    return exported ? resolve(exported, exporting, depth + 1) : null;
  }

  if (ts.isPropertyAccessExpression(expression)) {
    const object: Resolved | null = resolve(
      expression.expression,
      scope,
      depth + 1,
    );

    if (!object || !ts.isObjectLiteralExpression(object.expression)) {
      return null;
    }

    for (const property of object.expression.properties) {
      if (
        ts.isPropertyAssignment(property) &&
        (ts.isIdentifier(property.name) || ts.isStringLiteral(property.name)) &&
        property.name.text === expression.name.text
      ) {
        return resolve(property.initializer, object.scope, depth + 1);
      }
    }

    return null;
  }

  return { expression, scope };
}

function isIsDevelopment(expression: ts.Expression): boolean {
  return ts.isIdentifier(expression) && expression.text === "IsDevelopment";
}

/*
 * The texts an expression can be in production, or null where it cannot be
 * read.
 */
function textsOf(
  expression: ts.Expression,
  scope: Scope,
  depth: number = 0,
): Array<string> | null {
  const resolved: Resolved | null = resolve(expression, scope);

  if (!resolved || depth > 20) {
    return null;
  }

  const node: ts.Expression = resolved.expression;

  if (ts.isStringLiteral(node) || ts.isNoSubstitutionTemplateLiteral(node)) {
    return [node.text];
  }

  if (ts.isTemplateExpression(node)) {
    let text: string = node.head.text;

    for (const span of node.templateSpans) {
      const part: Array<string> | null = textsOf(
        span.expression,
        resolved.scope,
        depth + 1,
      );

      if (!part || part.length !== 1) {
        return null;
      }

      text += part[0]! + span.literal.text;
    }

    return [text];
  }

  if (ts.isConditionalExpression(node)) {
    const condition: ts.Expression = ts.isParenthesizedExpression(
      node.condition,
    )
      ? node.condition.expression
      : node.condition;

    if (isIsDevelopment(condition)) {
      return textsOf(node.whenFalse, resolved.scope, depth + 1);
    }

    if (
      ts.isPrefixUnaryExpression(condition) &&
      condition.operator === ts.SyntaxKind.ExclamationToken &&
      isIsDevelopment(condition.operand)
    ) {
      return textsOf(node.whenTrue, resolved.scope, depth + 1);
    }

    const whenTrue: Array<string> | null = textsOf(
      node.whenTrue,
      resolved.scope,
      depth + 1,
    );
    const whenFalse: Array<string> | null = textsOf(
      node.whenFalse,
      resolved.scope,
      depth + 1,
    );

    return whenTrue && whenFalse ? [...whenTrue, ...whenFalse] : null;
  }

  return null;
}

interface ScheduledJob {
  // Repository-relative path of the file that registers it.
  file: string;
  // Its name, or null where it cannot be read.
  name: string | null;
  // Its production schedules, or null where they cannot be read.
  schedules: Array<string> | null;
  // Whether it names the WorkerCritical queue itself.
  namesCriticalQueue: boolean;
}

function optionOf(
  options: ts.ObjectLiteralExpression,
  name: string,
): ts.Expression | undefined {
  for (const property of options.properties) {
    if (
      ts.isPropertyAssignment(property) &&
      (ts.isIdentifier(property.name) || ts.isStringLiteral(property.name)) &&
      property.name.text === name
    ) {
      return property.initializer;
    }

    if (
      ts.isShorthandPropertyAssignment(property) &&
      property.name.text === name
    ) {
      return property.name;
    }
  }

  return undefined;
}

function readScheduledJobs(file: string): Array<ScheduledJob> {
  const scope: Scope = scopeOf(file);
  const sourceFile: ts.SourceFile = ts.createSourceFile(
    file,
    fs.readFileSync(file, "utf8"),
    ts.ScriptTarget.Latest,
    true,
  );
  const jobs: Array<ScheduledJob> = [];

  const visit: (node: ts.Node) => void = (node: ts.Node): void => {
    if (
      ts.isCallExpression(node) &&
      ts.isIdentifier(node.expression) &&
      node.expression.text === "RunCron"
    ) {
      const nameArgument: ts.Expression | undefined = node.arguments[0];
      const optionsArgument: ts.Expression | undefined = node.arguments[1];
      const options: Resolved | null = optionsArgument
        ? resolve(optionsArgument, scope)
        : null;
      const optionsObject: ts.ObjectLiteralExpression | null =
        options && ts.isObjectLiteralExpression(options.expression)
          ? options.expression
          : null;
      const schedule: ts.Expression | undefined = optionsObject
        ? optionOf(optionsObject, "schedule")
        : undefined;
      const queueName: ts.Expression | undefined = optionsObject
        ? optionOf(optionsObject, "queueName")
        : undefined;
      const names: Array<string> | null = nameArgument
        ? textsOf(nameArgument, scope)
        : null;

      jobs.push({
        file: relative(file),
        name: names && names.length === 1 ? names[0]! : null,
        schedules:
          schedule && options ? textsOf(schedule, options.scope) : null,
        namesCriticalQueue:
          queueName !== undefined &&
          queueName.getText().endsWith("WorkerCritical"),
      });
    }

    ts.forEachChild(node, visit);
  };

  visit(sourceFile);

  return jobs;
}

function fieldsOf(schedule: string): Array<string> {
  return schedule.trim().split(CRON_FIELDS);
}

// The schedule RunCron registers: a life-critical job's as written.
function registeredSchedule(job: ScheduledJob, schedule: string): string {
  if (job.namesCriticalQueue || CRITICAL_CRON_JOB_NAMES.has(job.name!)) {
    return schedule.trim();
  }

  return staggerCronSchedule(job.name!, schedule);
}

// Runs once an hour, every hour: "M * * * *" as written, "S M * * * *" moved.
function runsHourly(schedule: string): boolean {
  const fields: Array<string> = fieldsOf(schedule);
  const [minute, hour, dayOfMonth, month, dayOfWeek] =
    fields.length === 6 ? fields.slice(1) : fields;

  return (
    WHOLE_NUMBER.test(minute || "") &&
    hour === "*" &&
    dayOfMonth === "*" &&
    month === "*" &&
    dayOfWeek === "*"
  );
}

// How many minutes of the hour a minute field names.
function minutesNamedBy(field: string): number {
  const step: RegExpMatchArray | null = field.match(/^\*\/(\d+)$/);

  if (field === "*") {
    return 60;
  }

  return step ? 60 / parseInt(step[1]!, 10) : field.split(",").length;
}

describe("staggerCronSchedule", () => {
  test("EVERY_HOUR gets a second and a minute of its own, the same on every pod", () => {
    const deletesIncidents: string = staggerCronSchedule(
      "Incident:DeleteResolvedIncidents",
      CronTime.EVERY_HOUR,
    );
    const deletesAlerts: string = staggerCronSchedule(
      "Alert:DeleteResolvedAlerts",
      CronTime.EVERY_HOUR,
    );

    for (const staggered of [deletesIncidents, deletesAlerts]) {
      const fields: Array<string> = fieldsOf(staggered);

      expect(fields).toHaveLength(6);
      expect(fields[0]).toMatch(SECOND_OF_ITS_OWN);
      expect(fields[1]).toMatch(WHOLE_NUMBER);
      expect(parseInt(fields[1]!, 10)).toBeLessThan(60);
      // Every hour, every day.
      expect(fields.slice(2)).toEqual(["*", "*", "*", "*"]);
    }

    expect(deletesIncidents).not.toBe(deletesAlerts);
    expect(
      staggerCronSchedule(
        "Incident:DeleteResolvedIncidents",
        CronTime.EVERY_HOUR,
      ),
    ).toBe(deletesIncidents);
  });

  test("an hourly job starts at the second its name hashes to", () => {
    for (const name of ["Job:Alpha", "Job:Beta", "Slo:EvaluateSlos"]) {
      const hash: number = hashCronJobName(name);

      expect(staggerCronSchedule(name, CronTime.EVERY_HOUR)).toBe(
        `${1 + (hash % 59)} ${(hash >>> 8) % 60} * * * *`,
      );
    }
  });

  test("a schedule that names its minute keeps it", () => {
    // A minute past, and a quarter past, every hour.
    expect(staggerCronSchedule("Job:Alpha", "1 * * * *")).toBe("1 * * * *");
    expect(staggerCronSchedule("Job:Alpha", "15 * * * *")).toBe("15 * * * *");
    // At a set time of day.
    expect(staggerCronSchedule("Job:Alpha", "30 2 * * *")).toBe("30 2 * * *");
    // Steps that do not divide the hour, and lists.
    expect(staggerCronSchedule("Job:Alpha", "*/7 * * * *")).toBe("*/7 * * * *");
    expect(staggerCronSchedule("Job:Alpha", "5,35 * * * *")).toBe(
      "5,35 * * * *",
    );
    // Already to the second.
    expect(staggerCronSchedule("Job:Alpha", "*/10 * * * * *")).toBe(
      "*/10 * * * * *",
    );
  });

  test("every CronTime schedule of minutes, hours or days is moved, and runs as often as before", () => {
    const constants: Array<[string, string]> = Object.entries(CronTime).filter(
      (entry: [string, unknown]): boolean => {
        return typeof entry[1] === "string";
      },
    ) as Array<[string, string]>;

    expect(constants.length).toBeGreaterThanOrEqual(13);
    expect(
      constants.map((entry: [string, string]): string => {
        return entry[0];
      }),
    ).toContain("EVERY_HOUR");

    for (const [constant, schedule] of constants) {
      const fields: Array<string> = fieldsOf(schedule);

      if (fields.length === 6) {
        // Already to the second: it runs more often than every minute.
        expect([constant, staggerCronSchedule("Job:Alpha", schedule)]).toEqual([
          constant,
          schedule,
        ]);
        continue;
      }

      for (const name of ["Job:Alpha", "Job:Beta"]) {
        const staggered: Array<string> = fieldsOf(
          staggerCronSchedule(name, schedule),
        );

        // Moved: to a second of its own, in 1..59.
        expect([constant, staggered.length]).toEqual([constant, 6]);
        expect([constant, SECOND_OF_ITS_OWN.test(staggered[0]!)]).toEqual([
          constant,
          true,
        ]);
        // The same hours, days and months as before.
        expect([constant, staggered.slice(2)]).toEqual([
          constant,
          fields.slice(1),
        ]);
        // As many minutes of the hour as before.
        expect([constant, minutesNamedBy(staggered[1]!)]).toEqual([
          constant,
          minutesNamedBy(fields[0]!),
        ]);
      }
    }
  });
});

describe("RunCron", () => {
  afterEach(() => {
    delete process.env["WORKER_CRON_STAGGER_ENABLED"];
    jest.clearAllMocks();
  });

  test("registers an hourly job at its own second and minute, and one that names its minute at that minute", () => {
    process.env["WORKER_CRON_STAGGER_ENABLED"] = "true";

    RunCron(
      "Guard:HourlyJob",
      { schedule: CronTime.EVERY_HOUR, runOnStartup: false },
      async (): Promise<void> => {},
    );
    RunCron(
      "Guard:QuarterPastJob",
      { schedule: "15 * * * *", runOnStartup: false },
      async (): Promise<void> => {},
    );

    expect(Queue.addJob).toHaveBeenCalledWith(
      "Worker",
      "Guard:HourlyJob",
      "Guard:HourlyJob",
      {},
      {
        scheduleAt: staggerCronSchedule("Guard:HourlyJob", "0 * * * *"),
      },
    );
    expect(Queue.addJob).toHaveBeenCalledWith(
      "Worker",
      "Guard:QuarterPastJob",
      "Guard:QuarterPastJob",
      {},
      { scheduleAt: "15 * * * *" },
    );
  });
});

describe("the worker jobs' schedules, as registered", () => {
  const jobs: Array<ScheduledJob> = [
    ...codeFiles(JOBS_DIRECTORY),
    ...(HAS_EE ? codeFiles(EE_SERVER_DIRECTORY) : []),
  ].flatMap((file: string): Array<ScheduledJob> => {
    return readScheduledJobs(file);
  });

  test("the jobs are read, each to its name and schedules", () => {
    expect(jobs.length).toBeGreaterThan(150);

    const unread: Array<string> = jobs
      .filter((job: ScheduledJob): boolean => {
        return job.name === null || job.schedules === null;
      })
      .map((job: ScheduledJob): string => {
        return job.file;
      });

    expect(unread).toEqual([]);
  });

  test("every job that is not life-critical starts at a second of its own, but those that name their minute", () => {
    const unmoved: Array<string> = [];

    for (const job of jobs) {
      for (const schedule of job.schedules!) {
        const isCritical: boolean =
          job.namesCriticalQueue || CRITICAL_CRON_JOB_NAMES.has(job.name!);

        if (
          !isCritical &&
          !ON_THEIR_OWN_MINUTE[job.name!] &&
          fieldsOf(schedule).length === 5 &&
          registeredSchedule(job, schedule) === schedule.trim()
        ) {
          unmoved.push(`${job.name} (${job.file}): ${schedule}`);
        }
      }
    }

    expect(unmoved).toEqual([]);
  });

  test("a job listed as naming its minute is still there, and keeps it", () => {
    for (const [name, listed] of Object.entries(ON_THEIR_OWN_MINUTE)) {
      if (!HAS_EE && listed.file.startsWith("ee/")) {
        continue;
      }

      const job: ScheduledJob | undefined = jobs.find(
        (candidate: ScheduledJob): boolean => {
          return candidate.name === name;
        },
      );

      expect([name, job?.file]).toEqual([name, listed.file]);
      expect(listed.why.length).toBeGreaterThan(20);

      for (const schedule of job!.schedules!) {
        expect([name, registeredSchedule(job!, schedule)]).toEqual([
          name,
          schedule.trim(),
        ]);
      }
    }
  });

  test("the hourly jobs start at seconds of the hour of their own", () => {
    const startsAt: Map<string, Array<string>> = new Map();
    let hourly: number = 0;

    for (const job of jobs) {
      for (const schedule of job.schedules!) {
        const registered: string = registeredSchedule(job, schedule);

        if (!runsHourly(registered)) {
          continue;
        }

        hourly++;

        const fields: Array<string> = fieldsOf(registered);
        const [second, minute] =
          fields.length === 6 ? fields : ["0", fields[0]!];
        const at: string = `${minute}:${second}`;

        startsAt.set(at, [...(startsAt.get(at) || []), job.name!]);
      }
    }

    expect(hourly).toBeGreaterThanOrEqual(HAS_EE ? 23 : 19);

    const shared: Array<Array<string>> = Array.from(startsAt.values()).filter(
      (names: Array<string>): boolean => {
        return names.length > 1;
      },
    );

    /*
     * Two hourly jobs that start at the same second share it by their names'
     * hashes. A new job can take another name.
     */
    expect(shared).toEqual([]);
  });
});
