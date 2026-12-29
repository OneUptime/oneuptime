import { isOnCallTestPage } from "Common/Types/OnCallDutyPolicy/OnCallTestPage";
import Route from "Common/Types/API/Route";
import Select from "Common/Types/BaseDatabase/Select";
import ObjectID from "Common/Types/ObjectID";
import Alert from "Common/Models/DatabaseModels/Alert";
import AlertEpisode from "Common/Models/DatabaseModels/AlertEpisode";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Incident from "Common/Models/DatabaseModels/Incident";
import IncidentEpisode from "Common/Models/DatabaseModels/IncidentEpisode";
import OnCallDutyPolicyExecutionLog from "Common/Models/DatabaseModels/OnCallDutyPolicyExecutionLog";
import IsolatedText from "Common/UI/Components/IsolatedText/IsolatedText";
import TableEmptyValue from "Common/UI/Components/Table/TableEmptyValue";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";
import { getLineDirection } from "Common/UI/Utils/LineDirection";
import PermissionGate, { ModelAction } from "Common/UI/Utils/PermissionGate";
import { translationKey, Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";
import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import AppLink from "../../AppLink/AppLink";

/*
 * WHAT TRIGGERED AN ON-CALL RUN (#16336), said the same way wherever a page
 * names it: a run's row in the on-call logs and the top of its own page, and
 * a person's own pages in User Settings.
 *
 * An incident, an alert or an episode is named by its kind, its number and
 * its title, and opens its page. A reader who may read none of its kind - an
 * on-call viewer reads the logs, and the titles in them, but no incident -
 * reads the same words as text, not as a link to a page that refuses them.
 * One deleted since is said to be: the run outlives it, and keeps its id.
 *
 * A test page has no record behind it (OnCallTestPage): it says so, or which
 * monitor's fire drill it was part of (#9386).
 */

/*
 * A list's "Triggered By" column wraps a long title, inside a cap of its own:
 * a table cell stays on one line unless its column says otherwise, and one
 * long title pushed when the run was triggered, and how it stands, past the
 * card's edge.
 *
 * And it has a floor. Beside the side menu on a laptop the table is short of
 * room, and a column that may wrap is then given the least it can take:
 * without a floor that is its longest word, and a title folded to a word or
 * two a line.
 */
export const ON_CALL_LOGS_TRIGGERED_BY_COLUMN_MAX_WIDTH_CLASS_NAME: string =
  "max-w-sm";
export const ON_CALL_LOGS_TRIGGERED_BY_COLUMN_MIN_WIDTH_CLASS_NAME: string =
  "min-w-[12rem]";

// What a run, and a person's own page of it, both keep of what triggered them.
type TriggerColumn =
  | "triggeredByIncident"
  | "triggeredByIncidentId"
  | "triggeredByAlert"
  | "triggeredByAlertId"
  | "triggeredByAlertEpisode"
  | "triggeredByAlertEpisodeId"
  | "triggeredByIncidentEpisode"
  | "triggeredByIncidentEpisodeId"
  | "userNotificationEventType";

// And a run alone, of the fire drill a test was part of.
type FireDrillColumn =
  | "testPageFireDrillId"
  | "testPageFireDrillMonitor"
  | "testPageFireDrillMonitorId";

/*
 * What a read asks for, for RunTrigger to say what triggered a run or a
 * page. The ids are asked for beside the records: one with an id and no
 * record names something deleted since.
 */
export const RUN_TRIGGER_SELECT: Required<
  Pick<Select<OnCallDutyPolicyExecutionLog>, TriggerColumn>
> = {
  triggeredByIncident: {
    title: true,
    incidentNumber: true,
    incidentNumberWithPrefix: true,
  },
  triggeredByIncidentId: true,
  triggeredByAlert: {
    title: true,
    alertNumber: true,
    alertNumberWithPrefix: true,
  },
  triggeredByAlertId: true,
  triggeredByAlertEpisode: {
    title: true,
    episodeNumber: true,
    episodeNumberWithPrefix: true,
  },
  triggeredByAlertEpisodeId: true,
  triggeredByIncidentEpisode: {
    title: true,
    episodeNumber: true,
    episodeNumberWithPrefix: true,
  },
  triggeredByIncidentEpisodeId: true,
  // A test page says so, with no record behind it.
  userNotificationEventType: true,
};

// A test's fire drill, with the monitor it rehearsed (#9386).
export const RUN_FIRE_DRILL_SELECT: Required<
  Pick<Select<OnCallDutyPolicyExecutionLog>, FireDrillColumn>
> = {
  testPageFireDrillId: true,
  testPageFireDrillMonitorId: true,
  testPageFireDrillMonitor: {
    name: true,
  },
};

export type TriggeredRun = Partial<
  Pick<OnCallDutyPolicyExecutionLog, TriggerColumn | FireDrillColumn>
>;

// The record that triggered a run, as this names it.
interface TriggeringRecord {
  // "Incident", a line of its own above its number and title.
  kind: string;
  // What is said in place of all three once it is deleted.
  deletedLabel: string;
  modelType: { new (): BaseModel };
  viewPage: PageMap;
  // Undefined when the run names one that is gone.
  record: { id: string; number: string; title: string } | undefined;
}

type GetNumberFunction = (
  withPrefix: string | undefined,
  number: number | undefined,
) => string;

// "INC-42", or "#42" from before its project gave its numbers a prefix.
const getNumber: GetNumberFunction = (
  withPrefix: string | undefined,
  number: number | undefined,
): string => {
  return withPrefix || (number ? `#${number}` : "");
};

/*
 * The record a run was triggered by, or null when it names none. A run
 * names one at most.
 */
export function getTriggeringRecord(
  run: TriggeredRun,
): TriggeringRecord | null {
  const incident: Incident | undefined = run.triggeredByIncident;
  const alert: Alert | undefined = run.triggeredByAlert;
  const alertEpisode: AlertEpisode | undefined = run.triggeredByAlertEpisode;
  const incidentEpisode: IncidentEpisode | undefined =
    run.triggeredByIncidentEpisode;

  if (incident || run.triggeredByIncidentId) {
    return {
      kind: translationKey("Incident"),
      deletedLabel: translationKey("Deleted incident"),
      modelType: Incident,
      viewPage: PageMap.INCIDENT_VIEW,
      record: incident && {
        id: incident._id || "",
        number: getNumber(
          incident.incidentNumberWithPrefix,
          incident.incidentNumber,
        ),
        title: incident.title || "",
      },
    };
  }

  if (alert || run.triggeredByAlertId) {
    return {
      kind: translationKey("Alert"),
      deletedLabel: translationKey("Deleted alert"),
      modelType: Alert,
      viewPage: PageMap.ALERT_VIEW,
      record: alert && {
        id: alert._id || "",
        number: getNumber(alert.alertNumberWithPrefix, alert.alertNumber),
        title: alert.title || "",
      },
    };
  }

  if (alertEpisode || run.triggeredByAlertEpisodeId) {
    return {
      kind: translationKey("Alert Episode"),
      deletedLabel: translationKey("Deleted alert episode"),
      modelType: AlertEpisode,
      viewPage: PageMap.ALERT_EPISODE_VIEW,
      record: alertEpisode && {
        id: alertEpisode._id || "",
        number: getNumber(
          alertEpisode.episodeNumberWithPrefix,
          alertEpisode.episodeNumber,
        ),
        title: alertEpisode.title || "",
      },
    };
  }

  if (incidentEpisode || run.triggeredByIncidentEpisodeId) {
    return {
      kind: translationKey("Incident Episode"),
      deletedLabel: translationKey("Deleted incident episode"),
      modelType: IncidentEpisode,
      viewPage: PageMap.INCIDENT_EPISODE_VIEW,
      record: incidentEpisode && {
        id: incidentEpisode._id || "",
        number: getNumber(
          incidentEpisode.episodeNumberWithPrefix,
          incidentEpisode.episodeNumber,
        ),
        title: incidentEpisode.title || "",
      },
    };
  }

  return null;
}

export const ON_CALL_LOGS_TEST_PAGE: string = translationKey(
  "Test page: no incident or alert",
);

/*
 * A test a monitor's fire drill started (#9386): it was part of a fire
 * drill of that monitor, named and linked - or of one deleted since, whose
 * reference cleared itself as the monitor went.
 */
export const ON_CALL_LOGS_FIRE_DRILL: string = translationKey(
  "Fire drill of monitor {{monitor}}: no incident or alert",
);

export const ON_CALL_LOGS_FIRE_DRILL_MONITOR_DELETED: string = translationKey(
  "Fire drill of a monitor that was deleted: no incident or alert",
);

/*
 * What started a fire drill's test (#9386), where a run's record would be:
 * a fire drill of the monitor, whose name opens it - the drill's other
 * tests are its other policies', and its card says how the last one went.
 */
export const FireDrillTrigger: FunctionComponent<{
  run: Pick<TriggeredRun, FireDrillColumn>;
}> = (props: { run: Pick<TriggeredRun, FireDrillColumn> }): ReactElement => {
  const translator: Translator = useTranslator();
  const monitorId: ObjectID | undefined = props.run.testPageFireDrillMonitorId;
  const monitorName: string =
    props.run.testPageFireDrillMonitor?.name?.toString() || "";

  if (!monitorId) {
    return (
      <p data-testid="execution-log-fire-drill-trigger">
        {translator.translateText(ON_CALL_LOGS_FIRE_DRILL_MONITOR_DELETED)}
      </p>
    );
  }

  return (
    <p data-testid="execution-log-fire-drill-trigger">
      <TranslatedSentence
        template={ON_CALL_LOGS_FIRE_DRILL}
        slots={{
          monitor: (
            <AppLink
              className="hover:underline"
              to={RouteUtil.populateRouteParams(
                RouteMap[PageMap.MONITOR_VIEW] as Route,
                { modelId: new ObjectID(monitorId.toString()) },
              )}
              dataTestId="execution-log-fire-drill-monitor"
            >
              <span>{monitorName || monitorId.toString()}</span>
            </AppLink>
          ),
        }}
      />
    </p>
  );
};

export interface ComponentProps {
  run: TriggeredRun;
}

const RunTrigger: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const triggering: TriggeringRecord | null = getTriggeringRecord(props.run);

  if (!triggering) {
    if (!isOnCallTestPage(props.run)) {
      return <TableEmptyValue />;
    }

    if (props.run.testPageFireDrillId) {
      return <FireDrillTrigger run={props.run} />;
    }

    return (
      <p data-testid="execution-log-test-page-trigger">
        {translator.translateText(ON_CALL_LOGS_TEST_PAGE)}
      </p>
    );
  }

  if (!triggering.record) {
    return (
      <p className="text-gray-500" data-testid="on-call-run-trigger-deleted">
        {translator.translateText(triggering.deletedLabel)}
      </p>
    );
  }

  /*
   * "INC-42 Checkout is failing": the number and the title, one link, with a
   * space between them that is read out and copied with them. They read the
   * title's way (LineDirection): an English title's number is before it on a
   * Persian page too, not after its first line.
   */
  const name: ReactElement = (
    <span
      dir={getLineDirection(triggering.record.title, translator.language)}
      data-testid="on-call-run-trigger-name"
    >
      {triggering.record.number ? (
        <>
          <IsolatedText
            text={triggering.record.number}
            className="whitespace-nowrap font-medium"
          />{" "}
        </>
      ) : null}
      <IsolatedText text={triggering.record.title} />
    </span>
  );

  return (
    <div data-testid="on-call-run-trigger">
      <p className="text-xs text-gray-500">
        {translator.translateText(triggering.kind)}
      </p>
      {PermissionGate.check(new triggering.modelType(), ModelAction.Read)
        .isAllowed ? (
        <AppLink
          className="hover:underline"
          to={RouteUtil.populateRouteParams(
            RouteMap[triggering.viewPage] as Route,
            { modelId: new ObjectID(triggering.record.id) },
          )}
        >
          {name}
        </AppLink>
      ) : (
        name
      )}
    </div>
  );
};

export default RunTrigger;
