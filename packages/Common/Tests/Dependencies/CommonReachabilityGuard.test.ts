import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import ts from "typescript";

/*
 * EVERY PRODUCTION FILE IN packages/Common IS REACHED BY LIVE CODE (#20762, #13760).
 *
 * After the Rust cutover removed the legacy Node backend, hundreds of backend-only
 * TypeScript modules stayed behind under packages/Common with only unit tests
 * importing them. This guard walks the TypeScript/JavaScript import graph from
 * every non-test entrypoint across the repository (frontends, MobileApp, SDK,
 * BrowserRunner, E2E, Scripts, HelmChart, ee, agents, Docs, and Common's own
 * build/i18n/static entrypoints) and fails if a production file under
 * packages/Common is unreachable from non-test code and not in the explicit
 * allowlist below.
 */

const REPOSITORY_ROOT: string = path.resolve(__dirname, "../../../..");
const COMMON_ROOT: string = path.join(REPOSITORY_ROOT, "packages", "Common");
const ENTERPRISE_PRESENT: boolean = fs.existsSync(
  path.join(REPOSITORY_ROOT, "ee"),
);

const CODE_EXTENSIONS: ReadonlySet<string> = new Set([
  ".ts",
  ".tsx",
  ".js",
  ".jsx",
  ".mjs",
  ".cjs",
]);

const SKIP_DIRS: ReadonlySet<string> = new Set([
  "node_modules",
  ".git",
  "dist",
  "build",
  "target",
  "coverage",
  ".next",
  "out",
  "build-esbuild",
]);

const ENTRYPOINT_ROOTS: ReadonlyArray<string> = [
  "packages",
  "Scripts",
  "HelmChart",
  "ee",
  "agents",
  "Docs",
];

const INFRA_COMMON_FILES: ReadonlySet<string> = new Set([
  "packages/Common/UI/esbuild-locale-areas.js",
  "packages/Common/UI/esbuild-mermaid.js",
  "packages/Common/UI/esbuild-precompress.js",
  "packages/Common/UI/index.d.ts",
  "packages/Common/UI/BufferInBrowser.ts",
  "packages/Common/jest.live.config.js",
]);

const SERVER_LOCALES_PATH_PATTERN: RegExp = /"(packages\/Common\/[^"]+\.ts)"/g;

/*
 * Production files in packages/Common that are intentionally kept even though
 * no non-test TypeScript/JavaScript module imports them directly (for example:
 * dynamic Rust codegen sources, i18n string-extraction sources, cross-surface
 * contract catalogs, and database/analytics schema modules deferred to #13763).
 *
 * Every entry is checked to still exist and still be unreachable so this list
 * stays tight as files are removed or wired into live code.
 */
const ALLOWED_UNREACHABLE_COMMON_FILES: Readonly<Record<string, string>> = {
  // Dynamic Rust codegen / fixture generators:
  "packages/Common/Types/Cloud/AwsDocumentedMetricUnits.ts":
    "Read by Scripts/RustCodegen/GenerateCloudReadCatalog.js",
  "packages/Common/Types/Cloud/CloudReadingKeys.ts":
    "Read by Scripts/RustCodegen/GenerateCloudHealthCatalog.js",
  "packages/Common/Types/SelfMonitoring/SelfMonitoringAlertRules.ts":
    "Source of truth for rust/crates/ou-admin/src/admin_self_monitoring/starter_monitors.json (RustStarterMonitors.test.ts)",
  "packages/Common/Types/Workflow/ComponentCatalogForServer.ts":
    "Read by Scripts/RustCodegen/GenerateWorkflowComponentCatalog.js",
  "packages/Common/Types/Workflow/WorkflowTemplatesForServer.ts":
    "Read by Scripts/RustCodegen/GenerateWorkflowTemplateGraphs.js",

  // Dynamic i18n extraction sources (scanned by Common/Scripts/I18n/ExtractStrings.ts):
  "packages/Common/Types/Email/SmtpTestFailure.ts":
    "Dashboard i18n translation key source scanned by ExtractStrings.ts",
  "packages/Common/Types/Monitor/CriteriaFilterTerms.ts":
    "Dashboard i18n translation key source scanned by ExtractStrings.ts",
  "packages/Common/Types/NotificationDelivery/NotificationDeliveryReason.ts":
    "Dashboard i18n translation key source scanned by ExtractStrings.ts",
  "packages/Common/Types/SecurityBlocklist/CloudWafReasons.ts":
    "Dashboard i18n translation key source scanned by ExtractStrings.ts",
  "packages/Common/Types/UserNotification/ChannelVerificationMessages.ts":
    "Dashboard i18n translation key source scanned by ExtractStrings.ts",

  // Cross-surface contract & EE catalogs:
  "packages/Common/Types/EnterpriseLicense/EnterpriseFeature.ts":
    "Enterprise feature catalog verified by ee/Rust/ou-ee/tests/license_customer_emails.rs and ee/Tests/UI/",
  "packages/Common/Types/ProviderLogo/AllProviderLogoMarks.ts":
    "Provider logo mark registry verified by ProviderLogosGuard.test.ts",

  // Database/Analytics models & schema helpers deferred to #13763:
  "packages/Common/Models/AnalyticsModels/MutableMetric.ts":
    "Analytics model retained until #13763 removes Common/Models",
  "packages/Common/Models/AnalyticsModels/ProfileStack.ts":
    "Analytics model retained until #13763 removes Common/Models",
  "packages/Common/Models/AnalyticsModels/ScrubRuleValueCount.ts":
    "Analytics model retained until #13763 removes Common/Models",
  "packages/Common/Models/AnalyticsModels/SecurityAddressVault.ts":
    "Analytics model retained until #13763 removes Common/Models",
  "packages/Common/Models/AnalyticsModels/SecurityUserVault.ts":
    "Analytics model retained until #13763 removes Common/Models",
  "packages/Common/Types/BaseDatabase/SortNulls.ts":
    "Database query type retained until #13763 removes Common/Models",
  "packages/Common/Types/Database/AccessControl/AccountDateColumns.ts":
    "Database access-control metadata retained until #13763 removes Common/Models",
  "packages/Common/Utils/Schema/AnalyticsModelSchema.ts":
    "Model schema helper retained until #13763 removes Common/Models",
  "packages/Common/Utils/Schema/BaseSchema.ts":
    "Model schema helper retained until #13763 removes Common/Models",
  "packages/Common/Utils/Schema/ModelSchema.ts":
    "Model schema helper retained until #13763 removes Common/Models",
  "packages/Common/Utils/Schema/SchemaFields.ts":
    "Model schema helper retained until #13763 removes Common/Models",
  "packages/Common/Utils/Schema/TypeSchemas.ts":
    "Model schema helper retained until #13763 removes Common/Models",
};

/*
 * Production files in packages/Common that are imported only by Enterprise
 * Edition code under ee/. The core Common Test workflow deletes ee/ before
 * running ("Core is the Community Edition by construction"), so these files
 * appear unreachable there while remaining live whenever ee/ is present.
 *
 * When ee/ is present, every entry below is asserted to be reachable with ee/
 * and unreachable without ee/ so this list stays exact.
 */
const EE_ONLY_COMMON_FILES: Readonly<Record<string, string>> = {
  "packages/Common/Types/AuditLog/AuditLogActionLabel.ts":
    "Imported by ee/Dashboard/AuditLogs",
  "packages/Common/Types/AuditLog/AuditLogHiddenValues.ts":
    "Imported by ee/Dashboard/AuditLogs",
  "packages/Common/Types/AuditLog/AuditLogRedaction.ts":
    "Imported transitively by ee/Dashboard/AuditLogs",
  "packages/Common/Types/AuditLog/AuditLogRetention.ts":
    "Imported by ee/Dashboard/AuditLogs",
  "packages/Common/Types/AuditLog/Export/AuditLogExportEntriesLost.ts":
    "Imported by ee/Dashboard/AuditLogExport",
  "packages/Common/Types/AuditLog/Export/AuditLogExportRecord.ts":
    "Imported by ee/Dashboard/AuditLogExport",
  "packages/Common/Types/Backup/BackupManifest.ts":
    "Imported by ee/AdminDashboard/Backups",
  "packages/Common/Types/EnterpriseLicense/EnterpriseLicenseUsageSnapshot.ts":
    "Imported by ee/AdminDashboard/EnterpriseLicenses",
  "packages/Common/Types/HelpAndSupport/HelpAndSupportAnswer.ts":
    "Imported by ee/AdminDashboard/HelpAndSupport",
  "packages/Common/Types/HelpAndSupport/HelpAndSupportSeed.ts":
    "Imported by ee/AdminDashboard/HelpAndSupport",
  "packages/Common/Types/HelpAndSupport/InviteMessage.ts":
    "Imported by ee/AdminDashboard/HelpAndSupport",
  "packages/Common/Types/InstallationHealth/QueueFailureDiagnostics.ts":
    "Imported by ee/AdminDashboard/Health/BackgroundQueues.tsx",
  "packages/Common/Types/Team/ComplianceRule.ts":
    "Imported by ee/Dashboard/TeamCompliance",
  "packages/Common/Types/Team/TeamComplianceFindings.ts":
    "Imported by ee/Dashboard/TeamCompliance",
  "packages/Common/Types/Team/TeamComplianceStatus.ts":
    "Imported by ee/Dashboard/TeamCompliance",
  "packages/Common/Utils/AuditLog/AuditLogFieldTitles.ts":
    "Imported by ee/Dashboard/AuditLogs",
  "packages/Common/Utils/AuditLog/AuditLogRelatedRecords.ts":
    "Imported by ee/Dashboard/AuditLogs",
  "packages/Common/Utils/AuditLog/AuditLogTypedValues.ts":
    "Imported by ee/Dashboard/AuditLogs",
  "packages/Common/Utils/EnterpriseLicense/EnterpriseLicenseContacts.ts":
    "Imported by ee/AdminDashboard/EnterpriseLicenses",
  "packages/Common/Utils/EnterpriseLicense/EnterpriseLicenseUsage.ts":
    "Imported by ee/AdminDashboard/EnterpriseLicenses",
};

function toPosix(filePath: string): string {
  return filePath.split(path.sep).join("/");
}

function walkCodeFiles(dir: string, out: Array<string> = []): Array<string> {
  if (!fs.existsSync(dir)) {
    return out;
  }

  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    if (SKIP_DIRS.has(entry.name)) {
      continue;
    }

    const fullPath: string = path.join(dir, entry.name);

    if (entry.isDirectory()) {
      walkCodeFiles(fullPath, out);
    } else if (
      entry.isFile() &&
      CODE_EXTENSIONS.has(path.extname(entry.name))
    ) {
      out.push(toPosix(path.relative(REPOSITORY_ROOT, fullPath)));
    }
  }

  return out;
}

function isCommonTestFile(relPath: string): boolean {
  const base: string = path.basename(relPath);

  return (
    relPath.startsWith("packages/Common/Tests/") ||
    base.includes(".test.") ||
    base.includes(".spec.")
  );
}

function isExternalTestFile(relPath: string): boolean {
  if (relPath.startsWith("packages/E2E/")) {
    return false;
  }

  const base: string = path.basename(relPath);

  return (
    relPath.includes("/Tests/") ||
    relPath.includes("/__tests__/") ||
    relPath.startsWith("Tests/") ||
    base.includes(".test.") ||
    base.includes(".spec.")
  );
}

function resolveImportToCommon(
  fromRelPath: string,
  specifier: string,
  commonProdFiles: ReadonlySet<string>,
): string | null {
  const candidates: Array<string> = [];

  if (specifier.startsWith("Common/")) {
    candidates.push(`packages/${specifier}`);
  } else if (specifier.startsWith("@oneuptime/common/")) {
    candidates.push(
      `packages/Common/${specifier.slice("@oneuptime/common/".length)}`,
    );
  } else if (specifier.startsWith(".")) {
    candidates.push(
      toPosix(
        path.posix.normalize(
          path.posix.join(path.posix.dirname(fromRelPath), specifier),
        ),
      ),
    );
  } else if (specifier.includes("packages/Common/")) {
    candidates.push(specifier.slice(specifier.indexOf("packages/Common/")));
  } else {
    return null;
  }

  for (const candidate of candidates) {
    const bases: Array<string> = [candidate];

    if (candidate.endsWith(".js")) {
      bases.push(candidate.slice(0, -3));
    } else if (candidate.endsWith(".jsx")) {
      bases.push(candidate.slice(0, -4));
    }

    for (const base of bases) {
      if (commonProdFiles.has(base)) {
        return base;
      }

      for (const ext of [".ts", ".tsx", ".d.ts", ".js", ".jsx"]) {
        const withExt: string = `${base}${ext}`;

        if (commonProdFiles.has(withExt)) {
          return withExt;
        }
      }

      for (const indexName of [
        "Index.ts",
        "Index.tsx",
        "index.ts",
        "index.tsx",
        "index.js",
      ]) {
        const withIndex: string = `${base}/${indexName}`;

        if (commonProdFiles.has(withIndex)) {
          return withIndex;
        }
      }
    }
  }

  return null;
}

function extractCommonImports(
  relPath: string,
  commonProdFiles: ReadonlySet<string>,
): Array<string> {
  const content: string = fs.readFileSync(
    path.join(REPOSITORY_ROOT, relPath),
    "utf8",
  );
  const preProcessed: ts.PreProcessedFileInfo = ts.preProcessFile(
    content,
    true,
    true,
  );
  const resolved: Array<string> = [];

  for (const imported of preProcessed.importedFiles) {
    const target: string | null = resolveImportToCommon(
      relPath,
      imported.fileName,
      commonProdFiles,
    );

    if (target) {
      resolved.push(target);
    }
  }

  return resolved;
}

function computeReachableCommonFiles(
  entrypointRoots: ReadonlyArray<string> = ENTRYPOINT_ROOTS,
): {
  commonProdFiles: Set<string>;
  reachable: Set<string>;
} {
  const commonProdFiles: Set<string> = new Set();

  for (const relPath of walkCodeFiles(COMMON_ROOT)) {
    if (!isCommonTestFile(relPath)) {
      commonProdFiles.add(relPath);
    }
  }

  // Seed live build, script, static, typing, and server-i18n entrypoints inside Common.
  const reachable: Set<string> = new Set();

  for (const relPath of commonProdFiles) {
    if (
      relPath.startsWith("packages/Common/Static/") ||
      relPath.startsWith("packages/Common/Scripts/") ||
      relPath.startsWith("packages/Common/Typings/") ||
      INFRA_COMMON_FILES.has(relPath)
    ) {
      reachable.add(relPath);
    }
  }

  const serverLocalesPath: string = path.join(
    COMMON_ROOT,
    "Scripts",
    "I18n",
    "ServerLocales.ts",
  );

  if (fs.existsSync(serverLocalesPath)) {
    const serverLocalesSource: string = fs.readFileSync(
      serverLocalesPath,
      "utf8",
    );

    for (const match of serverLocalesSource.matchAll(
      SERVER_LOCALES_PATH_PATTERN,
    )) {
      const target: string = match[1] as string;

      if (commonProdFiles.has(target)) {
        reachable.add(target);
      }
    }
  }

  // Browser alias map from packages/Common/package.json.
  const commonPackageJson: { browser?: Record<string, string> } = JSON.parse(
    fs.readFileSync(path.join(COMMON_ROOT, "package.json"), "utf8"),
  ) as { browser?: Record<string, string> };
  const browserAliases: Map<string, string> = new Map();

  for (const [source, alias] of Object.entries(
    commonPackageJson.browser || {},
  )) {
    const sourceRel: string = toPosix(
      path.posix.normalize(path.posix.join("packages/Common", source)),
    );
    const aliasRel: string = toPosix(
      path.posix.normalize(path.posix.join("packages/Common", alias)),
    );

    browserAliases.set(sourceRel, aliasRel);
  }

  // Seed direct imports from all non-test code outside packages/Common.
  for (const root of entrypointRoots) {
    for (const relPath of walkCodeFiles(path.join(REPOSITORY_ROOT, root))) {
      if (
        relPath.startsWith("packages/Common/") ||
        isExternalTestFile(relPath)
      ) {
        continue;
      }

      for (const dep of extractCommonImports(relPath, commonProdFiles)) {
        reachable.add(dep);
      }
    }
  }

  // BFS transitively through packages/Common's internal import graph.
  const queue: Array<string> = [...reachable];

  while (queue.length > 0) {
    const current: string = queue.shift() as string;

    for (const dep of extractCommonImports(current, commonProdFiles)) {
      if (!reachable.has(dep)) {
        reachable.add(dep);
        queue.push(dep);
      }
    }

    const browserTwin: string | undefined = browserAliases.get(current);

    if (
      browserTwin &&
      commonProdFiles.has(browserTwin) &&
      !reachable.has(browserTwin)
    ) {
      reachable.add(browserTwin);
      queue.push(browserTwin);
    }
  }

  return { commonProdFiles, reachable };
}

describe("CommonReachabilityGuard", () => {
  const { commonProdFiles, reachable } = computeReachableCommonFiles();

  test("no production file in packages/Common is unreachable from non-test code unless allowlisted", () => {
    const unexpectedUnreachable: Array<string> = [...commonProdFiles]
      .filter((relPath: string): boolean => {
        return (
          !reachable.has(relPath) &&
          !Object.prototype.hasOwnProperty.call(
            ALLOWED_UNREACHABLE_COMMON_FILES,
            relPath,
          ) &&
          (ENTERPRISE_PRESENT ||
            !Object.prototype.hasOwnProperty.call(
              EE_ONLY_COMMON_FILES,
              relPath,
            ))
        );
      })
      .sort();

    expect(unexpectedUnreachable).toEqual([]);
  });

  test("every entry in ALLOWED_UNREACHABLE_COMMON_FILES still exists and is still unreachable", () => {
    const missing: Array<string> = [];
    const nowReachable: Array<string> = [];

    for (const relPath of Object.keys(
      ALLOWED_UNREACHABLE_COMMON_FILES,
    ).sort()) {
      if (!commonProdFiles.has(relPath)) {
        missing.push(relPath);
      } else if (reachable.has(relPath)) {
        nowReachable.push(relPath);
      }
    }

    expect({ missing, nowReachable }).toEqual({
      missing: [],
      nowReachable: [],
    });
  });

  test("every entry in EE_ONLY_COMMON_FILES still exists and matches ee/ reachability", () => {
    const missing: Array<string> = [];

    for (const relPath of Object.keys(EE_ONLY_COMMON_FILES).sort()) {
      if (!commonProdFiles.has(relPath)) {
        missing.push(relPath);
      }
    }

    if (!ENTERPRISE_PRESENT) {
      const reachedWithoutEe: Array<string> = Object.keys(EE_ONLY_COMMON_FILES)
        .filter((relPath: string): boolean => {
          return reachable.has(relPath);
        })
        .sort();

      expect({ missing, reachedWithoutEe }).toEqual({
        missing: [],
        reachedWithoutEe: [],
      });
      return;
    }

    const notReachedWithEe: Array<string> = Object.keys(EE_ONLY_COMMON_FILES)
      .filter((relPath: string): boolean => {
        return !reachable.has(relPath);
      })
      .sort();

    const coreOnly: {
      commonProdFiles: Set<string>;
      reachable: Set<string>;
    } = computeReachableCommonFiles(
      ENTRYPOINT_ROOTS.filter((root: string): boolean => {
        return root !== "ee";
      }),
    );

    const eeOnlyActuallyUnreachableWithoutEe: Array<string> = [
      ...coreOnly.commonProdFiles,
    ]
      .filter((relPath: string): boolean => {
        return (
          !coreOnly.reachable.has(relPath) &&
          !Object.prototype.hasOwnProperty.call(
            ALLOWED_UNREACHABLE_COMMON_FILES,
            relPath,
          )
        );
      })
      .sort();

    expect({
      missing,
      notReachedWithEe,
      eeOnlyActuallyUnreachableWithoutEe,
    }).toEqual({
      missing: [],
      notReachedWithEe: [],
      eeOnlyActuallyUnreachableWithoutEe:
        Object.keys(EE_ONLY_COMMON_FILES).sort(),
    });
  });

  test("packages/Common/package.json does not keep the removed server-only slugify dependency", () => {
    const pkg: {
      dependencies?: Record<string, string>;
      devDependencies?: Record<string, string>;
    } = JSON.parse(
      fs.readFileSync(path.join(COMMON_ROOT, "package.json"), "utf8"),
    ) as {
      dependencies?: Record<string, string>;
      devDependencies?: Record<string, string>;
    };

    expect(pkg.dependencies?.["slugify"]).toBeUndefined();
    expect(pkg.devDependencies?.["slugify"]).toBeUndefined();
  });
});
