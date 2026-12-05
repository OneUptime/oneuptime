import InlineSeparator from "../InlineSeparator/InlineSeparator";
import IsolatedText from "../IsolatedText/IsolatedText";
import Link from "../Link/Link";
import ErrorReference from "./ErrorReference";
import WhereToLookWords from "./WhereToLookWords";
import { BILLING_ENABLED, IS_ENTERPRISE_EDITION } from "../../Config";
import NewVersion, {
  NewVersionAudience,
} from "../../Utils/NewVersion/NewVersion";
import {
  getDiagnosticLogsUrlForReference,
  getOneUptimeHealthUrl,
  isOnOneUptimeHealth,
} from "../../Utils/OneUptimeHealthLink";
import { Translator } from "../../Utils/TranslateTemplate";
import User from "../../Utils/User";
import { getPageServerInstallKind } from "../../Utils/ServerInstallKind";
import useTranslator from "../../Utils/UseTranslator";
import {
  getSentenceSeparator,
  joinSentences,
} from "../../Utils/SentenceSeparator";
import {
  getExplanationWords,
  readUnexplainedError,
  UnexplainedError,
  UnexplainedErrorExplanation,
  UnexplainedErrorKind,
  UnexplainedErrorWords,
} from "../../../Types/Exception/UnexplainedError";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * An error nobody explained, as a person should read it (#6836): what
 * failed, why as far as anyone knows, what to do next, and - when the server
 * failed - the reference to give to whoever can look into it, with a copy
 * button. A master admin of a self-hosted server also reads where to look;
 * on a gateway's error, so does anyone on a self-hosted server, since who
 * installed it may not be signed in yet (#1741). A failure the server did
 * explain, in words of its own, is drawn the same way with its reference
 * (#12828): its words are why it failed.
 *
 * The shared places an error is drawn - a form's alert, a list that did not
 * load, the Error dialogs, the page that did not load - draw a message with
 * this when isUnexplainedErrorMessage says it is one of the sentences
 * API.getFriendlyMessage writes for these errors
 * (Common/Types/Exception/UnexplainedError), and draw every other message as
 * they always did.
 */

export interface ComponentProps {
  // A sentence API.getFriendlyMessage wrote (isUnexplainedErrorMessage).
  message: string;
  /*
   * What the page was doing, already in the reader's language: "The monitor
   * was not saved." Without it the first line says "This did not finish."
   */
  whatFailed?: string | undefined;
  /*
   * Leave the first line out where a title above already says what failed
   * ("Page Did Not Load").
   */
  hideWhatFailed?: boolean | undefined;
}

// Whether the message is one this draws, rather than words of their own.
export const isUnexplainedErrorMessage: (message: unknown) => boolean = (
  message: unknown,
): boolean => {
  return typeof message === "string" && readUnexplainedError(message) !== null;
};

/*
 * The words for each kind, for the reader the page has (in
 * Common/Types/Exception/UnexplainedError, where ErrorSentence reads them
 * too).
 */
export { getExplanationWords };

const ErrorExplanation: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  const say: (text: string) => string = (text: string): string => {
    return translator.translateText(text) || text;
  };

  const error: UnexplainedError | null = readUnexplainedError(props.message);

  if (!error) {
    // Not one of these: the message as it came, in the reader's language.
    return <>{say(props.message)}</>;
  }

  const isMasterAdmin: boolean = Boolean(User.isMasterAdmin());

  // A status page's or a public dashboard's reader (NewVersion's audience).
  const isVisitor: boolean =
    NewVersion.getAudience() === NewVersionAudience.Visitors;

  const words: UnexplainedErrorExplanation = getExplanationWords({
    error: error,
    isCloud: BILLING_ENABLED,
    isMasterAdmin: isMasterAdmin,
    isVisitor: isVisitor,
    installKind: getPageServerInstallKind(),
  });

  /*
   * OneUptime Health answers only while the server does, and is no link
   * from OneUptime Health itself.
   */
  const showHealthLink: boolean =
    !BILLING_ENABLED &&
    !isVisitor &&
    isMasterAdmin &&
    (error.kind === UnexplainedErrorKind.ServerWithReference ||
      error.kind === UnexplainedErrorKind.ServerMessageWithReference ||
      error.kind === UnexplainedErrorKind.Server) &&
    !isOnOneUptimeHealth();

  /*
   * The lines every OneUptime process logged for this request, in
   * OneUptime Health > Diagnostic Logs (#12827): the Enterprise Edition's,
   * so never a link to an upgrade notice on the Community Edition. On
   * OneUptime Health too, whose own requests fail with a reference.
   */
  const logLinesReference: string | null =
    !BILLING_ENABLED &&
    IS_ENTERPRISE_EDITION &&
    !isVisitor &&
    isMasterAdmin &&
    error.kind === UnexplainedErrorKind.ServerWithReference &&
    error.reference
      ? error.reference
      : null;

  return (
    <span className="block" data-testid="error-explanation">
      {!props.hideWhatFailed && (
        <span
          className="mb-1 block font-medium"
          data-testid="error-what-failed"
        >
          {props.whatFailed || say(UnexplainedErrorWords.didNotFinish)}
        </span>
      )}
      <span className="block" data-testid="error-why-and-next">
        {/*
         * Run together as the reader's script writes two sentences: no
         * space after Japanese's or Chinese's full stop.
         */}
        {error.kind === UnexplainedErrorKind.ServerMessageWithReference ? (
          /*
           * The server's own words (#12828), set apart and read the way
           * they are written, as ErrorMessageText draws a message: its
           * English on a Persian page keeps its full stop at its end.
           */
          <>
            <IsolatedText text={say(words.why)} />
            {getSentenceSeparator(say(words.why))}
            {say(words.next)}
          </>
        ) : (
          joinSentences([say(words.why), say(words.next)])
        )}
      </span>
      {/*
       * On a line of its own, placed as the lines above it are: centred
       * under centred lines, at their start where they start (#7622).
       */}
      {error.reference && <ErrorReference reference={error.reference} />}
      {words.whereToLook && (
        <span className="mt-2 block" data-testid="error-where-to-look">
          {/* The command in it drawn as a command, with a copy button (#7539). */}
          <WhereToLookWords
            text={say(words.whereToLook)}
            reference={error.reference}
          />
          {logLinesReference && (
            <>
              {" "}
              <Link
                className="underline"
                to={getDiagnosticLogsUrlForReference(logLinesReference)}
                dataTestId="error-open-log-lines"
              >
                {say(UnexplainedErrorWords.openMatchingLogLines)}
              </Link>
            </>
          )}
          {/*
           * Two links, two actions: set apart, so they never read as one
           * sentence.
           */}
          {logLinesReference && showHealthLink && <InlineSeparator />}
          {showHealthLink && (
            <>
              {" "}
              <Link
                className="underline"
                to={getOneUptimeHealthUrl()}
                dataTestId="error-open-health"
              >
                {say(UnexplainedErrorWords.openHealth)}
              </Link>
            </>
          )}
        </span>
      )}
    </span>
  );
};

export default ErrorExplanation;
