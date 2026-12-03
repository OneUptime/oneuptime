import AppLink from "../../Components/AppLink/AppLink";
import LiveDuration from "../../Components/EventView/LiveDuration";
import IncidentElement from "../../Components/Incident/Incident";
import {
  ACTIVE_INCIDENTS_VIEW_PARAM,
  ACTIVE_INCIDENTS_VIEWS,
  ActiveIncidentsView,
  getActiveIncidentsCountUrl,
  getActiveIncidentsListUrl,
  getActiveIncidentsView,
} from "../../Components/Incident/ActiveIncidentsView";
import MonitorsElement from "../../Components/Monitor/Monitors";
import ProjectElement from "../../Components/Project/Project";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import { CrossProjectPageProps } from "../../Types/CrossProjectPageProps";
import { getLiveProjectObjectIds } from "../../Utils/LiveProjects";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import Query from "Common/Types/BaseDatabase/Query";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { Black } from "Common/Types/BrandColors";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import { DropdownOption } from "Common/UI/Components/Dropdown/Dropdown";
import FilterButtons from "Common/UI/Components/FilterButtons/FilterButtons";
import Icon from "Common/UI/Components/Icon/Icon";
import EmptyStateOptions from "Common/UI/Components/ModelTable/EmptyStateOptions";
import ModelTable from "Common/UI/Components/ModelTable/ModelTable";
import Page from "Common/UI/Components/Page/Page";
import Pill from "Common/UI/Components/Pill/Pill";
import TableEmptyValue from "Common/UI/Components/Table/TableEmptyValue";
import FieldType from "Common/UI/Components/Types/FieldType";
import { APP_API_URL } from "Common/UI/Config";
import ModelAPI, {
  ListResult,
  RequestOptions,
} from "Common/UI/Utils/ModelAPI/ModelAPI";
import Navigation from "Common/UI/Utils/Navigation";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { isRecordNameAsWritten } from "Common/Utils/DefaultRecordNames";
import { StateListType } from "Common/Utils/StateOrder";
import Incident from "Common/Models/DatabaseModels/Incident";
import Project from "Common/Models/DatabaseModels/Project";
import React, {
  FunctionComponent,
  MutableRefObject,
  ReactElement,
  useEffect,
  useRef,
  useState,
} from "react";

/*
 * ACTIVE INCIDENTS, ACROSS EVERY PROJECT THE PERSON BELONGS TO (#12604).
 *
 * The incidents that are not resolved yet, as a project's own Incidents >
 * Active lists them, from each project the person may read incidents in -
 * under that project's own roles and its single sign-on rule, which the
 * server applies to each project as if it were the only one. Not
 * acknowledged narrows them to the ones still in the state new incidents
 * start in: the ones the bell counts, and the view it opens.
 *
 * Each row is its own project's: its links open the incident, its monitors
 * and its project there.
 */
interface ViewCopy {
  // The view's button.
  label: string;
  // The card's description while the view is open.
  description: string;
  emptyState: EmptyStateOptions;
  // What the view asks for, besides not being resolved yet (the server's).
  query: Query<Incident>;
}

const VIEWS: Record<ActiveIncidentsView, ViewCopy> = {
  [ActiveIncidentsView.All]: {
    label: "All",
    description:
      "Incidents that are not resolved yet, from every project you belong to. Open one to see who is responding and to post updates.",
    emptyState: {
      isAllClear: true,
      title: "No active incidents",
      description: "Nice work! Every incident is resolved.",
    },
    query: {},
  },
  [ActiveIncidentsView.NotAcknowledged]: {
    label: "Not acknowledged",
    description:
      "Incidents nobody has acknowledged yet, from every project you belong to. Open one to acknowledge it.",
    emptyState: {
      isAllClear: true,
      title: "No incidents to acknowledge",
      description: "Every active incident has someone on it.",
    },
    query: {
      currentIncidentState: {
        /*
         * In the state new ones start in - not "the state numbered
         * 1": states are dragged into any order, and the first one
         * need not be where new ones start.
         */
        isCreatedState: true,
      },
    },
  },
};

type ViewCounts = Record<ActiveIncidentsView, number>;

const ActiveIncidents: FunctionComponent<CrossProjectPageProps> = (
  props: CrossProjectPageProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  /*
   * The view the address asks for: the bell opens Not acknowledged, and a
   * shared link, or Back from an incident, opens the view it was on.
   */
  const viewInAddress: ActiveIncidentsView = getActiveIncidentsView(
    Navigation.getQueryStringByName(ACTIVE_INCIDENTS_VIEW_PARAM),
  );
  const [view, setView] = useState<ActiveIncidentsView>(viewInAddress);

  // Opened again on another view while it is open (the bell): that view.
  useEffect(() => {
    setView(viewInAddress);
  }, [viewInAddress]);

  const showView: (next: ActiveIncidentsView) => void = (
    next: ActiveIncidentsView,
  ): void => {
    setView(next);
    Navigation.setQueryString({
      [ACTIVE_INCIDENTS_VIEW_PARAM]:
        next === ActiveIncidentsView.All ? null : next,
    });
  };

  /*
   * How many incidents each view holds, beside its name. Read again with
   * every read of the list - a change in any project, Refresh, the other
   * view - so the two agree. Counted in every project, as the bell counts,
   * whatever the list's own filters narrow it to.
   */
  const [counts, setCounts] = useState<ViewCounts | null>(null);
  const countReadRef: MutableRefObject<number> = useRef<number>(0);

  const readCounts: () => Promise<void> = async (): Promise<void> => {
    const read: number = countReadRef.current + 1;
    countReadRef.current = read;

    try {
      const answers: Array<number> = await Promise.all(
        ACTIVE_INCIDENTS_VIEWS.map(
          (each: ActiveIncidentsView): Promise<number> => {
            return ModelAPI.count<Incident>({
              modelType: Incident,
              query: VIEWS[each].query,
              requestOptions: {
                isMultiTenantRequest: true,
                overrideRequestUrl: getActiveIncidentsCountUrl(),
              },
            });
          },
        ),
      );

      // A later read's answer wins over this one.
      if (read !== countReadRef.current) {
        return;
      }

      const next: Partial<ViewCounts> = {};

      ACTIVE_INCIDENTS_VIEWS.forEach(
        (each: ActiveIncidentsView, index: number): void => {
          next[each] = answers[index] || 0;
        },
      );

      setCounts(next as ViewCounts);
    } catch {
      // The views are offered without their counts.
      if (read === countReadRef.current) {
        setCounts(null);
      }
    }
  };

  // The list's reads: across projects, only incidents not resolved yet.
  const listRequestOptions: RequestOptions = {
    isMultiTenantRequest: true,
    overrideRequestUrl: getActiveIncidentsListUrl(),
  };

  const viewButtons: ReactElement = (
    <div className="mb-3 flex flex-wrap items-center gap-3">
      <FilterButtons
        ariaLabel="State"
        dataTestId="active-incidents-view"
        selectedValue={view}
        onSelect={(value: string) => {
          showView(getActiveIncidentsView(value));
        }}
        options={ACTIVE_INCIDENTS_VIEWS.map((each: ActiveIncidentsView) => {
          return {
            label: VIEWS[each].label,
            value: each,
            badge: counts ? counts[each] : undefined,
          };
        })}
      />
    </div>
  );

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
        id="active-incidents-table"
        userPreferencesKey="active-incidents-table"
        saveFilterProps={{
          tableId: "active-incidents-table",
        }}
        isDeleteable={false}
        query={VIEWS[view].query}
        // Each project's own states say which of its incidents are resolved.
        fetchRequestOptions={listRequestOptions}
        /*
         * The incidents of every project are listed, so a change in any of
         * them reads the page again - not only one in the open project.
         */
        liveProjectIds={getLiveProjectObjectIds(props.projects)}
        onFetchSuccess={() => {
          readCounts().catch(() => {
            // readCounts says nothing of its own failures.
          });
        }}
        topContent={viewButtons}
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
          description: VIEWS[view].description,
        }}
        emptyState={VIEWS[view].emptyState}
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
          {
            field: {
              projectId: true,
            },
            title: "Project",
            type: FieldType.EntityArray,
            filterEntityType: Project,
            filterDropdownField: {
              label: "name",
              value: "_id",
            },
            fetchFilterDropdownOptions: async (): Promise<
              Array<DropdownOption>
            > => {
              const projects: ListResult<Project> =
                await ModelAPI.getList<Project>({
                  modelType: Project,
                  query: {},
                  limit: 100,
                  skip: 0,
                  select: {
                    name: true,
                    _id: true,
                  },
                  sort: {
                    name: SortOrder.Ascending,
                  },
                  requestOptions: {
                    isMultiTenantRequest: true,
                    overrideRequestUrl: URL.fromString(
                      APP_API_URL.toString(),
                    ).addRoute("/project/list-user-projects"),
                  },
                });

              return projects.data.map((project: Project): DropdownOption => {
                return {
                  label: project.name || "",
                  value: project._id || "",
                  // A project's name is its owner's, drawn as written.
                  isUserContent: true,
                };
              });
            },
          },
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
