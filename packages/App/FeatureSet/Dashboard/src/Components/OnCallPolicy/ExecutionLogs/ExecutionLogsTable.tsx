import { ErrorFunction, VoidFunction } from "Common/Types/FunctionTypes";
import ObjectID from "Common/Types/ObjectID";
import OnCallDutyPolicyStatus from "Common/Types/OnCallDutyPolicy/OnCallDutyPolicyStatus";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import IconProp from "Common/Types/Icon/IconProp";
import ConfirmModal from "Common/UI/Components/Modal/ConfirmModal";
import Filter from "Common/UI/Components/ModelFilter/Filter";
import Columns from "Common/UI/Components/ModelTable/Columns";
import ModelTable from "Common/UI/Components/ModelTable/ModelTable";
import FieldType from "Common/UI/Components/Types/FieldType";
import Query from "Common/Types/BaseDatabase/Query";
import ProjectUtil from "Common/UI/Utils/Project";
import OnCallDutyPolicy from "Common/Models/DatabaseModels/OnCallDutyPolicy";
import OnCallDutyPolicyExecutionLog from "Common/Models/DatabaseModels/OnCallDutyPolicyExecutionLog";
import React, { FunctionComponent, ReactElement, useState } from "react";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import PageMap from "../../../Utils/PageMap";
import UserElement from "../../../Components/User/User";
import { translationKey, Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { getOnCallPolicyRunStatusFilterOptions } from "./OnCallLogStatusLabels";
import RunPolicy, { RUN_POLICY_SELECT } from "./RunPolicy";
import RunStatus, { RUN_STATUS_SELECT } from "./RunStatus";
import RunTrigger, {
  ON_CALL_LOGS_TRIGGERED_BY_COLUMN_MAX_WIDTH_CLASS_NAME,
  ON_CALL_LOGS_TRIGGERED_BY_COLUMN_MIN_WIDTH_CLASS_NAME,
  RUN_FIRE_DRILL_SELECT,
  RUN_TRIGGER_SELECT,
} from "./RunTrigger";
import WaitingRunLine from "./WaitingRunLine";
import {
  getOnCallRunWords,
  ON_CALL_LOG_DIALOG_LINE_CLASS_NAME,
} from "./OnCallLogLineWords";
import ResultLine from "../../OnCallTestPage/ResultLine";
import TableEmptyValue from "Common/UI/Components/Table/TableEmptyValue";

/*
 * "Policy Name" - a policy's name or, for a direct page, the workflow that
 * started it - holds what people wrote, and wraps it, as "Triggered By" does
 * (RunTrigger). A table cell stays on one line unless its column says
 * otherwise, so one long name took the row's width for itself, and when the
 * run was triggered and how it stands began past the card's right edge. Its
 * cap makes it wrap before it crowds the columns after it.
 */
export const ON_CALL_LOGS_NAME_COLUMN_MAX_WIDTH_CLASS_NAME: string = "max-w-xs";

/*
 * What the empty list says. One policy's own logs are about that policy;
 * the project's, an incident's and an alert's list direct pages too, which
 * no policy ran.
 */
export const POLICY_HAS_NOT_RUN_MESSAGE: string = translationKey(
  "This policy has not executed so far.",
);
export const NOBODY_PAGED_YET_MESSAGE: string = translationKey(
  "Nobody has been paged so far.",
);

export interface ComponentProps {
  onCallDutyPolicyId?: ObjectID | undefined; // if this is undefined. then it'll show logs for all policies.
  incidentId?: ObjectID | undefined;
  alertId?: ObjectID | undefined;
  alertEpisodeId?: ObjectID | undefined;
  incidentEpisodeId?: ObjectID | undefined;
}

const ExecutionLogsTable: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [showViewStatusMessageModal, setShowViewStatusMessageModal] =
    useState<boolean>(false);
  /*
   * The run whose message the dialog shows. A waiting run's line is worded
   * from the run, as its row words it (WaitingRunLine, #7552); any other
   * run's from how it ended, in the reader's words, or as written
   * (OnCallLogLineWords, #8330).
   */
  const [statusRun, setStatusRun] =
    useState<OnCallDutyPolicyExecutionLog | null>(null);

  const query: Query<OnCallDutyPolicyExecutionLog> = {
    projectId: ProjectUtil.getCurrentProjectId()!,
  };

  if (props.onCallDutyPolicyId) {
    query.onCallDutyPolicyId = props.onCallDutyPolicyId.toString();
  }

  if (props.incidentId) {
    query.triggeredByIncidentId = props.incidentId;
  }

  if (props.alertId) {
    query.triggeredByAlertId = props.alertId;
  }

  if (props.alertEpisodeId) {
    query.triggeredByAlertEpisodeId = props.alertEpisodeId;
  }

  if (props.incidentEpisodeId) {
    query.triggeredByIncidentEpisodeId = props.incidentEpisodeId;
  }

  let columns: Columns<OnCallDutyPolicyExecutionLog> = [];
  let filters: Array<Filter<OnCallDutyPolicyExecutionLog>> = [];

  if (!props.onCallDutyPolicyId) {
    // add a column for the policy name
    columns = columns.concat([
      {
        field: {
          onCallDutyPolicy: {
            name: true,
          },
        },
        title: "Policy Name",
        type: FieldType.Element,
        // A long name wraps inside the column rather than widening the table.
        wrapContent: true,
        wrapMaxWidthClassName: ON_CALL_LOGS_NAME_COLUMN_MAX_WIDTH_CLASS_NAME,
        getElement: (item: OnCallDutyPolicyExecutionLog): ReactElement => {
          return <RunPolicy run={item} />;
        },
      },
    ]);

    filters = filters.concat([
      {
        title: "On-Call Policy",
        type: FieldType.Entity,
        field: {
          onCallDutyPolicy: true,
        },
        filterEntityType: OnCallDutyPolicy,
        filterQuery: {
          projectId: ProjectUtil.getCurrentProjectId()!,
        },
        filterDropdownField: {
          label: "name",
          value: "_id",
        },
      },
    ]);
  }

  filters = filters.concat([
    {
      title: "Status",
      type: FieldType.Dropdown,
      field: {
        status: true,
      },
      // In the words each row's pill draws.
      filterDropdownOptions: getOnCallPolicyRunStatusFilterOptions(),
    },
    {
      title: "Triggered at",
      type: FieldType.Date,
      field: {
        createdAt: true,
      },
    },
  ]);

  columns = columns.concat([
    {
      field: {
        triggeredByIncident: RUN_TRIGGER_SELECT.triggeredByIncident,
      },
      title: "Triggered By",
      type: FieldType.Element,
      // A long title wraps inside the column, which keeps a readable width.
      wrapContent: true,
      wrapMaxWidthClassName:
        ON_CALL_LOGS_TRIGGERED_BY_COLUMN_MAX_WIDTH_CLASS_NAME,
      contentClassName: ON_CALL_LOGS_TRIGGERED_BY_COLUMN_MIN_WIDTH_CLASS_NAME,
      getElement: (item: OnCallDutyPolicyExecutionLog): ReactElement => {
        return <RunTrigger run={item} />;
      },
    },
    {
      field: {
        createdAt: true,
      },
      title: "Triggered at",
      type: FieldType.DateTime,
      /*
       * When, under what triggered it, where the logs do not fit their card.
       * With a column of its own there it took the status's room: beside the
       * side menu at 1280px how a run ended was cut to "Execution Co...",
       * and in a narrower card it ran under the row's View Timeline.
       */
      hideBelowLargeScreen: true,
      foldInto: "triggeredByIncident",
    },
    {
      field: {
        status: true,
      },
      title: "Status",
      type: FieldType.Element,
      getElement: (item: OnCallDutyPolicyExecutionLog): ReactElement => {
        return <RunStatus run={item} />;
      },
    },
    {
      field: {
        acknowledgedByUser: {
          name: true,
          email: true,
        },
      },
      title: "Acknowledged By",
      type: FieldType.Element,
      /*
       * Who acknowledged the page, under its status, where the logs do not
       * fit their card (TableFit): beside the side menu at 1280px the
       * column ran 300px past the card, under the row's View Timeline.
       */
      hideBelowLargeScreen: true,
      foldInto: "status",
      showTitleWhenFolded: true,
      getElement: (item: OnCallDutyPolicyExecutionLog): ReactElement => {
        if (item["acknowledgedByUser"]) {
          return <UserElement user={item["acknowledgedByUser"]} />;
        }

        return <TableEmptyValue />;
      },
    },
  ]);

  return (
    <>
      <ModelTable<OnCallDutyPolicyExecutionLog>
        modelType={OnCallDutyPolicyExecutionLog}
        userPreferencesKey="on-call-policy-execution-logs-table"
        query={query}
        id="execution-logs-table"
        name="On-Call Policy > Logs"
        isDeleteable={false}
        isEditable={false}
        isCreateable={false}
        isViewable={true}
        cardProps={{
          title: "On-Call Policy Logs",
          description:
            "Each time an on-call policy ran or people were paged directly: what triggered it and who acknowledged it. Open one to see every notification it sent and whether it was delivered.",
        }}
        // What each row's pieces draw it from.
        selectMoreFields={{
          ...RUN_TRIGGER_SELECT,
          ...RUN_FIRE_DRILL_SELECT,
          ...RUN_POLICY_SELECT,
          ...RUN_STATUS_SELECT,
        }}
        noItemsMessage={
          props.onCallDutyPolicyId
            ? POLICY_HAS_NOT_RUN_MESSAGE
            : NOBODY_PAGED_YET_MESSAGE
        }
        onViewPage={async (item: OnCallDutyPolicyExecutionLog) => {
          return RouteUtil.populateRouteParams(
            RouteMap[PageMap.ON_CALL_DUTY_EXECUTION_LOGS_TIMELINE]!,
            {
              modelId: item._id!.toString(),
            },
          );
        }}
        showRefreshButton={true}
        showViewIdButton={true}
        filters={filters}
        actionButtons={[
          {
            title: "View Status Message",
            icon: IconProp.Error,
            buttonStyleType: ButtonStyleType.NORMAL,
            onClick: async (
              item: OnCallDutyPolicyExecutionLog,
              onCompleteAction: VoidFunction,
              onError: ErrorFunction,
            ) => {
              try {
                setStatusRun(item);
                setShowViewStatusMessageModal(true);

                onCompleteAction();
              } catch (err) {
                onCompleteAction();
                onError(err as Error);
              }
            },
          },
        ]}
        viewButtonText={translationKey("View Timeline")}
        columns={columns}
      />

      {showViewStatusMessageModal ? (
        <ConfirmModal
          title={"Status Message"}
          description={
            statusRun?.status === OnCallDutyPolicyStatus.Waiting &&
            statusRun.statusMessage ? (
              <WaitingRunLine
                run={statusRun}
                dataTestId="execution-log-status-message-waiting"
              />
            ) : (
              <ResultLine
                statusMessage={statusRun?.statusMessage || ""}
                words={
                  statusRun ? getOnCallRunWords(translator, statusRun) : null
                }
                className={ON_CALL_LOG_DIALOG_LINE_CLASS_NAME}
                dataTestId="execution-log-status-message"
              />
            )
          }
          submitButtonText={"Close"}
          onSubmit={async () => {
            setShowViewStatusMessageModal(false);
          }}
        />
      ) : (
        <></>
      )}
    </>
  );
};

export default ExecutionLogsTable;
