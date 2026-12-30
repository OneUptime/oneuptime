import { describe, expect, test } from "@jest/globals";
import { seededRandom, SeededRandom } from "Common/Tests/Helpers/SeededRandom";
import IconProp from "Common/Types/Icon/IconProp";
import {
  createTranslator,
  PluralTemplate,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";
import { HomeCounts } from "../../FeatureSet/Dashboard/src/Components/Home/HomeOverviewData";
import {
  ACTIVE_PRODUCTS_OPERATIONAL_SUMMARY,
  getIssuesNeedingAttentionCount,
  getProjectHealth,
  INCIDENTS_HEADLINE,
  INCIDENTS_SUMMARY,
  MAINTENANCE_HEADLINE,
  MAINTENANCE_SUMMARY,
  NEEDS_ATTENTION_HEADLINE,
  NEEDS_ATTENTION_SUMMARY,
  NOT_SET_UP_HEADLINE,
  NOT_SET_UP_SUMMARY,
  OPERATIONAL_HEADLINE,
  OPERATIONAL_SUMMARY,
  ProjectHealth,
  ProjectHealthKind,
  ProjectHealthText,
  ProjectHealthTone,
  translateProjectHealthText,
} from "../../FeatureSet/Dashboard/src/Components/Home/ProjectHealth";

/*
 * The one-line verdict Home leads with (ProjectHealth.ts): which of the
 * project's open problems decides it, the colour it is drawn in and the
 * words it says. Pure, so every combination of counts is checked here; the
 * strip that draws it, beside the numbers, is mounted in
 * Common/Tests/App/Dashboard.
 */

function counts(overrides: Partial<HomeCounts> = {}): HomeCounts {
  return {
    activeIncidents: 0,
    activeAlerts: 0,
    notOperationalMonitors: 0,
    ongoingMaintenance: 0,
    slosNeedingAttention: 0,
    totalMonitors: 0,
    totalSlos: 0,
    ...overrides,
  };
}

// English, as the dashboard reads it with no locale loaded.
const ENGLISH: Translator = createTranslator(undefined, "en");

function words(value: ProjectHealthText): string {
  return translateProjectHealthText(ENGLISH, value);
}

const ANY_DIGIT: RegExp = /\d/;

describe("the verdict", () => {
  test("an open incident decides it, whatever else is open", () => {
    const health: ProjectHealth = getProjectHealth(
      counts({
        activeIncidents: 2,
        activeAlerts: 5,
        notOperationalMonitors: 3,
        ongoingMaintenance: 1,
        slosNeedingAttention: 4,
        totalMonitors: 10,
        totalSlos: 4,
      }),
    );

    expect(health.kind).toBe(ProjectHealthKind.Incidents);
    expect(health.tone).toBe(ProjectHealthTone.Danger);
    expect(health.icon).toBe(IconProp.Alert);
    expect(words(health.headline)).toBe("Your users are affected");
    expect(words(health.summary)).toBe(INCIDENTS_SUMMARY);
  });

  test("the words never repeat a number that stands beside them (#16257)", () => {
    /*
     * "6 active incidents" over a card that said "Active incidents 6": how
     * many is the numbers' to say, and what it means is the headline's.
     */
    for (const count of [1, 2, 21]) {
      for (const overrides of [
        { activeIncidents: count },
        { activeAlerts: count },
        { notOperationalMonitors: count },
        { slosNeedingAttention: count },
        { unresolvedExceptions: count },
        { ongoingMaintenance: count },
      ] as Array<Partial<HomeCounts>>) {
        const health: ProjectHealth = getProjectHealth(
          counts({ totalMonitors: 30, totalSlos: 30, ...overrides }),
        );

        expect(words(health.headline)).not.toMatch(ANY_DIGIT);
        expect(words(health.summary)).not.toMatch(ANY_DIGIT);
      }
    }
  });

  test("an incident is the verdict even with nothing monitored: a person declared it", () => {
    const health: ProjectHealth = getProjectHealth(
      counts({ activeIncidents: 1 }),
    );

    expect(health.kind).toBe(ProjectHealthKind.Incidents);
  });

  test("alerts, failing monitors and burning SLOs together need attention", () => {
    const health: ProjectHealth = getProjectHealth(
      counts({
        activeAlerts: 2,
        notOperationalMonitors: 1,
        slosNeedingAttention: 1,
        totalMonitors: 6,
        totalSlos: 2,
      }),
    );

    expect(health.kind).toBe(ProjectHealthKind.NeedsAttention);
    expect(health.tone).toBe(ProjectHealthTone.Warning);
    expect(health.icon).toBe(IconProp.ExclaimationCircle);
    expect(words(health.headline)).toBe("Something needs attention");
    expect(words(health.summary)).toBe(NEEDS_ATTENTION_SUMMARY);
  });

  test.each([
    ["an alert", { activeAlerts: 1 }],
    ["a monitor that is not operational", { notOperationalMonitors: 1 }],
    ["an SLO burning its budget", { slosNeedingAttention: 1 }],
  ])(
    "%s alone needs attention",
    (_name: string, overrides: Partial<HomeCounts>) => {
      const health: ProjectHealth = getProjectHealth(
        counts({ totalMonitors: 3, totalSlos: 1, ...overrides }),
      );

      expect(health.kind).toBe(ProjectHealthKind.NeedsAttention);
      expect(words(health.headline)).toBe(NEEDS_ATTENTION_HEADLINE);
    },
  );

  test("needing attention outranks maintenance in progress", () => {
    const health: ProjectHealth = getProjectHealth(
      counts({ activeAlerts: 1, ongoingMaintenance: 2, totalMonitors: 3 }),
    );

    expect(health.kind).toBe(ProjectHealthKind.NeedsAttention);
  });

  test("maintenance in progress, and nothing wrong", () => {
    const health: ProjectHealth = getProjectHealth(
      counts({ ongoingMaintenance: 2, totalMonitors: 4 }),
    );

    expect(health.kind).toBe(ProjectHealthKind.Maintenance);
    expect(health.tone).toBe(ProjectHealthTone.Info);
    expect(health.icon).toBe(IconProp.Clock);
    expect(words(health.headline)).toBe("Maintenance is in progress");
    expect(words(health.summary)).toBe(MAINTENANCE_SUMMARY);
  });

  test("maintenance in progress is said even before anything is monitored", () => {
    const health: ProjectHealth = getProjectHealth(
      counts({ ongoingMaintenance: 1 }),
    );

    expect(health.kind).toBe(ProjectHealthKind.Maintenance);
    expect(words(health.headline)).toBe(MAINTENANCE_HEADLINE);
  });

  test("monitors and nothing open: all systems operational, with how many are watching", () => {
    const health: ProjectHealth = getProjectHealth(
      counts({ totalMonitors: 12, totalSlos: 3 }),
    );

    expect(health.kind).toBe(ProjectHealthKind.Operational);
    expect(health.tone).toBe(ProjectHealthTone.Success);
    expect(health.icon).toBe(IconProp.CheckCircle);
    expect(words(health.headline)).toBe("All systems operational");
    expect(words(health.summary)).toBe(
      "12 monitors are operational, and there are no open incidents or alerts.",
    );
  });

  test("one monitor reads in the singular", () => {
    const health: ProjectHealth = getProjectHealth(
      counts({ totalMonitors: 1 }),
    );

    expect(words(health.summary)).toBe(
      "1 monitor is operational, and there are no open incidents or alerts.",
    );
  });

  test("nothing monitored and nothing open is not 'all systems operational'", () => {
    /*
     * The wrong impression to give someone who has not created a monitor:
     * that something is watching and found nothing wrong.
     */
    const health: ProjectHealth = getProjectHealth(counts());

    expect(health.kind).toBe(ProjectHealthKind.NotSetUp);
    expect(health.tone).toBe(ProjectHealthTone.Neutral);
    expect(words(health.headline)).toBe(NOT_SET_UP_HEADLINE);
    expect(words(health.headline)).not.toBe(OPERATIONAL_HEADLINE);
    expect(words(health.summary)).toBe(NOT_SET_UP_SUMMARY);
  });

  test("SLOs alone do not make a project monitored", () => {
    const health: ProjectHealth = getProjectHealth(counts({ totalSlos: 2 }));

    expect(health.kind).toBe(ProjectHealthKind.NotSetUp);
  });

  test("zero synthetic monitors with active in-use products is operational, never NotSetUp (#11668)", () => {
    const health: ProjectHealth = getProjectHealth(
      counts({ totalMonitors: 0, activeProductsCount: 2 }),
    );

    expect(health.kind).toBe(ProjectHealthKind.Operational);
    expect(health.tone).toBe(ProjectHealthTone.Success);
    expect(health.icon).toBe(IconProp.CheckCircle);
    expect(words(health.headline)).toBe(OPERATIONAL_HEADLINE);
    expect(words(health.summary)).toBe(
      "2 active products are running, and there are no open incidents, alerts, or issues.",
    );
  });

  test("one active product with zero synthetic monitors reads in the singular", () => {
    const health: ProjectHealth = getProjectHealth(
      counts({ totalMonitors: 0, activeProductsCount: 1 }),
    );

    expect(health.kind).toBe(ProjectHealthKind.Operational);
    expect(words(health.summary)).toBe(
      "1 active product is running, and there are no open incidents, alerts, or issues.",
    );
  });

  test.each([
    ["an open security case", { openSecurityCases: 1 }],
    ["a pending playbook approval", { pendingSecurityApprovals: 1 }],
    ["an open data security issue", { openDataSecurityIssues: 1 }],
    ["a data observability issue", { openDataObservabilityIssues: 1 }],
    ["an unresolved exception", { unresolvedExceptions: 1 }],
    ["a new AI insight", { newAiInsights: 1 }],
  ])(
    "%s triggers NeedsAttention even with zero synthetic monitors (#11668)",
    (_name: string, overrides: Partial<HomeCounts>) => {
      const health: ProjectHealth = getProjectHealth(
        counts({ totalMonitors: 0, activeProductsCount: 1, ...overrides }),
      );

      expect(health.kind).toBe(ProjectHealthKind.NeedsAttention);
      expect(health.tone).toBe(ProjectHealthTone.Warning);
      expect(words(health.headline)).toBe(NEEDS_ATTENTION_HEADLINE);
    },
  );

  test("non-monitor attention counts add up with alerts, monitors, and SLOs", () => {
    expect(
      getIssuesNeedingAttentionCount(
        counts({
          activeAlerts: 1,
          openSecurityCases: 2,
          pendingSecurityApprovals: 1,
          openDataSecurityIssues: 3,
          openDataObservabilityIssues: 1,
          unresolvedExceptions: 4,
          newAiInsights: 2,
        }),
      ),
    ).toBe(14);
  });

  test("a count read as negative is treated as none", () => {
    const health: ProjectHealth = getProjectHealth(
      counts({
        activeIncidents: -1,
        activeAlerts: -3,
        notOperationalMonitors: -2,
        slosNeedingAttention: -1,
        ongoingMaintenance: -1,
        totalMonitors: 2,
      }),
    );

    expect(health.kind).toBe(ProjectHealthKind.Operational);
    expect(
      getIssuesNeedingAttentionCount(
        counts({ activeAlerts: -3, notOperationalMonitors: 2 }),
      ),
    ).toBe(2);
  });
});

describe("the order of the verdicts, over any counts", () => {
  test("the most urgent open kind always decides", () => {
    const random: SeededRandom = seededRandom(20261013);

    for (let draw: number = 0; draw < 2000; draw++) {
      const sample: HomeCounts = counts({
        activeIncidents: random(3) === 0 ? random(4) : 0,
        activeAlerts: random(3) === 0 ? random(5) : 0,
        notOperationalMonitors: random(3) === 0 ? random(5) : 0,
        slosNeedingAttention: random(3) === 0 ? random(3) : 0,
        ongoingMaintenance: random(3) === 0 ? random(3) : 0,
        totalMonitors: random(2) === 0 ? random(30) : 0,
        totalSlos: random(4),
      });

      const health: ProjectHealth = getProjectHealth(sample);
      const issues: number =
        sample.activeAlerts +
        sample.notOperationalMonitors +
        sample.slosNeedingAttention;

      let expected: ProjectHealthKind = ProjectHealthKind.Operational;

      if (sample.activeIncidents > 0) {
        expected = ProjectHealthKind.Incidents;
      } else if (issues > 0) {
        expected = ProjectHealthKind.NeedsAttention;
      } else if (sample.ongoingMaintenance > 0) {
        expected = ProjectHealthKind.Maintenance;
      } else if (sample.totalMonitors === 0) {
        expected = ProjectHealthKind.NotSetUp;
      }

      expect({ sample, kind: health.kind }).toEqual({
        sample,
        kind: expected,
      });

      // The words always fill: no "{{count}}" is ever left in them.
      expect(words(health.headline)).not.toContain("{{");
      expect(words(health.summary)).not.toContain("{{");
    }
  });
});

describe("the copy", () => {
  const PLURALS: Array<[string, PluralTemplate]> = [
    ["OPERATIONAL_SUMMARY", OPERATIONAL_SUMMARY],
    [
      "ACTIVE_PRODUCTS_OPERATIONAL_SUMMARY",
      ACTIVE_PRODUCTS_OPERATIONAL_SUMMARY,
    ],
  ];

  test.each(PLURALS)(
    "%s says its count in both forms",
    (_name: string, template: PluralTemplate) => {
      /*
       * A language whose "one" form also covers 21 (Russian) translates the
       * one sentence for every such count, so it must carry the number.
       */
      expect(template.one).toContain("{{count}}");
      expect(template.other).toContain("{{count}}");
      expect(template.one).not.toBe(template.other);
    },
  );

  test("the fixed sentences are whole sentences, never built from pieces", () => {
    for (const sentence of [
      INCIDENTS_SUMMARY,
      NEEDS_ATTENTION_SUMMARY,
      MAINTENANCE_SUMMARY,
      NOT_SET_UP_SUMMARY,
    ]) {
      expect(sentence).toMatch(/^[A-Z].*\.$/);
      expect(sentence).not.toContain("{{");
    }

    for (const headline of [
      INCIDENTS_HEADLINE,
      NEEDS_ATTENTION_HEADLINE,
      MAINTENANCE_HEADLINE,
      OPERATIONAL_HEADLINE,
      NOT_SET_UP_HEADLINE,
    ]) {
      expect(headline).toMatch(/^[A-Z].*[a-z]$/);
      expect(headline).not.toContain("{{");
    }
  });

  test("a reader's language words the verdict when it has one", () => {
    const german: Record<string, string> = {
      "Your users are affected": "Ihre Benutzer sind betroffen",
      "{{count}} monitors are operational, and there are no open incidents or alerts.":
        "{{count}} Monitore sind in Ordnung.",
    };
    const translator: Translator = createTranslator(
      (key: string): string | undefined => {
        return german[key];
      },
      "de",
    );

    expect(
      translateProjectHealthText(
        translator,
        getProjectHealth(counts({ activeIncidents: 4, totalMonitors: 3 }))
          .headline,
      ),
    ).toBe("Ihre Benutzer sind betroffen");
    expect(
      translateProjectHealthText(
        translator,
        getProjectHealth(counts({ totalMonitors: 3 })).summary,
      ),
    ).toBe("3 Monitore sind in Ordnung.");
  });
});
