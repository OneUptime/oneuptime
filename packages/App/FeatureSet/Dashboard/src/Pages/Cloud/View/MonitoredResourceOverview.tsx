import PageComponentProps from "../../PageComponentProps";
import DatabasePerspectiveBar from "../../../Components/DatabaseCrossLinks/DatabasePerspectiveBar";
import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import ObjectID from "Common/Types/ObjectID";
import OneUptimeDate from "Common/Types/Date";
import IconProp from "Common/Types/Icon/IconProp";
import Navigation from "Common/UI/Utils/Navigation";
import CloudResource from "Common/Models/DatabaseModels/CloudResource";
import PermissionGate from "Common/UI/Utils/PermissionGate";
import React, {
  FunctionComponent,
  lazy,
  ReactElement,
  Suspense,
  useCallback,
  useEffect,
  useMemo,
  useState,
} from "react";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import API from "Common/UI/Utils/API/API";
import Card from "Common/UI/Components/Card/Card";
import PageSkeleton from "Common/UI/Components/Page/PageSkeleton";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import { getCloudProviderLabel } from "Common/Types/Cloud/CloudPlatform";
import {
  CLOUD_RESOURCE_CATEGORY_LABELS,
  CLOUD_SERVICE_MODEL_LABELS,
  CLOUD_SERVICE_MODEL_WORDS,
  CloudResourceCategory,
  CloudResourceTypeDescriptor,
  getCloudResourceTypeDescriptor,
  getCloudResourceTypeDisplayName,
  isInventoryOnlyCloudResourceType,
} from "Common/Types/Cloud/CloudResourceCatalog";
import ResourceOverview, {
  ResourceOverviewChip,
  ResourceOverviewDetailRow,
  ResourceOverviewTile,
} from "../../../Components/TelemetryResource/ResourceOverview";
import MetricsViewer from "../../../Components/Metrics/MetricsViewer";
import {
  GetMetricRowGroup,
  GetMetricRowGroupGaps,
  MetricRowGroupGap,
} from "../../../Components/Metrics/Utils/MetricRowScope";
import CloudUnreportedKeyMetricsList from "../../../Components/Cloud/ResourceMetrics/CloudUnreportedKeyMetricsList";
import CloudResourceMetricCollectionLine from "../../../Components/Cloud/ResourceMetrics/CloudResourceMetricCollectionLine";
import {
  CloudMonitoredResourceRowAggregation,
  getCloudMonitoredResourceAttributeDisplayKeys,
  getCloudMonitoredResourceAttributeFilters,
  getCloudMonitoredResourceRowAggregation,
  getCloudMonitoredResourceRowGroup,
  getCloudMonitoredResourceRowGroupGaps,
  getCloudResourceAddedStoredNames,
} from "../Utils/CloudMonitoredResourceScope";
import { PromiseVoidFunction } from "Common/Types/FunctionTypes";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";
import AppLink from "../../../Components/AppLink/AppLink";
import ResourceActivityCards from "../../../Components/ResourceActivity/ResourceActivityCards";
import CloudResourceInventoryCards from "../../../Components/Cloud/CloudResourceInventoryCards";
import { SecurityConnectionKind } from "Common/Types/SecurityCase/SecurityConnection";
import {
  CloudHealthAssessment,
  CloudHealthState,
  CloudResourceStorage,
  assessCloudResourceHealth,
  getCloudResourceStorage,
  readCloudResourceReadings,
} from "Common/Types/Cloud/CloudResourceHealth";
import ResourceStorageCard from "../../../Components/ResourcePart/ResourceStorageCard";
import {
  CloudHeadlineTile,
  getCloudHeadlineTiles,
} from "../../../Components/Cloud/CloudHeadlineTiles";
import {
  CLOUD_RESOURCE_ATTENTION_CURRENT,
  getCloudResourceOwnAttentionItems,
} from "../../../Components/Cloud/CloudResourceAttention";
import NeedsAttentionCard from "../../../Components/ResourcePart/NeedsAttentionCard";
import CloudResourceSpendCards from "../../../Components/Cloud/CloudResourceSpendCards";
import { CloudVmHostCard } from "../../../Components/Cloud/CloudHostLinkCards";
import { isCloudHostVmType } from "Common/Types/Cloud/CloudHostLink";
import { getCloudRightSizingProfile } from "Common/Types/Cloud/CloudRightSizing";
import ProjectUtil from "Common/UI/Utils/Project";
import { canCloudResourceHaveSecurityEvents } from "Common/Utils/SecurityEvent/LogParsers/CloudAuditResources";

/*
 * What Security Events found about the record downloads when its card
 * draws (#12636), as a monitor's does (#12616): the card's API reads the
 * setup model, which brings the detection rule library with it.
 */
const ResourceSecurityCard: React.LazyExoticComponent<
  typeof import("../../../Components/SecurityConnections/ResourceSecurityCard").default
> = lazy(() => {
  return import("../../../Components/SecurityConnections/ResourceSecurityCard");
});

/*
 * The Overview of a Cloud Resource - one a cloud connection lists from its
 * account's inventory, or one discovered from cloud monitoring: what the
 * provider says it is - its type, service model, region, account and the
 * provider's own id - its open incidents and alerts, what its inventory
 * says (what it is connected to, its endpoints, tags and settings), and
 * every metric the provider reports about it, each one a click away from
 * the explorer and from "Create monitor from this view".
 *
 * Its health leads: the hero's pill says how it is by its type's rules
 * (CloudResourceHealth) - Healthy, Degraded, Unhealthy, Reporting or Not
 * reporting - "This resource" right under it says why when it needs
 * attention, and for the common types the tiles show the few numbers
 * people read first (CloudHeadlineTiles), all from what the last read kept
 * on the resource. A type with no headline numbers has no tiles: the
 * Metrics card lists everything it reports. What it costs, and how it
 * could cost less - its cloud's recommender's word, or OneUptime's own
 * right-sizing from its CPU and memory - follows its numbers, before its
 * Details.
 */

/*
 * What the hero's pill says it is judged by, in each state: on hover, so a
 * "Reporting" never reads as an all-clear the rules did not give.
 */
export const CLOUD_RESOURCE_STATUS_DESCRIPTIONS: Record<
  CloudHealthState,
  string
> = {
  healthy: translationKey(
    "Its cloud connection's last read found nothing wrong in its key metrics.",
  ),
  degraded: translationKey(
    "Its key metrics show something that needs a look. The reasons are below.",
  ),
  unhealthy: translationKey(
    "Its key metrics show it broken, or about to be. The reasons are below.",
  ),
  reporting: translationKey(
    "Reporting while its cloud connection listed it, or its provider sent a metric about it, within the last hour. No rule judges its type, or no key metric was read lately.",
  ),
  "not-reporting": translationKey(
    "Not listed by its cloud connection, and no metric about it, for over an hour. One its account no longer lists, or silent for a week, is archived.",
  ),
};

// The monitoring API a provider's resources are discovered from.
const MONITORING_SOURCE_BY_PROVIDER: Readonly<Record<string, string>> = {
  azure: "Azure Monitor",
  aws: "Amazon CloudWatch",
  gcp: "Google Cloud Monitoring",
};

// The inventory a cloud connection lists an account's resources from.
const INVENTORY_SOURCE_BY_PROVIDER: Readonly<Record<string, string>> = {
  azure: "Azure Resource Graph",
  aws: "AWS Cloud Control",
  gcp: "Google Cloud Asset Inventory",
};

const CloudMonitoredResourceOverview: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const modelId: ObjectID = Navigation.getLastParamAsObjectID();
  const translator: Translator = useTranslator();

  const [cloudResource, setCloudResource] = useState<CloudResource | null>(
    null,
  );
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [error, setError] = useState<string>("");

  const fetchModel: PromiseVoidFunction = async (): Promise<void> => {
    setIsLoading(true);
    setError("");
    try {
      /*
       * Its connection's additions and settings are read through the
       * resource for who may read the connection itself (#10310): every
       * reader of the project's cloud resources, but a team kept from its
       * connections, which reads the resource without them.
       */
      const item: CloudResource | null = await ModelAPI.getItem({
        modelType: CloudResource,
        id: modelId,
        select: PermissionGate.getSelectReadableThroughRelations(
          CloudResource,
          {
            _id: true,
            name: true,
            description: true,
            cloudResourceKind: true,
            cloudResourceType: true,
            providerResourceId: true,
            cloudProvider: true,
            cloudRegion: true,
            cloudAccountId: true,
            cloudResourceGroup: true,
            telemetryAttributes: true,
            cloudTags: true,
            cloudProperties: true,
            cloudRelationships: true,
            cloudEndpoints: true,
            inventoriedAt: true,
            otelCollectorStatus: true,
            cloudReadings: true,
            cloudReadingsAt: true,
            healthSeverity: true,
            lastSeenAt: true,
            createdAt: true,
            cloudConnectionId: true,
            cloudConnection: {
              name: true,
              // What it reads for this resource besides its key metrics.
              addedMetrics: true,
              // How often: a seldom metric is missing only past its delay.
              provider: true,
              config: true,
            },
            labels: {
              name: true,
              color: true,
            },
          },
        ),
      });

      if (!item) {
        setError("Cloud resource not found.");
      } else {
        setCloudResource(item);
      }
    } catch (err) {
      setError(API.getFriendlyMessage(err));
    }
    setIsLoading(false);
  };

  useEffect(() => {
    fetchModel().catch((err: Error) => {
      setError(API.getFriendlyMessage(err));
    });
  }, []);

  const attributeFilters: Record<string, string> = useMemo(() => {
    return getCloudMonitoredResourceAttributeFilters(cloudResource);
  }, [cloudResource?.cloudResourceKind, cloudResource?.telemetryAttributes]);

  const attributeFilterDisplayKeys: Record<string, string> = useMemo(() => {
    return getCloudMonitoredResourceAttributeDisplayKeys(attributeFilters);
  }, [attributeFilters]);

  // A chart opened from here draws this resource's incidents, alerts and changes.
  const eventScope: Record<string, string> = useMemo(() => {
    return { cloudResourceId: modelId.toString() };
  }, [modelId.toString()]);

  // A namespace's rows add up its queues' series, as its Metrics tab's do.
  const rowAggregation: CloudMonitoredResourceRowAggregation | undefined =
    useMemo(() => {
      return getCloudMonitoredResourceRowAggregation(cloudResource);
    }, [cloudResource?.cloudProvider, cloudResource?.cloudResourceType]);

  // What someone added for it, by the names they are stored under.
  const addedStoredNames: Array<string> = useMemo(() => {
    return getCloudResourceAddedStoredNames(cloudResource);
  }, [cloudResource]);
  const addedNamesKey: string = addedStoredNames.join("\n");

  /*
   * Its key metrics in sections - Availability, Traffic, Errors, Latency
   * and the rest, most telling first - then what someone added for it,
   * and its other metrics after them.
   */
  const getRowGroup: GetMetricRowGroup | undefined = useMemo(() => {
    return getCloudMonitoredResourceRowGroup(cloudResource, addedStoredNames);
  }, [
    cloudResource?.cloudProvider,
    cloudResource?.cloudResourceType,
    addedNamesKey,
  ]);

  // The key metrics each section did not get in the range, and why (#9569).
  const getRowGroupGaps: GetMetricRowGroupGaps | undefined = useMemo(() => {
    return getCloudMonitoredResourceRowGroupGaps(cloudResource);
  }, [
    cloudResource?.cloudProvider,
    cloudResource?.cloudResourceType,
    cloudResource?.telemetryAttributes,
    cloudResource?.cloudConnection?.config,
  ]);

  const renderRowGroupGap: (gap: MetricRowGroupGap) => ReactElement =
    useCallback(
      (gap: MetricRowGroupGap): ReactElement => {
        return (
          <CloudUnreportedKeyMetricsList
            cloudResourceId={modelId}
            keys={gap.keys}
          />
        );
      },
      [modelId.toString()],
    );

  if (isLoading) {
    return <PageSkeleton />;
  }

  if (error) {
    return <ErrorMessage message={error} />;
  }

  if (!cloudResource) {
    return <ErrorMessage message="Cloud resource not found." />;
  }

  const r: CloudResource = cloudResource;
  const provider: string = (r.cloudProvider as string) || "";
  const type: string = (r.cloudResourceType as string) || "";
  const typeLabel: string = getCloudResourceTypeDisplayName(provider, type);
  const descriptor: CloudResourceTypeDescriptor | null =
    getCloudResourceTypeDescriptor(provider, type);
  const now: Date = OneUptimeDate.getCurrentDate();
  const health: CloudHealthAssessment = assessCloudResourceHealth(r, { now });
  const headlineTiles: Array<ResourceOverviewTile> = getCloudHeadlineTiles({
    provider,
    type,
    readings: readCloudResourceReadings(r.cloudReadings),
    hasFreshReadings: health.hasFreshReadings && health.isReporting,
    translator,
  }).map((tile: CloudHeadlineTile): ResourceOverviewTile => {
    return {
      title: tile.title,
      value: tile.value,
      sublabel: tile.sublabel,
      // "Not reported", where the last read brought no value: never a figure.
      valueNote: tile.valueNote,
      description: tile.description,
      // Where to get what is missing: "Install the Ops Agent".
      link: tile.link,
      percent: tile.percent,
      // An availability's bar is at its best full, not at its worst.
      higherIsBetter: tile.higherIsBetter,
      thresholds: tile.thresholds,
      icon: tile.icon,
      iconColor: tile.iconColor,
    };
  });
  const hasNoMetrics: boolean =
    isInventoryOnlyCloudResourceType(provider, type) &&
    Object.keys(attributeFilters).length === 0;
  /*
   * How full it is, where its cloud says how big it is (#9648): a
   * database's allocated storage against what is free, a disk's size.
   */
  const storage: CloudResourceStorage | null = getCloudResourceStorage({
    type: type,
    properties: r.cloudProperties,
    readings: readCloudResourceReadings(r.cloudReadings),
  });
  const storageCard: ReactElement | null = storage ? (
    <ResourceStorageCard
      testId="cloud-resource-storage"
      description={
        storage.usage || type === "AWS::RDS::DBInstance"
          ? "How much of its allocated storage the database uses, from its latest reading."
          : "The disk's size, as its cloud reports it."
      }
      usage={storage.usage}
      capacityBytes={storage.capacityBytes}
      noUsageText={storage.noUsageText}
      measuredAt={
        r.cloudReadingsAt ? new Date(r.cloudReadingsAt as Date) : undefined
      }
    />
  ) : null;
  const spendCards: ReactElement | null =
    ProjectUtil.getCurrentProjectId() &&
    (r.providerResourceId || getCloudRightSizingProfile(provider, type)) ? (
      <CloudResourceSpendCards
        projectId={ProjectUtil.getCurrentProjectId()!}
        resource={r}
      />
    ) : null;

  const chips: Array<ResourceOverviewChip> = [];
  if (provider) {
    chips.push({
      icon: IconProp.Cloud,
      label: getCloudProviderLabel(provider),
    });
  }
  if (descriptor) {
    chips.push({
      icon: IconProp.SquareStack,
      label: CLOUD_SERVICE_MODEL_LABELS[descriptor.serviceModel],
    });
  }
  if (r.cloudRegion) {
    chips.push({ icon: IconProp.Globe, label: String(r.cloudRegion) });
  }
  if (r.cloudResourceGroup) {
    chips.push({ icon: IconProp.Folder, label: String(r.cloudResourceGroup) });
  }

  const populate: (page: PageMap) => Route = (page: PageMap): Route => {
    return RouteUtil.populateRouteParams(RouteMap[page] as Route, { modelId });
  };

  /*
   * Words in the page's own type, the cloud's ids and names in mono: a
   * reader tells "AWS" and "Networking" from the strings to copy.
   */
  const detailRows: Array<ResourceOverviewDetailRow> = [
    {
      label: "Cloud Provider",
      value: getCloudProviderLabel(provider),
      mono: false,
    },
    { label: "Resource Type", value: type, mono: true },
    /*
     * The service model in words a reader knows - "Managed service (PaaS)"
     * - in their language; the chip above keeps its short name.
     */
    {
      label: "Service Model",
      value: descriptor
        ? translator.translateText(
            CLOUD_SERVICE_MODEL_WORDS[descriptor.serviceModel],
          ) || CLOUD_SERVICE_MODEL_WORDS[descriptor.serviceModel]
        : undefined,
      mono: false,
    },
    /*
     * The category in the reader's language: one of the product's own
     * words ("Databases and caches"), which read English on every page.
     */
    {
      label: "Category",
      value: descriptor
        ? translator.translateText(
            CLOUD_RESOURCE_CATEGORY_LABELS[descriptor.category],
          ) || CLOUD_RESOURCE_CATEGORY_LABELS[descriptor.category]
        : undefined,
      mono: false,
    },
    { label: "Cloud Region", value: r.cloudRegion, mono: true },
    { label: "Cloud Account ID", value: r.cloudAccountId, mono: true },
    { label: "Resource Group", value: r.cloudResourceGroup, mono: true },
    {
      label: "Provider Resource ID",
      value: r.providerResourceId,
      mono: true,
    },
    {
      label: "Discovered From",
      value: Object.keys(attributeFilters).length
        ? MONITORING_SOURCE_BY_PROVIDER[provider]
        : undefined,
      mono: false,
    },
    {
      label: "Listed By",
      value: r.inventoriedAt
        ? INVENTORY_SOURCE_BY_PROVIDER[provider]
        : undefined,
      mono: false,
    },
    {
      label: "Last Listed",
      value: r.inventoriedAt
        ? OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(
            r.inventoriedAt,
          )
        : undefined,
      mono: false,
    },
    /*
     * The cloud connection that reads it (Cloud > Connect), when one does:
     * where to look when it stops reporting.
     */
    {
      label: "Cloud Connection",
      mono: false,
      value: r.cloudConnectionId ? r.cloudConnection?.name || "" : undefined,
      element: r.cloudConnectionId ? (
        <AppLink
          to={RouteUtil.populateRouteParams(
            RouteMap[PageMap.CLOUD_CONNECT] as Route,
          )}
          className="text-sm font-medium text-indigo-600 hover:text-indigo-700"
        >
          <span>
            {r.cloudConnection?.name || translator.translateText("Connect")}
          </span>
        </AppLink>
      ) : undefined,
    },
  ];

  return (
    <>
      {descriptor?.category === CloudResourceCategory.Database ? (
        <DatabasePerspectiveBar
          className="mb-4"
          source={{
            active: "cloud",
            cloudResourceId: modelId,
            name: (r.name as string) || "",
            cloudResourceType: r.cloudResourceType,
            providerResourceId: r.providerResourceId,
            cloudEndpoints: r.cloudEndpoints,
          }}
        />
      ) : (
        <></>
      )}
      <ResourceOverview
        icon={IconProp.Cloud}
        title={(r.name as string) || typeLabel || "Cloud Resource"}
        identifier={typeLabel}
        identifierLabel="type"
        status={r.otelCollectorStatus}
        statusLabel={health.status.text}
        statusTone={health.tone}
        statusDescription={
          translator.translateText(
            CLOUD_RESOURCE_STATUS_DESCRIPTIONS[health.state],
          ) || CLOUD_RESOURCE_STATUS_DESCRIPTIONS[health.state]
        }
        lastSeenAt={r.lastSeenAt}
        description={r.description as string}
        chips={chips}
        /*
         * Why it needs attention, when it does, straight under the pill it
         * explains and before any number - as a host's and a cluster's
         * Overview lead with theirs: "This resource" and its reasons, the
         * same rows the Overview's Needs attention lists. Nothing is drawn
         * while nothing needs a look.
         */
        connectionGuide={
          <NeedsAttentionCard
            testId="cloud-resource-attention"
            items={getCloudResourceOwnAttentionItems({ resource: r, now })}
            current={CLOUD_RESOURCE_ATTENTION_CURRENT}
            showKind={false}
          />
        }
        tiles={headlineTiles}
        /*
         * What it costs and how it could cost less, when its cloud says,
         * and how its size fits what it uses, from OneUptime's own readings
         * of a type OneUptime can size - side by side, under its numbers
         * and before its Details: nothing is drawn for a resource with
         * neither.
         */
        charts={
          storageCard || spendCards ? (
            <>
              {storageCard ? <div className="mb-6">{storageCard}</div> : null}
              {spendCards}
            </>
          ) : undefined
        }
        detailRows={detailRows}
        detailsDescription={translationKey(
          "What its cloud says it is, where it is, and how OneUptime reads it.",
        )}
        recordId={modelId.toString()}
        recordModelType={CloudResource}
        settingsRoute={populate(PageMap.CLOUD_RESOURCE_VIEW_SETTINGS)}
        labels={r.labels}
      />

      <div className="mt-6">
        <ResourceActivityCards
          modelId={modelId}
          resourceQueryKey="cloudResources"
          incidentsRoute={populate(PageMap.CLOUD_RESOURCE_VIEW_INCIDENTS)}
          alertsRoute={populate(PageMap.CLOUD_RESOURCE_VIEW_ALERTS)}
        />
        {/*
         * What Security Events found about it this week, for whoever may
         * read it (Components/SecurityConnections) - for a resource an
         * event can reach, as its menu's Security Events is (#9779). One
         * known only by a stand-in, with no logs and no name or address of
         * its own, would always say nothing named it.
         */}
        {canCloudResourceHaveSecurityEvents({
          provider: r.cloudProvider,
          type: r.cloudResourceType,
          providerResourceId: r.providerResourceId,
          cloudEndpoints: r.cloudEndpoints,
        }) ? (
          <Suspense fallback={<></>}>
            <ResourceSecurityCard
              kind={SecurityConnectionKind.CloudResource}
              modelId={modelId}
            />
          </Suspense>
        ) : (
          <></>
        )}
      </div>

      {/*
       * The host this VM is, when OneUptime's host collector runs on it
       * (#11013): its processes, logs and memory are on the host's page.
       */}
      {isCloudHostVmType(provider, type) ? (
        <CloudVmHostCard cloudResourceId={modelId} />
      ) : (
        <></>
      )}

      <CloudResourceInventoryCards resource={r} />

      {/*
       * A network (a VPC) publishes no metrics of its own: no card saying
       * they will come.
       */}
      {hasNoMetrics ? (
        <></>
      ) : (
        <div className="mt-6">
          <Card
            title="Metrics"
            description="Everything the provider reports about this resource. Open a metric to chart it, then choose Create monitor from this view to alert on it."
          >
            {/*
             * When its connection last read them, and what it could not
             * (#10291) - also where none is recorded yet.
             */}
            {r.cloudConnectionId ? (
              <CloudResourceMetricCollectionLine cloudResourceId={modelId} />
            ) : (
              <></>
            )}
            {Object.keys(attributeFilters).length > 0 ? (
              <MetricsViewer
                attributeFilters={attributeFilters}
                attributeFilterDisplayKeys={attributeFilterDisplayKeys}
                eventScope={eventScope}
                getRowAggregation={rowAggregation?.getRowAggregation}
                getRowGroup={getRowGroup}
                getRowGroupGaps={getRowGroupGaps}
                renderRowGroupGap={renderRowGroupGap}
                defaultRowValueCaption={rowAggregation?.defaultRowValueCaption}
                disableUrlSync={true}
              />
            ) : (
              <p className="text-sm text-gray-500">
                {translator.translateText(
                  "No metric attributes are recorded for this resource yet. They are recorded with the next metrics its provider reports about it.",
                )}
              </p>
            )}
          </Card>
        </div>
      )}
    </>
  );
};

export default CloudMonitoredResourceOverview;
