import fs from "fs";
import path from "path";
import ts from "typescript";
import { describe, expect, test } from "@jest/globals";

/*
 * NO SCHEDULED JOB THAT SWALLOWS THE FAILURE OF ITS RUN (#12930).
 *
 * 82 scheduled jobs wrapped their whole body in try { ... } catch { logger.error(...) }
 * and never threw again. BullMQ recorded each failed run as completed, the
 * run counter as outcome=success, the job's run record as a run that went
 * fine: the only trace was a log line. ServerMonitor:CheckOnlineStatus,
 * both HardDelete jobs, the capacity and health evaluators and Enterprise's
 * backups were among them. Each now throws, or tells its run's report
 * (CronRunReport) and goes on, and RunCron ends the run as failed.
 *
 * This reads every RunCron call in Workers/Jobs, and in ee/Server where ee/
 * is present. It follows the call's run function - written in place, a
 * function of the same file, the one a wrapper call is handed, or one
 * imported from a file beside it - and checks each try statement its body
 * is made of. Each catch must throw, or tell the run's report
 * (report.failed, report.partial).
 *
 * A catch that only leaves the run with return swallows its failure too
 * (#13050). Five jobs skipped their run so whenever their lock could not be
 * taken - another run held it, or Valkey could not be asked - and every run
 * of a Valkey outage ended as one that went fine. A run skipped because
 * another run holds its lock leaves only for that error
 * (SemaphoreLockTimeoutError), and throws any other.
 *
 * A job that must swallow its failure goes in ALLOWED_TO_SWALLOW, with the
 * reason.
 */

const APP_DIRECTORY: string = path.join(__dirname, "..", "..");
const WORKERS_DIRECTORY: string = path.join(
  APP_DIRECTORY,
  "FeatureSet",
  "Workers",
);
const EE_SERVER_DIRECTORY: string = path.join(
  APP_DIRECTORY,
  "..",
  "..",
  "ee",
  "Server",
);

/*
 * Jobs whose run may end as completed when its work failed, each by its
 * name ("Ceph:CleanupStaleResources") and with the reason.
 */
const ALLOWED_TO_SWALLOW: Array<{ job: string; reason: string }> = [
  {
    job: "InstanceCheckIn:CheckIn",
    reason:
      "An install with no route to oneuptime.com - an air-gapped one - is not failing: the daily check-in is optional, so a check-in that cannot reach it ends quietly, as the update check does.",
  },
];

type RunFunction =
  | ts.ArrowFunction
  | ts.FunctionExpression
  | ts.FunctionDeclaration;

interface ReadFunction {
  runFunction: RunFunction;
  sourceFile: ts.SourceFile;
}

interface RunCronCall {
  // Where the RunCron call is.
  where: string;
  /*
   * The job's name: the string the call names it by, or the constant's,
   * or else the expression's text.
   */
  nameText: string;
  // The run function, where it could be read.
  read: ReadFunction | null;
}

function sourceFilesUnder(directory: string): Array<string> {
  const files: Array<string> = [];

  if (!fs.existsSync(directory)) {
    return files;
  }

  for (const entry of fs.readdirSync(directory, { withFileTypes: true })) {
    const fullPath: string = path.join(directory, entry.name);

    if (entry.isDirectory()) {
      if (entry.name !== "node_modules" && entry.name !== "build") {
        files.push(...sourceFilesUnder(fullPath));
      }
    } else if (
      (entry.name.endsWith(".ts") || entry.name.endsWith(".tsx")) &&
      !entry.name.endsWith(".d.ts")
    ) {
      files.push(fullPath);
    }
  }

  return files;
}

function parse(file: string, source?: string): ts.SourceFile {
  return ts.createSourceFile(
    file,
    source ?? fs.readFileSync(file, "utf8"),
    ts.ScriptTarget.Latest,
    true,
  );
}

function isRunFunction(node: ts.Node | undefined): node is RunFunction {
  return Boolean(
    node &&
      (ts.isArrowFunction(node) ||
        ts.isFunctionExpression(node) ||
        ts.isFunctionDeclaration(node)),
  );
}

// The functions a file declares by name, at any depth.
function functionsOf(sourceFile: ts.SourceFile): Map<string, RunFunction> {
  const functions: Map<string, RunFunction> = new Map();

  const visit: (node: ts.Node) => void = (node: ts.Node): void => {
    if (ts.isFunctionDeclaration(node) && node.name) {
      functions.set(node.name.text, node);
    }

    if (
      ts.isVariableDeclaration(node) &&
      ts.isIdentifier(node.name) &&
      isRunFunction(node.initializer)
    ) {
      functions.set(node.name.text, node.initializer);
    }

    ts.forEachChild(node, visit);
  };

  visit(sourceFile);

  return functions;
}

// The file a relative import names, if there is one.
function importedFile(fromFile: string, specifier: string): string | null {
  if (!specifier.startsWith(".")) {
    return null;
  }

  const base: string = path.resolve(path.dirname(fromFile), specifier);

  for (const candidate of [
    `${base}.ts`,
    `${base}.tsx`,
    path.join(base, "Index.ts"),
  ]) {
    if (fs.existsSync(candidate)) {
      return candidate;
    }
  }

  return null;
}

// A function an identifier names: of the same file, or imported beside it.
function resolveIdentifier(
  name: string,
  sourceFile: ts.SourceFile,
  depth: number,
): ReadFunction | null {
  const own: RunFunction | undefined = functionsOf(sourceFile).get(name);

  if (own) {
    return { runFunction: own, sourceFile };
  }

  if (depth > 2) {
    return null;
  }

  for (const statement of sourceFile.statements) {
    if (
      !ts.isImportDeclaration(statement) ||
      !ts.isStringLiteral(statement.moduleSpecifier) ||
      !statement.importClause
    ) {
      continue;
    }

    const bindings: ts.NamedImportBindings | undefined =
      statement.importClause.namedBindings;
    let importedName: string | null = null;

    if (bindings && ts.isNamedImports(bindings)) {
      for (const element of bindings.elements) {
        if (element.name.text === name) {
          importedName = (element.propertyName ?? element.name).text;
        }
      }
    }

    if (!importedName) {
      continue;
    }

    const file: string | null = importedFile(
      sourceFile.fileName,
      statement.moduleSpecifier.text,
    );

    if (!file) {
      return null;
    }

    return resolveIdentifier(importedName, parse(file), depth + 1);
  }

  return null;
}

// The string a constant of the file, or one imported beside it, holds.
function resolveString(
  name: string,
  sourceFile: ts.SourceFile,
  depth: number,
): string | null {
  let value: string | null = null;

  const visit: (node: ts.Node) => void = (node: ts.Node): void => {
    if (
      ts.isVariableDeclaration(node) &&
      ts.isIdentifier(node.name) &&
      node.name.text === name &&
      node.initializer &&
      ts.isStringLiteralLike(node.initializer)
    ) {
      value = node.initializer.text;
    }

    ts.forEachChild(node, visit);
  };

  visit(sourceFile);

  if (value !== null || depth > 2) {
    return value;
  }

  for (const statement of sourceFile.statements) {
    if (
      !ts.isImportDeclaration(statement) ||
      !ts.isStringLiteral(statement.moduleSpecifier) ||
      !statement.importClause?.namedBindings ||
      !ts.isNamedImports(statement.importClause.namedBindings)
    ) {
      continue;
    }

    for (const element of statement.importClause.namedBindings.elements) {
      if (element.name.text !== name) {
        continue;
      }

      const file: string | null = importedFile(
        sourceFile.fileName,
        statement.moduleSpecifier.text,
      );

      return file
        ? resolveString(
            (element.propertyName ?? element.name).text,
            parse(file),
            depth + 1,
          )
        : null;
    }
  }

  return null;
}

/*
 * The run function a RunCron argument stands for: the function itself, one
 * an identifier names, or the one a wrapper call is handed (its last
 * argument that is a function).
 */
function resolveRunFunction(
  argument: ts.Expression,
  sourceFile: ts.SourceFile,
): ReadFunction | null {
  if (isRunFunction(argument)) {
    return { runFunction: argument, sourceFile };
  }

  if (ts.isIdentifier(argument)) {
    return resolveIdentifier(argument.text, sourceFile, 0);
  }

  if (ts.isCallExpression(argument)) {
    for (let i: number = argument.arguments.length - 1; i >= 0; i--) {
      const wrapped: ts.Expression = argument.arguments[i]!;

      if (isRunFunction(wrapped) || ts.isIdentifier(wrapped)) {
        return resolveRunFunction(wrapped, sourceFile);
      }
    }
  }

  return null;
}

// Whether a node holds one of the kind, outside the functions it declares.
function holds(node: ts.Node, isKind: (child: ts.Node) => boolean): boolean {
  let found: boolean = false;

  const visit: (child: ts.Node) => void = (child: ts.Node): void => {
    if (found) {
      return;
    }

    if (isKind(child)) {
      found = true;
      return;
    }

    if (ts.isFunctionLike(child)) {
      return;
    }

    ts.forEachChild(child, visit);
  };

  ts.forEachChild(node, visit);

  return found;
}

// Whether a catch tells the run's report: report.failed(...) or report.partial(...).
function tellsTheReport(block: ts.Block, reportName: string | null): boolean {
  if (!reportName) {
    return false;
  }

  return holds(block, (node: ts.Node): boolean => {
    return (
      ts.isCallExpression(node) &&
      ts.isPropertyAccessExpression(node.expression) &&
      ts.isIdentifier(node.expression.expression) &&
      node.expression.expression.text === reportName &&
      (node.expression.name.text === "failed" ||
        node.expression.name.text === "partial")
    );
  });
}

/*
 * The lines of the try statements a run function's body is made of whose
 * catch swallows the failure: it neither throws nor tells the run's report.
 */
function swallowingTriesOf(read: ReadFunction): Array<number> {
  const body: ts.ConciseBody | undefined = read.runFunction.body;

  if (!body || !ts.isBlock(body)) {
    return [];
  }

  const reportParameter: ts.ParameterDeclaration | undefined =
    read.runFunction.parameters[1];
  const reportName: string | null =
    reportParameter && ts.isIdentifier(reportParameter.name)
      ? reportParameter.name.text
      : null;
  const lines: Array<number> = [];

  body.statements.forEach((statement: ts.Statement) => {
    if (!ts.isTryStatement(statement) || !statement.catchClause) {
      return;
    }

    const block: ts.Block = statement.catchClause.block;

    if (
      holds(block, ts.isThrowStatement) ||
      tellsTheReport(block, reportName)
    ) {
      return;
    }

    lines.push(
      read.sourceFile.getLineAndCharacterOfPosition(statement.getStart()).line +
        1,
    );
  });

  return lines;
}

function runCronCallsIn(file: string): Array<RunCronCall> {
  const source: string = fs.readFileSync(file, "utf8");

  if (!source.includes("RunCron(")) {
    return [];
  }

  const sourceFile: ts.SourceFile = parse(file, source);
  const calls: Array<RunCronCall> = [];

  const visit: (node: ts.Node) => void = (node: ts.Node): void => {
    if (
      ts.isCallExpression(node) &&
      ts.isIdentifier(node.expression) &&
      node.expression.text === "RunCron" &&
      node.arguments.length >= 3
    ) {
      const nameArgument: ts.Expression = node.arguments[0]!;

      calls.push({
        where: `${path.relative(APP_DIRECTORY, file)}:${
          sourceFile.getLineAndCharacterOfPosition(node.getStart()).line + 1
        }`,
        nameText: ts.isStringLiteralLike(nameArgument)
          ? nameArgument.text
          : (ts.isIdentifier(nameArgument)
              ? resolveString(nameArgument.text, sourceFile, 0)
              : null) || nameArgument.getText(sourceFile),
        read: resolveRunFunction(node.arguments[2]!, sourceFile),
      });
    }

    ts.forEachChild(node, visit);
  };

  visit(sourceFile);

  return calls;
}

function isAllowed(call: RunCronCall): boolean {
  return ALLOWED_TO_SWALLOW.some((entry: { job: string }) => {
    return entry.job === call.nameText;
  });
}

const RUN_CRON_CALLS: Array<RunCronCall> = [
  ...sourceFilesUnder(path.join(WORKERS_DIRECTORY, "Jobs")),
  ...sourceFilesUnder(EE_SERVER_DIRECTORY),
].flatMap(runCronCallsIn);

function swallowingJobs(): Array<string> {
  return RUN_CRON_CALLS.flatMap((call: RunCronCall): Array<string> => {
    if (!call.read) {
      return [];
    }

    return swallowingTriesOf(call.read).map((line: number): string => {
      return `${call.where} ${call.nameText}: the try at line ${line} of ${path.relative(APP_DIRECTORY, call.read!.sourceFile.fileName)} swallows the run's failure`;
    });
  });
}

// The swallowing tries of a run function written as a string.
function swallowingTriesIn(runFunctionSource: string): Array<number> {
  const sourceFile: ts.SourceFile = parse(
    "Job.ts",
    `const run = ${runFunctionSource};`,
  );
  const statement: ts.VariableStatement = sourceFile
    .statements[0] as ts.VariableStatement;
  const initializer: ts.Expression | undefined =
    statement.declarationList.declarations[0]!.initializer;

  if (!isRunFunction(initializer)) {
    throw new Error("not a function");
  }

  return swallowingTriesOf({ runFunction: initializer, sourceFile });
}

describe("scheduled jobs that swallow the failure of their run", () => {
  test("every job's run function is read", () => {
    // Every job in Workers/Jobs, and every one of ee/Server where present.
    expect(RUN_CRON_CALLS.length).toBeGreaterThan(150);

    expect(
      RUN_CRON_CALLS.filter((call: RunCronCall) => {
        return !call.read && !isAllowed(call);
      }).map((call: RunCronCall) => {
        return `${call.where} ${call.nameText}: its run function could not be read`;
      }),
    ).toEqual([]);
  });

  test("no job's run ends as completed when its work failed", () => {
    expect(
      swallowingJobs().filter((line: string) => {
        return !ALLOWED_TO_SWALLOW.some((entry: { job: string }) => {
          return line.includes(` ${entry.job}: `);
        });
      }),
    ).toEqual([]);
  });

  test("each job allowed to swallow its failure says why, and still does", () => {
    const swallowing: Array<string> = swallowingJobs();

    for (const entry of ALLOWED_TO_SWALLOW) {
      expect([entry.job, entry.reason.trim().length >= 20]).toEqual([
        entry.job,
        true,
      ]);
      expect([
        entry.job,
        swallowing.some((line: string) => {
          return line.includes(` ${entry.job}: `);
        }),
      ]).toEqual([entry.job, true]);
    }
  });

  test("the jobs the issue names end as failed when their work fails", () => {
    const named: Array<string> = [
      "ServerMonitor:CheckOnlineStatus",
      "NetworkDeviceMonitor:CheckStalePolls",
      "HardDelete:HardDeleteItemsInDatabase",
      "HardDelete:HardDeleteOlderItemsInDatabase",
      "Incident:DeleteResolvedIncidents",
      "Alert:DeleteResolvedAlerts",
      "SecurityEvents:EraseUsers",
    ];

    for (const name of named) {
      const call: RunCronCall | undefined = RUN_CRON_CALLS.find(
        (candidate: RunCronCall) => {
          return candidate.nameText === name;
        },
      );

      expect([name, Boolean(call?.read)]).toEqual([name, true]);
      expect([name, swallowingTriesOf(call!.read!)]).toEqual([name, []]);
    }
  });

  test("the jobs that skipped their run whatever kept them from their lock end as failed when Valkey cannot be asked (#13050)", () => {
    const named: Array<string> = [
      "Slo:EvaluateSlos",
      "NetworkSite:RecomputeStaleRollups",
      "NetworkDeviceDiscovery:ProcessAutoImportRules",
      "OnCallDutyPolicy:BackfillNotificationRulesForNewSeverities",
      "TelemetryUsage:MeterTelemetryUsage",
    ];

    for (const name of named) {
      const call: RunCronCall | undefined = RUN_CRON_CALLS.find(
        (candidate: RunCronCall) => {
          return candidate.nameText === name;
        },
      );

      expect([name, Boolean(call?.read)]).toEqual([name, true]);
      expect([name, swallowingTriesOf(call!.read!)]).toEqual([name, []]);
    }
  });

  describe("what counts as swallowing", () => {
    test("a catch that only logs swallows the failure", () => {
      expect(
        swallowingTriesIn(
          `async () => { try { await work(); } catch (err) { logger.error(err); } }`,
        ),
      ).toEqual([1]);
    });

    test("a catch that throws, or tells the run's report, does not", () => {
      expect(
        swallowingTriesIn(
          `async () => { try { await work(); } catch (err) { logger.error("x"); throw err; } }`,
        ),
      ).toEqual([]);
      expect(
        swallowingTriesIn(
          `async (deadline, report) => { try { await work(); } catch (err) { report.failed(err); } }`,
        ),
      ).toEqual([]);
      expect(
        swallowingTriesIn(
          `async (_deadline, runReport) => { try { await work(); } catch (err) { runReport.partial({ failed: 1, done: 0, what: "x" }); } }`,
        ),
      ).toEqual([]);
    });

    test("telling something other than the run's report swallows it", () => {
      expect(
        swallowingTriesIn(
          `async (deadline, report) => { try { await work(); } catch (err) { other.failed(err); } }`,
        ),
      ).toEqual([1]);
      expect(
        swallowingTriesIn(
          `async () => { try { await work(); } catch (err) { report.failed(err); } }`,
        ),
      ).toEqual([1]);
    });

    test("a catch that skips the run whatever failed swallows the failure (#13050)", () => {
      // Another run holding the lock, or Valkey not answering: both skipped.
      expect(
        swallowingTriesIn(
          `async () => { let lock; try { lock = await take(); } catch (err) { logger.debug("held"); return; } await work(lock); }`,
        ),
      ).toEqual([1]);
      expect(
        swallowingTriesIn(
          `async () => { let lock; try { lock = await take(); } catch (err) { if (err instanceof SemaphoreLockTimeoutError) { logger.debug("held"); } else { logger.warn(err); } return; } await work(lock); }`,
        ),
      ).toEqual([1]);
      expect(
        swallowingTriesIn(
          `async () => { try { await work(); } catch (err) { logger.error(err); return; } }`,
        ),
      ).toEqual([1]);
    });

    test("a catch that skips the run only while another run holds its lock, and throws for anything else, does not", () => {
      expect(
        swallowingTriesIn(
          `async () => { let lock; try { lock = await take(); } catch (err) { if (err instanceof SemaphoreLockTimeoutError) { logger.debug("held"); return; } throw new RunLockUnavailableError({ jobName: "Job", lock: "the run's lock", error: err }); } await work(lock); }`,
        ),
      ).toEqual([]);
    });

    test("each of a run's independent steps is checked", () => {
      expect(
        swallowingTriesIn(
          `async () => { try { await one(); } catch (err) { logger.error(err); } try { await two(); } catch (err) { throw err; } }`,
        ),
      ).toEqual([1]);
    });

    test("a throw inside a function the catch declares does not count", () => {
      expect(
        swallowingTriesIn(
          `async () => { try { await work(); } catch (err) { setTimeout(() => { throw err; }); } }`,
        ),
      ).toEqual([1]);
    });
  });
});
