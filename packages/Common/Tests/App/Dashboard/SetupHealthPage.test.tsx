/** @timezone UTC */

import "@testing-library/jest-dom";
import {
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { createInstance, i18n } from "i18next";
import type { SpyInstance } from "jest-mock";
import React from "react";
import { I18nextProvider, initReactI18next } from "react-i18next";
import { MemoryRouter } from "react-router-dom";
import englishLocale from "../../../../App/FeatureSet/Dashboard/src/Locales/en.json";
import germanLocale from "../../../../App/FeatureSet/Dashboard/src/Locales/de.json";
import persianLocale from "../../../../App/FeatureSet/Dashboard/src/Locales/fa.json";
import SetupHealthApi, {
  getSetupHealthSummaryUrl,
  getSetupHealthUrl,
  isSetupHealthAnswer,
  isSetupHealthSummary,
} from "../../../../App/FeatureSet/Dashboard/src/Components/SetupHealth/SetupHealthApi";
import SetupHealthView from "../../../../App/FeatureSet/Dashboard/src/Components/SetupHealth/SetupHealthView";
import {
  CHECK_ICONS,
  LEVEL_LOOK,
  RECORD_ICONS,
  VERDICT_LOOK,
  getSetupHealthFindingIcon,
} from "../../../../App/FeatureSet/Dashboard/src/Components/SetupHealth/SetupHealthLook";
import {
  FINDINGS_SHOWN_PER_CHECK,
  LEVEL_WORDS,
  RELATED_RECORDS_SHOWN,
  SETUP_HEALTH_AFFECTS,
  SETUP_HEALTH_VERDICT_WORDS,
  SETUP_HEALTH_WORDS_PAGE,
  SetupHealthSentenceValues,
  SetupHealthVerdict,
  SetupHealthVerdictKind,
  getSetupHealthFixLink,
  getSetupHealthRecordRoute,
  getSetupHealthSentence,
  getSetupHealthSentenceValues,
  getSetupHealthVerdict,
  groupSetupHealthFindings,
  translateSetupHealthVerdictText,
} from "../../../../App/FeatureSet/Dashboard/src/Components/SetupHealth/SetupHealthWords";
import { SETUP_HEALTH_HOME_WORDS } from "../../../../App/FeatureSet/Dashboard/src/Components/SetupHealth/SetupHealthHomeWords";
import { getHomeBreadcrumbs } from "../../../../App/FeatureSet/Dashboard/src/Utils/Breadcrumbs/HomeBreadcrumbs";
import { getPageSearchAreas } from "../../../../App/FeatureSet/Dashboard/src/Components/CommandPalette/PageSearchIndex";
import PageMap from "../../../../App/FeatureSet/Dashboard/src/Utils/PageMap";
import RouteMap, {
  HomeRoutePath,
  RouteUtil,
} from "../../../../App/FeatureSet/Dashboard/src/Utils/RouteMap";
import { ProductEventName } from "../../../Types/Analytics/ProductEvent";
import Route from "../../../Types/API/Route";
import IconProp from "../../../Types/Icon/IconProp";
import ObjectID from "../../../Types/ObjectID";
import { OnCallPageChannel } from "../../../Types/OnCallDutyPolicy/OnCallPageChannel";
import Permission from "../../../Types/Permission";
import RecommendationType from "../../../Types/Recommendation/RecommendationType";
import {
  SETUP_HEALTH_WORDS,
  SetupHealthAnswer,
  SetupHealthCertificateReason,
  SetupHealthCheck,
  SetupHealthEventKind,
  SETUP_HEALTH_LEVEL_ORDER,
  SetupHealthFinding,
  SetupHealthFix,
  SetupHealthLevel,
  SetupHealthReadable,
  SetupHealthOwnerSubject,
  SetupHealthRecord,
  SetupHealthRecordKind,
  SetupHealthResponderReason,
  SetupHealthScheduleReason,
  getSetupHealthCounts,
  makeSetupHealthFinding,
  redactSetupHealthFindings,
} from "../../../Types/SetupHealth/SetupHealth";
import WorkspaceType from "../../../Types/Workspace/WorkspaceType";
import { WhoIsToldServerChannel } from "../../../Types/Monitor/WhoIsTold";
import PermissionUtil from "../../../UI/Utils/Permission";
import PermissionGate from "../../../UI/Utils/PermissionGate";
import ProductEvents from "../../../UI/Utils/ProductEvents";
import {
  getGlobalTranslator,
  Translator,
} from "../../../UI/Utils/TranslateTemplate";
import User from "../../../UI/Utils/User";
import RecommendationDismissalUtil from "../../../../App/FeatureSet/Dashboard/src/Components/Recommendations/RecommendationDismissalUtil";
import { dashboardTranslator } from "../../Helpers/DashboardLocales";
import { toHeadline } from "../../../UI/Components/Table/EmptyTableMessage";
import { goTo, PROJECT_ID as SIDE_MENU_PROJECT_ID } from "./SideMenuHarness";

/*
 * SETUP HEALTH ON THE DASHBOARD (#6812, #8135): the page opens with the
 * verdict - how badly, in the colour of the worst level with findings -
 * then lists the findings by level, worst first, each with the icon of
 * what it is about, its sentence in the reader's words with the project's
 * names in bold, the records it reaches, and right under the sentence the
 * button that opens its fix; a check broken for many records is folded past
 * a few; a finding is dismissed with a reason, for everyone, and restored
 * from Dismissed; and a project with nothing wrong says so plainly.
 */

const PROJECT: string = "68125555-0000-4000-8000-000000000001";
const CHECKOUT: string = "68125555-0000-4000-8000-0000000000a1";
const PRIMARY: string = "68125555-0000-4000-8000-0000000000b1";
const ANA: string = "68125555-0000-4000-8000-0000000000c1";
const SCHEDULE: string = "68125555-0000-4000-8000-0000000000d1";
const STATUS_PAGE: string = "68125555-0000-4000-8000-0000000000e1";
const DISMISSAL: string = "68125555-0000-4000-8000-0000000000f1";
const INGESTION_KEY: string = "68125555-0000-4000-8000-0000000000f2";
const OWNER_TEAM: string = "68125555-0000-4000-8000-0000000000f3";
const NETWORK_DEVICE: string = "68125555-0000-4000-8000-0000000000f4";
const DOMAIN: string = "68125555-0000-4000-8000-0000000000e2";

const translator: Translator = getGlobalTranslator();

const DASHBOARD_LANGUAGES_BUT_ENGLISH: Array<string> = [
  "de",
  "fr",
  "es",
  "it",
  "pt",
  "nl",
  "da",
  "no",
  "sv",
  "ru",
  "ja",
  "ko",
  "zh-CN",
  "zh-TW",
  "hi",
  "fa",
  "ar",
];

function monitorFinding(index: number): SetupHealthFinding {
  return makeSetupHealthFinding({
    check: SetupHealthCheck.MonitorPagesNobody,
    level: SetupHealthLevel.WorthFixing,
    subject: SetupHealthEventKind.Incident,
    record: {
      kind: SetupHealthRecordKind.Monitor,
      id: `68125555-1111-4000-8000-${index.toString().padStart(12, "0")}`,
      name: `Monitor ${index}`,
    },
    fix: SetupHealthFix.IncidentOnCallRules,
    words: SETUP_HEALTH_WORDS.monitorPagesNobody.incident,
    values: { monitor: `Monitor ${index}` },
  });
}

const POLICY_FINDING: SetupHealthFinding = makeSetupHealthFinding({
  check: SetupHealthCheck.PolicyHasNoEscalationRules,
  level: SetupHealthLevel.PagesWillNotArrive,
  record: {
    kind: SetupHealthRecordKind.OnCallDutyPolicy,
    id: PRIMARY,
    name: "Primary",
  },
  fix: SetupHealthFix.OnCallPolicy,
  fixRecordId: PRIMARY,
  words: SETUP_HEALTH_WORDS.policyHasNoEscalationRules,
  values: { policy: "Primary" },
});

const SERVER_FINDING: SetupHealthFinding = makeSetupHealthFinding({
  check: SetupHealthCheck.ServerCannotSend,
  level: SetupHealthLevel.PagesWillNotArrive,
  subject: WhoIsToldServerChannel.Email,
  record: { kind: SetupHealthRecordKind.Project, id: PROJECT, name: "" },
  fix: SetupHealthFix.ServerSettings,
  words: SETUP_HEALTH_WORDS.serverCannotSend.Email,
});

const OWNER_FINDING: SetupHealthFinding = makeSetupHealthFinding({
  check: SetupHealthCheck.OneOwner,
  level: SetupHealthLevel.Suggestion,
  record: { kind: SetupHealthRecordKind.Project, id: PROJECT, name: "" },
  fix: SetupHealthFix.ProjectOwners,
  words: SETUP_HEALTH_WORDS.oneOwner,
});

function answer(
  findings: Array<SetupHealthFinding>,
  overrides: Partial<SetupHealthAnswer> = {},
): SetupHealthAnswer {
  return {
    findings: findings,
    dismissed: [],
    counts: getSetupHealthCounts(findings),
    monitorCount: 12,
    checkedAt: new Date().toISOString(),
    ...overrides,
  };
}

describe("a finding, in the reader's words, with where to fix it", () => {
  test("the server's template, with the names as written", () => {
    expect(getSetupHealthSentence(POLICY_FINDING, translator)).toBe(
      "On-call policy Primary has no escalation rules, so it pages nobody.",
    );
  });

  test("in German and in Arabic, the names set in as written", () => {
    expect(
      getSetupHealthSentence(POLICY_FINDING, dashboardTranslator("de")),
    ).toContain("Primary");
    expect(
      getSetupHealthSentence(POLICY_FINDING, dashboardTranslator("de")),
    ).not.toBe(POLICY_FINDING.sentence);
    expect(
      getSetupHealthSentence(monitorFinding(1), dashboardTranslator("ar")),
    ).toContain("Monitor 1");
    expect(
      getSetupHealthSentence(monitorFinding(1), dashboardTranslator("ar")),
    ).not.toBe(monitorFinding(1).sentence);
  });

  test("a switched-off channel by its name in the reader's words", () => {
    const off: SetupHealthFinding = makeSetupHealthFinding({
      check: SetupHealthCheck.ChannelOff,
      level: SetupHealthLevel.PagesWillNotArrive,
      subject: OnCallPageChannel.Call,
      record: { kind: SetupHealthRecordKind.Project, id: PROJECT, name: "" },
      fix: SetupHealthFix.ProjectNotificationSettings,
      words: SETUP_HEALTH_WORDS.channelOff,
      values: { channel: "Phone call" },
    });

    expect(getSetupHealthSentence(off, translator)).toBe(
      "Phone call is off in this project, so pages that use it are not sent.",
    );
    expect(
      getSetupHealthSentence(off, dashboardTranslator("de")),
    ).not.toContain("Phone call");
  });

  test("a gap's start, and a balance, written the reader's way", () => {
    const gap: SetupHealthFinding = makeSetupHealthFinding({
      check: SetupHealthCheck.ScheduleHasNobodyOnCall,
      level: SetupHealthLevel.WorthFixing,
      reason: SetupHealthScheduleReason.GapAhead,
      record: {
        kind: SetupHealthRecordKind.OnCallDutyPolicySchedule,
        id: SCHEDULE,
        name: "Primary rota",
      },
      fix: SetupHealthFix.OnCallSchedule,
      fixRecordId: SCHEDULE,
      words: SETUP_HEALTH_WORDS.scheduleHasNobodyOnCall.gap_ahead,
      values: { schedule: "Primary rota", time: "2026-11-14 03:00 UTC" },
      startsAt: "2026-11-14T03:00:00.000Z",
    });

    const english: string = getSetupHealthSentence(gap, translator);

    expect(english).toContain("Primary rota");
    expect(english).toContain("2026");

    /*
     * Its start is startsAt in the reader's zone and words, never the
     * server's "2026-11-14 03:00 UTC". This reader is on UTC, which reads as
     * UTC (issue #8475) where it read as moment's "GMT", so the zone's name
     * no longer tells the two apart: the server's way of writing the date does.
     */
    expect(english).toContain("Nov 14, 2026, 3:00 AM UTC");
    expect(english).not.toContain("2026-11-14");

    const low: SetupHealthFinding = makeSetupHealthFinding({
      check: SetupHealthCheck.LowBalance,
      level: SetupHealthLevel.WorthFixing,
      record: { kind: SetupHealthRecordKind.Project, id: PROJECT, name: "" },
      fix: SetupHealthFix.ProjectBilling,
      words: SETUP_HEALTH_WORDS.lowBalance,
      values: { balance: "$4.20" },
      balanceInUSDCents: 420,
    });

    expect(getSetupHealthSentence(low, translator)).toContain("$4.20");
    expect(getSetupHealthSentence(low, dashboardTranslator("de"))).toContain(
      "4,20",
    );
  });

  test("a custom domain's certificate and an unused ingestion key, in every Dashboard language, the names as written (#7294, #7295)", () => {
    const findings: Array<SetupHealthFinding> = [
      ...Object.values(SetupHealthCertificateReason).map(
        (reason: SetupHealthCertificateReason): SetupHealthFinding => {
          return makeSetupHealthFinding({
            check: SetupHealthCheck.StatusPageDomainCertificateFailed,
            level: SetupHealthLevel.WorthFixing,
            reason: reason,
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
            words: SETUP_HEALTH_WORDS.statusPageDomainCertificateFailed[reason],
            values: { domain: "status.acme.com", statusPage: "Acme Status" },
          });
        },
      ),
      makeSetupHealthFinding({
        check: SetupHealthCheck.IngestionKeyNeverUsed,
        level: SetupHealthLevel.Suggestion,
        record: {
          kind: SetupHealthRecordKind.TelemetryIngestionKey,
          id: INGESTION_KEY,
          name: "Production collector",
        },
        fix: SetupHealthFix.TelemetryIngestionKey,
        fixRecordId: INGESTION_KEY,
        words: SETUP_HEALTH_WORDS.ingestionKeyNeverUsed,
        values: { key: "Production collector" },
      }),
    ];

    for (const finding of findings) {
      expect(getSetupHealthSentence(finding, translator)).toBe(
        finding.sentence,
      );

      for (const language of DASHBOARD_LANGUAGES_BUT_ENGLISH) {
        const sentence: string = getSetupHealthSentence(
          finding,
          dashboardTranslator(language),
        );

        expect({ language, translated: sentence !== finding.sentence }).toEqual(
          { language, translated: true },
        );

        for (const name of Object.values(finding.values)) {
          expect(sentence).toContain(name);
        }
      }
    }

    // The unused ingestion key, after one finding of each reason.
    const unusedKey: SetupHealthFinding = findings[findings.length - 1]!;

    expect(
      getSetupHealthFixLink({ finding: unusedKey, translator: translator })!
        .text,
    ).toBe("Open Ingestion Key");
    expect(
      getSetupHealthFixLink({
        finding: unusedKey,
        translator: dashboardTranslator("de"),
      })!.text,
    ).not.toBe("Open Ingestion Key");
  });

  test("an owner no Created email reaches, in every Dashboard language, the names as written, fixed where the card fixes it (#9371)", () => {
    const owner: (
      subject: SetupHealthOwnerSubject,
      data: {
        record: SetupHealthRecord;
        fix: SetupHealthFix;
        fixRecordId?: string;
        values: Record<string, string>;
      },
    ) => SetupHealthFinding = (
      subject: SetupHealthOwnerSubject,
      data: {
        record: SetupHealthRecord;
        fix: SetupHealthFix;
        fixRecordId?: string;
        values: Record<string, string>;
      },
    ): SetupHealthFinding => {
      return makeSetupHealthFinding({
        check: SetupHealthCheck.OwnerNotEmailed,
        level: SetupHealthLevel.WorthFixing,
        subject: subject,
        record: data.record,
        fix: data.fix,
        fixRecordId: data.fixRecordId,
        words: SETUP_HEALTH_WORDS.ownerNotEmailed[subject],
        values: data.values,
      });
    };
    const monitor: SetupHealthRecord = {
      kind: SetupHealthRecordKind.Monitor,
      id: CHECKOUT,
      name: "Checkout API",
    };
    const rule: SetupHealthRecord = {
      kind: SetupHealthRecordKind.AlertOwnerRule,
      id: "68125555-0000-4000-8000-0000000000f5",
      name: "Payments routes",
    };

    const findings: Array<SetupHealthFinding> = [
      owner(SetupHealthOwnerSubject.TeamHasNobody, {
        record: {
          kind: SetupHealthRecordKind.Team,
          id: OWNER_TEAM,
          name: "Night shift",
        },
        fix: SetupHealthFix.TeamMembers,
        fixRecordId: OWNER_TEAM,
        values: { team: "Night shift" },
      }),
      ...[
        SetupHealthOwnerSubject.CriteriaNotInProject,
        SetupHealthOwnerSubject.CriteriaTeamOfAnotherProject,
      ].map((subject: SetupHealthOwnerSubject): SetupHealthFinding => {
        return owner(subject, {
          record: monitor,
          fix: SetupHealthFix.MonitorCriteria,
          fixRecordId: CHECKOUT,
          values: { monitor: "Checkout API" },
        });
      }),
      ...[
        SetupHealthOwnerSubject.NetworkDeviceNotInProject,
        SetupHealthOwnerSubject.NetworkDeviceTeamOfAnotherProject,
      ].map((subject: SetupHealthOwnerSubject): SetupHealthFinding => {
        return owner(subject, {
          record: monitor,
          fix: SetupHealthFix.NetworkDeviceOwners,
          fixRecordId: NETWORK_DEVICE,
          values: { monitor: "Checkout API" },
        });
      }),
      ...[
        SetupHealthOwnerSubject.OwnerRuleNotInProject,
        SetupHealthOwnerSubject.OwnerRuleTeamOfAnotherProject,
      ].map((subject: SetupHealthOwnerSubject): SetupHealthFinding => {
        return owner(subject, {
          record: rule,
          fix: SetupHealthFix.AlertOwnerRules,
          values: { rule: "Payments routes" },
        });
      }),
      ...[
        SetupHealthOwnerSubject.GroupingRuleNotInProject,
        SetupHealthOwnerSubject.GroupingRuleTeamOfAnotherProject,
      ].map((subject: SetupHealthOwnerSubject): SetupHealthFinding => {
        return owner(subject, {
          record: {
            ...rule,
            kind: SetupHealthRecordKind.IncidentGroupingRule,
            name: "Payments outages",
          },
          fix: SetupHealthFix.IncidentGroupingRules,
          values: { rule: "Payments outages" },
        });
      }),
      ...[
        SetupHealthOwnerSubject.EpisodeOwnerRuleNotInProject,
        SetupHealthOwnerSubject.EpisodeOwnerRuleTeamOfAnotherProject,
      ].map((subject: SetupHealthOwnerSubject): SetupHealthFinding => {
        return owner(subject, {
          record: {
            ...rule,
            kind: SetupHealthRecordKind.IncidentEpisodeOwnerRule,
            name: "Payments episodes",
          },
          fix: SetupHealthFix.IncidentEpisodeOwnerRules,
          values: { rule: "Payments episodes" },
        });
      }),
    ];

    expect(
      findings.map((finding: SetupHealthFinding): string => {
        return finding.subject;
      }),
    ).toEqual(Object.values(SetupHealthOwnerSubject));

    for (const finding of findings) {
      expect(getSetupHealthSentence(finding, translator)).toBe(
        finding.sentence,
      );

      for (const language of DASHBOARD_LANGUAGES_BUT_ENGLISH) {
        const sentence: string = getSetupHealthSentence(
          finding,
          dashboardTranslator(language),
        );

        expect({ language, translated: sentence !== finding.sentence }).toEqual(
          { language, translated: true },
        );

        for (const name of Object.values(finding.values)) {
          expect(sentence).toContain(name);
        }
      }
    }

    // The card's own link words, in the reader's language.
    expect(
      findings.map((finding: SetupHealthFinding): string => {
        return getSetupHealthFixLink({
          finding: finding,
          translator: translator,
        })!.text;
      }),
    ).toEqual([
      "Open Team",
      "Open Criteria",
      "Open Criteria",
      "Open Network Device",
      "Open Network Device",
      "Open Owner Rules",
      "Open Owner Rules",
      "Open Grouping Rules",
      "Open Grouping Rules",
      "Open Owner Rules",
      "Open Owner Rules",
    ]);
    expect(
      getSetupHealthFixLink({
        finding: findings[0]!,
        translator: dashboardTranslator("de"),
      })!.text,
    ).toBe("Team öffnen");
  });

  test("a person with no name is someone, in the reader's words", () => {
    const nameless: SetupHealthFinding = makeSetupHealthFinding({
      check: SetupHealthCheck.ResponderCannotBePaged,
      level: SetupHealthLevel.PagesWillNotArrive,
      reason: SetupHealthResponderReason.NoVerifiedMethod,
      record: { kind: SetupHealthRecordKind.User, id: ANA, name: "" },
      fix: SetupHealthFix.OnCallReadiness,
      words: SETUP_HEALTH_WORDS.responderCannotBePaged.no_verified_method,
      values: { name: "Someone" },
    });

    expect(getSetupHealthSentence(nameless, translator)).toBe(
      "Someone has no verified notification method, so pages don't reach them.",
    );
  });

  test.each([
    [SetupHealthFix.MonitorCriteria, PageMap.MONITOR_VIEW_CRITERIA, CHECKOUT],
    [SetupHealthFix.MonitorProbes, PageMap.MONITOR_VIEW_PROBES, CHECKOUT],
    [SetupHealthFix.MonitorOverview, PageMap.MONITOR_VIEW, CHECKOUT],
    [SetupHealthFix.CreateMonitor, PageMap.MONITOR_CREATE, ""],
    [
      SetupHealthFix.IncidentOnCallRules,
      PageMap.INCIDENTS_SETTINGS_ON_CALL_RULES,
      "",
    ],
    [
      SetupHealthFix.AlertOnCallRules,
      PageMap.ALERTS_SETTINGS_ON_CALL_RULES,
      "",
    ],
    // No on-call policy yet (#7369): the on-call guided setup.
    [SetupHealthFix.OnCallGuidedSetup, PageMap.ON_CALL_DUTY_GUIDED_SETUP, ""],
    [
      SetupHealthFix.OnCallPolicy,
      PageMap.ON_CALL_DUTY_POLICY_VIEW_ESCALATION,
      PRIMARY,
    ],
    [
      SetupHealthFix.OnCallSchedule,
      PageMap.ON_CALL_DUTY_SCHEDULE_VIEW_LAYERS,
      SCHEDULE,
    ],
    [SetupHealthFix.OnCallReadiness, PageMap.ON_CALL_DUTY_READINESS, ""],
    [
      SetupHealthFix.ProjectNotificationSettings,
      PageMap.SETTINGS_NOTIFICATION_SETTINGS,
      "",
    ],
    [SetupHealthFix.ProjectBilling, PageMap.SETTINGS_BILLING, ""],
    [
      SetupHealthFix.StatusPageResources,
      PageMap.STATUS_PAGE_VIEW_RESOURCES,
      STATUS_PAGE,
    ],
    [
      SetupHealthFix.StatusPageDomains,
      PageMap.STATUS_PAGE_VIEW_DOMAINS,
      STATUS_PAGE,
    ],
    [SetupHealthFix.ProjectOwners, PageMap.TEAMS, ""],
    // #7295: the key's own page, with when it was last used and Delete.
    [
      SetupHealthFix.TelemetryIngestionKey,
      PageMap.SETTINGS_TELEMETRY_INGESTION_KEY_VIEW,
      INGESTION_KEY,
    ],
    // #9371: where the card puts an owner no Created email reaches right.
    [SetupHealthFix.TeamMembers, PageMap.TEAM_VIEW_MEMBERS, OWNER_TEAM],
    [
      SetupHealthFix.NetworkDeviceOwners,
      PageMap.NETWORK_DEVICE_VIEW_OWNERS,
      NETWORK_DEVICE,
    ],
    [
      SetupHealthFix.IncidentOwnerRules,
      PageMap.INCIDENTS_SETTINGS_OWNER_RULES,
      "",
    ],
    [SetupHealthFix.AlertOwnerRules, PageMap.ALERTS_SETTINGS_OWNER_RULES, ""],
    // #20122: where an episode's owner no Created email reaches is put right.
    [
      SetupHealthFix.IncidentGroupingRules,
      PageMap.INCIDENTS_SETTINGS_GROUPING_RULES,
      "",
    ],
    [
      SetupHealthFix.AlertGroupingRules,
      PageMap.ALERTS_SETTINGS_GROUPING_RULES,
      "",
    ],
  ])(
    "%s opens %s",
    (fix: SetupHealthFix, pageMap: PageMap, recordId: string) => {
      const finding: SetupHealthFinding = {
        ...POLICY_FINDING,
        fix: fix,
        fixRecordId: recordId,
      };
      const link: ReturnType<typeof getSetupHealthFixLink> =
        getSetupHealthFixLink({ finding: finding, translator: translator });

      expect(link).not.toBeNull();
      expect(link!.route.toString()).toBe(
        (recordId
          ? RouteUtil.populateRouteParams(RouteMap[pageMap] as Route, {
              modelId: new ObjectID(recordId),
            })
          : RouteUtil.populateRouteParams(RouteMap[pageMap] as Route)
        ).toString(),
      );
      expect(link!.text.length).toBeGreaterThan(3);
    },
  );

  test.each([
    [
      SetupHealthFix.IncidentEpisodeOwnerRules,
      PageMap.INCIDENTS_SETTINGS_OWNER_RULES,
    ],
    [
      SetupHealthFix.AlertEpisodeOwnerRules,
      PageMap.ALERTS_SETTINGS_OWNER_RULES,
    ],
  ])(
    "%s opens the owner rules on their Episode Rules tab",
    (fix: SetupHealthFix, pageMap: PageMap) => {
      const link: ReturnType<typeof getSetupHealthFixLink> =
        getSetupHealthFixLink({
          finding: { ...POLICY_FINDING, fix: fix, fixRecordId: "" },
          translator: translator,
        });

      expect(link).toEqual({
        route: new Route(
          `${RouteUtil.populateRouteParams(RouteMap[pageMap] as Route).toString()}?tab=episode-rules`,
        ),
        text: "Open Owner Rules",
      });
    },
  );

  test("an old agent or Runner opens Fleet on what runs an older version (#11262)", () => {
    const link: ReturnType<typeof getSetupHealthFixLink> =
      getSetupHealthFixLink({
        finding: {
          ...POLICY_FINDING,
          fix: SetupHealthFix.Fleet,
          fixRecordId: "",
        },
        translator: translator,
      });

    expect(link).toEqual({
      route: new Route(
        `${RouteUtil.populateRouteParams(RouteMap[PageMap.INVENTORY_FLEET] as Route).toString()}?show=update-available`,
      ),
      text: "Open Fleet",
    });
  });

  test.each([
    [WorkspaceType.Slack, PageMap.INCIDENTS_WORKSPACE_CONNECTION_SLACK],
    [
      WorkspaceType.MicrosoftTeams,
      PageMap.INCIDENTS_WORKSPACE_CONNECTION_MICROSOFT_TEAMS,
    ],
    [
      WorkspaceType.Mattermost,
      PageMap.INCIDENTS_WORKSPACE_CONNECTION_MATTERMOST,
    ],
  ])(
    "a chat workspace's rules are its own page: %s",
    (workspace: WorkspaceType, pageMap: PageMap) => {
      const link: ReturnType<typeof getSetupHealthFixLink> =
        getSetupHealthFixLink({
          finding: {
            ...OWNER_FINDING,
            check: SetupHealthCheck.WorkspaceNotUsed,
            subject: workspace,
            fix: SetupHealthFix.WorkspaceNotificationRules,
          },
          translator: translator,
        });

      expect(link!.route.toString()).toBe(
        RouteUtil.populateRouteParams(RouteMap[pageMap] as Route).toString(),
      );
      expect(link!.text).toBe("Add Notification Rule");
    },
  );

  test("the server's fix is its admin's, not a page of the Dashboard", () => {
    expect(
      getSetupHealthFixLink({
        finding: SERVER_FINDING,
        translator: translator,
      }),
    ).toBeNull();
  });

  test("a check broken for many records is one group, in the server's order", () => {
    const groups: ReturnType<typeof groupSetupHealthFindings> =
      groupSetupHealthFindings([
        monitorFinding(1),
        monitorFinding(2),
        POLICY_FINDING,
        monitorFinding(3),
      ]);

    expect(
      groups.map((group: { findings: Array<unknown> }) => {
        return group.findings.length;
      }),
    ).toEqual([3, 1]);
  });
});

/*
 * The page opens with one line that says how badly (#8135): the worst level
 * with findings, counted, in the reader's words.
 */
describe("the verdict the page opens with", () => {
  function headline(counts: {
    pagesWillNotArrive: number;
    worthFixing: number;
  }): string {
    return translateSetupHealthVerdictText(
      translator,
      getSetupHealthVerdict(counts).headline,
      { isHeadline: true },
    );
  }

  test("the worst level with findings decides it", () => {
    expect(
      getSetupHealthVerdict({ pagesWillNotArrive: 2, worthFixing: 5 }).kind,
    ).toBe(SetupHealthVerdictKind.PagesWillNotArrive);
    expect(
      getSetupHealthVerdict({ pagesWillNotArrive: 0, worthFixing: 5 }).kind,
    ).toBe(SetupHealthVerdictKind.WorthFixing);
    expect(
      getSetupHealthVerdict({ pagesWillNotArrive: 0, worthFixing: 0 }).kind,
    ).toBe(SetupHealthVerdictKind.NothingToFix);
  });

  test("its headline counts that level's findings in the reader's plural, and never ends on a full stop", () => {
    expect(headline({ pagesWillNotArrive: 1, worthFixing: 4 })).toBe(
      "1 problem would stop people from being told",
    );
    expect(headline({ pagesWillNotArrive: 3, worthFixing: 0 })).toBe(
      "3 problems would stop people from being told",
    );
    expect(headline({ pagesWillNotArrive: 0, worthFixing: 1 })).toBe(
      "1 thing in your setup is worth fixing",
    );
    expect(headline({ pagesWillNotArrive: 0, worthFixing: 6 })).toBe(
      "6 things in your setup are worth fixing",
    );
    // Nothing to fix: the empty state's words, as a headline.
    expect(headline({ pagesWillNotArrive: 0, worthFixing: 0 })).toBe(
      toHeadline(SETUP_HEALTH_WORDS_PAGE.nothingToFix),
    );
    expect(
      translateSetupHealthVerdictText(
        translator,
        getSetupHealthVerdict({ pagesWillNotArrive: 0, worthFixing: 0 })
          .summary,
      ),
    ).toBe(SETUP_HEALTH_WORDS_PAGE.nothingToFixDescription);
  });

  test.each(["de", "fr", "es", "ru", "ja", "zh-CN", "hi", "fa", "ar"])(
    "in %s, every verdict and the records a finding reaches read in the reader's words",
    (language: string) => {
      const reader: Translator = dashboardTranslator(language);

      for (const counts of [
        { pagesWillNotArrive: 1, worthFixing: 0 },
        { pagesWillNotArrive: 3, worthFixing: 0 },
        { pagesWillNotArrive: 0, worthFixing: 1 },
        { pagesWillNotArrive: 0, worthFixing: 6 },
        { pagesWillNotArrive: 0, worthFixing: 0 },
      ]) {
        const verdict: SetupHealthVerdict = getSetupHealthVerdict(counts);

        for (const text of [verdict.headline, verdict.summary]) {
          expect(translateSetupHealthVerdictText(reader, text)).not.toBe(
            translateSetupHealthVerdictText(translator, text),
          );
        }
      }

      expect(reader.translateText(SETUP_HEALTH_AFFECTS)).not.toBe(
        SETUP_HEALTH_AFFECTS,
      );
    },
  );

  test("a count reads right in Russian and Arabic, whose general form holds every count", () => {
    const counts: { pagesWillNotArrive: number; worthFixing: number } = {
      pagesWillNotArrive: 0,
      worthFixing: 6,
    };

    for (const language of ["ru", "ar"]) {
      const words: string = translateSetupHealthVerdictText(
        dashboardTranslator(language),
        getSetupHealthVerdict(counts).headline,
      );

      expect(words).toContain("6");
      expect(words).not.toContain("{{count}}");
    }

    // Persian writes the count in its own digits.
    expect(
      translateSetupHealthVerdictText(
        dashboardTranslator("fa"),
        getSetupHealthVerdict({ pagesWillNotArrive: 3, worthFixing: 0 })
          .headline,
      ),
    ).toContain("۳");
  });

  test("each verdict, and each level, has its own colours and icon", () => {
    for (const kind of Object.values(SetupHealthVerdictKind)) {
      expect(VERDICT_LOOK[kind]).toBeDefined();
    }

    expect(
      VERDICT_LOOK[SetupHealthVerdictKind.PagesWillNotArrive].bandClassName,
    ).toBe("bg-red-50");
    expect(VERDICT_LOOK[SetupHealthVerdictKind.WorthFixing].bandClassName).toBe(
      "bg-amber-50",
    );
    expect(
      VERDICT_LOOK[SetupHealthVerdictKind.NothingToFix].bandClassName,
    ).toBe("bg-emerald-50");

    for (const level of SETUP_HEALTH_LEVEL_ORDER) {
      expect(LEVEL_LOOK[level].iconBox.bg).toMatch(/^bg-/);
      expect(LEVEL_LOOK[level].countClassName).toMatch(/text-/);
    }
  });
});

describe("how a finding looks: its icon, its names and the records it reaches", () => {
  test("every check has the icon of what it is about; the server's channel and a chat workspace their own", () => {
    for (const check of Object.values(SetupHealthCheck)) {
      expect(CHECK_ICONS[check]).toBeDefined();
    }

    expect(
      getSetupHealthFindingIcon({
        check: SetupHealthCheck.MonitorPagesNobody,
        subject: SetupHealthEventKind.Incident,
      }),
    ).toBe(IconProp.AltGlobe);
    expect(getSetupHealthFindingIcon(POLICY_FINDING)).toBe(IconProp.Call);
    expect(getSetupHealthFindingIcon(SERVER_FINDING)).toBe(IconProp.Email);
    expect(
      getSetupHealthFindingIcon({
        check: SetupHealthCheck.ServerCannotSend,
        subject: WhoIsToldServerChannel.SMS,
      }),
    ).toBe(IconProp.SMS);
    expect(
      getSetupHealthFindingIcon({
        check: SetupHealthCheck.ServerCannotSend,
        subject: WhoIsToldServerChannel.Call,
      }),
    ).toBe(IconProp.Phone);
    expect(
      getSetupHealthFindingIcon({
        check: SetupHealthCheck.WorkspaceNotUsed,
        subject: WorkspaceType.MicrosoftTeams,
      }),
    ).toBe(IconProp.MicrosoftTeams);

    // A status page's menu icon is a check mark: on a problem it reads "fine".
    expect(CHECK_ICONS[SetupHealthCheck.StatusPageShowsNoMonitor]).not.toBe(
      IconProp.CheckCircle,
    );

    for (const kind of Object.values(SetupHealthRecordKind)) {
      expect(RECORD_ICONS[kind]).toBeDefined();
    }
  });

  test("a sentence's values: the project's names, apart from the channel, the time and the amount", () => {
    expect(getSetupHealthSentenceValues(POLICY_FINDING).names).toEqual({
      policy: "Primary",
    });

    const off: SetupHealthSentenceValues = getSetupHealthSentenceValues(
      makeSetupHealthFinding({
        check: SetupHealthCheck.ChannelOff,
        level: SetupHealthLevel.PagesWillNotArrive,
        subject: OnCallPageChannel.SMS,
        record: { kind: SetupHealthRecordKind.Project, id: PROJECT, name: "" },
        fix: SetupHealthFix.ProjectNotificationSettings,
        words: SETUP_HEALTH_WORDS.channelOff,
        values: { channel: "SMS" },
      }),
    );

    expect(off.names).toEqual({});
    expect(Object.keys(off.values)).toEqual(["channel"]);

    const gap: SetupHealthSentenceValues = getSetupHealthSentenceValues(
      makeSetupHealthFinding({
        check: SetupHealthCheck.ScheduleHasNobodyOnCall,
        level: SetupHealthLevel.WorthFixing,
        reason: SetupHealthScheduleReason.GapAhead,
        record: {
          kind: SetupHealthRecordKind.OnCallDutyPolicySchedule,
          id: SCHEDULE,
          name: "Primary rota",
        },
        fix: SetupHealthFix.OnCallSchedule,
        words: SETUP_HEALTH_WORDS.scheduleHasNobodyOnCall.gap_ahead,
        values: { schedule: "Primary rota", time: "2026-11-14 03:00 UTC" },
        startsAt: "2026-11-14T03:00:00.000Z",
      }),
    );

    expect(gap.names).toEqual({ schedule: "Primary rota" });
    expect(Object.keys(gap.values)).toEqual(["time"]);

    // A person with no name is "Someone", in the reader's words, not a name.
    const nameless: SetupHealthSentenceValues = getSetupHealthSentenceValues(
      makeSetupHealthFinding({
        check: SetupHealthCheck.ResponderCannotBePaged,
        level: SetupHealthLevel.PagesWillNotArrive,
        reason: SetupHealthResponderReason.NoVerifiedMethod,
        record: { kind: SetupHealthRecordKind.User, id: ANA, name: "" },
        fix: SetupHealthFix.OnCallReadiness,
        words: SETUP_HEALTH_WORDS.responderCannotBePaged.no_verified_method,
        values: { name: "Someone" },
      }),
    );

    expect(nameless.names).toEqual({});
    expect(Object.keys(nameless.values)).toEqual(["name"]);
  });

  test.each([
    [SetupHealthRecordKind.Monitor, PageMap.MONITOR_VIEW],
    [SetupHealthRecordKind.OnCallDutyPolicy, PageMap.ON_CALL_DUTY_POLICY_VIEW],
    [
      SetupHealthRecordKind.OnCallDutyPolicySchedule,
      PageMap.ON_CALL_DUTY_SCHEDULE_VIEW,
    ],
    [SetupHealthRecordKind.StatusPage, PageMap.STATUS_PAGE_VIEW],
    [
      SetupHealthRecordKind.TelemetryIngestionKey,
      PageMap.SETTINGS_TELEMETRY_INGESTION_KEY_VIEW,
    ],
  ])(
    "a %s a finding reaches opens %s",
    (kind: SetupHealthRecordKind, pageMap: PageMap) => {
      expect(
        getSetupHealthRecordRoute({ kind: kind, id: CHECKOUT })!.toString(),
      ).toBe(
        RouteUtil.populateRouteParams(RouteMap[pageMap] as Route, {
          modelId: new ObjectID(CHECKOUT),
        }).toString(),
      );
    },
  );

  test("a person, a domain and the project open no page of their own", () => {
    for (const kind of [
      SetupHealthRecordKind.User,
      SetupHealthRecordKind.StatusPageDomain,
      SetupHealthRecordKind.Project,
    ]) {
      expect(
        getSetupHealthRecordRoute({ kind: kind, id: CHECKOUT }),
      ).toBeNull();
    }

    expect(
      getSetupHealthRecordRoute({
        kind: SetupHealthRecordKind.Monitor,
        id: "",
      }),
    ).toBeNull();
  });
});

describe("the page's requests", () => {
  test("one GET for the findings, with refresh only when asked; one for Home's counts", () => {
    expect(getSetupHealthUrl().toString()).toMatch(/\/setup-health$/);
    expect(getSetupHealthUrl({ refresh: true }).toString()).toMatch(
      /\/setup-health\?refresh=true$/,
    );
    expect(getSetupHealthSummaryUrl().toString()).toMatch(
      /\/setup-health\/summary$/,
    );
  });

  test("only an answer with findings, dismissed ones, counts and a time is drawn", () => {
    expect(isSetupHealthAnswer(answer([]))).toBe(true);
    expect(isSetupHealthAnswer({ findings: [] })).toBe(false);
    expect(isSetupHealthAnswer(null)).toBe(false);
    expect(isSetupHealthAnswer([])).toBe(false);
    expect(
      isSetupHealthSummary({
        counts: getSetupHealthCounts([]),
        checkedAt: "x",
      }),
    ).toBe(true);
    expect(isSetupHealthSummary({ counts: {} })).toBe(false);
    expect(isSetupHealthSummary("<html>")).toBe(false);
  });

  test("a dismissal is the project's RecommendationDismissal of the finding's check and record", async () => {
    const dismiss: SpyInstance<typeof RecommendationDismissalUtil.dismiss> =
      jest
        .spyOn(RecommendationDismissalUtil, "dismiss")
        .mockResolvedValue(undefined as never);
    const restore: SpyInstance<typeof RecommendationDismissalUtil.restore> =
      jest
        .spyOn(RecommendationDismissalUtil, "restore")
        .mockResolvedValue(undefined as never);

    await SetupHealthApi.dismiss({
      finding: monitorFinding(7),
      reason: "Staging",
    });

    expect(dismiss).toHaveBeenCalledWith({
      recommendationId: "monitor_pages_nobody:incident",
      recommendationType: RecommendationType.SetupHealth,
      resourceType: SetupHealthRecordKind.Monitor,
      resourceId: new ObjectID(monitorFinding(7).record.id),
      dismissalReason: "Staging",
    });

    await SetupHealthApi.restore(DISMISSAL);

    expect(restore).toHaveBeenCalledWith(new ObjectID(DISMISSAL));

    jest.restoreAllMocks();
  });
});

describe("the page lives under Home, and Search finds it", () => {
  test("at …/home/setup-health, with a trail of Project, Home and Setup Health", () => {
    expect(HomeRoutePath[PageMap.HOME_SETUP_HEALTH]).toBe("setup-health");
    expect(RouteMap[PageMap.HOME_SETUP_HEALTH]!.toString()).toBe(
      "/dashboard/:projectId/home/setup-health",
    );

    goTo(`/dashboard/${SIDE_MENU_PROJECT_ID}/home/setup-health`);

    const trail: ReturnType<typeof getHomeBreadcrumbs> = getHomeBreadcrumbs(
      RouteMap[PageMap.HOME_SETUP_HEALTH]!.toString(),
    );

    expect(
      trail!.map((link: { title: string }) => {
        return link.title;
      }),
    ).toEqual(["Project", "Home", "Setup Health"]);
  });

  test("Search offers it under Home, by name and by what people ask", () => {
    const home: ReturnType<typeof getPageSearchAreas>[number] | undefined =
      getPageSearchAreas().find((area: { id: string }): boolean => {
        return area.id === "home";
      });

    expect(home).toBeDefined();
    expect(home!.productPage).toBe(PageMap.HOME);

    const page: {
      page: string;
      title: string;
      keywords?: Array<string> | undefined;
    } = home!.sections[0]!.pages[0]!;

    expect(page.page).toBe(PageMap.HOME_SETUP_HEALTH);
    expect(page.title).toBe("Setup Health");
    expect(page.keywords).toEqual(
      expect.arrayContaining(["misconfigured", "is my setup ok"]),
    );
  });
});

describe("SetupHealthView", () => {
  let getAnswer: SpyInstance<typeof SetupHealthApi.getAnswer>;
  let send: SpyInstance<typeof ProductEvents.send>;

  function renderView(): void {
    render(
      <MemoryRouter>
        <SetupHealthView />
      </MemoryRouter>,
    );
  }

  beforeEach(() => {
    getAnswer = jest.spyOn(SetupHealthApi, "getAnswer");
    send = jest.spyOn(ProductEvents, "send").mockImplementation(() => {
      return undefined;
    });
    jest.spyOn(PermissionGate, "check").mockReturnValue({ isAllowed: true });
    jest.spyOn(User, "isMasterAdmin").mockReturnValue(false);
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
  });

  test("lists the findings by level, worst first, each with its sentence and its fix", async () => {
    getAnswer.mockResolvedValue(
      answer([POLICY_FINDING, monitorFinding(1), OWNER_FINDING]),
    );
    renderView();

    expect(screen.getByTestId("setup-health-loading")).toBeInTheDocument();

    const pages: HTMLElement = await screen.findByTestId(
      `setup-health-level-${SetupHealthLevel.PagesWillNotArrive}`,
    );
    const worth: HTMLElement = screen.getByTestId(
      `setup-health-level-${SetupHealthLevel.WorthFixing}`,
    );
    const suggestions: HTMLElement = screen.getByTestId(
      `setup-health-level-${SetupHealthLevel.Suggestion}`,
    );

    // Worst first.
    expect(
      pages.compareDocumentPosition(worth) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(
      worth.compareDocumentPosition(suggestions) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();

    expect(pages).toHaveTextContent(
      LEVEL_WORDS[SetupHealthLevel.PagesWillNotArrive].title,
    );
    expect(pages).toHaveTextContent(
      "On-call policy Primary has no escalation rules, so it pages nobody.",
    );

    const fix: HTMLElement = within(pages).getByTestId("setup-health-fix");

    expect(fix).toHaveTextContent("Open On-Call Policy");
    expect(fix.getAttribute("href")).toBe(
      RouteUtil.populateRouteParams(
        RouteMap[PageMap.ON_CALL_DUTY_POLICY_VIEW_ESCALATION] as Route,
        { modelId: new ObjectID(PRIMARY) },
      ).toString(),
    );
    expect(
      within(worth).getByTestId("setup-health-fix").getAttribute("href"),
    ).toBe(
      RouteUtil.populateRouteParams(
        RouteMap[PageMap.INCIDENTS_SETTINGS_ON_CALL_RULES] as Route,
      ).toString(),
    );
    expect(
      screen.getByTestId(
        `setup-health-level-${SetupHealthLevel.WorthFixing}-count`,
      ),
    ).toHaveTextContent("1");
    expect(screen.queryByTestId("setup-health-nothing-to-fix")).toBeNull();
    expect(getAnswer).toHaveBeenCalledWith({ refresh: false });
  });

  test("says when it was opened, from where, and how many findings of each level", async () => {
    getAnswer.mockResolvedValue(
      answer([POLICY_FINDING, monitorFinding(1), OWNER_FINDING]),
    );
    renderView();

    await screen.findByTestId(
      `setup-health-level-${SetupHealthLevel.PagesWillNotArrive}`,
    );

    expect(send).toHaveBeenCalledWith(ProductEventName.SetupHealthOpened, {
      source: "direct",
      pages_will_not_arrive_count: 1,
      worth_fixing_count: 1,
      suggestion_count: 1,
      dismissed_count: 0,
    });

    fireEvent.click(
      within(
        screen.getByTestId(
          `setup-health-level-${SetupHealthLevel.PagesWillNotArrive}`,
        ),
      ).getByTestId("setup-health-fix"),
    );

    expect(send).toHaveBeenCalledWith(ProductEventName.SetupHealthFixOpened, {
      check: SetupHealthCheck.PolicyHasNoEscalationRules,
      level: SetupHealthLevel.PagesWillNotArrive,
    });
  });

  test("opens with the verdict, red while pages will not arrive, with when it was checked and Recheck", async () => {
    getAnswer.mockResolvedValue(
      answer([POLICY_FINDING, monitorFinding(1), OWNER_FINDING]),
    );
    renderView();

    const summary: HTMLElement = await screen.findByTestId(
      "setup-health-summary",
    );

    expect(summary).toHaveAttribute(
      "data-verdict",
      SetupHealthVerdictKind.PagesWillNotArrive,
    );
    expect(
      within(summary).getByTestId("setup-health-headline"),
    ).toHaveTextContent("1 problem would stop people from being told");
    expect(
      within(summary).getByTestId("setup-health-verdict"),
    ).toHaveTextContent(SETUP_HEALTH_VERDICT_WORDS.pagesWillNotArriveSummary);
    expect(
      within(summary).getByTestId("setup-health-checked"),
    ).toHaveTextContent("Checked");
    expect(within(summary).getByTestId("setup-health-recheck")).toBeEnabled();
    // The section is named by its headline.
    expect(summary).toHaveAttribute(
      "aria-labelledby",
      within(summary).getByTestId("setup-health-headline").id,
    );

    // The verdict first, then the levels.
    expect(
      summary.compareDocumentPosition(
        screen.getByTestId(
          `setup-health-level-${SetupHealthLevel.PagesWillNotArrive}`,
        ),
      ) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();

    // Each level's count in its own colours.
    expect(
      screen.getByTestId(
        `setup-health-level-${SetupHealthLevel.PagesWillNotArrive}-count`,
      ),
    ).toHaveClass("text-red-700");
    expect(
      screen.getByTestId(
        `setup-health-level-${SetupHealthLevel.WorthFixing}-count`,
      ),
    ).toHaveClass("text-amber-700");
    expect(
      screen.getByTestId(
        `setup-health-level-${SetupHealthLevel.Suggestion}-count`,
      ),
    ).toHaveClass("text-gray-700");
  });

  test("with nothing that stops pages, the verdict counts the gaps worth fixing", async () => {
    getAnswer.mockResolvedValue(
      answer([monitorFinding(1), monitorFinding(2), OWNER_FINDING]),
    );
    renderView();

    const summary: HTMLElement = await screen.findByTestId(
      "setup-health-summary",
    );

    expect(summary).toHaveAttribute(
      "data-verdict",
      SetupHealthVerdictKind.WorthFixing,
    );
    expect(
      within(summary).getByTestId("setup-health-headline"),
    ).toHaveTextContent("2 things in your setup are worth fixing");
    expect(
      within(summary).getByTestId("setup-health-verdict"),
    ).toHaveTextContent(SETUP_HEALTH_VERDICT_WORDS.worthFixingSummary);
  });

  test("a project with nothing wrong says so plainly", async () => {
    getAnswer.mockResolvedValue(answer([]));
    renderView();

    const summary: HTMLElement = await screen.findByTestId(
      "setup-health-summary",
    );

    expect(summary).toHaveAttribute(
      "data-verdict",
      SetupHealthVerdictKind.NothingToFix,
    );
    // The all-clear's words, its title a heading without the stop.
    expect(
      within(summary).getByTestId("setup-health-headline").textContent,
    ).toBe(toHeadline(SETUP_HEALTH_WORDS_PAGE.nothingToFix));
    expect(
      within(summary).getByTestId("setup-health-verdict"),
    ).toHaveTextContent(SETUP_HEALTH_WORDS_PAGE.nothingToFixDescription);
    expect(screen.queryByTestId("setup-health-finding")).toBeNull();
    expect(screen.queryByTestId(/^setup-health-level-/)).toBeNull();
  });

  test("with only suggestions there is nothing to fix, and the suggestions follow", async () => {
    getAnswer.mockResolvedValue(answer([OWNER_FINDING]));
    renderView();

    const summary: HTMLElement = await screen.findByTestId(
      "setup-health-summary",
    );

    expect(summary).toHaveAttribute(
      "data-verdict",
      SetupHealthVerdictKind.NothingToFix,
    );
    expect(
      screen.getByTestId(`setup-health-level-${SetupHealthLevel.Suggestion}`),
    ).toHaveTextContent(SETUP_HEALTH_WORDS.oneOwner);
  });

  test("a finding names its records in bold, with the icon of what it is about, and its fix right under its sentence", async () => {
    getAnswer.mockResolvedValue(answer([POLICY_FINDING]));
    renderView();

    const row: HTMLElement = await screen.findByTestId("setup-health-finding");
    const sentence: HTMLElement = within(row).getByTestId(
      "setup-health-sentence",
    );

    // The whole sentence, word for word.
    expect(sentence.textContent).toBe(
      "On-call policy Primary has no escalation rules, so it pages nobody.",
    );

    const names: Array<HTMLElement> =
      within(sentence).getAllByTestId("setup-health-name");

    expect(
      names.map((name: HTMLElement): string | null => {
        return name.textContent;
      }),
    ).toEqual(["Primary"]);
    expect(names[0]).toHaveClass("font-semibold");

    // The fix follows the sentence in the same column: never at the far end of a wide row.
    const fix: HTMLElement = within(row).getByTestId("setup-health-fix");

    expect(sentence.parentElement).toContainElement(fix);
    expect(
      sentence.compareDocumentPosition(fix) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(within(row).getByTestId("setup-health-dismiss")).toBeInTheDocument();
    expect(sentence.parentElement).toContainElement(
      within(row).getByTestId("setup-health-dismiss"),
    );
  });

  test("a name the sentence does not hold never stops the sentence from being drawn whole", async () => {
    getAnswer.mockResolvedValue(
      answer([{ ...OWNER_FINDING, values: { workspace: "Slack" } }]),
    );
    renderView();

    const sentence: HTMLElement = await screen.findByTestId(
      "setup-health-sentence",
    );

    expect(sentence.textContent).toBe(SETUP_HEALTH_WORDS.oneOwner);
    expect(within(sentence).queryByTestId("setup-health-name")).toBeNull();
  });

  test("the records a finding reaches: a few, each opening its page, and how many more", async () => {
    const monitors: Array<SetupHealthRecord> = [1, 2, 3, 4, 5].map(
      (index: number): SetupHealthRecord => {
        return monitorFinding(index).record;
      },
    );

    getAnswer.mockResolvedValue(
      answer([
        {
          ...POLICY_FINDING,
          // A record with no name is left out: nothing to show for it.
          related: [
            ...monitors,
            { kind: SetupHealthRecordKind.Monitor, id: CHECKOUT, name: "" },
          ],
        },
        OWNER_FINDING,
      ]),
    );
    renderView();

    const related: HTMLElement = await screen.findByTestId(
      "setup-health-related",
    );

    expect(related).toHaveTextContent(SETUP_HEALTH_AFFECTS);

    const records: Array<HTMLElement> = within(related).getAllByTestId(
      "setup-health-related-record",
    );

    expect(records).toHaveLength(RELATED_RECORDS_SHOWN);
    expect(records[0]).toHaveTextContent("Monitor 1");
    expect(records[0]!.getAttribute("href")).toBe(
      RouteUtil.populateRouteParams(RouteMap[PageMap.MONITOR_VIEW] as Route, {
        modelId: new ObjectID(monitors[0]!.id),
      }).toString(),
    );
    expect(
      within(related).getByTestId("setup-health-related-more"),
    ).toHaveTextContent("+2 more");

    // A finding that reaches nothing else says nothing of it.
    expect(screen.getAllByTestId("setup-health-related")).toHaveLength(1);
  });

  /*
   * #7296: a record the reader may not see is never named. The server
   * leaves it out of what a finding reaches (redactSetupHealthFindings),
   * and a finding left with nothing to name draws no Affects line.
   */
  test("the records a finding reaches that the reader may not see are never named, nor is the line drawn for none", async () => {
    const monitors: Array<SetupHealthRecord> = [1, 2, 3].map(
      (index: number): SetupHealthRecord => {
        return monitorFinding(index).record;
      },
    );
    const readable: SetupHealthReadable = {
      monitorIds: new Set<string>([monitors[1]!.id]),
      policyIds: new Set<string>([PRIMARY]),
      scheduleIds: new Set<string>(),
      statusPageIds: new Set<string>(),
      ingestionKeyIds: new Set<string>(),
      canReadResponders: false,
    };
    const asSeen: (seenBy: SetupHealthReadable) => SetupHealthFinding = (
      seenBy: SetupHealthReadable,
    ): SetupHealthFinding => {
      return redactSetupHealthFindings(
        [{ ...POLICY_FINDING, related: monitors }],
        seenBy,
      )[0]!;
    };

    getAnswer.mockResolvedValue(answer([asSeen(readable)]));
    renderView();

    const related: HTMLElement = await screen.findByTestId(
      "setup-health-related",
    );

    expect(
      within(related)
        .getAllByTestId("setup-health-related-record")
        .map((record: HTMLElement): string | null => {
          return record.textContent;
        }),
    ).toEqual(["Monitor 2"]);
    expect(related).not.toHaveTextContent("Monitor 1");
    expect(related).not.toHaveTextContent("Monitor 3");
    expect(
      within(related).queryByTestId("setup-health-related-more"),
    ).toBeNull();

    cleanup();
    getAnswer.mockResolvedValue(
      answer([asSeen({ ...readable, monitorIds: new Set<string>() })]),
    );
    renderView();

    expect(await screen.findByTestId("setup-health-finding")).toHaveTextContent(
      POLICY_FINDING.sentence,
    );
    expect(screen.queryByTestId("setup-health-related")).toBeNull();
    expect(screen.queryByText("Monitor 1")).toBeNull();
  });

  test("after a failed read, Try again reads it again", async () => {
    getAnswer
      .mockRejectedValueOnce(new Error("Server is down."))
      .mockResolvedValueOnce(answer([OWNER_FINDING]));
    renderView();

    fireEvent.click(await screen.findByTestId("setup-health-try-again"));

    expect(
      await screen.findByTestId("setup-health-finding"),
    ).toBeInTheDocument();
    expect(screen.queryByTestId("setup-health-error")).toBeNull();
    expect(getAnswer).toHaveBeenCalledTimes(2);
  });

  test("a check broken for many monitors shows a few, and the rest a click away, saying which way it is", async () => {
    const many: Array<SetupHealthFinding> = [1, 2, 3, 4, 5].map(monitorFinding);
    getAnswer.mockResolvedValue(answer(many));
    renderView();

    const toggle: HTMLElement = await screen.findByTestId(
      "setup-health-group-toggle",
    );

    expect(screen.getAllByTestId("setup-health-finding")).toHaveLength(
      FINDINGS_SHOWN_PER_CHECK,
    );
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(toggle).toHaveTextContent("Show 2 more");

    fireEvent.click(toggle);

    expect(screen.getAllByTestId("setup-health-finding")).toHaveLength(5);
    expect(toggle).toHaveAttribute("aria-expanded", "true");
    expect(toggle).toHaveTextContent(SETUP_HEALTH_WORDS_PAGE.showFewer);
  });

  test("the server's findings ask its admin, and open the Admin Dashboard for one", async () => {
    getAnswer.mockResolvedValue(answer([SERVER_FINDING]));
    renderView();

    expect(
      await screen.findByTestId("setup-health-ask-admin"),
    ).toHaveTextContent(SETUP_HEALTH_WORDS_PAGE.askServerAdmin);
    expect(screen.queryByTestId("setup-health-fix")).toBeNull();

    cleanup();
    jest.spyOn(User, "isMasterAdmin").mockReturnValue(true);
    renderView();

    const fix: HTMLElement = await screen.findByTestId("setup-health-fix");

    expect(fix).toHaveTextContent("Open Server Setup");
    expect(fix.getAttribute("href")).toMatch(/\/setup$/);
    expect(fix).toHaveAttribute("target", "_blank");
  });

  test("dismissing asks why, hides the finding for everyone, and reads the list again", async () => {
    getAnswer.mockResolvedValue(answer([monitorFinding(1), OWNER_FINDING]));
    const dismiss: SpyInstance<typeof SetupHealthApi.dismiss> = jest
      .spyOn(SetupHealthApi, "dismiss")
      .mockResolvedValue(undefined as never);
    renderView();

    const rows: Array<HTMLElement> = await screen.findAllByTestId(
      "setup-health-finding",
    );

    fireEvent.click(within(rows[0]!).getByTestId("setup-health-dismiss"));

    expect(
      screen.getByText(SETUP_HEALTH_WORDS_PAGE.dismissTitle),
    ).toBeInTheDocument();

    const reason: HTMLElement = screen.getByTestId(
      "setup-health-dismiss-reason",
    );

    expect(reason).toHaveAttribute(
      "placeholder",
      SETUP_HEALTH_WORDS_PAGE.dismissPlaceholder,
    );

    fireEvent.change(reason, { target: { value: "Staging, on purpose" } });
    getAnswer.mockResolvedValue(answer([OWNER_FINDING]));
    fireEvent.click(screen.getByTestId("modal-footer-submit-button"));

    await waitFor(() => {
      expect(dismiss).toHaveBeenCalledWith({
        finding: monitorFinding(1),
        reason: "Staging, on purpose",
      });
    });

    await waitFor(() => {
      expect(screen.getAllByTestId("setup-health-finding")).toHaveLength(1);
    });
    expect(getAnswer).toHaveBeenCalledTimes(2);
    expect(send).toHaveBeenCalledWith(
      ProductEventName.SetupHealthFindingDismissed,
      { check: SetupHealthCheck.MonitorPagesNobody, has_reason: true },
    );
  });

  test("while the reader's permissions are on their way, no Dismiss is drawn", async () => {
    jest.spyOn(PermissionGate, "check").mockReturnValue({ isAllowed: false });
    getAnswer.mockResolvedValue(answer([monitorFinding(1)]));
    renderView();

    await screen.findByTestId("setup-health-finding");

    expect(screen.queryByTestId("setup-health-dismiss")).toBeNull();
  });

  /*
   * Who may dismiss a finding, by their own permissions (#22148): whoever
   * may change the record it is about, as its fix does, and whoever the
   * dismissals' own list lets in. For everybody else Dismiss and Restore
   * are locked, and name what they take.
   */
  describe("to somebody who holds", () => {
    const DISMISSED_MONITOR: Partial<SetupHealthAnswer> = {
      dismissed: [
        {
          finding: monitorFinding(2),
          dismissal: {
            id: DISMISSAL,
            recommendationId: "monitor_pages_nobody:incident",
            resourceType: SetupHealthRecordKind.Monitor,
            resourceId: monitorFinding(2).record.id,
            reason: "",
            dismissedByName: "Ana Lopez",
            dismissedAt: null,
          },
        },
      ],
    };

    // The page as somebody with these permissions sees it, Dismissed opened.
    async function renderAs(permissions: Array<Permission>): Promise<void> {
      (
        PermissionGate.check as unknown as SpyInstance<
          typeof PermissionGate.check
        >
      ).mockRestore();
      jest
        .spyOn(PermissionUtil, "getAllPermissions")
        .mockReturnValue([...permissions, Permission.ProjectUser]);
      getAnswer.mockResolvedValue(
        answer([POLICY_FINDING, monitorFinding(1)], DISMISSED_MONITOR),
      );
      renderView();

      fireEvent.click(
        await screen.findByTestId("setup-health-dismissed-toggle"),
      );
    }

    // Dismiss of the policy's finding, Dismiss of the monitor's, and Restore.
    function getButtons(): Array<HTMLElement> {
      return [
        ...screen.getAllByTestId("setup-health-dismiss"),
        screen.getByTestId("setup-health-restore"),
      ];
    }

    // Why each is locked, or that it is not.
    function getLocks(): Array<string> {
      return getButtons().map((button: HTMLElement): string => {
        const holder: HTMLElement | null =
          button.closest<HTMLElement>('[tabindex="0"]');

        expect(button.hasAttribute("disabled")).toBe(Boolean(holder));

        return (
          document.getElementById(
            holder?.getAttribute("aria-describedby") || "not locked",
          )?.textContent || "not locked"
        );
      });
    }

    const NO_DISMISS: string =
      "You do not have permission to dismiss findings. You need this permission:";
    const NO_RESTORE: string =
      "You do not have permission to restore findings. You need this permission:";

    test("only a role that looks: why each is locked, and what it takes", async () => {
      await renderAs([Permission.Viewer]);

      expect(getLocks()).toEqual([
        `${NO_DISMISS} Edit On-Call Policy.`,
        `${NO_DISMISS} Edit Monitor.`,
        `${NO_RESTORE} Edit Monitor.`,
      ]);

      fireEvent.click(getButtons()[0]!);

      expect(screen.queryByTestId("setup-health-dismiss-reason")).toBeNull();
    });

    test("On-Call Admin: a policy's finding is theirs to dismiss, a monitor's is not", async () => {
      await renderAs([Permission.OnCallAdmin]);

      expect(getLocks()).toEqual([
        "not locked",
        `${NO_DISMISS} Edit Monitor.`,
        `${NO_RESTORE} Edit Monitor.`,
      ]);
    });

    test("Monitor Member: the monitors', to dismiss and to bring back", async () => {
      await renderAs([Permission.MonitorMember]);

      expect(getLocks()).toEqual([
        `${NO_DISMISS} Edit On-Call Policy.`,
        "not locked",
        "not locked",
      ]);
    });

    test.each([
      [[Permission.ProjectMember]],
      [
        [
          Permission.CreateRecommendationDismissal,
          Permission.DeleteRecommendationDismissal,
        ],
      ],
    ])(
      "%j: whoever could dismiss before still can",
      async (permissions: Array<Permission>) => {
        await renderAs(permissions);

        expect(getLocks()).toEqual(["not locked", "not locked", "not locked"]);
      },
    );
  });

  test("Dismissed is folded, says who hid each and why, and Restore brings one back", async () => {
    const restore: SpyInstance<typeof SetupHealthApi.restore> = jest
      .spyOn(SetupHealthApi, "restore")
      .mockResolvedValue(undefined as never);

    getAnswer.mockResolvedValue(
      answer([OWNER_FINDING], {
        dismissed: [
          {
            finding: monitorFinding(1),
            dismissal: {
              id: DISMISSAL,
              recommendationId: "monitor_pages_nobody:incident",
              resourceType: SetupHealthRecordKind.Monitor,
              resourceId: monitorFinding(1).record.id,
              reason: "Staging",
              dismissedByName: "Ana Lopez",
              dismissedAt: null,
            },
          },
        ],
      }),
    );
    renderView();

    const toggle: HTMLElement = await screen.findByTestId(
      "setup-health-dismissed-toggle",
    );

    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByTestId("setup-health-dismissed-finding")).toBeNull();

    fireEvent.click(toggle);

    const row: HTMLElement = screen.getByTestId(
      "setup-health-dismissed-finding",
    );

    expect(row).toHaveTextContent(
      "Nobody is paged when Monitor 1 goes down: no on-call rule matches its incidents.",
    );
    expect(
      within(row).getByTestId("setup-health-dismissed-by"),
    ).toHaveTextContent("Dismissed by Ana Lopez: Staging");

    getAnswer.mockResolvedValue(answer([OWNER_FINDING, monitorFinding(1)]));
    fireEvent.click(within(row).getByTestId("setup-health-restore"));

    await waitFor(() => {
      expect(restore).toHaveBeenCalledWith(DISMISSAL);
    });
    await waitFor(() => {
      expect(screen.getAllByTestId("setup-health-finding")).toHaveLength(2);
    });
    expect(send).toHaveBeenCalledWith(
      ProductEventName.SetupHealthFindingRestored,
      { check: SetupHealthCheck.MonitorPagesNobody },
    );
  });

  test("Recheck asks the server to work it out again", async () => {
    getAnswer.mockResolvedValue(answer([OWNER_FINDING]));
    renderView();

    await screen.findByTestId("setup-health-finding");
    fireEvent.click(screen.getByTestId("setup-health-recheck"));

    await waitFor(() => {
      expect(getAnswer).toHaveBeenLastCalledWith({ refresh: true });
    });
    // Opened once, however many times it is read again.
    expect(
      send.mock.calls.filter((call: Array<unknown>) => {
        return call[0] === ProductEventName.SetupHealthOpened;
      }),
    ).toHaveLength(1);
  });

  test("a failed read says so, in words", async () => {
    getAnswer.mockRejectedValue(new Error("Server is down."));
    renderView();

    expect(await screen.findByTestId("setup-health-error")).toHaveTextContent(
      "Couldn't check the setup. Server is down.",
    );
  });
});

/*
 * The page in the reader's language: the verdict, the sentences and the
 * label of the records a finding reaches in their words, the project's
 * names as written - and still in bold, wherever the sentence puts them.
 */
describe("SetupHealthView in the reader's language", () => {
  const translation: i18n = createInstance();

  const POLICY_WITH_MONITOR: SetupHealthFinding = {
    ...POLICY_FINDING,
    related: [monitorFinding(1).record],
  };

  function renderIn(): void {
    render(
      <I18nextProvider i18n={translation}>
        <MemoryRouter>
          <SetupHealthView />
        </MemoryRouter>
      </I18nextProvider>,
    );
  }

  beforeAll(async () => {
    await translation.use(initReactI18next).init({
      lng: "en",
      fallbackLng: "en",
      resources: {
        en: { translation: englishLocale },
        de: { translation: germanLocale },
        fa: { translation: persianLocale },
      },
      interpolation: { escapeValue: false },
    });
  });

  beforeEach(() => {
    jest
      .spyOn(SetupHealthApi, "getAnswer")
      .mockResolvedValue(answer([POLICY_WITH_MONITOR, monitorFinding(2)]));
    jest.spyOn(ProductEvents, "send").mockImplementation(() => {
      return undefined;
    });
    jest.spyOn(PermissionGate, "check").mockReturnValue({ isAllowed: true });
    jest.spyOn(User, "isMasterAdmin").mockReturnValue(false);
  });

  afterEach(async () => {
    cleanup();
    jest.restoreAllMocks();
    await translation.changeLanguage("en");
  });

  test("German: the verdict, the sentence and what it affects in German, the names as written, in bold", async () => {
    await translation.changeLanguage("de");
    renderIn();

    expect(
      await screen.findByTestId("setup-health-headline"),
    ).toHaveTextContent(
      "1 Problem würde verhindern, dass Menschen benachrichtigt werden",
    );

    const row: HTMLElement = screen.getAllByTestId("setup-health-finding")[0]!;
    const sentence: HTMLElement = within(row).getByTestId(
      "setup-health-sentence",
    );

    expect(sentence.textContent).not.toBe(POLICY_FINDING.sentence);
    expect(sentence.textContent).toContain("Primary");
    expect(within(sentence).getByTestId("setup-health-name")).toHaveTextContent(
      "Primary",
    );
    expect(within(row).getByTestId("setup-health-related")).toHaveTextContent(
      "Betrifft",
    );
    expect(within(row).getByTestId("setup-health-fix")).not.toHaveTextContent(
      "Open On-Call Policy",
    );
  });

  test("Persian: the sentence in Persian, the names still set apart in bold", async () => {
    await translation.changeLanguage("fa");
    renderIn();

    const headline: HTMLElement = await screen.findByTestId(
      "setup-health-headline",
    );

    expect(headline.textContent).toContain("۱");

    const sentence: HTMLElement = screen.getAllByTestId(
      "setup-health-sentence",
    )[0]!;

    expect(sentence.textContent).not.toContain("On-call policy");
    expect(within(sentence).getByTestId("setup-health-name")).toHaveTextContent(
      "Primary",
    );
  });
});

describe("Home's words for it", () => {
  test("how many things need a look, in the reader's plural", () => {
    expect(translator.translatePlural(SETUP_HEALTH_HOME_WORDS.line, 1)).toBe(
      "1 thing in your setup needs a look.",
    );
    expect(translator.translatePlural(SETUP_HEALTH_HOME_WORDS.line, 3)).toBe(
      "3 things in your setup need a look.",
    );
    expect(
      dashboardTranslator("de").translatePlural(
        SETUP_HEALTH_HOME_WORDS.line,
        3,
      ),
    ).not.toBe("3 things in your setup need a look.");
  });
});

/*
 * WHAT NO MONITOR ALERTS ON, ON THE PAGE (#12553): a host, a Kubernetes
 * cluster or a Docker host that reports to OneUptime while no monitor
 * watches it reads in every Dashboard language with its name as written,
 * and its Add Monitors opens its own Recommendations page - where its
 * recommended monitors are made for it, or for every one of its kind.
 */
describe("what no monitor alerts on, on the page (#12553)", () => {
  const HOST: string = "12553555-0000-4000-8000-000000000001";
  const CLUSTER: string = "12553555-0000-4000-8000-000000000002";
  const DOCKER_HOST: string = "12553555-0000-4000-8000-000000000003";

  const NOT_WATCHED: Array<{
    finding: SetupHealthFinding;
    page: PageMap;
    english: string;
  }> = [
    {
      finding: makeSetupHealthFinding({
        check: SetupHealthCheck.HostNotWatched,
        level: SetupHealthLevel.Suggestion,
        record: { kind: SetupHealthRecordKind.Host, id: HOST, name: "web-01" },
        fix: SetupHealthFix.HostRecommendations,
        fixRecordId: HOST,
        words: SETUP_HEALTH_WORDS.hostNotWatched,
        values: { host: "web-01" },
      }),
      page: PageMap.HOST_VIEW_RECOMMENDATIONS,
      english: "Host web-01 reports to OneUptime, but no monitor alerts on it.",
    },
    {
      finding: makeSetupHealthFinding({
        check: SetupHealthCheck.KubernetesClusterNotWatched,
        level: SetupHealthLevel.Suggestion,
        record: {
          kind: SetupHealthRecordKind.KubernetesCluster,
          id: CLUSTER,
          name: "Production",
        },
        fix: SetupHealthFix.KubernetesClusterRecommendations,
        fixRecordId: CLUSTER,
        words: SETUP_HEALTH_WORDS.kubernetesClusterNotWatched,
        values: { cluster: "Production" },
      }),
      page: PageMap.KUBERNETES_CLUSTER_VIEW_RECOMMENDATIONS,
      english:
        "Kubernetes cluster Production reports to OneUptime, but no monitor alerts on it.",
    },
    {
      finding: makeSetupHealthFinding({
        check: SetupHealthCheck.DockerHostNotWatched,
        level: SetupHealthLevel.Suggestion,
        record: {
          kind: SetupHealthRecordKind.DockerHost,
          id: DOCKER_HOST,
          name: "docker-01",
        },
        fix: SetupHealthFix.DockerHostRecommendations,
        fixRecordId: DOCKER_HOST,
        words: SETUP_HEALTH_WORDS.dockerHostNotWatched,
        values: { host: "docker-01" },
      }),
      page: PageMap.DOCKER_HOST_VIEW_RECOMMENDATIONS,
      english:
        "Docker host docker-01 reports to OneUptime, but no monitor alerts on it.",
    },
  ];

  test("in every Dashboard language, the name as written; Add Monitors opens its Recommendations page", () => {
    for (const item of NOT_WATCHED) {
      expect(getSetupHealthSentence(item.finding, translator)).toBe(
        item.english,
      );

      for (const language of DASHBOARD_LANGUAGES_BUT_ENGLISH) {
        const sentence: string = getSetupHealthSentence(
          item.finding,
          dashboardTranslator(language),
        );

        expect({ language, translated: sentence !== item.english }).toEqual({
          language,
          translated: true,
        });

        for (const name of Object.values(item.finding.values)) {
          expect(sentence).toContain(name);
        }
      }

      const fix: { route: Route; text: string } | null = getSetupHealthFixLink({
        finding: item.finding,
        translator: translator,
      });

      expect(fix!.text).toBe("Add Monitors");
      expect(fix!.route.toString()).toBe(
        RouteUtil.populateRouteParams(RouteMap[item.page] as Route, {
          modelId: new ObjectID(item.finding.fixRecordId),
        }).toString(),
      );
      expect(fix!.route.toString()).toContain(
        `/${item.finding.fixRecordId}/recommendations`,
      );
      // The same words in German as Add Monitors says everywhere else.
      expect(
        getSetupHealthFixLink({
          finding: item.finding,
          translator: dashboardTranslator("de"),
        })!.text,
      ).toBe("Monitore hinzufügen");

      // Its own resource's icon, as when it stops reporting.
      expect(getSetupHealthFindingIcon(item.finding)).toBe(
        RECORD_ICONS[item.finding.record.kind],
      );
      // The project's name for it, in bold.
      expect(getSetupHealthSentenceValues(item.finding).names).toEqual(
        item.finding.values,
      );
    }
  });

  test("listed under Suggestions, the name in bold, its fix right under it; nothing to fix above", async () => {
    jest.spyOn(SetupHealthApi, "getAnswer").mockResolvedValue(
      answer(
        NOT_WATCHED.map(
          (item: { finding: SetupHealthFinding }): SetupHealthFinding => {
            return item.finding;
          },
        ),
      ),
    );
    jest.spyOn(ProductEvents, "send").mockImplementation(() => {
      return undefined;
    });
    jest.spyOn(PermissionGate, "check").mockReturnValue({ isAllowed: true });
    jest.spyOn(User, "isMasterAdmin").mockReturnValue(false);

    render(
      <MemoryRouter>
        <SetupHealthView />
      </MemoryRouter>,
    );

    const suggestions: HTMLElement = await screen.findByTestId(
      `setup-health-level-${SetupHealthLevel.Suggestion}`,
    );

    // A suggestion leaves the verdict at nothing to fix.
    expect(screen.getByTestId("setup-health-summary")).toHaveAttribute(
      "data-verdict",
      "nothing_to_fix",
    );

    const rows: Array<HTMLElement> = within(suggestions).getAllByTestId(
      "setup-health-finding",
    );

    expect(
      rows.map((row: HTMLElement): string | null => {
        return row.getAttribute("data-check");
      }),
    ).toEqual([
      SetupHealthCheck.HostNotWatched,
      SetupHealthCheck.KubernetesClusterNotWatched,
      SetupHealthCheck.DockerHostNotWatched,
    ]);

    rows.forEach((row: HTMLElement, index: number): void => {
      const item: {
        finding: SetupHealthFinding;
        page: PageMap;
        english: string;
      } = NOT_WATCHED[index]!;

      expect(
        within(row).getByTestId("setup-health-sentence"),
      ).toHaveTextContent(item.english);
      const name: HTMLElement = within(row).getByTestId("setup-health-name");

      expect(name).toHaveTextContent(item.finding.record.name);
      expect(name).toHaveClass("font-semibold");

      const fix: HTMLElement = within(row).getByTestId("setup-health-fix");

      expect(fix).toHaveTextContent("Add Monitors");
      expect(fix.getAttribute("href")).toBe(
        RouteUtil.populateRouteParams(RouteMap[item.page] as Route, {
          modelId: new ObjectID(item.finding.fixRecordId),
        }).toString(),
      );
    });

    cleanup();
    jest.restoreAllMocks();
  });
});

describe("dashboard and form custom domain findings (#13012)", () => {
  const DASHBOARD_ID: string = "13012000-0000-4000-8000-0000000000d1";
  const FORM_ID: string = "13012000-0000-4000-8000-0000000000f1";

  const DOMAIN_FINDINGS: Array<{
    finding: SetupHealthFinding;
    page: PageMap;
    english: string;
  }> = [
    {
      finding: makeSetupHealthFinding({
        check: SetupHealthCheck.DashboardDomainNotVerified,
        level: SetupHealthLevel.WorthFixing,
        record: {
          kind: SetupHealthRecordKind.DashboardDomain,
          id: "13012000-0000-4000-8000-0000000000d2",
          name: "dash.acme.com",
        },
        related: [
          {
            kind: SetupHealthRecordKind.Dashboard,
            id: DASHBOARD_ID,
            name: "Ops Board",
          },
        ],
        fix: SetupHealthFix.DashboardDomains,
        fixRecordId: DASHBOARD_ID,
        words: SETUP_HEALTH_WORDS.dashboardDomainNotVerified,
        values: { domain: "dash.acme.com", dashboard: "Ops Board" },
      }),
      page: PageMap.DASHBOARD_VIEW_CUSTOM_DOMAINS,
      english:
        "dash.acme.com doesn't open dashboard Ops Board yet: its CNAME record isn't verified.",
    },
    {
      finding: makeSetupHealthFinding({
        check: SetupHealthCheck.DashboardDomainCertificateFailed,
        level: SetupHealthLevel.WorthFixing,
        reason: SetupHealthCertificateReason.NotIssued,
        record: {
          kind: SetupHealthRecordKind.DashboardDomain,
          id: "13012000-0000-4000-8000-0000000000d3",
          name: "dash.acme.com",
        },
        related: [
          {
            kind: SetupHealthRecordKind.Dashboard,
            id: DASHBOARD_ID,
            name: "Ops Board",
          },
        ],
        fix: SetupHealthFix.DashboardDomains,
        fixRecordId: DASHBOARD_ID,
        words:
          SETUP_HEALTH_WORDS.dashboardDomainCertificateFailed[
            SetupHealthCertificateReason.NotIssued
          ],
        values: { domain: "dash.acme.com", dashboard: "Ops Board" },
      }),
      page: PageMap.DASHBOARD_VIEW_CUSTOM_DOMAINS,
      english:
        "dash.acme.com doesn't open dashboard Ops Board over HTTPS yet: its free SSL certificate couldn't be issued.",
    },
    {
      finding: makeSetupHealthFinding({
        check: SetupHealthCheck.DashboardDomainCertificateFailed,
        level: SetupHealthLevel.WorthFixing,
        reason: SetupHealthCertificateReason.Expired,
        record: {
          kind: SetupHealthRecordKind.DashboardDomain,
          id: "13012000-0000-4000-8000-0000000000d4",
          name: "dash.acme.com",
        },
        related: [
          {
            kind: SetupHealthRecordKind.Dashboard,
            id: DASHBOARD_ID,
            name: "Ops Board",
          },
        ],
        fix: SetupHealthFix.DashboardDomains,
        fixRecordId: DASHBOARD_ID,
        words:
          SETUP_HEALTH_WORDS.dashboardDomainCertificateFailed[
            SetupHealthCertificateReason.Expired
          ],
        values: { domain: "dash.acme.com", dashboard: "Ops Board" },
      }),
      page: PageMap.DASHBOARD_VIEW_CUSTOM_DOMAINS,
      english:
        "dash.acme.com doesn't open dashboard Ops Board over HTTPS: its SSL certificate expired and couldn't be renewed.",
    },
    {
      finding: makeSetupHealthFinding({
        check: SetupHealthCheck.DashboardDomainCertificateFailed,
        level: SetupHealthLevel.WorthFixing,
        reason: SetupHealthCertificateReason.UploadedExpiring,
        record: {
          kind: SetupHealthRecordKind.DashboardDomain,
          id: "13012000-0000-4000-8000-0000000000d5",
          name: "dash.acme.com",
        },
        related: [
          {
            kind: SetupHealthRecordKind.Dashboard,
            id: DASHBOARD_ID,
            name: "Ops Board",
          },
        ],
        fix: SetupHealthFix.DashboardDomains,
        fixRecordId: DASHBOARD_ID,
        words:
          SETUP_HEALTH_WORDS.dashboardDomainCertificateFailed[
            SetupHealthCertificateReason.UploadedExpiring
          ],
        values: {
          domain: "dash.acme.com",
          dashboard: "Ops Board",
          time: "2026-11-28 03:00 UTC",
        },
        startsAt: "2026-11-28T03:00:00.000Z",
      }),
      page: PageMap.DASHBOARD_VIEW_CUSTOM_DOMAINS,
      english:
        "The SSL certificate uploaded for dash.acme.com expires on Nov 28, 2026, 3:00 AM UTC. Upload a renewed certificate before then, or dashboard Ops Board stops opening over HTTPS on it.",
    },
    {
      finding: makeSetupHealthFinding({
        check: SetupHealthCheck.DashboardDomainCertificateFailed,
        level: SetupHealthLevel.WorthFixing,
        reason: SetupHealthCertificateReason.UploadedExpired,
        record: {
          kind: SetupHealthRecordKind.DashboardDomain,
          id: "13012000-0000-4000-8000-0000000000d6",
          name: "dash.acme.com",
        },
        related: [
          {
            kind: SetupHealthRecordKind.Dashboard,
            id: DASHBOARD_ID,
            name: "Ops Board",
          },
        ],
        fix: SetupHealthFix.DashboardDomains,
        fixRecordId: DASHBOARD_ID,
        words:
          SETUP_HEALTH_WORDS.dashboardDomainCertificateFailed[
            SetupHealthCertificateReason.UploadedExpired
          ],
        values: {
          domain: "dash.acme.com",
          dashboard: "Ops Board",
          time: "2026-11-10 03:00 UTC",
        },
        startsAt: "2026-11-10T03:00:00.000Z",
      }),
      page: PageMap.DASHBOARD_VIEW_CUSTOM_DOMAINS,
      english:
        "dash.acme.com doesn't open dashboard Ops Board over HTTPS: the SSL certificate uploaded for it expired on Nov 10, 2026, 3:00 AM UTC. Upload a renewed certificate.",
    },
    {
      finding: makeSetupHealthFinding({
        check: SetupHealthCheck.FormDomainNotVerified,
        level: SetupHealthLevel.WorthFixing,
        record: {
          kind: SetupHealthRecordKind.FormDomain,
          id: "13012000-0000-4000-8000-0000000000f2",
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
        words: SETUP_HEALTH_WORDS.formDomainNotVerified,
        values: { domain: "intake.acme.com", form: "Incident Intake" },
      }),
      page: PageMap.FORM_VIEW_CUSTOM_DOMAINS,
      english:
        "intake.acme.com doesn't open form Incident Intake yet: its CNAME record isn't verified.",
    },
    {
      finding: makeSetupHealthFinding({
        check: SetupHealthCheck.FormDomainCertificateFailed,
        level: SetupHealthLevel.WorthFixing,
        reason: SetupHealthCertificateReason.NotIssued,
        record: {
          kind: SetupHealthRecordKind.FormDomain,
          id: "13012000-0000-4000-8000-0000000000f3",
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
        words:
          SETUP_HEALTH_WORDS.formDomainCertificateFailed[
            SetupHealthCertificateReason.NotIssued
          ],
        values: { domain: "intake.acme.com", form: "Incident Intake" },
      }),
      page: PageMap.FORM_VIEW_CUSTOM_DOMAINS,
      english:
        "intake.acme.com doesn't open form Incident Intake over HTTPS yet: its free SSL certificate couldn't be issued.",
    },
    {
      finding: makeSetupHealthFinding({
        check: SetupHealthCheck.FormDomainCertificateFailed,
        level: SetupHealthLevel.WorthFixing,
        reason: SetupHealthCertificateReason.Expired,
        record: {
          kind: SetupHealthRecordKind.FormDomain,
          id: "13012000-0000-4000-8000-0000000000f4",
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
        words:
          SETUP_HEALTH_WORDS.formDomainCertificateFailed[
            SetupHealthCertificateReason.Expired
          ],
        values: { domain: "intake.acme.com", form: "Incident Intake" },
      }),
      page: PageMap.FORM_VIEW_CUSTOM_DOMAINS,
      english:
        "intake.acme.com doesn't open form Incident Intake over HTTPS: its SSL certificate expired and couldn't be renewed.",
    },
    {
      finding: makeSetupHealthFinding({
        check: SetupHealthCheck.FormDomainCertificateFailed,
        level: SetupHealthLevel.WorthFixing,
        reason: SetupHealthCertificateReason.UploadedExpiring,
        record: {
          kind: SetupHealthRecordKind.FormDomain,
          id: "13012000-0000-4000-8000-0000000000f5",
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
        words:
          SETUP_HEALTH_WORDS.formDomainCertificateFailed[
            SetupHealthCertificateReason.UploadedExpiring
          ],
        values: {
          domain: "intake.acme.com",
          form: "Incident Intake",
          time: "2026-11-28 03:00 UTC",
        },
        startsAt: "2026-11-28T03:00:00.000Z",
      }),
      page: PageMap.FORM_VIEW_CUSTOM_DOMAINS,
      english:
        "The SSL certificate uploaded for intake.acme.com expires on Nov 28, 2026, 3:00 AM UTC. Upload a renewed certificate before then, or form Incident Intake stops opening over HTTPS on it.",
    },
    {
      finding: makeSetupHealthFinding({
        check: SetupHealthCheck.FormDomainCertificateFailed,
        level: SetupHealthLevel.WorthFixing,
        reason: SetupHealthCertificateReason.UploadedExpired,
        record: {
          kind: SetupHealthRecordKind.FormDomain,
          id: "13012000-0000-4000-8000-0000000000f6",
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
        words:
          SETUP_HEALTH_WORDS.formDomainCertificateFailed[
            SetupHealthCertificateReason.UploadedExpired
          ],
        values: {
          domain: "intake.acme.com",
          form: "Incident Intake",
          time: "2026-11-10 03:00 UTC",
        },
        startsAt: "2026-11-10T03:00:00.000Z",
      }),
      page: PageMap.FORM_VIEW_CUSTOM_DOMAINS,
      english:
        "intake.acme.com doesn't open form Incident Intake over HTTPS: the SSL certificate uploaded for it expired on Nov 10, 2026, 3:00 AM UTC. Upload a renewed certificate.",
    },
  ];

  test("in every Dashboard language, translates cleanly and links to each resource's Custom Domains page", () => {
    for (const item of DOMAIN_FINDINGS) {
      expect(getSetupHealthSentence(item.finding, translator)).toBe(
        item.english,
      );

      const expectedNames: Array<string> = Object.entries(item.finding.values)
        .filter(([key]: [string, string]): boolean => {
          return key !== "time";
        })
        .map(([, value]: [string, string]): string => {
          return value;
        });

      for (const language of DASHBOARD_LANGUAGES_BUT_ENGLISH) {
        const sentence: string = getSetupHealthSentence(
          item.finding,
          dashboardTranslator(language),
        );

        expect({ language, translated: sentence !== item.english }).toEqual({
          language,
          translated: true,
        });

        for (const name of expectedNames) {
          expect(sentence).toContain(name);
        }

        if (item.finding.startsAt) {
          expect(sentence).not.toContain("{{time}}");
          expect(sentence).not.toContain("2026-11-");
        }
      }

      const fix: { route: Route; text: string } | null = getSetupHealthFixLink({
        finding: item.finding,
        translator: translator,
      });

      expect(fix!.text).toBe("Open Custom Domains");
      expect(fix!.route.toString()).toBe(
        RouteUtil.populateRouteParams(RouteMap[item.page] as Route, {
          modelId: new ObjectID(item.finding.fixRecordId),
        }).toString(),
      );
    }
  });

  test("renders uploaded certificate findings for a status page, dashboard, and form with their own Custom Domains links (#13241)", async () => {
    const statusPageUploaded: SetupHealthFinding = makeSetupHealthFinding({
      check: SetupHealthCheck.StatusPageDomainCertificateFailed,
      level: SetupHealthLevel.WorthFixing,
      reason: SetupHealthCertificateReason.UploadedExpiring,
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
      words:
        SETUP_HEALTH_WORDS.statusPageDomainCertificateFailed[
          SetupHealthCertificateReason.UploadedExpiring
        ],
      values: {
        domain: "status.acme.com",
        statusPage: "Acme Status",
        time: "2026-11-28 03:00 UTC",
      },
      startsAt: "2026-11-28T03:00:00.000Z",
    });

    const dashboardUploaded: SetupHealthFinding = DOMAIN_FINDINGS.find(
      (item: {
        finding: SetupHealthFinding;
        page: PageMap;
        english: string;
      }): boolean => {
        return (
          item.finding.check ===
            SetupHealthCheck.DashboardDomainCertificateFailed &&
          item.finding.reason === SetupHealthCertificateReason.UploadedExpiring
        );
      },
    )!.finding;

    const formUploaded: SetupHealthFinding = DOMAIN_FINDINGS.find(
      (item: {
        finding: SetupHealthFinding;
        page: PageMap;
        english: string;
      }): boolean => {
        return (
          item.finding.check === SetupHealthCheck.FormDomainCertificateFailed &&
          item.finding.reason === SetupHealthCertificateReason.UploadedExpired
        );
      },
    )!.finding;

    interface MixedUploadedItem {
      finding: SetupHealthFinding;
      page: PageMap;
      relatedPage: PageMap;
      expectedDomain: string;
      expectedResource: string;
    }

    const mixed: Array<MixedUploadedItem> = [
      {
        finding: statusPageUploaded,
        page: PageMap.STATUS_PAGE_VIEW_DOMAINS,
        relatedPage: PageMap.STATUS_PAGE_VIEW,
        expectedDomain: "status.acme.com",
        expectedResource: "Acme Status",
      },
      {
        finding: dashboardUploaded,
        page: PageMap.DASHBOARD_VIEW_CUSTOM_DOMAINS,
        relatedPage: PageMap.DASHBOARD_VIEW,
        expectedDomain: "dash.acme.com",
        expectedResource: "Ops Board",
      },
      {
        finding: formUploaded,
        page: PageMap.FORM_VIEW_CUSTOM_DOMAINS,
        relatedPage: PageMap.FORM_VIEW,
        expectedDomain: "intake.acme.com",
        expectedResource: "Incident Intake",
      },
    ];

    jest.spyOn(SetupHealthApi, "getAnswer").mockResolvedValue(
      answer(
        mixed.map((item: MixedUploadedItem): SetupHealthFinding => {
          return item.finding;
        }),
      ),
    );
    jest.spyOn(ProductEvents, "send").mockImplementation(() => {
      return undefined;
    });
    jest.spyOn(PermissionGate, "check").mockReturnValue({ isAllowed: true });
    jest.spyOn(User, "isMasterAdmin").mockReturnValue(false);

    render(
      <MemoryRouter>
        <SetupHealthView />
      </MemoryRouter>,
    );

    const worthFixing: HTMLElement = await screen.findByTestId(
      `setup-health-level-${SetupHealthLevel.WorthFixing}`,
    );

    expect(
      screen.getByTestId(
        `setup-health-level-${SetupHealthLevel.WorthFixing}-count`,
      ),
    ).toHaveTextContent("3");

    const rows: Array<HTMLElement> = within(worthFixing).getAllByTestId(
      "setup-health-finding",
    );

    expect(rows).toHaveLength(3);

    rows.forEach((row: HTMLElement, index: number): void => {
      const item: MixedUploadedItem = mixed[index]!;
      const names: Array<HTMLElement> =
        within(row).getAllByTestId("setup-health-name");

      expect(
        names.map((el: HTMLElement): string | null => {
          return el.textContent;
        }),
      ).toEqual([item.expectedDomain, item.expectedResource]);

      const fix: HTMLElement = within(row).getByTestId("setup-health-fix");

      expect(fix).toHaveTextContent("Open Custom Domains");
      expect(fix.getAttribute("href")).toBe(
        RouteUtil.populateRouteParams(RouteMap[item.page] as Route, {
          modelId: new ObjectID(item.finding.fixRecordId),
        }).toString(),
      );

      const related: HTMLElement = within(row).getByTestId(
        "setup-health-related-record",
      );

      expect(related).toHaveTextContent(item.expectedResource);
      expect(related.getAttribute("href")).toBe(
        RouteUtil.populateRouteParams(RouteMap[item.relatedPage] as Route, {
          modelId: new ObjectID(item.finding.related[0]!.id),
        }).toString(),
      );
    });

    cleanup();
    jest.restoreAllMocks();
  });
});
