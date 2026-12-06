import Probe from "../../../../Models/DatabaseModels/Probe";
import ProbeService from "../../../../Server/Services/ProbeService";
import { FleetProbeDescriptor } from "../../../../Server/Utils/Probe/ProbeReplicaDiagnosticsStore";
import ProbesForFleetDiagnostics from "../../../../Server/Utils/Probe/ProbesForFleetDiagnostics";
import SortOrder from "../../../../Types/BaseDatabase/SortOrder";
import ObjectID from "../../../../Types/ObjectID";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { SpyInstance } from "jest-mock";

/*
 * THE PROBES ONEUPTIME HEALTH READS THE REPLICAS OF (#12956): every
 * connected global probe first, by name, then the custom probes that
 * reported last, up to the number - so on an install with more connected
 * custom probes than that, a global probe's findings are never left out.
 */

function probeId(index: number): ObjectID {
  return new ObjectID(
    `aaaaaaaa-0000-4000-8000-${index.toString().padStart(12, "0")}`,
  );
}

function probes(from: number, count: number, prefix: string): Array<Probe> {
  return Array.from({ length: count }, (_value: unknown, offset: number) => {
    const each: Probe = new Probe();

    each.id = probeId(from + offset);
    each.name = `${prefix} ${from + offset}`;

    return each;
  });
}

interface FindByOptions {
  query: Record<string, unknown>;
  select: Record<string, unknown>;
  sort: Record<string, unknown>;
  limit: number;
  skip: number;
  props: Record<string, unknown>;
}

// ProbeService.findBy, answering the global and the custom probes' queries.
function answer(data: {
  global: Array<Probe>;
  custom: Array<Probe>;
}): SpyInstance<(options: FindByOptions) => Promise<Array<Probe>>> {
  return jest.spyOn(ProbeService, "findBy").mockImplementation((async (
    options: FindByOptions,
  ) => {
    const list: Array<Probe> =
      options.query["isGlobalProbe"] === true ? data.global : data.custom;

    return list.slice(0, options.limit);
  }) as never) as unknown as SpyInstance<
    (options: FindByOptions) => Promise<Array<Probe>>
  >;
}

function idsOf(read: Array<FleetProbeDescriptor>): Array<string> {
  return read.map((probe: FleetProbeDescriptor): string => {
    return probe.id.toString();
  });
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("the probes OneUptime Health reads the replicas of", () => {
  test("with 250 connected custom probes and 2 global probes, the global probes are read, first", async () => {
    const global: Array<Probe> = probes(1, 2, "Global");
    const custom: Array<Probe> = probes(100, 250, "Custom");

    answer({ global, custom });

    const read: Array<FleetProbeDescriptor> =
      await ProbesForFleetDiagnostics.read(200);

    expect(read.length).toBe(200);
    expect(idsOf(read).slice(0, 2)).toEqual([
      probeId(1).toString(),
      probeId(2).toString(),
    ]);
    expect(read[0]!.name).toBe("Global 1");
    // Then the custom probes, as many as there is room for.
    expect(idsOf(read).slice(2)).toEqual(
      idsOf(
        custom.slice(0, 198).map((probe: Probe): FleetProbeDescriptor => {
          return { id: probe.id!, name: probe.name };
        }),
      ),
    );
  });

  test("asks for the connected global probes by name, then the custom probes that reported last, for the room left", async () => {
    const findBy: SpyInstance<
      (options: FindByOptions) => Promise<Array<Probe>>
    > = answer({ global: probes(1, 3, "Global"), custom: probes(10, 5, "C") });

    await ProbesForFleetDiagnostics.read(200);

    expect(findBy).toHaveBeenCalledTimes(2);

    const [globalAsk, customAsk]: Array<FindByOptions> = findBy.mock.calls.map(
      (call: [FindByOptions]): FindByOptions => {
        return call[0];
      },
    );

    expect(globalAsk!.query).toEqual({
      connectionStatus: "connected",
      isGlobalProbe: true,
    });
    expect(globalAsk!.sort).toEqual({ name: SortOrder.Ascending });
    expect(globalAsk!.limit).toBe(200);
    expect(globalAsk!.props).toEqual({ isRoot: true });

    expect(customAsk!.query).toEqual({
      connectionStatus: "connected",
      isGlobalProbe: false,
    });
    expect(customAsk!.sort).toEqual({ lastAlive: SortOrder.Descending });
    expect(customAsk!.limit).toBe(197);
    expect(customAsk!.props).toEqual({ isRoot: true });
  });

  test("asks for no custom probe once the global probes fill the number", async () => {
    const findBy: SpyInstance<
      (options: FindByOptions) => Promise<Array<Probe>>
    > = answer({ global: probes(1, 5, "Global"), custom: probes(10, 5, "C") });

    const read: Array<FleetProbeDescriptor> =
      await ProbesForFleetDiagnostics.read(5);

    expect(idsOf(read)).toEqual(
      [1, 2, 3, 4, 5].map((index: number): string => {
        return probeId(index).toString();
      }),
    );
    expect(findBy).toHaveBeenCalledTimes(1);
  });

  test("leaves out a probe without an id, and lists a probe once", async () => {
    const noId: Probe = new Probe();
    noId.name = "No id";
    const twice: Array<Probe> = probes(1, 1, "Global");

    answer({ global: [noId, ...twice], custom: [...twice] });

    expect(idsOf(await ProbesForFleetDiagnostics.read(10))).toEqual([
      probeId(1).toString(),
    ]);
  });

  test("reads none for a number of none", async () => {
    const findBy: SpyInstance<
      (options: FindByOptions) => Promise<Array<Probe>>
    > = answer({ global: probes(1, 1, "Global"), custom: [] });

    expect(await ProbesForFleetDiagnostics.read(0)).toEqual([]);
    expect(findBy).not.toHaveBeenCalled();
  });
});
