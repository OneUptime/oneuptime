import PageComponentProps from "../../PageComponentProps";
import ObjectID from "Common/Types/ObjectID";
import Navigation from "Common/UI/Utils/Navigation";
import IncomingCallLog from "Common/Models/DatabaseModels/IncomingCallLog";
import React, { Fragment, FunctionComponent, ReactElement } from "react";
import ModelTable from "Common/UI/Components/ModelTable/ModelTable";
import FieldType from "Common/UI/Components/Types/FieldType";
import ProjectUtil from "Common/UI/Utils/Project";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import Pill from "Common/UI/Components/Pill/Pill";
import IncomingCallStatus from "Common/Types/IncomingCall/IncomingCallStatus";
import { Green, Red, Yellow, Grey } from "Common/Types/BrandColors";
import UserElement from "../../../Components/User/User";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import PageMap from "../../../Utils/PageMap";
import TableEmptyValue from "Common/UI/Components/Table/TableEmptyValue";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import { formatCompactDuration } from "../../../Utils/Milliseconds";

const IncomingCallPolicyLogsPage: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const translator: Translator = useTranslator();
  const modelId: ObjectID = Navigation.getLastParamAsObjectID(1);

  const getStatusPill: (status?: IncomingCallStatus) => ReactElement = (
    status?: IncomingCallStatus,
  ): ReactElement => {
    switch (status) {
      case IncomingCallStatus.Completed:
        return <Pill text="Completed" color={Green} />;
      case IncomingCallStatus.Connected:
        return <Pill text="Connected" color={Green} />;
      case IncomingCallStatus.NoAnswer:
        return <Pill text="No Answer" color={Yellow} />;
      case IncomingCallStatus.Failed:
        return <Pill text="Failed" color={Red} />;
      case IncomingCallStatus.Initiated:
        return <Pill text="Initiated" color={Grey} />;
      case IncomingCallStatus.Ringing:
        return <Pill text="Ringing" color={Yellow} />;
      case IncomingCallStatus.Escalated:
        return <Pill text="Escalated" color={Yellow} />;
      case IncomingCallStatus.CallerHungUp:
        return <Pill text="Caller Hung Up" color={Grey} />;
      case IncomingCallStatus.Busy:
        return <Pill text="Busy" color={Red} />;
      default:
        return <Pill text="Unknown" color={Grey} />;
    }
  };

  return (
    <Fragment>
      <ModelTable<IncomingCallLog>
        modelType={IncomingCallLog}
        id="incoming-call-logs-table"
        userPreferencesKey="incoming-call-logs-table"
        saveFilterProps={{
          tableId: "incoming-call-logs-table",
        }}
        isDeleteable={false}
        name="Incoming Call Policy > Call Logs"
        isEditable={false}
        isCreateable={false}
        isViewable={true}
        showViewIdButton={true}
        onViewPage={async (item: IncomingCallLog) => {
          return RouteUtil.populateRouteParams(
            RouteMap[PageMap.ON_CALL_DUTY_INCOMING_CALL_POLICY_VIEW_LOG_VIEW]!,
            {
              modelId: modelId.toString(),
              subModelId: item._id!.toString(),
            },
          );
        }}
        viewButtonText="View Timeline"
        query={{
          incomingCallPolicyId: modelId,
          projectId: ProjectUtil.getCurrentProjectId()!,
        }}
        selectMoreFields={{
          endedAt: true,
        }}
        sortBy="startedAt"
        sortOrder={SortOrder.Descending}
        cardProps={{
          title: "Call Logs",
          description: "View incoming call history for this policy.",
        }}
        noItemsMessage={"No calls to this policy yet."}
        showRefreshButton={true}
        filters={[
          {
            field: {
              status: true,
            },
            title: "Status",
            type: FieldType.Text,
          },
          {
            field: {
              callerPhoneNumber: true,
            },
            title: "Caller Phone",
            type: FieldType.Phone,
          },
          {
            field: {
              routingPhoneNumber: true,
            },
            title: "Number Called",
            type: FieldType.Phone,
          },
          {
            field: {
              startedAt: true,
            },
            title: "Started At",
            type: FieldType.DateTime,
          },
        ]}
        columns={[
          {
            field: {
              callerPhoneNumber: true,
            },
            title: "Caller",
            type: FieldType.Phone,
          },
          {
            field: {
              routingPhoneNumber: true,
            },
            title: "Number Called",
            type: FieldType.Phone,
          },
          {
            field: {
              status: true,
            },
            title: "Status",
            type: FieldType.Text,
            getElement: (item: IncomingCallLog): ReactElement => {
              return getStatusPill(item.status);
            },
          },
          {
            field: {
              answeredByUser: {
                name: true,
                email: true,
              },
            },
            title: "Answered By",
            type: FieldType.Entity,
            getElement: (item: IncomingCallLog): ReactElement => {
              if (item.answeredByUser) {
                return <UserElement user={item.answeredByUser} />;
              }
              return <TableEmptyValue />;
            },
          },
          {
            field: {
              callDurationInSeconds: true,
            },
            title: "Duration",
            type: FieldType.Number,
            getElement: (item: IncomingCallLog): ReactElement => {
              // A call that is still going has no duration yet.
              if (item.endedAt && item.callDurationInSeconds !== undefined) {
                const minutes: number = Math.floor(
                  item.callDurationInSeconds / 60,
                );
                const seconds: number = item.callDurationInSeconds % 60;
                // "2m 5s", in the reader's units and digits (#8455).
                return (
                  <span>
                    {formatCompactDuration(translator, { minutes, seconds })}
                  </span>
                );
              }
              return <TableEmptyValue />;
            },
          },
          {
            field: {
              startedAt: true,
            },
            title: "Started At",
            type: FieldType.DateTime,
          },
        ]}
      />
    </Fragment>
  );
};

export default IncomingCallPolicyLogsPage;
