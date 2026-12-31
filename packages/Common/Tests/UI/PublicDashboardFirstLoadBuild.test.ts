import { beforeAll, describe, expect, test } from "@jest/globals";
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

/*
 * WHAT A PUBLIC DASHBOARD'S VISITOR DOWNLOADS BEFORE THE BOARD DRAWS
 * (issues #7871 and #8821).
 *
 * A public dashboard draws the Dashboard's own board (Dashboard/Canvas),
 * with no edit mode. The board opens a widget's settings only in edit mode,
 * yet imported them statically, and with them every widget's arguments
 * form, the metric query editor and the models its pickers search: some 390
 * KB before gzip of the page's first load. They are a file of their own
 * (LazyComponentSettingsModal), asked for as a board turns to edit mode,
 * which a public dashboard never does. Reading JSON and the Monitor model
 * no longer bring every monitor type either (JoinedSerializableObjects,
 * MonitorStepsColumnTransformer), and a form asks for the rule condition
 * builder only when it is a rule's (LazyRuleCriteriaModelForm).
 *
 * Built as the public dashboard builds (the shared esbuild config, for
 * production), with its dashboard page as the entry (Helpers/FirstLoadBuild).
 * Its sources and the Dashboard's read "Common/..." and their packages
 * through Common, which is all this suite installs.
 */

let built: FirstLoadBuild | null = null;

beforeAll(() => {
  built = buildFirstLoad({
    entryLines: [
      `export { default as DashboardViewPage } from ${JSON.stringify(
        path.join(
          FEATURE_SETS,
          "PublicDashboard/src/Pages/DashboardView/DashboardViewPage",
        ),
      )};`,
    ],
    serviceName: "PublicDashboard",
    publicPath: "/public-dashboard/dist/",
    additionalAlias: { Common: COMMON_ROOT },
    nodePaths: [path.join(COMMON_ROOT, "node_modules")],
  });
}, 300000);

const DASHBOARD: string = "Dashboard/src/Components";

describe("a public dashboard's first load", () => {
  test("has the board, which it draws", () => {
    expect(
      inputsUnder(built!.firstLoad, `${DASHBOARD}/Dashboard/Canvas/Index.tsx`)
        .length,
    ).toBe(1);
    expect(
      inputsUnder(
        built!.firstLoad,
        `${DASHBOARD}/Dashboard/Canvas/LazyComponentSettingsModal.tsx`,
      ).length,
    ).toBe(1);
  });

  test.each([
    [
      "a widget's settings",
      `${DASHBOARD}/Dashboard/Canvas/ComponentSettingsModal.tsx`,
    ],
    [
      "every widget's arguments form",
      `${DASHBOARD}/Dashboard/Canvas/ArgumentsForm.tsx`,
    ],
    ["the metric query editor", `${DASHBOARD}/Metrics/MetricQueryConfig.tsx`],
    [
      "the names of the entities a picker searches",
      "UI/Utils/Telemetry/TelemetryEntityNames.ts",
    ],
    [
      "the sentences about deleting records",
      "UI/Components/DeleteConfirmation/DeleteConsequences.ts",
    ],
  ])(
    "leaves out %s, which loads when an editor opens them",
    (_name: string, file: string) => {
      expect(inputsUnder(built!.firstLoad, file)).toEqual([]);
      expect(inputsUnder(built!.loadedLater, file).length).toBeGreaterThan(0);
    },
  );

  test.each([
    ["a monitor's steps", "Types/Monitor/MonitorSteps.ts"],
    ["a monitor's step", "Types/Monitor/MonitorStep.ts"],
    ["a criterion", "Types/Monitor/MonitorCriteriaInstance.ts"],
    [
      "the steps column's transformer for the server",
      "Types/Monitor/MonitorStepsColumnTransformer.ts",
    ],
    [
      "the rule condition builder",
      "UI/Components/RuleCriteria/RuleCriteriaBuilder.tsx",
    ],
    [
      "the checks of a rule's conditions",
      "UI/Components/RuleCriteria/RuleCriteriaFields.ts",
    ],
  ])("leaves out %s", (_name: string, file: string) => {
    expect(inputsUnder(built!.firstLoad, file)).toEqual([]);
  });

  /*
   * The board draws what somebody who edits it sees - each widget's type on
   * its frame, an empty board's first widgets to pick - but the page that
   * lets them edit hands it to the board (DashboardView), so a visitor's
   * page has none of it. A form came with the client that reads metrics,
   * for a single value, and brought the table of every permission; a list
   * widget's columns, with the frame's context of which widget is drawn
   * (#22197).
   */
  test.each([
    [
      "the catalog of widgets",
      `${DASHBOARD}/Dashboard/Toolbar/WidgetCatalog.ts`,
    ],
    [
      "the widgets' pictures",
      `${DASHBOARD}/Dashboard/Toolbar/WidgetVisualPreview.tsx`,
    ],
    [
      "an empty board's first widgets to pick",
      `${DASHBOARD}/Dashboard/Canvas/BlankCanvasStarterWidgets.tsx`,
    ],
    [
      "the columns of a list widget",
      `${DASHBOARD}/Dashboard/Components/DashboardWidgetColumns.tsx`,
    ],
    ["the form of a record", "UI/Components/Forms/ModelForm.tsx"],
    ["every form", "UI/Components/Forms/BasicForm.tsx"],
    [
      "the gate that says a permission is missing",
      "UI/Utils/PermissionGate.ts",
    ],
    ["the table of every permission", "Types/PermissionHelper.ts"],
  ])("leaves out %s", (_name: string, file: string) => {
    expect(inputsUnder(built!.firstLoad, file)).toEqual([]);
  });

  /*
   * A Monitor List widget's rows say "No results yet" of a monitor whose
   * first check is overdue (MonitorRowStatus), by a rule that reads the
   * monitor's schedule and its type's family. With all widgets code-split via
   * LazyDashboardWidget, these modules stay out of the first load and load
   * only when a board draws a Monitor List widget.
   */
  test("defers the Monitor List widget's overdue rule and family until a Monitor List widget renders", () => {
    expect(
      inputsUnder(
        built!.firstLoad,
        "Utils/Monitor/MonitorFirstCheckOverdue.ts",
      ),
    ).toEqual([]);
    expect(
      inputsUnder(
        built!.loadedLater,
        "Utils/Monitor/MonitorFirstCheckOverdue.ts",
      ).length,
    ).toBe(1);
    expect(
      inputsUnder(built!.firstLoad, "Utils/Monitor/MonitorTypeFamily.ts"),
    ).toEqual([]);
    expect(
      inputsUnder(built!.loadedLater, "Utils/Monitor/MonitorTypeFamily.ts")
        .length,
    ).toBe(1);
  });

  test.each([
    ["the monitor overview's layout", "Utils/Monitor/MonitorOverviewFamily.ts"],
    ["every monitor type's metrics", "Utils/Monitor/MonitorMetricType.ts"],
    ["the monitor metrics", "Types/Monitor/MonitorMetricType.ts"],
    ["the database metric catalog", "Types/Monitor/DatabaseMetricCatalog.ts"],
  ])(
    "leaves out %s, which a Monitor List widget's rows do not read",
    (_name: string, file: string) => {
      expect(inputsUnder(built!.firstLoad, file)).toEqual([]);
    },
  );

  /*
   * The Ceph Pool List widget draws its own rows and writes their memory
   * with ResourceMemoryValue. With all widgets code-split, even that helper
   * loads only when a board draws a Ceph Pool List widget, and ResourceTable
   * is never pulled in.
   */
  test("defers the Ceph Pool List widget's memory helper until a Ceph Pool List widget renders", () => {
    expect(
      inputsUnder(
        built!.firstLoad,
        `${DASHBOARD}/Infrastructure/ResourceMemoryValue.ts`,
      ),
    ).toEqual([]);
    expect(
      inputsUnder(
        built!.loadedLater,
        `${DASHBOARD}/Infrastructure/ResourceMemoryValue.ts`,
      ).length,
    ).toBe(1);
  });

  test.each([
    ["the resource table", `${DASHBOARD}/Infrastructure/ResourceTable.tsx`],
    ["the shared table", "UI/Components/Table/Table.tsx"],
    ["a table's filters", "UI/Components/Filters/FilterViewer.tsx"],
    ["the bulk update form", "UI/Components/BulkUpdate/BulkUpdateForm.tsx"],
    ["a table's pagination", "UI/Components/Pagination/Pagination.tsx"],
  ])("leaves out %s, which no widget draws", (_name: string, file: string) => {
    expect(inputsUnder(built!.firstLoad, file)).toEqual([]);
  });

  /*
   * The Storage Array widgets' labels and status words load lazily with the
   * Storage Array widget chunks instead of sitting in the first load.
   */
  test("defers the Storage Array widgets' labels and status words until a Storage Array widget renders", () => {
    expect(
      inputsUnder(
        built!.firstLoad,
        "Types/StorageArray/StorageArrayResourceKindLabels.ts",
      ),
    ).toEqual([]);
    expect(
      inputsUnder(
        built!.loadedLater,
        "Types/StorageArray/StorageArrayResourceKindLabels.ts",
      ).length,
    ).toBe(1);
    expect(
      inputsUnder(
        built!.firstLoad,
        "Dashboard/src/Pages/StorageArray/Utils/StorageArrayStatusWords.ts",
      ),
    ).toEqual([]);
    expect(
      inputsUnder(
        built!.loadedLater,
        "Dashboard/src/Pages/StorageArray/Utils/StorageArrayStatusWords.ts",
      ).length,
    ).toBe(1);
  });

  /*
   * Every dashboard widget is split into its own chunk via LazyDashboardWidget
   * so dashboards download only the widgets actually present in
   * dashboardViewConfig.
   */
  test("has the loader of lazy widgets, which the board draws them through", () => {
    expect(
      inputsUnder(
        built!.firstLoad,
        `${DASHBOARD}/Dashboard/Components/LazyDashboardWidget.tsx`,
      ).length,
    ).toBe(1);
  });

  test.each([
    ["the Chart widget", "DashboardChartComponent.tsx"],
    ["the Value widget", "DashboardValueComponent.tsx"],
    ["the Table widget", "DashboardTableComponent.tsx"],
    ["the Gauge widget", "DashboardGaugeComponent.tsx"],
    ["the Monitor List widget", "DashboardMonitorListComponent.tsx"],
    [
      "the Kubernetes Pod List widget",
      "DashboardKubernetesPodListComponent.tsx",
    ],
    ["the Ceph Pool List widget", "DashboardCephPoolListComponent.tsx"],
    [
      "the Storage Array Volume List widget",
      "DashboardStorageArrayVolumeListComponent.tsx",
    ],
    ["the Network Map widget", "DashboardNetworkMapComponent.tsx"],
    ["the Log Chart widget", "DashboardLogChartComponent.tsx"],
    ["the Trace Chart widget", "DashboardTraceChartComponent.tsx"],
    ["the Trace Table widget", "DashboardTraceTableComponent.tsx"],
    [
      "the Security Events List widget",
      "DashboardSecurityEventsListComponent.tsx",
    ],
    [
      "the Security Events Flow widget",
      "DashboardSecurityEventsFlowComponent.tsx",
    ],
    ["the Funnel widget", "DashboardProductAnalyticsFunnelComponent.tsx"],
    [
      "the User Retention widget",
      "DashboardProductAnalyticsRetentionComponent.tsx",
    ],
    ["the Cloud Cost widget", "DashboardCloudCostComponent.tsx"],
  ])(
    "leaves out %s from first load until a board draws one",
    (_name: string, file: string) => {
      const widget: string = `${DASHBOARD}/Dashboard/Components/${file}`;

      expect(inputsUnder(built!.firstLoad, widget)).toEqual([]);
      expect(inputsUnder(built!.loadedLater, widget).length).toBe(1);
    },
  );

  test.each([
    [
      "the storage platforms' registry",
      "Types/StorageArray/StorageArrayPlatformRegistry.ts",
    ],
    [
      "every storage platform, with its metrics and alert templates",
      "Types/StorageArray/Platforms/",
    ],
    [
      "the words of every platform's kinds",
      "Types/StorageArray/StorageArrayResourceKindUtil.ts",
    ],
    [
      "the Storage Array pages' health rules",
      "Dashboard/src/Pages/StorageArray/Utils/StorageArrayHealth.ts",
    ],
  ])(
    "leaves out %s, which no Storage Array widget reads",
    (_name: string, file: string) => {
      expect(inputsUnder(built!.firstLoad, file)).toEqual([]);
    },
  );
});
