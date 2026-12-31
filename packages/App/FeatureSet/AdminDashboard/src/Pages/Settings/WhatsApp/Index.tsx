import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import DashboardSideMenu from "../SideMenu";
import ServerMessagingChannelStatusCard from "../../../Components/ServerSetup/ServerMessagingChannelStatusCard";
import { buildWhatsAppSetupMarkdown } from "./WhatsAppSetupGuide";
import WhatsAppTemplatesModal, {
  WhatsAppTemplateStatusEntry,
  WhatsAppTemplatesStatusSummary,
  renderTemplateApprovalPill,
} from "./WhatsAppTemplatesModal";
import GlobalConfig from "Common/Models/DatabaseModels/GlobalConfig";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import { phoneNumberInLine } from "Common/Types/PhoneNumberDirection";
import { getReadingDirection } from "Common/Types/ReadingDirection";
import { ServerExtendedSendingChannel } from "Common/Types/ServerSending/ServerSendingStatus";
import {
  WhatsAppTemplateCatalogEntry,
  WhatsAppTemplateGroup,
  getWhatsAppTemplateCatalog,
  isValidMetaWhatsAppAccessToken,
  isValidMetaWhatsAppAppSecret,
  isValidMetaWhatsAppNumericId,
  isValidMetaWhatsAppWebhookVerifyToken,
} from "Common/Types/WhatsApp/WhatsAppConfigValidation";
import {
  WhatsAppTemplateIds,
  WhatsAppTemplateLanguage,
} from "Common/Types/WhatsApp/WhatsAppTemplates";
import AdvancedPageSection from "Common/UI/Components/AdvancedPageSection/AdvancedPageSection";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import Card, { CardButtonSchema } from "Common/UI/Components/Card/Card";
import CopyTextButton from "Common/UI/Components/CopyTextButton/CopyTextButton";
import EmptyValue from "Common/UI/Components/Detail/EmptyValue";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import { foldedSectionItem } from "Common/UI/Components/FoldedSection/FoldedSectionItem";
import BasicForm from "Common/UI/Components/Forms/BasicForm";
import { FormFieldCollapsibleSection } from "Common/UI/Components/Forms/Types/Field";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import { getAdvancedFormSection } from "Common/UI/Components/Forms/Utils/AdvancedFormSection";
import HiddenText from "Common/UI/Components/HiddenText/HiddenText";
import Icon from "Common/UI/Components/Icon/Icon";
import Input, { InputType } from "Common/UI/Components/Input/Input";
import Link from "Common/UI/Components/Link/Link";
import MarkdownViewer from "Common/UI/Components/Markdown.tsx/LazyMarkdownViewer";
import Modal, { ModalWidth } from "Common/UI/Components/Modal/Modal";
import Page from "Common/UI/Components/Page/Page";
import PageSkeleton from "Common/UI/Components/Page/PageSkeleton";
import Pill from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";
import { APP_API_URL, DOCS_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import Toast from "Common/UI/Utils/Toast";
import { translateText, Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { useTranslation } from "react-i18next";

/*
 * Admin Dashboard > Settings > WhatsApp.
 *
 * Designed for a clear, guided Meta WhatsApp Cloud API setup:
 * 1. Connect Meta WhatsApp right at the top with only the 2 required values
 *    (Access Token + Phone Number ID). OneUptime verifies them live against
 *    Meta Graph API before saving, with an offline manual fallback.
 * 2. Surface the 2 essential Meta message templates up front (with one-click
 *    copy and live approval checks when Business Account ID is set) and put
 *    all 50 templates in a searchable Browse All Templates modal.
 * 3. Keep Send Test Message compact until connected, then inline E.164 test.
 * 4. Explain the 2 project/user activation steps clearly.
 * 5. Fold optional Delivery Status Webhook (callback URL, one-click Verify
 *    Token generator, App Secret) and Meta Account/App IDs under More settings.
 */

const WHATSAPP_WEBHOOK_URL: string = `${APP_API_URL.toString().replace(/\/$/, "")}/notification/whatsapp/webhook`;
const WHATSAPP_DOCS_URL: URL = URL.fromString(DOCS_URL.toString()).addRoute(
  "/self-hosted/whatsapp-integration",
);
const META_BUSINESS_MANAGER_URL: string = "https://business.facebook.com/";
const META_TEMPLATES_MANAGER_URL: URL = URL.fromString(
  "https://business.facebook.com/wa/manage/message-templates/",
);

const STEP_BADGE_CLASS_NAME: string =
  "flex h-6 w-6 flex-shrink-0 items-center justify-center rounded-full border border-indigo-200 bg-white text-xs font-semibold text-indigo-700";

/*
 * Everything but the two values a WhatsApp message is sent with: the
 * webhook's verify token and the app secret its calls are signed with (only
 * needed for Meta's delivery status updates), and the business account and
 * app IDs. Folded under More fields, whose header shows the ones that are set.
 */
const advancedSection: FormFieldCollapsibleSection<GlobalConfig> =
  getAdvancedFormSection<GlobalConfig>();

interface VerifiedWhatsAppIdentity {
  id: string;
  displayPhoneNumber?: string | undefined;
  verifiedName?: string | undefined;
  qualityRating?: string | undefined;
}

const validateAccessToken: (
  values: FormValues<GlobalConfig>,
) => string | null = (values: FormValues<GlobalConfig>): string | null => {
  const value: string = String(values.metaWhatsAppAccessToken || "").trim();
  if (!value) {
    return translateText("Access token is required.") as string;
  }
  if (!isValidMetaWhatsAppAccessToken(value)) {
    return translateText(
      "That doesn't look like a Meta WhatsApp access token. Paste the System User token from Meta Business Manager without spaces or a Bearer prefix.",
    ) as string;
  }
  return null;
};

const validatePhoneNumberId: (
  values: FormValues<GlobalConfig>,
) => string | null = (values: FormValues<GlobalConfig>): string | null => {
  const value: string = String(values.metaWhatsAppPhoneNumberId || "").trim();
  if (!value) {
    return translateText("Phone Number ID is required.") as string;
  }
  if (!isValidMetaWhatsAppNumericId(value)) {
    return translateText(
      "Phone Number ID should contain digits only (not the phone number with + or spaces).",
    ) as string;
  }
  return null;
};

const validateOptionalNumericId: (
  field: "metaWhatsAppBusinessAccountId" | "metaWhatsAppAppId",
) => (values: FormValues<GlobalConfig>) => string | null = (
  field: "metaWhatsAppBusinessAccountId" | "metaWhatsAppAppId",
): ((values: FormValues<GlobalConfig>) => string | null) => {
  return (values: FormValues<GlobalConfig>): string | null => {
    const raw: string = String(values[field] || "").trim();
    if (!raw) {
      return null;
    }
    if (!isValidMetaWhatsAppNumericId(raw)) {
      return translateText(
        "Enter the numeric ID from Meta Business Manager (digits only).",
      ) as string;
    }
    return null;
  };
};

const validateOptionalWebhookVerifyToken: (
  values: FormValues<GlobalConfig>,
) => string | null = (values: FormValues<GlobalConfig>): string | null => {
  const raw: string = String(
    values.metaWhatsAppWebhookVerifyToken || "",
  ).trim();
  if (!raw) {
    return null;
  }
  if (!isValidMetaWhatsAppWebhookVerifyToken(raw)) {
    return translateText(
      "Webhook Verify Token must be 8-256 printable characters.",
    ) as string;
  }
  return null;
};

const validateOptionalAppSecret: (
  values: FormValues<GlobalConfig>,
) => string | null = (values: FormValues<GlobalConfig>): string | null => {
  const raw: string = String(values.metaWhatsAppAppSecret || "").trim();
  if (!raw) {
    return null;
  }
  if (!isValidMetaWhatsAppAppSecret(raw)) {
    return translateText(
      "App Secret must be at least 16 characters with no spaces.",
    ) as string;
  }
  return null;
};

const SettingsWhatsApp: FunctionComponent = (): ReactElement => {
  const { t } = useTranslation();
  const translator: Translator = useTranslator();

  // Setup guide in the reader's language (#8677), opened on demand.
  const whatsappSetupMarkdown: string = buildWhatsAppSetupMarkdown(translator);

  const [config, setConfig] = useState<GlobalConfig | null>(null);
  const [isLoadingConfig, setIsLoadingConfig] = useState<boolean>(true);
  const [loadError, setLoadError] = useState<string>("");

  // Quick Connect (unconfigured state)
  const [quickAccessToken, setQuickAccessToken] = useState<string>("");
  const [quickPhoneNumberId, setQuickPhoneNumberId] = useState<string>("");
  const [quickConnectError, setQuickConnectError] = useState<string>("");
  const [isConnecting, setIsConnecting] = useState<boolean>(false);

  // Live Meta verification state (session feedback)
  const [verifiedIdentity, setVerifiedIdentity] =
    useState<VerifiedWhatsAppIdentity | null>(null);
  const [isVerifyingConnection, setIsVerifyingConnection] =
    useState<boolean>(false);

  // Template approval status
  const [templatesStatus, setTemplatesStatus] =
    useState<WhatsAppTemplatesStatusSummary | null>(null);
  const [isCheckingTemplates, setIsCheckingTemplates] =
    useState<boolean>(false);
  const [templatesStatusError, setTemplatesStatusError] = useState<string>("");
  const [checkTemplatesAfterMetaIdsSave, setCheckTemplatesAfterMetaIdsSave] =
    useState<boolean>(false);

  // Webhook actions (inside More settings)
  const [isGeneratingVerifyToken, setIsGeneratingVerifyToken] =
    useState<boolean>(false);
  const [webhookActionError, setWebhookActionError] = useState<string>("");

  // Modals
  const [showEditConfigModal, setShowEditConfigModal] =
    useState<boolean>(false);
  const [isSavingConfig, setIsSavingConfig] = useState<boolean>(false);
  const [editConfigError, setEditConfigError] = useState<string>("");

  const [showEditWebhookModal, setShowEditWebhookModal] =
    useState<boolean>(false);
  const [isSavingWebhook, setIsSavingWebhook] = useState<boolean>(false);
  const [editWebhookError, setEditWebhookError] = useState<string>("");

  const [showEditMetaIdsModal, setShowEditMetaIdsModal] =
    useState<boolean>(false);
  const [isSavingMetaIds, setIsSavingMetaIds] = useState<boolean>(false);
  const [editMetaIdsError, setEditMetaIdsError] = useState<string>("");

  const [showTemplatesModal, setShowTemplatesModal] = useState<boolean>(false);
  const [showSetupGuideModal, setShowSetupGuideModal] =
    useState<boolean>(false);

  // Send Test Message
  const [testPhoneNumber, setTestPhoneNumber] = useState<string>("");
  const [isSendingTest, setIsSendingTest] = useState<boolean>(false);
  /*
   * Changed after each test message, and whenever the saved settings
   * change: the status card above reads again (#12951).
   */
  const [statusReloadKey, setStatusReloadKey] = useState<number>(0);
  const reloadStatus: () => void = (): void => {
    setStatusReloadKey((key: number): number => {
      return key + 1;
    });
  };
  // The settings as the page opened with them: the card has just read those.
  const isFirstConfigRead: React.MutableRefObject<boolean> =
    useRef<boolean>(true);
  const [testError, setTestError] = useState<string>("");
  const [testSuccess, setTestSuccess] = useState<string>("");

  const fetchConfig: () => Promise<void> = useCallback(async () => {
    setIsLoadingConfig(true);
    setLoadError("");

    try {
      const item: GlobalConfig | null = await ModelAPI.getItem<GlobalConfig>({
        modelType: GlobalConfig,
        id: ObjectID.getZeroObjectID(),
        select: {
          _id: true,
          metaWhatsAppAccessToken: true,
          metaWhatsAppPhoneNumberId: true,
          metaWhatsAppBusinessAccountId: true,
          metaWhatsAppWebhookVerifyToken: true,
          metaWhatsAppAppId: true,
          metaWhatsAppAppSecret: true,
        },
      });

      setConfig(item);

      // Prefill whichever required value already exists in partial setups.
      const loadedToken: string = (item?.metaWhatsAppAccessToken || "").trim();
      const loadedPhoneId: string = (
        item?.metaWhatsAppPhoneNumberId || ""
      ).trim();

      if (Boolean(loadedToken) !== Boolean(loadedPhoneId)) {
        if (loadedToken) {
          setQuickAccessToken(loadedToken);
        }
        if (loadedPhoneId) {
          setQuickPhoneNumberId(loadedPhoneId);
        }
      }
    } catch (err) {
      setLoadError(API.getFriendlyMessage(err));
    } finally {
      setIsLoadingConfig(false);
    }
  }, []);

  useEffect(() => {
    void fetchConfig();
  }, [fetchConfig]);

  useEffect(() => {
    if (!config) {
      return;
    }

    if (isFirstConfigRead.current) {
      isFirstConfigRead.current = false;
      return;
    }

    reloadStatus();
  }, [config]);

  const accessToken: string = (config?.metaWhatsAppAccessToken || "").trim();
  const phoneNumberId: string = (
    config?.metaWhatsAppPhoneNumberId || ""
  ).trim();
  const businessAccountId: string = (
    config?.metaWhatsAppBusinessAccountId || ""
  ).trim();
  const webhookVerifyToken: string = (
    config?.metaWhatsAppWebhookVerifyToken || ""
  ).trim();
  const appId: string = (config?.metaWhatsAppAppId || "").trim();
  const appSecret: string = (config?.metaWhatsAppAppSecret || "").trim();

  const isConfigured: boolean = Boolean(accessToken && phoneNumberId);
  const hasPartialCredentials: boolean =
    Boolean(accessToken) !== Boolean(phoneNumberId);
  const hasBusinessAccountId: boolean = Boolean(businessAccountId);
  const hasWebhookVerifyToken: boolean = Boolean(webhookVerifyToken);
  const hasAppId: boolean = Boolean(appId);
  const hasAppSecret: boolean = Boolean(appSecret);
  const isWebhookComplete: boolean = hasWebhookVerifyToken && hasAppSecret;
  const isWebhookIncomplete: boolean = hasWebhookVerifyToken !== hasAppSecret;

  const templateCatalog: ReadonlyArray<WhatsAppTemplateCatalogEntry> =
    getWhatsAppTemplateCatalog();

  const essentialTemplates: Array<WhatsAppTemplateCatalogEntry> =
    useMemo(() => {
      return templateCatalog
        .filter((entry: WhatsAppTemplateCatalogEntry): boolean => {
          return entry.group === WhatsAppTemplateGroup.Essential;
        })
        .sort(
          (
            a: WhatsAppTemplateCatalogEntry,
            b: WhatsAppTemplateCatalogEntry,
          ): number => {
            if (a.templateId === WhatsAppTemplateIds.TestNotification) {
              return -1;
            }
            if (b.templateId === WhatsAppTemplateIds.TestNotification) {
              return 1;
            }
            return 0;
          },
        );
    }, [templateCatalog]);

  const onCallTemplateCount: number = useMemo(() => {
    return templateCatalog.filter(
      (entry: WhatsAppTemplateCatalogEntry): boolean => {
        return entry.group === WhatsAppTemplateGroup.OnCall;
      },
    ).length;
  }, [templateCatalog]);

  const ownerTemplateCount: number = useMemo(() => {
    return templateCatalog.filter(
      (entry: WhatsAppTemplateCatalogEntry): boolean => {
        return entry.group === WhatsAppTemplateGroup.Owner;
      },
    ).length;
  }, [templateCatalog]);

  const statusByTemplateId: Map<string, WhatsAppTemplateStatusEntry> =
    useMemo(() => {
      const map: Map<string, WhatsAppTemplateStatusEntry> = new Map();
      if (templatesStatus) {
        for (const item of templatesStatus.templates) {
          map.set(item.templateId, item);
        }
      }
      return map;
    }, [templatesStatus]);

  const formatIdentityToastLabel: (
    identity: VerifiedWhatsAppIdentity,
  ) => string = (identity: VerifiedWhatsAppIdentity): string => {
    const numberInLine: string = phoneNumberInLine(
      identity.displayPhoneNumber,
      translator.language,
    );

    if (identity.verifiedName && numberInLine) {
      return `${identity.verifiedName} (${numberInLine})`;
    }
    return identity.verifiedName || numberInLine || identity.id;
  };

  const handleQuickConnect: () => Promise<void> = async (): Promise<void> => {
    const trimmedToken: string = quickAccessToken.trim();
    const trimmedPhoneId: string = quickPhoneNumberId.trim();

    if (!trimmedToken) {
      setQuickConnectError(
        translator.translateText("Access token is required.") || "",
      );
      return;
    }

    if (!isValidMetaWhatsAppAccessToken(trimmedToken)) {
      setQuickConnectError(
        translator.translateText(
          "That doesn't look like a Meta WhatsApp access token. Paste the System User token from Meta Business Manager without spaces or a Bearer prefix.",
        ) || "",
      );
      return;
    }

    if (!trimmedPhoneId) {
      setQuickConnectError(
        translator.translateText("Phone Number ID is required.") || "",
      );
      return;
    }

    if (!isValidMetaWhatsAppNumericId(trimmedPhoneId)) {
      setQuickConnectError(
        translator.translateText(
          "Phone Number ID should contain digits only (not the phone number with + or spaces).",
        ) || "",
      );
      return;
    }

    setIsConnecting(true);
    setQuickConnectError("");

    try {
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.post({
          url: URL.fromString(APP_API_URL.toString()).addRoute(
            "/notification/whatsapp/connect",
          ),
          data: {
            accessToken: trimmedToken,
            phoneNumberId: trimmedPhoneId,
          },
        });

      if (response instanceof HTTPErrorResponse || response.isFailure()) {
        throw response;
      }

      const data: JSONObject = response.data || {};
      const identity: VerifiedWhatsAppIdentity = {
        id: String(data["id"] || trimmedPhoneId),
        displayPhoneNumber:
          typeof data["displayPhoneNumber"] === "string"
            ? data["displayPhoneNumber"]
            : undefined,
        verifiedName:
          typeof data["verifiedName"] === "string"
            ? data["verifiedName"]
            : undefined,
        qualityRating:
          typeof data["qualityRating"] === "string"
            ? data["qualityRating"]
            : undefined,
      };

      setVerifiedIdentity(identity);
      setQuickAccessToken("");
      setQuickPhoneNumberId("");
      await fetchConfig();

      Toast.success(
        translator.translateTemplate("Connected {{account}}", {
          account: formatIdentityToastLabel(identity),
        }) || "",
      );
    } catch (err) {
      setQuickConnectError(API.getFriendlyMessage(err));
    } finally {
      setIsConnecting(false);
    }
  };

  const handleVerifyConnection: () => Promise<void> =
    async (): Promise<void> => {
      setIsVerifyingConnection(true);

      try {
        const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
          await API.post({
            url: URL.fromString(APP_API_URL.toString()).addRoute(
              "/notification/whatsapp/verify-connection",
            ),
            data: {},
          });

        if (response instanceof HTTPErrorResponse || response.isFailure()) {
          throw response;
        }

        const data: JSONObject = response.data || {};
        const identity: VerifiedWhatsAppIdentity = {
          id: String(data["id"] || phoneNumberId),
          displayPhoneNumber:
            typeof data["displayPhoneNumber"] === "string"
              ? data["displayPhoneNumber"]
              : undefined,
          verifiedName:
            typeof data["verifiedName"] === "string"
              ? data["verifiedName"]
              : undefined,
          qualityRating:
            typeof data["qualityRating"] === "string"
              ? data["qualityRating"]
              : undefined,
        };

        setVerifiedIdentity(identity);

        Toast.success(
          translator.translateTemplate("Verified {{account}}", {
            account: formatIdentityToastLabel(identity),
          }) || "",
        );
      } catch (err) {
        Toast.error(API.getFriendlyMessage(err));
      } finally {
        setIsVerifyingConnection(false);
      }
    };

  const handleCheckTemplatesStatus: (
    overrideBusinessAccountId?: string,
  ) => Promise<void> = async (
    overrideBusinessAccountId?: string,
  ): Promise<void> => {
    const targetWabaId: string = (
      overrideBusinessAccountId ||
      businessAccountId ||
      ""
    ).trim();

    if (!targetWabaId) {
      setEditMetaIdsError("");
      setCheckTemplatesAfterMetaIdsSave(true);
      setShowEditMetaIdsModal(true);
      return;
    }

    setIsCheckingTemplates(true);
    setTemplatesStatusError("");

    try {
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.post({
          url: URL.fromString(APP_API_URL.toString()).addRoute(
            "/notification/whatsapp/templates-status",
          ),
          data: {
            businessAccountId: targetWabaId,
          },
        });

      if (response instanceof HTTPErrorResponse || response.isFailure()) {
        throw response;
      }

      const data: JSONObject = response.data || {};
      const parsedTemplates: Array<WhatsAppTemplateStatusEntry> = Array.isArray(
        data["templates"],
      )
        ? (data["templates"] as Array<JSONObject>).map(
            (item: JSONObject): WhatsAppTemplateStatusEntry => {
              return {
                templateId: String(item["templateId"] || ""),
                language: String(item["language"] || "en"),
                status: String(item["status"] || "MISSING"),
                category:
                  typeof item["category"] === "string"
                    ? item["category"]
                    : undefined,
                rejectedReason:
                  typeof item["rejectedReason"] === "string"
                    ? item["rejectedReason"]
                    : undefined,
              };
            },
          )
        : [];

      const summary: WhatsAppTemplatesStatusSummary = {
        totalRequired: Number(data["totalRequired"]) || templateCatalog.length,
        approvedCount: Number(data["approvedCount"]) || 0,
        pendingCount: Number(data["pendingCount"]) || 0,
        rejectedCount: Number(data["rejectedCount"]) || 0,
        missingCount: Number(data["missingCount"]) || 0,
        templates: parsedTemplates,
      };

      setTemplatesStatus(summary);

      Toast.success(
        translator.translateTemplate(
          "{{approved}} of {{total}} templates approved in Meta.",
          {
            approved: translator.formatNumber(summary.approvedCount),
            total: translator.formatNumber(summary.totalRequired),
          },
        ) || "",
      );
    } catch (err) {
      const msg: string = API.getFriendlyMessage(err);
      setTemplatesStatusError(msg);
      Toast.error(msg);
    } finally {
      setIsCheckingTemplates(false);
    }
  };

  const handleGenerateVerifyToken: () => Promise<void> =
    async (): Promise<void> => {
      setIsGeneratingVerifyToken(true);
      setWebhookActionError("");

      try {
        const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
          await API.post({
            url: URL.fromString(APP_API_URL.toString()).addRoute(
              "/notification/whatsapp/generate-webhook-token",
            ),
            data: {},
          });

        if (response instanceof HTTPErrorResponse || response.isFailure()) {
          throw response;
        }

        await fetchConfig();

        Toast.success(
          translator.translateText(
            "Generated a new webhook verify token. Paste it into Meta's Webhooks settings.",
          ) || "",
        );
      } catch (err) {
        setWebhookActionError(API.getFriendlyMessage(err));
      } finally {
        setIsGeneratingVerifyToken(false);
      }
    };

  const handleSendTest: () => Promise<void> = async (): Promise<void> => {
    const toPhone: string = testPhoneNumber.trim();

    if (!toPhone) {
      setTestSuccess("");
      setTestError(t("pages.settings.whatsapp.testMissingNumber"));
      return;
    }

    setIsSendingTest(true);
    setTestError("");
    setTestSuccess("");

    try {
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.post({
          url: URL.fromString(APP_API_URL.toString()).addRoute(
            "/notification/whatsapp/test",
          ),
          data: {
            toPhone,
            templateKey: WhatsAppTemplateIds.TestNotification,
            templateLanguageCode:
              WhatsAppTemplateLanguage[WhatsAppTemplateIds.TestNotification],
          },
        });

      if (response instanceof HTTPErrorResponse) {
        throw response;
      }

      if (response.isFailure()) {
        throw new Error(t("pages.settings.whatsapp.testFailure"));
      }

      const successText: string = t("pages.settings.whatsapp.testSuccess");
      setTestSuccess(successText);
      Toast.success(successText);
    } catch (err) {
      setTestError(API.getFriendlyMessage(err));
    } finally {
      setIsSendingTest(false);
      reloadStatus();
    }
  };

  const metaCardButtons: Array<CardButtonSchema> = [
    {
      title: "Setup Guide",
      icon: IconProp.BookOpen,
      buttonStyle: ButtonStyleType.OUTLINE,
      onClick: () => {
        setShowSetupGuideModal(true);
      },
    },
  ];

  if (isConfigured) {
    metaCardButtons.push(
      {
        title: "Verify Connection",
        icon: IconProp.CheckCircle,
        buttonStyle: ButtonStyleType.OUTLINE,
        isLoading: isVerifyingConnection,
        onClick: () => {
          void handleVerifyConnection();
        },
      },
      {
        title: "Edit Credentials",
        icon: IconProp.Edit,
        buttonStyle: ButtonStyleType.NORMAL,
        onClick: () => {
          setEditConfigError("");
          setShowEditConfigModal(true);
        },
      },
    );
  }

  const templateCardButtons: Array<CardButtonSchema> = [];

  if (isConfigured) {
    templateCardButtons.push({
      title: "Check Approval Status",
      icon: IconProp.Refresh,
      buttonStyle: ButtonStyleType.OUTLINE,
      isLoading: isCheckingTemplates,
      onClick: () => {
        void handleCheckTemplatesStatus();
      },
    });
  }

  templateCardButtons.push({
    title: "Browse All Templates",
    icon: IconProp.DocumentText,
    buttonStyle: ButtonStyleType.OUTLINE,
    onClick: () => {
      setShowTemplatesModal(true);
    },
  });

  const docsFooterLink: ReactElement = (
    <Link
      to={WHATSAPP_DOCS_URL}
      openInNewTab={true}
      className="inline-flex items-center gap-1.5 rounded-md text-sm font-medium text-indigo-600 hover:text-indigo-700 hover:underline focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
    >
      <Icon icon={IconProp.BookOpen} className="h-4 w-4 flex-none" />
      <span>{translator.translateText("Full documentation")}</span>
      <Icon icon={IconProp.ExternalLink} className="h-3.5 w-3.5 flex-none" />
    </Link>
  );

  const renderPageContent: () => ReactElement = (): ReactElement => {
    if (isLoadingConfig) {
      return <PageSkeleton />;
    }

    if (loadError) {
      return (
        <ErrorMessage
          message={loadError}
          onRefreshClick={() => {
            void fetchConfig();
          }}
        />
      );
    }

    return (
      <>
        {/* 1. Meta WhatsApp: Quick Connect when unconfigured, calm status overview when connected. */}
        <div data-testid="whatsapp-config-card">
          <Card
            title="Meta WhatsApp"
            description="Connect your Meta WhatsApp Business account to send alerts and verification codes."
            buttons={metaCardButtons}
          >
            {isConfigured ? (
              <div>
                <div className="flex flex-wrap items-center gap-2.5 border-b border-gray-200 pb-4">
                  <Pill
                    text="Connected"
                    tone={PillTone.Success}
                    dataTestId="whatsapp-status-pill"
                  />
                  {verifiedIdentity ? (
                    <span
                      dir="ltr"
                      className="text-sm font-semibold text-gray-900"
                      data-testid="whatsapp-verified-identity"
                    >
                      {formatIdentityToastLabel(verifiedIdentity)}
                    </span>
                  ) : null}
                  <Pill
                    text={
                      isWebhookComplete
                        ? "Delivery Webhooks On"
                        : isWebhookIncomplete
                          ? "Webhook Incomplete"
                          : "Send-Only"
                    }
                    tone={
                      isWebhookComplete
                        ? PillTone.Info
                        : isWebhookIncomplete
                          ? PillTone.Warning
                          : PillTone.Neutral
                    }
                    isDotHidden={true}
                    dataTestId="whatsapp-webhook-mode-pill"
                  />
                </div>

                {isWebhookIncomplete ? (
                  <Alert
                    type={AlertType.WARNING}
                    strongTitle="Delivery webhook setup is incomplete."
                    title={
                      hasWebhookVerifyToken
                        ? "Webhook Verify Token is saved, but App Secret is missing. Expand More settings below to add your App Secret so OneUptime can verify Meta webhook signatures."
                        : "App Secret is saved, but Webhook Verify Token is missing. Expand More settings below to generate a Webhook Verify Token."
                    }
                    className="mt-4"
                  />
                ) : null}

                <div className="mt-4 grid grid-cols-1 gap-5 sm:grid-cols-3">
                  <div>
                    <div className="text-xs font-medium text-gray-500">
                      {translator.translateText("Phone Number ID")}
                    </div>
                    <div className="mt-1.5 flex items-center gap-1.5 text-sm font-medium text-gray-900">
                      <span
                        dir="ltr"
                        className="font-mono text-sm"
                        data-testid="whatsapp-phone-number-id-value"
                      >
                        {phoneNumberId}
                      </span>
                      <CopyTextButton
                        textToBeCopied={phoneNumberId}
                        size="xs"
                        variant="ghost"
                        iconOnly={true}
                        title="Copy Phone Number ID"
                      />
                    </div>
                  </div>

                  <div>
                    <div className="text-xs font-medium text-gray-500">
                      {translator.translateText("Access Token")}
                    </div>
                    <div className="mt-1.5">
                      <HiddenText text={accessToken} isCopyable={true} />
                    </div>
                  </div>

                  <div>
                    <div className="text-xs font-medium text-gray-500">
                      {translator.translateText("Delivery Webhooks")}
                    </div>
                    <div className="mt-1.5 text-sm text-gray-900">
                      {isWebhookComplete
                        ? translator.translateText("Configured")
                        : isWebhookIncomplete
                          ? translator.translateText("Incomplete")
                          : translator.translateText(
                              "Not configured (optional)",
                            )}
                    </div>
                  </div>
                </div>
              </div>
            ) : (
              <div>
                <div className="mb-5 grid grid-cols-1 gap-4 rounded-lg border border-gray-200 bg-gray-50 p-4 sm:grid-cols-3">
                  <div className="flex items-start gap-3">
                    <span className={STEP_BADGE_CLASS_NAME} aria-hidden="true">
                      {translator.formatNumber(1)}
                    </span>
                    <div className="min-w-0">
                      <p className="text-sm font-medium text-gray-900">
                        {translator.translateText("Create a system user")}
                      </p>
                      <p className="mt-0.5 text-xs text-gray-600">
                        <TranslatedSentence
                          template="Open {{metaManager}}, assign an Admin system user to your WhatsApp account, and generate a permanent token."
                          slots={{
                            metaManager: (
                              <a
                                href={META_BUSINESS_MANAGER_URL}
                                target="_blank"
                                rel="noopener noreferrer"
                                className="font-medium text-indigo-600 underline hover:text-indigo-500"
                              >
                                {translator.translateText(
                                  "Meta Business Manager",
                                )}
                              </a>
                            ),
                          }}
                        />
                      </p>
                    </div>
                  </div>

                  <div className="flex items-start gap-3">
                    <span className={STEP_BADGE_CLASS_NAME} aria-hidden="true">
                      {translator.formatNumber(2)}
                    </span>
                    <div className="min-w-0">
                      <p className="text-sm font-medium text-gray-900">
                        {translator.translateText("Copy two credentials")}
                      </p>
                      <p className="mt-0.5 text-xs text-gray-600">
                        {translator.translateText(
                          "Grab the permanent Access Token and numeric Phone Number ID. Webhooks and other IDs are optional.",
                        )}
                      </p>
                    </div>
                  </div>

                  <div className="flex items-start gap-3">
                    <span className={STEP_BADGE_CLASS_NAME} aria-hidden="true">
                      {translator.formatNumber(3)}
                    </span>
                    <div className="min-w-0">
                      <p className="text-sm font-medium text-gray-900">
                        {translator.translateText(
                          "Connect and approve templates",
                        )}
                      </p>
                      <p className="mt-0.5 text-xs text-gray-600">
                        {translator.translateText(
                          "OneUptime verifies your credentials with Meta immediately, then approve the message templates below.",
                        )}
                      </p>
                    </div>
                  </div>
                </div>

                {hasPartialCredentials ? (
                  <Alert
                    type={AlertType.WARNING}
                    strongTitle="WhatsApp setup is incomplete."
                    title={
                      accessToken
                        ? "Access Token is saved, but Phone Number ID is missing. Enter your Phone Number ID below to finish connecting."
                        : "Phone Number ID is saved, but Access Token is missing. Enter your Access Token below to finish connecting."
                    }
                    className="mb-4"
                  />
                ) : null}

                <form
                  onSubmit={(event: React.FormEvent<HTMLFormElement>) => {
                    event.preventDefault();
                    void handleQuickConnect();
                  }}
                >
                  <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
                    <div className="flex flex-col">
                      <label
                        htmlFor="whatsapp-quick-access-token"
                        className="block text-sm font-medium text-gray-700"
                      >
                        {translator.translateText("Access Token")}
                      </label>
                      <p className="mt-0.5 text-xs text-gray-500">
                        {translator.translateText(
                          "Permanent System User token from Meta Business Manager.",
                        )}
                      </p>
                      <div className="mt-auto pt-1.5">
                        <Input
                          id="whatsapp-quick-access-token"
                          type={InputType.PASSWORD}
                          showPasswordToggle={true}
                          readsLeftToRight={true}
                          disableSpellCheck={true}
                          outerDivClassName="relative rounded-md shadow-sm w-full"
                          placeholder="EAAG..."
                          value={quickAccessToken}
                          onChange={(value: string) => {
                            setQuickAccessToken(value);
                            if (quickConnectError) {
                              setQuickConnectError("");
                            }
                          }}
                          dataTestId="whatsapp-quick-token-input"
                        />
                      </div>
                    </div>

                    <div className="flex flex-col">
                      <label
                        htmlFor="whatsapp-quick-phone-number-id"
                        className="block text-sm font-medium text-gray-700"
                      >
                        {translator.translateText("Phone Number ID")}
                      </label>
                      <p className="mt-0.5 text-xs text-gray-500">
                        {translator.translateText(
                          "Numeric ID of your WhatsApp Business sender number.",
                        )}
                      </p>
                      <div className="mt-auto pt-1.5">
                        <Input
                          id="whatsapp-quick-phone-number-id"
                          type={InputType.TEXT}
                          readsLeftToRight={true}
                          disableSpellCheck={true}
                          outerDivClassName="relative rounded-md shadow-sm w-full"
                          placeholder="123456789012345"
                          value={quickPhoneNumberId}
                          onChange={(value: string) => {
                            setQuickPhoneNumberId(value);
                            if (quickConnectError) {
                              setQuickConnectError("");
                            }
                          }}
                          dataTestId="whatsapp-quick-phone-id-input"
                        />
                      </div>
                    </div>
                  </div>

                  {quickConnectError ? (
                    <Alert
                      type={AlertType.DANGER}
                      title={quickConnectError}
                      className="mt-4"
                    />
                  ) : null}

                  <div className="mt-4 flex flex-wrap items-center gap-4">
                    <Button
                      title="Connect WhatsApp"
                      buttonStyle={ButtonStyleType.PRIMARY}
                      icon={IconProp.CheckCircle}
                      isLoading={isConnecting}
                      onClick={() => {
                        void handleQuickConnect();
                      }}
                      dataTestId="whatsapp-connect-button"
                    />
                    <span className="text-xs text-gray-500">
                      <TranslatedSentence
                        template="Offline server or custom setup? {{action}}"
                        slots={{
                          action: (
                            <Button
                              title="Save credentials without verifying"
                              buttonStyle={ButtonStyleType.LINK}
                              buttonSize={ButtonSize.Small}
                              className="!px-0 !py-0 align-baseline"
                              onClick={() => {
                                setEditConfigError("");
                                setShowEditConfigModal(true);
                              }}
                              dataTestId="whatsapp-manual-entry-button"
                            />
                          ),
                        }}
                      />
                    </span>
                  </div>
                </form>
              </div>
            )}
          </Card>
        </div>

        {/* 2. Message Templates: essential 2 templates right up front + searchable modal for all 50. */}
        <div data-testid="whatsapp-templates-card">
          <Card
            title="Message Templates"
            description="Meta requires every WhatsApp notification to match an approved template in WhatsApp Manager."
            buttons={templateCardButtons}
          >
            <div className="space-y-4">
              {templatesStatusError ? (
                <Alert type={AlertType.DANGER} title={templatesStatusError} />
              ) : null}

              {templatesStatus ? (
                <div
                  className="flex flex-wrap items-center gap-2 rounded-lg border border-gray-200 bg-gray-50 px-3.5 py-2.5"
                  data-testid="whatsapp-templates-status-summary"
                >
                  <Pill
                    text={
                      translator.translateTemplate("{{count}} Approved", {
                        count: translator.formatNumber(
                          templatesStatus.approvedCount,
                        ),
                      }) || ""
                    }
                    isUserContent={true}
                    tone={
                      templatesStatus.approvedCount > 0
                        ? PillTone.Success
                        : PillTone.Neutral
                    }
                  />
                  {templatesStatus.pendingCount > 0 ? (
                    <Pill
                      text={
                        translator.translateTemplate("{{count}} Pending", {
                          count: translator.formatNumber(
                            templatesStatus.pendingCount,
                          ),
                        }) || ""
                      }
                      isUserContent={true}
                      tone={PillTone.Warning}
                    />
                  ) : null}
                  {templatesStatus.missingCount > 0 ? (
                    <Pill
                      text={
                        translator.translateTemplate("{{count}} Missing", {
                          count: translator.formatNumber(
                            templatesStatus.missingCount,
                          ),
                        }) || ""
                      }
                      isUserContent={true}
                      tone={PillTone.Warning}
                    />
                  ) : null}
                  {templatesStatus.rejectedCount > 0 ? (
                    <Pill
                      text={
                        translator.translateTemplate("{{count}} Rejected", {
                          count: translator.formatNumber(
                            templatesStatus.rejectedCount,
                          ),
                        }) || ""
                      }
                      isUserContent={true}
                      tone={PillTone.Danger}
                    />
                  ) : null}
                </div>
              ) : null}

              <div>
                <div className="mb-2 text-xs font-medium uppercase tracking-wide text-gray-500">
                  {translator.translateText("Start with these two templates")}
                </div>
                <div className="divide-y divide-gray-200 rounded-lg border border-gray-200">
                  {essentialTemplates.map(
                    (entry: WhatsAppTemplateCatalogEntry): ReactElement => {
                      const statusItem:
                        | WhatsAppTemplateStatusEntry
                        | undefined = statusByTemplateId.get(entry.templateId);
                      const isTestTemplate: boolean =
                        entry.templateId ===
                        WhatsAppTemplateIds.TestNotification;

                      return (
                        <div
                          key={entry.templateId}
                          className="space-y-2 p-3.5"
                          data-testid={`whatsapp-essential-${entry.templateId}`}
                        >
                          <div className="flex flex-wrap items-center justify-between gap-2">
                            <div className="flex flex-wrap items-center gap-2">
                              <code
                                dir="ltr"
                                className="rounded bg-gray-100 px-1.5 py-0.5 font-mono text-xs font-medium text-gray-900"
                              >
                                {entry.templateId}
                              </code>
                              <CopyTextButton
                                textToBeCopied={entry.templateId}
                                size="xs"
                                variant="ghost"
                                iconOnly={true}
                                title="Copy template name"
                              />
                              <Pill
                                text={entry.language}
                                isUserContent={true}
                                tone={PillTone.Neutral}
                                isDotHidden={true}
                              />
                              {entry.isAuthentication ? (
                                <Pill
                                  text="Authentication"
                                  tone={PillTone.Info}
                                  isDotHidden={true}
                                />
                              ) : null}
                              {renderTemplateApprovalPill(
                                statusItem?.status,
                                `whatsapp-essential-status-${entry.templateId}`,
                              )}
                            </div>

                            <span className="text-xs text-gray-500">
                              {isTestTemplate
                                ? translator.translateText(
                                    "Used by Send Test Message",
                                  )
                                : translator.translateText(
                                    "Used to verify user WhatsApp numbers",
                                  )}
                            </span>
                          </div>

                          <div className="flex items-start gap-2 rounded-md border border-gray-200 bg-gray-50 px-3 py-2">
                            <p
                              dir="ltr"
                              className="min-w-0 flex-1 break-words font-mono text-xs text-gray-800"
                            >
                              {entry.body}
                            </p>
                            <CopyTextButton
                              textToBeCopied={entry.body}
                              size="xs"
                              variant="soft"
                              title="Copy template body"
                            />
                          </div>
                        </div>
                      );
                    },
                  )}
                </div>
              </div>

              <div className="flex flex-wrap items-center justify-between gap-2 text-xs text-gray-500">
                <span>
                  {translator.translateTemplate(
                    "{{total}} templates total: {{essential}} essential, {{onCall}} on-call pages, {{owner}} owner updates.",
                    {
                      total: translator.formatNumber(templateCatalog.length),
                      essential: translator.formatNumber(
                        essentialTemplates.length,
                      ),
                      onCall: translator.formatNumber(onCallTemplateCount),
                      owner: translator.formatNumber(ownerTemplateCount),
                    },
                  )}
                </span>
                <Link
                  to={META_TEMPLATES_MANAGER_URL}
                  openInNewTab={true}
                  className="inline-flex items-center gap-1 font-medium text-indigo-600 hover:text-indigo-700 hover:underline"
                >
                  <span>
                    {translator.translateText("Open Meta WhatsApp Manager")}
                  </span>
                  <Icon icon={IconProp.ExternalLink} className="h-3.5 w-3.5" />
                </Link>
              </div>
            </div>
          </Card>
        </div>

        {/* 3. Send Test Message: compact placeholder until connected; clean inline form once connected. */}
        <div data-testid="whatsapp-test-card">
          <Card
            title="Send Test Message"
            description={
              isConfigured
                ? "Send the oneuptime_test_notification template to confirm your Meta WhatsApp setup works."
                : "Connect Meta WhatsApp above before sending a test message."
            }
          >
            {isConfigured ? (
              <div>
                {testSuccess ? (
                  <Alert
                    type={AlertType.SUCCESS}
                    title={<span>{testSuccess}</span>}
                    className="mb-4"
                  />
                ) : null}

                <form
                  onSubmit={(event: React.FormEvent<HTMLFormElement>) => {
                    event.preventDefault();
                    void handleSendTest();
                  }}
                >
                  <label
                    htmlFor="whatsapp-test-phone"
                    className="block text-sm font-medium text-gray-700"
                  >
                    {translator.translateText("Recipient WhatsApp Number")}
                  </label>
                  <div className="mt-2 flex flex-col gap-3 sm:flex-row sm:items-start">
                    <div className="min-w-0 flex-1">
                      <Input
                        id="whatsapp-test-phone"
                        type={InputType.TEXT}
                        readsLeftToRight={true}
                        disableSpellCheck={true}
                        outerDivClassName="relative rounded-md shadow-sm w-full"
                        placeholder="+11234567890"
                        value={testPhoneNumber}
                        onChange={(value: string) => {
                          setTestPhoneNumber(value);
                          if (testError) {
                            setTestError("");
                          }
                        }}
                        error={testError || undefined}
                        dataTestId="whatsapp-test-phone-input"
                      />
                    </div>
                    <Button
                      title="Send Test Message"
                      buttonStyle={ButtonStyleType.PRIMARY}
                      icon={IconProp.PaperAirplane}
                      isLoading={isSendingTest}
                      onClick={() => {
                        void handleSendTest();
                      }}
                      dataTestId="whatsapp-send-test-button"
                    />
                  </div>
                  <p className="mt-2 text-xs text-gray-500">
                    <TranslatedSentence
                      template="Enter the full international phone number including country code. Make sure {{template}} is approved in Meta before testing."
                      slots={{
                        template: (
                          <code
                            dir="ltr"
                            className="rounded bg-gray-100 px-1 py-0.5 font-mono text-xs text-gray-800"
                          >
                            {WhatsAppTemplateIds.TestNotification}
                          </code>
                        ),
                      }}
                    />
                  </p>
                </form>
              </div>
            ) : undefined}
          </Card>
        </div>

        {/* 4. Concise two-step checklist for project enablement and team member verification. */}
        <div data-testid="whatsapp-next-steps-card">
          <Card
            title="Enable WhatsApp for Your Projects"
            description="After connecting Meta WhatsApp, turn WhatsApp on per project so team members can add and verify their numbers."
            rightElement={
              <Link
                to={WHATSAPP_DOCS_URL}
                openInNewTab={true}
                className="inline-flex items-center gap-1.5 text-sm font-medium text-indigo-600 hover:text-indigo-700 hover:underline"
              >
                <span>{translator.translateText("Full documentation")}</span>
                <Icon icon={IconProp.ExternalLink} className="h-3.5 w-3.5" />
              </Link>
            }
          >
            <div className="divide-y divide-gray-200">
              <div className="flex items-start gap-3 pb-3.5">
                <span className={STEP_BADGE_CLASS_NAME} aria-hidden="true">
                  {translator.formatNumber(1)}
                </span>
                <div className="min-w-0">
                  <p className="text-sm font-medium text-gray-900">
                    {translator.translateText(
                      "Turn WhatsApp on in each project",
                    )}
                  </p>
                  <p className="mt-0.5 text-sm text-gray-600">
                    {translator.translateText(
                      "A Project Owner, Billing Admin or someone with Manage Billing turns WhatsApp on in Project Settings → Notifications → Notification Channels. It starts off in every project, and until it is on nobody in the project can add a WhatsApp number.",
                    )}
                  </p>
                </div>
              </div>

              <div className="flex items-start gap-3 pt-3.5">
                <span className={STEP_BADGE_CLASS_NAME} aria-hidden="true">
                  {translator.formatNumber(2)}
                </span>
                <div className="min-w-0">
                  <p className="text-sm font-medium text-gray-900">
                    {translator.translateText(
                      "Team members verify their WhatsApp numbers",
                    )}
                  </p>
                  <p className="mt-0.5 text-sm text-gray-600">
                    {translator.translateText(
                      "Users open User Settings → Notification Methods → WhatsApp to add their number and enter the 6-digit verification code, then pick events under User Settings → Notification Settings.",
                    )}
                  </p>
                </div>
              </div>
            </div>
          </Card>
        </div>

        {/* 5. Optional Delivery Status Webhook & Meta Account/App IDs folded under More settings. */}
        <AdvancedPageSection
          dataTestId="whatsapp-more-settings"
          description="Optional delivery status webhooks and Meta account IDs for template status checks."
          items={[
            foldedSectionItem("Delivery Status Webhook", {
              isSet: isWebhookComplete || isWebhookIncomplete,
              value: isWebhookComplete ? "Configured" : "Incomplete",
              translateValue: true,
            }),
            foldedSectionItem("Meta Account IDs", {
              isSet: hasBusinessAccountId || hasAppId,
              value: "Configured",
              translateValue: true,
            }),
          ]}
        >
          <Card
            id="delivery-status-webhook"
            title="Delivery Status Webhook"
            description="Optional. Receive Delivered, Read, and Failed updates from Meta in WhatsApp logs and on-call timelines."
            buttons={[
              {
                title: hasWebhookVerifyToken
                  ? "Rotate Verify Token"
                  : "Generate Verify Token",
                icon: IconProp.Refresh,
                buttonStyle: ButtonStyleType.NORMAL,
                isLoading: isGeneratingVerifyToken,
                onClick: () => {
                  void handleGenerateVerifyToken();
                },
              },
              {
                title: "Edit Webhook Settings",
                icon: IconProp.Edit,
                buttonStyle: ButtonStyleType.OUTLINE,
                onClick: () => {
                  setEditWebhookError("");
                  setShowEditWebhookModal(true);
                },
              },
            ]}
          >
            <div className="space-y-4" data-testid="whatsapp-webhook-panel">
              {isWebhookIncomplete ? (
                <Alert
                  type={AlertType.WARNING}
                  strongTitle="Both Webhook Verify Token and App Secret are required."
                  title="Meta checks the Verify Token when subscribing and signs every delivery status request with your App Secret."
                />
              ) : null}

              {webhookActionError ? (
                <Alert type={AlertType.DANGER} title={webhookActionError} />
              ) : null}

              <div>
                <div className="text-sm font-medium text-gray-900">
                  {translator.translateText("Webhook Callback URL")}
                </div>
                <p className="mt-0.5 text-xs text-gray-500">
                  {translator.translateText(
                    "Paste this HTTPS endpoint into Meta for Developers under WhatsApp → Configuration → Webhooks and subscribe to the messages field.",
                  )}
                </p>
                <div className="mt-2 flex items-center gap-2 rounded-lg border border-gray-200 bg-gray-50 px-3 py-2">
                  <code
                    dir="ltr"
                    className="min-w-0 flex-1 break-all font-mono text-xs text-gray-800"
                    data-testid="whatsapp-webhook-url"
                  >
                    {WHATSAPP_WEBHOOK_URL}
                  </code>
                  <CopyTextButton
                    textToBeCopied={WHATSAPP_WEBHOOK_URL}
                    size="sm"
                    variant="soft"
                  />
                </div>
              </div>

              <div className="grid grid-cols-1 gap-5 border-t border-gray-200 pt-4 sm:grid-cols-2">
                <div>
                  <div className="text-xs font-medium text-gray-500">
                    {translator.translateText("Webhook Verify Token")}
                  </div>
                  <div className="mt-1.5">
                    {hasWebhookVerifyToken ? (
                      <HiddenText text={webhookVerifyToken} isCopyable={true} />
                    ) : (
                      <span className="text-sm text-gray-500">
                        {t("common.notConfigured")}
                      </span>
                    )}
                  </div>
                </div>

                <div>
                  <div className="text-xs font-medium text-gray-500">
                    {translator.translateText("App Secret")}
                  </div>
                  <div className="mt-1.5">
                    {hasAppSecret ? (
                      <HiddenText text={appSecret} isCopyable={true} />
                    ) : (
                      <span className="text-sm text-gray-500">
                        {t("common.notConfigured")}
                      </span>
                    )}
                  </div>
                </div>
              </div>
            </div>
          </Card>

          <Card
            id="meta-account-ids"
            title="Meta Account IDs"
            description="Optional Meta identifiers. Add your Business Account ID to check live template approval status from this page."
            buttons={[
              {
                title: "Edit Meta IDs",
                icon: IconProp.Edit,
                buttonStyle: ButtonStyleType.OUTLINE,
                onClick: () => {
                  setEditMetaIdsError("");
                  setCheckTemplatesAfterMetaIdsSave(false);
                  setShowEditMetaIdsModal(true);
                },
              },
            ]}
          >
            <div
              className="grid grid-cols-1 gap-5 sm:grid-cols-2"
              data-testid="whatsapp-meta-ids-panel"
            >
              <div>
                <div className="text-xs font-medium text-gray-500">
                  {translator.translateText("Business Account ID")}
                </div>
                <div className="mt-1.5 flex items-center gap-1.5 text-sm font-medium text-gray-900">
                  {hasBusinessAccountId ? (
                    <>
                      <span
                        dir="ltr"
                        className="font-mono text-sm"
                        data-testid="whatsapp-business-account-id-value"
                      >
                        {businessAccountId}
                      </span>
                      <CopyTextButton
                        textToBeCopied={businessAccountId}
                        size="xs"
                        variant="ghost"
                        iconOnly={true}
                        title="Copy Business Account ID"
                      />
                    </>
                  ) : (
                    <EmptyValue />
                  )}
                </div>
              </div>

              <div>
                <div className="text-xs font-medium text-gray-500">
                  {translator.translateText("App ID")}
                </div>
                <div className="mt-1.5 flex items-center gap-1.5 text-sm font-medium text-gray-900">
                  {hasAppId ? (
                    <>
                      <span
                        dir="ltr"
                        className="font-mono text-sm"
                        data-testid="whatsapp-app-id-value"
                      >
                        {appId}
                      </span>
                      <CopyTextButton
                        textToBeCopied={appId}
                        size="xs"
                        variant="ghost"
                        iconOnly={true}
                        title="Copy App ID"
                      />
                    </>
                  ) : (
                    <EmptyValue />
                  )}
                </div>
              </div>
            </div>
          </Card>
        </AdvancedPageSection>
      </>
    );
  };

  return (
    <Page
      title={t("pages.settings.title")}
      isTitleTranslated={true}
      breadcrumbLinks={[
        {
          title: t("breadcrumbs.adminDashboard"),
          isTitleTranslated: true,
          to: RouteUtil.populateRouteParams(RouteMap[PageMap.HOME] as Route),
        },
        {
          title: t("breadcrumbs.settings"),
          isTitleTranslated: true,
          to: RouteUtil.populateRouteParams(
            RouteMap[PageMap.SETTINGS] as Route,
          ),
        },
        {
          title: t("breadcrumbs.whatsapp"),
          isTitleTranslated: true,
          to: RouteUtil.populateRouteParams(
            RouteMap[PageMap.SETTINGS_WHATSAPP] as Route,
          ),
        },
      ]}
      sideMenu={<DashboardSideMenu />}
    >
      {/* Whether its messages go out, and why not (#12951). */}
      <ServerMessagingChannelStatusCard
        channel={ServerExtendedSendingChannel.WhatsApp}
        reloadKey={statusReloadKey}
      />

      {renderPageContent()}

      {/* Full Meta WhatsApp Config Edit Modal: 2 required fields open, 4 optional folded under More fields. Titled like the Edit Credentials button that opens it. */}
      {showEditConfigModal ? (
        <Modal
          title="Edit Credentials"
          description="Save your Meta WhatsApp credentials directly without calling Meta."
          onClose={() => {
            setShowEditConfigModal(false);
          }}
          modalWidth={ModalWidth.Normal}
        >
          <BasicForm
            id="edit-whatsapp-config-form"
            name="Meta WhatsApp Settings"
            isLoading={isSavingConfig}
            error={editConfigError || ""}
            submitButtonText="Save Changes"
            initialValues={{
              metaWhatsAppAccessToken: accessToken,
              metaWhatsAppPhoneNumberId: phoneNumberId,
              metaWhatsAppWebhookVerifyToken: webhookVerifyToken,
              metaWhatsAppAppSecret: appSecret,
              metaWhatsAppBusinessAccountId: businessAccountId,
              metaWhatsAppAppId: appId,
            }}
            fields={[
              {
                field: {
                  metaWhatsAppAccessToken: true,
                },
                title: "Access Token",
                fieldType: FormFieldSchemaType.EncryptedText,
                required: true,
                description:
                  "Long-lived access token generated in the Meta WhatsApp Business Platform.",
                placeholder: "EAAG...",
                customValidation: validateAccessToken,
              },
              {
                field: {
                  metaWhatsAppPhoneNumberId: true,
                },
                title: "Phone Number ID",
                fieldType: FormFieldSchemaType.Text,
                required: true,
                description:
                  "The WhatsApp Business phone number ID associated with your sending number.",
                placeholder: "123456789012345",
                readsLeftToRight: true,
                customValidation: validatePhoneNumberId,
              },
              {
                field: {
                  metaWhatsAppWebhookVerifyToken: true,
                },
                title: "Webhook Verify Token",
                fieldType: FormFieldSchemaType.EncryptedText,
                required: false,
                collapsibleSection: advancedSection,
                description:
                  "Secret token configured in Meta to validate webhook subscription requests.",
                placeholder: "Webhook verify token",
                customValidation: validateOptionalWebhookVerifyToken,
              },
              {
                field: {
                  metaWhatsAppAppSecret: true,
                },
                title: "App Secret",
                fieldType: FormFieldSchemaType.EncryptedText,
                required: false,
                collapsibleSection: advancedSection,
                description:
                  "Optional Facebook App Secret used for webhook signature verification.",
                placeholder: "Facebook App Secret",
                customValidation: validateOptionalAppSecret,
              },
              {
                field: {
                  metaWhatsAppBusinessAccountId: true,
                },
                title: "Business Account ID",
                fieldType: FormFieldSchemaType.Text,
                required: false,
                collapsibleSection: advancedSection,
                description:
                  "Optional Business Account ID that owns the WhatsApp templates.",
                placeholder: "123456789012345",
                readsLeftToRight: true,
                customValidation: validateOptionalNumericId(
                  "metaWhatsAppBusinessAccountId",
                ),
              },
              {
                field: {
                  metaWhatsAppAppId: true,
                },
                title: "App ID",
                fieldType: FormFieldSchemaType.Text,
                required: false,
                collapsibleSection: advancedSection,
                description:
                  "Optional Facebook App ID tied to your WhatsApp integration.",
                placeholder: "987654321098765",
                readsLeftToRight: true,
                customValidation:
                  validateOptionalNumericId("metaWhatsAppAppId"),
              },
            ]}
            onSubmit={async (values: FormValues<GlobalConfig>) => {
              setIsSavingConfig(true);
              setEditConfigError("");

              try {
                await ModelAPI.updateById<GlobalConfig>({
                  modelType: GlobalConfig,
                  id: ObjectID.getZeroObjectID(),
                  data: {
                    metaWhatsAppAccessToken: String(
                      values.metaWhatsAppAccessToken || "",
                    ).trim(),
                    metaWhatsAppPhoneNumberId: String(
                      values.metaWhatsAppPhoneNumberId || "",
                    ).trim(),
                    metaWhatsAppWebhookVerifyToken: String(
                      values.metaWhatsAppWebhookVerifyToken || "",
                    ).trim(),
                    metaWhatsAppAppSecret: String(
                      values.metaWhatsAppAppSecret || "",
                    ).trim(),
                    metaWhatsAppBusinessAccountId: String(
                      values.metaWhatsAppBusinessAccountId || "",
                    ).trim(),
                    metaWhatsAppAppId: String(
                      values.metaWhatsAppAppId || "",
                    ).trim(),
                  },
                });

                setShowEditConfigModal(false);
                setVerifiedIdentity(null);
                await fetchConfig();
                Toast.success(
                  translator.translateText("Meta WhatsApp settings saved.") ||
                    "",
                );
              } catch (err) {
                setEditConfigError(API.getFriendlyMessage(err));
              } finally {
                setIsSavingConfig(false);
              }
            }}
          />
        </Modal>
      ) : (
        <></>
      )}

      {/* Edit Webhook Settings Modal */}
      {showEditWebhookModal ? (
        <Modal
          title="Edit Webhook Settings"
          description="Set the Verify Token and App Secret used for Meta delivery status webhooks."
          onClose={() => {
            setShowEditWebhookModal(false);
          }}
          modalWidth={ModalWidth.Normal}
        >
          <BasicForm
            id="edit-whatsapp-webhook-form"
            name="Meta WhatsApp Webhook Settings"
            isLoading={isSavingWebhook}
            error={editWebhookError || ""}
            submitButtonText="Save Changes"
            initialValues={{
              metaWhatsAppWebhookVerifyToken: webhookVerifyToken,
              metaWhatsAppAppSecret: appSecret,
            }}
            fields={[
              {
                field: {
                  metaWhatsAppWebhookVerifyToken: true,
                },
                title: "Webhook Verify Token",
                fieldType: FormFieldSchemaType.EncryptedText,
                required: false,
                description:
                  "Secret token configured in Meta to validate webhook subscription requests.",
                placeholder: "Webhook verify token",
                customValidation: validateOptionalWebhookVerifyToken,
              },
              {
                field: {
                  metaWhatsAppAppSecret: true,
                },
                title: "App Secret",
                fieldType: FormFieldSchemaType.EncryptedText,
                required: false,
                description:
                  "Facebook App Secret from Meta for Developers → Settings → Basic, used to verify webhook signatures.",
                placeholder: "Facebook App Secret",
                customValidation: validateOptionalAppSecret,
              },
            ]}
            onSubmit={async (values: FormValues<GlobalConfig>) => {
              setIsSavingWebhook(true);
              setEditWebhookError("");

              try {
                await ModelAPI.updateById<GlobalConfig>({
                  modelType: GlobalConfig,
                  id: ObjectID.getZeroObjectID(),
                  data: {
                    metaWhatsAppWebhookVerifyToken: String(
                      values.metaWhatsAppWebhookVerifyToken || "",
                    ).trim(),
                    metaWhatsAppAppSecret: String(
                      values.metaWhatsAppAppSecret || "",
                    ).trim(),
                  },
                });

                setShowEditWebhookModal(false);
                await fetchConfig();
                Toast.success(
                  translator.translateText("Webhook settings saved.") || "",
                );
              } catch (err) {
                setEditWebhookError(API.getFriendlyMessage(err));
              } finally {
                setIsSavingWebhook(false);
              }
            }}
          />
        </Modal>
      ) : (
        <></>
      )}

      {/* Edit Meta Account & App IDs Modal */}
      {showEditMetaIdsModal ? (
        <Modal
          title="Edit Meta IDs"
          description="Add your WhatsApp Business Account ID to check live template approval status with Meta."
          onClose={() => {
            setShowEditMetaIdsModal(false);
            setCheckTemplatesAfterMetaIdsSave(false);
          }}
          modalWidth={ModalWidth.Normal}
        >
          <BasicForm
            id="edit-whatsapp-meta-ids-form"
            name="Meta WhatsApp Account IDs"
            isLoading={isSavingMetaIds}
            error={editMetaIdsError || ""}
            submitButtonText="Save Changes"
            initialValues={{
              metaWhatsAppBusinessAccountId: businessAccountId,
              metaWhatsAppAppId: appId,
            }}
            fields={[
              {
                field: {
                  metaWhatsAppBusinessAccountId: true,
                },
                title: "Business Account ID",
                fieldType: FormFieldSchemaType.Text,
                required: false,
                description:
                  "WhatsApp Business Account ID (WABA ID) that owns your message templates.",
                placeholder: "123456789012345",
                readsLeftToRight: true,
                customValidation: validateOptionalNumericId(
                  "metaWhatsAppBusinessAccountId",
                ),
              },
              {
                field: {
                  metaWhatsAppAppId: true,
                },
                title: "App ID",
                fieldType: FormFieldSchemaType.Text,
                required: false,
                description:
                  "Optional Facebook App ID tied to your WhatsApp integration.",
                placeholder: "987654321098765",
                readsLeftToRight: true,
                customValidation:
                  validateOptionalNumericId("metaWhatsAppAppId"),
              },
            ]}
            onSubmit={async (values: FormValues<GlobalConfig>) => {
              setIsSavingMetaIds(true);
              setEditMetaIdsError("");

              try {
                const nextBusinessAccountId: string = String(
                  values.metaWhatsAppBusinessAccountId || "",
                ).trim();

                await ModelAPI.updateById<GlobalConfig>({
                  modelType: GlobalConfig,
                  id: ObjectID.getZeroObjectID(),
                  data: {
                    metaWhatsAppBusinessAccountId: nextBusinessAccountId,
                    metaWhatsAppAppId: String(
                      values.metaWhatsAppAppId || "",
                    ).trim(),
                  },
                });

                const shouldCheckTemplates: boolean =
                  checkTemplatesAfterMetaIdsSave &&
                  Boolean(nextBusinessAccountId);

                setShowEditMetaIdsModal(false);
                setCheckTemplatesAfterMetaIdsSave(false);
                await fetchConfig();
                Toast.success(
                  translator.translateText("Meta account IDs saved.") || "",
                );

                if (shouldCheckTemplates) {
                  void handleCheckTemplatesStatus(nextBusinessAccountId);
                }
              } catch (err) {
                setEditMetaIdsError(API.getFriendlyMessage(err));
              } finally {
                setIsSavingMetaIds(false);
              }
            }}
          />
        </Modal>
      ) : (
        <></>
      )}

      {/* Searchable, copyable Message Templates modal */}
      {showTemplatesModal ? (
        <WhatsAppTemplatesModal
          templatesStatus={templatesStatus}
          onClose={() => {
            setShowTemplatesModal(false);
          }}
        />
      ) : (
        <></>
      )}

      {/* Setup Guide Modal (opened on demand via Setup Guide button) */}
      {showSetupGuideModal ? (
        <Modal
          title={t("pages.settings.whatsapp.setupCardTitle")}
          isTitleTranslated={true}
          description={
            <span>{t("pages.settings.whatsapp.setupCardDescription")}</span>
          }
          onClose={() => {
            setShowSetupGuideModal(false);
          }}
          modalWidth={ModalWidth.Medium}
          closeButtonText="Close"
          leftFooterElement={docsFooterLink}
          isInitialFocusOnDialog={true}
        >
          <MarkdownViewer
            text={whatsappSetupMarkdown}
            readingDirection={getReadingDirection(translator.language)}
          />
        </Modal>
      ) : (
        <></>
      )}
    </Page>
  );
};

export default SettingsWhatsApp;
