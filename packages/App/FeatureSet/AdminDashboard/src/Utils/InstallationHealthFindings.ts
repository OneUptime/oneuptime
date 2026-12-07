import {
  InstallationHealthFinding,
  InstallationHealthLevel,
} from "Common/Types/InstallationHealth/InstallationHealth";
import { Context, createContext, useContext } from "react";

/*
 * WHAT NEEDS ATTENTION, FOR THE CARDS UNDER IT (#12795).
 *
 * The Health landing page reads the doctor's answer once, in its first card
 * (InstallationHealthSummary), and hands what it found to the cards under
 * it, so the page says one thing:
 *   - the Enterprise Edition's tiles take their colour from it: a datastore
 *     is Operational only while it answers and nothing about it is listed,
 *     never green under a finding that needs fixing;
 *   - the visitor-address card steps aside while its finding is listed,
 *     whose row then says what the card said.
 *
 * null outside the landing page, where a card draws as it always did.
 *
 * In Utils, not beside the Health pages: the Enterprise overview reads it,
 * and an Enterprise screen imports nothing from Pages/Health, whose shells
 * load the plugin door (ee's HealthPluginWiring test).
 */
export type InstallationHealthFindingsState =
  | { kind: "loading" }
  | { kind: "answer"; findings: Array<InstallationHealthFinding> }
  // The read failed: nothing is known, and nothing is taken from it.
  | { kind: "failed" };

export const InstallationHealthFindingsContext: Context<InstallationHealthFindingsState | null> =
  createContext<InstallationHealthFindingsState | null>(null);

export const useInstallationHealthFindings: () => InstallationHealthFindingsState | null =
  (): InstallationHealthFindingsState | null => {
    return useContext(InstallationHealthFindingsContext);
  };

/*
 * The part of the server a tile shows, by the start of its findings' ids:
 * "postgres" itself, then "postgres-connections" and every other kind of
 * it. A finding added later is counted by its id, with no change here.
 */
export enum HealthTileSubject {
  Postgres = "postgres",
  Clickhouse = "clickhouse",
  Valkey = "valkey",
  // The queues' backlog and the Valkey they run on (queue-valkey).
  Queues = "queue",
}

/*
 * The findings listed about one part of the server, or null while nothing
 * is known: still read, read in vain, or no landing page around the tile.
 */
export const getFindingsAbout: (data: {
  state: InstallationHealthFindingsState | null;
  subject: HealthTileSubject;
}) => Array<InstallationHealthFinding> | null = (data: {
  state: InstallationHealthFindingsState | null;
  subject: HealthTileSubject;
}): Array<InstallationHealthFinding> | null => {
  if (!data.state || data.state.kind !== "answer") {
    return null;
  }

  return data.state.findings.filter(
    (finding: InstallationHealthFinding): boolean => {
      return (
        finding.id === data.subject || finding.id.startsWith(`${data.subject}-`)
      );
    },
  );
};

// The worst level of some findings: fix, then warn; null with none.
export const getWorstFindingLevel: (
  findings: Array<InstallationHealthFinding> | null,
) => InstallationHealthLevel | null = (
  findings: Array<InstallationHealthFinding> | null,
): InstallationHealthLevel | null => {
  if (!findings || findings.length === 0) {
    return null;
  }

  return findings.some((finding: InstallationHealthFinding): boolean => {
    return finding.level === InstallationHealthLevel.Fix;
  })
    ? InstallationHealthLevel.Fix
    : InstallationHealthLevel.Warn;
};

// Whether a finding is listed now; null while nothing is known.
export const isFindingListed: (data: {
  state: InstallationHealthFindingsState | null;
  findingId: string;
}) => boolean | null = (data: {
  state: InstallationHealthFindingsState | null;
  findingId: string;
}): boolean | null => {
  if (!data.state || data.state.kind !== "answer") {
    return null;
  }

  return data.state.findings.some(
    (finding: InstallationHealthFinding): boolean => {
      return finding.id === data.findingId;
    },
  );
};
