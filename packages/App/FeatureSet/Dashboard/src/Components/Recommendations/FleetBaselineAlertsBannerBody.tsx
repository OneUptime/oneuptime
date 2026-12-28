import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useEffect,
  useMemo,
  useState,
} from "react";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import Route from "Common/Types/API/Route";
import Dictionary from "Common/Types/Dictionary";
import IconProp from "Common/Types/Icon/IconProp";
import { ActiveMonitorLimitStatus } from "Common/Types/Monitor/ActiveMonitorLimit";
import MonitorType, {
  MonitorTypeHelper,
} from "Common/Types/Monitor/MonitorType";
import FleetAlertPolicyBuilder, {
  FleetScopeDefinition,
} from "Common/Types/Monitor/Recommendation/FleetAlertPolicyBuilder";
import { MonitorRecommendationCreatePlanItem } from "Common/Types/Monitor/Recommendation/MonitorRecommendationCreateUtil";
import {
  MonitorRecommendation,
  MonitorRecommendationContext,
  MonitorRecommendationNotificationSettings,
  MonitorRecommendationResourceType,
} from "Common/Types/Monitor/Recommendation/MonitorRecommendationTypes";
import ObjectID from "Common/Types/ObjectID";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import { FormType } from "Common/UI/Components/Forms/ModelForm";
import Icon from "Common/UI/Components/Icon/Icon";
import IsolatedText from "Common/UI/Components/IsolatedText/IsolatedText";
import UILink from "Common/UI/Components/Link/Link";
import Pill, { PillSize } from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import SideOver, { SideOverSize } from "Common/UI/Components/SideOver/SideOver";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import PermissionGate, {
  ModelAction,
  PermissionGateResult,
} from "Common/UI/Utils/PermissionGate";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import {
  MONITOR_CONSENT_ERROR,
  isMonitorBatchConsentRequired,
} from "../Billing/PayAsYouGo";
import { readActiveMonitorLimitIfReached } from "../Monitor/ActiveMonitorLimitNotice";
import {
  FleetBaselineStatus,
  loadFleetBaselineStatus,
} from "./FleetBaselineAlertsUtil";
import MonitorRecommendationCreateRunner, {
  MonitorRecommendationCreateOutcome,
  MonitorRecommendationCreateProgress,
} from "./MonitorRecommendationCreateRunner";
import MonitorRecommendationCreateSideOver from "./MonitorRecommendationCreateSideOver";
import {
  CREATE_MONITORS_LOCKED_SENTENCE,
  MonitorRecommendationProjectSetup,
  loadMonitorRecommendationProjectSetup,
} from "./MonitorRecommendationProjectSetup";
import {
  notifyRecommendationsChanged,
  useRecommendationsChangedCount,
} from "./RecommendationsChanged";

/*
 * PROJECT-LEVEL FLEET BASELINE ALERTS OVERVIEW (#11672).
 *
 * Shown on product list pages (Hosts, Kubernetes, Docker, Databases, Cloud)
 * once the project has at least one resource of that type:
 *
 *   - While baseline fleet alerts are missing: surfaces a calm, actionable
 *     setup strip ("Enable Baseline Alerts") that creates 1 fleet-wide monitor
 *     per rule via MonitorRecommendationCreateSideOver (never 500 per-resource
 *     rows).
 *   - Once all baseline fleet rules are enabled: collapses to a compact
 *     single-line status indicator ("Baseline alerts active (N fleet rules)")
 *     with a drawer to inspect the active fleet rules and open each monitor.
 */

export interface ComponentProps {
  resourceType: MonitorRecommendationResourceType;
  resourceContext?: MonitorRecommendationContext | undefined;
  scopeAttributes?: Dictionary<string> | undefined;
  refreshToken?: string | number | undefined;
}

const FleetBaselineAlertsBanner: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const recommendationsVersion: number = useRecommendationsChangedCount();

  const [status, setStatus] = useState<FleetBaselineStatus | null>(null);
  const [projectSetup, setProjectSetup] =
    useState<MonitorRecommendationProjectSetup | null>(null);
  const [showCreateSideOver, setShowCreateSideOver] = useState<boolean>(false);
  const [showActiveDrawer, setShowActiveDrawer] = useState<boolean>(false);
  const [isCreating, setIsCreating] = useState<boolean>(false);
  const [createProgress, setCreateProgress] =
    useState<MonitorRecommendationCreateProgress | null>(null);
  const [actionError, setActionError] = useState<string>("");
  const [limitReached, setLimitReached] =
    useState<ActiveMonitorLimitStatus | null>(null);

  const contextKey: string = useMemo((): string => {
    return JSON.stringify({
      resourceType: props.resourceType,
      context: props.resourceContext || null,
      scopeAttributes: props.scopeAttributes || null,
    });
  }, [props.resourceType, props.resourceContext, props.scopeAttributes]);

  const scopeDefinition: FleetScopeDefinition | undefined =
    FleetAlertPolicyBuilder.getFleetScopeDefinition(props.resourceType);

  const reloadStatus: () => Promise<void> = async (): Promise<void> => {
    const loaded: FleetBaselineStatus | null = await loadFleetBaselineStatus({
      resourceType: props.resourceType,
      context: props.resourceContext,
      scopeAttributes: props.scopeAttributes,
      translator,
      allowFallbackWithoutSetup: false,
    });
    setStatus(loaded);
  };

  useEffect(() => {
    let isCurrent: boolean = true;

    void loadFleetBaselineStatus({
      resourceType: props.resourceType,
      context: props.resourceContext,
      scopeAttributes: props.scopeAttributes,
      translator,
      allowFallbackWithoutSetup: false,
    })
      .then((loaded: FleetBaselineStatus | null) => {
        if (isCurrent) {
          setStatus(loaded);
        }
      })
      .catch(() => {
        // Stay silent on list pages if project defaults or coverage cannot load.
      });

    return () => {
      isCurrent = false;
    };
  }, [contextKey, props.refreshToken, recommendationsVersion]);

  const monitorCreateGate: PermissionGateResult = PermissionGate.check(
    new Monitor(),
    ModelAction.Create,
    { sentence: CREATE_MONITORS_LOCKED_SENTENCE },
  );
  const createLockReason: string | undefined =
    !monitorCreateGate.isAllowed && monitorCreateGate.disabledReason
      ? monitorCreateGate.disabledReason
      : undefined;

  if (!status || status.totalCount === 0) {
    return <></>;
  }

  const fleetLabel: string = scopeDefinition?.fleetLabel || "All Resources";
  const pluralLabel: string =
    scopeDefinition?.pluralResourceLabel || "resources";

  const openCreateSideOver: () => void = (): void => {
    setActionError("");
    setCreateProgress(null);
    setLimitReached(null);
    setShowCreateSideOver(true);

    if (!projectSetup) {
      void loadMonitorRecommendationProjectSetup(translator)
        .then((loadedSetup: MonitorRecommendationProjectSetup) => {
          setProjectSetup(loadedSetup);
        })
        .catch((err: Error) => {
          setActionError(API.getFriendlyMessage(err));
        });
    }

    void readActiveMonitorLimitIfReached()
      .then((limitStatus: ActiveMonitorLimitStatus | null) => {
        setLimitReached(limitStatus);
      })
      .catch(() => {
        // Ignore read error; server enforces limits.
      });
  };

  const handleCreateSubmit: (
    notificationSettings: MonitorRecommendationNotificationSettings,
    hasAcknowledgedBilling: boolean,
  ) => Promise<void> = async (
    notificationSettings: MonitorRecommendationNotificationSettings,
    hasAcknowledgedBilling: boolean,
  ): Promise<void> => {
    const resolvedSetup: MonitorRecommendationProjectSetup =
      projectSetup || (await loadMonitorRecommendationProjectSetup(translator));
    if (!projectSetup) {
      setProjectSetup(resolvedSetup);
    }

    setIsCreating(true);
    setActionError("");
    setCreateProgress(null);

    const plan: Array<MonitorRecommendationCreatePlanItem> =
      FleetAlertPolicyBuilder.buildFleetCreatePlan({
        recommendations: status.recommendations,
        selectedRecommendationIds: status.missingRecommendations.map(
          (rec: MonitorRecommendation): string => {
            return rec.recommendationId;
          },
        ),
        args: {
          onlineMonitorStatusId: resolvedSetup.defaults.onlineMonitorStatusId,
          offlineMonitorStatusId: resolvedSetup.defaults.offlineMonitorStatusId,
          defaultIncidentSeverityId:
            resolvedSetup.defaults.defaultIncidentSeverityId,
          defaultAlertSeverityId: resolvedSetup.defaults.defaultAlertSeverityId,
        },
        defaultMonitorStatusId: resolvedSetup.defaults.defaultMonitorStatusId,
        notificationSettings,
        coveredRecommendationIds: new Set<string>(
          status.coveredMonitorIds.keys(),
        ),
        scopeAttributes: props.scopeAttributes,
      });

    if (
      !hasAcknowledgedBilling &&
      isMonitorBatchConsentRequired(
        plan.map((item: MonitorRecommendationCreatePlanItem): MonitorType => {
          return item.monitor.monitorType as MonitorType;
        }),
      )
    ) {
      setActionError(MONITOR_CONSENT_ERROR);
      setIsCreating(false);
      return;
    }

    if (
      plan.some((item: MonitorRecommendationCreatePlanItem): boolean => {
        return MonitorTypeHelper.isBilledAsActiveMonitor(
          item.monitor.monitorType as MonitorType,
        );
      })
    ) {
      const limitStatus: ActiveMonitorLimitStatus | null =
        await readActiveMonitorLimitIfReached();
      if (limitStatus) {
        setLimitReached(limitStatus);
        setIsCreating(false);
        return;
      }
    }

    setCreateProgress(
      MonitorRecommendationCreateRunner.getInitialProgress(plan),
    );

    const finalProgress: MonitorRecommendationCreateProgress =
      await MonitorRecommendationCreateRunner.run({
        plan,
        onProgress: (progress: MonitorRecommendationCreateProgress) => {
          setCreateProgress(progress);
        },
        createMonitor: async (
          item: MonitorRecommendationCreatePlanItem,
        ): Promise<MonitorRecommendationCreateOutcome> => {
          try {
            await ModelAPI.createOrUpdate({
              model: item.monitor,
              modelType: Monitor,
              formType: FormType.Create,
              miscDataProps: item.miscDataProps,
            });
            return { isCreated: true };
          } catch (err) {
            return {
              isCreated: false,
              errorMessage: API.getFriendlyMessage(err),
            };
          }
        },
      });

    setIsCreating(false);

    if (finalProgress.failedCount === 0) {
      setShowCreateSideOver(false);
      setCreateProgress(null);
    } else {
      setActionError(
        MonitorRecommendationCreateRunner.getSummaryText(finalProgress),
      );
    }

    await reloadStatus().catch(() => {
      // Keep current state if refresh fails.
    });
    notifyRecommendationsChanged();
  };

  const getMonitorRoute: (monitorId: ObjectID) => Route = (
    monitorId: ObjectID,
  ): Route => {
    return RouteUtil.populateRouteParams(
      RouteMap[PageMap.MONITOR_VIEW] as Route,
      { modelId: monitorId },
    );
  };

  return (
    <Fragment>
      {status.isFullyCovered ? (
        <div
          className="mb-5 flex flex-wrap items-center justify-between gap-3 rounded-lg border border-gray-200 bg-white px-4 py-2.5 shadow-sm"
          data-testid="fleet-baseline-banner-active"
        >
          <div className="flex flex-wrap items-center gap-2.5">
            <Pill
              tone={PillTone.Success}
              size={PillSize.Normal}
              isUserContent={true}
              text={translator.translatePlural(
                {
                  one: "Baseline alerts active ({{count}} fleet rule)",
                  other: "Baseline alerts active ({{count}} fleet rules)",
                },
                status.activeCount,
              )}
            />
            <span className="text-xs text-gray-600">
              {translator.translateText(
                "All matching resources, including newly connected ones, are covered automatically.",
              )}
            </span>
          </div>
          <Button
            title="View Fleet Rules"
            buttonStyle={ButtonStyleType.SECONDARY_LINK}
            buttonSize={ButtonSize.Small}
            dataTestId="fleet-baseline-view-rules-button"
            onClick={() => {
              setShowActiveDrawer(true);
            }}
          />
        </div>
      ) : (
        <div
          className="mb-5 flex flex-wrap items-center justify-between gap-4 rounded-lg border border-gray-200 bg-white px-4 py-3.5 shadow-sm"
          data-testid="fleet-baseline-banner-setup"
        >
          <div className="flex min-w-0 items-start gap-3">
            <div className="mt-0.5 flex h-8 w-8 flex-none items-center justify-center rounded-md bg-gray-100 text-gray-700">
              <Icon icon={IconProp.ShieldCheck} className="h-4 w-4" />
            </div>
            <div className="min-w-0">
              <div className="flex flex-wrap items-center gap-2">
                <span className="text-sm font-semibold text-gray-900">
                  {translator.translateText("Fleet Baseline Alerts")}
                </span>
                {status.activeCount > 0 ? (
                  <Pill
                    tone={PillTone.Neutral}
                    size={PillSize.Small}
                    isUserContent={true}
                    text={translator.translateTemplate(
                      "{{active}} of {{total}} active",
                      {
                        active: translator.formatNumber(status.activeCount),
                        total: translator.formatNumber(status.totalCount),
                      },
                    )}
                  />
                ) : (
                  <Pill
                    tone={PillTone.Warning}
                    size={PillSize.Small}
                    text="Not set up"
                  />
                )}
              </div>
              <p className="mt-0.5 text-xs text-gray-600">
                {translator.translatePlural(
                  {
                    one: "Protect all {{resources}} (including new ones) with {{count}} fleet-wide rule instead of per-resource monitors.",
                    other:
                      "Protect all {{resources}} (including new ones) with {{count}} fleet-wide rules instead of per-resource monitors.",
                  },
                  status.missingRecommendations.length,
                  {
                    resources:
                      translator.translateText(pluralLabel) || pluralLabel,
                  },
                )}
              </p>
            </div>
          </div>

          <div className="flex flex-none items-center gap-2">
            {status.activeCount > 0 ? (
              <Button
                title="View Fleet Rules"
                buttonStyle={ButtonStyleType.OUTLINE}
                buttonSize={ButtonSize.Small}
                onClick={() => {
                  setShowActiveDrawer(true);
                }}
              />
            ) : (
              <></>
            )}
            <Button
              title="Enable Baseline Alerts"
              icon={IconProp.Bell}
              buttonStyle={ButtonStyleType.NORMAL}
              buttonSize={ButtonSize.Small}
              disabled={Boolean(createLockReason)}
              tooltip={createLockReason}
              dataTestId="fleet-baseline-banner-enable-button"
              onClick={openCreateSideOver}
            />
          </div>
        </div>
      )}

      {showCreateSideOver && projectSetup ? (
        <MonitorRecommendationCreateSideOver
          selectedRecommendations={status.missingRecommendations}
          resourceLabel={fleetLabel}
          description={translator.translateTemplate(
            "Creates one fleet-wide monitor per baseline rule for {{fleetLabel}}. Each rule alerts per resource and automatically covers newly connected ones.",
            {
              fleetLabel: translator.translateText(fleetLabel) || fleetLabel,
            },
          )}
          monitorNames={status.missingRecommendations.map(
            (rec: MonitorRecommendation): string => {
              return FleetAlertPolicyBuilder.getFleetMonitorName({
                recommendation: rec,
                scopeAttributes: props.scopeAttributes,
              });
            },
          )}
          hasOnCallPolicies={projectSetup.hasOnCallPolicies}
          incidentSeverityOptions={projectSetup.incidentSeverityOptions}
          alertSeverityOptions={projectSetup.alertSeverityOptions}
          isCreating={isCreating}
          error={createProgress ? undefined : actionError || undefined}
          limitReached={limitReached || undefined}
          createProgress={createProgress || undefined}
          onClose={() => {
            setShowCreateSideOver(false);
          }}
          onSubmit={(
            notificationSettings: MonitorRecommendationNotificationSettings,
            hasAcknowledgedBilling: boolean,
          ) => {
            void handleCreateSubmit(
              notificationSettings,
              hasAcknowledgedBilling,
            ).catch((err: Error) => {
              setActionError(API.getFriendlyMessage(err));
              setIsCreating(false);
            });
          }}
        />
      ) : (
        <></>
      )}

      {showActiveDrawer ? (
        <SideOver
          title="Fleet Baseline Alerts"
          description={translator.translateTemplate(
            "Fleet-wide alert rules covering {{fleetLabel}}. New resources are watched automatically with no extra monitors.",
            {
              fleetLabel: translator.translateText(fleetLabel) || fleetLabel,
            },
          )}
          isDescriptionTranslated={true}
          size={SideOverSize.Medium}
          onClose={() => {
            setShowActiveDrawer(false);
          }}
        >
          <ul
            className="divide-y divide-gray-200 rounded-md border border-gray-200 bg-white"
            data-testid="fleet-baseline-drawer-list"
          >
            {status.recommendations.map(
              (rec: MonitorRecommendation): ReactElement => {
                const monitorId: ObjectID | undefined =
                  status.coveredMonitorIds.get(rec.recommendationId);

                return (
                  <li
                    key={rec.recommendationId}
                    className="flex items-start justify-between gap-3 px-4 py-3"
                  >
                    <div className="min-w-0 flex-1">
                      <div className="flex flex-wrap items-center gap-2">
                        <span className="text-sm font-medium text-gray-900">
                          <IsolatedText text={rec.name} />
                        </span>
                        <Pill
                          tone={
                            rec.severity === "Critical"
                              ? PillTone.Danger
                              : PillTone.Warning
                          }
                          size={PillSize.Small}
                          text={rec.severity}
                        />
                      </div>
                      <p className="mt-1 text-xs text-gray-600">
                        <IsolatedText text={rec.summary || rec.description} />
                      </p>
                    </div>
                    <div className="flex flex-none items-center gap-2 pt-0.5">
                      {monitorId ? (
                        <Fragment>
                          <Pill
                            tone={PillTone.Success}
                            size={PillSize.Small}
                            text="Active"
                          />
                          <UILink
                            to={getMonitorRoute(monitorId)}
                            className="text-xs font-medium text-indigo-600 hover:text-indigo-500"
                          >
                            {translator.translateText("View monitor")}
                          </UILink>
                        </Fragment>
                      ) : (
                        <Pill
                          tone={PillTone.Paused}
                          size={PillSize.Small}
                          text="Not set up"
                        />
                      )}
                    </div>
                  </li>
                );
              },
            )}
          </ul>
        </SideOver>
      ) : (
        <></>
      )}
    </Fragment>
  );
};

export default FleetBaselineAlertsBanner;
