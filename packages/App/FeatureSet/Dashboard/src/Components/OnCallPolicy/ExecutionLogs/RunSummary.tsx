import ObjectID from "Common/Types/ObjectID";
import OnCallDutyPolicyExecutionLog from "Common/Models/DatabaseModels/OnCallDutyPolicyExecutionLog";
import EmptyValue from "Common/UI/Components/Detail/EmptyValue";
import CardModelDetail from "Common/UI/Components/ModelDetail/CardModelDetail";
import FieldType from "Common/UI/Components/Types/FieldType";
import React, { FunctionComponent, ReactElement } from "react";
import UserElement from "../../User/User";
import RunPolicy, { RUN_POLICY_SELECT } from "./RunPolicy";
import RunStatus, { RUN_STATUS_SELECT } from "./RunStatus";
import RunTrigger, {
  RUN_FIRE_DRILL_SELECT,
  RUN_TRIGGER_SELECT,
} from "./RunTrigger";
import SummaryTime from "./SummaryTime";

/*
 * WHAT A RUN WAS ABOUT, AT THE TOP OF ITS OWN PAGE (#16336).
 *
 * A run's page was its timeline alone: who was paged and when, and nothing
 * of what they were paged for, or of which policy paged them. Whoever
 * opened it from a link had to go and find the run in the logs. It opens
 * with the same facts as the run's row there, drawn by the same pieces:
 * what triggered it and which policy ran, each a link; how it stands, since
 * when, and who acknowledged it.
 *
 * It has the room to say how the run ended as well, which a row keeps
 * behind View Status Message.
 */

export interface ComponentProps {
  executionLogId: ObjectID;
  // The run is read again whenever this changes.
  refresher: boolean;
}

const RunSummary: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  return (
    <CardModelDetail<OnCallDutyPolicyExecutionLog>
      name="On-Call > Execution Logs > Summary"
      // Its fields say what it is: a title over them would only repeat it.
      cardProps={{ isHeaderHidden: true }}
      isEditable={false}
      refresher={props.refresher}
      modelDetailProps={{
        modelType: OnCallDutyPolicyExecutionLog,
        id: "on-call-run-summary",
        modelId: props.executionLogId,
        showDetailsInNumberOfColumns: 4,
        selectMoreFields: {
          ...RUN_TRIGGER_SELECT,
          ...RUN_FIRE_DRILL_SELECT,
          ...RUN_POLICY_SELECT,
          ...RUN_STATUS_SELECT,
        },
        fields: [
          {
            field: {
              triggeredByIncident: RUN_TRIGGER_SELECT.triggeredByIncident,
            },
            title: "Triggered By",
            fieldType: FieldType.Element,
            colSpan: 2,
            getElement: (run: OnCallDutyPolicyExecutionLog): ReactElement => {
              return <RunTrigger run={run} />;
            },
          },
          {
            field: {
              onCallDutyPolicy: RUN_POLICY_SELECT.onCallDutyPolicy,
            },
            title: "On-Call Policy",
            fieldType: FieldType.Element,
            colSpan: 2,
            getElement: (run: OnCallDutyPolicyExecutionLog): ReactElement => {
              return <RunPolicy run={run} />;
            },
          },
          {
            field: {
              status: true,
            },
            title: "Status",
            fieldType: FieldType.Element,
            colSpan: 2,
            getElement: (run: OnCallDutyPolicyExecutionLog): ReactElement => {
              return <RunStatus run={run} isRunPage={true} />;
            },
          },
          {
            // When it was triggered, not a record's small print (RecordIdLineGuard).
            field: {
              createdAt: true,
            },
            title: "Triggered at",
            fieldType: FieldType.Element,
            getElement: (run: OnCallDutyPolicyExecutionLog): ReactElement => {
              return <SummaryTime at={run.createdAt} />;
            },
          },
          {
            field: {
              acknowledgedByUser: {
                name: true,
                email: true,
              },
            },
            title: "Acknowledged By",
            fieldType: FieldType.Element,
            getElement: (run: OnCallDutyPolicyExecutionLog): ReactElement => {
              return run.acknowledgedByUser ? (
                <UserElement user={run.acknowledgedByUser} />
              ) : (
                <EmptyValue />
              );
            },
          },
        ],
      }}
    />
  );
};

export default RunSummary;
