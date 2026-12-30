import PageComponentProps from "../../PageComponentProps";
import AppLink from "../../../Components/AppLink/AppLink";
import { InventoryTypeBadge } from "../../../Components/Inventory/InventoryBadges";
import InventoryRelationships from "../../../Components/Inventory/InventoryRelationships";
import { buildInventoryTopologyRoute } from "../../../Components/Inventory/InventoryTopologyRoute";
import {
  EntityConnection,
  EntityDetailData,
  fetchEntityAllTime,
} from "../../../Components/Topology/EntityDetailApi";
import { figureInSentence } from "../../../Components/ResourcePart/SentenceDigits";
import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import InventoryItem from "Common/Models/DatabaseModels/InventoryItem";
import Service from "Common/Models/DatabaseModels/Service";
import Route from "Common/Types/API/Route";
import Includes from "Common/Types/BaseDatabase/Includes";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import EntityType from "Common/Types/Telemetry/EntityType";
import { keyForService } from "Common/Utils/Telemetry/EntityKey";
import Button, { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import Icon from "Common/UI/Components/Icon/Icon";
import PageSkeleton from "Common/UI/Components/Page/PageSkeleton";
import Pill from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import API from "Common/UI/Utils/API/API";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import Navigation from "Common/UI/Utils/Navigation";
import ProjectUtil from "Common/UI/Utils/Project";
import { ComposedValue, Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";

/*
 * Focused Service Map & Dependencies tab directly inside the canonical Service
 * view (#11677): shows upstream callers, downstream services / databases /
 * queues, and full paginated relationships without leaving the service page.
 */

interface DependenciesState {
  service: Service;
  entityKey: string;
  detail: EntityDetailData | null;
  serviceIdByInventoryId: Record<string, string>;
}

// The share of calls that failed, in its sentence's own digits and signs.
function getErrorRate(errorCount: number, callCount: number): ComposedValue {
  const percent: number = callCount > 0 ? (errorCount / callCount) * 100 : 0;
  return figureInSentence(percent, {
    decimals: callCount <= 0 || percent >= 10 ? 0 : 1,
    isPercent: true,
  });
}

const ServiceViewDependencies: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const translator: Translator = useTranslator();
  const modelId: ObjectID = Navigation.getLastParamAsObjectID(1);

  const [state, setState] = useState<DependenciesState | null>(null);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [error, setError] = useState<string>("");

  useEffect(() => {
    let ignore: boolean = false;

    const load: () => Promise<void> = async (): Promise<void> => {
      setIsLoading(true);
      setError("");

      try {
        const service: Service | null = await ModelAPI.getItem<Service>({
          modelType: Service,
          id: modelId,
          select: {
            _id: true,
            name: true,
            telemetryServiceName: true,
            serviceNamespace: true,
          },
        });

        if (!service) {
          if (!ignore) {
            setError("Service not found.");
            setIsLoading(false);
          }
          return;
        }

        const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

        // Look up the service's InventoryItem first; fall back to deterministic entity key.
        const invRes: ListResult<InventoryItem> =
          await ModelAPI.getList<InventoryItem>({
            modelType: InventoryItem,
            query: {
              resourceType: "Service",
              resourceId: modelId.toString(),
            },
            select: {
              _id: true,
              entityKey: true,
            },
            sort: {},
            skip: 0,
            limit: 1,
          }).catch((): ListResult<InventoryItem> => {
            return { data: [], count: 0, skip: 0, limit: 0 };
          });

        const matchName: string = (
          service.telemetryServiceName ||
          service.name ||
          ""
        ).trim();

        const entityKey: string =
          invRes.data[0]?.entityKey ||
          (projectId && matchName
            ? keyForService(
                projectId.toString(),
                matchName,
                service.serviceNamespace,
              )
            : "");

        let detail: EntityDetailData | null = null;
        const serviceIdByInventoryId: Record<string, string> = {};

        if (entityKey) {
          detail = await fetchEntityAllTime({
            entityKey,
            entityType: EntityType.Service,
          }).catch((): null => {
            return null;
          });

          // Resolve canonical Service IDs for connected Service neighbors so clicks open /service/:id.
          const neighborServiceInvIds: Array<ObjectID> = Array.from(
            new Set(
              [
                ...(detail?.sections.calledBy?.rows || []),
                ...(detail?.sections.calls?.rows || []),
              ]
                .filter((row: EntityConnection): boolean => {
                  return (
                    row.otherType === EntityType.Service && Boolean(row.otherId)
                  );
                })
                .map((row: EntityConnection): string => {
                  return row.otherId!;
                }),
            ),
          ).map((id: string): ObjectID => {
            return new ObjectID(id);
          });

          if (neighborServiceInvIds.length > 0) {
            const neighborItems: ListResult<InventoryItem> =
              await ModelAPI.getList<InventoryItem>({
                modelType: InventoryItem,
                query: {
                  _id: new Includes(neighborServiceInvIds),
                },
                select: {
                  _id: true,
                  resourceType: true,
                  resourceId: true,
                },
                sort: {},
                skip: 0,
                limit: neighborServiceInvIds.length,
              }).catch((): ListResult<InventoryItem> => {
                return { data: [], count: 0, skip: 0, limit: 0 };
              });

            for (const item of neighborItems.data || []) {
              const resourceIdStr: string = item.resourceId?.toString() || "";
              if (
                item._id &&
                item.resourceType === "Service" &&
                resourceIdStr &&
                ObjectID.isValidUUID(resourceIdStr)
              ) {
                serviceIdByInventoryId[item._id.toString()] = resourceIdStr;
              }
            }
          }
        }

        if (!ignore) {
          setState({
            service,
            entityKey,
            detail,
            serviceIdByInventoryId,
          });
          setIsLoading(false);
        }
      } catch (err) {
        if (!ignore) {
          setError(API.getFriendlyMessage(err));
          setIsLoading(false);
        }
      }
    };

    load().catch((err: Error) => {
      if (!ignore) {
        setError(API.getFriendlyMessage(err));
        setIsLoading(false);
      }
    });

    return () => {
      ignore = true;
    };
  }, [modelId.toString()]);

  if (isLoading) {
    return <PageSkeleton shape="table" />;
  }

  if (error || !state) {
    return <ErrorMessage message={error || "Service not found."} />;
  }

  const topologyRoute: Route = RouteUtil.populateRouteParams(
    RouteMap[PageMap.TOPOLOGY] as Route,
  );
  const fullMapRoute: Route = state.entityKey
    ? buildInventoryTopologyRoute({
        entityKey: state.entityKey,
        entityType: EntityType.Service,
        topologyRoute,
      })
    : topologyRoute;

  const upstreamRows: Array<EntityConnection> =
    state.detail?.sections.calledBy?.rows || [];
  const downstreamRows: Array<EntityConnection> =
    state.detail?.sections.calls?.rows || [];
  const upstreamTotal: number =
    state.detail?.sections.calledBy?.total || upstreamRows.length;
  const downstreamTotal: number =
    state.detail?.sections.calls?.total || downstreamRows.length;

  const resolveNeighborRoute: (row: EntityConnection) => Route | null = (
    row: EntityConnection,
  ): Route | null => {
    if (row.otherId && state.serviceIdByInventoryId[row.otherId]) {
      return RouteUtil.populateRouteParams(
        RouteMap[PageMap.SERVICE_VIEW] as Route,
        { modelId: new ObjectID(state.serviceIdByInventoryId[row.otherId]!) },
      );
    }

    if (row.otherId) {
      return RouteUtil.populateRouteParams(
        RouteMap[PageMap.INVENTORY_VIEW] as Route,
        { modelId: new ObjectID(row.otherId) },
      );
    }

    return null;
  };

  const renderDependencyNode: (row: EntityConnection) => ReactElement = (
    row: EntityConnection,
  ): ReactElement => {
    const label: string = row.otherName || row.otherKey.substring(0, 16);
    const route: Route | null = resolveNeighborRoute(row);
    const hasMetrics: boolean = Boolean(row.callCount && row.callCount > 0);
    const hasErrors: boolean = Boolean(row.errorCount && row.errorCount > 0);

    return (
      <li
        key={`${row.otherKey}-${row.relationshipType}-${row.direction}`}
        className="rounded-lg border border-gray-200 bg-white px-3 py-2.5 shadow-xs"
      >
        <div className="flex flex-wrap items-center justify-between gap-2">
          {route ? (
            <AppLink
              to={route}
              className="truncate text-sm font-medium text-indigo-600 hover:text-indigo-800"
            >
              {label}
            </AppLink>
          ) : (
            <span className="truncate font-mono text-sm text-gray-700">
              {label}
            </span>
          )}
          {row.otherType && <InventoryTypeBadge entityType={row.otherType} />}
        </div>
        {hasMetrics && (
          <div className="mt-1.5 flex flex-wrap items-center gap-2 text-xs text-gray-500">
            <span>
              {translator.translateTemplate("{{count}} calls", {
                count: figureInSentence(row.callCount || 0, { decimals: 0 }),
              })}
            </span>
            {hasErrors && (
              <Pill
                text={translator.translateTemplate("{{rate}} errors", {
                  rate: getErrorRate(row.errorCount || 0, row.callCount || 0),
                })}
                isUserContent={true}
                tone={PillTone.Danger}
              />
            )}
            {typeof row.avgDurationMs === "number" && row.avgDurationMs > 0 && (
              <span>
                {translator.translateTemplate("avg {{ms}} ms", {
                  ms: figureInSentence(Math.round(row.avgDurationMs), {
                    decimals: 0,
                  }),
                })}
              </span>
            )}
          </div>
        )}
      </li>
    );
  };

  return (
    <Fragment>
      <Card
        title="Service Dependencies"
        description="Upstream callers and downstream services, databases and queues discovered from this service's telemetry."
        rightElement={
          <Button
            title="Open in Service Map"
            buttonStyle={ButtonStyleType.OUTLINE}
            icon={IconProp.Map}
            onClick={() => {
              Navigation.navigate(fullMapRoute);
            }}
          />
        }
      >
        {upstreamRows.length === 0 && downstreamRows.length === 0 ? (
          <div
            className="rounded-lg border border-dashed border-gray-200 bg-gray-50/50 px-6 py-8 text-center"
            data-testid="service-dependencies-empty"
          >
            <Icon
              icon={IconProp.Share}
              className="mx-auto h-7 w-7 text-gray-400"
            />
            <p className="mt-2 text-sm font-medium text-gray-900">
              {translator.translateText("No dependencies discovered yet.")}
            </p>
            <p className="mt-1 text-xs text-gray-500">
              {translator.translateText(
                "Upstream callers and downstream services, databases and queues appear here automatically once distributed traces arrive.",
              )}
            </p>
          </div>
        ) : (
          <div
            className="grid grid-cols-1 items-start gap-4 lg:grid-cols-3"
            data-testid="service-dependencies-map"
          >
            {/* Upstream */}
            <div className="rounded-lg border border-gray-200 bg-gray-50/60 p-3.5">
              <div className="mb-3 flex items-center justify-between gap-2">
                <h3 className="text-xs font-semibold uppercase tracking-wide text-gray-500">
                  {translator.translateText("Upstream (Called by)")}
                </h3>
                <Pill
                  text={String(upstreamTotal)}
                  isUserContent={true}
                  tone={PillTone.Neutral}
                />
              </div>
              {upstreamRows.length > 0 ? (
                <ul className="space-y-2">
                  {upstreamRows.map(renderDependencyNode)}
                </ul>
              ) : (
                <p className="text-xs text-gray-500">
                  {translator.translateText("No upstream callers yet.")}
                </p>
              )}
            </div>

            {/* Current Service */}
            <div className="flex flex-col items-center justify-center rounded-lg border-2 border-indigo-200 bg-indigo-50/40 p-5 text-center">
              <div className="flex h-10 w-10 items-center justify-center rounded-lg bg-indigo-100 text-indigo-700">
                <Icon icon={IconProp.SquareStack} className="h-5 w-5" />
              </div>
              <p className="mt-2.5 text-sm font-semibold text-gray-900">
                {state.service.name || translator.translateText("Service")}
              </p>
              {state.service.telemetryServiceName &&
                state.service.telemetryServiceName !== state.service.name && (
                  <p className="mt-0.5 font-mono text-xs text-gray-500">
                    {state.service.telemetryServiceName}
                  </p>
                )}
              <div className="mt-3 flex flex-wrap justify-center gap-2">
                <Pill
                  text={translator.translateTemplate("{{count}} upstream", {
                    count: String(upstreamTotal),
                  })}
                  isUserContent={true}
                  tone={PillTone.Neutral}
                />
                <Pill
                  text={translator.translateTemplate("{{count}} downstream", {
                    count: String(downstreamTotal),
                  })}
                  isUserContent={true}
                  tone={PillTone.Neutral}
                />
              </div>
            </div>

            {/* Downstream */}
            <div className="rounded-lg border border-gray-200 bg-gray-50/60 p-3.5">
              <div className="mb-3 flex items-center justify-between gap-2">
                <h3 className="text-xs font-semibold uppercase tracking-wide text-gray-500">
                  {translator.translateText("Downstream (Calls)")}
                </h3>
                <Pill
                  text={String(downstreamTotal)}
                  isUserContent={true}
                  tone={PillTone.Neutral}
                />
              </div>
              {downstreamRows.length > 0 ? (
                <ul className="space-y-2">
                  {downstreamRows.map(renderDependencyNode)}
                </ul>
              ) : (
                <p className="text-xs text-gray-500">
                  {translator.translateText("No downstream dependencies yet.")}
                </p>
              )}
            </div>
          </div>
        )}
      </Card>

      {state.entityKey && (
        <div className="mt-6">
          <InventoryRelationships
            entityKey={state.entityKey}
            entityType={EntityType.Service}
            fullMapRoute={fullMapRoute}
          />
        </div>
      )}
    </Fragment>
  );
};

export default ServiceViewDependencies;
