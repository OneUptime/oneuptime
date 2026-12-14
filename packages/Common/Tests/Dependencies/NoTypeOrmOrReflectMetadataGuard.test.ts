import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

const COMMON_ROOT: string = path.resolve(__dirname, "..", "..");
const SOURCE_DIRS: ReadonlyArray<string> = ["Models", "Types", "UI", "Utils"];
const FORBIDDEN_IMPORT: RegExp =
  /(?:from\s+["'](?:typeorm(?:\/[^"']*)?|reflect-metadata)["']|import\s+["']reflect-metadata["']|require\(\s*["'](?:typeorm(?:\/[^"']*)?|reflect-metadata)["']\s*\))/;
const SOURCE_FILE: RegExp = /\.(ts|tsx|js|jsx|mjs|cjs)$/;

function walk(dir: string, out: Array<string> = []): Array<string> {
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    if (entry.name === "node_modules" || entry.name === "build") {
      continue;
    }

    const fullPath: string = path.join(dir, entry.name);

    if (entry.isDirectory()) {
      walk(fullPath, out);
    } else if (SOURCE_FILE.test(entry.name)) {
      out.push(fullPath);
    }
  }

  return out;
}

describe("NoTypeOrmOrReflectMetadataGuard", () => {
  test("no module under Common/{Models,Types,UI,Utils} imports typeorm or reflect-metadata", () => {
    const offenders: Array<string> = [];

    for (const dir of SOURCE_DIRS) {
      const root: string = path.join(COMMON_ROOT, dir);

      if (!fs.existsSync(root)) {
        continue;
      }

      for (const file of walk(root)) {
        const content: string = fs.readFileSync(file, "utf8");

        if (FORBIDDEN_IMPORT.test(content)) {
          offenders.push(path.relative(COMMON_ROOT, file));
        }
      }
    }

    expect(offenders).toEqual([]);
  });

  test("packages/Common/package.json does not depend on typeorm, typeorm-extension, or reflect-metadata", () => {
    const pkg: {
      dependencies?: Record<string, string>;
      devDependencies?: Record<string, string>;
    } = JSON.parse(
      fs.readFileSync(path.join(COMMON_ROOT, "package.json"), "utf8"),
    ) as {
      dependencies?: Record<string, string>;
      devDependencies?: Record<string, string>;
    };

    for (const forbidden of [
      "typeorm",
      "typeorm-extension",
      "reflect-metadata",
    ]) {
      expect(pkg.dependencies?.[forbidden]).toBeUndefined();
      expect(pkg.devDependencies?.[forbidden]).toBeUndefined();
    }
  });
});
