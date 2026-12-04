import { fillTemplate, translationKey } from "../Translator";
import { ServerInstallKind } from "../ServerSetup/ServerSetupChecklist";
import {
  ServerInstallSource,
  getInstallKindWords,
} from "../InstallationHealth/InstallKindWords";

/*
 * An error nobody explained (#6836): the server failed in a way no message
 * describes (a TypeError, a lost database connection), OneUptime could not
 * be reached, or the page itself failed. These used to read "Server Error.
 * Please try again", which says nothing a person can act on.
 *
 * Now each says what happened and what to do next, and a failure on the
 * server carries a reference: the first eight characters of the id the
 * server gives every request, which every log record of that request
 * carries (Common/Server/Utils/StartServer, TelemetryContext), and which the
 * server's last-resort handler names in a log line of its own. A person
 * gives it to their administrator or to support; an administrator searches
 * the logs for it.
 *
 * The English sentences below are what travels: the API answers with the
 * server's (an API client, the CLI and Terraform read it as it is), and
 * API.getFriendlyMessage returns one of the five for every error it cannot
 * otherwise put into words. The Dashboard, Accounts and Admin Dashboard read
 * them back (readUnexplainedError) and draw them with ErrorExplanation, in
 * the reader's language, with Try again, the reference and a copy button.
 * The sentences are keys of every app's locales: this file is a "keys" root
 * of the Dashboard's extractor. React-free and server-safe.
 */

// The field of an error answer that holds the reference.
export const ERROR_REFERENCE_FIELD: string = "reference";

// How many characters of the request's id the reference keeps.
export const ERROR_REFERENCE_LENGTH: number = 8;

/*
 * The reference for a request's id: its first eight hex digits, lower case,
 * or null when the id has fewer (no id at all, outside a request).
 */
export const toErrorReference: (
  requestId: string | undefined | null,
) => string | null = (requestId: string | undefined | null): string | null => {
  let hex: string = "";

  for (const character of (requestId || "").toLowerCase()) {
    if (
      (character >= "0" && character <= "9") ||
      (character >= "a" && character <= "f")
    ) {
      hex += character;
    }

    if (hex.length === ERROR_REFERENCE_LENGTH) {
      return hex;
    }
  }

  return null;
};

// Whether a value is a reference: eight lower-case hex digits.
export const isErrorReference: (value: unknown) => value is string = (
  value: unknown,
): value is string => {
  if (typeof value !== "string" || value.length !== ERROR_REFERENCE_LENGTH) {
    return false;
  }

  for (const character of value) {
    if (
      !(
        (character >= "0" && character <= "9") ||
        (character >= "a" && character <= "f")
      )
    ) {
      return false;
    }
  }

  return true;
};

/*
 * The reference an answer's body names (ERROR_REFERENCE_FIELD), or null:
 * only eight hex digits are one (isErrorReference), so nothing else a body
 * holds is ever said as a reference. Read from the body as it arrived, so
 * a reference is kept however the rest of the body failed to read (#8413).
 */
export const readErrorReference: (body: unknown) => string | null = (
  body: unknown,
): string | null => {
  if (!body || typeof body !== "object" || Array.isArray(body)) {
    return null;
  }

  let reference: unknown = undefined;

  try {
    reference = (body as Record<string, unknown>)[ERROR_REFERENCE_FIELD];
  } catch {
    // A body whose fields cannot be read names no reference.
    return null;
  }

  return isErrorReference(reference) ? reference : null;
};

// The kinds of error nobody explained.
export enum UnexplainedErrorKind {
  // The server failed, and named a reference for its logs.
  ServerWithReference = "ServerWithReference",
  // The server failed and named no reference (an older server, a proxy).
  Server = "Server",
  /*
   * The server failed and said why in words of its own - a read that took
   * too long, an SMTP or LLM provider that did not answer, a dependency
   * that is down - with the reference of its log lines beside them
   * (#12828). Drawn as the others are, with the server's words as why it
   * failed (getServerMessageWithReference).
   */
  ServerMessageWithReference = "ServerMessageWithReference",
  /*
   * The gateway in front of OneUptime answered for it (a 502 or a 504 page):
   * the server is down or restarting - on a new self-hosted install, often
   * a container that keeps stopping (#1741).
   */
  ServerDown = "ServerDown",
  // OneUptime could not be reached at all.
  Unreachable = "Unreachable",
  /*
   * What was sent was larger than the server, or a proxy in front of it,
   * takes: a 413 that came as a page (nginx's "413 Request Entity Too
   * Large"), said nothing, or said only its status (#8278). Trying again in
   * a moment never helps; sending less does, or, for whoever runs a
   * self-hosted server, a larger limit on that proxy.
   */
  TooLarge = "TooLarge",
  /*
   * What was sent was larger than OneUptime itself takes in one request
   * (50 MB): its own body parsers refused it, not a proxy (#8419, #8567).
   * Nothing on the way has a limit to raise, so it says OneUptime's and
   * stops there.
   */
  TooLargeForOneUptime = "TooLargeForOneUptime",
  // The page failed before or after it asked the server.
  Page = "Page",
}

/*
 * What API.getFriendlyMessage has always said for a gateway's 502 or 504
 * page. Kept word for word - tests, fixtures and nginx's comments quote it -
 * and drawn as ServerDown by ErrorExplanation.
 */
export const SERVER_DOWN_MESSAGE: string =
  "Error connecting to server. Please try again in few minutes.";

/*
 * The English sentences that travel, one per kind: each says what happened
 * and what to do next, in one string, for every place that shows a message
 * as text.
 */
export const UNEXPLAINED_ERROR_MESSAGES: {
  serverWithReference: string;
  server: string;
  unreachable: string;
  page: string;
  tooLarge: string;
  tooLargeForOneUptime: string;
} = {
  serverWithReference: translationKey(
    "The server ran into a problem it could not explain, so this did not finish. Try again, and if it keeps failing, give this reference to your administrator or OneUptime support: {{reference}}.",
  ),
  server: translationKey(
    "The server ran into a problem it could not explain, so this did not finish. Try again in a moment.",
  ),
  unreachable: translationKey(
    "OneUptime could not be reached, so this did not finish. Check your internet connection, then try again.",
  ),
  page: translationKey(
    "This page ran into a problem, so this did not finish. Reload the page, then try again.",
  ),
  tooLarge: translationKey(
    "What was sent was too large for the server to accept, so this did not finish. Try again with less at once, such as a smaller file.",
  ),
  // The App's own answer to a body over its limit (RequestBodyRefusal).
  tooLargeForOneUptime: translationKey(
    "What was sent is larger than the 50 MB OneUptime takes in one request, so this did not finish. Try again with less at once, such as a smaller file.",
  ),
};

/*
 * The same, in parts, for ErrorExplanation: what happened (unless the page
 * says what it was doing: "The monitor was not saved."), why, and what to
 * do next - with the reference after it, and, for the person who runs a
 * self-hosted server, where to look.
 */
export const UnexplainedErrorWords: {
  didNotFinish: string;
  serverWhy: string;
  serverDownWhy: string;
  unreachableWhy: string;
  pageWhy: string;
  tooLargeWhy: string;
  tooLargeForOneUptimeWhy: string;
  serverNextWithReferenceCloud: string;
  serverNextWithReferenceSelfHosted: string;
  serverNext: string;
  serverDownNext: string;
  unreachableNext: string;
  pageNext: string;
  tooLargeNext: string;
  adminWhereToLookWithReference: string;
  adminWhereToLook: string;
  serverDownWhereToLook: string;
  tooLargeWhereToLook: string;
  openHealth: string;
  // What a page was doing, for the first line.
  createFailed: string;
  saveFailed: string;
  loadFailed: string;
  deleteFailed: string;
  // A dialog named by its title, where it says nothing more of what it did.
  dialogDidNotFinish: string;
  pageDidNotLoadTitle: string;
} = {
  didNotFinish: translationKey("This did not finish."),
  serverWhy: translationKey(
    "The server ran into a problem it could not explain.",
  ),
  serverDownWhy: translationKey("The OneUptime server did not answer."),
  unreachableWhy: translationKey("OneUptime could not be reached."),
  pageWhy: translationKey("This page ran into a problem."),
  tooLargeWhy: translationKey(
    "What was sent was too large for the server to accept.",
  ),
  tooLargeForOneUptimeWhy: translationKey(
    "What was sent is larger than the 50 MB OneUptime takes in one request.",
  ),
  serverNextWithReferenceCloud: translationKey(
    "Try again. If it keeps failing, contact OneUptime support and give them this reference:",
  ),
  serverNextWithReferenceSelfHosted: translationKey(
    "Try again. If it keeps failing, give this reference to whoever runs your OneUptime server:",
  ),
  serverNext: translationKey("Try again in a moment."),
  serverDownNext: translationKey(
    "It may be starting or restarting. Try again in a few minutes.",
  ),
  unreachableNext: translationKey(
    "Check your internet connection, then try again.",
  ),
  pageNext: translationKey("Reload the page, then try again."),
  tooLargeNext: translationKey(
    "Try again with less at once, such as a smaller file.",
  ),
  // For a master admin of a self-hosted server.
  adminWhereToLookWithReference: translationKey(
    "To see what failed, run npm run doctor -- --logs in the server's oneuptime folder and look for this reference.",
  ),
  adminWhereToLook: translationKey(
    "To see what failed, run npm run doctor -- --logs in the server's oneuptime folder.",
  ),
  // For anyone on a self-hosted server: who installed it may not be signed in.
  serverDownWhereToLook: translationKey(
    "If you run this server, run npm run doctor in its oneuptime folder: it checks every container and shows the logs of any that is not running.",
  ),
  /*
   * For a master admin of a self-hosted server, after a 413 (#8278).
   * OneUptime's own ingress takes 50 MB on what the Dashboard sends
   * (client_max_body_size 50M on /api and /file in
   * Nginx/default.conf.template, which a test holds this sentence to), so
   * a smaller limit is a proxy's in front of it: a plain nginx and
   * ingress-nginx take 1 MB unless told otherwise.
   */
  tooLargeWhereToLook: translationKey(
    "If a proxy in front of OneUptime refused it, raise that proxy's request size limit to 50 MB, as much as OneUptime itself takes (in nginx, client_max_body_size 50M).",
  ),
  openHealth: translationKey("Open OneUptime Health"),
  createFailed: translationKey("The {{itemName}} was not created."),
  saveFailed: translationKey("The {{itemName}} was not saved."),
  loadFailed: translationKey("The {{itemName}} could not be loaded."),
  deleteFailed: translationKey("The {{itemName}} was not deleted."),
  /*
   * A dialog's first line, naming the dialog by the title the person chose
   * it by (Common/UI/Utils/DialogWhatFailed, #7680): "“Rotate Verification
   * Code” did not finish." rather than "This did not finish."
   */
  dialogDidNotFinish: translationKey("“{{action}}” did not finish."),
  pageDidNotLoadTitle: translationKey("Page Did Not Load"),
};

/*
 * Where to look on a server installed some other way than with Docker
 * Compose (#12793). The words above name `npm run doctor` in the server's
 * oneuptime folder, which a Kubernetes install has neither of: there, the
 * logs are read with kubectl, and OneUptime's check is diagnose.sh
 * (HelmChart/Public/diagnose.sh). A server that cannot tell how it was
 * installed names both, each with its install.
 */
export const WHERE_TO_LOOK_ON_INSTALL: Readonly<
  Record<
    | "adminWhereToLookWithReference"
    | "adminWhereToLook"
    | "serverDownWhereToLook",
    Record<ServerInstallKind.Kubernetes | ServerInstallKind.Unknown, string>
  >
> = {
  adminWhereToLookWithReference: {
    [ServerInstallKind.Kubernetes]: translationKey(
      "To see what failed, run kubectl logs -n <namespace> -l appname=oneuptime --prefix --since=1h --tail=-1 | grep <reference> with OneUptime's namespace and this reference.",
    ),
    [ServerInstallKind.Unknown]: translationKey(
      "To see what failed, look for this reference in the server's logs: on Docker Compose, run npm run doctor -- --logs in its oneuptime folder; on Kubernetes, run kubectl logs -n <namespace> -l appname=oneuptime --prefix --since=1h --tail=-1 | grep <reference>.",
    ),
  },
  adminWhereToLook: {
    [ServerInstallKind.Kubernetes]: translationKey(
      "To see what failed, run ./diagnose.sh, OneUptime's check for Kubernetes: it shows the errors in each pod's log.",
    ),
    [ServerInstallKind.Unknown]: translationKey(
      "To see what failed, run npm run doctor -- --logs in the server's oneuptime folder on Docker Compose, or ./diagnose.sh on Kubernetes.",
    ),
  },
  serverDownWhereToLook: {
    [ServerInstallKind.Kubernetes]: translationKey(
      "If you run this server, run ./diagnose.sh, OneUptime's check for Kubernetes: it checks every pod and shows the errors in their logs.",
    ),
    [ServerInstallKind.Unknown]: translationKey(
      "If you run this server, run npm run doctor in its oneuptime folder on Docker Compose, or ./diagnose.sh on Kubernetes: each checks what runs and shows the logs of what failed.",
    ),
  },
};

/*
 * Where to look on the standalone quickstart (compose.quickstart.yml,
 * #12818): Docker Compose, but with neither the repository nor Node.js on
 * the host, so with no npm run doctor and no oneuptime folder. Its logs are
 * read with docker compose, and its check is the doctor service the file
 * has, each run beside it.
 */
export const WHERE_TO_LOOK_ON_QUICKSTART: Readonly<
  Record<keyof typeof WHERE_TO_LOOK_ON_INSTALL, string>
> = {
  adminWhereToLookWithReference: translationKey(
    "To see what failed, look for this reference in the server's logs: run docker compose -f compose.quickstart.yml logs --since 24h | grep <reference> beside compose.quickstart.yml.",
  ),
  adminWhereToLook: translationKey(
    "To see what failed, run docker compose -f compose.quickstart.yml run --rm doctor beside compose.quickstart.yml, and read the app's log with docker compose -f compose.quickstart.yml logs app --since 1h.",
  ),
  serverDownWhereToLook: translationKey(
    "If you run this server, run docker compose -f compose.quickstart.yml run --rm doctor beside compose.quickstart.yml: it checks the databases and the app, and gives the fix for what is wrong.",
  ),
};

/*
 * The commands where-to-look names (#7539), drawn as commands: one unbroken
 * box of code, left to right in every script, with a copy button beside it,
 * like the reference. Drawn as words, "npm run doctor -- --logs" broke
 * across lines in a narrow card, its halves sat at opposite ends of two
 * lines on an Arabic or Persian page, and there was nothing to copy.
 *
 * Each sentence stays one translation key: every locale writes the command
 * exactly as it is here (Locales/ARABIC.md), so the translated sentence is
 * split at it. Longest first: one holds the other.
 */
const LOGS_COMMAND: string = "npm run doctor -- --logs";

// The quickstart's logs, searched for a reference (#12818).
const QUICKSTART_LOGS_COMMAND: string =
  "docker compose -f compose.quickstart.yml logs --since 24h | grep <reference>";

// Where a command searches for the reference, until it is filled in.
const REFERENCE_IN_COMMAND: string = "<reference>";

export const WHERE_TO_LOOK_COMMANDS: ReadonlyArray<string> = [
  LOGS_COMMAND,
  "npm run doctor",
  // Kubernetes (#12793).
  "kubectl logs -n <namespace> -l appname=oneuptime --prefix --since=1h --tail=-1 | grep <reference>",
  "./diagnose.sh",
  // The standalone quickstart (#12818).
  QUICKSTART_LOGS_COMMAND,
  "docker compose -f compose.quickstart.yml logs app --since 1h",
  "docker compose -f compose.quickstart.yml run --rm doctor",
];

export interface WhereToLookParts {
  before: string;
  command: string;
  after: string;
}

/*
 * A where-to-look sentence, in any language, split at the first command it
 * names; null when it names none (a proxy's limit, or a locale that wrote
 * the command some other way), which is then drawn as words. A sentence
 * that names two, one for each install, is split again after the first.
 *
 * Given the failure's reference, the logs command is drawn, and copied,
 * with it (#12824): `npm run doctor -- --logs --reference 1a2b3c4d` prints
 * the lines every service logged around it, however many lines and newer
 * errors came after, where `npm run doctor -- --logs` alone shows only the
 * last errors of each service. The quickstart's logs command greps for it
 * (#12818). Every locale names the command as English does, so the
 * reference is put in where it is drawn, in any language.
 */
export const splitAtWhereToLookCommand: (
  text: string | null | undefined,
  reference?: string | null | undefined,
) => WhereToLookParts | null = (
  text: string | null | undefined,
  reference?: string | null | undefined,
): WhereToLookParts | null => {
  const sentence: string = text || "";
  let first: { at: number; command: string } | null = null;

  for (const command of WHERE_TO_LOOK_COMMANDS) {
    const at: number = sentence.indexOf(command);

    // The earliest; at the same place, the longest, which comes first.
    if (at !== -1 && (!first || at < first.at)) {
      first = { at: at, command: command };
    }
  }

  if (!first) {
    return null;
  }

  return {
    before: sentence.substring(0, first.at),
    command:
      first.command === LOGS_COMMAND && isErrorReference(reference)
        ? `${first.command} --reference ${reference}`
        : first.command === QUICKSTART_LOGS_COMMAND &&
            isErrorReference(reference)
          ? first.command.replace(REFERENCE_IN_COMMAND, reference)
          : first.command,
    after: sentence.substring(first.at + first.command.length),
  };
};

// The server's answer for a failure it could not explain, in English.
export const getUnexplainedServerErrorMessage: (
  reference: string | null | undefined,
) => string = (reference: string | null | undefined): string => {
  return isErrorReference(reference)
    ? fillTemplate(UNEXPLAINED_ERROR_MESSAGES.serverWithReference, {
        reference: reference,
      })
    : UNEXPLAINED_ERROR_MESSAGES.server;
};

export interface UnexplainedError {
  kind: UnexplainedErrorKind;
  // Only for ServerWithReference and ServerMessageWithReference.
  reference: string | null;
  // Only for ServerMessageWithReference: what the server said, as it said it.
  message?: string | undefined;
}

/*
 * What the next step is said with after a failure the server explained, in
 * the transport (getServerMessageWithReference): the words the reference
 * follows in an explanation, for a server somebody runs and for OneUptime
 * Cloud. Translation keys already, so the transport needs no sentence of
 * its own in any locale.
 */
const SERVER_MESSAGE_NEXT_STEPS: ReadonlyArray<string> = [
  UnexplainedErrorWords.serverNextWithReferenceSelfHosted,
  UnexplainedErrorWords.serverNextWithReferenceCloud,
];

/*
 * A failure the server explained, with its reference (#12828), as
 * API.getFriendlyMessage hands it on: the server's words, what to do next
 * and the reference - "This search took too long. Narrow the time range.
 * Try again. If it keeps failing, give this reference to whoever runs your
 * OneUptime server: 1a2b3c4d." - one string that reads as it should where a
 * page shows it as text, and that readUnexplainedError reads back, so
 * ErrorExplanation draws the words, the next step in the reader's language
 * and the reference with its copy button.
 */
export const getServerMessageWithReference: (data: {
  message: string;
  reference: string;
  isCloud: boolean;
}) => string = (data: {
  message: string;
  reference: string;
  isCloud: boolean;
}): string => {
  const next: string = data.isCloud
    ? UnexplainedErrorWords.serverNextWithReferenceCloud
    : UnexplainedErrorWords.serverNextWithReferenceSelfHosted;

  return `${data.message.trim()} ${next} ${data.reference}.`;
};

/*
 * A failure the server explained, read back from
 * getServerMessageWithReference's string, or null for any other.
 */
const readServerMessageWithReference: (
  text: string,
) => UnexplainedError | null = (text: string): UnexplainedError | null => {
  if (!text.endsWith(".")) {
    return null;
  }

  const referenceStart: number = text.length - 1 - ERROR_REFERENCE_LENGTH;
  const reference: string = text.substring(referenceStart, text.length - 1);

  if (referenceStart < 0 || !isErrorReference(reference)) {
    return null;
  }

  const beforeReference: string = text.substring(0, referenceStart);

  for (const next of SERVER_MESSAGE_NEXT_STEPS) {
    const ending: string = ` ${next} `;

    if (beforeReference.endsWith(ending)) {
      const message: string = beforeReference
        .substring(0, beforeReference.length - ending.length)
        .trim();

      return message
        ? {
            kind: UnexplainedErrorKind.ServerMessageWithReference,
            reference: reference,
            message: message,
          }
        : null;
    }
  }

  return null;
};

// The words before and after {{reference}} in the server's sentence.
const REFERENCE_PLACEHOLDER: string = "{{reference}}";

const SERVER_WITH_REFERENCE_START: string =
  UNEXPLAINED_ERROR_MESSAGES.serverWithReference.substring(
    0,
    UNEXPLAINED_ERROR_MESSAGES.serverWithReference.indexOf(
      REFERENCE_PLACEHOLDER,
    ),
  );

const SERVER_WITH_REFERENCE_END: string =
  UNEXPLAINED_ERROR_MESSAGES.serverWithReference.substring(
    UNEXPLAINED_ERROR_MESSAGES.serverWithReference.indexOf(
      REFERENCE_PLACEHOLDER,
    ) + REFERENCE_PLACEHOLDER.length,
  );

/*
 * Which unexplained error a message is, read back from its English sentence,
 * or null for any other message - one the server or the page put into
 * words, which is shown as it is.
 */
export const readUnexplainedError: (
  message: string | undefined | null,
) => UnexplainedError | null = (
  message: string | undefined | null,
): UnexplainedError | null => {
  const text: string = (message || "").trim();

  if (!text) {
    return null;
  }

  if (text === UNEXPLAINED_ERROR_MESSAGES.server) {
    return { kind: UnexplainedErrorKind.Server, reference: null };
  }

  if (text === SERVER_DOWN_MESSAGE) {
    return { kind: UnexplainedErrorKind.ServerDown, reference: null };
  }

  if (text === UNEXPLAINED_ERROR_MESSAGES.unreachable) {
    return { kind: UnexplainedErrorKind.Unreachable, reference: null };
  }

  if (text === UNEXPLAINED_ERROR_MESSAGES.page) {
    return { kind: UnexplainedErrorKind.Page, reference: null };
  }

  if (text === UNEXPLAINED_ERROR_MESSAGES.tooLarge) {
    return { kind: UnexplainedErrorKind.TooLarge, reference: null };
  }

  if (text === UNEXPLAINED_ERROR_MESSAGES.tooLargeForOneUptime) {
    return { kind: UnexplainedErrorKind.TooLargeForOneUptime, reference: null };
  }

  if (
    text.length ===
      SERVER_WITH_REFERENCE_START.length +
        ERROR_REFERENCE_LENGTH +
        SERVER_WITH_REFERENCE_END.length &&
    text.startsWith(SERVER_WITH_REFERENCE_START) &&
    text.endsWith(SERVER_WITH_REFERENCE_END)
  ) {
    const reference: string = text.substring(
      SERVER_WITH_REFERENCE_START.length,
      SERVER_WITH_REFERENCE_START.length + ERROR_REFERENCE_LENGTH,
    );

    if (isErrorReference(reference)) {
      return {
        kind: UnexplainedErrorKind.ServerWithReference,
        reference: reference,
      };
    }
  }

  return readServerMessageWithReference(text);
};

/*
 * Who reads an explanation: it decides what to do next and where to look.
 * A visitor of a status page or a public dashboard never chose OneUptime:
 * they are told to try again, and nothing about the server's logs or its
 * support.
 */
export interface UnexplainedErrorReader {
  // OneUptime Cloud (billing on), rather than a server somebody runs.
  isCloud: boolean;
  // A master admin, who on a self-hosted server can read its logs.
  isMasterAdmin: boolean;
  isVisitor?: boolean | undefined;
  /*
   * How the server was installed, as its env.js says (#12793): where to
   * look names its own commands. Left out, the words name Docker Compose's,
   * as they did before.
   */
  installKind?: ServerInstallKind | undefined;
  /*
   * Where that install came from, as its env.js says (#12818): on the
   * standalone quickstart, where to look names its doctor and its logs.
   */
  installSource?: ServerInstallSource | undefined;
}

// A where-to-look sentence for the server's install (WHERE_TO_LOOK_ON_INSTALL).
const whereToLookOnInstall: (
  words: keyof typeof WHERE_TO_LOOK_ON_INSTALL,
  installKind: ServerInstallKind | undefined,
  installSource?: ServerInstallSource | undefined,
) => string = (
  words: keyof typeof WHERE_TO_LOOK_ON_INSTALL,
  installKind: ServerInstallKind | undefined,
  installSource?: ServerInstallSource | undefined,
): string => {
  if (
    installKind === ServerInstallKind.DockerCompose &&
    installSource === ServerInstallSource.Quickstart
  ) {
    return WHERE_TO_LOOK_ON_QUICKSTART[words];
  }

  if (!installKind) {
    return UnexplainedErrorWords[words];
  }

  return getInstallKindWords({
    installKind: installKind,
    both: WHERE_TO_LOOK_ON_INSTALL[words][ServerInstallKind.Unknown],
    byInstallKind: {
      [ServerInstallKind.DockerCompose]: UnexplainedErrorWords[words],
      [ServerInstallKind.Kubernetes]:
        WHERE_TO_LOOK_ON_INSTALL[words][ServerInstallKind.Kubernetes],
    },
  });
};

// Why it failed, what to do next and, for some readers, where to look.
export interface UnexplainedErrorExplanation {
  why: string;
  next: string;
  whereToLook: string | null;
}

/*
 * The English words (translation keys) for each kind, for the reader the
 * page has. ErrorExplanation draws them as a block of their own, and
 * ErrorSentence inside a sentence a card writes around them
 * (Common/UI/Utils/ErrorInSentence): one set of words for both.
 */
export const getExplanationWords: (
  data: {
    error: UnexplainedError;
  } & UnexplainedErrorReader,
) => UnexplainedErrorExplanation = (
  data: {
    error: UnexplainedError;
  } & UnexplainedErrorReader,
): UnexplainedErrorExplanation => {
  const isSelfHostedAdmin: boolean =
    !data.isCloud && data.isMasterAdmin && !data.isVisitor;

  switch (data.error.kind) {
    case UnexplainedErrorKind.ServerWithReference:
    case UnexplainedErrorKind.ServerMessageWithReference:
      return {
        // A failure the server explained is said in its own words (#12828).
        why:
          (data.error.kind ===
            UnexplainedErrorKind.ServerMessageWithReference &&
            data.error.message) ||
          UnexplainedErrorWords.serverWhy,
        next: data.isVisitor
          ? UnexplainedErrorWords.serverNext
          : data.isCloud
            ? UnexplainedErrorWords.serverNextWithReferenceCloud
            : UnexplainedErrorWords.serverNextWithReferenceSelfHosted,
        whereToLook: isSelfHostedAdmin
          ? whereToLookOnInstall(
              "adminWhereToLookWithReference",
              data.installKind,
              data.installSource,
            )
          : null,
      };
    case UnexplainedErrorKind.Server:
      return {
        why: UnexplainedErrorWords.serverWhy,
        next: UnexplainedErrorWords.serverNext,
        whereToLook: isSelfHostedAdmin
          ? whereToLookOnInstall(
              "adminWhereToLook",
              data.installKind,
              data.installSource,
            )
          : null,
      };
    case UnexplainedErrorKind.ServerDown:
      return {
        why: UnexplainedErrorWords.serverDownWhy,
        next: UnexplainedErrorWords.serverDownNext,
        whereToLook:
          data.isCloud || data.isVisitor
            ? null
            : whereToLookOnInstall(
                "serverDownWhereToLook",
                data.installKind,
                data.installSource,
              ),
      };
    case UnexplainedErrorKind.Unreachable:
      return {
        why: UnexplainedErrorWords.unreachableWhy,
        next: UnexplainedErrorWords.unreachableNext,
        whereToLook: null,
      };
    case UnexplainedErrorKind.TooLarge:
      return {
        why: UnexplainedErrorWords.tooLargeWhy,
        next: UnexplainedErrorWords.tooLargeNext,
        // The proxy's limit, for whoever can raise it.
        whereToLook: isSelfHostedAdmin
          ? UnexplainedErrorWords.tooLargeWhereToLook
          : null,
      };
    case UnexplainedErrorKind.TooLargeForOneUptime:
      return {
        why: UnexplainedErrorWords.tooLargeForOneUptimeWhy,
        next: UnexplainedErrorWords.tooLargeNext,
        /*
         * OneUptime refused it itself, so no proxy's limit is to blame, and
         * nothing on a self-hosted server sets this one (#8567).
         */
        whereToLook: null,
      };
    default:
      return {
        why: UnexplainedErrorWords.pageWhy,
        next: UnexplainedErrorWords.pageNext,
        whereToLook: null,
      };
  }
};
