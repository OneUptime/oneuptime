import { describe, expect, test } from "@jest/globals";
import NotificationSettingEventType from "../../../Types/NotificationSetting/NotificationSettingEventType";
import {
  ROLLUP_CATEGORY_BY_EVENT_TYPE,
  ROLLUP_CATEGORY_LABEL,
  ROLLUP_CATEGORY_ORDER,
  RollupCategory,
  getRollupCategory,
} from "../../../Types/NotificationSetting/NotificationEmailRollupCategory";
import {
  NEVER_ROLLED_UP_EVENT_TYPES,
  ROLLUP_ELIGIBLE_EVENT_TYPES,
  ROLLUP_ELIGIBLE_ON_CALL_ADMIN_EVENT_TYPES,
  isRollupEligible,
} from "../../../Types/NotificationSetting/NotificationEmailRollupPolicy";

/*
 * This is the classification ratchet for owner-email burst coalescing, and
 * these are the failures it exists to catch in review rather than in an
 * incident:
 *
 * - Somebody adds a 49th NotificationSettingEventType and does not classify
 *   it. Every count below breaks, so the omission cannot be merged.
 * - Somebody moves a time-critical on-call event out of
 *   NEVER_ROLLED_UP_EVENT_TYPES. "You are on call now", delayed five minutes,
 *   is a missed page; that is the one thing this feature must never cause.
 * - Somebody grows ROLLUP_ELIGIBLE_ON_CALL_ADMIN_EVENT_TYPES. It is the
 *   deliberate two-entry exception to "no on-call mail is coalesced", it is
 *   shrink-only, and the whole point is that adding to it requires editing
 *   this file and explaining yourself.
 * - Somebody flips isRollupEligible to a deny-list. An event type this build
 *   has never seen would then be silently coalesced instead of sent
 *   immediately, which is a behaviour change arriving through the path least
 *   likely to be noticed.
 *
 * No mocks: both modules under test are pure and import nothing but the enum.
 */
describe("NotificationEmailRollupPolicy - the two sets partition the enum", () => {
  test("the enum still has exactly 78 members, split 11 / 67", () => {
    const allEventTypes: Array<NotificationSettingEventType> = Object.values(
      NotificationSettingEventType,
    );

    /*
     * 51 with the three security case events, which roll up like the owner
     * emails do: a Critical case and a step waiting for approval are sent at
     * once by their sender (forceImmediate), not by being left out here.
     * 52 with "Incident SLA breached", never rolled up: a deadline that
     * has already passed is never held back. 54 with a security case's
     * response target - about to be missed, or missed: a deadline too,
     * never rolled up - and a task on a case handed to the person, which
     * rolls up with the other security case emails. 55 with a scheduled
     * hunt that found security events, which rolls up in a section of its
     * own: what a hunt finds is for reading, not paging. 56 with an
     * exception assigned to the person or their team, which rolls up in a
     * section of its own like an owner-added email: twenty handed over at
     * once from Bulk Actions are one email. 58 with public note approval: a
     * note waiting for the person's approval, never rolled up - customers
     * wait for it - and how a note they sent was decided, which rolls up
     * with the status pages' emails. 61 with being made an owner of a
     * table, a pipeline or a data store (#9681), which roll up in sections
     * of their own, Data Observability and Data Security, as every other
     * owner-added email rolls up in its product's. 68 with being made an
     * owner of a service or a piece of infrastructure, of a dashboard, a
     * workflow or a runbook, and of an on-call policy, schedule or incoming
     * call policy (#9700), which roll up too. 70 with being made an owner of
     * a monitor group or a Runner (#9758), which roll up with the monitors'
     * and the runbooks' emails. 71 with a step of a security case that
     * stopped holding (#10340), never rolled up: the attacker is back. 72
     * with a security case OneUptime AI handed to people (#10352), never
     * rolled up: a case nobody is working has to be picked up now. 73 with
     * a custom probe a major release behind (#9977), which rolls up with the
     * probes' other emails: it is told once, and waits well. 74 with a cloud
     * budget passing an early threshold (#11008), which rolls up with the
     * cloud resources' notices: it is below the budget. 75 with a scheduled
     * cloud cost report (#11009), never rolled up: it carries a file, and
     * goes out once a week or month. 76 with an XCP-ng connection's API
     * token about to expire (#11316), which rolls up with the pools' other
     * notices: it is told days ahead, so a few minutes' wait costs nothing.
     * 77 with being mentioned in a postmortem (#12074), which rolls up with
     * the incident's emails: the postmortem is written after the incident.
     * 78 with a Runner going offline and coming back (#12963), which rolls
     * up with the runbooks' emails, as a probe's status changes roll up
     * with the probes': twenty Runners lost at once are one email.
     */
    expect(allEventTypes.length).toBe(78);
    expect(NEVER_ROLLED_UP_EVENT_TYPES.size).toBe(11);
    expect(ROLLUP_ELIGIBLE_EVENT_TYPES.size).toBe(67);
  });

  test("their union is exactly the enum, so a 79th member fails CI until classified", () => {
    const allEventTypes: Array<NotificationSettingEventType> = Object.values(
      NotificationSettingEventType,
    );

    const union: Set<NotificationSettingEventType> =
      new Set<NotificationSettingEventType>([
        ...Array.from(NEVER_ROLLED_UP_EVENT_TYPES),
        ...Array.from(ROLLUP_ELIGIBLE_EVENT_TYPES),
      ]);

    expect(Array.from(union).sort()).toEqual(allEventTypes.sort());
  });

  test("their intersection is empty, so no event type is both", () => {
    const inBoth: Array<NotificationSettingEventType> = Array.from(
      NEVER_ROLLED_UP_EVENT_TYPES,
    ).filter((eventType: NotificationSettingEventType): boolean => {
      return ROLLUP_ELIGIBLE_EVENT_TYPES.has(eventType);
    });

    expect(inBoth).toEqual([]);
  });
});

describe("NotificationEmailRollupPolicy - never rolled up", () => {
  test("holds exactly the five time-critical on-call events, the SLA breach, a security case's response target, a step of one that stopped holding and one OneUptime AI handed to people, a public note waiting for approval, and a scheduled cloud cost report, and nothing else", () => {
    expect(Array.from(NEVER_ROLLED_UP_EVENT_TYPES).sort()).toEqual(
      [
        NotificationSettingEventType.SEND_WHEN_USER_IS_ON_CALL_ROSTER,
        NotificationSettingEventType.SEND_WHEN_USER_IS_NEXT_ON_CALL_ROSTER,
        NotificationSettingEventType.SEND_WHEN_USER_IS_NO_LONGER_ACTIVE_ON_ON_CALL_ROSTER,
        NotificationSettingEventType.SEND_BEFORE_USER_ON_CALL_SHIFT_STARTS,
        NotificationSettingEventType.SEND_WHEN_USER_ON_CALL_SHIFT_IS_REASSIGNED,
        NotificationSettingEventType.SEND_INCIDENT_SLA_BREACHED_OWNER_NOTIFICATION,
        NotificationSettingEventType.SEND_SECURITY_CASE_TARGET_NOTIFICATION,
        NotificationSettingEventType.SEND_SECURITY_CASE_STEP_REGRESSED_NOTIFICATION,
        NotificationSettingEventType.SEND_SECURITY_CASE_AI_HANDED_OFF_NOTIFICATION,
        NotificationSettingEventType.SEND_PUBLIC_NOTE_APPROVAL_REQUESTED_NOTIFICATION,
        NotificationSettingEventType.SEND_CLOUD_COST_REPORT_NOTIFICATION,
      ].sort(),
    );
  });

  test("how a public note was decided rolls up with the status pages' emails; the request to approve one never waits", () => {
    expect(
      isRollupEligible(
        NotificationSettingEventType.SEND_PUBLIC_NOTE_APPROVAL_DECIDED_NOTIFICATION,
      ),
    ).toBe(true);
    expect(
      isRollupEligible(
        NotificationSettingEventType.SEND_PUBLIC_NOTE_APPROVAL_REQUESTED_NOTIFICATION,
      ),
    ).toBe(false);
    expect(
      getRollupCategory(
        NotificationSettingEventType.SEND_PUBLIC_NOTE_APPROVAL_DECIDED_NOTIFICATION,
      ),
    ).toBe(RollupCategory.StatusPages);
    expect(
      getRollupCategory(
        NotificationSettingEventType.SEND_PUBLIC_NOTE_APPROVAL_REQUESTED_NOTIFICATION,
      ),
    ).toBe(RollupCategory.StatusPages);
  });

  test("a task handed to somebody rolls up with the other security case emails", () => {
    expect(
      isRollupEligible(
        NotificationSettingEventType.SEND_SECURITY_CASE_TASK_ASSIGNED_NOTIFICATION,
      ),
    ).toBe(true);
  });

  test("none of the eight is rollup eligible", () => {
    for (const eventType of Array.from(NEVER_ROLLED_UP_EVENT_TYPES)) {
      expect(isRollupEligible(eventType)).toBe(false);
    }
  });
});

describe("NotificationEmailRollupPolicy - the shrink-only on-call exception", () => {
  test("every ON_CALL or SHIFT member is never-rolled-up unless it is a named exception", () => {
    const entries: Array<[string, NotificationSettingEventType]> =
      Object.entries(NotificationSettingEventType);

    const onCallMemberNames: Array<string> = [];

    for (const [memberName, eventType] of entries) {
      if (!memberName.includes("ON_CALL") && !memberName.includes("SHIFT")) {
        continue;
      }

      onCallMemberNames.push(memberName);

      const isNamedException: boolean =
        ROLLUP_ELIGIBLE_ON_CALL_ADMIN_EVENT_TYPES.has(eventType);

      if (isNamedException) {
        expect(NEVER_ROLLED_UP_EVENT_TYPES.has(eventType)).toBe(false);
        expect(isRollupEligible(eventType)).toBe(true);
        continue;
      }

      expect(NEVER_ROLLED_UP_EVENT_TYPES.has(eventType)).toBe(true);
      expect(isRollupEligible(eventType)).toBe(false);
    }

    /*
     * Guards the loop itself: if a rename ever drops ON_CALL out of every
     * member name the loop above would pass by doing nothing at all. 9 with
     * being made an owner of an on-call policy or schedule (#9700).
     */
    expect(onCallMemberNames.length).toBe(9);
  });

  /*
   * Grown once, on purpose (#9700): being made an OWNER of an on-call
   * policy or of an on-call schedule is a configuration notice, as being
   * added to a policy is - no deadline, nothing to acknowledge, and an owner
   * rule over fifty policies is fifty emails a member. It carries ON_CALL
   * for what it is about, not because anyone is paged.
   */
  test("the exception set is capped at four and holds exactly the two policy-membership events and the two on-call ownership ones", () => {
    expect(ROLLUP_ELIGIBLE_ON_CALL_ADMIN_EVENT_TYPES.size).toBeLessThanOrEqual(
      4,
    );

    expect(
      Array.from(ROLLUP_ELIGIBLE_ON_CALL_ADMIN_EVENT_TYPES).sort(),
    ).toEqual(
      [
        NotificationSettingEventType.SEND_WHEN_USER_IS_ADDED_TO_ON_CALL_POLICY,
        NotificationSettingEventType.SEND_WHEN_USER_IS_REMOVED_FROM_ON_CALL_POLICY,
        NotificationSettingEventType.SEND_ON_CALL_POLICY_OWNER_ADDED_NOTIFICATION,
        NotificationSettingEventType.SEND_ON_CALL_SCHEDULE_OWNER_ADDED_NOTIFICATION,
      ].sort(),
    );
  });

  test("the exception set is a subset of the rollup-eligible set", () => {
    for (const eventType of Array.from(
      ROLLUP_ELIGIBLE_ON_CALL_ADMIN_EVENT_TYPES,
    )) {
      expect(ROLLUP_ELIGIBLE_EVENT_TYPES.has(eventType)).toBe(true);
    }
  });
});

describe("NotificationEmailRollupPolicy - isRollupEligible is a positive allow-list", () => {
  test("an unclassified value cast in from the database is not eligible", () => {
    const unknownEventType: NotificationSettingEventType =
      "Some event type a newer build invented" as NotificationSettingEventType;

    expect(isRollupEligible(unknownEventType)).toBe(false);
  });

  test("an empty string is not eligible", () => {
    expect(isRollupEligible("" as NotificationSettingEventType)).toBe(false);
  });

  test("a real classified member is eligible", () => {
    expect(
      isRollupEligible(
        NotificationSettingEventType.SEND_INCIDENT_CREATED_OWNER_NOTIFICATION,
      ),
    ).toBe(true);
  });
});

describe("NotificationEmailRollupCategory", () => {
  test("classifies every enum member, with no key that is not an enum member", () => {
    const allEventTypes: Array<string> = Object.values(
      NotificationSettingEventType,
    );

    expect(Object.keys(ROLLUP_CATEGORY_BY_EVENT_TYPE).sort()).toEqual(
      allEventTypes.sort(),
    );
  });

  test("every classification is a real RollupCategory", () => {
    const categories: Array<string> = Object.values(RollupCategory);

    for (const category of Object.values(ROLLUP_CATEGORY_BY_EVENT_TYPE)) {
      expect(categories).toContain(category);
    }
  });

  test("getRollupCategory agrees with the map for a member of each group", () => {
    expect(
      getRollupCategory(
        NotificationSettingEventType.SEND_INCIDENT_CREATED_OWNER_NOTIFICATION,
      ),
    ).toBe(RollupCategory.Incidents);

    expect(
      getRollupCategory(
        NotificationSettingEventType.SEND_ALERT_CREATED_OWNER_NOTIFICATION,
      ),
    ).toBe(RollupCategory.Alerts);

    expect(
      getRollupCategory(
        NotificationSettingEventType.SEND_MONITOR_NOTIFICATION_WHEN_PORBE_STATUS_CHANGES,
      ),
    ).toBe(RollupCategory.Monitors);

    expect(
      getRollupCategory(
        NotificationSettingEventType.SEND_PROBE_STATUS_CHANGED_OWNER_NOTIFICATION,
      ),
    ).toBe(RollupCategory.Probes);

    expect(
      getRollupCategory(
        NotificationSettingEventType.SEND_WHEN_USER_IS_ADDED_TO_ON_CALL_POLICY,
      ),
    ).toBe(RollupCategory.OnCall);
  });

  /*
   * #9681: an owner rule run over a thousand tables rolls up with itself,
   * never with an incident's email - and a data store's, Data Security's
   * page, apart from Data Observability's tables and pipelines.
   */
  test("being made an owner of a table or a pipeline rolls up under Data Observability, of a data store under Data Security", () => {
    expect(
      getRollupCategory(
        NotificationSettingEventType.SEND_DATA_ASSET_OWNER_ADDED_NOTIFICATION,
      ),
    ).toBe(RollupCategory.DataObservability);
    expect(
      getRollupCategory(
        NotificationSettingEventType.SEND_DATA_PIPELINE_OWNER_ADDED_NOTIFICATION,
      ),
    ).toBe(RollupCategory.DataObservability);
    expect(
      getRollupCategory(
        NotificationSettingEventType.SEND_DATA_STORE_OWNER_ADDED_NOTIFICATION,
      ),
    ).toBe(RollupCategory.DataSecurity);

    expect(ROLLUP_CATEGORY_LABEL[RollupCategory.DataObservability]).toBe(
      "Data Observability",
    );
    expect(ROLLUP_CATEGORY_LABEL[RollupCategory.DataSecurity]).toBe(
      "Data Security",
    );

    // Routine news: after what pages people, before the Other bucket.
    expect(
      ROLLUP_CATEGORY_ORDER.indexOf(RollupCategory.DataObservability),
    ).toBeGreaterThan(ROLLUP_CATEGORY_ORDER.indexOf(RollupCategory.Monitors));
    expect(
      ROLLUP_CATEGORY_ORDER.indexOf(RollupCategory.DataSecurity),
    ).toBeLessThan(ROLLUP_CATEGORY_ORDER.indexOf(RollupCategory.Other));

    for (const eventType of [
      NotificationSettingEventType.SEND_DATA_ASSET_OWNER_ADDED_NOTIFICATION,
      NotificationSettingEventType.SEND_DATA_PIPELINE_OWNER_ADDED_NOTIFICATION,
      NotificationSettingEventType.SEND_DATA_STORE_OWNER_ADDED_NOTIFICATION,
    ]) {
      expect(isRollupEligible(eventType)).toBe(true);
    }
  });

  /*
   * #9700: an owner rule over two thousand cloud resources rolls up with
   * itself under Services and Infrastructure, dashboards, workflows and
   * runbooks under Dashboards & Automation, and the on-call records under
   * On-Call - never under Incoming Calls, whose missed customer call a
   * burst of configuration notices must not hold back.
   */
  test("being made an owner of the 23 records rolls up under its own heading, every one of them eligible", () => {
    const expected: Array<[NotificationSettingEventType, RollupCategory]> = [
      [
        NotificationSettingEventType.SEND_SERVICE_OR_INFRASTRUCTURE_OWNER_ADDED_NOTIFICATION,
        RollupCategory.ServicesAndInfrastructure,
      ],
      [
        NotificationSettingEventType.SEND_DASHBOARD_OWNER_ADDED_NOTIFICATION,
        RollupCategory.DashboardsAndAutomation,
      ],
      [
        NotificationSettingEventType.SEND_WORKFLOW_OWNER_ADDED_NOTIFICATION,
        RollupCategory.DashboardsAndAutomation,
      ],
      [
        NotificationSettingEventType.SEND_RUNBOOK_OWNER_ADDED_NOTIFICATION,
        RollupCategory.DashboardsAndAutomation,
      ],
      [
        NotificationSettingEventType.SEND_ON_CALL_POLICY_OWNER_ADDED_NOTIFICATION,
        RollupCategory.OnCall,
      ],
      [
        NotificationSettingEventType.SEND_ON_CALL_SCHEDULE_OWNER_ADDED_NOTIFICATION,
        RollupCategory.OnCall,
      ],
      [
        NotificationSettingEventType.SEND_INCOMING_CALL_POLICY_OWNER_ADDED_NOTIFICATION,
        RollupCategory.OnCall,
      ],
      /*
       * #9758: a monitor group is Monitors', and a Runner, which runs
       * runbook steps, is filed with the runbooks.
       */
      [
        NotificationSettingEventType.SEND_MONITOR_GROUP_OWNER_ADDED_NOTIFICATION,
        RollupCategory.Monitors,
      ],
      [
        NotificationSettingEventType.SEND_RUNNER_OWNER_ADDED_NOTIFICATION,
        RollupCategory.DashboardsAndAutomation,
      ],
      // #12963: a Runner going offline, and coming back, with its other notices.
      [
        NotificationSettingEventType.SEND_RUNNER_STATUS_CHANGED_OWNER_NOTIFICATION,
        RollupCategory.DashboardsAndAutomation,
      ],
    ];

    for (const [eventType, category] of expected) {
      expect({ eventType, category: getRollupCategory(eventType) }).toEqual({
        eventType,
        category,
      });
      expect(isRollupEligible(eventType)).toBe(true);
      expect(NEVER_ROLLED_UP_EVENT_TYPES.has(eventType)).toBe(false);
    }

    expect(
      ROLLUP_CATEGORY_LABEL[RollupCategory.ServicesAndInfrastructure],
    ).toBe("Services and Infrastructure");
    expect(ROLLUP_CATEGORY_LABEL[RollupCategory.DashboardsAndAutomation]).toBe(
      "Dashboards & Automation",
    );
    // Stored codes, never reworded.
    expect(RollupCategory.ServicesAndInfrastructure).toBe(
      "services-and-infrastructure",
    );
    expect(RollupCategory.DashboardsAndAutomation).toBe(
      "dashboards-and-automation",
    );

    // Routine news: after what pages people, before the Other bucket, each once.
    for (const category of [
      RollupCategory.ServicesAndInfrastructure,
      RollupCategory.DashboardsAndAutomation,
    ]) {
      expect(
        ROLLUP_CATEGORY_ORDER.filter((each: RollupCategory): boolean => {
          return each === category;
        }),
      ).toHaveLength(1);
      expect(ROLLUP_CATEGORY_ORDER.indexOf(category)).toBeGreaterThan(
        ROLLUP_CATEGORY_ORDER.indexOf(RollupCategory.Monitors),
      );
      expect(ROLLUP_CATEGORY_ORDER.indexOf(category)).toBeLessThan(
        ROLLUP_CATEGORY_ORDER.indexOf(RollupCategory.Other),
      );
    }

    expect(ROLLUP_CATEGORY_ORDER).toHaveLength(
      Object.values(RollupCategory).length,
    );
  });

  test("getRollupCategory falls back to Other for a value cast in from the database", () => {
    const unknownEventType: NotificationSettingEventType =
      "Some event type a newer build invented" as NotificationSettingEventType;

    expect(getRollupCategory(unknownEventType)).toBe(RollupCategory.Other);
  });

  test("every RollupCategory has a non-empty label", () => {
    for (const category of Object.values(RollupCategory)) {
      const label: string | undefined = ROLLUP_CATEGORY_LABEL[category];

      expect(typeof label).toBe("string");
      expect((label ?? "").length).toBeGreaterThan(0);
    }
  });

  test("the label map has no key that is not a RollupCategory", () => {
    const categories: Array<string> = Object.values(RollupCategory);

    expect(Object.keys(ROLLUP_CATEGORY_LABEL).sort()).toEqual(
      categories.sort(),
    );
  });

  test("category values are stable machine codes, never display strings", () => {
    for (const category of Object.values(RollupCategory)) {
      /*
       * Persisted in UserNotificationEmailRollupItem.rollupCategory, so the
       * value can never be reworded. Lowercase kebab keeps it visibly unfit to
       * show a user, which is what stops somebody "fixing the capitalisation"
       * of a column value and orphaning every pending row.
       */
      expect(category).toMatch(/^[a-z]+(-[a-z]+)*$/u);
    }
  });

  /*
   * ROLLUP_CATEGORY_ORDER decides what the rollup email lists first, and -
   * unlike ROLLUP_CATEGORY_LABEL and ROLLUP_CATEGORY_BY_EVENT_TYPE, which are
   * exhaustive Records the compiler checks - it is an array, and an array
   * cannot say "every member, once". These three tests are that guarantee.
   */
  test("the section order lists every RollupCategory", () => {
    expect([...ROLLUP_CATEGORY_ORDER].sort()).toEqual(
      Object.values(RollupCategory).sort(),
    );
  });

  test("the section order lists no category twice", () => {
    expect(new Set<RollupCategory>(ROLLUP_CATEGORY_ORDER).size).toBe(
      ROLLUP_CATEGORY_ORDER.length,
    );
  });

  test("incidents lead and Other trails, because the order is urgency, not the alphabet", () => {
    expect(ROLLUP_CATEGORY_ORDER[0]).toBe(RollupCategory.Incidents);
    expect(ROLLUP_CATEGORY_ORDER[ROLLUP_CATEGORY_ORDER.length - 1]).toBe(
      RollupCategory.Other,
    );

    /*
     * The pairs that would be wrong in either direction if somebody sorted
     * this array: a monitor is how an incident was noticed, and a probe is how
     * the monitor was noticed, so both belong below it.
     */
    expect(
      ROLLUP_CATEGORY_ORDER.indexOf(RollupCategory.Incidents),
    ).toBeLessThan(ROLLUP_CATEGORY_ORDER.indexOf(RollupCategory.Monitors));
    expect(ROLLUP_CATEGORY_ORDER.indexOf(RollupCategory.Monitors)).toBeLessThan(
      ROLLUP_CATEGORY_ORDER.indexOf(RollupCategory.Probes),
    );
    expect(ROLLUP_CATEGORY_ORDER.indexOf(RollupCategory.Alerts)).toBeLessThan(
      ROLLUP_CATEGORY_ORDER.indexOf(RollupCategory.Monitors),
    );
  });
});
