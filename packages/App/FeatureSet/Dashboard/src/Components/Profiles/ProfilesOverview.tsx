import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useMemo,
  useState,
} from "react";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import InBetween from "Common/Types/BaseDatabase/InBetween";
import OneUptimeDate from "Common/Types/Date";
import IconProp from "Common/Types/Icon/IconProp";
import MonitorType from "Common/Types/Monitor/MonitorType";
import ObjectID from "Common/Types/ObjectID";
import ServiceType from "Common/Types/Telemetry/ServiceType";
import RangeStartAndEndDateTime, {
  RangeStartAndEndDateTimeUtil,
} from "Common/Types/Time/RangeStartAndEndDateTime";
import DashboardBaseComponent from "Common/Types/Dashboard/DashboardComponents/DashboardBaseComponent";
import Incident from "Common/Models/DatabaseModels/Incident";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import Card from "Common/UI/Components/Card/Card";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import Icon from "Common/UI/Components/Icon/Icon";
import TableEmptyState, {
  TableEmptyStateAction,
  TableEmptyStateKind,
} from "Common/UI/Components/Table/TableEmptyState";
import Tooltip from "Common/UI/Components/Tooltip/Tooltip";
import Navigation from "Common/UI/Utils/Navigation";
import PermissionGate, { ModelAction } from "Common/UI/Utils/PermissionGate";
import {
  ResolvedTelemetryEntity,
  TelemetryEntityNameMap,
} from "Common/UI/Utils/Telemetry/TelemetryEntityNames";
import useTelemetryEntityNames from "Common/UI/Utils/Telemetry/UseTelemetryEntityNames";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import {
  ProfileFunctionChange,
  getNotableOwnCodeGrowth,
  getNotableSlowdown,
} from "Common/Utils/Profiles/ProfileComparison";
import { ProfileFrameOrigin } from "Common/Utils/Profiles/ProfileFrames";
import { ProfileTypeActivity } from "Common/Utils/Profiles/ProfileTypes";
import {
  toLogsExplorerQueryParams,
  toTracesExplorerQueryParams,
} from "Common/Utils/Telemetry/CrossSignalScope";
import AppLink from "../AppLink/AppLink";
import { getChangeEventMarkerLabel } from "../Metrics/Utils/UseEventTimeReferenceLines";
import AddTelemetryToDashboardModal, {
  buildProfileSummaryWidget,
  canAddTelemetryToDashboard,
} from "../Telemetry/AddTelemetryToDashboardModal";
import TelemetryExplorerActionBar from "../Telemetry/TelemetryExplorerActionBar";
import TelemetryFirstStepsEmptyState from "../Telemetry/TelemetryFirstStepsEmptyState";
import { useReportTelemetryDataShown } from "../Telemetry/TelemetryFirstRunHost";
import {
  SHOW_PAST_WEEK_ACTION,
  TelemetryFirstStepsSignal,
} from "../Telemetry/TelemetryFirstSteps";
import { buildTelemetryIncidentUrl } from "../Telemetry/TelemetryIncidentPrefill";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import {
  MAX_PROFILES_WINDOW_MINUTES,
  ProfilesCompareMode,
  ProfilesUrlState,
  getProfilesQueryParams,
  parseProfilesUrlState,
} from "../../Utils/ProfilesUrlState";
import {
  MIN_MINUTES_AFTER_A_CHANGE,
  PROFILE_KIND_LABELS,
  ProfileFunctionRow,
  ProfileFunctionView,
  ProfileHeadlineFacts,
  ProfileKindChoice,
  ProfileKindChoices,
  ProfilesWindow,
  ProfilesWindowPair,
  buildProfileMonitorRoute,
  getDefaultProfileSelection,
  getFunctionListSort,
  getProfileHeadlineFacts,
  getProfileKindChoices,
  getProfileOrigin,
  getProfileServiceHotSpot,
  getProfilesComparison,
  ProfileServiceHotSpot,
  getProfilesWindow,
  resolveProfileKind,
  suggestFunctionShareThreshold,
} from "../../Utils/ProfilesView";
import {
  ALL_PROFILES_LINK,
  COMPARED_WITH,
  COMPARED_WITH_NAMED_CHANGE,
  EMPTY_WINDOW_DESCRIPTION,
  EMPTY_WINDOW_TITLE,
  FUNCTIONS_COMPARE_TITLE,
  FUNCTIONS_TITLE,
  HEADLINE_CHANGE_TOO_RECENT,
  SORT_BY_SELF,
  SORT_BY_TOTAL,
  VIEW_ALL_FUNCTIONS,
  VIEW_YOUR_CODE,
} from "./ProfileCopy";
import ProfileFlameCard from "./ProfileFlameCard";
import ProfileFunctionPanel from "./ProfileFunctionPanel";
import ProfileFunctionTable from "./ProfileFunctionTable";
import ProfileHeadline, { ProfileHeadlineComparison } from "./ProfileHeadline";
import ProfileScopeBar, {
  ProfileDeployOption,
  ProfileScopeService,
  TIME_RANGE_TO_MINUTES,
} from "./ProfileScopeBar";
import ProfileServicesCard, { isKernelThread } from "./ProfileServicesCard";
import { formatAgo, formatWindow } from "./ProfileTimeText";
import {
  ProfileComparisonAnswer,
  ProfileFunctionListAnswer,
  ProfileRecentChange,
  ProfileSourceLink,
  ProfiledEntity,
  fetchFunctionComparison,
  fetchFunctionList,
  fetchProfileTypes,
  fetchProfiledEntities,
  fetchRecentChanges,
  fetchSourceLinks,
} from "./ProfilesApi";
import useProfileRequest, { ProfileRequestState } from "./UseProfileRequest";

/*
 * THE PROFILER'S OVERVIEW.
 *
 * One page that answers, top to bottom:
 *
 *   1. What am I looking at? (ProfileScopeBar) A service, a kind of
 *      profile the scope has data for, a window - and what to compare it
 *      with: the period before, a day or a week ago, or a deploy.
 *   2. Where does it go? (ProfileHeadline) In words, before any chart:
 *      "parseOrder takes 41% of the CPU time in checkout", or - comparing -
 *      what got slower, or that nothing did. A read that fails draws no
 *      headline: the functions card says so, with a retry.
 *   3. The flame graph (ProfileFlameCard), and the functions ranked with
 *      self and total explained where they are shown (ProfileFunctionTable).
 *   4. With every service in scope, which ones are profiled
 *      (ProfileServicesCard).
 *
 * Any function opens its panel (ProfileFunctionPanel): who calls it, what
 * it calls, a link to its source, a monitor on its share, and Fix with AI
 * where it applies.
 *
 * The view lives in the address (Utils/ProfilesUrlState), so it survives a
 * reload and can be opened from anywhere already pointed at the right
 * thing. On a service's (or host's) own Profiles tab the scope is locked
 * to it and the address leaves the service out. A locked page whose
 * resource sent no profile in 30 days shows the first steps alone: there
 * is no service, kind or window to pick yet.
 */

export interface ComponentProps {
  // A page about one resource: only its profiles, and no service picker.
  lockedEntityId?: string | undefined;
  // How the headline names it, when the page knows.
  lockedEntityName?: string | undefined;
  /*
   * Told, once the overview knows, whether the scope has any profile in
   * the last 30 days - so the page around it can leave out what would
   * only repeat "nothing yet" (a service's list of profiles).
   */
  onHasProfiles?: ((hasProfiles: boolean) => void) | undefined;
  /*
   * Draw nothing at all when the scope sent no profile in 30 days, for a
   * page that says so itself (a host's list also holds the profiles of
   * the services running on it).
   */
  isEmptyHidden?: boolean | undefined;
}

// How far back "is there any profile at all?" looks.
const EVER_DAYS: number = 30;

// How many functions are read for the list and the headline.
const FUNCTION_READ_LIMIT: number = 200;

// How many of the busiest services the services card says a hot spot for.
const SERVICE_HOT_SPOTS: number = 6;

// How many of the shown functions' files are looked up in repositories.
const SOURCE_LINK_FRAMES: number = 25;

const ENTITY_TYPES: ReadonlyArray<string> = Object.values(ServiceType);

const readUrlState: () => ProfilesUrlState = (): ProfilesUrlState => {
  return parseProfilesUrlState((name: string): string | null => {
    return Navigation.getQueryStringByName(name);
  });
};

const ProfilesOverview: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const isLocked: boolean = Boolean(props.lockedEntityId);

  const [urlState, setUrlState] = useState<ProfilesUrlState>(readUrlState);
  const [now, setNow] = useState<Date>(() => {
    return OneUptimeDate.getCurrentDate();
  });
  const [refreshCount, setRefreshCount] = useState<number>(0);
  const [functionView, setFunctionView] = useState<ProfileFunctionView>("self");
  const [highlight, setHighlight] = useState<string>("");
  const [searchQuery, setSearchQuery] = useState<string>("");
  const [showAddToDashboardModal, setShowAddToDashboardModal] =
    useState<boolean>(false);

  const canCreateMonitor: boolean = useMemo(() => {
    return PermissionGate.check(new Monitor(), ModelAction.Create).isAllowed;
  }, []);

  const canAddToDashboard: boolean = useMemo(() => {
    return canAddTelemetryToDashboard();
  }, []);

  const canDeclareIncident: boolean = useMemo(() => {
    return PermissionGate.check(new Incident(), ModelAction.Create).isAllowed;
  }, []);

  // The address follows the view; a locked page's service is its route's.
  useEffect(() => {
    Navigation.setQueryString(
      getProfilesQueryParams(
        isLocked ? { ...urlState, serviceId: undefined } : urlState,
      ),
    );
  }, [urlState, isLocked]);

  const updateState: (change: Partial<ProfilesUrlState>) => void = useCallback(
    (change: Partial<ProfilesUrlState>): void => {
      setUrlState((previous: ProfilesUrlState): ProfilesUrlState => {
        return { ...previous, ...change };
      });
    },
    [],
  );

  const serviceId: string | null =
    props.lockedEntityId || urlState.serviceId || null;
  const serviceIds: Array<string> | undefined = serviceId
    ? [serviceId]
    : undefined;
  const serviceObjectIds: Array<ObjectID> | undefined = useMemo(() => {
    return serviceId ? [new ObjectID(serviceId)] : undefined;
  }, [serviceId]);

  const shownWindow: ProfilesWindow = useMemo(() => {
    return getProfilesWindow(urlState, now);
  }, [
    urlState.startTime?.getTime(),
    urlState.endTime?.getTime(),
    urlState.rangeMinutes,
    now.getTime(),
  ]);

  const windowKey: string = `${shownWindow.startTime.toISOString()}|${shownWindow.endTime.toISOString()}|${refreshCount}`;
  const scopeKey: string = `${serviceId || "all"}|${windowKey}`;

  // 1. The kinds of profile the scope has data for.
  const types: ProfileRequestState<Array<ProfileTypeActivity>> =
    useProfileRequest<Array<ProfileTypeActivity>>(`types|${scopeKey}`, () => {
      return fetchProfileTypes({ window: shownWindow, serviceIds });
    });

  const choices: ProfileKindChoices = useMemo(() => {
    return getProfileKindChoices(types.data || []);
  }, [types.data]);

  const kind: ProfileKindChoice = useMemo(() => {
    return resolveProfileKind({
      selection: urlState.profileType || getDefaultProfileSelection(choices),
      choices,
    });
  }, [urlState.profileType, choices]);

  const hasData: boolean = Boolean(types.data && types.data.length > 0);
  // Under the Profiles page's explanation: data drawn means it gives way.
  useReportTelemetryDataShown(hasData);
  const kindKey: string = `${kind.selection}|${kind.queryTypes.join(",")}`;

  const comparison: ProfilesWindowPair | null = useMemo(() => {
    return getProfilesComparison(urlState, shownWindow, now);
  }, [
    urlState.compare,
    urlState.changeTime?.getTime(),
    shownWindow,
    now.getTime(),
  ]);

  // 2. With nothing in the window: anything in the last 30 days?
  const ever: ProfileRequestState<Array<ProfileTypeActivity>> =
    useProfileRequest<Array<ProfileTypeActivity>>(
      types.data && !hasData
        ? `ever|${serviceId || "all"}|${refreshCount}`
        : null,
      () => {
        return fetchProfileTypes({
          window: {
            startTime: new Date(
              now.getTime() - EVER_DAYS * 24 * 60 * 60 * 1000,
            ),
            endTime: now,
          },
          serviceIds,
        });
      },
    );

  // 3. The functions of one window.
  const functions: ProfileRequestState<ProfileFunctionListAnswer> =
    useProfileRequest<ProfileFunctionListAnswer>(
      hasData && !comparison
        ? `functions|${scopeKey}|${kindKey}|${functionView}`
        : null,
      () => {
        return fetchFunctionList({
          window: shownWindow,
          serviceIds,
          profileTypes: kind.queryTypes,
          sortBy: getFunctionListSort(functionView),
          limit: FUNCTION_READ_LIMIT,
        });
      },
    );

  // 4. Or two windows, side by side.
  const compared: ProfileRequestState<ProfileComparisonAnswer> =
    useProfileRequest<ProfileComparisonAnswer>(
      hasData && comparison
        ? `compare|${serviceId || "all"}|${kindKey}|${comparison.before.startTime.toISOString()}|${comparison.after.startTime.toISOString()}|${comparison.after.endTime.toISOString()}|${refreshCount}`
        : null,
      () => {
        return fetchFunctionComparison({
          before: comparison!.before,
          after: comparison!.after,
          serviceIds,
          profileTypes: kind.queryTypes,
          limit: FUNCTION_READ_LIMIT,
        });
      },
    );

  // 5. Where the shown functions of the application's own code live.
  const linkFrames: Array<{ fileName: string; lineNumber: number }> =
    useMemo(() => {
      const rows: Array<{
        functionName: string;
        fileName: string;
        lineNumber: number;
        frameType: string;
      }> = comparison
        ? compared.data?.changes || []
        : functions.data?.functions || [];
      const seen: Set<string> = new Set();
      const frames: Array<{ fileName: string; lineNumber: number }> = [];

      for (const row of rows) {
        if (
          !row.fileName ||
          getProfileOrigin(row) !== ProfileFrameOrigin.Own ||
          seen.has(row.fileName)
        ) {
          continue;
        }

        seen.add(row.fileName);
        frames.push({ fileName: row.fileName, lineNumber: row.lineNumber });

        if (frames.length >= SOURCE_LINK_FRAMES) {
          break;
        }
      }

      return frames;
    }, [comparison, compared.data, functions.data]);

  const linkKey: string = linkFrames
    .map((frame: { fileName: string; lineNumber: number }): string => {
      return `${frame.fileName}:${frame.lineNumber}`;
    })
    .join("\u0000");

  const links: ProfileRequestState<Array<ProfileSourceLink>> =
    useProfileRequest<Array<ProfileSourceLink>>(
      linkFrames.length > 0 ? `links|${linkKey}` : null,
      async (): Promise<Array<ProfileSourceLink>> => {
        try {
          return await fetchSourceLinks(linkFrames);
        } catch {
          // A link is a bonus: none is no error.
          return [];
        }
      },
    );

  // 6. What is profiled (every service in scope).
  const entities: ProfileRequestState<Array<ProfiledEntity>> =
    useProfileRequest<Array<ProfiledEntity>>(
      isLocked ? null : `entities|${windowKey}`,
      () => {
        return fetchProfiledEntities({ window: shownWindow });
      },
    );

  const entityIds: Array<string> = useMemo(() => {
    const ids: Array<string> = (entities.data || []).map(
      (entity: ProfiledEntity): string => {
        return entity.id;
      },
    );

    if (serviceId && !ids.includes(serviceId)) {
      ids.push(serviceId);
    }

    return ids;
  }, [entities.data, serviceId]);

  const typeHints: Record<string, ServiceType | undefined> = useMemo(() => {
    const hints: Record<string, ServiceType | undefined> = {};

    for (const entity of entities.data || []) {
      if (ENTITY_TYPES.includes(entity.entityType)) {
        hints[entity.id] = entity.entityType as ServiceType;
      }
    }

    return hints;
  }, [entities.data]);

  const names: TelemetryEntityNameMap = useTelemetryEntityNames(entityIds, {
    typeHints,
  });

  const scopeServices: Array<ProfileScopeService> = useMemo(() => {
    const list: Array<ProfileScopeService> = (entities.data || []).map(
      (entity: ProfiledEntity): ProfileScopeService => {
        const resolved: ResolvedTelemetryEntity | undefined = names[entity.id];

        return {
          id: entity.id,
          name: resolved?.name || entity.id,
          typeLabel:
            resolved && resolved.entityType !== ServiceType.OpenTelemetry
              ? resolved.typeLabel
              : undefined,
          sampleCount: entity.sampleCount,
        };
      },
    );

    // A service picked from a link, with nothing in this window, is named too.
    if (
      serviceId &&
      !list.some((service: ProfileScopeService): boolean => {
        return service.id === serviceId;
      })
    ) {
      list.push({
        id: serviceId,
        name: names[serviceId]?.name || serviceId,
        sampleCount: 0,
      });
    }

    return list.sort(
      (a: ProfileScopeService, b: ProfileScopeService): number => {
        return b.sampleCount - a.sampleCount || a.name.localeCompare(b.name);
      },
    );
  }, [entities.data, names, serviceId]);

  /*
   * 6b. With several services and none picked, the services come first,
   * each with where its own time goes: one read of its busiest functions
   * per service, for the busiest few. A read that fails leaves that line
   * out - the service is still there to pick.
   */
  /*
   * Read once the services are named: a kernel thread is known by its name,
   * and reading before would read it, then everything again.
   */
  const hotSpotServiceIds: Array<string> = useMemo(() => {
    return scopeServices
      .filter((service: ProfileScopeService): boolean => {
        return (
          service.sampleCount > 0 &&
          Boolean(names[service.id]) &&
          !isKernelThread(service)
        );
      })
      .slice(0, SERVICE_HOT_SPOTS)
      .map((service: ProfileScopeService): string => {
        return service.id;
      });
  }, [scopeServices, names]);

  const isServicesFirst: boolean =
    !isLocked &&
    !serviceId &&
    scopeServices.filter((service: ProfileScopeService): boolean => {
      return service.sampleCount > 0 && !isKernelThread(service);
    }).length >= 2;

  const hotSpots: ProfileRequestState<
    Record<string, ProfileServiceHotSpot | null>
  > = useProfileRequest<Record<string, ProfileServiceHotSpot | null>>(
    isServicesFirst && hasData
      ? `hot|${hotSpotServiceIds.join(",")}|${windowKey}|${kindKey}`
      : null,
    async (): Promise<Record<string, ProfileServiceHotSpot | null>> => {
      const entries: Array<[string, ProfileServiceHotSpot | null]> =
        await Promise.all(
          hotSpotServiceIds.map(
            async (
              id: string,
            ): Promise<[string, ProfileServiceHotSpot | null]> => {
              try {
                const answer: ProfileFunctionListAnswer =
                  await fetchFunctionList({
                    window: shownWindow,
                    serviceIds: [id],
                    profileTypes: kind.queryTypes,
                    sortBy: "selfValue",
                    limit: 1,
                  });

                return [
                  id,
                  getProfileServiceHotSpot(
                    answer.functions,
                    answer.windowTotal,
                  ),
                ];
              } catch {
                return [id, null];
              }
            },
          ),
        );

      return Object.fromEntries(entries);
    },
  );

  const servicesCard: ReactElement = (
    <ProfileServicesCard
      isLoading={entities.isLoading}
      error={entities.error}
      onRetry={entities.reload}
      services={scopeServices}
      hotSpots={hotSpots.data || undefined}
      onSelect={(id: string) => {
        updateState({
          serviceId: id,
          functionName: undefined,
          fileName: undefined,
        });
      }}
    />
  );

  // 7. One service's recent deploys and changes, to compare across.
  const changes: ProfileRequestState<Array<ProfileRecentChange>> =
    useProfileRequest<Array<ProfileRecentChange>>(
      serviceId ? `changes|${serviceId}|${refreshCount}` : null,
      async (): Promise<Array<ProfileRecentChange>> => {
        try {
          return await fetchRecentChanges({ serviceId: serviceId!, now });
        } catch {
          // The compare menu then offers the earlier periods only.
          return [];
        }
      },
    );

  const deploys: Array<ProfileDeployOption> = (changes.data || []).map(
    (change: ProfileRecentChange): ProfileDeployOption => {
      return {
        time: change.time,
        label: getChangeEventMarkerLabel(change.eventType, change.title),
        whenText: formatAgo({ time: change.time, now, translator }),
      };
    },
  );

  // The change compared across, when the menu lists it.
  const comparedChange: ProfileDeployOption | undefined =
    urlState.compare === ProfilesCompareMode.Change && urlState.changeTime
      ? deploys.find((deploy: ProfileDeployOption): boolean => {
          return deploy.time.getTime() === urlState.changeTime!.getTime();
        })
      : undefined;

  /*
   * Whether the scope has any profile in the last 30 days: known once the
   * window's kinds are read and, with none, the 30 days' too.
   */
  const hasAnyProfiles: boolean | null = hasData
    ? true
    : types.data && ever.data
      ? ever.data.length > 0
      : null;
  const onHasProfiles: ((hasProfiles: boolean) => void) | undefined =
    props.onHasProfiles;

  useEffect(() => {
    if (hasAnyProfiles !== null && onHasProfiles) {
      onHasProfiles(hasAnyProfiles);
    }
  }, [hasAnyProfiles, onHasProfiles]);

  const serviceName: string | null = serviceId
    ? props.lockedEntityName ||
      names[serviceId]?.name ||
      translator.translateText("This service") ||
      "This service"
    : null;

  const windowText: string = formatWindow({
    startTime: shownWindow.startTime,
    endTime: shownWindow.endTime,
    isCustom: shownWindow.isCustom,
    translator,
  });

  const refresh: () => void = (): void => {
    setNow(OneUptimeDate.getCurrentDate());
    setRefreshCount((count: number): number => {
      return count + 1;
    });
  };

  const openFunction: (row: {
    functionName: string;
    fileName: string;
  }) => void = (row: { functionName: string; fileName: string }): void => {
    updateState({
      functionName: row.functionName,
      fileName: row.fileName || undefined,
    });
  };

  const toggleHighlight: (functionName: string) => void = (
    functionName: string,
  ): void => {
    setHighlight((previous: string): string => {
      return previous === functionName ? "" : functionName;
    });
  };

  const headlineFacts: ProfileHeadlineFacts | null = functions.data
    ? getProfileHeadlineFacts(
        functions.data.functions,
        functions.data.windowTotal,
      )
    : null;

  const headlineComparison: ProfileHeadlineComparison | null =
    comparison && compared.data
      ? {
          notable: getNotableSlowdown(compared.data.changes),
          ownGrowth: getNotableOwnCodeGrowth(compared.data.changes),
          isFooted: compared.data.isFooted,
          againstText:
            urlState.compare === ProfilesCompareMode.Change &&
            urlState.changeTime
              ? comparedChange
                ? translator.translateTemplate(COMPARED_WITH_NAMED_CHANGE, {
                    when: comparedChange.whenText,
                    change: comparedChange.label,
                  })
                : translator.translateTemplate(
                    COMPARED_WITH[ProfilesCompareMode.Change],
                    {
                      time: OneUptimeDate.getDateAsLocalFormattedString(
                        urlState.changeTime,
                      ),
                    },
                  )
              : translator.translateText(
                  COMPARED_WITH[
                    urlState.compare || ProfilesCompareMode.Previous
                  ],
                ) || "",
        }
      : null;

  const panelChange: ProfileFunctionChange | null =
    urlState.functionName && compared.data
      ? compared.data.changes.find((change: ProfileFunctionChange): boolean => {
          return (
            change.functionName === urlState.functionName &&
            change.fileName === (urlState.fileName || "")
          );
        }) || null
      : null;

  const allProfilesRoute: Route = useMemo(() => {
    const base: Route = RouteUtil.populateRouteParams(
      RouteMap[PageMap.PROFILES_INSIGHTS] as Route,
    );
    const search: URLSearchParams = new URLSearchParams();

    if (serviceId) {
      search.set("serviceId", serviceId);
    }

    if (kind.isRawType) {
      search.set("profileType", kind.selection);
    }

    const query: string = search.toString();

    return query ? new Route(`${base.toString()}?${query}`) : base;
  }, [serviceId, kind.selection, kind.isRawType]);

  const tracesPivotRoute: Route = useMemo(() => {
    const base: Route = RouteUtil.populateRouteParams(
      RouteMap[PageMap.TRACES] as Route,
    );
    const { params } = toTracesExplorerQueryParams({
      serviceIds: serviceId ? [serviceId] : undefined,
      startTime: shownWindow.startTime,
      endTime: shownWindow.endTime,
    });
    const queryString: string = new URLSearchParams(params).toString();
    return queryString ? new Route(`${base.toString()}?${queryString}`) : base;
  }, [
    serviceId,
    shownWindow.startTime.getTime(),
    shownWindow.endTime.getTime(),
  ]);

  const logsPivotRoute: Route = useMemo(() => {
    const base: Route = RouteUtil.populateRouteParams(
      RouteMap[PageMap.LOGS] as Route,
    );
    const { params } = toLogsExplorerQueryParams({
      serviceIds: serviceId ? [serviceId] : undefined,
      startTime: shownWindow.startTime,
      endTime: shownWindow.endTime,
    });
    const queryString: string = new URLSearchParams(params).toString();
    return queryString ? new Route(`${base.toString()}?${queryString}`) : base;
  }, [
    serviceId,
    shownWindow.startTime.getTime(),
    shownWindow.endTime.getTime(),
  ]);

  const profileKindLabel: string =
    translator.translateText(PROFILE_KIND_LABELS[kind.category]) ||
    kind.selection;

  const handleTimeRangeChange: (value: RangeStartAndEndDateTime) => void =
    useCallback(
      (value: RangeStartAndEndDateTime): void => {
        const mappedMinutes: number | undefined =
          TIME_RANGE_TO_MINUTES[value.range];

        if (mappedMinutes !== undefined) {
          setNow(OneUptimeDate.getCurrentDate());
          updateState({
            rangeMinutes: mappedMinutes,
            startTime: undefined,
            endTime: undefined,
          });
          return;
        }

        const resolved: InBetween<Date> =
          RangeStartAndEndDateTimeUtil.getStartAndEndDate(value);
        updateState({
          startTime: resolved.startValue,
          endTime: resolved.endValue,
          rangeMinutes: undefined,
        });
      },
      [updateState],
    );

  const handleCreateProfileMonitor: () => void = useCallback((): void => {
    const targetFunction: string | undefined =
      urlState.functionName || headlineFacts?.leader?.functionName;

    if (targetFunction) {
      const share: number = headlineFacts?.leaderShare ?? 25;
      Navigation.navigate(
        buildProfileMonitorRoute({
          serviceId: serviceId || undefined,
          functionName: targetFunction,
          profileType: kind.selection,
          threshold: suggestFunctionShareThreshold(share),
        }),
      );
      return;
    }

    const base: Route = RouteUtil.populateRouteParams(
      RouteMap[PageMap.MONITOR_CREATE] as Route,
    );
    Navigation.navigate(
      new Route(
        `${base.toString()}?monitorType=${encodeURIComponent(MonitorType.Profiles)}`,
      ),
    );
  }, [urlState.functionName, headlineFacts, serviceId, kind.selection]);

  const handleDeclareProfileIncident: () => void = useCallback((): void => {
    const topFn: string | undefined =
      urlState.functionName || headlineFacts?.leader?.functionName;
    const englishKindLabel: string =
      PROFILE_KIND_LABELS[kind.category] || kind.selection;
    const summaryLines: Array<string> = [
      `**Profile type:** ${englishKindLabel}`,
      `**Window:** ${shownWindow.startTime.toISOString()} to ${shownWindow.endTime.toISOString()}`,
    ];

    if (topFn) {
      summaryLines.push(`**Hot function:** \`${topFn}\``);
    }

    if (searchQuery.trim()) {
      summaryLines.push(`**Filter:** \`${searchQuery.trim()}\``);
    }

    const title: string = topFn
      ? serviceName
        ? `${serviceName} ${englishKindLabel} hotspot in ${topFn}`
        : `${englishKindLabel} hotspot in ${topFn}`
      : serviceName
        ? `${serviceName} ${englishKindLabel} profile issue`
        : `${englishKindLabel} profile issue`;

    const currentUrl: URL = Navigation.getCurrentURL();
    const url: URL = buildTelemetryIncidentUrl({
      currentUrl,
      context: {
        signal: "profiles",
        title,
        serviceId,
        serviceName,
        summaryLines,
        explorerUrl: currentUrl.toString(),
      },
    });

    Navigation.navigate(url);
  }, [
    urlState.functionName,
    headlineFacts,
    kind.category,
    kind.selection,
    shownWindow.startTime,
    shownWindow.endTime,
    searchQuery,
    serviceName,
    serviceId,
  ]);

  const buildProfilesDashboardComponent: () => DashboardBaseComponent =
    useCallback((): DashboardBaseComponent => {
      const topFn: string | undefined =
        urlState.functionName || headlineFacts?.leader?.functionName;
      const title: string = serviceName
        ? `${serviceName} · ${profileKindLabel}`
        : `Profiles · ${profileKindLabel}`;

      return buildProfileSummaryWidget({
        title,
        serviceName,
        profileKindLabel,
        topFunctionName: topFn,
        explorerUrl: Navigation.getCurrentURL().toString(),
      });
    }, [urlState.functionName, headlineFacts, serviceName, profileKindLabel]);

  const scopeBarActions: ReactElement = (
    <>
      <Tooltip text="View traces in this time window.">
        <span>
          <AppLink
            to={tracesPivotRoute}
            dataTestId="profiles-pivot-traces"
            className="inline-flex items-center gap-1.5 rounded-md border border-gray-200 bg-white px-2.5 py-1.5 text-xs font-medium text-gray-700 shadow-sm transition-colors hover:border-gray-300 hover:bg-gray-50 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-400"
          >
            <Icon icon={IconProp.RectangleStack} className="h-3.5 w-3.5" />
            <span>{translator.translateText("View Traces")}</span>
          </AppLink>
        </span>
      </Tooltip>
      <Tooltip text="View logs for this service in this time window.">
        <span>
          <AppLink
            to={logsPivotRoute}
            dataTestId="profiles-pivot-logs"
            className="inline-flex items-center gap-1.5 rounded-md border border-gray-200 bg-white px-2.5 py-1.5 text-xs font-medium text-gray-700 shadow-sm transition-colors hover:border-gray-300 hover:bg-gray-50 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-400"
          >
            <Icon icon={IconProp.Terminal} className="h-3.5 w-3.5" />
            <span>{translator.translateText("View Logs")}</span>
          </AppLink>
        </span>
      </Tooltip>
      <TelemetryExplorerActionBar
        testIdPrefix="profiles"
        onCreateMonitor={
          canCreateMonitor ? handleCreateProfileMonitor : undefined
        }
        createMonitorTooltip="Create a profile monitor for this scope."
        onAddToDashboard={
          canAddToDashboard
            ? () => {
                setShowAddToDashboardModal(true);
              }
            : undefined
        }
        addToDashboardTooltip="Add this profile view to a dashboard."
        onDeclareIncident={
          canDeclareIncident ? handleDeclareProfileIncident : undefined
        }
        declareIncidentTooltip="Declare an incident with this profile context pre-filled."
      />
    </>
  );

  const normalizedSearchQuery: string = searchQuery.trim().toLowerCase();

  const filteredFunctions: Array<ProfileFunctionRow> | undefined =
    useMemo(() => {
      const list: Array<ProfileFunctionRow> | undefined =
        functions.data?.functions;

      if (!list || !normalizedSearchQuery) {
        return list;
      }

      return list.filter((row: ProfileFunctionRow): boolean => {
        return (
          row.functionName.toLowerCase().includes(normalizedSearchQuery) ||
          row.fileName.toLowerCase().includes(normalizedSearchQuery)
        );
      });
    }, [functions.data?.functions, normalizedSearchQuery]);

  const filteredChanges: Array<ProfileFunctionChange> | undefined =
    useMemo(() => {
      if (!comparison) {
        return undefined;
      }

      const list: Array<ProfileFunctionChange> = compared.data?.changes || [];

      if (!normalizedSearchQuery) {
        return list;
      }

      return list.filter((change: ProfileFunctionChange): boolean => {
        return (
          change.functionName.toLowerCase().includes(normalizedSearchQuery) ||
          change.fileName.toLowerCase().includes(normalizedSearchQuery)
        );
      });
    }, [comparison, compared.data?.changes, normalizedSearchQuery]);

  const scopeBar: ReactElement = (
    <ProfileScopeBar
      services={isLocked ? null : scopeServices}
      selectedServiceId={isLocked ? null : serviceId}
      onSelectService={(id: string | null) => {
        updateState({
          serviceId: id || undefined,
          functionName: undefined,
          fileName: undefined,
          // A deploy belongs to the service it was picked for.
          ...(urlState.compare === ProfilesCompareMode.Change
            ? { compare: undefined, changeTime: undefined }
            : {}),
        });
      }}
      choices={choices}
      selectedKind={kind}
      onSelectKind={(selection: string) => {
        updateState({ profileType: selection });
      }}
      rangeMinutes={urlState.rangeMinutes || 60}
      customWindow={
        shownWindow.isCustom
          ? { startTime: shownWindow.startTime, endTime: shownWindow.endTime }
          : null
      }
      onSelectRange={(minutes: number) => {
        setNow(OneUptimeDate.getCurrentDate());
        updateState({
          rangeMinutes: minutes,
          startTime: undefined,
          endTime: undefined,
        });
      }}
      onTimeRangeChange={handleTimeRangeChange}
      searchQuery={searchQuery}
      onSearchQueryChange={setSearchQuery}
      compareMode={urlState.compare || null}
      changeTime={urlState.changeTime || null}
      deploys={deploys}
      onCompare={(mode: ProfilesCompareMode | null, changeTime?: Date) => {
        updateState({
          compare: mode || undefined,
          changeTime:
            mode === ProfilesCompareMode.Change ? changeTime : undefined,
        });
      }}
      onRefresh={refresh}
      actions={scopeBarActions}
    />
  );

  const panel: ReactElement =
    urlState.functionName !== undefined && hasData ? (
      <ProfileFunctionPanel
        key={`${urlState.functionName}\u0000${urlState.fileName || ""}`}
        functionName={urlState.functionName}
        fileName={urlState.fileName || ""}
        serviceId={serviceId}
        serviceName={serviceName}
        kind={kind}
        startTime={shownWindow.startTime}
        endTime={shownWindow.endTime}
        comparison={comparison}
        change={panelChange}
        sourceLinks={links.data || []}
        isHighlighted={
          highlight.length > 0 && highlight === urlState.functionName
        }
        onHighlight={() => {
          toggleHighlight(urlState.functionName || "");
        }}
        tracesPivotRoute={tracesPivotRoute}
        logsPivotRoute={logsPivotRoute}
        onOpenFunction={openFunction}
        onClose={() => {
          updateState({ functionName: undefined, fileName: undefined });
        }}
      />
    ) : (
      <></>
    );

  // The kinds are not known yet: nothing else can be read.
  if (types.error) {
    return (
      <Fragment>
        {scopeBar}
        <ErrorMessage message={types.error} onRefreshClick={types.reload} />
      </Fragment>
    );
  }

  if (!types.data || (types.data && !hasData && ever.isLoading)) {
    return (
      <Fragment>
        {scopeBar}
        <ProfileHeadline
          serviceName={serviceName}
          kind={kind}
          windowText={windowText}
          isLoading={true}
          onOpenFunction={openFunction}
        />
      </Fragment>
    );
  }

  if (!hasData) {
    const hadProfiles: boolean = Boolean(ever.data && ever.data.length > 0);

    if (!hadProfiles && props.isEmptyHidden) {
      return <></>;
    }

    /*
     * No profile anywhere - or none for the resource a page is about: the
     * Profiler's first steps, and nothing else. A service picked in the
     * Profiler keeps the bar, to pick another.
     */
    if (!hadProfiles && (!serviceId || isLocked)) {
      return (
        <div className="rounded-xl border border-gray-200 bg-white">
          <TelemetryFirstStepsEmptyState
            signal={TelemetryFirstStepsSignal.Profiles}
          />
        </div>
      );
    }

    const windowMinutes: number =
      (shownWindow.endTime.getTime() - shownWindow.startTime.getTime()) /
      (60 * 1000);
    const actions: Array<TableEmptyStateAction> = [];

    if (hadProfiles && windowMinutes < MAX_PROFILES_WINDOW_MINUTES) {
      actions.push({
        title: SHOW_PAST_WEEK_ACTION,
        icon: IconProp.Calendar,
        dataTestId: "profiles-empty-window-past-week",
        onClick: (): void => {
          setNow(OneUptimeDate.getCurrentDate());
          updateState({
            rangeMinutes: MAX_PROFILES_WINDOW_MINUTES,
            startTime: undefined,
            endTime: undefined,
          });
        },
      });
    }

    return (
      <Fragment>
        {scopeBar}
        <div className="rounded-xl border border-gray-200 bg-white">
          {hadProfiles ? (
            <div className="px-4 sm:px-0">
              <TableEmptyState
                kind={TableEmptyStateKind.Filtered}
                icon={IconProp.Fire}
                title={EMPTY_WINDOW_TITLE}
                description={EMPTY_WINDOW_DESCRIPTION}
                actions={actions}
                dataTestId="profiles-empty-window"
              />
            </div>
          ) : (
            <TelemetryFirstStepsEmptyState
              signal={TelemetryFirstStepsSignal.Profiles}
            />
          )}
        </div>
      </Fragment>
    );
  }

  const changeTooRecent: boolean =
    urlState.compare === ProfilesCompareMode.Change && !comparison;

  /*
   * The headline is read from the functions (or the comparison). When that
   * read fails it has nothing to say - "no profiles in this window" would be
   * wrong, as the flame graph beside it shows - so it steps aside, and the
   * functions card says what failed, with a retry.
   */
  const readError: string = comparison ? compared.error : functions.error;

  // Comparing, the list ranks by change: All functions, or Your code.
  const viewOptions: Array<{ view: ProfileFunctionView; label: string }> =
    comparison
      ? [
          { view: "self", label: VIEW_ALL_FUNCTIONS },
          { view: "own", label: VIEW_YOUR_CODE },
        ]
      : [
          { view: "self", label: SORT_BY_SELF },
          { view: "total", label: SORT_BY_TOTAL },
          { view: "own", label: VIEW_YOUR_CODE },
        ];
  const shownView: ProfileFunctionView =
    comparison && functionView === "total" ? "self" : functionView;

  const functionsCardControls: ReactElement = (
    <div
      className="flex items-center gap-1 rounded-lg border border-gray-200 bg-gray-50 p-1"
      role="group"
      aria-label={translator.translateText("Rank by")}
      data-testid="profiles-functions-view"
    >
      {viewOptions.map(
        (option: { view: ProfileFunctionView; label: string }) => {
          const isActive: boolean = shownView === option.view;

          return (
            <button
              key={option.view}
              type="button"
              aria-pressed={isActive}
              className={`whitespace-nowrap rounded-md px-2.5 py-1 text-xs font-medium focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 ${
                isActive
                  ? "bg-white text-gray-900 shadow-sm ring-1 ring-gray-200"
                  : "text-gray-600 hover:text-gray-900"
              }`}
              data-testid={`profiles-functions-view-${option.view}`}
              onClick={() => {
                setFunctionView(option.view);
              }}
            >
              {translator.translateText(option.label)}
            </button>
          );
        },
      )}
    </div>
  );

  return (
    <Fragment>
      {scopeBar}

      {changeTooRecent ? (
        <p
          className="mb-4 rounded-lg bg-amber-50 px-4 py-3 text-sm text-amber-900"
          role="status"
          data-testid="profiles-change-too-recent"
        >
          {translator.translateTemplate(HEADLINE_CHANGE_TOO_RECENT, {
            minutes: String(MIN_MINUTES_AFTER_A_CHANGE),
          })}
        </p>
      ) : (
        <></>
      )}

      {/*
       * Several services, none picked: each one's own answer comes first,
       * the graph of all of them merged after it.
       */}
      {isServicesFirst ? <div className="mb-6">{servicesCard}</div> : <></>}

      {readError ? (
        <></>
      ) : (
        <ProfileHeadline
          serviceName={serviceName}
          kind={kind}
          windowText={windowText}
          isLoading={comparison ? compared.isLoading : functions.isLoading}
          facts={headlineFacts}
          comparison={headlineComparison}
          onOpenFunction={openFunction}
        />
      )}

      <div className="space-y-6">
        <ProfileFlameCard
          startTime={shownWindow.startTime}
          endTime={shownWindow.endTime}
          comparison={comparison}
          serviceIds={serviceObjectIds}
          kind={kind}
          searchTerm={highlight || searchQuery}
          onSearchTermChange={setHighlight}
          onOpenFunction={openFunction}
          refreshCount={refreshCount}
        />

        <Card
          title={comparison ? FUNCTIONS_COMPARE_TITLE : FUNCTIONS_TITLE}
          rightElement={functionsCardControls}
        >
          <ProfileFunctionTable
            isLoading={comparison ? compared.isLoading : functions.isLoading}
            error={comparison ? compared.error : functions.error}
            onRetry={comparison ? compared.reload : functions.reload}
            unit={kind.unit}
            rows={filteredFunctions}
            windowTotal={functions.data?.windowTotal}
            changes={filteredChanges}
            view={shownView}
            truncated={Boolean(
              comparison ? compared.data?.truncated : functions.data?.truncated,
            )}
            sourceLinks={links.data || []}
            highlightedFunctionName={highlight}
            onOpenFunction={openFunction}
            onHighlight={toggleHighlight}
          />
        </Card>

        {!isLocked && !serviceId && !isServicesFirst ? servicesCard : <></>}

        {!isLocked ? (
          <div className="flex justify-end">
            <AppLink
              className="text-sm font-medium text-indigo-600 hover:text-indigo-800"
              to={allProfilesRoute}
            >
              {translator.translateText(ALL_PROFILES_LINK) || ""}
            </AppLink>
          </div>
        ) : (
          <></>
        )}
      </div>

      {panel}
      {showAddToDashboardModal ? (
        <AddTelemetryToDashboardModal
          buildComponent={buildProfilesDashboardComponent}
          defaultNewDashboardName="Profiles Dashboard"
          onClose={() => {
            setShowAddToDashboardModal(false);
          }}
        />
      ) : null}
    </Fragment>
  );
};

export default ProfilesOverview;
