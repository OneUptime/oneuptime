import { getCustomDomainInstallation } from "../CustomDomain/CustomDomainKinds";
import {
  getStatusPageAccessSelect,
  getStatusPageAccessState,
} from "./StatusPageAccessCopy";
import {
  getStatusPagePreviewDisplaySelect,
  readStatusPagePreviewDisplaySettings,
  StatusPagePreviewDisplaySettings,
} from "./StatusPageDisplaySettingsCopy";
import { getStatusPageLanguageNativeName } from "./StatusPageLanguageOptions";
import {
  buildPreviewResourceModel,
  computePreviewHeroState,
  formatPreviewUptimePercent,
  getPreviewBarEdgeColor,
  getPreviewStatusTextColor,
  getPreviewThemeStyleSheet,
  INCIDENT_ACCENT_HEX,
  MAINTENANCE_ACCENT_HEX,
  OPERATIONAL_ACCENT_HEX,
  parsePreviewMarkdown,
  PREVIEW_DAYS_AGO_PLURAL,
  PreviewAddressInfo,
  PreviewBarSegment,
  PreviewHeroState,
  PreviewMarkdownBlock,
  PreviewMarkdownInlineToken,
  PreviewResourceItem,
  PreviewResourceModel,
  PreviewResourceSection,
  resolvePreviewAddress,
  StatusPageLivePreviewCopy,
  StatusPagePreviewColorMode,
  StatusPagePreviewScenario,
  StatusPagePreviewViewport,
} from "./StatusPageLivePreviewModel";
import {
  sanitizePreviewHtml,
  scopePreviewCss,
} from "./StatusPageLivePreviewSanitizer";
import { POWERED_BY_COLUMN } from "./StatusPagePoweredByCopy";
import {
  getSubscriptionSwitchSelect,
  hasPublicSubscribeControl,
} from "./SubscriberChannelsCopy";
import DatabaseBaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import File from "Common/Models/DatabaseModels/File";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import StatusPage from "Common/Models/DatabaseModels/StatusPage";
import StatusPageDomain from "Common/Models/DatabaseModels/StatusPageDomain";
import StatusPageFooterLink from "Common/Models/DatabaseModels/StatusPageFooterLink";
import StatusPageGroup from "Common/Models/DatabaseModels/StatusPageGroup";
import StatusPageHeaderLink from "Common/Models/DatabaseModels/StatusPageHeaderLink";
import StatusPageHistoryChartBarColorRule from "Common/Models/DatabaseModels/StatusPageHistoryChartBarColorRule";
import StatusPageResource from "Common/Models/DatabaseModels/StatusPageResource";
import Includes from "Common/Types/BaseDatabase/Includes";
import ListResult from "Common/Types/BaseDatabase/ListResult";
import Query from "Common/Types/BaseDatabase/Query";
import Select from "Common/Types/BaseDatabase/Select";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { Green } from "Common/Types/BrandColors";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import {
  getStatusPageAccess,
  StatusPageAccess,
} from "Common/Types/StatusPage/StatusPageAccess";
import { DEFAULT_STATUS_PAGE_LANGUAGE } from "Common/Types/StatusPage/StatusPageLanguage";
import StatusPageTheme, {
  doesStatusPageThemeFollowDevice,
  parseStatusPageTheme,
} from "Common/Types/StatusPage/StatusPageTheme";
import StatusPageVisualTheme, {
  parseStatusPageVisualTheme,
} from "Common/Types/StatusPage/StatusPageVisualTheme";
import DayBars, {
  DAY_BAR_CLASS_NAME,
  DayBarsColumn,
  getDayBarStyle,
} from "Common/UI/Components/Graphs/DayBars";
import Icon, { ThickProp } from "Common/UI/Components/Icon/Icon";
import Modal, { ModalWidth } from "Common/UI/Components/Modal/Modal";
import Pill, { PillSize } from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import Skeleton from "Common/UI/Components/Skeleton/Skeleton";
import { STATUS_PAGE_URL } from "Common/UI/Config";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import { PANEL_BESIDE_PAGE_FROM_XL_CLASS_NAME } from "Common/UI/Utils/PageTop";
import PermissionGate, { ModelAction } from "Common/UI/Utils/PermissionGate";
import ProjectUtil from "Common/UI/Utils/Project";
import { loadTailwindRuntimeFor } from "Common/UI/Utils/TailwindRuntime";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  CSSProperties,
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
export const STATUS_PAGE_LIVE_PREVIEW_EXPANDED_CANVAS_TEST_ID: string =
  "status-page-live-preview-expanded-canvas";
export const STATUS_PAGE_LIVE_PREVIEW_CUSTOM_HEADER_TEST_ID: string =
  "status-page-live-preview-custom-header";
export const STATUS_PAGE_LIVE_PREVIEW_CUSTOM_FOOTER_TEST_ID: string =
  "status-page-live-preview-custom-footer";
export const STATUS_PAGE_LIVE_PREVIEW_STYLE_TEST_ID: string =
  "status-page-live-preview-style";
export const STATUS_PAGE_LIVE_PREVIEW_BASE_STYLE_TEST_ID: string =
  "status-page-live-preview-base-style";
export const STATUS_PAGE_LIVE_PREVIEW_LIGHT_BUTTON_TEST_ID: string =
  "status-page-live-preview-light";
export const STATUS_PAGE_LIVE_PREVIEW_DARK_BUTTON_TEST_ID: string =
  "status-page-live-preview-dark";
export const STATUS_PAGE_LIVE_PREVIEW_VIEWPORT_DESKTOP_TEST_ID: string =
  "status-page-live-preview-viewport-desktop";
export const STATUS_PAGE_LIVE_PREVIEW_VIEWPORT_MOBILE_TEST_ID: string =
  "status-page-live-preview-viewport-mobile";
export const STATUS_PAGE_LIVE_PREVIEW_SCENARIO_LIVE_TEST_ID: string =
  "status-page-live-preview-scenario-live";
export const STATUS_PAGE_LIVE_PREVIEW_SCENARIO_INCIDENT_TEST_ID: string =
  "status-page-live-preview-scenario-incident";
export const STATUS_PAGE_LIVE_PREVIEW_SCENARIO_MAINTENANCE_TEST_ID: string =
  "status-page-live-preview-scenario-maintenance";
export const STATUS_PAGE_LIVE_PREVIEW_OPEN_LIVE_TEST_ID: string =
  "status-page-live-preview-open-live";
export const STATUS_PAGE_LIVE_PREVIEW_EXPAND_BUTTON_TEST_ID: string =
  "status-page-live-preview-expand";
export const STATUS_PAGE_LIVE_PREVIEW_ADDRESS_BAR_TEST_ID: string =
  "status-page-live-preview-address-bar";
export const STATUS_PAGE_LIVE_PREVIEW_FAVICON_TEST_ID: string =
  "status-page-live-preview-favicon";
export const STATUS_PAGE_LIVE_PREVIEW_HERO_TEST_ID: string =
  "status-page-live-preview-hero";
export const STATUS_PAGE_LIVE_PREVIEW_EVENT_CARD_TEST_ID: string =
  "status-page-live-preview-event-card";
export const STATUS_PAGE_LIVE_PREVIEW_SAMPLE_NOTICE_TEST_ID: string =
  "status-page-live-preview-sample-notice";

const PREVIEW_SCOPE_CLASS: string = "status-page-live-preview-scope";
const PREVIEW_DARK_CLASS: string = "status-page-live-preview-dark";

/*
 * Between two day bars, whatever the window's width: the preview's phone is
 * drawn in a wide one.
 */
const STRIP_GAP_IN_PX: number = 2;

const BASE_PREVIEW_CSS: string = getPreviewThemeStyleSheet({
  scopeClass: PREVIEW_SCOPE_CLASS,
  darkClass: PREVIEW_DARK_CLASS,
});

type CssVariableStyle = CSSProperties & {
  [key: `--${string}`]: string;
};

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
  domains: Array<StatusPageDomain>;
  groups: Array<StatusPageGroup>;
  resources: Array<StatusPageResource>;
  monitors: Array<Monitor>;
  barColorRules: Array<StatusPageHistoryChartBarColorRule>;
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

function renderInlineMarkdownTokens(
  tokens: ReadonlyArray<PreviewMarkdownInlineToken>,
): Array<ReactElement> {
  return tokens.map(
    (token: PreviewMarkdownInlineToken, index: number): ReactElement => {
      switch (token.kind) {
        case "bold":
          return (
            <strong key={index} className="font-semibold">
              {token.value}
            </strong>
          );
        case "italic":
          return (
            <em key={index} className="italic">
              {token.value}
            </em>
          );
        case "code":
          return (
            <code
              key={index}
              className="status-page-intro-code rounded px-1 py-0.5 font-mono text-xs"
            >
              {token.value}
            </code>
          );
        case "link":
          return (
            <span key={index} className="status-page-intro-link font-medium">
              {token.value}
            </span>
          );
        case "text":
        default:
          return <React.Fragment key={index}>{token.value}</React.Fragment>;
      }
    },
  );
}

const StatusPageLivePreview: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const statusPageIdString: string = props.statusPageId.toString();

  const [data, setData] = useState<PreviewData | null>(null);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [isRefreshing, setIsRefreshing] = useState<boolean>(false);
  const [previewMode, setPreviewMode] =
    useState<StatusPagePreviewColorMode>("light");
  const [viewport, setViewport] =
    useState<StatusPagePreviewViewport>("desktop");
  const [scenario, setScenario] = useState<StatusPagePreviewScenario>("live");
  const [isExpanded, setIsExpanded] = useState<boolean>(false);
  const hasUserToggledModeRef: React.MutableRefObject<boolean> =
    useRef<boolean>(false);
  const readVersionRef: React.MutableRefObject<number> = useRef<number>(0);

  const tx: (key: string) => string = (key: string): string => {
    return translator.translateText(key) || key;
  };

  useEffect(() => {
    readVersionRef.current += 1;
    const version: number = readVersionRef.current;
    const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

    const canReadModel: (
      model:
        | StatusPageDomain
        | StatusPageGroup
        | StatusPageResource
        | StatusPageHistoryChartBarColorRule
        | Monitor,
    ) => boolean = (
      model:
        | StatusPageDomain
        | StatusPageGroup
        | StatusPageResource
        | StatusPageHistoryChartBarColorRule
        | Monitor,
    ): boolean => {
      return (
        !PermissionGate.hasPermissionSnapshot() ||
        PermissionGate.check(model, ModelAction.Read).isAllowed
      );
    };

    const fetchPreview: () => Promise<void> = async (): Promise<void> => {
      if (!data) {
        setIsLoading(true);
      } else {
        setIsRefreshing(true);
      }

      try {
        const statusPageSelect: Select<StatusPage> = {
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
          faviconFile: {
            file: true,
            fileType: true,
          },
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
          defaultLanguage: true,
          enabledLanguages: true,
          headerHTML: true,
          footerHTML: true,
          customCSS: true,
          [POWERED_BY_COLUMN]: true,
          ...getStatusPageAccessSelect(),
          ...getStatusPagePreviewDisplaySelect(),
          ...getSubscriptionSwitchSelect(),
        };

        function emptyList<T extends DatabaseBaseModel>(): ListResult<T> {
          return { data: [], count: 0, skip: 0, limit: 0 };
        }

        const [
          statusPage,
          headerLinksResult,
          footerLinksResult,
          domainsResult,
          groupsResult,
          resourcesResult,
          barColorRulesResult,
        ]: [
          StatusPage | null,
          ListResult<StatusPageHeaderLink>,
          ListResult<StatusPageFooterLink>,
          ListResult<StatusPageDomain>,
          ListResult<StatusPageGroup>,
          ListResult<StatusPageResource>,
          ListResult<StatusPageHistoryChartBarColorRule>,
        ] = await Promise.all([
          ModelAPI.getItem<StatusPage>({
            modelType: StatusPage,
            id: props.statusPageId,
            select: statusPageSelect,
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
            return emptyList<StatusPageHeaderLink>();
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
            return emptyList<StatusPageFooterLink>();
          }),
          canReadModel(new StatusPageDomain())
            ? ModelAPI.getList<StatusPageDomain>({
                modelType: StatusPageDomain,
                query: {
                  statusPageId: props.statusPageId,
                  ...(projectId ? { projectId } : {}),
                } as Query<StatusPageDomain>,
                select: {
                  _id: true,
                  fullDomain: true,
                  isCnameVerified: true,
                  isCustomCertificate: true,
                  isSslOrdered: true,
                  isSslProvisioned: true,
                },
                sort: {
                  fullDomain: SortOrder.Ascending,
                },
                limit: LIMIT_PER_PROJECT,
                skip: 0,
              }).catch((): ListResult<StatusPageDomain> => {
                return emptyList<StatusPageDomain>();
              })
            : Promise.resolve(emptyList<StatusPageDomain>()),
          canReadModel(new StatusPageGroup())
            ? ModelAPI.getList<StatusPageGroup>({
                modelType: StatusPageGroup,
                query: {
                  statusPageId: props.statusPageId,
                  ...(projectId ? { projectId } : {}),
                } as Query<StatusPageGroup>,
                select: {
                  _id: true,
                  name: true,
                  description: true,
                  order: true,
                  isExpandedByDefault: true,
                  showCurrentStatus: true,
                  showUptimePercent: true,
                  uptimePercentPrecision: true,
                },
                sort: {
                  order: SortOrder.Ascending,
                },
                limit: LIMIT_PER_PROJECT,
                skip: 0,
              }).catch((): ListResult<StatusPageGroup> => {
                return emptyList<StatusPageGroup>();
              })
            : Promise.resolve(emptyList<StatusPageGroup>()),
          canReadModel(new StatusPageResource())
            ? ModelAPI.getList<StatusPageResource>({
                modelType: StatusPageResource,
                query: {
                  statusPageId: props.statusPageId,
                  ...(projectId ? { projectId } : {}),
                } as Query<StatusPageResource>,
                select: {
                  _id: true,
                  displayName: true,
                  displayDescription: true,
                  order: true,
                  statusPageGroupId: true,
                  monitorId: true,
                  monitorGroupId: true,
                  showCurrentStatus: true,
                  showUptimePercent: true,
                  uptimePercentPrecision: true,
                  showStatusHistoryChart: true,
                  monitorGroup: {
                    name: true,
                  },
                },
                sort: {
                  order: SortOrder.Ascending,
                },
                limit: LIMIT_PER_PROJECT,
                skip: 0,
              }).catch((): ListResult<StatusPageResource> => {
                return emptyList<StatusPageResource>();
              })
            : Promise.resolve(emptyList<StatusPageResource>()),
          canReadModel(new StatusPageHistoryChartBarColorRule())
            ? ModelAPI.getList<StatusPageHistoryChartBarColorRule>({
                modelType: StatusPageHistoryChartBarColorRule,
                query: {
                  statusPageId: props.statusPageId,
                  ...(projectId ? { projectId } : {}),
                } as Query<StatusPageHistoryChartBarColorRule>,
                select: {
                  _id: true,
                  uptimePercentGreaterThanOrEqualTo: true,
                  barColor: true,
                  order: true,
                },
                sort: {
                  order: SortOrder.Ascending,
                },
                limit: LIMIT_PER_PROJECT,
                skip: 0,
              }).catch((): ListResult<StatusPageHistoryChartBarColorRule> => {
                return emptyList<StatusPageHistoryChartBarColorRule>();
              })
            : Promise.resolve(emptyList<StatusPageHistoryChartBarColorRule>()),
        ]);

        // Fetch live monitor names & statuses in one bounded read when resources exist.
        const uniqueMonitorIds: Array<ObjectID> = [];
        const seenMonitorIds: Set<string> = new Set<string>();

        for (const resource of resourcesResult.data) {
          const monitorId: ObjectID | undefined = resource.monitorId;
          if (monitorId && !seenMonitorIds.has(monitorId.toString())) {
            seenMonitorIds.add(monitorId.toString());
            uniqueMonitorIds.push(monitorId);
          }
        }

        let monitors: Array<Monitor> = [];

        if (uniqueMonitorIds.length > 0 && canReadModel(new Monitor())) {
          const monitorsResult: ListResult<Monitor> =
            await ModelAPI.getList<Monitor>({
              modelType: Monitor,
              query: {
                _id: new Includes(uniqueMonitorIds),
              } as Query<Monitor>,
              select: {
                _id: true,
                name: true,
                currentMonitorStatus: {
                  name: true,
                  color: true,
                  isOperationalState: true,
                  priority: true,
                },
              },
              sort: {},
              limit: LIMIT_PER_PROJECT,
              skip: 0,
            }).catch((): ListResult<Monitor> => {
              return emptyList<Monitor>();
            });

          monitors = monitorsResult.data;
        }

        if (version !== readVersionRef.current) {
          return;
        }

        setData({
          statusPage,
          headerLinks: headerLinksResult.data,
          footerLinks: footerLinksResult.data,
          domains: domainsResult.data,
          groups: groupsResult.data,
          resources: resourcesResult.data,
          monitors,
          barColorRules: barColorRulesResult.data,
        });

        if (!hasUserToggledModeRef.current && statusPage?.theme) {
          setPreviewMode(
            statusPage.theme === StatusPageTheme.Dark ? "dark" : "light",
          );
        }
      } finally {
        if (version === readVersionRef.current) {
          setIsLoading(false);
          setIsRefreshing(false);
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
  const faviconUrl: string | null = useFilePreviewUrl(statusPage?.faviconFile);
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
    tx(StatusPageLivePreviewCopy.statusPageFallback);

  const headerLinks: Array<StatusPageHeaderLink> = data?.headerLinks || [];
  const footerLinks: Array<StatusPageFooterLink> = data?.footerLinks || [];

  const displaySettings: StatusPagePreviewDisplaySettings = useMemo(() => {
    return readStatusPagePreviewDisplaySettings(statusPage);
  }, [statusPage]);

  const access: StatusPageAccess = useMemo(() => {
    if (!statusPage) {
      return StatusPageAccess.Anyone;
    }
    return getStatusPageAccess(getStatusPageAccessState(statusPage));
  }, [statusPage]);

  const isPrivateStatusPage: boolean = access !== StatusPageAccess.Anyone;
  const showSubscribe: boolean = hasPublicSubscribeControl(statusPage);
  const showPoweredBy: boolean =
    statusPage?.getColumnValue(POWERED_BY_COLUMN) !== true;
  const showsVisitorThemeSwitch: boolean = doesStatusPageThemeFollowDevice(
    parseStatusPageTheme(statusPage?.theme),
  );

  const activeLanguageLabel: string = useMemo(() => {
    const code: string =
      statusPage?.defaultLanguage || DEFAULT_STATUS_PAGE_LANGUAGE;
    return getStatusPageLanguageNativeName(code);
  }, [statusPage?.defaultLanguage]);

  const showLanguageSwitcher: boolean = useMemo(() => {
    const enabled: Array<string> | undefined = statusPage?.enabledLanguages;
    if (!enabled || enabled.length === 0) {
      return true;
    }
    return enabled.length > 1;
  }, [statusPage?.enabledLanguages]);

  const oneUptimeUrl: string = `${STATUS_PAGE_URL.toString()}/${statusPageIdString}`;

  const addressInfo: PreviewAddressInfo = useMemo(() => {
    return resolvePreviewAddress({
      domains: data?.domains || [],
      oneUptimeUrl,
      installation: getCustomDomainInstallation(),
    });
  }, [data?.domains, oneUptimeUrl]);

  const monitorsById: Map<string, Monitor> = useMemo(() => {
    const map: Map<string, Monitor> = new Map<string, Monitor>();
    for (const monitor of data?.monitors || []) {
      if (monitor._id) {
        map.set(monitor._id.toString(), monitor);
      }
    }
    return map;
  }, [data?.monitors]);

  const introBlocks: Array<PreviewMarkdownBlock> = useMemo(() => {
    return parsePreviewMarkdown(statusPage?.overviewPageDescription);
  }, [statusPage?.overviewPageDescription]);

  const inlineResourceModel: PreviewResourceModel = useMemo(() => {
    return buildPreviewResourceModel({
      resources: data?.resources || [],
      groups: data?.groups || [],
      monitorsById,
      scenario,
      fallbackBarColorHex: barColorHex,
      barColorRules: data?.barColorRules || [],
      viewport,
      isExpanded: false,
    });
  }, [
    data?.resources,
    data?.groups,
    data?.barColorRules,
    monitorsById,
    scenario,
    barColorHex,
    viewport,
  ]);

  const expandedResourceModel: PreviewResourceModel = useMemo(() => {
    return buildPreviewResourceModel({
      resources: data?.resources || [],
      groups: data?.groups || [],
      monitorsById,
      scenario,
      fallbackBarColorHex: barColorHex,
      barColorRules: data?.barColorRules || [],
      viewport,
      isExpanded: true,
    });
  }, [
    data?.resources,
    data?.groups,
    data?.barColorRules,
    monitorsById,
    scenario,
    barColorHex,
    viewport,
  ]);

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

  const renderControlsBar: (inModal: boolean) => ReactElement = (
    inModal: boolean,
  ): ReactElement => {
    const suffix: string = inModal ? "-modal" : "";
    const segmentedBoxClass: string =
      "inline-flex items-center rounded-md border border-gray-200 bg-white p-0.5 text-xs";
    const segBtnClass: (active: boolean) => string = (
      active: boolean,
    ): string => {
      return `inline-flex items-center gap-1 rounded px-2 py-1 font-medium transition-colors focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 [@media(pointer:coarse)]:min-h-11 ${
        active
          ? "bg-gray-900 text-white"
          : "text-gray-600 hover:bg-gray-50 hover:text-gray-900"
      }`;
    };

    return (
      <div className="flex flex-wrap items-center justify-between gap-2 border-b border-gray-200 bg-gray-50/70 px-4 py-2">
        <div className="flex flex-wrap items-center gap-2">
          {/* Theme toggle: Light | Dark */}
          <div
            role="group"
            aria-label={tx(StatusPageLivePreviewCopy.previewThemeLabel)}
            className={segmentedBoxClass}
          >
            <button
              type="button"
              data-testid={`${STATUS_PAGE_LIVE_PREVIEW_LIGHT_BUTTON_TEST_ID}${suffix}`}
              aria-pressed={!isDark}
              onClick={() => {
                hasUserToggledModeRef.current = true;
                setPreviewMode("light");
              }}
              className={segBtnClass(!isDark)}
            >
              {tx(StatusPageLivePreviewCopy.light)}
            </button>
            <button
              type="button"
              data-testid={`${STATUS_PAGE_LIVE_PREVIEW_DARK_BUTTON_TEST_ID}${suffix}`}
              aria-pressed={isDark}
              onClick={() => {
                hasUserToggledModeRef.current = true;
                setPreviewMode("dark");
              }}
              className={segBtnClass(isDark)}
            >
              {tx(StatusPageLivePreviewCopy.dark)}
            </button>
          </div>

          {/* Viewport toggle: Desktop | Mobile */}
          <div
            role="group"
            aria-label={tx(StatusPageLivePreviewCopy.previewViewportLabel)}
            className={segmentedBoxClass}
          >
            <button
              type="button"
              data-testid={`${STATUS_PAGE_LIVE_PREVIEW_VIEWPORT_DESKTOP_TEST_ID}${suffix}`}
              aria-pressed={viewport === "desktop"}
              onClick={() => {
                setViewport("desktop");
              }}
              className={segBtnClass(viewport === "desktop")}
            >
              <Icon
                icon={IconProp.ComputerDesktop}
                className="h-3.5 w-3.5 flex-none"
              />
              <span>{tx(StatusPageLivePreviewCopy.desktop)}</span>
            </button>
            <button
              type="button"
              data-testid={`${STATUS_PAGE_LIVE_PREVIEW_VIEWPORT_MOBILE_TEST_ID}${suffix}`}
              aria-pressed={viewport === "mobile"}
              onClick={() => {
                setViewport("mobile");
              }}
              className={segBtnClass(viewport === "mobile")}
            >
              <Icon
                icon={IconProp.DevicePhoneMobile}
                className="h-3.5 w-3.5 flex-none"
              />
              <span>{tx(StatusPageLivePreviewCopy.mobile)}</span>
            </button>
          </div>
        </div>

        {/* Scenario preview: Live | Incident | Maintenance */}
        <div
          role="group"
          aria-label={tx(StatusPageLivePreviewCopy.previewStateLabel)}
          className={segmentedBoxClass}
        >
          <button
            type="button"
            data-testid={`${STATUS_PAGE_LIVE_PREVIEW_SCENARIO_LIVE_TEST_ID}${suffix}`}
            aria-pressed={scenario === "live"}
            onClick={() => {
              setScenario("live");
            }}
            className={segBtnClass(scenario === "live")}
          >
            {tx(StatusPageLivePreviewCopy.live)}
          </button>
          <button
            type="button"
            data-testid={`${STATUS_PAGE_LIVE_PREVIEW_SCENARIO_INCIDENT_TEST_ID}${suffix}`}
            aria-pressed={scenario === "incident"}
            onClick={() => {
              setScenario("incident");
            }}
            className={segBtnClass(scenario === "incident")}
          >
            {tx(StatusPageLivePreviewCopy.incident)}
          </button>
          <button
            type="button"
            data-testid={`${STATUS_PAGE_LIVE_PREVIEW_SCENARIO_MAINTENANCE_TEST_ID}${suffix}`}
            aria-pressed={scenario === "maintenance"}
            onClick={() => {
              setScenario("maintenance");
            }}
            className={segBtnClass(scenario === "maintenance")}
          >
            {tx(StatusPageLivePreviewCopy.maintenance)}
          </button>
        </div>
      </div>
    );
  };

  const renderBrowserChrome: (inModal: boolean) => ReactElement = (
    inModal: boolean,
  ): ReactElement => {
    const suffix: string = inModal ? "-modal" : "";
    return (
      <div className="border-b border-gray-200 bg-gray-100 px-3 py-2">
        {/* Browser tab row: dots + favicon + browser tab title */}
        <div className="flex items-center gap-2">
          <div
            className="flex flex-none items-center gap-1.5"
            aria-hidden="true"
          >
            <span className="h-2.5 w-2.5 rounded-full bg-gray-300" />
            <span className="h-2.5 w-2.5 rounded-full bg-gray-300" />
            <span className="h-2.5 w-2.5 rounded-full bg-gray-300" />
          </div>

          <div className="ms-1 max-sm:hidden min-w-0 max-w-[14rem] items-center gap-1.5 rounded-md border border-gray-200 bg-white px-2 py-0.5 text-xs text-gray-700 shadow-sm sm:flex">
            {faviconUrl ? (
              <img
                src={faviconUrl}
                alt=""
                data-testid={`${STATUS_PAGE_LIVE_PREVIEW_FAVICON_TEST_ID}${suffix}`}
                className="h-3.5 w-3.5 flex-none rounded-sm object-contain"
              />
            ) : (
              <Icon
                icon={IconProp.Globe}
                className="h-3.5 w-3.5 flex-none text-gray-400"
              />
            )}
            <span className="truncate font-medium">{pageHeading}</span>
          </div>

          {/* Real address bar showing live custom domain or hosted URL */}
          <div
            data-testid={`${STATUS_PAGE_LIVE_PREVIEW_ADDRESS_BAR_TEST_ID}${suffix}`}
            className="flex min-w-0 flex-1 items-center gap-1.5 rounded-md border border-gray-200 bg-white px-2.5 py-0.5 text-xs text-gray-600"
            dir="ltr"
          >
            <Icon
              icon={IconProp.Lock}
              className="h-3 w-3 flex-none text-gray-400"
            />
            <span className="truncate font-mono text-xs">
              {addressInfo.displayAddress}
            </span>
          </div>

          {isPrivateStatusPage ? (
            <Pill
              text={StatusPageLivePreviewCopy.privateBadge}
              tone={PillTone.Neutral}
              icon={IconProp.Lock}
              size={PillSize.Small}
            />
          ) : (
            <></>
          )}
        </div>
      </div>
    );
  };

  const renderStatusPageCanvas: (inModal: boolean) => ReactElement = (
    inModal: boolean,
  ): ReactElement => {
    const suffix: string = inModal ? "-modal" : "";
    const isMobileViewport: boolean = viewport === "mobile";
    const resourceModel: PreviewResourceModel = inModal
      ? expandedResourceModel
      : inlineResourceModel;

    const heroState: PreviewHeroState = computePreviewHeroState({
      scenario,
      worstLiveStatus: resourceModel.worstLiveStatus,
      showOverallUptimePercent: displaySettings.showOverallUptimePercent,
    });

    const heroIcon: IconProp =
      heroState.kind === "operational"
        ? IconProp.Check
        : heroState.kind === "maintenance"
          ? IconProp.Clock
          : IconProp.Alert;

    const primaryResourceDisplay: string = resourceModel.isPrimaryResourceSample
      ? tx(resourceModel.primaryResourceName)
      : resourceModel.primaryResourceName;

    const heroUptimeText: string = formatPreviewUptimePercent({
      percent: 99.98,
      precision: displaySettings.overallUptimePrecision,
      language: translator.language,
    });

    const daysAgoLabel: string = translator.translatePlural(
      PREVIEW_DAYS_AGO_PLURAL,
      displaySettings.uptimeHistoryDays,
    );

    const navTabs: Array<{
      id: string;
      label: string;
      icon: IconProp;
      isActive?: boolean | undefined;
    }> = [
      {
        id: "overview",
        label: tx(StatusPageLivePreviewCopy.overview),
        icon: IconProp.CheckCircle,
        isActive: true,
      },
    ];

    if (displaySettings.showIncidents) {
      navTabs.push({
        id: "incidents",
        label: tx(StatusPageLivePreviewCopy.incidents),
        icon: IconProp.Alert,
      });
    }

    if (displaySettings.showAnnouncements) {
      navTabs.push({
        id: "announcements",
        label: tx(StatusPageLivePreviewCopy.announcements),
        icon: IconProp.Announcement,
      });
    }

    if (displaySettings.showScheduledMaintenance) {
      navTabs.push({
        id: "maintenance",
        label: tx(StatusPageLivePreviewCopy.scheduledMaintenance),
        icon: IconProp.Clock,
      });
    }

    if (showSubscribe) {
      navTabs.push({
        id: "subscribe",
        label: tx(StatusPageLivePreviewCopy.subscribe),
        icon: IconProp.Bell,
      });
    }

    if (isPrivateStatusPage) {
      navTabs.push({
        id: "sign-out",
        label: tx(StatusPageLivePreviewCopy.signOut),
        icon: IconProp.Logout,
      });
    }

    const heroStyle: CssVariableStyle = {
      "--ou-hero-accent": heroState.accentHex,
    };

    /*
     * How many bars each strip has, or none when no resource shows one: what
     * the rows and the dates are lined up with, as on the page itself.
     */
    const stripBarCount: number =
      resourceModel.sections
        .flatMap(
          (section: PreviewResourceSection): Array<PreviewResourceItem> => {
            return section.resources;
          },
        )
        .find((item: PreviewResourceItem): boolean => {
          return item.showHistoryChart;
        })?.bars.length || 0;

    const renderResourceRow: (
      item: PreviewResourceItem,
      isLast: boolean,
    ) => ReactElement = (
      item: PreviewResourceItem,
      isLast: boolean,
    ): ReactElement => {
      const resourceTitle: string = item.isSampleName
        ? tx(item.name)
        : item.name;
      const statusText: string = item.isStatusTranslatable
        ? tx(item.statusLabel)
        : item.statusLabel;
      const statusTextColor: string = getPreviewStatusTextColor(
        item.statusColorHex,
        isDark,
      );

      const uptimeLabel: string = formatPreviewUptimePercent({
        percent: item.uptimePercent,
        precision: item.uptimePrecision,
        language: translator.language,
      });

      return (
        <div
          key={item.id}
          className={`status-page-resource-row ${
            isCompact ? "px-3 py-2" : "px-3.5 py-2.5"
          } ${isLast ? "" : "status-page-card-divider border-b"}`}
        >
          <DayBarsColumn barCount={stripBarCount} gapInPx={STRIP_GAP_IN_PX}>
            <div
              className={`${
                item.showHistoryChart ? (isCompact ? "mb-1.5" : "mb-2") : ""
              } flex flex-wrap items-baseline justify-between gap-x-2 gap-y-1`}
            >
              <div className="flex min-w-0 flex-wrap items-center gap-1.5">
                <span className="status-page-resource-title truncate text-xs font-medium">
                  {resourceTitle}
                </span>
                {item.isUnderMaintenance ? (
                  <span
                    className="status-page-event-badge inline-flex items-center gap-1 rounded-full px-2 py-0.5 text-xs font-medium"
                    style={
                      {
                        "--sp-badge-accent": MAINTENANCE_ACCENT_HEX,
                        "--sp-badge-text": "#1d4ed8",
                        "--sp-badge-dark-text": "#bfdbfe",
                      } as CssVariableStyle
                    }
                  >
                    <Icon icon={IconProp.Wrench} className="h-2.5 w-2.5" />
                    <span>
                      {tx(StatusPageLivePreviewCopy.underMaintenance)}
                    </span>
                  </span>
                ) : (
                  <></>
                )}
              </div>

              {item.showCurrentStatus || item.showUptimePercent ? (
                <span
                  className="inline-flex shrink-0 items-center gap-1.5 text-xs font-medium tabular-nums"
                  style={{ color: statusTextColor }}
                >
                  <span
                    aria-hidden="true"
                    className="h-1.5 w-1.5 flex-none rounded-full"
                    style={{ backgroundColor: item.statusColorHex }}
                  />
                  <span>
                    {item.isOperational && item.showUptimePercent
                      ? uptimeLabel
                      : statusText}
                  </span>
                </span>
              ) : (
                <></>
              )}
            </div>

            {item.description ? (
              <p className="status-page-resource-desc mb-1.5 truncate text-xs">
                {item.description}
              </p>
            ) : (
              <></>
            )}

            {item.showHistoryChart ? (
              <DayBars
                barCount={item.bars.length}
                gapInPx={STRIP_GAP_IN_PX}
                className="flex items-center gap-[2px]"
                aria-hidden="true"
              >
                {item.bars.map(
                  (bar: PreviewBarSegment, barIdx: number): ReactElement => {
                    const edgeColor: string | null = getPreviewBarEdgeColor(
                      bar.colorHex,
                      isDark,
                    );
                    return (
                      <span
                        key={barIdx}
                        className={`${DAY_BAR_CLASS_NAME} status-page-uptime-bar relative overflow-hidden ${
                          isCompact ? "h-3" : "h-4"
                        } flex-1 rounded-none`}
                        style={{
                          ...getDayBarStyle(barIdx),
                          backgroundColor: bar.colorHex,
                          ...(edgeColor
                            ? { boxShadow: `inset 0 0 0 1px ${edgeColor}` }
                            : {}),
                        }}
                      >
                        {bar.isMaintenance ? (
                          <span
                            className="absolute inset-x-0 top-0 h-[3px]"
                            style={{ backgroundColor: MAINTENANCE_ACCENT_HEX }}
                          />
                        ) : (
                          <></>
                        )}
                      </span>
                    );
                  },
                )}
              </DayBars>
            ) : (
              <></>
            )}
          </DayBarsColumn>
        </div>
      );
    };

    const canvasInner: ReactElement = (
      <div
        data-testid={
          inModal
            ? STATUS_PAGE_LIVE_PREVIEW_EXPANDED_CANVAS_TEST_ID
            : STATUS_PAGE_LIVE_PREVIEW_CANVAS_TEST_ID
        }
        data-status-page-theme={previewMode}
        data-preview-theme={previewMode}
        data-preview-style={visualTheme.toLowerCase()}
        data-preview-viewport={viewport}
        data-preview-scenario={scenario}
        onClickCapture={blockPreviewInteraction}
        onSubmitCapture={blockPreviewInteraction}
        className={`${PREVIEW_SCOPE_CLASS} ${
          isDark ? PREVIEW_DARK_CLASS : ""
        } status-page-shell select-none text-sm transition-colors ${
          isMobileViewport
            ? "mx-auto w-full max-w-[375px] overflow-hidden rounded-2xl border border-gray-300 shadow-md"
            : "w-full"
        }`}
      >
        {/* Base scoped theme rules precede user custom CSS so user rules naturally override */}
        <style
          data-testid={`${STATUS_PAGE_LIVE_PREVIEW_BASE_STYLE_TEST_ID}${suffix}`}
        >
          {BASE_PREVIEW_CSS}
        </style>
        {scopedCss ? (
          <style
            data-testid={`${STATUS_PAGE_LIVE_PREVIEW_STYLE_TEST_ID}${suffix}`}
          >
            {scopedCss}
          </style>
        ) : (
          <></>
        )}

        {/* Full-width brand masthead + underline navigation strip */}
        <div className="status-page-masthead">
          <div className={isCompact ? "px-3.5" : "px-4"}>
            {sanitizedHeaderHtml ? (
              <div
                data-testid={`${STATUS_PAGE_LIVE_PREVIEW_CUSTOM_HEADER_TEST_ID}${suffix}`}
                className="overflow-hidden py-3"
                dangerouslySetInnerHTML={{ __html: sanitizedHeaderHtml }}
              />
            ) : (
              <header
                className={`status-page-header flex items-center justify-between gap-2.5 ${
                  isCompact ? "py-2.5" : "py-3.5"
                }`}
              >
                <div className="flex min-w-0 items-center gap-2">
                  {activeLogoUrl ? (
                    <span
                      className={
                        needsLightLogoPlate
                          ? "status-page-logo-plate inline-flex items-center rounded-lg px-2 py-1"
                          : "inline-flex items-center"
                      }
                      data-testid={
                        inModal
                          ? "status-page-live-preview-logo-wrapper-modal"
                          : "status-page-live-preview-logo-wrapper"
                      }
                      data-light-plate={needsLightLogoPlate ? "true" : "false"}
                    >
                      <img
                        src={activeLogoUrl}
                        alt={statusPage?.logoAltText || pageHeading}
                        className="h-6 max-w-[8.5rem] object-contain"
                      />
                    </span>
                  ) : (
                    <div className="flex min-w-0 items-center gap-2">
                      <span
                        aria-hidden="true"
                        className={`status-page-brand-mark flex flex-none items-center justify-center ${
                          isCompact
                            ? "h-6 w-6 rounded-md"
                            : "h-7 w-7 rounded-lg"
                        }`}
                      >
                        <svg
                          viewBox="0 0 20 20"
                          fill="none"
                          className="h-3.5 w-3.5"
                          aria-hidden="true"
                        >
                          <path
                            d="M2.5 10.5H5.5L7.6 5.25L10.75 14.75L13.1 8.5L14.6 10.5H17.5"
                            stroke="currentColor"
                            strokeWidth="1.9"
                            strokeLinecap="round"
                            strokeLinejoin="round"
                          />
                        </svg>
                      </span>
                      <span className="status-page-brand-title truncate text-sm font-semibold tracking-tight">
                        {pageHeading}
                      </span>
                    </div>
                  )}
                </div>

                <div className="flex flex-none items-center gap-2">
                  {!isMobileViewport && headerLinks.length > 0 ? (
                    <div className="max-sm:hidden flex-wrap items-center gap-2.5 sm:flex">
                      {headerLinks
                        .slice(0, 4)
                        .map((link: StatusPageHeaderLink, index: number) => {
                          return (
                            <span
                              key={link.id?.toString() || String(index)}
                              className="status-page-header-link text-xs font-medium"
                            >
                              {link.title}
                            </span>
                          );
                        })}
                    </div>
                  ) : (
                    <></>
                  )}

                  {showSubscribe ? (
                    <span className="status-page-header-subscribe inline-flex items-center gap-1 rounded-full px-2.5 py-1 text-xs font-semibold">
                      <Icon
                        icon={IconProp.Bell}
                        className="h-3 w-3 flex-none"
                      />
                      <span>{tx(StatusPageLivePreviewCopy.subscribe)}</span>
                    </span>
                  ) : (
                    <></>
                  )}

                  {headerLinks.length > 0 ? (
                    <span
                      aria-hidden="true"
                      className={`status-page-header-mobile-btn h-7 w-7 items-center justify-center rounded-md ${
                        isMobileViewport
                          ? "inline-flex"
                          : "inline-flex sm:hidden"
                      }`}
                    >
                      <Icon icon={IconProp.More} className="h-3.5 w-3.5" />
                    </span>
                  ) : (
                    <></>
                  )}
                </div>
              </header>
            )}

            {/* Underline section tab strip matching real Status Page NavBar */}
            <nav
              aria-hidden="true"
              className="status-page-navbar -mb-px flex items-center gap-3 overflow-x-auto [scrollbar-width:none] [&::-webkit-scrollbar]:hidden"
            >
              {navTabs.map(
                (tab: {
                  id: string;
                  label: string;
                  icon: IconProp;
                  isActive?: boolean | undefined;
                }): ReactElement => {
                  return (
                    <span
                      key={tab.id}
                      data-active={tab.isActive ? "true" : "false"}
                      className="status-page-nav-item inline-flex shrink-0 items-center gap-1 pb-2 pt-0.5 text-xs font-medium"
                    >
                      <Icon icon={tab.icon} className="h-3 w-3 flex-none" />
                      <span>{tab.label}</span>
                    </span>
                  );
                },
              )}
            </nav>
          </div>
        </div>

        {/* Main page body */}
        <div
          className={`${
            isCompact ? "space-y-3 p-3.5" : "space-y-4 p-4"
          } min-h-[21rem]`}
        >
          {/* Cover image banner */}
          {coverUrl ? (
            <div
              className={`status-page-cover-banner overflow-hidden ${
                isBold
                  ? "rounded-2xl"
                  : isMinimal || isCompact
                    ? "rounded-lg"
                    : "rounded-xl"
              }`}
            >
              <img
                src={coverUrl}
                alt={statusPage?.coverImageAltText || ""}
                className={`w-full object-cover ${
                  isCompact ? "h-20" : isMobileViewport ? "h-24" : "h-28"
                }`}
              />
            </div>
          ) : (
            <></>
          )}

          {/* Intro text (Markdown-rendered, non-navigable) */}
          {introBlocks.length > 0 ? (
            <div className="status-page-intro space-y-1.5 text-xs leading-5">
              {introBlocks.map(
                (block: PreviewMarkdownBlock, idx: number): ReactElement => {
                  if (block.kind === "heading") {
                    return (
                      <p
                        key={idx}
                        className="status-page-intro-heading text-xs font-semibold"
                      >
                        {renderInlineMarkdownTokens(block.tokens || [])}
                      </p>
                    );
                  }
                  if (block.kind === "list") {
                    return (
                      <ul key={idx} className="list-disc space-y-0.5 ps-4">
                        {(block.items || []).map(
                          (
                            itemTokens: Array<PreviewMarkdownInlineToken>,
                            itemIdx: number,
                          ): ReactElement => {
                            return (
                              <li key={itemIdx}>
                                {renderInlineMarkdownTokens(itemTokens)}
                              </li>
                            );
                          },
                        )}
                      </ul>
                    );
                  }
                  return (
                    <p key={idx}>
                      {renderInlineMarkdownTokens(block.tokens || [])}
                    </p>
                  );
                },
              )}
            </div>
          ) : (
            <></>
          )}

          {/* Status hero banner matching StatusHeroBanner + Visual Themes */}
          <div
            data-testid={`${STATUS_PAGE_LIVE_PREVIEW_HERO_TEST_ID}${suffix}`}
            data-status-kind={heroState.kind}
            style={heroStyle}
            className="status-hero-banner relative overflow-hidden"
          >
            <span
              aria-hidden="true"
              className="status-hero-accent-rail pointer-events-none absolute inset-x-0 top-0"
            />
            <span
              aria-hidden="true"
              className="status-hero-mesh pointer-events-none absolute inset-0"
            />
            <div
              className={`relative flex ${
                isMobileViewport
                  ? "flex-col items-start gap-2.5"
                  : "items-center justify-between gap-3"
              } ${
                isMinimal
                  ? "px-0 py-3"
                  : isCompact
                    ? "px-3 py-2.5"
                    : "px-4 py-3.5"
              }`}
            >
              <div className="flex min-w-0 items-center gap-3">
                <div
                  aria-hidden="true"
                  className={`status-hero-emblem flex flex-none items-center justify-center rounded-full ${
                    isCompact ? "h-8 w-8" : "h-10 w-10"
                  }`}
                >
                  <span
                    className={`status-hero-core flex items-center justify-center rounded-full ${
                      isCompact ? "h-6 w-6" : "h-7 w-7"
                    }`}
                  >
                    <Icon
                      icon={heroIcon}
                      className="h-3.5 w-3.5"
                      thick={ThickProp.Thick}
                    />
                  </span>
                </div>

                <div className="min-w-0">
                  <div
                    className={`status-hero-title font-semibold leading-snug ${
                      isCompact ? "text-xs" : "text-sm"
                    }`}
                  >
                    {heroState.isTitleTranslatable
                      ? tx(heroState.title)
                      : heroState.title}
                  </div>
                  <div className="status-hero-subtitle mt-0.5 text-xs">
                    {tx(heroState.subtitle)}
                  </div>
                </div>
              </div>

              {heroState.showUptimeStat ? (
                <div
                  className={`status-hero-stat flex flex-none ${
                    isMobileViewport
                      ? "w-full items-center justify-between rounded-lg border px-2.5 py-1.5"
                      : "flex-col items-end"
                  }`}
                >
                  <span className="status-hero-stat-label text-xs">
                    {translator.translateTemplate(
                      StatusPageLivePreviewCopy.uptimeWindowLabel,
                      {
                        days: translator.formatNumber(
                          displaySettings.uptimeHistoryDays,
                        ),
                      },
                    )}
                  </span>
                  <span className="inline-flex items-center gap-1.5">
                    <span
                      aria-hidden="true"
                      className="status-hero-stat-dot h-2 w-2 rounded-full"
                      style={{ backgroundColor: heroState.accentHex }}
                    />
                    <span className="status-hero-stat-value text-sm font-semibold tabular-nums">
                      {heroUptimeText}
                    </span>
                  </span>
                </div>
              ) : heroState.badgeText ? (
                <span className="status-hero-badge inline-flex flex-none items-center gap-1.5 rounded-full px-2.5 py-1 text-xs font-medium">
                  <span
                    aria-hidden="true"
                    className="status-hero-stat-dot h-1.5 w-1.5 rounded-full"
                    style={{ backgroundColor: heroState.accentHex }}
                  />
                  <span>{tx(heroState.badgeText)}</span>
                </span>
              ) : (
                <></>
              )}
            </div>
          </div>

          {/* Simulated Incident or Maintenance event card */}
          {scenario === "incident" || scenario === "maintenance" ? (
            <div
              data-testid={`${STATUS_PAGE_LIVE_PREVIEW_EVENT_CARD_TEST_ID}${suffix}`}
              className={`status-page-card ${isCompact ? "p-3" : "p-3.5"}`}
            >
              <div className="flex flex-wrap items-center justify-between gap-2">
                <span
                  className="status-page-event-badge inline-flex items-center gap-1.5 rounded-full px-2 py-0.5 text-xs font-medium"
                  style={
                    (scenario === "incident"
                      ? {
                          "--sp-badge-accent": INCIDENT_ACCENT_HEX,
                          "--sp-badge-text": "#991b1b",
                          "--sp-badge-dark-text": "#fecaca",
                        }
                      : {
                          "--sp-badge-accent": MAINTENANCE_ACCENT_HEX,
                          "--sp-badge-text": "#1d4ed8",
                          "--sp-badge-dark-text": "#bfdbfe",
                        }) as CssVariableStyle
                  }
                >
                  <span
                    aria-hidden="true"
                    className="h-1.5 w-1.5 rounded-full"
                    style={{
                      backgroundColor:
                        scenario === "incident"
                          ? INCIDENT_ACCENT_HEX
                          : MAINTENANCE_ACCENT_HEX,
                    }}
                  />
                  <span>
                    {tx(
                      scenario === "incident"
                        ? StatusPageLivePreviewCopy.investigating
                        : StatusPageLivePreviewCopy.ongoing,
                    )}
                  </span>
                </span>
                <span className="status-page-resource-desc text-xs">
                  {tx(StatusPageLivePreviewCopy.justNow)}
                </span>
              </div>

              <p className="status-page-resource-title mt-2 text-xs font-semibold">
                {translator.translateTemplate(
                  scenario === "incident"
                    ? StatusPageLivePreviewCopy.incidentCardTitle
                    : StatusPageLivePreviewCopy.maintenanceCardTitle,
                  { resource: primaryResourceDisplay },
                )}
              </p>
              <p className="status-page-resource-desc mt-1 text-xs leading-4">
                {translator.translateTemplate(
                  scenario === "incident"
                    ? StatusPageLivePreviewCopy.incidentCardBody
                    : StatusPageLivePreviewCopy.maintenanceCardBody,
                  { resource: primaryResourceDisplay },
                )}
              </p>

              {scenario === "incident" && !displaySettings.showIncidents ? (
                <p className="status-page-sample-note mt-2 text-xs italic">
                  {tx(StatusPageLivePreviewCopy.incidentsHiddenNote)}
                </p>
              ) : (
                <></>
              )}
              {scenario === "maintenance" &&
              !displaySettings.showScheduledMaintenance ? (
                <p className="status-page-sample-note mt-2 text-xs italic">
                  {tx(StatusPageLivePreviewCopy.maintenanceHiddenNote)}
                </p>
              ) : (
                <></>
              )}
            </div>
          ) : (
            <></>
          )}

          {/* Honest label when falling back to sample services on a new status page */}
          {resourceModel.isSampleData ? (
            <div
              data-testid={`${STATUS_PAGE_LIVE_PREVIEW_SAMPLE_NOTICE_TEST_ID}${suffix}`}
              className="status-page-sample-note flex items-center justify-between text-xs"
            >
              <span>{tx(StatusPageLivePreviewCopy.sampleServicesLabel)}</span>
            </div>
          ) : (
            <></>
          )}

          {/* Resource groups and services */}
          <div className={isCompact ? "space-y-2.5" : "space-y-3"}>
            {resourceModel.sections.map(
              (section: PreviewResourceSection): ReactElement => {
                const groupStatusText: string =
                  section.isGroupStatusTranslatable
                    ? tx(section.groupStatusLabel)
                    : section.groupStatusLabel;
                const groupStatusColor: string = getPreviewStatusTextColor(
                  section.groupStatusColorHex,
                  isDark,
                );
                const hasHistoryChart: boolean = section.resources.some(
                  (item: PreviewResourceItem): boolean => {
                    return item.showHistoryChart;
                  },
                );

                return (
                  <div key={section.id} className="status-page-card">
                    {section.groupName ? (
                      <div
                        className={`${
                          section.isExpanded ? "status-page-group-header" : ""
                        } flex items-center justify-between gap-2 ${
                          isCompact ? "px-3 py-2" : "px-3.5 py-2.5"
                        }`}
                      >
                        <div className="flex min-w-0 items-center gap-2">
                          <span
                            aria-hidden="true"
                            className="status-page-group-chevron inline-flex h-5 w-5 flex-none items-center justify-center rounded"
                          >
                            <Icon
                              icon={
                                section.isExpanded
                                  ? IconProp.ChevronDown
                                  : IconProp.ChevronRight
                              }
                              className="h-3 w-3"
                            />
                          </span>
                          <span className="status-page-resource-title truncate text-xs font-semibold">
                            {section.groupName}
                          </span>
                        </div>

                        {section.showGroupStatus || section.showGroupUptime ? (
                          <span
                            className="inline-flex shrink-0 items-center gap-1.5 text-xs font-medium tabular-nums"
                            style={{ color: groupStatusColor }}
                          >
                            <span
                              aria-hidden="true"
                              className="h-1.5 w-1.5 rounded-full"
                              style={{
                                backgroundColor: section.groupStatusColorHex,
                              }}
                            />
                            <span>
                              {section.showGroupUptime &&
                              section.groupStatusColorHex ===
                                OPERATIONAL_ACCENT_HEX
                                ? formatPreviewUptimePercent({
                                    percent: section.groupUptimePercent,
                                    precision: section.groupUptimePrecision,
                                    language: translator.language,
                                  })
                                : groupStatusText}
                            </span>
                          </span>
                        ) : (
                          <></>
                        )}
                      </div>
                    ) : (
                      <></>
                    )}

                    {section.isExpanded ? (
                      <div>
                        {section.resources.map(
                          (
                            item: PreviewResourceItem,
                            itemIdx: number,
                          ): ReactElement => {
                            return renderResourceRow(
                              item,
                              itemIdx === section.resources.length - 1,
                            );
                          },
                        )}

                        {hasHistoryChart ? (
                          <div
                            className={
                              isCompact ? "px-3 pb-2" : "px-3.5 pb-2.5"
                            }
                          >
                            <DayBarsColumn
                              barCount={stripBarCount}
                              gapInPx={STRIP_GAP_IN_PX}
                              className="status-page-uptime-axis flex items-center justify-between gap-2 text-xs"
                              dir="ltr"
                            >
                              <span className="shrink-0" dir="auto">
                                {daysAgoLabel}
                              </span>
                              <span
                                aria-hidden="true"
                                className="status-page-uptime-axis-line h-px flex-1"
                              />
                              <span className="shrink-0">
                                {tx(StatusPageLivePreviewCopy.today)}
                              </span>
                            </DayBarsColumn>
                          </div>
                        ) : (
                          <></>
                        )}
                      </div>
                    ) : (
                      <></>
                    )}
                  </div>
                );
              },
            )}

            {resourceModel.totalResourceCount >
            resourceModel.shownResourceCount ? (
              <p className="status-page-sample-note text-center text-xs">
                {translator.translateTemplate(
                  StatusPageLivePreviewCopy.showingSubsetResources,
                  {
                    shown: translator.formatNumber(
                      resourceModel.shownResourceCount,
                    ),
                    total: translator.formatNumber(
                      resourceModel.totalResourceCount,
                    ),
                  },
                )}
              </p>
            ) : (
              <></>
            )}
          </div>
        </div>

        {/* Footer: custom footer HTML replaces default links, language/theme switches & attribution */}
        {sanitizedFooterHtml ? (
          <div
            data-testid={`${STATUS_PAGE_LIVE_PREVIEW_CUSTOM_FOOTER_TEST_ID}${suffix}`}
            className="overflow-hidden px-4 pb-4"
            dangerouslySetInnerHTML={{ __html: sanitizedFooterHtml }}
          />
        ) : (
          <footer className="status-page-footer-band px-4 py-4 text-xs">
            {/* Top row: footer links + RSS on start; language + visitor theme toggle on end */}
            <div
              className={`flex ${
                isMobileViewport
                  ? "flex-col items-center gap-2.5"
                  : "flex-wrap items-center justify-between gap-2"
              }`}
            >
              <div className="flex flex-wrap items-center gap-2.5">
                {footerLinks.map(
                  (link: StatusPageFooterLink, index: number) => {
                    return (
                      <span
                        key={link.id?.toString() || String(index)}
                        className="status-page-footer-link font-medium"
                      >
                        {link.title}
                      </span>
                    );
                  },
                )}
                {!isPrivateStatusPage && footerLinks.length > 0 ? (
                  <span
                    aria-hidden="true"
                    className="status-page-footer-sep inline-block h-3 w-px"
                  />
                ) : (
                  <></>
                )}
                {!isPrivateStatusPage ? (
                  <span className="status-page-footer-link inline-flex items-center gap-1 font-medium">
                    <Icon icon={IconProp.RSS} className="h-3 w-3 flex-none" />
                    <span>{tx(StatusPageLivePreviewCopy.rssFeed)}</span>
                  </span>
                ) : (
                  <></>
                )}
              </div>

              <div className="flex items-center gap-2">
                {showLanguageSwitcher ? (
                  <span className="status-page-footer-pill inline-flex items-center gap-1 rounded-md px-2 py-0.5 text-xs font-medium">
                    <Icon icon={IconProp.Globe} className="h-3 w-3 flex-none" />
                    <span>{activeLanguageLabel}</span>
                  </span>
                ) : (
                  <></>
                )}
                {showsVisitorThemeSwitch ? (
                  <span
                    aria-hidden="true"
                    className="status-page-footer-pill inline-flex h-6 w-6 items-center justify-center rounded-md"
                  >
                    <Icon
                      icon={isDark ? IconProp.Sun : IconProp.Moon}
                      className="h-3 w-3"
                    />
                  </span>
                ) : (
                  <></>
                )}
              </div>
            </div>

            {/* Bottom row: copyright + Powered by OneUptime pill */}
            <div
              className={`status-page-footer-divider mt-3 flex pt-3 ${
                isMobileViewport
                  ? "flex-col items-center gap-2"
                  : "flex-wrap items-center justify-between gap-2"
              }`}
            >
              <span className="status-page-footer-muted font-medium">
                <span aria-hidden="true">&copy; </span>
                <span>{statusPage?.copyrightText || pageHeading}</span>
              </span>

              {showPoweredBy ? (
                <span className="status-page-footer-pill inline-flex items-center gap-1.5 rounded-full px-2.5 py-0.5 text-xs font-medium">
                  <span
                    aria-hidden="true"
                    className="h-1.5 w-1.5 flex-none rounded-full"
                    style={{ backgroundColor: OPERATIONAL_ACCENT_HEX }}
                  />
                  <span>
                    {tx(StatusPageLivePreviewCopy.poweredByOneUptime)}
                  </span>
                </span>
              ) : (
                <></>
              )}
            </div>
          </footer>
        )}
      </div>
    );

    return (
      <div className={isMobileViewport ? "bg-gray-100/70 px-4 py-5" : ""}>
        {canvasInner}
      </div>
    );
  };

  const utilityButtonClass: string =
    "inline-flex h-7 w-7 items-center justify-center rounded-md border border-gray-200 bg-white text-gray-600 transition-colors hover:bg-gray-50 hover:text-gray-900 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 [@media(pointer:coarse)]:h-11 [@media(pointer:coarse)]:w-11";

  return (
    <>
      <div
        data-testid={STATUS_PAGE_LIVE_PREVIEW_TEST_ID}
        className={`overflow-hidden rounded-xl border border-gray-200 bg-white shadow-sm ${PANEL_BESIDE_PAGE_FROM_XL_CLASS_NAME}`}
      >
        {/* Top title & utility actions row */}
        <div className="flex flex-wrap items-center justify-between gap-2 border-b border-gray-200 bg-gray-50 px-4 py-3">
          <div className="min-w-0">
            <h2 className="text-sm font-semibold text-gray-900">
              {tx(StatusPageLivePreviewCopy.title)}
            </h2>
            <p className="text-xs text-gray-500">
              {tx(StatusPageLivePreviewCopy.subtitle)}
            </p>
          </div>

          <div className="flex items-center gap-1.5">
            <button
              type="button"
              data-testid={STATUS_PAGE_LIVE_PREVIEW_EXPAND_BUTTON_TEST_ID}
              aria-label={tx(StatusPageLivePreviewCopy.expandPreview)}
              title={tx(StatusPageLivePreviewCopy.expandPreview)}
              onClick={() => {
                setIsExpanded(true);
              }}
              className={utilityButtonClass}
            >
              <Icon icon={IconProp.Expand} className="h-3.5 w-3.5" />
            </button>

            <a
              href={addressInfo.openUrl}
              target="_blank"
              rel="noopener noreferrer"
              data-testid={STATUS_PAGE_LIVE_PREVIEW_OPEN_LIVE_TEST_ID}
              aria-label={tx(StatusPageLivePreviewCopy.openLivePage)}
              title={tx(StatusPageLivePreviewCopy.openLivePage)}
              className={utilityButtonClass}
            >
              <Icon icon={IconProp.ExternalLink} className="h-3.5 w-3.5" />
            </a>

            {props.onRefreshClick ? (
              <button
                type="button"
                aria-label={tx(StatusPageLivePreviewCopy.refreshPreview)}
                title={tx(StatusPageLivePreviewCopy.refreshPreview)}
                onClick={props.onRefreshClick}
                className={utilityButtonClass}
              >
                <Icon
                  icon={IconProp.Refresh}
                  className={`h-3.5 w-3.5 ${isRefreshing ? "animate-spin" : ""}`}
                />
              </button>
            ) : (
              <></>
            )}
          </div>
        </div>

        {/* Theme / Viewport / State controls */}
        {renderControlsBar(false)}

        {/* Realistic browser chrome with Favicon + real URL */}
        {renderBrowserChrome(false)}

        {/* Preview canvas */}
        {isLoading && !data ? (
          <div className="space-y-4 p-5">
            <Skeleton className="h-8 w-40" />
            <Skeleton className="h-14 w-full" />
            <Skeleton className="h-24 w-full" />
            <Skeleton className="h-20 w-full" />
          </div>
        ) : (
          renderStatusPageCanvas(false)
        )}
      </div>

      {/* Expanded full-width preview dialog */}
      {isExpanded ? (
        <Modal
          title={StatusPageLivePreviewCopy.title}
          description={StatusPageLivePreviewCopy.subtitle}
          modalWidth={ModalWidth.Large}
          onClose={() => {
            setIsExpanded(false);
          }}
          closeButtonText={StatusPageLivePreviewCopy.close}
          rightElement={
            <a
              href={addressInfo.openUrl}
              target="_blank"
              rel="noopener noreferrer"
              className="inline-flex items-center gap-1.5 rounded-md border border-gray-200 bg-white px-2.5 py-1 text-xs font-medium text-gray-700 transition-colors hover:bg-gray-50 hover:text-gray-900 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
            >
              <Icon icon={IconProp.ExternalLink} className="h-3.5 w-3.5" />
              <span>{tx(StatusPageLivePreviewCopy.openLivePage)}</span>
            </a>
          }
        >
          <div className="overflow-hidden rounded-xl border border-gray-200 bg-white shadow-sm">
            {renderControlsBar(true)}
            {renderBrowserChrome(true)}
            {renderStatusPageCanvas(true)}
          </div>
        </Modal>
      ) : (
        <></>
      )}
    </>
  );
};

export default StatusPageLivePreview;
