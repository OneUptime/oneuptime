import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import {
  AffectedRange,
  dependentsOf,
  isInAffectedRange,
  isVersionAtLeast,
  LockedCopy,
  lockedCopies,
  PackageJson,
  PackageLock,
  PackageLockEntry,
  rangeFloor,
  readPackageJson,
  readPackageLock,
  resolvedCopy,
} from "../Helpers/PackageLock";

/*
 * COMMON RUNS MONGODB DRIVER 7: GHSA-qmhq-mh7j-xr7c.
 *
 * "MongoDB Node.js driver SRV validation can redirect database traffic
 * outside the expected domain": every driver from 3.3.3 up to 7.8.0 is
 * affected, and no 6.x has the fix. Data Observability reads a project's
 * MongoDB data stores with the driver
 * (Server/Utils/DataObservability/TableHealthCollector.ts), so Common takes
 * 7.10.0, as agents/ResourceAIAgent does. It is past GHSA-77w5-j825-v4qm
 * (6.11.0 up to 6.22.0, and 7.0.0 up to 7.8.0) too.
 *
 * typeorm 0.3 (0.3.31, the latest) asks for mongodb ^5.8.0 || ^6.0.0, as an
 * optional peer: it loads the driver only for a data source of type
 * "mongodb", and OneUptime's data sources are PostgreSQL. npm 12, which the
 * images' npm ci runs, refuses a tree whose driver is outside that range
 * (ERESOLVE), so package.json overrides typeorm's mongodb with Common's own
 * ("typeorm": { "mongodb": "$mongodb" }), as it does botbuilder's zod.
 * typeorm 1.x asks for driver 7 itself: on it, the override can go.
 *
 * So Common's audit exception for the advisory is gone
 * (Scripts/Security/npm-audit-exceptions.json), and these keep it so: one
 * driver in Common's lock, outside both advisories, the one every package
 * that asks for mongodb loads.
 */

const COMMON_DIRECTORY: string = path.resolve(__dirname, "..", "..");
const FIXED_IN: string = "7.8.0";

// The advisories' ranges, from the version each was introduced in to the one that fixed it.
const AFFECTED: Array<AffectedRange> = [
  // GHSA-qmhq-mh7j-xr7c.
  { introduced: "3.3.3", fixed: FIXED_IN },
  // GHSA-77w5-j825-v4qm, in both lines.
  { introduced: "6.11.0", fixed: "6.22.0" },
  { introduced: "7.0.0", fixed: FIXED_IN },
];

// What typeorm 0.3 asks for: the range the override stands in for.
const TYPEORM_RANGE: string = "^5.8.0 || ^6.0.0";

const lock: PackageLock = readPackageLock(COMMON_DIRECTORY);
const packageJson: PackageJson = readPackageJson(COMMON_DIRECTORY);

describe("Common's MongoDB driver", () => {
  test(`the lock installs one driver, ${FIXED_IN} or later, outside both advisories`, () => {
    const copies: Array<LockedCopy> = lockedCopies(lock, "mongodb");

    expect(
      copies.map((copy: LockedCopy): string => {
        return copy.path;
      }),
    ).toEqual(["node_modules/mongodb"]);
    expect(isVersionAtLeast(copies[0]!.version, FIXED_IN)).toBe(true);
    expect(
      AFFECTED.filter((range: AffectedRange): boolean => {
        return isInAffectedRange(copies[0]!.version, range);
      }),
    ).toEqual([]);
  });

  test(`Common asks for driver 7, at ${FIXED_IN} or later`, () => {
    const range: string | undefined = packageJson.dependencies?.["mongodb"];

    expect(range).toBeDefined();
    expect(rangeFloor(range as string).startsWith("7.")).toBe(true);
    expect(isVersionAtLeast(rangeFloor(range as string), FIXED_IN)).toBe(true);
  });

  test("every package that asks for mongodb loads that one", () => {
    const dependents: Array<{ path: string; range: string }> = dependentsOf(
      lock,
      "mongodb",
    );

    // Common itself, and typeorm's optional peer.
    expect(
      dependents.map((dependent: { path: string; range: string }): string => {
        return dependent.path;
      }),
    ).toEqual(["", "node_modules/typeorm"]);

    for (const dependent of dependents) {
      expect({
        dependent: dependent.path,
        loads: resolvedCopy(lock, dependent.path, "mongodb")?.path,
      }).toEqual({ dependent: dependent.path, loads: "node_modules/mongodb" });
    }
  });

  test("typeorm still asks for driver 5 or 6, as an optional peer, so the override is still needed", () => {
    // When typeorm asks for driver 7 itself (typeorm 1.x does), drop the "typeorm" override.
    const typeorm: PackageLockEntry | undefined =
      lock.packages["node_modules/typeorm"];

    expect(typeorm?.version?.startsWith("0.3.")).toBe(true);
    expect(typeorm?.peerDependencies?.["mongodb"]).toBe(TYPEORM_RANGE);
    expect(typeorm?.peerDependenciesMeta?.["mongodb"]?.optional).toBe(true);
    expect(typeorm?.dependencies?.["mongodb"]).toBeUndefined();
    expect(
      (packageJson.overrides?.["typeorm"] as Record<string, string>)?.[
        "mongodb"
      ],
    ).toBe("$mongodb");
    // Scoped to typeorm: nothing else in the tree has its mongodb replaced.
    expect(packageJson.overrides).not.toHaveProperty("mongodb");
  });

  test("what is installed is what the lock says", () => {
    const installed: string = path.join(
      COMMON_DIRECTORY,
      "node_modules",
      "mongodb",
      "package.json",
    );

    expect(fs.existsSync(installed)).toBe(true);
    expect(
      (JSON.parse(fs.readFileSync(installed, "utf8")) as PackageJson).version,
    ).toBe(lock.packages["node_modules/mongodb"]?.version);
  });
});
