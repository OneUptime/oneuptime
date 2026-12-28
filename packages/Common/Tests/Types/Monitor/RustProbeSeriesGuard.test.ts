import {
  VMwareMetricDefinition,
  getAllVMwareMetrics,
} from "../../../Types/Monitor/VMwareMetricCatalog";
import {
  XcpNgMetricDefinition,
  getAllXcpNgMetrics,
} from "../../../Types/Monitor/XcpNgMetricCatalog";
import {
  POWERMAX_LABELS,
  POWERMAX_METRICS,
} from "../../../Types/StorageArray/Platforms/Dell/PowerMax/PowerMaxSeries";
import {
  HPE_NIMBLE_LABELS,
  HPE_NIMBLE_METRICS,
} from "../../../Types/StorageArray/Platforms/HPE/Nimble/HpeNimbleSeries";
import {
  HPE_WSAPI_LABELS,
  HPE_WSAPI_METRICS,
} from "../../../Types/StorageArray/Platforms/HPE/Wsapi/HpeWsapiSeries";
import { readRustModuleSource } from "../../Helpers/RustSource";
import { describe, expect, test } from "@jest/globals";
import path from "path";

/*
 * A PROBE SENDS THE SERIES THE MONITOR FORMS AND THE PAGES KNOW.
 *
 * A probe reads a vCenter, an XCP-ng pool and many storage arrays by itself,
 * and names what it sends. The forms, the alert templates and the pages know
 * the same series, and their labels, from Types. A name that one of the two
 * has alone finds no reading: the monitor is made, never opens an incident,
 * and nothing says so.
 */

const CRATES: string = path.resolve(__dirname, "../../../../../rust/crates");
const PROBE: string = path.join(CRATES, "ou-probe/src");
const INVENTORY: string = path.join(
  CRATES,
  "ou-telemetry/src/inventory/storage_array",
);

// OneUptime's agent sends these, where its collector is told to; a probe does not.
const VMWARE_SERIES_OF_THE_AGENT_ALONE: Array<string> = [
  "vcenter.host.memory.active",
  "vcenter.host.memory.ballooned",
  "vcenter.host.memory.granted",
  "vcenter.vm.cpu.time",
  "vcenter.vm.memory.granted",
  "vcenter.vm.network.broadcast.packet.rate",
  "vcenter.vm.network.multicast.packet.rate",
];

// The server works out the "oneuptime." series itself.
const vmware: Array<string> = getAllVMwareMetrics()
  .map((metric: VMwareMetricDefinition): string => {
    return metric.metricName;
  })
  .filter((name: string): boolean => {
    return !name.startsWith("oneuptime.");
  });

const SERVER_OR_PLUGIN_XCP_SERIES: RegExp = /^xcp_(ng\.|xostor_)/;

/*
 * The server works out "xcp_ng." series itself, and XOSTOR's come from Xen
 * Orchestra's own plugin. The probe writes XAPI-record series with "xcp_" in
 * full and prefixes "xcp_" onto the RRD names it holds.
 */
const xcpNg: Array<string> = getAllXcpNgMetrics()
  .map((metric: XcpNgMetricDefinition): string => {
    return metric.metricName;
  })
  .filter((name: string): boolean => {
    return name.startsWith("xcp_") && !SERVER_OR_PLUGIN_XCP_SERIES.test(name);
  });

const READ_BY_A_PROBE: Array<
  [string, string, Array<string>, Array<string>, string | undefined]
> = [
  ["a vCenter", "vmware", vmware, VMWARE_SERIES_OF_THE_AGENT_ALONE, undefined],
  ["an XCP-ng pool", "xcp_ng", xcpNg, [], "xcp_"],
  [
    "a Dell PowerMax",
    "storage_array/powermax.rs",
    [...Object.values(POWERMAX_METRICS), ...Object.values(POWERMAX_LABELS)],
    [],
    undefined,
  ],
  [
    "an HPE Nimble or Alletra 5000/6000",
    "storage_array/hpe_nimble.rs",
    [...Object.values(HPE_NIMBLE_METRICS), ...Object.values(HPE_NIMBLE_LABELS)],
    [],
    undefined,
  ],
  [
    "an HPE 3PAR, Primera or Alletra 9000",
    "storage_array/hpe_wsapi.rs",
    [...Object.values(HPE_WSAPI_METRICS), ...Object.values(HPE_WSAPI_LABELS)],
    [],
    undefined,
  ],
];

describe("the series and labels a probe sends", () => {
  test.each(READ_BY_A_PROBE)(
    "of %s are those the forms and the pages know",
    (
      _what: string,
      module: string,
      known: Array<string>,
      notSent: Array<string>,
      dynamicPrefix: string | undefined,
    ) => {
      const probe: string = readRustModuleSource(path.join(PROBE, module));

      expect(known.length).toBeGreaterThan(50);
      expect(
        known
          .filter((name: string): boolean => {
            if (probe.includes(`"${name}"`)) {
              return false;
            }

            if (dynamicPrefix && name.startsWith(dynamicPrefix)) {
              return !probe.includes(`"${name.slice(dynamicPrefix.length)}"`);
            }

            return true;
          })
          .sort(),
      ).toEqual(notSent);
    },
  );
});

function namesIn(source: string, pattern: RegExp): Array<string> {
  return [...source.matchAll(pattern)].map(
    (match: RegExpMatchArray): string => {
      return match[1]!;
    },
  );
}

// What a reading's labels are asked for by, and not what a row is given.
const LABEL_READ: RegExp = /(?<!row\.)\blabel\("([a-z0-9_]+)"\)/g;

describe("the series and labels the inventory of a storage array reads", () => {
  test("of a Dell PowerMax are those a probe sends", () => {
    const inventory: string = readRustModuleSource(
      path.join(INVENTORY, "power_max.rs"),
    );
    const series: Array<string> = namesIn(
      inventory,
      /"(powermax_[a-z0-9_]*[a-z0-9])"/g,
    );

    expect(series.length).toBeGreaterThan(30);
    expect(Object.values(POWERMAX_METRICS)).toEqual(
      expect.arrayContaining(series),
    );
    expect(Object.values(POWERMAX_LABELS)).toEqual(
      expect.arrayContaining(namesIn(inventory, LABEL_READ)),
    );
  });

  // Both families are read by one module, which takes the name of a series apart.
  test("of HPE's arrays are those a probe sends", () => {
    const inventory: string = readRustModuleSource(
      path.join(INVENTORY, "hpe.rs"),
    );
    const known: Array<string> = [
      ...Object.values(HPE_NIMBLE_METRICS),
      ...Object.values(HPE_WSAPI_METRICS),
    ];
    const read: Array<string> = namesIn(
      inventory,
      /^ *(?:let \w+ = )?match says \{\n([\s\S]*?)^ *\}/gm,
    ).flatMap((arms: string): Array<string> => {
      return namesIn(arms, /"([a-z0-9_]+)"(?=\s*(?:\||=>))/g);
    });

    expect(read.length).toBeGreaterThan(15);
    expect(
      read.filter((name: string): boolean => {
        return !known.some((series: string): boolean => {
          return series.endsWith(`_${name}`);
        });
      }),
    ).toEqual([]);
    expect([
      ...Object.values(HPE_NIMBLE_LABELS),
      ...Object.values(HPE_WSAPI_LABELS),
    ]).toEqual(expect.arrayContaining(namesIn(inventory, LABEL_READ)));
  });
});
