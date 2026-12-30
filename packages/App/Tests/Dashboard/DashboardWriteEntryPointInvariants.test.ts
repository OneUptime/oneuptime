import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * Issue #3550: the dashboard board is a bespoke screen, so none of the generic
 * permission gates (ModelTable, ModelForm, ModelDelete) ever ran over it, and
 * a project-wide `Viewer` was handed the whole editing surface.
 *
 * The board itself is covered behaviourally, as a reader and as an editor, in
 * Common/Tests/App/Dashboard/DashboardEditPermissions.test.tsx - it renders the
 * real DashboardViewer. This file is the cheap net under the OTHER way into a
 * dashboard write, which no renderer in this repo can reach: the metric
 * explorer's "Add to dashboard", which read-modify-writes somebody else's
 * dashboardViewConfig from a menu item on a completely different page.
 * MetricExplorer pulls in the chart stack and App's test env is plain Node
 * with no DOM, so the wiring is pinned by reading the source - the same way
 * CreateEntryPointPermissionInvariants and DashboardTimeRangeZoomWiring do.
 *
 * Sources are whitespace-squashed first so prettier re-wrapping a line cannot
 * turn a real regression check into a red herring.
 */

function readSquashed(relative: string): string {
  return fs
    .readFileSync(path.join(__dirname, "../../..", relative), "utf8")
    .replace(/\s+/g, " ");
}

const METRIC_EXPLORER: string =
  "App/FeatureSet/Dashboard/src/Components/Metrics/MetricExplorer.tsx";
const DASHBOARD_VIEW: string =
  "App/FeatureSet/Dashboard/src/Components/Dashboard/DashboardView.tsx";
const DASHBOARD_TOOLBAR: string =
  "App/FeatureSet/Dashboard/src/Components/Dashboard/Toolbar/DashboardToolbar.tsx";
const DASHBOARD_CANVAS: string =
  "App/FeatureSet/Dashboard/src/Components/Dashboard/Canvas/Index.tsx";
const DASHBOARD_BLANK_CANVAS: string =
  "App/FeatureSet/Dashboard/src/Components/Dashboard/Canvas/BlankCanvas.tsx";
const DASHBOARD_WIDGET_FALLBACK: string =
  "App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardWidgetFallback.tsx";

describe("every entry point into a dashboard write is permission-gated", () => {
  test("the metric explorer gates Add to dashboard on Dashboard update", () => {
    const source: string = readSquashed(METRIC_EXPLORER);

    /*
     * The gate has to be the Dashboard's UPDATE permission specifically.
     * Appending a chart is a write to a dashboard the user may only be able
     * to read - being allowed to look at the metric explorer says nothing
     * about it.
     */
    expect(source).toContain(
      "PermissionGate.check(new Dashboard(), ModelAction.Update)",
    );

    /* The menu item is locked, and the locked item does not open the picker. */
    expect(source).toContain("isDisabled={!addToDashboardGate.isAllowed}");
    expect(source).toContain(
      "if (!addToDashboardGate.isAllowed) { return; } setShowAddToDashboardModal(true);",
    );
  });

  test("the board gates edit mode on the same permission", () => {
    const source: string = readSquashed(DASHBOARD_VIEW);

    /*
     * Weighed on this dashboard (#11259): a role limited to some labels
     * edits only the dashboards carrying one, so the gate is handed what
     * the board's own labels leave the reader.
     */
    expect(source).toContain(
      "const dashboardOptions: PermissionGateOptions | undefined = useRecordGateOptions(new Dashboard(), props.dashboardId);",
    );
    expect(source).toContain(
      "PermissionGate.check( new Dashboard(), ModelAction.Update, dashboardOptions, )",
    );

    /*
     * ANDed into the derived mode rather than only checked where the mode is
     * set, so the canvas and the toolbar cannot disagree with the gate.
     */
    expect(source).toContain(
      "dashboardMode === DashboardMode.Edit && canEditDashboard",
    );

    /*
     * And the write path refuses on its own, not only because of the UI:
     * it says why on the board, and rejects, so whoever saved - the
     * toolbar, or the question leaving asks (#7402) - knows it did not.
     */
    expect(source).toContain(
      "if (!canEditDashboard) { const reason: string = editGate.disabledReason ||",
    );
    expect(source).toContain(
      "setSaveError(reason); throw new BadDataException(reason); }",
    );
  });

  test("the toolbar renders no write controls without the permission", () => {
    const source: string = readSquashed(DASHBOARD_TOOLBAR);

    expect(source).toContain(
      "const isBuilding: boolean = isEditMode && props.canEditDashboard && !isSaving;",
    );

    /*
     * Add Widget and Variables live in one block, Cancel and Save Changes in
     * another, at the end of the line above (issue #22194). Gating both is
     * what keeps them from being reachable, and none is drawn before them.
     */
    const [before, tools, commit, ...more]: Array<string> =
      source.split("{isBuilding && (");

    expect(more).toEqual([]);
    for (const opensWidgets of [
      "setShowAddWidgetModal(true)",
      "setShowVariablesModal(true)",
    ]) {
      expect(before).not.toContain(opensWidgets);
      expect(tools).toContain(opensWidgets);
      expect(commit).not.toContain(opensWidgets);
    }
    for (const endsEditing of [
      "setShowCancelModal(true)",
      "onClick={props.onSaveClick}",
    ]) {
      expect(before).not.toContain(endsEditing);
      expect(tools).not.toContain(endsEditing);
      expect(commit).toContain(endsEditing);
    }
  });

  /*
   * An empty board - every dashboard made from Blank Dashboard opens on one -
   * has an Add Widget of its own, which goes into edit mode with the widget
   * catalog open. It is a way into edit mode like the toolbar's, so it is
   * gated the same way: the canvas is handed no handler without the
   * permission, and the handler refuses on its own as well.
   */
  test("the empty board's Add Widget is handed only to someone who may edit", () => {
    const view: string = readSquashed(DASHBOARD_VIEW);

    expect(view).toContain(
      "onAddWidgetClick={canEditDashboard ? startWithFirstWidget : undefined}",
    );
    expect(view).toContain(
      "const startWithFirstWidget: () => void = (): void => { if (!canEditDashboard) { return; }",
    );
    expect(view).toContain(
      "const startEditing: () => void = (): void => { if (!canEditDashboard) { return; }",
    );

    const canvas: string = readSquashed(DASHBOARD_CANVAS);
    expect(canvas).toContain("onAddWidgetClick={props.onAddWidgetClick}");

    /* And the empty board draws it only when it was handed one. */
    const blankCanvas: string = readSquashed(DASHBOARD_BLANK_CANVAS);
    expect(blankCanvas).toContain(
      "const offersAddWidget: boolean = !props.isEditMode && Boolean(props.onAddWidgetClick);",
    );
    expect(blankCanvas).toContain("{offersAddWidget ? (");
  });

  /*
   * Issue #4571: a widget that cannot be drawn offers Edit widget, which goes
   * into edit mode with that widget's settings open (to fix or delete it).
   * It is a way into edit mode like the toolbar's and the empty board's, so
   * it is gated the same way: the canvas is handed no handler without the
   * permission, the handler refuses on its own, and the widget's note shows
   * the button only when it was handed one - never on a public dashboard,
   * and never under the edit overlay.
   */
  test("a broken widget's Edit widget is handed only to someone who may edit", () => {
    const view: string = readSquashed(DASHBOARD_VIEW);

    expect(view).toContain(
      "onEditWidgetClick={canEditDashboard ? editWidget : undefined}",
    );
    expect(view).toContain(
      "const editWidget: (componentId: ObjectID) => void = ( componentId: ObjectID, ): void => { if (!canEditDashboard) { return; } startEditing(); setSelectedComponentId(componentId); };",
    );

    const canvas: string = readSquashed(DASHBOARD_CANVAS);
    expect(canvas).toContain(
      "onEditWidgetClick={ props.onEditWidgetClick ? () => { props.onEditWidgetClick?.(componentId); } : undefined }",
    );

    const fallback: string = readSquashed(DASHBOARD_WIDGET_FALLBACK);
    expect(fallback).toContain(
      "const offersEdit: boolean = !isPublic && !props.isEditMode && Boolean(props.onEditWidgetClick);",
    );
    expect(fallback).toContain("{offersEdit ? (");
  });

  /*
   * A save that is refused must not look like one that worked. The old code
   * dropped back to view mode unconditionally and put the failure in the
   * page-level `error`, which replaced the whole board - so the user could
   * not tell the two apart and lost their unsaved widgets either way.
   */
  test("a refused save keeps the user in edit mode with their work", () => {
    const source: string = readSquashed(DASHBOARD_VIEW);

    /*
     * Only a save that happened leaves edit mode - and moves an editor who
     * changed a default onto it (issue #5080) - in that order: a refused
     * write rejects (it says why on the board first), so what follows the
     * awaited save never runs.
     */
    const saved: string = "await saveDashboardViewConfig(configToSave);";
    const onSaved: string = source.slice(
      source.indexOf(saved),
      source.indexOf(saved) + 700,
    );

    expect(source.indexOf(saved)).toBeGreaterThan(-1);
    expect(onSaved).toContain(
      "viewerSettings.applySavedDefaults(configToSave, { followChangedDefaults: true, }); setDashboardMode(DashboardMode.View); };",
    );
    // The write's own refusal: why on the board, then a rejection.
    expect(source).toContain(
      "setSaveError(API.getFriendlyErrorMessage(err as Error));",
    );
    expect(source).toContain("} setIsSaving(false); throw err;");
    /*
     * The toolbar's Save Changes and the leave question's both run that one
     * save; the toolbar's says it worked, and shows why it did not.
     */
    expect(source).toContain(
      "onSaveClick={() => { saveChanges() .then(() => {",
    );
    expect(source).toContain(
      "Toast.success( translator.translateText(CHANGES_SAVED) || CHANGES_SAVED, ); }) .catch((err: Error) => {",
    );
    expect(source).toContain("onSaveChanges={saveChanges}");
    expect(source).not.toContain(
      "saveDashboardViewConfig().catch((err: Error) => { setError(",
    );
  });
});
