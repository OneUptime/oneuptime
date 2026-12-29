import MonitorElement from "../../Components/Monitor/Monitor";
import ProjectElement from "../../Components/Project/Project";
import { ActiveRecordsView } from "../../Components/ActiveRecords/ActiveRecords";
import { getProjectFilter } from "../../Components/ActiveRecords/ProjectFilter";
import useActiveRecordsViews, {
  ActiveRecordsPageCopy,
  ActiveRecordsViews,
} from "../../Components/ActiveRecords/useActiveRecordsViews";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import { CrossProjectPageProps } from "../../Types/CrossProjectPageProps";
import { getLiveProjectObjectIds } from "../../Utils/LiveProjects";
import Route from "Common/Types/API/Route";
import { Black } from "Common/Types/BrandColors";
import { BellKind } from "Common/Types/Dashboard/DashboardHeaderCounts";
import ModelTable from "Common/UI/Components/ModelTable/ModelTable";
import Page from "Common/UI/Components/Page/Page";
import Pill from "Common/UI/Components/Pill/Pill";
import { isRecordNameAsWritten } from "Common/Utils/DefaultRecordNames";
import { StateListType } from "Common/Utils/StateOrder";
import FieldType from "Common/UI/Components/Types/FieldType";
import Alert from "Common/Models/DatabaseModels/Alert";
import React, { FunctionComponent, ReactElement } from "react";
import TableEmptyValue from "Common/UI/Components/Table/TableEmptyValue";

const COPY: ActiveRecordsPageCopy = {
  [ActiveRecordsView.All]: {
    description:
      "Alerts that are not resolved yet, from every project you belong to. Open one to see what set it off and who is on it.",
    emptyState: {
      isAllClear: true,
      title: "No active alerts",
      description: "Nice work! Every alert is resolved.",
    },
  },
  [ActiveRecordsView.NotAcknowledged]: {
    description:
      "Alerts nobody has acknowledged yet, from every project you belong to. Open one to acknowledge it.",
    emptyState: {
      isAllClear: true,
      title: "No alerts to acknowledge",
      description: "Every active alert has someone on it.",
    },
  },
};

const TABLE_ID: string = "active-alerts-table";

const ActiveAlerts: FunctionComponent<CrossProjectPageProps> = (
  props: CrossProjectPageProps,
): ReactElement => {
  const views: ActiveRecordsViews<Alert> = useActiveRecordsViews<Alert>({
    kind: BellKind.Alerts,
    modelType: Alert,
    tableId: TABLE_ID,
    copy: COPY,
  });

  return (
    <Page
      title={"Active Alerts"}
      breadcrumbLinks={[
        {
          title: "Home",
          to: RouteUtil.populateRouteParams(RouteMap[PageMap.HOME] as Route),
        },
        {
          title: "Active Alerts",
          to: RouteUtil.populateRouteParams(
            RouteMap[PageMap.ACTIVE_ALERTS] as Route,
          ),
        },
      ]}
    >
      <ModelTable<Alert>
        modelType={Alert}
        name="Active Alerts"
        id={TABLE_ID}
        userPreferencesKey={TABLE_ID}
        saveFilterProps={{
          tableId: TABLE_ID,
        }}
        isDeleteable={false}
        query={views.query}
        fetchRequestOptions={views.requestOptions}
        /*
         * The alerts of every project are listed, so a change in any of
         * them reads the page again - not only one in the open project.
         */
        liveProjectIds={getLiveProjectObjectIds(props.projects)}
        onFetchSuccess={views.readCounts}
        topContent={views.buttons}
        selectMoreFields={{
          projectId: true,
          alertNumberWithPrefix: true,
        }}
        isEditable={false}
        showRefreshButton={true}
        isCreateable={false}
        isViewable={true}
        showViewIdButton={true}
        cardProps={{
          title: "Active Alerts",
          description: views.description,
        }}
        emptyState={views.emptyState}
        singularName="Active Alert"
        pluralName="Active Alerts"
        onViewPage={(item: Alert): Promise<Route> => {
          return Promise.resolve(
            new Route(
              `/dashboard/${
                item.projectId || item.project?._id || ""
              }/alerts/${item._id}`,
            ),
          );
        }}
        filters={[
          getProjectFilter<Alert>(),
          {
            field: {
              alertNumber: true,
            },
            type: FieldType.Number,
            title: "Alert Number",
          },
          {
            field: {
              title: true,
            },
            type: FieldType.Text,
            title: "Title",
          },
          {
            field: {
              createdAt: true,
            },
            type: FieldType.Date,
            title: "Created At",
          },
        ]}
        columns={[
          {
            field: {
              project: {
                name: true,
                _id: true,
              },
            },
            title: "Project",
            type: FieldType.Text,

            selectedProperty: "name",
            getElement: (item: Alert): ReactElement => {
              return <ProjectElement project={item["project"]!} />;
            },
          },
          {
            field: {
              alertNumber: true,
              alertNumberWithPrefix: true,
            },
            title: "Alert Number",
            type: FieldType.Text,
            getElement: (item: Alert): ReactElement => {
              if (!item.alertNumber) {
                return <TableEmptyValue />;
              }
              return (
                <>{item.alertNumberWithPrefix || `#${item.alertNumber}`}</>
              );
            },
          },
          {
            field: {
              title: true,
            },
            title: "Title",
            type: FieldType.Text,
          },
          {
            field: {
              currentAlertState: {
                name: true,
                color: true,
              },
            },
            title: "Current State",
            type: FieldType.Entity,
            getElement: (item: Alert): ReactElement => {
              if (item["currentAlertState"]) {
                return (
                  <Pill
                    color={item.currentAlertState.color || Black}
                    text={item.currentAlertState.name || "Unknown"}
                    isUserContent={isRecordNameAsWritten(
                      StateListType.AlertState,
                      item.currentAlertState.name,
                    )}
                  />
                );
              }

              return <></>;
            },
          },
          {
            field: {
              alertSeverity: {
                name: true,
                color: true,
              },
            },
            title: "Alert Severity",
            type: FieldType.Entity,

            getElement: (item: Alert): ReactElement => {
              if (item["alertSeverity"]) {
                return (
                  <Pill
                    color={item.alertSeverity.color || Black}
                    text={item.alertSeverity.name || "Unknown"}
                    isUserContent={isRecordNameAsWritten(
                      StateListType.AlertSeverity,
                      item.alertSeverity.name,
                    )}
                  />
                );
              }

              return <></>;
            },
          },
          {
            field: {
              monitor: {
                name: true,
                _id: true,
                projectId: true,
              },
            },
            title: "Monitor Affected",
            type: FieldType.Text,

            getElement: (item: Alert): ReactElement => {
              if (item["monitor"]) {
                return <MonitorElement monitor={item["monitor"]!} />;
              }
              return <TableEmptyValue />;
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
        ]}
      />
    </Page>
  );
};

export default ActiveAlerts;
