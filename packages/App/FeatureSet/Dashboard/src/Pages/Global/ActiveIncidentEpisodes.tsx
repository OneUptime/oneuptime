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
import IncidentEpisode from "Common/Models/DatabaseModels/IncidentEpisode";
import React, { FunctionComponent, ReactElement } from "react";
import LabelsElement from "Common/UI/Components/Label/Labels";
import TableEmptyValue from "Common/UI/Components/Table/TableEmptyValue";
import { formatReaderNumber } from "Common/Types/DateLanguage";

const COPY: ActiveRecordsPageCopy = {
  [ActiveRecordsView.All]: {
    description:
      "Incident episodes that are not resolved yet, from every project you belong to. Open one to see the incidents grouped in it.",
    emptyState: {
      isAllClear: true,
      title: "No active episodes",
      description: "Nice work! Every episode is resolved.",
    },
  },
  [ActiveRecordsView.NotAcknowledged]: {
    description:
      "Incident episodes nobody has acknowledged yet, from every project you belong to. Open one to acknowledge it.",
    emptyState: {
      isAllClear: true,
      title: "No episodes to acknowledge",
      description: "Every active episode has someone on it.",
    },
  },
};

const TABLE_ID: string = "active-incident-episodes-table";

const ActiveIncidentEpisodes: FunctionComponent<CrossProjectPageProps> = (
  props: CrossProjectPageProps,
): ReactElement => {
  const views: ActiveRecordsViews<IncidentEpisode> =
    useActiveRecordsViews<IncidentEpisode>({
      kind: BellKind.IncidentEpisodes,
      modelType: IncidentEpisode,
      tableId: TABLE_ID,
      copy: COPY,
    });

  const { bulkActions: labelBulkActions, modals: labelBulkActionModals } =
    useBulkLabelActions<IncidentEpisode>({ modelType: IncidentEpisode });

  return (
    <Page
      title={"Active Incident Episodes"}
      breadcrumbLinks={[
        {
          title: "Home",
          to: RouteUtil.populateRouteParams(RouteMap[PageMap.HOME] as Route),
        },
        {
          title: "Active Incident Episodes",
          to: RouteUtil.populateRouteParams(
            RouteMap[PageMap.ACTIVE_INCIDENT_EPISODES] as Route,
          ),
        },
      ]}
    >
      <ModelTable<IncidentEpisode>
        modelType={IncidentEpisode}
        name="Active Incident Episodes"
        id={TABLE_ID}
        userPreferencesKey={TABLE_ID}
        saveFilterProps={{
          tableId: TABLE_ID,
        }}
        isDeleteable={false}
        query={views.query}
        fetchRequestOptions={views.requestOptions}
        /*
         * The incident episodes of every project are listed, so a change in any of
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
          title: "Active Incident Episodes",
          description: views.description,
        }}
        emptyState={views.emptyState}
        singularName="Active Incident Episode"
        pluralName="Active Incident Episodes"
        onViewPage={(item: IncidentEpisode): Promise<Route> => {
          return Promise.resolve(
            new Route(
              `/dashboard/${
                item.projectId || item.project?._id || ""
              }/incident-episodes/${item._id}`,
            ),
          );
        }}
        filters={[
          getProjectFilter<IncidentEpisode>(),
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
            getElement: (item: IncidentEpisode): ReactElement => {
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
            getElement: (item: IncidentEpisode): ReactElement => {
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
              currentIncidentState: {
                name: true,
                color: true,
              },
            },
            title: "Current State",
            type: FieldType.Entity,
            getElement: (item: IncidentEpisode): ReactElement => {
              if (item["currentIncidentState"]) {
                return (
                  <Pill
                    color={item.currentIncidentState.color || Black}
                    text={item.currentIncidentState.name || "Unknown"}
                    isUserContent={isRecordNameAsWritten(
                      StateListType.IncidentState,
                      item.currentIncidentState.name,
                    )}
                  />
                );
              }

              return <></>;
            },
          },
          {
            field: {
              incidentSeverity: {
                name: true,
                color: true,
              },
            },
            title: "Severity",
            type: FieldType.Entity,

            getElement: (item: IncidentEpisode): ReactElement => {
              if (item["incidentSeverity"]) {
                return (
                  <Pill
                    color={item.incidentSeverity.color || Black}
                    text={item.incidentSeverity.name || "Unknown"}
                    isUserContent={isRecordNameAsWritten(
                      StateListType.IncidentSeverity,
                      item.incidentSeverity.name,
                    )}
                  />
                );
              }

              return <></>;
            },
          },
          {
            field: {
              incidentCount: true,
            },
            title: "Incidents",
            type: FieldType.Number,
            getElement: (item: IncidentEpisode): ReactElement => {
              return <>{formatReaderNumber(item.incidentCount || 0)}</>;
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
            getElement: (item: IncidentEpisode): ReactElement => {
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

export default ActiveIncidentEpisodes;
