import PageComponentProps from "../../PageComponentProps";
import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import {
  AppServiceDeploymentsCard,
  AppServiceInstancesCard,
} from "../../../Components/AppPlatforms/AppServiceSiteActivityCards";
import AppServiceSetupTab from "../../../Components/AppPlatforms/AppServiceSetupTab";
import CloudAppHeader from "../../../Components/AppPlatforms/CloudAppHeader";
import { isAppServiceApp } from "../Utils/CloudAppPlatformResource";
import CloudAppLogsTab from "../../../Components/AppPlatforms/CloudAppLogsTab";
import CloudAppOverviewTab from "../../../Components/AppPlatforms/CloudAppOverviewTab";
import CloudAppRevisionsTab from "../../../Components/AppPlatforms/CloudAppRevisionsTab";
import useCloudAppAzure, {
  CloudAppAzure,
} from "../../../Components/AppPlatforms/useCloudAppAzure";
import useCloudAppPlatform, {
  CloudAppPlatform,
} from "../../../Components/AppPlatforms/useCloudAppPlatform";
import AutoRefreshControl from "../../../Components/TelemetryResource/AutoRefreshControl";
import useAutoRefresh from "../../../Components/TelemetryResource/useAutoRefresh";
import TracesViewer from "../../../Components/Traces/TracesViewer";
import { getFailedSpansRoute } from "../../../Components/TelemetryResource/FailedSpansRoute";
import { TraceSpanType } from "Common/Types/Telemetry/TraceSpanType";
import { Location, useLocation } from "react-router-dom";
import RecommendationsPage from "../../../Components/Recommendations/RecommendationsPage";
import { MonitorRecommendationResourceType } from "Common/Types/Monitor/Recommendation/MonitorRecommendationTypes";
import { CloudInstancesTable } from "./Instances";
import {
  countLiveInstancesByApp,
  getCloudAppTelemetryDisplayKeys,
  getCloudAppTelemetryDisplayValues,
  getCloudAppTelemetryFilters,
  isCloudAppScoped,
} from "../Utils/CloudApps";
import { getCloudResourceAttributeDisplayKeys } from "../Utils/CloudResourceTelemetryScope";
import CloudApp from "Common/Models/DatabaseModels/CloudApp";
import CloudAppRevision from "Common/Models/DatabaseModels/CloudAppRevision";
import CloudResource from "Common/Models/DatabaseModels/CloudResource";
import CloudResourceInstance from "Common/Models/DatabaseModels/CloudResourceInstance";
import Service from "Common/Models/DatabaseModels/Service";
import Log from "Common/Models/AnalyticsModels/Log";
import Route from "Common/Types/API/Route";
import InBetween from "Common/Types/BaseDatabase/InBetween";
import Query from "Common/Types/BaseDatabase/Query";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import OneUptimeDate from "Common/Types/Date";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import ObjectID from "Common/Types/ObjectID";
import RangeStartAndEndDateTime, {
  RangeStartAndEndDateTimeUtil,
} from "Common/Types/Time/RangeStartAndEndDateTime";
import TimeRange from "Common/Types/Time/TimeRange";
import { TimeRangeZoomScope } from "Common/UI/Components/Charts/TimeRangeZoom/TimeRangeZoomContext";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import PageSkeleton from "Common/UI/Components/Page/PageSkeleton";
import { Tab } from "Common/UI/Components/Tabs/Tab";
import Tabs from "Common/UI/Components/Tabs/Tabs";
import TelemetryTimeRangePicker from "Common/UI/Components/TelemetryViewer/components/TelemetryTimeRangePicker";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import Navigation from "Common/UI/Utils/Navigation";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";
import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useEffect,
  useMemo,
  useState,
} from "react";

/*
 * One app of an App Platforms environment - an ECS service, a Cloud Run
 * service, a Container App - as its platform's console shows a service, and
 * as a Kubernetes Deployment's page does:
 *
 *   - the header: whether it runs and on how many instances, where, the
 *     revision it runs and since when, and the service its telemetry is
 *     under;
 *   - Overview: its requests, error rate and p95 with every deploy marked,
 *     its instances' CPU and memory, and which revisions run right now;
 *   - Revisions: its deploy history, each revision's numbers beside the
 *     last's;
 *   - Instances, Logs and Traces: its own, not its environment's;
 *   - Recommendations: the monitors OneUptime recommends for it - its
 *     requests failing, slowing or stopping, read from its own telemetry
 *     (CloudAppAlertTemplates) - which the header's Set up alerts opens;
 *   - for an App Service app (#10294), what Azure says beside what its
 *     telemetry says - its site's Azure Monitor numbers, its instances and
 *     deployments, its site's streamed logs (useCloudAppAzure) - and a
 *     Setup tab with the steps that send its traces and logs, which its
 *     Setup check opens.
 *
 * A tab can be opened from its address (?tab=Revisions), which the
 * environment's feed lines and the Overview's deploys link to.
 */

export const APP_NOT_FOUND: string = translationKey("App not found.");
export const APP_NOT_SCOPED: string = translationKey(
  "This app's name is too long to filter its telemetry by, so its logs and traces are in its environment's tabs.",
);

const DEFAULT_RANGE: RangeStartAndEndDateTime = {
  range: TimeRange.PAST_ONE_HOUR,
};

export enum CloudAppTabName {
  Overview = "Overview",
  Revisions = "Revisions",
  Instances = "Instances",
  Logs = "Logs",
  Traces = "Traces",
  Recommendations = "Recommendations",
  // An App Service app's: the steps that send its traces and logs (#10294).
  Setup = "Setup",
}

interface LoadedApp {
  app: CloudApp;
  environment: CloudResource;
  revisions: Array<CloudAppRevision>;
  instances: Array<CloudResourceInstance>;
  serviceId: ObjectID | null;
}

async function loadApp(data: {
  appId: ObjectID;
  environmentId: ObjectID;
}): Promise<LoadedApp | null> {
  const [app, environment]: [CloudApp | null, CloudResource | null] =
    await Promise.all([
      ModelAPI.getItem<CloudApp>({
        modelType: CloudApp,
        id: data.appId,
        select: {
          name: true,
          cloudResourceId: true,
          cloudPlatform: true,
          groupName: true,
          telemetryAttributes: true,
          serviceName: true,
          image: true,
          revisionAttribute: true,
          currentRevision: true,
          currentRevisionSince: true,
          previousRevision: true,
          lastSeenAt: true,
          createdAt: true,
          // What the app sends, for its tiles' notes and its Setup check.
          tracesLastReceivedAt: true,
          logsLastReceivedAt: true,
          metricsLastReceivedAt: true,
          signalArrivalsTrackedSince: true,
          // Its site in Azure Monitor, for an App Service app.
          providerResourceId: true,
          // The site the server tied it to (#10407), read first.
          platformCloudResourceId: true,
        },
      }),
      ModelAPI.getItem<CloudResource>({
        modelType: CloudResource,
        id: data.environmentId,
        select: {
          name: true,
          resourceIdentifier: true,
          cloudPlatform: true,
          cloudProvider: true,
          cloudRegion: true,
          cloudAccountId: true,
        },
      }),
    ]);

  // An app of another environment is not this environment's.
  if (
    !app ||
    !environment ||
    app.cloudResourceId?.toString() !== data.environmentId.toString()
  ) {
    return null;
  }

  const [revisions, instances, services]: [
    { data: Array<CloudAppRevision> },
    { data: Array<CloudResourceInstance> },
    { data: Array<Service> },
  ] = await Promise.all([
    ModelAPI.getList<CloudAppRevision>({
      modelType: CloudAppRevision,
      query: { cloudAppId: data.appId },
      select: {
        revision: true,
        previousRevision: true,
        firstSeenAt: true,
        lastSeenAt: true,
      },
      sort: { firstSeenAt: SortOrder.Descending },
      skip: 0,
      limit: 100,
    }),
    ModelAPI.getList<CloudResourceInstance>({
      modelType: CloudResourceInstance,
      query: { cloudAppId: data.appId },
      select: {
        instanceName: true,
        revision: true,
        latestCpuPercent: true,
        latestMemoryBytes: true,
        lastSeenAt: true,
        cloudAppId: true,
      },
      sort: { lastSeenAt: SortOrder.Descending },
      skip: 0,
      limit: LIMIT_PER_PROJECT,
    }),
    app.serviceName
      ? ModelAPI.getList<Service>({
          modelType: Service,
          query: { telemetryServiceName: app.serviceName },
          select: { _id: true },
          sort: {},
          skip: 0,
          limit: 1,
        })
          .then(async (byTelemetryName: { data: Array<Service> }) => {
            if (byTelemetryName.data.length > 0) {
              return byTelemetryName;
            }
            return await ModelAPI.getList<Service>({
              modelType: Service,
              query: { name: app.serviceName },
              select: { _id: true },
              sort: {},
              skip: 0,
              limit: 1,
            });
          })
          .catch((): { data: Array<Service> } => {
            // No access to Services: the header leaves the link out.
            return { data: [] };
          })
      : Promise.resolve({ data: [] as Array<Service> }),
  ]);

  const service: Service | undefined = services.data[0];

  return {
    app,
    environment,
    revisions: revisions.data,
    instances: instances.data,
    serviceId: service?._id ? new ObjectID(service._id.toString()) : null,
  };
}

const AppPlatformApp: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const appId: ObjectID = Navigation.getLastParamAsObjectID(0);
  const environmentId: ObjectID = Navigation.getLastParamAsObjectID(2);
  // Each step to this page's address, even to the same one, is a new key.
  const routerLocation: Location = useLocation();

  const [loaded, setLoaded] = useState<LoadedApp | null>(null);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [error, setError] = useState<string>("");
  const [timeRange, setTimeRange] =
    useState<RangeStartAndEndDateTime>(DEFAULT_RANGE);
  const [refreshToken, setRefreshToken] = useState<number>(0);
  /*
   * A tab the header asked for (Set up alerts): the tabs are drawn again on
   * it, however often it is asked.
   */
  const [tabRequest, setTabRequest] = useState<{
    name: CloudAppTabName;
    count: number;
  } | null>(null);
  const [isRefreshing, setIsRefreshing] = useState<boolean>(false);
  const [lastRefreshedAt, setLastRefreshedAt] = useState<Date | null>(null);

  const load: (showLoader: boolean) => void = (showLoader: boolean): void => {
    if (showLoader) {
      setIsLoading(true);
      setError("");
    } else {
      setIsRefreshing(true);
    }

    loadApp({ appId, environmentId })
      .then((result: LoadedApp | null): void => {
        if (!result) {
          if (showLoader) {
            setError(APP_NOT_FOUND);
          }
        } else {
          setLoaded(result);
          setLastRefreshedAt(OneUptimeDate.getCurrentDate());
        }
        setIsLoading(false);
        setIsRefreshing(false);
      })
      .catch((err: Error): void => {
        // A background refresh keeps what the page shows.
        if (showLoader) {
          setError(API.getFriendlyMessage(err));
        }
        setIsLoading(false);
        setIsRefreshing(false);
      });
  };

  useEffect(() => {
    load(true);
  }, [appId.toString(), environmentId.toString()]);

  const refresh: () => void = (): void => {
    load(false);
    setRefreshToken((count: number): number => {
      return count + 1;
    });
  };

  const { autoRefreshInterval, setAutoRefreshInterval } = useAutoRefresh({
    storageKey: "cloud-app-auto-refresh-interval",
    onRefresh: refresh,
  });

  /*
   * An App Service app's site in Azure, read once for every tab (#10294):
   * its way to Azure Monitor, its instances and deployments, its streamed
   * logs.
   */
  const azure: CloudAppAzure = useCloudAppAzure({
    app: loaded?.app,
    environment: loaded?.environment,
    refreshToken,
  });

  /*
   * Any other platform's app: the resource it runs as - a Container App, a
   * Cloud Run, App Engine, App Runner or ECS service - and its way to its
   * provider's monitoring (#6794), for the Overview's platform section.
   */
  const platform: CloudAppPlatform = useCloudAppPlatform({
    app: loaded?.app,
    environment: loaded?.environment,
    refreshToken,
  });

  // The window every tab's numbers are over, fixed until the range changes.
  const window: { start: Date; end: Date } = useMemo((): {
    start: Date;
    end: Date;
  } => {
    const range: InBetween<Date> =
      RangeStartAndEndDateTimeUtil.getStartAndEndDate(timeRange);
    return { start: range.startValue, end: range.endValue };
  }, [timeRange, refreshToken]);

  const filters: Record<string, string> = useMemo((): Record<
    string,
    string
  > => {
    return loaded
      ? getCloudAppTelemetryFilters({
          environment: loaded.environment,
          app: loaded.app,
        })
      : {};
  }, [loaded?.app, loaded?.environment]);

  const filterDisplayKeys: Record<string, string> = useMemo((): Record<
    string,
    string
  > => {
    return getCloudAppTelemetryDisplayKeys({
      filters,
      environmentDisplayKeys: getCloudResourceAttributeDisplayKeys(
        loaded?.environment,
      ),
      cloudPlatform: loaded?.app.cloudPlatform,
    });
  }, [filters]);

  const filterDisplayValues: Record<string, string> = useMemo((): Record<
    string,
    string
  > => {
    return getCloudAppTelemetryDisplayValues(filters);
  }, [filters]);

  const logQuery: Query<Log> = useMemo((): Query<Log> => {
    return { attributes: filters } as unknown as Query<Log>;
  }, [filters]);

  if (isLoading) {
    return <PageSkeleton />;
  }

  if (error || !loaded) {
    return <ErrorMessage message={error || APP_NOT_FOUND} />;
  }

  const { app, environment } = loaded;
  const isScoped: boolean = isCloudAppScoped(app);
  const liveInstances: number =
    countLiveInstancesByApp(loaded.instances).get(app._id!.toString()) || 0;

  const environmentRoute: Route = RouteUtil.populateRouteParams(
    RouteMap[PageMap.APP_PLATFORMS_ENVIRONMENT_VIEW] as Route,
    { modelId: environmentId },
  );
  const serviceRoute: Route | undefined = loaded.serviceId
    ? RouteUtil.populateRouteParams(RouteMap[PageMap.SERVICE_VIEW] as Route, {
        modelId: loaded.serviceId,
      })
    : undefined;
  /*
   * An app whose own telemetry can be told apart has recommended monitors
   * of its own; one that cannot is offered its service's, when it has one.
   */
  const alertsRoute: Route | undefined =
    !isScoped && loaded.serviceId
      ? RouteUtil.populateRouteParams(
          RouteMap[PageMap.SERVICE_VIEW_RECOMMENDATIONS] as Route,
          { modelId: loaded.serviceId },
        )
      : undefined;

  const notScoped: ReactElement = <ErrorMessage message={APP_NOT_SCOPED} />;

  const tabs: Array<Tab> = [
    {
      name: CloudAppTabName.Overview,
      children: (
        <CloudAppOverviewTab
          app={app}
          environment={environment}
          instances={loaded.instances}
          revisions={loaded.revisions}
          start={window.start}
          end={window.end}
          refreshToken={refreshToken}
          failedRequestsRoute={
            isScoped
              ? getFailedSpansRoute({
                  tracesRoute: Navigation.getCurrentRoute(),
                  timeRange: timeRange,
                  // Where its requests enter, as its Requests tile counts.
                  spanType: TraceSpanType.Entry,
                  params: { tab: CloudAppTabName.Traces },
                })
              : undefined
          }
          azure={azure}
          platform={platform}
          onSetUpTelemetry={
            isAppServiceApp(app)
              ? (): void => {
                  setTabRequest({
                    name: CloudAppTabName.Setup,
                    count: (tabRequest?.count || 0) + 1,
                  });
                }
              : undefined
          }
        />
      ),
    },
    {
      name: CloudAppTabName.Revisions,
      countBadge: loaded.revisions.length || undefined,
      children: (
        <Fragment>
          <CloudAppRevisionsTab
            app={app}
            environment={environment}
            instances={loaded.instances}
            revisions={loaded.revisions}
            start={window.start}
            end={window.end}
            refreshToken={refreshToken}
          />
          {/*
           * What Azure says was deployed, under what the telemetry names,
           * once its answer is in (#10294).
           */}
          {azure.site && azure.activity !== undefined ? (
            <AppServiceDeploymentsCard activity={azure.activity} />
          ) : (
            <></>
          )}
        </Fragment>
      ),
    },
    {
      name: CloudAppTabName.Instances,
      children: (
        <Fragment>
          <CloudInstancesTable
            environmentId={environmentId}
            app={{ id: appId, name: app.name }}
          />
          {azure.site && azure.activity !== undefined ? (
            <AppServiceInstancesCard
              activity={azure.activity}
              telemetryInstances={loaded.instances}
            />
          ) : (
            <></>
          )}
        </Fragment>
      ),
    },
    {
      name: CloudAppTabName.Logs,
      children: isScoped ? (
        <CloudAppLogsTab
          appId={appId}
          app={app}
          logQuery={logQuery}
          attributeFilterDisplayKeys={filterDisplayKeys}
          attributeFilterDisplayValues={filterDisplayValues}
          site={azure.site}
          siteStreams={Boolean(
            azure.lookup?.status === "read" &&
              azure.lookup.link.connection?.streamKeyCreatedAt,
          )}
          diagnosticLogsLastReceivedAt={azure.diagnosticLogsLastReceivedAt}
        />
      ) : (
        notScoped
      ),
    },
    {
      name: CloudAppTabName.Traces,
      children: isScoped ? (
        <TracesViewer
          offersCreateMonitor={true}
          attributeFilters={filters}
          attributeFilterDisplayKeys={filterDisplayKeys}
          attributeFilterDisplayValues={filterDisplayValues}
        />
      ) : (
        notScoped
      ),
    },
    {
      name: CloudAppTabName.Recommendations,
      children: (
        <RecommendationsPage
          resourceType={MonitorRecommendationResourceType.CloudApp}
          resourceId={appId}
        />
      ),
    },
    // An App Service app's own setup steps, for its stack (#10294).
    ...(isAppServiceApp(app)
      ? [
          {
            name: CloudAppTabName.Setup,
            children: (
              <AppServiceSetupTab
                app={app}
                link={
                  azure.lookup?.status === "read" ? azure.lookup.link : null
                }
              />
            ),
          },
        ]
      : []),
  ];

  const requestedTab: string | null = Navigation.getQueryStringByName("tab");

  return (
    <TimeRangeZoomScope timeRange={timeRange} onTimeRangeChange={setTimeRange}>
      <Fragment>
        <CloudAppHeader
          app={app}
          environment={environment}
          liveInstances={liveInstances}
          revisions={loaded.revisions}
          serviceRoute={serviceRoute}
          alertsRoute={alertsRoute}
          onSetUpAlerts={
            isScoped
              ? (): void => {
                  setTabRequest({
                    name: CloudAppTabName.Recommendations,
                    count: (tabRequest?.count || 0) + 1,
                  });
                }
              : undefined
          }
          environmentRoute={environmentRoute}
          controls={
            <AutoRefreshControl
              autoRefreshInterval={autoRefreshInterval}
              onAutoRefreshIntervalChange={setAutoRefreshInterval}
              onManualRefresh={refresh}
              isRefreshing={isRefreshing}
              lastRefreshedAt={lastRefreshedAt}
              timeRangePicker={
                <TelemetryTimeRangePicker
                  value={timeRange}
                  onChange={(value: RangeStartAndEndDateTime): void => {
                    setTimeRange(value);
                  }}
                />
              }
            />
          }
        />
        {/*
         * Six tabs wrap onto a second line where the column is narrow, as a
         * Proxmox node's or a vSphere host's do: from a tablet's width, beside
         * the side menu, the row ran past the page and scrolled it sideways.
         */}
        <Tabs
          label="App"
          /*
           * Drawn again on a tab the header asked for, however often it is
           * asked, and on each step to an address that names a tab - the
           * Overview's Error rate opens ?tab=Traces on this very page.
           */
          key={
            tabRequest
              ? `${tabRequest.name}-${tabRequest.count}`
              : `address-${requestedTab || ""}-${requestedTab ? routerLocation.key : ""}`
          }
          tabs={tabs}
          wrap={true}
          initialTabName={tabRequest?.name || requestedTab || undefined}
          /*
           * The tab Set up alerts opened, focused as a click on it leaves
           * it: in view on a phone, where the header fills the screen, and
           * where a keyboard continues from.
           */
          focusInitialTab={Boolean(tabRequest)}
          onTabChange={() => {}}
        />
      </Fragment>
    </TimeRangeZoomScope>
  );
};

export default AppPlatformApp;
