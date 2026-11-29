import ObjectID from "Common/Types/ObjectID";
import Incident from "Common/Models/DatabaseModels/Incident";
import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";
import Card from "Common/UI/Components/Card/Card";
import Icon from "Common/UI/Components/Icon/Icon";
import IconProp from "Common/Types/Icon/IconProp";
import SeriesLabelsViewer from "Common/UI/Components/Monitor/SeriesLabelsViewer";
import SeriesDebugCommandsViewer from "Common/UI/Components/Monitor/SeriesDebugCommandsViewer";
import SeriesDebugHints from "Common/Types/Monitor/SeriesContext/SeriesDebugHints";
import SeriesLabelDisplay from "Common/Types/Monitor/SeriesContext/SeriesLabelDisplay";
import MonitorType from "Common/Types/Monitor/MonitorType";
import { JSONObject } from "Common/Types/JSON";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import {
  MONITOR_THROUGH_RELATION_SELECT,
  readMetricNamesOfMonitor,
} from "../../../Components/Monitor/ReadMonitorSteps";
import { PromiseVoidFunction } from "Common/Types/FunctionTypes";
import API from "Common/UI/Utils/API/API";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";

export interface ComponentProps {
  incidentId: ObjectID;
  /*
   * The incident's series labels, when the page has already read them with
   * the rest of the incident (null when it has none). Leave it undefined and
   * the card reads them itself.
   */
  seriesLabels?: JSONObject | null | undefined;
  /*
   * Embedded inside the unified Affected Resources card: renders series labels
   * and debug commands as clean inline sections with no nested <Card>.
   */
  embedded?: boolean | undefined;
}

type NormalizeLabelsFunction = (
  labels: JSONObject | null | undefined,
) => JSONObject | undefined;

const normalizeSeriesLabels: NormalizeLabelsFunction = (
  labels: JSONObject | null | undefined,
): JSONObject | undefined => {
  if (!labels || Object.keys(labels).length === 0) {
    return undefined;
  }

  return labels;
};

const IncidentAffectedResources: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const incidentIdString: string = props.incidentId.toString();
  const hasSeriesLabelsFromPage: boolean = props.seriesLabels !== undefined;

  const [fetchedSeriesLabels, setFetchedSeriesLabels] = useState<
    JSONObject | undefined
  >(undefined);
  /*
   * The monitor type decides which commands make sense for this series
   * (kubectl vs docker vs df), so it is fetched alongside the labels.
   */
  const [monitorType, setMonitorType] = useState<MonitorType | undefined>(
    undefined,
  );
  /*
   * The metrics the monitor's steps read: a managed device's commands are
   * those of the reading its monitor opened this for (#10209). Read with
   * the type.
   */
  const [metricNames, setMetricNames] = useState<Array<string> | undefined>(
    undefined,
  );

  const seriesLabels: JSONObject | undefined = hasSeriesLabelsFromPage
    ? normalizeSeriesLabels(props.seriesLabels)
    : fetchedSeriesLabels;

  const fetchSeriesLabels: PromiseVoidFunction = async (): Promise<void> => {
    try {
      const incident: Incident | null = await ModelAPI.getItem({
        modelType: Incident,
        id: props.incidentId,
        select: {
          seriesLabels: true,
        },
      });

      setFetchedSeriesLabels(
        normalizeSeriesLabels(incident?.seriesLabels as JSONObject | undefined),
      );
    } catch (err) {
      /*
       * Fetch failure is not worth surfacing - the section simply doesn't
       * render. The main incident detail shows the error state.
       */
      API.getFriendlyMessage(err);
      setFetchedSeriesLabels(undefined);
    }
  };

  /*
   * A request of its own, apart from the labels above: the monitor's type
   * only decides which suggested commands to show, and a read that fails
   * leaves the Affected Resource table without them. Which monitor it is
   * and what kind are read through the incident, as every reader of the
   * incident may; the metrics a Metrics monitor's steps read, which only
   * its commands name, on the monitor itself by the reader's own read: no
   * relation reads a monitor's steps (#10309). A reader who may not read
   * the monitor is offered every command of the resource instead.
   */
  const fetchMonitorType: PromiseVoidFunction = async (): Promise<void> => {
    try {
      const incident: Incident | null = await ModelAPI.getItem({
        modelType: Incident,
        id: props.incidentId,
        select: {
          monitors: MONITOR_THROUGH_RELATION_SELECT,
        },
      });

      /*
       * An incident can be attached to several monitors, but a
       * per-series incident is always created by exactly one criteria on
       * one monitor, so the first is the one that raised it.
       */
      const monitor: Monitor | undefined = incident?.monitors?.[0];
      // Read first, so the commands are drawn once, for what the monitor reads.
      const metricNames: Array<string> | undefined =
        await readMetricNamesOfMonitor(monitor);

      setMonitorType(monitor?.monitorType);
      setMetricNames(metricNames);
    } catch {
      setMonitorType(undefined);
      setMetricNames(undefined);
    }
  };

  /*
   * Keyed on the id's string: the page builds a new ObjectID on every render,
   * and keying on that instance re-read the row each time the page did.
   */
  useEffect(() => {
    if (hasSeriesLabelsFromPage) {
      return;
    }

    fetchSeriesLabels().catch(() => {
      // handled inside fetchSeriesLabels
    });
  }, [incidentIdString, hasSeriesLabelsFromPage]);

  const hasSeriesLabels: boolean = Boolean(seriesLabels);

  // Most incidents are not per-series, and then there are no commands to pick.
  useEffect(() => {
    if (!hasSeriesLabels) {
      setMonitorType(undefined);
      setMetricNames(undefined);
      return;
    }

    fetchMonitorType().catch(() => {
      // handled inside fetchMonitorType
    });
  }, [incidentIdString, hasSeriesLabels]);

  const [isDebugCommandsOpen, setIsDebugCommandsOpen] =
    useState<boolean>(false);

  if (!seriesLabels) {
    return <Fragment />;
  }

  const hasDisplayLabels: boolean =
    SeriesLabelDisplay.getDisplayLabels(seriesLabels).length > 0;

  const hasDebugCommands: boolean =
    SeriesDebugHints.getDebugCommands({
      monitorType: monitorType,
      seriesLabels: seriesLabels,
      metricNames: metricNames,
    }).length > 0;

  if (props.embedded) {
    return (
      <div
        className="mt-3 space-y-3 border-t border-gray-100 pt-3"
        data-testid="embedded-series-affected-resource"
      >
        <div>
          <div className="mb-1.5 text-xs font-medium text-gray-600">
            {translator.translateText("Triggered series resource") ||
              "Triggered series resource"}
          </div>
          {hasDisplayLabels ? (
            <SeriesLabelsViewer seriesLabels={seriesLabels} />
          ) : (
            <div className="text-sm text-gray-500">
              {translator.translateText("No resource labels on this incident.")}
            </div>
          )}
        </div>
        {hasDebugCommands ? (
          <div className="border-t border-gray-100 pt-2.5">
            <button
              type="button"
              data-testid="embedded-debug-commands-toggle"
              aria-expanded={isDebugCommandsOpen}
              onClick={() => {
                setIsDebugCommandsOpen((open: boolean): boolean => {
                  return !open;
                });
              }}
              className="flex w-full items-center justify-between rounded-md py-1 text-left text-xs font-medium text-gray-700 hover:text-gray-900 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
            >
              <span>
                {translator.translateText("Debug commands") || "Debug commands"}
              </span>
              <Icon
                icon={
                  isDebugCommandsOpen
                    ? IconProp.ChevronUp
                    : IconProp.ChevronDown
                }
                className="h-4 w-4 shrink-0 text-gray-500"
              />
            </button>
            {isDebugCommandsOpen ? (
              <div className="mt-2">
                <SeriesDebugCommandsViewer
                  monitorType={monitorType}
                  seriesLabels={seriesLabels}
                  metricNames={metricNames}
                />
              </div>
            ) : (
              <Fragment />
            )}
          </div>
        ) : (
          <Fragment />
        )}
      </div>
    );
  }

  return (
    <Fragment>
      <Card
        title="Affected Resource"
        description="The specific resource (e.g. host, pod, container) that triggered this incident. Present when a metric monitor is grouped by one or more attributes."
      >
        {hasDisplayLabels ? (
          <SeriesLabelsViewer seriesLabels={seriesLabels} />
        ) : (
          <div className="text-sm text-gray-500">
            {translator.translateText("No resource labels on this incident.")}
          </div>
        )}
      </Card>
      {hasDebugCommands ? (
        <Card
          title="Debug commands"
          description="Read-only commands for this exact resource, already filled in. Nothing here changes state."
        >
          <SeriesDebugCommandsViewer
            monitorType={monitorType}
            seriesLabels={seriesLabels}
            metricNames={metricNames}
          />
        </Card>
      ) : (
        <Fragment />
      )}
    </Fragment>
  );
};

export default IncidentAffectedResources;
