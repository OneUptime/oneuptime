import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import ts from "typescript";

/*
 * HOW THE APP STARTS ITS ROLE'S FEATURE SETS (#12135).
 *
 * App/Index.ts reads its role through AppRole, and a process that runs the
 * background jobs without the Notification or Docs feature set - the
 * worker role - installs what those feature sets install besides their
 * routes: Notification's process hooks, without which a push a job sends
 * is never written down for ServerSendingStatus, and the docs reader an AI
 * investigation reads the docs through. The Telemetry feature set opens its
 * gRPC and MQTT listeners only where traffic from outside reaches the
 * process.
 *
 * Read from the source's syntax tree, so a comment cannot satisfy it.
 */

const APP_ROOT: string = path.join(__dirname, "..", "..");
const INDEX_PATH: string = path.join(APP_ROOT, "Index.ts");
const NOTIFICATION_INDEX: string = path.join(
  APP_ROOT,
  "FeatureSet",
  "Notification",
  "Index.ts",
);
const TELEMETRY_INDEX: string = path.join(
  APP_ROOT,
  "FeatureSet",
  "Telemetry",
  "Index.ts",
);
const RUNBOOK_INDEX: string = path.join(
  APP_ROOT,
  "FeatureSet",
  "Runbook",
  "Index.ts",
);

function parse(filePath: string): ts.SourceFile {
  return ts.createSourceFile(
    path.basename(filePath),
    fs.readFileSync(filePath, "utf8"),
    ts.ScriptTarget.Latest,
    true,
    ts.ScriptKind.TS,
  );
}

function nodesOf<T extends ts.Node>(
  root: ts.Node,
  matches: (node: ts.Node) => node is T,
): Array<T> {
  const found: Array<T> = [];

  const visit: (node: ts.Node) => void = (node: ts.Node): void => {
    if (matches(node)) {
      found.push(node);
    }
    ts.forEachChild(node, visit);
  };

  visit(root);

  return found;
}

// Every call of `callee`, as written, inside `root`.
function callsOf(
  root: ts.Node,
  source: ts.SourceFile,
  callee: string,
): Array<ts.CallExpression> {
  return nodesOf(root, ts.isCallExpression).filter(
    (call: ts.CallExpression): boolean => {
      return call.expression.getText(source) === callee;
    },
  );
}

// The `if` whose condition is exactly `condition`, as written.
function ifOn(source: ts.SourceFile, condition: string): ts.IfStatement {
  const found: Array<ts.IfStatement> = nodesOf(source, ts.isIfStatement).filter(
    (statement: ts.IfStatement): boolean => {
      return statement.expression.getText(source) === condition;
    },
  );

  expect({ condition, count: found.length }).toEqual({ condition, count: 1 });

  return found[0]!;
}

describe("App/Index.ts reads its role through AppRole", () => {
  const source: ts.SourceFile = parse(INDEX_PATH);
  const text: string = source.getFullText();

  test("from the process's environment, and nowhere else", () => {
    expect(callsOf(source, source, "AppRole.read")).toHaveLength(1);
    expect(
      callsOf(source, source, "AppRole.read")[0]!.arguments.map(
        (argument: ts.Expression): string => {
          return argument.getText(source);
        },
      ),
    ).toEqual(["process.env"]);

    // No second reading of its own that could disagree with AppRole's.
    expect(text).not.toContain('process.env["APP_ROLE"]');
    expect(text).not.toContain('process.env["ENABLED_FEATURES"]');
  });

  test("and asks it which feature sets to start, and whether ClickHouse may be away", () => {
    expect(
      callsOf(source, source, "AppRole.isFeatureSetEnabled").length,
    ).toBeGreaterThanOrEqual(1);
    expect(
      callsOf(source, source, "AppRole.isClickhouseConnectNonFatal"),
    ).toHaveLength(1);
  });
});

describe("a worker installs what Notification and Docs install besides their routes", () => {
  const source: ts.SourceFile = parse(INDEX_PATH);
  const startJobs: ts.CallExpression = callsOf(
    source,
    source,
    "QueueWorker.startProcessingJobs",
  )[0]!;

  test("Notification's hooks, where the Notification feature set is not started", () => {
    const notification: ts.IfStatement = ifOn(
      source,
      'isFeatureSetEnabled("notification")',
    );

    expect(
      callsOf(notification.thenStatement, source, "NotificationRoutes.init"),
    ).toHaveLength(1);

    const otherwise: ts.Statement | undefined = notification.elseStatement;

    expect(otherwise && ts.isIfStatement(otherwise)).toBe(true);
    expect(
      callsOf(
        (otherwise as ts.IfStatement).expression,
        source,
        "AppRole.needsNotificationHooks",
      ),
    ).toHaveLength(1);
    expect(
      callsOf(
        (otherwise as ts.IfStatement).thenStatement,
        source,
        "NotificationProcessHooks.start",
      ),
    ).toHaveLength(1);

    // Once, in that branch alone.
    expect(
      callsOf(source, source, "NotificationProcessHooks.start"),
    ).toHaveLength(1);
  });

  test("the docs reader, where the Docs feature set is not started", () => {
    const docs: ts.IfStatement = ifOn(source, 'isFeatureSetEnabled("docs")');

    expect(callsOf(docs.thenStatement, source, "DocsRoutes.init")).toHaveLength(
      1,
    );

    const otherwise: ts.Statement | undefined = docs.elseStatement;

    expect(otherwise && ts.isIfStatement(otherwise)).toBe(true);
    expect(
      callsOf(
        (otherwise as ts.IfStatement).expression,
        source,
        "AppRole.needsDocsReader",
      ),
    ).toHaveLength(1);

    const setReader: Array<ts.CallExpression> = callsOf(
      (otherwise as ts.IfStatement).thenStatement,
      source,
      "AIDocsLibrary.setReader",
    );

    expect(setReader).toHaveLength(1);
    expect(setReader[0]!.arguments[0]!.getText(source)).toBe(
      "new DocsAIReader()",
    );
  });

  /*
   * A critical worker (#12914): its jobs create incidents and alerts, which
   * start the runbooks their rules name, and a run is queued only through
   * Runbook's hooks - without them it was failed as it started.
   */
  test("Runbook's hooks, where the Runbook feature set is not started", () => {
    const runbook: ts.IfStatement = ifOn(
      source,
      'isFeatureSetEnabled("runbook")',
    );

    expect(
      callsOf(runbook.thenStatement, source, "RunbookRoutes.init"),
    ).toHaveLength(1);

    const otherwise: ts.Statement | undefined = runbook.elseStatement;

    expect(otherwise && ts.isIfStatement(otherwise)).toBe(true);
    expect(
      callsOf(
        (otherwise as ts.IfStatement).expression,
        source,
        "AppRole.needsRunbookHooks",
      ),
    ).toHaveLength(1);
    expect(
      callsOf(
        (otherwise as ts.IfStatement).thenStatement,
        source,
        "RunbookProcessHooks.start",
      ),
    ).toHaveLength(1);
    expect(callsOf(source, source, "RunbookProcessHooks.start")).toHaveLength(
      1,
    );
  });

  test("before the queue workers take their first job", () => {
    expect(startJobs).toBeDefined();

    for (const call of [
      callsOf(source, source, "NotificationProcessHooks.start")[0]!,
      callsOf(source, source, "AIDocsLibrary.setReader")[0]!,
      callsOf(source, source, "RunbookProcessHooks.start")[0]!,
    ]) {
      expect(call.getStart(source)).toBeLessThan(startJobs.getStart(source));
    }
  });
});

describe("the Runbook feature set starts the same hooks", () => {
  const source: ts.SourceFile = parse(RUNBOOK_INDEX);

  test("once", () => {
    expect(callsOf(source, source, "RunbookProcessHooks.start")).toHaveLength(
      1,
    );
  });

  test("and installs none of them itself, so the two can never drift apart", () => {
    for (const hook of [
      "RunbookRuleEngineService.registerExecutionEnqueuer",
      "RunnerJobServiceClass.registerRunbookStepJobFinishedListener",
    ]) {
      expect({ hook, calls: callsOf(source, source, hook).length }).toEqual({
        hook,
        calls: 0,
      });
    }
  });
});

describe("the Notification feature set starts the same hooks", () => {
  const source: ts.SourceFile = parse(NOTIFICATION_INDEX);

  test("once, before it mounts its first route", () => {
    const starts: Array<ts.CallExpression> = callsOf(
      source,
      source,
      "NotificationProcessHooks.start",
    );

    expect(starts).toHaveLength(1);

    const firstMount: ts.CallExpression | undefined = callsOf(
      source,
      source,
      "app.use",
    )[0];

    expect(firstMount).toBeDefined();
    expect(starts[0]!.getStart(source)).toBeLessThan(
      firstMount!.getStart(source),
    );
  });

  test("and installs none of them itself, so the two can never drift apart", () => {
    for (const hook of [
      "MailService.carryStatusPageLogosWith",
      "MailService.nameServerSupportAddressWith",
      "ServerSendingStatus.startRecordingOutcomes",
      "ServerEmailLogWriter.startWriting",
    ]) {
      expect({ hook, calls: callsOf(source, source, hook).length }).toEqual({
        hook,
        calls: 0,
      });
    }
  });
});

describe("the Telemetry feature set listens on gRPC and MQTT only where traffic reaches it", () => {
  const source: ts.SourceFile = parse(TELEMETRY_INDEX);

  test("through TelemetryListeners, told whether this process receives ingress traffic", () => {
    const starts: Array<ts.CallExpression> = callsOf(
      source,
      source,
      "TelemetryListeners.start",
    );

    expect(starts).toHaveLength(1);

    const options: ts.Expression | undefined = starts[0]!.arguments[0];

    expect(options && ts.isObjectLiteralExpression(options)).toBe(true);

    const properties: Record<string, string> = {};

    for (const property of (options as ts.ObjectLiteralExpression).properties) {
      if (ts.isPropertyAssignment(property)) {
        properties[property.name.getText(source)] =
          property.initializer.getText(source);
      } else if (ts.isShorthandPropertyAssignment(property)) {
        properties[property.name.getText(source)] =
          property.name.getText(source);
      }
    }

    expect(properties).toEqual({
      receivesIngressTraffic: "ReceivesIngressTraffic",
      startGrpcServer: "startGrpcServer",
      startMqttServer: "startMqttServer",
    });
  });

  test("and never starts either listener itself", () => {
    expect(callsOf(source, source, "startGrpcServer")).toHaveLength(0);
    expect(callsOf(source, source, "startMqttServer")).toHaveLength(0);
  });

  test("awaiting it, so a listener that fails to start fails the feature set", () => {
    const start: ts.CallExpression = callsOf(
      source,
      source,
      "TelemetryListeners.start",
    )[0]!;

    expect(ts.isAwaitExpression(start.parent)).toBe(true);
  });
});
