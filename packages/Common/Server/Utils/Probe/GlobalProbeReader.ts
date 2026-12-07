import ProbeService from "../../Services/ProbeService";
import Probe from "../../../Models/DatabaseModels/Probe";
import ObjectID from "../../../Types/ObjectID";

/*
 * WHETHER A PROBE IS A GLOBAL PROBE, READ ONCE FOR EACH PROBE.
 *
 * A global probe is the server's: its operator runs it, and it checks the
 * monitors of every project that picks it. A project's own probe runs on
 * its project's machines. What a probe's /alive is told, and what is kept
 * of what a probe sends of itself, turn on which of the two it is, so
 * every feature that asks reads it here: once read, it serves them all.
 *
 * It is read from Postgres the first time a probe is asked about, then
 * remembered in this process: a probe never becomes a global probe, nor
 * stops being one. A probe that is not found is not a global probe. A read
 * that fails throws and is not remembered, so the next ask reads again;
 * each caller says what it leaves out while it cannot tell.
 */

// The most probes remembered; past it, they are read again.
export const MAX_REMEMBERED_PROBES: number = 10000;

const isGlobalByProbeId: Map<string, boolean> = new Map();

export default class GlobalProbeReader {
  public static async isGlobalProbe(probeId: ObjectID): Promise<boolean> {
    const key: string = probeId.toString();
    const known: boolean | undefined = isGlobalByProbeId.get(key);

    if (known !== undefined) {
      return known;
    }

    const probe: Probe | null = await ProbeService.findOneById({
      id: probeId,
      select: { _id: true, isGlobalProbe: true },
      props: { isRoot: true },
    });
    const isGlobal: boolean = probe?.isGlobalProbe === true;

    if (isGlobalByProbeId.size >= MAX_REMEMBERED_PROBES) {
      isGlobalByProbeId.clear();
    }

    isGlobalByProbeId.set(key, isGlobal);

    return isGlobal;
  }

  // Forget what was read: for tests.
  public static forget(): void {
    isGlobalByProbeId.clear();
  }
}
