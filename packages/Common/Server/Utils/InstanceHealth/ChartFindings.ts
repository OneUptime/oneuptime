import { promises as fs } from "fs";
import {
  InstallationHealthChartFinding,
  parseChartFindings,
} from "../../../Types/InstallationHealth/ChartFindings";

/*
 * WHAT THE HELM CHART FOUND AS IT RENDERED, FOR ONEUPTIME HEALTH (#12860)
 *
 * The chart renders the warnings helm install and helm upgrade print
 * (NOTES.txt) into the ConfigMap <release>-chart-findings, mounts it into
 * the app pod, and says where in CHART_FINDINGS_FILE
 * (HelmChart/Public/oneuptime/charts/oneuptime-partials/templates/_chart-findings.tpl). Read on every
 * ask, never kept: the kubelet updates a mounted ConfigMap in place, so a
 * helm upgrade that changes the findings shows on the Health page without a
 * restart.
 */

// The setting the chart sets to the findings' file in the app pod.
export const CHART_FINDINGS_FILE_SETTING: string = "CHART_FINDINGS_FILE";

/*
 * The chart's findings: undefined where no chart said it writes them
 * (CHART_FINDINGS_FILE unset: Docker Compose, or a chart from before them),
 * and null where it did and the file could not be read or is not the
 * chart's - which the Health page says, and never takes for "nothing to
 * say". Never throws: a reader that threw would take the runtime facts read
 * beside it down too.
 */
export async function readChartFindings(options?: {
  env?: NodeJS.ProcessEnv | undefined;
  readFile?: ((path: string) => Promise<string>) | undefined;
}): Promise<Array<InstallationHealthChartFinding> | null | undefined> {
  const env: NodeJS.ProcessEnv = options?.env || process.env;
  const file: string = (env[CHART_FINDINGS_FILE_SETTING] || "").trim();

  if (!file) {
    return undefined;
  }

  const readFile: (path: string) => Promise<string> =
    options?.readFile ||
    ((path: string): Promise<string> => {
      return fs.readFile(path, "utf8");
    });

  try {
    return parseChartFindings(JSON.parse(await readFile(file)));
  } catch {
    return null;
  }
}
