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
];

const REASON: string = "{{reason}}";

// The reason is in the words of the host, or of what kept the probe from it.
const WARNINGS_WITH_A_REASON: Array<string> = [
  translationKey("Name and CPU count: {{reason}}"),
  translationKey("CPU usage: {{reason}}"),
  translationKey("Disks: {{reason}}"),
  translationKey("Network traffic: {{reason}}"),
  translationKey("Disk activity: {{reason}}"),
  translationKey("Services: {{reason}}"),
  translationKey("Processes: {{reason}}"),
];

const SERVICES: string = "Services: ";

const translateWarning: (warning: string, translator: Translator) => string = (
  warning: string,
  translator: Translator,
): string => {
  if (WARNINGS.includes(warning)) {
    return translator.translateText(warning) || warning;
  }

  for (const template of WARNINGS_WITH_A_REASON) {
    const opening: string = template.replace(REASON, "");

    if (warning.startsWith(opening)) {
      return translator.translateTemplate(template, {
        reason: warning.slice(opening.length),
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
