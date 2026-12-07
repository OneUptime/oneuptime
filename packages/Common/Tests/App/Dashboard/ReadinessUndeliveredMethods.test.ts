import { describe, expect, test } from "@jest/globals";
import {
  NotificationSetupReason,
  getNotificationSetupPage,
  getNotificationSetupReason,
  getNotificationSetupReasonText,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Header/NotificationSetupNudge";
import {
  RuleReadinessReport,
  buildRuleReadinessReport,
} from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/EscalationRule/EscalationRuleReadiness";
import {
  ReadinessStatusValue,
  ReadinessSummaryWire,
  UserReadinessWire,
  buildReadinessIndex,
  getSelfAddressedConsequence,
  getStatusConsequence,
  getStatusShortLabel,
  getUndeliveredMethods,
  isNotDeliveredOnly,
  parseReadinessSummary,
} from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/Readiness/ReadinessTypes";
import {
  SetupChecklist,
  SetupChecklistInput,
  SetupHeadlineStatus,
  SetupStep,
  SetupStepImportance,
  SetupStepStatus,
  buildSetupChecklist,
  getSetupStepDetailText,
} from "../../../../App/FeatureSet/Dashboard/src/Components/UserSettings/SetupChecklist/ChecklistModel";
import PageMap from "../../../../App/FeatureSet/Dashboard/src/Utils/PageMap";
import { JSONObject } from "../../../Types/JSON";
import { createTranslator, Translator } from "../../../Types/Translator";

/*
 * THE DASHBOARD, WHEN A RESPONDER'S LAST PAGES WERE NOT DELIVERED (#12946).
 *
 * The server marks a method whose last pages all failed for a reason that
 * is the recipient's (OnCallMethodDelivery), and counts it as reaching
 * nobody. These are the Dashboard's halves: what it reads, what the status
 * and sentences say, the person's own checklist and bell, and the
 * escalation level's card.
 */

const ME: string = "a0000000-0000-4000-8000-000000000001";
const PROJECT_ID: string = "a0000000-0000-4000-8000-0000000000f1";
const SMS_ID: string = "c0000000-0000-4000-8000-000000000041";
const EMAIL_ID: string = "c0000000-0000-4000-8000-000000000001";

const SMS: JSONObject = {
  methodType: "SMS",
  methodId: SMS_ID,
  maskedIdentifier: "+1 •••• 4821",
  isVerified: true,
};

const EMAIL: JSONObject = {
  methodType: "Email",
  methodId: EMAIL_ID,
  maskedIdentifier: "a•••@example.com",
  isVerified: true,
};

const GAP: JSONObject = {
  ruleType: "When incident on-call policy is executed",
  severityId: "b0000000-0000-4000-8000-000000000001",
  severityName: "Critical",
  hasRule: false,
  isOptOut: false,
};

const COVERED: JSONObject = { ...GAP, hasRule: true };

interface AnaShape {
  status: ReadinessStatusValue;
  methods: Array<JSONObject>;
  coverage?: Array<JSONObject> | undefined;
}

// Ana's readiness as the server sends it.
const anaJson: (data: AnaShape) => JSONObject = (
  data: AnaShape,
): JSONObject => {
  return {
    userId: ME,
    userName: "Ana Lopez",
    userEmail: "ana@example.com",
    status: data.status,
    methods: data.methods,
    coverage: data.coverage || [COVERED],
    reasons: [],
    reachedVia: ["Direct"],
  };
};

const summaryOf: (data: AnaShape) => ReadinessSummaryWire = (
  data: AnaShape,
): ReadinessSummaryWire => {
  return parseReadinessSummary({
    projectId: PROJECT_ID,
    isFallbackEnabled: true,
    users: [anaJson(data)],
  });
};

const ana: (data: AnaShape) => UserReadinessWire = (
  data: AnaShape,
): UserReadinessWire => {
  return summaryOf(data).users[0]!;
};

// Ana's only method is an SMS number whose last pages were not delivered.
const ONLY_SMS_UNDELIVERED: AnaShape = {
  status: "NotReachable",
  methods: [{ ...SMS, isUndelivered: true }],
};

// Her email still reaches her.
const SMS_UNDELIVERED_EMAIL_REACHES: AnaShape = {
  status: "PartiallyReady",
  methods: [{ ...SMS, isUndelivered: true }, EMAIL],
};

// And a severity has no rule of hers.
const SMS_UNDELIVERED_WITH_GAP: AnaShape = {
  ...SMS_UNDELIVERED_EMAIL_REACHES,
  coverage: [GAP],
};

describe("what the Dashboard reads", () => {
  test("a method the server marks, and only that one", () => {
    const readiness: UserReadinessWire = ana(SMS_UNDELIVERED_EMAIL_REACHES);

    expect(readiness.methods[0]!.isUndelivered).toBe(true);
    expect("isUndelivered" in readiness.methods[1]!).toBe(false);
    expect(getUndeliveredMethods(readiness)).toEqual([readiness.methods[0]]);
  });

  test("from a server that says nothing of it, no method is", () => {
    const readiness: UserReadinessWire = ana({
      status: "Ready",
      methods: [SMS],
    });

    expect(getUndeliveredMethods(readiness)).toEqual([]);
    expect(isNotDeliveredOnly(readiness)).toBe(false);
  });
});

describe("the status and its sentences", () => {
  test("nothing reaches her: the sentence names the method, not a missing one or a switched-off channel", () => {
    const readiness: UserReadinessWire = ana(ONLY_SMS_UNDELIVERED);

    expect(getStatusShortLabel(readiness)).toBe("Unreachable");
    expect(getStatusConsequence(readiness, { isFallbackEnabled: true })).toBe(
      "The last pages sent to Ana Lopez on SMS were not delivered, so pages routed to them may never arrive.",
    );
    expect(
      getSelfAddressedConsequence(readiness, { isFallbackEnabled: true }),
    ).toBe(
      "the last pages sent to you on SMS were not delivered, so pages routed to you may never arrive.",
    );
  });

  test("another method reaches her and she has no gap: Not delivered, and where pages still reach her", () => {
    const readiness: UserReadinessWire = ana(SMS_UNDELIVERED_EMAIL_REACHES);

    expect(isNotDeliveredOnly(readiness)).toBe(true);
    expect(getStatusShortLabel(readiness)).toBe("Not delivered");
    expect(getStatusConsequence(readiness, { isFallbackEnabled: false })).toBe(
      "The last pages sent to Ana Lopez on SMS were not delivered. Pages still reach them on email.",
    );
    expect(
      getSelfAddressedConsequence(readiness, { isFallbackEnabled: false }),
    ).toBe(
      "the last pages sent to you on SMS were not delivered. Pages still reach you on email.",
    );
  });

  test("with a gap as well, the gap is what the status counts, and the fallback names only where pages arrive", () => {
    const readiness: UserReadinessWire = ana(SMS_UNDELIVERED_WITH_GAP);

    expect(isNotDeliveredOnly(readiness)).toBe(false);
    expect(getStatusShortLabel(readiness)).toBe("1 gap");
    expect(getStatusConsequence(readiness, { isFallbackEnabled: true })).toBe(
      "Ana Lopez has 1 rule gap. Those pages still reach them on email through the fallback, so nothing is dropped — but with default timing rather than the rules they would have chosen.",
    );
  });
});

const KNOWN_PROBES: Omit<SetupChecklistInput, "readiness"> = {
  isFallbackEnabled: true,
  isFallbackKnown: true,
  onCallShiftAlerts: { isKnown: true, hasAnyChannelEnabled: true },
  deliverableSettings: { isKnown: true, undeliverableChannels: [] },
  incomingCall: {
    isKnown: true,
    hasPolicyInProject: false,
    hasVerifiedNumber: false,
  },
  slack: {
    isKnown: true,
    isConnectedForProject: false,
    isConnectedForUser: false,
  },
  microsoftTeams: {
    isKnown: true,
    isConnectedForProject: false,
    isConnectedForUser: false,
  },
  customFields: { isKnown: true, fieldCount: 0, filledFieldCount: 0 },
};

const checklistOf: (readiness: UserReadinessWire) => SetupChecklist = (
  readiness: UserReadinessWire,
): SetupChecklist => {
  return buildSetupChecklist({ ...KNOWN_PROBES, readiness: readiness });
};

const stepOf: (
  checklist: SetupChecklist,
  key: string,
) => SetupStep | undefined = (
  checklist: SetupChecklist,
  key: string,
): SetupStep | undefined => {
  return checklist.sections
    .flatMap((section: { steps: Array<SetupStep> }): Array<SetupStep> => {
      return section.steps;
    })
    .find((step: SetupStep): boolean => {
      return step.key === key;
    });
};

describe("her setup checklist", () => {
  test("asks her to check the method, by name and number, where she manages her methods", () => {
    const step: SetupStep | undefined = stepOf(
      checklistOf(ana(SMS_UNDELIVERED_EMAIL_REACHES)),
      "pages-delivered",
    );

    expect(step).toBeDefined();
    expect(step!.status).toBe(SetupStepStatus.Incomplete);
    expect(step!.importance).toBe(SetupStepImportance.Required);
    expect(step!.pageMap).toBe(PageMap.USER_SETTINGS_NOTIFICATION_METHODS);
    expect(step!.detail).toBe(
      "The last pages sent to SMS · +1 •••• 4821 were not delivered.",
    );
  });

  test("on a Persian page, the number still reads +1 •••• 4821 (#6605)", () => {
    const step: SetupStep | undefined = stepOf(
      checklistOf(ana(SMS_UNDELIVERED_EMAIL_REACHES)),
      "pages-delivered",
    );
    // A Persian wording of the sentence, as the translation pass adds one.
    const persian: Translator = createTranslator(
      (text: string): string | undefined => {
        return text === "The last pages sent to {{methods}} were not delivered."
          ? "آخرین صفحه ها به {{methods}} نرسید."
          : undefined;
      },
      "fa",
    );

    // Set apart in a left-to-right isolate, so its + stays in front.
    expect(getSetupStepDetailText(step!.detailWords!, persian)).toContain(
      `${String.fromCharCode(0x2066)}+1 •••• 4821${String.fromCharCode(0x2069)}`,
    );
    // An English page gets the number as it is.
    expect(step!.detail).not.toContain(String.fromCharCode(0x2066));
  });

  test("reachable with no gap, she still has something to do", () => {
    const checklist: SetupChecklist = checklistOf(
      ana(SMS_UNDELIVERED_EMAIL_REACHES),
    );

    expect(checklist.headlineStatus).toBe(SetupHeadlineStatus.NeedsSetup);
    expect(checklist.completedCount).toBeLessThan(checklist.totalCount);
    expect(checklist.headlineConsequence).toBe(
      "The last pages sent to you on SMS were not delivered. Pages still reach you on email.",
    );
  });

  test("nothing reaching her: the channel step is done, for her channel is on, and this step is not", () => {
    const checklist: SetupChecklist = checklistOf(ana(ONLY_SMS_UNDELIVERED));

    expect(checklist.headlineStatus).toBe(SetupHeadlineStatus.NotReachable);
    expect(stepOf(checklist, "channels-enabled")!.status).toBe(
      SetupStepStatus.Complete,
    );
    expect(stepOf(checklist, "pages-delivered")!.status).toBe(
      SetupStepStatus.Incomplete,
    );
  });

  test("a verified method on a switched-off channel beside it is still the channel step's", () => {
    const checklist: SetupChecklist = checklistOf(
      ana({
        status: "NotReachable",
        methods: [
          { ...SMS, isUndelivered: true },
          { ...SMS, methodType: "WhatsApp", methodId: EMAIL_ID },
        ],
      }),
    );

    expect(stepOf(checklist, "channels-enabled")!.status).toBe(
      SetupStepStatus.Blocked,
    );
    expect(stepOf(checklist, "pages-delivered")!.status).toBe(
      SetupStepStatus.Incomplete,
    );
  });

  test("never there when no method's pages failed: it never says pages are delivered", () => {
    expect(
      stepOf(
        checklistOf(ana({ status: "Ready", methods: [SMS] })),
        "pages-delivered",
      ),
    ).toBeUndefined();
  });
});

describe("the bell", () => {
  test("says her last pages were not delivered, first, and opens her checklist", () => {
    for (const readiness of [
      ana(ONLY_SMS_UNDELIVERED),
      ana(SMS_UNDELIVERED_EMAIL_REACHES),
    ]) {
      const reason: NotificationSetupReason | null =
        getNotificationSetupReason(readiness);

      expect(reason).toBe(NotificationSetupReason.PagesNotDelivered);
      expect(getNotificationSetupReasonText(reason!)).toBe(
        "Your last pages were not delivered.",
      );
      expect(getNotificationSetupPage(reason!)).toBe(
        PageMap.USER_SETTINGS_SETUP,
      );
    }
  });

  test("on no policy, it says nothing", () => {
    const readiness: UserReadinessWire = {
      ...ana(SMS_UNDELIVERED_EMAIL_REACHES),
      reachedVia: [],
    };

    expect(getNotificationSetupReason(readiness)).toBeNull();
  });
});

describe("an escalation level's card", () => {
  const reportOf: (data: AnaShape) => RuleReadinessReport = (
    data: AnaShape,
  ): RuleReadinessReport => {
    return buildRuleReadinessReport({
      directUsers: [{ userId: ME, label: "Ana Lopez" }],
      groups: [],
      resolutions: {},
      index: buildReadinessIndex(summaryOf(data)),
      isTruncated: false,
    });
  };

  test("somebody nothing reaches is one who cannot be paged", () => {
    const report: RuleReadinessReport = reportOf(ONLY_SMS_UNDELIVERED);

    expect(report.unreachable).toHaveLength(1);
    expect(report.gaps).toHaveLength(0);
  });

  test("somebody reachable with no gap is not one with gaps: their pages follow their rules", () => {
    const report: RuleReadinessReport = reportOf(SMS_UNDELIVERED_EMAIL_REACHES);

    expect(report.unreachable).toHaveLength(0);
    expect(report.gaps).toHaveLength(0);
  });

  test("somebody with a gap is, as before", () => {
    expect(reportOf(SMS_UNDELIVERED_WITH_GAP).gaps).toHaveLength(1);
  });
});
