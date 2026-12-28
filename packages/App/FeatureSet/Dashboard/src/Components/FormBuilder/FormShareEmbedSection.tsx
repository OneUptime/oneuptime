import FormsCopy from "./FormsCopy";
import IconProp from "Common/Types/Icon/IconProp";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import CopyTextButton from "Common/UI/Components/CopyTextButton/CopyTextButton";
import Icon from "Common/UI/Components/Icon/Icon";
import Input, { InputType } from "Common/UI/Components/Input/Input";
import { loadQRCodeImage } from "Common/UI/Components/QR/QRCodeLoader";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useId,
  useMemo,
  useState,
} from "react";

/*
 * Collapsed "Embed & QR Code" disclosure inside FormShareLinkCard:
 *  - one-click copyable <iframe> embed snippet with configurable height;
 *  - lazy-loaded SVG QR code via the shared QRCodeLoader, plus SVG download.
 */

export interface ComponentProps {
  url: string;
}

export const DEFAULT_FORM_EMBED_HEIGHT_PX: number = 700;
export const MIN_FORM_EMBED_HEIGHT_PX: number = 200;
export const MAX_FORM_EMBED_HEIGHT_PX: number = 3000;
const DEFAULT_FORM_EMBED_TITLE: string = "OneUptime Form";

function escapeHtmlAttribute(value: string): string {
  return value
    .replace(/&/g, "&amp;")
    .replace(/"/g, "&quot;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;");
}

export function normalizeEmbedHeight(raw: string | number): number {
  const parsed: number =
    typeof raw === "number" ? Math.round(raw) : parseInt(raw, 10);

  if (!Number.isFinite(parsed)) {
    return DEFAULT_FORM_EMBED_HEIGHT_PX;
  }

  return Math.max(
    MIN_FORM_EMBED_HEIGHT_PX,
    Math.min(MAX_FORM_EMBED_HEIGHT_PX, parsed),
  );
}

export function buildFormEmbedSnippet(
  url: string,
  heightPx: number = DEFAULT_FORM_EMBED_HEIGHT_PX,
  embedTitle: string = DEFAULT_FORM_EMBED_TITLE,
): string {
  const safeHeight: number = normalizeEmbedHeight(heightPx);
  const attributes: Array<[string, string]> = [
    ["src", url],
    ["width", "100%"],
    ["height", String(safeHeight)],
    ["style", "border: 0;"],
    ["title", embedTitle],
  ];
  const serialized: string = attributes
    .map(([name, value]: [string, string]): string => {
      return `${name}="${escapeHtmlAttribute(value)}"`;
    })
    .join(" ");

  return `<iframe ${serialized}></iframe>`;
}

const SVG_DATA_URL_PREFIX: string = "data:image/svg+xml;charset=utf-8,";

export function decodeSvgFromDataUrl(dataUrl: string): string | null {
  if (!dataUrl.startsWith(SVG_DATA_URL_PREFIX)) {
    return null;
  }

  try {
    return decodeURIComponent(dataUrl.slice(SVG_DATA_URL_PREFIX.length));
  } catch {
    return null;
  }
}

const FormShareEmbedSection: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const sectionId: string = useId();
  const [isExpanded, setIsExpanded] = useState<boolean>(false);
  const [heightInput, setHeightInput] = useState<string>(
    String(DEFAULT_FORM_EMBED_HEIGHT_PX),
  );
  const [qrDataUrl, setQrDataUrl] = useState<string | null>(null);
  const [hasQrError, setHasQrError] = useState<boolean>(false);

  const tx: (text: string) => string = (text: string): string => {
    return translator.translateText(text) || text;
  };

  useEffect(() => {
    if (!isExpanded) {
      return;
    }

    let isCurrent: boolean = true;
    setQrDataUrl(null);
    setHasQrError(false);

    loadQRCodeImage(props.url).then(
      (dataUrl: string): void => {
        if (isCurrent) {
          setQrDataUrl(dataUrl);
        }
      },
      (): void => {
        if (isCurrent) {
          setHasQrError(true);
        }
      },
    );

    return () => {
      isCurrent = false;
    };
  }, [isExpanded, props.url]);

  const snippet: string = useMemo((): string => {
    return buildFormEmbedSnippet(props.url, normalizeEmbedHeight(heightInput));
  }, [props.url, heightInput]);

  const downloadQrSvg: () => void = (): void => {
    if (!qrDataUrl) {
      return;
    }

    const svgMarkup: string | null = decodeSvgFromDataUrl(qrDataUrl);
    if (!svgMarkup) {
      return;
    }

    const blob: Blob = new Blob([svgMarkup], {
      type: "image/svg+xml;charset=utf-8",
    });
    const objectUrl: string = window.URL.createObjectURL(blob);
    const anchor: HTMLAnchorElement = document.createElement("a");
    anchor.href = objectUrl;
    anchor.download = "form-qr-code.svg";
    document.body.appendChild(anchor);
    anchor.click();
    document.body.removeChild(anchor);
    window.URL.revokeObjectURL(objectUrl);
  };

  return (
    <div
      className="border-t border-gray-200 pt-4"
      data-testid="form-share-embed-section"
    >
      <button
        type="button"
        aria-expanded={isExpanded}
        aria-controls={`${sectionId}-panel`}
        data-testid="form-share-embed-toggle"
        onClick={() => {
          setIsExpanded((prev: boolean): boolean => {
            return !prev;
          });
        }}
        className="flex w-full items-center justify-between gap-2 rounded-md border border-gray-200 bg-gray-50 px-3 py-2 text-left text-sm font-medium text-gray-700 hover:bg-gray-100 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 transition-colors"
      >
        <span className="flex items-center gap-2">
          <Icon icon={IconProp.QrCode} className="h-4 w-4 text-gray-500" />
          <span>{tx(FormsCopy.embedAndQrTitle)}</span>
        </span>
        <Icon
          icon={isExpanded ? IconProp.ChevronDown : IconProp.ChevronRight}
          className="h-4 w-4 text-gray-500"
        />
      </button>

      {isExpanded ? (
        <div
          id={`${sectionId}-panel`}
          data-testid="form-share-embed-panel"
          className="mt-4 grid grid-cols-1 gap-6 md:grid-cols-3"
        >
          <div className="space-y-3 md:col-span-2">
            <div>
              <h4 className="text-sm font-medium text-gray-900">
                {tx(FormsCopy.embedSnippetTitle)}
              </h4>
              <p className="mt-0.5 text-xs text-gray-500">
                {tx(FormsCopy.embedSnippetDescription)}
              </p>
            </div>

            <div className="max-w-[160px]">
              <label
                htmlFor={`${sectionId}-embed-height`}
                className="block text-xs font-medium text-gray-700 mb-1"
              >
                {tx(FormsCopy.embedHeightLabel)}
              </label>
              <Input
                id={`${sectionId}-embed-height`}
                dataTestId="form-share-embed-height"
                type={InputType.NUMBER}
                value={heightInput}
                onChange={(value: string) => {
                  setHeightInput(value);
                }}
              />
            </div>

            <div className="space-y-2">
              <pre
                data-testid="form-share-embed-snippet"
                className="overflow-x-auto rounded-md border border-gray-200 bg-gray-50 px-3 py-2 font-mono text-xs text-gray-800 whitespace-pre-wrap break-all"
              >
                <code>{snippet}</code>
              </pre>
              <div>
                <CopyTextButton
                  textToBeCopied={snippet}
                  label={FormsCopy.copyEmbedCode}
                  size="sm"
                  variant="soft"
                  dataTestId="form-share-embed-copy"
                />
              </div>
            </div>
          </div>

          <div className="space-y-3 md:col-span-1">
            <div>
              <h4 className="text-sm font-medium text-gray-900">
                {tx(FormsCopy.qrCodeTitle)}
              </h4>
              <p className="mt-0.5 text-xs text-gray-500">
                {tx(FormsCopy.qrCodeDescription)}
              </p>
            </div>

            <div className="flex flex-col items-start gap-3">
              {hasQrError ? (
                <div
                  role="alert"
                  data-testid="form-share-qr-error"
                  className="flex items-center gap-2 rounded-md border border-amber-200 bg-amber-50 px-3 py-2 text-xs text-amber-800"
                >
                  <Icon icon={IconProp.Alert} className="h-4 w-4 shrink-0" />
                  <span>{tx("The QR code could not be shown.")}</span>
                </div>
              ) : qrDataUrl ? (
                <img
                  src={qrDataUrl}
                  alt={tx(FormsCopy.qrCodeTitle)}
                  data-testid="form-share-qr-image"
                  className="h-40 w-40 rounded-md border border-gray-200 bg-white p-1"
                />
              ) : (
                <div
                  role="img"
                  aria-label={tx(FormsCopy.qrCodeTitle)}
                  aria-busy="true"
                  data-testid="form-share-qr-loading"
                  className="h-40 w-40 animate-pulse rounded-md bg-gray-100"
                />
              )}

              <Button
                title={FormsCopy.downloadSvg}
                icon={IconProp.Download}
                buttonStyle={ButtonStyleType.OUTLINE}
                buttonSize={ButtonSize.Small}
                disabled={!qrDataUrl}
                dataTestId="form-share-qr-download"
                onClick={downloadQrSvg}
              />
            </div>
          </div>
        </div>
      ) : null}
    </div>
  );
};

export default FormShareEmbedSection;
