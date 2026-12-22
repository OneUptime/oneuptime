import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import ts from "typescript";
import { getEnterpriseSettingsPageRoute } from "../../../../App/FeatureSet/AdminDashboard/src/Enterprise/EnterprisePlugins";
import PageMap from "../../../../App/FeatureSet/AdminDashboard/src/Utils/PageMap";
import RouteMap from "../../../../App/FeatureSet/AdminDashboard/src/Utils/RouteMap";
import Route from "../../../Types/API/Route";
import InstallationHealthUtil, {
  INSTALLATION_HEALTH_ADMIN_PATHS,
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
} from "../../../Types/InstallationHealth/InstallationHealth";
import {
  getTelemetryRefusedProjectPath,
  TELEMETRY_REFUSED_PROJECTS_PATH,
} from "../../../Types/InstallationHealth/TelemetryRefusals";
import {
  SERVER_SETUP_ADMIN_PATHS,
  SERVER_SETUP_CHECKS,
  ServerSetupCheckDefinition,
  ServerSetupCheckId,
} from "../../../Types/ServerSetup/ServerSetupChecklist";
import { LICENSE_SETTINGS_PAGE_PATH } from "../../../UI/Components/EditionLabel/LicenseSettingsPage";
import escapeRegExp from "../../../Utils/RegExpEscape";

/*
 * A FINDING'S TITLE OPENS A PAGE ABOUT IT (#12791).
 *
 * OneUptime Health links each finding's title to its Admin Dashboard page
 * (adminPath). Six findings - the shared visitor address, TLS certificate
 * verification, environment configuration and the three TLS certificate
 * ones - linked /admin/settings/host, which the Admin Dashboard draws as
 * Settings > Authentication: sign-up and sign-in settings, about none of
 * them. An admin who clicked one to fix it landed on an unrelated page.
 * Those link no page now, and their guide says how.
 *
 * Every page a finding can link is one of the Admin Dashboard's routes,
 * and none draws Settings > Authentication but for a finding about it, the
 * server setup's sign-ups. The pages come from the maps below, and from
 * the paths the Health types write: each "/admin/" string in their code is
 * held to the same, so a page written there later is too.
 */

const PACKAGES: string = path.resolve(__dirname, "../../../..");

// The Health types, whose code writes the pages a finding links.
const HEALTH_TYPES: ReadonlyArray<string> = [
  "Common/Types/InstallationHealth",
  "Common/Types/InstanceCapacity",
  "Common/Types/ServerSetup",
];

/*
 * The Enterprise Edition's own Settings pages (EnterpriseSettingsPage),
 * routes only where it is loaded. Settings > License is where a lapsed
 * license is fixed, and its findings show only on an Enterprise install
 * (below). Settings > Custom Channels is where a custom channel that
 * fails is fixed (#12943). Its finding shows only while custom channels
 * are active, which takes the Enterprise Edition
 * (CustomChannelHealthReader). Its path is written in ee/AdminDashboard/
 * CustomChannels/CustomChannelsPaths.ts, which core never imports. The
 * Backups step names its page but links its guide.
 */
const ENTERPRISE_SETTINGS_PAGES: ReadonlyArray<string> = [
  getEnterpriseSettingsPageRoute(LICENSE_SETTINGS_PAGE_PATH).toString(),
  getEnterpriseSettingsPageRoute("custom-channels").toString(),
  SERVER_SETUP_ADMIN_PATHS.backups,
];

// The pages that draw Settings > Authentication (App.tsx).
const AUTHENTICATION_PAGES: ReadonlyArray<string> = [
  PageMap.SETTINGS,
  PageMap.SETTINGS_AUTHENTICATION,
];

// The checks that are about sign-up and sign-in, which that page sets.
const ABOUT_AUTHENTICATION: ReadonlyArray<ServerSetupCheckId> = [
  ServerSetupCheckId.Signups,
];

const ROUTE_PARAM: RegExp = /:[A-Za-z]+/g;
const SOURCE_FILE: RegExp = /\.tsx?$/;
const API_ROUTE_NAME: RegExp = /_API_ROUTE$/;

// The page of the Admin Dashboard a path opens, or null when it opens none.
function pageOf(adminPath: string): string | null {
  for (const [page, route] of Object.entries(RouteMap)) {
    const pattern: RegExp = new RegExp(
      `^${(route as Route)
        .toString()
        .split(ROUTE_PARAM)
        .map((part: string): string => {
          return escapeRegExp(part);
        })
        .join("[^/]+")}$`,
    );

    if (pattern.test(adminPath)) {
      return page;
    }
  }

  if (ENTERPRISE_SETTINGS_PAGES.includes(adminPath)) {
    return `Enterprise Edition ${adminPath}`;
  }

  return null;
}

// Every problem with a page a finding links: none when it opens one about it.
function problemOf(
  adminPath: string,
  isAboutAuthentication: boolean = false,
): string | null {
  const page: string | null = pageOf(adminPath);

  if (!page) {
    return "opens no page of the Admin Dashboard";
  }

  if (AUTHENTICATION_PAGES.includes(page) && !isAboutAuthentication) {
    return "opens Settings > Authentication";
  }

  return null;
}

function listSources(folder: string): Array<string> {
  const files: Array<string> = [];

  for (const entry of fs.readdirSync(folder, { withFileTypes: true })) {
    const full: string = path.join(folder, entry.name);

    if (entry.isDirectory()) {
      files.push(...listSources(full));
    } else if (SOURCE_FILE.test(entry.name)) {
      files.push(full);
    }
  }

  return files;
}

// Each "/admin/" string the Health types' code writes, with where.
function adminPathsWritten(): Array<{ where: string; adminPath: string }> {
  const found: Array<{ where: string; adminPath: string }> = [];

  for (const folder of HEALTH_TYPES) {
    for (const file of listSources(path.join(PACKAGES, folder))) {
      const source: ts.SourceFile = ts.createSourceFile(
        file,
        fs.readFileSync(file, "utf8"),
        ts.ScriptTarget.Latest,
        true,
      );

      const visit: (node: ts.Node) => void = (node: ts.Node): void => {
        if (
          (ts.isStringLiteral(node) ||
            ts.isNoSubstitutionTemplateLiteral(node)) &&
          node.text.startsWith("/admin/")
        ) {
          const declaration: ts.Node = node.parent;
          // An API route of the server's, which no finding links.
          const isApiRoute: boolean =
            ts.isVariableDeclaration(declaration) &&
            API_ROUTE_NAME.test(declaration.name.getText(source));

          if (!isApiRoute) {
            found.push({
              where: `${path.relative(PACKAGES, file)}:${
                source.getLineAndCharacterOfPosition(node.getStart(source))
                  .line + 1
              }`,
              adminPath: node.text,
            });
          }
        }

        ts.forEachChild(node, visit);
      };

      visit(source);
    }
  }

  return found;
}

describe("the pages a finding links", () => {
  test("the check fails a page that is no route, and one about sign-in for a finding that is not", () => {
    expect(problemOf("/admin/nowhere")).toBe(
      "opens no page of the Admin Dashboard",
    );
    /*
     * Where six findings pointed: Settings > Authentication's old address,
     * now only a redirect to it, kept for bookmarks (#13011).
     */
    expect(problemOf("/admin/settings/host")).toBe(
      "opens no page of the Admin Dashboard",
    );
    expect(problemOf("/admin/settings/authentication")).toBe(
      "opens Settings > Authentication",
    );
    expect(problemOf("/admin/settings/authentication", true)).toBeNull();
    expect(problemOf("/admin/health/probes")).toBeNull();
    expect(problemOf("/admin/projects/abc/ingestion-budgets")).toBeNull();
    expect(problemOf("/admin/settings/license")).toBeNull();
  });

  test("every page OneUptime Health's findings are fixed on is a route, about them", () => {
    for (const [name, adminPath] of Object.entries(
      INSTALLATION_HEALTH_ADMIN_PATHS,
    )) {
      expect({ name, adminPath, problem: problemOf(adminPath) }).toEqual({
        name,
        adminPath,
        problem: null,
      });
    }
  });

  test("a project's refused telemetry opens its projects' pages", () => {
    expect(problemOf(TELEMETRY_REFUSED_PROJECTS_PATH)).toBeNull();
    expect(
      problemOf(getTelemetryRefusedProjectPath("5f8a3b2c1d4e5f6a7b8c9d0e")),
    ).toBeNull();
  });

  test("every server setup step's page is a route, and only sign-ups open Settings > Authentication", () => {
    for (const check of SERVER_SETUP_CHECKS as ReadonlyArray<ServerSetupCheckDefinition>) {
      if (!check.adminPath) {
        continue;
      }

      expect({
        check: check.id,
        problem: problemOf(
          check.adminPath,
          ABOUT_AUTHENTICATION.includes(check.id),
        ),
      }).toEqual({ check: check.id, problem: null });
    }
  });

  test("every page the Health types' code writes is a route, and none is Settings > Authentication but the sign-up step's", () => {
    const written: Array<{ where: string; adminPath: string }> =
      adminPathsWritten();

    expect(written.length).toBeGreaterThan(10);

    for (const { where, adminPath } of written) {
      expect({
        where,
        adminPath,
        problem: problemOf(
          adminPath,
          adminPath === SERVER_SETUP_ADMIN_PATHS.authentication,
        ),
      }).toEqual({ where, adminPath, problem: null });
    }

    // No finding links where six used to.
    expect(
      written.map((entry: { adminPath: string }): string => {
        return entry.adminPath;
      }),
    ).not.toContain("/admin/settings/host");
  });
});

describe("the Enterprise Edition's pages", () => {
  test("a lapsed license links Settings > License only where the Enterprise Edition is loaded", () => {
    const lapsed: InstallationHealthFacts = {
      isPostgresConnected: true,
      isClickhouseConnected: true,
      isValkeyConnected: true,
      enterpriseLicense: { isEnterpriseLoaded: true, status: "expired" },
    } as InstallationHealthFacts;

    expect(
      InstallationHealthUtil.enterpriseLicenseFindings(lapsed).map(
        (finding: InstallationHealthFinding): string | null | undefined => {
          return finding.adminPath;
        },
      ),
    ).toEqual([INSTALLATION_HEALTH_ADMIN_PATHS.license]);
    expect(
      InstallationHealthUtil.enterpriseLicenseFindings({
        ...lapsed,
        enterpriseLicense: { isEnterpriseLoaded: false, status: "expired" },
      }),
    ).toEqual([]);
  });
});

describe("the findings no page is about", () => {
  const facts: InstallationHealthFacts = {
    isPostgresConnected: true,
    isClickhouseConnected: true,
    isValkeyConnected: true,
    sharedVisitorAddresses: [{ address: "10.0.0.1", people: 6 }],
    runtimeConfig: {
      isTlsVerifyDisabled: true,
      invalidEnvVars: ["POSTGRES_PORT"],
    },
    tlsCertificateIssues: [
      {
        domain: "expired.example.com",
        status: "expired",
        daysUntilExpiry: -2,
        recentOrderFailures: 0,
      },
      {
        domain: "failing.example.com",
        status: "expiring_soon",
        daysUntilExpiry: 5,
        recentOrderFailures: 10,
      },
      {
        domain: "expiring.example.com",
        status: "expiring_soon",
        daysUntilExpiry: 9,
        recentOrderFailures: 0,
      },
    ],
  } as InstallationHealthFacts;

  test("link no page, and their guide says how", () => {
    const findings: Array<InstallationHealthFinding> = [
      ...InstallationHealthUtil.runtimeConfigFindings(facts),
      ...InstallationHealthUtil.tlsCertificateFindings(facts),
    ];

    expect(
      findings.map((finding: InstallationHealthFinding): string => {
        return finding.id;
      }),
    ).toEqual([
      InstallationHealthFindingId.SharedVisitorAddresses,
      InstallationHealthFindingId.InsecureTlsBypass,
      InstallationHealthFindingId.InvalidEnvironmentConfig,
      `${InstallationHealthFindingId.TlsCertificateExpiry}-expired.example.com`,
      `${InstallationHealthFindingId.TlsCertificateExpiry}-failing.example.com`,
      `${InstallationHealthFindingId.TlsCertificateExpiry}-expiring.example.com`,
    ]);

    for (const finding of findings) {
      expect({ id: finding.id, adminPath: finding.adminPath }).toEqual({
        id: finding.id,
        adminPath: null,
      });
      expect(finding.guidePath).toMatch(/^\/docs\/[^#]+#[a-z0-9-]+$/);
    }
  });
});
