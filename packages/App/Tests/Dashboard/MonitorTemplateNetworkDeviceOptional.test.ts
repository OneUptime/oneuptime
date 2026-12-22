import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * A Network Device Monitor Template (including the auto-created
 * "Network device alert pack (recommended)" template) does not have to name a
 * single concrete device: discovery import and alert policies rebind each
 * step's `networkDeviceId` per device when provisioning monitors.
 *
 * Both template pages (create and view/edit) must therefore:
 *   1. Validate `monitorSteps` with `{ isMonitorTemplate: true }` so saving an
 *      unbound Network Device template does not fail with "Network Device is
 *      required".
 *   2. Normalize saved steps through
 *      `NetworkDeviceMonitorTemplateUtil.ensureTemplateMonitorSteps` so every
 *      step carries a `networkDeviceMonitor` block even when no sample device
 *      was chosen in the form.
 *   3. Forward `isMonitorTemplate` into `NetworkDeviceMonitorStepForm` so the
 *      picker is optional and clearable on templates while remaining required
 *      on concrete monitors.
 */

const DASHBOARD_SRC: string = path.join(
  __dirname,
  "..",
  "..",
  "FeatureSet",
  "Dashboard",
  "src",
);

function readCode(relative: string): string {
  return fs
    .readFileSync(path.join(DASHBOARD_SRC, relative), "utf8")
    .replace(/\/\*[\s\S]*?\*\//g, " ")
    .replace(/\/\/.*$/gm, " ")
    .replace(/\s+/g, " ");
}

describe("Network Device monitor templates do not require a concrete device", () => {
  test.each([
    "Pages/Monitor/Settings/MonitorTemplates.tsx",
    "Pages/Monitor/Settings/MonitorTemplatesView.tsx",
  ])(
    "%s validates steps with isMonitorTemplate and ensures networkDeviceMonitor blocks before saving",
    (relative: string) => {
      const code: string = readCode(relative);

      expect(code).toContain("MonitorStepsType.getValidationError(");
      expect(code).toContain("{ isMonitorTemplate: true }");
      expect(code).toContain(
        "NetworkDeviceMonitorTemplateUtil.ensureTemplateMonitorSteps(",
      );
    },
  );

  test("MonitorStep passes isMonitorTemplate to NetworkDeviceMonitorStepForm", () => {
    const code: string = readCode("Components/Form/Monitor/MonitorStep.tsx");

    expect(code).toMatch(
      /<NetworkDeviceMonitorStepForm[^>]*isMonitorTemplate=\{props\.isMonitorTemplate\}/,
    );
  });

  test("concrete monitor create and criteria edit pages still validate without isMonitorTemplate", () => {
    for (const relative of [
      "Pages/Monitor/Create.tsx",
      "Pages/Monitor/View/Criteria.tsx",
    ]) {
      const code: string = readCode(relative);

      expect(code).toContain("MonitorStepsType.getValidationError(");
      expect(code).not.toContain("isMonitorTemplate: true");
    }
  });
});
