import React, { FunctionComponent, ReactElement } from "react";
import IconProp from "Common/Types/Icon/IconProp";
import Icon from "Common/UI/Components/Icon/Icon";
import Tooltip from "Common/UI/Components/Tooltip/Tooltip";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";

/*
 * Standardized Telemetry Explorer action buttons (#11684):
 * Create Monitor, Add to Dashboard, and Declare Incident.
 *
 * Every button keeps its words at every width (Docs/ux/README.md
 * #one-control-for-one-job — ButtonWordsAtEveryWidthGuard), matching
 * the toolbar ergonomics of TelemetryViewer and LogsViewer.
 */

const TOOLBAR_ACTION_CLASS_NAME: string =
  "inline-flex items-center gap-1.5 rounded-md border border-gray-200 bg-white px-2.5 py-1.5 text-xs font-medium text-gray-700 shadow-sm transition-colors hover:border-gray-300 hover:bg-gray-50 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-400";

const INCIDENT_ACTION_CLASS_NAME: string =
  "inline-flex items-center gap-1.5 rounded-md border border-red-200 bg-white px-2.5 py-1.5 text-xs font-medium text-red-700 shadow-sm transition-colors hover:border-red-300 hover:bg-red-50 focus:outline-none focus-visible:ring-2 focus-visible:ring-red-400";

export interface TelemetryExplorerActionBarProps {
  /** Signal prefix for stable data-testid attributes (e.g. "metrics", "traces", "exceptions", "profiles", "promql"). */
  testIdPrefix: string;
  onCreateMonitor?: (() => void) | undefined;
  createMonitorTooltip?: string | undefined;
  isCreateMonitorTooltipTranslated?: boolean | undefined;
  onAddToDashboard?: (() => void) | undefined;
  addToDashboardTooltip?: string | undefined;
  isAddToDashboardTooltipTranslated?: boolean | undefined;
  onDeclareIncident?: (() => void) | undefined;
  declareIncidentTooltip?: string | undefined;
  isDeclareIncidentTooltipTranslated?: boolean | undefined;
}

const TelemetryExplorerActionBar: FunctionComponent<
  TelemetryExplorerActionBarProps
> = (props: TelemetryExplorerActionBarProps): ReactElement | null => {
  const translator: Translator = useTranslator();

  if (
    !props.onCreateMonitor &&
    !props.onAddToDashboard &&
    !props.onDeclareIncident
  ) {
    return null;
  }

  return (
    <>
      {props.onCreateMonitor && (
        <Tooltip
          text={
            props.createMonitorTooltip ||
            "Create a monitor to get alerted from this view."
          }
          isTextTranslated={
            props.createMonitorTooltip
              ? props.isCreateMonitorTooltipTranslated
              : false
          }
        >
          <button
            type="button"
            className={TOOLBAR_ACTION_CLASS_NAME}
            onClick={props.onCreateMonitor}
            data-testid={`${props.testIdPrefix}-create-monitor`}
          >
            <Icon icon={IconProp.Bell} className="h-3.5 w-3.5" />
            <span data-testid={`${props.testIdPrefix}-create-monitor-label`}>
              {translator.translateText("Create monitor")}
            </span>
          </button>
        </Tooltip>
      )}

      {props.onAddToDashboard && (
        <Tooltip
          text={
            props.addToDashboardTooltip ||
            "Add this telemetry view as a widget on a dashboard."
          }
          isTextTranslated={
            props.addToDashboardTooltip
              ? props.isAddToDashboardTooltipTranslated
              : false
          }
        >
          <button
            type="button"
            className={TOOLBAR_ACTION_CLASS_NAME}
            onClick={props.onAddToDashboard}
            data-testid={`${props.testIdPrefix}-add-to-dashboard`}
          >
            <Icon icon={IconProp.ChartPie} className="h-3.5 w-3.5" />
            <span>{translator.translateText("Add to dashboard")}</span>
          </button>
        </Tooltip>
      )}

      {props.onDeclareIncident && (
        <Tooltip
          text={
            props.declareIncidentTooltip ||
            "Declare an incident with this view's context pre-filled."
          }
          isTextTranslated={
            props.declareIncidentTooltip
              ? props.isDeclareIncidentTooltipTranslated
              : false
          }
        >
          <button
            type="button"
            className={INCIDENT_ACTION_CLASS_NAME}
            onClick={props.onDeclareIncident}
            data-testid={`${props.testIdPrefix}-declare-incident`}
          >
            <Icon icon={IconProp.Alert} className="h-3.5 w-3.5" />
            <span>{translator.translateText("Declare incident")}</span>
          </button>
        </Tooltip>
      )}
    </>
  );
};

export default TelemetryExplorerActionBar;
