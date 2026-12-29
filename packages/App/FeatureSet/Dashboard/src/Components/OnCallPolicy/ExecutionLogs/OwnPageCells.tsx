import Select from "Common/Types/BaseDatabase/Select";
import { Green, Red, Yellow } from "Common/Types/BrandColors";
import Color from "Common/Types/Color";
import { isOnCallDirectPage } from "Common/Types/OnCallDutyPolicy/OnCallDirectPage";
import { isOnCallTestPage } from "Common/Types/OnCallDutyPolicy/OnCallTestPage";
import UserNotificationExecutionStatus from "Common/Types/UserNotification/UserNotificationExecutionStatus";
import UserOnCallLog from "Common/Models/DatabaseModels/UserOnCallLog";
import Pill from "Common/UI/Components/Pill/Pill";
import TableEmptyValue from "Common/UI/Components/Table/TableEmptyValue";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";
import EscalationRuleView from "../EscalationRule/EscalationRule";
import { DELETED_ESCALATION_RULE_LABEL } from "./ExecutionLogsTimelineTable";
import { USER_ON_CALL_LOG_STATUS_LABELS } from "./OnCallLogStatusLabels";
import { ON_CALL_LOGS_TEST_PAGE_MARK } from "./RunStatus";
import RunPolicy from "./RunPolicy";

/*
 * ONE OF YOUR OWN PAGES (User Settings > On-Call Logs), said the same way in
 * its row and at the top of its own timeline (#16336): the policy that paged
 * you, its escalation rule, and how the page stands. What triggered it is
 * RunTrigger's, as a run's is.
 */

type OwnPageColumn =
  | "onCallDutyPolicy"
  | "onCallDutyPolicyId"
  | "onCallDutyPolicyEscalationRule"
  | "onCallDutyPolicyEscalationRuleId"
  | "status"
  | "userNotificationEventType";

// What a read of your pages asks for, for these to draw it.
export const OWN_PAGE_SELECT: Required<
  Pick<Select<UserOnCallLog>, OwnPageColumn>
> = {
  onCallDutyPolicy: {
    name: true,
  },
  // A page with none is a direct page.
  onCallDutyPolicyId: true,
  onCallDutyPolicyEscalationRule: {
    name: true,
  },
  /*
   * A policy's page with no rule had its rule deleted (issue #9036); one
   * whose rule the reader may not read still names it.
   */
  onCallDutyPolicyEscalationRuleId: true,
  status: true,
  // A test page (OnCallTestPage) says so in place of a policy.
  userNotificationEventType: true,
};

export interface ComponentProps {
  page: UserOnCallLog;
}

export const OwnPagePolicy: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  // A test page sent to this person: no incident, no policy.
  if (!props.page.onCallDutyPolicy && isOnCallTestPage(props.page)) {
    return (
      <p data-testid="on-call-log-test-page">
        {translator.translateText(ON_CALL_LOGS_TEST_PAGE_MARK)}
      </p>
    );
  }

  return <RunPolicy run={props.page} />;
};

export const OwnPageEscalationRule: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  if (props.page.onCallDutyPolicyEscalationRule) {
    return (
      <EscalationRuleView
        escalationRule={props.page.onCallDutyPolicyEscalationRule}
      />
    );
  }

  // A direct page has no rules to name.
  if (isOnCallDirectPage(props.page)) {
    return <TableEmptyValue />;
  }

  /*
   * Paged by a level whose rule was deleted since (issue #9036): the page
   * stays, its rule cleared.
   */
  if (!props.page.onCallDutyPolicyEscalationRuleId) {
    return (
      <span
        data-testid="on-call-log-deleted-escalation-rule"
        className="text-sm text-gray-500"
      >
        {translator.translateText(DELETED_ESCALATION_RULE_LABEL)}
      </span>
    );
  }

  return <p>{translator.translateText("No escalation rule.")}</p>;
};

const STATUS_COLORS: Record<UserNotificationExecutionStatus, Color> = {
  [UserNotificationExecutionStatus.Scheduled]: Yellow,
  [UserNotificationExecutionStatus.Started]: Yellow,
  [UserNotificationExecutionStatus.Executing]: Yellow,
  [UserNotificationExecutionStatus.Completed]: Green,
  [UserNotificationExecutionStatus.Error]: Red,
  // You could not take it, and escalated it (stored "Passed On").
  [UserNotificationExecutionStatus.PassedOn]: Yellow,
  /*
   * Another policy is paging you about this already, and its page stands
   * for this one (OnCallPageMerge).
   */
  [UserNotificationExecutionStatus.AlreadyPaged]: Green,
};

export const OwnPageStatus: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const status: UserNotificationExecutionStatus =
    props.page.status && props.page.status in STATUS_COLORS
      ? props.page.status
      : UserNotificationExecutionStatus.Error;

  return (
    <Pill
      color={STATUS_COLORS[status]}
      text={USER_ON_CALL_LOG_STATUS_LABELS[status]}
    />
  );
};
