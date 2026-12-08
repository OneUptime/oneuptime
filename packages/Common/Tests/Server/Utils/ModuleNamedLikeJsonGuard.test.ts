import { listProductFiles } from "../../Helpers/CodeScanning";
import { REPOSITORY_DIRECTORY } from "../../Helpers/TagStripScan";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * A MODULE NEVER SHARES ITS NAME WITH A JSON FILE BESIDE IT.
 *
 * The servers run under ts-node in development (npm run dev: nodemon's
 * `node -r ts-node/register/transpile-only Index.ts`), and so do the
 * scripts (npm run benchmark, the generators). Node looks an import up by
 * trying its name with each extension in the order they were registered:
 * .js, .json, .node, and only then ts-node's .ts and .tsx. So beside
 * SecretPatterns.json, an import of "./SecretPatterns" was given the JSON,
 * which has none of the module's functions: McpClosedLoopEvent calls
 * getStatementSecretPatterns as it loads, and every process that loaded it
 * under ts-node stopped with "getStatementSecretPatterns is not a function"
 * (the Runner's benchmark, on the 18.5.0 release pull request). Jest and
 * tsc try .ts first, so no test and no compile saw it, and the images run
 * the compiled .js, which comes before .json.
 *
 * So product code names a module apart from the JSON beside it:
 * SecretPatternRules.ts reads SecretPatterns.json, and
 * DashboardPageProductCatalog.ts reads DashboardPageProducts.json. Tests
 * run under Jest alone, so its helpers are not held to this.
 */

const MODULE_FILE: RegExp = /\.tsx?$/;
const DECLARATION_FILE: RegExp = /\.d\.ts$/;

const MODULES: Array<string> = listProductFiles().filter(
  (file: string): boolean => {
    return MODULE_FILE.test(file) && !DECLARATION_FILE.test(file);
  },
);

describe("a module beside a JSON file", () => {
  test("the scan reads the product code", () => {
    // Many: a scan that read nothing would pass otherwise.
    expect(MODULES.length).toBeGreaterThan(1000);
    expect(MODULES).toContain(
      "packages/Common/Server/Utils/SecretPatternRules.ts",
    );
  });

  test("has a name of its own, so an import of its name gets the module", () => {
    const namedLikeJson: Array<string> = MODULES.filter(
      (file: string): boolean => {
        return fs.existsSync(
          path.join(REPOSITORY_DIRECTORY, file.replace(MODULE_FILE, ".json")),
        );
      },
    );

    expect(namedLikeJson).toEqual([]);
  });
});
