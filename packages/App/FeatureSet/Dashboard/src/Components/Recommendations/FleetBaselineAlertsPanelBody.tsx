import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useMemo,
  useState,
} from "react";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import OnCallDutyPolicy from "Common/Models/DatabaseModels/OnCallDutyPolicy";
import Dictionary from "Common/Types/Dictionary";
import IconProp from "Common/Types/Icon/IconProp";
import { ActiveMonitorLimitStatus } from "Common/Types/Monitor/ActiveMonitorLimit";
import MonitorType, {
  MonitorTypeHelper,
} from "Common/Types/Monitor/MonitorType";
import FleetAlertPolicyBuilder, {
  FleetScopeDefinition,
} from "Common/Types/Monitor/Recommendation/FleetAlertPolicyBuilder";
import {
  MonitorRecommendation,
  MonitorRecommendationContext,
  MonitorRecommendationResourceType,
} from "Common/Types/Monitor/Recommendation/MonitorRecommendationTypes";
import ObjectID from "Common/Types/ObjectID";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import FieldLabelElement from "Common/UI/Components/Forms/Fields/FieldLabel";
import Icon from "Common/UI/Components/Icon/Icon";
import IsolatedText from "Common/UI/Components/IsolatedText/IsolatedText";
import Pill, { PillSize } from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import Toggle from "Common/UI/Components/Toggle/Toggle";
import API from "Common/UI/Utils/API/API";
import PermissionGate, {
  ModelAction,
  PermissionGateResult,
} from "Common/UI/Utils/PermissionGate";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import {
  MONITOR_CONSENT_ERROR,
  MonitorBatchPayAsYouGoConsent,
  isMonitorBatchConsentRequired,
} from "../Billing/PayAsYouGo";
import CriteriaRecordPicker from "../Form/Monitor/CriteriaRecordPicker";
import {
  ActiveMonitorLimitAlert,
  readActiveMonitorLimitIfReached,
} from "../Monitor/ActiveMonitorLimitNotice";
import {
  FleetBaselineStatus,
  enableMissingFleetBaselineAlerts,
  loadFleetBaselineStatus,
} from "./FleetBaselineAlertsUtil";
import MonitorRecommendationCreateProgressPanel from "./MonitorRecommendationCreateProgress";
import MonitorRecommendationCreateRunner, {
  MonitorRecommendationCreateProgress,
} from "./MonitorRecommendationCreateRunner";
import { CREATE_MONITORS_LOCKED_SENTENCE } from "./MonitorRecommendationProjectSetup";
import { useRecommendationsChangedCount } from "./RecommendationsChanged";

/*
 * 1-CLICK BASELINE ALERTS INSIDE CONNECT / ONBOARDING MODALS (#11672).
 *
 * Shown inside AddHostModal, AddResourceModal, DatabaseAddedModal,
 * CloudConnectionFormModal, and ConnectDatabaseModal so connecting
 * infrastructure does not leave the project with zero alerting.
 *
 * Pre-checked (opt-out) when the project does not yet have the matching
 * fleet-scoped baseline rules. Creates ONLY the missing fleet-wide rules
 * (1 monitor per template covering every matching resource, including future
 * ones automatically) — never duplicates rules that already exist.
 */

export const FLEET_BASELINE_TOGGLE_TITLE: string = translationKey(
  "Enable recommended baseline alerts",
);

export const FLEET_BASELINE_TOGGLE_DESCRIPTION: string = translationKey(
  "Creates one fleet-wide rule per check covering all matching resources, including new ones automatically.",
);

export interface ComponentProps {
  resourceType: MonitorRecommendationResourceType;
  resourceContext?: MonitorRecommendationContext | undefined;
  scopeAttributes?: Dictionary<string> | undefined;
  /*
   * Controlled mode (for modals that already have a primary form Submit button,
   * such as CloudConnectionFormModal and ConnectDatabaseModal): the parent owns
   * the toggle + on-call policy state and runs creation when the form submits.
   * Leave unset in agent-guide modals (AddHostModal, AddResourceModal,
   * DatabaseAddedModal) to show the 1-click "Enable Baseline Alerts" button.
   */
  isEnabled?: boolean | undefined;
  onEnabledChange?: ((enabled: boolean) => void) | undefined;
  onCallPolicyIds?: Array<ObjectID> | undefined;
  onOnCallPolicyIdsChange?: ((ids: Array<ObjectID>) => void) | undefined;
  onBaselineEnabled?: ((createdCount: number) => void) | undefined;
}

const FleetBaselineAlertsPanel: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const recommendationsVersion: number = useRecommendationsChangedCount();

  const isControlled: boolean = Boolean(props.onEnabledChange);

  const [status, setStatus] = useState<FleetBaselineStatus | null>(null);
  const [hasLoaded, setHasLoaded] = useState<boolean>(false);
  const [localEnabled, setLocalEnabled] = useState<boolean>(true);
  const [localOnCallPolicyIds, setLocalOnCallPolicyIds] = useState<
    Array<ObjectID>
  >([]);
  const [hasAcknowledgedBilling, setHasAcknowledgedBilling] =
    useState<boolean>(false);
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

  useEffect(() => {
    let isCurrent: boolean = true;

    void loadFleetBaselineStatus({
      resourceType: props.resourceType,
      context: props.resourceContext,
      scopeAttributes: props.scopeAttributes,
      translator,
      allowFallbackWithoutSetup: true,
    })
      .then((loaded: FleetBaselineStatus | null) => {
        if (!isCurrent) {
          return;
        }
        setStatus(loaded);
        setHasLoaded(true);

        // Pre-select by default only when baseline rules are still missing.
        if (loaded && loaded.isFullyCovered) {
          if (isControlled && props.onEnabledChange) {
            props.onEnabledChange(false);
          } else {
            setLocalEnabled(false);
          }
        }
      })
      .catch(() => {
        if (isCurrent) {
          setHasLoaded(true);
        }
      });

    return () => {
      isCurrent = false;
    };
  }, [contextKey, recommendationsVersion]);

  const isEnabled: boolean =
    isControlled && props.isEnabled !== undefined
      ? props.isEnabled
      : localEnabled;

  const onCallPolicyIds: Array<ObjectID> =
    isControlled && props.onCallPolicyIds !== undefined
      ? props.onCallPolicyIds
      : localOnCallPolicyIds;

  const setEnabled: (next: boolean) => void = (next: boolean): void => {
    if (props.onEnabledChange) {
      props.onEnabledChange(next);
    } else {
      setLocalEnabled(next);
    }
  };

  const setOnCallPolicyIds: (ids: Array<ObjectID>) => void = (
    ids: Array<ObjectID>,
  ): void => {
    if (props.onOnCallPolicyIdsChange) {
      props.onOnCallPolicyIdsChange(ids);
    } else {
      setLocalOnCallPolicyIds(ids);
    }
  };

  const monitorCreateGate: PermissionGateResult = PermissionGate.check(
    new Monitor(),
    ModelAction.Create,
    { sentence: CREATE_MONITORS_LOCKED_SENTENCE },
  );
  const createLockReason: string | undefined =
    !monitorCreateGate.isAllowed && monitorCreateGate.disabledReason
      ? monitorCreateGate.disabledReason
      : undefined;

  if (!hasLoaded || !status || status.totalCount === 0) {
    return <></>;
  }

  // Calm confirmation once every baseline fleet rule is already active.
  if (status.isFullyCovered) {
    return (
      <div
        className="mt-6 flex flex-wrap items-center justify-between gap-2 rounded-lg border border-gray-200 bg-gray-50 px-4 py-3"
        data-testid="fleet-baseline-alerts-active"
      >
        <div className="flex flex-wrap items-center gap-2">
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
              "New resources are covered automatically.",
            )}
          </span>
        </div>
      </div>
    );
  }

  const missingTypes: Array<MonitorType> = status.missingRecommendations.map(
    (rec: MonitorRecommendation): MonitorType => {
      return rec.monitorType;
    },
  );
  const needsBillingConsent: boolean =
    !isControlled && isMonitorBatchConsentRequired(missingTypes);

  const handleEnableClick: () => Promise<void> = async (): Promise<void> => {
    if (createLockReason || isCreating) {
      return;
    }

    setActionError("");
    setLimitReached(null);

    if (needsBillingConsent && !hasAcknowledgedBilling) {
      setActionError(MONITOR_CONSENT_ERROR);
      return;
    }

    setIsCreating(true);

    try {
      if (
        missingTypes.some((monitorType: MonitorType): boolean => {
          return MonitorTypeHelper.isBilledAsActiveMonitor(monitorType);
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

      const finalProgress: MonitorRecommendationCreateProgress =
        await enableMissingFleetBaselineAlerts({
          resourceType: props.resourceType,
          context: props.resourceContext,
          scopeAttributes: props.scopeAttributes,
          onCallPolicyIds,
          translator,
          onProgress: (progress: MonitorRecommendationCreateProgress) => {
            setCreateProgress(progress);
          },
        });

      setCreateProgress(finalProgress);

      if (finalProgress.failedCount > 0) {
        setActionError(
          MonitorRecommendationCreateRunner.getSummaryText(finalProgress),
        );
      } else if (finalProgress.createdCount > 0) {
        props.onBaselineEnabled?.(finalProgress.createdCount);
      }

      const refreshed: FleetBaselineStatus | null =
        await loadFleetBaselineStatus({
          resourceType: props.resourceType,
          context: props.resourceContext,
          scopeAttributes: props.scopeAttributes,
          translator,
          allowFallbackWithoutSetup: true,
        });
      if (refreshed) {
        setStatus(refreshed);
      }
    } catch (err) {
      setActionError(API.getFriendlyMessage(err));
    }

    setIsCreating(false);
  };

  return (
    <div
      className="mt-6 rounded-lg border border-gray-200 bg-gray-50 p-4"
      data-testid="fleet-baseline-alerts-panel"
    >
      <div className="flex items-start justify-between gap-3">
        <div className="min-w-0 flex-1">
          <Toggle
            title={FLEET_BASELINE_TOGGLE_TITLE}
            description={FLEET_BASELINE_TOGGLE_DESCRIPTION}
            value={isEnabled}
            onChange={(value: boolean) => {
              setEnabled(value);
            }}
          />
        </div>
        <div className="flex-none">
          <Pill
            tone={PillTone.Neutral}
            size={PillSize.Small}
            isUserContent={true}
            text={translator.translatePlural(
              {
                one: "{{count}} fleet rule",
                other: "{{count}} fleet rules",
              },
              status.missingRecommendations.length,
            )}
          />
        </div>
      </div>

      {isEnabled ? (
        <div className="mt-4 space-y-4 border-t border-gray-200 pt-4">
          {limitReached ? (
            <ActiveMonitorLimitAlert status={limitReached} />
          ) : (
            <></>
          )}

          {actionError ? <ErrorMessage message={actionError} /> : <></>}

          {createProgress ? (
            <MonitorRecommendationCreateProgressPanel
              progress={createProgress}
            />
          ) : (
            <></>
          )}

          <div>
            <p className="mb-2 text-xs font-medium text-gray-600">
              {scopeDefinition
                ? translator.translateTemplate(
                    "Fleet-wide rules for {{fleetLabel}}:",
                    {
                      fleetLabel:
                        translator.translateText(scopeDefinition.fleetLabel) ||
                        scopeDefinition.fleetLabel,
                    },
                  )
                : translator.translateText("Included baseline rules:")}
            </p>
            <ul
              className="divide-y divide-gray-200 rounded-md border border-gray-200 bg-white"
              data-testid="fleet-baseline-rules-list"
            >
              {status.recommendations.map(
                (rec: MonitorRecommendation): ReactElement => {
                  const isAlreadyActive: boolean = status.coveredMonitorIds.has(
                    rec.recommendationId,
                  );

                  return (
                    <li
                      key={rec.recommendationId}
                      className="flex items-center justify-between gap-3 px-3 py-2 text-xs"
                    >
                      <div className="flex min-w-0 items-center gap-2">
                        <Icon
                          icon={
                            isAlreadyActive
                              ? IconProp.CheckCircle
                              : IconProp.Bell
                          }
                          className={`h-4 w-4 flex-none ${
                            isAlreadyActive
                              ? "text-emerald-600"
                              : "text-gray-500"
                          }`}
                        />
                        <span className="min-w-0 break-words font-medium text-gray-900">
                          <IsolatedText text={rec.name} />
                        </span>
                      </div>
                      <div className="flex-none">
                        {isAlreadyActive ? (
                          <Pill
                            tone={PillTone.Success}
                            size={PillSize.Small}
                            text="Active"
                          />
                        ) : (
                          <Pill
                            tone={
                              rec.severity === "Critical"
                                ? PillTone.Danger
                                : PillTone.Warning
                            }
                            size={PillSize.Small}
                            text={rec.severity}
                          />
                        )}
                      </div>
                    </li>
                  );
                },
              )}
            </ul>
          </div>

          <div>
            <FieldLabelElement
              title="On-Call Policy"
              description="Optional. Notify who is on call when any baseline rule fires."
            />
            <CriteriaRecordPicker
              modelType={OnCallDutyPolicy}
              ids={onCallPolicyIds}
              placeholder="Select On-Call Policies"
              dataTestId="fleet-baseline-onCallPolicyIds"
              onChange={(ids: Array<ObjectID>) => {
                setOnCallPolicyIds(ids);
              }}
            />
          </div>

          {needsBillingConsent ? (
            <MonitorBatchPayAsYouGoConsent
              monitorTypes={missingTypes}
              value={hasAcknowledgedBilling}
              onChange={(value: boolean) => {
                setHasAcknowledgedBilling(value);
              }}
            />
          ) : (
            <></>
          )}

          {!isControlled ? (
            <div className="flex flex-wrap items-center justify-between gap-2 pt-1">
              <span className="text-xs text-gray-500">
                {translator.translatePlural(
                  {
                    one: "Creates {{count}} fleet monitor — no per-resource duplicates.",
                    other:
                      "Creates {{count}} fleet monitors — no per-resource duplicates.",
                  },
                  status.missingRecommendations.length,
                )}
              </span>
              <Button
                title={translator.translatePlural(
                  {
                    one: "Enable {{count}} Baseline Alert",
                    other: "Enable {{count}} Baseline Alerts",
                  },
                  status.missingRecommendations.length,
                )}
                isTitleTranslated={true}
                icon={IconProp.Bell}
                buttonStyle={ButtonStyleType.NORMAL}
                buttonSize={ButtonSize.Small}
                isLoading={isCreating}
                disabled={
                  isCreating ||
                  Boolean(createLockReason) ||
                  Boolean(limitReached) ||
                  (needsBillingConsent && !hasAcknowledgedBilling)
                }
                tooltip={createLockReason}
                dataTestId="fleet-baseline-enable-button"
                onClick={() => {
                  void handleEnableClick();
                }}
              />
            </div>
          ) : (
            <></>
          )}
        </div>
      ) : (
        <></>
      )}
    </div>
  );
};

export default FleetBaselineAlertsPanel;
