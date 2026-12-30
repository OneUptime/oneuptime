import { InstallKindWords } from "./InstallKindWords";
import { ServerInstallKind } from "../ServerSetup/ServerSetupChecklist";
import { translationKey } from "../Translator";

/*
 * WHAT ONEUPTIME HEALTH SAYS OF VALKEY, BEYOND WHETHER IT ANSWERS.
 *
 * The words of the Valkey findings that are not their catalogue's
 * (InstallationHealth's INSTALLATION_HEALTH_WORDS), and the rules that
 * choose between them, which InstallationHealth's valkeyHealthFindings
 * applies to what the doctor read of each Valkey (AdminHealth's
 * toValkeyDoctorSnapshot):
 *
 *   - its memory, by OneUptime Health's one rule (HealthThresholds,
 *     #12768), and a Valkey with no maxmemory, which Health > Capacity
 *     calls near its limit too;
 *   - the keys it evicted and the connections it refused lately, not
 *     since it started (ValkeyCounters, #12769);
 *   - its restarting, and whether it kept what it held (ValkeyRestart,
 *     #12773).
 *
 * Pure, with no Node or browser APIs.
 */

/*
 * A Valkey with no maxmemory (#12768): Health > Capacity calls it near its
 * limit, and so does the card. Nothing stops it growing until the kernel
 * kills it for its server's memory, and it comes back empty.
 *
 * `fixOn`: the standalone quickstart's own fix (compose.quickstart.yml,
 * #13059), whose Valkey reads VALKEY_MAX_MEMORY from the .env beside it.
 * Docker Compose and Kubernetes read `fix`, which names both.
 */
export const INSTALLATION_HEALTH_VALKEY_NO_MEMORY_LIMIT: Readonly<{
  words: string;
  fix: string;
  fixOn: InstallKindWords;
}> = {
  words: translationKey(
    "{{instance}} has no memory limit (maxmemory): it uses {{used}}, and can grow until the server it runs on runs out of memory. Then it is killed, and what it holds is lost unless it keeps it on disk.",
  ),
  fix: translationKey(
    "Give {{instance}} a memory limit, so a full Valkey refuses writes instead of being killed: set VALKEY_MAX_MEMORY in config.env on Docker Compose, valkey.master.resources.limits.memory or valkey.maxmemory on Kubernetes, or the maxmemory of an external Valkey.",
  ),
  fixOn: {
    [ServerInstallKind.DockerComposeQuickstart]: translationKey(
      "Give {{instance}} a memory limit, so a full Valkey refuses writes instead of being killed: set VALKEY_MAX_MEMORY in .env beside compose.quickstart.yml, then run docker compose -f compose.quickstart.yml up -d, or set the maxmemory of an external Valkey.",
    ),
  },
};

/*
 * What Valkey evicted and refused lately (#12769): valkey-evictions and
 * valkey-rejected-connections over the window ValkeyCounters reads
 * ({{window}}: "30 minutes"), with the total since Valkey started. A
 * reader that says no uptime keeps their catalogue's words, of the total.
 */
export const INSTALLATION_HEALTH_VALKEY_COUNTED_LATELY_WORDS: Readonly<{
  evicted: string;
  refused: string;
}> = {
  evicted: translationKey(
    "{{instance}} evicted {{count}} keys in the last {{window}}, dropping rate-limit counters, distributed locks or cached data ({{total}} since it started).",
  ),
  refused: translationKey(
    "{{instance}} rejected {{count}} client connections in the last {{window}} because it reached its client limit ({{total}} since it started).",
  ),
};

// Valkey restarted, and kept what it held in its append-only file (#12773).
export const INSTALLATION_HEALTH_VALKEY_RESTARTED: Readonly<{
  kept: string;
  keptFix: string;
}> = {
  kept: translationKey(
    "{{instance}} restarted at {{restartedAt}}. It keeps an append-only file, so it kept what it held, but for at most the last second of writes.",
  ),
  keptFix: translationKey(
    "Nothing queued was lost. If no one restarted it, find why it did in its log and in its container's or pod's events, such as running out of memory.",
  ),
};
