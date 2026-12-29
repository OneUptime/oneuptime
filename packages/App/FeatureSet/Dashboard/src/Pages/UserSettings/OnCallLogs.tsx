import ProjectUtil from "Common/UI/Utils/Project";
import PageComponentProps from "../PageComponentProps";
import { ErrorFunction, VoidFunction } from "Common/Types/FunctionTypes";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import IconProp from "Common/Types/Icon/IconProp";
import ConfirmModal from "Common/UI/Components/Modal/ConfirmModal";
import ModelTable from "Common/UI/Components/ModelTable/ModelTable";
import { getUserOnCallLogStatusFilterOptions } from "../../Components/OnCallPolicy/ExecutionLogs/OnCallLogStatusLabels";
import FieldType from "Common/UI/Components/Types/FieldType";
import Navigation from "Common/UI/Utils/Navigation";
import User from "Common/UI/Utils/User";
import OnCallDutyPolicy from "Common/Models/DatabaseModels/OnCallDutyPolicy";
import OnCallDutyPolicyEscalationRule from "Common/Models/DatabaseModels/OnCallDutyPolicyEscalationRule";
import UserOnCallLog from "Common/Models/DatabaseModels/UserOnCallLog";
import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useState,
} from "react";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import ResultLine from "../../Components/OnCallTestPage/ResultLine";
import {
  getOnCallLogStepWords,
  ON_CALL_LOG_DIALOG_LINE_CLASS_NAME,
} from "../../Components/OnCallPolicy/ExecutionLogs/OnCallLogLineWords";
import { ON_CALL_LOGS_NAME_COLUMN_MAX_WIDTH_CLASS_NAME } from "../../Components/OnCallPolicy/ExecutionLogs/ExecutionLogsTable";
import {
  OWN_PAGE_SELECT,
  OwnPageEscalationRule,
  OwnPagePolicy,
  OwnPageStatus,
} from "../../Components/OnCallPolicy/ExecutionLogs/OwnPageCells";
import RunTrigger, {
  ON_CALL_LOGS_TRIGGERED_BY_COLUMN_MAX_WIDTH_CLASS_NAME,
  ON_CALL_LOGS_TRIGGERED_BY_COLUMN_MIN_WIDTH_CLASS_NAME,
  RUN_TRIGGER_SELECT,
} from "../../Components/OnCallPolicy/ExecutionLogs/RunTrigger";

const Settings: FunctionComponent<PageComponentProps> = (): ReactElement => {
  const translator: Translator = useTranslator();
  const [showViewStatusMessageModal, setShowViewStatusMessageModal] =
    useState<boolean>(false);
  /*
   * The page whose message the dialog shows: its line is worded from the
   * code read from it, in the reader's language - the person it names is
   * you - or drawn as written (OnCallLogLineWords, #8330).
   */
  const [statusPage, setStatusPage] = useState<UserOnCallLog | null>(null);

  return (
    <Fragment>
      <ModelTable<UserOnCallLog>
        modelType={UserOnCallLog}
        query={{
          projectId: ProjectUtil.getCurrentProjectId()!,
          userId: User.getUserId()?.toString(),
        }}
        userPreferencesKey="user-notification-logs-table"
        id="notification-logs-table"
        name="User Settings > On-Call Logs"
        saveFilterProps={{
          tableId: "user-notification-logs-table",
        }}
        isDeleteable={false}
        isEditable={false}
        isCreateable={false}
        cardProps={{
          /*
           * The page's own name, as its menu entry, its trail and the docs
           * call it. "Notification Logs" is the project's log of everything
           * it sent (Project Settings > Notifications), not this list of the
           * times you were paged.
           */
          title: "On-Call Logs",
          description:
            "Each time you were paged in this project, by an on-call policy or directly. Open one to see every notification sent and whether it was delivered.",
        }}
        selectMoreFields={{
          statusMessage: true,
          ...RUN_TRIGGER_SELECT,
          ...OWN_PAGE_SELECT,
        }}
        noItemsMessage={"No notifications sent out so far."}
        viewPageRoute={Navigation.getCurrentRoute()}
        showRefreshButton={true}
        showViewIdButton={true}
        isViewable={true}
        actionButtons={[
          {
            title: "View Status Message",
            icon: IconProp.Error,
            buttonStyleType: ButtonStyleType.NORMAL,
            onClick: async (
              item: UserOnCallLog,
              onCompleteAction: VoidFunction,
              onError: ErrorFunction,
            ) => {
              try {
                setStatusPage(item);
                setShowViewStatusMessageModal(true);

                onCompleteAction();
              } catch (err) {
                onCompleteAction();
                onError(err as Error);
              }
            },
          },
        ]}
        viewButtonText={"View Timeline"}
        filters={[
          {
            field: {
              onCallDutyPolicy: {
                name: true,
              },
            },
            filterEntityType: OnCallDutyPolicy,
            filterQuery: {
              projectId: ProjectUtil.getCurrentProjectId()!,
            },
            filterDropdownField: {
              label: "name",
              value: "_id",
            },
            title: "On-Call Policy",
            type: FieldType.Entity,
          },
          {
            field: {
              onCallDutyPolicyEscalationRule: {
                name: true,
              },
            },
            filterEntityType: OnCallDutyPolicyEscalationRule,
            filterQuery: {
              projectId: ProjectUtil.getCurrentProjectId()!,
            },
            filterDropdownField: {
              label: "name",
              value: "_id",
            },
            title: "Escalation Rule",
            type: FieldType.Entity,
          },
          {
            field: {
              status: true,
            },
            title: "Status",
            type: FieldType.Dropdown,
            // A page you escalated is stored "Passed On" and offered as Escalated.
            filterDropdownOptions: getUserOnCallLogStatusFilterOptions(),
          },
          {
            field: {
              createdAt: true,
            },
            title: "Created At",
            type: FieldType.Date,
          },
        ]}
        columns={[
          {
            field: {
              onCallDutyPolicy: {
                name: true,
              },
            },
            title: "On-Call Policy",
            type: FieldType.Element,
            // As in the runs' own logs: a long name is read whole.
            wrapContent: true,
            wrapMaxWidthClassName:
              ON_CALL_LOGS_NAME_COLUMN_MAX_WIDTH_CLASS_NAME,
            getElement: (item: UserOnCallLog): ReactElement => {
              return <OwnPagePolicy page={item} />;
            },
          },
          {
            field: {
              triggeredByIncident: RUN_TRIGGER_SELECT.triggeredByIncident,
            },
            title: "Triggered By",
            type: FieldType.Element,
            // So is a long title, in a column that keeps a readable width.
            wrapContent: true,
            wrapMaxWidthClassName:
              ON_CALL_LOGS_TRIGGERED_BY_COLUMN_MAX_WIDTH_CLASS_NAME,
            contentClassName:
              ON_CALL_LOGS_TRIGGERED_BY_COLUMN_MIN_WIDTH_CLASS_NAME,
            getElement: (item: UserOnCallLog): ReactElement => {
              return <RunTrigger run={item} />;
            },
          },
          {
            field: {
              onCallDutyPolicyEscalationRule: {
                name: true,
              },
            },
            title: "Escalation Rule",
            type: FieldType.Element,
            // A level of the policy: under its name where the list is tight.
            hideBelowLargeScreen: true,
            foldInto: "onCallDutyPolicy",
            getElement: (item: UserOnCallLog): ReactElement => {
              return <OwnPageEscalationRule page={item} />;
            },
          },
          {
            field: {
              createdAt: true,
            },
            title: "Created At",
            type: FieldType.DateTime,
            hideOnMobile: true,
          },
          {
            field: {
              status: true,
            },
            title: "Status",
            type: FieldType.Element,
            getElement: (item: UserOnCallLog): ReactElement => {
              return <OwnPageStatus page={item} />;
            },
          },
        ]}
      />

      {showViewStatusMessageModal ? (
        <ConfirmModal
          title={"Status Message"}
          description={
            <ResultLine
              statusMessage={statusPage?.statusMessage || ""}
              words={
                statusPage
                  ? getOnCallLogStepWords(translator, {
                      statusMessage: statusPage.statusMessage,
                      userNotificationEventType:
                        statusPage.userNotificationEventType,
                      userName:
                        User.getName()?.toString() ||
                        User.getEmail()?.toString(),
                    })
                  : null
              }
              className={ON_CALL_LOG_DIALOG_LINE_CLASS_NAME}
              dataTestId="user-on-call-log-status-message"
            />
          }
          submitButtonText={"Close"}
          onSubmit={async () => {
            setShowViewStatusMessageModal(false);
          }}
        />
      ) : (
        <></>
      )}
    </Fragment>
  );
};

export default Settings;
