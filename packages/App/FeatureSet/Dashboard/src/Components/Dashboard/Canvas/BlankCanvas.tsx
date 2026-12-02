import React, { FunctionComponent, ReactElement } from "react";
import Button, { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Icon from "Common/UI/Components/Icon/Icon";
import DashboardComponentType from "Common/Types/Dashboard/DashboardComponentType";
import IconProp from "Common/Types/Icon/IconProp";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";
import WidgetVisualPreview from "../Toolbar/WidgetVisualPreview";

export interface BlankCanvasStarterPreset {
  componentType: DashboardComponentType;
  label: string;
  description: string;
  icon: IconProp;
  accentClassName: string;
  iconBgClassName: string;
}

export const BLANK_CANVAS_STARTER_PRESETS: ReadonlyArray<BlankCanvasStarterPreset> =
  [
    {
      componentType: DashboardComponentType.Chart,
      label: translationKey("Metric Chart"),
      description: translationKey("Plot metrics over time"),
      icon: IconProp.ChartBar,
      accentClassName: "text-blue-600",
      iconBgClassName: "bg-blue-50 text-blue-600 ring-blue-200",
    },
    {
      componentType: DashboardComponentType.LogChart,
      label: translationKey("Log Volume"),
      description: translationKey("Track logs by severity"),
      icon: IconProp.Logs,
      accentClassName: "text-amber-600",
      iconBgClassName: "bg-amber-50 text-amber-600 ring-amber-200",
    },
    {
      componentType: DashboardComponentType.TraceChart,
      label: translationKey("Trace Latency"),
      description: translationKey("Monitor span latency"),
      icon: IconProp.Waterfall,
      accentClassName: "text-purple-600",
      iconBgClassName: "bg-purple-50 text-purple-600 ring-purple-200",
    },
    {
      componentType: DashboardComponentType.Value,
      label: translationKey("KPI Value"),
      description: translationKey("Highlight a single stat"),
      icon: IconProp.Hashtag,
      accentClassName: "text-indigo-600",
      iconBgClassName: "bg-indigo-50 text-indigo-600 ring-indigo-200",
    },
    {
      componentType: DashboardComponentType.IncidentList,
      label: translationKey("Active Incidents"),
      description: translationKey("List ongoing incidents"),
      icon: IconProp.Alert,
      accentClassName: "text-red-600",
      iconBgClassName: "bg-red-50 text-red-600 ring-red-200",
    },
  ];

export interface ComponentProps {
  isEditMode: boolean;
  /*
   * Starts the board with its first widget: edit mode, with the Add Widget
   * dialog open. Handed in only to someone who may edit the dashboard
   * (DashboardView's edit gate), so a reader is never offered it.
   */
  onAddWidgetClick?: (() => void) | undefined;
  /*
   * One-click starter widget presets: immediately enters edit mode (if needed),
   * drops the chosen widget onto the canvas, and opens its settings. Handed in
   * only to someone who may edit the dashboard.
   */
  onQuickAddWidget?: ((type: DashboardComponentType) => void) | undefined;
  /*
   * Opens DashboardTemplatePicker to populate this blank dashboard in place.
   * Handed in only to someone who may edit the dashboard.
   */
  onStartFromTemplateClick?: (() => void) | undefined;
}

/**
 * Empty state shown when the dashboard has no widgets yet.
 *
 * A dashboard made from Blank Dashboard opens here (Pages/Dashboards), so
 * for someone who may edit it the next step is right on the empty canvas:
 * Add Widget, one-click starter widget presets, or Start from a template.
 * The toolbar's Edit Dashboard is in its ⋯ menu, where a first-time user would
 * not look. While editing, the toolbar's own Add Widget is the way in.
 */
const BlankCanvasElement: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  const offersAddWidget: boolean =
    !props.isEditMode && Boolean(props.onAddWidgetClick);
  const offersStarterPresets: boolean = Boolean(props.onQuickAddWidget);
  const offersTemplatePicker: boolean = Boolean(props.onStartFromTemplateClick);

  let description: string | undefined;

  if (props.isEditMode) {
    description = translator.translateText(
      "Add your first widget from the toolbar above. You can drag and resize widgets anywhere on the grid.",
    );
  } else if (offersAddWidget) {
    description = translator.translateText(
      "Add a chart, a number or a list to start this dashboard.",
    );
  } else {
    description = translator.translateText(
      "This dashboard does not have any widgets.",
    );
  }

  return (
    <div
      className={`mx-3 mt-4 mb-4 rounded-2xl border border-dashed text-center py-14 px-6 sm:px-10 ${
        props.isEditMode
          ? "border-blue-200 bg-blue-50/30"
          : "border-gray-200 bg-gray-50/50"
      }`}
      style={{
        boxShadow: "var(--ou-card-shadow, 0 2px 8px -2px rgba(0, 0, 0, 0.06))",
      }}
      data-testid="dashboard-blank-canvas"
    >
      <div
        className="mx-auto w-14 h-14 rounded-full bg-white border border-gray-200 flex items-center justify-center mb-4"
        style={{
          boxShadow: "var(--ou-card-shadow, 0 1px 3px 0 rgba(0, 0, 0, 0.04))",
        }}
      >
        <svg
          className="w-6 h-6 text-gray-400"
          fill="none"
          viewBox="0 0 24 24"
          strokeWidth="1.5"
          stroke="currentColor"
          aria-hidden="true"
        >
          <path
            strokeLinecap="round"
            strokeLinejoin="round"
            d="M3.75 6A2.25 2.25 0 0 1 6 3.75h2.25A2.25 2.25 0 0 1 10.5 6v2.25a2.25 2.25 0 0 1-2.25 2.25H6a2.25 2.25 0 0 1-2.25-2.25V6ZM3.75 15.75A2.25 2.25 0 0 1 6 13.5h2.25a2.25 2.25 0 0 1 2.25 2.25V18a2.25 2.25 0 0 1-2.25 2.25H6A2.25 2.25 0 0 1 3.75 18v-2.25ZM13.5 6a2.25 2.25 0 0 1 2.25-2.25H18A2.25 2.25 0 0 1 20.25 6v2.25A2.25 2.25 0 0 1 18 10.5h-2.25a2.25 2.25 0 0 1-2.25-2.25V6ZM13.5 15.75a2.25 2.25 0 0 1 2.25-2.25H18a2.25 2.25 0 0 1 2.25 2.25V18A2.25 2.25 0 0 1 18 20.25h-2.25a2.25 2.25 0 0 1-2.25-2.25v-2.25Z"
          />
        </svg>
      </div>
      <h3 className="text-sm font-semibold text-gray-700 mb-1">
        {translator.translateText("No widgets yet")}
      </h3>
      <p className="text-sm text-gray-500 max-w-md mx-auto">{description}</p>
      {offersAddWidget ? (
        <div className="mt-5 flex flex-wrap items-center justify-center gap-2.5">
          <Button
            title="Add Widget"
            icon={IconProp.Add}
            buttonStyle={ButtonStyleType.PRIMARY}
            dataTestId="dashboard-blank-canvas-add-widget"
            onClick={() => {
              props.onAddWidgetClick?.();
            }}
          />
          {offersTemplatePicker ? (
            <Button
              title="Start from a template"
              icon={IconProp.Template}
              buttonStyle={ButtonStyleType.OUTLINE}
              dataTestId="dashboard-blank-canvas-start-from-template"
              onClick={() => {
                props.onStartFromTemplateClick?.();
              }}
            />
          ) : (
            <></>
          )}
        </div>
      ) : offersTemplatePicker ? (
        <div className="mt-5 flex justify-center">
          <Button
            title="Start from a template"
            icon={IconProp.Template}
            buttonStyle={ButtonStyleType.OUTLINE}
            dataTestId="dashboard-blank-canvas-start-from-template"
            onClick={() => {
              props.onStartFromTemplateClick?.();
            }}
          />
        </div>
      ) : (
        <></>
      )}

      {offersStarterPresets ? (
        <div
          className="mt-8 mx-auto max-w-4xl text-left"
          data-testid="dashboard-blank-canvas-starters"
        >
          <p className="mb-3 text-center text-xs font-semibold uppercase tracking-wider text-gray-500">
            {translator.translateText("Or quick-add a starter widget")}
          </p>
          <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-5">
            {BLANK_CANVAS_STARTER_PRESETS.map(
              (preset: BlankCanvasStarterPreset): ReactElement => {
                return (
                  <button
                    key={preset.componentType}
                    type="button"
                    data-testid={`dashboard-blank-canvas-starter-${preset.componentType}`}
                    onClick={() => {
                      props.onQuickAddWidget?.(preset.componentType);
                    }}
                    className="group flex flex-col gap-2 rounded-xl border border-gray-200 bg-white p-3 text-left transition-all hover:border-indigo-300 hover:bg-indigo-50/30 hover:shadow-sm focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
                  >
                    <WidgetVisualPreview
                      type={preset.componentType}
                      accentClassName={preset.accentClassName}
                      className="h-11"
                    />
                    <div className="flex items-start gap-2">
                      <span
                        className={`flex h-6 w-6 shrink-0 items-center justify-center rounded-md ring-1 ring-inset ${preset.iconBgClassName}`}
                      >
                        <Icon icon={preset.icon} className="h-3.5 w-3.5" />
                      </span>
                      <div className="min-w-0 flex-1">
                        <div className="truncate text-xs font-semibold text-gray-800 group-hover:text-indigo-700">
                          {translator.translateText(preset.label)}
                        </div>
                        <div className="mt-0.5 line-clamp-2 text-xs text-gray-500">
                          {translator.translateText(preset.description)}
                        </div>
                      </div>
                    </div>
                  </button>
                );
              },
            )}
          </div>
        </div>
      ) : (
        <></>
      )}
    </div>
  );
};

export default BlankCanvasElement;
