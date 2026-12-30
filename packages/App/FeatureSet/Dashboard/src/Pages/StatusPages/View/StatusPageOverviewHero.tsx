import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import { CustomDomainState } from "../../../Components/CustomDomain/CustomDomainCopy";
import {
  getCustomDomainInstallation,
  STATUS_PAGE_CUSTOM_DOMAINS,
} from "../../../Components/CustomDomain/CustomDomainKinds";
import {
  getPublicAddresses,
  PublicAddress,
  PublicAddressKind,
} from "../../../Components/CustomDomain/PublicAddressCopy";
import AutoRefreshControl from "../../../Components/TelemetryResource/AutoRefreshControl";
import ResourceHeroDescription from "../../../Components/TelemetryResource/ResourceHeroDescription";
import {
  RESOURCE_HERO_CONTROLS_CLASS_NAME,
  RESOURCE_HERO_CONTROLS_TEST_ID,
  RESOURCE_HERO_IDENTITY_CLASS_NAME,
  RESOURCE_HERO_IDENTITY_TEST_ID,
  RESOURCE_HERO_TOP_ROW_CLASS_NAME,
  RESOURCE_HERO_TOP_ROW_TEST_ID,
} from "../../../Components/TelemetryResource/ResourceHeroLayout";
import useStatusPageAccess, {
  StatusPageAccessRead,
} from "../../../Components/StatusPage/useStatusPageAccess";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import MonitorStatus from "Common/Models/DatabaseModels/MonitorStatus";
import StatusPage from "Common/Models/DatabaseModels/StatusPage";
import StatusPageDomain from "Common/Models/DatabaseModels/StatusPageDomain";
import StatusPageResource from "Common/Models/DatabaseModels/StatusPageResource";
import StatusPageSubscriber from "Common/Models/DatabaseModels/StatusPageSubscriber";
import Route from "Common/Types/API/Route";
import Includes from "Common/Types/BaseDatabase/Includes";
import ListResult from "Common/Types/BaseDatabase/ListResult";
import Query from "Common/Types/BaseDatabase/Query";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import {
  AutoRefreshInterval,
  getAutoRefreshIntervalInMs,
} from "Common/Types/Dashboard/DashboardViewConfig";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import { CustomDomainCertificate } from "Common/Types/CustomDomain/CustomDomainCertificates";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import { StatusPageAccess } from "Common/Types/StatusPage/StatusPageAccess";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import RecordActivityLine from "Common/UI/Components/Detail/RecordActivityLine";
import Icon from "Common/UI/Components/Icon/Icon";
import Pill from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import Skeleton from "Common/UI/Components/Skeleton/Skeleton";
import { STATUS_PAGE_URL } from "Common/UI/Config";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import PermissionGate, { ModelAction } from "Common/UI/Utils/PermissionGate";
import Navigation from "Common/UI/Utils/Navigation";
import ProjectUtil from "Common/UI/Utils/Project";
import { translationKey, Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import useVisibilityAwareInterval from "Common/UI/Hooks/useVisibilityAwareInterval";
import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { formatReaderNumber } from "Common/Types/DateLanguage";

export const STATUS_PAGE_OVERVIEW_HERO_TEST_ID: string =
  "status-page-overview-hero";
export const STATUS_PAGE_OVERVIEW_STATUS_PILL_TEST_ID: string =
  "status-page-overview-status-pill";
export const STATUS_PAGE_OVERVIEW_ACCESS_BADGE_TEST_ID: string =
  "status-page-overview-access-badge";
export const STATUS_PAGE_OVERVIEW_OPEN_BUTTON_TEST_ID: string =
  "status-page-overview-open-button";
export const STATUS_PAGE_OVERVIEW_RESOURCES_TILE_TEST_ID: string =
  "status-page-overview-resources-tile";
export const STATUS_PAGE_OVERVIEW_SUBSCRIBERS_TILE_TEST_ID: string =
  "status-page-overview-subscribers-tile";
export const STATUS_PAGE_OVERVIEW_DOMAIN_TILE_TEST_ID: string =
  "status-page-overview-domain-tile";

export interface StatusPageAggregateStatus {
  kind: "empty" | "operational" | "affected";
  label: string;
  colorHex?: string | undefined;
  affectedCount: number;
  totalMonitorCount: number;
}

export function computeStatusPageAggregateStatus(data: {
  resourceCount: number;
  monitors: ReadonlyArray<Monitor>;
}): StatusPageAggregateStatus {
  if (data.resourceCount === 0) {
    return {
      kind: "empty",
      label: translationKey("No resources yet"),
      affectedCount: 0,
      totalMonitorCount: 0,
    };
  }

  let worstStatus: MonitorStatus | null = null;
  let worstPriority: number = -Infinity;
  let affectedCount: number = 0;

  for (const monitor of data.monitors) {
    const status: MonitorStatus | undefined = monitor.currentMonitorStatus;
    if (!status) {
      continue;
    }

    if (!status.isOperationalState) {
      affectedCount += 1;
      const priority: number =
        typeof status.priority === "number" ? status.priority : 0;
      if (!worstStatus || priority >= worstPriority) {
        worstStatus = status;
        worstPriority = priority;
      }
    }
  }

  if (affectedCount > 0 && worstStatus) {
    return {
      kind: "affected",
      label: worstStatus.name || translationKey("Degraded"),
      colorHex: worstStatus.color?.toString(),
      affectedCount,
      totalMonitorCount: data.monitors.length,
    };
  }

  return {
    kind: "operational",
    label: translationKey("All Systems Operational"),
    affectedCount: 0,
    totalMonitorCount: data.monitors.length,
  };
}

export type StatusPageDomainTileTone = "neutral" | "warning" | "danger";

export interface StatusPageDomainTileDisplay {
  headline: string;
  isHeadlineTranslated: boolean;
  subtextKey: string;
  tone: StatusPageDomainTileTone;
  icon: IconProp;
}

/*
 * Summarises the status page's custom domains for the Overview hero tile:
 * surfaces expired or failing SSL certificates honestly instead of calling
 * them "Verified custom domain" or "DNS verification pending".
 */
export function getStatusPageDomainTileDisplay(data: {
  liveCustomDomain?: PublicAddress<StatusPageDomain> | undefined;
  pendingCustomDomain?: PublicAddress<StatusPageDomain> | undefined;
  hasCnameRecord: boolean;
}): StatusPageDomainTileDisplay {
  const { liveCustomDomain, pendingCustomDomain, hasCnameRecord } = data;

  if (liveCustomDomain) {
    if (liveCustomDomain.state === CustomDomainState.RenewalFailed) {
      return {
        headline: liveCustomDomain.host,
        isHeadlineTranslated: false,
        subtextKey: translationKey("SSL renewal failing"),
        tone: "warning",
        icon: IconProp.Alert,
      };
    }

    return {
      headline: liveCustomDomain.host,
      isHeadlineTranslated: false,
      subtextKey: translationKey("Verified custom domain"),
      tone: "neutral",
      icon: IconProp.Globe,
    };
  }

  if (pendingCustomDomain) {
    if (pendingCustomDomain.state === CustomDomainState.CertificateExpired) {
      return {
        headline: pendingCustomDomain.host,
        isHeadlineTranslated: false,
        subtextKey: translationKey("SSL certificate expired"),
        tone: "danger",
        icon: IconProp.CircleClose,
      };
    }

    if (pendingCustomDomain.state === CustomDomainState.CertificateFailed) {
      return {
        headline: pendingCustomDomain.host,
        isHeadlineTranslated: false,
        subtextKey: translationKey("SSL certificate failed"),
        tone: "danger",
        icon: IconProp.CircleClose,
      };
    }

    if (pendingCustomDomain.state === CustomDomainState.IssuingCertificate) {
      return {
        headline: pendingCustomDomain.host,
        isHeadlineTranslated: false,
        subtextKey: translationKey("Issuing SSL certificate"),
        tone: "neutral",
        icon: IconProp.Clock,
      };
    }

    return {
      headline: pendingCustomDomain.host,
      isHeadlineTranslated: false,
      subtextKey: translationKey("DNS verification pending"),
      tone: "warning",
      icon: IconProp.Globe,
    };
  }

  return {
    headline: translationKey("Default URL"),
    isHeadlineTranslated: true,
    subtextKey: hasCnameRecord
      ? translationKey("Attach a custom domain")
      : translationKey("OneUptime hosted address"),
    tone: "neutral",
    icon: IconProp.Globe,
  };
}

export interface ComponentProps {
  statusPageId: ObjectID;
  domainCertificates?: ReadonlyMap<string, CustomDomainCertificate> | undefined;
}

interface HeroSnapshot {
  statusPage: StatusPage | null;
  resourceCount: number;
  monitors: Array<Monitor>;
  subscriberCount: number;
  domains: Array<StatusPageDomain>;
}

const StatusPageOverviewHero: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const statusPageIdString: string = props.statusPageId.toString();
  const accessRead: StatusPageAccessRead = useStatusPageAccess(
    props.statusPageId,
  );

  const [snapshot, setSnapshot] = useState<HeroSnapshot | null>(null);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [isRefreshing, setIsRefreshing] = useState<boolean>(false);
  const [lastRefreshedAt, setLastRefreshedAt] = useState<Date | undefined>(
    undefined,
  );
  const [autoRefreshInterval, setAutoRefreshInterval] =
    useState<AutoRefreshInterval>(AutoRefreshInterval.OFF);
  const readVersionRef: React.MutableRefObject<number> = useRef<number>(0);

  const loadSnapshot: (options: { isManualRefresh: boolean }) => Promise<void> =
    useCallback(
      async (options: { isManualRefresh: boolean }): Promise<void> => {
        readVersionRef.current += 1;
        const version: number = readVersionRef.current;

        if (options.isManualRefresh) {
          setIsRefreshing(true);
        } else {
          setIsLoading(true);
        }

        const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

        try {
          const canReadSubscribers: boolean =
            !PermissionGate.hasPermissionSnapshot() ||
            PermissionGate.check(new StatusPageSubscriber(), ModelAction.Read)
              .isAllowed;
          const canReadDomains: boolean =
            !PermissionGate.hasPermissionSnapshot() ||
            PermissionGate.check(new StatusPageDomain(), ModelAction.Read)
              .isAllowed;

          const [statusPage, resourcesResult, subscriberCount, domainsResult]: [
            StatusPage | null,
            ListResult<StatusPageResource>,
            number,
            ListResult<StatusPageDomain>,
          ] = await Promise.all([
            ModelAPI.getItem<StatusPage>({
              modelType: StatusPage,
              id: props.statusPageId,
              select: {
                _id: true,
                name: true,
                description: true,
              },
            }).catch(() => {
              return null;
            }),
            ModelAPI.getList<StatusPageResource>({
              modelType: StatusPageResource,
              query: {
                statusPageId: props.statusPageId,
                ...(projectId ? { projectId } : {}),
              } as Query<StatusPageResource>,
              select: {
                _id: true,
                monitorId: true,
              },
              sort: {},
              limit: LIMIT_PER_PROJECT,
              skip: 0,
            }).catch((): ListResult<StatusPageResource> => {
              return { data: [], count: 0, skip: 0, limit: 0 };
            }),
            canReadSubscribers
              ? ModelAPI.count<StatusPageSubscriber>({
                  modelType: StatusPageSubscriber,
                  query: {
                    statusPageId: props.statusPageId,
                    ...(projectId ? { projectId } : {}),
                    isUnsubscribed: false,
                  } as Query<StatusPageSubscriber>,
                }).catch(() => {
                  return 0;
                })
              : Promise.resolve(0),
            canReadDomains
              ? ModelAPI.getList<StatusPageDomain>({
                  modelType: StatusPageDomain,
                  query: {
                    statusPageId: props.statusPageId,
                    ...(projectId ? { projectId } : {}),
                  } as Query<StatusPageDomain>,
                  select: {
                    _id: true,
                    fullDomain: true,
                    isCnameVerified: true,
                    isSslOrdered: true,
                    isSslProvisioned: true,
                    isCustomCertificate: true,
                  },
                  sort: {
                    fullDomain: SortOrder.Ascending,
                  },
                  limit: LIMIT_PER_PROJECT,
                  skip: 0,
                }).catch((): ListResult<StatusPageDomain> => {
                  return { data: [], count: 0, skip: 0, limit: 0 };
                })
              : Promise.resolve({ data: [], count: 0, skip: 0, limit: 0 }),
          ]);

          const uniqueMonitorIds: Array<ObjectID> = [];
          const seenMonitorIds: Set<string> = new Set<string>();

          for (const resource of resourcesResult.data) {
            const monitorId: ObjectID | undefined = resource.monitorId;
            if (monitorId && !seenMonitorIds.has(monitorId.toString())) {
              seenMonitorIds.add(monitorId.toString());
              uniqueMonitorIds.push(monitorId);
            }
          }

          let monitors: Array<Monitor> = [];

          if (uniqueMonitorIds.length > 0) {
            const monitorsResult: ListResult<Monitor> =
              await ModelAPI.getList<Monitor>({
                modelType: Monitor,
                query: {
                  _id: new Includes(uniqueMonitorIds),
                } as Query<Monitor>,
                select: {
                  _id: true,
                  currentMonitorStatus: {
                    name: true,
                    color: true,
                    isOperationalState: true,
                    priority: true,
                  },
                },
                sort: {},
                limit: LIMIT_PER_PROJECT,
                skip: 0,
              }).catch((): ListResult<Monitor> => {
                return { data: [], count: 0, skip: 0, limit: 0 };
              });

            monitors = monitorsResult.data;
          }

          if (version !== readVersionRef.current) {
            return;
          }

          setSnapshot({
            statusPage,
            resourceCount: resourcesResult.count || resourcesResult.data.length,
            monitors,
            subscriberCount,
            domains: domainsResult.data,
          });
          setLastRefreshedAt(new Date());
        } finally {
          if (version === readVersionRef.current) {
            setIsLoading(false);
            setIsRefreshing(false);
          }
        }
      },
      [statusPageIdString],
    );

  useEffect(() => {
    void loadSnapshot({ isManualRefresh: false });
  }, [loadSnapshot]);

  /*
   * The interval someone picked (off until they do): five reads a round, a
   * list of monitors among them, so only while the tab is shown (#12441) -
   * none while it is hidden, one on coming back, and none while the last
   * round is still running.
   */
  useVisibilityAwareInterval((): Promise<void> => {
    return loadSnapshot({ isManualRefresh: true });
  }, getAutoRefreshIntervalInMs(autoRefreshInterval));

  const oneUptimeUrl: string = `${STATUS_PAGE_URL.toString()}/${statusPageIdString}`;

  const publicAddresses: Array<PublicAddress<StatusPageDomain>> =
    useMemo(() => {
      return getPublicAddresses<StatusPageDomain>({
        domains: snapshot?.domains || [],
        getCertificate: props.domainCertificates
          ? (domain: StatusPageDomain): CustomDomainCertificate | undefined => {
              return domain.id
                ? props.domainCertificates?.get(domain.id.toString())
                : undefined;
            }
          : undefined,
        oneUptimeUrl,
        installation: getCustomDomainInstallation(),
      });
    }, [snapshot?.domains, props.domainCertificates, oneUptimeUrl]);

  const liveCustomDomain: PublicAddress<StatusPageDomain> | undefined =
    useMemo(() => {
      return publicAddresses.find(
        (address: PublicAddress<StatusPageDomain>): boolean => {
          return (
            address.kind === PublicAddressKind.CustomDomain && address.isLive
          );
        },
      );
    }, [publicAddresses]);

  const pendingCustomDomain: PublicAddress<StatusPageDomain> | undefined =
    useMemo(() => {
      return publicAddresses.find(
        (address: PublicAddress<StatusPageDomain>): boolean => {
          return (
            address.kind === PublicAddressKind.CustomDomain && !address.isLive
          );
        },
      );
    }, [publicAddresses]);

  const openStatusPageUrl: string = liveCustomDomain?.url || oneUptimeUrl;

  const aggregateStatus: StatusPageAggregateStatus = useMemo(() => {
    return computeStatusPageAggregateStatus({
      resourceCount: snapshot?.resourceCount || 0,
      monitors: snapshot?.monitors || [],
    });
  }, [snapshot?.resourceCount, snapshot?.monitors]);

  const accessBadge: { label: string; tone: PillTone } | null = useMemo(() => {
    if (accessRead.access === StatusPageAccess.Anyone) {
      return {
        label: translationKey("Public"),
        tone: PillTone.Success,
      };
    }

    if (accessRead.access === StatusPageAccess.SignIn) {
      return {
        label: translationKey("Private"),
        tone: PillTone.Info,
      };
    }

    if (accessRead.access === StatusPageAccess.Password) {
      return {
        label: translationKey("Password Protected"),
        tone: PillTone.Warning,
      };
    }

    return null;
  }, [accessRead.access]);

  const displayName: string =
    snapshot?.statusPage?.name || translator.translateText("Status Page") || "";

  const statusPillDisplay: {
    badgeClass: string;
    dotClass: string;
    dotStyle?: React.CSSProperties | undefined;
    text: string;
  } = useMemo(() => {
    if (aggregateStatus.kind === "operational") {
      return {
        badgeClass: "bg-emerald-50 text-emerald-700 ring-emerald-600/20",
        dotClass: "bg-emerald-500",
        text: translator.translateText(aggregateStatus.label) || "",
      };
    }

    if (aggregateStatus.kind === "affected") {
      return {
        badgeClass: "bg-amber-50 text-amber-800 ring-amber-600/20",
        dotClass: aggregateStatus.colorHex ? "" : "bg-amber-500",
        dotStyle: aggregateStatus.colorHex
          ? { backgroundColor: aggregateStatus.colorHex }
          : undefined,
        text: aggregateStatus.label,
      };
    }

    return {
      badgeClass: "bg-gray-50 text-gray-600 ring-gray-500/20",
      dotClass: "bg-gray-400",
      text: translator.translateText(aggregateStatus.label) || "",
    };
  }, [aggregateStatus, translator]);

  const resourcesRoute: Route = RouteUtil.populateRouteParams(
    RouteMap[PageMap.STATUS_PAGE_VIEW_RESOURCES] as Route,
    { modelId: props.statusPageId },
  );
  const subscribersRoute: Route = RouteUtil.populateRouteParams(
    RouteMap[PageMap.STATUS_PAGE_VIEW_SUBSCRIBERS] as Route,
    { modelId: props.statusPageId },
  );
  const domainsRoute: Route = RouteUtil.populateRouteParams(
    RouteMap[PageMap.STATUS_PAGE_VIEW_DOMAINS] as Route,
    { modelId: props.statusPageId },
  );

  const handleOpenStatusPage: () => void = (): void => {
    window.open(openStatusPageUrl, "_blank", "noopener,noreferrer");
  };

  const resourceSubtext: string =
    snapshot === null
      ? ""
      : aggregateStatus.kind === "empty"
        ? translator.translateText("Add monitors to publish status") || ""
        : aggregateStatus.kind === "affected"
          ? translator.translatePlural(
              {
                one: "{{count}} monitor affected",
                other: "{{count}} monitors affected",
              },
              aggregateStatus.affectedCount,
            )
          : translator.translateText("All monitored resources healthy") || "";

  const domainTile: StatusPageDomainTileDisplay = useMemo(() => {
    return getStatusPageDomainTileDisplay({
      liveCustomDomain,
      pendingCustomDomain,
      hasCnameRecord: Boolean(STATUS_PAGE_CUSTOM_DOMAINS.getCnameRecord()),
    });
  }, [liveCustomDomain, pendingCustomDomain]);

  const customDomainHeadline: string = domainTile.isHeadlineTranslated
    ? translator.translateText(domainTile.headline) || ""
    : domainTile.headline;

  const customDomainSubtext: string =
    translator.translateText(domainTile.subtextKey) || "";

  const domainTileButtonClass: string =
    domainTile.tone === "danger"
      ? "flex items-start gap-3 rounded-lg border border-red-200 bg-red-50/50 px-3.5 py-3 text-start transition-colors hover:bg-red-50 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
      : domainTile.tone === "warning"
        ? "flex items-start gap-3 rounded-lg border border-amber-200 bg-amber-50/50 px-3.5 py-3 text-start transition-colors hover:bg-amber-50 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
        : "flex items-start gap-3 rounded-lg border border-gray-200 bg-gray-50/50 px-3.5 py-3 text-start transition-colors hover:border-gray-300 hover:bg-gray-50 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500";

  const domainTileIconBoxClass: string =
    domainTile.tone === "danger"
      ? "mt-0.5 flex h-8 w-8 flex-none items-center justify-center rounded-md bg-white text-red-600 ring-1 ring-inset ring-red-200"
      : domainTile.tone === "warning"
        ? "mt-0.5 flex h-8 w-8 flex-none items-center justify-center rounded-md bg-white text-amber-600 ring-1 ring-inset ring-amber-200"
        : "mt-0.5 flex h-8 w-8 flex-none items-center justify-center rounded-md bg-white text-gray-600 ring-1 ring-inset ring-gray-200";

  const domainTileSubtextClass: string =
    domainTile.tone === "danger"
      ? "mt-0.5 truncate text-xs font-medium text-red-700"
      : domainTile.tone === "warning"
        ? "mt-0.5 truncate text-xs font-medium text-amber-700"
        : "mt-0.5 truncate text-xs text-gray-500";

  return (
    <div
      data-testid={STATUS_PAGE_OVERVIEW_HERO_TEST_ID}
      className="relative mb-6 rounded-xl border border-gray-200 bg-white shadow-sm"
    >
      <div className="pointer-events-none absolute inset-0 overflow-hidden rounded-xl">
        <div
          className="absolute inset-x-0 top-0 h-24 bg-gradient-to-br from-emerald-50/70 via-white to-white"
          aria-hidden="true"
        />
      </div>

      <div className="relative px-6 py-5">
        <div
          data-testid={RESOURCE_HERO_TOP_ROW_TEST_ID}
          className={RESOURCE_HERO_TOP_ROW_CLASS_NAME}
        >
          <div
            data-testid={RESOURCE_HERO_IDENTITY_TEST_ID}
            className={RESOURCE_HERO_IDENTITY_CLASS_NAME}
          >
            <div className="flex h-12 w-12 flex-shrink-0 items-center justify-center rounded-lg bg-white shadow-sm ring-1 ring-inset ring-emerald-200">
              <Icon
                icon={IconProp.CheckCircle}
                className="h-6 w-6 text-emerald-600"
              />
            </div>

            <div className="min-w-0">
              <div className="flex flex-wrap items-center gap-2">
                {isLoading && !snapshot ? (
                  <Skeleton className="h-7 w-48" />
                ) : (
                  <h1 className="truncate text-xl font-semibold text-gray-900">
                    {displayName}
                  </h1>
                )}

                {snapshot ? (
                  <span
                    data-testid={STATUS_PAGE_OVERVIEW_STATUS_PILL_TEST_ID}
                    data-status-kind={aggregateStatus.kind}
                    className={`inline-flex items-center gap-1.5 whitespace-nowrap rounded-full px-2.5 py-0.5 text-xs font-medium ring-1 ring-inset ${statusPillDisplay.badgeClass}`}
                  >
                    <span
                      className={`h-1.5 w-1.5 flex-none rounded-full ${statusPillDisplay.dotClass}`}
                      style={statusPillDisplay.dotStyle}
                      aria-hidden="true"
                    />
                    {statusPillDisplay.text}
                  </span>
                ) : (
                  <></>
                )}

                {accessBadge ? (
                  <Pill
                    dataTestId={STATUS_PAGE_OVERVIEW_ACCESS_BADGE_TEST_ID}
                    text={accessBadge.label}
                    tone={accessBadge.tone}
                  />
                ) : (
                  <></>
                )}
              </div>

              <ResourceHeroDescription
                text={snapshot?.statusPage?.description}
              />

              <RecordActivityLine
                modelType={StatusPage}
                recordId={props.statusPageId}
                className="mt-2"
              />
            </div>
          </div>

          <div
            data-testid={RESOURCE_HERO_CONTROLS_TEST_ID}
            className={RESOURCE_HERO_CONTROLS_CLASS_NAME}
          >
            <div className="flex flex-wrap items-center gap-2">
              <Button
                dataTestId={STATUS_PAGE_OVERVIEW_OPEN_BUTTON_TEST_ID}
                title={translationKey("Open Status Page")}
                icon={IconProp.ExternalLink}
                buttonStyle={ButtonStyleType.PRIMARY}
                buttonSize={ButtonSize.Small}
                onClick={handleOpenStatusPage}
              />

              <AutoRefreshControl
                autoRefreshInterval={autoRefreshInterval}
                onAutoRefreshIntervalChange={setAutoRefreshInterval}
                onManualRefresh={() => {
                  void loadSnapshot({ isManualRefresh: true });
                }}
                isRefreshing={isRefreshing}
                lastRefreshedAt={lastRefreshedAt ?? null}
              />
            </div>
          </div>
        </div>

        <div className="mt-5 grid grid-cols-1 gap-3 border-t border-gray-100 pt-4 sm:grid-cols-3">
          <button
            type="button"
            data-testid={STATUS_PAGE_OVERVIEW_RESOURCES_TILE_TEST_ID}
            onClick={() => {
              Navigation.navigate(resourcesRoute);
            }}
            className="flex items-start gap-3 rounded-lg border border-gray-200 bg-gray-50/50 px-3.5 py-3 text-start transition-colors hover:border-gray-300 hover:bg-gray-50 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
          >
            <div className="mt-0.5 flex h-8 w-8 flex-none items-center justify-center rounded-md bg-white text-gray-600 ring-1 ring-inset ring-gray-200">
              <Icon icon={IconProp.AltGlobe} className="h-4 w-4" />
            </div>
            <div className="min-w-0 flex-1">
              <div className="text-xs font-medium text-gray-500">
                {translator.translateText("Resources")}
              </div>
              <div className="mt-0.5 text-base font-semibold text-gray-900">
                {isLoading && !snapshot ? (
                  <Skeleton className="h-5 w-12" />
                ) : (
                  formatReaderNumber(snapshot?.resourceCount ?? 0)
                )}
              </div>
              {resourceSubtext ? (
                <div className="mt-0.5 truncate text-xs text-gray-500">
                  {resourceSubtext}
                </div>
              ) : (
                <></>
              )}
            </div>
          </button>

          <button
            type="button"
            data-testid={STATUS_PAGE_OVERVIEW_SUBSCRIBERS_TILE_TEST_ID}
            onClick={() => {
              Navigation.navigate(subscribersRoute);
            }}
            className="flex items-start gap-3 rounded-lg border border-gray-200 bg-gray-50/50 px-3.5 py-3 text-start transition-colors hover:border-gray-300 hover:bg-gray-50 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
          >
            <div className="mt-0.5 flex h-8 w-8 flex-none items-center justify-center rounded-md bg-white text-gray-600 ring-1 ring-inset ring-gray-200">
              <Icon icon={IconProp.UserGroup} className="h-4 w-4" />
            </div>
            <div className="min-w-0 flex-1">
              <div className="text-xs font-medium text-gray-500">
                {translator.translateText("Subscribers")}
              </div>
              <div className="mt-0.5 text-base font-semibold text-gray-900">
                {isLoading && !snapshot ? (
                  <Skeleton className="h-5 w-12" />
                ) : (
                  formatReaderNumber(snapshot?.subscriberCount ?? 0)
                )}
              </div>
              <div className="mt-0.5 truncate text-xs text-gray-500">
                {translator.translateText("Active across all channels")}
              </div>
            </div>
          </button>

          <button
            type="button"
            data-testid={STATUS_PAGE_OVERVIEW_DOMAIN_TILE_TEST_ID}
            data-domain-tone={domainTile.tone}
            onClick={() => {
              Navigation.navigate(domainsRoute);
            }}
            className={domainTileButtonClass}
          >
            <div className={domainTileIconBoxClass}>
              <Icon icon={domainTile.icon} className="h-4 w-4" />
            </div>
            <div className="min-w-0 flex-1">
              <div className="text-xs font-medium text-gray-500">
                {translator.translateText("Custom Domain")}
              </div>
              <div
                className="mt-0.5 truncate text-sm font-semibold text-gray-900"
                dir="ltr"
              >
                {isLoading && !snapshot ? (
                  <Skeleton className="h-5 w-28" />
                ) : (
                  customDomainHeadline
                )}
              </div>
              <div className={domainTileSubtextClass}>
                {customDomainSubtext}
              </div>
            </div>
          </button>
        </div>
      </div>
    </div>
  );
};

export default StatusPageOverviewHero;
