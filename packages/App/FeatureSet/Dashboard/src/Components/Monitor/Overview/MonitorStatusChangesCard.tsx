import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import { getEventDurationText } from "../../../Utils/EventDuration";
import { OverviewSection } from "../../../Utils/OverviewSection";
import RelativeTime from "../../EpisodeView/RelativeTime";
import LiveDuration from "../../EventView/LiveDuration";
import SloOverviewActionLink from "../../Slo/SloOverviewActionLink";
import { getMonitorPageRoute } from "./MonitorOverviewLinks";
import { MONITOR_OVERVIEW_STATUS_ROW_LIMIT } from "./MonitorOverviewSelect";
import MonitorStatusDot from "./MonitorStatusDot";
import MonitorStatusTimeline from "Common/Models/DatabaseModels/MonitorStatusTimeline";
import Route from "Common/Types/API/Route";
import ObjectID from "Common/Types/ObjectID";
import Card from "Common/UI/Components/Card/Card";
import Pill from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import CurrentlyActiveIndicator from "Common/UI/Components/StateTimeline/CurrentlyActiveIndicator";
import MonitoringOffIndicator from "Common/UI/Components/StateTimeline/MonitoringOffIndicator";
import MonitorStatusHistoryUtil, {
  MonitorStatusChangeRow,
} from "Common/Utils/Monitor/MonitorStatusHistoryUtil";
import {
  MonitorFlappingResult,
  detectMonitorFlapping,
} from "Common/Utils/Monitor/MonitorFlapping";
import React, { FunctionComponent, ReactElement } from "react";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { translateRecordName } from "Common/Utils/DefaultRecordNames";
import { StateListType } from "Common/Utils/StateOrder";
import ErrorSentence from "Common/UI/Components/ErrorMessage/ErrorSentence";

export interface ComponentProps {
  monitorId: ObjectID;
  // The newest few timeline rows, newest first.
  statusRows: OverviewSection<Array<MonitorStatusTimeline>>;
}

/*
 * The last few times this monitor changed status, newest first, with how
 * long each lasted. Only the newest open row is ongoing - marked "Currently
 * Active", as on the full status timeline, with a duration that keeps
 * counting: an older row the reconciler has not closed yet is capped at the
 * start of the next one. A status held with monitoring off is marked
 * Monitoring Off, as on the timeline: turning monitoring off or on starts a
 * row of the same status, which would otherwise read as the status twice.
 */
const MonitorStatusChangesCard: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const rows: Array<MonitorStatusTimeline> | null = props.statusRows.value;

  type GetTimeLineFunction = (row: MonitorStatusChangeRow) => ReactElement;

  // How long the status held, and when it started, as one sentence.
  const getTimeLine: GetTimeLineFunction = (
    row: MonitorStatusChangeRow,
  ): ReactElement => {
    const startedAt: ReactElement = <RelativeTime date={row.startsAt} />;

    if (row.isOngoing) {
      return (
        <TranslatedSentence
          template="for {{duration}} · started {{time}}"
          slots={{
            duration: <LiveDuration startDate={row.startsAt} />,
            time: startedAt,
          }}
        />
      );
    }

    if (row.endsAt) {
      return (
        <TranslatedSentence
          template="for {{duration}} · started {{time}}"
          values={{
            duration: getEventDurationText(row.startsAt, row.endsAt),
          }}
          slots={{ time: startedAt }}
        />
      );
    }

    return (
      <TranslatedSentence
        template="started {{time}}"
        slots={{ time: startedAt }}
      />
    );
  };

  type GetBodyFunction = () => ReactElement;

  const getBody: GetBodyFunction = (): ReactElement => {
    if (!rows) {
      if (props.statusRows.status === "forbidden") {
        return (
          <p className="text-sm text-gray-500">
            {translator.translateText(
              "Status history is hidden: you need permission to read the status timeline.",
            )}
          </p>
        );
      }

      if (props.statusRows.status === "error") {
        return (
          <p className="text-sm text-red-700">
            <ErrorSentence
              template="Couldn't load status history. {{error}}"
              error={props.statusRows.error || ""}
            />
          </p>
        );
      }

      return (
        <div
          role="status"
          aria-label={translator.translateText("Loading status changes")}
          className="space-y-2 animate-pulse"
        >
          <div className="h-4 w-5/6 rounded bg-gray-100"></div>
          <div className="h-4 w-2/3 rounded bg-gray-100"></div>
        </div>
      );
    }

    const allChangeRows: Array<MonitorStatusChangeRow> =
      MonitorStatusHistoryUtil.getStatusChangeRows(rows);
    const changeRows: Array<MonitorStatusChangeRow> = allChangeRows.slice(0, 5);
    /*
     * The rows are the monitor's newest MONITOR_OVERVIEW_STATUS_ROW_LIMIT,
     * and n rows hold n - 1 changes at most. When they are all from inside
     * the window, the notice says how many changes it saw at least - "19 or
     * more" - and never a number lower than what happened (#13529).
     */
    const flapping: MonitorFlappingResult = detectMonitorFlapping({
      rows,
      rowLimit: MONITOR_OVERVIEW_STATUS_ROW_LIMIT,
    });
    const flappingCount: { count: string; minutes: string } = {
      count: flapping.transitionCount.toString(),
      minutes: flapping.windowMinutes.toString(),
    };

    return (
      <div>
        {flapping.isFlapping ? (
          <div
            role="status"
            data-testid="monitor-flapping-notice"
            className="mb-3 rounded-lg bg-amber-50 px-3 py-2 text-xs text-amber-900 ring-1 ring-inset ring-amber-200"
          >
            <div className="flex flex-wrap items-center gap-1.5">
              <Pill isMinimal={true} tone={PillTone.Warning} text="Flapping" />
              <span className="font-medium">
                {flapping.mayHaveMoreTransitions
                  ? translator.translateTemplate(
                      "{{count}} or more status changes in the last {{minutes}} minutes",
                      flappingCount,
                    )
                  : translator.translateTemplate(
                      "{{count}} status changes in the last {{minutes}} minutes",
                      flappingCount,
                    )}
              </span>
            </div>
            <div className="mt-1.5">
              <SloOverviewActionLink
                variant="text"
                title="Configure flapping protection"
                to={RouteUtil.populateRouteParams(
                  RouteMap[PageMap.ALERTS_SETTINGS_GROUPING_RULES] as Route,
                )}
              />
            </div>
          </div>
        ) : (
          <></>
        )}
        {changeRows.length === 0 ? (
          <p className="text-sm text-gray-500">
            {translator.translateText("No status recorded yet.")}
          </p>
        ) : (
          <ul
            aria-label={translator.translateText("Recent status changes")}
            className="divide-y divide-gray-100"
          >
            {changeRows.map((row: MonitorStatusChangeRow) => {
              return (
                <li
                  key={row.id}
                  data-testid="monitor-status-change-row"
                  className="py-2.5"
                >
                  <div className="flex flex-wrap items-center gap-2">
                    <MonitorStatusDot color={row.statusColor} />
                    <span className="text-sm font-medium text-gray-900">
                      {translateRecordName(
                        translator,
                        StateListType.MonitorStatus,
                        row.statusName,
                      )}
                    </span>
                    {row.isMonitoringOff ? (
                      <MonitoringOffIndicator pausedBy={row.pausedBy} />
                    ) : (
                      <></>
                    )}
                    {row.isOngoing ? <CurrentlyActiveIndicator /> : <></>}
                  </div>
                  <p className="mt-0.5 text-xs text-gray-500">
                    {getTimeLine(row)}
                  </p>
                </li>
              );
            })}
          </ul>
        )}
        {props.statusRows.refreshError ? (
          <p className="mt-2 text-xs text-gray-500">
            <ErrorSentence
              template="Couldn't refresh status history. {{error}}"
              error={props.statusRows.refreshError || ""}
            />
          </p>
        ) : (
          <></>
        )}
        <div className="mt-3 border-t border-gray-100 pt-3">
          <SloOverviewActionLink
            variant="text"
            title="Full status timeline"
            to={getMonitorPageRoute({
              pageMap: PageMap.MONITOR_VIEW_STATUS_TIMELINE,
              monitorId: props.monitorId,
            })}
          />
        </div>
      </div>
    );
  };

  return (
    <Card
      title="Recent status changes"
      description="The last five times this monitor changed status."
      headerLayout="stacked"
    >
      {getBody()}
    </Card>
  );
};

export default MonitorStatusChangesCard;
