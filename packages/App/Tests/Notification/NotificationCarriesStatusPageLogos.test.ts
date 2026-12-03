import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import Path from "path";
import ts from "typescript";

/*
 * THE NOTIFICATION SERVICE CARRIES STATUS PAGE LOGOS FROM THE START.
 *
 * MailService reads a status page's logo, to carry it inside an email in
 * place of its address, through a reader it is handed when the
 * notification service starts (MailService.carryStatusPageLogosWith): the
 * read needs the database, which MailService itself never imports, so the
 * tests that send through it stay free of one. Without that one call, every
 * status page email would quietly keep loading its logo from the address -
 * as every MailService test that registers no reader does on purpose. So
 * the call is held here, where the service starts: in its process hooks
 * (NotificationProcessHooks.start, handing StatusPageCarriedLogo.readAddress
 * the address), which NotificationFeatureSet's init starts before it mounts
 * a route - and which a worker starts too, as it runs the jobs without the
 * feature set (#12135).
 */

const NOTIFICATION_DIR: string = Path.resolve(
  __dirname,
  "..",
  "..",
  "FeatureSet",
  "Notification",
);

function parse(fileName: string): ts.SourceFile {
  const filePath: string = Path.join(NOTIFICATION_DIR, fileName);

  return ts.createSourceFile(
    filePath,
    fs.readFileSync(filePath, "utf8"),
    ts.ScriptTarget.Latest,
    true,
    ts.ScriptKind.TS,
  );
}

const indexSource: ts.SourceFile = parse("Index.ts");
const hooksSource: ts.SourceFile = parse("ProcessHooks.ts");

// Every call of `callee` (as written) inside `node`.
const callsOf: (
  node: ts.Node,
  callee: string,
  source: ts.SourceFile,
) => Array<ts.CallExpression> = (
  node: ts.Node,
  callee: string,
  source: ts.SourceFile,
): Array<ts.CallExpression> => {
  const calls: Array<ts.CallExpression> = [];

  const visit: (child: ts.Node) => void = (child: ts.Node): void => {
    if (
      ts.isCallExpression(child) &&
      child.expression.getText(source) === callee
    ) {
      calls.push(child);
    }

    ts.forEachChild(child, visit);
  };

  visit(node);

  return calls;
};

// The function NotificationFeatureSet's init property holds.
const findInit: () => ts.Node | null = (): ts.Node | null => {
  let init: ts.Node | null = null;

  const visit: (node: ts.Node) => void = (node: ts.Node): void => {
    if (
      ts.isPropertyAssignment(node) &&
      node.name.getText(indexSource) === "init" &&
      ts.isVariableDeclaration(node.parent.parent) &&
      node.parent.parent.name.getText(indexSource) === "NotificationFeatureSet"
    ) {
      init = node.initializer;
      return;
    }

    ts.forEachChild(node, visit);
  };

  visit(indexSource);

  return init;
};

// NotificationProcessHooks.start, as ProcessHooks.ts declares it.
const findStart: () => ts.Node | null = (): ts.Node | null => {
  let start: ts.Node | null = null;

  const visit: (node: ts.Node) => void = (node: ts.Node): void => {
    if (
      ts.isMethodDeclaration(node) &&
      node.name.getText(hooksSource) === "start" &&
      ts.isClassDeclaration(node.parent) &&
      node.parent.name?.getText(hooksSource) === "NotificationProcessHooks"
    ) {
      start = node;
      return;
    }

    ts.forEachChild(node, visit);
  };

  visit(hooksSource);

  return start;
};

describe("the notification service, when it starts", () => {
  test("hands MailService the status page logo reader, once", () => {
    const start: ts.Node | null = findStart();

    expect(start).not.toBeNull();

    const registrations: Array<ts.CallExpression> = callsOf(
      start!,
      "MailService.carryStatusPageLogosWith",
      hooksSource,
    );

    expect(registrations).toHaveLength(1);

    // The reader it hands over reads the address it is given.
    const reader: ts.Expression | undefined = registrations[0]!.arguments[0];

    expect(reader && ts.isArrowFunction(reader)).toBe(true);

    const reads: Array<ts.CallExpression> = callsOf(
      reader!,
      "StatusPageCarriedLogo.readAddress",
      hooksSource,
    );

    expect(reads).toHaveLength(1);
    expect(
      reads[0]!.arguments.map((argument: ts.Expression): string => {
        return argument.getText(hooksSource);
      }),
    ).toEqual([
      (reader as ts.ArrowFunction).parameters[0]!.name.getText(hooksSource),
    ]);
  });

  /*
   * The server's own support address (#10941): an account email names it
   * only if the service hands MailService the reader, which reads it from
   * Admin Dashboard > Settings > Help and Support's copy.
   */
  test("hands MailService the server's own support address, once", () => {
    const start: ts.Node | null = findStart();

    expect(start).not.toBeNull();

    const registrations: Array<ts.CallExpression> = callsOf(
      start!,
      "MailService.nameServerSupportAddressWith",
      hooksSource,
    );

    expect(registrations).toHaveLength(1);

    const reader: ts.Expression | undefined = registrations[0]!.arguments[0];

    expect(reader && ts.isArrowFunction(reader)).toBe(true);
    expect(
      callsOf(
        reader!,
        "HelpAndSupportServerSettings.getOwnSupportEmail",
        hooksSource,
      ),
    ).toHaveLength(1);
  });

  test("before any route is mounted, so no email goes out without it", () => {
    const init: ts.Node = findInit()!;
    const hooks: Array<ts.CallExpression> = callsOf(
      init,
      "NotificationProcessHooks.start",
      indexSource,
    );
    const firstMount: ts.CallExpression | undefined = callsOf(
      init,
      "app.use",
      indexSource,
    )[0];

    expect(hooks).toHaveLength(1);
    expect(firstMount).toBeDefined();
    expect(hooks[0]!.getStart(indexSource)).toBeLessThan(
      firstMount!.getStart(indexSource),
    );
  });
});
