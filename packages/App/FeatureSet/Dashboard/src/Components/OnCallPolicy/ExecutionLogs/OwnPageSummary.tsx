import ObjectID from "Common/Types/ObjectID";
import UserOnCallLog from "Common/Models/DatabaseModels/UserOnCallLog";
import CardModelDetail from "Common/UI/Components/ModelDetail/CardModelDetail";
import FieldType from "Common/UI/Components/Types/FieldType";
import React, { FunctionComponent, ReactElement } from "react";
import {
  OWN_PAGE_SELECT,
  OwnPageEscalationRule,
  OwnPagePolicy,
  OwnPageStatus,
} from "./OwnPageCells";
import RunTrigger, { RUN_TRIGGER_SELECT } from "./RunTrigger";
import SummaryTime from "./SummaryTime";

/*
 * WHAT YOU WERE PAGED ABOUT, at the top of one of your own pages' timeline
 * (User Settings > On-Call Logs): what a run's own page says of a run
 * (RunSummary, #16336), of the page it sent you - what triggered it, which
 * policy and escalation rule paged you, when, and when you acknowledged it.
 */
export interface ComponentProps {
  userOnCallLogId: ObjectID;
  // The page is read again whenever this changes.
  refresher: boolean;
}

const OwnPageSummary: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  return (
    <CardModelDetail<UserOnCallLog>
      name="User Settings > On-Call Logs > Summary"
      // Its fields say what it is: a title over them would only repeat it.
      cardProps={{ isHeaderHidden: true }}
      isEditable={false}
      refresher={props.refresher}
      modelDetailProps={{
        modelType: UserOnCallLog,
        id: "own-on-call-page-summary",
        modelId: props.userOnCallLogId,
        showDetailsInNumberOfColumns: 4,
        selectMoreFields: {
          ...RUN_TRIGGER_SELECT,
          ...OWN_PAGE_SELECT,
        },
        fields: [
          {
            field: {
              triggeredByIncident: RUN_TRIGGER_SELECT.triggeredByIncident,
            },
            title: "Triggered By",
            fieldType: FieldType.Element,
            colSpan: 2,
            getElement: (page: UserOnCallLog): ReactElement => {
              return <RunTrigger run={page} />;
            },
          },
          {
            field: {
              onCallDutyPolicy: OWN_PAGE_SELECT.onCallDutyPolicy,
            },
            title: "On-Call Policy",
            fieldType: FieldType.Element,
            colSpan: 2,
            getElement: (page: UserOnCallLog): ReactElement => {
              return <OwnPagePolicy page={page} />;
            },
          },
          {
            field: {
              onCallDutyPolicyEscalationRule:
                OWN_PAGE_SELECT.onCallDutyPolicyEscalationRule,
            },
            title: "Escalation Rule",
            fieldType: FieldType.Element,
            getElement: (page: UserOnCallLog): ReactElement => {
              return <OwnPageEscalationRule page={page} />;
            },
          },
          {
            field: {
              status: true,
            },
            title: "Status",
            fieldType: FieldType.Element,
            getElement: (page: UserOnCallLog): ReactElement => {
              return <OwnPageStatus page={page} />;
            },
          },
          {
            // When you were paged, not a record's small print (RecordIdLineGuard).
            field: {
              createdAt: true,
            },
            title: "Paged At",
            fieldType: FieldType.Element,
            getElement: (page: UserOnCallLog): ReactElement => {
              return <SummaryTime at={page.createdAt} />;
            },
          },
          {
            field: {
              acknowledgedAt: true,
            },
            title: "Acknowledged At",
            fieldType: FieldType.Element,
            getElement: (page: UserOnCallLog): ReactElement => {
              return <SummaryTime at={page.acknowledgedAt} />;
            },
          },
        ],
      }}
    />
  );
};

export default OwnPageSummary;
