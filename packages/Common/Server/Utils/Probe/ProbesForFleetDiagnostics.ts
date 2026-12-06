import ProbeService from "../../Services/ProbeService";
import { FleetProbeDescriptor } from "./ProbeReplicaDiagnosticsStore";
import Probe, {
  ProbeConnectionStatus,
} from "../../../Models/DatabaseModels/Probe";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";

/*
 * THE PROBES ONEUPTIME HEALTH READS THE REPLICAS OF (#12956).
 *
 * OneUptime Health's findings about a probe's replicas, and the support
 * bundle, read what each connected probe's replicas report
 * (ProbeReplicaDiagnosticsStore), for at most a set number of probes. They
 * read the first ones PostgreSQL returned, custom probes included and in
 * no order: on an install with more connected custom probes than that -
 * OneUptime Cloud, a large company - the global probes could be left out,
 * though they are the ones the master admin runs and can fix, and their
 * findings went without a word.
 *
 * Every connected global probe comes first now (they are few), by name,
 * then the custom probes that reported last, up to the number.
 */
export default class ProbesForFleetDiagnostics {
  public static async read(
    maxProbes: number,
  ): Promise<Array<FleetProbeDescriptor>> {
    const max: number = Math.max(0, Math.floor(maxProbes));

    if (max === 0) {
      return [];
    }

    const globalProbes: Array<Probe> = await ProbeService.findBy({
      query: {
        connectionStatus: ProbeConnectionStatus.Connected,
        isGlobalProbe: true,
      },
      select: {
        _id: true,
        name: true,
      },
      sort: {
        name: SortOrder.Ascending,
      },
      limit: max,
      skip: 0,
      props: {
        isRoot: true,
      },
    });

    const room: number = max - globalProbes.length;

    const customProbes: Array<Probe> =
      room > 0
        ? await ProbeService.findBy({
            query: {
              connectionStatus: ProbeConnectionStatus.Connected,
              isGlobalProbe: false,
            },
            select: {
              _id: true,
              name: true,
            },
            sort: {
              lastAlive: SortOrder.Descending,
            },
            limit: room,
            skip: 0,
            props: {
              isRoot: true,
            },
          })
        : [];

    const seen: Set<string> = new Set<string>();
    const probes: Array<FleetProbeDescriptor> = [];

    for (const probe of [...globalProbes, ...customProbes]) {
      const id: string | undefined = probe.id?.toString();

      if (!probe.id || !id || seen.has(id)) {
        continue;
      }

      seen.add(id);
      probes.push({ id: probe.id, name: probe.name });
    }

    return probes;
  }
}
