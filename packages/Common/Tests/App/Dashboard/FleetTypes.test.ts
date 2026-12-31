import { describe, expect, test } from "@jest/globals";
import { AgentKind } from "../../../../App/FeatureSet/Dashboard/src/Components/AgentVersion/AgentKind";
import FleetShow, {
  FLEET_UPDATE_AVAILABLE_QUERY,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Fleet/FleetShow";
import {
  DEFAULT_FLEET_SORT,
  FLEET_KINDS,
  FLEET_TROUBLESHOOT_STEPS,
  FleetConnectionStatus,
  FleetCounts,
  FleetItem,
  FleetKind,
  FleetSort,
  FleetTroubleshootKind,
  canFleetItemUpgrade,
  doesFleetItemNeedAttention,
  filterFleetItems,
  getFleetCounts,
  getFleetKinds,
  getFleetShowOptions,
  matchFleetItems,
  sortFleetItems,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Fleet/FleetTypes";
import {
  FleetView,
  getDefaultFleetView,
  readFleetView,
  toFleetUrlParams,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Fleet/FleetUrlState";
import Probe from "../../../Models/DatabaseModels/Probe";
import Route from "../../../Types/API/Route";

/*
 * INVENTORY > FLEET: THE LIST'S OWN LOGIC (#11670, #11262).
 *
 * What the choices above the list count, what each of them, the type and the
 * search leave, the order of the rows, and the address that keeps all of it.
 */

function item(
  name: string,
  status: FleetConnectionStatus,
  more: Partial<FleetItem> = {},
): FleetItem {
  const kind: FleetKind = more.kind || FleetKind.DockerAgent;
  return {
    id: `${kind}:${name}`,
    name: name,
    kind: kind,
    status: status,
    isOutdated: false,
    resourceRoute: new Route("/dashboard/project/inventory/fleet"),
    ...more,
  };
}

function namesOf(items: ReadonlyArray<FleetItem>): Array<string> {
  return items.map((row: FleetItem): string => {
    return row.name;
  });
}

const FLEET: ReadonlyArray<FleetItem> = [
  item("docker-1", FleetConnectionStatus.Connected, { version: "0.140.0" }),
  item("docker-2", FleetConnectionStatus.Connected, {
    version: "0.130.0",
    isOutdated: true,
  }),
  item("docker-3", FleetConnectionStatus.Disconnected, {
    version: "0.130.0",
    isOutdated: true,
  }),
  item("eu-west", FleetConnectionStatus.Disconnected, {
    kind: FleetKind.Probe,
  }),
  item("AWS Production", FleetConnectionStatus.Error, {
    kind: FleetKind.CloudConnection,
    statusDetail: "AccessDenied: sts:AssumeRole failed",
  }),
  item("AWS Sandbox", FleetConnectionStatus.Paused, {
    kind: FleetKind.CloudConnection,
  }),
];

describe("what the choices above the list count", () => {
  test("each counts the rows it shows; a row that is down and old is in both", () => {
    const counts: FleetCounts = getFleetCounts(FLEET);

    expect(counts).toEqual({
      [FleetShow.All]: 6,
      [FleetShow.NeedsAttention]: 3,
      [FleetShow.UpdateAvailable]: 2,
      [FleetShow.Connected]: 2,
      [FleetShow.Paused]: 1,
    });

    for (const show of Object.values(FleetShow)) {
      expect(
        filterFleetItems(FLEET, { show: show, kind: null, search: "" }),
      ).toHaveLength(counts[show]);
    }
  });

  test("what is connected, down and paused is all there is", () => {
    const counts: FleetCounts = getFleetCounts(FLEET);

    expect(
      counts[FleetShow.Connected] +
        counts[FleetShow.NeedsAttention] +
        counts[FleetShow.Paused],
    ).toBe(counts[FleetShow.All]);
  });

  test("Paused is a choice while something is paused, or while it is picked", () => {
    const valuesOf: (
      items: ReadonlyArray<FleetItem>,
      selected: FleetShow,
    ) => Array<string> = (
      items: ReadonlyArray<FleetItem>,
      selected: FleetShow,
    ): Array<string> => {
      return getFleetShowOptions(getFleetCounts(items), selected).map(
        (option: { value: string }): string => {
          return option.value;
        },
      );
    };
    const running: ReadonlyArray<FleetItem> = FLEET.slice(0, 5);

    expect(valuesOf(FLEET, FleetShow.All)).toContain(FleetShow.Paused);
    expect(valuesOf(running, FleetShow.All)).toEqual([
      FleetShow.All,
      FleetShow.NeedsAttention,
      FleetShow.UpdateAvailable,
      FleetShow.Connected,
    ]);
    expect(valuesOf(running, FleetShow.Paused)).toContain(FleetShow.Paused);
  });
});

describe("what the type and the search leave", () => {
  test.each([
    // A name, in any case.
    ["DOCKER-2", ["docker-2"]],
    // What kind of thing it is.
    ["custom probe", ["eu-west"]],
    // A version.
    ["0.130", ["docker-2", "docker-3"]],
    // What its last read failed with.
    ["assumerole", ["AWS Production"]],
    ["  ", namesOf(FLEET)],
    ["does not exist", []],
  ])("a search for %j", (search: string, expected: Array<string>) => {
    expect(
      namesOf(matchFleetItems(FLEET, { kind: null, search: search })),
    ).toEqual(expected);
  });

  test("a search for a type in the reader's language finds it, and so does the English one", () => {
    const german: (text: string) => string = (text: string): string => {
      return text === FLEET_KINDS[FleetKind.Probe].label
        ? "Benutzerdefinierte Sonde"
        : text;
    };

    for (const search of ["sonde", "custom probe"]) {
      expect(
        namesOf(matchFleetItems(FLEET, { kind: null, search }, german)),
      ).toEqual(["eu-west"]);
    }
  });

  test("a type, a search and a choice together", () => {
    expect(
      namesOf(
        filterFleetItems(FLEET, {
          show: FleetShow.NeedsAttention,
          kind: FleetKind.DockerAgent,
          search: "0.130",
        }),
      ),
    ).toEqual(["docker-3"]);
  });

  test("the types to pick from are the ones there are, by name, and the one that is picked", () => {
    expect(getFleetKinds(FLEET, null)).toEqual([
      FleetKind.CloudConnection,
      FleetKind.Probe,
      FleetKind.DockerAgent,
    ]);
    expect(getFleetKinds([], FleetKind.Runner)).toEqual([FleetKind.Runner]);
  });
});

describe("the order of the rows", () => {
  const MINUTE: number = 60 * 1000;
  const now: number = new Date("2026-12-29T12:00:00.000Z").getTime();
  const ago: (minutes: number) => Date = (minutes: number): Date => {
    return new Date(now - minutes * MINUTE);
  };
  const rows: ReadonlyArray<FleetItem> = [
    item("node-10", FleetConnectionStatus.Connected, {
      lastSeenAt: ago(1),
      version: "0.167.0",
    }),
    item("node-9", FleetConnectionStatus.Connected, {
      lastSeenAt: ago(2),
      version: "0.99.0",
      isOutdated: true,
    }),
    item("node-2", FleetConnectionStatus.Connected, { lastSeenAt: ago(3) }),
    item("retired", FleetConnectionStatus.Disconnected, {
      lastSeenAt: ago(90 * 24 * 60),
      version: "0.80.0",
    }),
    item("never-seen", FleetConnectionStatus.Disconnected),
    item("just-stopped", FleetConnectionStatus.Disconnected, {
      lastSeenAt: ago(12),
    }),
    item("denied", FleetConnectionStatus.Error, { lastSeenAt: ago(600) }),
    item("off", FleetConnectionStatus.Paused),
  ];
  const sortedBy: (
    column: FleetSort["column"],
    isDescending?: boolean,
  ) => Array<string> = (
    column: FleetSort["column"],
    isDescending: boolean = false,
  ): Array<string> => {
    return namesOf(
      sortFleetItems(rows, { column: column, isDescending: isDescending }),
    );
  };

  test("as it opens: what is wrong first, what stopped last before what has long been silent, then what is old", () => {
    expect(namesOf(sortFleetItems(rows))).toEqual([
      "denied",
      "just-stopped",
      "retired",
      "never-seen",
      "off",
      "node-9",
      "node-2",
      "node-10",
    ]);
    expect(sortedBy("status")).toEqual(namesOf(sortFleetItems(rows)));
  });

  test("numbers in a name count as numbers", () => {
    expect(
      sortedBy("name").filter((name: string): boolean => {
        return name.startsWith("node-");
      }),
    ).toEqual(["node-2", "node-9", "node-10"]);
  });

  test("a version or a time nobody knows is last, whichever way it is sorted", () => {
    expect(sortedBy("version").slice(0, 3)).toEqual([
      "retired",
      "node-9",
      "node-10",
    ]);
    expect(sortedBy("version", true).slice(0, 3)).toEqual([
      "node-10",
      "node-9",
      "retired",
    ]);
    expect(sortedBy("lastSeenAt", true)[0]).toBe("node-10");
    expect(sortedBy("lastSeenAt")[0]).toBe("retired");

    for (const isDescending of [true, false]) {
      expect(sortedBy("lastSeenAt", isDescending).slice(-2).sort()).toEqual([
        "never-seen",
        "off",
      ]);
    }
  });

  test("the rows it is given stay as they are", () => {
    const before: Array<string> = namesOf(rows);
    sortFleetItems(rows, { column: "name", isDescending: true });
    expect(namesOf(rows)).toEqual(before);
  });
});

describe("what can be done about a row", () => {
  test("one that is down or failed needs someone; a paused one does not", () => {
    expect(
      Object.values(FleetConnectionStatus).filter(
        (status: FleetConnectionStatus): boolean => {
          return doesFleetItemNeedAttention(item("one", status));
        },
      ),
    ).toEqual([
      FleetConnectionStatus.Disconnected,
      FleetConnectionStatus.Error,
    ]);
  });

  test("an upgrade is offered where Fleet can say how", () => {
    const connected: FleetConnectionStatus = FleetConnectionStatus.Connected;

    expect(
      canFleetItemUpgrade(
        item("old", connected, {
          agentKind: AgentKind.DockerAgent,
          version: "0.130.0",
          latestVersion: "0.167.0",
          isOutdated: true,
        }),
      ),
    ).toBe(true);
    expect(
      canFleetItemUpgrade(
        item("old probe", connected, {
          kind: FleetKind.Probe,
          probeRecord: new Probe(),
          isOutdated: true,
        }),
      ),
    ).toBe(true);
    expect(
      canFleetItemUpgrade(
        item("nothing to say", connected, { isOutdated: true }),
      ),
    ).toBe(false);
    expect(canFleetItemUpgrade(item("new", connected))).toBe(false);
  });

  test("every kind of row has steps for when it is down", () => {
    for (const kind of Object.values(FleetKind)) {
      expect(FLEET_KINDS[kind].label).not.toBe("");
      expect(
        FLEET_TROUBLESHOOT_STEPS[FLEET_KINDS[kind].troubleshootKind].length,
      ).toBeGreaterThanOrEqual(3);
    }
    expect(
      new Set(
        Object.values(FLEET_KINDS).map(
          (definition: {
            troubleshootKind: FleetTroubleshootKind;
          }): FleetTroubleshootKind => {
            return definition.troubleshootKind;
          },
        ),
      ).size,
    ).toBe(Object.values(FleetTroubleshootKind).length);
  });
});

describe("the address", () => {
  const read: (address: string) => FleetView = (address: string): FleetView => {
    const params: URLSearchParams = new URLSearchParams(address);
    return readFleetView((name: string): string | null => {
      return params.get(name);
    });
  };
  const write: (view: FleetView) => string = (view: FleetView): string => {
    const params: URLSearchParams = new URLSearchParams();
    for (const [name, value] of Object.entries(toFleetUrlParams(view))) {
      if (value !== null) {
        params.set(name, value);
      }
    }
    return params.toString();
  };

  test("Fleet as it opens has nothing in its address", () => {
    expect(write(getDefaultFleetView())).toBe("");
    expect(read("")).toEqual(getDefaultFleetView());
  });

  test("says what is shown, and opens the same again", () => {
    const view: FleetView = {
      show: FleetShow.NeedsAttention,
      kind: FleetKind.DockerAgent,
      search: "edge & co",
      sort: { column: "lastSeenAt", isDescending: true },
      page: 3,
    };

    expect(write(view)).toBe(
      "show=needs-attention&type=docker-agent&search=edge+%26+co&sort=last-seen&order=desc&page=3",
    );
    expect(read(write(view))).toEqual(view);
  });

  test("a link that promises the old agents opens those", () => {
    expect(
      read(new URLSearchParams(FLEET_UPDATE_AVAILABLE_QUERY).toString()),
    ).toEqual({ ...getDefaultFleetView(), show: FleetShow.UpdateAvailable });
  });

  test("every choice, type and column can be read back", () => {
    for (const show of Object.values(FleetShow)) {
      expect(read(write({ ...getDefaultFleetView(), show })).show).toBe(show);
    }
    for (const kind of Object.values(FleetKind)) {
      expect(read(write({ ...getDefaultFleetView(), kind })).kind).toBe(kind);
    }
    for (const column of [
      "name",
      "kind",
      "status",
      "version",
      "lastSeenAt",
    ] as Array<FleetSort["column"]>) {
      for (const isDescending of [true, false]) {
        const sort: FleetSort = { column: column, isDescending: isDescending };
        expect(read(write({ ...getDefaultFleetView(), sort })).sort).toEqual(
          sort,
        );
      }
    }
  });

  test.each([
    "show=everything&type=toaster&sort=colour&order=up&page=0",
    "page=-2",
    "page=1.5",
    "page=99999999999",
    "page=two",
  ])("what cannot be read is as if it was not there: %s", (address: string) => {
    expect(read(address)).toEqual(getDefaultFleetView());
  });

  test("an order without a column is the order it opens in, and a search is no longer than an address can hold", () => {
    expect(read("order=desc").sort).toEqual(DEFAULT_FLEET_SORT);
    expect(read(`search=${"x".repeat(5000)}`).search).toHaveLength(200);
  });
});
