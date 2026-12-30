import DashboardVariable, {
  DashboardVariableType,
} from "../../Types/Dashboard/DashboardVariable";
import {
  createTranslator,
  translationKey,
  Translator,
} from "../../Types/Translator";
import DashboardVariableInterpolation, {
  ResolvedVariableValue,
} from "./VariableInterpolation";
import DashboardWidgetIds from "./DashboardWidgetIds";

/*
 * Which ServiceLevelObjective a dashboard SLO widget reports on, decided in
 * ONE place for both sides of the wire.
 *
 * An SLO widget can name its objective two ways:
 *
 * - PINNED: `serviceLevelObjectiveId` is stored on the widget. The author
 *   picked one SLO and the widget always shows it, whatever the toolbar says.
 *
 * - FOLLOWING a dashboard variable: `serviceLevelObjectiveVariableId` names a
 *   Telemetry Attribute variable (the SLO template binds one to the bare
 *   `sloName` key the `oneuptime.slo.*` metrics carry), and the widget shows
 *   whichever SLO the reader picks in the toolbar. That is what lets one
 *   toolbar selection drive the SLO tiles and history charts together with
 *   the metric charts beside them, instead of every widget needing its own
 *   edit-mode configuration.
 *
 * The renderer (DashboardSloComponent) and the unauthenticated public
 * dashboard policy (PublicDashboardSloWidget) both call resolveSloWidgetSource,
 * so a widget can never resolve to one SLO in the browser and a different one
 * on the server. React-free and import-light so plain node tests load it.
 */

export enum SloWidgetSourceState {
  // A stored serviceLevelObjectiveId. Always wins over a variable binding.
  Pinned = "Pinned",
  // The bound variable resolves to exactly one SLO name.
  FollowsSelection = "FollowsSelection",
  // Neither an id nor a variable binding — the widget's setup state.
  Unconfigured = "Unconfigured",
  /*
   * The binding names a variable this dashboard no longer has, or one that is
   * not a Telemetry Attribute variable (only those carry a value the public
   * dashboard route will accept from an anonymous viewer).
   */
  VariableMissing = "VariableMissing",
  // The bound variable is on "All": there is no one SLO to show.
  NoSelection = "NoSelection",
  // A multi-select variable with more than one pick: still no ONE SLO.
  MultipleSelection = "MultipleSelection",
}

export interface SloWidgetSource {
  state: SloWidgetSourceState;
  // Set only for Pinned: the stored id, trimmed.
  serviceLevelObjectiveId?: string | undefined;
  // Set only for FollowsSelection: the SLO NAME the variable resolved to.
  sloName?: string | undefined;
}

export interface ResolveSloWidgetSourceData {
  /*
   * Each as stored: text, or an ObjectID - revived, or its JSON - which is
   * read as the id it names (DashboardWidgetIds, issue #6328).
   */
  serviceLevelObjectiveId?: unknown;
  serviceLevelObjectiveVariableId?: unknown;
  variables?: Array<DashboardVariable> | undefined;
}

/*
 * How many rows a name lookup asks for. SLO names are not unique within a
 * project, so the lookup deliberately reads ONE more row than it can show: a
 * second match means the name is ambiguous and the widget says so, rather than
 * silently reporting whichever of two same-named objectives sorted first.
 */
export const SLO_WIDGET_NAME_MATCH_LIMIT: number = 2;

/*
 * Copy for the states in which a variable-bound widget has nothing to render.
 * Exported so the renderer and its tests share one spelling. The renderer
 * draws it in the reader's language; translationKey marks it for the locale
 * files.
 */
export const SLO_WIDGET_NO_SELECTION_TEXT: string = translationKey(
  "Choose an SLO in the toolbar to see it here.",
);

export const SLO_WIDGET_MULTIPLE_SELECTION_TEXT: string = translationKey(
  "Choose a single SLO in the toolbar to see it here.",
);

export const SLO_WIDGET_VARIABLE_MISSING_TEXT: string = translationKey(
  "The dashboard variable this widget follows was removed. Edit the widget to choose an SLO.",
);

const SLO_WIDGET_NOT_FOUND_TEMPLATE: string = translationKey(
  "No active SLO is named “{{name}}”.",
);

const SLO_WIDGET_AMBIGUOUS_TEMPLATE: string = translationKey(
  "More than one SLO is named “{{name}}”. Rename one, or pin this widget to an SLO.",
);

/*
 * The two that name the SLO the reader picked, in the language of the
 * translator given - each language sets the name in its own quotation
 * marks - and in English without one.
 */
export type GetSloWidgetNameTextFunction = (
  sloName: string,
  translator?: Translator | undefined,
) => string;

export const getSloWidgetNotFoundText: GetSloWidgetNameTextFunction = (
  sloName: string,
  translator?: Translator | undefined,
): string => {
  return (translator || createTranslator(undefined)).translateTemplate(
    SLO_WIDGET_NOT_FOUND_TEMPLATE,
    { name: sloName },
  );
};

export const getSloWidgetAmbiguousText: GetSloWidgetNameTextFunction = (
  sloName: string,
  translator?: Translator | undefined,
): string => {
  return (translator || createTranslator(undefined)).translateTemplate(
    SLO_WIDGET_AMBIGUOUS_TEMPLATE,
    { name: sloName },
  );
};

export type ResolveSloWidgetSourceFunction = (
  data: ResolveSloWidgetSourceData,
) => SloWidgetSource;

export const resolveSloWidgetSource: ResolveSloWidgetSourceFunction = (
  data: ResolveSloWidgetSourceData,
): SloWidgetSource => {
  /*
   * A pinned SLO wins. An author who went into the settings panel and picked
   * one objective meant THAT objective; a variable binding left over from the
   * template must not quietly override the choice.
   *
   * The id is read as the id it names: text, or an ObjectID stored as its
   * JSON, revived or not - trimming an ObjectID threw, and the widget fell
   * into its error boundary (issue #6328). A stored id that names no id at
   * all (a number, a list) pins the widget to no SLO: it says none is
   * selected, as the public dashboard does, and never follows the variable
   * in its place.
   */
  if (!DashboardWidgetIds.isAbsent(data.serviceLevelObjectiveId)) {
    const pinnedId: string = (
      DashboardWidgetIds.readId(data.serviceLevelObjectiveId) || ""
    ).trim();

    if (pinnedId.length === 0) {
      return { state: SloWidgetSourceState.Unconfigured };
    }

    return {
      state: SloWidgetSourceState.Pinned,
      serviceLevelObjectiveId: pinnedId,
    };
  }

  const variableId: string = (
    DashboardWidgetIds.readId(data.serviceLevelObjectiveVariableId) || ""
  ).trim();

  if (variableId.length === 0) {
    return { state: SloWidgetSourceState.Unconfigured };
  }

  const matchingVariables: Array<DashboardVariable> = (
    data.variables || []
  ).filter((variable: DashboardVariable): boolean => {
    return variable.id === variableId;
  });

  const variable: DashboardVariable | undefined = matchingVariables[0];

  /*
   * Exactly one match, and of the one type whose selection the public
   * dashboard route resolves from stored config: anything else is a binding
   * that cannot be honoured the same way on both sides, so it is reported as
   * broken rather than half-working.
   */
  if (
    matchingVariables.length !== 1 ||
    !variable ||
    variable.type !== DashboardVariableType.TelemetryAttribute
  ) {
    return { state: SloWidgetSourceState.VariableMissing };
  }

  /*
   * The same resolution every metric widget uses, so "All" on the toolbar
   * means no SLO here exactly when it means no filter on the charts.
   */
  const resolved: ResolvedVariableValue | undefined =
    DashboardVariableInterpolation.resolveValue(variable);

  if (!resolved) {
    return { state: SloWidgetSourceState.NoSelection };
  }

  if (resolved.multi) {
    if (resolved.multi.length > 1) {
      return { state: SloWidgetSourceState.MultipleSelection };
    }

    const onlyPick: string | undefined = resolved.multi[0];

    if (!onlyPick) {
      return { state: SloWidgetSourceState.NoSelection };
    }

    return {
      state: SloWidgetSourceState.FollowsSelection,
      sloName: onlyPick,
    };
  }

  if (!resolved.scalar) {
    return { state: SloWidgetSourceState.NoSelection };
  }

  return {
    state: SloWidgetSourceState.FollowsSelection,
    sloName: resolved.scalar,
  };
};
