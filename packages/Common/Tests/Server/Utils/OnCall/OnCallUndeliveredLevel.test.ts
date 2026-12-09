import OnCallDutyPolicyEscalationRule from "../../../../Models/DatabaseModels/OnCallDutyPolicyEscalationRule";
import OnCallDutyPolicyExecutionLogTimeline from "../../../../Models/DatabaseModels/OnCallDutyPolicyExecutionLogTimeline";
import UserOnCallLog from "../../../../Models/DatabaseModels/UserOnCallLog";
import UserOnCallLogTimeline from "../../../../Models/DatabaseModels/UserOnCallLogTimeline";
import OnCallDutyPolicyExecutionLogService from "../../../../Server/Services/OnCallDutyPolicyExecutionLogService";
import OnCallDutyPolicyExecutionLogTimelineService from "../../../../Server/Services/OnCallDutyPolicyExecutionLogTimelineService";
import UserOnCallLogService from "../../../../Server/Services/UserOnCallLogService";
import UserOnCallLogTimelineService from "../../../../Server/Services/UserOnCallLogTimelineService";
import {
  OnCallEscalationAdvanceKind,
  OnCallEscalationAdvanceResult,
} from "../../../../Server/Utils/OnCall/OnCallEscalationAdvance";
import OnCallUndeliveredLevel from "../../../../Server/Utils/OnCall/OnCallUndeliveredLevel";
import OnCallDutyExecutionLogTimelineStatus from "../../../../Types/OnCallDutyPolicy/OnCalDutyExecutionLogTimelineStatus";
import OnCallDutyPolicyStatus from "../../../../Types/OnCallDutyPolicy/OnCallDutyPolicyStatus";
import {
  ON_CALL_LEVEL_HAS_NO_RESPONDERS_TIMELINE_MESSAGE,
  ON_CALL_LEVEL_PAGED_NOBODY_TIMELINE_MESSAGE,
} from "../../../../Types/OnCallDutyPolicy/OnCallEmptyLevel";
import { OnCallPageNotificationEvent } from "../../../../Types/OnCallDutyPolicy/OnCallPageChannel";
import { ON_CALL_LEVEL_NOT_DELIVERED_TIMELINE_MESSAGE } from "../../../../Types/OnCallDutyPolicy/OnCallUndeliveredLevel";
import UserNotificationStatus from "../../../../Types/UserNotification/UserNotificationStatus";
import { Reach } from "./EmptyLevelWorld";
import { ANA, BOB, CARL, DANA, START } from "./PassOnWorld";
import UndeliveredLevelWorld from "./UndeliveredLevelWorld";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * "MOVE TO THE NEXT ESCALATION LEVEL AS SOON AS EVERY PAGE OF THE CURRENT
 * ONE IS REPORTED UNDELIVERED" (#12945) - END TO END, ON A CLOCK THAT ONLY
 * MOVES WHEN TOLD.
 *
 * A carrier reporting an SMS undelivered (Twilio 30003, 30034), a call that
 * failed, a push Expo could not deliver: the level waited out its whole
 * wait for people none of whose pages arrived, while the next level heard
 * nothing. These run the real code - a run started as OneUptime starts one,
 * each level paging its people, a person's page finishing, a provider's
 * report written as its callback writes it, both update hooks, the run
 * moving on - in an in-memory world (UndeliveredLevelWorld), and read who
 * was paged at which minute: "Bob Smith @ 2" is Bob paged two minutes after
 * the run started. Unless a test says otherwise, each person's page sends
 * one SMS, which its provider accepted. It is 03:00 UTC.
 */

let world: UndeliveredLevelWorld;

beforeEach(() => {
  world = new UndeliveredLevelWorld();
  world.install();
});

afterEach(async () => {
  // No look at a level outlives its test.
  await world.settle();
  jest.restoreAllMocks();
});

function wonClaims(): number {
  return world.claims.filter((claim: { won: boolean }) => {
    return claim.won;
  }).length;
}

function notDeliveredLines(): Array<{ order: number; message: string }> {
  return world.levelLines().filter((line: { message: string }) => {
    return line.message === ON_CALL_LEVEL_NOT_DELIVERED_TIMELINE_MESSAGE;
  });
}

function kinds(
  results: Array<OnCallEscalationAdvanceResult>,
): Array<OnCallEscalationAdvanceKind> {
  return results.map((result: OnCallEscalationAdvanceResult) => {
    return result.kind;
  });
}

// What a service's spied read was asked to select, call by call.
function selectsOf(read: unknown): Array<Record<string, unknown>> {
  return (
    read as {
      mock: { calls: Array<[{ select?: Record<string, unknown> }]> };
    }
  ).mock.calls.map((call: [{ select?: Record<string, unknown> }]) => {
    return call[0]?.select || {};
  });
}

describe("the issue's case: Level 1's only page is one SMS, reported undelivered two minutes after it went out", () => {
  let level1: OnCallDutyPolicyEscalationRule;
  let level2: OnCallDutyPolicyEscalationRule;

  beforeEach(async () => {
    level1 = world.addLevel({
      order: 1,
      users: [ANA],
      escalateAfterInMinutes: 15,
    });
    level2 = world.addLevel({ order: 2, users: [BOB] });

    await world.startAsOneUptimeDoes();

    // The worker sends Ana's page in its first minute: one SMS, accepted.
    world.wait(1);
    expect(await world.finishPage(ANA)).toEqual([]);

    world.wait(1);
  });

  test("Level 2 is paged the minute the report lands - not 13 minutes later, when Level 1's wait runs out", async () => {
    const moved: Array<OnCallEscalationAdvanceResult> = await world.report({
      userId: ANA,
    });

    expect(kinds(moved)).toEqual([OnCallEscalationAdvanceKind.RuleStarted]);
    expect(world.sentAt(START)).toEqual(["Ana Lopez @ 0", "Bob Smith @ 2"]);
    expect(world.pagedBy(level2)).toEqual(["Bob Smith"]);
    expect(world.currentOrder()).toBe(2);
    expect(world.run.status).toBe(OnCallDutyPolicyStatus.Executing);
    expect(world.errors).toEqual([]);
  });

  test("Level 1 says why in a line of its own, and the record's feed hears that Ana's SMS failed", async () => {
    await world.report({ userId: ANA });

    expect(world.linesAbout(level1)).toEqual([
      {
        status: OnCallDutyExecutionLogTimelineStatus.NotificationSent,
        message: expect.any(String),
        person: "Ana Lopez",
      },
      {
        status: OnCallDutyExecutionLogTimelineStatus.Skipped,
        message: ON_CALL_LEVEL_NOT_DELIVERED_TIMELINE_MESSAGE,
        person: null,
      },
    ]);
    expect(world.feed).toEqual([
      { userId: ANA.toString(), event: OnCallPageNotificationEvent.Failed },
    ]);
  });

  test("Level 2's wait counts from the minute Bob was paged: nothing happens at minute 15", async () => {
    await world.report({ userId: ANA });

    expect(await world.tick(13)).toBeNull();
    expect(world.currentOrder()).toBe(2);

    // Level 2 waits its 30 minutes from minute 2, and is the last level.
    expect(await world.tick(16)).toBeNull();
    expect((await world.tick(1))?.kind).toBe(OnCallEscalationAdvanceKind.Ended);
    expect(world.sentAt(START)).toEqual(["Ana Lopez @ 0", "Bob Smith @ 2"]);
  });

  test("Twilio sending the callback again moves nothing again, nor does looking again", async () => {
    await world.report({ userId: ANA });
    const claimsWon: number = wonClaims();

    expect(await world.report({ userId: ANA })).toEqual([]);
    expect(
      await OnCallUndeliveredLevel.check({
        userOnCallLogIds: [world.pageOf(ANA).id!],
      }),
    ).toEqual([]);

    expect(world.pagedBy(level2)).toEqual(["Bob Smith"]);
    expect(notDeliveredLines()).toEqual([
      { order: 1, message: ON_CALL_LEVEL_NOT_DELIVERED_TIMELINE_MESSAGE },
    ]);
    expect(wonClaims()).toBe(claimsWon);
  });

  test("two looks at the level landing together move the run on once", async () => {
    // Written as the report writes it, with neither look asked for yet.
    const sms: UserOnCallLogTimeline = world.notificationOf(ANA);
    sms.status = UserNotificationStatus.Error;
    sms.statusMessage = "SMS could not be delivered.";
    const claimsWon: number = wonClaims();

    const looks: Array<Array<OnCallEscalationAdvanceResult>> =
      await Promise.all([
        OnCallUndeliveredLevel.check({
          userOnCallLogIds: [world.pageOf(ANA).id!],
        }),
        OnCallUndeliveredLevel.check({
          userOnCallLogIds: [world.pageOf(ANA).id!],
        }),
      ]);

    expect(kinds(looks.flat())).toEqual([
      OnCallEscalationAdvanceKind.RuleStarted,
    ]);
    expect(world.pagedBy(level2)).toEqual(["Bob Smith"]);
    expect(notDeliveredLines()).toHaveLength(1);
    expect(wonClaims()).toBe(claimsWon + 1);
  });

  test("a report that the SMS was delivered moves nothing", async () => {
    expect(
      await world.report({
        userId: ANA,
        status: null,
        statusMessage: "SMS delivered.",
      }),
    ).toEqual([]);
    expect(world.sentAt(START)).toEqual(["Ana Lopez @ 0"]);
    expect(world.feed).toEqual([]);
  });

  test("the run, its pages and their notifications are read with what says whether it moves on", async () => {
    await world.report({ userId: ANA });

    // The check's own read of the run: whether it is acknowledged, with the rest.
    expect(
      selectsOf(OnCallDutyPolicyExecutionLogService.findOneById).find(
        (select: Record<string, unknown>) => {
          return "isObserverPage" in select && "acknowledgedAt" in select;
        },
      ),
    ).toMatchObject({
      status: true,
      acknowledgedAt: true,
      isObserverPage: true,
      pageAgainNumber: true,
      userNotificationEventType: true,
      onCallDutyPolicyId: true,
      lastEscalationRuleExecutedAt: true,
      lastExecutedEscalationRuleId: true,
      executeNextEscalationRuleInMinutes: true,
      triggeredByIncidentId: true,
      triggeredByAlertId: true,
      triggeredByIncidentEpisodeId: true,
      triggeredByAlertEpisodeId: true,
    });

    expect(selectsOf(UserOnCallLogService.findBy)).toEqual(
      expect.arrayContaining([
        expect.objectContaining({
          onCallDutyPolicyExecutionLogId: true,
          onCallDutyPolicyEscalationRuleId: true,
          createdAt: true,
          status: true,
          acknowledgedAt: true,
        }),
        expect.objectContaining({
          status: true,
          acknowledgedAt: true,
          onCallDutyPolicyExecutionLogTimeline: { status: true },
        }),
      ]),
    );

    expect(selectsOf(UserOnCallLogTimelineService.findBy)).toEqual(
      expect.arrayContaining([
        expect.objectContaining({
          userNotificationLogId: true,
          status: true,
          statusMessage: true,
        }),
      ]),
    );
  });
});

describe("never moved on: somebody has the incident, or the run is not one that moves on", () => {
  beforeEach(async () => {
    world.addLevel({ order: 1, users: [ANA], escalateAfterInMinutes: 15 });
    world.addLevel({ order: 2, users: [BOB] });

    await world.startAsOneUptimeDoes();
    await world.finishPage(ANA);
    world.wait(2);
  });

  async function expectNothingMoved(): Promise<void> {
    expect(await world.report({ userId: ANA })).toEqual([]);
    expect(world.sentAt(START)).toEqual(["Ana Lopez @ 0"]);
    expect(notDeliveredLines()).toEqual([]);
    expect(world.errors).toEqual([]);
  }

  test("the incident is acknowledged - or resolved", async () => {
    world.isRecordAcknowledged = true;
    await expectNothingMoved();
  });

  test("the run was acknowledged", async () => {
    world.run.acknowledgedAt = new Date(world.clock);
    await expectNothingMoved();
  });

  test("Ana acknowledged her page", async () => {
    world.pageOf(ANA).acknowledgedAt = new Date(world.clock);
    await expectNothingMoved();
  });

  test("the run is over", async () => {
    world.run.status = OnCallDutyPolicyStatus.Completed;
    await expectNothingMoved();
  });

  test("a page again, which ends its own way", async () => {
    world.run.pageAgainNumber = 1;
    await expectNothingMoved();
  });

  test("an observers' page, which nobody is to acknowledge", async () => {
    world.run.isObserverPage = true;
    await expectNothingMoved();
  });
});

describe("a call", () => {
  let level2: OnCallDutyPolicyEscalationRule;

  beforeEach(async () => {
    world.planned[ANA.toString()] = [{ channel: "Call" }];
    world.addLevel({ order: 1, users: [ANA], escalateAfterInMinutes: 15 });
    level2 = world.addLevel({ order: 2, users: [BOB] });

    await world.startAsOneUptimeDoes();
    await world.finishPage(ANA);
    world.wait(1);
  });

  test("that rang out holds the level: Level 2 is paged when Level 1's wait runs out", async () => {
    expect(
      await world.report({
        userId: ANA,
        channel: "Call",
        status: UserNotificationStatus.NotAnswered,
        statusMessage: "The call rang out: nobody answered it.",
      }),
    ).toEqual([]);

    expect(await world.tick(13)).toBeNull();
    expect((await world.tick(1))?.kind).toBe(
      OnCallEscalationAdvanceKind.RuleStarted,
    );
    expect(world.sentAt(START)).toEqual(["Ana Lopez @ 0", "Bob Smith @ 15"]);
    expect(world.feed).toEqual([
      {
        userId: ANA.toString(),
        event: OnCallPageNotificationEvent.NotAnswered,
      },
    ]);
  });

  test("that failed - it could not be connected - moves it on at once", async () => {
    await world.report({
      userId: ANA,
      channel: "Call",
      status: UserNotificationStatus.Error,
      statusMessage: "The call could not be connected.",
    });

    expect(world.pagedBy(level2)).toEqual(["Bob Smith"]);
    expect(world.sentAt(START)).toEqual(["Ana Lopez @ 0", "Bob Smith @ 1"]);
  });
});

describe("what holds a level to its wait", () => {
  let level2: OnCallDutyPolicyEscalationRule;

  beforeEach(() => {
    world.addLevel({
      order: 1,
      users: [ANA, CARL],
      escalateAfterInMinutes: 30,
    });
    level2 = world.addLevel({ order: 2, users: [BOB] });
  });

  test("an email: until a bounce is read back, it counts as delivered", async () => {
    world.planned[ANA.toString()] = [{ channel: "SMS" }, { channel: "Email" }];

    await world.startAsOneUptimeDoes();
    await world.finishPage();
    world.wait(2);

    expect(await world.report({ userId: ANA })).toEqual([]);
    expect(await world.report({ userId: CARL })).toEqual([]);
    expect(world.pagedBy(level2)).toEqual([]);
  });

  test("somebody else at the level whose page may still arrive - until it is reported undelivered too", async () => {
    world.planned[CARL.toString()] = [{ channel: "Push" }];

    await world.startAsOneUptimeDoes();
    await world.finishPage();
    world.wait(2);

    expect(await world.report({ userId: ANA })).toEqual([]);
    expect(world.pagedBy(level2)).toEqual([]);

    world.wait(1);

    // Expo's receipt: the push was not delivered.
    await world.report({
      userId: CARL,
      channel: "Push",
      statusMessage:
        "DeviceNotRegistered: the device cannot receive push notifications.",
    });

    expect(world.sentAt(START)).toEqual([
      "Ana Lopez @ 0",
      "Carl Diaz @ 0",
      "Bob Smith @ 3",
    ]);
  });

  test("a page whose person's own rules still have something to send - until they have sent it", async () => {
    await world.startAsOneUptimeDoes();
    await world.finishPage(CARL);
    world.wait(2);

    // Ana's call after 5 minutes is still to come: her page is not done.
    expect(await world.report({ userId: ANA })).toEqual([]);
    expect(await world.report({ userId: CARL })).toEqual([]);
    expect(world.pagedBy(level2)).toEqual([]);

    // Her page is done, the call having failed to go out: nothing can reach either.
    world.wait(3);
    expect(kinds(await world.finishPage(ANA))).toEqual([
      OnCallEscalationAdvanceKind.RuleStarted,
    ]);

    expect(world.sentAt(START)).toEqual([
      "Ana Lopez @ 0",
      "Carl Diaz @ 0",
      "Bob Smith @ 5",
    ]);
  });

  test("the stuck check's verdict: no result came back, and the send may still finish", async () => {
    for (const userId of [ANA, CARL]) {
      world.planned[userId.toString()] = [
        { channel: "SMS", status: UserNotificationStatus.Sending },
      ];
    }

    await world.startAsOneUptimeDoes();
    await world.finishPage();
    world.wait(16);

    expect(await world.settleAsStuck(ANA)).toEqual([]);
    expect(await world.settleAsStuck(CARL)).toEqual([]);
    expect(world.pagedBy(level2)).toEqual([]);

    // The sends finish after all, and say the SMS was refused: now it moves on.
    expect(
      await world.sendResult({
        userId: ANA,
        isSent: false,
        statusMessage: "SMS could not be sent: the number is not valid.",
      }),
    ).toEqual([]);
    expect(
      kinds(
        await world.sendResult({
          userId: CARL,
          isSent: false,
          statusMessage: "SMS could not be sent: the number is not valid.",
        }),
      ),
    ).toEqual([OnCallEscalationAdvanceKind.RuleStarted]);
    expect(world.sentAt(START)).toEqual([
      "Ana Lopez @ 0",
      "Carl Diaz @ 0",
      "Bob Smith @ 16",
    ]);
  });
});

describe("only the level the run is on, while its wait runs", () => {
  let level1: OnCallDutyPolicyEscalationRule;

  beforeEach(async () => {
    world.repeatsAllowed = 1;
    level1 = world.addLevel({
      order: 1,
      users: [ANA],
      escalateAfterInMinutes: 15,
    });
    world.addLevel({ order: 2, users: [BOB], escalateAfterInMinutes: 30 });

    await world.startAsOneUptimeDoes();
    await world.finishPage(ANA);
  });

  test("a report that lands once the wait ran out is the worker's to move on", async () => {
    world.wait(15);

    expect(await world.report({ userId: ANA })).toEqual([]);
    expect((await world.tick(0))?.kind).toBe(
      OnCallEscalationAdvanceKind.RuleStarted,
    );
    expect(world.sentAt(START)).toEqual(["Ana Lopez @ 0", "Bob Smith @ 15"]);
    expect(notDeliveredLines()).toEqual([]);
  });

  test("a report about Level 1 once the run is on Level 2 moves nothing", async () => {
    await world.tick(15);
    await world.finishPage(BOB);
    world.wait(1);

    expect(await world.report({ userId: ANA })).toEqual([]);
    expect(world.currentOrder()).toBe(2);
    expect(world.sentAt(START)).toEqual(["Ana Lopez @ 0", "Bob Smith @ 15"]);
  });

  test("a report about Ana's page of the pass before moves nothing in this one", async () => {
    const firstSms: UserOnCallLogTimeline = world.notificationOf(ANA);

    await world.tick(15);
    await world.finishPage(BOB);
    expect((await world.tick(30))?.kind).toBe(
      OnCallEscalationAdvanceKind.PolicyStartedAgain,
    );
    await world.finishPage(ANA);
    world.wait(1);

    // Her first SMS, reported only now.
    expect(await world.reportOn(firstSms)).toEqual([]);

    expect(
      world.linesAbout(level1).map((line: { message: string }) => {
        return line.message;
      }),
    ).not.toContain(ON_CALL_LEVEL_NOT_DELIVERED_TIMELINE_MESSAGE);
    expect(world.sentAt(START)).toEqual([
      "Ana Lopez @ 0",
      "Bob Smith @ 15",
      "Ana Lopez @ 45",
    ]);
  });
});

describe("a page of no policy's level", () => {
  test("a direct page has no levels: nothing moves, and nothing fails", async () => {
    await world.startDirectPage([CARL]);
    await world.finishPage(CARL);

    expect(await world.report({ userId: CARL })).toEqual([]);
    expect(world.run.status).toBe(OnCallDutyPolicyStatus.Executing);
    expect(world.errors).toEqual([]);
  });
});

describe("past levels with nobody to page", () => {
  test("a level with nobody on it is passed at once, as any move passes it", async () => {
    world.addLevel({ order: 1, users: [ANA], escalateAfterInMinutes: 15 });
    world.addLevel({ order: 2 });
    const level3: OnCallDutyPolicyEscalationRule = world.addLevel({
      order: 3,
      users: [BOB],
    });

    await world.startAsOneUptimeDoes();
    await world.finishPage(ANA);
    world.wait(2);
    await world.report({ userId: ANA });

    expect(world.pagedBy(level3)).toEqual(["Bob Smith"]);
    expect(world.sentAt(START)).toEqual(["Ana Lopez @ 0", "Bob Smith @ 2"]);
    expect(world.levelLines()).toEqual([
      { order: 1, message: ON_CALL_LEVEL_NOT_DELIVERED_TIMELINE_MESSAGE },
      { order: 2, message: ON_CALL_LEVEL_HAS_NO_RESPONDERS_TIMELINE_MESSAGE },
    ]);
    expect(world.currentOrder()).toBe(3);
  });
});

describe("the last level of a pass waits out its wait", () => {
  test("Level 1 is the policy's only level: it starts again when its wait runs out, not at once", async () => {
    world.repeatsAllowed = 1;
    world.addLevel({ order: 1, users: [ANA], escalateAfterInMinutes: 15 });

    await world.startAsOneUptimeDoes();
    await world.finishPage(ANA);
    world.wait(2);

    expect(await world.report({ userId: ANA })).toEqual([]);
    expect(await world.tick(12)).toBeNull();
    expect((await world.tick(1))?.kind).toBe(
      OnCallEscalationAdvanceKind.PolicyStartedAgain,
    );
    expect(world.sentAt(START)).toEqual(["Ana Lopez @ 0", "Ana Lopez @ 15"]);
    expect(notDeliveredLines()).toEqual([]);
  });

  test("Level 2 is the last: Bob's undelivered SMS leaves the run to end when its wait runs out", async () => {
    world.addLevel({ order: 1, users: [ANA], escalateAfterInMinutes: 15 });
    world.addLevel({ order: 2, users: [BOB], escalateAfterInMinutes: 30 });

    await world.startAsOneUptimeDoes();
    await world.finishPage(ANA);
    await world.tick(15);
    await world.finishPage(BOB);
    world.wait(2);

    expect(await world.report({ userId: BOB })).toEqual([]);
    expect(world.run.status).toBe(OnCallDutyPolicyStatus.Executing);
    expect(await world.tick(27)).toBeNull();
    expect((await world.tick(1))?.kind).toBe(OnCallEscalationAdvanceKind.Ended);
  });

  test("past a level with nobody on it, at the end of the pass, the run waits until Level 1's wait would have run out", async () => {
    world.repeatsAllowed = 1;
    world.addLevel({ order: 1, users: [ANA], escalateAfterInMinutes: 15 });
    const level2: OnCallDutyPolicyEscalationRule = world.addLevel({
      order: 2,
      escalateAfterInMinutes: 30,
    });

    await world.startAsOneUptimeDoes();
    await world.finishPage(ANA);
    world.wait(2);

    expect(kinds(await world.report({ userId: ANA }))).toEqual([
      OnCallEscalationAdvanceKind.RuleStarted,
    ]);
    expect(world.levelLines()).toEqual([
      { order: 1, message: ON_CALL_LEVEL_NOT_DELIVERED_TIMELINE_MESSAGE },
      { order: 2, message: ON_CALL_LEVEL_HAS_NO_RESPONDERS_TIMELINE_MESSAGE },
    ]);

    // On Level 2, which started at minute 2, until minute 15.
    expect(world.run.lastExecutedEscalationRuleId?.toString()).toBe(
      level2.id!.toString(),
    );
    expect(world.run.executeNextEscalationRuleInMinutes).toBe(13);
    expect(world.run.status).toBe(OnCallDutyPolicyStatus.Executing);

    expect(await world.tick(12)).toBeNull();
    expect((await world.tick(1))?.kind).toBe(
      OnCallEscalationAdvanceKind.PolicyStartedAgain,
    );
    expect(world.sentAt(START)).toEqual(["Ana Lopez @ 0", "Ana Lopez @ 15"]);
  });
});

describe("a level that reached nobody as it paged is moved on by that, never by its reports", () => {
  test("Ana's page failed as it went out: the run moves past Level 2 at once, once - a look at it meanwhile moves nothing", async () => {
    // The cache keeps nothing: only what the level's lines say stands between the two.
    world.isCacheWritable = false;
    world.reach[ANA.toString()] = Reach.NoWayToReach;
    world.planned[ANA.toString()] = [
      {
        channel: "SMS",
        status: UserNotificationStatus.Error,
        statusMessage: "SMS could not be sent: the number is not valid.",
      },
    ];

    world.addLevel({ order: 1, users: [BOB], escalateAfterInMinutes: 30 });
    const level2: OnCallDutyPolicyEscalationRule = world.addLevel({
      order: 2,
      users: [ANA],
    });
    const level3: OnCallDutyPolicyEscalationRule = world.addLevel({
      order: 3,
      users: [CARL],
    });

    await world.startAsOneUptimeDoes();
    await world.finishPage(BOB);

    /*
     * As Level 2 says it paged nobody - before the run moves past it - its
     * page is looked at again, as a report landing then would have it.
     */
    const looks: Array<Array<OnCallEscalationAdvanceResult>> = [];
    const write: (...args: Array<unknown>) => unknown = (
      OnCallDutyPolicyExecutionLogTimelineService.create as unknown as {
        getMockImplementation: () => (...args: Array<unknown>) => unknown;
      }
    ).getMockImplementation();

    jest
      .spyOn(OnCallDutyPolicyExecutionLogTimelineService, "create")
      .mockImplementation((async (data: {
        data: OnCallDutyPolicyExecutionLogTimeline;
      }) => {
        const line: OnCallDutyPolicyExecutionLogTimeline = (await write(
          data,
        )) as OnCallDutyPolicyExecutionLogTimeline;

        if (
          line.statusMessage === ON_CALL_LEVEL_PAGED_NOBODY_TIMELINE_MESSAGE
        ) {
          looks.push(
            await OnCallUndeliveredLevel.check({
              userOnCallLogIds: [world.pageOf(ANA).id!],
            }),
          );
        }

        return line;
      }) as never);

    expect((await world.tick(30))?.kind).toBe(
      OnCallEscalationAdvanceKind.RuleStarted,
    );

    expect(looks).toEqual([[]]);
    expect(world.pagedBy(level2)).toEqual(["Ana Lopez"]);
    expect(world.pagedBy(level3)).toEqual(["Carl Diaz"]);
    expect(world.currentOrder()).toBe(3);
    expect(world.run.status).toBe(OnCallDutyPolicyStatus.Executing);
    expect(world.run.executeNextEscalationRuleInMinutes).toBe(30);
    expect(notDeliveredLines()).toEqual([]);

    // And a report of her SMS landing later moves nothing either.
    expect(await world.report({ userId: ANA })).toEqual([]);
    expect(world.currentOrder()).toBe(3);
  });
});

describe("the cache that says whether a level is paging, or a move is under way", () => {
  let level3: OnCallDutyPolicyEscalationRule;

  beforeEach(() => {
    world.addLevel({ order: 1, users: [BOB], escalateAfterInMinutes: 1 });
    world.addLevel({
      order: 2,
      users: [ANA, CARL],
      escalateAfterInMinutes: 15,
    });
    level3 = world.addLevel({ order: 3, users: [DANA] });
  });

  test("while Level 2 still pages its people, a report about its first page moves nothing", async () => {
    await world.startAsOneUptimeDoes();
    await world.finishPage(BOB);

    const looks: Array<Array<OnCallEscalationAdvanceResult>> = [];

    // Ana's SMS fails, and her page finishes, before Carl is paged.
    world.onPageWritten = async (log: UserOnCallLog): Promise<void> => {
      if (log.userId?.toString() !== ANA.toString()) {
        return;
      }

      looks.push(await world.report({ userId: ANA }));
      looks.push(await world.finishPage(ANA));
    };

    await world.tick(1);
    world.onPageWritten = null;

    expect(looks).toEqual([[], []]);
    expect(world.pagedBy(level3)).toEqual([]);

    // Once Carl's page cannot reach him either, the run moves on.
    await world.finishPage(CARL);
    world.wait(1);
    await world.report({ userId: CARL });

    expect(world.sentAt(START)).toEqual([
      "Bob Smith @ 0",
      "Ana Lopez @ 1",
      "Carl Diaz @ 1",
      "Dana Kim @ 2",
    ]);
  });

  test("a cache that is down cannot say: the level waits out its wait", async () => {
    await world.startAsOneUptimeDoes();
    await world.finishPage(BOB);
    await world.tick(1);
    await world.finishPage();

    world.isCacheConnected = false;
    world.wait(1);
    expect(await world.report({ userId: ANA })).toEqual([]);
    expect(await world.report({ userId: CARL })).toEqual([]);
    expect(world.pagedBy(level3)).toEqual([]);

    // The worker moves the run on when Level 2's wait runs out, as it always did.
    world.isCacheConnected = true;
    expect(await world.tick(13)).toBeNull();
    expect((await world.tick(1))?.kind).toBe(
      OnCallEscalationAdvanceKind.RuleStarted,
    );
    expect(world.sentAt(START)).toEqual([
      "Bob Smith @ 0",
      "Ana Lopez @ 1",
      "Carl Diaz @ 1",
      "Dana Kim @ 16",
    ]);
  });

  test("a cache that cannot be read cannot say either", async () => {
    await world.startAsOneUptimeDoes();
    await world.finishPage(BOB);
    await world.tick(1);
    await world.finishPage();

    world.isCacheReadable = false;
    world.wait(1);
    expect(await world.report({ userId: ANA })).toEqual([]);
    expect(await world.report({ userId: CARL })).toEqual([]);
    expect(world.pagedBy(level3)).toEqual([]);
    expect(world.errors).toEqual([]);
  });
});
