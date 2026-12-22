import Button, { ButtonSize, ButtonStyleType } from "../Button/Button";
import ButtonType from "../Button/ButtonTypes";
import Icon from "../Icon/Icon";
import LayeredPopover from "../Tooltip/LayeredPopover";
import IconProp from "../../../Types/Icon/IconProp";
import { Translator, translationKey } from "../../Utils/TranslateTemplate";
import useTranslator from "../../Utils/UseTranslator";
import {
  isSafePreviewHref,
  normalizeLinkUrl,
} from "./MarkdownEditorEnhancements";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useId,
  useRef,
  useState,
} from "react";

export const MARKDOWN_LINK_POPOVER_TEST_ID: string = "markdown-link-popover";
export const MARKDOWN_LINK_URL_INPUT_TEST_ID: string =
  "markdown-link-url-input";
export const MARKDOWN_LINK_TEXT_INPUT_TEST_ID: string =
  "markdown-link-text-input";
export const MARKDOWN_LINK_APPLY_BUTTON_TEST_ID: string =
  "markdown-link-apply-button";
export const MARKDOWN_LINK_REMOVE_BUTTON_TEST_ID: string =
  "markdown-link-remove-button";
export const MARKDOWN_ACTIVE_LINK_BAR_TEST_ID: string =
  "markdown-active-link-bar";

const INSERT_LINK_LABEL: string = translationKey("Insert link");
const EDIT_LINK_LABEL: string = translationKey("Edit link");
const REMOVE_LINK_LABEL: string = translationKey("Remove link");
const OPEN_LINK_LABEL: string = translationKey("Open link");
const URL_LABEL: string = translationKey("URL");
const TEXT_LABEL: string = translationKey("Text");
const OPTIONAL_TEXT_PLACEHOLDER: string = translationKey(
  "Optional display text",
);
const INVALID_URL_MESSAGE: string = translationKey("Enter a valid URL.");

export interface MarkdownLinkPopoverProps {
  anchorRef: React.RefObject<HTMLElement | null>;
  ownerRef: React.RefObject<HTMLElement | null>;
  initialUrl: string;
  initialText: string;
  isEditingExisting: boolean;
  onApply: (url: string, text: string) => void;
  onRemove?: (() => void) | undefined;
  onClose: () => void;
}

export const MarkdownLinkPopover: FunctionComponent<
  MarkdownLinkPopoverProps
> = (props: MarkdownLinkPopoverProps): ReactElement => {
  const translator: Translator = useTranslator();
  const urlInputId: string = `markdown-link-url-${useId()}`;
  const textInputId: string = `markdown-link-text-${useId()}`;
  const popoverRef: React.RefObject<HTMLDivElement> =
    useRef<HTMLDivElement>(null);
  const urlInputRef: React.RefObject<HTMLInputElement> =
    useRef<HTMLInputElement>(null);

  const [urlValue, setUrlValue] = useState<string>(props.initialUrl);
  const [textValue, setTextValue] = useState<string>(props.initialText);
  const [errorMessage, setErrorMessage] = useState<string>("");

  const onCloseRef: React.MutableRefObject<() => void> = useRef(props.onClose);
  onCloseRef.current = props.onClose;

  useEffect(() => {
    const input: HTMLInputElement | null = urlInputRef.current;
    if (input) {
      input.focus();
      input.select();
    }
  }, []);

  useEffect(() => {
    const handleOutsidePointerDown: (event: PointerEvent) => void = (
      event: PointerEvent,
    ): void => {
      const target: Node | null = event.target as Node | null;
      if (!target) {
        return;
      }
      if (popoverRef.current?.contains(target)) {
        return;
      }
      onCloseRef.current();
    };
    document.addEventListener("pointerdown", handleOutsidePointerDown);
    return () => {
      document.removeEventListener("pointerdown", handleOutsidePointerDown);
    };
  }, []);

  const tx: (key: string) => string = (key: string): string => {
    return translator.translateText(key) || key;
  };

  const handleSubmit: () => void = (): void => {
    const normalized: string | null = normalizeLinkUrl(urlValue);
    if (!normalized) {
      setErrorMessage(tx(INVALID_URL_MESSAGE));
      urlInputRef.current?.focus();
      return;
    }
    setErrorMessage("");
    props.onApply(normalized, textValue.trim());
  };

  const handleKeyDown: (event: React.KeyboardEvent<HTMLDivElement>) => void = (
    event: React.KeyboardEvent<HTMLDivElement>,
  ): void => {
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      props.onClose();
    }
  };

  const handleInputKeyDown: (
    event: React.KeyboardEvent<HTMLInputElement>,
  ) => void = (event: React.KeyboardEvent<HTMLInputElement>): void => {
    if (event.key === "Enter") {
      event.preventDefault();
      event.stopPropagation();
      handleSubmit();
    }
  };

  const dialogTitle: string = props.isEditingExisting
    ? tx(EDIT_LINK_LABEL)
    : tx(INSERT_LINK_LABEL);

  return (
    <LayeredPopover
      anchorRef={props.anchorRef}
      ownerRef={props.ownerRef}
      isFieldPopup={true}
      side="bottom"
      align="start"
      gap={6}
      dataTestId={MARKDOWN_LINK_POPOVER_TEST_ID}
    >
      <div
        ref={popoverRef}
        role="dialog"
        aria-label={dialogTitle}
        onKeyDown={handleKeyDown}
        className="w-72 max-w-[calc(100vw-1rem)] rounded-lg border border-gray-200 bg-white p-3 shadow-lg sm:w-80"
      >
        <div className="space-y-2.5">
          <div>
            <label
              htmlFor={urlInputId}
              className="mb-1 block text-xs font-medium text-gray-700"
            >
              {tx(URL_LABEL)}
            </label>
            <input
              ref={urlInputRef}
              id={urlInputId}
              type="text"
              dir="ltr"
              value={urlValue}
              placeholder="https://example.com"
              data-testid={MARKDOWN_LINK_URL_INPUT_TEST_ID}
              aria-invalid={errorMessage ? "true" : undefined}
              onChange={(event: React.ChangeEvent<HTMLInputElement>) => {
                setUrlValue(event.target.value);
                if (errorMessage) {
                  setErrorMessage("");
                }
              }}
              onKeyDown={handleInputKeyDown}
              className={`block w-full rounded-md border bg-white px-2.5 py-1.5 text-sm text-gray-900 placeholder-gray-400 focus:outline-none focus:ring-1 ${
                errorMessage
                  ? "border-red-300 focus:border-red-500 focus:ring-red-500"
                  : "border-gray-300 focus:border-indigo-500 focus:ring-indigo-500"
              }`}
            />
            {errorMessage ? (
              <p role="alert" className="mt-1 text-xs font-medium text-red-600">
                {errorMessage}
              </p>
            ) : null}
          </div>

          <div>
            <label
              htmlFor={textInputId}
              className="mb-1 block text-xs font-medium text-gray-700"
            >
              {tx(TEXT_LABEL)}
            </label>
            <input
              id={textInputId}
              type="text"
              value={textValue}
              placeholder={tx(OPTIONAL_TEXT_PLACEHOLDER)}
              data-testid={MARKDOWN_LINK_TEXT_INPUT_TEST_ID}
              onChange={(event: React.ChangeEvent<HTMLInputElement>) => {
                setTextValue(event.target.value);
              }}
              onKeyDown={handleInputKeyDown}
              className="block w-full rounded-md border border-gray-300 bg-white px-2.5 py-1.5 text-sm text-gray-900 placeholder-gray-400 focus:border-indigo-500 focus:outline-none focus:ring-1 focus:ring-indigo-500"
            />
          </div>

          <div className="flex items-center justify-between gap-2 pt-1">
            <div>
              {props.isEditingExisting && props.onRemove ? (
                <button
                  type="button"
                  data-testid={MARKDOWN_LINK_REMOVE_BUTTON_TEST_ID}
                  onClick={props.onRemove}
                  className="inline-flex items-center gap-1 rounded-md px-2 py-1 text-xs font-medium text-red-600 transition-colors hover:bg-red-50 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
                >
                  <Icon icon={IconProp.LinkSlash} className="h-3.5 w-3.5" />
                  <span>{tx(REMOVE_LINK_LABEL)}</span>
                </button>
              ) : null}
            </div>

            <div className="flex items-center gap-1.5">
              <Button
                title="Cancel"
                type={ButtonType.Button}
                buttonStyle={ButtonStyleType.NORMAL}
                buttonSize={ButtonSize.Small}
                onClick={props.onClose}
              />
              <Button
                title="Apply"
                type={ButtonType.Button}
                buttonStyle={ButtonStyleType.PRIMARY}
                buttonSize={ButtonSize.Small}
                dataTestId={MARKDOWN_LINK_APPLY_BUTTON_TEST_ID}
                onClick={handleSubmit}
              />
            </div>
          </div>
        </div>
      </div>
    </LayeredPopover>
  );
};

export interface MarkdownActiveLinkBarProps {
  linkElement: HTMLAnchorElement;
  ownerRef: React.RefObject<HTMLElement | null>;
  toolbarRef: React.MutableRefObject<HTMLDivElement | null>;
  onEdit: () => void;
  onRemove: () => void;
  onDismiss: () => void;
}

const keepFocusOnMouseDown: (event: React.MouseEvent<HTMLElement>) => void = (
  event: React.MouseEvent<HTMLElement>,
): void => {
  event.preventDefault();
};

export const MarkdownActiveLinkBar: FunctionComponent<
  MarkdownActiveLinkBarProps
> = (props: MarkdownActiveLinkBarProps): ReactElement => {
  const translator: Translator = useTranslator();
  const anchorRef: React.MutableRefObject<HTMLAnchorElement | null> = useRef(
    props.linkElement,
  );
  anchorRef.current = props.linkElement;

  const tx: (key: string) => string = (key: string): string => {
    return translator.translateText(key) || key;
  };

  const href: string = props.linkElement.getAttribute("href") || "";
  const canOpen: boolean = isSafePreviewHref(href);
  const editLabel: string = tx(EDIT_LINK_LABEL);
  const removeLabel: string = tx(REMOVE_LINK_LABEL);
  const openLabel: string = tx(OPEN_LINK_LABEL);

  return (
    <LayeredPopover
      anchorRef={anchorRef}
      ownerRef={props.ownerRef}
      isFieldPopup={true}
      side="bottom"
      align="start"
      gap={6}
      dataTestId={MARKDOWN_ACTIVE_LINK_BAR_TEST_ID}
    >
      <div
        ref={(node: HTMLDivElement | null) => {
          props.toolbarRef.current = node;
        }}
        role="toolbar"
        aria-label={tx("Link")}
        onKeyDown={(event: React.KeyboardEvent<HTMLDivElement>) => {
          if (event.key === "Escape") {
            event.preventDefault();
            event.stopPropagation();
            props.onDismiss();
          }
        }}
        className="flex max-w-[calc(100vw-1rem)] items-center gap-1 rounded-lg border border-gray-200 bg-white px-2 py-1 shadow-md"
      >
        {canOpen ? (
          <a
            href={href}
            target="_blank"
            rel="noopener noreferrer"
            title={openLabel}
            aria-label={openLabel}
            dir="ltr"
            className="inline-flex max-w-52 items-center gap-1.5 rounded px-1.5 py-0.5 text-xs font-medium text-indigo-700 transition-colors hover:bg-indigo-50 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
          >
            <Icon
              icon={IconProp.ExternalLink}
              className="h-3.5 w-3.5 shrink-0"
            />
            <span className="truncate">{href}</span>
          </a>
        ) : (
          <span
            dir="ltr"
            className="max-w-52 truncate px-1.5 py-0.5 text-xs text-gray-600"
          >
            {href}
          </span>
        )}
        <div aria-hidden="true" className="h-4 w-px shrink-0 bg-gray-200" />
        <button
          type="button"
          title={editLabel}
          aria-label={editLabel}
          data-testid="markdown-active-link-edit"
          onMouseDown={keepFocusOnMouseDown}
          onClick={props.onEdit}
          className="inline-flex h-7 w-7 items-center justify-center rounded-md text-gray-600 transition-colors hover:bg-gray-100 hover:text-gray-900 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 [@media(pointer:coarse)]:h-11 [@media(pointer:coarse)]:w-11"
        >
          <Icon icon={IconProp.Pencil} className="h-3.5 w-3.5" />
        </button>
        <button
          type="button"
          title={removeLabel}
          aria-label={removeLabel}
          data-testid="markdown-active-link-remove"
          onMouseDown={keepFocusOnMouseDown}
          onClick={props.onRemove}
          className="inline-flex h-7 w-7 items-center justify-center rounded-md text-gray-600 transition-colors hover:bg-red-50 hover:text-red-600 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 [@media(pointer:coarse)]:h-11 [@media(pointer:coarse)]:w-11"
        >
          <Icon icon={IconProp.LinkSlash} className="h-3.5 w-3.5" />
        </button>
      </div>
    </LayeredPopover>
  );
};
