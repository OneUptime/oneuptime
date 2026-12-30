import ObjectID from "Common/Types/ObjectID";
import Alert from "Common/Models/DatabaseModels/Alert";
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
import SeriesDebugHints, {
  SeriesMetricRead,
} from "Common/Types/Monitor/SeriesContext/SeriesDebugHints";
import SeriesLabelDisplay from "Common/Types/Monitor/SeriesContext/SeriesLabelDisplay";
import MonitorType from "Common/Types/Monitor/MonitorType";
import { JSONObject } from "Common/Types/JSON";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import { MONITOR_THROUGH_RELATION_SELECT } from "../../../Components/Monitor/ReadMonitorSteps";
import { PromiseVoidFunction } from "Common/Types/FunctionTypes";
import API from "Common/UI/Utils/API/API";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";

export interface ComponentProps {
  alertId: ObjectID;
  /*
   * The alert's series labels, when the page has already read them with
   * the rest of the alert (null when it has none). Leave it undefined and
   * the card reads them itself.
   */
  seriesLabels?: JSONObject | null | undefined;
  /*
   * Embedded inside the unified Affected Resources card: renders series labels
   * and debug commands as clean inline sections with no nested <Card>.
   */
  hideCard?: boolean | undefined;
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

const AlertAffectedResources: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const alertIdString: string = props.alertId.toString();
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
   * What the check that opened this read: a managed device's commands are
   * those of that reading (#10209), and a part of a cloud is told by it
   * (#18689). Read with the type.
   */
  const [metricsRead, setMetricsRead] = useState<
    Array<SeriesMetricRead> | undefined
  >(undefined);

  const seriesLabels: JSONObject | undefined = hasSeriesLabelsFromPage
    ? normalizeSeriesLabels(props.seriesLabels)
    : fetchedSeriesLabels;

  const fetchSeriesLabels: PromiseVoidFunction = async (): Promise<void> => {
    try {
      const alert: Alert | null = await ModelAPI.getItem({
        modelType: Alert,
        id: props.alertId,
        select: {
          seriesLabels: true,
        },
      });

      setFetchedSeriesLabels(
        normalizeSeriesLabels(alert?.seriesLabels as JSONObject | undefined),
      );
    } catch (err) {
      /*
       * Fetch failure is not worth surfacing - the section simply doesn't
       * render. The main alert detail shows the error state.
       */
      API.getFriendlyMessage(err);
      setFetchedSeriesLabels(undefined);
    }
  };

  /*
   * A request of its own, apart from the labels above: the monitor's type
   * only decides which suggested commands to show, and a read that fails
   * leaves the Affected Resource table without them. What kind of monitor it
   * is is read through the alert, and what its check read is kept on the alert
   * itself, so every reader of it is offered the same commands as its
   * description names.
   */
  const fetchMonitorType: PromiseVoidFunction = async (): Promise<void> => {
    try {
      const alert: Alert | null = await ModelAPI.getItem({
        modelType: Alert,
        id: props.alertId,
        select: {
          monitor: MONITOR_THROUGH_RELATION_SELECT,
          telemetryQuery: true,
        },
      });

      setMonitorType(alert?.monitor?.monitorType);
      setMetricsRead(
        SeriesDebugHints.getMetricsReadBy(
          alert?.telemetryQuery?.metricViewData,
        ),
      );
    } catch {
      setMonitorType(undefined);
      setMetricsRead(undefined);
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
  }, [alertIdString, hasSeriesLabelsFromPage]);

  const hasSeriesLabels: boolean = Boolean(seriesLabels);

  // Most alerts are not per-series, and then there are no commands to pick.
  useEffect(() => {
    if (!hasSeriesLabels) {
      setMonitorType(undefined);
      setMetricsRead(undefined);
      return;
    }

    fetchMonitorType().catch(() => {
      // handled inside fetchMonitorType
    });
  }, [alertIdString, hasSeriesLabels]);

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
      metricsRead: metricsRead,
    }).length > 0;

  if (props.hideCard) {
    return (
      <div
        className="mt-3 space-y-3 border-t border-gray-100 pt-3"
        data-testid="embedded-series-affected-resource"
      >
        <div>
          <div className="mb-1.5 text-xs font-medium text-gray-600">
            {translator.translateText("Triggered series resource")}
          </div>
          {hasDisplayLabels ? (
            <SeriesLabelsViewer seriesLabels={seriesLabels} />
          ) : (
            <div className="text-sm text-gray-500">
              {translator.translateText("No resource labels on this alert.")}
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
              <span>{translator.translateText("Debug commands")}</span>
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
                  metricsRead={metricsRead}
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
        description="The specific resource (e.g. host, pod, container) that triggered this alert. Present when a metric monitor is grouped by one or more attributes."
      >
        {hasDisplayLabels ? (
          <SeriesLabelsViewer seriesLabels={seriesLabels} />
        ) : (
          <div className="text-sm text-gray-500">
            {translator.translateText("No resource labels on this alert.")}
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
            metricsRead={metricsRead}
          />
        </Card>
      ) : (
        <Fragment />
      )}
    </Fragment>
  );
};

export default AlertAffectedResources;
