import { describe, expect, test } from "@jest/globals";
import NotEqualOrNull from "Common/Types/BaseDatabase/NotEqualOrNull";
import ObjectID from "Common/Types/ObjectID";
import {
  Translator,
  getGlobalTranslator,
} from "Common/UI/Utils/TranslateTemplate";
import { DeviceHealthCounts } from "Common/Utils/NetworkDevice/DeviceHealthStateUtil";
import {
  contentsClassName,
  describeDevicesOfSite,
  describeMonitorsOfSite,
  describeSiteContents,
} from "../../FeatureSet/Dashboard/src/Components/NetworkSite/SiteContents";
import {
  describeAddFailure,
  getMonitorsToAddQuery,
} from "../../FeatureSet/Dashboard/src/Components/NetworkSite/SiteMonitors";
import {
  MONITOR_SITE_FACET_KEY,
  MONITOR_SITE_FACET_QUERY_FIELD,
  isQueryScopedToNetworkSite,
} from "../../FeatureSet/Dashboard/src/Components/Monitor/MonitorFacets";

/*
 * THE MONITORS AT A NETWORK SITE, IN WORDS AND QUERIES (#22009): what a
 * site's status is made of, as the site cards, the map's card and the tree
 * say it, and what the site's Monitors tab asks and answers. A site with
 * devices only must read exactly as it did.
 */

const SITE_ID: ObjectID = new ObjectID("33333333-3333-4333-8333-333333333333");
const translator: Translator = getGlobalTranslator();

function counts(some: Partial<DeviceHealthCounts>): DeviceHealthCounts {
  const { healthy = 0, down = 0, degraded = 0, unknown = 0 } = some;
  return {
    healthy,
    down,
    degraded,
    unknown,
    total: healthy + down + degraded + unknown,
  };
}

describe("what a site is made of", () => {
  test.each([
    [{ healthy: 1 }, "1 device"],
    [{ healthy: 126, unknown: 2 }, "128 devices"],
    [{ healthy: 4, down: 1 }, "1 down of 5 devices"],
    [{ down: 1 }, "1 down of 1 device"],
    [{ healthy: 4, degraded: 2 }, "2 degraded of 6 devices"],
    [
      { healthy: 124, down: 3, degraded: 1 },
      "3 down, 1 degraded of 128 devices",
    ],
    [{ healthy: 1233, down: 1 }, "1 down of 1,234 devices"],
  ])("devices %j: %s", (some: Partial<DeviceHealthCounts>, words: string) => {
    expect(describeDevicesOfSite(counts(some), translator)).toBe(words);
  });

  // A monitor is offline, as its status is called; a device is down.
  test.each([
    [{ healthy: 1 }, "1 monitor"],
    [{ healthy: 3, unknown: 1 }, "4 monitors"],
    [{ healthy: 3, down: 1 }, "1 offline of 4 monitors"],
    [{ degraded: 1 }, "1 degraded of 1 monitor"],
    [
      { healthy: 1, down: 2, degraded: 1 },
      "2 offline, 1 degraded of 4 monitors",
    ],
  ])("monitors %j: %s", (some: Partial<DeviceHealthCounts>, words: string) => {
    expect(describeMonitorsOfSite(counts(some), translator)).toBe(words);
  });

  test("the devices first, then the monitors, and a kind the site has none of is not named", () => {
    const deviceStats: DeviceHealthCounts = counts({ healthy: 2 });
    const monitorStats: DeviceHealthCounts = counts({ healthy: 3, down: 1 });

    expect(describeSiteContents({ deviceStats, monitorStats })).toEqual([
      "2 devices",
      "1 offline of 4 monitors",
    ]);
    // Devices only: the one phrase a site had before monitors were counted.
    expect(
      describeSiteContents({ deviceStats, monitorStats: counts({}) }),
    ).toEqual(["2 devices"]);
    expect(
      describeSiteContents({ deviceStats: counts({}), monitorStats }),
    ).toEqual(["1 offline of 4 monitors"]);
    expect(
      describeSiteContents({
        deviceStats: counts({}),
        monitorStats: counts({}),
      }),
    ).toEqual([]);
  });

  test("in color only for what needs a look, red before amber", () => {
    expect(contentsClassName(counts({ healthy: 4, unknown: 2 }))).toContain(
      "gray",
    );
    expect(contentsClassName(counts({ healthy: 4, degraded: 1 }))).toContain(
      "amber",
    );
    expect(contentsClassName(counts({ down: 1, degraded: 9 }))).toContain(
      "red",
    );
  });
});

describe("Add Monitors", () => {
  test("offers the live monitors that are not at this site, those at none too", () => {
    const query: ReturnType<typeof getMonitorsToAddQuery> =
      getMonitorsToAddQuery(SITE_ID);

    expect(query.isArchived).toBe(false);
    expect(query.siteId).toBeInstanceOf(NotEqualOrNull);
    expect(query.siteId.value).toBe(SITE_ID.toString());
  });

  test("says nothing when all were added", () => {
    expect(
      describeAddFailure(
        { added: 3, total: 3, firstError: undefined },
        translator,
      ),
    ).toBeNull();
  });

  test("says why when none was, and how many when some were", () => {
    const why: string = "You do not have permission to edit this monitor.";

    expect(
      describeAddFailure({ added: 0, total: 2, firstError: why }, translator),
    ).toBe(`Could not add the monitors: ${why}`);
    expect(
      describeAddFailure({ added: 2, total: 3, firstError: why }, translator),
    ).toBe(`Added 2 of 3 monitors. ${why}`);
  });
});

describe("a list of the monitors at one site", () => {
  test("is known by its query, so it can leave out the site's chip and column", () => {
    expect(isQueryScopedToNetworkSite({ siteId: SITE_ID })).toBe(true);
    expect(
      isQueryScopedToNetworkSite({ siteId: SITE_ID, isArchived: false }),
    ).toBe(true);
    expect(isQueryScopedToNetworkSite({ isArchived: false })).toBe(false);
    expect(isQueryScopedToNetworkSite(undefined)).toBe(false);
  });

  test("the chip filters by the monitor's own column, under a key of its own", () => {
    // A saved view and the address keep the key: it may not change.
    expect(MONITOR_SITE_FACET_KEY).toBe("monitorSite");
    expect(MONITOR_SITE_FACET_QUERY_FIELD).toBe("siteId");
  });
});
