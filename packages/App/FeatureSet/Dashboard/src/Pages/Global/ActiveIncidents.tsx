import AppLink from "../../Components/AppLink/AppLink";
import LiveDuration from "../../Components/EventView/LiveDuration";
import IncidentElement from "../../Components/Incident/Incident";
import { ActiveRecordsView } from "../../Components/ActiveRecords/ActiveRecords";
import { getProjectFilter } from "../../Components/ActiveRecords/ProjectFilter";
import useActiveRecordsViews, {
  ActiveRecordsPageCopy,
  ActiveRecordsViews,
} from "../../Components/ActiveRecords/useActiveRecordsViews";
import MonitorsElement from "../../Components/Monitor/Monitors";
import ProjectElement from "../../Components/Project/Project";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import { CrossProjectPageProps } from "../../Types/CrossProjectPageProps";
import { getLiveProjectObjectIds } from "../../Utils/LiveProjects";
import Route from "Common/Types/API/Route";
import { Black } from "Common/Types/BrandColors";
import { BellKind } from "Common/Types/Dashboard/DashboardHeaderCounts";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import Icon from "Common/UI/Components/Icon/Icon";
import ModelTable from "Common/UI/Components/ModelTable/ModelTable";
import Page from "Common/UI/Components/Page/Page";
import Pill from "Common/UI/Components/Pill/Pill";
import TableEmptyValue from "Common/UI/Components/Table/TableEmptyValue";
import FieldType from "Common/UI/Components/Types/FieldType";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { isRecordNameAsWritten } from "Common/Utils/DefaultRecordNames";
import { StateListType } from "Common/Utils/StateOrder";
import Incident from "Common/Models/DatabaseModels/Incident";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * ACTIVE INCIDENTS, ACROSS EVERY PROJECT THE PERSON BELONGS TO (#12604).
 *
 * The incidents that are not resolved yet, as a project's own Incidents >
 * Active lists them, from each project the person may read incidents in -
 * under that project's own roles and its single sign-on rule, which the
 * server applies to each project as if it were the only one. Its other views
 * narrow them to the ones the bell counts (ActiveRecords.ts).
 *
 * Each row is its own project's: its links open the incident, its monitors
 * and its project there.
 */
const COPY: ActiveRecordsPageCopy = {
  [ActiveRecordsView.All]: {
    description:
      "Incidents that are not resolved yet, from every project you belong to. Open one to see who is responding and to post updates.",
    emptyState: {
      isAllClear: true,
      title: "No active incidents",
      description: "Nice work! Every incident is resolved.",
    },
  },
  [ActiveRecordsView.NotAcknowledged]: {
    description:
      "Incidents nobody has acknowledged yet, from every project you belong to. Open one to acknowledge it.",
    emptyState: {
      isAllClear: true,
      title: "No incidents to acknowledge",
      description: "Every active incident has someone on it.",
    },
  },
};

const TABLE_ID: string = "active-incidents-table";

const ActiveIncidents: FunctionComponent<CrossProjectPageProps> = (
  props: CrossProjectPageProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  const views: ActiveRecordsViews<Incident> = useActiveRecordsViews<Incident>({
    kind: BellKind.Incidents,
    modelType: Incident,
    tableId: TABLE_ID,
    copy: COPY,
  });

  return (
    <Page
      title={"Active Incidents"}
      breadcrumbLinks={[
        {
          title: "Home",
          to: RouteUtil.populateRouteParams(RouteMap[PageMap.HOME] as Route),
        },
        {
          title: "Active Incidents",
          to: RouteUtil.populateRouteParams(
            RouteMap[PageMap.ACTIVE_INCIDENTS] as Route,
          ),
        },
      ]}
    >
      <ModelTable<Incident>
        modelType={Incident}
        name="Active Incidents"
        id={TABLE_ID}
        userPreferencesKey={TABLE_ID}
        saveFilterProps={{
          tableId: TABLE_ID,
        }}
        isDeleteable={false}
        query={views.query}
        fetchRequestOptions={views.requestOptions}
        /*
         * The incidents of every project are listed, so a change in any of
         * them reads the page again - not only one in the open project.
         */
        liveProjectIds={getLiveProjectObjectIds(props.projects)}
        onFetchSuccess={views.readCounts}
        topContent={views.buttons}
        selectMoreFields={{
          projectId: true,
          incidentNumberWithPrefix: true,
          isPrivate: true,
        }}
        isEditable={false}
        showRefreshButton={true}
        isCreateable={false}
        isViewable={true}
        showViewIdButton={true}
        cardProps={{
          title: "Active Incidents",
          description: views.description,
        }}
        emptyState={views.emptyState}
        singularName="Active Incident"
        pluralName="Active Incidents"
        onViewPage={(item: Incident): Promise<Route> => {
          return Promise.resolve(
            RouteUtil.populateRouteParams(
              RouteMap[PageMap.INCIDENT_VIEW] as Route,
              {
                modelId: item._id,
                // In the incident's own project, which need not be the open one.
                projectId: item.projectId || item.project?._id || undefined,
              },
            ),
          );
        }}
        filters={[
          getProjectFilter<Incident>(),
          {
            field: {
              incidentNumber: true,
            },
            type: FieldType.Number,
            title: "Incident Number",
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
              declaredAt: true,
            },
            type: FieldType.Date,
            title: "Declared",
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
            getElement: (item: Incident): ReactElement => {
              return <ProjectElement project={item["project"]!} />;
            },
          },
          {
            field: {
              incidentNumber: true,
            },
            title: "Incident Number",
            type: FieldType.Text,
            getElement: (item: Incident): ReactElement => {
              if (!item.incidentNumber) {
                return <TableEmptyValue />;
              }

              const numberLabel: string =
                item.incidentNumberWithPrefix || `#${item.incidentNumber}`;

              const numberContent: ReactElement = item._id ? (
                <AppLink
                  className="hover:underline"
                  to={RouteUtil.populateRouteParams(
                    RouteMap[PageMap.INCIDENT_VIEW] as Route,
                    {
                      modelId: new ObjectID(item._id as string),
                      projectId: item.projectId || undefined,
                    },
                  )}
                >
                  <span>{numberLabel}</span>
                </AppLink>
              ) : (
                <span>{numberLabel}</span>
              );

              return (
                <span className="inline-flex items-center">
                  {numberContent}
                  {item.isPrivate === true && (
                    <span
                      title={translator.translateText(
                        "Private incident — visible only to its owners, Project Admins, and Project Owners",
                      )}
                      className="inline-flex items-center gap-1 ml-2 px-1.5 py-0.5 rounded text-xs font-medium bg-red-50 text-red-700 border border-red-200 align-middle"
                    >
                      <Icon icon={IconProp.Lock} className="w-3 h-3" />
                      {translator.translateText("Private")}
                    </span>
                  )}
                </span>
              );
            },
          },
          {
            field: {
              title: true,
            },
            title: "Title",
            type: FieldType.Element,
            getElement: (item: Incident): ReactElement => {
              return <IncidentElement incident={item} />;
            },
          },
          {
            field: {
              currentIncidentState: {
                _id: true,
                name: true,
                color: true,
              },
            },
            title: "State",
            type: FieldType.Entity,
            getElement: (item: Incident): ReactElement => {
              if (item["currentIncidentState"]) {
                return (
                  <Pill
                    isMinimal={true}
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
                _id: true,
                name: true,
                color: true,
              },
            },
            title: "Severity",
            type: FieldType.Entity,
            // Under the state, where the list does not fit its card.
            hideBelowLargeScreen: true,
            foldInto: "currentIncidentState",
            getElement: (item: Incident): ReactElement => {
              if (item["incidentSeverity"]) {
                return (
                  <Pill
                    isMinimal={true}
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
              monitors: {
                name: true,
                _id: true,
                projectId: true,
              },
            },
            title: "Monitors Affected",
            type: FieldType.EntityArray,
            hideOnMobile: true,
            getElement: (item: Incident): ReactElement => {
              return <MonitorsElement monitors={item["monitors"] || []} />;
            },
          },
          {
            field: {
              declaredAt: true,
            },
            title: "Declared",
            type: FieldType.DateTime,
            hideOnMobile: true,
          },
          {
            field: {
              declaredAt: true,
            },
            title: "Duration",
            type: FieldType.Element,
            disableSort: true,
            disableCsvExport: true,
            // Under when it was declared, where the list folds (Severity).
            hideBelowLargeScreen: true,
            foldInto: "declaredAt",
            getElement: (item: Incident): ReactElement => {
              // None of them is resolved: each has lasted until now.
              if (!item.declaredAt) {
                return <TableEmptyValue />;
              }

              return (
                <LiveDuration startDate={item.declaredAt} isCompact={true} />
              );
            },
          },
        ]}
      />
    </Page>
  );
};

export default ActiveIncidents;
