import IconProp from "../../../Types/Icon/IconProp";
import { Translator, translationKey } from "../../Utils/TranslateTemplate";
import useTranslator from "../../Utils/UseTranslator";
import CopyTextButton from "../CopyTextButton/CopyTextButton";
import Icon from "../Icon/Icon";
import ConfirmModal from "../Modal/ConfirmModal";
import React, { FunctionComponent, ReactElement, useState } from "react";

/*
 * A SECRET SHOWN ONCE: a secret OneUptime made just now and keeps only as its
 * hash - the server's master API key (Admin Dashboard > Settings > API Key,
 * #7901), a project's API key when it is created or reset (#8902), a SCIM
 * bearer token (#9012), or a blocklist feed secret (#10345).
 *
 * This is the one time anyone sees it, so Done is the only way out - no
 * Escape, no X, no click beside it - and the focus starts on the dialog,
 * not on Done, so a reflex Enter does not close it either. Clicking Done
 * before copying displays a clear inline confirmation nudge ("Done anyway")
 * so nobody loses a one-time secret by mistake (#12003). The secret is drawn
 * as written, left to right on every page, with a copy button and optional
 * caller-supplied collapsible quick-copy usage snippets (omitted by default
 * for generic secrets so callers never show misleading instructions, #12123).
 * The caller forgets the secret when onDone is called.
 *
 * The title, the description and the button's text are the caller's, in
 * English: ConfirmModal looks them up in the page's language - unless the
 * caller says the title is in the reader's words already
 * (isTitleTranslated), which is then drawn as given.
 */

export interface ShownOnceSecretSnippet {
  label: string;
  value: string;
  dataTestId?: string | undefined;
  copyButtonTestId?: string | undefined;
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
   * Optional usage snippets shown inside a collapsed "Show quick-copy
   * snippets" disclosure. Omitted or empty for generic secrets.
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

export const getApiKeyShownOnceSnippets: (
  secret: string,
) => Array<ShownOnceSecretSnippet> = (
  secret: string,
): Array<ShownOnceSecretSnippet> => {
  return [
    {
      label: SHOWN_ONCE_SECRET_COPY.httpHeaderLabel,
      value: `ApiKey: ${secret}`,
      dataTestId: "shown-once-snippet-header",
      copyButtonTestId: "shown-once-copy-header",
    },
    {
      label: SHOWN_ONCE_SECRET_COPY.envVarLabel,
      value: `export ONEUPTIME_API_KEY="${secret}"`,
      dataTestId: "shown-once-snippet-env",
      copyButtonTestId: "shown-once-copy-env",
    },
  ];
};

export const getBearerTokenShownOnceSnippets: (
  token: string,
) => Array<ShownOnceSecretSnippet> = (
  token: string,
): Array<ShownOnceSecretSnippet> => {
  return [
    {
      label: SHOWN_ONCE_SECRET_COPY.httpHeaderLabel,
      value: `Authorization: Bearer ${token}`,
      dataTestId: "shown-once-snippet-header",
      copyButtonTestId: "shown-once-copy-header",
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

  const snippets: Array<ShownOnceSecretSnippet> = props.snippets || [];
  const hasSnippets: boolean = snippets.length > 0;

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

        {hasSnippets ? (
          <div>
            <button
              type="button"
              aria-expanded={showSnippets}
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
                        key={snippet.dataTestId || `${snippet.label}-${index}`}
                        className="space-y-1"
                      >
                        <p className="text-xs font-medium text-gray-600">
                          {translate(snippet.label)}
                        </p>
                        <div className="flex items-center gap-2 rounded border border-gray-200 bg-white px-2.5 py-1.5">
                          <code
                            dir="ltr"
                            data-testid={snippet.dataTestId}
                            className="min-w-0 flex-1 break-all font-mono text-xs text-gray-800"
                          >
                            {snippet.value}
                          </code>
                          <CopyTextButton
                            textToBeCopied={snippet.value}
                            size="xs"
                            variant="soft"
                            dataTestId={snippet.copyButtonTestId}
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
