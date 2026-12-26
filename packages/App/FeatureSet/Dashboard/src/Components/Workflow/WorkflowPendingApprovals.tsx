import { CLOSED_LOOP_COPY } from "../AI/ClosedLoop/ClosedLoopOverviewCopy";
import PendingApprovalsCard from "../AI/ClosedLoop/PendingApprovalsCard";
import {
  PendingApprovals,
  decidePendingApproval,
  fetchWorkflowPendingApprovals,
} from "../AI/ClosedLoop/PendingApprovalsSource";
import { ClosedLoopPendingApprovalItem } from "Common/Types/AI/ClosedLoopOverview";
import { UnifiedApprovalDecisionAction } from "Common/Types/Approval/UnifiedApproval";
import ObjectID from "Common/Types/ObjectID";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import Card from "Common/UI/Components/Card/Card";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import API from "Common/UI/Utils/API/API";
import React, {
  FunctionComponent,
  MutableRefObject,
  ReactElement,
  useEffect,
  useRef,
  useState,
} from "react";

/*
 * WHAT A WORKFLOW'S RUNS WAIT FOR A PERSON TO APPROVE, above the list of
 * those runs: Open in OneUptime, in the message of a Request Approval step,
 * opens this page (#18296). Nothing is drawn while nothing waits.
 */

export interface ComponentProps {
  workflowId: ObjectID;
  // A decided request may send its run on: the list of runs is read again.
  onDecided: () => void;
}

const WorkflowPendingApprovals: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const [approvals, setApprovals] = useState<PendingApprovals | null>(null);
  const [loadError, setLoadError] = useState<string>("");
  const [decisionError, setDecisionError] = useState<string>("");
  const [decidingApprovalId, setDecidingApprovalId] = useState<string | null>(
    null,
  );

  // The latest read is the one shown.
  const requestRef: MutableRefObject<number> = useRef<number>(0);

  const load: () => Promise<void> = async (): Promise<void> => {
    const requestId: number = ++requestRef.current;
    let read: PendingApprovals | null = null;
    let failure: string = "";

    try {
      read = await fetchWorkflowPendingApprovals(props.workflowId);
    } catch (err) {
      failure = API.getFriendlyMessage(err);
    }

    if (requestId !== requestRef.current) {
      return;
    }

    setApprovals(read);
    setLoadError(failure);
  };

  useEffect(() => {
    setApprovals(null);
    setLoadError("");
    setDecisionError("");
    void load();
  }, [props.workflowId.toString()]);

  const decide: (
    item: ClosedLoopPendingApprovalItem,
    action: UnifiedApprovalDecisionAction,
  ) => Promise<void> = async (
    item: ClosedLoopPendingApprovalItem,
    action: UnifiedApprovalDecisionAction,
  ): Promise<void> => {
    setDecidingApprovalId(item.id);
    setDecisionError("");

    try {
      await decidePendingApproval(item, action);
      props.onDecided();
    } catch (err) {
      setDecisionError(API.getFriendlyMessage(err));
    }

    // After a refusal too: somebody else may have decided it.
    await load();
    setDecidingApprovalId(null);
  };

  return (
    <>
      {decisionError ? (
        <Alert
          type={AlertType.DANGER}
          title={decisionError}
          className="mb-5"
          onClose={() => {
            setDecisionError("");
          }}
          dataTestId="workflow-approval-decision-error"
        />
      ) : (
        <></>
      )}

      {loadError ? (
        <Card
          title={CLOSED_LOOP_COPY.pendingApprovalsTitle}
          description={CLOSED_LOOP_COPY.pendingApprovalsDescription}
        >
          <ErrorMessage
            message={loadError}
            onRefreshClick={() => {
              void load();
            }}
          />
        </Card>
      ) : (
        <></>
      )}

      {approvals && approvals.items.length > 0 ? (
        <PendingApprovalsCard
          items={approvals.items}
          totalCount={approvals.totalCount}
          decidingApprovalId={decidingApprovalId}
          isOnItsOwnPage={true}
          onDecide={(
            item: ClosedLoopPendingApprovalItem,
            action: UnifiedApprovalDecisionAction,
          ) => {
            void decide(item, action);
          }}
        />
      ) : (
        <></>
      )}
    </>
  );
};

export default WorkflowPendingApprovals;
