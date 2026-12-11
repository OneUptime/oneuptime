import IconProp from "../../../Types/Icon/IconProp";
import { Translator, translationKey } from "../../Utils/TranslateTemplate";
import useTranslator from "../../Utils/UseTranslator";
import CopyTextButton from "../CopyTextButton/CopyTextButton";
import Icon from "../Icon/Icon";
import ConfirmModal from "../Modal/ConfirmModal";
import React, {
  FunctionComponent,
  MutableRefObject,
  ReactElement,
  useEffect,
  useRef,
  useState,
} from "react";

/*
 * A SECRET SHOWN ONCE: a credential OneUptime made just now and keeps only as
 * its hash - the server's master API key (Admin Dashboard > Settings > API
 * Key, #7901), a project's API key when created or reset (#8902), a SCIM
 * bearer token (#9012), or a blocklist feed's secret (#10345).
 *
 * This is the one time anyone sees it, so Done is the only way out - no
 * Escape, no X, no click beside it - and the focus starts on the dialog,
 * not on Done, so a reflex Enter does not close it either. Clicking Done
 * before copying displays a clear inline confirmation nudge ("Done anyway")
 * so nobody loses a one-time secret by mistake (#12003). The secret is drawn
 * as written, left to right on every page, with a copy button and opt-in
 * collapsible quick-copy usage snippets supplied by the caller (#12123) so
 * non-API-key secrets never show invalid copy-paste instructions. The caller
 * forgets the secret when onDone is called.
 *
 * The title, the description and the button's text are the caller's, in
 * English: ConfirmModal looks them up in the page's language - unless the
 * caller says the title is in the reader's words already
 * (isTitleTranslated), which is then drawn as given.
 */

export interface ShownOnceSecretSnippet {
  /*
   * Label shown above the snippet, in English (a locale key such as
   * SHOWN_ONCE_SECRET_COPY.httpHeaderLabel). ShownOnceSecretModal looks it up
   * in the reader's language.
   */
  label: string;
  // Exact snippet text displayed left-to-right in monospace and copied verbatim.
  value: string;
  // Optional stable test IDs for the snippet code element and its copy button.
  testId?: string | undefined;
  copyTestId?: string | undefined;
}

export interface ComponentProps {
  title: string;
  /*
   * The title is in the reader's words already: drawn as given, never
   * looked up again (#8423). Left unset, ConfirmModal looks it up.
   */
  isTitleTranslated?: boolean | undefined;
  description: string;
  secret: string;
  doneButtonText: string;
  onDone: () => void;
  /*
   * Opt-in quick-copy snippets for callers whose secret has a canonical header
   * or shell usage format (e.g. getApiKeyShownOnceSnippets,
   * getBearerTokenShownOnceSnippets). Omitted or empty by default so generic
   * secrets do not display a quick-copy toggle (#12123).
   */
  snippets?: Array<ShownOnceSecretSnippet> | undefined;
  // The box that holds the secret, and the secret itself, for tests.
  dataTestId?: string | undefined;
  valueTestId?: string | undefined;
}

export const SHOWN_ONCE_SECRET_TEST_ID: string = "shown-once-secret";
export const SHOWN_ONCE_SECRET_VALUE_TEST_ID: string =
  "shown-once-secret-value";
export const SHOWN_ONCE_UNCOPIED_WARNING_TEST_ID: string =
  "shown-once-uncopied-warning";
export const SHOWN_ONCE_SNIPPETS_TOGGLE_TEST_ID: string =
  "shown-once-snippets-toggle";
export const SHOWN_ONCE_SNIPPETS_TEST_ID: string = "shown-once-snippets";
export const SHOWN_ONCE_SNIPPET_HEADER_TEST_ID: string =
  "shown-once-snippet-header";
export const SHOWN_ONCE_COPY_HEADER_TEST_ID: string = "shown-once-copy-header";
export const SHOWN_ONCE_SNIPPET_ENV_TEST_ID: string = "shown-once-snippet-env";
export const SHOWN_ONCE_COPY_ENV_TEST_ID: string = "shown-once-copy-env";

export const SHOWN_ONCE_SECRET_COPY: Readonly<{
  uncopiedWarning: string;
  doneAnyway: string;
  showSnippets: string;
  hideSnippets: string;
  httpHeaderLabel: string;
  envVarLabel: string;
}> = {
  uncopiedWarning: translationKey(
    "You haven't copied this secret yet. Once you close this dialog, it cannot be shown again.",
  ),
  doneAnyway: translationKey("Done anyway"),
  showSnippets: translationKey("Show quick-copy snippets"),
  hideSnippets: translationKey("Hide quick-copy snippets"),
  httpHeaderLabel: translationKey("HTTP header"),
  envVarLabel: translationKey("Shell environment variable"),
};

// Characters that are special inside double-quoted POSIX shell strings.
const SHELL_DOUBLE_QUOTE_SPECIAL_CHARS: RegExp = /([\\"`$])/g;

const escapeForDoubleQuotedShell: (value: string) => string = (
  value: string,
): string => {
  return value.replace(SHELL_DOUBLE_QUOTE_SPECIAL_CHARS, "\\$1");
};

/*
 * Quick-copy snippets for OneUptime API keys (project API keys and the
 * server's master API key): both authenticate via the `ApiKey` HTTP header
 * and the `ONEUPTIME_API_KEY` environment variable (used by the CLI,
 * Terraform provider and API examples).
 */
export const getApiKeyShownOnceSnippets: (
  apiKey: string,
) => Array<ShownOnceSecretSnippet> = (
  apiKey: string,
): Array<ShownOnceSecretSnippet> => {
  if (!apiKey) {
    return [];
  }

  return [
    {
      label: SHOWN_ONCE_SECRET_COPY.httpHeaderLabel,
      value: `ApiKey: ${apiKey}`,
      testId: SHOWN_ONCE_SNIPPET_HEADER_TEST_ID,
      copyTestId: SHOWN_ONCE_COPY_HEADER_TEST_ID,
    },
    {
      label: SHOWN_ONCE_SECRET_COPY.envVarLabel,
      value: `export ONEUPTIME_API_KEY="${escapeForDoubleQuotedShell(apiKey)}"`,
      testId: SHOWN_ONCE_SNIPPET_ENV_TEST_ID,
      copyTestId: SHOWN_ONCE_COPY_ENV_TEST_ID,
    },
  ];
};

/*
 * Quick-copy snippet for Bearer-token secrets such as Project SCIM and
 * Status Page SCIM tokens, which authenticate via `Authorization: Bearer`.
 */
export const getBearerTokenShownOnceSnippets: (
  bearerToken: string,
) => Array<ShownOnceSecretSnippet> = (
  bearerToken: string,
): Array<ShownOnceSecretSnippet> => {
  if (!bearerToken) {
    return [];
  }

  return [
    {
      label: SHOWN_ONCE_SECRET_COPY.httpHeaderLabel,
      value: `Authorization: Bearer ${bearerToken}`,
      testId: SHOWN_ONCE_SNIPPET_HEADER_TEST_ID,
      copyTestId: SHOWN_ONCE_COPY_HEADER_TEST_ID,
    },
  ];
};

const ShownOnceSecretModal: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [hasCopied, setHasCopied] = useState<boolean>(false);
  const [isConfirmingUncopiedDismiss, setIsConfirmingUncopiedDismiss] =
    useState<boolean>(false);
  const [showSnippets, setShowSnippets] = useState<boolean>(false);
  const previousSecretRef: MutableRefObject<string> = useRef<string>(
    props.secret,
  );

  useEffect(() => {
    if (previousSecretRef.current !== props.secret) {
      previousSecretRef.current = props.secret;
      setHasCopied(false);
      setIsConfirmingUncopiedDismiss(false);
      setShowSnippets(false);
    }
  }, [props.secret]);

  const translate: (text: string) => string = (text: string): string => {
    return translator.translateText(text) || text;
  };

  const markCopied: () => void = (): void => {
    setHasCopied(true);
    setIsConfirmingUncopiedDismiss(false);
  };

  const handleDone: () => void = (): void => {
    if (!hasCopied && !isConfirmingUncopiedDismiss) {
      setIsConfirmingUncopiedDismiss(true);
      return;
    }

    props.onDone();
  };

  const snippets: Array<ShownOnceSecretSnippet> = (props.snippets || []).filter(
    (snippet: ShownOnceSecretSnippet): boolean => {
      return Boolean(snippet.value);
    },
  );

  return (
    <ConfirmModal
      title={props.title}
      isTitleTranslated={props.isTitleTranslated}
      description={props.description}
      submitButtonText={
        isConfirmingUncopiedDismiss
          ? SHOWN_ONCE_SECRET_COPY.doneAnyway
          : props.doneButtonText
      }
      isInitialFocusOnDialog={true}
      onSubmit={handleDone}
    >
      <div className="mt-4 space-y-3">
        <div
          className="flex items-center gap-3 rounded-md border border-gray-200 bg-gray-50 px-3 py-2"
          data-testid={props.dataTestId || SHOWN_ONCE_SECRET_TEST_ID}
        >
          {/* A key reads left to right on every page. */}
          <code
            className="min-w-0 flex-1 break-all font-mono text-sm text-gray-900"
            dir="ltr"
            data-testid={props.valueTestId || SHOWN_ONCE_SECRET_VALUE_TEST_ID}
          >
            {props.secret}
          </code>
          <CopyTextButton
            textToBeCopied={props.secret}
            size="sm"
            variant="soft"
            onCopied={markCopied}
          />
        </div>

        {isConfirmingUncopiedDismiss ? (
          <div
            role="alert"
            data-testid={SHOWN_ONCE_UNCOPIED_WARNING_TEST_ID}
            className="flex items-start gap-2 rounded-md border border-amber-200 bg-amber-50 px-3 py-2 text-xs text-amber-900"
          >
            <Icon
              icon={IconProp.Alert}
              className="mt-0.5 h-4 w-4 flex-shrink-0 text-amber-600"
            />
            <span>{translate(SHOWN_ONCE_SECRET_COPY.uncopiedWarning)}</span>
          </div>
        ) : (
          <></>
        )}

        {snippets.length > 0 ? (
          <div>
            <button
              type="button"
              aria-expanded={showSnippets}
              aria-controls={
                showSnippets ? SHOWN_ONCE_SNIPPETS_TEST_ID : undefined
              }
              data-testid={SHOWN_ONCE_SNIPPETS_TOGGLE_TEST_ID}
              onClick={() => {
                setShowSnippets((open: boolean): boolean => {
                  return !open;
                });
              }}
              className="inline-flex items-center gap-1.5 text-xs font-medium text-indigo-600 hover:text-indigo-800 focus:outline-none focus-visible:underline"
            >
              <Icon
                icon={showSnippets ? IconProp.ChevronUp : IconProp.ChevronDown}
                className="h-3.5 w-3.5"
              />
              <span>
                {translate(
                  showSnippets
                    ? SHOWN_ONCE_SECRET_COPY.hideSnippets
                    : SHOWN_ONCE_SECRET_COPY.showSnippets,
                )}
              </span>
            </button>

            {showSnippets ? (
              <div
                id={SHOWN_ONCE_SNIPPETS_TEST_ID}
                data-testid={SHOWN_ONCE_SNIPPETS_TEST_ID}
                className="mt-2 space-y-2 rounded-md border border-gray-200 bg-gray-50 p-3"
              >
                {snippets.map(
                  (
                    snippet: ShownOnceSecretSnippet,
                    index: number,
                  ): ReactElement => {
                    return (
                      <div
                        key={snippet.testId || `${snippet.label}-${index}`}
                        className="space-y-1"
                      >
                        <p className="text-xs font-medium text-gray-600">
                          {translate(snippet.label)}
                        </p>
                        <div className="flex items-center gap-2 rounded border border-gray-200 bg-white px-2.5 py-1.5">
                          <code
                            dir="ltr"
                            data-testid={snippet.testId}
                            className="min-w-0 flex-1 break-all font-mono text-xs text-gray-800"
                          >
                            {snippet.value}
                          </code>
                          <CopyTextButton
                            textToBeCopied={snippet.value}
                            size="xs"
                            variant="soft"
                            dataTestId={snippet.copyTestId}
                            onCopied={markCopied}
                          />
                        </div>
                      </div>
                    );
                  },
                )}
              </div>
            ) : (
              <></>
            )}
          </div>
        ) : (
          <></>
        )}
      </div>
    </ConfirmModal>
  );
};

export default ShownOnceSecretModal;
