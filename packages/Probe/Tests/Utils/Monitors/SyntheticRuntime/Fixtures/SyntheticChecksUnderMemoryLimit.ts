import fs from "fs";
import {
  PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY,
  PROBE_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES,
  PROBE_SYNTHETIC_MONITOR_MEMORY_BUDGET,
} from "../../../../../Config";
import SyntheticMonitor from "../../../../../Utils/Monitors/MonitorTypes/SyntheticMonitor";
import BrowserType from "Common/Types/Monitor/SyntheticMonitors/BrowserType";
import ScreenSizeType from "Common/Types/Monitor/SyntheticMonitors/ScreenSizeType";
import SyntheticMonitorResponse from "Common/Types/Monitor/SyntheticMonitors/SyntheticMonitorResponse";

/*
 * A PROBE'S SYNTHETIC CHECKS, IN A CGROUP WITH A MEMORY LIMIT (#12132).
 *
 * Run by SyntheticMemoryBudgetRuntime.test.ts inside a transient systemd
 * scope with MemoryMax set, as a container's limit is. It is the probe's
 * own code from Config down: Config reads the limit and fits the synthetic
 * budget to it, and SyntheticMonitor runs CHECKS checks due at once, each a
 * real browser. It prints one line, RESULT <json>: the budget, each check's
 * outcome, the most browsers it saw running at once, and the cgroup's
 * memory.events afterwards - whose oom_kill counts every process the
 * kernel killed for want of the limit's memory.
 */

const CHECKS: number = Number(process.env["CHECKS"] || "4");
// A process's directory in /proc.
const PROCESS_DIRECTORY: RegExp = /^[0-9]+$/;
const SCRIPT: string = `
  await page.setContent("<h1>OneUptime</h1><p>Synthetic check under a memory limit.</p>");
  screenshots["page"] = await page.screenshot();
  return { data: await page.textContent("h1") };
`;

function ownCgroupDirectory(): string {
  const ownCgroup: string =
    fs
      .readFileSync("/proc/self/cgroup", "utf8")
      .split("\n")
      .find((line: string): boolean => {
        return line.startsWith("0::");
      })
      ?.slice("0::".length)
      .trim() || "";
  return `/sys/fs/cgroup${ownCgroup}`;
}

function readMemoryEvents(): Record<string, number> {
  const events: Record<string, number> = {};
  for (const line of fs
    .readFileSync(`${ownCgroupDirectory()}/memory.events`, "utf8")
    .trim()
    .split("\n")) {
    const [name, value] = line.split(" ");
    events[name as string] = Number(value);
  }
  return events;
}

// The synthetic workers under this process: one per check that is running.
function countRunningWorkers(): number {
  let count: number = 0;
  for (const entry of fs.readdirSync("/proc")) {
    if (!PROCESS_DIRECTORY.test(entry)) {
      continue;
    }
    try {
      const status: string = fs.readFileSync(`/proc/${entry}/status`, "utf8");
      const cmdline: string = fs.readFileSync(`/proc/${entry}/cmdline`, "utf8");
      if (
        status.match(/^PPid:\s+(\d+)/m)?.[1] === String(process.pid) &&
        cmdline.includes("SyntheticMonitorWorker")
      ) {
        count++;
      }
    } catch {
      // Exited while being read.
    }
  }
  return count;
}

async function main(): Promise<void> {
  let mostAtOnce: number = 0;
  const sampler: NodeJS.Timeout = setInterval(() => {
    mostAtOnce = Math.max(mostAtOnce, countRunningWorkers());
  }, 100);

  const outcomes: Array<{ result: unknown; error: string | null }> =
    await Promise.all(
      Array.from({ length: CHECKS }, async () => {
        const responses: Array<SyntheticMonitorResponse> | null =
          await SyntheticMonitor.execute({
            script: SCRIPT,
            browserTypes: [BrowserType.Chromium],
            screenSizeTypes: [ScreenSizeType.Desktop],
            retryCountOnError: 0,
          });
        const response: SyntheticMonitorResponse | undefined = responses?.[0];
        return {
          result: response?.result ?? null,
          error: response?.scriptError ? String(response.scriptError) : null,
        };
      }),
    );

  clearInterval(sampler);

  process.stdout.write(
    `RESULT ${JSON.stringify({
      concurrency: PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY,
      perCheckBytes: PROBE_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES,
      memoryLimitBytes: PROBE_SYNTHETIC_MONITOR_MEMORY_BUDGET.memoryLimitBytes,
      note: PROBE_SYNTHETIC_MONITOR_MEMORY_BUDGET.note,
      outcomes,
      mostAtOnce,
      memoryEvents: readMemoryEvents(),
    })}\n`,
  );
}

main().then(
  () => {
    process.exit(0);
  },
  (error: unknown) => {
    process.stderr.write(`${String(error)}\n`);
    process.exit(1);
  },
);
