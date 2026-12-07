import PageMap from "../../Utils/PageMap";
import { ARCHIVE_INSTEAD_OF_DELETE } from "../../Components/Archive/ResourceArchiveCopy";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import PageComponentProps from "../PageComponentProps";
import Route from "Common/Types/API/Route";
import DatabaseServer from "Common/Models/DatabaseModels/DatabaseServer";
import DatabaseServerOwnerTeam from "Common/Models/DatabaseModels/DatabaseServerOwnerTeam";
import DatabaseServerOwnerUser from "Common/Models/DatabaseModels/DatabaseServerOwnerUser";
import OwnersCell from "../../Components/ResourceOwners/OwnersCell";
import useResourceOwners, {
  ResourceFacet,
  buildEnumFacetQuery,
} from "../../Components/ResourceOwners/useResourceOwners";
import { FilterOperator } from "../../Components/ResourceOwners/FilterChipDropdown";
import IconProp from "Common/Types/Icon/IconProp";
import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useMemo,
  useRef,
  useState,
} from "react";
import ModelTable from "Common/UI/Components/ModelTable/ModelTable";
import { ModalType } from "Common/UI/Components/ModelTable/BaseModelTable";
import useBulkLabelActions from "Common/UI/Components/BulkUpdate/BulkLabelActions";
import useBulkOwnerActions from "Common/UI/Components/BulkUpdate/BulkOwnerActions";
import useBulkArchiveActions from "Common/UI/Components/BulkUpdate/BulkArchiveActions";
import {
  BulkActionButtonSchema,
  BulkActionOnClickProps,
} from "Common/UI/Components/BulkUpdate/BulkUpdateForm";
import FieldType from "Common/UI/Components/Types/FieldType";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import getLabelsFormField from "../../Utils/Form/LabelsFormField";
import LabelsElement from "Common/UI/Components/Label/Labels";
import PageSkeleton from "Common/UI/Components/Page/PageSkeleton";
import useFirstRecordWatch, {
  FirstRecordWatch,
} from "../../Components/Infrastructure/UseFirstRecordWatch";
import {
  getFirstRunEmptyState,
  getFirstRunTopContent,
} from "../../Components/Infrastructure/FirstRecordWatch";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import AppLink from "../../Components/AppLink/AppLink";
import ObjectID from "Common/Types/ObjectID";
import { JSONObject } from "Common/Types/JSON";
import { getDatabaseServerDiscoverySourceLabel } from "Common/Types/DatabaseServer/DatabaseServerDiscoverySource";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import ResourceShowcaseCard from "../../Components/ResourceShowcase/ResourceShowcaseCard";
import useShowcaseCreateForm, {
  ShowcaseCreateForm,
} from "../../Components/ResourceShowcase/UseShowcaseCreateForm";
import DATABASE_SHOWCASE from "../../Components/DatabaseServer/DatabaseShowcase";
import DatabaseAddedModal from "../../Components/DatabaseServer/DatabaseAddedModal";
import FleetBaselineAlertsBanner from "../../Components/Recommendations/FleetBaselineAlertsBanner";
import { findFirstWithFleetBaselines } from "../../Components/Recommendations/FleetBaselineDetection";
import { MonitorRecommendationResourceType } from "Common/Types/Monitor/Recommendation/MonitorRecommendationTypes";
import DatabaseServerSummaryStrip from "../../Components/DatabaseServer/DatabaseServerSummaryStrip";
import DatabaseRunsOnLink from "../../Components/DatabaseServer/DatabaseRunsOnLink";
import DatabaseLastSeenCell from "../../Components/DatabaseServer/DatabaseLastSeenCell";
import DatabaseFleetAttentionCard from "../../Components/DatabaseServer/DatabaseFleetAttentionCard";
import ResourceStatusCell from "../../Components/Infrastructure/ResourceStatusCell";
import { assessDatabase } from "Common/Types/DatabaseServer/DatabaseHealth";
import {
  DATABASE_STATUS_COLUMN_DESCRIPTION,
  getDatabaseStatusCell,
} from "./Utils/DatabaseHealthPresentation";
import useDatabaseWideTable from "./Utils/useDatabaseWideTable";
import OneUptimeDate from "Common/Types/Date";
import { buildDatabaseEngineMetricsStatusFilter } from "./Utils/DatabaseEngineMetricsFilter";
import { isDatabaseFleetSummaryStale } from "./Utils/DatabaseServerSummary";
import {
  DATABASE_SERVER_ADDRESS_DESCRIPTION,
  getDatabaseServerAddressHint,
  validateDatabaseServerAddress,
} from "./Utils/DatabaseManualEndpointForm";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import {
  DatabaseOption,
  getDatabaseDiscoverySourceOptions,
  getDatabaseEngineLabel,
  getDatabaseEngineMetricsStatusOptions,
  getDatabaseEndpointLabel,
  getDatabaseEngineOptions,
  getDatabaseRuntimePlatform,
  translateDatabaseOptions,
} from "./Utils/DatabaseServerPresentation";
import TableEmptyValue from "Common/UI/Components/Table/TableEmptyValue";

/*
 * Width caps for the two cells whose text can be long. With them, and with
 * the low-priority columns hidden by default below 2xl, the list fits a
 * 1440 px screen (it measured 1852 px inside a 1098 px card).
 */
export const DATABASE_NAME_COLUMN_MAX_WIDTH_CLASS: string = "max-w-[14rem]";
export const DATABASE_RUNS_ON_COLUMN_MAX_WIDTH_CLASS: string = "max-w-[10rem]";

const ENGINE_OPTIONS: Array<DatabaseOption> = getDatabaseEngineOptions();
const DISCOVERY_SOURCE_OPTIONS: Array<DatabaseOption> =
  getDatabaseDiscoverySourceOptions();
const ENGINE_METRICS_STATUS_OPTIONS: Array<DatabaseOption> =
  getDatabaseEngineMetricsStatusOptions();

/*
 * The Status column's width: the word and its reason under it wrap inside
 * it, so a long reason never pushes Last Seen and View off a laptop.
 */
export const DATABASE_STATUS_COLUMN_CLASS_NAME: string =
  "min-w-[8rem] max-w-[13rem]";

const Databases: FunctionComponent<PageComponentProps> = (): ReactElement => {
  const translator: Translator = useTranslator();
  // Below 2xl: Discovered From, Labels and Owners start hidden.
  const isWideTable: boolean = useDatabaseWideTable();
  /*
   * The filters' options in the reader's language: the chips draw an
   * option's label as they are given it, and these are the product's own
   * words ("Application traces", "Not connected").
   */
  const discoverySourceOptions: Array<DatabaseOption> = useMemo(() => {
    return translateDatabaseOptions(DISCOVERY_SOURCE_OPTIONS, translator);
  }, [translator.language]);
  const engineMetricsStatusOptions: Array<DatabaseOption> = useMemo(() => {
    return translateDatabaseOptions(ENGINE_METRICS_STATUS_OPTIONS, translator);
  }, [translator.language]);
  /*
   * Bumped whenever the summary strip above the table must re-count: at
   * once after what changes its project-wide counts (a create, an
   * archive), and on a table fetch only once the counts are old enough to
   * have drifted — a page, a sort, a search or a facet cannot change them,
   * and the table's first fetch would only repeat the strip's own
   * (isDatabaseFleetSummaryStale).
   */
  const [summaryRefreshToken, setSummaryRefreshToken] = useState<number>(0);
  /*
   * The database Add Database just saved: its agent guide opens on its own
   * (DatabaseAddedModal), since the address alone brings no engine metrics.
   */
  const [addedDatabase, setAddedDatabase] = useState<{
    id: ObjectID;
    name: string;
  } | null>(null);
  // First supported engine seen in the table, for project-level fleet baseline alerts (#11672).
  const [detectedEngine, setDetectedEngine] = useState<string | undefined>(
    undefined,
  );
  // When the strip last counted; it counts when it mounts with the page.
  const summaryRefreshedAtRef: React.MutableRefObject<number> = useRef<number>(
    Date.now(),
  );

  const refreshSummary: () => void = (): void => {
    summaryRefreshedAtRef.current = Date.now();
    setSummaryRefreshToken((token: number): number => {
      return token + 1;
    });
  };

  // The first database arriving while the page is open is counted above too.
  const firstRecordWatch: FirstRecordWatch =
    useFirstRecordWatch<DatabaseServer>({
      modelType: DatabaseServer,
      onFirstRecord: refreshSummary,
    });
  // The showcase's Create Database: the table's own form.
  const showcaseCreateForm: ShowcaseCreateForm = useShowcaseCreateForm({
    modelType: DatabaseServer,
  });

  const { bulkActions: labelBulkActions, modals: labelBulkActionModals } =
    useBulkLabelActions<DatabaseServer>({ modelType: DatabaseServer });

  const { bulkActions: ownerBulkActions, modals: ownerBulkActionModals } =
    useBulkOwnerActions<DatabaseServer>({
      ownerUserModelType: DatabaseServerOwnerUser,
      ownerTeamModelType: DatabaseServerOwnerTeam,
      resourceIdField: "databaseServerId",
    });

  const { archiveBulkActions, archiveRowActions } =
    useBulkArchiveActions<DatabaseServer>({
      modelType: DatabaseServer,
    });

  // Archiving takes databases out of every count: re-count once it is done.
  const archiveBulkActionsWithSummary: Array<
    BulkActionButtonSchema<DatabaseServer>
  > = archiveBulkActions.map(
    (
      action: BulkActionButtonSchema<DatabaseServer>,
    ): BulkActionButtonSchema<DatabaseServer> => {
      return {
        ...action,
        onClick: (
          props: BulkActionOnClickProps<DatabaseServer>,
        ): Promise<void> => {
          return action.onClick({
            ...props,
            onBulkActionEnd: (): void => {
              props.onBulkActionEnd();
              refreshSummary();
            },
          });
        },
      };
    },
  );

  const databaseExtraFacets: Array<ResourceFacet> = [
    {
      key: "dbSystem",
      label: "Engine",
      icon: IconProp.Database,
      isMultiSelect: true,
      options: ENGINE_OPTIONS,
      toQueryValue: (
        values: Array<string>,
        operator: FilterOperator,
      ): unknown => {
        return buildEnumFacetQuery(values, operator, true);
      },
    },
    {
      key: "discoverySource",
      label: "Discovered From",
      icon: IconProp.Search,
      isMultiSelect: true,
      options: discoverySourceOptions,
      toQueryValue: (
        values: Array<string>,
        operator: FilterOperator,
      ): unknown => {
        return buildEnumFacetQuery(values, operator, true);
      },
    },
    {
      /*
       * Connected / Disconnected (an agent reported, then stopped) / Not
       * connected (none ever did). The last two differ by collectorLastSeenAt,
       * not by the status column — a never-connected row stores no status
       * (NULL), and one written before the column's default was dropped
       * reads "disconnected" — so each status is a group of conditions on
       * both, which the server answers in the list's own query (#11211).
       */
      key: "otelCollectorStatus",
      label: "Engine Metrics",
      icon: IconProp.Wifi,
      isMultiSelect: true,
      options: engineMetricsStatusOptions,
      supportedOperators: ["is", "is_not"],
      toFilterGroups: buildDatabaseEngineMetricsStatusFilter,
    },
  ];

  const {
    getOwnersForResource,
    isLoadingOwners,
    onResourcesFetched,
    filterBar,
    emptyState: facetEmptyState,
    mergeFiltersIntoQuery,
    facetSaveState,
    restoreFacetState,
  } = useResourceOwners<DatabaseServer>({
    persistKey: "database-servers-table",
    ownerUserModelType: DatabaseServerOwnerUser,
    ownerTeamModelType: DatabaseServerOwnerTeam,
    resourceIdField: "databaseServerId",
    showLabelsFacet: true,
    extraFacets: databaseExtraFacets,
  });

  if (firstRecordWatch.error) {
    return (
      <ErrorMessage
        message={firstRecordWatch.error}
        onRefreshClick={firstRecordWatch.retry}
      />
    );
  }

  if (firstRecordWatch.isLoading) {
    return <PageSkeleton />;
  }

  // Every row's readings are judged against one moment (DatabaseHealth).
  const now: Date = new Date();

  return (
    <Fragment>
      <DatabaseServerSummaryStrip refreshToken={summaryRefreshToken} />
      {/*
       * What on the fleet needs someone, the most urgent first, before the
       * list: databases past their engine's alert lines, and databases
       * whose engine metrics stopped (DatabaseHealth).
       */}
      {(firstRecordWatch.count ?? 0) > 0 ? (
        <Fragment>
          <DatabaseFleetAttentionCard
            refreshToken={`${firstRecordWatch.refreshToken}-${summaryRefreshToken}`}
          />
          {detectedEngine ? (
            <FleetBaselineAlertsBanner
              resourceType={MonitorRecommendationResourceType.DatabaseServer}
              resourceContext={{
                databaseEngine: detectedEngine,
                databaseEngineMetricsReported: true,
              }}
              refreshToken={`${firstRecordWatch.refreshToken}-${summaryRefreshToken}`}
            />
          ) : (
            <></>
          )}
        </Fragment>
      ) : (
        <></>
      )}
      <ModelTable<DatabaseServer>
        modelType={DatabaseServer}
        // Archive in each row's ⋯ menu, as in Bulk Actions.
        actionButtons={[...archiveRowActions]}
        refreshToggle={firstRecordWatch.refreshToken}
        id="database-servers-table"
        userPreferencesKey="database-servers-table"
        isCreateable={true}
        topContent={getFirstRunTopContent({
          topContent: filterBar,
          count: firstRecordWatch.count,
        })}
        emptyState={getFirstRunEmptyState({
          emptyState: facetEmptyState,
          count: firstRecordWatch.count,
        })}
        showCreateForm={showcaseCreateForm.showCreateForm}
        currentFacetState={facetSaveState}
        onFacetStateRestored={restoreFacetState}
        query={mergeFiltersIntoQuery({ isArchived: false })}
        selectMoreFields={{
          // What the Status column judges (DatabaseHealth).
          dbSystem: true,
          collectorLastSeenAt: true,
          engineReadings: true,
          engineReadingsAt: true,
        }}
        onFetchSuccess={(data: Array<DatabaseServer>) => {
          onResourcesFetched(data);
          // Which engine's alerts to offer, asked once the rows are in (#12704).
          void findFirstWithFleetBaselines<DatabaseServer>({
            resourceType: MonitorRecommendationResourceType.DatabaseServer,
            rows: data,
            contextOf: (row: DatabaseServer) => {
              return row.dbSystem
                ? {
                    databaseEngine: row.dbSystem,
                    databaseEngineMetricsReported: true,
                  }
                : null;
            },
          })
            .then((row: DatabaseServer | undefined) => {
              const supportedEngine: string | undefined = row?.dbSystem;
              if (supportedEngine && supportedEngine !== detectedEngine) {
                setDetectedEngine(supportedEngine);
              }
            })
            .catch(() => {
              // No banner: the list works without it.
            });
          if (
            isDatabaseFleetSummaryStale({
              lastRefreshedAt: summaryRefreshedAtRef.current,
              now: Date.now(),
            })
          ) {
            refreshSummary();
          }
        }}
        onBeforeCreate={(
          item: DatabaseServer,
          _miscDataProps: JSONObject,
        ): Promise<DatabaseServer> => {
          /*
           * The server derives everything that makes the row findable —
           * the canonical endpoint, the identifier, the "manual" source and
           * a default name — from the engine and address typed here. Only
           * trim, and leave an empty name out so the server names it
           * "PostgreSQL db.prod:5432" like every discovered database.
           */
          item.serverAddress = String(item.serverAddress || "").trim();
          const name: string = String(item.name || "").trim();
          if (name) {
            item.name = name;
          } else {
            delete item.name;
          }
          return Promise.resolve(item);
        }}
        onCreateSuccess={(
          item: DatabaseServer,
          modalType?: ModalType,
        ): Promise<DatabaseServer> => {
          firstRecordWatch.onRecordCreated();
          refreshSummary();
          if (item._id && modalType !== ModalType.Edit) {
            setAddedDatabase({
              id: new ObjectID(item._id.toString()),
              name: item.name || item.serverAddress || "",
            });
          }
          return Promise.resolve(item);
        }}
        isDeleteable={true}
        deleteConfirmationWarning={ARCHIVE_INSTEAD_OF_DELETE}
        isEditable={false}
        isViewable={true}
        showRefreshButton={true}
        /*
         * No "Show ID" button, and a short "View": the Name links to the
         * database already, and the actions column is width the list
         * cannot spare at 1440 px (the id is on the Overview's Details).
         */
        viewButtonText="View"
        bulkActions={{
          buttons: [
            ...labelBulkActions,
            ...ownerBulkActions,
            ...archiveBulkActionsWithSummary,
          ],
        }}
        name="Databases"
        searchableFields={["name", "description", "serverAddress"]}
        cardProps={{
          title: "Databases",
          description:
            "Every database server this project uses, discovered from your traces, containers and the Database Agent, or added by hand.",
        }}
        formSteps={[
          { title: "Connection", id: "connection" },
          { title: "Database Info", id: "database-info" },
        ]}
        formFields={[
          {
            field: {
              dbSystem: true,
            },
            title: "Engine",
            stepId: "connection",
            fieldType: FormFieldSchemaType.Dropdown,
            dropdownOptions: ENGINE_OPTIONS,
            required: true,
            placeholder: "Select an engine",
            description:
              "The database engine. Its default port is used when you leave the port empty.",
          },
          {
            field: {
              serverAddress: true,
            },
            title: "Server Address",
            stepId: "connection",
            fieldType: FormFieldSchemaType.Text,
            required: true,
            placeholder: "db.prod.internal",
            description: DATABASE_SERVER_ADDRESS_DESCRIPTION,
            /*
             * Checked here with the same interpretation the identity rules
             * use, so a typo'd user@host or a qualifier on a public name is
             * explained before the form is sent.
             */
            customValidation: (
              values: FormValues<DatabaseServer>,
            ): string | null => {
              return validateDatabaseServerAddress(values);
            },
            /*
             * The `@<cluster>` hint for an address that only resolves inside
             * one cluster or private network. Advice for a private IP or
             * private-zone name; for a Kubernetes Service name the server
             * refuses it without the cluster once the project has a
             * Kubernetes cluster, and the hint says so up front.
             */
            getFooterElement: (
              values: FormValues<DatabaseServer>,
            ): ReactElement | undefined => {
              const hint: string | null = getDatabaseServerAddressHint(values);
              if (!hint) {
                return undefined;
              }
              return (
                <p
                  className="mt-1 text-xs text-amber-700"
                  data-testid="database-server-address-hint"
                >
                  {hint}
                </p>
              );
            },
          },
          {
            field: {
              serverPort: true,
            },
            title: "Server Port",
            stepId: "connection",
            fieldType: FormFieldSchemaType.Number,
            required: false,
            placeholder: "5432",
            description:
              "Leave empty to use the engine's default port (5432 for PostgreSQL, 3306 for MySQL, 6379 for Redis, ...).",
          },
          {
            field: {
              name: true,
            },
            title: "Name",
            stepId: "database-info",
            fieldType: FormFieldSchemaType.Text,
            required: false,
            placeholder: "PostgreSQL db.prod.internal:5432",
            description:
              "Leave empty to name it like a discovered database: the engine, then the endpoint.",
          },
          {
            field: {
              description: true,
            },
            title: "Description",
            stepId: "database-info",
            fieldType: FormFieldSchemaType.LongText,
            required: false,
            placeholder: "Primary PostgreSQL cluster for the checkout stack",
          },
          getLabelsFormField<DatabaseServer>({
            stepId: "database-info",
          }),
        ]}
        filters={[]}
        columns={[
          {
            field: {
              name: true,
              serverAddress: true,
              serverPort: true,
              kubernetesNamespace: true,
              workloadKind: true,
              workloadName: true,
            },
            title: "Name",
            type: FieldType.Element,
            /*
             * Wraps within a cap instead of stretching the table: a
             * "PostgreSQL billing-pg.apps.svc.cluster.local:5432" pushed
             * Last Seen and View off a 1440 px screen.
             */
            wrapContent: true,
            wrapMaxWidthClassName: DATABASE_NAME_COLUMN_MAX_WIDTH_CLASS,
            getElement: (item: DatabaseServer): ReactElement => {
              const route: Route = RouteUtil.populateRouteParams(
                RouteMap[PageMap.DATABASE_SERVER_VIEW] as Route,
                {
                  modelId: new ObjectID(item._id as string),
                },
              );
              const subtitle: string = getDatabaseEndpointLabel(item);
              return (
                <div
                  /*
                   * A grid of one column its lines shrink in, as a cell with
                   * values folded under it is (TableFoldedValues): the
                   * endpoint, on one line, would otherwise hold the column
                   * at its 14rem cap however narrow the table needs it - in
                   * German the list ran 59px past its card.
                   */
                  className="grid min-w-0 grid-cols-1 justify-items-start [&>*]:min-w-0 [&>*]:max-w-full"
                  data-testid="database-name"
                >
                  <AppLink
                    to={route}
                    className="text-sm font-medium text-gray-900 break-words hover:underline"
                  >
                    {(item.name as string) || <TableEmptyValue />}
                  </AppLink>
                  {/*
                   * One line, cut with an ellipsis (full on hover): wrapped
                   * at the cap it broke mid-token, splitting the port
                   * ("mariarv2.rcv-e2e.example.net:33" / "06").
                   */}
                  {subtitle && (
                    <div
                      data-testid="database-name-endpoint"
                      className="truncate text-xs text-gray-500 font-mono"
                      title={subtitle}
                      /*
                       * A host and port read left to right on every page, so
                       * a right-to-left one cuts it at its end too: it read
                       * "...ders-db.prod.internal:5432" in Persian.
                       */
                      dir="ltr"
                    >
                      {subtitle}
                    </div>
                  )}
                </div>
              );
            },
          },
          {
            field: {
              otelCollectorStatus: true,
            },
            title: "Status",
            type: FieldType.Element,
            disableSort: true,
            contentClassName: DATABASE_STATUS_COLUMN_CLASS_NAME,
            headerTooltip: DATABASE_STATUS_COLUMN_DESCRIPTION,
            /*
             * Its health in one word, by the lines of its engine's
             * recommended alerts, with the reason under it - the rules its
             * Overview and the Needs attention card above follow. It says
             * whether its engine metrics arrive too, so it stands in for the
             * Engine Metrics column the list used to have.
             */
            getElement: (item: DatabaseServer): ReactElement => {
              return (
                <div data-testid="database-status">
                  <ResourceStatusCell
                    resource={getDatabaseStatusCell({
                      assessment: assessDatabase(item, { now: now }),
                      language: translator.language,
                      now: now,
                    })}
                  />
                </div>
              );
            },
            getExportValue: (item: DatabaseServer): string => {
              const text: string = assessDatabase(item, { now: now }).status
                .text;
              return translator.translateText(text) || text;
            },
          },
          {
            field: {
              dbSystem: true,
              dbVersion: true,
            },
            title: "Engine",
            type: FieldType.Element,
            getElement: (item: DatabaseServer): ReactElement => {
              const version: string = ((item.dbVersion as string) || "").trim();
              return (
                <div className="text-sm text-gray-700">
                  {/*
                   * The engine and its version read left to right as one, so
                   * the version's gap stays between them on a right-to-left
                   * page: "PostgreSQL16.4" in Persian.
                   */}
                  <span dir="ltr" data-testid="database-engine">
                    <span>{getDatabaseEngineLabel(item.dbSystem)}</span>
                    {version && (
                      <span className="ml-1.5 text-xs text-gray-500 font-mono">
                        {version}
                      </span>
                    )}
                  </span>
                </div>
              );
            },
          },
          {
            field: {
              discoverySource: true,
              kubernetesClusterId: true,
              kubernetesCluster: {
                name: true,
              },
              dockerHostId: true,
              dockerHost: {
                name: true,
              },
              podmanHostId: true,
              podmanHost: {
                name: true,
              },
            },
            title: "Runs On",
            type: FieldType.Element,
            hideOnMobile: true,
            hideBelowLargeScreen: true,
            foldInto: "name",
            disableSort: true,
            wrapContent: true,
            wrapMaxWidthClassName: DATABASE_RUNS_ON_COLUMN_MAX_WIDTH_CLASS,
            getElement: (item: DatabaseServer): ReactElement => {
              /*
               * The table's quiet dash when it runs on nothing OneUptime
               * knows: folded under the name, it draws no line of its own.
               */
              if (!getDatabaseRuntimePlatform(item)) {
                return <TableEmptyValue />;
              }
              // Links to the cluster / host page when the database runs on one.
              return <DatabaseRunsOnLink source={item} />;
            },
          },
          {
            field: {
              discoverySource: true,
            },
            title: "Discovered From",
            type: FieldType.Element,
            hideOnMobile: true,
            hideBelowLargeScreen: true,
            foldInto: "name",
            // Also a filter above the table; shown by default on wide screens.
            isHiddenByDefault: !isWideTable,
            getElement: (item: DatabaseServer): ReactElement => {
              // The product's own words, in the reader's language.
              const discoveredFrom: string =
                getDatabaseServerDiscoverySourceLabel(item.discoverySource);
              return (
                <span className="text-sm text-gray-700">
                  {translator.translateText(discoveredFrom) || discoveredFrom}
                </span>
              );
            },
          },
          {
            field: {
              lastSeenAt: true,
            },
            title: "Last Seen",
            type: FieldType.Element,
            /*
             * "5 minutes ago", the full time on hover: a full date and time
             * zone was the widest cell of the row.
             */
            getElement: (item: DatabaseServer): ReactElement => {
              return <DatabaseLastSeenCell lastSeenAt={item.lastSeenAt} />;
            },
            getExportValue: (item: DatabaseServer): string => {
              return item.lastSeenAt
                ? OneUptimeDate.getDateAsLocalFormattedString(item.lastSeenAt)
                : "";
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
            hideBelowLargeScreen: true,
            foldInto: "name",
            isHiddenByDefault: !isWideTable,
            getElement: (item: DatabaseServer): ReactElement => {
              return <LabelsElement labels={item["labels"] || []} />;
            },
          },
          {
            field: {
              _id: true,
            },
            title: "Owners",
            type: FieldType.Element,
            hideOnMobile: true,
            hideBelowLargeScreen: true,
            foldInto: "name",
            isHiddenByDefault: !isWideTable,
            getElement: (item: DatabaseServer): ReactElement => {
              return (
                <OwnersCell
                  owners={getOwnersForResource(item)}
                  isLoading={isLoadingOwners}
                />
              );
            },
          },
        ]}
        onViewPage={(item: DatabaseServer): Promise<Route> => {
          return Promise.resolve(
            new Route(
              RouteUtil.populateRouteParams(
                RouteMap[PageMap.DATABASE_SERVER_VIEW] as Route,
                {
                  modelId: item._id,
                },
              ).toString(),
            ),
          );
        }}
      />
      {firstRecordWatch.count === 0 && (
        <ResourceShowcaseCard
          showcase={DATABASE_SHOWCASE}
          addButton={showcaseCreateForm.addButton}
        />
      )}
      {addedDatabase && (
        <DatabaseAddedModal
          databaseId={addedDatabase.id}
          name={addedDatabase.name}
          onClose={() => {
            setAddedDatabase(null);
          }}
        />
      )}
      {labelBulkActionModals}
      {ownerBulkActionModals}
    </Fragment>
  );
};

export default Databases;
