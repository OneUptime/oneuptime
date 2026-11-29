import AppLink from "../AppLink/AppLink";
import { InventoryTypeBadge } from "../Inventory/InventoryBadges";
import {
  EntityConnection,
  EntityDetailData,
  fetchEntityAllTime,
} from "../Topology/EntityDetailApi";
import {
  CLOUD_APP_STATE_LABELS,
  CloudAppState,
  getCloudAppState,
  getShortRevision,
} from "../../Pages/AppPlatforms/Utils/CloudApps";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import CloudApp from "Common/Models/DatabaseModels/CloudApp";
import CloudResource from "Common/Models/DatabaseModels/CloudResource";
import InventoryItem from "Common/Models/DatabaseModels/InventoryItem";
import Route from "Common/Types/API/Route";
import Includes from "Common/Types/BaseDatabase/Includes";
import {
  getManagedCloudPlatformDescriptor,
  ManagedCloudPlatformDescriptor,
} from "Common/Types/Cloud/CloudPlatform";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import EntityType from "Common/Types/Telemetry/EntityType";
import { keyForService } from "Common/Utils/Telemetry/EntityKey";
import Card from "Common/UI/Components/Card/Card";
import Icon from "Common/UI/Components/Icon/Icon";
import Pill from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "Common/UI/Utils/Project";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";

/*
 * Ends the three-way split between Services, App Platforms and Inventory
 * (#11677): on a Service's Overview, surfaces any matching CloudApp (AWS ECS,
 * Google Cloud Run, Azure Container Apps, Azure App Service) and any
 * Kubernetes workloads, hosts or clusters this service runs on, with one-click
 * links straight to them. Renders nothing when no runtime targets exist yet.
 */

export interface ServiceRuntimeCardProps {
  serviceId: ObjectID;
  serviceName: string;
  telemetryServiceName?: string | undefined;
  serviceNamespace?: string | undefined;
}

interface MatchedCloudApp {
  app: CloudApp;
  environment: CloudResource | null;
}

interface ServiceRuntimeState {
  cloudApps: Array<MatchedCloudApp>;
  runsOn: Array<EntityConnection>;
  inventoryItemId: ObjectID | null;
}

function getServiceMatchNames(props: {
  serviceName: string;
  telemetryServiceName?: string | undefined;
}): Array<string> {
  const names: Array<string> = [];
  const pushUnique: (raw: string | undefined) => void = (
    raw: string | undefined,
  ): void => {
    const trimmed: string = (raw || "").trim();
    if (trimmed && !names.includes(trimmed)) {
      names.push(trimmed);
    }
  };
  pushUnique(props.telemetryServiceName);
  pushUnique(props.serviceName);
  return names;
}

const ServiceRuntimeCard: FunctionComponent<ServiceRuntimeCardProps> = (
  props: ServiceRuntimeCardProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [runtime, setRuntime] = useState<ServiceRuntimeState | null>(null);

  const matchNamesKey: string = getServiceMatchNames({
    serviceName: props.serviceName,
    telemetryServiceName: props.telemetryServiceName,
  }).join("|");
  const namespaceKey: string = (props.serviceNamespace || "").trim();

  useEffect(() => {
    let ignore: boolean = false;

    const load: () => Promise<void> = async (): Promise<void> => {
      const matchNames: Array<string> = getServiceMatchNames({
        serviceName: props.serviceName,
        telemetryServiceName: props.telemetryServiceName,
      });
      const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

      // 1. Find matching App Platforms CloudApps (ECS / Cloud Run / Container Apps / App Service).
      const cloudAppsPromise: Promise<Array<MatchedCloudApp>> =
        matchNames.length > 0
          ? ModelAPI.getList<CloudApp>({
              modelType: CloudApp,
              query: {
                serviceName:
                  matchNames.length === 1
                    ? matchNames[0]!
                    : new Includes(matchNames),
              },
              select: {
                _id: true,
                name: true,
                cloudResourceId: true,
                cloudPlatform: true,
                groupName: true,
                currentRevision: true,
                lastSeenAt: true,
                createdAt: true,
              },
              sort: {},
              skip: 0,
              limit: 20,
            })
              .then(async (res: ListResult<CloudApp>) => {
                const apps: Array<CloudApp> = res.data || [];
                if (apps.length === 0) {
                  return [];
                }

                const envIds: Array<ObjectID> = Array.from(
                  new Set(
                    apps
                      .map((a: CloudApp): string => {
                        return a.cloudResourceId?.toString() || "";
                      })
                      .filter(Boolean),
                  ),
                ).map((id: string): ObjectID => {
                  return new ObjectID(id);
                });

                const envMap: Map<string, CloudResource> = new Map();
                if (envIds.length > 0) {
                  const envRes: ListResult<CloudResource> =
                    await ModelAPI.getList<CloudResource>({
                      modelType: CloudResource,
                      query: {
                        _id: new Includes(envIds),
                      },
                      select: {
                        _id: true,
                        name: true,
                        cloudPlatform: true,
                        cloudRegion: true,
                      },
                      sort: {},
                      skip: 0,
                      limit: envIds.length,
                    }).catch((): ListResult<CloudResource> => {
                      return { data: [], count: 0, skip: 0, limit: 0 };
                    });

                  for (const env of envRes.data || []) {
                    if (env._id) {
                      envMap.set(env._id.toString(), env);
                    }
                  }
                }

                return apps.map((app: CloudApp): MatchedCloudApp => {
                  const envId: string = app.cloudResourceId?.toString() || "";
                  return {
                    app,
                    environment: envMap.get(envId) || null,
                  };
                });
              })
              .catch((): Array<MatchedCloudApp> => {
                return [];
              })
          : Promise.resolve([]);

      // 2. Find matching Inventory record & Kubernetes/Host runtime placements (`runsOn`).
      const inventoryPromise: Promise<{
        inventoryItemId: ObjectID | null;
        runsOn: Array<EntityConnection>;
      }> = (async (): Promise<{
        inventoryItemId: ObjectID | null;
        runsOn: Array<EntityConnection>;
      }> => {
        try {
          const invRes: ListResult<InventoryItem> =
            await ModelAPI.getList<InventoryItem>({
              modelType: InventoryItem,
              query: {
                resourceType: "Service",
                resourceId: props.serviceId.toString(),
              },
              select: {
                _id: true,
                entityKey: true,
                entityType: true,
              },
              sort: {},
              skip: 0,
              limit: 1,
            }).catch((): ListResult<InventoryItem> => {
              return { data: [], count: 0, skip: 0, limit: 0 };
            });

          const invItem: InventoryItem | undefined = invRes.data[0];
          const primaryName: string = matchNames[0] || "";
          const entityKey: string =
            invItem?.entityKey ||
            (projectId && primaryName
              ? keyForService(
                  projectId.toString(),
                  primaryName,
                  props.serviceNamespace,
                )
              : "");

          const inventoryItemId: ObjectID | null = invItem?._id
            ? new ObjectID(invItem._id.toString())
            : null;

          if (!entityKey) {
            return { inventoryItemId, runsOn: [] };
          }

          const detail: EntityDetailData = await fetchEntityAllTime({
            entityKey,
            entityType: EntityType.Service,
          });

          return {
            inventoryItemId:
              inventoryItemId ||
              (detail.entity?.id ? new ObjectID(detail.entity.id) : null),
            runsOn: detail.sections.runsOn?.rows || [],
          };
        } catch {
          return { inventoryItemId: null, runsOn: [] };
        }
      })();

      const [cloudApps, inventory]: [
        Array<MatchedCloudApp>,
        { inventoryItemId: ObjectID | null; runsOn: Array<EntityConnection> },
      ] = await Promise.all([cloudAppsPromise, inventoryPromise]);

      if (!ignore) {
        setRuntime({
          cloudApps,
          runsOn: inventory.runsOn,
          inventoryItemId: inventory.inventoryItemId,
        });
      }
    };

    load().catch(() => {
      // Best-effort runtime cross-links: never break the Overview page.
    });

    return () => {
      ignore = true;
    };
  }, [props.serviceId.toString(), matchNamesKey, namespaceKey]);

  if (
    !runtime ||
    (runtime.cloudApps.length === 0 && runtime.runsOn.length === 0)
  ) {
    return <></>;
  }

  return (
    <div className="mt-6" data-testid="service-runtime-card">
      <Card
        title="Runtime & Deployments"
        description="Managed cloud apps, Kubernetes workloads and hosts running this service."
        rightElement={
          runtime.inventoryItemId ? (
            <AppLink
              to={RouteUtil.populateRouteParams(
                RouteMap[PageMap.INVENTORY_VIEW] as Route,
                { modelId: runtime.inventoryItemId },
              )}
              className="text-sm font-medium text-indigo-600 hover:text-indigo-800"
            >
              {translator.translateText("View inventory record") ||
                "View inventory record"}
            </AppLink>
          ) : undefined
        }
      >
        <div className="space-y-4">
          {runtime.cloudApps.length > 0 && (
            <div>
              <h3 className="mb-2 text-xs font-semibold uppercase tracking-wide text-gray-500">
                {translator.translateText("App Platforms")}
              </h3>
              <ul className="divide-y divide-gray-100 rounded-lg border border-gray-200 bg-white">
                {runtime.cloudApps.map(
                  (entry: MatchedCloudApp): ReactElement => {
                    const app: CloudApp = entry.app;
                    const env: CloudResource | null = entry.environment;
                    const descriptor: ManagedCloudPlatformDescriptor | null =
                      getManagedCloudPlatformDescriptor(
                        app.cloudPlatform || env?.cloudPlatform,
                      );
                    const state: CloudAppState = getCloudAppState(
                      app.lastSeenAt || app.createdAt,
                    );
                    const shortRevision: string = getShortRevision({
                      revision: app.currentRevision,
                      appName: app.name,
                    });
                    const appRoute: Route | null =
                      app._id && app.cloudResourceId
                        ? RouteUtil.populateRouteParams(
                            RouteMap[
                              PageMap.APP_PLATFORMS_ENVIRONMENT_VIEW_APP_DETAIL
                            ] as Route,
                            {
                              modelId: app.cloudResourceId,
                              subModelId: new ObjectID(app._id.toString()),
                            },
                          )
                        : null;

                    return (
                      <li
                        key={app._id?.toString() || app.name}
                        className="flex flex-wrap items-center justify-between gap-3 px-4 py-3"
                      >
                        <div className="min-w-0 flex-1">
                          <div className="flex flex-wrap items-center gap-2">
                            <Icon
                              icon={IconProp.Cloud}
                              className="h-4 w-4 shrink-0 text-indigo-500"
                            />
                            {appRoute ? (
                              <AppLink
                                to={appRoute}
                                className="truncate text-sm font-medium text-indigo-600 hover:text-indigo-800"
                              >
                                {app.name || props.serviceName}
                              </AppLink>
                            ) : (
                              <span className="truncate text-sm font-medium text-gray-900">
                                {app.name || props.serviceName}
                              </span>
                            )}
                            {descriptor && (
                              <Pill
                                text={descriptor.label}
                                isUserContent={true}
                                tone={PillTone.Neutral}
                              />
                            )}
                            <Pill
                              text={CLOUD_APP_STATE_LABELS[state]}
                              tone={
                                state === CloudAppState.Running
                                  ? PillTone.Success
                                  : PillTone.Neutral
                              }
                            />
                          </div>
                          <div className="mt-1 flex flex-wrap items-center gap-x-3 gap-y-1 text-xs text-gray-500">
                            {env?.name && <span>{env.name}</span>}
                            {env?.cloudRegion && <span>{env.cloudRegion}</span>}
                            {shortRevision && (
                              <span className="font-mono">
                                {translator.translateTemplate(
                                  "Revision {{revision}}",
                                  { revision: shortRevision },
                                )}
                              </span>
                            )}
                          </div>
                        </div>
                        {appRoute && (
                          <AppLink
                            to={appRoute}
                            className="shrink-0 text-xs font-medium text-indigo-600 hover:text-indigo-800"
                          >
                            {translator.translateText("Open app") || "Open app"}
                          </AppLink>
                        )}
                      </li>
                    );
                  },
                )}
              </ul>
            </div>
          )}

          {runtime.runsOn.length > 0 && (
            <div>
              <h3 className="mb-2 text-xs font-semibold uppercase tracking-wide text-gray-500">
                {translator.translateText("Runs On")}
              </h3>
              <ul className="divide-y divide-gray-100 rounded-lg border border-gray-200 bg-white">
                {runtime.runsOn.map((row: EntityConnection): ReactElement => {
                  const label: string =
                    row.otherName || row.otherKey.substring(0, 16);
                  const targetRoute: Route | null = row.otherId
                    ? RouteUtil.populateRouteParams(
                        RouteMap[PageMap.INVENTORY_VIEW] as Route,
                        { modelId: new ObjectID(row.otherId) },
                      )
                    : null;

                  return (
                    <li
                      key={`${row.otherKey}-${row.relationshipType}`}
                      className="flex flex-wrap items-center justify-between gap-3 px-4 py-2.5"
                    >
                      <div className="flex min-w-0 flex-wrap items-center gap-2">
                        {targetRoute ? (
                          <AppLink
                            to={targetRoute}
                            className="truncate text-sm font-medium text-indigo-600 hover:text-indigo-800"
                          >
                            {label}
                          </AppLink>
                        ) : (
                          <span className="truncate font-mono text-sm text-gray-700">
                            {label}
                          </span>
                        )}
                        {row.otherType && (
                          <InventoryTypeBadge entityType={row.otherType} />
                        )}
                      </div>
                      {targetRoute && (
                        <AppLink
                          to={targetRoute}
                          className="shrink-0 text-xs font-medium text-indigo-600 hover:text-indigo-800"
                        >
                          {translator.translateText("Open") || "Open"}
                        </AppLink>
                      )}
                    </li>
                  );
                })}
              </ul>
            </div>
          )}
        </div>
      </Card>
    </div>
  );
};

export default ServiceRuntimeCard;
