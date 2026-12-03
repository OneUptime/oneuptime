import {
  sanitizePreviewHtml,
  scopePreviewCss,
} from "./StatusPageLivePreviewSanitizer";
import File from "Common/Models/DatabaseModels/File";
import StatusPage from "Common/Models/DatabaseModels/StatusPage";
import StatusPageFooterLink from "Common/Models/DatabaseModels/StatusPageFooterLink";
import StatusPageHeaderLink from "Common/Models/DatabaseModels/StatusPageHeaderLink";
import ListResult from "Common/Types/BaseDatabase/ListResult";
import Query from "Common/Types/BaseDatabase/Query";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { Green } from "Common/Types/BrandColors";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import StatusPageTheme from "Common/Types/StatusPage/StatusPageTheme";
import StatusPageVisualTheme, {
  parseStatusPageVisualTheme,
} from "Common/Types/StatusPage/StatusPageVisualTheme";
import Icon from "Common/UI/Components/Icon/Icon";
import Skeleton from "Common/UI/Components/Skeleton/Skeleton";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "Common/UI/Utils/Project";
import { loadTailwindRuntimeFor } from "Common/UI/Utils/TailwindRuntime";
import { translationKey, Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";

export const STATUS_PAGE_LIVE_PREVIEW_TEST_ID: string =
  "status-page-live-preview";
export const STATUS_PAGE_LIVE_PREVIEW_CANVAS_TEST_ID: string =
  "status-page-live-preview-canvas";
export const STATUS_PAGE_LIVE_PREVIEW_CUSTOM_HEADER_TEST_ID: string =
  "status-page-live-preview-custom-header";
export const STATUS_PAGE_LIVE_PREVIEW_CUSTOM_FOOTER_TEST_ID: string =
  "status-page-live-preview-custom-footer";
export const STATUS_PAGE_LIVE_PREVIEW_STYLE_TEST_ID: string =
  "status-page-live-preview-style";
export const STATUS_PAGE_LIVE_PREVIEW_LIGHT_BUTTON_TEST_ID: string =
  "status-page-live-preview-light";
export const STATUS_PAGE_LIVE_PREVIEW_DARK_BUTTON_TEST_ID: string =
  "status-page-live-preview-dark";

const PREVIEW_SCOPE_CLASS: string = "status-page-live-preview-scope";
const PREVIEW_DARK_CLASS: string = "status-page-live-preview-dark";
const SAMPLE_BAR_COUNT: number = 24;

export interface ComponentProps {
  statusPageId: ObjectID;
  /** Increment to reload the preview after any branding or custom code save. */
  refreshToken?: number | undefined;
  onRefreshClick?: (() => void) | undefined;
}

interface PreviewData {
  statusPage: StatusPage | null;
  headerLinks: Array<StatusPageHeaderLink>;
  footerLinks: Array<StatusPageFooterLink>;
}

function useFilePreviewUrl(file: File | undefined): string | null {
  const [url, setUrl] = useState<string | null>(null);

  useEffect(() => {
    if (!file || !file.file || !file.fileType) {
      setUrl(null);
      return undefined;
    }

    if (
      typeof window !== "undefined" &&
      typeof window.URL?.createObjectURL === "function"
    ) {
      const blob: Blob = new Blob([file.file.buffer as ArrayBuffer], {
        type: file.fileType as string,
      });
      const objectUrl: string = window.URL.createObjectURL(blob);
      setUrl(objectUrl);

      return () => {
        if (typeof window.URL?.revokeObjectURL === "function") {
          window.URL.revokeObjectURL(objectUrl);
        }
      };
    }

    // Fallback for test environments without URL.createObjectURL.
    try {
      const bytes: Uint8Array = new Uint8Array(
        file.file.buffer as ArrayBuffer,
        file.file.byteOffset || 0,
        file.file.byteLength || file.file.length || 0,
      );
      let binary: string = "";
      for (let i: number = 0; i < bytes.length; i += 1) {
        binary += String.fromCharCode(bytes[i]!);
      }
      const base64: string =
        typeof btoa === "function"
          ? btoa(binary)
          : Buffer.from(bytes).toString("base64");
      setUrl(`data:${file.fileType as string};base64,${base64}`);
    } catch {
      setUrl(null);
    }

    return undefined;
  }, [file]);

  return url;
}

const StatusPageLivePreview: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const statusPageIdString: string = props.statusPageId.toString();

  const [data, setData] = useState<PreviewData | null>(null);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [previewMode, setPreviewMode] = useState<"light" | "dark">("light");
  const hasUserToggledModeRef: React.MutableRefObject<boolean> =
    useRef<boolean>(false);
  const readVersionRef: React.MutableRefObject<number> = useRef<number>(0);

  useEffect(() => {
    readVersionRef.current += 1;
    const version: number = readVersionRef.current;
    const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

    const fetchPreview: () => Promise<void> = async (): Promise<void> => {
      if (!data) {
        setIsLoading(true);
      }

      try {
        const [statusPage, headerLinksResult, footerLinksResult]: [
          StatusPage | null,
          ListResult<StatusPageHeaderLink>,
          ListResult<StatusPageFooterLink>,
        ] = await Promise.all([
          ModelAPI.getItem<StatusPage>({
            modelType: StatusPage,
            id: props.statusPageId,
            select: {
              _id: true,
              name: true,
              pageTitle: true,
              logoFile: {
                file: true,
                fileType: true,
              },
              darkThemeLogoFile: {
                file: true,
                fileType: true,
              },
              logoAltText: true,
              coverImageFile: {
                file: true,
                fileType: true,
              },
              coverImageAltText: true,
              overviewPageDescription: true,
              copyrightText: true,
              defaultBarColor: true,
              theme: true,
              visualTheme: true,
              headerHTML: true,
              footerHTML: true,
              customCSS: true,
            },
          }).catch(() => {
            return null;
          }),
          ModelAPI.getList<StatusPageHeaderLink>({
            modelType: StatusPageHeaderLink,
            query: {
              statusPageId: props.statusPageId,
              ...(projectId ? { projectId } : {}),
            } as Query<StatusPageHeaderLink>,
            select: {
              _id: true,
              title: true,
              order: true,
            },
            sort: {
              order: SortOrder.Ascending,
            },
            limit: LIMIT_PER_PROJECT,
            skip: 0,
          }).catch((): ListResult<StatusPageHeaderLink> => {
            return { data: [], count: 0, skip: 0, limit: 0 };
          }),
          ModelAPI.getList<StatusPageFooterLink>({
            modelType: StatusPageFooterLink,
            query: {
              statusPageId: props.statusPageId,
              ...(projectId ? { projectId } : {}),
            } as Query<StatusPageFooterLink>,
            select: {
              _id: true,
              title: true,
              order: true,
            },
            sort: {
              order: SortOrder.Ascending,
            },
            limit: LIMIT_PER_PROJECT,
            skip: 0,
          }).catch((): ListResult<StatusPageFooterLink> => {
            return { data: [], count: 0, skip: 0, limit: 0 };
          }),
        ]);

        if (version !== readVersionRef.current) {
          return;
        }

        setData({
          statusPage,
          headerLinks: headerLinksResult.data,
          footerLinks: footerLinksResult.data,
        });

        if (!hasUserToggledModeRef.current && statusPage?.theme) {
          setPreviewMode(
            statusPage.theme === StatusPageTheme.Dark ? "dark" : "light",
          );
        }
      } finally {
        if (version === readVersionRef.current) {
          setIsLoading(false);
        }
      }
    };

    void fetchPreview();
  }, [statusPageIdString, props.refreshToken]);

  const statusPage: StatusPage | null = data?.statusPage || null;
  const isDark: boolean = previewMode === "dark";
  const visualTheme: StatusPageVisualTheme = parseStatusPageVisualTheme(
    statusPage?.visualTheme,
  );
  const isBold: boolean = visualTheme === StatusPageVisualTheme.Bold;
  const isMinimal: boolean = visualTheme === StatusPageVisualTheme.Minimal;
  const isCompact: boolean = visualTheme === StatusPageVisualTheme.Compact;

  const logoUrl: string | null = useFilePreviewUrl(statusPage?.logoFile);
  const darkLogoUrl: string | null = useFilePreviewUrl(
    statusPage?.darkThemeLogoFile,
  );
  const coverUrl: string | null = useFilePreviewUrl(statusPage?.coverImageFile);

  const activeLogoUrl: string | null =
    isDark && darkLogoUrl ? darkLogoUrl : logoUrl;
  const needsLightLogoPlate: boolean = Boolean(
    isDark && !darkLogoUrl && logoUrl,
  );

  const sanitizedHeaderHtml: string = useMemo(() => {
    return sanitizePreviewHtml(statusPage?.headerHTML);
  }, [statusPage?.headerHTML]);

  const sanitizedFooterHtml: string = useMemo(() => {
    return sanitizePreviewHtml(statusPage?.footerHTML);
  }, [statusPage?.footerHTML]);

  /*
   * The page's own HTML may carry any Tailwind class, which the Dashboard's
   * stylesheet was not built with: the runtime styles them, as on the page
   * (TailwindRuntime).
   */
  useEffect(() => {
    loadTailwindRuntimeFor([sanitizedHeaderHtml, sanitizedFooterHtml]);
  }, [sanitizedHeaderHtml, sanitizedFooterHtml]);

  const scopedCss: string = useMemo(() => {
    return scopePreviewCss({
      rawCss: statusPage?.customCSS,
      scopeClass: PREVIEW_SCOPE_CLASS,
      darkClass: PREVIEW_DARK_CLASS,
    });
  }, [statusPage?.customCSS]);

  const barColorHex: string =
    statusPage?.defaultBarColor?.toString() || Green.toString();

  const pageHeading: string =
    statusPage?.pageTitle ||
    statusPage?.name ||
    translator.translateText("Status Page") ||
    "";

  const headerLinks: Array<StatusPageHeaderLink> = data?.headerLinks || [];
  const footerLinks: Array<StatusPageFooterLink> = data?.footerLinks || [];

  const sampleBars: Array<number> = useMemo(() => {
    return Array.from({ length: SAMPLE_BAR_COUNT }, (_: unknown, i: number) => {
      return i;
    });
  }, []);

  /*
   * Safe preview guard: nothing rendered inside the preview frame (including
   * user-supplied custom HTML anchors or forms) may navigate the Dashboard away.
   */
  const blockPreviewInteraction: (event: React.SyntheticEvent) => void = (
    event: React.SyntheticEvent,
  ): void => {
    event.preventDefault();
    event.stopPropagation();
  };

  return (
    <div
      data-testid={STATUS_PAGE_LIVE_PREVIEW_TEST_ID}
      className="overflow-hidden rounded-xl border border-gray-200 bg-white shadow-sm xl:sticky xl:top-6"
    >
      {/* Preview toolbar */}
      <div className="flex flex-wrap items-center justify-between gap-2 border-b border-gray-200 bg-gray-50 px-4 py-3">
        <div className="min-w-0">
          <h2 className="text-sm font-semibold text-gray-900">
            {translator.translateText(translationKey("Live Preview"))}
          </h2>
          <p className="text-xs text-gray-500">
            {translator.translateText(
              translationKey(
                "Updates when you save. Links are disabled in preview.",
              ),
            )}
          </p>
        </div>

        <div className="flex items-center gap-2">
          <div
            role="group"
            aria-label={translator.translateText(
              translationKey("Preview theme"),
            )}
            className="inline-flex rounded-md border border-gray-200 bg-white p-0.5 text-xs"
          >
            <button
              type="button"
              data-testid={STATUS_PAGE_LIVE_PREVIEW_LIGHT_BUTTON_TEST_ID}
              aria-pressed={!isDark}
              onClick={() => {
                hasUserToggledModeRef.current = true;
                setPreviewMode("light");
              }}
              className={`rounded px-2 py-1 font-medium transition-colors ${
                !isDark
                  ? "bg-gray-900 text-white"
                  : "text-gray-600 hover:text-gray-900"
              }`}
            >
              {translator.translateText("Light")}
            </button>
            <button
              type="button"
              data-testid={STATUS_PAGE_LIVE_PREVIEW_DARK_BUTTON_TEST_ID}
              aria-pressed={isDark}
              onClick={() => {
                hasUserToggledModeRef.current = true;
                setPreviewMode("dark");
              }}
              className={`rounded px-2 py-1 font-medium transition-colors ${
                isDark
                  ? "bg-gray-900 text-white"
                  : "text-gray-600 hover:text-gray-900"
              }`}
            >
              {translator.translateText("Dark")}
            </button>
          </div>

          {props.onRefreshClick ? (
            <button
              type="button"
              aria-label={translator.translateText(
                translationKey("Refresh preview"),
              )}
              title={translator.translateText(
                translationKey("Refresh preview"),
              )}
              onClick={props.onRefreshClick}
              className="inline-flex h-7 w-7 items-center justify-center rounded-md border border-gray-200 bg-white text-gray-600 hover:bg-gray-50 hover:text-gray-900 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
            >
              <Icon icon={IconProp.Refresh} className="h-3.5 w-3.5" />
            </button>
          ) : (
            <></>
          )}
        </div>
      </div>

      {/* Browser chrome strip */}
      <div className="flex items-center gap-1.5 border-b border-gray-200 bg-gray-100/80 px-3 py-1.5">
        <span className="h-2.5 w-2.5 rounded-full bg-gray-300" />
        <span className="h-2.5 w-2.5 rounded-full bg-gray-300" />
        <span className="h-2.5 w-2.5 rounded-full bg-gray-300" />
        <span
          className="ms-2 flex-1 truncate rounded bg-white px-2 py-0.5 text-xs text-gray-500"
          dir="ltr"
        >
          {pageHeading}
        </span>
      </div>

      {/* Preview canvas */}
      {isLoading && !data ? (
        <div className="space-y-4 p-5">
          <Skeleton className="h-8 w-40" />
          <Skeleton className="h-12 w-full" />
          <Skeleton className="h-20 w-full" />
        </div>
      ) : (
        <div
          data-testid={STATUS_PAGE_LIVE_PREVIEW_CANVAS_TEST_ID}
          data-preview-theme={previewMode}
          data-preview-style={visualTheme.toLowerCase()}
          onClickCapture={blockPreviewInteraction}
          onSubmitCapture={blockPreviewInteraction}
          className={`${PREVIEW_SCOPE_CLASS} ${
            isDark
              ? `${PREVIEW_DARK_CLASS} ${
                  isMinimal ? "bg-zinc-950" : "bg-slate-950"
                } text-slate-100`
              : `${isMinimal ? "bg-white" : "bg-gray-50"} text-gray-900`
          } min-h-[26rem] select-none ${
            isCompact ? "p-3.5" : "p-5"
          } text-sm transition-colors`}
        >
          {scopedCss ? (
            <style data-testid={STATUS_PAGE_LIVE_PREVIEW_STYLE_TEST_ID}>
              {scopedCss}
            </style>
          ) : (
            <></>
          )}

          {/* Header: custom header HTML replaces default logo + header links */}
          {sanitizedHeaderHtml ? (
            <div
              data-testid={STATUS_PAGE_LIVE_PREVIEW_CUSTOM_HEADER_TEST_ID}
              className="mb-4 overflow-hidden"
              dangerouslySetInnerHTML={{ __html: sanitizedHeaderHtml }}
            />
          ) : (
            <header
              className={`mb-4 flex flex-wrap items-center justify-between gap-3 border-b pb-3 ${
                isDark ? "border-slate-800" : "border-gray-200"
              }`}
            >
              <div className="flex min-w-0 items-center gap-2.5">
                {activeLogoUrl ? (
                  <span
                    className={
                      needsLightLogoPlate
                        ? "inline-flex items-center rounded bg-white px-2 py-1"
                        : "inline-flex items-center"
                    }
                    data-testid="status-page-live-preview-logo-wrapper"
                    data-light-plate={needsLightLogoPlate ? "true" : "false"}
                  >
                    <img
                      src={activeLogoUrl}
                      alt={statusPage?.logoAltText || pageHeading}
                      className="h-7 max-w-[9rem] object-contain"
                    />
                  </span>
                ) : (
                  <span className="truncate text-base font-semibold">
                    {pageHeading}
                  </span>
                )}
              </div>

              {headerLinks.length > 0 ? (
                <div className="flex flex-wrap items-center gap-3">
                  {headerLinks.map(
                    (link: StatusPageHeaderLink, index: number) => {
                      return (
                        <span
                          key={link.id?.toString() || String(index)}
                          className={`text-xs font-medium ${
                            isDark ? "text-slate-300" : "text-gray-600"
                          }`}
                        >
                          {link.title}
                        </span>
                      );
                    },
                  )}
                </div>
              ) : (
                <></>
              )}
            </header>
          )}

          {/* Cover image */}
          {coverUrl ? (
            <div className="mb-4 overflow-hidden rounded-lg">
              <img
                src={coverUrl}
                alt={statusPage?.coverImageAltText || ""}
                className="max-h-32 w-full object-cover"
              />
            </div>
          ) : (
            <></>
          )}

          {/* Intro text */}
          {statusPage?.overviewPageDescription ? (
            <p
              className={`mb-4 whitespace-pre-line text-xs leading-5 ${
                isDark ? "text-slate-300" : "text-gray-600"
              }`}
            >
              {statusPage.overviewPageDescription}
            </p>
          ) : (
            <></>
          )}

          {/* Sample overall status banner */}
          <div
            className={`${isCompact ? "mb-2.5 px-3 py-2" : "mb-4 px-3.5 py-2.5"} flex items-center justify-between ${
              isBold
                ? "rounded-xl bg-emerald-600 text-white shadow-sm"
                : isMinimal
                  ? `border-b px-0 ${
                      isDark
                        ? "border-zinc-800 text-slate-100"
                        : "border-gray-200 text-gray-900"
                    }`
                  : `rounded-xl border ${
                      isDark
                        ? "border-emerald-800/60 bg-emerald-950/40 text-slate-100"
                        : "border-emerald-200 bg-emerald-50/70 text-gray-900"
                    }`
            }`}
          >
            <div className="flex items-center gap-2">
              <Icon
                icon={IconProp.CheckCircle}
                className={`h-4 w-4 flex-none ${
                  isBold ? "text-white" : "text-emerald-600"
                }`}
              />
              <span className="text-xs font-semibold">
                {translator.translateText("All Systems Operational")}
              </span>
            </div>
            <span
              className={`text-xs font-medium tabular-nums ${
                isBold
                  ? "text-emerald-100"
                  : isDark
                    ? "text-slate-300"
                    : "text-gray-600"
              }`}
            >
              99.98%
            </span>
          </div>

          {/* Sample resource cards with default bar color */}
          <div
            className={`divide-y border ${
              isMinimal
                ? "rounded-md"
                : isBold
                  ? "rounded-xl shadow-sm"
                  : "rounded-lg"
            } ${
              isDark
                ? "divide-slate-800 border-slate-800 bg-slate-900"
                : "divide-gray-100 border-gray-200 bg-white"
            }`}
          >
            {[
              translator.translateText(translationKey("API")) || "",
              translator.translateText(translationKey("Web Application")) || "",
            ].map((sampleName: string, index: number) => {
              return (
                <div
                  key={index}
                  className={isCompact ? "px-3 py-2" : "px-3.5 py-3"}
                >
                  <div
                    className={`${isCompact ? "mb-1.5" : "mb-2"} flex items-center justify-between gap-2`}
                  >
                    <span className="text-xs font-medium">{sampleName}</span>
                    <span className="text-xs font-medium text-emerald-600">
                      {translator.translateText("Operational")}
                    </span>
                  </div>
                  <div
                    className="flex items-center gap-0.5"
                    dir="ltr"
                    aria-hidden="true"
                  >
                    {sampleBars.map((barIndex: number) => {
                      return (
                        <span
                          key={barIndex}
                          className={`${isCompact ? "h-3" : "h-4"} flex-1 rounded-sm`}
                          style={{ backgroundColor: barColorHex }}
                        />
                      );
                    })}
                  </div>
                </div>
              );
            })}
          </div>

          {/* Footer: custom footer HTML replaces default copyright + footer links */}
          {sanitizedFooterHtml ? (
            <div
              data-testid={STATUS_PAGE_LIVE_PREVIEW_CUSTOM_FOOTER_TEST_ID}
              className="mt-5 overflow-hidden"
              dangerouslySetInnerHTML={{ __html: sanitizedFooterHtml }}
            />
          ) : (
            <footer
              className={`mt-5 flex flex-wrap items-center justify-between gap-2 border-t pt-3 text-xs ${
                isDark
                  ? "border-slate-800 text-slate-400"
                  : "border-gray-200 text-gray-500"
              }`}
            >
              <span>{statusPage?.copyrightText || pageHeading}</span>
              {footerLinks.length > 0 ? (
                <div className="flex flex-wrap items-center gap-3">
                  {footerLinks.map(
                    (link: StatusPageFooterLink, index: number) => {
                      return (
                        <span
                          key={link.id?.toString() || String(index)}
                          className="font-medium"
                        >
                          {link.title}
                        </span>
                      );
                    },
                  )}
                </div>
              ) : (
                <></>
              )}
            </footer>
          )}
        </div>
      )}
    </div>
  );
};

export default StatusPageLivePreview;
