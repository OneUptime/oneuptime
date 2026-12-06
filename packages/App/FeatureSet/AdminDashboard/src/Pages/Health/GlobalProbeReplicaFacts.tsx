import { formatHealthDateTime } from "./HealthTime";
import ProcessHealthUtil from "Common/Types/InstallationHealth/ProcessHealth";
import { ProbeReplicaIssueKind } from "Common/Types/Probe/ProbeReplicaDiagnostics";
import {
  ProbeReplicaFacts,
  ProbeReplicaPing,
} from "Common/Types/Probe/ProbeReplicaFacts";
import { PluralTemplate, translationKey } from "Common/Types/Translator";
import { getValueOrQuietDash } from "Common/UI/Components/Table/TableEmptyValue";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * WHAT ONE REPLICA OF A GLOBAL PROBE REPORTED, ON HEALTH > GLOBAL PROBES
 * (#12956; Common/Types/Probe/ProbeReplicaFacts says what, and why).
 *
 * Each fact is its name, then its value, as Health > Processes draws a
 * process's. A fact OneUptime Health finds trouble in is marked - amber,
 * red where checks or results were lost - so the replica a finding names
 * shows the number the finding is about.
 */

export const GLOBAL_PROBE_REPLICA_FACTS_COPY: {
  version: string;
  lastSeen: string;
  runningSince: string;
  checks: string;
  browserChecks: string;
  devicePolls: string;
  resultsWaiting: string;
  resultsDropped: string;
  longestStall: string;
  memory: string;
  heap: string;
  ping: string;
  browser: string;
  usedOfLimit: string;
  workersAskFor: string;
  pingWorks: string;
  pingOverTcp: string;
  pingDoesNotWork: string;
  browserReady: string;
  browserNotReady: string;
  devShmFree: string;
  needsAttention: string;
} = {
  version: translationKey("Version"),
  lastSeen: translationKey("Last seen"),
  runningSince: translationKey("Running since"),
  checks: translationKey("Checks"),
  browserChecks: translationKey("Browser checks"),
  devicePolls: translationKey("Device polls"),
  resultsWaiting: translationKey("Results waiting to be sent"),
  resultsDropped: translationKey("Results dropped"),
  longestStall: translationKey("Longest stall"),
  memory: translationKey("Memory"),
  heap: translationKey("Heap"),
  ping: translationKey("Ping"),
  browser: translationKey("Browser"),
  usedOfLimit: translationKey("{{used}} of {{limit}}"),
  workersAskFor: translationKey(
    "{{workers}} workers, each asking for {{limit}} at a time",
  ),
  pingWorks: translationKey("Pings with ICMP"),
  pingOverTcp: translationKey("Over TCP port 80 instead"),
  pingDoesNotWork: translationKey("Cannot ping"),
  browserReady: translationKey("Ready"),
  browserNotReady: translationKey("Not ready"),
  devShmFree: translationKey("{{free}} free in /dev/shm"),
  needsAttention: translationKey("Needs attention"),
};

export const GLOBAL_PROBE_REPLICA_FACTS_COUNTS: {
  waiting: PluralTemplate;
  refused: PluralTemplate;
} = {
  waiting: { one: "{{count}} waiting", other: "{{count}} waiting" },
  refused: { one: "{{count}} refused", other: "{{count}} refused" },
};

// How a fact is marked: not, as trouble, or as checks or results lost.
export enum GlobalProbeReplicaFactMark {
  None = "none",
  Trouble = "trouble",
  Lost = "lost",
}

const MARK_CLASS: Readonly<Record<GlobalProbeReplicaFactMark, string>> = {
  [GlobalProbeReplicaFactMark.None]: "text-gray-900",
  [GlobalProbeReplicaFactMark.Trouble]: "font-medium text-amber-700",
  [GlobalProbeReplicaFactMark.Lost]: "font-medium text-red-700",
};

export interface GlobalProbeReplicaFact {
  id: string;
  // Its name, a translation key.
  label: string;
  // Its value, line by line, already in the reader's language.
  lines: Array<string>;
  mark: GlobalProbeReplicaFactMark;
}

const markIf: (
  facts: ProbeReplicaFacts,
  kinds: Array<ProbeReplicaIssueKind>,
  mark?: GlobalProbeReplicaFactMark,
) => GlobalProbeReplicaFactMark = (
  facts: ProbeReplicaFacts,
  kinds: Array<ProbeReplicaIssueKind>,
  mark: GlobalProbeReplicaFactMark = GlobalProbeReplicaFactMark.Trouble,
): GlobalProbeReplicaFactMark => {
  return kinds.some((kind: ProbeReplicaIssueKind): boolean => {
    return facts.issues.includes(kind);
  })
    ? mark
    : GlobalProbeReplicaFactMark.None;
};

// What a replica reported, fact by fact, in the reader's language.
export const getGlobalProbeReplicaFacts: (
  facts: ProbeReplicaFacts,
  translator: Translator,
) => Array<GlobalProbeReplicaFact> = (
  facts: ProbeReplicaFacts,
  translator: Translator,
): Array<GlobalProbeReplicaFact> => {
  const usedOf: (used: number, limit: number) => string = (
    used: number,
    limit: number,
  ): string => {
    return translator.translateTemplate(
      GLOBAL_PROBE_REPLICA_FACTS_COPY.usedOfLimit,
      {
        used: translator.formatNumber(used),
        limit: translator.formatNumber(limit),
      },
    );
  };
  const isBatchingInverted: boolean = facts.issues.includes(
    ProbeReplicaIssueKind.InvertedBatching,
  );
  const all: Array<GlobalProbeReplicaFact | null> = [
    {
      id: "version",
      label: GLOBAL_PROBE_REPLICA_FACTS_COPY.version,
      lines: facts.version ? [facts.version] : [],
      mark: GlobalProbeReplicaFactMark.None,
    },
    {
      id: "last-seen",
      label: GLOBAL_PROBE_REPLICA_FACTS_COPY.lastSeen,
      lines: facts.reportedAt ? [formatHealthDateTime(facts.reportedAt)] : [],
      mark: GlobalProbeReplicaFactMark.None,
    },
    {
      id: "running-since",
      label: GLOBAL_PROBE_REPLICA_FACTS_COPY.runningSince,
      lines: facts.startedAt ? [formatHealthDateTime(facts.startedAt)] : [],
      mark: GlobalProbeReplicaFactMark.None,
    },
    {
      id: "checks",
      label: GLOBAL_PROBE_REPLICA_FACTS_COPY.checks,
      lines: [
        usedOf(facts.monitorSlotsUsed, facts.monitorSlotsTotal),
        // How it asks for its checks, where that is what is wrong.
        ...(isBatchingInverted
          ? [
              translator.translateTemplate(
                GLOBAL_PROBE_REPLICA_FACTS_COPY.workersAskFor,
                {
                  workers: translator.formatNumber(facts.monitoringWorkers),
                  limit: translator.formatNumber(facts.monitorFetchLimit),
                },
              ),
            ]
          : []),
      ],
      mark: markIf(facts, [ProbeReplicaIssueKind.InvertedBatching]),
    },
    facts.syntheticSlotsTotal > 0 || facts.syntheticWaiting > 0
      ? {
          id: "browser-checks",
          label: GLOBAL_PROBE_REPLICA_FACTS_COPY.browserChecks,
          lines: [
            usedOf(facts.syntheticSlotsUsed, facts.syntheticSlotsTotal),
            ...(facts.syntheticWaiting > 0
              ? [
                  translator.translatePlural(
                    GLOBAL_PROBE_REPLICA_FACTS_COUNTS.waiting,
                    facts.syntheticWaiting,
                  ),
                ]
              : []),
            ...(facts.syntheticRefused > 0
              ? [
                  translator.translatePlural(
                    GLOBAL_PROBE_REPLICA_FACTS_COUNTS.refused,
                    facts.syntheticRefused,
                  ),
                ]
              : []),
          ],
          // Red once it refused some: those checks did not run.
          mark: markIf(
            facts,
            [ProbeReplicaIssueKind.SyntheticSaturated],
            facts.syntheticRefused > 0
              ? GlobalProbeReplicaFactMark.Lost
              : GlobalProbeReplicaFactMark.Trouble,
          ),
        }
      : null,
    facts.devicePollSlotsTotal > 0
      ? {
          id: "device-polls",
          label: GLOBAL_PROBE_REPLICA_FACTS_COPY.devicePolls,
          lines: [
            usedOf(facts.devicePollSlotsUsed, facts.devicePollSlotsTotal),
          ],
          mark: markIf(facts, [ProbeReplicaIssueKind.DevicePollSaturated]),
        }
      : null,
    {
      id: "results-waiting",
      label: GLOBAL_PROBE_REPLICA_FACTS_COPY.resultsWaiting,
      lines: [translator.formatNumber(facts.resultsQueued)],
      mark: GlobalProbeReplicaFactMark.None,
    },
    {
      id: "results-dropped",
      label: GLOBAL_PROBE_REPLICA_FACTS_COPY.resultsDropped,
      lines: [translator.formatNumber(facts.resultsDropped)],
      mark: markIf(
        facts,
        [ProbeReplicaIssueKind.BatcherDrops],
        GlobalProbeReplicaFactMark.Lost,
      ),
    },
    {
      id: "longest-stall",
      label: GLOBAL_PROBE_REPLICA_FACTS_COPY.longestStall,
      lines: [ProcessHealthUtil.formatStall(facts.longestStallMs)],
      mark: markIf(facts, [ProbeReplicaIssueKind.HighEventLoopDrift]),
    },
    {
      id: "memory",
      label: GLOBAL_PROBE_REPLICA_FACTS_COPY.memory,
      lines: [ProcessHealthUtil.formatBytes(facts.rssBytes)],
      mark: GlobalProbeReplicaFactMark.None,
    },
    {
      id: "heap",
      label: GLOBAL_PROBE_REPLICA_FACTS_COPY.heap,
      lines: [ProcessHealthUtil.formatBytes(facts.heapUsedBytes)],
      mark: GlobalProbeReplicaFactMark.None,
    },
    {
      id: "ping",
      label: GLOBAL_PROBE_REPLICA_FACTS_COPY.ping,
      lines: [
        translator.translateTemplate(
          facts.ping === ProbeReplicaPing.Fallback
            ? GLOBAL_PROBE_REPLICA_FACTS_COPY.pingOverTcp
            : facts.ping === ProbeReplicaPing.Unavailable
              ? GLOBAL_PROBE_REPLICA_FACTS_COPY.pingDoesNotWork
              : GLOBAL_PROBE_REPLICA_FACTS_COPY.pingWorks,
        ),
        // Why, in the words the probe's host gave: not translated.
        ...(facts.pingError ? [facts.pingError] : []),
      ],
      mark: markIf(facts, [ProbeReplicaIssueKind.IcmpUnavailable]),
    },
    {
      id: "browser",
      label: GLOBAL_PROBE_REPLICA_FACTS_COPY.browser,
      lines: [
        translator.translateTemplate(
          facts.browserReady
            ? GLOBAL_PROBE_REPLICA_FACTS_COPY.browserReady
            : GLOBAL_PROBE_REPLICA_FACTS_COPY.browserNotReady,
        ),
        ...(facts.browserError ? [facts.browserError] : []),
        ...(facts.devShmFreeBytes !== null
          ? [
              translator.translateTemplate(
                GLOBAL_PROBE_REPLICA_FACTS_COPY.devShmFree,
                {
                  free: ProcessHealthUtil.formatBytes(facts.devShmFreeBytes),
                },
              ),
            ]
          : []),
      ],
      mark: markIf(facts, [
        ProbeReplicaIssueKind.PlaywrightNotReady,
        ProbeReplicaIssueKind.LowDevShm,
      ]),
    },
  ];

  return all.filter(
    (fact: GlobalProbeReplicaFact | null): fact is GlobalProbeReplicaFact => {
      return fact !== null;
    },
  );
};

const GlobalProbeReplicaFacts: FunctionComponent<{
  facts: ProbeReplicaFacts;
}> = (props: { facts: ProbeReplicaFacts }): ReactElement => {
  const translator: Translator = useTranslator();

  return (
    <dl
      className="grid grid-cols-1 gap-x-6 gap-y-2 text-xs sm:grid-cols-2 lg:grid-cols-4"
      data-testid="global-probe-replica-facts"
    >
      {getGlobalProbeReplicaFacts(props.facts, translator).map(
        (fact: GlobalProbeReplicaFact): ReactElement => {
          return (
            <div
              key={fact.id}
              className="min-w-0"
              data-testid={`global-probe-replica-${fact.id}`}
              data-mark={fact.mark}
            >
              <dt className="text-gray-500">
                {translator.translateTemplate(fact.label)}
              </dt>
              {fact.lines.length > 0 ? (
                fact.lines.map((line: string, index: number): ReactElement => {
                  return (
                    <dd
                      key={index}
                      className={`break-words ${MARK_CLASS[fact.mark]}`}
                    >
                      {line}
                    </dd>
                  );
                })
              ) : (
                <dd>{getValueOrQuietDash(null, { isSmall: true })}</dd>
              )}
              {fact.mark !== GlobalProbeReplicaFactMark.None ? (
                <dd className="sr-only">
                  {translator.translateTemplate(
                    GLOBAL_PROBE_REPLICA_FACTS_COPY.needsAttention,
                  )}
                </dd>
              ) : (
                <></>
              )}
            </div>
          );
        },
      )}
    </dl>
  );
};

export default GlobalProbeReplicaFacts;
