import React, { FunctionComponent, ReactElement } from "react";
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
  /*
   * One click on a card: enters edit mode (if needed), drops the chosen
   * widget onto the canvas, and opens its settings.
   */
  onQuickAddWidget: (type: DashboardComponentType) => void;
}

/*
 * The empty board's one-click starter widgets, for someone who may edit it:
 * the dashboard's page hands them to its canvas (BlankCanvas,
 * starterWidgets).
 */
const BlankCanvasStarterWidgets: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  return (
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
                  props.onQuickAddWidget(preset.componentType);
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
  );
};

export default BlankCanvasStarterWidgets;
