import Probe from "Common/Models/DatabaseModels/Probe";
import { Translator } from "Common/UI/Utils/TranslateTemplate";

/*
 * The probes that may collect something a login is needed for: a host without
 * an agent, a vCenter, a storage array, a Xen Orchestra, an OpenStack cloud.
 * Their forms offer the same ones under the same names.
 *
 * Plain logic, free of React and of the routes, so App/Tests can read it.
 */

export interface CollectionProbeOption {
  label: string;
  value: string;
}

/*
 * The project's own and, on a self-hosted instance (billing off), the
 * instance's global probes, which are its operator's own. On OneUptime Cloud
 * a global probe is shared by every sign-up and never receives a credential,
 * so it is not offered. The server holds to the same rule.
 */
export function getCollectionProbes(
  probes: Array<Probe>,
  isBillingEnabled: boolean,
): Array<Probe> {
  return probes.filter((probe: Probe): boolean => {
    if (!probe._id) {
      return false;
    }

    return probe.isGlobalProbe !== true || !isBillingEnabled;
  });
}

export function getCollectionProbeOptions(
  probes: Array<Probe>,
  isBillingEnabled: boolean,
  translator: Translator,
): Array<CollectionProbeOption> {
  return getCollectionProbes(probes, isBillingEnabled).map(
    (probe: Probe): CollectionProbeOption => {
      const name: string =
        probe.name ||
        translator.translateTemplate("Probe {{id}}", {
          id: String(probe._id),
        });

      return {
        label:
          probe.isGlobalProbe === true
            ? translator.translateTemplate("{{name}} (this instance's probe)", {
                name: name,
              })
            : name,
        value: String(probe._id),
      };
    },
  );
}

/*
 * The probe a new connection starts on: the only one it may use, when there is
 * exactly one. With two there is no "the" probe, and with none the person adds
 * one first.
 */
export function getDefaultCollectionProbeId(
  probes: Array<Probe>,
  isBillingEnabled: boolean,
): string {
  const eligible: Array<Probe> = getCollectionProbes(probes, isBillingEnabled);

  return eligible.length === 1 ? String(eligible[0]!._id) : "";
}
