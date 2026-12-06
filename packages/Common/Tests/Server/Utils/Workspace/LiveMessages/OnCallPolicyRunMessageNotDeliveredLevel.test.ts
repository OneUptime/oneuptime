import { describe, expect, test } from "@jest/globals";
import OnCallDutyPolicy from "../../../../../Models/DatabaseModels/OnCallDutyPolicy";
import OnCallDutyPolicyEscalationRule from "../../../../../Models/DatabaseModels/OnCallDutyPolicyEscalationRule";
import OnCallDutyPolicyExecutionLog from "../../../../../Models/DatabaseModels/OnCallDutyPolicyExecutionLog";
import OnCallDutyPolicyExecutionLogTimeline from "../../../../../Models/DatabaseModels/OnCallDutyPolicyExecutionLogTimeline";
import User from "../../../../../Models/DatabaseModels/User";
import OnCallPolicyRunMessage from "../../../../../Server/Utils/Workspace/LiveMessages/OnCallPolicyRunMessage";
import OnCallPolicyRunMessageView, {
  OnCallPolicyRun,
} from "../../../../../Server/Utils/Workspace/LiveMessages/OnCallPolicyRunMessageView";
import ObjectID from "../../../../../Types/ObjectID";
import OnCallDutyExecutionLogTimelineStatus from "../../../../../Types/OnCallDutyPolicy/OnCalDutyExecutionLogTimelineStatus";
import OnCallDutyPolicyStatus from "../../../../../Types/OnCallDutyPolicy/OnCallDutyPolicyStatus";
import { ON_CALL_LEVEL_HAS_NO_RESPONDERS_TIMELINE_MESSAGE } from "../../../../../Types/OnCallDutyPolicy/OnCallEmptyLevel";
import { ON_CALL_LEVEL_NOT_DELIVERED_TIMELINE_MESSAGE } from "../../../../../Types/OnCallDutyPolicy/OnCallUndeliveredLevel";

/*
 * A LEVEL NONE OF WHOSE PAGES WAS DELIVERED, IN THE RUN'S SLACK AND
 * MICROSOFT TEAMS MESSAGE (#12945).
 *
 * Ana's SMS on Level 1 was reported undelivered, so the run moved on to
 * Level 2 at once, and Level 1 wrote a line of its own saying so
 * (OnCallUndeliveredLevel). The message is about where the run is and whom
 * it paged: Ana is on it with her own step, and the level's line adds
 * nobody - it is no level that had nobody to page, so it raises no alarm.
 */

const RULE_1: ObjectID = ObjectID.generate();
const RULE_2: ObjectID = ObjectID.generate();
const ANA: ObjectID = ObjectID.generate();
const BOB: ObjectID = ObjectID.generate();

function user(name: string): User {
  const model: User = new User();
  model.name = name as never;
  return model;
}

function rule(id: ObjectID, order: number): OnCallDutyPolicyEscalationRule {
  const model: OnCallDutyPolicyEscalationRule =
    new OnCallDutyPolicyEscalationRule();
  model.id = id;
  model.order = order;
  model.name = `Level ${order}`;
  model.escalateAfterInMinutes = 15;
  return model;
}

const RULES: Array<OnCallDutyPolicyEscalationRule> = [
  rule(RULE_1, 1),
  rule(RULE_2, 2),
];

function step(options: {
  status: OnCallDutyExecutionLogTimelineStatus;
  ruleId: ObjectID;
  userId?: ObjectID;
  userName?: string;
  statusMessage?: string;
}): OnCallDutyPolicyExecutionLogTimeline {
  const model: OnCallDutyPolicyExecutionLogTimeline =
    new OnCallDutyPolicyExecutionLogTimeline();
  model.id = ObjectID.generate();
  model.status = options.status;
  model.onCallDutyPolicyEscalationRuleId = options.ruleId;

  if (options.userId) {
    model.alertSentToUserId = options.userId;
    model.alertSentToUser = user(options.userName || "");
  }

  if (options.statusMessage !== undefined) {
    model.statusMessage = options.statusMessage;
  }

  return model;
}

function runOnLevel2(): OnCallDutyPolicyExecutionLog {
  const model: OnCallDutyPolicyExecutionLog =
    new OnCallDutyPolicyExecutionLog();
  model.id = ObjectID.generate();
  model.lastExecutedEscalationRuleId = RULE_2;
  model.lastExecutedEscalationRuleOrder = 2;
  model.executeNextEscalationRuleInMinutes = 15;
  model.status = OnCallDutyPolicyStatus.Executing;
  model.onCallPolicyExecutionRepeatCount = 1;

  const policy: OnCallDutyPolicy = new OnCallDutyPolicy();
  policy.name = "Payments";
  policy.repeatPolicyIfNoOneAcknowledges = false;
  model.onCallDutyPolicy = policy;

  return model;
}

// Ana paged on Level 1 (unless not), the level's own line, then Bob paged on Level 2.
function timeline(
  level1Message: string,
  isAnaPaged: boolean,
): Array<OnCallDutyPolicyExecutionLogTimeline> {
  return [
    ...(isAnaPaged
      ? [
          step({
            status: OnCallDutyExecutionLogTimelineStatus.NotificationSent,
            ruleId: RULE_1,
            userId: ANA,
            userName: "Ana Lopez",
          }),
        ]
      : []),
    step({
      status: OnCallDutyExecutionLogTimelineStatus.Skipped,
      ruleId: RULE_1,
      statusMessage: level1Message,
    }),
    step({
      status: OnCallDutyExecutionLogTimelineStatus.Executing,
      ruleId: RULE_2,
      userId: BOB,
      userName: "Bob Smith",
    }),
  ];
}

function build(
  level1Message: string,
  isAnaPaged: boolean = true,
): OnCallPolicyRun {
  return OnCallPolicyRunMessage.buildRun({
    executionLog: runOnLevel2(),
    rules: RULES,
    timeline: timeline(level1Message, isAnaPaged),
    deliveries: [],
    policyUrl: "https://oneuptime.test/policy",
    runUrl: "https://oneuptime.test/run",
    recordLabel: "Incident INC-8",
    recordUrl: "https://oneuptime.test/incident",
  });
}

describe("a level none of whose pages was delivered", () => {
  test("adds nobody to the message and raises no alarm: Ana is on it once, and the run is on Level 2", () => {
    const run: OnCallPolicyRun = build(
      ON_CALL_LEVEL_NOT_DELIVERED_TIMELINE_MESSAGE,
    );

    expect(run.firstRuleThatReachedNobody).toBeUndefined();
    expect(OnCallPolicyRunMessageView.getAlarms(run)).toEqual([]);
    expect(run.notPaged).toEqual([]);
    expect(
      run.paged.map((person: { name: string }): string => {
        return person.name;
      }),
    ).toEqual(["Ana Lopez", "Bob Smith"]);

    const markdown: string = OnCallPolicyRunMessageView.getMarkdown(run);

    expect(markdown).not.toContain("nobody to page");
    expect(markdown).toContain("**Level 2 of 2**");
    expect(markdown).toContain("**Bob Smith**: being paged now");
  });

  test("while a level that truly had nobody to page still raises one", () => {
    const run: OnCallPolicyRun = build(
      ON_CALL_LEVEL_HAS_NO_RESPONDERS_TIMELINE_MESSAGE,
      false,
    );

    expect(run.firstRuleThatReachedNobody).toBeDefined();
    expect(OnCallPolicyRunMessageView.getAlarms(run)).not.toEqual([]);
  });
});
