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
import useBulkLabelActions from "Common/UI/Components/BulkUpdate/BulkLabelActions";
import Page from "Common/UI/Components/Page/Page";
import Pill from "Common/UI/Components/Pill/Pill";
import { isRecordNameAsWritten } from "Common/Utils/DefaultRecordNames";
import { StateListType } from "Common/Utils/StateOrder";
import FieldType from "Common/UI/Components/Types/FieldType";
import AlertEpisode from "Common/Models/DatabaseModels/AlertEpisode";
import React, { FunctionComponent, ReactElement } from "react";
import LabelsElement from "Common/UI/Components/Label/Labels";
import TableEmptyValue from "Common/UI/Components/Table/TableEmptyValue";
import { formatReaderNumber } from "Common/Types/DateLanguage";

const COPY: ActiveRecordsPageCopy = {
  [ActiveRecordsView.All]: {
    description:
      "Alert episodes that are not resolved yet, from every project you belong to. Open one to see the alerts grouped in it.",
    emptyState: {
      isAllClear: true,
      title: "No active episodes",
      description: "Nice work! Every episode is resolved.",
    },
  },
  [ActiveRecordsView.NotAcknowledged]: {
    description:
      "Alert episodes nobody has acknowledged yet, from every project you belong to. Open one to acknowledge it.",
    emptyState: {
      isAllClear: true,
      title: "No episodes to acknowledge",
      description: "Every active episode has someone on it.",
    },
  },
};

const TABLE_ID: string = "active-alert-episodes-table";

const ActiveAlertEpisodes: FunctionComponent<CrossProjectPageProps> = (
  props: CrossProjectPageProps,
): ReactElement => {
  const views: ActiveRecordsViews<AlertEpisode> =
    useActiveRecordsViews<AlertEpisode>({
      kind: BellKind.AlertEpisodes,
      modelType: AlertEpisode,
      tableId: TABLE_ID,
      copy: COPY,
    });

  const { bulkActions: labelBulkActions, modals: labelBulkActionModals } =
    useBulkLabelActions<AlertEpisode>({ modelType: AlertEpisode });

  return (
    <Page
      title={"Active Alert Episodes"}
      breadcrumbLinks={[
        {
          title: "Home",
          to: RouteUtil.populateRouteParams(RouteMap[PageMap.HOME] as Route),
        },
        {
          title: "Active Alert Episodes",
          to: RouteUtil.populateRouteParams(
            RouteMap[PageMap.ACTIVE_ALERT_EPISODES] as Route,
          ),
        },
      ]}
    >
      <ModelTable<AlertEpisode>
        modelType={AlertEpisode}
        name="Active Alert Episodes"
        id={TABLE_ID}
        userPreferencesKey={TABLE_ID}
        saveFilterProps={{
          tableId: TABLE_ID,
        }}
        isDeleteable={false}
        query={views.query}
        fetchRequestOptions={views.requestOptions}
        /*
         * The alert episodes of every project are listed, so a change in any of
         * them reads the page again - not only one in the open project.
         */
        liveProjectIds={getLiveProjectObjectIds(props.projects)}
        onFetchSuccess={views.readCounts}
        topContent={views.buttons}
        selectMoreFields={{
          projectId: true,
          episodeNumberWithPrefix: true,
        }}
        isEditable={false}
        showRefreshButton={true}
        isCreateable={false}
        isViewable={true}
        showViewIdButton={true}
        bulkActions={{
          buttons: [...labelBulkActions],
        }}
        cardProps={{
          title: "Active Alert Episodes",
          description: views.description,
        }}
        emptyState={views.emptyState}
        singularName="Active Alert Episode"
        pluralName="Active Alert Episodes"
        onViewPage={(item: AlertEpisode): Promise<Route> => {
          return Promise.resolve(
            new Route(
              `/dashboard/${
                item.projectId || item.project?._id || ""
              }/alert-episodes/${item._id}`,
            ),
          );
        }}
        filters={[
          getProjectFilter<AlertEpisode>(),
          {
            field: {
              episodeNumber: true,
            },
            type: FieldType.Number,
            title: "Episode Number",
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
            getElement: (item: AlertEpisode): ReactElement => {
              return <ProjectElement project={item["project"]!} />;
            },
          },
          {
            field: {
              episodeNumber: true,
              episodeNumberWithPrefix: true,
            },
            title: "Episode #",
            type: FieldType.Text,
            getElement: (item: AlertEpisode): ReactElement => {
              if (!item.episodeNumber) {
                return <TableEmptyValue />;
              }
              return (
                <>{item.episodeNumberWithPrefix || `#${item.episodeNumber}`}</>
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
            getElement: (item: AlertEpisode): ReactElement => {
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
            title: "Severity",
            type: FieldType.Entity,

            getElement: (item: AlertEpisode): ReactElement => {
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
              alertCount: true,
            },
            title: "Alerts",
            type: FieldType.Number,
            getElement: (item: AlertEpisode): ReactElement => {
              return <>{formatReaderNumber(item.alertCount || 0)}</>;
            },
          },
          {
            field: {
              labels: {
                name: true,
                color: true,
              },
            },
            title: "Labels",
            type: FieldType.EntityArray,
            hideOnMobile: true,
            getElement: (item: AlertEpisode): ReactElement => {
              return <LabelsElement labels={item["labels"] || []} />;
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
      {labelBulkActionModals}
    </Page>
  );
};

export default ActiveAlertEpisodes;
