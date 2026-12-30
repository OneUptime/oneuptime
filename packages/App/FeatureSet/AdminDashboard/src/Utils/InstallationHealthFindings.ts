import {
  InstallationHealthCheck,
  InstallationHealthFinding,
} from "Common/Types/InstallationHealth/InstallationHealth";
import { Context, createContext, useContext } from "react";

/*
 * WHAT NEEDS ATTENTION, FOR THE CARDS UNDER IT (#12795).
 *
 * The Health landing page reads the doctor's answer once, in its first card
 * (InstallationHealthSummary), and hands what it found to what is under
 * it, so the page says one thing: each part's tile (HealthTiles, #13561)
 * takes its colour from the findings about it, by Common's
 * InstallationHealthComponents, and says Not checked while a check of it
 * could not run - never green under a finding that needs fixing.
 *
 * null outside the landing page, where a card draws as it always did.
 *
 * In Utils, not beside the Health pages: the Enterprise overview reads it,
 * and an Enterprise screen imports nothing from Pages/Health, whose shells
 * load the plugin door (ee's HealthPluginWiring test).
 */
export type InstallationHealthFindingsState =
  | { kind: "loading" }
  | {
      kind: "answer";
      findings: Array<InstallationHealthFinding>;
      // The checks that could not run (the answer's `unchecked`).
      unchecked?: Array<InstallationHealthCheck> | undefined;
      // The server runs without Valkey: there is none to say anything of.
      isWithoutValkey?: boolean | undefined;
      /*
       * Which check answered: 0 for the page's first, one more for each
       * Re-check or Try again. This browser's own findings can come after
       * the server's, in the same check.
       */
      check?: number | undefined;
    }
  // The read failed: nothing is known, and nothing is taken from it.
  | { kind: "failed"; check?: number | undefined };

/*
 * Which check what needs attention says, for what reads again with each:
 * 0 until the first answers.
 */
export const getInstallationHealthCheck: (
  state: InstallationHealthFindingsState | null,
) => number = (state: InstallationHealthFindingsState | null): number => {
  return state && state.kind !== "loading" ? state.check || 0 : 0;
};

export const InstallationHealthFindingsContext: Context<InstallationHealthFindingsState | null> =
  createContext<InstallationHealthFindingsState | null>(null);

export const useInstallationHealthFindings: () => InstallationHealthFindingsState | null =
  (): InstallationHealthFindingsState | null => {
    return useContext(InstallationHealthFindingsContext);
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
