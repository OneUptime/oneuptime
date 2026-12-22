import {
  CLOSED_LOOP_AUTONOMY_LANES_TEST_ID,
  CLOSED_LOOP_COPY,
  CLOSED_LOOP_ENGINE_LABELS_COPY,
  CLOSED_LOOP_FUNNEL_TEST_ID,
  CLOSED_LOOP_LANE_LABELS_COPY,
  CLOSED_LOOP_LEVEL_LABELS,
  CLOSED_LOOP_MORE_SETTINGS_TEST_ID,
  CLOSED_LOOP_PENDING_APPROVALS_TEST_ID,
  CLOSED_LOOP_RISK_LABELS_COPY,
  RELATED_PAGES_PLACE,
  SAFETY_GUARDS_PLACE,
} from "./ClosedLoopOverviewCopy";
import AppLink from "../../AppLink/AppLink";
import { AutonomyTrustLevel } from "Common/Types/AI/AutonomyTrustLevel";
import {
  ClosedLoopAutonomyLaneSummary,
  ClosedLoopOverviewData,
  ClosedLoopPendingApprovalItem,
  ClosedLoopSandboxMode,
} from "Common/Types/AI/ClosedLoopOverview";
import CodeFixTaskType from "Common/Types/AI/CodeFixTaskType";
import Route from "Common/Types/API/Route";
import {
  UnifiedApprovalDecisionAction,
  UnifiedApprovalRiskLevel,
} from "Common/Types/Approval/UnifiedApproval";
import IconProp from "Common/Types/Icon/IconProp";
import AdvancedPageSection from "Common/UI/Components/AdvancedPageSection/AdvancedPageSection";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
import DirectionArrow from "Common/UI/Components/DirectionArrow/DirectionArrow";
import EmptyFigure from "Common/UI/Components/EmptyFigure/EmptyFigure";
import EmptyState, {
  EmptyStateSize,
} from "Common/UI/Components/EmptyState/EmptyState";
import {
  FoldedSectionItem,
  foldedSectionItem,
} from "Common/UI/Components/FoldedSection/FoldedSectionItem";
import Icon from "Common/UI/Components/Icon/Icon";
import InlineSeparator from "Common/UI/Components/InlineSeparator/InlineSeparator";
import Pill, { PillSize } from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import Toggle from "Common/UI/Components/Toggle/Toggle";
import {
  Translator,
  translatableTerm,
} from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";

interface FunnelStep {
  key: string;
  stepNumber: number;
  title: string;
  icon: IconProp;
  value: number | null;
  summary: ReactElement;
  linkLabel: string;
  linkTo: Route;
  testId: string;
}

interface RelatedLink {
  key: string;
  label: string;
  to: Route;
  icon: IconProp;
}

export interface ClosedLoopOverviewRoutes {
  insights: Route;
  codeTasks: Route;
  aiResults: Route;
  repositories: Route;
  insightsSettings: Route;
  projectAiSettings: Route;
  slos: Route;
}

export interface ComponentProps {
  data: ClosedLoopOverviewData;
  routes: ClosedLoopOverviewRoutes;
  updatingLaneTaskType?: CodeFixTaskType | null | undefined;
  decidingApprovalId?: string | null | undefined;
  actionError?: string | null | undefined;
  onDismissActionError?: (() => void) | undefined;
  onAdjustAutonomy: (
    lane: ClosedLoopAutonomyLaneSummary,
    targetLevel: AutonomyTrustLevel,
  ) => void;
  onDecideApproval: (
    item: ClosedLoopPendingApprovalItem,
    action: UnifiedApprovalDecisionAction,
  ) => void;
}

function getRiskTone(riskLevel: UnifiedApprovalRiskLevel): PillTone {
  switch (riskLevel) {
    case UnifiedApprovalRiskLevel.Critical:
    case UnifiedApprovalRiskLevel.High:
      return PillTone.Danger;
    case UnifiedApprovalRiskLevel.Medium:
      return PillTone.Warning;
    default:
      return PillTone.Info;
  }
}

function getTrustLevelTone(level: AutonomyTrustLevel): PillTone {
  switch (level) {
    case AutonomyTrustLevel.AutoMergeCanary:
      return PillTone.Success;
    case AutonomyTrustLevel.AutoPullRequestWithCiRepair:
      return PillTone.Info;
    case AutonomyTrustLevel.AutoPullRequest:
      return PillTone.Neutral;
    default:
      return PillTone.Paused;
  }
}

/*
 * What the project's Runners say of their sandboxes - or unknown when no
 * Runner said, or the overview could not read them (null), which is never
 * said to be Not configured (#13507).
 */
function getSandboxPill(mode: ClosedLoopSandboxMode | null): {
  tone: PillTone;
  label: string;
} {
  switch (mode) {
    case "isolated-container":
      return {
        tone: PillTone.Success,
        label: CLOSED_LOOP_COPY.sandboxIsolatedValue,
      };
    case "host":
      return {
        tone: PillTone.Warning,
        label: CLOSED_LOOP_COPY.sandboxHostValue,
      };
    case "unconfigured":
      return {
        tone: PillTone.Paused,
        label: CLOSED_LOOP_COPY.sandboxUnconfiguredValue,
      };
    default:
      return {
        tone: PillTone.Neutral,
        label: CLOSED_LOOP_COPY.sandboxUnknownValue,
      };
  }
}

/*
 * The project's AI switch: Enabled, Paused - or unknown when the overview
 * could not read it, which is never said to be Enabled (#13481).
 */
function getProjectAiPill(projectAiEnabled: boolean | null): {
  tone: PillTone;
  label: string;
} {
  if (projectAiEnabled === null) {
    return {
      tone: PillTone.Neutral,
      label: CLOSED_LOOP_COPY.projectAiUnknownValue,
    };
  }

  return projectAiEnabled
    ? { tone: PillTone.Success, label: CLOSED_LOOP_COPY.projectAiEnabledValue }
    : { tone: PillTone.Paused, label: CLOSED_LOOP_COPY.projectAiPausedValue };
}

const ClosedLoopOverviewView: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const { data, routes } = props;

  const hasPendingApprovals: boolean = data.pendingApprovals.length > 0;
  const sandboxPill: { tone: PillTone; label: string } = getSandboxPill(
    data.advancedSettings.sandboxMode,
  );
  const projectAiPill: { tone: PillTone; label: string } = getProjectAiPill(
    data.advancedSettings.projectAiEnabled,
  );

  const safetyGuardActiveNote: string | undefined = !data.advancedSettings
    .sloDeploymentsAllowed
    ? translator.translatePlural(
        CLOSED_LOOP_COPY.sloFrozenCount,
        data.advancedSettings.frozenSloCount,
      )
    : data.advancedSettings.projectAutoMergeOptIn
      ? translator.translatePlural(
          CLOSED_LOOP_COPY.autoMergeOptInOnCount,
          data.advancedSettings.optedInTaskTypes.length,
        )
      : undefined;

  const moreSettingsItems: Array<FoldedSectionItem> = [
    foldedSectionItem(CLOSED_LOOP_COPY.safetyGuardsTitle, {
      key: SAFETY_GUARDS_PLACE,
      isSet: Boolean(safetyGuardActiveNote),
      value: safetyGuardActiveNote,
    }),
    foldedSectionItem(CLOSED_LOOP_COPY.relatedPagesTitle, {
      key: RELATED_PAGES_PLACE,
      isSet: false,
    }),
  ];

  const funnelSteps: Array<FunnelStep> = [
    {
      key: "detected",
      stepNumber: 1,
      title: CLOSED_LOOP_COPY.stepDetectedTitle,
      icon: IconProp.LightBulb,
      value: data.funnel.detected,
      summary: (
        <p className="text-xs text-gray-600">
          {translator.translateTemplate(
            CLOSED_LOOP_COPY.detectedWindowTemplate,
            {
              days: translator.formatNumber(data.funnel.windowDays),
            },
          )}
        </p>
      ),
      linkLabel: CLOSED_LOOP_COPY.openInsightsLink,
      linkTo: routes.insights,
      testId: "closed-loop-funnel-detected",
    },
    {
      key: "fixed",
      stepNumber: 2,
      title: CLOSED_LOOP_COPY.stepFixedTitle,
      icon: IconProp.Code,
      value: data.funnel.fixed,
      summary: (
        <p className="text-xs text-gray-600">
          {data.funnel.openFixes !== null && data.funnel.openFixes > 0
            ? translator.translatePlural(
                CLOSED_LOOP_COPY.openFixPullRequests,
                data.funnel.openFixes,
              )
            : translator.translateText(CLOSED_LOOP_COPY.fixedMergedSummary)}
        </p>
      ),
      linkLabel: CLOSED_LOOP_COPY.openCodeTasksLink,
      linkTo: routes.codeTasks,
      testId: "closed-loop-funnel-fixed",
    },
    {
      key: "verified",
      stepNumber: 3,
      title: CLOSED_LOOP_COPY.stepVerifiedTitle,
      icon: IconProp.CheckCircle,
      value: data.funnel.verifiedInProduction,
      summary:
        data.funnel.verificationRatePercent !== null ? (
          <div className="flex flex-wrap items-center gap-2">
            <Pill
              size={PillSize.Small}
              tone={
                (data.funnel.regressedInProduction ?? 0) > 0
                  ? PillTone.Warning
                  : PillTone.Success
              }
              isDotHidden={true}
              isUserContent={true}
              text={translator.translateTemplate(
                CLOSED_LOOP_COPY.verifiedRateTemplate,
                {
                  rate: translator.formatNumber(
                    data.funnel.verificationRatePercent,
                  ),
                },
              )}
              dataTestId="closed-loop-verification-rate-pill"
            />
            {(data.funnel.regressedInProduction ?? 0) > 0 ? (
              <span className="text-xs text-gray-600">
                {translator.translatePlural(
                  CLOSED_LOOP_COPY.regressedCount,
                  data.funnel.regressedInProduction!,
                )}
              </span>
            ) : (
              <></>
            )}
          </div>
        ) : (
          <p className="text-xs text-gray-600">
            {translator.translateText(CLOSED_LOOP_COPY.waitingForVerdicts)}
          </p>
        ),
      linkLabel: CLOSED_LOOP_COPY.openAiResultsLink,
      linkTo: routes.aiResults,
      testId: "closed-loop-funnel-verified",
    },
    {
      key: "lessons",
      stepNumber: 4,
      title: CLOSED_LOOP_COPY.stepLessonsTitle,
      icon: IconProp.BookOpen,
      value: data.funnel.lessonsLearned,
      summary: (
        <p className="text-xs text-gray-600">
          {translator.translateText(CLOSED_LOOP_COPY.lessonsSummary)}
        </p>
      ),
      linkLabel: CLOSED_LOOP_COPY.openRepositoriesLink,
      linkTo: routes.repositories,
      testId: "closed-loop-funnel-lessons",
    },
  ];

  const relatedLinks: Array<RelatedLink> = [
    {
      key: "insights-settings",
      label: CLOSED_LOOP_COPY.relatedInsightsSettingsLink,
      to: routes.insightsSettings,
      icon: IconProp.LightBulb,
    },
    {
      key: "project-ai-settings",
      label: CLOSED_LOOP_COPY.relatedProjectAiSettingsLink,
      to: routes.projectAiSettings,
      icon: IconProp.Sparkles,
    },
    {
      key: "code-repositories",
      label: CLOSED_LOOP_COPY.relatedCodeRepositoriesLink,
      to: routes.repositories,
      icon: IconProp.Code,
    },
    {
      key: "slos",
      label: CLOSED_LOOP_COPY.relatedSlosLink,
      to: routes.slos,
      icon: IconProp.ShieldCheck,
    },
    {
      key: "ai-results",
      label: CLOSED_LOOP_COPY.relatedAiResultsLink,
      to: routes.aiResults,
      icon: IconProp.ArrowTrendingUp,
    },
  ];

  return (
    <div className="space-y-5" data-testid="closed-loop-overview-view">
      {props.actionError ? (
        <Alert
          type={AlertType.DANGER}
          title={props.actionError}
          {...(props.onDismissActionError
            ? { onClose: props.onDismissActionError }
            : {})}
          dataTestId="closed-loop-action-error"
        />
      ) : (
        <></>
      )}

      {data.degradedSources.length > 0 ? (
        <Alert
          type={AlertType.WARNING}
          title={CLOSED_LOOP_COPY.partialDataNotice}
          dataTestId="closed-loop-degraded-notice"
        />
      ) : (
        <></>
      )}

      {/* 1. Pending Unified Approvals Strip — shown ONLY when action is needed. */}
      {hasPendingApprovals ? (
        <div data-testid={CLOSED_LOOP_PENDING_APPROVALS_TEST_ID}>
          <Card
            title={CLOSED_LOOP_COPY.pendingApprovalsTitle}
            description={CLOSED_LOOP_COPY.pendingApprovalsDescription}
            rightElement={
              <Pill
                tone={PillTone.Warning}
                isDotHidden={true}
                isUserContent={true}
                text={translator.translatePlural(
                  CLOSED_LOOP_COPY.pendingApprovalsCount,
                  data.pendingApprovalsTotalCount,
                )}
                dataTestId="closed-loop-pending-approvals-count"
              />
            }
          >
            <div className="divide-y divide-gray-200">
              {data.pendingApprovals.map(
                (item: ClosedLoopPendingApprovalItem): ReactElement => {
                  const isDecidingThis: boolean =
                    props.decidingApprovalId === item.id;
                  const isAnyDeciding: boolean = Boolean(
                    props.decidingApprovalId,
                  );

                  return (
                    <div
                      key={item.id}
                      className="flex flex-col gap-3 py-3 first:pt-0 last:pb-0 sm:flex-row sm:items-center sm:justify-between"
                      data-testid={`closed-loop-approval-item-${item.id}`}
                    >
                      <div className="min-w-0 flex-1 space-y-1">
                        <div className="flex flex-wrap items-center gap-2">
                          <Pill
                            size={PillSize.Small}
                            tone={getRiskTone(item.riskLevel)}
                            text={CLOSED_LOOP_RISK_LABELS_COPY[item.riskLevel]}
                          />
                          <Pill
                            size={PillSize.Small}
                            tone={PillTone.Neutral}
                            isDotHidden={true}
                            text={CLOSED_LOOP_ENGINE_LABELS_COPY[item.engine]}
                          />
                          {item.requiredApprovals > 1 ? (
                            <Pill
                              size={PillSize.Small}
                              tone={PillTone.Info}
                              isDotHidden={true}
                              isUserContent={true}
                              text={translator.translateTemplate(
                                CLOSED_LOOP_COPY.approvalsProgressTemplate,
                                {
                                  received: translator.formatNumber(
                                    item.receivedApprovals,
                                  ),
                                  required: translator.formatNumber(
                                    item.requiredApprovals,
                                  ),
                                },
                              )}
                            />
                          ) : (
                            <></>
                          )}
                        </div>
                        <p className="text-sm font-medium text-gray-900">
                          {item.title}
                        </p>
                        {item.summary && item.summary !== item.title ? (
                          <p className="text-xs text-gray-600">
                            {item.summary}
                          </p>
                        ) : (
                          <></>
                        )}
                        {!item.canCurrentUserApprove &&
                        item.cannotApproveReason ? (
                          <p className="text-xs text-gray-500">
                            {item.cannotApproveReason}
                          </p>
                        ) : (
                          <></>
                        )}
                      </div>

                      <div className="flex flex-wrap items-center gap-2 sm:shrink-0">
                        {item.canCurrentUserApprove ? (
                          <>
                            <Button
                              title={CLOSED_LOOP_COPY.approveButton}
                              buttonStyle={ButtonStyleType.SUCCESS_OUTLINE}
                              buttonSize={ButtonSize.Small}
                              isLoading={isDecidingThis}
                              disabled={isAnyDeciding}
                              onClick={() => {
                                props.onDecideApproval(
                                  item,
                                  UnifiedApprovalDecisionAction.Approve,
                                );
                              }}
                              dataTestId={`closed-loop-approve-${item.id}`}
                            />
                            {!item.requiresDismissReason ? (
                              <Button
                                title={CLOSED_LOOP_COPY.dismissButton}
                                buttonStyle={ButtonStyleType.OUTLINE}
                                buttonSize={ButtonSize.Small}
                                disabled={isAnyDeciding}
                                onClick={() => {
                                  props.onDecideApproval(
                                    item,
                                    UnifiedApprovalDecisionAction.Dismiss,
                                  );
                                }}
                                dataTestId={`closed-loop-dismiss-${item.id}`}
                              />
                            ) : (
                              <></>
                            )}
                          </>
                        ) : (
                          <></>
                        )}
                        {item.deepLinkPath ? (
                          <AppLink
                            to={new Route(item.deepLinkPath)}
                            className="inline-flex items-center gap-1 text-sm font-medium text-indigo-600 hover:text-indigo-700"
                            dataTestId={`closed-loop-approval-open-${item.id}`}
                          >
                            <span>
                              {translator.translateText(
                                CLOSED_LOOP_COPY.openLink,
                              )}
                            </span>
                            <DirectionArrow isDecorative={true} />
                          </AppLink>
                        ) : (
                          <></>
                        )}
                      </div>
                    </div>
                  );
                },
              )}
            </div>
          </Card>
        </div>
      ) : (
        <></>
      )}

      {/* 2. Live Closed-Loop Funnel: Detected -> Fixed -> Verified -> Lessons Learned */}
      <div data-testid={CLOSED_LOOP_FUNNEL_TEST_ID}>
        <Card
          title={CLOSED_LOOP_COPY.funnelTitle}
          description={CLOSED_LOOP_COPY.funnelDescription}
        >
          <div className="grid grid-cols-1 gap-4 sm:grid-cols-2 lg:grid-cols-4">
            {funnelSteps.map((step: FunnelStep): ReactElement => {
              return (
                <div
                  key={step.key}
                  className="flex flex-col justify-between rounded-lg border border-gray-200 bg-gray-50/50 p-4"
                  data-testid={step.testId}
                >
                  <div>
                    <div className="flex items-center justify-between gap-2">
                      <span className="text-xs font-medium text-gray-500">
                        {translator.translateTemplate(
                          CLOSED_LOOP_COPY.stepLabelTemplate,
                          {
                            number: translator.formatNumber(step.stepNumber),
                          },
                        )}
                      </span>
                      <Icon
                        icon={step.icon}
                        className="h-4 w-4 text-gray-500"
                      />
                    </div>
                    <h3 className="mt-1 text-sm font-semibold text-gray-900">
                      {translator.translateText(step.title)}
                    </h3>
                    <div
                      className="mt-2 text-2xl font-semibold text-gray-900"
                      data-testid={`${step.testId}-count`}
                    >
                      {step.value !== null ? (
                        translator.formatNumber(step.value)
                      ) : (
                        <EmptyFigure
                          screenReaderText={
                            CLOSED_LOOP_COPY.noAccessFigureWords
                          }
                        />
                      )}
                    </div>
                    <div className="mt-2">{step.summary}</div>
                  </div>

                  <div className="mt-4 pt-3 border-t border-gray-200">
                    <AppLink
                      to={step.linkTo}
                      className="inline-flex items-center gap-1 text-xs font-medium text-indigo-600 hover:text-indigo-700"
                      dataTestId={`${step.testId}-link`}
                    >
                      <span>{translator.translateText(step.linkLabel)}</span>
                      <DirectionArrow isDecorative={true} />
                    </AppLink>
                  </div>
                </div>
              );
            })}
          </div>
        </Card>
      </div>

      {/* 3. Per-Lane Earned Autonomy Badges & Safe In-Bounds Controls */}
      <div data-testid={CLOSED_LOOP_AUTONOMY_LANES_TEST_ID}>
        <Card
          title={CLOSED_LOOP_COPY.autonomyTitle}
          description={CLOSED_LOOP_COPY.autonomyDescription}
        >
          {data.autonomyLanes.length === 0 ? (
            <EmptyState
              id="closed-loop-autonomy-empty"
              size={EmptyStateSize.Inline}
              icon={IconProp.ShieldCheck}
              title={CLOSED_LOOP_COPY.noLanesYetTitle}
              description={CLOSED_LOOP_COPY.noLanesYetDescription}
            />
          ) : (
            <div className="divide-y divide-gray-200">
              {data.autonomyLanes.map(
                (lane: ClosedLoopAutonomyLaneSummary): ReactElement => {
                  const isUpdating: boolean =
                    props.updatingLaneTaskType === lane.taskType;
                  const isAnyUpdating: boolean = Boolean(
                    props.updatingLaneTaskType,
                  );
                  const laneTitle: string =
                    CLOSED_LOOP_LANE_LABELS_COPY[lane.taskType] || lane.label;
                  const progressRatio: number =
                    lane.requirementsTotal > 0
                      ? Math.min(
                          100,
                          Math.round(
                            (lane.requirementsMet / lane.requirementsTotal) *
                              100,
                          ),
                        )
                      : 0;
                  const canShowAutoMergeToggle: boolean =
                    lane.earnedLevel === AutonomyTrustLevel.AutoMergeCanary &&
                    lane.isAllowlisted;

                  const tightenTooltip: string | undefined =
                    !data.canManageAutonomy
                      ? CLOSED_LOOP_COPY.cannotManageTooltip
                      : !lane.canTighten
                        ? CLOSED_LOOP_COPY.cannotTightenTooltip
                        : undefined;

                  const loosenTooltip: string | undefined =
                    !data.canManageAutonomy
                      ? CLOSED_LOOP_COPY.cannotManageTooltip
                      : lane.isDemoted
                        ? CLOSED_LOOP_COPY.cannotLoosenDemotedTooltip
                        : !lane.canLoosen
                          ? CLOSED_LOOP_COPY.cannotLoosenNotEarnedTooltip
                          : undefined;

                  const autoMergeTooltip: string | undefined =
                    !data.canManageAutonomy
                      ? CLOSED_LOOP_COPY.cannotManageTooltip
                      : lane.isDemoted
                        ? CLOSED_LOOP_COPY.cannotLoosenDemotedTooltip
                        : undefined;

                  return (
                    <div
                      key={lane.taskType}
                      className="flex flex-col gap-4 py-4 first:pt-0 last:pb-0 lg:flex-row lg:items-center lg:justify-between"
                      data-testid={`closed-loop-lane-${lane.taskType}`}
                    >
                      <div className="min-w-0 flex-1 space-y-2">
                        <div className="flex flex-wrap items-center gap-2">
                          <h3 className="text-sm font-semibold text-gray-900">
                            {translator.translateText(laneTitle)}
                          </h3>
                          <Pill
                            size={PillSize.Small}
                            tone={getTrustLevelTone(lane.activeLevel)}
                            text={CLOSED_LOOP_LEVEL_LABELS[lane.activeLevel]}
                            dataTestId={`closed-loop-lane-level-${lane.taskType}`}
                          />
                          {lane.isDemoted ? (
                            <Pill
                              size={PillSize.Small}
                              tone={PillTone.Danger}
                              text={CLOSED_LOOP_COPY.demotedBadge}
                              dataTestId={`closed-loop-lane-demoted-pill-${lane.taskType}`}
                            />
                          ) : (
                            <></>
                          )}
                          {!lane.isDemoted &&
                          lane.activeLevel < lane.earnedLevel ? (
                            <Pill
                              size={PillSize.Small}
                              tone={PillTone.Paused}
                              isDotHidden={true}
                              text={CLOSED_LOOP_COPY.cappedBadge}
                            />
                          ) : (
                            <></>
                          )}
                        </div>

                        <div className="flex flex-wrap items-center gap-x-3 gap-y-1 text-xs text-gray-600">
                          <span
                            data-testid={`closed-loop-lane-streak-${lane.taskType}`}
                          >
                            {translator.translatePlural(
                              CLOSED_LOOP_COPY.verifiedStreakCount,
                              lane.verifiedStreak,
                            )}
                          </span>
                          <span aria-hidden="true">
                            <InlineSeparator markOnly />
                          </span>
                          <span>
                            {translator.translatePlural(
                              CLOSED_LOOP_COPY.samplePullRequestsCount,
                              lane.sampleCount,
                            )}
                          </span>
                          {lane.verifiedRatePercent !== null ? (
                            <>
                              <span aria-hidden="true">
                                <InlineSeparator markOnly />
                              </span>
                              <span>
                                {translator.translateTemplate(
                                  CLOSED_LOOP_COPY.laneVerifiedRateTemplate,
                                  {
                                    rate: translator.formatNumber(
                                      lane.verifiedRatePercent,
                                    ),
                                  },
                                )}
                              </span>
                            </>
                          ) : (
                            <></>
                          )}
                        </div>

                        {lane.isDemoted && lane.demotionReason ? (
                          <p
                            className="text-xs text-red-700"
                            data-testid={`closed-loop-lane-demotion-${lane.taskType}`}
                          >
                            {lane.demotionReason}
                          </p>
                        ) : lane.nextLevel !== null ? (
                          <div className="max-w-md space-y-1">
                            <p className="text-xs text-gray-600">
                              {translator.translateTemplate(
                                CLOSED_LOOP_COPY.nextLevelProgressTemplate,
                                {
                                  level: translatableTerm(
                                    CLOSED_LOOP_LEVEL_LABELS[lane.nextLevel],
                                  ),
                                  met: translator.formatNumber(
                                    lane.requirementsMet,
                                  ),
                                  total: translator.formatNumber(
                                    lane.requirementsTotal,
                                  ),
                                },
                              )}
                            </p>
                            <div
                              className="h-1.5 w-full overflow-hidden rounded-full bg-gray-200"
                              aria-hidden="true"
                            >
                              <div
                                className="h-full bg-indigo-600"
                                style={{ width: `${progressRatio}%` }}
                              />
                            </div>
                            {lane.nextLevelSummary ? (
                              <p className="text-xs text-gray-500">
                                {lane.nextLevelSummary}
                              </p>
                            ) : (
                              <></>
                            )}
                          </div>
                        ) : (
                          <p className="text-xs text-emerald-700">
                            {translator.translateText(
                              CLOSED_LOOP_COPY.topLevelEarnedNote,
                            )}
                          </p>
                        )}
                      </div>

                      <div className="flex flex-wrap items-center justify-end gap-3 self-end lg:shrink-0 lg:self-auto">
                        {canShowAutoMergeToggle ? (
                          <Toggle
                            title={CLOSED_LOOP_COPY.autoMergeToggleTitle}
                            value={lane.isOptedIn}
                            disabled={
                              !data.canManageAutonomy ||
                              lane.isDemoted ||
                              isAnyUpdating
                            }
                            tooltip={autoMergeTooltip}
                            onChange={(checked: boolean): void => {
                              props.onAdjustAutonomy(
                                lane,
                                checked
                                  ? AutonomyTrustLevel.AutoMergeCanary
                                  : AutonomyTrustLevel.AutoPullRequestWithCiRepair,
                              );
                            }}
                            dataTestId={`closed-loop-auto-merge-toggle-${lane.taskType}`}
                          />
                        ) : (
                          <></>
                        )}

                        <div className="flex items-center gap-2">
                          <Button
                            title={CLOSED_LOOP_COPY.tightenButton}
                            buttonStyle={ButtonStyleType.OUTLINE}
                            buttonSize={ButtonSize.Small}
                            disabled={!lane.canTighten || isAnyUpdating}
                            isLoading={isUpdating}
                            tooltip={tightenTooltip}
                            onClick={() => {
                              const nextLevel: AutonomyTrustLevel = Math.max(
                                AutonomyTrustLevel.Manual,
                                lane.activeLevel - 1,
                              ) as AutonomyTrustLevel;
                              props.onAdjustAutonomy(lane, nextLevel);
                            }}
                            dataTestId={`closed-loop-tighten-${lane.taskType}`}
                          />
                          <Button
                            title={CLOSED_LOOP_COPY.loosenButton}
                            buttonStyle={ButtonStyleType.OUTLINE}
                            buttonSize={ButtonSize.Small}
                            disabled={!lane.canLoosen || isAnyUpdating}
                            tooltip={loosenTooltip}
                            onClick={() => {
                              const nextLevel: AutonomyTrustLevel = Math.min(
                                lane.earnedLevel,
                                lane.activeLevel + 1,
                              ) as AutonomyTrustLevel;
                              props.onAdjustAutonomy(lane, nextLevel);
                            }}
                            dataTestId={`closed-loop-loosen-${lane.taskType}`}
                          />
                        </div>
                      </div>
                    </div>
                  );
                },
              )}
            </div>
          )}
        </Card>
      </div>

      {/* 4. More settings — folded by default so nobody faces choice paralysis */}
      <AdvancedPageSection
        description={CLOSED_LOOP_COPY.moreSettingsDescription}
        items={moreSettingsItems}
        dataTestId={CLOSED_LOOP_MORE_SETTINGS_TEST_ID}
      >
        <Card
          id={SAFETY_GUARDS_PLACE}
          title={CLOSED_LOOP_COPY.safetyGuardsTitle}
          description={CLOSED_LOOP_COPY.safetyGuardsDescription}
        >
          <dl className="grid grid-cols-1 gap-4 sm:grid-cols-2 lg:grid-cols-3">
            <div className="space-y-1">
              <dt className="text-xs font-medium text-gray-500">
                {translator.translateText(CLOSED_LOOP_COPY.projectAiLabel)}
              </dt>
              <dd>
                <Pill
                  size={PillSize.Small}
                  tone={projectAiPill.tone}
                  text={projectAiPill.label}
                  dataTestId="closed-loop-project-ai-pill"
                />
              </dd>
            </div>

            <div className="space-y-1">
              <dt className="text-xs font-medium text-gray-500">
                {translator.translateText(CLOSED_LOOP_COPY.autoMergeOptInLabel)}
              </dt>
              <dd>
                <Pill
                  size={PillSize.Small}
                  tone={
                    data.advancedSettings.projectAutoMergeOptIn
                      ? PillTone.Success
                      : PillTone.Paused
                  }
                  isUserContent={true}
                  text={
                    data.advancedSettings.projectAutoMergeOptIn
                      ? translator.translatePlural(
                          CLOSED_LOOP_COPY.autoMergeOptInOnCount,
                          data.advancedSettings.optedInTaskTypes.length,
                        )
                      : translator.translateText(
                          CLOSED_LOOP_COPY.autoMergeOptInOffValue,
                        ) || CLOSED_LOOP_COPY.autoMergeOptInOffValue
                  }
                />
              </dd>
            </div>

            <div className="space-y-1">
              <dt className="text-xs font-medium text-gray-500">
                {translator.translateText(CLOSED_LOOP_COPY.sloGateLabel)}
              </dt>
              <dd>
                <Pill
                  size={PillSize.Small}
                  tone={
                    data.advancedSettings.sloDeploymentsAllowed
                      ? PillTone.Success
                      : PillTone.Danger
                  }
                  isUserContent={true}
                  text={
                    data.advancedSettings.sloDeploymentsAllowed
                      ? translator.translateText(
                          CLOSED_LOOP_COPY.sloDeploymentsAllowedValue,
                        ) || CLOSED_LOOP_COPY.sloDeploymentsAllowedValue
                      : translator.translatePlural(
                          CLOSED_LOOP_COPY.sloFrozenCount,
                          data.advancedSettings.frozenSloCount,
                        )
                  }
                  dataTestId="closed-loop-slo-gate-pill"
                />
              </dd>
            </div>

            <div className="space-y-1">
              <dt className="text-xs font-medium text-gray-500">
                {translator.translateText(CLOSED_LOOP_COPY.policyRulesLabel)}
              </dt>
              <dd
                className="text-sm font-medium text-gray-900"
                data-testid="closed-loop-policy-rules"
              >
                {/* Rules that could not be counted are unknown, never none (#13507). */}
                {data.advancedSettings.activePolicyRuleCount === null
                  ? translator.translateText(
                      CLOSED_LOOP_COPY.policyRulesUnknownValue,
                    )
                  : translator.translatePlural(
                      CLOSED_LOOP_COPY.policyRulesCount,
                      data.advancedSettings.activePolicyRuleCount,
                    )}
              </dd>
            </div>

            <div className="space-y-1">
              <dt className="text-xs font-medium text-gray-500">
                {translator.translateText(
                  CLOSED_LOOP_COPY.productionReviewsLabel,
                )}
              </dt>
              <dd className="text-sm font-medium text-gray-900">
                {translator.translateTemplate(
                  CLOSED_LOOP_COPY.productionReviewsCoverageTemplate,
                  {
                    enabled: translator.formatNumber(
                      data.advancedSettings
                        .productionReviewEnabledRepositoryCount,
                    ),
                    total: translator.formatNumber(
                      data.advancedSettings.connectedRepositoryCount,
                    ),
                  },
                )}
              </dd>
            </div>

            <div className="space-y-1">
              <dt className="text-xs font-medium text-gray-500">
                {translator.translateText(CLOSED_LOOP_COPY.sandboxLabel)}
              </dt>
              <dd className="flex flex-wrap items-center gap-2">
                <Pill
                  size={PillSize.Small}
                  tone={sandboxPill.tone}
                  text={sandboxPill.label}
                  dataTestId="closed-loop-sandbox-pill"
                />
                {data.advancedSettings.sandboxRuntimeLabel &&
                data.advancedSettings.sandboxMode === "isolated-container" ? (
                  <span className="text-xs text-gray-600">
                    {data.advancedSettings.sandboxRuntimeLabel}
                  </span>
                ) : (
                  <></>
                )}
              </dd>
            </div>
          </dl>
        </Card>

        <Card
          id={RELATED_PAGES_PLACE}
          title={CLOSED_LOOP_COPY.relatedPagesTitle}
          description={CLOSED_LOOP_COPY.relatedPagesDescription}
        >
          <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-3">
            {relatedLinks.map((link: RelatedLink): ReactElement => {
              return (
                <AppLink
                  key={link.key}
                  to={link.to}
                  className="flex items-center justify-between gap-2 rounded-lg border border-gray-200 px-3 py-2.5 text-sm font-medium text-gray-900 hover:border-indigo-300 hover:text-indigo-700"
                  dataTestId={`closed-loop-related-link-${link.key}`}
                >
                  <span className="inline-flex items-center gap-2">
                    <Icon icon={link.icon} className="h-4 w-4 text-gray-500" />
                    <span>{translator.translateText(link.label)}</span>
                  </span>
                  <DirectionArrow isDecorative={true} />
                </AppLink>
              );
            })}
          </div>
        </Card>
      </AdvancedPageSection>
    </div>
  );
};

export default ClosedLoopOverviewView;
