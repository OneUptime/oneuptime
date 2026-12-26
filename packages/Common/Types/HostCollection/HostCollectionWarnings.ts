import { translationKey, Translator } from "../Translator";
import {
  HostCollectionOptions,
  HostCollectionSummary,
} from "./HostProbeCollection";

/*
 * What a probe says of the parts of a host that it could not read. It sends
 * these sentences in English, with the summary of a collection and of a
 * connection test, and they are shown in the reader's language. The probe has
 * the same list (rust/crates/ou-probe/src/host/unread.rs); a test there
 * compares the two.
 */
const WARNINGS: Array<string> = [
  translationKey(
    "Services: Windows does not let this account read them. Use an administrator's account, or switch off Collect service states.",
  ),
  translationKey(
    "Services: Windows shows this account only some of them. Use an administrator's account, or switch off Collect service states.",
  ),
  translationKey(
    "CPU usage, network traffic and disk activity: Windows gives this account no performance counters. Add it to the group Performance Monitor Users.",
  ),
  translationKey(
    "Services: the probe reads them from systemd, which does not answer on this host. Switch off Collect service states to leave them out.",
  ),
  translationKey(
    "Processes: this host shows this account only its own, and not those of other users.",
  ),
];

const SYSTEM: string = "{{system}}";

const UNKNOWN_SYSTEM: string = translationKey(
  "Most of this host could not be read: it runs {{system}}, and the probe knows Linux, FreeBSD and OpenBSD only.",
);

const REASON: string = "{{reason}}";

/*
 * The reason is in the words of the host, or of what kept the probe from it,
 * unless it is the probe's own one.
 */
const WARNINGS_WITH_A_REASON: Array<string> = [
  translationKey("Name and CPU count: {{reason}}"),
  translationKey("CPU usage: {{reason}}"),
  translationKey("Memory: {{reason}}"),
  translationKey("Load average: {{reason}}"),
  translationKey("Uptime: {{reason}}"),
  translationKey("Disks: {{reason}}"),
  translationKey("Network traffic: {{reason}}"),
  translationKey("Disk activity: {{reason}}"),
  translationKey("Services: {{reason}}"),
  translationKey("Processes: {{reason}}"),
];

const NO_ANSWER: string = translationKey(
  "this host gave no answer that the probe can read.",
);

const SERVICES: string = "Services: ";

// What a warning has in the slot of a template, unless it is another sentence.
const readSlot: (
  warning: string,
  template: string,
  slot: string,
) => string | undefined = (
  warning: string,
  template: string,
  slot: string,
): string | undefined => {
  const opening: string = template.slice(0, template.indexOf(slot));
  const ending: string = template.slice(opening.length + slot.length);

  if (!warning.startsWith(opening) || !warning.endsWith(ending)) {
    return undefined;
  }

  return warning.slice(opening.length, warning.length - ending.length);
};

const translateWarning: (warning: string, translator: Translator) => string = (
  warning: string,
  translator: Translator,
): string => {
  if (WARNINGS.includes(warning)) {
    return translator.translateText(warning) || warning;
  }

  const system: string | undefined = readSlot(warning, UNKNOWN_SYSTEM, SYSTEM);

  if (system !== undefined) {
    return translator.translateTemplate(UNKNOWN_SYSTEM, { system: system });
  }

  for (const template of WARNINGS_WITH_A_REASON) {
    const reason: string | undefined = readSlot(warning, template, REASON);

    if (reason !== undefined) {
      return translator.translateTemplate(template, {
        reason:
          reason === NO_ANSWER
            ? translator.translateText(reason) || reason
            : reason,
      });
    }
  }

  // A newer probe may say what this version does not know.
  return warning;
};

/*
 * What to show of a summary's warnings. Services are not missed on a host that
 * is not to collect them: a connection test asks for them all the same, and
 * the last collection may be from before they were switched off.
 */
export const getHostCollectionWarnings: (data: {
  summary: HostCollectionSummary | undefined;
  options: HostCollectionOptions | undefined;
  translator: Translator;
}) => Array<string> = (data: {
  summary: HostCollectionSummary | undefined;
  options: HostCollectionOptions | undefined;
  translator: Translator;
}): Array<string> => {
  return (data.summary?.warnings || [])
    .filter((warning: string): boolean => {
      return (
        data.options?.collectServices !== false || !warning.startsWith(SERVICES)
      );
    })
    .map((warning: string): string => {
      return translateWarning(warning, data.translator);
    });
};
