import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * GUARD: the caches that keep their entries by generation - the status page
 * overview and the on-call calendar feeds - take their generations from
 * CacheGenerations, and keep none of their own. Two copies of the scheme
 * had drifted apart: one read Redis first and its own memory only while
 * Redis failed, so a purge whose write did not reach Redis was ignored in
 * the very process that made it as soon as Redis answered again. One copy
 * keeps the failure cases in one place, with one set of tests
 * (CacheGenerations.test.ts).
 */

const COMMON_DIR: string = path.resolve(__dirname, "../../..");
const REPO_DIR: string = path.resolve(COMMON_DIR, "../..");

const HELPER: string = "Server/Infrastructure/CacheGenerations.ts";

// An import of the helper, from wherever the importing file sits.
const IMPORTS_HELPER: RegExp =
  /from "[./]*(Infrastructure\/)?CacheGenerations"/;

// The caches that keep entries by generation, relative to packages/Common.
const GENERATION_CACHES: ReadonlyArray<string> = [
  "Server/Utils/StatusPage/StatusPageOverviewCache.ts",
  "Server/Infrastructure/OnCallCalendarFeedCache.ts",
  // Every API key's cached permissions, by project.
  "Server/Services/ApiKeyPermissionService.ts",
  // What was merged into each exception, by project.
  "Server/Services/TelemetryExceptionService.ts",
  // Each project's incident states and alert states.
  "Server/Utils/Database/ProjectStateListCache.ts",
  // The on-call policies each person is on duty for, by project.
  "Server/Utils/OnCall/OnDutyPoliciesCache.ts",
  // What each project uses, for the products menu's "Not set up" (#7465).
  "Server/Utils/ProjectProducts/ProjectUsageCache.ts",
  /*
   * Each ingestion key as it is now, for a connected MQTT session (#8147),
   * and as its secret resolves it for HTTP and gRPC ingest (#8370).
   */
  "Server/Services/TelemetryIngestionKeyService.ts",
  // Each IoT device credential, for the MQTT broker's every publish (#8371).
  "Server/Services/IoTDeviceCredentialService.ts",
  // Each project's rules, for every incident and alert created (#6085).
  "Server/Utils/Rules/RuleSetCache.ts",
  // Public dashboard access rules, view config, SEO, overview, images, and snapped widget queries (#11750).
  "Server/Utils/Dashboard/DashboardReadCache.ts",
  // MetricType catalog metadata per project, used by telemetry monitor evaluations (#11746).
  "Server/Services/MetricTypeService.ts",
  // Monitor evaluation configuration snapshot per monitor, invalidated on config edits (#11746).
  "Server/Utils/Monitor/MonitorEvaluationConfigCache.ts",
  // Active scheduled maintenance windows per project for monitor suppression checks (#11746).
  "Server/Utils/Monitor/MonitorMaintenanceSuppression.ts",
  // Cached GlobalConfig notification provider credentials (SMTP, SendGrid, SES, Mailgun, Postmark, Resend, Twilio, Meta WhatsApp, Telegram) (#12031).
  "Server/Utils/Notification/NotificationGlobalConfigCacheGeneration.ts",
  // The lengths of the address ranges each threat intel feed holds, by project, for the feed's checks (#12239).
  "Server/Services/ThreatIntelIndicatorService.ts",
  // Each project's Data Observability catalog, for OpenLineage events and sync webhooks (#12282).
  "Server/Utils/DataObservability/ProjectCatalogCache.ts",
  // What each probe's SNMPv3 trap receiver users are read from, for the receiver's asks (#12308).
  "Server/Utils/Monitor/SnmpTrapReceiverUsersGeneration.ts",
  // Whose telemetry pipelines, drop filters, scrub rules, metric rules and LLM prices changed, for every ingest server (#12534).
  "Server/Utils/Telemetry/TelemetryConfigVersions.ts",
];

/*
 * Code that takes only a fresh, unpredictable token from the helper
 * (CacheGenerations.newToken), keeping no cache by its generations: each
 * named with what it uses the token for.
 */
const TOKEN_USERS: Readonly<Record<string, string>> = {
  /*
   * Which triggers each project's workflows listen to (#8861), kept in Redis
   * alone under a token of the project's - read and written there, never
   * per process.
   */
  "Server/Utils/Workflow/WorkflowListeners.ts": "a project's workflow change",
};

// Pieces of the scheme that live in CacheGenerations alone.
const SCHEME_PIECES: ReadonlyArray<{ name: string; pattern: RegExp }> = [
  { name: "the outage marker", pattern: /UNREACHABLE_GENERATION/ },
  { name: "a remembered shared generation", pattern: /sharedGenerations?\b/ },
  {
    name: "a generation kept in memory",
    pattern: /memoryGenerations?\b|generations\s*:\s*InMemoryTTLCache/,
  },
  {
    name: "a generation token of its own",
    pattern: /randomBytes\(\s*6\s*\)/,
  },
  {
    name: "a generation read from or written to Redis",
    pattern: /GlobalCache\.(getString|setString)\([^;]*[gG]eneration/,
  },
];

function read(relativePath: string): string {
  return fs.readFileSync(path.join(COMMON_DIR, relativePath), "utf8");
}

// Every .ts file under a directory, but node_modules.
function sourceFiles(directory: string): Array<string> {
  const files: Array<string> = [];

  if (!fs.existsSync(directory)) {
    return files;
  }

  for (const entry of fs.readdirSync(directory, { withFileTypes: true })) {
    if (entry.name === "node_modules" || entry.name.startsWith(".")) {
      continue;
    }

    const fullPath: string = path.join(directory, entry.name);

    if (entry.isDirectory()) {
      files.push(...sourceFiles(fullPath));
    } else if (entry.name.endsWith(".ts") || entry.name.endsWith(".tsx")) {
      files.push(fullPath);
    }
  }

  return files;
}

describe("GUARD: caches kept by generation use CacheGenerations", () => {
  test.each(GENERATION_CACHES)(
    "%s takes its generations from one CacheGenerations",
    (cache: string) => {
      const source: string = read(cache);

      expect(source).toMatch(
        /import CacheGenerations(, \{[^}]*\})? from "[./]*(Infrastructure\/)?CacheGenerations";/,
      );
      expect(source.match(/new CacheGenerations\(\{/g)).toHaveLength(1);
      // Read and started through it.
      expect(source).toMatch(/generations\.get\(/);
      expect(source).toMatch(/generations\.bump\(/);
    },
  );

  test.each(
    GENERATION_CACHES.flatMap((cache: string) => {
      return SCHEME_PIECES.map((piece: { name: string; pattern: RegExp }) => {
        return { cache, ...piece };
      });
    }),
  )(
    "$cache keeps no copy of the scheme: $name",
    ({ cache, pattern }: { cache: string; pattern: RegExp }) => {
      expect(read(cache)).not.toMatch(pattern);
    },
  );

  test("no other server code keeps a copy of the scheme", () => {
    const copies: Array<string> = [];

    for (const directory of [
      path.join(COMMON_DIR, "Server"),
      path.join(REPO_DIR, "packages", "App", "FeatureSet"),
      path.join(REPO_DIR, "ee", "Server"),
    ]) {
      for (const file of sourceFiles(directory)) {
        if (file === path.join(COMMON_DIR, HELPER)) {
          continue;
        }

        const source: string = fs.readFileSync(file, "utf8");

        for (const piece of SCHEME_PIECES.slice(0, 3)) {
          if (piece.pattern.test(source)) {
            copies.push(`${path.relative(REPO_DIR, file)}: ${piece.name}`);
          }
        }
      }
    }

    expect(copies).toEqual([]);
  });

  test("the helper is used by exactly the caches named here", () => {
    const users: Array<string> = sourceFiles(path.join(COMMON_DIR, "Server"))
      .filter((file: string): boolean => {
        return (
          file !== path.join(COMMON_DIR, HELPER) &&
          IMPORTS_HELPER.test(fs.readFileSync(file, "utf8"))
        );
      })
      .map((file: string): string => {
        return path.relative(COMMON_DIR, file);
      })
      .sort();

    // A new cache kept by generation is named above, and held to the same.
    expect(users).toEqual(
      [...GENERATION_CACHES, ...Object.keys(TOKEN_USERS)].sort(),
    );
  });

  test.each(Object.keys(TOKEN_USERS))(
    "%s takes only tokens from the helper, and keeps no generations of its own in memory",
    (user: string) => {
      const source: string = read(user);

      expect(source).not.toMatch(/new CacheGenerations\(/);
      expect(source.replace(/CacheGenerations\.newToken\(\)/g, "")).not.toMatch(
        /CacheGenerations\./,
      );

      for (const piece of SCHEME_PIECES.slice(0, 3)) {
        expect(source).not.toMatch(piece.pattern);
      }
    },
  );
});
