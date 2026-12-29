import { describe, expect, test } from "@jest/globals";
import { getContrastRatio, parseColor } from "Common/Utils/ColorContrast";
import {
  NamedSiteHealth,
  SITE_HEALTH_COLORS,
  SITE_HEALTH_LEGEND,
  SITE_HEALTH_LEGEND_DESCRIPTION,
  SITE_HEALTH_TEXT_COLOR,
  SITE_HEALTH_WORST_FIRST,
  SiteHealth,
  SiteHealthCounts,
  SiteHealthLegendEntry,
  SiteMarkerKind,
  compareSiteHealth,
  countSiteHealth,
  describeSiteCluster,
  describeSiteHealth,
  describeSitesHealth,
  describeUnitsHealth,
  healthOfSites,
  healthOfUnits,
  siteHealthOf,
  unitHealthCounts,
} from "../../FeatureSet/Dashboard/src/Components/NetworkSite/SiteHealth";

/*
 * The one rule the Network Map page, its site cards and the Network Map
 * widget color by (#22003): red when a site is offline, amber when one is
 * degraded and none is offline, green when one is operational and none is
 * worse, and grey only when none has a status. A site that nothing has
 * polled yet says nothing is wrong: it used to turn a healthy cluster amber
 * and a healthy region red.
 */

function counts(some: Partial<Record<SiteHealth, number>>): SiteHealthCounts {
  return { offline: 0, degraded: 0, operational: 0, none: 0, ...some };
}

function named(name: string, health: SiteHealth): NamedSiteHealth {
  return { name, health };
}

describe("siteHealthOf", () => {
  test("reads a status by what it means, not by its name", () => {
    expect(siteHealthOf({ isOperational: true, isOffline: false })).toBe(
      "operational",
    );
    expect(siteHealthOf({ isOperational: false, isOffline: true })).toBe(
      "offline",
    );
    expect(siteHealthOf({ isOperational: false, isOffline: false })).toBe(
      "degraded",
    );
  });

  test("a site nothing has checked has no status", () => {
    expect(siteHealthOf({ isOperational: null, isOffline: false })).toBe(
      "none",
    );
    expect(siteHealthOf({})).toBe("none");
  });

  test("not told whether it is offline, it is the worse of the two", () => {
    expect(siteHealthOf({ isOperational: false })).toBe("offline");
    expect(siteHealthOf({ isOperational: false, isOffline: null })).toBe(
      "offline",
    );
  });

  test("a status that is operational is never offline, whatever else is set", () => {
    expect(siteHealthOf({ isOperational: true, isOffline: true })).toBe(
      "operational",
    );
  });
});

describe("healthOfSites", () => {
  const CASES: Array<[string, Array<SiteHealth>, SiteHealth]> = [
    ["all operational", ["operational", "operational"], "operational"],
    // The report: the cluster was amber, and nothing in it was degraded.
    [
      "operational beside never polled",
      ["operational", "none", "none"],
      "operational",
    ],
    ["one degraded", ["operational", "degraded"], "degraded"],
    ["one degraded, one never polled", ["degraded", "none"], "degraded"],
    ["one offline", ["operational", "offline"], "offline"],
    ["offline beside degraded", ["degraded", "offline", "none"], "offline"],
    ["none with a status", ["none", "none"], "none"],
    ["no site at all", [], "none"],
  ];

  test.each(CASES)(
    "%s",
    (_name: string, healths: Array<SiteHealth>, expected: SiteHealth) => {
      expect(healthOfSites(countSiteHealth(healths))).toBe(expected);
      expect(healthOfSites(countSiteHealth([...healths].reverse()))).toBe(
        expected,
      );
    },
  );
});

describe("healthOfUnits", () => {
  test("units with no status yet never make a region look down", () => {
    // Read as 63 of 64 down before, a dark region.
    expect(healthOfUnits(counts({ operational: 1, none: 63 }))).toBe(
      "operational",
    );
    expect(healthOfUnits(counts({ none: 5 }))).toBe("none");
    expect(healthOfUnits(counts({}))).toBe("none");
  });

  test("a region is offline once half of what it knows of is", () => {
    expect(healthOfUnits(counts({ offline: 2, operational: 2 }))).toBe(
      "offline",
    );
    expect(healthOfUnits(counts({ offline: 69 }))).toBe("offline");
    // One of the two that have a status; the ten others have none.
    expect(
      healthOfUnits(counts({ offline: 1, operational: 1, none: 10 })),
    ).toBe("offline");
  });

  test("a few dark units in a large region are not an outage", () => {
    expect(healthOfUnits(counts({ offline: 3, operational: 197 }))).toBe(
      "degraded",
    );
    expect(healthOfUnits(counts({ offline: 1, operational: 2 }))).toBe(
      "degraded",
    );
  });

  test("degraded units alone never make a region offline", () => {
    expect(healthOfUnits(counts({ degraded: 5 }))).toBe("degraded");
    expect(healthOfUnits(counts({ degraded: 1, operational: 99 }))).toBe(
      "degraded",
    );
  });
});

describe("unitHealthCounts", () => {
  test("what the server counts as nothing else has no status", () => {
    expect(
      unitHealthCounts({
        totalUnits: 10,
        operationalUnits: 4,
        degradedUnits: 1,
        offlineUnits: 2,
      }),
    ).toEqual(counts({ operational: 4, degraded: 1, offline: 2, none: 3 }));
  });

  test("counts that add up to more than there are leave none over", () => {
    expect(
      unitHealthCounts({
        totalUnits: 1,
        operationalUnits: 1,
        degradedUnits: 0,
        offlineUnits: 1,
      }).none,
    ).toBe(0);
  });
});

describe("the words", () => {
  test("a site says how it is in a word", () => {
    expect(
      SITE_HEALTH_WORST_FIRST.map((health: SiteHealth): string => {
        return describeSiteHealth(health);
      }),
    ).toEqual(["Offline", "Degraded", "Operational", "No status yet"]);
  });

  test("several sites are counted worst first, and the ones with no status are named", () => {
    expect(
      describeSitesHealth(
        counts({ operational: 2, none: 1, offline: 1, degraded: 3 }),
      ),
    ).toEqual([
      "1 offline",
      "3 degraded",
      "2 operational",
      "1 with no status yet",
    ]);
    expect(describeSitesHealth(counts({ operational: 1, none: 4 }))).toEqual([
      "1 operational",
      "4 with no status yet",
    ]);
  });

  test("sites that are all alike need no count", () => {
    expect(describeSitesHealth(counts({ operational: 4 }))).toEqual([
      "Operational",
    ]);
    expect(describeSitesHealth(counts({ none: 4 }))).toEqual(["No status yet"]);
    expect(describeSitesHealth(counts({}))).toEqual(["No status yet"]);
  });

  test("a region counts what is wrong of all its units, then the rest", () => {
    expect(
      describeUnitsHealth(
        counts({ offline: 4, degraded: 1, operational: 62, none: 2 }),
      ),
    ).toEqual(["4 of 69 units offline", "1 degraded", "2 with no status yet"]);
    expect(
      describeUnitsHealth(counts({ degraded: 1, operational: 3 })),
    ).toEqual(["1 of 4 units degraded"]);
    expect(describeUnitsHealth(counts({ offline: 1 }))).toEqual([
      "1 of 1 unit offline",
    ]);
  });

  test("a healthy region counts what is up, and says what nothing has checked", () => {
    expect(describeUnitsHealth(counts({ operational: 12 }))).toEqual([
      "12 units operational",
    ]);
    expect(describeUnitsHealth(counts({ operational: 1, none: 2 }))).toEqual([
      "1 unit operational",
      "2 with no status yet",
    ]);
    expect(describeUnitsHealth(counts({ none: 2 }))).toEqual(["No status yet"]);
  });
});

describe("describeSiteCluster", () => {
  test("says how many sites, how they are, and which, the worst first", () => {
    expect(
      describeSiteCluster([
        named("Berlin", "none"),
        named("Munich", "operational"),
        named("Hamburg", "offline"),
        named("Bremen", "operational"),
      ]),
    ).toEqual([
      "4 sites",
      "1 offline",
      "2 operational",
      "1 with no status yet",
      "Hamburg, Bremen, Munich, Berlin",
    ]);
  });

  test("names the first few and counts the others", () => {
    const sites: Array<NamedSiteHealth> = [
      "g",
      "f",
      "e",
      "d",
      "c",
      "b",
      "a",
    ].map((name: string): NamedSiteHealth => {
      return named(name, "operational");
    });
    expect(describeSiteCluster(sites)).toEqual([
      "7 sites",
      "Operational",
      "a, b, c, d, e, +2 more",
    ]);
  });

  test("does not reorder the sites it is given", () => {
    const sites: Array<NamedSiteHealth> = [
      named("b", "operational"),
      named("a", "offline"),
    ];
    describeSiteCluster(sites);
    expect(sites[0]!.name).toBe("b");
  });
});

describe("compareSiteHealth", () => {
  test("worst first, then by name", () => {
    expect(
      [
        named("d", "none"),
        named("c", "operational"),
        named("b", "operational"),
        named("z", "offline"),
        named("a", "degraded"),
      ]
        .sort(compareSiteHealth)
        .map((site: NamedSiteHealth): string => {
          return site.name;
        }),
    ).toEqual(["z", "a", "b", "c", "d"]);
  });
});

describe("the legend", () => {
  const KINDS: Array<SiteMarkerKind> = ["sites", "units"];

  test("names every color once, and says what it means on either map", () => {
    expect(
      SITE_HEALTH_LEGEND.map((entry: SiteHealthLegendEntry): string => {
        return entry.label;
      }),
    ).toEqual(["Operational", "Degraded", "Offline", "No status"]);
    expect(
      SITE_HEALTH_LEGEND.map((entry: SiteHealthLegendEntry): SiteHealth => {
        return entry.health;
      }).sort(),
    ).toEqual([...SITE_HEALTH_WORST_FIRST].sort());
    for (const kind of KINDS) {
      const meanings: Array<string> = SITE_HEALTH_LEGEND.map(
        (entry: SiteHealthLegendEntry): string => {
          return entry.meaning[kind];
        },
      );
      expect(new Set<string>(meanings).size).toBe(SITE_HEALTH_LEGEND.length);
      expect(SITE_HEALTH_LEGEND_DESCRIPTION[kind]).toContain("no status yet");
    }
  });

  test("every health has a color of its own", () => {
    expect(new Set<string>(Object.values(SITE_HEALTH_COLORS)).size).toBe(
      SITE_HEALTH_WORST_FIRST.length,
    );
  });

  // White was 2.1:1 on the amber and 3.8:1 on the red (WCAG AA is 4.5:1).
  test("a marker's count can be read on each of them", () => {
    for (const health of SITE_HEALTH_WORST_FIRST) {
      expect([
        health,
        getContrastRatio(
          parseColor(SITE_HEALTH_TEXT_COLOR)!,
          parseColor(SITE_HEALTH_COLORS[health])!,
        ) >= 4.5,
      ]).toEqual([health, true]);
    }
  });
});
