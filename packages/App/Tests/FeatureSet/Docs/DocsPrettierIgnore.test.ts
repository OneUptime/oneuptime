import { describe, expect, it } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * Docs pages under packages/App/FeatureSet/Docs/Content use OneUptime's own
 * Markdown extensions (containers like `:::cards`/`:::steps`/`:::tabs`,
 * GitHub-style callouts like `> [!WARNING]`, and code samples with `{{...}}`
 * placeholders). Prettier's Markdown formatter rewrites those in ways the
 * docs renderer cannot read (#7869), so the root `.prettierignore` must keep
 * every docs content page ignored.
 */

const REPO_ROOT: string = path.resolve(__dirname, "..", "..", "..", "..", "..");
const PRETTIER_IGNORE_PATH: string = path.join(REPO_ROOT, ".prettierignore");
const DOCS_CONTENT_GLOB: string =
  "packages/App/FeatureSet/Docs/Content/**/*.md";

describe("Prettier ignores docs content pages", () => {
  it("lists packages/App/FeatureSet/Docs/Content/**/*.md in the root .prettierignore", () => {
    const lines: Array<string> = fs
      .readFileSync(PRETTIER_IGNORE_PATH, "utf8")
      .split(/\r?\n/)
      .map((line: string): string => {
        return line.trim();
      })
      .filter((line: string): boolean => {
        return line.length > 0 && !line.startsWith("#");
      });

    expect(lines).toContain(DOCS_CONTENT_GLOB);
  });
});
