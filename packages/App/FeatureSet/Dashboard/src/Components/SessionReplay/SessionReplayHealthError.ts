import {
  createTranslator,
  DEFAULT_LANGUAGE,
  translationKey,
  Translator,
} from "Common/Types/Translator";
import Permission from "Common/Types/Permission";
import { getSessionReplayPermissionTitle } from "./SessionReplayPermissionTitle";

/*
 * The recording-health failure vocabulary, split out of
 * useSessionReplayHealth so it can be read without React.
 *
 * The hook that owns the poller is a React module; the classification of a
 * failure and the copy for it are neither React nor DOM. Every surface that
 * only needs to say WHY health is missing - the overview's detail row, a
 * node test - imports this file, and App's test/compile passes never pull
 * react into their program through it.
 *
 * useSessionReplayHealth re-exports all three names, so existing importers
 * are unchanged.
 */

export type SessionReplayHealthErrorKind =
  /* 401/403: the viewer lacks the session-replay read permission. */
  | "permission"
  /* 402: the project's plan does not include session replay. */
  | "plan"
  /* Anything else: network, 5xx, malformed body. */
  | "other";

export interface SessionReplayHealthError {
  kind: SessionReplayHealthErrorKind;
  /* The server's own message, kept for the "details" line only. */
  message: string;
}

const ENGLISH: Translator = createTranslator(undefined, DEFAULT_LANGUAGE);

/*
 * What to do about a plan that session replay is not part of. The server
 * neither records nor bills such a project (issue #20436).
 */
export const SESSION_REPLAY_PLAN_ADVICE: string = translationKey(
  "Session replay needs the Growth plan. Nothing is billed for it until then, and recording starts by itself once the project is on that plan.",
);

/*
 * Honest copy per failure class. The raw server string is kept as a
 * secondary line, never as the headline: "Please upgrade your plan" and
 * "Not authorized" do not tell the person which permission or plan they
 * are missing, and both used to be printed bare in red.
 *
 * In the reader's language when the caller hands its Translator in, and in
 * English, word for word, without one.
 */
export function describeHealthError(
  error: SessionReplayHealthError,
  translator: Translator = ENGLISH,
): {
  title: string;
  detail: string;
} {
  const translateLine: (text: string) => string = (text: string): string => {
    return translator.translateText(text) || text;
  };

  if (error.kind === "permission") {
    /*
     * The health route asks for the list permission
     * (SESSION_REPLAY_LIST_PERMISSIONS in TelemetryAPI), named as the
     * roles screen names it.
     */
    return {
      title: translateLine("You cannot see recording health"),
      detail: translator.translateTemplate(
        'Reading recording health needs the "{{permission}}" permission (Project Owners, Project Admins and Telemetry Admins have it). Ask a Project Admin to grant it, or to run this check for you.',
        {
          permission: getSessionReplayPermissionTitle(
            Permission.ReadRumSessionReplay,
          ),
        },
      ),
    };
  }

  if (error.kind === "plan") {
    return {
      title: translateLine("Nothing is recorded on this project's plan"),
      detail: translateLine(SESSION_REPLAY_PLAN_ADVICE),
    };
  }

  return {
    title: translateLine("Recording health could not be loaded"),
    detail: translateLine(
      "The health request failed, so nothing here says whether recording works. It retries on its own; the next poll may succeed.",
    ),
  };
}
