import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * A template's syncs, links and unlinks are custom routes rather than model
 * CRUD, and a raw `API.post` to one reaches the server with no project:
 * `BaseAPI.getHeaders()` adds no `tenantid` header, only
 * `ModelAPI.getCommonHeaders()` does. The read of the template is then refused
 * with "You do not have permissions to read Monitor Template. You need one of
 * these permissions: Project Owner, ..." - a message that sends project owners
 * hunting for a role they already hold. All six calls the template's page once
 * made shipped without the header, and a new sync button is exactly what
 * brings that back.
 *
 * So no page and no dialog asks for these routes itself: links and unlinks go
 * through Components/Monitor/TemplateChange/MonitorTemplateChangeApi.ts since
 * #11411, and syncs since #16490, when they became changes the server runs.
 * That module's raw calls all send the header (ProjectScopedApiTenantHeader
 * reads them), so what is pinned here is that nothing goes around it.
 *
 * They are React files with no extractable logic, and the App suite runs in a
 * plain Node environment with no renderer, so this reads the source, as the
 * sibling *Invariants tests do.
 */

const DASHBOARD_SRC: string = path.join(
  __dirname,
  "..",
  "..",
  "FeatureSet",
  "Dashboard",
  "src",
);

const TEMPLATE_CHANGE: Array<string> = [
  "Components",
  "Monitor",
  "TemplateChange",
];

// What syncs, links, unlinks, or says that monitors differ from their template.
const FILES: Array<string> = [
  path.join("Pages", "Monitor", "Settings", "MonitorTemplatesView.tsx"),
  path.join(...TEMPLATE_CHANGE, "MonitorTemplateSyncDialog.tsx"),
  path.join(...TEMPLATE_CHANGE, "MonitorTemplateChangeDialog.tsx"),
  path.join(...TEMPLATE_CHANGE, "MonitorsThatDifferNotice.tsx"),
  path.join(...TEMPLATE_CHANGE, "DiffersFromTemplateNotice.tsx"),
];

// A template's own routes, and those of a change of its monitors.
const ROUTES: Array<string> = [
  "/monitor-template/",
  "/monitor-template-change/",
];

// Not ModelAPI, which attaches the header itself.
const RAW_API_CALL: RegExp =
  /(?<![A-Za-z])API\.(?:get|post|put|delete|patch)\b/;

/*
 * Comments are stripped, so prose that names a route cannot fail an assertion
 * about the code.
 */
function readCode(file: string): string {
  return fs
    .readFileSync(path.join(DASHBOARD_SRC, file), "utf8")
    .replace(/\/\*[\s\S]*?\*\//g, " ")
    .replace(/\/\/.*$/gm, " ")
    .replace(/\s+/g, " ");
}

describe("a monitor template's requests carry the project", () => {
  test.each(FILES)(
    "%s makes none itself: the template change module does",
    (file: string) => {
      const code: string = readCode(file);

      expect(RAW_API_CALL.test(code)).toBe(false);
      expect(
        ROUTES.filter((route: string): boolean => {
          return code.includes(route);
        }),
      ).toEqual([]);
    },
  );

  test("a sync is started, or asked for one monitor, through that module", () => {
    const dialog: string = readCode(
      path.join(...TEMPLATE_CHANGE, "MonitorTemplateSyncDialog.tsx"),
    );

    expect(dialog).toContain('from "./MonitorTemplateChangeApi";');
    expect(dialog).toContain("await startMonitorTemplateChange({");
    expect(dialog).toContain("await syncOneMonitor({");
  });

  test("a link is started through that module", () => {
    const page: string = readCode(
      path.join("Pages", "Monitor", "Settings", "MonitorTemplatesView.tsx"),
    );

    expect(page).toContain(
      'from "../../../Components/Monitor/TemplateChange/MonitorTemplateChangeApi";',
    );
    expect(page).toContain("await startMonitorTemplateChange({");
  });
});
