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
 *   - the Valkey that holds the queues restarting, and whether it kept
 *     the jobs queued in it (ValkeyRestart, #12773); and, with the queues
 *     on a Valkey of their own, the main Valkey restarting too, and what
 *     it lost (#13097).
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
    "Give {{instance}} a memory limit, so a full Valkey refuses writes instead of being killed: set VALKEY_MAX_MEMORY in config.env on Docker Compose, valkey.master.resources.limits.memory or valkey.maxmemory on Kubernetes (valkey.queue.master.resources.limits.memory for a separate queue Valkey), or the maxmemory of an external Valkey.",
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

/*
 * The Valkey that holds the queues restarted (#12773), beside its
 * catalogue's words, which say it came back empty:
 *
 *   - kept: it keeps an append-only file, and no process saw the queues
 *     lose what they held since;
 *   - withFileFix: it came back empty though it keeps an append-only file
 *     now, as when that restart turned it on: the fix is not to turn it on;
 *   - queueFix, queueFixOn: it came back empty, and it is a queue Valkey of
 *     its own (#13097). VALKEY_APPEND_ONLY turns the file on for the
 *     Valkey Docker Compose runs, and valkey.queue.enabled is already on,
 *     so the catalogue's fix is not this one's: its own append-only file is.
 *
 * And the main Valkey, when the queues have a Valkey of their own
 * (#13097). It holds no queued job, so what it loses is said instead - the
 * push notifications whose delivery OneUptime had not checked yet, the
 * locks, counts and caches - and its fix is to find why it restarted,
 * with no append-only advice, which is about keeping queued jobs:
 *
 *   - cache, cacheFix: it came back empty;
 *   - cacheKept: it keeps an append-only file, and keptFix is its fix.
 */
export const INSTALLATION_HEALTH_VALKEY_RESTARTED: Readonly<{
  kept: string;
  keptFix: string;
  withFileFix: string;
  queueFix: string;
  queueFixOn: InstallKindWords;
  cache: string;
  cacheKept: string;
  cacheFix: string;
}> = {
  kept: translationKey(
    "{{instance}} restarted at {{restartedAt}}. It keeps an append-only file, so the jobs queued in it were kept, but for at most the last second of writes.",
  ),
  keptFix: translationKey(
    "Nothing queued was lost. If no one restarted it, find why it did in its log and in its container's or pod's events, such as running out of memory.",
  ),
  withFileFix: translationKey(
    "{{instance}} keeps an append-only file now, so a restart from here on keeps its queued jobs: one that turned it on starts empty once. If it kept one before that restart too, read its log from then for why it did not load it.",
  ),
  queueFix: translationKey(
    "Have the queue Valkey keep its queued jobs across a restart with an append-only file: on Docker Compose, set appendonly yes in the configuration of the Valkey VALKEY_QUEUE_HOST names (VALKEY_APPEND_ONLY is for the Valkey Docker Compose runs only); on Kubernetes, set valkey.queue.master.persistence.enabled: true and run helm upgrade, or set appendonly yes in a queue Valkey of your own. It then writes every change to disk, which takes disk space and a little latency. Read its log for why it restarted.",
  ),
  queueFixOn: {
    [ServerInstallKind.DockerCompose]: translationKey(
      "Set appendonly yes in the configuration of the Valkey VALKEY_QUEUE_HOST names, so it keeps its queued jobs across a restart: VALKEY_APPEND_ONLY in config.env is for the Valkey Docker Compose runs only. It then writes every change to disk, which takes disk space and a little latency. Read its log for why it restarted.",
    ),
    [ServerInstallKind.Kubernetes]: translationKey(
      "Set valkey.queue.master.persistence.enabled: true and run helm upgrade, so the queue Valkey keeps its queued jobs across a restart, or set appendonly yes in the configuration of a queue Valkey of your own (externalValkey.queue). It then writes every change to a volume, which wants a fast disk and adds a little latency. Read the queue Valkey pod's events and log for why it restarted.",
    ),
  },
  cache: translationKey(
    "{{instance}} restarted at {{restartedAt}} and came back empty. The queues have a Valkey of their own, so no queued job was lost, but what OneUptime kept in this one was: push notifications whose delivery it had not checked yet, the locks that stop two servers doing the same work at once, counts such as wrong two-factor codes, and caches.",
  ),
  cacheKept: translationKey(
    "{{instance}} restarted at {{restartedAt}}. It keeps an append-only file, so it kept what it held, but for at most the last second of writes.",
  ),
  cacheFix: translationKey(
    "Nothing queued was lost, and OneUptime makes its locks, counts and caches again as it goes. If no one restarted it, find why it did in its log and in its container's or pod's events, such as running out of memory.",
  ),
};

/*
 * A Valkey that restarted empty, said by a server whose background jobs are
 * kept in PostgreSQL, as the Rust server's are (valkey_health.rs, #14399):
 * no job is lost with it, only what it does hold. Its fix is cacheFix's.
 */
export const INSTALLATION_HEALTH_VALKEY_RESTARTED_WITHOUT_QUEUES: string =
  translationKey(
    "{{instance}} restarted at {{restartedAt}} and came back empty. Background jobs are kept in PostgreSQL, so none was lost, but what OneUptime kept in Valkey was: the locks that stop two servers doing the same work at once, counts such as wrong two-factor codes, and caches.",
  );
