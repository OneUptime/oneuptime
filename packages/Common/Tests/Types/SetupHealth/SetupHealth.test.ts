import {
  WhoIsToldBreak,
  WhoIsToldBreakKind,
  WhoIsToldChannels,
  WhoIsToldCriteria,
  WhoIsToldEvent,
  WhoIsToldFix,
  WhoIsToldOwnerAddedBy,
  WhoIsToldOwnerKind,
  WhoIsToldOwnerNotReached,
  WhoIsToldOwnerProblem,
  WhoIsToldOwnersSource,
  WhoIsToldPersonProblem,
  WhoIsToldPolicy,
  WhoIsToldResult,
  WhoIsToldServerChannel,
  getWhoIsToldBreaks,
  makeWhoIsToldBreak,
  redactWhoIsTold,
} from "../../../Types/Monitor/WhoIsTold";
import { OnCallPageChannel } from "../../../Types/OnCallDutyPolicy/OnCallPageChannel";
import { OnCallTestPageRecordKind } from "../../../Types/OnCallDutyPolicy/OnCallTestPage";
import {
  DOMAIN_VERIFICATION_GRACE_IN_MS,
  INGESTION_KEY_HTTP_USE_RECORDED_SINCE,
  INGESTION_KEY_UNUSED_AFTER_IN_DAYS,
  INGESTION_KEY_USE_RECORDED_SINCE,
  MONITOR_OFF_FOR_LONG_IN_DAYS,
  SETUP_HEALTH_CHECK_ORDER,
  SETUP_HEALTH_LEVEL_ORDER,
  SETUP_HEALTH_LEVELS_ON_HOME,
  SETUP_HEALTH_RECORD_KINDS_WITH_A_PAGE,
  SETUP_HEALTH_RESPONDER_REASON_ORDER,
  SETUP_HEALTH_WORDS,
  SetupHealthCertificateEndingReason,
  SetupHealthCertificateReason,
  SetupHealthCheck,
  SetupHealthCollectorResourceFact,
  SetupHealthConditionWithoutQuery,
  SetupHealthDashboardDomainFact,
  SetupHealthDismissal,
  SetupHealthDomainFact,
  SetupHealthEventKind,
  SetupHealthFacts,
  SetupHealthFinding,
  SetupHealthFix,
  SetupHealthFormDomainFact,
  SetupHealthIngestionKeyFact,
  SetupHealthLevel,
  SetupHealthMonitorFact,
  SetupHealthMonitorReason,
  SetupHealthMonitorWatch,
  SetupHealthOwnerSubject,
  SetupHealthReadable,
  SetupHealthRecord,
  SetupHealthRecordKind,
  SetupHealthResponderReason,
  SetupHealthScheduleReason,
  applySetupHealthDismissals,
  compareSetupHealthFindings,
  doesSetupHealthFindingConcernRecord,
  doesSetupHealthWatchCover,
  findSetupHealthDismissal,
  formatEnglishTime,
  formatEnglishUsd,
  getChainFindings,
  getDomainCertificateReason,
  getResourceNotWatchedFindings,
  getSetupHealthCounts,
  getSetupHealthDismissalId,
  getSetupHealthFactsForReader,
  getSetupHealthFindingKey,
  getSetupHealthFindings,
  getSetupHealthFindingsForRecord,
  getSetupHealthRecordIds,
  hasSetupHealthPrivateEvent,
  isIngestionKeyNeverUsed,
  isSetupHealthFindingReadable,
  isSetupHealthRecordKindWithAPage,
  makeSetupHealthFinding,
  redactSetupHealthFindings,
  usesPaidMessages,
} from "../../../Types/SetupHealth/SetupHealth";
import { getTemplatePlaceholders } from "../../../Types/Translator";
import { describe, expect, test } from "@jest/globals";

/*
 * SETUP HEALTH (#6812): every rule, with a project that breaks it and one
 * that does not; how the findings are merged, ordered, dismissed and
 * redacted; and the words each finding says.
 */

const PROJECT: string = "68120000-0000-4000-8000-000000000001";
const NOW: string = "2026-11-12T12:00:00.000Z";
const CHECKOUT: string = "68120000-0000-4000-8000-0000000000a1";
const BILLING: string = "68120000-0000-4000-8000-0000000000a2";
const PRIMARY: string = "68120000-0000-4000-8000-0000000000b1";
const SECONDARY: string = "68120000-0000-4000-8000-0000000000b2";
const ANA: string = "68120000-0000-4000-8000-0000000000c1";
const BEN: string = "68120000-0000-4000-8000-0000000000c2";
const SCHEDULE: string = "68120000-0000-4000-8000-0000000000d1";
const STATUS_PAGE: string = "68120000-0000-4000-8000-0000000000e1";
const DOMAIN: string = "68120000-0000-4000-8000-0000000000e2";

function facts(overrides: Partial<SetupHealthFacts> = {}): SetupHealthFacts {
  return {
    projectId: PROJECT,
    now: NOW,
    chains: [],
    channels: null,
    policies: [],
    policyIdsRunByRules: [],
    responders: [],
    schedules: [],
    balance: null,
    serverCanSendEmail: null,
    monitors: [],
    statusPages: [],
    statusPageDomains: [],
    owners: null,
    workspaces: [],
    telemetry: null,
    ingestionKeys: [],
    ...overrides,
  };
}

function channels(
  overrides: Partial<WhoIsToldChannels> = {},
): WhoIsToldChannels {
  return {
    isBillingEnabled: false,
    isSmsOn: true,
    isCallOn: true,
    isWhatsAppOn: true,
    isTelegramOn: true,
    hasOwnTwilioForSms: false,
    hasOwnTwilioForCalls: false,
    serverCanSendEmail: null,
    serverCanSendSms: null,
    serverCanCall: null,
    ...overrides,
  };
}

function brk(data: Omit<WhoIsToldBreak, "message" | "fix">): WhoIsToldBreak {
  return makeWhoIsToldBreak({ fix: WhoIsToldFix.MonitorCriteria, ...data });
}

function chain(data: {
  monitorId?: string;
  monitorName?: string;
  breaks?: Array<WhoIsToldBreak>;
  criteria?: Array<WhoIsToldCriteria>;
  channels?: WhoIsToldChannels;
}): WhoIsToldResult {
  return {
    monitorId: data.monitorId || CHECKOUT,
    monitorName: data.monitorName || "Checkout API",
    checkedAt: NOW,
    criteria: data.criteria || [],
    channels: data.channels || channels(),
    breaks: data.breaks || [],
  };
}

function criteriaPaging(data: {
  policyId: string;
  isNamedByCriteria?: boolean;
  personChannels?: Array<OnCallPageChannel>;
}): WhoIsToldCriteria {
  const policy: WhoIsToldPolicy = {
    id: data.policyId,
    name: "Primary",
    isHidden: false,
    isNamedByCriteria: Boolean(data.isNamedByCriteria),
    ruleIds: [],
    levelCount: 1,
    people: [
      {
        userId: ANA,
        name: "Ana Lopez",
        channels: data.personChannels || [OnCallPageChannel.Email],
        isFallback: false,
        isReachable: true,
      },
    ],
    notPaged: [],
  };

  return {
    id: "offline",
    name: "Offline",
    statusName: "Offline",
    events: [
      {
        kind: OnCallTestPageRecordKind.Incident,
        title: "Checkout API is offline",
        severityName: "Critical",
        owners: {
          source: WhoIsToldOwnersSource.ProjectOwners,
          userNames: [],
          teamNames: [],
        },
        ownerRules: [],
        rules: [],
        policies: [policy],
        statusPages: [],
      },
    ],
  };
}

function monitorFact(
  overrides: Partial<SetupHealthMonitorFact> = {},
): SetupHealthMonitorFact {
  return {
    id: CHECKOUT,
    name: "Checkout API",
    isCheckedByProbes: true,
    isTurnedOff: false,
    updatedAt: NOW,
    hasNoProbeOn: false,
    areAllProbesDisconnected: false,
    isTelemetryMonitor: false,
    ...overrides,
  };
}

function only(
  findings: Array<SetupHealthFinding>,
  check: SetupHealthCheck,
): Array<SetupHealthFinding> {
  return findings.filter((finding: SetupHealthFinding): boolean => {
    return finding.check === check;
  });
}

function daysAgo(days: number): string {
  return new Date(
    new Date(NOW).getTime() - days * 24 * 60 * 60 * 1000,
  ).toISOString();
}

describe("the monitors' chains, as findings", () => {
  test("a monitor whose criteria do nothing tells nobody: worth fixing, on its Criteria page", () => {
    const findings: Array<SetupHealthFinding> = getSetupHealthFindings(
      facts({
        chains: [
          chain({
            breaks: [brk({ kind: WhoIsToldBreakKind.NothingHappens })],
          }),
        ],
      }),
    );

    expect(findings).toHaveLength(1);
    expect(findings[0]).toMatchObject({
      check: SetupHealthCheck.MonitorTellsNobody,
      level: SetupHealthLevel.WorthFixing,
      record: {
        kind: SetupHealthRecordKind.Monitor,
        id: CHECKOUT,
        name: "Checkout API",
      },
      fix: SetupHealthFix.MonitorCriteria,
      fixRecordId: CHECKOUT,
    });
    expect(findings[0]!.sentence).toBe(
      "Checkout API tells nobody when it goes down: none of its criteria changes its status or opens an incident or an alert.",
    );
  });

  test("a monitor with no break has no finding", () => {
    expect(
      getSetupHealthFindings(facts({ chains: [chain({ breaks: [] })] })),
    ).toEqual([]);
  });

  test("a monitor whose incidents page nobody is worth fixing in a project with an on-call policy", () => {
    const findings: Array<SetupHealthFinding> = getSetupHealthFindings(
      facts({
        policies: [{ id: PRIMARY, name: "Primary" }],
        policyIdsRunByRules: [PRIMARY],
        chains: [
          chain({
            breaks: [
              brk({
                kind: WhoIsToldBreakKind.NobodyPaged,
                recordKind: OnCallTestPageRecordKind.Incident,
              }),
            ],
          }),
        ],
      }),
    );

    expect(findings).toHaveLength(1);
    expect(findings[0]).toMatchObject({
      check: SetupHealthCheck.MonitorPagesNobody,
      level: SetupHealthLevel.WorthFixing,
      subject: SetupHealthEventKind.Incident,
      fix: SetupHealthFix.IncidentOnCallRules,
      fixRecordId: "",
    });
    expect(findings[0]!.sentence).toBe(
      "Nobody is paged when Checkout API goes down: no on-call rule matches its incidents.",
    );
  });

  test("in a project with no on-call policy yet, a monitor that pages nobody is only a suggestion", () => {
    const findings: Array<SetupHealthFinding> = getSetupHealthFindings(
      facts({
        chains: [
          chain({
            breaks: [
              brk({
                kind: WhoIsToldBreakKind.NobodyPaged,
                recordKind: OnCallTestPageRecordKind.Incident,
              }),
            ],
          }),
        ],
      }),
    );

    expect(findings[0]!.level).toBe(SetupHealthLevel.Suggestion);
  });

  /*
   * #7369: Set Up Paging opened the incident on-call rules builder in a
   * project with no on-call policy, where a rule has nothing to page. It
   * opens the on-call guided setup there, for incidents and alerts alike;
   * the words stay the monitor's.
   */
  test.each([
    [OnCallTestPageRecordKind.Incident, SetupHealthEventKind.Incident],
    [OnCallTestPageRecordKind.Alert, SetupHealthEventKind.Alert],
  ])(
    "no on-call policy yet: the %s's fix is the on-call guided setup",
    (recordKind: OnCallTestPageRecordKind, subject: SetupHealthEventKind) => {
      const findings: Array<SetupHealthFinding> = getSetupHealthFindings(
        facts({
          chains: [
            chain({
              breaks: [
                makeWhoIsToldBreak({
                  kind: WhoIsToldBreakKind.NobodyPaged,
                  recordKind: recordKind,
                  fix: WhoIsToldFix.OnCallGuidedSetup,
                }),
              ],
            }),
          ],
        }),
      );

      expect(findings).toHaveLength(1);
      expect(findings[0]).toMatchObject({
        check: SetupHealthCheck.MonitorPagesNobody,
        level: SetupHealthLevel.Suggestion,
        subject: subject,
        fix: SetupHealthFix.OnCallGuidedSetup,
        fixRecordId: "",
      });
      expect(findings[0]!.sentence).toContain(
        "Nobody is paged when Checkout API goes down",
      );
    },
  );

  test("with a policy, the rules stay the fix, whichever break's fix it came with", () => {
    const findings: Array<SetupHealthFinding> = getSetupHealthFindings(
      facts({
        policies: [{ id: PRIMARY, name: "Primary" }],
        policyIdsRunByRules: [PRIMARY],
        chains: [
          chain({
            breaks: [
              brk({
                kind: WhoIsToldBreakKind.NobodyPaged,
                recordKind: OnCallTestPageRecordKind.Alert,
              }),
            ],
          }),
        ],
      }),
    );

    expect(findings[0]!.fix).toBe(SetupHealthFix.AlertOnCallRules);
    expect(findings[0]!.level).toBe(SetupHealthLevel.WorthFixing);
  });

  test("alerts that page nobody have their own words and the alert rules as the fix, beside the incidents'", () => {
    const findings: Array<SetupHealthFinding> = getSetupHealthFindings(
      facts({
        policies: [{ id: PRIMARY, name: "Primary" }],
        policyIdsRunByRules: [PRIMARY],
        chains: [
          chain({
            breaks: [
              brk({
                kind: WhoIsToldBreakKind.NobodyPaged,
                recordKind: OnCallTestPageRecordKind.Incident,
              }),
              brk({
                kind: WhoIsToldBreakKind.NobodyPaged,
                recordKind: OnCallTestPageRecordKind.Alert,
              }),
            ],
          }),
        ],
      }),
    );

    expect(
      findings.map((finding: SetupHealthFinding): string => {
        return `${finding.subject}:${finding.fix}`;
      }),
    ).toEqual([
      `${SetupHealthEventKind.Alert}:${SetupHealthFix.AlertOnCallRules}`,
      `${SetupHealthEventKind.Incident}:${SetupHealthFix.IncidentOnCallRules}`,
    ]);
    expect(findings[0]!.sentence).toBe(
      "Nobody is paged when Checkout API goes down: no on-call rule matches its alerts.",
    );
  });

  test("a monitor that opens alerts while only incidents have on-call rules: pages will not arrive", () => {
    const findings: Array<SetupHealthFinding> = getSetupHealthFindings(
      facts({
        chains: [
          chain({
            breaks: [
              brk({
                kind: WhoIsToldBreakKind.OnlyIncidentsHaveRules,
                recordKind: OnCallTestPageRecordKind.Alert,
              }),
            ],
          }),
        ],
      }),
    );

    expect(findings[0]).toMatchObject({
      check: SetupHealthCheck.MonitorAlertsPageNobody,
      level: SetupHealthLevel.PagesWillNotArrive,
      fix: SetupHealthFix.AlertOnCallRules,
    });
    expect(findings[0]!.sentence).toBe(
      "Nobody is paged for the alerts of Checkout API: only incidents have on-call rules.",
    );
  });

  // Their grouping rule notifies on the episode instead of each alert (#18921).
  test("a monitor whose alerts are left to an episode that pages nobody is worth fixing in the grouping rules, beside its other alerts", () => {
    const findings: Array<SetupHealthFinding> = getSetupHealthFindings(
      facts({
        policies: [{ id: PRIMARY, name: "Primary" }],
        policyIdsRunByRules: [PRIMARY],
        chains: [
          chain({
            breaks: [
              brk({
                kind: WhoIsToldBreakKind.EpisodePagesNobody,
                recordKind: OnCallTestPageRecordKind.Alert,
              }),
              brk({
                kind: WhoIsToldBreakKind.NobodyPaged,
                recordKind: OnCallTestPageRecordKind.Alert,
              }),
            ],
          }),
        ],
      }),
    );
    const ofEpisode: SetupHealthFinding | undefined = findings.find(
      (finding: SetupHealthFinding): boolean => {
        return finding.fix === SetupHealthFix.AlertGroupingRules;
      },
    );

    expect(findings).toHaveLength(2);
    expect(ofEpisode).toMatchObject({
      check: SetupHealthCheck.MonitorPagesNobody,
      level: SetupHealthLevel.WorthFixing,
      record: { kind: SetupHealthRecordKind.Monitor, id: CHECKOUT },
      fixRecordId: "",
    });
    expect(ofEpisode!.sentence).toBe(
      "Nobody is paged for the alerts of Checkout API once they are in an episode: their grouping rule notifies on the episode instead of each alert, and no on-call policy runs for the episode.",
    );
  });

  test("a policy with no escalation rules is the policy's finding, said once with every monitor that runs it", () => {
    const noLevels: WhoIsToldBreak = brk({
      kind: WhoIsToldBreakKind.PolicyHasNoLevels,
      policyId: PRIMARY,
      policyName: "Primary",
    });

    const findings: Array<SetupHealthFinding> = getSetupHealthFindings(
      facts({
        policies: [{ id: PRIMARY, name: "Primary" }],
        policyIdsRunByRules: [PRIMARY],
        chains: [
          chain({ breaks: [noLevels] }),
          chain({
            monitorId: BILLING,
            monitorName: "Billing API",
            breaks: [noLevels],
          }),
        ],
      }),
    );

    expect(findings).toHaveLength(1);
    expect(findings[0]).toMatchObject({
      check: SetupHealthCheck.PolicyHasNoEscalationRules,
      level: SetupHealthLevel.PagesWillNotArrive,
      record: {
        kind: SetupHealthRecordKind.OnCallDutyPolicy,
        id: PRIMARY,
        name: "Primary",
      },
      fix: SetupHealthFix.OnCallPolicy,
      fixRecordId: PRIMARY,
    });
    expect(
      findings[0]!.related.map((record: { id: string }): string => {
        return record.id;
      }),
    ).toEqual([CHECKOUT, BILLING]);
    expect(findings[0]!.sentence).toBe(
      "On-call policy Primary has no escalation rules, so it pages nobody.",
    );
  });

  test("a policy that reaches nobody right now names the policy, by the project's name when the break has none", () => {
    const findings: Array<SetupHealthFinding> = getSetupHealthFindings(
      facts({
        policies: [{ id: SECONDARY, name: "Secondary" }],
        policyIdsRunByRules: [SECONDARY],
        chains: [
          chain({
            breaks: [
              brk({
                kind: WhoIsToldBreakKind.PolicyReachesNobody,
                policyId: SECONDARY,
              }),
            ],
          }),
        ],
      }),
    );

    expect(findings[0]).toMatchObject({
      check: SetupHealthCheck.PolicyReachesNobody,
      record: { id: SECONDARY, name: "Secondary" },
    });
    expect(findings[0]!.sentence).toBe(
      "On-call policy Secondary reaches nobody right now: nobody is on call in its first escalation rule.",
    );
  });

  test("a policy break without a policy says nothing", () => {
    expect(
      getChainFindings(
        facts(),
        chain({
          breaks: [brk({ kind: WhoIsToldBreakKind.PolicyHasNoLevels })],
        }),
      ),
    ).toEqual([]);
  });

  test.each([
    [
      WhoIsToldPersonProblem.NoVerifiedMethod,
      SetupHealthResponderReason.NoVerifiedMethod,
      "Ana Lopez has no verified notification method, so pages don't reach them.",
    ],
    [
      WhoIsToldPersonProblem.NoRuleNoFallback,
      SetupHealthResponderReason.NoRuleNoFallback,
      "Ana Lopez has no on-call rule that works for some pages an on-call policy sends them, and this project doesn't fall back to verified methods.",
    ],
    [
      WhoIsToldPersonProblem.OptedOut,
      SetupHealthResponderReason.OptedOut,
      "Ana Lopez opted out of some pages an on-call policy sends them.",
    ],
    // Paged only where their last pages were not delivered (#13085, #13086), as Readiness says it (#12946).
    [
      WhoIsToldPersonProblem.PagesNotDelivered,
      SetupHealthResponderReason.PagesNotDelivered,
      "The last pages sent to Ana Lopez were not delivered, so pages don't reach them.",
    ],
  ])(
    "a person a policy can't page (%s) is the person's finding, on Readiness",
    (
      problem: WhoIsToldPersonProblem,
      reason: SetupHealthResponderReason,
      sentence: string,
    ) => {
      const findings: Array<SetupHealthFinding> = getSetupHealthFindings(
        facts({
          policies: [{ id: PRIMARY, name: "Primary" }],
          policyIdsRunByRules: [PRIMARY],
          chains: [
            chain({
              breaks: [
                brk({
                  kind: WhoIsToldBreakKind.PersonUnreachable,
                  policyId: PRIMARY,
                  policyName: "Primary",
                  userId: ANA,
                  userName: "Ana Lopez",
                  problem: problem,
                }),
              ],
            }),
          ],
        }),
      );

      expect(findings).toHaveLength(1);
      expect(findings[0]).toMatchObject({
        check: SetupHealthCheck.ResponderCannotBePaged,
        level: SetupHealthLevel.PagesWillNotArrive,
        reason: reason,
        record: { kind: SetupHealthRecordKind.User, id: ANA },
        related: [
          {
            kind: SetupHealthRecordKind.OnCallDutyPolicy,
            id: PRIMARY,
            name: "Primary",
          },
        ],
        fix: SetupHealthFix.OnCallReadiness,
      });
      expect(findings[0]!.sentence).toBe(sentence);
    },
  );

  test("a person reached only by switched-off channels is the switch's finding, not theirs", () => {
    expect(
      getChainFindings(
        facts(),
        chain({
          breaks: [
            brk({
              kind: WhoIsToldBreakKind.PersonUnreachable,
              userId: ANA,
              problem: WhoIsToldPersonProblem.ChannelsOff,
            }),
          ],
        }),
      ),
    ).toEqual([]);
  });

  test("a channel switched off is the project's, by its name, once however many monitors use it", () => {
    const off: WhoIsToldBreak = brk({
      kind: WhoIsToldBreakKind.ChannelOff,
      channel: OnCallPageChannel.Call,
    });

    const findings: Array<SetupHealthFinding> = getSetupHealthFindings(
      facts({
        chains: [
          chain({ breaks: [off] }),
          chain({ monitorId: BILLING, monitorName: "Billing", breaks: [off] }),
        ],
      }),
    );

    expect(findings).toHaveLength(1);
    expect(findings[0]).toMatchObject({
      check: SetupHealthCheck.ChannelOff,
      level: SetupHealthLevel.PagesWillNotArrive,
      subject: OnCallPageChannel.Call,
      record: { kind: SetupHealthRecordKind.Project, id: PROJECT },
      fix: SetupHealthFix.ProjectNotificationSettings,
    });
    expect(findings[0]!.related).toHaveLength(2);
    expect(findings[0]!.sentence).toBe(
      "Phone call is off in this project, so pages that use it are not sent.",
    );
  });

  test("two channels off are two findings", () => {
    const findings: Array<SetupHealthFinding> = getSetupHealthFindings(
      facts({
        chains: [
          chain({
            breaks: [
              brk({
                kind: WhoIsToldBreakKind.ChannelOff,
                channel: OnCallPageChannel.SMS,
              }),
              brk({
                kind: WhoIsToldBreakKind.ChannelOff,
                channel: OnCallPageChannel.Call,
              }),
            ],
          }),
        ],
      }),
    );

    expect(only(findings, SetupHealthCheck.ChannelOff)).toHaveLength(2);
  });

  test("an empty balance on OneUptime Cloud is the project's, on Billing", () => {
    const findings: Array<SetupHealthFinding> = getSetupHealthFindings(
      facts({
        chains: [
          chain({ breaks: [brk({ kind: WhoIsToldBreakKind.NoBalance })] }),
        ],
      }),
    );

    expect(findings[0]).toMatchObject({
      check: SetupHealthCheck.NoBalance,
      level: SetupHealthLevel.PagesWillNotArrive,
      fix: SetupHealthFix.ProjectBilling,
    });
    expect(findings[0]!.sentence).toBe(
      "This project has no balance left for SMS and calls, so they are not sent.",
    );
  });

  test("a server that can't send SMS, which a page uses, is said for the server's admin", () => {
    const findings: Array<SetupHealthFinding> = getSetupHealthFindings(
      facts({
        chains: [
          chain({
            breaks: [
              brk({
                kind: WhoIsToldBreakKind.ServerCannotSend,
                channel: WhoIsToldServerChannel.SMS,
              }),
            ],
          }),
        ],
      }),
    );

    expect(findings[0]).toMatchObject({
      check: SetupHealthCheck.ServerCannotSend,
      subject: WhoIsToldServerChannel.SMS,
      fix: SetupHealthFix.ServerSettings,
    });
    expect(findings[0]!.sentence).toBe(
      "This server can't send SMS yet, so SMS pages are not sent.",
    );
  });

  test("every break the card can show becomes a finding of the list, so the two never disagree", () => {
    const kinds: Array<WhoIsToldBreakKind> = Object.values(WhoIsToldBreakKind);

    for (const kind of kinds) {
      const found: Array<SetupHealthFinding> = getChainFindings(
        facts(),
        chain({
          breaks: [
            brk({
              kind: kind,
              recordKind: OnCallTestPageRecordKind.Incident,
              policyId: PRIMARY,
              policyName: "Primary",
              userId: ANA,
              userName: "Ana Lopez",
              problem: WhoIsToldPersonProblem.NoVerifiedMethod,
              channel: OnCallPageChannel.SMS,
            }),
          ],
        }),
      );

      expect({ kind: kind, findings: found.length }).toEqual({
        kind: kind,
        findings: 1,
      });
    }
  });

  test("the breaks the resolver's own rules find for a chain are the ones the list says", () => {
    const criteria: Array<WhoIsToldCriteria> = [
      {
        id: "offline",
        name: "Offline",
        statusName: "Offline",
        events: [
          {
            kind: OnCallTestPageRecordKind.Alert,
            title: "Checkout API is slow",
            severityName: "Warning",
            owners: {
              source: WhoIsToldOwnersSource.ProjectOwners,
              userNames: [],
              teamNames: [],
            },
            ownerRules: [],
            rules: [],
            policies: [],
            statusPages: [],
          },
        ],
      },
    ];
    const breaks: Array<WhoIsToldBreak> = getWhoIsToldBreaks({
      criteria: criteria,
      channels: channels(),
      projectHasIncidentOnCallRules: true,
      projectHasAlertOnCallRules: false,
      projectHasOnCallPolicies: true,
    });

    const findings: Array<SetupHealthFinding> = getSetupHealthFindings(
      facts({ chains: [chain({ criteria: criteria, breaks: breaks })] }),
    );

    expect(
      breaks.map((item: WhoIsToldBreak) => {
        return item.kind;
      }),
    ).toEqual([WhoIsToldBreakKind.OnlyIncidentsHaveRules]);
    expect(
      findings.map((item: SetupHealthFinding) => {
        return item.check;
      }),
    ).toEqual([SetupHealthCheck.MonitorAlertsPageNobody]);
  });

  /*
   * A READER OF A PRIVATE RECORD (#9370): the card of a monitor whose
   * incident is private, and not theirs to see, raises none of its breaks
   * for them (redactWhoIsTold) - so the list raises none of them either.
   * Checkout's incident is private, Billing's is not, and both page
   * Primary, which has no escalation rules.
   */
  describe("for a reader of a private record", () => {
    function pagesPrimary(data: {
      monitorId: string;
      monitorName: string;
      isPrivate: boolean;
    }): WhoIsToldResult {
      const criteria: WhoIsToldCriteria = criteriaPaging({
        policyId: PRIMARY,
      });
      const event: WhoIsToldEvent = criteria.events[0]!;
      event.policies[0]!.levelCount = 0;
      event.policies[0]!.people = [];

      if (data.isPrivate) {
        event.isPrivate = true;
        event.ownerIds = { userIds: [ANA], teamIds: [] };
      }

      const projectFacts: {
        projectHasIncidentOnCallRules: boolean;
        projectHasAlertOnCallRules: boolean;
        projectHasOnCallPolicies: boolean;
      } = {
        projectHasIncidentOnCallRules: true,
        projectHasAlertOnCallRules: true,
        projectHasOnCallPolicies: true,
      };

      return {
        ...chain({
          monitorId: data.monitorId,
          monitorName: data.monitorName,
          criteria: [criteria],
          breaks: getWhoIsToldBreaks({
            criteria: [criteria],
            channels: channels(),
            ...projectFacts,
          }),
        }),
        facts: projectFacts,
      };
    }

    const project: () => SetupHealthFacts = (): SetupHealthFacts => {
      return facts({
        chains: [
          pagesPrimary({
            monitorId: CHECKOUT,
            monitorName: "Checkout API",
            isPrivate: true,
          }),
          pagesPrimary({
            monitorId: BILLING,
            monitorName: "Billing API",
            isPrivate: false,
          }),
        ],
        policies: [{ id: PRIMARY, name: "Primary" }],
        policyIdsRunByRules: [PRIMARY],
      });
    };

    // The monitors the finding on Primary says it affects.
    function affected(findings: Array<SetupHealthFinding>): Array<string> {
      return findings
        .filter((finding: SetupHealthFinding): boolean => {
          return finding.check === SetupHealthCheck.PolicyHasNoEscalationRules;
        })
        .flatMap((finding: SetupHealthFinding): Array<string> => {
          return finding.related.map((record: SetupHealthRecord): string => {
            return record.id;
          });
        });
    }

    const notTheirs: (event: WhoIsToldEvent) => boolean = (
      event: WhoIsToldEvent,
    ): boolean => {
      return event.isPrivate === true;
    };

    test("each chain's breaks are the ones the reader's card says", () => {
      const all: SetupHealthFacts = project();
      const told: SetupHealthFacts = getSetupHealthFactsForReader(
        all,
        notTheirs,
      );

      all.chains.forEach((each: WhoIsToldResult, index: number) => {
        expect(told.chains[index]!.breaks).toEqual(
          redactWhoIsTold({
            result: each,
            readablePolicyIds: new Set<string>([PRIMARY]),
            readableRuleIds: new Set<string>(),
            readableOwnerRuleIds: new Set<string>(),
            readableStatusPageIds: new Set<string>(),
            canReadPrivateEvent: (): boolean => {
              return false;
            },
          }).breaks,
        );
      });

      expect(told.chains[0]!.breaks).toEqual([]);
      /*
       * The chains themselves are whole: what a private record's criteria
       * names is still run. The record is only marked hidden, so none of
       * its owners is listed for them (#9371).
       */
      const hidden: WhoIsToldEvent = told.chains[0]!.criteria[0]!.events[0]!;
      const whole: WhoIsToldEvent = all.chains[0]!.criteria[0]!.events[0]!;

      expect(hidden).toEqual({ ...whole, isHidden: true });
      expect(hidden.policies).toBe(whole.policies);
      expect(whole.isHidden).toBeUndefined();
    });

    test("a policy's break a public incident raises too affects that incident's monitor alone", () => {
      expect(
        affected(
          getSetupHealthFindings(
            getSetupHealthFactsForReader(project(), notTheirs),
          ),
        ),
      ).toEqual([BILLING]);
    });

    test("a break only the private incident raises is no finding of theirs", () => {
      const onlyCheckout: SetupHealthFacts = project();
      onlyCheckout.chains = [onlyCheckout.chains[0]!];

      expect(
        getSetupHealthFindings(
          getSetupHealthFactsForReader(onlyCheckout, notTheirs),
        ),
      ).toEqual([]);
      expect(affected(getSetupHealthFindings(onlyCheckout))).toEqual([
        CHECKOUT,
      ]);
    });

    test("who may read it is handed the same facts, and told it affects both", () => {
      const all: SetupHealthFacts = project();

      expect(
        getSetupHealthFactsForReader(all, (): boolean => {
          return false;
        }),
      ).toBe(all);
      expect(affected(getSetupHealthFindings(all))).toEqual([
        CHECKOUT,
        BILLING,
      ]);
      expect(hasSetupHealthPrivateEvent(all)).toBe(true);
      expect(
        hasSetupHealthPrivateEvent(facts({ chains: [all.chains[1]!] })),
      ).toBe(false);
    });
  });
});

describe("responders, from Readiness", () => {
  test.each([
    [
      SetupHealthResponderReason.NotAMember,
      "Ben Ito is no longer a member of this project, but an on-call policy still pages them.",
    ],
    [
      SetupHealthResponderReason.InvitationNotAccepted,
      "Ben Ito hasn't accepted the invitation to this project, so pages don't reach them.",
    ],
    [
      SetupHealthResponderReason.NoVerifiedMethod,
      "Ben Ito has no verified notification method, so pages don't reach them.",
    ],
    // Their methods are verified, and every channel of them is off (#18293).
    [
      SetupHealthResponderReason.ChannelsOff,
      "Ben Ito can be reached only by channels that are switched off, so pages don't reach them.",
    ],
    // Their methods are verified, and the last pages sent to them were not delivered (#12946).
    [
      SetupHealthResponderReason.PagesNotDelivered,
      "The last pages sent to Ben Ito were not delivered, so pages don't reach them.",
    ],
  ])(
    "somebody nothing reaches (%s), on any policy, can't be paged",
    (reason: SetupHealthResponderReason, sentence: string) => {
      const findings: Array<SetupHealthFinding> = getSetupHealthFindings(
        facts({
          responders: [
            {
              userId: BEN,
              name: "Ben Ito",
              isNotReachable: true,
              reason: reason,
            },
          ],
        }),
      );

      expect(findings).toHaveLength(1);
      expect(findings[0]).toMatchObject({
        check: SetupHealthCheck.ResponderCannotBePaged,
        reason: reason,
        record: { kind: SetupHealthRecordKind.User, id: BEN },
      });
      expect(findings[0]!.sentence).toBe(sentence);
    },
  );

  test("somebody who can be reached is no finding", () => {
    expect(
      getSetupHealthFindings(
        facts({
          responders: [
            {
              userId: BEN,
              name: "Ben Ito",
              isNotReachable: false,
              reason: SetupHealthResponderReason.NoVerifiedMethod,
            },
          ],
        }),
      ),
    ).toEqual([]);
  });

  test("found by Readiness and by a chain, a person is one finding with the worst reason and every policy", () => {
    const findings: Array<SetupHealthFinding> = getSetupHealthFindings(
      facts({
        chains: [
          chain({
            breaks: [
              brk({
                kind: WhoIsToldBreakKind.PersonUnreachable,
                policyId: PRIMARY,
                policyName: "Primary",
                userId: BEN,
                userName: "Ben Ito",
                problem: WhoIsToldPersonProblem.NoRuleNoFallback,
              }),
            ],
          }),
        ],
        responders: [
          {
            userId: BEN,
            name: "Ben Ito",
            isNotReachable: true,
            reason: SetupHealthResponderReason.InvitationNotAccepted,
          },
        ],
      }),
    );

    expect(findings).toHaveLength(1);
    expect(findings[0]!.reason).toBe(
      SetupHealthResponderReason.InvitationNotAccepted,
    );
    expect(findings[0]!.related).toEqual([
      {
        kind: SetupHealthRecordKind.OnCallDutyPolicy,
        id: PRIMARY,
        name: "Primary",
      },
    ]);
  });

  test("a person with no name is said as someone", () => {
    const findings: Array<SetupHealthFinding> = getSetupHealthFindings(
      facts({
        responders: [
          {
            userId: BEN,
            name: "",
            isNotReachable: true,
            reason: SetupHealthResponderReason.NoVerifiedMethod,
          },
        ],
      }),
    );

    expect(findings[0]!.sentence).toBe(
      "Someone has no verified notification method, so pages don't reach them.",
    );
  });

  /*
   * The project asks people on call for a phone method (#7449): Readiness
   * names who has none (isMissingPhoneMethod), and this lists them, worth
   * fixing - never a second calculation of what a phone method is.
   */
  test("somebody on a policy with no phone method, where the project asks for one, is worth fixing", () => {
    const findings: Array<SetupHealthFinding> = getSetupHealthFindings(
      facts({
        responders: [
          {
            userId: BEN,
            name: "Ben Ito",
            isNotReachable: false,
            reason: SetupHealthResponderReason.NoVerifiedMethod,
            isMissingPhoneMethod: true,
          },
        ],
      }),
    );

    expect(findings).toHaveLength(1);
    expect(findings[0]).toMatchObject({
      check: SetupHealthCheck.ResponderHasNoPhone,
      level: SetupHealthLevel.WorthFixing,
      record: { kind: SetupHealthRecordKind.User, id: BEN, name: "Ben Ito" },
      fix: SetupHealthFix.OnCallReadiness,
    });
    expect(findings[0]!.sentence).toBe(
      "Ben Ito is on call but has no verified phone method, which this project asks everyone on call to have.",
    );
  });

  test("somebody nothing reaches is one finding, the worse one, not a phone one too", () => {
    const findings: Array<SetupHealthFinding> = getSetupHealthFindings(
      facts({
        responders: [
          {
            userId: BEN,
            name: "Ben Ito",
            isNotReachable: true,
            reason: SetupHealthResponderReason.NoVerifiedMethod,
            isMissingPhoneMethod: true,
          },
        ],
      }),
    );

    expect(
      findings.map((finding: SetupHealthFinding): SetupHealthCheck => {
        return finding.check;
      }),
    ).toEqual([SetupHealthCheck.ResponderCannotBePaged]);
  });

  test("a project that does not ask, or somebody who has one, is no phone finding", () => {
    for (const isMissingPhoneMethod of [false, undefined]) {
      expect(
        getSetupHealthFindings(
          facts({
            responders: [
              {
                userId: BEN,
                name: "Ben Ito",
                isNotReachable: false,
                reason: SetupHealthResponderReason.NoVerifiedMethod,
                isMissingPhoneMethod: isMissingPhoneMethod,
              },
            ],
          }),
        ),
      ).toEqual([]);
    }
  });

  test("the phone finding is listed with who is paged, after who can't be", () => {
    expect(
      SETUP_HEALTH_CHECK_ORDER.indexOf(SetupHealthCheck.ResponderHasNoPhone),
    ).toBe(
      SETUP_HEALTH_CHECK_ORDER.indexOf(
        SetupHealthCheck.ResponderCannotBePaged,
      ) + 1,
    );
  });

  test("the reasons go worst first", () => {
    expect(SETUP_HEALTH_RESPONDER_REASON_ORDER[0]).toBe(
      SetupHealthResponderReason.NotAMember,
    );
    expect([...SETUP_HEALTH_RESPONDER_REASON_ORDER].sort()).toEqual(
      Object.values(SetupHealthResponderReason).sort(),
    );
  });
});

describe("the server", () => {
  test("a self-hosted server that can't send email: every project relies on it, monitors or not", () => {
    const findings: Array<SetupHealthFinding> = getSetupHealthFindings(
      facts({ serverCanSendEmail: false }),
    );

    expect(findings).toHaveLength(1);
    expect(findings[0]).toMatchObject({
      check: SetupHealthCheck.ServerCannotSend,
      subject: WhoIsToldServerChannel.Email,
      level: SetupHealthLevel.PagesWillNotArrive,
      fix: SetupHealthFix.ServerSettings,
    });
    expect(findings[0]!.sentence).toBe(
      "This server can't send email yet, so nobody is emailed.",
    );
  });

  test("a server that can send, or OneUptime Cloud, says nothing", () => {
    expect(getSetupHealthFindings(facts({ serverCanSendEmail: true }))).toEqual(
      [],
    );
    expect(getSetupHealthFindings(facts({ serverCanSendEmail: null }))).toEqual(
      [],
    );
  });

  test("the server's email found by a chain and by the server is one finding", () => {
    const findings: Array<SetupHealthFinding> = getSetupHealthFindings(
      facts({
        serverCanSendEmail: false,
        chains: [
          chain({
            breaks: [
              brk({
                kind: WhoIsToldBreakKind.ServerCannotSend,
                channel: WhoIsToldServerChannel.Email,
              }),
            ],
          }),
        ],
      }),
    );

    expect(findings).toHaveLength(1);
    expect(
      findings[0]!.related.map((item: { id: string }) => {
        return item.id;
      }),
    ).toEqual([CHECKOUT]);
  });
});

describe("on-call policies nothing runs", () => {
  test("a policy no rule and no monitor runs pages nobody: worth fixing, fixed by an on-call rule", () => {
    const findings: Array<SetupHealthFinding> = getSetupHealthFindings(
      facts({ policies: [{ id: PRIMARY, name: "Primary" }] }),
    );

    expect(findings).toHaveLength(1);
    expect(findings[0]).toMatchObject({
      check: SetupHealthCheck.PolicyNotRun,
      level: SetupHealthLevel.WorthFixing,
      record: { kind: SetupHealthRecordKind.OnCallDutyPolicy, id: PRIMARY },
      fix: SetupHealthFix.IncidentOnCallRules,
    });
    expect(findings[0]!.sentence).toBe(
      "On-call policy Primary pages nobody: no on-call rule and no monitor runs it.",
    );
  });

  test("a policy an enabled rule runs is run", () => {
    expect(
      getSetupHealthFindings(
        facts({
          policies: [{ id: PRIMARY, name: "Primary" }],
          policyIdsRunByRules: [PRIMARY],
        }),
      ),
    ).toEqual([]);
  });

  test("a policy a monitor's criteria names is run", () => {
    expect(
      only(
        getSetupHealthFindings(
          facts({
            policies: [{ id: PRIMARY, name: "Primary" }],
            chains: [
              chain({
                criteria: [
                  criteriaPaging({
                    policyId: PRIMARY,
                    isNamedByCriteria: true,
                  }),
                ],
              }),
            ],
          }),
        ),
        SetupHealthCheck.PolicyNotRun,
      ),
    ).toEqual([]);
  });

  test("a policy a monitor reaches only through a rule is not named by it", () => {
    expect(
      only(
        getSetupHealthFindings(
          facts({
            policies: [{ id: PRIMARY, name: "Primary" }],
            chains: [
              chain({
                criteria: [
                  criteriaPaging({
                    policyId: PRIMARY,
                    isNamedByCriteria: false,
                  }),
                ],
              }),
            ],
          }),
        ),
        SetupHealthCheck.PolicyNotRun,
      ),
    ).toHaveLength(1);
  });
});

describe("on-call schedules", () => {
  test.each([
    [
      SetupHealthScheduleReason.NoRotations,
      null,
      "On-call schedule Primary rota has no rotations, so nobody is ever on call in it.",
    ],
    [
      SetupHealthScheduleReason.NobodyInRotations,
      null,
      "Nobody is in the rotations of on-call schedule Primary rota, so nobody is ever on call in it.",
    ],
    [
      SetupHealthScheduleReason.NobodyNow,
      null,
      "Nobody is on call in on-call schedule Primary rota right now.",
    ],
    [
      SetupHealthScheduleReason.GapAhead,
      "2026-11-14T03:00:00.000Z",
      "Nobody will be on call in on-call schedule Primary rota from 2026-11-14 03:00 UTC.",
    ],
  ])(
    "a schedule a policy pages with %s is worth fixing, on the schedule",
    (
      reason: SetupHealthScheduleReason,
      gapStartsAt: string | null,
      sentence: string,
    ) => {
      const findings: Array<SetupHealthFinding> = getSetupHealthFindings(
        facts({
          schedules: [
            {
              id: SCHEDULE,
              name: "Primary rota",
              reason: reason,
              gapStartsAt: gapStartsAt,
            },
          ],
        }),
      );

      expect(findings).toHaveLength(1);
      expect(findings[0]).toMatchObject({
        check: SetupHealthCheck.ScheduleHasNobodyOnCall,
        level: SetupHealthLevel.WorthFixing,
        reason: reason,
        fix: SetupHealthFix.OnCallSchedule,
        fixRecordId: SCHEDULE,
      });
      expect(findings[0]!.sentence).toBe(sentence);
      expect(findings[0]!.startsAt).toBe(gapStartsAt || undefined);
    },
  );

  test("a schedule with somebody always on call is no finding", () => {
    expect(
      getSetupHealthFindings(
        facts({
          schedules: [
            { id: SCHEDULE, name: "Primary", reason: null, gapStartsAt: null },
          ],
        }),
      ),
    ).toEqual([]);
  });

  test("a gap ahead with no start is not said", () => {
    expect(
      getSetupHealthFindings(
        facts({
          schedules: [
            {
              id: SCHEDULE,
              name: "Primary",
              reason: SetupHealthScheduleReason.GapAhead,
              gapStartsAt: null,
            },
          ],
        }),
      ),
    ).toEqual([]);
  });
});

describe("the balance on OneUptime Cloud", () => {
  const paging: WhoIsToldResult = chain({
    criteria: [
      criteriaPaging({
        policyId: PRIMARY,
        personChannels: [OnCallPageChannel.SMS],
      }),
    ],
  });

  test("pages by SMS, a low balance and auto-recharge off: worth fixing, with the balance", () => {
    const findings: Array<SetupHealthFinding> = only(
      getSetupHealthFindings(
        facts({
          chains: [paging],
          channels: channels(),
          balance: {
            balanceInUSDCents: 420,
            isAutoRechargeOn: false,
            lowBalanceInUSDCents: 1000,
          },
        }),
      ),
      SetupHealthCheck.LowBalance,
    );

    expect(findings).toHaveLength(1);
    expect(findings[0]).toMatchObject({
      level: SetupHealthLevel.WorthFixing,
      fix: SetupHealthFix.ProjectBilling,
      balanceInUSDCents: 420,
    });
    expect(findings[0]!.sentence).toBe(
      "This project's balance for SMS and calls is low ($4.20) and auto-recharge is off, so they stop when it runs out.",
    );
  });

  test.each([
    ["auto-recharge on", 420, true],
    ["an empty balance, the chain's to say", 0, false],
    ["a balance at the threshold", 1000, false],
  ])(
    "%s is no low balance",
    (_label: string, cents: number, isAutoRechargeOn: boolean) => {
      expect(
        only(
          getSetupHealthFindings(
            facts({
              chains: [paging],
              channels: channels(),
              balance: {
                balanceInUSDCents: cents,
                isAutoRechargeOn: isAutoRechargeOn,
                lowBalanceInUSDCents: 1000,
              },
            }),
          ),
          SetupHealthCheck.LowBalance,
        ),
      ).toEqual([]);
    },
  );

  test("no balance read (self-hosted) is no finding", () => {
    expect(
      only(
        getSetupHealthFindings(facts({ chains: [paging], balance: null })),
        SetupHealthCheck.LowBalance,
      ),
    ).toEqual([]);
  });

  test("what is paid from the balance: SMS and calls not sent through the project's Twilio, WhatsApp, Telegram", () => {
    const pagingBy: (channel: OnCallPageChannel) => WhoIsToldResult = (
      channel: OnCallPageChannel,
    ): WhoIsToldResult => {
      return chain({
        criteria: [
          criteriaPaging({ policyId: PRIMARY, personChannels: [channel] }),
        ],
      });
    };

    expect(
      usesPaidMessages(
        facts({
          chains: [pagingBy(OnCallPageChannel.SMS)],
          channels: channels(),
        }),
      ),
    ).toBe(true);
    expect(
      usesPaidMessages(
        facts({
          chains: [pagingBy(OnCallPageChannel.SMS)],
          channels: channels({ hasOwnTwilioForSms: true }),
        }),
      ),
    ).toBe(false);
    expect(
      usesPaidMessages(
        facts({
          chains: [pagingBy(OnCallPageChannel.Call)],
          channels: channels({ hasOwnTwilioForCalls: true }),
        }),
      ),
    ).toBe(false);
    expect(
      usesPaidMessages(
        facts({
          chains: [pagingBy(OnCallPageChannel.WhatsApp)],
          channels: channels(),
        }),
      ),
    ).toBe(true);
    expect(
      usesPaidMessages(
        facts({
          chains: [pagingBy(OnCallPageChannel.Telegram)],
          channels: channels(),
        }),
      ),
    ).toBe(true);
    expect(
      usesPaidMessages(
        facts({
          chains: [pagingBy(OnCallPageChannel.Email)],
          channels: channels(),
        }),
      ),
    ).toBe(false);
  });

  test("a page that goes out only through the episode a grouping rule opens is paid from the balance too (#12124)", () => {
    // The incident pages nobody itself: its episode pages Ana, by SMS.
    const item: WhoIsToldCriteria = criteriaPaging({
      policyId: PRIMARY,
      personChannels: [OnCallPageChannel.SMS],
    });
    const event: WhoIsToldEvent = item.events[0]!;

    event.groupingRule = {
      id: "68120000-1111-4000-8000-0000000000b8",
      name: "Checkout outages",
      kind: OnCallTestPageRecordKind.Incident,
      episodePolicies: [],
      episode: { rules: [], policies: event.policies },
    };
    event.policies = [];

    const paging: SetupHealthFacts = facts({
      chains: [chain({ criteria: [item] })],
      channels: channels(),
      balance: {
        balanceInUSDCents: 420,
        isAutoRechargeOn: false,
        lowBalanceInUSDCents: 1000,
      },
    });

    expect(usesPaidMessages(paging)).toBe(true);
    expect(
      only(getSetupHealthFindings(paging), SetupHealthCheck.LowBalance),
    ).toHaveLength(1);
  });

  test("a low balance nothing pays from is no finding", () => {
    expect(
      only(
        getSetupHealthFindings(
          facts({
            chains: [
              chain({
                criteria: [
                  criteriaPaging({
                    policyId: PRIMARY,
                    personChannels: [OnCallPageChannel.Email],
                  }),
                ],
              }),
            ],
            channels: channels(),
            balance: {
              balanceInUSDCents: 420,
              isAutoRechargeOn: false,
              lowBalanceInUSDCents: 1000,
            },
          }),
        ),
        SetupHealthCheck.LowBalance,
      ),
    ).toEqual([]);
  });
});

describe("monitors that are not checked, or off for long", () => {
  test("a monitor checked by probes with no probe on is never checked: worth fixing, on its Probes", () => {
    const findings: Array<SetupHealthFinding> = getSetupHealthFindings(
      facts({ monitors: [monitorFact({ hasNoProbeOn: true })] }),
    );

    expect(findings).toHaveLength(1);
    expect(findings[0]).toMatchObject({
      check: SetupHealthCheck.MonitorNotChecked,
      level: SetupHealthLevel.WorthFixing,
      reason: SetupHealthMonitorReason.NoProbe,
      fix: SetupHealthFix.MonitorProbes,
      fixRecordId: CHECKOUT,
    });
    expect(findings[0]!.sentence).toBe(
      "Checkout API is never checked: no probe is turned on for it.",
    );
  });

  test("every probe disconnected: not checked right now", () => {
    const findings: Array<SetupHealthFinding> = getSetupHealthFindings(
      facts({ monitors: [monitorFact({ areAllProbesDisconnected: true })] }),
    );

    expect(findings[0]!.reason).toBe(
      SetupHealthMonitorReason.ProbesDisconnected,
    );
    expect(findings[0]!.sentence).toBe(
      "Checkout API is not checked right now: every probe it uses is disconnected.",
    );
  });

  test("no probe on is said before disconnected ones", () => {
    const findings: Array<SetupHealthFinding> = getSetupHealthFindings(
      facts({
        monitors: [
          monitorFact({ hasNoProbeOn: true, areAllProbesDisconnected: true }),
        ],
      }),
    );

    expect(findings[0]!.reason).toBe(SetupHealthMonitorReason.NoProbe);
  });

  test("a monitor turned off, or one no probe checks, is not said to be unchecked", () => {
    expect(
      only(
        getSetupHealthFindings(
          facts({
            monitors: [
              monitorFact({ hasNoProbeOn: true, isTurnedOff: true }),
              monitorFact({
                id: BILLING,
                hasNoProbeOn: true,
                isCheckedByProbes: false,
              }),
            ],
          }),
        ),
        SetupHealthCheck.MonitorNotChecked,
      ),
    ).toEqual([]);
  });

  test("a condition whose query is gone is worth fixing, on the monitor's Criteria", () => {
    const conditionWithoutQuery: SetupHealthConditionWithoutQuery = {
      criteria: "High error rate",
      name: "b",
      judgedBy: "a",
    };
    const findings: Array<SetupHealthFinding> = getSetupHealthFindings(
      facts({
        monitors: [
          monitorFact({ conditionWithoutQuery }),
          monitorFact({
            id: BILLING,
            conditionWithoutQuery,
            isTurnedOff: true,
          }),
        ],
      }),
    );

    expect(findings).toHaveLength(1);
    expect(findings[0]).toMatchObject({
      check: SetupHealthCheck.MonitorConditionWithoutQuery,
      level: SetupHealthLevel.WorthFixing,
      fix: SetupHealthFix.MonitorCriteria,
      fixRecordId: CHECKOUT,
    });
    expect(findings[0]!.sentence).toBe(
      'Checkout API has no query or formula "b", which its criteria "High error rate" compares. It is judged by "a" instead.',
    );
  });

  test("a monitor off and unchanged for more than 30 days is a suggestion, on its overview", () => {
    const findings: Array<SetupHealthFinding> = getSetupHealthFindings(
      facts({
        monitors: [
          monitorFact({
            isTurnedOff: true,
            updatedAt: daysAgo(MONITOR_OFF_FOR_LONG_IN_DAYS + 1),
          }),
        ],
      }),
    );

    expect(findings).toHaveLength(1);
    expect(findings[0]).toMatchObject({
      check: SetupHealthCheck.MonitorOffForLong,
      level: SetupHealthLevel.Suggestion,
      fix: SetupHealthFix.MonitorOverview,
      fixRecordId: CHECKOUT,
    });
    expect(findings[0]!.sentence).toBe(
      "Checkout API has been turned off for more than 30 days.",
    );
  });

  test.each([
    ["off for 29 days", true, daysAgo(MONITOR_OFF_FOR_LONG_IN_DAYS - 1)],
    ["on, unchanged for a year", false, daysAgo(365)],
    ["off, with no date", true, null],
  ])(
    "a monitor %s is not off for long",
    (_label: string, isTurnedOff: boolean, updatedAt: string | null) => {
      expect(
        only(
          getSetupHealthFindings(
            facts({
              monitors: [
                monitorFact({ isTurnedOff: isTurnedOff, updatedAt: updatedAt }),
              ],
            }),
          ),
          SetupHealthCheck.MonitorOffForLong,
        ),
      ).toEqual([]);
    },
  );
});

describe("status pages", () => {
  test("a status page that shows nothing is worth fixing, where monitors are added", () => {
    const findings: Array<SetupHealthFinding> = getSetupHealthFindings(
      facts({
        statusPages: [
          { id: STATUS_PAGE, name: "Acme Status", resourceCount: 0 },
        ],
      }),
    );

    expect(findings).toHaveLength(1);
    expect(findings[0]).toMatchObject({
      check: SetupHealthCheck.StatusPageShowsNoMonitor,
      level: SetupHealthLevel.WorthFixing,
      record: { kind: SetupHealthRecordKind.StatusPage, id: STATUS_PAGE },
      fix: SetupHealthFix.StatusPageResources,
      fixRecordId: STATUS_PAGE,
    });
    expect(findings[0]!.sentence).toBe(
      "Status page Acme Status shows no monitors yet.",
    );
  });

  test("a status page that shows something is no finding, from one monitor or group up", () => {
    for (const resourceCount of [1, 2, 40]) {
      expect(
        getSetupHealthFindings(
          facts({
            statusPages: [
              {
                id: STATUS_PAGE,
                name: "Acme Status",
                resourceCount: resourceCount,
              },
            ],
          }),
        ),
      ).toEqual([]);
    }
  });

  const domain: (
    overrides: Partial<SetupHealthFacts["statusPageDomains"][number]>,
  ) => SetupHealthFacts["statusPageDomains"][number] = (
    overrides: Partial<SetupHealthFacts["statusPageDomains"][number]>,
  ): SetupHealthFacts["statusPageDomains"][number] => {
    return {
      id: DOMAIN,
      fullDomain: "status.acme.com",
      statusPageId: STATUS_PAGE,
      statusPageName: "Acme Status",
      isCnameVerified: false,
      createdAt: daysAgo(1),
      ...overrides,
    };
  };

  test("a custom domain whose CNAME isn't verified an hour on is worth fixing, on the status page's domains", () => {
    const findings: Array<SetupHealthFinding> = getSetupHealthFindings(
      facts({ statusPageDomains: [domain({})] }),
    );

    expect(findings).toHaveLength(1);
    expect(findings[0]).toMatchObject({
      check: SetupHealthCheck.StatusPageDomainNotVerified,
      level: SetupHealthLevel.WorthFixing,
      record: {
        kind: SetupHealthRecordKind.StatusPageDomain,
        id: DOMAIN,
        name: "status.acme.com",
      },
      related: [
        {
          kind: SetupHealthRecordKind.StatusPage,
          id: STATUS_PAGE,
          name: "Acme Status",
        },
      ],
      fix: SetupHealthFix.StatusPageDomains,
      fixRecordId: STATUS_PAGE,
    });
    expect(findings[0]!.sentence).toBe(
      "status.acme.com doesn't open status page Acme Status yet: its CNAME record isn't verified.",
    );
  });

  test("a domain added within the hour, or verified, is no finding; one with no date is", () => {
    const tenMinutesAgo: string = new Date(
      new Date(NOW).getTime() - DOMAIN_VERIFICATION_GRACE_IN_MS / 6,
    ).toISOString();

    expect(
      getSetupHealthFindings(
        facts({ statusPageDomains: [domain({ createdAt: tenMinutesAgo })] }),
      ),
    ).toEqual([]);
    expect(
      getSetupHealthFindings(
        facts({ statusPageDomains: [domain({ isCnameVerified: true })] }),
      ),
    ).toEqual([]);
    expect(
      getSetupHealthFindings(
        facts({ statusPageDomains: [domain({ createdAt: null })] }),
      ),
    ).toHaveLength(1);
  });
});

/*
 * #7294: a verified custom domain whose free certificate does not serve it,
 * by the states the Custom Domains page's Status column says it in.
 */
describe("a custom domain's certificate", () => {
  const minutesAgo: (minutes: number) => string = (minutes: number): string => {
    return new Date(
      new Date(NOW).getTime() - minutes * 60 * 1000,
    ).toISOString();
  };

  const verified: (
    overrides: Partial<SetupHealthDomainFact>,
  ) => SetupHealthDomainFact = (
    overrides: Partial<SetupHealthDomainFact>,
  ): SetupHealthDomainFact => {
    return {
      id: DOMAIN,
      fullDomain: "status.acme.com",
      statusPageId: STATUS_PAGE,
      statusPageName: "Acme Status",
      isCnameVerified: true,
      createdAt: daysAgo(1),
      isCustomCertificate: false,
      certificate: { expiresAt: null, hasOrderFailed: true },
      ...overrides,
    };
  };

  function findingsFor(
    domain: SetupHealthDomainFact,
  ): Array<SetupHealthFinding> {
    return getSetupHealthFindings(facts({ statusPageDomains: [domain] }));
  }

  test("a certificate whose order keeps failing a day on is worth fixing, on the status page's domains", () => {
    const findings: Array<SetupHealthFinding> = findingsFor(verified({}));

    expect(findings).toHaveLength(1);
    expect(findings[0]).toMatchObject({
      check: SetupHealthCheck.StatusPageDomainCertificateFailed,
      level: SetupHealthLevel.WorthFixing,
      reason: SetupHealthCertificateReason.NotIssued,
      record: {
        kind: SetupHealthRecordKind.StatusPageDomain,
        id: DOMAIN,
        name: "status.acme.com",
      },
      related: [
        {
          kind: SetupHealthRecordKind.StatusPage,
          id: STATUS_PAGE,
          name: "Acme Status",
        },
      ],
      fix: SetupHealthFix.StatusPageDomains,
      fixRecordId: STATUS_PAGE,
    });
    expect(findings[0]!.sentence).toBe(
      "status.acme.com doesn't open status page Acme Status over HTTPS yet: its free SSL certificate couldn't be issued.",
    );
  });

  test("an expired certificate is worth fixing, however new the domain", () => {
    const findings: Array<SetupHealthFinding> = findingsFor(
      verified({
        createdAt: minutesAgo(1),
        certificate: { expiresAt: daysAgo(2), hasOrderFailed: true },
      }),
    );

    expect(findings).toHaveLength(1);
    expect(findings[0]).toMatchObject({
      check: SetupHealthCheck.StatusPageDomainCertificateFailed,
      reason: SetupHealthCertificateReason.Expired,
    });
    expect(findings[0]!.sentence).toBe(
      "status.acme.com doesn't open status page Acme Status over HTTPS: its SSL certificate expired and couldn't be renewed.",
    );
  });

  test.each([
    [
      "a certificate in place",
      { certificate: { expiresAt: daysAgo(-60), hasOrderFailed: false } },
    ],
    [
      "a certificate in place whose last renewal failed: it still serves",
      { certificate: { expiresAt: daysAgo(-10), hasOrderFailed: true } },
    ],
    [
      "a certificate still being issued, with no failed order",
      { certificate: { expiresAt: null, hasOrderFailed: false } },
    ],
    ["a certificate its owner uploaded", { isCustomCertificate: true }],
    [
      "a domain added a few minutes ago whose first order failed",
      { createdAt: minutesAgo(10) },
    ],
    ["a certificate that could not be read", { certificate: null }],
    ["a certificate that was not read", { certificate: undefined }],
  ])(
    "%s is no finding",
    (_name: string, overrides: Partial<SetupHealthDomainFact>) => {
      expect(findingsFor(verified(overrides))).toEqual([]);
    },
  );

  /*
   * #12972: a certificate its owner uploaded, by when it expires - worth
   * fixing from 30 days before, with the day it does, in the reader's way.
   */
  test("an uploaded certificate that expires in 20 days is worth fixing, with the day it does", () => {
    const expiresAt: string = daysAgo(-20);
    const findings: Array<SetupHealthFinding> = findingsFor(
      verified({
        isCustomCertificate: true,
        uploadedCertificateExpiresAt: expiresAt,
        certificate: null,
      }),
    );

    expect(findings).toHaveLength(1);
    expect(findings[0]).toMatchObject({
      check: SetupHealthCheck.StatusPageDomainCertificateFailed,
      level: SetupHealthLevel.WorthFixing,
      reason: SetupHealthCertificateReason.UploadedExpiring,
      fix: SetupHealthFix.StatusPageDomains,
      fixRecordId: STATUS_PAGE,
      startsAt: expiresAt,
    });
    expect(findings[0]!.sentence).toBe(
      `The SSL certificate uploaded for status.acme.com expires on ${formatEnglishTime(expiresAt)}. Upload a renewed certificate before then, or status page Acme Status stops opening over HTTPS on it.`,
    );
  });

  test("an uploaded certificate that has expired says so, and to upload a renewed one", () => {
    const expiresAt: string = daysAgo(1);
    const findings: Array<SetupHealthFinding> = findingsFor(
      verified({
        isCustomCertificate: true,
        uploadedCertificateExpiresAt: expiresAt,
      }),
    );

    expect(findings).toHaveLength(1);
    expect(findings[0]!.reason).toBe(
      SetupHealthCertificateReason.UploadedExpired,
    );
    expect(findings[0]!.sentence).toBe(
      `status.acme.com doesn't open status page Acme Status over HTTPS: the SSL certificate uploaded for it expired on ${formatEnglishTime(expiresAt)}. Upload a renewed certificate.`,
    );
  });

  test.each([
    ["with 40 days left", daysAgo(-40)],
    ["whose expiry could not be read", null],
    ["from before its expiry was kept", undefined],
  ])(
    "an uploaded certificate %s is no finding",
    (_name: string, expiresAt: string | null | undefined) => {
      expect(
        findingsFor(
          verified({
            isCustomCertificate: true,
            uploadedCertificateExpiresAt: expiresAt,
          }),
        ),
      ).toEqual([]);
    },
  );

  test("an unverified domain's uploaded certificate is no finding: the CNAME record comes first", () => {
    expect(
      findingsFor(
        verified({
          isCnameVerified: false,
          isCustomCertificate: true,
          uploadedCertificateExpiresAt: daysAgo(-3),
        }),
      ).map((finding: SetupHealthFinding): SetupHealthCheck => {
        return finding.check;
      }),
    ).toEqual([SetupHealthCheck.StatusPageDomainNotVerified]);
  });

  /*
   * #12983: what the daily run found about to stop a free certificate
   * working, and emailed the project's owners of - at the top of the page,
   * with the day it stops working, in the reader's way.
   */
  test("a domain whose CNAME record was removed, 20 days before its certificate expires, is at the top, with the day", () => {
    const stopsWorkingAt: string = daysAgo(-20);
    const findings: Array<SetupHealthFinding> = findingsFor(
      verified({
        certificate: { expiresAt: stopsWorkingAt, hasOrderFailed: true },
        certificateNotice: {
          reason: SetupHealthCertificateEndingReason.CnameRemoved,
          why: "We could not renew the certificate of status.acme.com because its CNAME record could not be verified.",
          stopsWorkingAt: stopsWorkingAt,
        },
      }),
    );

    expect(findings).toHaveLength(1);
    expect(findings[0]).toMatchObject({
      check: SetupHealthCheck.StatusPageDomainCertificateEnding,
      level: SetupHealthLevel.WorthFixing,
      reason: SetupHealthCertificateEndingReason.CnameRemoved,
      fix: SetupHealthFix.StatusPageDomains,
      fixRecordId: STATUS_PAGE,
      startsAt: stopsWorkingAt,
    });
    expect(findings[0]!.sentence).toBe(
      `status.acme.com no longer points to OneUptime, so its SSL certificate can't be renewed. Point its CNAME record back to OneUptime before ${formatEnglishTime(stopsWorkingAt)}, when status page Acme Status stops opening over HTTPS on it.`,
    );
    expect(SETUP_HEALTH_CHECK_ORDER[0]).toBe(
      SetupHealthCheck.StatusPageDomainCertificateEnding,
    );
  });

  test("a renewal failing for a day says Let's Encrypt's reason", () => {
    const stopsWorkingAt: string = daysAgo(-10);
    const why: string =
      "Let's Encrypt refused the certificate for status.acme.com: CAA record for acme.com prevents issuance.";

    const findings: Array<SetupHealthFinding> = findingsFor(
      verified({
        certificate: { expiresAt: stopsWorkingAt, hasOrderFailed: true },
        certificateNotice: {
          reason: SetupHealthCertificateEndingReason.RenewalFailing,
          why: why,
          stopsWorkingAt: stopsWorkingAt,
        },
      }),
    );

    expect(findings).toHaveLength(1);
    expect(findings[0]!.sentence).toBe(
      `The SSL certificate of status.acme.com has failed to renew for more than a day: ${why} Status page Acme Status stops opening over HTTPS on it on ${formatEnglishTime(stopsWorkingAt)}.`,
    );
  });

  test("a certificate renewed since, one past its date, or an uploaded one is no such finding", () => {
    const stopsWorkingAt: string = daysAgo(-10);
    const notice: SetupHealthDomainFact["certificateNotice"] = {
      reason: SetupHealthCertificateEndingReason.CnameRemoved,
      why: "We could not renew the certificate of status.acme.com.",
      stopsWorkingAt: stopsWorkingAt,
    };

    for (const domain of [
      verified({
        certificate: { expiresAt: daysAgo(-89), hasOrderFailed: false },
        certificateNotice: notice,
      }),
      verified({
        certificate: { expiresAt: daysAgo(1), hasOrderFailed: true },
        certificateNotice: { ...notice, stopsWorkingAt: daysAgo(1) },
      }),
      verified({
        isCustomCertificate: true,
        uploadedCertificateExpiresAt: daysAgo(-90),
        certificate: null,
        certificateNotice: notice,
      }),
    ]) {
      expect(
        findingsFor(domain).filter((finding: SetupHealthFinding): boolean => {
          return (
            finding.check === SetupHealthCheck.StatusPageDomainCertificateEnding
          );
        }),
      ).toEqual([]);
    }
  });

  test("a domain an hour and more after it was added, or with no date, is past the grace", () => {
    expect(
      getDomainCertificateReason(
        verified({ createdAt: minutesAgo(61) }),
        new Date(NOW).getTime(),
      ),
    ).toBe(SetupHealthCertificateReason.NotIssued);
    expect(
      getDomainCertificateReason(
        verified({ createdAt: null }),
        new Date(NOW).getTime(),
      ),
    ).toBe(SetupHealthCertificateReason.NotIssued);
    expect(
      getDomainCertificateReason(
        verified({ createdAt: minutesAgo(59) }),
        new Date(NOW).getTime(),
      ),
    ).toBeNull();
  });

  test("a domain waiting for its CNAME record says that, never that its certificate failed", () => {
    const findings: Array<SetupHealthFinding> = findingsFor(
      verified({ isCnameVerified: false }),
    );

    expect(
      findings.map((finding: SetupHealthFinding): SetupHealthCheck => {
        return finding.check;
      }),
    ).toEqual([SetupHealthCheck.StatusPageDomainNotVerified]);
  });

  test("it is read through the domain's status page, as the CNAME finding is", () => {
    const finding: SetupHealthFinding = findingsFor(verified({}))[0]!;

    expect(
      isSetupHealthFindingReadable(finding, {
        monitorIds: new Set<string>(),
        policyIds: new Set<string>(),
        scheduleIds: new Set<string>(),
        statusPageIds: new Set<string>(),
        ingestionKeyIds: new Set<string>(),
        canReadResponders: true,
      }),
    ).toBe(false);
    expect(
      isSetupHealthFindingReadable(finding, {
        monitorIds: new Set<string>(),
        policyIds: new Set<string>(),
        scheduleIds: new Set<string>(),
        statusPageIds: new Set<string>([STATUS_PAGE]),
        ingestionKeyIds: new Set<string>(),
        canReadResponders: false,
      }),
    ).toBe(true);
  });

  test("two domains of one page are two findings, in name order", () => {
    const findings: Array<SetupHealthFinding> = getSetupHealthFindings(
      facts({
        statusPageDomains: [
          verified({ id: "b", fullDomain: "status.zeta.com" }),
          verified({
            id: "a",
            fullDomain: "status.alpha.com",
            certificate: { expiresAt: daysAgo(1), hasOrderFailed: false },
          }),
        ],
      }),
    );

    expect(
      findings.map((finding: SetupHealthFinding): string => {
        return `${finding.record.name}:${finding.reason}`;
      }),
    ).toEqual([
      `status.alpha.com:${SetupHealthCertificateReason.Expired}`,
      `status.zeta.com:${SetupHealthCertificateReason.NotIssued}`,
    ]);
  });
});

describe("the project", () => {
  test("one owner of a project of several people is a suggestion", () => {
    const findings: Array<SetupHealthFinding> = getSetupHealthFindings(
      facts({ owners: { ownerCount: 1, memberCount: 3 } }),
    );

    expect(findings).toHaveLength(1);
    expect(findings[0]).toMatchObject({
      check: SetupHealthCheck.OneOwner,
      level: SetupHealthLevel.Suggestion,
      fix: SetupHealthFix.ProjectOwners,
    });
  });

  test.each([
    ["two owners", { ownerCount: 2, memberCount: 3 }],
    ["one person on their own", { ownerCount: 1, memberCount: 1 }],
  ])(
    "%s is no finding",
    (_label: string, owners: SetupHealthFacts["owners"]) => {
      expect(getSetupHealthFindings(facts({ owners: owners }))).toEqual([]);
    },
  );

  test("a chat workspace with no notification rule is a suggestion, by its name", () => {
    const findings: Array<SetupHealthFinding> = getSetupHealthFindings(
      facts({
        workspaces: [
          {
            workspaceType: "Slack",
            workspaceName: "Slack",
            ruleCount: 0,
          },
          {
            workspaceType: "MicrosoftTeams",
            workspaceName: "Microsoft Teams",
            ruleCount: 2,
          },
        ],
      }),
    );

    expect(findings).toHaveLength(1);
    expect(findings[0]).toMatchObject({
      check: SetupHealthCheck.WorkspaceNotUsed,
      level: SetupHealthLevel.Suggestion,
      subject: "Slack",
      fix: SetupHealthFix.WorkspaceNotificationRules,
    });
    expect(findings[0]!.sentence).toBe(
      "Slack is connected, but no notification rule posts to it.",
    );
  });

  test("telemetry no monitor watches is a suggestion; a telemetry monitor watches it", () => {
    expect(
      getSetupHealthFindings(
        facts({ telemetry: { receivesTelemetry: true } }),
      ).map((finding: SetupHealthFinding) => {
        return finding.check;
      }),
    ).toEqual([SetupHealthCheck.TelemetryNotWatched]);

    expect(
      getSetupHealthFindings(
        facts({
          telemetry: { receivesTelemetry: true },
          monitors: [
            monitorFact({ isTelemetryMonitor: true, isCheckedByProbes: false }),
          ],
        }),
      ),
    ).toEqual([]);

    expect(
      getSetupHealthFindings(
        facts({ telemetry: { receivesTelemetry: false } }),
      ),
    ).toEqual([]);
  });

  test("a new project with nothing in it has nothing to fix", () => {
    expect(getSetupHealthFindings(facts())).toEqual([]);
  });
});

/*
 * #7295: an ingestion key no data has arrived with, where its recorded use
 * can say so (INGESTION_KEY_USE_RECORDED_SINCE).
 */
describe("ingestion keys", () => {
  const KEY: string = "68120000-0000-4000-8000-0000000000f1";
  // A day by which keys made after every ingest path stamped are a week old.
  const LATER: string = "2026-12-10T12:00:00.000Z";

  const daysBefore: (at: string, days: number) => string = (
    at: string,
    days: number,
  ): string => {
    return new Date(
      new Date(at).getTime() - days * 24 * 60 * 60 * 1000,
    ).toISOString();
  };

  const key: (
    overrides: Partial<SetupHealthIngestionKeyFact>,
  ) => SetupHealthIngestionKeyFact = (
    overrides: Partial<SetupHealthIngestionKeyFact>,
  ): SetupHealthIngestionKeyFact => {
    return {
      id: KEY,
      name: "Production collector",
      createdAt: daysBefore(LATER, 20),
      lastUsedAt: null,
      isDisabled: false,
      expiresAt: null,
      ...overrides,
    };
  };

  function findingsFor(data: {
    keys: Array<SetupHealthIngestionKeyFact>;
    now?: string;
    telemetry?: SetupHealthFacts["telemetry"];
  }): Array<SetupHealthFinding> {
    return getSetupHealthFindings(
      facts({
        now: data.now || LATER,
        ingestionKeys: data.keys,
        telemetry:
          data.telemetry === undefined
            ? { receivesTelemetry: true }
            : data.telemetry,
        // Watched: the telemetry finding is not what these tests are about.
        monitors: [
          monitorFact({ isTelemetryMonitor: true, isCheckedByProbes: false }),
        ],
      }),
    );
  }

  test("a key made weeks ago that no data has arrived with is a suggestion, on its own page", () => {
    const findings: Array<SetupHealthFinding> = findingsFor({
      keys: [key({})],
    });

    expect(findings).toHaveLength(1);
    expect(findings[0]).toMatchObject({
      check: SetupHealthCheck.IngestionKeyNeverUsed,
      level: SetupHealthLevel.Suggestion,
      record: {
        kind: SetupHealthRecordKind.TelemetryIngestionKey,
        id: KEY,
        name: "Production collector",
      },
      fix: SetupHealthFix.TelemetryIngestionKey,
      fixRecordId: KEY,
      related: [],
    });
    expect(findings[0]!.sentence).toBe(
      "No data has arrived with ingestion key Production collector since it was created.",
    );
  });

  test.each([
    ["used yesterday", { lastUsedAt: daysBefore(LATER, 1) }],
    ["made yesterday", { createdAt: daysBefore(LATER, 1) }],
    ["made exactly a week ago", { createdAt: daysBefore(LATER, 7) }],
    ["switched off", { isDisabled: true }],
    ["expired", { expiresAt: daysBefore(LATER, 2) }],
    ["with no date", { createdAt: null }],
  ])(
    "a key %s is no finding",
    (_name: string, overrides: Partial<SetupHealthIngestionKeyFact>) => {
      expect(findingsFor({ keys: [key(overrides)] })).toEqual([]);
    },
  );

  test("a key that expires later is still said to be unused", () => {
    expect(
      findingsFor({ keys: [key({ expiresAt: daysBefore(LATER, -30) })] }),
    ).toHaveLength(1);
  });

  test("a key made before its use was recorded on every path is said to be unused only where no telemetry has ever arrived", () => {
    // Made in October: gRPC and MQTT did not stamp yet.
    const october: SetupHealthIngestionKeyFact = key({
      createdAt: "2026-10-01T09:00:00.000Z",
    });

    expect(findingsFor({ keys: [october] })).toEqual([]);
    expect(
      findingsFor({ keys: [october], telemetry: { receivesTelemetry: false } }),
    ).toHaveLength(1);
    // The milestones could not be read: the stamp alone cannot say.
    expect(findingsFor({ keys: [october], telemetry: null })).toEqual([]);
  });

  test("a key made before any use was recorded is never said to be unused", () => {
    expect(
      findingsFor({
        keys: [key({ createdAt: "2026-08-01T09:00:00.000Z" })],
        telemetry: { receivesTelemetry: false },
      }),
    ).toEqual([]);
  });

  test("the boundaries: made on the days the stamps began", () => {
    const now: number = new Date(LATER).getTime();

    expect(
      isIngestionKeyNeverUsed({
        key: key({ createdAt: INGESTION_KEY_USE_RECORDED_SINCE }),
        now: now,
        receivesNoTelemetry: false,
      }),
    ).toBe(true);
    expect(
      isIngestionKeyNeverUsed({
        key: key({
          createdAt: new Date(
            new Date(INGESTION_KEY_USE_RECORDED_SINCE).getTime() - 1,
          ).toISOString(),
        }),
        now: now,
        receivesNoTelemetry: false,
      }),
    ).toBe(false);
    expect(
      isIngestionKeyNeverUsed({
        key: key({ createdAt: INGESTION_KEY_HTTP_USE_RECORDED_SINCE }),
        now: now,
        receivesNoTelemetry: true,
      }),
    ).toBe(true);
    expect(
      isIngestionKeyNeverUsed({
        key: key({
          createdAt: new Date(
            new Date(INGESTION_KEY_HTTP_USE_RECORDED_SINCE).getTime() - 1,
          ).toISOString(),
        }),
        now: now,
        receivesNoTelemetry: true,
      }),
    ).toBe(false);
    expect(INGESTION_KEY_UNUSED_AFTER_IN_DAYS).toBe(7);
  });

  test("each unused key is one finding, in name order; a used one beside them is none", () => {
    const findings: Array<SetupHealthFinding> = findingsFor({
      keys: [
        key({ id: "c", name: "Zeta" }),
        key({ id: "b", name: "Used", lastUsedAt: daysBefore(LATER, 3) }),
        key({ id: "a", name: "Alpha" }),
      ],
    });

    expect(
      findings.map((finding: SetupHealthFinding): string => {
        return finding.record.name;
      }),
    ).toEqual(["Alpha", "Zeta"]);
  });

  test("it is shown only to people who may read the key", () => {
    const finding: SetupHealthFinding = findingsFor({ keys: [key({})] })[0]!;
    const readable: (ids: Array<string>) => SetupHealthReadable = (
      ids: Array<string>,
    ): SetupHealthReadable => {
      return {
        monitorIds: new Set<string>(),
        policyIds: new Set<string>(),
        scheduleIds: new Set<string>(),
        statusPageIds: new Set<string>(),
        ingestionKeyIds: new Set<string>(ids),
        canReadResponders: true,
      };
    };

    expect(isSetupHealthFindingReadable(finding, readable([]))).toBe(false);
    expect(isSetupHealthFindingReadable(finding, readable([KEY]))).toBe(true);
    expect(
      getSetupHealthRecordIds(
        [finding],
        SetupHealthRecordKind.TelemetryIngestionKey,
      ),
    ).toEqual([KEY]);
  });
});

/*
 * #7297: what a record's own page says at the top - the findings about it,
 * and for a status page those about its custom domains.
 */
describe("a record's own findings", () => {
  const OTHER_PAGE: string = "68120000-0000-4000-8000-0000000000e9";

  const all: Array<SetupHealthFinding> = getSetupHealthFindings(
    facts({
      policies: [
        { id: PRIMARY, name: "Primary" },
        { id: SECONDARY, name: "Secondary" },
      ],
      policyIdsRunByRules: [PRIMARY],
      statusPages: [
        { id: STATUS_PAGE, name: "Acme Status", resourceCount: 0 },
        { id: OTHER_PAGE, name: "Internal", resourceCount: 3 },
      ],
      statusPageDomains: [
        {
          id: DOMAIN,
          fullDomain: "status.acme.com",
          statusPageId: STATUS_PAGE,
          statusPageName: "Acme Status",
          isCnameVerified: false,
          createdAt: null,
        },
        {
          id: "68120000-0000-4000-8000-0000000000e8",
          fullDomain: "status.internal.com",
          statusPageId: OTHER_PAGE,
          statusPageName: "Internal",
          isCnameVerified: false,
          createdAt: null,
        },
      ],
    }),
  );

  function checksFor(kind: SetupHealthRecordKind, id: string): Array<string> {
    return getSetupHealthFindingsForRecord(all, { kind: kind, id: id }).map(
      (finding: SetupHealthFinding): string => {
        return `${finding.check}:${finding.record.name}`;
      },
    );
  }

  test("a policy's findings are the ones about it", () => {
    expect(
      checksFor(SetupHealthRecordKind.OnCallDutyPolicy, SECONDARY),
    ).toEqual([`${SetupHealthCheck.PolicyNotRun}:Secondary`]);
    expect(checksFor(SetupHealthRecordKind.OnCallDutyPolicy, PRIMARY)).toEqual(
      [],
    );
  });

  test("a status page's are its own and its custom domains', never another page's", () => {
    expect(checksFor(SetupHealthRecordKind.StatusPage, STATUS_PAGE)).toEqual([
      `${SetupHealthCheck.StatusPageShowsNoMonitor}:Acme Status`,
      `${SetupHealthCheck.StatusPageDomainNotVerified}:status.acme.com`,
    ]);
    expect(checksFor(SetupHealthRecordKind.StatusPage, OTHER_PAGE)).toEqual([
      `${SetupHealthCheck.StatusPageDomainNotVerified}:status.internal.com`,
    ]);
  });

  test("a record of another kind with the same id has none of them", () => {
    expect(checksFor(SetupHealthRecordKind.Monitor, SECONDARY)).toEqual([]);
    expect(
      checksFor(SetupHealthRecordKind.OnCallDutyPolicySchedule, STATUS_PAGE),
    ).toEqual([]);
  });

  test("a monitor a policy finding reaches does not make it the monitor's", () => {
    const policyForMonitor: SetupHealthFinding = makeSetupHealthFinding({
      check: SetupHealthCheck.PolicyHasNoEscalationRules,
      level: SetupHealthLevel.PagesWillNotArrive,
      record: {
        kind: SetupHealthRecordKind.OnCallDutyPolicy,
        id: PRIMARY,
        name: "Primary",
      },
      related: [
        { kind: SetupHealthRecordKind.Monitor, id: CHECKOUT, name: "Checkout" },
      ],
      fix: SetupHealthFix.OnCallPolicy,
      words: SETUP_HEALTH_WORDS.policyHasNoEscalationRules,
      values: { policy: "Primary" },
    });

    expect(
      doesSetupHealthFindingConcernRecord(policyForMonitor, {
        kind: SetupHealthRecordKind.Monitor,
        id: CHECKOUT,
      }),
    ).toBe(false);
    expect(
      doesSetupHealthFindingConcernRecord(policyForMonitor, {
        kind: SetupHealthRecordKind.OnCallDutyPolicy,
        id: PRIMARY,
      }),
    ).toBe(true);
  });

  test("only the kinds that have a page of their own are asked about", () => {
    for (const kind of SETUP_HEALTH_RECORD_KINDS_WITH_A_PAGE) {
      expect(isSetupHealthRecordKindWithAPage(kind)).toBe(true);
    }

    for (const kind of [
      SetupHealthRecordKind.User,
      SetupHealthRecordKind.Project,
      SetupHealthRecordKind.StatusPageDomain,
      "Incident",
      "",
    ]) {
      expect(isSetupHealthRecordKindWithAPage(kind)).toBe(false);
    }
  });
});

describe("the list", () => {
  function busyProject(): SetupHealthFacts {
    return facts({
      policies: [
        { id: PRIMARY, name: "Primary" },
        { id: SECONDARY, name: "Secondary" },
      ],
      policyIdsRunByRules: [PRIMARY],
      chains: [
        chain({
          breaks: [
            brk({
              kind: WhoIsToldBreakKind.NobodyPaged,
              recordKind: OnCallTestPageRecordKind.Incident,
            }),
          ],
        }),
        chain({
          monitorId: BILLING,
          monitorName: "Billing API",
          breaks: [
            brk({
              kind: WhoIsToldBreakKind.ChannelOff,
              channel: OnCallPageChannel.SMS,
            }),
          ],
        }),
      ],
      owners: { ownerCount: 1, memberCount: 2 },
    });
  }

  test("worst first, then by check, then by name", () => {
    const findings: Array<SetupHealthFinding> =
      getSetupHealthFindings(busyProject());

    expect(
      findings.map((finding: SetupHealthFinding): string => {
        return `${finding.level}/${finding.check}`;
      }),
    ).toEqual([
      `${SetupHealthLevel.PagesWillNotArrive}/${SetupHealthCheck.ChannelOff}`,
      `${SetupHealthLevel.WorthFixing}/${SetupHealthCheck.MonitorPagesNobody}`,
      `${SetupHealthLevel.WorthFixing}/${SetupHealthCheck.PolicyNotRun}`,
      `${SetupHealthLevel.Suggestion}/${SetupHealthCheck.OneOwner}`,
    ]);
  });

  test("the level comes before the check: a monitor that pages nobody is a suggestion before any policy, after an unchecked monitor", () => {
    const findings: Array<SetupHealthFinding> = getSetupHealthFindings(
      facts({
        chains: [
          chain({
            breaks: [
              brk({
                kind: WhoIsToldBreakKind.NobodyPaged,
                recordKind: OnCallTestPageRecordKind.Incident,
              }),
            ],
          }),
        ],
        monitors: [
          monitorFact({ id: BILLING, name: "Billing API", hasNoProbeOn: true }),
        ],
      }),
    );

    // By check alone, "pages nobody" would come first.
    expect(
      SETUP_HEALTH_CHECK_ORDER.indexOf(SetupHealthCheck.MonitorPagesNobody),
    ).toBeLessThan(
      SETUP_HEALTH_CHECK_ORDER.indexOf(SetupHealthCheck.MonitorNotChecked),
    );
    expect(
      findings.map((finding: SetupHealthFinding): string => {
        return `${finding.level}/${finding.check}`;
      }),
    ).toEqual([
      `${SetupHealthLevel.WorthFixing}/${SetupHealthCheck.MonitorNotChecked}`,
      `${SetupHealthLevel.Suggestion}/${SetupHealthCheck.MonitorPagesNobody}`,
    ]);
  });

  test("the same project gives the same findings, with the same keys, every time", () => {
    expect(getSetupHealthFindings(busyProject())).toEqual(
      getSetupHealthFindings(busyProject()),
    );
  });

  test("records of one check are in name order", () => {
    const findings: Array<SetupHealthFinding> = getSetupHealthFindings(
      facts({
        statusPages: [
          { id: "b", name: "Zeta", resourceCount: 0 },
          { id: "a", name: "Alpha", resourceCount: 0 },
        ],
      }),
    );

    expect(
      findings.map((finding: SetupHealthFinding) => {
        return finding.record.name;
      }),
    ).toEqual(["Alpha", "Zeta"]);
    expect(compareSetupHealthFindings(findings[0]!, findings[1]!)).toBeLessThan(
      0,
    );
  });

  test("a key is the check, the subject and the record", () => {
    expect(
      getSetupHealthFindingKey({
        check: SetupHealthCheck.ChannelOff,
        subject: "SMS",
        record: { kind: SetupHealthRecordKind.Project, id: PROJECT },
      }),
    ).toBe(`channel_off|SMS|Project|${PROJECT}`);
  });

  test("every check has an order, and every level", () => {
    expect([...SETUP_HEALTH_CHECK_ORDER].sort()).toEqual(
      Object.values(SetupHealthCheck).sort(),
    );
    expect([...SETUP_HEALTH_LEVEL_ORDER].sort()).toEqual(
      Object.values(SetupHealthLevel).sort(),
    );
    expect(SETUP_HEALTH_LEVELS_ON_HOME).toEqual([
      SetupHealthLevel.PagesWillNotArrive,
      SetupHealthLevel.WorthFixing,
    ]);
  });

  test("the counts Home says are the first two levels", () => {
    expect(getSetupHealthCounts(getSetupHealthFindings(busyProject()))).toEqual(
      {
        pagesWillNotArrive: 1,
        worthFixing: 2,
        suggestion: 1,
        needsALook: 3,
      },
    );
    expect(getSetupHealthCounts([])).toEqual({
      pagesWillNotArrive: 0,
      worthFixing: 0,
      suggestion: 0,
      needsALook: 0,
    });
  });
});

describe("dismissing a finding", () => {
  function dismissal(
    overrides: Partial<SetupHealthDismissal>,
  ): SetupHealthDismissal {
    return {
      id: "68120000-0000-4000-8000-0000000000f1",
      recommendationId: SetupHealthCheck.MonitorPagesNobody + ":incident",
      resourceType: SetupHealthRecordKind.Monitor,
      resourceId: CHECKOUT,
      reason: "We don't page for staging.",
      dismissedByName: "Ana Lopez",
      dismissedAt: NOW,
      ...overrides,
    };
  }

  const pagesNobody: SetupHealthFinding = makeSetupHealthFinding({
    check: SetupHealthCheck.MonitorPagesNobody,
    level: SetupHealthLevel.WorthFixing,
    subject: SetupHealthEventKind.Incident,
    record: {
      kind: SetupHealthRecordKind.Monitor,
      id: CHECKOUT,
      name: "Checkout API",
    },
    fix: SetupHealthFix.IncidentOnCallRules,
    words: SETUP_HEALTH_WORDS.monitorPagesNobody.incident,
    values: { monitor: "Checkout API" },
  });

  const otherMonitor: SetupHealthFinding = makeSetupHealthFinding({
    check: SetupHealthCheck.MonitorPagesNobody,
    level: SetupHealthLevel.WorthFixing,
    subject: SetupHealthEventKind.Incident,
    record: {
      kind: SetupHealthRecordKind.Monitor,
      id: BILLING,
      name: "Billing API",
    },
    fix: SetupHealthFix.IncidentOnCallRules,
    words: SETUP_HEALTH_WORDS.monitorPagesNobody.incident,
    values: { monitor: "Billing API" },
  });

  test("a dismissal names the check with its subject, and the record", () => {
    expect(getSetupHealthDismissalId(pagesNobody)).toBe(
      "monitor_pages_nobody:incident",
    );
    expect(
      getSetupHealthDismissalId({
        check: SetupHealthCheck.PolicyNotRun,
        subject: "",
      }),
    ).toBe("policy_not_run");
  });

  test("a dismissed finding is set apart with its dismissal, for one record only", () => {
    const split: ReturnType<typeof applySetupHealthDismissals> =
      applySetupHealthDismissals([pagesNobody, otherMonitor], [dismissal({})]);

    expect(split.findings).toEqual([otherMonitor]);
    expect(split.dismissed).toEqual([
      { finding: pagesNobody, dismissal: dismissal({}) },
    ]);
  });

  test("a dismissal of another check, subject or kind of record hides nothing", () => {
    for (const other of [
      dismissal({ recommendationId: "monitor_pages_nobody:alert" }),
      dismissal({ recommendationId: "monitor_tells_nobody" }),
      dismissal({ resourceType: SetupHealthRecordKind.StatusPage }),
      dismissal({ resourceId: BILLING + "0" }),
    ]) {
      expect(findSetupHealthDismissal(pagesNobody, [other])).toBeNull();
    }
  });

  test("a dismissal of a finding that is gone is not listed", () => {
    expect(
      applySetupHealthDismissals([otherMonitor], [dismissal({})]).dismissed,
    ).toEqual([]);
  });
});

/*
 * THE OWNERS NO CREATED EMAIL REACHES (#9371): the card's "Owners who
 * aren't emailed", listed for the whole project, each about what puts it
 * right, as the card links it.
 */
describe("owners no Created email reaches", () => {
  const PAYMENTS: string = "68120000-0000-4000-8000-0000000000f5";
  const ELSEWHERE: string = "68120000-0000-4000-8000-0000000000f6";
  const CARA: string = "68120000-0000-4000-8000-0000000000c3";
  const DAN: string = "68120000-0000-4000-8000-0000000000c4";
  const OWNER_RULE: string = "68120000-0000-4000-8000-0000000000f7";
  const DEVICE: string = "68120000-0000-4000-8000-0000000000f8";
  const GROUPING_RULE: string = "68120000-0000-4000-8000-0000000000fa";

  function owner(
    data: Partial<WhoIsToldOwnerNotReached> & {
      problem: WhoIsToldOwnerProblem;
      addedBy: WhoIsToldOwnerAddedBy;
    },
  ): WhoIsToldOwnerNotReached {
    const isTeam: boolean = data.problem !== WhoIsToldOwnerProblem.NotInProject;

    return {
      kind: isTeam ? WhoIsToldOwnerKind.Team : WhoIsToldOwnerKind.User,
      id: data.id || (isTeam ? PAYMENTS : CARA),
      name:
        data.name ??
        (data.problem === WhoIsToldOwnerProblem.TeamHasNobodyInProject
          ? "Payments"
          : ""),
      ...data,
    };
  }

  function event(data: {
    kind?: OnCallTestPageRecordKind;
    notReached: Array<WhoIsToldOwnerNotReached>;
    isPrivate?: boolean;
    declares?: Array<WhoIsToldOwnerNotReached>;
    // Of the episode a grouping rule opens for it (#20122).
    episode?: Array<WhoIsToldOwnerNotReached>;
  }): WhoIsToldEvent {
    const made: WhoIsToldEvent = {
      kind: data.kind || OnCallTestPageRecordKind.Incident,
      title: "Checkout API is offline",
      severityName: "Critical",
      owners: {
        source: WhoIsToldOwnersSource.ProjectOwners,
        userNames: [],
        teamNames: [],
        notReached: data.notReached,
      },
      ownerRules: [],
      rules: [],
      policies: [],
      statusPages: [],
      ownerIds: { userIds: [], teamIds: [] },
    };

    if (data.isPrivate) {
      made.isPrivate = true;
    }

    if (data.declares) {
      made.declares = {
        rule: { id: "68120000-0000-4000-8000-0000000000f9", name: "Declare" },
        waitInMinutes: 0,
        incident: event({ notReached: data.declares }),
      };
    }

    if (data.episode) {
      made.groupingRule = {
        id: GROUPING_RULE,
        name: "Checkout outages",
        kind: made.kind,
        episodePolicies: [],
        episode: {
          rules: [],
          policies: [],
          owners: {
            source: WhoIsToldOwnersSource.ProjectOwners,
            userNames: [],
            teamNames: [],
            notReached: data.episode,
          },
        },
      };
    }

    return made;
  }

  function ownersChain(data: {
    monitorId?: string;
    monitorName?: string;
    events: Array<WhoIsToldEvent>;
  }): WhoIsToldResult {
    return chain({
      ...(data.monitorId !== undefined ? { monitorId: data.monitorId } : {}),
      ...(data.monitorName !== undefined
        ? { monitorName: data.monitorName }
        : {}),
      criteria: [{ id: "offline", name: "Offline", events: data.events }],
    });
  }

  function ownerFindings(
    chains: Array<WhoIsToldResult>,
  ): Array<SetupHealthFinding> {
    return only(
      getSetupHealthFindings(facts({ chains: chains })),
      SetupHealthCheck.OwnerNotEmailed,
    );
  }

  function relatedIds(finding: SetupHealthFinding | undefined): Array<string> {
    return (finding?.related || []).map((record: SetupHealthRecord): string => {
      return record.id;
    });
  }

  test("a team with nobody in the project is one finding about the team, worth fixing, affecting every monitor that names it", () => {
    const findings: Array<SetupHealthFinding> = ownerFindings([
      ownersChain({
        events: [
          event({
            notReached: [
              owner({
                problem: WhoIsToldOwnerProblem.TeamHasNobodyInProject,
                addedBy: WhoIsToldOwnerAddedBy.Criteria,
              }),
            ],
          }),
        ],
      }),
      ownersChain({
        monitorId: BILLING,
        monitorName: "Billing API",
        events: [
          event({
            kind: OnCallTestPageRecordKind.Alert,
            notReached: [
              owner({
                problem: WhoIsToldOwnerProblem.TeamHasNobodyInProject,
                addedBy: WhoIsToldOwnerAddedBy.OwnerRule,
                rule: { id: OWNER_RULE, name: "Payments routes" },
              }),
            ],
          }),
        ],
      }),
    ]);

    expect(findings).toHaveLength(1);
    expect(findings[0]).toMatchObject({
      level: SetupHealthLevel.WorthFixing,
      subject: SetupHealthOwnerSubject.TeamHasNobody,
      record: {
        kind: SetupHealthRecordKind.Team,
        id: PAYMENTS,
        name: "Payments",
      },
      fix: SetupHealthFix.TeamMembers,
      fixRecordId: PAYMENTS,
      values: { team: "Payments" },
      sentence:
        "Team Payments has nobody in it who is a member of this project, so nobody is emailed through it.",
    });
    expect(relatedIds(findings[0])).toEqual([CHECKOUT, BILLING]);
  });

  test("someone named in a monitor's criteria who isn't a member: about the monitor, fixed on its criteria, once however many", () => {
    const findings: Array<SetupHealthFinding> = ownerFindings([
      ownersChain({
        events: [
          event({
            notReached: [
              owner({
                problem: WhoIsToldOwnerProblem.NotInProject,
                addedBy: WhoIsToldOwnerAddedBy.Criteria,
              }),
              owner({
                id: DAN,
                problem: WhoIsToldOwnerProblem.NotInProject,
                addedBy: WhoIsToldOwnerAddedBy.Criteria,
              }),
            ],
          }),
          event({
            kind: OnCallTestPageRecordKind.Alert,
            notReached: [
              owner({
                problem: WhoIsToldOwnerProblem.NotInProject,
                addedBy: WhoIsToldOwnerAddedBy.Criteria,
              }),
            ],
          }),
        ],
      }),
    ]);

    expect(findings).toHaveLength(1);
    expect(findings[0]).toMatchObject({
      subject: SetupHealthOwnerSubject.CriteriaNotInProject,
      record: {
        kind: SetupHealthRecordKind.Monitor,
        id: CHECKOUT,
        name: "Checkout API",
      },
      related: [],
      fix: SetupHealthFix.MonitorCriteria,
      fixRecordId: CHECKOUT,
      sentence:
        "Someone named as an owner in the criteria of Checkout API isn't a member of this project, so isn't emailed.",
    });
    // A person who is not a member is never named.
    expect(JSON.stringify(findings)).not.toContain(CARA);
    expect(JSON.stringify(findings)).not.toContain(DAN);
  });

  test("a team of another project named in the criteria: about the monitor, fixed on its criteria", () => {
    expect(
      ownerFindings([
        ownersChain({
          events: [
            event({
              notReached: [
                owner({
                  id: ELSEWHERE,
                  problem: WhoIsToldOwnerProblem.TeamOfAnotherProject,
                  addedBy: WhoIsToldOwnerAddedBy.Criteria,
                }),
              ],
            }),
          ],
        }),
      ]),
    ).toMatchObject([
      {
        subject: SetupHealthOwnerSubject.CriteriaTeamOfAnotherProject,
        record: { kind: SetupHealthRecordKind.Monitor, id: CHECKOUT },
        fix: SetupHealthFix.MonitorCriteria,
        sentence:
          "A team of another project is named as an owner in the criteria of Checkout API, so nobody is emailed through it.",
      },
    ]);
  });

  test("an owner of the network device a monitor watches: about the monitor, fixed on the device's owners", () => {
    expect(
      ownerFindings([
        ownersChain({
          events: [
            event({
              notReached: [
                owner({
                  problem: WhoIsToldOwnerProblem.NotInProject,
                  addedBy: WhoIsToldOwnerAddedBy.NetworkDevice,
                  networkDeviceId: DEVICE,
                }),
                owner({
                  id: ELSEWHERE,
                  problem: WhoIsToldOwnerProblem.TeamOfAnotherProject,
                  addedBy: WhoIsToldOwnerAddedBy.NetworkDevice,
                  networkDeviceId: DEVICE,
                }),
              ],
            }),
          ],
        }),
      ]),
    ).toMatchObject([
      {
        subject: SetupHealthOwnerSubject.NetworkDeviceNotInProject,
        record: { kind: SetupHealthRecordKind.Monitor, id: CHECKOUT },
        fix: SetupHealthFix.NetworkDeviceOwners,
        fixRecordId: DEVICE,
        sentence:
          "An owner of the network device Checkout API watches isn't a member of this project, so isn't emailed.",
      },
      {
        subject: SetupHealthOwnerSubject.NetworkDeviceTeamOfAnotherProject,
        fix: SetupHealthFix.NetworkDeviceOwners,
        fixRecordId: DEVICE,
        sentence:
          "A team of another project owns the network device Checkout API watches, so nobody is emailed through it.",
      },
    ]);
  });

  test("added by an owner rule: about the rule, of incidents or alerts, affecting each monitor whose records it adds them to", () => {
    const findings: Array<SetupHealthFinding> = ownerFindings([
      ownersChain({
        events: [
          event({
            notReached: [
              owner({
                problem: WhoIsToldOwnerProblem.NotInProject,
                addedBy: WhoIsToldOwnerAddedBy.OwnerRule,
                rule: { id: OWNER_RULE, name: "Checkout routes" },
              }),
            ],
          }),
          event({
            kind: OnCallTestPageRecordKind.Alert,
            notReached: [
              owner({
                id: ELSEWHERE,
                problem: WhoIsToldOwnerProblem.TeamOfAnotherProject,
                addedBy: WhoIsToldOwnerAddedBy.OwnerRule,
                rule: { id: OWNER_RULE, name: "Alert routes" },
              }),
            ],
          }),
        ],
      }),
      ownersChain({
        monitorId: BILLING,
        monitorName: "Billing API",
        events: [
          event({
            notReached: [
              owner({
                problem: WhoIsToldOwnerProblem.NotInProject,
                addedBy: WhoIsToldOwnerAddedBy.OwnerRule,
                rule: { id: OWNER_RULE, name: "Checkout routes" },
              }),
            ],
          }),
        ],
      }),
    ]);

    expect(findings).toHaveLength(2);
    expect(
      findings.find((finding: SetupHealthFinding): boolean => {
        return finding.record.kind === SetupHealthRecordKind.IncidentOwnerRule;
      }),
    ).toMatchObject({
      subject: SetupHealthOwnerSubject.OwnerRuleNotInProject,
      record: { id: OWNER_RULE, name: "Checkout routes" },
      related: [
        { kind: SetupHealthRecordKind.Monitor, id: CHECKOUT },
        { kind: SetupHealthRecordKind.Monitor, id: BILLING },
      ],
      fix: SetupHealthFix.IncidentOwnerRules,
      fixRecordId: "",
      sentence:
        "Owner rule Checkout routes adds someone who isn't a member of this project as an owner, so they aren't emailed.",
    });
    expect(
      findings.find((finding: SetupHealthFinding): boolean => {
        return finding.record.kind === SetupHealthRecordKind.AlertOwnerRule;
      }),
    ).toMatchObject({
      subject: SetupHealthOwnerSubject.OwnerRuleTeamOfAnotherProject,
      fix: SetupHealthFix.AlertOwnerRules,
      sentence:
        "Owner rule Alert routes adds a team of another project as an owner, so nobody is emailed through it.",
    });
  });

  test("the incident an alert incident rule declares is listed too: its owner rules are incidents'", () => {
    expect(
      ownerFindings([
        ownersChain({
          events: [
            event({
              kind: OnCallTestPageRecordKind.Alert,
              notReached: [],
              declares: [
                owner({
                  problem: WhoIsToldOwnerProblem.NotInProject,
                  addedBy: WhoIsToldOwnerAddedBy.OwnerRule,
                  rule: { id: OWNER_RULE, name: "Incident routes" },
                }),
              ],
            }),
          ],
        }),
      ]),
    ).toMatchObject([
      {
        record: {
          kind: SetupHealthRecordKind.IncidentOwnerRule,
          id: OWNER_RULE,
        },
        fix: SetupHealthFix.IncidentOwnerRules,
      },
    ]);
  });

  test("an episode's owner: about the grouping rule that names them, or the owner rule for episodes that adds them, each opened on its own page", () => {
    const inGroupingRule: WhoIsToldOwnerNotReached = owner({
      problem: WhoIsToldOwnerProblem.NotInProject,
      addedBy: WhoIsToldOwnerAddedBy.GroupingRule,
      rule: { id: GROUPING_RULE, name: "Checkout outages" },
    });
    const byEpisodeOwnerRule: WhoIsToldOwnerNotReached = owner({
      id: ELSEWHERE,
      problem: WhoIsToldOwnerProblem.TeamOfAnotherProject,
      addedBy: WhoIsToldOwnerAddedBy.EpisodeOwnerRule,
      rule: { id: OWNER_RULE, name: "Episode routes" },
    });

    const findings: Array<SetupHealthFinding> = ownerFindings([
      ownersChain({
        events: [
          event({
            notReached: [],
            episode: [inGroupingRule, byEpisodeOwnerRule],
          }),
        ],
      }),
      ownersChain({
        monitorId: BILLING,
        monitorName: "Billing API",
        events: [
          event({
            kind: OnCallTestPageRecordKind.Alert,
            notReached: [],
            episode: [inGroupingRule, byEpisodeOwnerRule],
          }),
          event({ notReached: [], episode: [inGroupingRule] }),
        ],
      }),
    ]);

    const about: (
      kind: SetupHealthRecordKind,
    ) => SetupHealthFinding | undefined = (
      kind: SetupHealthRecordKind,
    ): SetupHealthFinding | undefined => {
      return findings.find((finding: SetupHealthFinding): boolean => {
        return finding.record.kind === kind;
      });
    };

    expect(findings).toHaveLength(4);
    expect(about(SetupHealthRecordKind.IncidentGroupingRule)).toMatchObject({
      level: SetupHealthLevel.WorthFixing,
      subject: SetupHealthOwnerSubject.GroupingRuleNotInProject,
      record: { id: GROUPING_RULE, name: "Checkout outages" },
      related: [
        { kind: SetupHealthRecordKind.Monitor, id: CHECKOUT },
        { kind: SetupHealthRecordKind.Monitor, id: BILLING },
      ],
      fix: SetupHealthFix.IncidentGroupingRules,
      fixRecordId: "",
      sentence:
        "Grouping rule Checkout outages names someone who isn't a member of this project as an episode owner, so they aren't emailed.",
    });
    expect(about(SetupHealthRecordKind.AlertGroupingRule)).toMatchObject({
      subject: SetupHealthOwnerSubject.GroupingRuleNotInProject,
      related: [{ kind: SetupHealthRecordKind.Monitor, id: BILLING }],
      fix: SetupHealthFix.AlertGroupingRules,
    });
    expect(about(SetupHealthRecordKind.IncidentEpisodeOwnerRule)).toMatchObject(
      {
        subject: SetupHealthOwnerSubject.EpisodeOwnerRuleTeamOfAnotherProject,
        record: { id: OWNER_RULE, name: "Episode routes" },
        fix: SetupHealthFix.IncidentEpisodeOwnerRules,
        sentence:
          "Episode owner rule Episode routes adds a team of another project as an owner, so nobody is emailed through it.",
      },
    );
    expect(about(SetupHealthRecordKind.AlertEpisodeOwnerRule)).toMatchObject({
      fix: SetupHealthFix.AlertEpisodeOwnerRules,
    });
  });

  test("an owner the card links no page for is not listed: a device's with no device, a rule's with no rule", () => {
    expect(
      ownerFindings([
        ownersChain({
          events: [
            event({
              notReached: [
                owner({
                  problem: WhoIsToldOwnerProblem.NotInProject,
                  addedBy: WhoIsToldOwnerAddedBy.NetworkDevice,
                }),
                owner({
                  problem: WhoIsToldOwnerProblem.NotInProject,
                  addedBy: WhoIsToldOwnerAddedBy.OwnerRule,
                }),
              ],
              episode: [
                owner({
                  problem: WhoIsToldOwnerProblem.NotInProject,
                  addedBy: WhoIsToldOwnerAddedBy.GroupingRule,
                }),
              ],
            }),
          ],
        }),
      ]),
    ).toEqual([]);
  });

  test("a project whose every owner is reached has no such finding", () => {
    expect(
      ownerFindings([ownersChain({ events: [event({ notReached: [] })] })]),
    ).toEqual([]);
  });

  describe("for a reader of a private record (#9370)", () => {
    const teamWithNobody: WhoIsToldOwnerNotReached = owner({
      problem: WhoIsToldOwnerProblem.TeamHasNobodyInProject,
      addedBy: WhoIsToldOwnerAddedBy.Criteria,
    });

    function project(): SetupHealthFacts {
      return facts({
        chains: [
          // A private incident naming Payments, and a public one doing the same.
          ownersChain({
            events: [event({ isPrivate: true, notReached: [teamWithNobody] })],
          }),
          ownersChain({
            monitorId: BILLING,
            monitorName: "Billing API",
            events: [event({ notReached: [teamWithNobody] })],
          }),
        ],
      });
    }

    const notTheirs: (event: WhoIsToldEvent) => boolean = (
      item: WhoIsToldEvent,
    ): boolean => {
      return item.isPrivate === true;
    };

    test("a private record they can't see names none of its owners; a public one still does, affecting its own monitor alone", () => {
      const all: Array<SetupHealthFinding> = only(
        getSetupHealthFindings(project()),
        SetupHealthCheck.OwnerNotEmailed,
      );
      const told: Array<SetupHealthFinding> = only(
        getSetupHealthFindings(
          getSetupHealthFactsForReader(project(), notTheirs),
        ),
        SetupHealthCheck.OwnerNotEmailed,
      );

      expect(relatedIds(all[0])).toEqual([CHECKOUT, BILLING]);
      expect(told).toHaveLength(1);
      expect(relatedIds(told[0])).toEqual([BILLING]);
    });

    test("a private record alone naming them: nothing at all", () => {
      const facts: SetupHealthFacts = project();
      facts.chains = [facts.chains[0]!];

      expect(
        only(
          getSetupHealthFindings(
            getSetupHealthFactsForReader(facts, notTheirs),
          ),
          SetupHealthCheck.OwnerNotEmailed,
        ),
      ).toEqual([]);
    });

    test("the incident a hidden alert declares names nobody either", () => {
      const facts: SetupHealthFacts = project();
      facts.chains = [
        ownersChain({
          events: [
            event({
              kind: OnCallTestPageRecordKind.Alert,
              isPrivate: true,
              notReached: [],
              declares: [teamWithNobody],
            }),
          ],
        }),
      ];

      expect(
        only(
          getSetupHealthFindings(
            getSetupHealthFactsForReader(facts, notTheirs),
          ),
          SetupHealthCheck.OwnerNotEmailed,
        ),
      ).toEqual([]);
    });
  });

  test("a team, an owner rule, a grouping rule: each shown only to whoever may read it", () => {
    const episodeOwners: Array<WhoIsToldOwnerNotReached> = [
      owner({
        problem: WhoIsToldOwnerProblem.NotInProject,
        addedBy: WhoIsToldOwnerAddedBy.GroupingRule,
        rule: { id: GROUPING_RULE, name: "Checkout outages" },
      }),
      owner({
        problem: WhoIsToldOwnerProblem.NotInProject,
        addedBy: WhoIsToldOwnerAddedBy.EpisodeOwnerRule,
        rule: { id: OWNER_RULE, name: "Episode routes" },
      }),
    ];
    const findings: Array<SetupHealthFinding> = ownerFindings([
      ownersChain({
        events: [
          event({
            notReached: [
              owner({
                problem: WhoIsToldOwnerProblem.TeamHasNobodyInProject,
                addedBy: WhoIsToldOwnerAddedBy.Criteria,
              }),
              owner({
                problem: WhoIsToldOwnerProblem.NotInProject,
                addedBy: WhoIsToldOwnerAddedBy.OwnerRule,
                rule: { id: OWNER_RULE, name: "Checkout routes" },
              }),
            ],
            episode: episodeOwners,
          }),
          event({
            kind: OnCallTestPageRecordKind.Alert,
            notReached: [
              owner({
                problem: WhoIsToldOwnerProblem.NotInProject,
                addedBy: WhoIsToldOwnerAddedBy.OwnerRule,
                rule: { id: OWNER_RULE, name: "Alert routes" },
              }),
            ],
            episode: episodeOwners,
          }),
        ],
      }),
    ]);

    const seen: (readable: Partial<SetupHealthReadable>) => Array<string> = (
      readable: Partial<SetupHealthReadable>,
    ): Array<string> => {
      return redactSetupHealthFindings(findings, {
        monitorIds: new Set<string>([CHECKOUT]),
        policyIds: new Set<string>(),
        scheduleIds: new Set<string>(),
        statusPageIds: new Set<string>(),
        ingestionKeyIds: new Set<string>(),
        canReadResponders: false,
        ...readable,
      }).map((finding: SetupHealthFinding): string => {
        return finding.record.kind;
      });
    };

    expect(seen({})).toEqual([]);
    expect(seen({ teamIds: new Set<string>([PAYMENTS]) })).toEqual([
      SetupHealthRecordKind.Team,
    ]);
    expect(
      seen({ incidentOwnerRuleIds: new Set<string>([OWNER_RULE]) }),
    ).toEqual([SetupHealthRecordKind.IncidentOwnerRule]);
    expect(seen({ alertOwnerRuleIds: new Set<string>([OWNER_RULE]) })).toEqual([
      SetupHealthRecordKind.AlertOwnerRule,
    ]);
    expect(
      seen({ incidentGroupingRuleIds: new Set<string>([GROUPING_RULE]) }),
    ).toEqual([SetupHealthRecordKind.IncidentGroupingRule]);
    expect(
      seen({ alertGroupingRuleIds: new Set<string>([GROUPING_RULE]) }),
    ).toEqual([SetupHealthRecordKind.AlertGroupingRule]);
    expect(
      seen({ incidentEpisodeOwnerRuleIds: new Set<string>([OWNER_RULE]) }),
    ).toEqual([SetupHealthRecordKind.IncidentEpisodeOwnerRule]);
    expect(
      seen({ alertEpisodeOwnerRuleIds: new Set<string>([OWNER_RULE]) }),
    ).toEqual([SetupHealthRecordKind.AlertEpisodeOwnerRule]);
  });

  test("they are worth fixing, listed after a monitor's own breaks", () => {
    expect(
      SETUP_HEALTH_CHECK_ORDER.indexOf(SetupHealthCheck.OwnerNotEmailed),
    ).toBeGreaterThan(
      SETUP_HEALTH_CHECK_ORDER.indexOf(SetupHealthCheck.MonitorTellsNobody),
    );
    expect(
      SETUP_HEALTH_CHECK_ORDER.indexOf(SetupHealthCheck.OwnerNotEmailed),
    ).toBeLessThan(
      SETUP_HEALTH_CHECK_ORDER.indexOf(SetupHealthCheck.PolicyNotRun),
    );
  });

  test("every subject's sentence fills every placeholder it names", () => {
    const subjects: Array<WhoIsToldOwnerNotReached> = [
      owner({
        problem: WhoIsToldOwnerProblem.TeamHasNobodyInProject,
        addedBy: WhoIsToldOwnerAddedBy.Criteria,
      }),
      owner({
        problem: WhoIsToldOwnerProblem.NotInProject,
        addedBy: WhoIsToldOwnerAddedBy.Criteria,
      }),
      owner({
        id: ELSEWHERE,
        problem: WhoIsToldOwnerProblem.TeamOfAnotherProject,
        addedBy: WhoIsToldOwnerAddedBy.Criteria,
      }),
      owner({
        problem: WhoIsToldOwnerProblem.NotInProject,
        addedBy: WhoIsToldOwnerAddedBy.NetworkDevice,
        networkDeviceId: DEVICE,
      }),
      owner({
        id: ELSEWHERE,
        problem: WhoIsToldOwnerProblem.TeamOfAnotherProject,
        addedBy: WhoIsToldOwnerAddedBy.NetworkDevice,
        networkDeviceId: DEVICE,
      }),
      owner({
        problem: WhoIsToldOwnerProblem.NotInProject,
        addedBy: WhoIsToldOwnerAddedBy.OwnerRule,
        rule: { id: OWNER_RULE, name: "Checkout routes" },
      }),
      owner({
        id: ELSEWHERE,
        problem: WhoIsToldOwnerProblem.TeamOfAnotherProject,
        addedBy: WhoIsToldOwnerAddedBy.OwnerRule,
        rule: { id: OWNER_RULE, name: "Checkout routes" },
      }),
    ];
    const ofItsEpisode: Array<WhoIsToldOwnerNotReached> = [
      WhoIsToldOwnerAddedBy.GroupingRule,
      WhoIsToldOwnerAddedBy.EpisodeOwnerRule,
    ].flatMap(
      (addedBy: WhoIsToldOwnerAddedBy): Array<WhoIsToldOwnerNotReached> => {
        return [
          WhoIsToldOwnerProblem.NotInProject,
          WhoIsToldOwnerProblem.TeamOfAnotherProject,
        ].map((problem: WhoIsToldOwnerProblem): WhoIsToldOwnerNotReached => {
          return owner({
            problem: problem,
            addedBy: addedBy,
            rule: { id: GROUPING_RULE, name: "Checkout outages" },
          });
        });
      },
    );

    const findings: Array<SetupHealthFinding> = ownerFindings([
      ownersChain({
        events: [event({ notReached: subjects, episode: ofItsEpisode })],
      }),
    ]);

    expect(
      findings
        .map((finding: SetupHealthFinding): string => {
          return finding.subject;
        })
        .sort(),
    ).toEqual(Object.values(SetupHealthOwnerSubject).sort());

    for (const finding of findings) {
      for (const placeholder of getTemplatePlaceholders(finding.words)) {
        expect(finding.values[placeholder]).toBeTruthy();
      }

      expect(finding.sentence).not.toContain("{{");
    }
  });
});

describe("what one person may see", () => {
  function readable(
    overrides: Partial<SetupHealthReadable> = {},
  ): SetupHealthReadable {
    return {
      monitorIds: new Set<string>(),
      policyIds: new Set<string>(),
      scheduleIds: new Set<string>(),
      statusPageIds: new Set<string>(),
      ingestionKeyIds: new Set<string>(),
      canReadResponders: false,
      ...overrides,
    };
  }

  const all: Array<SetupHealthFinding> = getSetupHealthFindings(
    facts({
      policies: [{ id: PRIMARY, name: "Primary" }],
      chains: [
        chain({
          breaks: [
            brk({
              kind: WhoIsToldBreakKind.PolicyHasNoLevels,
              policyId: PRIMARY,
              policyName: "Primary",
            }),
            brk({
              kind: WhoIsToldBreakKind.NothingHappens,
            }),
            brk({
              kind: WhoIsToldBreakKind.ChannelOff,
              channel: OnCallPageChannel.SMS,
            }),
          ],
        }),
      ],
      responders: [
        {
          userId: BEN,
          name: "Ben Ito",
          isNotReachable: true,
          reason: SetupHealthResponderReason.NoVerifiedMethod,
        },
      ],
      schedules: [
        {
          id: SCHEDULE,
          name: "Primary rota",
          reason: SetupHealthScheduleReason.NobodyNow,
          gapStartsAt: null,
        },
      ],
      statusPages: [{ id: STATUS_PAGE, name: "Acme Status", resourceCount: 0 }],
      statusPageDomains: [
        {
          id: DOMAIN,
          fullDomain: "status.acme.com",
          statusPageId: STATUS_PAGE,
          statusPageName: "Acme Status",
          isCnameVerified: false,
          createdAt: null,
        },
      ],
    }),
  );

  function checksSeen(by: SetupHealthReadable): Array<SetupHealthCheck> {
    return redactSetupHealthFindings(all, by)
      .map((finding: SetupHealthFinding) => {
        return finding.check;
      })
      .sort();
  }

  test("somebody who may read nothing sees only the project's own findings", () => {
    expect(checksSeen(readable())).toEqual([SetupHealthCheck.ChannelOff]);
  });

  test("somebody who may read everything sees everything", () => {
    expect(
      checksSeen(
        readable({
          monitorIds: new Set<string>([CHECKOUT]),
          policyIds: new Set<string>([PRIMARY]),
          scheduleIds: new Set<string>([SCHEDULE]),
          statusPageIds: new Set<string>([STATUS_PAGE]),
          canReadResponders: true,
        }),
      ),
    ).toEqual(
      all
        .map((finding: SetupHealthFinding) => {
          return finding.check;
        })
        .sort(),
    );
  });

  test("a policy finding needs the policy; what it concerns is cut to what may be read", () => {
    const seen: Array<SetupHealthFinding> = redactSetupHealthFindings(
      all,
      readable({ policyIds: new Set<string>([PRIMARY]) }),
    );
    const policyFinding: SetupHealthFinding | undefined = seen.find(
      (finding: SetupHealthFinding): boolean => {
        return finding.check === SetupHealthCheck.PolicyHasNoEscalationRules;
      },
    );

    expect(policyFinding).toBeDefined();
    expect(policyFinding!.related).toEqual([]);

    const withMonitor: SetupHealthFinding | undefined =
      redactSetupHealthFindings(
        all,
        readable({
          policyIds: new Set<string>([PRIMARY]),
          monitorIds: new Set<string>([CHECKOUT]),
        }),
      ).find((finding: SetupHealthFinding): boolean => {
        return finding.check === SetupHealthCheck.PolicyHasNoEscalationRules;
      });

    expect(
      withMonitor!.related.map((record: SetupHealthRecord): string => {
        return record.id;
      }),
    ).toEqual([CHECKOUT]);
  });

  test("a domain is read through its status page, a person through the on-call policies", () => {
    const domainFinding: SetupHealthFinding = all.find(
      (finding: SetupHealthFinding): boolean => {
        return finding.check === SetupHealthCheck.StatusPageDomainNotVerified;
      },
    )!;
    const personFinding: SetupHealthFinding = all.find(
      (finding: SetupHealthFinding): boolean => {
        return finding.check === SetupHealthCheck.ResponderCannotBePaged;
      },
    )!;

    expect(isSetupHealthFindingReadable(domainFinding, readable())).toBe(false);
    expect(
      isSetupHealthFindingReadable(
        domainFinding,
        readable({ statusPageIds: new Set<string>([STATUS_PAGE]) }),
      ),
    ).toBe(true);
    expect(isSetupHealthFindingReadable(personFinding, readable())).toBe(false);
    expect(
      isSetupHealthFindingReadable(
        personFinding,
        readable({ canReadResponders: true }),
      ),
    ).toBe(true);
  });

  test("the ids of a kind the findings name, each once, records and related alike", () => {
    expect(
      getSetupHealthRecordIds(all, SetupHealthRecordKind.StatusPage).sort(),
    ).toEqual([STATUS_PAGE]);
    expect(getSetupHealthRecordIds(all, SetupHealthRecordKind.Monitor)).toEqual(
      [CHECKOUT],
    );
  });
});

describe("the words", () => {
  function everyTemplate(): Array<string> {
    const templates: Array<string> = [];

    const collect: (value: unknown) => void = (value: unknown): void => {
      if (typeof value === "string") {
        templates.push(value);
        return;
      }

      if (value && typeof value === "object") {
        for (const inner of Object.values(value as Record<string, unknown>)) {
          collect(inner);
        }
      }
    };

    collect(SETUP_HEALTH_WORDS);

    return templates;
  }

  test("every finding is a whole sentence that ends in a full stop", () => {
    for (const template of everyTemplate()) {
      expect(template).toMatch(/^[{A-Z].*\.$/);
    }
  });

  test("every placeholder a finding's words name, the finding fills", () => {
    const findings: Array<SetupHealthFinding> = getSetupHealthFindings(
      facts({
        policies: [{ id: PRIMARY, name: "Primary" }],
        chains: Object.values(WhoIsToldBreakKind).map(
          (kind: WhoIsToldBreakKind, index: number): WhoIsToldResult => {
            return chain({
              monitorId: `68120000-0000-4000-8000-00000000010${index}`,
              breaks: [
                brk({
                  kind: kind,
                  recordKind: OnCallTestPageRecordKind.Alert,
                  policyId: PRIMARY,
                  policyName: "Primary",
                  userId: ANA,
                  userName: "Ana Lopez",
                  problem: WhoIsToldPersonProblem.OptedOut,
                  channel:
                    kind === WhoIsToldBreakKind.ServerCannotSend
                      ? WhoIsToldServerChannel.Call
                      : OnCallPageChannel.WhatsApp,
                }),
              ],
            });
          },
        ),
        schedules: [
          {
            id: SCHEDULE,
            name: "Rota",
            reason: SetupHealthScheduleReason.GapAhead,
            gapStartsAt: NOW,
          },
        ],
        balance: {
          balanceInUSDCents: 1,
          isAutoRechargeOn: false,
          lowBalanceInUSDCents: 1000,
        },
        serverCanSendEmail: false,
        monitors: [
          monitorFact({ hasNoProbeOn: true }),
          monitorFact({
            id: BILLING,
            isTurnedOff: true,
            updatedAt: daysAgo(90),
          }),
        ],
        statusPages: [{ id: STATUS_PAGE, name: "Acme", resourceCount: 0 }],
        statusPageDomains: [
          {
            id: DOMAIN,
            fullDomain: "status.acme.com",
            statusPageId: STATUS_PAGE,
            statusPageName: "Acme",
            isCnameVerified: false,
            createdAt: null,
          },
        ],
        owners: { ownerCount: 1, memberCount: 2 },
        workspaces: [
          { workspaceType: "Slack", workspaceName: "Slack", ruleCount: 0 },
        ],
        telemetry: { receivesTelemetry: true },
      }),
    );

    expect(findings.length).toBeGreaterThan(12);

    for (const finding of findings) {
      for (const placeholder of getTemplatePlaceholders(finding.words)) {
        expect({
          check: finding.check,
          placeholder: placeholder,
          filled: Object.prototype.hasOwnProperty.call(
            finding.values,
            placeholder,
          ),
        }).toEqual({
          check: finding.check,
          placeholder: placeholder,
          filled: true,
        });
      }

      expect(finding.sentence).not.toContain("{{");
    }
  });

  test("a custom domain's certificate and an unused ingestion key fill every placeholder they name", () => {
    const findings: Array<SetupHealthFinding> = getSetupHealthFindings(
      facts({
        now: "2026-12-10T12:00:00.000Z",
        statusPageDomains: [
          {
            id: DOMAIN,
            fullDomain: "status.acme.com",
            statusPageId: STATUS_PAGE,
            statusPageName: "Acme",
            isCnameVerified: true,
            createdAt: null,
            isCustomCertificate: false,
            certificate: { expiresAt: null, hasOrderFailed: true },
          },
          {
            id: "68120000-0000-4000-8000-0000000000e7",
            fullDomain: "status.beta.com",
            statusPageId: STATUS_PAGE,
            statusPageName: "Acme",
            isCnameVerified: true,
            createdAt: null,
            isCustomCertificate: false,
            certificate: {
              expiresAt: "2026-12-01T00:00:00.000Z",
              hasOrderFailed: false,
            },
          },
        ],
        ingestionKeys: [
          {
            id: "68120000-0000-4000-8000-0000000000f1",
            name: "Collector",
            createdAt: "2026-11-20T00:00:00.000Z",
            lastUsedAt: null,
            isDisabled: false,
            expiresAt: null,
          },
        ],
      }),
    );

    expect(
      findings.map((finding: SetupHealthFinding): string => {
        return `${finding.check}:${finding.reason}`;
      }),
    ).toEqual([
      `${SetupHealthCheck.StatusPageDomainCertificateFailed}:${SetupHealthCertificateReason.NotIssued}`,
      `${SetupHealthCheck.StatusPageDomainCertificateFailed}:${SetupHealthCertificateReason.Expired}`,
      `${SetupHealthCheck.IngestionKeyNeverUsed}:`,
    ]);

    for (const finding of findings) {
      for (const placeholder of getTemplatePlaceholders(finding.words)) {
        expect(finding.values[placeholder]).toBeTruthy();
      }

      expect(finding.sentence).not.toContain("{{");
    }
  });

  test("a time and an amount are written for English readers", () => {
    expect(formatEnglishTime("2026-11-14T03:00:00.000Z")).toBe(
      "2026-11-14 03:00 UTC",
    );
    expect(formatEnglishTime("not a date")).toBe("not a date");
    expect(formatEnglishUsd(420)).toBe("$4.20");
    expect(formatEnglishUsd(-5)).toBe("$0.00");
  });
});

describe("fleet health findings (#11670)", () => {
  const PROBE_ID: string = "11670000-0000-4000-8000-000000000001";
  const RUNNER_ID: string = "11670000-0000-4000-8000-000000000002";
  const HOST_ID: string = "11670000-0000-4000-8000-000000000003";
  const K8S_ID: string = "11670000-0000-4000-8000-000000000004";
  const DOCKER_ID: string = "11670000-0000-4000-8000-000000000005";
  const CLOUD_ID: string = "11670000-0000-4000-8000-000000000006";
  const SEC_ID: string = "11670000-0000-4000-8000-000000000007";
  const DATA_ID: string = "11670000-0000-4000-8000-000000000008";

  test("emits findings for disconnected/outdated probes, runners, infra resources, and failing connections", () => {
    const findings: Array<SetupHealthFinding> = getSetupHealthFindings(
      facts({
        fleet: {
          serverVersion: "18.1.0",
          hostCollectorLatestVersion: "0.165.0",
          probes: [
            {
              id: PROBE_ID,
              name: "eu-probe",
              isDisconnected: true,
              reportedVersion: "17.2.0",
              lastAlive: "2026-11-11T10:00:00.000Z",
            },
            {
              id: "11670000-0000-4000-8000-000000000099",
              name: "healthy-probe",
              isDisconnected: false,
              reportedVersion: "18.1.0",
              lastAlive: NOW,
            },
          ],
          runners: [
            {
              id: RUNNER_ID,
              name: "prod-runner",
              isDisconnected: true,
              agentVersion: "17.0.0",
            },
          ],
          resources: [
            {
              kind: SetupHealthRecordKind.Host,
              id: HOST_ID,
              name: "web-01",
              isDisconnected: true,
              agentVersion: "0.140.0",
            },
            {
              kind: SetupHealthRecordKind.KubernetesCluster,
              id: K8S_ID,
              name: "prod-eks",
              isDisconnected: true,
              agentVersion: "17.5.0",
            },
            {
              kind: SetupHealthRecordKind.DockerHost,
              id: DOCKER_ID,
              name: "docker-01",
              isDisconnected: true,
              agentVersion: "18.1.0",
            },
          ],
          connections: [
            {
              kind: SetupHealthRecordKind.CloudConnection,
              id: CLOUD_ID,
              name: "AWS Prod",
              isEnabled: true,
              lastError: "AssumeRole denied",
            },
            {
              kind: SetupHealthRecordKind.SecurityEventConnection,
              id: SEC_ID,
              name: "CrowdStrike",
              isEnabled: true,
              lastError: "401 Unauthorized",
            },
            {
              kind: SetupHealthRecordKind.SecurityEventDestination,
              id: "11670000-0000-4000-8000-000000000009",
              name: "Splunk",
              isEnabled: true,
              lastError: "Splunk refused 1 event",
            },
            {
              kind: SetupHealthRecordKind.DataBiConnection,
              id: DATA_ID,
              name: "Snowflake",
              isEnabled: true,
              lastError: "Warehouse suspended",
            },
            {
              kind: SetupHealthRecordKind.CloudConnection,
              id: "11670000-0000-4000-8000-000000000098",
              name: "Paused AWS",
              isEnabled: false,
              lastError: "Old error",
            },
          ],
        },
      }),
    );

    const checks: Array<SetupHealthCheck> = findings.map(
      (f: SetupHealthFinding): SetupHealthCheck => {
        return f.check;
      },
    );

    expect(checks).toContain(SetupHealthCheck.ProbeDisconnected);
    expect(checks).toContain(SetupHealthCheck.ProbeOutdated);
    expect(checks).toContain(SetupHealthCheck.RunnerDisconnected);
    expect(checks).toContain(SetupHealthCheck.RunnerOutdated);
    expect(checks).toContain(SetupHealthCheck.HostDisconnected);
    expect(checks).toContain(SetupHealthCheck.KubernetesClusterDisconnected);
    expect(checks).toContain(SetupHealthCheck.DockerHostDisconnected);
    expect(checks).toContain(SetupHealthCheck.CloudConnectionFailed);
    expect(checks).toContain(SetupHealthCheck.SecurityEventConnectionFailed);
    expect(checks).toContain(SetupHealthCheck.SecurityEventDestinationFailed);
    expect(checks).toContain(SetupHealthCheck.DataConnectionFailed);
    expect(
      findings.filter((f: SetupHealthFinding): boolean => {
        return f.check === SetupHealthCheck.AgentOutdated;
      }),
    ).toHaveLength(2);

    // Every fleet finding fills all placeholders cleanly.
    for (const finding of findings) {
      expect(finding.sentence).not.toContain("{{");
    }

    // Disabled connections and healthy probes produce zero findings.
    expect(
      findings.some((f: SetupHealthFinding): boolean => {
        return f.record.name === "Paused AWS";
      }),
    ).toBe(false);
    expect(
      findings.some((f: SetupHealthFinding): boolean => {
        return f.record.name === "healthy-probe";
      }),
    ).toBe(false);
  });

  test("redacts fleet findings when the caller cannot read the underlying record", () => {
    const findings: Array<SetupHealthFinding> = getSetupHealthFindings(
      facts({
        fleet: {
          serverVersion: "18.1.0",
          probes: [
            {
              id: PROBE_ID,
              name: "eu-probe",
              isDisconnected: true,
            },
          ],
          runners: [
            {
              id: RUNNER_ID,
              name: "prod-runner",
              isDisconnected: true,
            },
          ],
          resources: [
            {
              kind: SetupHealthRecordKind.Host,
              id: HOST_ID,
              name: "web-01",
              isDisconnected: true,
            },
          ],
          connections: [
            {
              kind: SetupHealthRecordKind.CloudConnection,
              id: CLOUD_ID,
              name: "AWS Prod",
              isEnabled: true,
              lastError: "Sync failed",
            },
          ],
        },
      }),
    );

    const baseReadable: SetupHealthReadable = {
      monitorIds: new Set<string>(),
      policyIds: new Set<string>(),
      scheduleIds: new Set<string>(),
      statusPageIds: new Set<string>(),
      ingestionKeyIds: new Set<string>(),
      canReadResponders: true,
    };

    expect(redactSetupHealthFindings(findings, baseReadable)).toEqual([]);

    const partialReadable: SetupHealthReadable = {
      ...baseReadable,
      probeIds: new Set<string>([PROBE_ID]),
      hostIds: new Set<string>([HOST_ID]),
    };

    expect(
      redactSetupHealthFindings(findings, partialReadable).map(
        (f: SetupHealthFinding): SetupHealthRecordKind => {
          return f.record.kind;
        },
      ),
    ).toEqual([SetupHealthRecordKind.Probe, SetupHealthRecordKind.Host]);
  });
});

/*
 * WHAT NO MONITOR ALERTS ON (#12553): each host, Kubernetes cluster and
 * Docker host that reports to OneUptime while no monitor that is on
 * watches it - by the id its step is bound to, by its value, or as one of
 * a fleet monitor's kind - is a suggestion of its own, about it, fixed on
 * its Recommendations page.
 */
describe("what no monitor alerts on (#12553)", () => {
  const WEB: string = "12553000-0000-4000-8000-000000000001";
  const API_HOST: string = "12553000-0000-4000-8000-000000000002";
  const CLUSTER: string = "12553000-0000-4000-8000-000000000003";
  const DOCKER: string = "12553000-0000-4000-8000-000000000004";
  const HOST_MONITOR: string = "12553000-0000-4000-8000-0000000000a1";

  const WEB_HOST: SetupHealthCollectorResourceFact = {
    id: WEB,
    kind: SetupHealthRecordKind.Host,
    name: "web-01",
    identifier: "web-01",
    isDisconnected: false,
  };
  const API: SetupHealthCollectorResourceFact = {
    id: API_HOST,
    kind: SetupHealthRecordKind.Host,
    name: "api-01",
    identifier: "api-01",
    isDisconnected: false,
  };
  // A cluster's name is its own; its monitors name it by its identifier.
  const PRODUCTION: SetupHealthCollectorResourceFact = {
    id: CLUSTER,
    kind: SetupHealthRecordKind.KubernetesCluster,
    name: "Production",
    identifier: "prod-eks",
    isDisconnected: false,
  };
  const DOCKER_HOST: SetupHealthCollectorResourceFact = {
    id: DOCKER,
    kind: SetupHealthRecordKind.DockerHost,
    name: "docker-01",
    identifier: "docker-01",
    isDisconnected: false,
  };

  function fleetOf(
    resources: Array<SetupHealthCollectorResourceFact>,
  ): SetupHealthFacts["fleet"] {
    return {
      serverVersion: null,
      probes: [],
      runners: [],
      resources: resources,
      connections: [],
    };
  }

  function watch(
    kind: SetupHealthMonitorWatch["kind"],
    resourceId: string = "",
    identifier: string = "",
  ): SetupHealthMonitorWatch {
    return { kind, resourceId, identifier };
  }

  function watching(
    watches: Array<SetupHealthMonitorWatch>,
    overrides: Partial<SetupHealthMonitorFact> = {},
  ): SetupHealthMonitorFact {
    return monitorFact({
      id: HOST_MONITOR,
      name: "Host CPU",
      isCheckedByProbes: false,
      isTelemetryMonitor: true,
      watches: watches,
      ...overrides,
    });
  }

  // The ids of the resources said to be unwatched, in the order listed.
  function unwatched(projectFacts: SetupHealthFacts): Array<string> {
    return getResourceNotWatchedFindings(projectFacts).map(
      (finding: SetupHealthFinding): string => {
        return finding.record.id;
      },
    );
  }

  const NOT_WATCHED_CHECKS: Array<SetupHealthCheck> = [
    SetupHealthCheck.HostNotWatched,
    SetupHealthCheck.KubernetesClusterNotWatched,
    SetupHealthCheck.DockerHostNotWatched,
  ];

  test("a host, a cluster and a Docker host nothing watches: a suggestion each, about it, fixed on its Recommendations page", () => {
    const findings: Array<SetupHealthFinding> = getSetupHealthFindings(
      facts({ fleet: fleetOf([WEB_HOST, PRODUCTION, DOCKER_HOST]) }),
    );

    expect(
      findings.map((finding: SetupHealthFinding) => {
        return {
          check: finding.check,
          level: finding.level,
          record: finding.record,
          fix: finding.fix,
          fixRecordId: finding.fixRecordId,
          sentence: finding.sentence,
        };
      }),
    ).toEqual([
      {
        check: SetupHealthCheck.HostNotWatched,
        level: SetupHealthLevel.Suggestion,
        record: { kind: SetupHealthRecordKind.Host, id: WEB, name: "web-01" },
        fix: SetupHealthFix.HostRecommendations,
        fixRecordId: WEB,
        sentence:
          "Host web-01 reports to OneUptime, but no monitor alerts on it.",
      },
      {
        check: SetupHealthCheck.KubernetesClusterNotWatched,
        level: SetupHealthLevel.Suggestion,
        record: {
          kind: SetupHealthRecordKind.KubernetesCluster,
          id: CLUSTER,
          name: "Production",
        },
        fix: SetupHealthFix.KubernetesClusterRecommendations,
        fixRecordId: CLUSTER,
        sentence:
          "Kubernetes cluster Production reports to OneUptime, but no monitor alerts on it.",
      },
      {
        check: SetupHealthCheck.DockerHostNotWatched,
        level: SetupHealthLevel.Suggestion,
        record: {
          kind: SetupHealthRecordKind.DockerHost,
          id: DOCKER,
          name: "docker-01",
        },
        fix: SetupHealthFix.DockerHostRecommendations,
        fixRecordId: DOCKER,
        sentence:
          "Docker host docker-01 reports to OneUptime, but no monitor alerts on it.",
      },
    ]);

    // A suggestion: Home's "Needs attention" never counts it.
    expect(getSetupHealthCounts(findings)).toEqual({
      pagesWillNotArrive: 0,
      worthFixing: 0,
      suggestion: 3,
      needsALook: 0,
    });
    expect(SETUP_HEALTH_LEVELS_ON_HOME).not.toContain(
      SetupHealthLevel.Suggestion,
    );

    // Each its own finding, its name the value the words set in.
    expect(
      new Set(
        findings.map((finding: SetupHealthFinding): string => {
          return finding.key;
        }),
      ).size,
    ).toBe(3);
    expect(findings[0]!.values).toEqual({ host: "web-01" });
    expect(findings[1]!.values).toEqual({ cluster: "Production" });
    expect(findings[2]!.values).toEqual({ host: "docker-01" });
  });

  test("a monitor watches the host its step is bound to, or the one its value names, case and spaces aside", () => {
    const withWatches: (
      watches: Array<SetupHealthMonitorWatch>,
    ) => SetupHealthFacts = (
      watches: Array<SetupHealthMonitorWatch>,
    ): SetupHealthFacts => {
      return facts({
        fleet: fleetOf([WEB_HOST, API]),
        monitors: [watching(watches)],
      });
    };

    expect(
      unwatched(withWatches([watch(SetupHealthRecordKind.Host, WEB)])),
    ).toEqual([API_HOST]);
    expect(
      unwatched(
        withWatches([watch(SetupHealthRecordKind.Host, "", "  WEB-01 ")]),
      ),
    ).toEqual([API_HOST]);
    // Two steps, a host each: both are watched.
    expect(
      unwatched(
        withWatches([
          watch(SetupHealthRecordKind.Host, WEB),
          watch(SetupHealthRecordKind.Host, "", "api-01"),
        ]),
      ),
    ).toEqual([]);
    // A value that names no host of the project watches none.
    expect(
      unwatched(withWatches([watch(SetupHealthRecordKind.Host, "", "web-02")])),
    ).toEqual([WEB, API_HOST]);
    // A cluster is named by its identifier, never by its name.
    expect(
      unwatched(
        facts({
          fleet: fleetOf([PRODUCTION]),
          monitors: [
            watching([
              watch(SetupHealthRecordKind.KubernetesCluster, "", "Production"),
            ]),
          ],
        }),
      ),
    ).toEqual([CLUSTER]);
    expect(
      unwatched(
        facts({
          fleet: fleetOf([PRODUCTION]),
          monitors: [
            watching([
              watch(SetupHealthRecordKind.KubernetesCluster, "", "prod-eks"),
            ]),
          ],
        }),
      ),
    ).toEqual([]);
  });

  test("a fleet monitor, whose step names no resource, watches every resource of its kind and no other", () => {
    expect(
      unwatched(
        facts({
          fleet: fleetOf([WEB_HOST, API, PRODUCTION, DOCKER_HOST]),
          monitors: [watching([watch(SetupHealthRecordKind.Host)])],
        }),
      ),
    ).toEqual([CLUSTER, DOCKER]);
    expect(
      unwatched(
        facts({
          fleet: fleetOf([WEB_HOST, API, PRODUCTION, DOCKER_HOST]),
          monitors: [
            watching([
              watch(SetupHealthRecordKind.KubernetesCluster),
              watch(SetupHealthRecordKind.DockerHost),
            ]),
          ],
        }),
      ),
    ).toEqual([WEB, API_HOST]);
    // Spaces alone name nothing: still the whole fleet.
    expect(
      unwatched(
        facts({
          fleet: fleetOf([WEB_HOST, API]),
          monitors: [watching([watch(SetupHealthRecordKind.Host, "", "   ")])],
        }),
      ),
    ).toEqual([]);
  });

  test("a monitor turned off watches nothing, and a monitor of anything else watches no host", () => {
    expect(
      unwatched(
        facts({
          fleet: fleetOf([WEB_HOST]),
          monitors: [
            watching([watch(SetupHealthRecordKind.Host, WEB)], {
              isTurnedOff: true,
            }),
          ],
        }),
      ),
    ).toEqual([WEB]);
    // A logs or website monitor has no watches.
    expect(
      unwatched(
        facts({
          fleet: fleetOf([WEB_HOST]),
          monitors: [
            monitorFact({ isTelemetryMonitor: true }),
            monitorFact({ id: CHECKOUT }),
          ],
        }),
      ),
    ).toEqual([WEB]);
    // A Docker monitor of the Docker host web-01 does not watch the host web-01.
    expect(
      unwatched(
        facts({
          fleet: fleetOf([WEB_HOST]),
          monitors: [
            watching([watch(SetupHealthRecordKind.DockerHost, "", "web-01")]),
          ],
        }),
      ),
    ).toEqual([WEB]);
    // Nor does a host monitor bound to another host's id.
    expect(
      unwatched(
        facts({
          fleet: fleetOf([WEB_HOST]),
          monitors: [watching([watch(SetupHealthRecordKind.Host, API_HOST)])],
        }),
      ),
    ).toEqual([WEB]);
  });

  test("one that stopped reporting is said to have stopped, not to be unwatched; with no fleet read, nothing is said", () => {
    const findings: Array<SetupHealthFinding> = getSetupHealthFindings(
      facts({ fleet: fleetOf([{ ...WEB_HOST, isDisconnected: true }]) }),
    );

    expect(
      findings.map((finding: SetupHealthFinding): SetupHealthCheck => {
        return finding.check;
      }),
    ).toEqual([SetupHealthCheck.HostDisconnected]);
    expect(getResourceNotWatchedFindings(facts())).toEqual([]);
    expect(
      getResourceNotWatchedFindings(facts({ fleet: fleetOf([]) })),
    ).toEqual([]);
    // A resource with no id is never a finding: nothing could open it.
    expect(
      getResourceNotWatchedFindings(
        facts({ fleet: fleetOf([{ ...WEB_HOST, id: "" }]) }),
      ),
    ).toEqual([]);
  });

  test("a resource read without its value is watched only by a step bound to its id; one with no name is named by its value", () => {
    const withoutValue: SetupHealthCollectorResourceFact = {
      ...WEB_HOST,
      identifier: null,
    };

    expect(
      unwatched(
        facts({
          fleet: fleetOf([withoutValue]),
          monitors: [
            watching([watch(SetupHealthRecordKind.Host, "", "web-01")]),
          ],
        }),
      ),
    ).toEqual([WEB]);
    expect(
      unwatched(
        facts({
          fleet: fleetOf([withoutValue]),
          monitors: [watching([watch(SetupHealthRecordKind.Host, WEB)])],
        }),
      ),
    ).toEqual([]);

    const unnamed: Array<SetupHealthFinding> = getResourceNotWatchedFindings(
      facts({ fleet: fleetOf([{ ...WEB_HOST, name: "" }]) }),
    );

    expect(unnamed[0]!.sentence).toBe(
      "Host web-01 reports to OneUptime, but no monitor alerts on it.",
    );
    expect(unnamed[0]!.record.name).toBe("web-01");
  });

  test("each is dismissed on its own: a host left unwatched on purpose hides itself alone, and a new one is still said", () => {
    const findings: Array<SetupHealthFinding> = getSetupHealthFindings(
      facts({ fleet: fleetOf([WEB_HOST, API]) }),
    );
    const web: SetupHealthFinding = findings.find(
      (finding: SetupHealthFinding): boolean => {
        return finding.record.id === WEB;
      },
    )!;
    const dismissal: SetupHealthDismissal = {
      id: "12553000-0000-4000-8000-0000000000d1",
      recommendationId: getSetupHealthDismissalId(web),
      resourceType: web.record.kind,
      resourceId: web.record.id,
      reason: "A build box: its charts are enough.",
      dismissedByName: "Ana Lopez",
      dismissedAt: NOW,
    };

    expect(getSetupHealthDismissalId(web)).toBe("host_not_watched");

    const applied: ReturnType<typeof applySetupHealthDismissals> =
      applySetupHealthDismissals(findings, [dismissal]);

    expect(
      applied.findings.map((finding: SetupHealthFinding): string => {
        return finding.record.id;
      }),
    ).toEqual([API_HOST]);
    expect(applied.dismissed).toHaveLength(1);
    expect(applied.dismissed[0]!.finding.record.id).toBe(WEB);
  });

  test("a reader is told only of the hosts, clusters and Docker hosts they may read", () => {
    const findings: Array<SetupHealthFinding> = getSetupHealthFindings(
      facts({ fleet: fleetOf([WEB_HOST, PRODUCTION, DOCKER_HOST]) }),
    );
    const readable: SetupHealthReadable = {
      monitorIds: new Set<string>(),
      policyIds: new Set<string>(),
      scheduleIds: new Set<string>(),
      statusPageIds: new Set<string>(),
      ingestionKeyIds: new Set<string>(),
      canReadResponders: true,
    };

    expect(redactSetupHealthFindings(findings, readable)).toEqual([]);
    expect(
      redactSetupHealthFindings(findings, {
        ...readable,
        hostIds: new Set<string>([WEB]),
        dockerHostIds: new Set<string>([DOCKER]),
      }).map((finding: SetupHealthFinding): SetupHealthCheck => {
        return finding.check;
      }),
    ).toEqual([
      SetupHealthCheck.HostNotWatched,
      SetupHealthCheck.DockerHostNotWatched,
    ]);
  });

  test("listed after what is worth fixing, each host before the telemetry no monitor alerts on", () => {
    for (const check of NOT_WATCHED_CHECKS) {
      expect(SETUP_HEALTH_CHECK_ORDER.indexOf(check)).toBeGreaterThan(-1);
      expect(SETUP_HEALTH_CHECK_ORDER.indexOf(check)).toBeLessThan(
        SETUP_HEALTH_CHECK_ORDER.indexOf(SetupHealthCheck.TelemetryNotWatched),
      );
    }

    const findings: Array<SetupHealthFinding> = getSetupHealthFindings(
      facts({
        telemetry: { receivesTelemetry: true },
        fleet: fleetOf([{ ...API, isDisconnected: true }, WEB_HOST]),
      }),
    );

    expect(
      findings.map((finding: SetupHealthFinding): SetupHealthCheck => {
        return finding.check;
      }),
    ).toEqual([
      SetupHealthCheck.HostDisconnected,
      SetupHealthCheck.HostNotWatched,
      SetupHealthCheck.TelemetryNotWatched,
    ]);
  });

  test("whether one step watches a resource, on its own", () => {
    const cases: Array<{
      watch: SetupHealthMonitorWatch;
      resource: SetupHealthCollectorResourceFact;
      covers: boolean;
    }> = [
      // The whole fleet of its kind.
      {
        watch: watch(SetupHealthRecordKind.Host),
        resource: WEB_HOST,
        covers: true,
      },
      // Another kind's fleet.
      {
        watch: watch(SetupHealthRecordKind.DockerHost),
        resource: WEB_HOST,
        covers: false,
      },
      // By its id, whatever its value says.
      {
        watch: watch(SetupHealthRecordKind.Host, WEB, "old-name"),
        resource: WEB_HOST,
        covers: true,
      },
      // By its value, case and spaces aside.
      {
        watch: watch(SetupHealthRecordKind.Host, "", " Web-01"),
        resource: WEB_HOST,
        covers: true,
      },
      {
        watch: watch(SetupHealthRecordKind.Host, API_HOST),
        resource: WEB_HOST,
        covers: false,
      },
      {
        watch: watch(SetupHealthRecordKind.Host, "", "web-02"),
        resource: WEB_HOST,
        covers: false,
      },
      {
        watch: watch(SetupHealthRecordKind.Host, "", "web-01"),
        resource: { ...WEB_HOST, identifier: undefined },
        covers: false,
      },
    ];

    for (const item of cases) {
      expect({
        ...item,
        covers: doesSetupHealthWatchCover({
          watch: item.watch,
          resource: item.resource,
        }),
      }).toEqual(item);
    }
  });
});

describe("dashboard and form custom domains (#13012)", () => {
  const DASHBOARD_ID: string = "13012000-0000-4000-8000-0000000000d1";
  const DASHBOARD_DOMAIN_ID: string = "13012000-0000-4000-8000-0000000000d2";
  const FORM_ID: string = "13012000-0000-4000-8000-0000000000f1";
  const FORM_DOMAIN_ID: string = "13012000-0000-4000-8000-0000000000f2";

  test("flags expired, failed, and unverified custom domains for dashboards and forms while ignoring healthy or uploaded certificates", () => {
    const findings: Array<SetupHealthFinding> = getSetupHealthFindings(
      facts({
        dashboardDomains: [
          {
            id: DASHBOARD_DOMAIN_ID,
            fullDomain: "dash.acme.com",
            dashboardId: DASHBOARD_ID,
            dashboardName: "Executive Overview",
            isCnameVerified: true,
            createdAt: "2026-10-01T00:00:00.000Z",
            isCustomCertificate: false,
            certificate: {
              expiresAt: "2026-11-01T00:00:00.000Z",
              hasOrderFailed: true,
            },
          },
          {
            id: "13012000-0000-4000-8000-0000000000d3",
            fullDomain: "unverified-dash.acme.com",
            dashboardId: DASHBOARD_ID,
            dashboardName: "Executive Overview",
            isCnameVerified: false,
            createdAt: "2026-10-01T00:00:00.000Z",
          },
          {
            id: "13012000-0000-4000-8000-0000000000d4",
            fullDomain: "healthy-dash.acme.com",
            dashboardId: DASHBOARD_ID,
            dashboardName: "Executive Overview",
            isCnameVerified: true,
            createdAt: "2026-10-01T00:00:00.000Z",
            certificate: {
              expiresAt: "2027-02-01T00:00:00.000Z",
              hasOrderFailed: false,
            },
          },
          {
            id: "13012000-0000-4000-8000-0000000000d5",
            fullDomain: "uploaded-dash.acme.com",
            dashboardId: DASHBOARD_ID,
            dashboardName: "Executive Overview",
            isCnameVerified: true,
            createdAt: "2026-10-01T00:00:00.000Z",
            isCustomCertificate: true,
            certificate: {
              expiresAt: "2026-10-02T00:00:00.000Z",
              hasOrderFailed: true,
            },
          },
        ],
        formDomains: [
          {
            id: FORM_DOMAIN_ID,
            fullDomain: "intake.acme.com",
            formId: FORM_ID,
            formName: "Incident Intake",
            isCnameVerified: true,
            createdAt: "2026-10-01T00:00:00.000Z",
            isCustomCertificate: false,
            certificate: {
              expiresAt: null,
              hasOrderFailed: true,
            },
          },
          {
            id: "13012000-0000-4000-8000-0000000000f3",
            fullDomain: "unverified-form.acme.com",
            formId: FORM_ID,
            formName: "Incident Intake",
            isCnameVerified: false,
            createdAt: "2026-10-01T00:00:00.000Z",
          },
        ],
      }),
    );

    expect(
      findings.map((finding: SetupHealthFinding) => {
        return {
          check: finding.check,
          reason: finding.reason,
          level: finding.level,
          record: finding.record,
          related: finding.related,
          fix: finding.fix,
          fixRecordId: finding.fixRecordId,
          sentence: finding.sentence,
        };
      }),
    ).toEqual([
      {
        check: SetupHealthCheck.DashboardDomainNotVerified,
        reason: "",
        level: SetupHealthLevel.WorthFixing,
        record: {
          kind: SetupHealthRecordKind.DashboardDomain,
          id: "13012000-0000-4000-8000-0000000000d3",
          name: "unverified-dash.acme.com",
        },
        related: [
          {
            kind: SetupHealthRecordKind.Dashboard,
            id: DASHBOARD_ID,
            name: "Executive Overview",
          },
        ],
        fix: SetupHealthFix.DashboardDomains,
        fixRecordId: DASHBOARD_ID,
        sentence:
          "unverified-dash.acme.com doesn't open dashboard Executive Overview yet: its CNAME record isn't verified.",
      },
      {
        check: SetupHealthCheck.DashboardDomainCertificateFailed,
        reason: SetupHealthCertificateReason.Expired,
        level: SetupHealthLevel.WorthFixing,
        record: {
          kind: SetupHealthRecordKind.DashboardDomain,
          id: DASHBOARD_DOMAIN_ID,
          name: "dash.acme.com",
        },
        related: [
          {
            kind: SetupHealthRecordKind.Dashboard,
            id: DASHBOARD_ID,
            name: "Executive Overview",
          },
        ],
        fix: SetupHealthFix.DashboardDomains,
        fixRecordId: DASHBOARD_ID,
        sentence:
          "dash.acme.com doesn't open dashboard Executive Overview over HTTPS: its SSL certificate expired and couldn't be renewed.",
      },
      {
        check: SetupHealthCheck.FormDomainNotVerified,
        reason: "",
        level: SetupHealthLevel.WorthFixing,
        record: {
          kind: SetupHealthRecordKind.FormDomain,
          id: "13012000-0000-4000-8000-0000000000f3",
          name: "unverified-form.acme.com",
        },
        related: [
          {
            kind: SetupHealthRecordKind.Form,
            id: FORM_ID,
            name: "Incident Intake",
          },
        ],
        fix: SetupHealthFix.FormDomains,
        fixRecordId: FORM_ID,
        sentence:
          "unverified-form.acme.com doesn't open form Incident Intake yet: its CNAME record isn't verified.",
      },
      {
        check: SetupHealthCheck.FormDomainCertificateFailed,
        reason: SetupHealthCertificateReason.NotIssued,
        level: SetupHealthLevel.WorthFixing,
        record: {
          kind: SetupHealthRecordKind.FormDomain,
          id: FORM_DOMAIN_ID,
          name: "intake.acme.com",
        },
        related: [
          {
            kind: SetupHealthRecordKind.Form,
            id: FORM_ID,
            name: "Incident Intake",
          },
        ],
        fix: SetupHealthFix.FormDomains,
        fixRecordId: FORM_ID,
        sentence:
          "intake.acme.com doesn't open form Incident Intake over HTTPS yet: its free SSL certificate couldn't be issued.",
      },
    ]);

    // Readability follows the parent dashboard or form.
    const visibleToDashboardReader: Array<SetupHealthFinding> =
      redactSetupHealthFindings(findings, {
        monitorIds: new Set<string>(),
        policyIds: new Set<string>(),
        scheduleIds: new Set<string>(),
        statusPageIds: new Set<string>(),
        dashboardIds: new Set<string>([DASHBOARD_ID]),
        formIds: new Set<string>(),
        ingestionKeyIds: new Set<string>(),
        canReadResponders: false,
      });

    expect(
      visibleToDashboardReader.map((finding: SetupHealthFinding) => {
        return finding.check;
      }),
    ).toEqual([
      SetupHealthCheck.DashboardDomainNotVerified,
      SetupHealthCheck.DashboardDomainCertificateFailed,
    ]);

    expect(
      doesSetupHealthFindingConcernRecord(findings[1]!, {
        kind: SetupHealthRecordKind.Dashboard,
        id: DASHBOARD_ID,
      }),
    ).toBe(true);
    expect(
      doesSetupHealthFindingConcernRecord(findings[3]!, {
        kind: SetupHealthRecordKind.Form,
        id: FORM_ID,
      }),
    ).toBe(true);
  });

  /*
   * #13241: a dashboard's or form's uploaded certificate, by when it expires -
   * worth fixing from 30 days before, and once expired, with the day in the
   * reader's way, just as for a status page's custom domain (#12972).
   */
  describe("a dashboard's uploaded certificate (#13241)", () => {
    const verifiedDashboard: (
      overrides: Partial<SetupHealthDashboardDomainFact>,
    ) => SetupHealthDashboardDomainFact = (
      overrides: Partial<SetupHealthDashboardDomainFact>,
    ): SetupHealthDashboardDomainFact => {
      return {
        id: DASHBOARD_DOMAIN_ID,
        fullDomain: "dash.acme.com",
        dashboardId: DASHBOARD_ID,
        dashboardName: "Executive Overview",
        isCnameVerified: true,
        createdAt: daysAgo(10),
        isCustomCertificate: true,
        certificate: null,
        ...overrides,
      };
    };

    function findingsForDashboard(
      domain: SetupHealthDashboardDomainFact,
    ): Array<SetupHealthFinding> {
      return getSetupHealthFindings(facts({ dashboardDomains: [domain] }));
    }

    test("an uploaded certificate that expires in 20 days is worth fixing, with the day it does", () => {
      const expiresAt: string = daysAgo(-20);
      const findings: Array<SetupHealthFinding> = findingsForDashboard(
        verifiedDashboard({
          uploadedCertificateExpiresAt: expiresAt,
        }),
      );

      expect(findings).toHaveLength(1);
      expect(findings[0]).toMatchObject({
        check: SetupHealthCheck.DashboardDomainCertificateFailed,
        level: SetupHealthLevel.WorthFixing,
        reason: SetupHealthCertificateReason.UploadedExpiring,
        record: {
          kind: SetupHealthRecordKind.DashboardDomain,
          id: DASHBOARD_DOMAIN_ID,
          name: "dash.acme.com",
        },
        related: [
          {
            kind: SetupHealthRecordKind.Dashboard,
            id: DASHBOARD_ID,
            name: "Executive Overview",
          },
        ],
        fix: SetupHealthFix.DashboardDomains,
        fixRecordId: DASHBOARD_ID,
        startsAt: expiresAt,
      });
      expect(findings[0]!.sentence).toBe(
        `The SSL certificate uploaded for dash.acme.com expires on ${formatEnglishTime(expiresAt)}. Upload a renewed certificate before then, or dashboard Executive Overview stops opening over HTTPS on it.`,
      );
    });

    test("an uploaded certificate that expires within 7 days is worth fixing with UploadedExpiring", () => {
      const expiresAt: string = daysAgo(-5);
      const findings: Array<SetupHealthFinding> = findingsForDashboard(
        verifiedDashboard({
          uploadedCertificateExpiresAt: expiresAt,
        }),
      );

      expect(findings).toHaveLength(1);
      expect(findings[0]).toMatchObject({
        check: SetupHealthCheck.DashboardDomainCertificateFailed,
        reason: SetupHealthCertificateReason.UploadedExpiring,
        startsAt: expiresAt,
      });
    });

    test("an uploaded certificate that has expired says so, and to upload a renewed one", () => {
      const expiresAt: string = daysAgo(1);
      const findings: Array<SetupHealthFinding> = findingsForDashboard(
        verifiedDashboard({
          uploadedCertificateExpiresAt: expiresAt,
        }),
      );

      expect(findings).toHaveLength(1);
      expect(findings[0]).toMatchObject({
        check: SetupHealthCheck.DashboardDomainCertificateFailed,
        level: SetupHealthLevel.WorthFixing,
        reason: SetupHealthCertificateReason.UploadedExpired,
        fix: SetupHealthFix.DashboardDomains,
        fixRecordId: DASHBOARD_ID,
        startsAt: expiresAt,
      });
      expect(findings[0]!.sentence).toBe(
        `dash.acme.com doesn't open dashboard Executive Overview over HTTPS: the SSL certificate uploaded for it expired on ${formatEnglishTime(expiresAt)}. Upload a renewed certificate.`,
      );
    });

    test.each([
      ["with 40 days left", daysAgo(-40)],
      ["whose expiry could not be read", null],
      ["from before its expiry was kept", undefined],
      ["with an invalid expiry date string", "not-a-date"],
    ])(
      "an uploaded certificate %s is no finding",
      (_name: string, expiresAt: string | null | undefined) => {
        expect(
          findingsForDashboard(
            verifiedDashboard({
              uploadedCertificateExpiresAt: expiresAt,
            }),
          ),
        ).toEqual([]);
      },
    );

    test("a non-uploaded ACME domain ignores uploadedCertificateExpiresAt", () => {
      expect(
        findingsForDashboard(
          verifiedDashboard({
            isCustomCertificate: false,
            uploadedCertificateExpiresAt: daysAgo(1),
            certificate: { expiresAt: daysAgo(-60), hasOrderFailed: false },
          }),
        ),
      ).toEqual([]);
    });

    test("an unverified dashboard domain's uploaded certificate is no finding: the CNAME record comes first", () => {
      expect(
        findingsForDashboard(
          verifiedDashboard({
            isCnameVerified: false,
            uploadedCertificateExpiresAt: daysAgo(-3),
          }),
        ).map((finding: SetupHealthFinding): SetupHealthCheck => {
          return finding.check;
        }),
      ).toEqual([SetupHealthCheck.DashboardDomainNotVerified]);
    });
  });

  describe("a form's uploaded certificate (#13241)", () => {
    const verifiedForm: (
      overrides: Partial<SetupHealthFormDomainFact>,
    ) => SetupHealthFormDomainFact = (
      overrides: Partial<SetupHealthFormDomainFact>,
    ): SetupHealthFormDomainFact => {
      return {
        id: FORM_DOMAIN_ID,
        fullDomain: "intake.acme.com",
        formId: FORM_ID,
        formName: "Incident Intake",
        isCnameVerified: true,
        createdAt: daysAgo(10),
        isCustomCertificate: true,
        certificate: null,
        ...overrides,
      };
    };

    function findingsForForm(
      domain: SetupHealthFormDomainFact,
    ): Array<SetupHealthFinding> {
      return getSetupHealthFindings(facts({ formDomains: [domain] }));
    }

    test("an uploaded certificate that expires in 20 days is worth fixing, with the day it does", () => {
      const expiresAt: string = daysAgo(-20);
      const findings: Array<SetupHealthFinding> = findingsForForm(
        verifiedForm({
          uploadedCertificateExpiresAt: expiresAt,
        }),
      );

      expect(findings).toHaveLength(1);
      expect(findings[0]).toMatchObject({
        check: SetupHealthCheck.FormDomainCertificateFailed,
        level: SetupHealthLevel.WorthFixing,
        reason: SetupHealthCertificateReason.UploadedExpiring,
        record: {
          kind: SetupHealthRecordKind.FormDomain,
          id: FORM_DOMAIN_ID,
          name: "intake.acme.com",
        },
        related: [
          {
            kind: SetupHealthRecordKind.Form,
            id: FORM_ID,
            name: "Incident Intake",
          },
        ],
        fix: SetupHealthFix.FormDomains,
        fixRecordId: FORM_ID,
        startsAt: expiresAt,
      });
      expect(findings[0]!.sentence).toBe(
        `The SSL certificate uploaded for intake.acme.com expires on ${formatEnglishTime(expiresAt)}. Upload a renewed certificate before then, or form Incident Intake stops opening over HTTPS on it.`,
      );
    });

    test("an uploaded certificate that expires within 7 days is worth fixing with UploadedExpiring", () => {
      const expiresAt: string = daysAgo(-5);
      const findings: Array<SetupHealthFinding> = findingsForForm(
        verifiedForm({
          uploadedCertificateExpiresAt: expiresAt,
        }),
      );

      expect(findings).toHaveLength(1);
      expect(findings[0]).toMatchObject({
        check: SetupHealthCheck.FormDomainCertificateFailed,
        reason: SetupHealthCertificateReason.UploadedExpiring,
        startsAt: expiresAt,
      });
    });

    test("an uploaded certificate that has expired says so, and to upload a renewed one", () => {
      const expiresAt: string = daysAgo(1);
      const findings: Array<SetupHealthFinding> = findingsForForm(
        verifiedForm({
          uploadedCertificateExpiresAt: expiresAt,
        }),
      );

      expect(findings).toHaveLength(1);
      expect(findings[0]).toMatchObject({
        check: SetupHealthCheck.FormDomainCertificateFailed,
        level: SetupHealthLevel.WorthFixing,
        reason: SetupHealthCertificateReason.UploadedExpired,
        fix: SetupHealthFix.FormDomains,
        fixRecordId: FORM_ID,
        startsAt: expiresAt,
      });
      expect(findings[0]!.sentence).toBe(
        `intake.acme.com doesn't open form Incident Intake over HTTPS: the SSL certificate uploaded for it expired on ${formatEnglishTime(expiresAt)}. Upload a renewed certificate.`,
      );
    });

    test.each([
      ["with 40 days left", daysAgo(-40)],
      ["whose expiry could not be read", null],
      ["from before its expiry was kept", undefined],
      ["with an invalid expiry date string", "not-a-date"],
    ])(
      "an uploaded certificate %s is no finding",
      (_name: string, expiresAt: string | null | undefined) => {
        expect(
          findingsForForm(
            verifiedForm({
              uploadedCertificateExpiresAt: expiresAt,
            }),
          ),
        ).toEqual([]);
      },
    );

    test("a non-uploaded ACME domain ignores uploadedCertificateExpiresAt", () => {
      expect(
        findingsForForm(
          verifiedForm({
            isCustomCertificate: false,
            uploadedCertificateExpiresAt: daysAgo(1),
            certificate: { expiresAt: daysAgo(-60), hasOrderFailed: false },
          }),
        ),
      ).toEqual([]);
    });

    test("an unverified form domain's uploaded certificate is no finding: the CNAME record comes first", () => {
      expect(
        findingsForForm(
          verifiedForm({
            isCnameVerified: false,
            uploadedCertificateExpiresAt: daysAgo(-3),
          }),
        ).map((finding: SetupHealthFinding): SetupHealthCheck => {
          return finding.check;
        }),
      ).toEqual([SetupHealthCheck.FormDomainNotVerified]);
    });
  });

  test("mixed project with status page, dashboard, and form uploaded certificates preserves ordering, counts, placeholders, and readability (#13241)", () => {
    const expiringSoon: string = daysAgo(-15);
    const expiredYesterday: string = daysAgo(1);
    const findings: Array<SetupHealthFinding> = getSetupHealthFindings(
      facts({
        statusPageDomains: [
          {
            id: DOMAIN,
            fullDomain: "status.acme.com",
            statusPageId: STATUS_PAGE,
            statusPageName: "Acme Status",
            isCnameVerified: true,
            createdAt: daysAgo(30),
            isCustomCertificate: true,
            uploadedCertificateExpiresAt: expiringSoon,
            certificate: null,
          },
        ],
        dashboardDomains: [
          {
            id: "13241000-0000-4000-8000-0000000000d2",
            fullDomain: "z-dash.acme.com",
            dashboardId: DASHBOARD_ID,
            dashboardName: "Executive Overview",
            isCnameVerified: true,
            createdAt: daysAgo(30),
            isCustomCertificate: true,
            uploadedCertificateExpiresAt: expiringSoon,
            certificate: null,
          },
          {
            id: "13241000-0000-4000-8000-0000000000d1",
            fullDomain: "a-dash.acme.com",
            dashboardId: DASHBOARD_ID,
            dashboardName: "Executive Overview",
            isCnameVerified: true,
            createdAt: daysAgo(30),
            isCustomCertificate: true,
            uploadedCertificateExpiresAt: expiredYesterday,
            certificate: null,
          },
        ],
        formDomains: [
          {
            id: "13241000-0000-4000-8000-0000000000f2",
            fullDomain: "z-form.acme.com",
            formId: FORM_ID,
            formName: "Incident Intake",
            isCnameVerified: true,
            createdAt: daysAgo(30),
            isCustomCertificate: true,
            uploadedCertificateExpiresAt: expiringSoon,
            certificate: null,
          },
          {
            id: "13241000-0000-4000-8000-0000000000f1",
            fullDomain: "a-form.acme.com",
            formId: FORM_ID,
            formName: "Incident Intake",
            isCnameVerified: true,
            createdAt: daysAgo(30),
            isCustomCertificate: true,
            uploadedCertificateExpiresAt: expiredYesterday,
            certificate: null,
          },
        ],
      }),
    );

    expect(
      findings.map((finding: SetupHealthFinding): string => {
        return `${finding.check}:${finding.record.name}:${finding.reason}`;
      }),
    ).toEqual([
      `${SetupHealthCheck.StatusPageDomainCertificateFailed}:status.acme.com:${SetupHealthCertificateReason.UploadedExpiring}`,
      `${SetupHealthCheck.DashboardDomainCertificateFailed}:a-dash.acme.com:${SetupHealthCertificateReason.UploadedExpired}`,
      `${SetupHealthCheck.DashboardDomainCertificateFailed}:z-dash.acme.com:${SetupHealthCertificateReason.UploadedExpiring}`,
      `${SetupHealthCheck.FormDomainCertificateFailed}:a-form.acme.com:${SetupHealthCertificateReason.UploadedExpired}`,
      `${SetupHealthCheck.FormDomainCertificateFailed}:z-form.acme.com:${SetupHealthCertificateReason.UploadedExpiring}`,
    ]);

    expect(getSetupHealthCounts(findings)).toEqual({
      pagesWillNotArrive: 0,
      worthFixing: 5,
      suggestion: 0,
      needsALook: 5,
    });

    for (const finding of findings) {
      for (const placeholder of getTemplatePlaceholders(finding.words)) {
        expect(finding.values[placeholder]).toBeTruthy();
      }
      expect(finding.sentence).not.toContain("{{");
      expect(finding.startsAt).toBeTruthy();
    }

    const formOnlyReader: Array<SetupHealthFinding> = redactSetupHealthFindings(
      findings,
      {
        monitorIds: new Set<string>(),
        policyIds: new Set<string>(),
        scheduleIds: new Set<string>(),
        statusPageIds: new Set<string>(),
        dashboardIds: new Set<string>(),
        formIds: new Set<string>([FORM_ID]),
        ingestionKeyIds: new Set<string>(),
        canReadResponders: false,
      },
    );

    expect(
      formOnlyReader.map((finding: SetupHealthFinding): string => {
        return finding.record.name;
      }),
    ).toEqual(["a-form.acme.com", "z-form.acme.com"]);
  });
});
