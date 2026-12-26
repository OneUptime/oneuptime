import {
  CLOSED_LOOP_COPY,
  CLOSED_LOOP_ENGINE_LABELS_COPY,
  CLOSED_LOOP_PENDING_APPROVALS_TEST_ID,
  CLOSED_LOOP_RISK_LABELS_COPY,
} from "./ClosedLoopOverviewCopy";
import AppLink from "../../AppLink/AppLink";
import { ClosedLoopPendingApprovalItem } from "Common/Types/AI/ClosedLoopOverview";
import Route from "Common/Types/API/Route";
import {
  UnifiedApprovalDecisionAction,
  UnifiedApprovalRiskLevel,
} from "Common/Types/Approval/UnifiedApproval";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
import DirectionArrow from "Common/UI/Components/DirectionArrow/DirectionArrow";
import Pill, { PillSize } from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * What waits for a person's approval, each with Approve and Dismiss, or with
 * why the reader may not decide it: every kind of a project's on the
 * Closed-Loop Overview, and one workflow's above its runs (#18296).
 */

export interface ComponentProps {
  items: Array<ClosedLoopPendingApprovalItem>;
  totalCount: number;
  decidingApprovalId?: string | null | undefined;
  /*
   * The page is the one of what asks: its kind, and the link that opens that
   * page, are left out.
   */
  isOnItsOwnPage?: boolean | undefined;
  onDecide: (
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

const PendingApprovalsCard: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  return (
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
              props.totalCount,
            )}
            dataTestId="closed-loop-pending-approvals-count"
          />
        }
      >
        <div className="divide-y divide-gray-200">
          {props.items.map(
            (item: ClosedLoopPendingApprovalItem): ReactElement => {
              const isDecidingThis: boolean =
                props.decidingApprovalId === item.id;
              const isAnyDeciding: boolean = Boolean(props.decidingApprovalId);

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
                      {props.isOnItsOwnPage ? (
                        <></>
                      ) : (
                        <Pill
                          size={PillSize.Small}
                          tone={PillTone.Neutral}
                          isDotHidden={true}
                          text={CLOSED_LOOP_ENGINE_LABELS_COPY[item.engine]}
                        />
                      )}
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
                      <p className="text-xs text-gray-600">{item.summary}</p>
                    ) : (
                      <></>
                    )}
                    {!item.canCurrentUserApprove && item.cannotApproveReason ? (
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
                            props.onDecide(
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
                              props.onDecide(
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
                    {item.deepLinkPath && !props.isOnItsOwnPage ? (
                      <AppLink
                        to={new Route(item.deepLinkPath)}
                        className="inline-flex items-center gap-1 text-sm font-medium text-indigo-600 hover:text-indigo-700"
                        dataTestId={`closed-loop-approval-open-${item.id}`}
                      >
                        <span>
                          {translator.translateText(CLOSED_LOOP_COPY.openLink)}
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
  );
};

export default PendingApprovalsCard;
