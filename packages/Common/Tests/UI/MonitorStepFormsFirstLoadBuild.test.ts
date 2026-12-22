import { beforeAll, describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import {
  buildFirstLoad,
  FirstLoadBuild,
  inputsUnder,
} from "../Helpers/FirstLoadBuild";

const COMMON_ROOT: string = path.resolve(__dirname, "..", "..");
const FEATURE_SETS: string = path.resolve(
  COMMON_ROOT,
  "..",
  "App",
  "FeatureSet",
);
const FORMS: string = "Dashboard/src/Components/Form/Monitor";

/*
 * WHAT A MONITOR'S STEP LOADS BEFORE IT DRAWS (#12633).
 *
 * MonitorStep draws the form of the monitor's type, and imported all 27.
 * The infrastructure monitors' forms bring their setup guides and, with
 * the dialog that adds a cluster or a host, every type's alert templates,
 * so a monitor's Criteria page, Create, Monitor templates and a template's
 * page each downloaded every one of them to draw one. Those forms, and the
 * Metrics form, are each loaded the first time a step of their type is
 * drawn now (LazyMonitorStepForms); the others stay in the page
 * (App/Tests/Dashboard/MonitorStepFormsLoadedWhenDrawn says why).
 *
 * Built as the Dashboard builds (the shared esbuild config, for
 * production), with the step as the entry (Helpers/FirstLoadBuild). Its
 * sources read "Common/..." and their packages through Common, which is
 * all the Common Test workflow installs - but for the packages below.
 * packages/Common/Scripts/first-load-budgets.js reads the real pages the
 * same way.
 */

// What the Dashboard installs and Common does not: an empty module where it is not installed.
const DASHBOARD_ONLY_PACKAGES: ReadonlyArray<string> = [
  "@stripe/react-stripe-js",
  "@stripe/stripe-js",
  "i18next-browser-languagedetector",
  "jspdf",
  "jspdf-autotable",
  "rrweb",
];

const LOADED_WHEN_DRAWN: ReadonlyArray<string> = [
  "CephMonitor/CephMonitorStepForm",
  "DockerMonitor/DockerMonitorStepForm",
  "DockerSwarmMonitor/DockerSwarmMonitorStepForm",
  "HostMonitor/HostMonitorStepForm",
  "IoTMonitor/IoTMonitorStepForm",
  "KubernetesMonitor/KubernetesMonitorStepForm",
  "MetricMonitor/MetricMonitorStepForm",
  "NetworkDeviceMonitor/NetworkDeviceMonitorStepForm",
  "OpenStackMonitor/OpenStackMonitorStepForm",
  "PodmanMonitor/PodmanMonitorStepForm",
  "ProxmoxMonitor/ProxmoxMonitorStepForm",
  "StorageArrayMonitor/StorageArrayMonitorStepForm",
  "VMwareMonitor/VMwareMonitorStepForm",
  "XcpNgMonitor/XcpNgMonitorStepForm",
];

const IN_THE_PAGE: ReadonlyArray<string> = [
  "DatabaseMonitor/DatabaseMonitorStepForm",
  "DnsMonitor/DnsMonitorStepForm",
  "DnssecMonitor/DnssecMonitorStepForm",
  "DomainMonitor/DomainMonitorStepForm",
  "ExceptionMonitor/ExceptionMonitorStepForm",
  "ExternalStatusPageMonitor/ExternalStatusPageMonitorStepForm",
  "LlmMonitor/LlmMonitorStepForm",
  "LogMonitor/LogMonitorStepFrom",
  "ProbeStatusMonitor/ProbeStatusMonitorStepForm",
  "ProfileMonitor/ProfileMonitorStepForm",
  "SecurityEventsMonitor/SecurityEventsMonitorStepForm",
  "SqlMonitor/SqlMonitorStepForm",
  "TraceMonitor/TraceMonitorStepForm",
];

interface LeftOut {
  name: string;
  // From packages/: where it is, and how the build names it.
  file: string;
  input: string;
}

// What only the forms loaded when drawn bring, and so is loaded with one of them.
const WITH_THOSE_FORMS: ReadonlyArray<LeftOut> = [
  {
    name: "a Proxmox cluster's setup guide",
    file: "App/FeatureSet/Dashboard/src/Components/Proxmox/ProxmoxClusterOnboarding.tsx",
    input: "Dashboard/src/Components/Proxmox/ProxmoxClusterOnboarding.tsx",
  },
  {
    name: "the dialog that adds a cluster",
    file: "App/FeatureSet/Dashboard/src/Components/ResourceOnboarding/AddResourceModal.tsx",
    input: "Dashboard/src/Components/ResourceOnboarding/AddResourceModal.tsx",
  },
  {
    name: "the dialog that adds a host",
    file: "App/FeatureSet/Dashboard/src/Components/HostCollector/AddHostModal.tsx",
    input: "Dashboard/src/Components/HostCollector/AddHostModal.tsx",
  },
  {
    // One type's at a time, as each dialog offers its own (#12734).
    name: "a type's recommended alerts, which those dialogs offer",
    file: "Common/Types/Monitor/Recommendation/Catalog/KubernetesRecommendations.ts",
    input: "Types/Monitor/Recommendation/Catalog/KubernetesRecommendations.ts",
  },
  {
    name: "OpenStack's alert templates",
    file: "Common/Types/Monitor/OpenStackAlertTemplates.ts",
    input: "Types/Monitor/OpenStackAlertTemplates.ts",
  },
];

let built: FirstLoadBuild | null = null;

beforeAll(() => {
  built = buildFirstLoad({
    entryLines: [
      `export { default as MonitorStep } from ${JSON.stringify(
        path.join(FEATURE_SETS, FORMS, "MonitorStep"),
      )};`,
    ],
    serviceName: "Dashboard",
    publicPath: "/dashboard/dist/",
    additionalAlias: { Common: COMMON_ROOT },
    nodePaths: [path.join(COMMON_ROOT, "node_modules")],
    frontendOnlyPackages: DASHBOARD_ONLY_PACKAGES,
  });
}, 300000);

describe("what a monitor's step loads before it draws", () => {
  // So the cases below do not pass on a build that left the step out.
  test("is the step, and what loads its forms when drawn", () => {
    expect(
      inputsUnder(built!.firstLoad, `${FORMS}/MonitorStep.tsx`),
    ).toHaveLength(1);
    expect(
      inputsUnder(built!.firstLoad, `${FORMS}/LazyMonitorStepForms.tsx`),
    ).toHaveLength(1);
  });

  test.each(
    LOADED_WHEN_DRAWN.map((module: string): [string] => {
      return [module];
    }),
  )(
    "leaves out %s, which loads the first time a step of its type is drawn",
    (module: string) => {
      expect(inputsUnder(built!.firstLoad, `${FORMS}/${module}.tsx`)).toEqual(
        [],
      );
      expect(
        inputsUnder(built!.loadedLater, `${FORMS}/${module}.tsx`),
      ).toHaveLength(1);
    },
  );

  test.each(
    IN_THE_PAGE.map((module: string): [string] => {
      return [module];
    }),
  )("holds %s, which stays in the page", (module: string) => {
    expect(
      inputsUnder(built!.firstLoad, `${FORMS}/${module}.tsx`),
    ).toHaveLength(1);
  });

  test.each(
    WITH_THOSE_FORMS.map((leftOut: LeftOut): [string, LeftOut] => {
      return [leftOut.name, leftOut];
    }),
  )(
    "leaves out %s, loaded with a form that needs it",
    (_name: string, leftOut: LeftOut) => {
      // Where it is still: a file that moved would leave it out of any build.
      expect(fs.existsSync(path.join(COMMON_ROOT, "..", leftOut.file))).toBe(
        true,
      );
      expect(inputsUnder(built!.firstLoad, leftOut.input)).toEqual([]);
      expect(inputsUnder(built!.loadedLater, leftOut.input)).toHaveLength(1);
    },
  );
});
