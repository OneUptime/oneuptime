import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import ts from "typescript";
import { listProductFiles } from "../../Helpers/CodeScanning";
import { REPOSITORY_DIRECTORY } from "../../Helpers/TagStripScan";

/*
 * ONLY THE PROJECT'S ROLLUP JOB ROLLS A NETWORK SITE UP (#12526).
 *
 * A rollup reads its site - the status it shows and the alert it has open -
 * then the devices under it, and writes what changed: a timeline row, an
 * alert opened or resolved. Two rollups of one site at once both read the
 * old status, and both wrote the transition: two timeline rows for one
 * change, or a second alert that took the site's currentActiveAlertId from
 * the first, which then never resolved. A monitor's status change marks its
 * sites due for the project's rollup job, one job at a time per project
 * (NetworkSiteRollupQueue, #12355); every other change - a device added,
 * moved or stamped again, a site moved or deleted, a rollup policy edited,
 * a maintenance window starting or ending, the stale-rollup sweep - rolled
 * its sites up where it happened, beside that job.
 *
 * Now they all ask NetworkSiteService.requestRollupsForSitesAndAncestors,
 * which marks the sites due, and the project's job rolls them up. This
 * reads every file of the product (packages and ee; tests left out) and
 * lists each use of the methods that roll a site up, by its file and the
 * function it is in. They are used where ALLOWED_USES says and nowhere
 * else: the job, the walk it runs, and the two places that roll sites up
 * themselves when they cannot be marked (no Valkey, or the queue cannot
 * take the job). A new change to what a site rolls up asks
 * requestRollupsForSitesAndAncestors.
 */

// The methods that roll sites up, and the functions that may use each, by file.
const ALLOWED_USES: Readonly<Record<string, ReadonlyArray<string>>> = {
  recomputeRollupForSite: [
    // The walk the job runs: each due site and each site above it, once.
    "packages/Common/Server/Services/NetworkSiteService.ts recomputeRollupsForSitesAndAncestors",
    // The stale sweep, for a project whose sites cannot be marked due.
    "packages/App/FeatureSet/Workers/Jobs/NetworkSite/RecomputeStaleRollups.ts RunCron(...)",
  ],
  recomputeRollupsForSitesAndAncestors: [
    // The project's rollup job.
    "packages/Common/Server/Services/NetworkSiteService.ts recomputeDueRollups",
    // Sites that cannot be marked due are rolled up where they changed.
    "packages/Common/Server/Services/NetworkSiteService.ts requestRollupsForSitesAndAncestors",
  ],
  recomputeDueRollups: [
    // The Worker runs the project's job.
    "packages/App/FeatureSet/Workers/Jobs/NetworkSite/RecomputeDueRollups.ts recomputeDueNetworkSiteRollups",
  ],
};

const ROLLUP_METHODS: ReadonlyArray<string> = Object.keys(ALLOWED_USES);

const TYPESCRIPT_FILE: RegExp = /\.tsx?$/;
const DECLARATION_FILE: RegExp = /\.d\.ts$/;

// The name a node has as a function: a method's, a function's, or the variable or property it is held in.
function nameOf(node: ts.Node): string | null {
  if (
    (ts.isMethodDeclaration(node) ||
      ts.isFunctionDeclaration(node) ||
      ts.isGetAccessorDeclaration(node) ||
      ts.isSetAccessorDeclaration(node)) &&
    node.name
  ) {
    return node.name.getText();
  }

  if (ts.isConstructorDeclaration(node)) {
    return "constructor";
  }

  if (ts.isArrowFunction(node) || ts.isFunctionExpression(node)) {
    const parent: ts.Node = node.parent;

    if (
      (ts.isVariableDeclaration(parent) ||
        ts.isPropertyAssignment(parent) ||
        ts.isPropertyDeclaration(parent)) &&
      parent.name
    ) {
      return parent.name.getText();
    }

    // A callback: named by the call it is handed to.
    if (ts.isCallExpression(parent)) {
      return `${parent.expression.getText()}(...)`;
    }
  }

  return null;
}

// The function a node is in, by its name; "(module)" outside every function.
function functionAround(node: ts.Node): string {
  for (
    let current: ts.Node | undefined = node.parent;
    current;
    current = current.parent
  ) {
    const name: string | null = nameOf(current);

    if (name) {
      return name;
    }
  }

  return "(module)";
}

/*
 * Each use of a method that rolls sites up in a file of code: a call, or the
 * method read to be called later. "method file function", one a use.
 */
function findRollupUses(file: string, text: string): Array<string> {
  if (
    !ROLLUP_METHODS.some((method: string): boolean => {
      return text.includes(method);
    })
  ) {
    return [];
  }

  const source: ts.SourceFile = ts.createSourceFile(
    file,
    text,
    ts.ScriptTarget.Latest,
    true,
    file.endsWith(".tsx") ? ts.ScriptKind.TSX : ts.ScriptKind.TS,
  );
  const uses: Array<string> = [];

  const visit: (node: ts.Node) => void = (node: ts.Node): void => {
    const name: string | null = ts.isPropertyAccessExpression(node)
      ? node.name.text
      : ts.isElementAccessExpression(node) &&
          ts.isStringLiteralLike(node.argumentExpression)
        ? node.argumentExpression.text
        : null;

    if (name && ROLLUP_METHODS.includes(name)) {
      uses.push(`${name} ${file} ${functionAround(node)}`);
    }

    ts.forEachChild(node, visit);
  };

  visit(source);

  return uses;
}

// Lines of code, as a file.
function code(...lines: Array<string>): string {
  return lines.join("\n");
}

describe("the uses this guard finds", () => {
  test("a call through the service or this, a method read to be called later, and a callback named by its call", () => {
    expect(
      findRollupUses(
        "packages/Example/Service.ts",
        code(
          "class Service {",
          "  public async onChange(siteId: ObjectID): Promise<void> {",
          "    await this.recomputeRollupForSite(siteId);",
          "  }",
          "  public later = async (): Promise<void> => {",
          "    const roll = NetworkSiteService.recomputeRollupsForSitesAndAncestors;",
          "    await NetworkSiteService['recomputeDueRollups']({ projectId });",
          "  };",
          "}",
          "RunCron('Sweep', {}, async () => {",
          "  await NetworkSiteService.recomputeRollupForSite(site.id);",
          "});",
        ),
      ),
    ).toEqual([
      "recomputeRollupForSite packages/Example/Service.ts onChange",
      "recomputeRollupsForSitesAndAncestors packages/Example/Service.ts later",
      "recomputeDueRollups packages/Example/Service.ts later",
      "recomputeRollupForSite packages/Example/Service.ts RunCron(...)",
    ]);
  });

  test("not a method's declaration, a comment, or a string that names it", () => {
    expect(
      findRollupUses(
        "packages/Example/Service.ts",
        code(
          "class Service {",
          "  // Calls this.recomputeRollupForSite(siteId) for each.",
          "  public async recomputeRollupForSite(siteId: ObjectID): Promise<void> {",
          "    logger.error(`NetworkSiteService.recomputeRollupsForSitesAndAncestors: failed`);",
          "    jest.spyOn(NetworkSiteService, 'recomputeDueRollups');",
          "  }",
          "}",
        ),
      ),
    ).toEqual([]);
  });
});

describe("only the project's rollup job rolls a network site up", () => {
  test("the methods that roll sites up are used by the job, the walk it runs, and the two places that cannot mark sites due, and nowhere else", () => {
    const uses: Array<string> = [];

    for (const file of listProductFiles(REPOSITORY_DIRECTORY, [
      "packages",
      "ee",
    ])) {
      if (!TYPESCRIPT_FILE.test(file) || DECLARATION_FILE.test(file)) {
        continue;
      }

      uses.push(
        ...findRollupUses(
          file,
          fs.readFileSync(path.join(REPOSITORY_DIRECTORY, file), "utf8"),
        ),
      );
    }

    const allowed: Array<string> = Object.entries(ALLOWED_USES).flatMap(
      ([method, callers]: [string, ReadonlyArray<string>]): Array<string> => {
        return callers.map((caller: string): string => {
          return `${method} ${caller}`;
        });
      },
    );

    /*
     * A use not listed: mark the sites due instead, with
     * NetworkSiteService.requestRollupsForSitesAndAncestors. A listed use
     * gone: take it off the list.
     */
    expect(Array.from(new Set(uses)).sort()).toEqual(allowed.sort());
  }, 300000);
});
