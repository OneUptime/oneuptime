import UserMiddleware from "../Middleware/UserAuthorization";
import PublicDashboardRateLimit, {
  PublicDashboardRateLimitBucket,
} from "../Middleware/PublicDashboardRateLimit";
import PublicMessageRateLimit, {
  PublicMessageChannel,
  PublicMessageContact,
  PublicMessageKind,
  PublicMessageSendPermit,
} from "../Utils/RateLimit/PublicMessageRateLimit";
import AcmeChallengeService from "../Services/AcmeChallengeService";
import IncidentEpisodeService from "../Services/IncidentEpisodeService";
import IncidentEpisodeMemberService from "../Services/IncidentEpisodeMemberService";
import IncidentEpisodePublicNoteService from "../Services/IncidentEpisodePublicNoteService";
import IncidentEpisodeStateTimelineService from "../Services/IncidentEpisodeStateTimelineService";
import IncidentPublicNoteService from "../Services/IncidentPublicNoteService";
import IncidentStateService from "../Services/IncidentStateService";
import IncidentStateTimelineService from "../Services/IncidentStateTimelineService";
import MonitorGroupService from "../Services/MonitorGroupService";
import MonitorStatusService from "../Services/MonitorStatusService";
import ScheduledMaintenancePublicNoteService from "../Services/ScheduledMaintenancePublicNoteService";
import ScheduledMaintenanceService from "../Services/ScheduledMaintenanceService";
import ScheduledMaintenanceStateService from "../Services/ScheduledMaintenanceStateService";
import ScheduledMaintenanceStateTimelineService from "../Services/ScheduledMaintenanceStateTimelineService";
import StatusPageAnnouncementService from "../Services/StatusPageAnnouncementService";
import StatusPageDomainService from "../Services/StatusPageDomainService";
import CustomDomainServerReadiness from "../Utils/CustomDomain/CustomDomainServerReadiness";
import { LARGE_REQUEST_BODY_BYTES } from "../Utils/RequestBodyLimit";
import { stopReadingRequestBody } from "../Utils/RequestBodyRefusal";
import StatusPageFooterLinkService from "../Services/StatusPageFooterLinkService";
import StatusPageGroupService from "../Services/StatusPageGroupService";
import StatusPageHeaderLinkService from "../Services/StatusPageHeaderLinkService";
import StatusPageHistoryChartBarColorRuleService from "../Services/StatusPageHistoryChartBarColorRuleService";
import StatusPageResourceService from "../Services/StatusPageResourceService";
import StatusPageService, {
  Service as StatusPageServiceType,
} from "../Services/StatusPageService";
import { MergedDowntimeTotals } from "../Services/MonitorStatusTimelineService";
import {
  MonitorGroupUptimeDailyAggregate,
  UptimeDailyAggregate,
} from "../../Types/StatusPage/UptimeDailyAggregate";
import UptimeDailyAggregateUtil, {
  DEFAULT_UPTIME_AGGREGATE_TIMEZONE,
} from "../../Utils/StatusPage/UptimeDailyAggregateUtil";
import MonitorGroupUptimeDailyAggregateUtil from "../../Utils/StatusPage/MonitorGroupUptimeDailyAggregateUtil";
import StatusPageUptimeTimezone from "../../Utils/StatusPage/StatusPageUptimeTimezone";
import StatusPageOverviewTimelines from "../../Utils/StatusPage/StatusPageOverviewTimelines";
import MonitorGroupMergedDowntimeUtil from "../../Utils/StatusPage/MonitorGroupMergedDowntimeUtil";
import StatusPageSsoService from "../Services/StatusPageSsoService";
import StatusPageOidcService from "../Services/StatusPageOidcService";
import StatusPageSubscriberService, {
  CONFIRMATION_LINK_EXPIRED_MESSAGE,
  ONE_CONTACT_PER_SIGN_UP_MESSAGE,
  SMS_SIGN_UP_UNAVAILABLE_MESSAGE,
  SubscriptionConfirmationOutcome,
} from "../Services/StatusPageSubscriberService";
import Query from "../Types/Database/Query";
import QueryHelper from "../Types/Database/QueryHelper";
import Select from "../Types/Database/Select";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../Utils/Express";
import logger, { getLogAttributesFromRequest } from "../Utils/Logger";
import {
  SEARCH_ENGINE_INDEXING_FLAG_NAME,
  isSearchEngineIndexingEnabled,
} from "../../Types/StatusPage/SearchEngineIndexing";
import {
  parseStatusPageTheme,
  STATUS_PAGE_THEME_COLUMN,
} from "../../Types/StatusPage/StatusPageTheme";
import {
  parseStatusPageVisualTheme,
  STATUS_PAGE_VISUAL_THEME_COLUMN,
} from "../../Types/StatusPage/StatusPageVisualTheme";
import PublicCacheHeaders from "../Utils/PublicCacheHeaders";
import Response, {
  CachedJsonResponseOptions,
  PreEncodedJsonPayload,
} from "../Utils/Response";
import StatusPageRssFeed, {
  StatusPageRssShownLists,
} from "../Utils/StatusPage/StatusPageRssFeed";
import { StatusPageApiRoute } from "../../ServiceRoute";
import { createHash } from "crypto";
import StatusPageSubscriberWebhookUtil from "../Utils/StatusPageSubscriberWebhook";
import BaseAPI from "./BaseAPI";
import CommonAPI from "./CommonAPI";
import TestSendAccess from "./TestSendAccess";
import BaseModel from "../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import ArrayUtil from "../../Utils/Array";
import DatabaseCommonInteractionProps from "../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import SortOrder from "../../Types/BaseDatabase/SortOrder";
import SubscriberContactSql from "../Utils/StatusPage/SubscriberContactSql";
import { getStatusPageCustomCodeClasses } from "../Utils/StatusPage/StatusPageCustomCodeClasses";
import { isPoweredByOneUptimeHidden } from "../Utils/StatusPage/StatusPagePoweredBy";
import { LIMIT_PER_PROJECT } from "../../Types/Database/LimitMax";
import OneUptimeDate from "../../Types/Date";
import Dictionary from "../../Types/Dictionary";
import Email from "../../Types/Email";
import BadDataException from "../../Types/Exception/BadDataException";
import {
  isSameEmailAddress,
  SubscriberRestrictionMessages,
} from "../../Types/StatusPage/SubscriberRestrictions";
import NotAuthenticatedException from "../../Types/Exception/NotAuthenticatedException";
import NotFoundException from "../../Types/Exception/NotFoundException";
import PayloadTooLargeException from "../../Types/Exception/PayloadTooLargeException";
import { JSONArray, JSONObject } from "../../Types/JSON";
import JSONFunctions from "../../Types/JSONFunctions";
import ObjectID from "../../Types/ObjectID";
import Phone from "../../Types/Phone";
import PositiveNumber from "../../Types/PositiveNumber";
import AcmeChallenge from "../../Models/DatabaseModels/AcmeChallenge";
import Incident from "../../Models/DatabaseModels/Incident";
import IncidentEpisode from "../../Models/DatabaseModels/IncidentEpisode";
import IncidentEpisodeMember from "../../Models/DatabaseModels/IncidentEpisodeMember";
import IncidentEpisodePublicNote from "../../Models/DatabaseModels/IncidentEpisodePublicNote";
import IncidentEpisodeStateTimeline from "../../Models/DatabaseModels/IncidentEpisodeStateTimeline";
import IncidentPublicNote from "../../Models/DatabaseModels/IncidentPublicNote";
import IncidentState from "../../Models/DatabaseModels/IncidentState";
import IncidentStateTimeline from "../../Models/DatabaseModels/IncidentStateTimeline";
import Monitor from "../../Models/DatabaseModels/Monitor";
import MonitorGroupResource from "../../Models/DatabaseModels/MonitorGroupResource";
import MonitorStatus from "../../Models/DatabaseModels/MonitorStatus";
import MonitorStatusTimeline from "../../Models/DatabaseModels/MonitorStatusTimeline";
import ScheduledMaintenance from "../../Models/DatabaseModels/ScheduledMaintenance";
import ScheduledMaintenancePublicNote from "../../Models/DatabaseModels/ScheduledMaintenancePublicNote";
import ScheduledMaintenanceState from "../../Models/DatabaseModels/ScheduledMaintenanceState";
import ScheduledMaintenanceStateTimeline from "../../Models/DatabaseModels/ScheduledMaintenanceStateTimeline";
import StatusPage from "../../Models/DatabaseModels/StatusPage";
import StatusPageAnnouncement from "../../Models/DatabaseModels/StatusPageAnnouncement";
import File from "../../Models/DatabaseModels/File";
import StatusPageDomain from "../../Models/DatabaseModels/StatusPageDomain";
import StatusPageFooterLink from "../../Models/DatabaseModels/StatusPageFooterLink";
import StatusPageGroup from "../../Models/DatabaseModels/StatusPageGroup";
import StatusPageHeaderLink from "../../Models/DatabaseModels/StatusPageHeaderLink";
import StatusPageHistoryChartBarColorRule from "../../Models/DatabaseModels/StatusPageHistoryChartBarColorRule";
import StatusPageResource from "../../Models/DatabaseModels/StatusPageResource";
import StatusPageSSO from "../../Models/DatabaseModels/StatusPageSso";
import StatusPageOIDC from "../../Models/DatabaseModels/StatusPageOidc";
import StatusPageSubscriber from "../../Models/DatabaseModels/StatusPageSubscriber";
import StatusPageEventType from "../../Types/StatusPage/StatusPageEventType";
import StatusPageResourceUptimeUtil from "../../Utils/StatusPage/ResourceUptime";
import StatusPageGroupStatusAggregationUtil from "../../Utils/StatusPage/GroupStatusAggregation";
import StatusPageGroupTreeUtil, {
  StatusPageGroupTreeIndex,
} from "../../Utils/StatusPage/GroupTree";
import UptimePrecision from "../../Types/StatusPage/UptimePrecision";
import { Green } from "../../Types/BrandColors";
import UptimeUtil, { UptimeWindow } from "../../Utils/Uptime/UptimeUtil";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import URL from "../../Types/API/URL";
import SMS from "../../Types/SMS/SMS";
import SmsService from "../Services/SmsService";
import ProjectCallSMSConfigService from "../Services/ProjectCallSMSConfigService";
import CallAndSmsProviderResolver from "../../Types/CallAndSMS/CallAndSmsProviderResolver";
import { TwilioMessageKind } from "../../Utils/Project/TwilioAccount";
import MailService from "../Services/MailService";
import EmailTemplateType from "../../Types/Email/EmailTemplateType";
import Hostname from "../../Types/API/Hostname";
import Protocol from "../../Types/API/Protocol";
import DatabaseConfig from "../DatabaseConfig";
import CookieUtil from "../Utils/Cookie";
import ProjectSmtpConfigService from "../Services/ProjectSmtpConfigService";
import ForbiddenException from "../../Types/Exception/ForbiddenException";
import SlackUtil from "../Utils/Workspace/Slack/Slack";
import MicrosoftTeamsUtil from "../Utils/Workspace/MicrosoftTeams/MicrosoftTeams";
import { MASTER_PASSWORD_INVALID_MESSAGE } from "../../Types/StatusPage/MasterPassword";
import { isStatusPageMasterPasswordRequired } from "../../Types/StatusPage/StatusPageAccess";
import { isStatusPageMagicLinkAvailable } from "../../Types/StatusPage/StatusPageMagicLink";
import { getStatusPagePublicName } from "../../Types/StatusPage/StatusPagePublicName";
import StatusPageSubscriberNotificationEventType from "../../Types/StatusPage/StatusPageSubscriberNotificationEventType";
import StatusPageSubscriberNotificationMethod from "../../Types/StatusPage/StatusPageSubscriberNotificationMethod";
import StatusPageSubscriberNotificationTemplate from "../../Models/DatabaseModels/StatusPageSubscriberNotificationTemplate";
import StatusPageSubscriberNotificationTemplateService, {
  Service as StatusPageSubscriberNotificationTemplateServiceClass,
} from "../Services/StatusPageSubscriberNotificationTemplateService";
import {
  canServeStatusPageCustomizations,
  clearStatusPageCustomizationHosts,
} from "../Utils/StatusPageCustomizationAccess";
import FrozenMonitorResources, {
  MONITOR_NOT_MONITORED_YET_SELECT,
  NOT_MONITORED_STATUS_COLOR,
  NOT_MONITORED_STATUS_NAME,
  NOT_MONITORED_YET_STATUS_NAME,
  StartingStatusIds,
} from "../../Utils/StatusPage/FrozenMonitorResources";
import { MONITORING_OFF_SELECT } from "../../Utils/Monitor/MonitoringOff";
import IncidentStatusPageScope from "../Utils/StatusPage/IncidentStatusPageScope";
import StatusPageVisibilityQuery from "../Utils/StatusPage/StatusPageVisibilityQuery";
import StatusPageUptimeFallbackRows from "../Utils/StatusPage/StatusPageUptimeFallbackRows";
import StatusPageEpisodeIncidents, {
  ShownEpisodeOfIncident,
} from "../Utils/StatusPage/StatusPageEpisodeIncidents";
import StatusPageIncidentGrouping, {
  EPISODE_INCIDENT_IDS_KEY,
  EPISODE_INCIDENTS_KEY,
  PART_OF_EPISODES_RESPONSE_KEY,
  StatusPageIncidentListMode,
} from "../../Utils/StatusPage/IncidentGrouping";
import ScheduledMaintenanceStartUtil from "../../Utils/ScheduledMaintenanceStart";
import StatusPageOverviewCache, {
  STATUS_PAGE_OVERVIEW_BASE_FORM,
  SharedForm,
  StatusPageOverviewBase,
  StatusPageUptimeHistoryInputs,
} from "../Utils/StatusPage/StatusPageOverviewCache";
import StatusPageReadCache from "../Utils/StatusPage/StatusPageReadCache";
import StatusPageForms from "../Utils/StatusPage/StatusPageForms";
import FormAPI from "./FormAPI";
import FormRateLimit, {
  FormRateLimitBucket,
  FormRateLimitFormSource,
} from "../Middleware/FormRateLimit";
import resolveClientIp from "../Utils/ClientIp";
import { PublicFormRequest } from "../../Types/Form/FormFollowUp";
import {
  PublicForm,
  PublicFormSubmissionResult,
} from "../../Types/Form/FormPublic";
import {
  STATUS_PAGE_FORMS_API_PREFIX,
  STATUS_PAGE_FORMS_PAGE_NOT_FOUND_MESSAGE,
  StatusPageFormsListResponse,
} from "../../Types/StatusPage/StatusPageForms";
import { FORM_NOT_AVAILABLE_MESSAGE } from "../Services/FormService";
import StatusPageImageCache, {
  StatusPageImage,
  StatusPageImageFile,
  StatusPageImageName,
} from "../Utils/StatusPage/StatusPageImageCache";
import StatusPageAccessRulesUtil, {
  StatusPageAccessRules,
} from "../Utils/StatusPage/StatusPageAccessRules";
import StatusPageSummaryUtil from "../../Types/StatusPage/StatusPageSummary";
import StatusPageSummaryBuilder from "../../Utils/StatusPage/StatusPageSummaryBuilder";
import { StatusPageSubscriberUnsubscribeSource } from "../Utils/StatusPage/StatusPageSubscriberUnsubscribeNotice";
import {
  MANAGE_SUBSCRIPTION_LINK_NOT_VALID_MESSAGE,
  StatusPageSubscriberUnsubscribeDetails,
  StatusPageSubscriberUnsubscribeState,
} from "../../Types/StatusPage/StatusPageSubscriberUnsubscribe";
import StatusPagesListingMonitors, {
  StatusPagesListingMonitorsResult,
} from "../../Types/StatusPage/StatusPagesListingMonitors";
import StatusPagesListingMonitorsBuilder, {
  StatusPagesListingMonitorsRequest,
} from "../Utils/StatusPage/StatusPagesListingMonitorsBuilder";
import FileOwnership from "../Utils/File/FileOwnership";
import StatusPageEmailLogo from "../Utils/StatusPage/StatusPageEmailLogo";
import BlockedProjectStatusPages from "../Utils/StatusPage/BlockedProjectStatusPages";
import { writeDefaultSubscriberSms } from "../../Utils/Sms/SubscriberSms";
import SubscriberLanguage from "../Utils/StatusPage/SubscriberLanguage";
import {
  SubscriberEmailText,
  SubscriberSmsText,
} from "../Utils/StatusPage/SubscriberMessageText";
import { writeInLanguage } from "../Utils/ServerTranslation";
import {
  DEFAULT_READER_LANGUAGE,
  getReaderLanguageFromAcceptLanguage,
} from "../../Types/ReaderLanguage";
import { Translator } from "../../Types/Translator";
import {
  getStatusPageHistoryInDays,
  HISTORY_IN_DAYS_RESPONSE_KEY,
} from "../../Utils/StatusPage/HistoryWindow";
import ServerProductRoutes from "../Utils/ServerProducts/ServerProductRoutes";
import ProductKey from "../../Types/Product/ProductKey";

/*
 * A manage-subscription request is unauthenticated, and one Slack or Microsoft
 * Teams workspace name can match several subscriptions. Cap how many of them a
 * single request sends a link to.
 */
export const MAX_SUBSCRIBERS_PER_MANAGE_SUBSCRIPTION_REQUEST: number = 20;

type EscapeXmlFunction = (text: string) => string;

/*
 * The status badge is hand-built SVG served as image/svg+xml, and SVG is a
 * document - anything interpolated into it is markup, not text. A monitor
 * status named `</text><script>...` would otherwise run on the status page
 * origin for anyone who opens the badge URL directly.
 */
const escapeXml: EscapeXmlFunction = (text: string): string => {
  return text
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&apos;");
};

type ResolveStatusPageIdOrThrowFunction = (
  statusPageIdOrDomain: string,
) => Promise<ObjectID>;

const resolveStatusPageIdOrThrow: ResolveStatusPageIdOrThrowFunction = async (
  statusPageIdOrDomain: string,
): Promise<ObjectID> => {
  /*
   * Delegates to the service resolver so every endpoint shares its
   * custom-domain -> statusPageId cache (one Postgres lookup per domain per
   * TTL instead of one per request).
   */
  const statusPageId: ObjectID | null =
    await StatusPageService.resolveStatusPageIdOrNull(statusPageIdOrDomain);

  if (!statusPageId) {
    throw new NotFoundException("Status Page not found");
  }

  return statusPageId;
};

/*
 * The images a status page shows: its logo (and the one for its dark theme),
 * cover image and favicon, each a File the page points at by id.
 */
const STATUS_PAGE_IMAGES: Array<{
  relation: "logoFile" | "darkThemeLogoFile" | "coverImageFile" | "faviconFile";
  id:
    | "logoFileId"
    | "darkThemeLogoFileId"
    | "coverImageFileId"
    | "faviconFileId";
}> = [
  { relation: "logoFile", id: "logoFileId" },
  { relation: "darkThemeLogoFile", id: "darkThemeLogoFileId" },
  { relation: "coverImageFile", id: "coverImageFileId" },
  { relation: "faviconFile", id: "faviconFileId" },
];

// How a status page image is read for serving: its bytes, and its project.
const SERVED_IMAGE_SELECT: {
  file: true;
  _id: true;
  fileType: true;
  name: true;
  projectId: true;
} = {
  file: true,
  _id: true,
  fileType: true,
  name: true,
  projectId: true,
};

/*
 * How a page's settings (GET /master-page) read its images: whose each is,
 * never the bytes - the app loads them from their ETag-cached routes,
 * /status-page-api/{logo,dark-theme-logo,cover-image,favicon}/:id, so
 * Postgres never sends a large image for the page's settings (#12390).
 */
const SERVED_IMAGE_OWNERSHIP_SELECT: {
  _id: true;
  projectId: true;
} = {
  _id: true,
  projectId: true,
};

/*
 * How long the browser, and a cache in front of OneUptime, keeps a page's
 * answer when the page is open to everyone: 10 seconds in the browser, 15 in
 * a shared cache, and 15 more served stale while the cache fetches it again.
 *
 * Kept and stale together stay under the minute after which a page left open
 * reads its overview again (StatusPageLiveRefreshUtil), so each refresh
 * reaches a copy fetched for it. A cache answers a request with a copy it
 * may still serve stale, and fetches the page behind it - the browser, and
 * the ingress's micro-cache, which updates in the background - so with 60
 * seconds of stale-while-revalidate, a refresh was answered with the copy the
 * refresh before it got: a minute late (#12391). It also bounds how long a
 * shared cache may keep answering for a page made private: 30 seconds.
 */
export const PUBLIC_STATUS_PAGE_CACHE_CONTROL: string =
  "public, max-age=10, s-maxage=15, stale-while-revalidate=15";

export const PUBLIC_STATUS_PAGE_BADGE_CACHE_CONTROL: string =
  "public, max-age=30, s-maxage=60, stale-while-revalidate=120";

export const PUBLIC_STATUS_PAGE_RSS_CACHE_CONTROL: string =
  "public, max-age=15, s-maxage=30, stale-while-revalidate=60";

const PRE_ENCODED_JSON_BY_OBJECT: WeakMap<JSONObject, PreEncodedJsonPayload> =
  new WeakMap<JSONObject, PreEncodedJsonPayload>();

const encodeJsonOnce: (item: JSONObject) => PreEncodedJsonPayload = (
  item: JSONObject,
): PreEncodedJsonPayload => {
  let encoded: PreEncodedJsonPayload | undefined =
    PRE_ENCODED_JSON_BY_OBJECT.get(item);

  if (!encoded) {
    encoded = StatusPageOverviewCache.encodeJsonPayload(item);
    PRE_ENCODED_JSON_BY_OBJECT.set(item, encoded);
  }

  return encoded;
};

const sendPreEncodedStatusPageJson: (
  req: ExpressRequest,
  res: ExpressResponse,
  payload: PreEncodedJsonPayload,
  options?: CachedJsonResponseOptions,
) => void = (
  req: ExpressRequest,
  res: ExpressResponse,
  payload: PreEncodedJsonPayload,
  options?: CachedJsonResponseOptions,
): void => {
  if (typeof Response.sendCachedJsonResponse === "function") {
    Response.sendCachedJsonResponse(req, res, payload, options);
    return;
  }

  // Fallback for tests that replace Response with a minimal mock object.
  if (options?.cacheControl) {
    if (typeof res.setHeader === "function") {
      PublicCacheHeaders.setCacheControl(res, options.cacheControl);
      res.setHeader("ETag", payload.etag);
    }
  } else if (options?.setNoCache) {
    if (typeof Response.setNoCacheHeaders === "function") {
      Response.setNoCacheHeaders(res);
    }
  }

  Response.sendJsonObjectResponse(req, res, payload.jsonObject);
};

const STATUS_PAGE_SVG_BADGE_FORM: SharedForm<{ svg: string; etag: string }> = {
  toJSON: (badge: { svg: string; etag: string }): unknown => {
    return badge;
  },
  fromJSON: (json: unknown): { svg: string; etag: string } => {
    const parsed: { svg?: unknown; etag?: unknown } = (json || {}) as {
      svg?: unknown;
      etag?: unknown;
    };

    if (typeof parsed.svg !== "string" || typeof parsed.etag !== "string") {
      throw new BadDataException("Not a status page badge.");
    }

    return { svg: parsed.svg, etag: parsed.etag };
  },
};

const STATUS_PAGE_RSS_XML_FORM: SharedForm<{ xml: string; etag: string }> = {
  toJSON: (rss: { xml: string; etag: string }): unknown => {
    return rss;
  },
  fromJSON: (json: unknown): { xml: string; etag: string } => {
    const parsed: { xml?: unknown; etag?: unknown } = (json || {}) as {
      xml?: unknown;
      etag?: unknown;
    };

    if (typeof parsed.xml !== "string" || typeof parsed.etag !== "string") {
      throw new BadDataException("Not a status page RSS feed.");
    }

    return { xml: parsed.xml, etag: parsed.etag };
  },
};

// The relation each image a page serves is read through.
type StatusPageImageRelation =
  | "logoFile"
  | "darkThemeLogoFile"
  | "coverImageFile"
  | "faviconFile";

// How each image is read for serving: the file, and the page's project.
const SERVED_IMAGE_SELECTS: Record<
  StatusPageImageRelation,
  Select<StatusPage>
> = {
  faviconFile: { projectId: true, faviconFile: SERVED_IMAGE_SELECT },
  logoFile: { projectId: true, logoFile: SERVED_IMAGE_SELECT },
  darkThemeLogoFile: {
    projectId: true,
    darkThemeLogoFile: SERVED_IMAGE_SELECT,
  },
  coverImageFile: { projectId: true, coverImageFile: SERVED_IMAGE_SELECT },
};

/*
 * A list a status page's tab reads, as it is kept in Redis
 * (StatusPageReadCache): JSON already, as it is sent.
 */
const STATUS_PAGE_LIST_FORM: SharedForm<JSONObject> = {
  toJSON: (list: JSONObject): unknown => {
    return list;
  },
  fromJSON: (json: unknown): JSONObject => {
    if (!json || typeof json !== "object" || Array.isArray(json)) {
      throw new BadDataException("Not a status page list");
    }

    return json as JSONObject;
  },
};

/*
 * What a page's settings or a list takes in memory: the bytes of the JSON it
 * is sent as. Asked once per build, to keep the caches of them within their
 * bytes (StatusPageReadCache).
 */
const jsonBytesOf: (value: JSONObject) => number = (
  value: JSONObject,
): number => {
  return Buffer.byteLength(JSON.stringify(value), "utf8");
};

// The most one page's settings, or one list, is kept at: a bigger one is read every time.
const MAX_KEPT_RESPONSE_BYTES: number = 4 * 1024 * 1024;

/*
 * An item opened by its id - from a subscriber's email, most often, as an
 * incident is posted - is kept with its list, under the item's id. Only an
 * item the page shows is kept: an id nobody has, or one the page does not
 * show, is read every time, so it can never fill the cache.
 */
const itemVariantOf: (itemId: ObjectID | null) => string | undefined = (
  itemId: ObjectID | null,
): string | undefined => {
  return itemId ? `item-${itemId.toString().toLowerCase()}` : undefined;
};

const keepItemsShown: (
  itemId: ObjectID | null,
  listKey: string,
) => ((response: JSONObject) => boolean) | undefined = (
  itemId: ObjectID | null,
  listKey: string,
): ((response: JSONObject) => boolean) | undefined => {
  if (!itemId) {
    return undefined;
  }

  return (response: JSONObject): boolean => {
    const items: unknown = response[listKey];

    return Array.isArray(items) && items.length > 0;
  };
};

/*
 * What a status page shows its reader - a list, or an item of it - and
 * whether the page is open to everyone: only then may a GET of it be kept
 * by a browser or a cache in front of OneUptime (#12391).
 */
type ShownToReader = {
  response: JSONObject;
  isOpenToEveryone: boolean;
};

/*
 * A list a page's tab reads: how it is read, after the reader's access is
 * checked, and - for an item of it - the route parameter naming the item.
 */
type ShownList = {
  itemIdParam?: string | undefined;
  read: (
    statusPageId: ObjectID,
    itemId: ObjectID | null,
    req: ExpressRequest,
  ) => Promise<ShownToReader>;
};

type KeepOwnStatusPageImagesFunction = (statusPage: StatusPage) => void;

/*
 * A status page's images as its public pages may show them: only files of
 * the page's own project (FileOwnership). An image of another project, or
 * of none, is left out as if the page had none - its id too, so the page
 * does not ask for it. The page read must carry its projectId and each
 * image's; neither is sent.
 */
export const keepOwnStatusPageImages: KeepOwnStatusPageImagesFunction = (
  statusPage: StatusPage,
): void => {
  for (const image of STATUS_PAGE_IMAGES) {
    const file: File | undefined = FileOwnership.keepProjectFile(
      statusPage[image.relation],
      statusPage.projectId,
    );

    if (file) {
      delete file.projectId;
      continue;
    }

    delete statusPage[image.relation];
    delete statusPage[image.id];
  }

  delete statusPage.projectId;
};

/*
 * What a page's HTML is rendered with (/seo, readSeoEntry): what /seo
 * sends, whether anyone may read it, and whether the page has custom code -
 * header or footer HTML, or JavaScript - of its own. Where that code is
 * served (its custom domains), its page loads Tailwind's runtime, which
 * styles the classes the code writes, rather than the stylesheet built for
 * OneUptime's own (App/FeatureSet/Frontend/Index.ts, #12407) - unless the
 * stylesheet holds every class the code writes (#12502). So the classes are
 * kept with the flag, never the code itself.
 */
export interface StatusPageSeoEntry {
  seo: JSONObject;
  isOpenToEveryone: boolean;
  hasCustomCode: boolean;
  /*
   * The classes its header and footer HTML write, or null where only the
   * runtime can tell what its code styles (StatusPageCustomCodeClasses).
   */
  customCodeClasses: Array<string> | null;
}

export default class StatusPageAPI extends BaseAPI<
  StatusPage,
  StatusPageServiceType
> {
  /*
   * Post-auth overview responses, kept per resolved statusPageId for a few
   * seconds (StatusPageOverviewCache). The payload is user-independent
   * (authorization is a binary gate checked per-request, before any cache
   * read), so one short-lived snapshot per page per process serves every
   * viewer; a record a page stops showing - made private, hidden, deleted -
   * leaves every process's snapshot at once. See buildOverviewResponse.
   */
  public static clearOverviewResponseCache(): void {
    StatusPageOverviewCache.clear();
    StatusPageReadCache.clearAll();
    StatusPageImageCache.clear();
    clearStatusPageCustomizationHosts();
  }

  /*
   * How long what a page is set up as - its HTML's title and language
   * (/seo), its settings (/master-page) - is kept, at most: as long as its
   * overview, so nothing a visitor sees is older. Any change to the page's
   * settings, links or single sign-on starts a new generation of its project
   * (StatusPageOverviewCache), so it shows at once: this bounds only what no
   * write of the page marks - a license that changes the "Powered by
   * OneUptime" line, an image file deleted outright.
   */
  public static readonly SETTINGS_TTL_MS: number =
    StatusPageOverviewCache.TTL_MS;

  // What a page's HTML is rendered with (/seo), alongside its public cacheability: null for no such page.
  private static seoCache: StatusPageReadCache<StatusPageSeoEntry | null> =
    new StatusPageReadCache<StatusPageSeoEntry | null>({
      kind: "seo",
      ttlMs: StatusPageAPI.SETTINGS_TTL_MS,
      maxEntries: 10_000,
    });

  /*
   * A page's settings (/master-page): the same for every visitor on the same
   * kind of host - its own domain, where its custom code is served with
   * them, or OneUptime's, where it never is - so the two are kept apart.
   * Those a tab from before #12390 asks for with POST carry the page's
   * images, so they are bounded by their bytes too; the app's GET carries
   * none, and is a few KB however large the images are.
   */
  private static masterPageCache: StatusPageReadCache<JSONObject> =
    new StatusPageReadCache<JSONObject>({
      kind: "master-page",
      ttlMs: StatusPageAPI.SETTINGS_TTL_MS,
      maxEntries: 2_000,
      maxBytes: 64 * 1024 * 1024,
      maxValueBytes: MAX_KEPT_RESPONSE_BYTES,
      sizeOf: jsonBytesOf,
    });

  /*
   * The lists a page's tabs read, and each item of them opened by its id,
   * kept as the overview is: for its TTL_MS, built once for every process
   * while Redis answers, under the page's project generation - something
   * taken off a page leaves them at once. Asked only after the reader's
   * access is checked.
   */
  private static incidentListCache: StatusPageReadCache<JSONObject> =
    new StatusPageReadCache<JSONObject>({
      kind: "incidents",
      ttlMs: StatusPageOverviewCache.TTL_MS,
      maxEntries: 2_000,
      maxBytes: 32 * 1024 * 1024,
      maxValueBytes: MAX_KEPT_RESPONSE_BYTES,
      sizeOf: jsonBytesOf,
      shared: STATUS_PAGE_LIST_FORM,
    });

  private static episodeListCache: StatusPageReadCache<JSONObject> =
    new StatusPageReadCache<JSONObject>({
      kind: "episodes",
      ttlMs: StatusPageOverviewCache.TTL_MS,
      maxEntries: 2_000,
      maxBytes: 32 * 1024 * 1024,
      maxValueBytes: MAX_KEPT_RESPONSE_BYTES,
      sizeOf: jsonBytesOf,
      shared: STATUS_PAGE_LIST_FORM,
    });

  private static scheduledMaintenanceListCache: StatusPageReadCache<JSONObject> =
    new StatusPageReadCache<JSONObject>({
      kind: "scheduled-maintenance-events",
      ttlMs: StatusPageOverviewCache.TTL_MS,
      maxEntries: 2_000,
      maxBytes: 32 * 1024 * 1024,
      maxValueBytes: MAX_KEPT_RESPONSE_BYTES,
      sizeOf: jsonBytesOf,
      shared: STATUS_PAGE_LIST_FORM,
    });

  private static announcementListCache: StatusPageReadCache<JSONObject> =
    new StatusPageReadCache<JSONObject>({
      kind: "announcements",
      ttlMs: StatusPageOverviewCache.TTL_MS,
      maxEntries: 2_000,
      maxBytes: 32 * 1024 * 1024,
      maxValueBytes: MAX_KEPT_RESPONSE_BYTES,
      sizeOf: jsonBytesOf,
      shared: STATUS_PAGE_LIST_FORM,
    });

  public static readonly BADGE_CACHE_TTL_MS: number = 30_000;

  /*
   * Badge token authentication cache: keyed by (statusPageId, sha256(token))
   * under the project's generation and kept only while Redis answers, so
   * disabling the badge, rotating the token, or archiving the page takes
   * effect immediately. Raw tokens are never stored.
   */
  private static badgeAuthCache: StatusPageReadCache<{
    projectId: string;
  } | null> = new StatusPageReadCache<{ projectId: string } | null>({
    kind: "badge-auth",
    ttlMs: StatusPageAPI.BADGE_CACHE_TTL_MS,
    maxEntries: 2_000,
    keepOnlyWhileShared: true,
  });

  // Rendered embedded status badge SVG + strong ETag, shared across pods.
  private static badgeSvgCache: StatusPageReadCache<{
    svg: string;
    etag: string;
  }> = new StatusPageReadCache<{ svg: string; etag: string }>({
    kind: "badge-svg",
    ttlMs: StatusPageAPI.BADGE_CACHE_TTL_MS,
    maxEntries: 2_000,
    shared: STATUS_PAGE_SVG_BADGE_FORM,
  });

  // Rendered RSS XML + strong ETag for public status pages, shared across pods.
  private static rssXmlCache: StatusPageReadCache<{
    xml: string;
    etag: string;
  }> = new StatusPageReadCache<{ xml: string; etag: string }>({
    kind: "rss-xml",
    ttlMs: StatusPageOverviewCache.TTL_MS,
    maxEntries: 2_000,
    maxBytes: 16 * 1024 * 1024,
    maxValueBytes: MAX_KEPT_RESPONSE_BYTES,
    sizeOf: (value: { xml: string; etag: string }): number => {
      return Buffer.byteLength(value.xml, "utf8");
    },
    shared: STATUS_PAGE_RSS_XML_FORM,
  });

  /*
   * Direct in-process SEO lookup for the combined App container's Frontend
   * server (eliminating HTTP self-loopback to /seo/:statusPageIdOrDomain).
   * Enforces BlockedProjectStatusPages and shares seoCache with the HTTP route.
   */
  public static async getSeoByIdOrDomain(statusPageIdOrDomain: string): Promise<
    | {
        status: "ok";
        data: JSONObject;
        statusPageId: ObjectID;
        // Whether the page has custom code of its own (StatusPageSeoEntry).
        hasCustomCode?: boolean | undefined;
        // The classes that code writes, or null where only the runtime can tell.
        customCodeClasses?: Array<string> | null | undefined;
        /*
         * Whether anyone may read the page (StatusPageSeoEntry): its HTML
         * says so, and the app asks for its overview alongside its
         * settings (StatusPageBootstrap, #12396).
         */
        isOpenToEveryone?: boolean | undefined;
      }
    | { status: "not_found" }
  > {
    const statusPageId: ObjectID | null =
      await StatusPageService.resolveStatusPageIdOrNull(statusPageIdOrDomain);

    if (!statusPageId) {
      return { status: "not_found" };
    }

    if (
      await BlockedProjectStatusPages.isStatusPageOfBlockedProject(statusPageId)
    ) {
      return { status: "not_found" };
    }

    const seoEntry: StatusPageSeoEntry | null =
      await StatusPageAPI.seoCache.getOrRead({
        statusPageId: statusPageId,
        readProjectId: (): Promise<ObjectID | null> => {
          return StatusPageService.getProjectIdOfStatusPage(statusPageId);
        },
        read: (): Promise<StatusPageSeoEntry | null> => {
          return StatusPageAPI.readSeoEntry(statusPageId);
        },
      });

    // An archived page is offline: it reads as a page that does not exist.
    if (!seoEntry) {
      return { status: "not_found" };
    }

    return {
      status: "ok",
      data: seoEntry.seo,
      statusPageId: statusPageId,
      hasCustomCode: seoEntry.hasCustomCode === true,
      customCodeClasses: seoEntry.customCodeClasses,
      isOpenToEveryone: seoEntry.isOpenToEveryone === true,
    };
  }

  /*
   * Direct in-process list reader for RSS rendering in the combined App
   * container: checks hasReadAccess once and reads the four cached list
   * caches directly, eliminating four HTTP POST self-loopbacks per RSS fetch.
   */
  public static async getRssShownLists(data: {
    req: ExpressRequest;
    statusPageId: ObjectID | string;
  }): Promise<{
    lists: StatusPageRssShownLists;
    isPublicCacheable: boolean;
  }> {
    const emptyLists: StatusPageRssShownLists = {
      incidents: [],
      episodes: [],
      announcements: [],
      scheduledMaintenanceEvents: [],
    };

    const rawId: string = data.statusPageId.toString();

    if (!ObjectID.isValidUUID(rawId)) {
      return {
        lists: emptyLists,
        isPublicCacheable: false,
      };
    }

    const pageId: ObjectID =
      data.statusPageId instanceof ObjectID
        ? data.statusPageId
        : new ObjectID(rawId);

    const accessResult: {
      hasReadAccess: boolean;
      isOpenToEveryone?: boolean | undefined;
    } = await StatusPageService.hasReadAccess({
      statusPageId: pageId,
      req: data.req,
    });

    if (!accessResult.hasReadAccess) {
      return {
        lists: emptyLists,
        isPublicCacheable: false,
      };
    }

    const readProjectId: () => Promise<ObjectID | null> =
      (): Promise<ObjectID | null> => {
        return StatusPageService.getProjectIdOfStatusPage(pageId);
      };

    const [incidents, episodes, announcements, scheduledMaintenanceEvents]: [
      JSONObject | null,
      JSONObject | null,
      JSONObject | null,
      JSONObject | null,
    ] = await Promise.all([
      StatusPageAPI.incidentListCache
        .getOrRead({
          statusPageId: pageId,
          readProjectId,
          read: (): Promise<JSONObject> => {
            return StatusPageAPI.prototype.readShownIncidents(pageId, null);
          },
        })
        .catch((): null => {
          return null;
        }),
      StatusPageAPI.episodeListCache
        .getOrRead({
          statusPageId: pageId,
          readProjectId,
          read: (): Promise<JSONObject> => {
            return StatusPageAPI.prototype.readShownEpisodes(pageId, null);
          },
        })
        .catch((): null => {
          return null;
        }),
      StatusPageAPI.announcementListCache
        .getOrRead({
          statusPageId: pageId,
          readProjectId,
          read: (): Promise<JSONObject> => {
            return StatusPageAPI.prototype.readShownAnnouncements(pageId, null);
          },
        })
        .catch((): null => {
          return null;
        }),
      StatusPageAPI.scheduledMaintenanceListCache
        .getOrRead({
          statusPageId: pageId,
          readProjectId,
          read: (): Promise<JSONObject> => {
            return StatusPageAPI.readShownScheduledMaintenanceEvents({
              statusPageId: pageId,
              scheduledMaintenanceId: null,
            });
          },
        })
        .catch((): null => {
          return null;
        }),
    ]);

    return {
      lists: {
        incidents: StatusPageRssFeed.listOf(incidents, "incidents"),
        episodes: StatusPageRssFeed.listOf(episodes, "episodes"),
        incidentListMode: StatusPageRssFeed.readIncidentListMode(
          incidents,
          episodes,
        ),
        announcements: StatusPageRssFeed.listOf(announcements, "announcements"),
        scheduledMaintenanceEvents: StatusPageRssFeed.listOf(
          scheduledMaintenanceEvents,
          "scheduledMaintenanceEvents",
        ),
      },
      isPublicCacheable: accessResult.isOpenToEveryone === true,
    };
  }

  public static async getCachedPublicRssXml(data: {
    statusPageId: ObjectID;
    variant: string;
    render: () => Promise<string>;
  }): Promise<{ xml: string; etag: string }> {
    return await StatusPageAPI.rssXmlCache.getOrRead({
      statusPageId: data.statusPageId,
      variant: data.variant,
      readProjectId: (): Promise<ObjectID | null> => {
        return StatusPageService.getProjectIdOfStatusPage(data.statusPageId);
      },
      read: async (): Promise<{ xml: string; etag: string }> => {
        const xml: string = await data.render();
        const etag: string = `"${createHash("sha256")
          .update(xml, "utf8")
          .digest("hex")
          .slice(0, 32)}"`;

        return { xml, etag };
      },
    });
  }

  private static async isStatusPageOpenToEveryone(
    statusPageId: ObjectID,
  ): Promise<boolean> {
    try {
      const rules: StatusPageAccessRules | null =
        await StatusPageService.getAccessRules(statusPageId);

      return StatusPageAccessRulesUtil.isOpenToEveryone(rules);
    } catch {
      return false;
    }
  }

  public constructor() {
    super(StatusPage, StatusPageService);

    /*
     * A status page of a project a master admin blocked is taken down: every
     * route below that names a page - :statusPageId or :statusPageIdOrDomain -
     * answers as if the page did not exist, before its own middleware runs
     * (BlockedProjectStatusPages).
     */
    BlockedProjectStatusPages.guard(this.router);

    // get title, description of the page.  This is used for SEO.
    this.router.get(
      `${new this.entityType().getCrudApiPath()?.toString()}/seo/:statusPageIdOrDomain`,
      UserMiddleware.getPublicRouteUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse) => {
        const statusPageIdOrDomain: string = req.params[
          "statusPageIdOrDomain"
        ] as string;

        // Shares the service resolver's custom-domain -> statusPageId cache.
        const statusPageId: ObjectID | null =
          await StatusPageService.resolveStatusPageIdOrNull(
            statusPageIdOrDomain,
          );

        if (!statusPageId) {
          return Response.sendErrorResponse(
            req,
            res,
            new NotFoundException("Status Page not found"),
          );
        }

        /*
         * Every view of a page renders its HTML with this, so it is kept for
         * every visitor (seoCache) - it is what the page shows anyone, its
         * sign-in page included.
         */
        const seoEntry: StatusPageSeoEntry | null =
          await StatusPageAPI.seoCache.getOrRead({
            statusPageId: statusPageId,
            readProjectId: (): Promise<ObjectID | null> => {
              return StatusPageService.getProjectIdOfStatusPage(statusPageId);
            },
            read: (): Promise<StatusPageSeoEntry | null> => {
              return StatusPageAPI.readSeoEntry(statusPageId);
            },
          });

        // An archived page is offline: it reads as a page that does not exist.
        if (!seoEntry) {
          return Response.sendErrorResponse(
            req,
            res,
            new NotFoundException("Status Page not found"),
          );
        }

        const isPublicCacheable: boolean = seoEntry.isOpenToEveryone;

        return sendPreEncodedStatusPageJson(
          req,
          res,
          encodeJsonOnce(seoEntry.seo),
          {
            cacheControl: isPublicCacheable
              ? PUBLIC_STATUS_PAGE_CACHE_CONTROL
              : undefined,
            setNoCache: !isPublicCacheable,
          },
        );
      },
    );

    /*
     * The page's images: its favicon, logo, dark theme logo and cover image.
     * Each is kept in memory and sent with its ETag and a Cache-Control the
     * page's rules decide (serveStatusPageImage), so a browser that has it
     * gets 304 and a view reads nothing for it.
     */
    this.router.get(
      `${new this.entityType().getCrudApiPath()?.toString()}/favicon/:statusPageIdOrDomain`,
      async (req: ExpressRequest, res: ExpressResponse) => {
        await this.serveStatusPageImage({
          req: req,
          res: res,
          image: "favicon",
          relation: "faviconFile",
          notFoundMessage: "Status Page not found",
          sendNone: (): void => {
            logger.debug(
              "Favicon file not found. Returning default favicon.",
              getLogAttributesFromRequest(req as any),
            );

            return Response.sendFileByPath(
              req,
              res,
              `/usr/src/Common/UI/Images/favicon/status-green.png`,
            );
          },
        });
      },
    );

    this.router.get(
      `${new this.entityType().getCrudApiPath()?.toString()}/logo/:statusPageIdOrDomain`,
      async (req: ExpressRequest, res: ExpressResponse) => {
        await this.serveStatusPageImage({
          req: req,
          res: res,
          image: "logo",
          relation: "logoFile",
          notFoundMessage: "Status Page logo not found",
        });
      },
    );

    /*
     * The logo made for the dark theme, which the sign-in pages show while
     * the page is dark (StatusPage app, StatusPageLogoImage). Served as the
     * logo is: only a file of the page's own project, nothing for an
     * archived page.
     */
    this.router.get(
      `${new this.entityType().getCrudApiPath()?.toString()}/dark-theme-logo/:statusPageIdOrDomain`,
      async (req: ExpressRequest, res: ExpressResponse) => {
        await this.serveStatusPageImage({
          req: req,
          res: res,
          image: "dark-theme-logo",
          relation: "darkThemeLogoFile",
          notFoundMessage: "Status Page dark theme logo not found",
        });
      },
    );

    this.router.get(
      `${new this.entityType().getCrudApiPath()?.toString()}/cover-image/:statusPageIdOrDomain`,
      async (req: ExpressRequest, res: ExpressResponse) => {
        await this.serveStatusPageImage({
          req: req,
          res: res,
          image: "cover-image",
          relation: "coverImageFile",
          notFoundMessage: "Status Page cover image not found",
        });
      },
    );

    this.router.get(
      `${new this.entityType()
        .getCrudApiPath()
        ?.toString()}/incident-public-note/attachment/:statusPageId/:incidentId/:noteId/:fileId`,
      UserMiddleware.getPublicRouteUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          await this.getIncidentPublicNoteAttachment(req, res);
        } catch (err) {
          next(err);
        }
      },
    );

    this.router.get(
      `${new this.entityType()
        .getCrudApiPath()
        ?.toString()}/incident-episode-public-note/attachment/:statusPageId/:episodeId/:noteId/:fileId`,
      UserMiddleware.getPublicRouteUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          await this.getIncidentEpisodePublicNoteAttachment(req, res);
        } catch (err) {
          next(err);
        }
      },
    );

    this.router.get(
      `${new this.entityType()
        .getCrudApiPath()
        ?.toString()}/incident/postmortem/attachment/:statusPageId/:incidentId/:fileId`,
      UserMiddleware.getPublicRouteUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          await this.getIncidentPostmortemAttachment(req, res);
        } catch (err) {
          next(err);
        }
      },
    );

    this.router.get(
      `${new this.entityType()
        .getCrudApiPath()
        ?.toString()}/scheduled-maintenance-public-note/attachment/:statusPageId/:scheduledMaintenanceId/:noteId/:fileId`,
      UserMiddleware.getPublicRouteUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          await this.getScheduledMaintenancePublicNoteAttachment(req, res);
        } catch (err) {
          next(err);
        }
      },
    );

    this.router.get(
      `${new this.entityType()
        .getCrudApiPath()
        ?.toString()}/status-page-announcement/attachment/:statusPageId/:announcementId/:fileId`,
      UserMiddleware.getPublicRouteUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          await this.getStatusPageAnnouncementAttachment(req, res);
        } catch (err) {
          next(err);
        }
      },
    );

    // embedded overall status badge api
    this.router.get(
      `${new this.entityType()
        .getCrudApiPath()
        ?.toString()}/badge/:statusPageId`,
      async (req: ExpressRequest, res: ExpressResponse) => {
        try {
          const statusPageId: ObjectID = new ObjectID(
            req.params["statusPageId"] as string,
          );

          const token: string = req.query["token"] as string;

          if (!token) {
            return res.status(400).send("Token is required");
          }

          const tokenHash: string = createHash("sha256")
            .update(token, "utf8")
            .digest("hex");

          /*
           * Fetch status page with security token: the page by its id, and
           * the token compared with its own in constant time - it is kept
           * encrypted (#9012). Cached per (statusPageId, sha256(token)) while
           * Redis answers so disabling the badge or rotating the token takes
           * effect immediately; invalid tokens are never cached.
           */
          const badgeAuth: { projectId: string } | null =
            await StatusPageAPI.badgeAuthCache.getOrRead({
              statusPageId: statusPageId,
              variant: tokenHash,
              readProjectId: (): Promise<ObjectID | null> => {
                return StatusPageService.getProjectIdOfStatusPage(statusPageId);
              },
              read: async (): Promise<{ projectId: string } | null> => {
                const statusPage: StatusPage | null =
                  await StatusPageService.findOneByPresentedKey({
                    column: "embeddedOverallStatusToken",
                    presentedKey: token,
                    query: {
                      _id: statusPageId,
                      enableEmbeddedOverallStatus: true,
                      // An archived page has no status to show, embedded or not.
                      isArchived: false,
                    },
                    select: {
                      _id: true,
                      projectId: true,
                      downtimeMonitorStatuses: {
                        _id: true,
                      },
                    },
                    props: {
                      isRoot: true,
                    },
                  });

                if (!statusPage || !statusPage.projectId) {
                  return null;
                }

                return {
                  projectId: statusPage.projectId.toString(),
                };
              },
              shouldKeep: (value: { projectId: string } | null): boolean => {
                return Boolean(value);
              },
            });

          if (!badgeAuth) {
            return res.status(404).send("Status badge not found or disabled");
          }

          const badgeProjectId: ObjectID = new ObjectID(badgeAuth.projectId);

          const renderedBadge: { svg: string; etag: string } =
            await StatusPageAPI.badgeSvgCache.getOrRead({
              statusPageId: statusPageId,
              readProjectId: async (): Promise<ObjectID | null> => {
                return badgeProjectId;
              },
              read: async (): Promise<{ svg: string; etag: string }> => {
                /*
                 * Get status page resources and current statuses. A frozen
                 * status - an archived monitor's, or one whose monitoring is off -
                 * must not color the badge (FrozenMonitorResources).
                 */
                const statusPageResources: Array<StatusPageResource> =
                  FrozenMonitorResources.withoutArchivedMonitors(
                    await StatusPageResourceService.findBy({
                      query: {
                        statusPageId: statusPageId,
                      },
                      select: {
                        _id: true,
                        statusPageGroupId: true,
                        monitor: {
                          _id: true,
                          currentMonitorStatusId: true,
                          isArchived: true,
                          ...MONITORING_OFF_SELECT,
                          // Nor may a status no check stands behind (#8899).
                          ...MONITOR_NOT_MONITORED_YET_SELECT,
                        },
                        monitorGroupId: true,
                      },
                      limit: LIMIT_PER_PROJECT,
                      skip: 0,
                      props: {
                        isRoot: true,
                      },
                    }),
                  );

                // Get monitor statuses
                const monitorStatuses: Array<MonitorStatus> =
                  await MonitorStatusService.findBy({
                    query: {
                      projectId: badgeProjectId,
                    },
                    select: {
                      _id: true,
                      name: true,
                      color: true,
                      priority: true,
                      isOperationalState: true,
                      isOfflineState: true,
                      isArchived: true,
                    },
                    sort: {
                      priority: SortOrder.Ascending,
                    },
                    skip: 0,
                    limit: LIMIT_PER_PROJECT,
                    props: {
                      isRoot: true,
                    },
                  });

                /*
                 * Only read status page groups when at least one resource sits
                 * in a group: flat status pages pay no extra query, and grouped
                 * pages honour each group's statusAggregation rule in the badge.
                 */
                const statusPageGroups: Array<StatusPageGroup> =
                  statusPageResources.some((resource: StatusPageResource) => {
                    return Boolean(resource.statusPageGroupId);
                  })
                    ? await StatusPageGroupService.findBy({
                        query: {
                          statusPageId: statusPageId,
                        },
                        select: {
                          _id: true,
                          parentStatusPageGroupId: true,
                          statusAggregation: true,
                          offlineThresholdPercent: true,
                        },
                        sort: {
                          order: SortOrder.Ascending,
                        },
                        skip: 0,
                        limit: LIMIT_PER_PROJECT,
                        props: {
                          isRoot: true,
                        },
                      })
                    : [];

                // The members of each monitor group on the page, read once.
                const monitorGroupResources: Dictionary<
                  Array<MonitorGroupResource>
                > =
                  await MonitorGroupService.getMonitorGroupResourcesByGroupIds(
                    statusPageResources
                      .map((resource: StatusPageResource) => {
                        return resource.monitorGroupId!;
                      })
                      .filter((id: ObjectID) => {
                        return Boolean(id); // remove nulls
                      }),
                  );

                // Get monitor group current statuses
                const monitorGroupCurrentStatuses: Dictionary<ObjectID> =
                  await StatusPageService.getMonitorGroupCurrentStatuses({
                    statusPageResources,
                    monitorStatuses,
                    monitorGroupResources,
                  });

                /*
                 * The resources the page draws as Not monitored: nothing checks
                 * them, or nothing has yet, so they color nothing - and a page of
                 * nothing else has no status to show but that.
                 */
                const startingStatusIds: StartingStatusIds =
                  FrozenMonitorResources.getStartingStatusIds(monitorStatuses);

                const notMonitoredResourceIds: Array<string> =
                  FrozenMonitorResources.getNotMonitoredResourceIds({
                    statusPageResources,
                    monitorGroupResources,
                    startingStatusIds,
                  });

                const isNothingMonitored: boolean =
                  FrozenMonitorResources.isEveryResourceNotMonitored(
                    statusPageResources,
                    notMonitoredResourceIds,
                  );

                // Nothing on the page has been checked yet: it says so.
                const isNothingMonitoredYet: boolean =
                  isNothingMonitored &&
                  FrozenMonitorResources.isEveryResourceNotMonitored(
                    statusPageResources,
                    FrozenMonitorResources.getNotMonitoredYetResourceIds({
                      statusPageResources,
                      monitorGroupResources,
                      startingStatusIds,
                    }),
                  );

                // Calculate overall status
                const overallStatus: MonitorStatus | null =
                  StatusPageService.getOverallMonitorStatus({
                    statusPageResources,
                    monitorStatuses,
                    monitorGroupCurrentStatuses,
                    statusPageGroups,
                    notMonitoredResourceIds,
                  });

                // Generate SVG badge
                const statusName: string = escapeXml(
                  isNothingMonitored
                    ? isNothingMonitoredYet
                      ? NOT_MONITORED_YET_STATUS_NAME
                      : NOT_MONITORED_STATUS_NAME
                    : overallStatus?.name || "Unknown",
                );
                const statusColor: string = escapeXml(
                  isNothingMonitored
                    ? NOT_MONITORED_STATUS_COLOR.toString()
                    : overallStatus?.color?.toString() || "#808080",
                );

                const svg: string = `<svg xmlns="http://www.w3.org/2000/svg" width="150" height="20">
  <linearGradient id="b" x2="0" y2="100%">
    <stop offset="0" stop-color="#bbb" stop-opacity=".1"/>
    <stop offset="1" stop-opacity=".1"/>
  </linearGradient>
  <mask id="a">
    <rect width="150" height="20" rx="3" fill="#fff"/>
  </mask>
  <g mask="url(#a)">
    <path fill="#555" d="M0 0h50v20H0z"/>
    <path fill="${statusColor}" d="M50 0h100v20H50z"/>
    <path fill="url(#b)" d="M0 0h150v20H0z"/>
  </g>
  <g fill="#fff" text-anchor="middle" font-family="DejaVu Sans,Verdana,Geneva,sans-serif" font-size="11">
    <text x="25" y="15" fill="#010101" fill-opacity=".3">status</text>
    <text x="25" y="14">status</text>
    <text x="100" y="15" fill="#010101" fill-opacity=".3">${statusName}</text>
    <text x="100" y="14">${statusName}</text>
  </g>
</svg>`;

                const etag: string = `"${createHash("sha256")
                  .update(svg, "utf8")
                  .digest("hex")
                  .slice(0, 32)}"`;

                return { svg, etag };
              },
            });

          PublicCacheHeaders.setCacheControl(
            res,
            PUBLIC_STATUS_PAGE_BADGE_CACHE_CONTROL,
          );
          res.setHeader("ETag", renderedBadge.etag);
          /*
           * The badge is only ever loaded through <img>, which ignores both of
           * these. They exist for the case where someone opens the badge URL
           * as a top-level document, where the SVG would otherwise be a
           * scriptable document on this origin.
           */
          res.setHeader("X-Content-Type-Options", "nosniff");
          res.setHeader(
            "Content-Security-Policy",
            "sandbox; script-src 'none'; object-src 'none'",
          );

          if (
            typeof Response.isETagMatched === "function" &&
            Response.isETagMatched(req, renderedBadge.etag)
          ) {
            if (typeof res.end === "function") {
              res.status(304).end();
            } else {
              res.status(304).send("");
            }
            return;
          }

          res.setHeader("Content-Type", "image/svg+xml");
          return res.send(renderedBadge.svg);
        } catch (err) {
          logger.error(err, getLogAttributesFromRequest(req as any));
          return res.status(500).send("Internal Server Error");
        }
      },
    );

    /*
     * The link in the email, or the text message, that asks a new subscriber
     * to confirm - an email subscriber, and a visitor who signed up by text:
     * {statusPageUrl}/confirm-subscription/{id}?verification-token={code}.
     * Until it is opened, the address or the number hears nothing.
     *
     * The code is the whole of what proves the request came from the
     * address's own inbox, or the number's own phone: the subscriber id is
     * no secret, as every project member who may read subscribers sees it.
     * So only text is taken as the code. A request without one used to leave
     * the code out of the lookup altogether - a filter on an undefined value
     * is no filter - and the id alone confirmed the sign-up. Every link that
     * confirms nothing gets the same answer, but one: a link that is the
     * subscription's own, opened more than a day after it was sent, is told
     * it has expired, and to subscribe again. Once confirmed, the subscriber
     * is told it is subscribed, on its email or by text - once, however many
     * times the link is opened (StatusPageSubscriberService
     * .confirmSubscription).
     */
    this.router.get(
      `${new this.entityType()
        .getCrudApiPath()
        ?.toString()}/confirm-subscription/:statusPageSubscriberId`,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const outcome: SubscriptionConfirmationOutcome =
            await StatusPageSubscriberService.confirmSubscription({
              subscriberId: req.params["statusPageSubscriberId"],
              code: req.query["verification-token"],
            });

          if (outcome === SubscriptionConfirmationOutcome.NotFound) {
            return Response.sendErrorResponse(
              req,
              res,
              new NotFoundException(
                "Subscriber not found or confirmation token is invalid",
              ),
            );
          }

          if (outcome === SubscriptionConfirmationOutcome.Expired) {
            return Response.sendErrorResponse(
              req,
              res,
              new BadDataException(CONFIRMATION_LINK_EXPIRED_MESSAGE),
            );
          }

          return Response.sendEmptySuccessResponse(req, res);
        } catch (err) {
          next(err);
        }
      },
    );

    /*
     * The unsubscribe link in every subscriber notification opens the status
     * page's unsubscribe page ({statusPageUrl}/unsubscribe/{id}-{token}, see
     * Common/Types/StatusPage/StatusPageSubscriberUnsubscribe), which reads
     * what the link belongs to with GET and cancels it with POST.
     *
     * - GET changes nothing. Mail scanners and link previewers fetch every
     *   link in a message; they must not unsubscribe anybody.
     * - POST unsubscribes, and is idempotent. It answers whatever its body is
     *   - the page sends none, and an RFC 8058 one-click request sends
     *   "List-Unsubscribe=One-Click" - because holding the token is the whole
     *   authorisation.
     *
     * Deliberately no read-access check: a private status page's subscribers
     * are exactly the people who may not be able to sign in to it, and the
     * token proves the request came from the subscription's own inbox (or
     * phone, or channel). Nothing but the subscription's own contact is ever
     * returned - no page content - so a private page stays private.
     *
     * Every bad link answers the same Invalid, so the endpoint cannot be used
     * to learn which subscriptions exist; see
     * StatusPageSubscriberService.getUnsubscribeLinkDetails.
     */
    const unsubscribeApiPath: string = `${new this.entityType()
      .getCrudApiPath()
      ?.toString()}/unsubscribe/:statusPageId/:subscriberId/:token`;

    this.router.get(
      unsubscribeApiPath,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const details: StatusPageSubscriberUnsubscribeDetails =
            await StatusPageSubscriberService.getUnsubscribeLinkDetails({
              statusPageId: req.params["statusPageId"] as string,
              subscriberId: req.params["subscriberId"] as string,
              token: req.params["token"] as string,
            });

          // A token-bearing answer: never let a shared cache keep it.
          Response.setNoCacheHeaders(res);

          return Response.sendJsonObjectResponse(
            req,
            res,
            details as unknown as JSONObject,
          );
        } catch (err) {
          next(err);
        }
      },
    );

    this.router.post(
      unsubscribeApiPath,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const state: StatusPageSubscriberUnsubscribeState =
            await StatusPageSubscriberService.unsubscribeWithLink({
              statusPageId: req.params["statusPageId"] as string,
              subscriberId: req.params["subscriberId"] as string,
              token: req.params["token"] as string,
            });

          Response.setNoCacheHeaders(res);

          return Response.sendJsonObjectResponse(req, res, {
            state: state,
          });
        } catch (err) {
          next(err);
        }
      },
    );

    // CNAME verification api
    this.router.get(
      `${new this.entityType()
        .getCrudApiPath()
        ?.toString()}/cname-verification/:token`,
      async (req: ExpressRequest, res: ExpressResponse) => {
        const host: string | undefined = req.get("host");

        if (!host) {
          throw new BadDataException("Host not found");
        }

        const token: string = req.params["token"] as string;

        logger.debug(
          `CNAME Verification: Host:${host}  - Token:${token}`,
          getLogAttributesFromRequest(req as any),
        );

        const domain: StatusPageDomain | null =
          await StatusPageDomainService.findOneBy({
            query: {
              cnameVerificationToken: token,
              fullDomain: host,
            },
            select: {
              _id: true,
            },
            props: {
              isRoot: true,
            },
          });

        if (!domain) {
          return Response.sendErrorResponse(
            req,
            res,
            new BadDataException("Invalid token."),
          );
        }

        return Response.sendEmptySuccessResponse(req, res);
      },
    );

    /*
     * The custom domain readiness proof: answers 200 only to a proof signed
     * with this installation's secret (CustomDomainServerReadiness), so the
     * readiness check can tell a request that reached this OneUptime from
     * one a proxy in front of it answered itself. The answer also says how
     * the request arrived - its host name and whether it came over HTTPS -
     * so `npm run doctor` and diagnose.sh can tell whether a proxy in front
     * passes those on (CustomDomainServerReadiness.answerTo). Reads and
     * writes nothing.
     */
    this.router.get(
      `${new this.entityType()
        .getCrudApiPath()
        ?.toString()}/custom-domain-readiness/:proof`,
      async (req: ExpressRequest, res: ExpressResponse) => {
        const proof: string = (req.params["proof"] as string) || "";

        if (!CustomDomainServerReadiness.isValidProof(proof)) {
          return Response.sendErrorResponse(
            req,
            res,
            new BadDataException("Invalid proof."),
          );
        }

        Response.setNoCacheHeaders(res);

        return Response.sendJsonObjectResponse(
          req,
          res,
          CustomDomainServerReadiness.answerTo({ proof: proof, req: req }),
        );
      },
    );

    /*
     * The address check's bodies (#12976, AddressCheck): a body of 5 MB,
     * then 50 MB, sent through the proxy in front of OneUptime to the
     * proof's address under /api, where OneUptime's ingress takes 50 MB,
     * read and thrown away as it comes, and answered with how many bytes
     * arrived - so a 413 is the proxy's. Only with a proof made within
     * minutes (isFreshProof), checked before a byte is read: StartServer
     * leaves this body unread (RequestBodyLimit, readsBodyAfterAuthentication),
     * and a body past LARGE_REQUEST_BODY_BYTES is refused once it passes
     * it. Writes nothing.
     */
    this.router.post(
      `${new this.entityType()
        .getCrudApiPath()
        ?.toString()}/custom-domain-readiness/:proof`,
      async (req: ExpressRequest, res: ExpressResponse) => {
        const proof: string = (req.params["proof"] as string) || "";

        if (!CustomDomainServerReadiness.isFreshProof(proof)) {
          stopReadingRequestBody(req, res);

          return Response.sendErrorResponse(
            req,
            res,
            new BadDataException("Invalid proof."),
          );
        }

        const received: number | null =
          await CustomDomainServerReadiness.countBody(
            req,
            LARGE_REQUEST_BODY_BYTES,
          );

        if (received === null) {
          stopReadingRequestBody(req, res);

          return Response.sendErrorResponse(
            req,
            res,
            new PayloadTooLargeException(
              "What was sent is larger than the 50 MB OneUptime takes in one request.",
            ),
          );
        }

        Response.setNoCacheHeaders(res);

        return Response.sendJsonObjectResponse(req, res, {
          proof: proof,
          received: received,
        });
      },
    );

    // ACME Challenge Validation.
    this.router.get(
      `${new this.entityType()
        .getCrudApiPath()
        ?.toString()}/.well-known/acme-challenge/:token`,
      async (req: ExpressRequest, res: ExpressResponse) => {
        logger.debug(
          `ACME challenge validation request received for token: ${req.params["token"]} from host: ${req.headers["host"]}`,
          getLogAttributesFromRequest(req as any),
        );

        const challenge: AcmeChallenge | null =
          await AcmeChallengeService.findOneBy({
            query: {
              token: req.params["token"] as string,
            },
            select: {
              challenge: true,
            },
            props: {
              isRoot: true,
            },
          });

        if (!challenge) {
          logger.error(
            `ACME challenge not found for token: ${req.params["token"]} from host: ${req.headers["host"]}`,
            getLogAttributesFromRequest(req as any),
          );
          return Response.sendErrorResponse(
            req,
            res,
            new NotFoundException("Challenge not found"),
          );
        }

        return Response.sendTextResponse(
          req,
          res,
          challenge.challenge as string,
        );
      },
    );

    /*
     * The status pages that list some monitors, for the status page pickers
     * of scheduled maintenance events and announcements to suggest (see
     * StatusPagesListingMonitors). It only reads, and only names pages and
     * looks up monitors the caller can read. A POST because the monitors
     * travel in the body.
     */
    this.router.post(
      `${new this.entityType().getCrudApiPath()?.toString()}/listing-monitors`,
      UserMiddleware.getUserMiddleware,
      UserMiddleware.requireUserAuthentication,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          await this.getStatusPagesListingMonitors(req, res);
        } catch (err) {
          next(err);
        }
      },
    );

    /*
     * "Send Test Report": sends the status page's report to an address the
     * caller chooses. A report is a setting of its page - switched on, never
     * created - so the test asks what switching reports on asks of this one
     * page (TestSendAccess.assertMaySendTestOfSetting): a signed-in member of
     * its project, on a credential that may make changes, who could edit
     * this particular page (team blocks, labels and owned scope counted) and
     * its Is Report Enabled setting, on the plan reports are sold on.
     */
    this.router.post(
      `${new this.entityType().getCrudApiPath()?.toString()}/test-email-report`,
      UserMiddleware.getUserMiddleware,
      UserMiddleware.requireUserAuthentication,
      ServerProductRoutes.refuseWhileOff(ProductKey.StatusPages),
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          if (
            !req.body["statusPageId"] ||
            !ObjectID.isValidUUID(req.body["statusPageId"].toString())
          ) {
            throw new BadDataException("A valid statusPageId is required.");
          }

          const email: Email = new Email(req.body["email"] as string);
          const statusPageId: ObjectID = new ObjectID(
            req.body["statusPageId"].toString() as string,
          );

          await TestSendAccess.assertMaySendTestOfSetting({
            req: req,
            record: {
              service: StatusPageService,
              id: statusPageId,
            },
            switchOn: {
              isReportEnabled: true,
            },
            errorMessage:
              "You do not have permission to send this status page's report.",
          });

          await StatusPageService.sendEmailReport({
            email: email,
            statusPageId,
          });

          return Response.sendEmptySuccessResponse(req, res);
        } catch (err) {
          next(err);
        }
      },
    );

    this.router.post(
      `${new this.entityType().getCrudApiPath()?.toString()}/domain`,
      UserMiddleware.getPublicRouteUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          if (!req.body["domain"]) {
            throw new BadDataException("domain is required in request body");
          }

          const domain: string = String(req.body["domain"]);

          /*
           * Through the cache every public route shares, so the app asking
           * which page it is costs nothing once the page's HTML has asked.
           */
          const statusPageId: ObjectID | null =
            await StatusPageService.resolveCustomDomainOrNull(domain);

          /*
           * The page arrives in the body here rather than in the path, so the
           * gate in front of the other routes (BlockedProjectStatusPages) is
           * asked directly: a blocked project's domain reads like one no
           * status page has.
           */
          if (
            !statusPageId ||
            (await BlockedProjectStatusPages.isStatusPageOfBlockedProject(
              statusPageId,
            ))
          ) {
            throw new BadDataException("No status page found with this domain");
          }

          const objectId: ObjectID = statusPageId;

          return Response.sendJsonObjectResponse(req, res, {
            statusPageId: objectId.toString(),
          });
        } catch (err) {
          next(err);
        }
      },
    );

    const handleMasterPage: (
      req: ExpressRequest,
      res: ExpressResponse,
      next: NextFunction,
      options: { isGet: boolean },
    ) => Promise<void> = async (
      req: ExpressRequest,
      res: ExpressResponse,
      next: NextFunction,
      options: { isGet: boolean },
    ): Promise<void> => {
      try {
        const statusPageIdParam: string = req.params["statusPageId"] as string;
        ObjectID.validateUUID(statusPageIdParam);
        const objectId: ObjectID = new ObjectID(statusPageIdParam);

        const allowStatusPageCustomizations: boolean =
          await canServeStatusPageCustomizations({
            req,
            statusPageId: objectId,
          });

        /*
         * GET - what the status page app reads (#12390) - names the page's
         * images and their routes, and never carries their bytes: the app
         * reads each image from its own route, which a browser keeps with
         * its ETag (serveStatusPageImage), so the settings stay a few KB a
         * cache can keep. POST still answers with the bytes inlined, as the
         * app read them until then: only a tab still running an app from
         * before asks with POST, and its header draws the logo and cover
         * from them.
         */
        const includeImageFiles: boolean = !options.isGet;

        const baseVariant: string = allowStatusPageCustomizations
          ? "with-custom-code"
          : "without-custom-code";

        const variant: string = includeImageFiles
          ? baseVariant
          : `${baseVariant}:no-files`;

        /*
         * The first thing the status page app loads, on every view: kept
         * for every visitor (masterPageCache), with the page's custom code
         * or without it as the host decides, never one for the other.
         */
        const response: JSONObject =
          await StatusPageAPI.masterPageCache.getOrRead({
            statusPageId: objectId,
            variant: variant,
            readProjectId: (): Promise<ObjectID | null> => {
              return StatusPageService.getProjectIdOfStatusPage(objectId);
            },
            read: (): Promise<JSONObject> => {
              return StatusPageAPI.readMasterPage({
                statusPageId: objectId,
                allowStatusPageCustomizations: allowStatusPageCustomizations,
                includeImageFiles: includeImageFiles,
              });
            },
          });

        if (options.isGet) {
          const isPublicCacheable: boolean =
            await StatusPageAPI.isStatusPageOpenToEveryone(objectId);

          return sendPreEncodedStatusPageJson(
            req,
            res,
            encodeJsonOnce(response),
            {
              cacheControl: isPublicCacheable
                ? PUBLIC_STATUS_PAGE_CACHE_CONTROL
                : undefined,
              setNoCache: !isPublicCacheable,
            },
          );
        }

        return sendPreEncodedStatusPageJson(req, res, encodeJsonOnce(response));
      } catch (err) {
        next(err);
      }
    };

    this.router.post(
      `${new this.entityType()
        .getCrudApiPath()
        ?.toString()}/master-page/:statusPageId`,
      UserMiddleware.getPublicRouteUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        return await handleMasterPage(req, res, next, { isGet: false });
      },
    );

    this.router.get(
      `${new this.entityType()
        .getCrudApiPath()
        ?.toString()}/master-page/:statusPageId`,
      UserMiddleware.getPublicRouteUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        return await handleMasterPage(req, res, next, { isGet: true });
      },
    );

    /*
     * Every request here runs a scrypt verify, so the route carries a
     * password attempt limit, the same one the dashboard master password
     * route uses but with its own counters. It runs ahead of UserMiddleware so
     * a refused attempt costs neither a session lookup nor a hash. See
     * PublicDashboardRateLimit for the budget and why it fails closed.
     */
    this.router.post(
      `${new this.entityType()
        .getCrudApiPath()
        ?.toString()}/master-password/:statusPageId`,
      PublicDashboardRateLimit.getMiddleware(
        PublicDashboardRateLimitBucket.StatusPageMasterPassword,
      ),
      UserMiddleware.getPublicRouteUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          if (!req.params["statusPageId"]) {
            throw new BadDataException("Status Page ID not found");
          }

          const statusPageId: ObjectID = new ObjectID(
            req.params["statusPageId"] as string,
          );

          const password: unknown = req.body && req.body["password"];

          if (typeof password !== "string" || !password) {
            throw new BadDataException("Master password is required.");
          }

          const statusPage: StatusPage | null =
            await StatusPageService.findOneById({
              id: statusPageId,
              select: {
                _id: true,
                projectId: true,
                enableMasterPassword: true,
                masterPassword: true,
                masterPasswordSalt: true,
                isPublicStatusPage: true,
                isArchived: true,
              },
              props: {
                isRoot: true,
              },
            });

          if (!statusPage || statusPage.isArchived) {
            throw new NotFoundException("Status Page not found");
          }

          if (statusPage.isPublicStatusPage) {
            throw new BadDataException(
              "This status page is already visible to everyone.",
            );
          }

          if (!statusPage.enableMasterPassword || !statusPage.masterPassword) {
            throw new BadDataException(
              "Master password has not been configured for this status page.",
            );
          }

          const isMasterPasswordValid: boolean =
            await StatusPageService.verifyHashedColumnValue({
              item: statusPage,
              columnName: "masterPassword",
              plainValue: password,
            });

          if (!isMasterPasswordValid) {
            throw new BadDataException(MASTER_PASSWORD_INVALID_MESSAGE);
          }

          CookieUtil.setStatusPageMasterPasswordCookie({
            expressResponse: res,
            statusPageId,
          });

          return Response.sendEmptySuccessResponse(req, res);
        } catch (err) {
          next(err);
        }
      },
    );

    this.router.post(
      `${new this.entityType().getCrudApiPath()?.toString()}/sso/:statusPageId`,
      UserMiddleware.getPublicRouteUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const objectId: ObjectID = new ObjectID(
            req.params["statusPageId"] as string,
          );

          const sso: Array<StatusPageSSO> = await StatusPageSsoService.findBy({
            query: {
              statusPageId: objectId,
              isEnabled: true,
            },
            select: {
              signOnURL: true,
              name: true,
              description: true,
              _id: true,
            },
            limit: LIMIT_PER_PROJECT,
            skip: 0,
            props: {
              isRoot: true,
            },
          });

          return Response.sendEntityArrayResponse(
            req,
            res,
            sso,
            new PositiveNumber(sso.length),
            StatusPageSSO,
          );
        } catch (err) {
          next(err);
        }
      },
    );

    this.router.post(
      `${new this.entityType().getCrudApiPath()?.toString()}/oidc/:statusPageId`,
      UserMiddleware.getPublicRouteUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const objectId: ObjectID = new ObjectID(
            req.params["statusPageId"] as string,
          );

          const oidc: Array<StatusPageOIDC> =
            await StatusPageOidcService.findBy({
              query: {
                statusPageId: objectId,
                isEnabled: true,
              },
              select: {
                name: true,
                description: true,
                _id: true,
              },
              limit: LIMIT_PER_PROJECT,
              skip: 0,
              props: {
                isRoot: true,
              },
            });

          return Response.sendEntityArrayResponse(
            req,
            res,
            oidc,
            new PositiveNumber(oidc.length),
            StatusPageOIDC,
          );
        } catch (err) {
          next(err);
        }
      },
    );

    // Get all status page resources for subscriber to subscribe to.
    this.router.post(
      `${new this.entityType()
        .getCrudApiPath()
        ?.toString()}/resources/:statusPageId`,
      UserMiddleware.getPublicRouteUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const statusPageId: ObjectID = new ObjectID(
            req.params["statusPageId"] as string,
          );

          await this.checkHasReadAccess({
            statusPageId: statusPageId,
            req: req,
          });

          const subscribableResources: Array<StatusPageResource> =
            await this.getSubscribableResources(statusPageId);

          return Response.sendEntityArrayResponse(
            req,
            res,
            subscribableResources,
            new PositiveNumber(subscribableResources.length),
            StatusPageResource,
          );
        } catch (err) {
          next(err);
        }
      },
    );

    /*
     * Token-authenticated resources list for the manage subscription page:
     * lets a subscriber on a private status page pick resources using their
     * manage link token without signing in.
     */
    this.router.post(
      `${new this.entityType()
        .getCrudApiPath()
        ?.toString()}/resources/:statusPageId/:subscriberId/:token`,
      UserMiddleware.getPublicRouteUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const statusPageId: ObjectID = new ObjectID(
            req.params["statusPageId"] as string,
          );

          await this.findSubscriberForManageLink({
            statusPageId: statusPageId,
            req: req,
          });

          const subscribableResources: Array<StatusPageResource> =
            await this.getSubscribableResources(statusPageId);

          Response.setNoCacheHeaders(res);

          return Response.sendEntityArrayResponse(
            req,
            res,
            subscribableResources,
            new PositiveNumber(subscribableResources.length),
            StatusPageResource,
          );
        } catch (err) {
          next(err);
        }
      },
    );

    this.router.post(
      `${new this.entityType()
        .getCrudApiPath()
        ?.toString()}/uptime/:statusPageId`,
      UserMiddleware.getPublicRouteUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          // This reosurce ID can be of a status page resource OR a status page group.
          const statusPageResourceId: ObjectID = new ObjectID(
            req.params["statusPageResourceId"] as string,
          );

          const statusPageId: ObjectID = new ObjectID(
            req.params["statusPageId"] as string,
          );

          if (!statusPageId || !statusPageResourceId) {
            throw new BadDataException("Status Page or Resource not found");
          }

          await this.checkHasReadAccess({
            statusPageId: statusPageId,
            req: req,
          });

          /*
           * get start and end date from request body.
           * if no end date is provided then it will be current date.
           * if no start date is provided then it will be 14 days ago from end date.
           */

          let startDate: Date = OneUptimeDate.getSomeDaysAgo(14);
          let endDate: Date = OneUptimeDate.getCurrentDate();

          if (req.body["startDate"]) {
            startDate = OneUptimeDate.fromString(
              req.body["startDate"] as string,
            );
          }

          if (req.body["endDate"]) {
            endDate = OneUptimeDate.fromString(req.body["endDate"] as string);
          }

          if (OneUptimeDate.isAfter(startDate, endDate)) {
            throw new BadDataException("Start date cannot be after end date");
          }

          if (
            OneUptimeDate.getWholeDaysOfTimeBetween(startDate, endDate) + 1 >
            90
          ) {
            throw new BadDataException(
              "You can only get uptime for 90 days. Please select a date range within 90 days.",
            );
          }

          const {
            monitorStatuses,
            monitorGroupCurrentStatuses,
            notMonitoredResourceIds,
            statusPageResources,
            statusPage,
            uptimeDailyAggregate,
            statusPageGroups,
            monitorsInGroup,
          } = await this.getStatusPageResourcesAndTimelines({
            statusPageId: statusPageId,
            startDateForMonitorTimeline: startDate,
            endDateForMonitorTimeline: endDate,
            /*
             * Not the page's timeline rows - up to 10,000 of them, read on
             * every request of this public endpoint nothing caches, which
             * measured nothing but what the aggregate and the merged
             * downtime leave out (#12540). Those rows are read below.
             */
            includeMonitorStatusTimelines: false,
          });

          const notMonitoredResourceIdSet: Set<string> = new Set<string>(
            notMonitoredResourceIds,
          );

          const downtimeMonitorStatuses: Array<MonitorStatus> =
            statusPage.downtimeMonitorStatuses || [];

          /*
           * this endpoint reports uptime over an explicit [startDate, endDate] range, so events
           * have to be clipped to it and the denominator has to be the range itself. Without
           * this an open (endsAt = null) row that started before the range contributes its
           * entire duration to the downtime total.
           */
          const uptimeWindow: UptimeWindow = {
            startDate: startDate,
            endDate: endDate,
          };

          /*
           * A monitor group is down whenever at least one of its monitors
           * is, which the per-monitor aggregate cannot say, so its uptime is
           * merged over its monitors by the database - not from
           * monitorStatusTimelines, which arrive under one 10,000 row cap
           * across every monitor on the page, newest first. Asked here,
           * because the walk below is synchronous.
           */
          const mergedDowntimeByMonitorGroupId: Dictionary<MergedDowntimeTotals> =
            await this.getMergedDowntimeByMonitorGroupId({
              statusPageResources: statusPageResources,
              monitorsInGroup: monitorsInGroup,
              downtimeMonitorStatuses: downtimeMonitorStatuses,
              startDate: startDate,
              endDate: endDate,
            });

          /*
           * The rows of only the monitors measured from them below: a
           * monitor resource the aggregate has no day for, a monitor group
           * the merge left out. Normally none, and then nothing is read.
           */
          const monitorIdsMeasuredFromRows: Array<ObjectID> =
            StatusPageUptimeFallbackRows.getMonitorIds({
              statusPageResources: statusPageResources,
              monitorsInGroup: monitorsInGroup,
              uptimeDailyAggregate: uptimeDailyAggregate,
              mergedDowntimeByMonitorGroupId: mergedDowntimeByMonitorGroupId,
              uptimeWindow: uptimeWindow,
            });

          const monitorStatusTimelines: Array<MonitorStatusTimeline> =
            monitorIdsMeasuredFromRows.length > 0
              ? await StatusPageService.getMonitorStatusTimelineForStatusPage({
                  monitorIds: monitorIdsMeasuredFromRows,
                  startDate: startDate,
                  endDate: endDate,
                })
              : [];

          type ResourceUptime = {
            statusPageResourceId: ObjectID;
            uptimePercent: number | null;
            statusPageResourceName: string;
            currentStatus: MonitorStatus | null;
            /*
             * False when nothing checks the resource right now - its
             * monitor's monitoring is off, or every monitor of its monitor
             * group has it off - or nothing has checked it yet (#8899), so
             * the page draws it as Not monitored (yet) and its currentStatus
             * is null (FrozenMonitorResources).
             */
            isMonitored: boolean;
          };

          type StatusPageGroupUptime = {
            statusPageGroupId: ObjectID | null;
            parentStatusPageGroupId: ObjectID | null;
            uptimePercent: number | null;
            statusPageResourceUptimes: Array<ResourceUptime>;
            statusPageGroupName: string | null;
            currentStatus: MonitorStatus | null;
            // False when every resource beneath the group is not monitored.
            isMonitored: boolean;
          };

          type GetUptimeByStatusPageGroup = (data: {
            statusPageGroup: StatusPageGroup | null;
          }) => StatusPageGroupUptime;

          const getUptimeByStatusPageGroup: GetUptimeByStatusPageGroup =
            (data: {
              statusPageGroup: StatusPageGroup | null;
            }): StatusPageGroupUptime => {
              const groupUptime: StatusPageGroupUptime = {
                statusPageGroupId:
                  data && data.statusPageGroup
                    ? data.statusPageGroup?.id
                    : null,
                parentStatusPageGroupId:
                  data.statusPageGroup?.parentStatusPageGroupId || null,
                uptimePercent: null,
                statusPageResourceUptimes: [],
                statusPageGroupName: data.statusPageGroup?.name || null,
                currentStatus: null,
                isMonitored: true,
              };

              const group: StatusPageGroup | null = data.statusPageGroup;

              for (const resource of statusPageResources) {
                if (
                  (resource.statusPageGroupId &&
                    resource.statusPageGroupId.toString() &&
                    group &&
                    group._id?.toString() &&
                    group._id?.toString() ===
                      resource.statusPageGroupId.toString()) ||
                  (!resource.statusPageGroupId && !group)
                ) {
                  // if its not a monitor or a monitor group, then continue. This should ideally not happen.

                  if (!resource.monitor && !resource.monitorGroupId) {
                    continue;
                  }

                  const resourceUptime: ResourceUptime = {
                    statusPageResourceId: resource.id!,
                    uptimePercent: null,
                    statusPageResourceName:
                      resource.displayName || resource.monitor?.name || "",
                    currentStatus: null,
                    isMonitored: !FrozenMonitorResources.isNotMonitored(
                      resource,
                      notMonitoredResourceIdSet,
                    ),
                  };

                  // if its a monitor

                  const precision: UptimePrecision =
                    resource.uptimePercentPrecision ||
                    UptimePrecision.ONE_DECIMAL;

                  if (resource.monitor) {
                    let currentStatus: MonitorStatus | undefined =
                      monitorStatuses.find((status: MonitorStatus) => {
                        return (
                          status._id?.toString() ===
                          resource.monitor?.currentMonitorStatusId?.toString()
                        );
                      });

                    if (!currentStatus) {
                      currentStatus = new MonitorStatus();
                      currentStatus.name = "Operational";
                      currentStatus.color = Green;

                      resourceUptime.currentStatus = currentStatus;
                    } else {
                      resourceUptime.currentStatus = currentStatus;
                    }

                    if (!resource.showCurrentStatus) {
                      resourceUptime.currentStatus = null;
                    }

                    // Nothing checks it: the page draws it as Not monitored.
                    if (!resourceUptime.isMonitored) {
                      resourceUptime.currentStatus = null;
                    }

                    /*
                     * From the per-day aggregate, not monitorStatusTimelines:
                     * those rows come back under one 10,000 row cap across
                     * every monitor on the page, newest first, and on a page
                     * with a flapping monitor that is the last few days of the
                     * range - so the percentage would cover only those days.
                     * Null when the resource does not show its uptime.
                     */
                    resourceUptime.uptimePercent =
                      StatusPageResourceUptimeUtil.calculateUptimePercentOfResource(
                        {
                          statusPageResource: resource,
                          monitorStatusTimelines: monitorStatusTimelines,
                          precision: precision,
                          downtimeMonitorStatuses: downtimeMonitorStatuses,
                          monitorsInGroup: monitorsInGroup,
                          uptimeWindow: uptimeWindow,
                          uptimeDailyAggregate: uptimeDailyAggregate,
                        },
                      );

                    groupUptime.statusPageResourceUptimes.push(resourceUptime);
                  }

                  // if its a monitor group, then its uptime is merged over its monitors.

                  if (resource.monitorGroupId) {
                    let currentStatus: MonitorStatus | undefined =
                      monitorStatuses.find((status: MonitorStatus) => {
                        return (
                          status._id?.toString() ===
                          monitorGroupCurrentStatuses[
                            resource.monitorGroupId?.toString() || ""
                          ]?.toString()
                        );
                      });

                    if (!currentStatus) {
                      currentStatus = new MonitorStatus();
                      currentStatus.name = "Operational";
                      currentStatus.color = Green;

                      resourceUptime.currentStatus = currentStatus;
                    } else {
                      resourceUptime.currentStatus = currentStatus;
                    }

                    if (!resource.showCurrentStatus) {
                      resourceUptime.currentStatus = null;
                    }

                    // Nothing checks it: the page draws it as Not monitored.
                    if (!resourceUptime.isMonitored) {
                      resourceUptime.currentStatus = null;
                    }

                    if (resource.showUptimePercent) {
                      const merged: MergedDowntimeTotals | undefined =
                        mergedDowntimeByMonitorGroupId[
                          resource.monitorGroupId.toString()
                        ];

                      let uptimePercent: number | null = merged
                        ? UptimeUtil.calculateUptimePercentOfCoveredSeconds({
                            coveredSeconds: merged.coveredSeconds,
                            downtimeSeconds: merged.downtimeSeconds,
                            precision: precision,
                          })
                        : null;

                      /*
                       * Merged and nothing recorded - its monitors not
                       * checked yet, or off the whole range - is no uptime
                       * (null), never the 100% the rows read that time as
                       * (issue #8960). Only a group the merge left out falls
                       * back to its rows, as a monitor the aggregate has
                       * nothing for does.
                       */
                      if (!merged) {
                        const resourceStatusTimelines: Array<MonitorStatusTimeline> =
                          StatusPageResourceUptimeUtil.getMonitorStatusTimelineForResource(
                            {
                              statusPageResource: resource,
                              monitorStatusTimelines: monitorStatusTimelines,
                              monitorsInGroup: monitorsInGroup,
                            },
                          );

                        uptimePercent = UptimeUtil.calculateUptimePercentage(
                          resourceStatusTimelines,
                          precision,
                          downtimeMonitorStatuses,
                          uptimeWindow,
                        );
                      }

                      resourceUptime.uptimePercent = uptimePercent;
                    }

                    groupUptime.statusPageResourceUptimes.push(resourceUptime);
                  }
                }
              }

              return groupUptime;
            };

          const groupUptimes: Array<StatusPageGroupUptime> = [];

          for (const group of statusPageGroups) {
            groupUptimes.push(
              getUptimeByStatusPageGroup({ statusPageGroup: group }),
            );
          }

          /*
           * Groups nest, so a group's own uptime % / current status has to
           * cover every resource in its subtree, not just the resources
           * attached directly to it. statusPageResourceUptimes stays the
           * group's own resources - the nesting is reported through
           * parentStatusPageGroupId so callers can rebuild the tree.
           */
          const resourceUptimesByGroupId: Dictionary<Array<ResourceUptime>> =
            {};

          /*
           * Keyed the same way, so the loop below can look a group's uptime up
           * instead of scanning the whole list for it. A status page can carry
           * well over a thousand groups, and a scan per group is a scan of the
           * whole list per group.
           */
          const groupUptimeByGroupId: Dictionary<StatusPageGroupUptime> = {};

          for (const groupUptime of groupUptimes) {
            const groupId: string =
              groupUptime.statusPageGroupId?.toString() || "";

            resourceUptimesByGroupId[groupId] =
              groupUptime.statusPageResourceUptimes;
            groupUptimeByGroupId[groupId] = groupUptime;
          }

          /*
           * One index for every subtree walk below, rather than one
           * re-bucketing of the group list per group.
           */
          const statusPageGroupTreeIndex: StatusPageGroupTreeIndex =
            StatusPageGroupTreeUtil.buildIndex({
              statusPageGroups: statusPageGroups,
            });

          const groupStatusesById: Map<string, MonitorStatus | null> =
            StatusPageGroupStatusAggregationUtil.computeGroupStatuses({
              statusPageGroups: statusPageGroups,
              statusPageResources: statusPageResources,
              monitorStatuses: monitorStatuses,
              monitorGroupCurrentStatuses: monitorGroupCurrentStatuses,
              statusPageGroupTreeIndex: statusPageGroupTreeIndex,
              notMonitoredResourceIds: notMonitoredResourceIdSet,
            });

          for (const group of statusPageGroups) {
            const groupUptime: StatusPageGroupUptime | undefined =
              groupUptimeByGroupId[group.id?.toString() || ""];

            if (!groupUptime) {
              continue;
            }

            const resourceUptimesInSubtree: Array<ResourceUptime> =
              StatusPageGroupTreeUtil.getGroupAndDescendants({
                statusPageGroup: group,
                statusPageGroups: statusPageGroups,
                index: statusPageGroupTreeIndex,
              }).flatMap((groupInSubtree: StatusPageGroup) => {
                return (
                  resourceUptimesByGroupId[
                    groupInSubtree.id?.toString() || ""
                  ] || []
                );
              });

            if (group.showUptimePercent) {
              groupUptime.uptimePercent =
                UptimeUtil.calculateAvgUptimePercentage({
                  uptimePercentages: resourceUptimesInSubtree
                    .filter((resource: ResourceUptime) => {
                      return resource.uptimePercent !== null;
                    })
                    .map((resource: ResourceUptime) => {
                      return resource.uptimePercent || 0;
                    }),
                  precision:
                    group.uptimePercentPrecision || UptimePrecision.ONE_DECIMAL,
                });
            }

            /*
             * A group whose resources are all not monitored has no status:
             * the page draws it as Not monitored. One with any resource that
             * is checked takes its status from those alone, rolled up using
             * each group's statusAggregation rule across any nested sub-groups.
             */
            groupUptime.isMonitored =
              resourceUptimesInSubtree.length === 0 ||
              resourceUptimesInSubtree.some(
                (resourceUptime: ResourceUptime) => {
                  return resourceUptime.isMonitored;
                },
              );

            if (group.showCurrentStatus) {
              const groupId: string = group.id?.toString() || "";
              const aggregatedStatus: MonitorStatus | null = groupId
                ? groupStatusesById.get(groupId) ?? null
                : null;

              groupUptime.currentStatus = groupUptime.isMonitored
                ? aggregatedStatus ||
                  StatusPageResourceUptimeUtil.getWorstMonitorStatus({
                    monitorStatuses: [],
                  })
                : null;
            }
          }

          return Response.sendJsonObjectResponse(req, res, {
            statusPageResourceUptimes: [
              ...getUptimeByStatusPageGroup({ statusPageGroup: null })
                .statusPageResourceUptimes,
            ],
            groupUptimes: groupUptimes,
            startDate: startDate,
            endDate: endDate,
          });
        } catch (err) {
          next(err);
        }
      },
    );

    /*
     * Shared handler for the overview endpoint. Registered for both POST
     * (used by the status page SPA) and GET (machine-readable access for
     * crawlers / AI agents) so the authentication and authorization path
     * can never drift between the two methods. A GET's answer is its URL's
     * alone: it never reads req.body.
     */
    const overviewHandler: (
      req: ExpressRequest,
      res: ExpressResponse,
      next: NextFunction,
      options: { isGet: boolean },
    ) => Promise<void> = async (
      req: ExpressRequest,
      res: ExpressResponse,
      next: NextFunction,
      options: { isGet: boolean },
    ): Promise<void> => {
      try {
        const statusPageId: ObjectID = await resolveStatusPageIdOrThrow(
          req.params["statusPageIdOrDomain"] as string,
        );

        /*
         * checkHasReadAccess MUST stay before any cache read: it is what keeps
         * private pages, IP whitelists, and master passwords enforced on every
         * request even when the payload below is served from cache.
         */
        const access: { isOpenToEveryone: boolean } =
          await this.checkHasReadAccess({
            statusPageId: statusPageId,
            req: req,
          });

        /*
         * What the reader asks for: from the body of a POST, and from the
         * URL alone of a GET. A cache in front of OneUptime - the ingress's
         * micro-cache, a CDN - keeps a GET's answer by its URL, so a GET's
         * answer must depend on nothing else: one sent with a body naming
         * another zone was kept, and served to every visitor of that URL.
         */
        const asked: JSONObject | undefined = options.isGet
          ? undefined
          : (req.body as JSONObject | undefined);

        /*
         * The visitor's zone, so each bar of the uptime history is one of
         * their days: the status page sends it in the body; a GET can name
         * it with ?timezone=. Without one, the history is cut in UTC, as it
         * always was.
         */
        const encoded: PreEncodedJsonPayload =
          await this.getCachedEncodedOverviewResponse(statusPageId, {
            timezone: asked?.["timezone"] ?? req.query?.["timezone"],
            /*
             * With its timeline rows, unless the reader says false, from the
             * body of a POST or the query of a GET. The status page does: it
             * draws nothing from them (StatusPageOverviewTimelines, #12393).
             */
            withMonitorStatusTimelines: StatusPageOverviewTimelines.areAskedFor(
              asked?.[StatusPageOverviewTimelines.PARAMETER] ??
                req.query?.[StatusPageOverviewTimelines.PARAMETER],
            ),
          });

        const isPublicCacheable: boolean =
          options.isGet && access.isOpenToEveryone;

        return sendPreEncodedStatusPageJson(req, res, encoded, {
          cacheControl: isPublicCacheable
            ? PUBLIC_STATUS_PAGE_CACHE_CONTROL
            : undefined,
          setNoCache: !isPublicCacheable,
        });
      } catch (err) {
        next(err);
      }
    };

    const overviewApiPath: string = `${new this.entityType()
      .getCrudApiPath()
      ?.toString()}/overview/:statusPageIdOrDomain`;

    this.router.post(
      overviewApiPath,
      UserMiddleware.getPublicRouteUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        return await overviewHandler(req, res, next, { isGet: false });
      },
    );

    /*
     * GET variant of the overview endpoint. Same middleware and same handler
     * as the POST route above — private status pages are rejected for
     * unauthenticated callers exactly as they are on POST, and only truly
     * open public pages receive public edge Cache-Control + ETag.
     */
    this.router.get(
      overviewApiPath,
      UserMiddleware.getPublicRouteUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        return await overviewHandler(req, res, next, { isGet: true });
      },
    );

    /*
     * The page in brief (Types/StatusPage/StatusPageSummary): its overall
     * status, each resource's current status and whether maintenance in
     * progress affects it, the active incidents and the maintenance in
     * progress and to come. What a monitoring tool asks a page - another
     * OneUptime's External Status Page monitor among them - without the
     * overview's uptime history.
     *
     * It is the overview, cut down (StatusPageSummaryBuilder), read from the
     * same cache after the same read check, so it holds only what the page
     * shows, only for a reader the page lets in, and costs the page nothing
     * a visitor's view does not.
     */
    const summaryHandler: (
      req: ExpressRequest,
      res: ExpressResponse,
      next: NextFunction,
      options: { isGet: boolean },
    ) => Promise<void> = async (
      req: ExpressRequest,
      res: ExpressResponse,
      next: NextFunction,
      options: { isGet: boolean },
    ): Promise<void> => {
      try {
        const statusPageId: ObjectID = await resolveStatusPageIdOrThrow(
          req.params["statusPageIdOrDomain"] as string,
        );

        // Before any cache read, as for the overview.
        const access: { isOpenToEveryone: boolean } =
          await this.checkHasReadAccess({
            statusPageId: statusPageId,
            req: req,
          });

        // the overview without its uptime history, which the summary leaves out.
        const overviewBase: StatusPageOverviewBase =
          await this.getCachedOverviewBase(statusPageId);

        const encoded: PreEncodedJsonPayload =
          StatusPageOverviewCache.getOrBuildEncodedSummary({
            overview: overviewBase,
            build: (): JSONObject => {
              return StatusPageSummaryUtil.toJSON(
                StatusPageSummaryBuilder.fromOverview(overviewBase.response),
              );
            },
          });

        const isPublicCacheable: boolean =
          options.isGet && access.isOpenToEveryone;

        return sendPreEncodedStatusPageJson(req, res, encoded, {
          cacheControl: isPublicCacheable
            ? PUBLIC_STATUS_PAGE_CACHE_CONTROL
            : undefined,
          setNoCache: !isPublicCacheable,
        });
      } catch (err) {
        next(err);
      }
    };

    const summaryApiPath: string = `${new this.entityType()
      .getCrudApiPath()
      ?.toString()}/summary/:statusPageIdOrDomain`;

    this.router.get(
      summaryApiPath,
      UserMiddleware.getPublicRouteUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        return await summaryHandler(req, res, next, { isGet: true });
      },
    );

    this.router.post(
      summaryApiPath,
      UserMiddleware.getPublicRouteUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        return await summaryHandler(req, res, next, { isGet: false });
      },
    );

    /*
     * The subscriber's manage page (Update Subscription) reads and changes a
     * subscription through these two routes. They take the credential of the
     * link the page was opened from - {subscriberId}-{token}, split into its
     * two parts - and answer only for the subscription that token belongs to
     * (StatusPageSubscriberService.findSubscriberForManagePage): the
     * subscriber id is no secret, as every project member who may read
     * subscribers sees it, and it must not let them change one. The page's
     * own read check still comes first, so a private page also needs a
     * signed-in visitor.
     */
    this.router.put(
      `${new this.entityType()
        .getCrudApiPath()
        ?.toString()}/update-subscription/:statusPageId/:subscriberId/:token`,
      UserMiddleware.getPublicRouteUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          await this.subscribeToStatusPage(req);
          return Response.sendEmptySuccessResponse(req, res);
        } catch (err) {
          next(err);
        }
      },
    );

    this.router.post(
      `${new this.entityType()
        .getCrudApiPath()
        ?.toString()}/get-subscription/:statusPageId/:subscriberId/:token`,
      UserMiddleware.getPublicRouteUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const subscriber: StatusPageSubscriber =
            await this.getSubscriber(req);

          // A token-bearing answer: never let a shared cache keep it.
          Response.setNoCacheHeaders(res);

          return Response.sendEntityResponse(
            req,
            res,
            subscriber,
            StatusPageSubscriber,
          );
        } catch (err) {
          next(err);
        }
      },
    );

    this.router.post(
      `${new this.entityType()
        .getCrudApiPath()
        ?.toString()}/subscribe/:statusPageId`,
      UserMiddleware.getPublicRouteUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          await this.subscribeToStatusPage(req);

          return Response.sendEmptySuccessResponse(req, res);
        } catch (err) {
          // A sign-up refused for its rate limits says when to come back.
          PublicMessageRateLimit.setRetryAfterFor(res, err);
          next(err);
        }
      },
    );

    this.router.post(
      `${new this.entityType()
        .getCrudApiPath()
        ?.toString()}/manage-subscription/:statusPageId`,
      UserMiddleware.getPublicRouteUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          await this.manageExistingSubscription(req);

          return Response.sendEmptySuccessResponse(req, res);
        } catch (err) {
          // A link refused for its rate limits says when to come back.
          PublicMessageRateLimit.setRetryAfterFor(res, err);
          next(err);
        }
      },
    );

    /*
     * Forms attached to this status page (StatusPage.forms): list forms &
     * signed-in requests, read a form, submit a form, and follow up on a
     * request — all reusing the status page's own access check and
     * StatusPagePrivateUser session with no second sign-in.
     */
    const statusPageFormsBase: string = `${new this.entityType()
      .getCrudApiPath()
      ?.toString()}${STATUS_PAGE_FORMS_API_PREFIX}`;

    /*
     * These routes name a form by its id, not its share key, so the
     * per-form counter keys each form by its :formId: each visitor gets a
     * bucket per form, as on a form's own link (#13480). Read from
     * :shareKey, every form of every status page fell in one bucket per
     * address. The list of a page's forms names none, and counts under
     * "none". The per-address counter still counts every form together.
     */
    const formReadLimit: (
      req: ExpressRequest,
      res: ExpressResponse,
      next: NextFunction,
    ) => Promise<void> = FormRateLimit.getMiddleware(
      FormRateLimitBucket.Read,
      FormRateLimitFormSource.FormId,
    );

    const formWriteLimit: (
      req: ExpressRequest,
      res: ExpressResponse,
      next: NextFunction,
    ) => Promise<void> = FormRateLimit.getMiddleware(
      FormRateLimitBucket.Submit,
      FormRateLimitFormSource.FormId,
    );

    /*
     * An id in the address that is not an id names nothing, and is refused
     * before anything is read: a status page's with a sentence that says to
     * check the link, a form's with the answer every form a visitor may not
     * use gets.
     */
    const parseStatusPageObjectId: (
      raw: string | undefined,
      notFoundMessage: string,
    ) => ObjectID = (
      raw: string | undefined,
      notFoundMessage: string,
    ): ObjectID => {
      const text: string = (raw || "").trim();

      if (!ObjectID.isValidUUID(text)) {
        throw new NotFoundException(notFoundMessage);
      }

      return new ObjectID(text);
    };

    this.router.get(
      `${statusPageFormsBase}/:statusPageId`,
      formReadLimit,
      UserMiddleware.getPublicRouteUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          Response.setNoCacheHeaders(res);

          const statusPageId: ObjectID = parseStatusPageObjectId(
            req.params["statusPageId"],
            STATUS_PAGE_FORMS_PAGE_NOT_FOUND_MESSAGE,
          );

          const result: StatusPageFormsListResponse =
            await StatusPageForms.listFormsAndRequests({
              statusPageId: statusPageId,
              req: req,
              clientIp: resolveClientIp(req),
            });

          return Response.sendJsonObjectResponse(
            req,
            res,
            result as unknown as JSONObject,
          );
        } catch (err) {
          next(err);
        }
      },
    );

    this.router.get(
      `${statusPageFormsBase}/:statusPageId/:formId`,
      formReadLimit,
      UserMiddleware.getPublicRouteUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          Response.setNoCacheHeaders(res);

          const statusPageId: ObjectID = parseStatusPageObjectId(
            req.params["statusPageId"],
            STATUS_PAGE_FORMS_PAGE_NOT_FOUND_MESSAGE,
          );
          const formId: ObjectID = parseStatusPageObjectId(
            req.params["formId"],
            FORM_NOT_AVAILABLE_MESSAGE,
          );

          const form: PublicForm = await StatusPageForms.getForm({
            statusPageId: statusPageId,
            formId: formId,
            req: req,
            clientIp: resolveClientIp(req),
          });

          return Response.sendJsonObjectResponse(
            req,
            res,
            form as unknown as JSONObject,
          );
        } catch (err) {
          next(err);
        }
      },
    );

    this.router.post(
      `${statusPageFormsBase}/:statusPageId/:formId/submit`,
      FormAPI.requireJsonBody,
      formWriteLimit,
      UserMiddleware.getPublicRouteUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          Response.setNoCacheHeaders(res);

          const statusPageId: ObjectID = parseStatusPageObjectId(
            req.params["statusPageId"],
            STATUS_PAGE_FORMS_PAGE_NOT_FOUND_MESSAGE,
          );
          const formId: ObjectID = parseStatusPageObjectId(
            req.params["formId"],
            FORM_NOT_AVAILABLE_MESSAGE,
          );
          const clientIp: string | undefined = resolveClientIp(req);

          const result: PublicFormSubmissionResult =
            await StatusPageForms.submitForm({
              statusPageId: statusPageId,
              formId: formId,
              req: req,
              request: FormAPI.readSubmissionRequest(req.body),
              clientIp: clientIp,
              captchaRemoteIp: clientIp,
            });

          return Response.sendJsonObjectResponse(
            req,
            res,
            result as unknown as JSONObject,
          );
        } catch (err) {
          FormRateLimit.setRetryAfterFor(res, err);
          next(err);
        }
      },
    );

    this.router.post(
      `${statusPageFormsBase}/:statusPageId/:formId/follow-up`,
      FormAPI.requireJsonBody,
      formReadLimit,
      UserMiddleware.getPublicRouteUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          Response.setNoCacheHeaders(res);

          const statusPageId: ObjectID = parseStatusPageObjectId(
            req.params["statusPageId"],
            STATUS_PAGE_FORMS_PAGE_NOT_FOUND_MESSAGE,
          );
          const formId: ObjectID = parseStatusPageObjectId(
            req.params["formId"],
            FORM_NOT_AVAILABLE_MESSAGE,
          );

          const request: PublicFormRequest =
            await StatusPageForms.getFollowUpRequest({
              statusPageId: statusPageId,
              formId: formId,
              req: req,
              clientIp: resolveClientIp(req),
              access: FormAPI.readFollowUpAccess(req.body),
            });

          return Response.sendJsonObjectResponse(
            req,
            res,
            request as unknown as JSONObject,
          );
        } catch (err) {
          next(err);
        }
      },
    );

    this.router.post(
      `${statusPageFormsBase}/:statusPageId/:formId/follow-up/reply`,
      FormAPI.requireJsonBody,
      formWriteLimit,
      UserMiddleware.getPublicRouteUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          Response.setNoCacheHeaders(res);

          const statusPageId: ObjectID = parseStatusPageObjectId(
            req.params["statusPageId"],
            STATUS_PAGE_FORMS_PAGE_NOT_FOUND_MESSAGE,
          );
          const formId: ObjectID = parseStatusPageObjectId(
            req.params["formId"],
            FORM_NOT_AVAILABLE_MESSAGE,
          );
          const body: Record<string, unknown> = FormAPI.readFollowUpBody(
            req.body,
          );

          const request: PublicFormRequest =
            await StatusPageForms.replyToFollowUpRequest({
              statusPageId: statusPageId,
              formId: formId,
              req: req,
              clientIp: resolveClientIp(req),
              access: FormAPI.readFollowUpAccess(req.body),
              answers: body["answers"],
            });

          return Response.sendJsonObjectResponse(
            req,
            res,
            request as unknown as JSONObject,
          );
        } catch (err) {
          FormRateLimit.setRetryAfterFor(res, err);
          next(err);
        }
      },
    );

    this.router.post(
      `${statusPageFormsBase}/:statusPageId/:formId/follow-up/people`,
      FormAPI.requireJsonBody,
      formWriteLimit,
      UserMiddleware.getPublicRouteUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          Response.setNoCacheHeaders(res);

          const statusPageId: ObjectID = parseStatusPageObjectId(
            req.params["statusPageId"],
            STATUS_PAGE_FORMS_PAGE_NOT_FOUND_MESSAGE,
          );
          const formId: ObjectID = parseStatusPageObjectId(
            req.params["formId"],
            FORM_NOT_AVAILABLE_MESSAGE,
          );
          const body: Record<string, unknown> = FormAPI.readFollowUpBody(
            req.body,
          );

          const request: PublicFormRequest =
            await StatusPageForms.addFollowUpPerson({
              statusPageId: statusPageId,
              formId: formId,
              req: req,
              clientIp: resolveClientIp(req),
              access: FormAPI.readFollowUpAccess(req.body),
              email: body["email"],
              name: body["name"],
            });

          return Response.sendJsonObjectResponse(
            req,
            res,
            request as unknown as JSONObject,
          );
        } catch (err) {
          PublicMessageRateLimit.setRetryAfterFor(res, err);
          FormRateLimit.setRetryAfterFor(res, err);
          next(err);
        }
      },
    );

    this.router.post(
      `${statusPageFormsBase}/:statusPageId/:formId/follow-up/stop`,
      FormAPI.requireJsonBody,
      formWriteLimit,
      UserMiddleware.getPublicRouteUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          Response.setNoCacheHeaders(res);

          const statusPageId: ObjectID = parseStatusPageObjectId(
            req.params["statusPageId"],
            STATUS_PAGE_FORMS_PAGE_NOT_FOUND_MESSAGE,
          );
          const formId: ObjectID = parseStatusPageObjectId(
            req.params["formId"],
            FORM_NOT_AVAILABLE_MESSAGE,
          );

          await StatusPageForms.stopFollowingRequest({
            statusPageId: statusPageId,
            formId: formId,
            req: req,
            clientIp: resolveClientIp(req),
            access: FormAPI.readFollowUpAccess(req.body),
          });

          return Response.sendEmptySuccessResponse(req, res);
        } catch (err) {
          next(err);
        }
      },
    );

    /*
     * The lists a page's tabs read - its incidents, episodes, scheduled
     * maintenance events and announcements - and each item of them by its
     * id. The status page app reads them with GET (#12391); POST answers the
     * same, for a tab still running the app from before. One handler for
     * both, so the two can never answer differently; neither reads req.body.
     *
     * The reader's access is checked before any copy is asked for
     * (getIncidents and the others). A GET of a page open to everyone carries
     * a public Cache-Control and an ETag: a browser keeps it for a few seconds,
     * then asks again with If-None-Match and gets 304 while nothing changed,
     * and a cache in front of OneUptime - a CDN, or the ingress's
     * micro-cache - answers a crowd from one copy. Any other page's answer,
     * and every POST, is no-store, as before. The JSON is encoded and
     * gzipped once per kept copy (encodeJsonOnce), not on every request.
     */
    const shownListHandler: (
      list: ShownList,
      options: { isGet: boolean },
    ) => (
      req: ExpressRequest,
      res: ExpressResponse,
      next: NextFunction,
    ) => Promise<void> = (
      list: ShownList,
      options: { isGet: boolean },
    ): ((
      req: ExpressRequest,
      res: ExpressResponse,
      next: NextFunction,
    ) => Promise<void>) => {
      return async (
        req: ExpressRequest,
        res: ExpressResponse,
        next: NextFunction,
      ): Promise<void> => {
        try {
          const statusPageId: ObjectID = await resolveStatusPageIdOrThrow(
            req.params["statusPageIdOrDomain"] as string,
          );

          const itemId: ObjectID | null = list.itemIdParam
            ? new ObjectID(req.params[list.itemIdParam] as string)
            : null;

          const shown: ShownToReader = await list.read(
            statusPageId,
            itemId,
            req,
          );

          const isPublicCacheable: boolean =
            options.isGet && shown.isOpenToEveryone;

          return sendPreEncodedStatusPageJson(
            req,
            res,
            encodeJsonOnce(shown.response),
            {
              cacheControl: isPublicCacheable
                ? PUBLIC_STATUS_PAGE_CACHE_CONTROL
                : undefined,
              setNoCache: !isPublicCacheable,
            },
          );
        } catch (err) {
          next(err);
        }
      };
    };

    const incidents: ShownList = {
      read: (
        statusPageId: ObjectID,
        incidentId: ObjectID | null,
        req: ExpressRequest,
      ): Promise<ShownToReader> => {
        return this.getIncidents(statusPageId, incidentId, req);
      },
    };

    const episodes: ShownList = {
      read: (
        statusPageId: ObjectID,
        episodeId: ObjectID | null,
        req: ExpressRequest,
      ): Promise<ShownToReader> => {
        return this.getEpisodes(statusPageId, episodeId, req);
      },
    };

    const scheduledMaintenanceEvents: ShownList = {
      read: (
        statusPageId: ObjectID,
        scheduledMaintenanceId: ObjectID | null,
        req: ExpressRequest,
      ): Promise<ShownToReader> => {
        return this.getScheduledMaintenanceEvents(
          statusPageId,
          scheduledMaintenanceId,
          req,
        );
      },
    };

    const announcements: ShownList = {
      read: (
        statusPageId: ObjectID,
        announcementId: ObjectID | null,
        req: ExpressRequest,
      ): Promise<ShownToReader> => {
        return this.getAnnouncements(statusPageId, announcementId, req);
      },
    };

    const statusPageApiPath: string = `${new this.entityType()
      .getCrudApiPath()
      ?.toString()}`;

    // Each verb by its name, so the routes guard reads both (ProductCustomRoutesGuard).
    const incidentsListApiPath: string = `${statusPageApiPath}/incidents/:statusPageIdOrDomain`;

    this.router.get(
      incidentsListApiPath,
      UserMiddleware.getPublicRouteUserMiddleware,
      shownListHandler(incidents, { isGet: true }),
    );

    this.router.post(
      incidentsListApiPath,
      UserMiddleware.getPublicRouteUserMiddleware,
      shownListHandler(incidents, { isGet: false }),
    );

    const incidentApiPath: string = `${incidentsListApiPath}/:incidentId`;

    this.router.get(
      incidentApiPath,
      UserMiddleware.getPublicRouteUserMiddleware,
      shownListHandler(
        { ...incidents, itemIdParam: "incidentId" },
        { isGet: true },
      ),
    );

    this.router.post(
      incidentApiPath,
      UserMiddleware.getPublicRouteUserMiddleware,
      shownListHandler(
        { ...incidents, itemIdParam: "incidentId" },
        { isGet: false },
      ),
    );

    const episodesListApiPath: string = `${statusPageApiPath}/episodes/:statusPageIdOrDomain`;

    this.router.get(
      episodesListApiPath,
      UserMiddleware.getPublicRouteUserMiddleware,
      shownListHandler(episodes, { isGet: true }),
    );

    this.router.post(
      episodesListApiPath,
      UserMiddleware.getPublicRouteUserMiddleware,
      shownListHandler(episodes, { isGet: false }),
    );

    const episodeApiPath: string = `${episodesListApiPath}/:episodeId`;

    this.router.get(
      episodeApiPath,
      UserMiddleware.getPublicRouteUserMiddleware,
      shownListHandler(
        { ...episodes, itemIdParam: "episodeId" },
        { isGet: true },
      ),
    );

    this.router.post(
      episodeApiPath,
      UserMiddleware.getPublicRouteUserMiddleware,
      shownListHandler(
        { ...episodes, itemIdParam: "episodeId" },
        { isGet: false },
      ),
    );

    const scheduledMaintenanceEventsListApiPath: string = `${statusPageApiPath}/scheduled-maintenance-events/:statusPageIdOrDomain`;

    this.router.get(
      scheduledMaintenanceEventsListApiPath,
      UserMiddleware.getPublicRouteUserMiddleware,
      shownListHandler(scheduledMaintenanceEvents, { isGet: true }),
    );

    this.router.post(
      scheduledMaintenanceEventsListApiPath,
      UserMiddleware.getPublicRouteUserMiddleware,
      shownListHandler(scheduledMaintenanceEvents, { isGet: false }),
    );

    const scheduledMaintenanceEventApiPath: string = `${scheduledMaintenanceEventsListApiPath}/:scheduledMaintenanceId`;

    this.router.get(
      scheduledMaintenanceEventApiPath,
      UserMiddleware.getPublicRouteUserMiddleware,
      shownListHandler(
        {
          ...scheduledMaintenanceEvents,
          itemIdParam: "scheduledMaintenanceId",
        },
        { isGet: true },
      ),
    );

    this.router.post(
      scheduledMaintenanceEventApiPath,
      UserMiddleware.getPublicRouteUserMiddleware,
      shownListHandler(
        {
          ...scheduledMaintenanceEvents,
          itemIdParam: "scheduledMaintenanceId",
        },
        { isGet: false },
      ),
    );

    const announcementsListApiPath: string = `${statusPageApiPath}/announcements/:statusPageIdOrDomain`;

    this.router.get(
      announcementsListApiPath,
      UserMiddleware.getPublicRouteUserMiddleware,
      shownListHandler(announcements, { isGet: true }),
    );

    this.router.post(
      announcementsListApiPath,
      UserMiddleware.getPublicRouteUserMiddleware,
      shownListHandler(announcements, { isGet: false }),
    );

    const announcementApiPath: string = `${announcementsListApiPath}/:announcementId`;

    this.router.get(
      announcementApiPath,
      UserMiddleware.getPublicRouteUserMiddleware,
      shownListHandler(
        { ...announcements, itemIdParam: "announcementId" },
        { isGet: true },
      ),
    );

    this.router.post(
      announcementApiPath,
      UserMiddleware.getPublicRouteUserMiddleware,
      shownListHandler(
        { ...announcements, itemIdParam: "announcementId" },
        { isGet: false },
      ),
    );
  }

  /*
   * POST /status-page/listing-monitors: which of the caller's readable status
   * pages list some monitors (StatusPagesListingMonitorsBuilder).
   */
  private async getStatusPagesListingMonitors(
    req: ExpressRequest,
    res: ExpressResponse,
  ): Promise<void> {
    /*
     * The answer is for one project, and the reads it is built from are
     * bounded by the caller's permissions in that project, so the request is
     * never treated as multi-tenant.
     */
    const props: DatabaseCommonInteractionProps = {
      ...(await CommonAPI.getDatabaseCommonInteractionProps(req)),
      isMultiTenantRequest: false,
    };

    /*
     * A member of the project, or one of its API keys. What either may see
     * is then bounded by the monitor and status page reads below.
     */
    const projectId: ObjectID =
      CommonAPI.assertAuthenticatedProjectPrincipal(props);

    const request: StatusPagesListingMonitorsRequest =
      StatusPagesListingMonitorsBuilder.parseRequest({
        body: req.body,
        projectId: projectId,
        props: props,
      });

    const result: StatusPagesListingMonitorsResult =
      await StatusPagesListingMonitorsBuilder.build(request);

    Response.setNoCacheHeaders(res);

    return Response.sendJsonObjectResponse(
      req,
      res,
      StatusPagesListingMonitors.toJSON(result),
    );
  }

  @CaptureSpan()
  public async getScheduledMaintenanceEvents(
    statusPageId: ObjectID,
    scheduledMaintenanceId: ObjectID | null,
    req: ExpressRequest,
  ): Promise<ShownToReader> {
    const access: { isOpenToEveryone: boolean } = await this.checkHasReadAccess(
      {
        statusPageId: statusPageId,
        req: req,
      },
    );

    // The list, or an event of it, after the reader's access is checked.
    const response: JSONObject =
      await StatusPageAPI.scheduledMaintenanceListCache.getOrRead({
        statusPageId: statusPageId,
        variant: itemVariantOf(scheduledMaintenanceId),
        readProjectId: (): Promise<ObjectID | null> => {
          return StatusPageService.getProjectIdOfStatusPage(statusPageId);
        },
        read: (): Promise<JSONObject> => {
          return StatusPageAPI.readShownScheduledMaintenanceEvents({
            statusPageId: statusPageId,
            scheduledMaintenanceId: scheduledMaintenanceId,
          });
        },
        shouldKeep: keepItemsShown(
          scheduledMaintenanceId,
          "scheduledMaintenanceEvents",
        ),
      });

    return {
      response: response,
      isOpenToEveryone: access.isOpenToEveryone,
    };
  }

  /*
   * The scheduled maintenance events a status page shows, as its Scheduled
   * Maintenance page reads them: the events of its history window, every
   * event still to come and every event in progress - or the one event
   * asked for - with their public notes, state timelines, the page's
   * resources and the project's states. Everything a page shows goes
   * through StatusPageVisibilityQuery here.
   *
   * It does not ask who is reading: a caller checks the reader may read the
   * page first, as getScheduledMaintenanceEvents above does, and the status
   * page's maintenance calendar (StatusPageMaintenanceCalendarFeed) does
   * with the same StatusPageService.hasReadAccess - so the calendar holds
   * exactly what the page shows, and nothing it does not.
   */
  public static async readShownScheduledMaintenanceEvents(data: {
    statusPageId: ObjectID;
    scheduledMaintenanceId: ObjectID | null;
  }): Promise<JSONObject> {
    const statusPageId: ObjectID = data.statusPageId;
    const scheduledMaintenanceId: ObjectID | null = data.scheduledMaintenanceId;

    const statusPage: StatusPage | null = await StatusPageService.findOneBy({
      query: {
        _id: statusPageId.toString(),
      },
      select: {
        _id: true,
        projectId: true,
        showScheduledEventHistoryInDays: true,
        showScheduledEventLabelsOnStatusPage: true,
        showScheduledMaintenanceEventsOnStatusPage: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!statusPage) {
      throw new BadDataException("Status Page not found");
    }

    if (!statusPage.showScheduledMaintenanceEventsOnStatusPage) {
      throw new BadDataException(
        "Maintenance events are not enabled on this status page",
      );
    }

    // get monitors on status page.
    const statusPageResources: Array<StatusPageResource> =
      await StatusPageService.getStatusPageResources({
        statusPageId: statusPageId,
      });

    // check if status page has active scheduled events.
    const today: Date = OneUptimeDate.getCurrentDate();
    // The window the page names too (Common/Utils/StatusPage/HistoryWindow).
    const historyInDays: number = getStatusPageHistoryInDays(
      statusPage.showScheduledEventHistoryInDays,
    );
    const historyDays: Date = OneUptimeDate.getSomeDaysAgo(historyInDays);

    /*
     * Only events the page shows (StatusPageVisibilityQuery): one asked for
     * by its id too. By id there is no history window, so a link to an
     * older event keeps working - but an event hidden from status pages, or
     * not published on them yet, is not one this page shows, however it is
     * asked for. Every read below asks as of the same moment.
     */
    let query: Query<ScheduledMaintenance> =
      StatusPageVisibilityQuery.shownScheduledMaintenance(
        {
          startsAt: QueryHelper.inBetween(historyDays, today),
          statusPages: [statusPageId] as any,
          projectId: statusPage.projectId!,
        },
        { now: today },
      );

    if (scheduledMaintenanceId) {
      query = StatusPageVisibilityQuery.shownScheduledMaintenance(
        {
          _id: scheduledMaintenanceId.toString(),
          statusPages: [statusPageId] as any,
          projectId: statusPage.projectId!,
        },
        { now: today },
      );
    }

    let scheduledEventsSelect: Select<ScheduledMaintenance> = {
      createdAt: true,
      /*
       * When the event was last written, and how many times: what tells a
       * calendar app holding it that it changed (MaintenanceCalendar).
       */
      updatedAt: true,
      version: true,
      title: true,
      description: true,
      _id: true,
      endsAt: true,
      startsAt: true,
      currentScheduledMaintenanceState: {
        _id: true,
        name: true,
        color: true,
        order: true,
        isScheduledState: true,
        isOngoingState: true,
        isEndedState: true,
        isResolvedState: true,
      },
      monitors: {
        _id: true,
      },
    };

    if (statusPage.showScheduledEventLabelsOnStatusPage) {
      scheduledEventsSelect = {
        ...scheduledEventsSelect,
        labels: {
          name: true,
          color: true,
        },
      };
    }

    const scheduledMaintenanceEvents: Array<ScheduledMaintenance> =
      await ScheduledMaintenanceService.findBy({
        query: query,
        select: scheduledEventsSelect,
        sort: {
          startsAt: SortOrder.Descending,
        },

        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: {
          isRoot: true,
        },
      });

    /*
     * The project's states, in their order, with their built-in flags: what
     * tells which events are in progress (Common/Utils/
     * ScheduledMaintenanceStart), here and on the page that sorts them into
     * ongoing, upcoming and completed.
     */
    const scheduledEventStates: Array<ScheduledMaintenanceState> =
      await ScheduledMaintenanceStateService.getAllScheduledMaintenanceStates({
        projectId: statusPage.projectId!,
        props: {
          isRoot: true,
        },
      });

    // An event read by two of the reads below is listed once.
    const addEvents: (events: Array<ScheduledMaintenance>) => void = (
      events: Array<ScheduledMaintenance>,
    ): void => {
      for (const event of events) {
        const eventId: string | undefined = event.id?.toString();

        if (
          eventId &&
          scheduledMaintenanceEvents.some(
            (listed: ScheduledMaintenance): boolean => {
              return listed.id?.toString() === eventId;
            },
          )
        ) {
          continue;
        }

        scheduledMaintenanceEvents.push(event);
      }
    };

    // If there is no scheduledMaintenanceId, then fetch all future scheduled events.
    if (!scheduledMaintenanceId) {
      /*
       * Every event still to come: waiting for its start, in the scheduled
       * state or a state of the project's own placed after Scheduled and
       * before Ongoing, such as "Confirmed" (Common/Utils/
       * ScheduledMaintenanceStart.isWaitingToStart). Asked for by the
       * scheduled flag alone, an event moved on to "Confirmed" dropped off
       * the page - and its RSS and Atom feeds - until it started.
       */
      const waitingStateIds: Array<ObjectID> =
        ScheduledMaintenanceStartUtil.getWaitingToStartStateIds({
          states: scheduledEventStates,
        });

      if (waitingStateIds.length > 0) {
        addEvents(
          await ScheduledMaintenanceService.findBy({
            query: StatusPageVisibilityQuery.shownScheduledMaintenance(
              {
                currentScheduledMaintenanceStateId:
                  QueryHelper.any(waitingStateIds),
                statusPages: [statusPageId] as any,
                projectId: statusPage.projectId!,
              },
              { now: today },
            ),
            select: scheduledEventsSelect,
            sort: {
              createdAt: SortOrder.Ascending,
            },
            skip: 0,
            limit: LIMIT_PER_PROJECT,
            props: {
              isRoot: true,
            },
          }),
        );
      }

      /*
       * And every event in progress, however long ago it started: a long
       * window - or one started early, by hand - is ongoing now, as the
       * overview shows it, while the history window above would leave it
       * out of this list and the RSS and Atom feeds built from it.
       */
      const inProgressStateIds: Array<ObjectID> =
        ScheduledMaintenanceStartUtil.getInProgressStateIds({
          states: scheduledEventStates,
        });

      if (inProgressStateIds.length > 0) {
        addEvents(
          await ScheduledMaintenanceService.findBy({
            query: StatusPageVisibilityQuery.shownScheduledMaintenance(
              {
                currentScheduledMaintenanceStateId:
                  QueryHelper.any(inProgressStateIds),
                statusPages: [statusPageId] as any,
                projectId: statusPage.projectId!,
              },
              { now: today },
            ),
            select: scheduledEventsSelect,
            sort: {
              startsAt: SortOrder.Descending,
            },
            skip: 0,
            limit: LIMIT_PER_PROJECT,
            props: {
              isRoot: true,
            },
          }),
        );
      }
    }

    const scheduledMaintenanceEventsOnStatusPage: Array<ObjectID> =
      scheduledMaintenanceEvents.map((event: ScheduledMaintenance) => {
        return event.id!;
      });

    let scheduledMaintenanceEventsPublicNotes: Array<ScheduledMaintenancePublicNote> =
      [];

    if (scheduledMaintenanceEventsOnStatusPage.length > 0) {
      scheduledMaintenanceEventsPublicNotes =
        await ScheduledMaintenancePublicNoteService.findBy({
          query: {
            scheduledMaintenanceId: QueryHelper.any(
              scheduledMaintenanceEventsOnStatusPage,
            ),
            projectId: statusPage.projectId!,
            // Published notes only: one waiting for approval is shown nowhere.
            isPublished: true,
          },
          select: {
            postedAt: true,
            note: true,
            scheduledMaintenanceId: true,
            attachments: {
              _id: true,
              name: true,
            },
          },
          sort: {
            postedAt: SortOrder.Ascending,
          },
          skip: 0,
          limit: LIMIT_PER_PROJECT,
          props: {
            isRoot: true,
          },
        });
    }

    let scheduledMaintenanceStateTimelines: Array<ScheduledMaintenanceStateTimeline> =
      [];

    if (scheduledMaintenanceEventsOnStatusPage.length > 0) {
      scheduledMaintenanceStateTimelines =
        await ScheduledMaintenanceStateTimelineService.findBy({
          query: {
            scheduledMaintenanceId: QueryHelper.any(
              scheduledMaintenanceEventsOnStatusPage,
            ),
            projectId: statusPage.projectId!,
          },
          select: {
            _id: true,
            createdAt: true,
            startsAt: true,
            scheduledMaintenanceId: true,
            scheduledMaintenanceState: {
              _id: true,
              name: true,
              color: true,
              order: true,
              isScheduledState: true,
              isOngoingState: true,
              isEndedState: true,
              isResolvedState: true,
            },
          },

          sort: {
            startsAt: SortOrder.Descending, // newer state changes first
          },
          skip: 0,
          limit: LIMIT_PER_PROJECT,
          props: {
            isRoot: true,
          },
        });
    }

    const monitorGroupIds: Array<ObjectID> = statusPageResources
      .map((resource: StatusPageResource) => {
        return resource.monitorGroupId!;
      })
      .filter((id: ObjectID) => {
        return Boolean(id); // remove nulls
      });

    // get monitors in the group.
    const monitorsInGroup: Dictionary<Array<ObjectID>> = {};

    // get monitor status charts.
    const monitorsOnStatusPage: Array<ObjectID> = statusPageResources
      .map((monitor: StatusPageResource) => {
        return monitor.monitorId!;
      })
      .filter((id: ObjectID) => {
        return Boolean(id); // remove nulls
      });

    // Batched: one query for all monitor groups instead of one per group.
    const monitorIdsByGroupId: Dictionary<Array<ObjectID>> =
      await MonitorGroupService.getMonitorIdsInMonitorGroups(monitorGroupIds);

    for (const monitorGroupId of monitorGroupIds) {
      // get monitors in the group.

      const monitorsInGroupIds: Array<ObjectID> =
        monitorIdsByGroupId[monitorGroupId.toString()] || [];

      for (const monitorId of monitorsInGroupIds) {
        if (
          !monitorsOnStatusPage.find((item: ObjectID) => {
            return item.toString() === monitorId.toString();
          })
        ) {
          monitorsOnStatusPage.push(monitorId);
        }
      }

      monitorsInGroup[monitorGroupId.toString()] = monitorsInGroupIds;
    }

    const response: JSONObject = {
      [HISTORY_IN_DAYS_RESPONSE_KEY]: historyInDays,
      scheduledMaintenanceEventsPublicNotes: BaseModel.toJSONArray(
        scheduledMaintenanceEventsPublicNotes,
        ScheduledMaintenancePublicNote,
      ),
      scheduledMaintenanceStates: BaseModel.toJSONArray(
        scheduledEventStates,
        ScheduledMaintenanceState,
      ),
      scheduledMaintenanceEvents: BaseModel.toJSONArray(
        scheduledMaintenanceEvents,
        ScheduledMaintenance,
      ),
      statusPageResources: BaseModel.toJSONArray(
        statusPageResources,
        StatusPageResource,
      ),
      scheduledMaintenanceStateTimelines: BaseModel.toJSONArray(
        scheduledMaintenanceStateTimelines,
        ScheduledMaintenanceStateTimeline,
      ),
      monitorsInGroup: JSONFunctions.serialize(monitorsInGroup),
    };

    return response;
  }

  @CaptureSpan()
  public async getAnnouncements(
    statusPageId: ObjectID,
    announcementId: ObjectID | null,
    req: ExpressRequest,
  ): Promise<ShownToReader> {
    const access: { isOpenToEveryone: boolean } = await this.checkHasReadAccess(
      {
        statusPageId: statusPageId,
        req: req,
      },
    );

    // The list, or an announcement of it, after the reader's access is checked.
    const response: JSONObject =
      await StatusPageAPI.announcementListCache.getOrRead({
        statusPageId: statusPageId,
        variant: itemVariantOf(announcementId),
        readProjectId: (): Promise<ObjectID | null> => {
          return StatusPageService.getProjectIdOfStatusPage(statusPageId);
        },
        read: (): Promise<JSONObject> => {
          return this.readShownAnnouncements(statusPageId, announcementId);
        },
        shouldKeep: keepItemsShown(announcementId, "announcements"),
      });

    return {
      response: response,
      isOpenToEveryone: access.isOpenToEveryone,
    };
  }

  /*
   * The announcements a status page shows, as its Announcements tab reads
   * them - or the one asked for. It does not ask who is reading: its caller
   * checks first (getAnnouncements).
   */
  @CaptureSpan()
  public async readShownAnnouncements(
    statusPageId: ObjectID,
    announcementId: ObjectID | null,
  ): Promise<JSONObject> {
    const statusPage: StatusPage | null = await StatusPageService.findOneBy({
      query: {
        _id: statusPageId.toString(),
      },
      select: {
        _id: true,
        projectId: true,
        showAnnouncementHistoryInDays: true,
        showAnnouncementsOnStatusPage: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!statusPage) {
      throw new BadDataException("Status Page not found");
    }

    if (!statusPage.showAnnouncementsOnStatusPage) {
      throw new BadDataException(
        "Announcements are not enabled for this status page.",
      );
    }

    // check if status page has active announcement.

    const today: Date = OneUptimeDate.getCurrentDate();
    // The window the page names too (Common/Utils/StatusPage/HistoryWindow).
    const historyInDays: number = getStatusPageHistoryInDays(
      statusPage.showAnnouncementHistoryInDays,
    );
    const historyDays: Date = OneUptimeDate.getSomeDaysAgo(historyInDays);

    /*
     * Only announcements the page shows (StatusPageVisibilityQuery): one
     * asked for by its id too. By id there is no history window, so a link
     * to an older announcement keeps working - but one scheduled for later
     * is not shown yet, however it is asked for.
     */
    let query: Query<StatusPageAnnouncement> =
      StatusPageVisibilityQuery.shownAnnouncements(
        {
          statusPages: [statusPageId] as any,
          projectId: statusPage.projectId!,
        },
        { since: historyDays, now: today },
      );

    if (announcementId) {
      query = StatusPageVisibilityQuery.shownAnnouncements(
        {
          statusPages: [statusPageId] as any,
          _id: announcementId.toString(),
          projectId: statusPage.projectId!,
        },
        { now: today },
      );
    }

    const announcements: Array<StatusPageAnnouncement> =
      await StatusPageAnnouncementService.findBy({
        query: query,
        select: {
          createdAt: true,
          title: true,
          description: true,
          _id: true,
          showAnnouncementAt: true,
          endAnnouncementAt: true,
          /*
           * The id alone: the page names what an announcement affects by its
           * resources' names (StatusPageAffectedResources), and a monitor's
           * own name is the team's, which the page never shows.
           */
          monitors: {
            _id: true,
          },
          attachments: {
            _id: true,
            name: true,
          },
        },
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: {
          isRoot: true,
        },
      });

    // get monitors on status page, leaving out archived ones.
    const statusPageResources: Array<StatusPageResource> =
      FrozenMonitorResources.withoutArchivedMonitors(
        await StatusPageResourceService.findBy({
          query: {
            statusPageId: statusPageId,
          },
          select: {
            statusPageGroupId: true,
            statusPageGroup: {
              name: true,
              viewMode: true,
              rowAxisLabel: true,
              columnAxisLabel: true,
            },
            monitorId: true,
            displayTooltip: true,
            displayDescription: true,
            displayName: true,
            rowAxisValue: true,
            columnAxisValue: true,
            monitorGroupId: true,
            monitor: {
              _id: true,
              currentMonitorStatusId: true,
              isArchived: true,
              ...MONITORING_OFF_SELECT,
            },
          },

          skip: 0,
          limit: LIMIT_PER_PROJECT,
          props: {
            isRoot: true,
          },
        }),
      );

    const monitorGroupIds: Array<ObjectID> = statusPageResources
      .map((resource: StatusPageResource) => {
        return resource.monitorGroupId!;
      })
      .filter((id: ObjectID) => {
        return Boolean(id); // remove nulls
      });

    // get monitors in the group.
    const monitorsInGroup: Dictionary<Array<ObjectID>> = {};

    // get monitor status charts.
    const monitorsOnStatusPage: Array<ObjectID> = statusPageResources
      .map((monitor: StatusPageResource) => {
        return monitor.monitorId!;
      })
      .filter((id: ObjectID) => {
        return Boolean(id); // remove nulls
      });

    // Batched: one query for all monitor groups instead of one per group.
    const monitorIdsByGroupId: Dictionary<Array<ObjectID>> =
      await MonitorGroupService.getMonitorIdsInMonitorGroups(monitorGroupIds);

    for (const monitorGroupId of monitorGroupIds) {
      // get monitors in the group.

      const monitorsInGroupIds: Array<ObjectID> =
        monitorIdsByGroupId[monitorGroupId.toString()] || [];

      for (const monitorId of monitorsInGroupIds) {
        if (
          !monitorsOnStatusPage.find((item: ObjectID) => {
            return item.toString() === monitorId.toString();
          })
        ) {
          monitorsOnStatusPage.push(monitorId);
        }
      }

      monitorsInGroup[monitorGroupId.toString()] = monitorsInGroupIds;
    }

    const response: JSONObject = {
      [HISTORY_IN_DAYS_RESPONSE_KEY]: historyInDays,
      announcements: BaseModel.toJSONArray(
        announcements,
        StatusPageAnnouncement,
      ),
      statusPageResources: BaseModel.toJSONArray(
        statusPageResources,
        StatusPageResource,
      ),
      monitorsInGroup: JSONFunctions.serialize(monitorsInGroup),
    };

    return response;
  }

  @CaptureSpan()
  public async manageExistingSubscription(req: ExpressRequest): Promise<void> {
    const statusPageId: ObjectID = new ObjectID(
      req.params["statusPageId"] as string,
    );

    logger.debug(
      `Managing Existing Subscription for Status Page: ${statusPageId}`,
      getLogAttributesFromRequest(req as any),
    );

    await this.checkHasReadAccess({
      statusPageId: statusPageId,
      req: req,
    });

    const statusPage: StatusPage | null = await StatusPageService.findOneBy({
      query: {
        _id: statusPageId.toString(),
      },
      select: {
        _id: true,
        projectId: true,
        enableEmailSubscribers: true,
        enableSlackSubscribers: true,
        enableMicrosoftTeamsSubscribers: true,
        enableWebhookSubscribers: true,
        enableSmsSubscribers: true,
        allowSubscribersToChooseResources: true,
        allowSubscribersToChooseEventTypes: true,
        showSubscriberPageOnStatusPage: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!statusPage) {
      logger.debug(
        `Status page not found with ID: ${statusPageId}`,
        getLogAttributesFromRequest(req as any),
      );
      throw new BadDataException("Status Page not found");
    }

    if (!statusPage.showSubscriberPageOnStatusPage) {
      logger.debug(
        `Subscriber page not enabled for status page with ID: ${statusPageId}`,
        getLogAttributesFromRequest(req as any),
      );
      throw new BadDataException(
        "Subscribes not enabled for this status page.",
      );
    }

    logger.debug(
      `Status page found: ${JSON.stringify(statusPage)}`,
      getLogAttributesFromRequest(req as any),
    );

    if (
      req.body.data["subscriberEmail"] &&
      !statusPage.enableEmailSubscribers
    ) {
      logger.debug(
        `Email subscribers not enabled for status page with ID: ${statusPageId}`,
        getLogAttributesFromRequest(req as any),
      );
      throw new BadDataException(
        "Email subscribers not enabled for this status page.",
      );
    }

    if (
      (req.body.data["slackIncomingWebhookUrl"] ||
        req.body.data["slackWorkspaceName"]) &&
      !statusPage.enableSlackSubscribers
    ) {
      logger.debug(
        `Slack subscribers not enabled for status page with ID: ${statusPageId}`,
        getLogAttributesFromRequest(req as any),
      );
      throw new BadDataException(
        "Slack subscribers not enabled for this status page.",
      );
    }

    if (
      (req.body.data["microsoftTeamsIncomingWebhookUrl"] ||
        req.body.data["microsoftTeamsWorkspaceName"]) &&
      !statusPage.enableMicrosoftTeamsSubscribers
    ) {
      logger.debug(
        `Microsoft Teams subscribers not enabled for status page with ID: ${statusPageId}`,
        getLogAttributesFromRequest(req as any),
      );
      throw new BadDataException(
        "Microsoft Teams subscribers not enabled for this status page.",
      );
    }

    if (req.body.data["subscriberPhone"] && !statusPage.enableSmsSubscribers) {
      logger.debug(
        `SMS subscribers not enabled for status page with ID: ${statusPageId}`,
        getLogAttributesFromRequest(req as any),
      );
      throw new BadDataException(SMS_SIGN_UP_UNAVAILABLE_MESSAGE);
    }

    if (
      req.body.data["subscriberWebhook"] &&
      !statusPage.enableWebhookSubscribers
    ) {
      logger.debug(
        `Webhook subscribers not enabled for status page with ID: ${statusPageId}`,
        getLogAttributesFromRequest(req as any),
      );
      throw new BadDataException(
        "Webhook subscribers not enabled for this status page.",
      );
    }

    const identifiers: Array<unknown> = [
      req.body.data["subscriberEmail"],
      req.body.data["subscriberPhone"],
      req.body.data["slackWorkspaceName"],
      req.body.data["microsoftTeamsWorkspaceName"],
      req.body.data["subscriberWebhook"],
    ].filter(Boolean);

    const identifierCount: number = identifiers.length;

    if (identifierCount === 0) {
      logger.debug(
        `No email, phone, Slack workspace name, Microsoft Teams workspace name or webhook URL provided to manage a subscription on status page with ID: ${statusPageId}`,
        getLogAttributesFromRequest(req as any),
      );
      throw new BadDataException(
        "Email, phone, Slack workspace name, Microsoft Teams workspace name or webhook URL is required to manage your subscription.",
      );
    }

    /*
     * The manage link opens the subscription it belongs to, so it may only go
     * to the contact stored on that subscriber. One identifier per request
     * keeps the subscribers that are looked up and the channel the link is
     * sent on the same.
     */
    if (identifierCount > 1) {
      throw new BadDataException(
        "Please provide only one of email, phone, Slack workspace name, Microsoft Teams workspace name or webhook URL.",
      );
    }

    // The identifier goes straight into the subscriber query, so only plain text is accepted.
    if (typeof identifiers[0] !== "string") {
      throw new BadDataException(
        "Email, phone, Slack workspace name, Microsoft Teams workspace name or webhook URL must be text.",
      );
    }

    const email: Email | undefined = StatusPageAPI.readSubscriberEmail(
      req.body.data["subscriberEmail"],
    );

    const phone: Phone | undefined = req.body.data["subscriberPhone"]
      ? new Phone(req.body.data["subscriberPhone"] as string)
      : undefined;

    const slackWorkspaceName: string | undefined = req.body.data[
      "slackWorkspaceName"
    ]
      ? (req.body.data["slackWorkspaceName"] as string)
      : undefined;

    const microsoftTeamsWorkspaceName: string | undefined = req.body.data[
      "microsoftTeamsWorkspaceName"
    ]
      ? (req.body.data["microsoftTeamsWorkspaceName"] as string)
      : undefined;

    const subscriberWebhookUrl: URL | undefined = req.body.data[
      "subscriberWebhook"
    ]
      ? URL.fromString(req.body.data["subscriberWebhook"] as string)
      : undefined;

    /*
     * Every request for a link is counted, against the caller and against
     * the contact it names (PublicMessageRateLimit), before anything is
     * looked up: whether or not a subscription matches, so a refusal says
     * nothing about who is subscribed.
     */
    let contact: PublicMessageContact;

    if (email) {
      contact = PublicMessageRateLimit.forEmail(email);
    } else if (phone) {
      contact = PublicMessageRateLimit.forPhone(phone);
    } else if (slackWorkspaceName) {
      contact = PublicMessageRateLimit.forWorkspace(
        PublicMessageChannel.Slack,
        statusPageId,
        slackWorkspaceName,
      );
    } else if (microsoftTeamsWorkspaceName) {
      contact = PublicMessageRateLimit.forWorkspace(
        PublicMessageChannel.MicrosoftTeams,
        statusPageId,
        microsoftTeamsWorkspaceName,
      );
    } else {
      contact = PublicMessageRateLimit.forWebhook(
        PublicMessageChannel.Webhook,
        subscriberWebhookUrl!,
      );
    }

    await PublicMessageRateLimit.assertMaySend({
      req: req,
      kind: PublicMessageKind.StatusPageManageLink,
      contacts: [contact],
    });

    /*
     * Each lookup selects only the contact for its own channel, so a link can
     * only be delivered where that subscriber signed up.
     */
    let lookupQuery: Query<StatusPageSubscriber>;
    let lookupSelect: Select<StatusPageSubscriber>;

    /*
     * The unsubscribe token is read too: the message carries the
     * subscription's unsubscribe link as well as its manage link.
     */
    if (email) {
      lookupQuery = { subscriberEmail: email };
      lookupSelect = {
        _id: true,
        subscriberEmail: true,
        unsubscribeToken: true,
        // The language each is written to in (SubscriberLanguage).
        language: true,
      };
    } else if (phone) {
      /*
       * By the number's line, however it was typed at sign-up
       * (SubscriberContactSql): the page takes each line once.
       */
      lookupQuery = {
        subscriberPhone: SubscriberContactSql.onPhoneLine(phone),
      };
      lookupSelect = {
        _id: true,
        subscriberPhone: true,
        unsubscribeToken: true,
        // The language each is written to in (SubscriberLanguage).
        language: true,
      };
    } else if (slackWorkspaceName) {
      lookupQuery = { slackWorkspaceName: slackWorkspaceName };
      lookupSelect = {
        _id: true,
        slackIncomingWebhookUrl: true,
        unsubscribeToken: true,
        // The language each is written to in (SubscriberLanguage).
        language: true,
      };
    } else if (microsoftTeamsWorkspaceName) {
      lookupQuery = {
        microsoftTeamsWorkspaceName: microsoftTeamsWorkspaceName,
      };
      lookupSelect = {
        _id: true,
        microsoftTeamsIncomingWebhookUrl: true,
        unsubscribeToken: true,
        // The language each is written to in (SubscriberLanguage).
        language: true,
      };
    } else {
      lookupQuery = {
        subscriberWebhook: subscriberWebhookUrl!,
      };
      lookupSelect = {
        _id: true,
        subscriberWebhook: true,
        isAddedByTeam: true,
        unsubscribeToken: true,
        // The language each is written to in (SubscriberLanguage).
        language: true,
      };
    }

    logger.debug(
      `Looking up subscribers by email: ${email}, phone: ${phone}, Slack workspace: ${slackWorkspaceName}, Microsoft Teams workspace: ${microsoftTeamsWorkspaceName}, or webhook`,
      getLogAttributesFromRequest(req as any),
    );

    /*
     * An email, phone number or webhook URL is subscribed at most once per
     * status page, so it is sent one link - that of its oldest subscription,
     * should a number subscribed under two spellings before the page took each
     * line once have two. Several channels of one Slack or Teams workspace can
     * be subscribed under the same workspace name, so every match gets its own
     * link on its own webhook. Oldest first, so subscriptions added later
     * under the same name cannot push an existing one past the limit.
     */
    const statusPageSubscribers: Array<StatusPageSubscriber> =
      await StatusPageSubscriberService.findBy({
        query: {
          ...lookupQuery,
          statusPageId: statusPageId,
        },
        select: lookupSelect,
        sort: {
          createdAt: SortOrder.Ascending,
        },
        limit:
          email || phone || subscriberWebhookUrl
            ? 1
            : MAX_SUBSCRIBERS_PER_MANAGE_SUBSCRIPTION_REQUEST,
        skip: 0,
        props: {
          isRoot: true,
        },
      });

    if (statusPageSubscribers.length === 0) {
      /*
       * Answer exactly as when a subscriber matched, so this endpoint cannot
       * be used to find out who is subscribed.
       */
      logger.debug(
        `Subscriber not found for email: ${email}, phone: ${phone}, Slack workspace: ${slackWorkspaceName}, or Microsoft Teams workspace: ${microsoftTeamsWorkspaceName}`,
        getLogAttributesFromRequest(req as any),
      );
      return;
    }

    /*
     * Send in the background so that neither the response time nor an error
     * while sending reveals that a subscriber matched.
     */
    this.sendManageSubscriptionLinks({
      statusPageId: statusPageId,
      subscribers: statusPageSubscribers,
      req: req,
    }).catch((err: Error) => {
      logger.error(err, getLogAttributesFromRequest(req as any));
    });
  }

  @CaptureSpan()
  public async sendManageSubscriptionLinks(data: {
    statusPageId: ObjectID;
    subscribers: Array<StatusPageSubscriber>;
    req: ExpressRequest;
  }): Promise<void> {
    const { statusPageId, subscribers, req } = data;

    /*
     * Their unsubscribe links need their tokens, as every other sender's do:
     * a subscriber the backfill has not reached yet is given one first,
     * rather than sent a link to the "out of date" page.
     */
    await StatusPageSubscriberService.ensureUnsubscribeTokens(subscribers);

    const statusPageURL: string =
      await StatusPageService.getStatusPageURL(statusPageId);

    const statusPages: Array<StatusPage> =
      await StatusPageSubscriberService.getStatusPagesToSendNotification([
        statusPageId,
      ]);

    for (const statusPage of statusPages) {
      /*
       * The page is named the way every other subscriber message names it:
       * its public title first, then its internal name.
       */
      const statusPageNameStr: string =
        statusPage.pageTitle || statusPage.name || "Status Page";

      /*
       * The messages answer the visitor's request: in the language they read
       * the page in (its Accept-Language), else in each subscriber's own.
       */
      const requestLanguage: string | null =
        getReaderLanguageFromAcceptLanguage(req.headers["accept-language"]);

      const [
        manageEmailTemplate,
        manageSmsTemplate,
        manageSlackTemplate,
        manageMicrosoftTeamsTemplate,
      ]: Array<StatusPageSubscriberNotificationTemplate | null> =
        await Promise.all([
          StatusPageSubscriberNotificationTemplateService.getTemplateForStatusPage(
            {
              statusPageId: statusPage.id!,
              eventType:
                StatusPageSubscriberNotificationEventType.SubscriberManageSubscription,
              notificationMethod: StatusPageSubscriberNotificationMethod.Email,
            },
          ),
          StatusPageSubscriberNotificationTemplateService.getTemplateForStatusPage(
            {
              statusPageId: statusPage.id!,
              eventType:
                StatusPageSubscriberNotificationEventType.SubscriberManageSubscription,
              notificationMethod: StatusPageSubscriberNotificationMethod.SMS,
            },
          ),
          StatusPageSubscriberNotificationTemplateService.getTemplateForStatusPage(
            {
              statusPageId: statusPage.id!,
              eventType:
                StatusPageSubscriberNotificationEventType.SubscriberManageSubscription,
              notificationMethod: StatusPageSubscriberNotificationMethod.Slack,
            },
          ),
          StatusPageSubscriberNotificationTemplateService.getTemplateForStatusPage(
            {
              statusPageId: statusPage.id!,
              eventType:
                StatusPageSubscriberNotificationEventType.SubscriberManageSubscription,
              notificationMethod:
                StatusPageSubscriberNotificationMethod.MicrosoftTeams,
            },
          ),
        ]);

      for (const subscriber of subscribers) {
        // Only ever the contacts stored on the subscriber, never ones from the request.
        const subscriberEmail: Email | undefined = subscriber.subscriberEmail;
        const subscriberPhone: Phone | undefined = subscriber.subscriberPhone;
        const slackIncomingWebhookUrl: URL | undefined =
          subscriber.slackIncomingWebhookUrl;
        const microsoftTeamsIncomingWebhookUrl: URL | undefined =
          subscriber.microsoftTeamsIncomingWebhookUrl;
        const subscriberWebhook: URL | undefined = subscriber.subscriberWebhook;

        /*
         * The visitor asked to manage their subscription, so the message
         * links to its Update Subscription page - with the subscription's
         * token, which that page asks for, so only this message's recipient
         * can open it. It also hands templates the unsubscribe link every
         * other sender passes as unsubscribeUrl.
         */
        const manageUrlink: string =
          StatusPageSubscriberService.getManageSubscriptionLink(
            URL.fromString(statusPageURL),
            subscriber,
          ).toString();

        const unsubscribeUrl: string =
          StatusPageSubscriberService.getUnsubscribeLink(
            URL.fromString(statusPageURL),
            subscriber,
          ).toString();

        const manageTemplateVariables: Record<string, string> = {
          statusPageName: statusPageNameStr,
          statusPageUrl: statusPageURL,
          unsubscribeUrl: unsubscribeUrl,
          manageSubscriptionUrl: manageUrlink,
        };

        const language: string =
          requestLanguage ||
          SubscriberLanguage.getLanguage({
            subscriber: subscriber,
            statusPage: statusPage,
          });

        // OneUptime's own words, in that language.
        const defaultChatMessage: string = writeInLanguage(
          language,
          (translator: Translator): string => {
            return translator.translateTemplate(
              SubscriberSmsText.manageSubscription,
              {
                statusPageName: statusPageNameStr,
                manageUrl: manageUrlink,
              },
            );
          },
        );
        const manageSubject: string = writeInLanguage(
          language,
          (translator: Translator): string => {
            return translator.translateTemplate(
              SubscriberEmailText.manageSubscriptionSubject,
              { statusPageName: statusPageNameStr },
            );
          },
        );

        if (subscriberEmail) {
          const host: Hostname = await DatabaseConfig.getHost();
          const httpProtocol: Protocol = await DatabaseConfig.getHttpProtocol();

          if (manageEmailTemplate?.templateBody && statusPage.smtpConfig) {
            // The body is HTML, so the (plain-text) values are escaped into it.
            const compiledBody: string =
              StatusPageSubscriberNotificationTemplateServiceClass.compileEmailBodyTemplate(
                manageEmailTemplate.templateBody,
                manageTemplateVariables,
              );
            const compiledSubject: string = manageEmailTemplate.emailSubject
              ? StatusPageSubscriberNotificationTemplateServiceClass.compileTemplate(
                  manageEmailTemplate.emailSubject,
                  manageTemplateVariables,
                )
              : manageSubject;

            MailService.sendMail(
              {
                toEmail: subscriberEmail,
                templateType: EmailTemplateType.BlankTemplate,
                vars: {
                  body: compiledBody,
                },
                subject: compiledSubject,
                isSubjectLiteral: true,
              },
              {
                mailServer: ProjectSmtpConfigService.toEmailServer(
                  statusPage.smtpConfig,
                ),
                projectId: statusPage.projectId!,
                statusPageId: statusPage.id!,
              },
            );
          } else {
            MailService.sendMail(
              {
                toEmail: subscriberEmail,
                templateType:
                  EmailTemplateType.ManageExistingStatusPageSubscriberSubscription,
                vars: {
                  statusPageName: statusPageNameStr,
                  statusPageUrl: statusPageURL,
                  logoUrl: StatusPageEmailLogo.getLogoUrl({
                    statusPage: statusPage,
                    host: host,
                    httpProtocol: httpProtocol,
                  }),
                  isPublicStatusPage: statusPage.isPublicStatusPage
                    ? "true"
                    : "false",
                  subscriberEmailNotificationFooterText:
                    StatusPageServiceType.getSubscriberEmailFooterText(
                      statusPage,
                    ),

                  manageSubscriptionUrl: manageUrlink,
                },
                subject: manageSubject,
                isSubjectLiteral: true,
                ...(language !== DEFAULT_READER_LANGUAGE
                  ? { language: language }
                  : {}),
              },
              {
                mailServer: ProjectSmtpConfigService.toEmailServer(
                  statusPage.smtpConfig,
                ),
                projectId: statusPage.projectId!,
                statusPageId: statusPage.id!,
              },
            );
          }
        }

        if (subscriberPhone) {
          let smsMessage: string;
          if (manageSmsTemplate?.templateBody && statusPage.callSmsConfig) {
            smsMessage =
              StatusPageSubscriberNotificationTemplateServiceClass.compileTemplate(
                manageSmsTemplate.templateBody,
                manageTemplateVariables,
              );
          } else {
            // OneUptime's own words, in GSM-7's characters (SubscriberSms).
            smsMessage = writeDefaultSubscriberSms(defaultChatMessage);
          }

          const sms: SMS = {
            message: smsMessage,
            to: subscriberPhone,
          };
          // send sms here.
          SmsService.sendSms(sms, {
            projectId: statusPage.projectId,
            customTwilioConfig: ProjectCallSMSConfigService.toTwilioConfig(
              statusPage.callSmsConfig,
            ),
            ...CallAndSmsProviderResolver.toCustomProviderOption(
              statusPage.callSmsConfig,
              TwilioMessageKind.SMS,
            ),
            statusPageId: statusPage.id!,
          }).catch((err: Error) => {
            logger.error(err, getLogAttributesFromRequest(req as any));
          });
        }

        if (slackIncomingWebhookUrl) {
          let slackMessage: string;
          if (manageSlackTemplate?.templateBody) {
            slackMessage =
              StatusPageSubscriberNotificationTemplateServiceClass.compileTemplate(
                manageSlackTemplate.templateBody,
                manageTemplateVariables,
              );
          } else {
            slackMessage = defaultChatMessage;
          }

          SlackUtil.sendMessageToChannelViaIncomingWebhook({
            url: slackIncomingWebhookUrl,
            text: SlackUtil.convertMarkdownToSlackRichText(slackMessage),
          }).catch((err: Error) => {
            logger.error(err, getLogAttributesFromRequest(req as any));
          });
        }

        if (microsoftTeamsIncomingWebhookUrl) {
          let microsoftTeamsMessage: string;
          if (manageMicrosoftTeamsTemplate?.templateBody) {
            microsoftTeamsMessage =
              StatusPageSubscriberNotificationTemplateServiceClass.compileTemplate(
                manageMicrosoftTeamsTemplate.templateBody,
                manageTemplateVariables,
              );
          } else {
            microsoftTeamsMessage = defaultChatMessage;
          }

          MicrosoftTeamsUtil.sendMessageToChannelViaIncomingWebhook({
            url: microsoftTeamsIncomingWebhookUrl,
            text: microsoftTeamsMessage,
          }).catch((err: Error) => {
            logger.error(err, getLogAttributesFromRequest(req as any));
          });
        }

        if (subscriberWebhook) {
          StatusPageSubscriberWebhookUtil.sendWebhookNotification({
            webhookUrl: URL.fromString(subscriberWebhook.toString()),
            isAddedByTeam: subscriber.isAddedByTeam,
            payload: {
              eventType: "SubscriberManageSubscription",
              statusPageId: statusPage.id!.toString(),
              statusPageName: statusPageNameStr,
              statusPageUrl: statusPageURL,
              unsubscribeUrl: unsubscribeUrl,
              data: {
                manageSubscriptionUrl: manageUrlink,
                message: defaultChatMessage,
              },
            },
          }).catch((err: Error) => {
            logger.error(err, getLogAttributesFromRequest(req as any));
          });
        }

        logger.debug(
          `Subscription management link sent to subscriber with ID: ${subscriber.id}`,
          getLogAttributesFromRequest(req as any),
        );
      }
    }
  }

  /*
   * The one address a sign-up or a manage link names. A value that is not
   * one mailbox - a list, a group, a name with an address, a trailing dot -
   * is refused in the words every public message route uses
   * (PublicMessageRateLimit.forEmail), before Email's constructor would
   * refuse it in its own.
   */
  private static readSubscriberEmail(value: unknown): Email | undefined {
    if (!value) {
      return undefined;
    }

    PublicMessageRateLimit.forEmail(value as string);

    return new Email(value as string);
  }

  /*
   * A sign-up on a page that takes only its private users
   * (Types/StatusPage/SubscriberRestrictions): by email, and with the
   * address the reader is signed in to the page with - read from their
   * private user, not from anything the request says.
   */
  private async assertSignUpIsSignedInReader(data: {
    statusPageId: ObjectID;
    req: ExpressRequest;
  }): Promise<void> {
    const sent: JSONObject = (data.req.body?.data as JSONObject) || {};

    const sentOtherContact: boolean = [
      "subscriberPhone",
      "slackWorkspaceName",
      "slackIncomingWebhookUrl",
      "microsoftTeamsWorkspaceName",
      "microsoftTeamsIncomingWebhookUrl",
      "subscriberWebhook",
    ].some((field: string): boolean => {
      return Boolean(sent[field]);
    });

    const sentEmail: unknown = sent["subscriberEmail"];

    if (
      sentOtherContact ||
      typeof sentEmail !== "string" ||
      !sentEmail.trim()
    ) {
      throw new BadDataException(SubscriberRestrictionMessages.emailOnly);
    }

    const signedInEmail: string | null =
      await StatusPageService.getSignedInPrivateUserEmail({
        statusPageId: data.statusPageId,
        req: data.req,
      });

    if (!signedInEmail) {
      throw new BadDataException(SubscriberRestrictionMessages.notSignedIn);
    }

    if (!isSameEmailAddress(sentEmail, signedInEmail)) {
      throw new BadDataException(SubscriberRestrictionMessages.notOwnEmail);
    }
  }

  @CaptureSpan()
  public async subscribeToStatusPage(req: ExpressRequest): Promise<void> {
    const objectId: ObjectID = new ObjectID(
      req.params["statusPageId"] as string,
    );

    const isUpdateRequest: boolean = Boolean(req.params["subscriberId"]);

    logger.debug(
      `Subscribing to status page with ID: ${objectId}`,
      getLogAttributesFromRequest(req as any),
    );

    /*
     * A new sign-up on a private status page requires signing in to the page.
     * Updating an existing subscription through the manage link authorizes via
     * the subscription's own token (matching /unsubscribe), so a private-page
     * subscriber can adjust preferences or cancel without signing in, and an
     * invalid token is refused before reading any page settings.
     */
    let verifiedSubscriberForUpdate: StatusPageSubscriber | null = null;

    if (isUpdateRequest) {
      verifiedSubscriberForUpdate = await this.findSubscriberForManageLink({
        statusPageId: objectId,
        req: req,
      });
    } else {
      await this.checkHasReadAccess({
        statusPageId: objectId,
        req: req,
      });
    }

    const statusPage: StatusPage | null = await StatusPageService.findOneBy({
      query: {
        _id: objectId.toString(),
      },
      select: {
        _id: true,
        projectId: true,
        enableEmailSubscribers: true,
        enableSmsSubscribers: true,
        enableSlackSubscribers: true,
        enableMicrosoftTeamsSubscribers: true,
        enableWebhookSubscribers: true,
        allowSubscribersToChooseResources: true,
        allowSubscribersToChooseEventTypes: true,
        showSubscriberPageOnStatusPage: true,
        limitSubscribersToPrivateUsers: true,
        // What the visitor's language is stored against (SubscriberLanguage).
        defaultLanguage: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!statusPage) {
      logger.debug(
        `Status page not found with ID: ${objectId}`,
        getLogAttributesFromRequest(req as any),
      );
      throw new BadDataException("Status Page not found");
    }

    if (!statusPage.showSubscriberPageOnStatusPage) {
      logger.debug(
        `Subscriber page not enabled for status page with ID: ${objectId}`,
        getLogAttributesFromRequest(req as any),
      );
      throw new BadDataException(
        "Subscribes not enabled for this status page.",
      );
    }

    /*
     * A page that takes only its private users: a new subscription is the
     * signed-in reader's own email address, and no other contact. A change
     * to one they manage is held to the same by StatusPageSubscriberService.
     */
    if (
      !req.params["subscriberId"] &&
      statusPage.limitSubscribersToPrivateUsers
    ) {
      await this.assertSignUpIsSignedInReader({
        statusPageId: objectId,
        req: req,
      });
    }

    logger.debug(
      `Status page found: ${JSON.stringify(statusPage)}`,
      getLogAttributesFromRequest(req as any),
    );

    if (
      req.body.data["subscriberEmail"] &&
      !statusPage.enableEmailSubscribers
    ) {
      logger.debug(
        `Email subscribers not enabled for status page with ID: ${objectId}`,
        getLogAttributesFromRequest(req as any),
      );
      throw new BadDataException(
        "Email subscribers not enabled for this status page.",
      );
    }

    if (req.body.data["subscriberPhone"] && !statusPage.enableSmsSubscribers) {
      logger.debug(
        `SMS subscribers not enabled for status page with ID: ${objectId}`,
        getLogAttributesFromRequest(req as any),
      );
      throw new BadDataException(SMS_SIGN_UP_UNAVAILABLE_MESSAGE);
    }

    // if no email or phone, throw error.

    if (
      req.body.data["slackWorkspaceName"] &&
      !statusPage.enableSlackSubscribers
    ) {
      logger.debug(
        `Slack subscribers not enabled for status page with ID: ${objectId}`,
        getLogAttributesFromRequest(req as any),
      );
      throw new BadDataException(
        "Slack subscribers not enabled for this status page.",
      );
    }

    if (
      req.body.data["microsoftTeamsWorkspaceName"] &&
      !statusPage.enableMicrosoftTeamsSubscribers
    ) {
      logger.debug(
        `Microsoft Teams subscribers not enabled for status page with ID: ${objectId}`,
        getLogAttributesFromRequest(req as any),
      );
      throw new BadDataException(
        "Microsoft Teams subscribers not enabled for this status page.",
      );
    }

    if (
      req.body.data["subscriberWebhook"] &&
      !statusPage.enableWebhookSubscribers
    ) {
      logger.debug(
        `Webhook subscribers not enabled for status page with ID: ${objectId}`,
        getLogAttributesFromRequest(req as any),
      );
      throw new BadDataException(
        "Webhook subscribers not enabled for this status page.",
      );
    }

    if (
      !req.params["subscriberId"] &&
      !req.body.data["subscriberEmail"] &&
      !req.body.data["subscriberPhone"] &&
      !req.body.data["slackWorkspaceName"] &&
      !req.body.data["microsoftTeamsWorkspaceName"] &&
      !req.body.data["subscriberWebhook"]
    ) {
      logger.debug(
        `No email, phone, slack workspace name, Microsoft Teams workspace name, or webhook URL provided for subscription to status page with ID: ${objectId}`,
        getLogAttributesFromRequest(req as any),
      );
      throw new BadDataException(
        "Email, phone, slack workspace name, Microsoft Teams workspace name, or webhook URL is required to subscribe to this status page.",
      );
    }

    const email: Email | undefined = StatusPageAPI.readSubscriberEmail(
      req.body.data["subscriberEmail"],
    );

    const phone: Phone | undefined = req.body.data["subscriberPhone"]
      ? new Phone(req.body.data["subscriberPhone"] as string)
      : undefined;

    const slackIncomingWebhookUrl: string | undefined = req.body.data[
      "slackIncomingWebhookUrl"
    ]
      ? (req.body.data["slackIncomingWebhookUrl"] as string)
      : undefined;

    const slackWorkspaceName: string | undefined = req.body.data[
      "slackWorkspaceName"
    ]
      ? (req.body.data["slackWorkspaceName"] as string)
      : undefined;

    const microsoftTeamsIncomingWebhookUrl: string | undefined = req.body.data[
      "microsoftTeamsIncomingWebhookUrl"
    ]
      ? (req.body.data["microsoftTeamsIncomingWebhookUrl"] as string)
      : undefined;

    const microsoftTeamsWorkspaceName: string | undefined = req.body.data[
      "microsoftTeamsWorkspaceName"
    ]
      ? (req.body.data["microsoftTeamsWorkspaceName"] as string)
      : undefined;

    const subscriberWebhookUrl: string | undefined = req.body.data[
      "subscriberWebhook"
    ]
      ? (req.body.data["subscriberWebhook"] as string)
      : undefined;

    let statusPageSubscriber: StatusPageSubscriber | null = null;

    let isUpdate: boolean = false;

    if (!isUpdateRequest) {
      logger.debug(
        `Creating new subscriber for status page with ID: ${objectId}`,
        getLogAttributesFromRequest(req as any),
      );
      statusPageSubscriber = new StatusPageSubscriber();
    } else {
      logger.debug(
        `Updating an existing subscriber for status page with ID: ${objectId}`,
        getLogAttributesFromRequest(req as any),
      );

      statusPageSubscriber = verifiedSubscriberForUpdate!;

      isUpdate = true;
    }

    if (email) {
      logger.debug(
        `Setting subscriber email: ${email}`,
        getLogAttributesFromRequest(req as any),
      );
      statusPageSubscriber.subscriberEmail = email;
    }

    if (phone) {
      logger.debug(
        `Setting subscriber phone: ${phone}`,
        getLogAttributesFromRequest(req as any),
      );
      statusPageSubscriber.subscriberPhone = phone;
    }

    // A webhook's address is its credential: the log says one was set, never which.
    if (slackIncomingWebhookUrl) {
      logger.debug(
        "Setting subscriber Slack incoming webhook.",
        getLogAttributesFromRequest(req as any),
      );
      statusPageSubscriber.slackIncomingWebhookUrl = URL.fromString(
        slackIncomingWebhookUrl,
      );
    }

    if (slackWorkspaceName) {
      logger.debug(
        `Setting subscriber slack workspace name: ${slackWorkspaceName}`,
        getLogAttributesFromRequest(req as any),
      );
      statusPageSubscriber.slackWorkspaceName = slackWorkspaceName;
    }

    if (microsoftTeamsIncomingWebhookUrl) {
      logger.debug(
        "Setting subscriber Microsoft Teams incoming webhook.",
        getLogAttributesFromRequest(req as any),
      );
      statusPageSubscriber.microsoftTeamsIncomingWebhookUrl = URL.fromString(
        microsoftTeamsIncomingWebhookUrl,
      );
    }

    if (microsoftTeamsWorkspaceName) {
      logger.debug(
        `Setting subscriber Microsoft Teams workspace name: ${microsoftTeamsWorkspaceName}`,
        getLogAttributesFromRequest(req as any),
      );
      statusPageSubscriber.microsoftTeamsWorkspaceName =
        microsoftTeamsWorkspaceName;
    }

    if (subscriberWebhookUrl) {
      logger.debug(
        "Setting subscriber webhook.",
        getLogAttributesFromRequest(req as any),
      );
      statusPageSubscriber.subscriberWebhook =
        URL.fromString(subscriberWebhookUrl);
    }

    if (
      !isUpdate &&
      req.body.data["statusPageResources"] &&
      !statusPage.allowSubscribersToChooseResources
    ) {
      logger.debug(
        `Subscribers not allowed to choose resources for status page with ID: ${objectId}`,
        getLogAttributesFromRequest(req as any),
      );
      throw new BadDataException(
        "Subscribers are not allowed to choose resources for this status page.",
      );
    }

    if (
      !isUpdate &&
      req.body.data["statusPageEventTypes"] &&
      !statusPage.allowSubscribersToChooseEventTypes
    ) {
      logger.debug(
        `Subscribers not allowed to choose event types for status page with ID: ${objectId}`,
        getLogAttributesFromRequest(req as any),
      );
      throw new BadDataException(
        "Subscribers are not allowed to choose event types for this status page.",
      );
    }

    /*
     * The language the visitor reads the page in, which the status page sends
     * as the request's Accept-Language: kept when it is not the page's
     * default, so the subscriber is written to in it; none otherwise, and
     * the subscriber follows the page (SubscriberLanguage).
     */
    const languageToStore: string | null =
      SubscriberLanguage.getLanguageToStore({
        acceptLanguage: req.headers["accept-language"],
        statusPage: statusPage,
      });

    statusPageSubscriber.statusPageId = objectId;
    statusPageSubscriber.sendYouHaveSubscribedMessage = true;
    statusPageSubscriber.projectId = statusPage.projectId!;
    statusPageSubscriber.isSubscribedToAllResources = Boolean(
      req.body.data["isSubscribedToAllResources"],
    );

    statusPageSubscriber.isSubscribedToAllEventTypes = Boolean(
      req.body.data["isSubscribedToAllEventTypes"],
    );

    if (
      req.body.data["statusPageResources"] &&
      req.body.data["statusPageResources"].length > 0
    ) {
      logger.debug(
        `Setting subscriber resources: ${JSON.stringify(req.body.data["statusPageResources"])}`,
        getLogAttributesFromRequest(req as any),
      );
      statusPageSubscriber.statusPageResources = req.body.data[
        "statusPageResources"
      ] as Array<StatusPageResource>;
    }

    if (
      req.body.data["statusPageEventTypes"] &&
      req.body.data["statusPageEventTypes"].length > 0
    ) {
      logger.debug(
        `Setting subscriber event types: ${JSON.stringify(req.body.data["statusPageEventTypes"])}`,
        getLogAttributesFromRequest(req as any),
      );
      statusPageSubscriber.statusPageEventTypes = req.body.data[
        "statusPageEventTypes"
      ] as Array<StatusPageEventType>;
    }

    if (isUpdate) {
      logger.debug(
        `Updating subscriber with ID: ${statusPageSubscriber.id}`,
        getLogAttributesFromRequest(req as any),
      );

      const wantsToUnsubscribe: boolean = Boolean(
        req.body.data["isUnsubscribed"],
      );

      /*
       * A visitor's change: the resources it adds are ones this page shows
       * them, like a sign-up's (StatusPageSubscriberService holds every
       * write of a subscription to its own page's resources). And it changes
       * only the choices the page offers: on a page that does not let
       * subscribers choose resources, or event types, those are left as
       * they are, as a sign-up there may not make them. A list is written
       * as the visitor sent it - an empty one clears what was picked - and
       * left as it is when they sent none.
       */
      const sentResources: unknown = req.body.data["statusPageResources"];
      const sentEventTypes: unknown = req.body.data["statusPageEventTypes"];

      const change: Record<string, unknown> = {
        ...(statusPage.allowSubscribersToChooseResources
          ? {
              ...(Array.isArray(sentResources)
                ? { statusPageResources: sentResources }
                : {}),
              isSubscribedToAllResources:
                statusPageSubscriber.isSubscribedToAllResources!,
            }
          : {}),
        ...(statusPage.allowSubscribersToChooseEventTypes
          ? {
              ...(Array.isArray(sentEventTypes)
                ? { statusPageEventTypes: sentEventTypes }
                : {}),
              isSubscribedToAllEventTypes:
                statusPageSubscriber.isSubscribedToAllEventTypes!,
            }
          : {}),
        /*
         * Cancelling goes through unsubscribe() below, like the unsubscribe
         * link: it records when, once, and tells the team about a
         * subscriber it added. Only turning the subscription back on is
         * written here (which clears Unsubscribed At).
         */
        ...(wantsToUnsubscribe ? {} : { isUnsubscribed: false }),
        /*
         * The language the visitor reads the page in now, when the request
         * names one OneUptime writes in: what they read their notifications
         * in from now on.
         */
        ...(getReaderLanguageFromAcceptLanguage(req.headers["accept-language"])
          ? { language: languageToStore }
          : {}),
      };

      if (Object.keys(change).length > 0) {
        await StatusPageSubscriberService.updateFromManageSubscriptionPage({
          subscriberId: statusPageSubscriber.id!,
          data: change as any,
        });
      }

      if (wantsToUnsubscribe) {
        await StatusPageSubscriberService.unsubscribe({
          subscriberId: statusPageSubscriber.id!,
          source: StatusPageSubscriberUnsubscribeSource.ManageSubscriptionPage,
        });
      }
    } else {
      logger.debug(
        `Creating new subscriber: ${JSON.stringify(statusPageSubscriber)}`,
        getLogAttributesFromRequest(req as any),
      );

      if (languageToStore) {
        statusPageSubscriber.language = languageToStore;
      }

      /*
       * One contact at a time, as the Subscribe page's forms send it: a
       * subscription is confirmed on the contact that signed up (the
       * subscriber service holds every sign-up to it). Refused before
       * anything is counted.
       */
      if (
        StatusPageSubscriberService.getContactColumnsNamed(statusPageSubscriber)
          .length > 1
      ) {
        throw new BadDataException(ONE_CONTACT_PER_SIGN_UP_MESSAGE);
      }

      /*
       * A sign-up sends each contact it names a message as it is created - a
       * confirmation email, a text, a chat post or a webhook call - so it is
       * counted first, against the caller and against each contact
       * (PublicMessageRateLimit), and refused when either has had enough.
       */
      const permit: PublicMessageSendPermit =
        await PublicMessageRateLimit.assertMaySend({
          req: req,
          kind: PublicMessageKind.StatusPageSignUp,
          contacts: this.getSignUpContacts(statusPageSubscriber),
        });

      /*
       * A sign-up, not a subscriber the team added (Is Added By Team stays
       * off); the resources it names are ones this page shows a visitor.
       * One refused or failed before anything was sent - already
       * subscribed, a check of the page or a webhook, a value too long -
       * gives its contacts their count back: only messages sent count
       * against a contact. The caller's own count stays spent.
       */
      await StatusPageSubscriberService.createFromStatusPageSignUp(
        statusPageSubscriber,
        {
          onNothingSent: permit.giveBack,
        },
      );
    }

    logger.debug(
      `Subscription process completed for status page with ID: ${objectId}`,
      getLogAttributesFromRequest(req as any),
    );
  }

  /*
   * The contacts a new sign-up sends a message to as it is created: its
   * email address, phone number, Slack and Microsoft Teams channels and
   * webhook, whichever it names. A workspace name alone is sent nothing.
   */
  private getSignUpContacts(
    subscriber: StatusPageSubscriber,
  ): Array<PublicMessageContact> {
    const contacts: Array<PublicMessageContact> = [];

    if (subscriber.subscriberEmail) {
      contacts.push(
        PublicMessageRateLimit.forEmail(subscriber.subscriberEmail),
      );
    }

    if (subscriber.subscriberPhone) {
      contacts.push(
        PublicMessageRateLimit.forPhone(subscriber.subscriberPhone),
      );
    }

    if (subscriber.slackIncomingWebhookUrl) {
      contacts.push(
        PublicMessageRateLimit.forWebhook(
          PublicMessageChannel.Slack,
          subscriber.slackIncomingWebhookUrl,
        ),
      );
    }

    if (subscriber.microsoftTeamsIncomingWebhookUrl) {
      contacts.push(
        PublicMessageRateLimit.forWebhook(
          PublicMessageChannel.MicrosoftTeams,
          subscriber.microsoftTeamsIncomingWebhookUrl,
        ),
      );
    }

    if (subscriber.subscriberWebhook) {
      contacts.push(
        PublicMessageRateLimit.forWebhook(
          PublicMessageChannel.Webhook,
          subscriber.subscriberWebhook,
        ),
      );
    }

    return contacts;
  }

  private async getSubscribableResources(
    statusPageId: ObjectID,
  ): Promise<Array<StatusPageResource>> {
    const resources: Array<StatusPageResource> =
      await StatusPageResourceService.findBy({
        query: {
          statusPageId: statusPageId,
        },
        select: {
          _id: true,
          displayName: true,
          order: true,
          statusPageGroup: {
            _id: true,
            name: true,
            order: true,
          },
          monitor: {
            _id: true,
            isArchived: true,
          },
        },
        limit: LIMIT_PER_PROJECT,
        skip: 0,
        props: {
          isRoot: true,
        },
      });

    /*
     * A subscriber cannot pick a resource the page does not show. The
     * monitor was only read to decide that, so it is not sent. A
     * resource whose monitor has its monitoring off is still on the
     * page (as Not monitored), so it can still be picked.
     */
    const subscribableResources: Array<StatusPageResource> =
      FrozenMonitorResources.withoutArchivedMonitors(resources);

    for (const resource of subscribableResources) {
      delete resource.monitor;
    }

    return subscribableResources;
  }

  @CaptureSpan()
  public async getSubscriber(
    req: ExpressRequest,
  ): Promise<StatusPageSubscriber> {
    const objectId: ObjectID = new ObjectID(
      req.params["statusPageId"] as string,
    );

    /*
     * Deliberately no checkHasReadAccess: a private status page's subscribers
     * can manage preferences with their subscription token without signing in
     * (matching /unsubscribe). BlockedProjectStatusPages guards blocked
     * projects at the router level, and findSubscriberForManageLink requires
     * the subscription's constant-time verified token before returning only
     * that subscription's own contact and choices.
     */
    return await this.findSubscriberForManageLink({
      statusPageId: objectId,
      req: req,
    });
  }

  /*
   * The subscription the manage page's link names, for its two routes
   * (get-subscription and update-subscription): the subscriber id and the
   * token from the route, checked together on the status page in the route.
   * Every link that does not open a subscription - no token, a wrong one, a
   * subscriber that does not exist, was deleted or belongs to another status
   * page, a malformed id - gets the same answer, so neither route can be used
   * to find out which subscriptions exist, and the subscriber id alone opens
   * nothing.
   */
  private async findSubscriberForManageLink(data: {
    statusPageId: ObjectID;
    req: ExpressRequest;
  }): Promise<StatusPageSubscriber> {
    const subscriber: StatusPageSubscriber | null =
      await StatusPageSubscriberService.findSubscriberForManagePage({
        statusPageId: data.statusPageId.toString(),
        subscriberId: data.req.params["subscriberId"] as string,
        token: data.req.params["token"] as string,
      });

    if (!subscriber) {
      logger.debug(
        `A manage subscription link on status page ${data.statusPageId.toString()} did not open a subscription.`,
        getLogAttributesFromRequest(data.req as any),
      );

      throw new BadDataException(MANAGE_SUBSCRIPTION_LINK_NOT_VALID_MESSAGE);
    }

    return subscriber;
  }

  /*
   * The project's incident states as a status page is sent them: each one's
   * id, place and resolved and acknowledged flags - what the page needs to
   * tell, by the two rules (Common/Utils/ResolvedState,
   * Common/Utils/AcknowledgedState), which incidents and episodes are
   * resolved and which timeline rows mark a resolve or an acknowledgement.
   * Names stay on the timeline rows that show them.
   */
  private async getIncidentStatesForStatusPage(
    projectId: ObjectID,
  ): Promise<Array<IncidentState>> {
    return await IncidentStateService.findBy({
      query: {
        projectId: projectId,
      },
      select: {
        _id: true,
        isResolvedState: true,
        isAcknowledgedState: true,
        order: true,
      },
      sort: {
        order: SortOrder.Ascending,
      },
      limit: LIMIT_PER_PROJECT,
      skip: 0,
      props: {
        isRoot: true,
      },
    });
  }

  /*
   * Every incident a public status page is sent goes through here - the
   * overview's active and timeline incidents, the incident list and detail,
   * and the incidents an episode lists - so it is where the page's JSON, and
   * the overview cache, are made safe to serve.
   */
  private serializeIncidentsForStatusPage(
    incidents: Array<Incident>,
    monitorsOnStatusPage: Array<ObjectID>,
  ): JSONArray {
    return incidents.map((incident: Incident): JSONObject => {
      const incidentJson: JSONObject = BaseModel.toJSON(incident, Incident);

      // Enforce postmortem visibility before sending or caching status-page JSON.
      if (incident.showPostmortemOnStatusPage !== true) {
        delete incidentJson["postmortemNote"];
        delete incidentJson["postmortemPostedAt"];
        delete incidentJson["postmortemAttachments"];
      }

      /*
       * Which status pages an incident is limited to names the other
       * audiences it is shown to. The display queries never select these
       * columns (IncidentStatusPageScope), so this is a second line of
       * defence against a select that one day does.
       */
      IncidentStatusPageScope.removeScopeColumns(incidentJson);

      /*
       * Only the page's own monitors: the page names an incident's
       * resources from them, and which other monitors it is on is the
       * project's business (#10767). An incident on a monitor the page
       * lists and on an internal one sent both ids.
       */
      if (Array.isArray(incidentJson["monitors"])) {
        incidentJson["monitors"] = StatusPageEpisodeIncidents.keepPageMonitors(
          incident.monitors,
          monitorsOnStatusPage,
        ).map((monitor: Monitor): JSONObject => {
          return {
            _id: (monitor._id || monitor.id?.toString() || "")
              .toString()
              .toLowerCase(),
          };
        });
      }

      return incidentJson;
    });
  }

  /*
   * Every episode a public status page is sent goes through here - the
   * overview's active episodes, and the episode list and detail. Each
   * carries `monitors`: the page's monitors that the incidents of it the
   * page shows are on (StatusPageEpisodeIncidents), what its card names its
   * resources from - never a monitor only a hidden, private or out-of-scope
   * incident of it is on, nor one the page does not list. While the page
   * shows incidents too, grouped or not, and showRelatedIncidentsOnEpisodes
   * is on, each carries those incidents (EPISODE_INCIDENTS_KEY), serialized
   * as every incident the page shows is: grouped, its card lists them, and
   * either way its own page does (#9181). When grouped with
   * showRelatedIncidentsOnEpisodes off, it omits EPISODE_INCIDENTS_KEY (no
   * incident titles or details) and carries only EPISODE_INCIDENT_IDS_KEY so
   * lists and the RSS feed still fold those incidents into the episode card.
   */
  private serializeEpisodesForStatusPage(data: {
    episodes: Array<IncidentEpisode>;
    incidentsByEpisode: Map<string, Array<Incident>>;
    incidentListMode: StatusPageIncidentListMode;
    showRelatedIncidentsOnEpisodes: boolean;
    monitorsOnStatusPage: Array<ObjectID>;
  }): JSONArray {
    const listsIncidents: boolean =
      StatusPageIncidentGrouping.linksIncidentsAndEpisodes(
        data.incidentListMode,
      ) && data.showRelatedIncidentsOnEpisodes;

    const includesIncidentIdsOnly: boolean =
      !listsIncidents &&
      StatusPageIncidentGrouping.isGroupedByEpisode(data.incidentListMode);

    const episodesJson: JSONArray = BaseModel.toJSONArray(
      data.episodes,
      IncidentEpisode,
    );

    for (const episodeJson of episodesJson) {
      const episodeObj: JSONObject = episodeJson as JSONObject;
      const episodeId: string = (episodeObj["_id"]?.toString() || "")
        .trim()
        .toLowerCase();
      const incidents: Array<Incident> =
        (episodeId && data.incidentsByEpisode.get(episodeId)) || [];

      episodeObj["monitors"] =
        StatusPageEpisodeIncidents.getMonitorIdsOfIncidents(incidents).map(
          (monitorId: string): JSONObject => {
            return { _id: monitorId };
          },
        );

      if (listsIncidents) {
        episodeObj[EPISODE_INCIDENTS_KEY] = StatusPageEpisodeIncidents.toJSON({
          incidents: incidents,
          serialize: (list: Array<Incident>): JSONArray => {
            return this.serializeIncidentsForStatusPage(
              list,
              data.monitorsOnStatusPage,
            );
          },
        });
      } else if (includesIncidentIdsOnly) {
        episodeObj[EPISODE_INCIDENT_IDS_KEY] = incidents
          .map((incident: Incident): string => {
            return (
              incident.id?.toString() ||
              incident._id?.toString() ||
              ""
            ).trim();
          })
          .filter((id: string): boolean => {
            return Boolean(id);
          });
      }
    }

    return episodesJson;
  }

  @CaptureSpan()
  public async getIncidents(
    statusPageId: ObjectID,
    incidentId: ObjectID | null,
    req: ExpressRequest,
  ): Promise<ShownToReader> {
    const access: { isOpenToEveryone: boolean } = await this.checkHasReadAccess(
      {
        statusPageId: statusPageId,
        req: req,
      },
    );

    // The list, or an incident of it, after the reader's access is checked.
    const response: JSONObject =
      await StatusPageAPI.incidentListCache.getOrRead({
        statusPageId: statusPageId,
        variant: itemVariantOf(incidentId),
        readProjectId: (): Promise<ObjectID | null> => {
          return StatusPageService.getProjectIdOfStatusPage(statusPageId);
        },
        read: (): Promise<JSONObject> => {
          return this.readShownIncidents(statusPageId, incidentId);
        },
        shouldKeep: keepItemsShown(incidentId, "incidents"),
      });

    return {
      response: response,
      isOpenToEveryone: access.isOpenToEveryone,
    };
  }

  /*
   * The incidents a status page shows, as its Incidents tab reads them - or
   * the one asked for. It does not ask who is reading: its caller checks
   * first (getIncidents).
   */
  @CaptureSpan()
  public async readShownIncidents(
    statusPageId: ObjectID,
    incidentId: ObjectID | null,
  ): Promise<JSONObject> {
    const statusPage: StatusPage | null = await StatusPageService.findOneBy({
      query: {
        _id: statusPageId.toString(),
      },
      select: {
        _id: true,
        projectId: true,
        showIncidentHistoryInDays: true,
        showIncidentLabelsOnStatusPage: true,
        showIncidentsOnStatusPage: true,
        // With the two below, how the page lists them (IncidentGrouping).
        showEpisodesOnStatusPage: true,
        groupIncidentsByEpisode: true,
        showRelatedIncidentsOnEpisodes: true,
        // Read by IncidentStatusPageScope to decide which incidents it shows.
        onlyShowScopedIncidents: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!statusPage) {
      throw new BadDataException("Status Page not found");
    }

    if (!statusPage.showIncidentsOnStatusPage) {
      throw new BadDataException(
        "Incidents are not enabled on this status page.",
      );
    }

    const incidentListMode: StatusPageIncidentListMode =
      StatusPageIncidentGrouping.getMode(statusPage);

    // get monitors on status page.
    const statusPageResources: Array<StatusPageResource> =
      await StatusPageService.getStatusPageResources({
        statusPageId: statusPageId,
      });

    const { monitorsOnStatusPage, monitorsInGroup } =
      await StatusPageService.getMonitorIdsOnStatusPage({
        statusPageId: statusPageId,
        // reuse the resources fetched above instead of re-querying them
        statusPageResources: statusPageResources,
      });

    const today: Date = OneUptimeDate.getCurrentDate();

    // The window the page names too (Common/Utils/StatusPage/HistoryWindow).
    const historyInDays: number = getStatusPageHistoryInDays(
      statusPage.showIncidentHistoryInDays,
    );
    const historyDays: Date = OneUptimeDate.getSomeDaysAgo(historyInDays);

    /*
     * Only incidents the page shows: IncidentStatusPageScope keeps every
     * query it runs to incidents visible on status pages that are not
     * private (StatusPageVisibility), in SQL.
     */
    let incidentQuery: Query<Incident> = {
      monitors: monitorsOnStatusPage as any,
      projectId: statusPage.projectId!,
      createdAt: QueryHelper.inBetween(historyDays, today),
    };

    if (incidentId) {
      incidentQuery = {
        monitors: monitorsOnStatusPage as any,
        projectId: statusPage.projectId!,
        _id: incidentId.toString(),
      };
    }

    // check if status page has active incident.
    let incidents: Array<Incident> = [];

    let selectIncidents: Select<Incident> = {
      createdAt: true,
      declaredAt: true,
      updatedAt: true,
      title: true,
      description: true,
      _id: true,
      postmortemNote: true,
      postmortemPostedAt: true,
      showPostmortemOnStatusPage: true,
      postmortemAttachments: {
        _id: true,
        name: true,
      },
      incidentSeverity: {
        name: true,
        color: true,
      },
      currentIncidentState: {
        name: true,
        color: true,
        _id: true,
        order: true,
      },
      monitors: {
        _id: true,
      },
    };

    if (statusPage.showIncidentLabelsOnStatusPage) {
      selectIncidents = {
        ...selectIncidents,
        labels: {
          name: true,
          color: true,
        },
      };
    }

    if (monitorsOnStatusPage.length > 0) {
      /*
       * Through IncidentStatusPageScope, like every incident read here that
       * decides what the page shows: an incident limited to other status
       * pages is left out, and so is an unlimited one when this page only
       * shows incidents limited to it. The scope is applied in SQL, before
       * LIMIT_PER_PROJECT cuts the list, not filtered out afterwards.
       */
      incidents = await IncidentStatusPageScope.findIncidentsForStatusPage({
        statusPage: statusPage,
        query: incidentQuery,
        select: selectIncidents,
        sort: {
          declaredAt: SortOrder.Descending,
          createdAt: SortOrder.Descending,
        },
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: {
          isRoot: true,
        },
      });

      let activeIncidents: Array<Incident> = [];

      const unresolvedIncidentStates: Array<IncidentState> =
        await IncidentStateService.getUnresolvedIncidentStates(
          statusPage.projectId!,
          {
            isRoot: true,
          },
        );

      const unresolvbedIncidentStateIds: Array<ObjectID> =
        unresolvedIncidentStates.map((state: IncidentState) => {
          return state.id!;
        });

      // If there is no particular incident id to fetch then fetch active incidents.
      if (!incidentId) {
        activeIncidents =
          await IncidentStatusPageScope.findIncidentsForStatusPage({
            statusPage: statusPage,
            query: {
              monitors: monitorsOnStatusPage as any,
              currentIncidentStateId: QueryHelper.any(
                unresolvbedIncidentStateIds,
              ),
              projectId: statusPage.projectId!,
            },
            select: selectIncidents,
            sort: {
              declaredAt: SortOrder.Descending,
              createdAt: SortOrder.Descending,
            },

            skip: 0,
            limit: LIMIT_PER_PROJECT,
            props: {
              isRoot: true,
            },
          });
      }

      incidents = [...activeIncidents, ...incidents];

      // get distinct by id.

      incidents = ArrayUtil.distinctByFieldName(incidents, "_id");
    }

    const incidentsOnStatusPage: Array<ObjectID> = incidents.map(
      (incident: Incident) => {
        return incident.id!;
      },
    );

    let incidentPublicNotes: Array<IncidentPublicNote> = [];

    if (incidentsOnStatusPage.length > 0) {
      incidentPublicNotes = await IncidentPublicNoteService.findBy({
        query: {
          incidentId: QueryHelper.any(incidentsOnStatusPage),
          projectId: statusPage.projectId!,
          // Published notes only: one waiting for approval is shown nowhere.
          isPublished: true,
        },
        select: {
          postedAt: true,
          note: true,
          incidentId: true,
          attachments: {
            _id: true,
            name: true,
          },
        },
        sort: {
          postedAt: SortOrder.Descending, // new note first
        },
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: {
          isRoot: true,
        },
      });
    }

    let incidentStateTimelines: Array<IncidentStateTimeline> = [];

    if (incidentsOnStatusPage.length > 0) {
      incidentStateTimelines = await IncidentStateTimelineService.findBy({
        query: {
          incidentId: QueryHelper.any(incidentsOnStatusPage),
          projectId: statusPage.projectId!,
        },
        select: {
          _id: true,
          createdAt: true,
          startsAt: true,
          incidentId: true,
          incidentStateId: true,
          incidentState: {
            name: true,
            color: true,
            isCreatedState: true,
            isAcknowledgedState: true,
          },
        },
        sort: {
          startsAt: SortOrder.Descending, // newer state changes first
        },

        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: {
          isRoot: true,
        },
      });
    }

    // The project's incident states: where its resolved state sits.
    const incidentStates: Array<IncidentState> =
      await this.getIncidentStatesForStatusPage(statusPage.projectId!);

    /*
     * While the page shows episodes too, an incident's page names the
     * episodes it is part of, as each episode's page lists its incidents
     * (#9181). Grouped by episode, such an incident has no card of its own,
     * so a reader who lands on it - from the uptime history, or a
     * subscriber's message - can open the card it is listed in.
     */
    let partOfEpisodes: Array<ShownEpisodeOfIncident> = [];

    if (
      incidentId &&
      incidents.length > 0 &&
      StatusPageIncidentGrouping.linksIncidentsAndEpisodes(incidentListMode)
    ) {
      partOfEpisodes =
        await StatusPageEpisodeIncidents.getShownEpisodesOfIncident({
          projectId: statusPage.projectId!,
          incidentId: incidentId,
        });
    }

    /*
     * Named as written (incidentListMode, INCIDENT_LIST_MODE_RESPONSE_KEY),
     * so the public API's docs are held to list it.
     */
    const response: JSONObject = {
      [HISTORY_IN_DAYS_RESPONSE_KEY]: historyInDays,
      incidentListMode: incidentListMode,
      incidentPublicNotes: BaseModel.toJSONArray(
        incidentPublicNotes,
        IncidentPublicNote,
      ),
      incidentStates: BaseModel.toJSONArray(incidentStates, IncidentState),
      incidents: this.serializeIncidentsForStatusPage(
        incidents,
        monitorsOnStatusPage,
      ),
      statusPageResources: BaseModel.toJSONArray(
        statusPageResources,
        StatusPageResource,
      ),
      incidentStateTimelines: BaseModel.toJSONArray(
        incidentStateTimelines,
        IncidentStateTimeline,
      ),
      monitorsInGroup: JSONFunctions.serialize(monitorsInGroup),
    };

    // An incident read by its id: the episodes of it the page shows.
    if (incidentId) {
      response[PART_OF_EPISODES_RESPONSE_KEY] = partOfEpisodes.map(
        (episode: ShownEpisodeOfIncident): JSONObject => {
          return { _id: episode._id, title: episode.title };
        },
      );
    }

    return response;
  }

  @CaptureSpan()
  public async getEpisodes(
    statusPageId: ObjectID,
    episodeId: ObjectID | null,
    req: ExpressRequest,
  ): Promise<ShownToReader> {
    const access: { isOpenToEveryone: boolean } = await this.checkHasReadAccess(
      {
        statusPageId: statusPageId,
        req: req,
      },
    );

    // The list, or an episode of it, after the reader's access is checked.
    const response: JSONObject = await StatusPageAPI.episodeListCache.getOrRead(
      {
        statusPageId: statusPageId,
        variant: itemVariantOf(episodeId),
        readProjectId: (): Promise<ObjectID | null> => {
          return StatusPageService.getProjectIdOfStatusPage(statusPageId);
        },
        read: (): Promise<JSONObject> => {
          return this.readShownEpisodes(statusPageId, episodeId);
        },
        shouldKeep: keepItemsShown(episodeId, "episodes"),
      },
    );

    return {
      response: response,
      isOpenToEveryone: access.isOpenToEveryone,
    };
  }

  /*
   * The episodes a status page shows, as its Incidents tab reads them - or
   * the one asked for. It does not ask who is reading: its caller checks
   * first (getEpisodes).
   */
  @CaptureSpan()
  public async readShownEpisodes(
    statusPageId: ObjectID,
    episodeId: ObjectID | null,
  ): Promise<JSONObject> {
    const statusPage: StatusPage | null = await StatusPageService.findOneBy({
      query: {
        _id: statusPageId.toString(),
      },
      select: {
        _id: true,
        projectId: true,
        showEpisodeHistoryInDays: true,
        showEpisodesOnStatusPage: true,
        showEpisodeLabelsOnStatusPage: true,
        // With the two below, how the page lists them (IncidentGrouping).
        showIncidentsOnStatusPage: true,
        groupIncidentsByEpisode: true,
        showRelatedIncidentsOnEpisodes: true,
        // Read by IncidentStatusPageScope to decide which incidents it shows.
        onlyShowScopedIncidents: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!statusPage) {
      throw new BadDataException("Status Page not found");
    }

    if (!statusPage.showEpisodesOnStatusPage) {
      throw new BadDataException(
        "Episodes are not enabled on this status page.",
      );
    }

    // get monitors on status page.
    const statusPageResources: Array<StatusPageResource> =
      await StatusPageService.getStatusPageResources({
        statusPageId: statusPageId,
      });

    const { monitorsOnStatusPage, monitorsInGroup } =
      await StatusPageService.getMonitorIdsOnStatusPage({
        statusPageId: statusPageId,
        // reuse the resources fetched above instead of re-querying them
        statusPageResources: statusPageResources,
      });

    const today: Date = OneUptimeDate.getCurrentDate();

    // The window the page names too (Common/Utils/StatusPage/HistoryWindow).
    const historyInDays: number = getStatusPageHistoryInDays(
      statusPage.showEpisodeHistoryInDays,
    );
    const historyDays: Date = OneUptimeDate.getSomeDaysAgo(historyInDays);

    /*
     * Get incidents that have monitors on this status page and are shown by
     * it (visible on status pages, not private, and in scope). An episode
     * none of whose incidents this page shows is not listed on the overview
     * or the Incidents tab (#10987), though a direct link by episodeId below
     * still opens it.
     */
    const incidentQuery: Query<Incident> = {
      monitors: monitorsOnStatusPage as any,
      projectId: statusPage.projectId!,
      createdAt: QueryHelper.inBetween(historyDays, today),
    };

    let incidents: Array<Incident> = [];

    if (monitorsOnStatusPage.length > 0) {
      /*
       * An episode is listed through the incidents in it that this page
       * shows, so an incident hidden from status pages, limited to other
       * status pages (or an unlimited one, on a page that only shows
       * incidents limited to it) does not bring its episode here. Newest
       * first, so that when LIMIT_PER_PROJECT cuts the list it keeps the
       * recent episodes.
       */
      incidents = await IncidentStatusPageScope.findIncidentsForStatusPage({
        statusPage: statusPage,
        query: incidentQuery,
        select: {
          _id: true,
        },
        sort: {
          createdAt: SortOrder.Descending,
        },
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: {
          isRoot: true,
        },
      });
    }

    const incidentIds: Array<ObjectID> = incidents.map((incident: Incident) => {
      return incident.id!;
    });

    // Get episode members that link to these incidents
    let episodeMembers: Array<IncidentEpisodeMember> = [];

    if (incidentIds.length > 0) {
      episodeMembers = await IncidentEpisodeMemberService.findBy({
        query: {
          incidentId: QueryHelper.any(incidentIds),
          projectId: statusPage.projectId!,
        },
        select: {
          incidentEpisodeId: true,
          incidentId: true,
        },
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: {
          isRoot: true,
        },
      });
    }

    // Get unique episode IDs
    const episodeIdsFromMembers: Set<string> = new Set();
    for (const member of episodeMembers) {
      if (member.incidentEpisodeId) {
        episodeIdsFromMembers.add(member.incidentEpisodeId.toString());
      }
    }

    // Only episodes the page shows: visible on status pages and not private.
    let episodeQuery: Query<IncidentEpisode> =
      StatusPageVisibilityQuery.shownEpisodes({
        _id: QueryHelper.any(
          Array.from(episodeIdsFromMembers).map((id: string) => {
            return new ObjectID(id);
          }),
        ),
        projectId: statusPage.projectId!,
      });

    if (episodeId) {
      episodeQuery = StatusPageVisibilityQuery.shownEpisodes({
        _id: episodeId.toString(),
        projectId: statusPage.projectId!,
      });

      // When viewing a specific episode, also fetch its members directly
      const episodeMembersForSpecificEpisode: Array<IncidentEpisodeMember> =
        await IncidentEpisodeMemberService.findBy({
          query: {
            incidentEpisodeId: episodeId,
            projectId: statusPage.projectId!,
          },
          select: {
            incidentEpisodeId: true,
            incidentId: true,
          },
          skip: 0,
          limit: LIMIT_PER_PROJECT,
          props: {
            isRoot: true,
          },
        });

      /*
       * An episode is this page's to show only through an incident in it
       * that the page shows: one on a monitor the page lists, and in scope
       * for the page. Without this check any visible episode of the project
       * could be read from any of its status pages by id - including an
       * episode whose incidents are all limited to other status pages. Like
       * the list, it does not ask whether the incidents themselves are
       * visible on status pages - but never counts a private one - and
       * unlike the list, it has no history window: a link to an older
       * episode keeps working.
       */
      const episodeMemberIncidentIds: Array<ObjectID> =
        episodeMembersForSpecificEpisode
          .map((member: IncidentEpisodeMember) => {
            return member.incidentId;
          })
          .filter((id: ObjectID | undefined): id is ObjectID => {
            return Boolean(id);
          });

      const incidentShownOnStatusPage: Incident | null =
        monitorsOnStatusPage.length > 0 && episodeMemberIncidentIds.length > 0
          ? await IncidentStatusPageScope.findOneIncidentForStatusPage({
              statusPage: statusPage,
              query: {
                _id: QueryHelper.any(episodeMemberIncidentIds),
                monitors: monitorsOnStatusPage as any,
                projectId: statusPage.projectId!,
              },
              select: {
                _id: true,
              },
              props: {
                isRoot: true,
              },
              includeHiddenIncidents: true,
            })
          : null;

      if (!incidentShownOnStatusPage) {
        throw new NotFoundException("Episode not found");
      }
    }

    // Get episodes
    let episodes: Array<IncidentEpisode> = [];

    let selectEpisodes: Select<IncidentEpisode> = {
      createdAt: true,
      declaredAt: true,
      updatedAt: true,
      title: true,
      description: true,
      _id: true,
      episodeNumber: true,
      incidentSeverity: {
        name: true,
        color: true,
      },
      currentIncidentState: {
        name: true,
        color: true,
        _id: true,
        order: true,
        isCreatedState: true,
        isAcknowledgedState: true,
        isResolvedState: true,
      },
      /*
       * Not the episode's incidentCount: it counts every incident in the
       * episode, private ones included, and a status page shows none of
       * those (StatusPageVisibility).
       */
    };

    if (statusPage.showEpisodeLabelsOnStatusPage) {
      selectEpisodes = {
        ...selectEpisodes,
        labels: {
          name: true,
          color: true,
        },
      };
    }

    if (episodeIdsFromMembers.size > 0 || episodeId) {
      episodes = await IncidentEpisodeService.findBy({
        query: episodeQuery,
        select: selectEpisodes,
        sort: {
          declaredAt: SortOrder.Descending,
          createdAt: SortOrder.Descending,
        },
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: {
          isRoot: true,
        },
      });
    }

    // If no specific episode, also fetch active (unresolved) episodes
    if (!episodeId && episodeIdsFromMembers.size > 0) {
      const unresolvedIncidentStates: Array<IncidentState> =
        await IncidentStateService.getUnresolvedIncidentStates(
          statusPage.projectId!,
          {
            isRoot: true,
          },
        );

      const unresolvedIncidentStateIds: Array<ObjectID> =
        unresolvedIncidentStates.map((state: IncidentState) => {
          return state.id!;
        });

      const activeEpisodes: Array<IncidentEpisode> =
        await IncidentEpisodeService.findBy({
          query: StatusPageVisibilityQuery.shownEpisodes({
            _id: QueryHelper.any(
              Array.from(episodeIdsFromMembers).map((id: string) => {
                return new ObjectID(id);
              }),
            ),
            currentIncidentStateId: QueryHelper.any(unresolvedIncidentStateIds),
            projectId: statusPage.projectId!,
          }),
          select: selectEpisodes,
          sort: {
            declaredAt: SortOrder.Descending,
            createdAt: SortOrder.Descending,
          },
          skip: 0,
          limit: LIMIT_PER_PROJECT,
          props: {
            isRoot: true,
          },
        });

      episodes = [...activeEpisodes, ...episodes];
      episodes = ArrayUtil.distinctByFieldName(episodes, "_id");
    }

    /*
     * What each episode's card says of its incidents - the resources they
     * affect, and, grouped by episode, the incidents themselves - from the
     * incidents of it the page shows (StatusPageEpisodeIncidents). A member
     * incident hidden from status pages, private, limited to other pages or
     * on none of the page's monitors names nothing here, as on the
     * overview. (An episode viewed by id brings all of its members.)
     */
    const incidentListMode: StatusPageIncidentListMode =
      StatusPageIncidentGrouping.getMode(statusPage);

    const incidentsByEpisode: Map<
      string,
      Array<Incident>
    > = await StatusPageEpisodeIncidents.getShownIncidentsByEpisode({
      statusPage: statusPage,
      projectId: statusPage.projectId!,
      episodeIds: episodes.map((episode: IncidentEpisode): ObjectID => {
        return episode.id!;
      }),
      monitorsOnStatusPage: monitorsOnStatusPage,
    });

    /*
     * The list leaves out an episode none of whose incidents the page shows,
     * in every mode (#10987), so the Incidents tab agrees with the
     * overview's active episodes. Its own link still opens it, as a
     * subscriber told of it may follow one.
     */
    if (!episodeId) {
      episodes = episodes.filter((episode: IncidentEpisode): boolean => {
        return (
          (incidentsByEpisode.get(episode.id!.toString().toLowerCase()) || [])
            .length > 0
        );
      });
    }

    const episodesOnStatusPage: Array<ObjectID> = episodes.map(
      (episode: IncidentEpisode) => {
        return episode.id!;
      },
    );

    // Get public notes for episodes
    let episodePublicNotes: Array<IncidentEpisodePublicNote> = [];

    if (episodesOnStatusPage.length > 0) {
      episodePublicNotes = await IncidentEpisodePublicNoteService.findBy({
        query: {
          incidentEpisodeId: QueryHelper.any(episodesOnStatusPage),
          projectId: statusPage.projectId!,
          // Published notes only: one waiting for approval is shown nowhere.
          isPublished: true,
        },
        select: {
          postedAt: true,
          note: true,
          incidentEpisodeId: true,
          attachments: {
            _id: true,
            name: true,
          },
        },
        sort: {
          postedAt: SortOrder.Descending,
        },
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: {
          isRoot: true,
        },
      });
    }

    // Get state timelines for episodes
    let episodeStateTimelines: Array<IncidentEpisodeStateTimeline> = [];

    if (episodesOnStatusPage.length > 0) {
      episodeStateTimelines = await IncidentEpisodeStateTimelineService.findBy({
        query: {
          incidentEpisodeId: QueryHelper.any(episodesOnStatusPage),
          projectId: statusPage.projectId!,
        },
        select: {
          _id: true,
          createdAt: true,
          startsAt: true,
          incidentEpisodeId: true,
          incidentStateId: true,
          incidentState: {
            name: true,
            color: true,
            isCreatedState: true,
            isAcknowledgedState: true,
          },
        },
        sort: {
          startsAt: SortOrder.Descending,
        },
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: {
          isRoot: true,
        },
      });
    }

    // The project's incident states: where its resolved state sits.
    const incidentStates: Array<IncidentState> =
      await this.getIncidentStatesForStatusPage(statusPage.projectId!);

    const episodesJson: JSONArray = this.serializeEpisodesForStatusPage({
      episodes: episodes,
      incidentsByEpisode: incidentsByEpisode,
      incidentListMode: incidentListMode,
      showRelatedIncidentsOnEpisodes:
        StatusPageIncidentGrouping.showsRelatedIncidentsOnEpisodes(statusPage),
      monitorsOnStatusPage: monitorsOnStatusPage,
    });

    const response: JSONObject = {
      [HISTORY_IN_DAYS_RESPONSE_KEY]: historyInDays,
      incidentListMode: incidentListMode,
      episodePublicNotes: BaseModel.toJSONArray(
        episodePublicNotes,
        IncidentEpisodePublicNote,
      ),
      incidentStates: BaseModel.toJSONArray(incidentStates, IncidentState),
      episodes: episodesJson,
      statusPageResources: BaseModel.toJSONArray(
        statusPageResources,
        StatusPageResource,
      ),
      episodeStateTimelines: BaseModel.toJSONArray(
        episodeStateTimelines,
        IncidentEpisodeStateTimeline,
      ),
      monitorsInGroup: JSONFunctions.serialize(monitorsInGroup),
    };

    return response;
  }

  @CaptureSpan()
  public async getStatusPageResourcesAndTimelines(data: {
    statusPageId: ObjectID;
    /*
     * When omitted, the timeline window is computed from the status page's
     * own showUptimeHistoryInDays (clamped to 1..90 days, ending now) —
     * the status page row is fetched below anyway, so callers that want the
     * page-configured window (the overview endpoint) don't need their own
     * StatusPage query just to read that column.
     */
    startDateForMonitorTimeline?: Date | undefined;
    endDateForMonitorTimeline?: Date | undefined;
    /*
     * The overview builds its day buckets apart, in each visitor's zone
     * (buildUptimeHistory), so it asks for none here. Everything else that
     * reads this - the uptime endpoint - gets UTC buckets, which is all a
     * whole-window total needs.
     */
    includeUptimeDailyAggregate?: boolean | undefined;
    /*
     * Every row of the page's monitors over the window, up to 10,000. Both
     * callers ask for none here - they come back empty, and Postgres is not
     * asked: the overview reads them apart, only for a reader that asks for
     * them (buildMonitorStatusTimelines, StatusPageOverviewTimelines), and
     * the uptime endpoint reads only those of the monitors it measures from
     * them, normally none (StatusPageUptimeFallbackRows, #12540).
     */
    includeMonitorStatusTimelines?: boolean | undefined;
  }): Promise<{
    statusPageResources: StatusPageResource[];
    monitorStatuses: MonitorStatus[];
    monitorStatusTimelines: MonitorStatusTimeline[];
    uptimeDailyAggregate: UptimeDailyAggregate;
    monitorGroupCurrentStatuses: Dictionary<ObjectID>;
    /*
     * The ids of the resources the page draws as not monitored
     * (FrozenMonitorResources.getNotMonitoredResourceIds): a monitor whose
     * monitoring is off or that nothing has checked yet, a monitor group
     * whose monitors all are one or the other.
     */
    notMonitoredResourceIds: Array<string>;
    /*
     * Of those, the ones it words Not monitored yet: nothing has checked
     * them yet (FrozenMonitorResources.getNotMonitoredYetResourceIds).
     */
    notMonitoredYetResourceIds: Array<string>;
    statusPageGroups: StatusPageGroup[];
    statusPage: StatusPage;
    monitorsOnStatusPage: ObjectID[];
    /*
     * The monitors whose history or uptime the page shows: each resource's
     * own monitor, and every monitor of a group whose resource does.
     */
    monitorsOnStatusPageForTimeline: ObjectID[];
    monitorsInGroup: Dictionary<ObjectID[]>;
    startDateForMonitorTimeline: Date;
    endDateForMonitorTimeline: Date;
  }> {
    const objectId: ObjectID = data.statusPageId;

    const statusPage: StatusPage | null = await StatusPageService.findOneBy({
      query: {
        _id: objectId.toString(),
      },
      select: {
        _id: true,
        projectId: true,
        isPublicStatusPage: true,
        overviewPageDescription: true,
        showIncidentLabelsOnStatusPage: true,
        showScheduledEventLabelsOnStatusPage: true,
        showEpisodeLabelsOnStatusPage: true,
        downtimeMonitorStatuses: {
          _id: true,
        },
        defaultBarColor: true,
        showOverallUptimePercentOnStatusPage: true,
        overallUptimePercentPrecision: true,
        showAnnouncementsOnStatusPage: true,
        showIncidentsOnStatusPage: true,
        showEpisodesOnStatusPage: true,
        // With the two above, how the page lists them (IncidentGrouping).
        groupIncidentsByEpisode: true,
        showRelatedIncidentsOnEpisodes: true,
        showScheduledMaintenanceEventsOnStatusPage: true,
        showUptimeHistoryInDays: true,
        /*
         * Read by IncidentStatusPageScope to decide which incidents the
         * overview shows. Not public: the overview removes it again.
         */
        onlyShowScopedIncidents: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!statusPage) {
      throw new BadDataException("Status Page not found");
    }

    let startDateForMonitorTimeline: Date | undefined =
      data.startDateForMonitorTimeline;
    let endDateForMonitorTimeline: Date | undefined =
      data.endDateForMonitorTimeline;

    if (!startDateForMonitorTimeline || !endDateForMonitorTimeline) {
      let uptimeHistoryDays: number = statusPage.showUptimeHistoryInDays || 90;

      if (uptimeHistoryDays > 90) {
        uptimeHistoryDays = 90;
      }

      if (uptimeHistoryDays < 1) {
        uptimeHistoryDays = 1;
      }

      startDateForMonitorTimeline =
        OneUptimeDate.getSomeDaysAgo(uptimeHistoryDays);
      endDateForMonitorTimeline = OneUptimeDate.getCurrentDate();
    }

    //get monitor statuses

    const monitorStatuses: Array<MonitorStatus> =
      await MonitorStatusService.findBy({
        query: {
          projectId: statusPage.projectId!,
        },
        select: {
          name: true,
          color: true,
          priority: true,
          isOperationalState: true,
          isOfflineState: true,
          isArchived: true,
        },
        sort: {
          priority: SortOrder.Ascending,
        },
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: {
          isRoot: true,
        },
      });

    // get resource groups.

    const groups: Array<StatusPageGroup> = await StatusPageGroupService.findBy({
      query: {
        statusPageId: objectId,
      },
      select: {
        name: true,
        order: true,
        description: true,
        isExpandedByDefault: true,
        showCurrentStatus: true,
        showUptimePercent: true,
        uptimePercentPrecision: true,
        viewMode: true,
        rowAxisLabel: true,
        columnAxisLabel: true,
        rowAxisValues: true,
        columnAxisValues: true,
        parentStatusPageGroupId: true,
        statusAggregation: true,
        offlineThresholdPercent: true,
      },
      sort: {
        order: SortOrder.Ascending,
      },
      skip: 0,
      limit: LIMIT_PER_PROJECT,
      props: {
        isRoot: true,
      },
    });

    /*
     * get monitors on status page. An archived monitor is retired and its
     * status frozen: it is not shown, and its timeline is not read
     * (FrozenMonitorResources). A monitor whose monitoring is off is shown,
     * as Not monitored: monitor.disableActiveMonitoring is read to tell.
     */
    const statusPageResources: Array<StatusPageResource> =
      FrozenMonitorResources.withoutArchivedMonitors(
        await StatusPageResourceService.findBy({
          query: {
            statusPageId: objectId,
          },
          select: {
            statusPageGroupId: true,
            statusPageGroup: {
              name: true,
              viewMode: true,
              rowAxisLabel: true,
              columnAxisLabel: true,
            },
            monitorId: true,
            displayTooltip: true,
            displayDescription: true,
            displayName: true,
            showStatusHistoryChart: true,
            showCurrentStatus: true,
            order: true,
            monitor: {
              _id: true,
              currentMonitorStatusId: true,
              isArchived: true,
              ...MONITORING_OFF_SELECT,
              /*
               * And whether anything has checked it yet: one nothing has is
               * drawn as Not monitored yet (FrozenMonitorResources, #8899).
               * Read for that alone, and taken off before the page is sent.
               */
              ...MONITOR_NOT_MONITORED_YET_SELECT,
            },
            monitorGroupId: true,
            showUptimePercent: true,
            uptimePercentPrecision: true,
            rowAxisValue: true,
            columnAxisValue: true,
          },
          sort: {
            order: SortOrder.Ascending,
          },
          skip: 0,
          limit: LIMIT_PER_PROJECT,
          props: {
            isRoot: true,
          },
        }),
      );

    // The statuses a monitor can start in, which no check stands behind.
    const startingStatusIds: StartingStatusIds =
      FrozenMonitorResources.getStartingStatusIds(monitorStatuses);

    const monitorGroupIds: Array<ObjectID> = statusPageResources
      .map((resource: StatusPageResource) => {
        return resource.monitorGroupId!;
      })
      .filter((id: ObjectID) => {
        return Boolean(id); // remove nulls
      });

    // get monitors in the group.
    const monitorGroupCurrentStatuses: Dictionary<ObjectID> = {};
    const monitorsInGroup: Dictionary<Array<ObjectID>> = {};

    // get monitor status charts.
    const monitorsOnStatusPage: Array<ObjectID> = statusPageResources
      .map((monitor: StatusPageResource) => {
        return monitor.monitorId!;
      })
      .filter((id: ObjectID) => {
        return Boolean(id); // remove nulls
      });

    const monitorsOnStatusPageForTimeline: Array<ObjectID> = statusPageResources
      .filter((monitor: StatusPageResource) => {
        return monitor.showStatusHistoryChart || monitor.showUptimePercent;
      })
      .map((monitor: StatusPageResource) => {
        return monitor.monitorId!;
      })
      .filter((id: ObjectID) => {
        return Boolean(id); // remove nulls
      });

    /*
     * Batched: this loop used to issue 4 queries per monitor group per page
     * view (3 inside MonitorGroupService.getCurrentStatus + one duplicate
     * group-resource fetch), on the hottest public endpoint in the product.
     * One shared fetch + the already-loaded `monitorStatuses` now serve every
     * group.
     */
    const monitorGroupResourcesByGroupId: Dictionary<
      Array<MonitorGroupResource>
    > =
      await MonitorGroupService.getMonitorGroupResourcesByGroupIds(
        monitorGroupIds,
      );

    /*
     * A group whose monitors all have monitoring off, or are not monitored
     * yet, is left out: nothing checks it, so the status it is left at says
     * nothing. The page draws it as Not monitored (or Not monitored yet),
     * with each monitor whose monitoring is off or that nothing has checked.
     */
    const monitorGroupStatuses: Dictionary<MonitorStatus> =
      FrozenMonitorResources.withoutNotMonitoredMonitorGroups({
        monitorGroupStatuses:
          await MonitorGroupService.getCurrentStatusesForMonitorGroups({
            monitorGroupIds: monitorGroupIds,
            monitorStatuses: monitorStatuses,
            monitorGroupResources: monitorGroupResourcesByGroupId,
          }),
        monitorGroupResources: monitorGroupResourcesByGroupId,
        startingStatusIds: startingStatusIds,
      });

    const notMonitoredResourceIds: Array<string> =
      FrozenMonitorResources.getNotMonitoredResourceIds({
        statusPageResources: statusPageResources,
        monitorGroupResources: monitorGroupResourcesByGroupId,
        startingStatusIds: startingStatusIds,
      });

    const notMonitoredYetResourceIds: Array<string> =
      FrozenMonitorResources.getNotMonitoredYetResourceIds({
        statusPageResources: statusPageResources,
        monitorGroupResources: monitorGroupResourcesByGroupId,
        startingStatusIds: startingStatusIds,
      });

    // What told a monitor nothing has checked is not the page's to show.
    FrozenMonitorResources.forgetNotMonitoredYetFields(statusPageResources);

    for (const monitorGroupId of monitorGroupIds) {
      // get current status of monitors in the group.

      const currentStatus: MonitorStatus | undefined =
        monitorGroupStatuses[monitorGroupId.toString()];

      if (currentStatus) {
        monitorGroupCurrentStatuses[monitorGroupId.toString()] =
          currentStatus.id!;
      }

      // get monitors in the group.

      const monitorsInGroupIds: Array<ObjectID> = (
        monitorGroupResourcesByGroupId[monitorGroupId.toString()] || []
      )
        .map((resource: MonitorGroupResource) => {
          return resource.monitorId!;
        })
        .filter((id: ObjectID) => {
          return Boolean(id); // remove nulls
        });

      const shouldShowTimelineForThisGroup: boolean = Boolean(
        statusPageResources.find((resource: StatusPageResource) => {
          return (
            resource.monitorGroupId?.toString() === monitorGroupId.toString() &&
            (resource.showStatusHistoryChart || resource.showUptimePercent)
          );
        }),
      );

      for (const monitorId of monitorsInGroupIds) {
        if (!monitorId) {
          continue;
        }

        if (
          !monitorsOnStatusPage.find((item: ObjectID) => {
            return item.toString() === monitorId.toString();
          })
        ) {
          monitorsOnStatusPage.push(monitorId);
        }

        // add this to the timeline event for this group.

        if (
          shouldShowTimelineForThisGroup &&
          !monitorsOnStatusPageForTimeline.find((item: ObjectID) => {
            return item.toString() === monitorId.toString();
          })
        ) {
          monitorsOnStatusPageForTimeline.push(monitorId);
        }
      }

      monitorsInGroup[monitorGroupId.toString()] = monitorsInGroupIds;
    }

    const monitorStatusTimelines: Array<MonitorStatusTimeline> =
      data.includeMonitorStatusTimelines === false
        ? []
        : await StatusPageService.getMonitorStatusTimelineForStatusPage({
            monitorIds: monitorsOnStatusPageForTimeline,
            startDate: startDateForMonitorTimeline,
            endDate: endDateForMonitorTimeline,
          });

    /*
     * What the uptime bars are actually painted from.
     *
     * `monitorStatusTimelines` above stays in the overview for a reader that
     * asks for it - it is documented public API and the E2E helpers read it
     * for current status - but it must NOT drive the bars. It is capped at
     * LIMIT_MAX across every monitor on the page and sorted newest-first, so
     * on a page with churny monitors it returns a few recent days and
     * silently drops the rest.
     */
    const uptimeDailyAggregate: UptimeDailyAggregate =
      data.includeUptimeDailyAggregate === false
        ? {
            monitors: [],
            isComplete: true,
            completeFrom: null,
            timezone: DEFAULT_UPTIME_AGGREGATE_TIMEZONE,
          }
        : await StatusPageService.getUptimeDailyAggregateForStatusPage({
            monitorIds: monitorsOnStatusPageForTimeline,
            startDate: startDateForMonitorTimeline,
            endDate: endDateForMonitorTimeline,
          });

    // return everything.

    return {
      statusPageResources,
      monitorStatuses,
      monitorGroupCurrentStatuses,
      notMonitoredResourceIds,
      notMonitoredYetResourceIds,
      statusPageGroups: groups,
      monitorStatusTimelines,
      uptimeDailyAggregate,
      statusPage,
      monitorsOnStatusPage,
      monitorsOnStatusPageForTimeline,
      monitorsInGroup,
      startDateForMonitorTimeline,
      endDateForMonitorTimeline,
    };
  }

  /*
   * Merged downtime for every monitor group on the page whose resource shows
   * its uptime, keyed by monitor group id: the time at least one of the
   * group's monitors was in one of the page's downtime statuses, and the time
   * at least one of them was recorded, over [startDate, endDate].
   *
   * A monitor group is down whenever one of its monitors is. The per-monitor
   * day aggregate cannot say when that was, and monitorStatusTimelines arrive
   * under one 10,000 row cap across every monitor on the page, newest first -
   * on a page with a flapping monitor, the last few days of the window. So the
   * database merges each group's monitors over every row, once per distinct
   * set of monitors however many groups or resources share it.
   *
   * The overview ships the result and the uptime endpoint reads it, so both
   * measure a monitor group the same way.
   */
  @CaptureSpan()
  public async getMergedDowntimeByMonitorGroupId(data: {
    statusPageResources: Array<StatusPageResource>;
    monitorsInGroup: Dictionary<Array<ObjectID>>;
    downtimeMonitorStatuses: Array<MonitorStatus>;
    startDate: Date;
    endDate: Date;
  }): Promise<Dictionary<MergedDowntimeTotals>> {
    const mergedDowntimeByMonitorGroupId: Dictionary<MergedDowntimeTotals> = {};
    const mergedDowntimeByMonitorSet: Dictionary<MergedDowntimeTotals> = {};

    const downtimeMonitorStatusIds: Array<string> = data.downtimeMonitorStatuses
      .map((status: MonitorStatus): string => {
        return status.id?.toString() || "";
      })
      .filter(Boolean);

    for (const resource of data.statusPageResources) {
      if (!resource.monitorGroupId || !resource.showUptimePercent) {
        continue;
      }

      const monitorGroupId: string = resource.monitorGroupId.toString();

      if (mergedDowntimeByMonitorGroupId[monitorGroupId]) {
        continue;
      }

      const monitorIds: Array<ObjectID> =
        data.monitorsInGroup[monitorGroupId] || [];
      const monitorSetKey: string =
        StatusPageServiceType.getMonitorSetKey(monitorIds);

      if (!mergedDowntimeByMonitorSet[monitorSetKey]) {
        mergedDowntimeByMonitorSet[monitorSetKey] =
          await StatusPageService.getMergedDowntimeForStatusPage({
            monitorIds: monitorIds,
            downtimeMonitorStatusIds: downtimeMonitorStatusIds,
            startDate: data.startDate,
            endDate: data.endDate,
          });
      }

      mergedDowntimeByMonitorGroupId[monitorGroupId] =
        mergedDowntimeByMonitorSet[monitorSetKey]!;
    }

    return mergedDowntimeByMonitorGroupId;
  }

  /*
   * The page's overview, kept by the resolved id, so domain-served and
   * id-served views share one entry, and by its project's generation, so a
   * record the page stops showing is not served from it
   * (StatusPageOverviewCache). The overview and the summary both read it.
   * Ask it only after checkHasReadAccess: the entry is the same for every
   * reader. The cached JSONObject is shared across requests and must never
   * be mutated.
   */
  public async getCachedOverviewResponse(
    statusPageId: ObjectID,
    options?: {
      /*
       * The zone the visitor's uptime history is cut in - whatever they
       * sent, resolved by StatusPageUptimeTimezone (UTC when it cannot be
       * used). Every visitor shares the rest of the overview; the history
       * is kept beside it per clock.
       */
      timezone?: unknown;
      /*
       * Whether the response carries the timeline rows
       * (StatusPageOverviewTimelines): it does unless this is false, as the
       * overview always did. The status page asks without them.
       */
      withMonitorStatusTimelines?: boolean | undefined;
    },
  ): Promise<JSONObject> {
    const encoded: PreEncodedJsonPayload =
      await this.getCachedEncodedOverviewResponse(statusPageId, options);

    return encoded.jsonObject;
  }

  public async getCachedEncodedOverviewResponse(
    statusPageId: ObjectID,
    options?: {
      timezone?: unknown;
      withMonitorStatusTimelines?: boolean | undefined;
    },
  ): Promise<PreEncodedJsonPayload> {
    const base: StatusPageOverviewBase =
      await this.getCachedOverviewBase(statusPageId);

    const timezone: string = StatusPageUptimeTimezone.resolve(
      options?.timezone,
    );

    return await StatusPageOverviewCache.getOrBuildEncodedOverviewInZone({
      overview: base,
      timezone: timezone,
      build: async (): Promise<{ json: JSONObject; cutIn: string }> => {
        return await this.buildUptimeHistory({
          inputs: base.uptimeHistory,
          timezone: timezone,
        });
      },
      // Read for the first reader that asks for them, and kept on the overview.
      buildMonitorStatusTimelines:
        options?.withMonitorStatusTimelines === false
          ? undefined
          : async (): Promise<JSONObject> => {
              return await this.buildMonitorStatusTimelines(base.uptimeHistory);
            },
    });
  }

  /*
   * The page's overview without its uptime history, which is the same for
   * every visitor - what the summary reads. Cached as the overview is.
   */
  public async getCachedOverviewBase(
    statusPageId: ObjectID,
  ): Promise<StatusPageOverviewBase> {
    return await StatusPageOverviewCache.getOrBuild<StatusPageOverviewBase>({
      statusPageId: statusPageId,
      readProjectId: async (): Promise<ObjectID | null> => {
        return await StatusPageService.getProjectIdOfStatusPage(statusPageId);
      },
      build: async (): Promise<StatusPageOverviewBase> => {
        return await this.buildOverviewBase(statusPageId);
      },
      // Built once for every process (StatusPageSharedReads).
      shared: STATUS_PAGE_OVERVIEW_BASE_FORM,
    });
  }

  /*
   * The page's uptime history in one zone: every monitor's day buckets
   * (uptimeDailyAggregate) and every monitor group's
   * (monitorGroupUptimeDailyAggregate), cut on that zone's days over the
   * overview's window, so each bar is one of the visitor's calendar days.
   *
   * A zone the database cannot cut days in - its tzdata older than the
   * zone, or without a name moment still knows - would fail the whole
   * overview, so the history falls back to UTC, the days the page always
   * drew, and says so in its `timezone`.
   */
  @CaptureSpan()
  public async buildUptimeHistory(data: {
    inputs: StatusPageUptimeHistoryInputs;
    timezone: string;
  }): Promise<{ json: JSONObject; cutIn: string }> {
    const build: (
      timezone: string,
    ) => Promise<{ json: JSONObject; cutIn: string }> = async (
      timezone: string,
    ): Promise<{ json: JSONObject; cutIn: string }> => {
      const [uptimeDailyAggregate, monitorGroupUptimeDailyAggregate]: [
        UptimeDailyAggregate,
        MonitorGroupUptimeDailyAggregate,
      ] = await Promise.all([
        StatusPageService.getUptimeDailyAggregateForStatusPage({
          monitorIds: data.inputs.monitorIds,
          startDate: data.inputs.startDate,
          endDate: data.inputs.endDate,
          timezone: timezone,
        }),
        StatusPageService.getMonitorGroupUptimeDailyAggregateForStatusPage({
          monitorGroups: data.inputs.monitorGroups,
          rankedMonitorStatusIds: data.inputs.rankedMonitorStatusIds,
          startDate: data.inputs.startDate,
          endDate: data.inputs.endDate,
          timezone: timezone,
        }),
      ]);

      // the overview's keys this adds to what every visitor shares.
      const response: JSONObject = {
        uptimeDailyAggregate:
          UptimeDailyAggregateUtil.toJSON(uptimeDailyAggregate),
        monitorGroupUptimeDailyAggregate:
          MonitorGroupUptimeDailyAggregateUtil.toJSON(
            monitorGroupUptimeDailyAggregate,
          ),
      };

      return { json: response, cutIn: timezone };
    };

    if (data.timezone === DEFAULT_UPTIME_AGGREGATE_TIMEZONE) {
      return await build(DEFAULT_UPTIME_AGGREGATE_TIMEZONE);
    }

    try {
      return await build(data.timezone);
    } catch (err) {
      logger.error(
        `Could not cut a status page's uptime history in ${data.timezone}; drawing it in UTC: ${String(err)}`,
      );

      return await build(DEFAULT_UPTIME_AGGREGATE_TIMEZONE);
    }
  }

  /*
   * Builds the full overview payload for one status page. Everything below
   * is a pure function of the statusPageId — every query runs with isRoot
   * props and nothing is read from the request — which is what makes the
   * result safe to cache and share across requests. The returned JSONObject
   * must never be mutated after build.
   */
  @CaptureSpan()
  public async buildOverviewResponse(
    statusPageId: ObjectID,
    options?: {
      // the zone to cut the uptime history in; see getCachedOverviewResponse.
      timezone?: unknown;
      // false leaves the timeline rows out; see getCachedOverviewResponse.
      withMonitorStatusTimelines?: boolean | undefined;
    },
  ): Promise<JSONObject> {
    const base: StatusPageOverviewBase =
      await this.buildOverviewBase(statusPageId);

    const history: { json: JSONObject; cutIn: string } =
      await this.buildUptimeHistory({
        inputs: base.uptimeHistory,
        timezone: StatusPageUptimeTimezone.resolve(options?.timezone),
      });

    const monitorStatusTimelines: JSONObject =
      options?.withMonitorStatusTimelines === false
        ? {}
        : await this.buildMonitorStatusTimelines(base.uptimeHistory);

    return { ...base.response, ...monitorStatusTimelines, ...history.json };
  }

  /*
   * The overview's timeline rows (StatusPageOverviewTimelines): every row
   * of the monitors whose history or uptime the page shows, over the
   * overview's window, newest first, at most LIMIT_MAX for the whole page
   * (StatusPageService.getMonitorStatusTimelineForStatusPage). The same
   * monitors and window as the uptime history, so a pure function of the
   * overview it is read for.
   *
   * Read only for a reader that asks for them, once per overview
   * (StatusPageOverviewCache.getOrBuildMonitorStatusTimelines): the status
   * page draws nothing from them, and buildOverviewBase no longer reads
   * them on every build.
   */
  @CaptureSpan()
  public async buildMonitorStatusTimelines(
    inputs: StatusPageUptimeHistoryInputs,
  ): Promise<JSONObject> {
    const monitorStatusTimelines: Array<MonitorStatusTimeline> =
      await StatusPageService.getMonitorStatusTimelineForStatusPage({
        monitorIds: inputs.monitorIds,
        startDate: inputs.startDate,
        endDate: inputs.endDate,
      });

    const response: JSONObject = {
      monitorStatusTimelines: BaseModel.toJSONArray(
        monitorStatusTimelines,
        MonitorStatusTimeline,
      ),
    };

    return response;
  }

  /*
   * Everything in the overview but its uptime history, which is cut in each
   * visitor's zone (buildUptimeHistory), and its timeline rows, read only
   * for a reader that asks for them (buildMonitorStatusTimelines); and what
   * both are built from. A pure function of the statusPageId, like the
   * overview.
   */
  @CaptureSpan()
  public async buildOverviewBase(
    statusPageId: ObjectID,
  ): Promise<StatusPageOverviewBase> {
    /*
     * The timeline window comes from the status page's configured
     * showUptimeHistoryInDays. getStatusPageResourcesAndTimelines
     * fetches the status page row anyway, so let it compute the window
     * (clamped to 1..90 days, ending now) instead of issuing a separate
     * StatusPage query here just to read that one column.
     */
    const {
      monitorStatuses,
      monitorGroupCurrentStatuses,
      notMonitoredResourceIds,
      notMonitoredYetResourceIds,
      statusPageResources,
      statusPage,
      monitorsOnStatusPage,
      monitorsOnStatusPageForTimeline,
      statusPageGroups,
      monitorsInGroup,
      startDateForMonitorTimeline: startDate,
      endDateForMonitorTimeline: endDate,
    } = await this.getStatusPageResourcesAndTimelines({
      statusPageId: statusPageId,
      includeUptimeDailyAggregate: false,
      /*
       * Nor its timeline rows: up to 10,000 of them, which the page draws
       * nothing from. A reader that asks for them has them read apart
       * (buildMonitorStatusTimelines), once per overview.
       */
      includeMonitorStatusTimelines: false,
    });

    // How the page lists its incidents and episodes (IncidentGrouping).
    const incidentListMode: StatusPageIncidentListMode =
      StatusPageIncidentGrouping.getMode(statusPage);

    /*
     * What a monitor group's uptime percentage is read from in the browser,
     * over the same window as the day aggregate. See
     * getMergedDowntimeByMonitorGroupId.
     */
    const mergedDowntimeByMonitorGroupId: Dictionary<MergedDowntimeTotals> =
      await this.getMergedDowntimeByMonitorGroupId({
        statusPageResources: statusPageResources,
        monitorsInGroup: monitorsInGroup,
        downtimeMonitorStatuses: statusPage.downtimeMonitorStatuses || [],
        startDate: startDate,
        endDate: endDate,
      });

    // check if status page has active incident.
    let activeIncidents: Array<Incident> = [];
    if (monitorsOnStatusPage.length > 0) {
      let select: Select<Incident> = {
        createdAt: true,
        declaredAt: true,
        updatedAt: true,
        title: true,
        description: true,
        _id: true,
        postmortemNote: true,
        postmortemPostedAt: true,
        showPostmortemOnStatusPage: true,
        postmortemAttachments: {
          _id: true,
          name: true,
        },
        incidentSeverity: {
          name: true,
          color: true,
        },
        currentIncidentState: {
          _id: true,
          name: true,
          color: true,
          order: true,
        },
        monitors: {
          _id: true,
        },
      };

      if (statusPage.showIncidentLabelsOnStatusPage) {
        select = {
          ...select,
          labels: {
            name: true,
            color: true,
          },
        };
      }

      const unresolvedIncidentStates: Array<IncidentState> =
        await IncidentStateService.getUnresolvedIncidentStates(
          statusPage.projectId!,
          {
            isRoot: true,
          },
        );

      const unresolvedIncidentStateIds: Array<ObjectID> =
        unresolvedIncidentStates.map((state: IncidentState) => {
          return state.id!;
        });

      if (statusPage.showIncidentsOnStatusPage) {
        // Only the incidents in scope for this page; see getIncidents.
        activeIncidents =
          await IncidentStatusPageScope.findIncidentsForStatusPage({
            statusPage: statusPage,
            query: {
              monitors: monitorsOnStatusPage as any,
              currentIncidentStateId: QueryHelper.any(
                unresolvedIncidentStateIds,
              ),
              projectId: statusPage.projectId!,
            },
            select: select,
            sort: {
              declaredAt: SortOrder.Descending,
              createdAt: SortOrder.Descending,
            },

            skip: 0,
            limit: LIMIT_PER_PROJECT,
            props: {
              isRoot: true,
            },
          });
      }
    }

    const incidentsOnStatusPage: Array<ObjectID> = activeIncidents.map(
      (incident: Incident) => {
        return incident.id!;
      },
    );

    let incidentPublicNotes: Array<IncidentPublicNote> = [];

    if (incidentsOnStatusPage.length > 0) {
      incidentPublicNotes = await IncidentPublicNoteService.findBy({
        query: {
          incidentId: QueryHelper.any(incidentsOnStatusPage),
          projectId: statusPage.projectId!,
          // Published notes only: one waiting for approval is shown nowhere.
          isPublished: true,
        },
        select: {
          note: true,
          incidentId: true,
          postedAt: true,
          attachments: {
            _id: true,
            name: true,
          },
        },
        sort: {
          postedAt: SortOrder.Descending, // new note first
        },
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: {
          isRoot: true,
        },
      });
    }

    let incidentStateTimelines: Array<IncidentStateTimeline> = [];

    if (incidentsOnStatusPage.length > 0) {
      incidentStateTimelines = await IncidentStateTimelineService.findBy({
        query: {
          incidentId: QueryHelper.any(incidentsOnStatusPage),
          projectId: statusPage.projectId!,
        },
        select: {
          _id: true,
          createdAt: true,
          startsAt: true,
          incidentId: true,
          incidentStateId: true,
          incidentState: {
            _id: true,
            name: true,
            color: true,
            isCreatedState: true,
            isAcknowledgedState: true,
          },
        },

        sort: {
          startsAt: SortOrder.Descending, // newer state changes first
        },
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: {
          isRoot: true,
        },
      });
    }

    // Fetch active episodes (similar to incidents)
    let activeEpisodes: Array<IncidentEpisode> = [];
    let activeEpisodesJson: JSONArray = [];
    let episodePublicNotes: Array<IncidentEpisodePublicNote> = [];
    let episodeStateTimelines: Array<IncidentEpisodeStateTimeline> = [];

    /*
     * Cheap guard before the expensive part: the block below scans every
     * incident ever attached to this page's monitors (a many-to-many
     * join, up to LIMIT_PER_PROJECT rows) just to discover episode
     * membership — on every overview view, even though most pages have
     * zero active episodes most of the time. One indexed COUNT of the
     * project's unresolved episodes status pages show (visible, not
     * private) lets us skip all of it in the common case.
     * Behavior-preserving: the final activeEpisodes query applies exactly
     * these constraints, so count == 0 implies the block's outputs stay
     * empty.
     */
    let unresolvedIncidentStateIds: Array<ObjectID> = [];
    let hasActiveEpisodes: boolean = false;

    if (
      statusPage.showEpisodesOnStatusPage &&
      monitorsOnStatusPage.length > 0
    ) {
      const unresolvedIncidentStates: Array<IncidentState> =
        await IncidentStateService.getUnresolvedIncidentStates(
          statusPage.projectId!,
          { isRoot: true },
        );

      unresolvedIncidentStateIds = unresolvedIncidentStates.map(
        (state: IncidentState) => {
          return state.id!;
        },
      );

      const activeEpisodeCount: PositiveNumber =
        await IncidentEpisodeService.countBy({
          query: StatusPageVisibilityQuery.shownEpisodes({
            projectId: statusPage.projectId!,
            currentIncidentStateId: QueryHelper.any(unresolvedIncidentStateIds),
          }),
          props: {
            isRoot: true,
          },
        });

      hasActiveEpisodes = activeEpisodeCount.toNumber() > 0;
    }

    if (hasActiveEpisodes) {
      /*
       * First, get incidents that have monitors on status page, and are in
       * scope for it: an episode is shown through the incidents in it that
       * the page shows (see getEpisodes). Newest first, so that when
       * LIMIT_PER_PROJECT cuts the list it keeps the incidents most likely
       * to be in an active episode.
       */
      const incidentsForEpisodes: Array<Incident> =
        await IncidentStatusPageScope.findIncidentsForStatusPage({
          statusPage: statusPage,
          query: {
            monitors: monitorsOnStatusPage as any,
            projectId: statusPage.projectId!,
          },
          select: {
            _id: true,
          },
          sort: {
            createdAt: SortOrder.Descending,
          },
          skip: 0,
          limit: LIMIT_PER_PROJECT,
          props: {
            isRoot: true,
          },
        });

      const incidentIdsForEpisodes: Array<ObjectID> = incidentsForEpisodes.map(
        (incident: Incident) => {
          return incident.id!;
        },
      );

      // Get episode members for these incidents
      let episodeMembers: Array<IncidentEpisodeMember> = [];
      if (incidentIdsForEpisodes.length > 0) {
        episodeMembers = await IncidentEpisodeMemberService.findBy({
          query: {
            incidentId: QueryHelper.any(incidentIdsForEpisodes),
            projectId: statusPage.projectId!,
          },
          select: {
            incidentEpisodeId: true,
            incidentId: true,
          },
          skip: 0,
          limit: LIMIT_PER_PROJECT,
          props: {
            isRoot: true,
          },
        });
      }

      // Get unique episode IDs
      const episodeIdsFromMembers: Set<string> = new Set();
      for (const member of episodeMembers) {
        if (member.incidentEpisodeId) {
          episodeIdsFromMembers.add(member.incidentEpisodeId.toString());
        }
      }

      // Fetch active (unresolved) episodes
      if (episodeIdsFromMembers.size > 0) {
        // unresolvedIncidentStateIds was fetched by the guard above.
        let selectEpisodes: Select<IncidentEpisode> = {
          createdAt: true,
          declaredAt: true,
          updatedAt: true,
          title: true,
          description: true,
          _id: true,
          episodeNumber: true,
          incidentSeverity: {
            name: true,
            color: true,
          },
          currentIncidentState: {
            name: true,
            color: true,
            _id: true,
            order: true,
            isCreatedState: true,
            isAcknowledgedState: true,
            isResolvedState: true,
          },
          // Not incidentCount: it counts private incidents too (see getEpisodes).
        };

        if (statusPage.showEpisodeLabelsOnStatusPage) {
          selectEpisodes = {
            ...selectEpisodes,
            labels: {
              name: true,
              color: true,
            },
          };
        }

        activeEpisodes = await IncidentEpisodeService.findBy({
          query: StatusPageVisibilityQuery.shownEpisodes({
            _id: QueryHelper.any(
              Array.from(episodeIdsFromMembers).map((id: string) => {
                return new ObjectID(id);
              }),
            ),
            currentIncidentStateId: QueryHelper.any(unresolvedIncidentStateIds),
            projectId: statusPage.projectId!,
          }),
          select: selectEpisodes,
          sort: {
            declaredAt: SortOrder.Descending,
            createdAt: SortOrder.Descending,
          },
          skip: 0,
          limit: LIMIT_PER_PROJECT,
          props: {
            isRoot: true,
          },
        });

        /*
         * What each active episode's card says of its incidents, as on the
         * episode list (StatusPageEpisodeIncidents). An active episode none
         * of whose incidents the page shows is not drawn in any mode
         * (#10987), matching the Incidents tab.
         */
        if (activeEpisodes.length > 0) {
          const incidentsByEpisode: Map<
            string,
            Array<Incident>
          > = await StatusPageEpisodeIncidents.getShownIncidentsByEpisode({
            statusPage: statusPage,
            projectId: statusPage.projectId!,
            episodeIds: activeEpisodes.map(
              (episode: IncidentEpisode): ObjectID => {
                return episode.id!;
              },
            ),
            monitorsOnStatusPage: monitorsOnStatusPage,
            preloadedMembers:
              incidentsForEpisodes.length < LIMIT_PER_PROJECT
                ? episodeMembers
                : undefined,
          });

          activeEpisodes = activeEpisodes.filter(
            (episode: IncidentEpisode): boolean => {
              return (
                (
                  incidentsByEpisode.get(
                    episode.id!.toString().toLowerCase(),
                  ) || []
                ).length > 0
              );
            },
          );

          activeEpisodesJson = this.serializeEpisodesForStatusPage({
            episodes: activeEpisodes,
            incidentsByEpisode: incidentsByEpisode,
            incidentListMode: incidentListMode,
            showRelatedIncidentsOnEpisodes:
              StatusPageIncidentGrouping.showsRelatedIncidentsOnEpisodes(
                statusPage,
              ),
            monitorsOnStatusPage: monitorsOnStatusPage,
          });
        }

        if (activeEpisodes.length > 0) {
          // Get episode public notes
          const episodesOnStatusPage: Array<ObjectID> = activeEpisodes.map(
            (episode: IncidentEpisode) => {
              return episode.id!;
            },
          );

          if (episodesOnStatusPage.length > 0) {
            episodePublicNotes = await IncidentEpisodePublicNoteService.findBy({
              query: {
                incidentEpisodeId: QueryHelper.any(episodesOnStatusPage),
                projectId: statusPage.projectId!,
                // Published notes only: one waiting for approval is shown nowhere.
                isPublished: true,
              },
              select: {
                postedAt: true,
                note: true,
                incidentEpisodeId: true,
                attachments: {
                  _id: true,
                  name: true,
                },
              },
              sort: {
                postedAt: SortOrder.Descending,
              },
              skip: 0,
              limit: LIMIT_PER_PROJECT,
              props: {
                isRoot: true,
              },
            });

            // Get episode state timelines
            episodeStateTimelines =
              await IncidentEpisodeStateTimelineService.findBy({
                query: {
                  incidentEpisodeId: QueryHelper.any(episodesOnStatusPage),
                  projectId: statusPage.projectId!,
                },
                select: {
                  _id: true,
                  createdAt: true,
                  startsAt: true,
                  incidentEpisodeId: true,
                  incidentStateId: true,
                  incidentState: {
                    name: true,
                    color: true,
                    isCreatedState: true,
                    isAcknowledgedState: true,
                  },
                },
                sort: {
                  startsAt: SortOrder.Descending,
                },
                skip: 0,
                limit: LIMIT_PER_PROJECT,
                props: {
                  isRoot: true,
                },
              });
          }
        }
      }
    }

    // check if status page has active announcement.

    const today: Date = OneUptimeDate.getCurrentDate();

    let activeAnnouncements: Array<StatusPageAnnouncement> = [];

    if (statusPage.showAnnouncementsOnStatusPage) {
      activeAnnouncements = await StatusPageAnnouncementService.findBy({
        query: StatusPageVisibilityQuery.shownAnnouncements(
          {
            statusPages: statusPageId as any,
            endAnnouncementAt: QueryHelper.greaterThanOrNull(today),
            projectId: statusPage.projectId!,
          },
          { now: today },
        ),
        select: {
          createdAt: true,
          title: true,
          description: true,
          _id: true,
          showAnnouncementAt: true,
          endAnnouncementAt: true,
        },
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: {
          isRoot: true,
        },
      });
    }

    // check if status page has active scheduled events.

    let scheduledEventsSelect: Select<ScheduledMaintenance> = {
      createdAt: true,
      title: true,
      description: true,
      _id: true,
      endsAt: true,
      startsAt: true,
      currentScheduledMaintenanceState: {
        _id: true,
        name: true,
        color: true,
        order: true,
        isScheduledState: true,
        isOngoingState: true,
        isEndedState: true,
        isResolvedState: true,
      },
      monitors: {
        _id: true,
      },
    };

    if (statusPage.showScheduledEventLabelsOnStatusPage) {
      scheduledEventsSelect = {
        ...scheduledEventsSelect,
        labels: {
          name: true,
          color: true,
        },
      };
    }

    let scheduledMaintenanceEvents: Array<ScheduledMaintenance> = [];

    /*
     * The project's states, in their order, with their built-in flags: what
     * tells which events are in progress (Common/Utils/
     * ScheduledMaintenanceStart). Shipped too, so the page marks a state
     * change into one of them as the event's work going on.
     */
    let scheduledMaintenanceStates: Array<ScheduledMaintenanceState> = [];

    if (statusPage.showScheduledMaintenanceEventsOnStatusPage) {
      scheduledMaintenanceStates =
        await ScheduledMaintenanceStateService.getAllScheduledMaintenanceStates(
          {
            projectId: statusPage.projectId!,
            props: {
              isRoot: true,
            },
          },
        );

      /*
       * Every event in progress: in the project's ongoing state, or in a
       * state of the project's own placed between Ongoing and Ended, such as
       * "Verifying". Asked for by the ongoing flag alone, an event moved on
       * to such a state dropped off the overview mid-window.
       */
      const inProgressStateIds: Array<ObjectID> =
        ScheduledMaintenanceStartUtil.getInProgressStateIds({
          states: scheduledMaintenanceStates,
        });

      if (inProgressStateIds.length > 0) {
        scheduledMaintenanceEvents = await ScheduledMaintenanceService.findBy({
          query: StatusPageVisibilityQuery.shownScheduledMaintenance(
            {
              currentScheduledMaintenanceStateId:
                QueryHelper.any(inProgressStateIds),
              statusPages: statusPageId as any,
              projectId: statusPage.projectId!,
            },
            { now: today },
          ),
          select: scheduledEventsSelect,
          sort: {
            startsAt: SortOrder.Ascending,
          },
          skip: 0,
          limit: LIMIT_PER_PROJECT,
          props: {
            isRoot: true,
          },
        });
      }
    }

    let futureScheduledMaintenanceEvents: Array<ScheduledMaintenance> = [];

    /*
     * Every event still to come: waiting for its start, in the scheduled
     * state or a state of the project's own placed after Scheduled and
     * before Ongoing, such as "Confirmed" (Common/Utils/
     * ScheduledMaintenanceStart.isWaitingToStart).
     */
    const waitingStateIds: Array<ObjectID> =
      ScheduledMaintenanceStartUtil.getWaitingToStartStateIds({
        states: scheduledMaintenanceStates,
      });

    if (
      statusPage.showScheduledMaintenanceEventsOnStatusPage &&
      waitingStateIds.length > 0
    ) {
      futureScheduledMaintenanceEvents =
        await ScheduledMaintenanceService.findBy({
          query: StatusPageVisibilityQuery.shownScheduledMaintenance(
            {
              currentScheduledMaintenanceStateId:
                QueryHelper.any(waitingStateIds),
              statusPages: statusPageId as any,
              projectId: statusPage.projectId!,
            },
            { now: today },
          ),
          select: scheduledEventsSelect,
          sort: {
            startsAt: SortOrder.Ascending,
          },
          skip: 0,
          limit: LIMIT_PER_PROJECT,
          props: {
            isRoot: true,
          },
        });
    }

    futureScheduledMaintenanceEvents.forEach((event: ScheduledMaintenance) => {
      scheduledMaintenanceEvents.push(event);
    });

    const scheduledMaintenanceEventsOnStatusPage: Array<ObjectID> =
      scheduledMaintenanceEvents.map((event: ScheduledMaintenance) => {
        return event.id!;
      });

    let scheduledMaintenanceEventsPublicNotes: Array<ScheduledMaintenancePublicNote> =
      [];

    if (scheduledMaintenanceEventsOnStatusPage.length > 0) {
      scheduledMaintenanceEventsPublicNotes =
        await ScheduledMaintenancePublicNoteService.findBy({
          query: {
            scheduledMaintenanceId: QueryHelper.any(
              scheduledMaintenanceEventsOnStatusPage,
            ),
            projectId: statusPage.projectId!,
            // Published notes only: one waiting for approval is shown nowhere.
            isPublished: true,
          },
          select: {
            postedAt: true,
            note: true,
            scheduledMaintenanceId: true,
            attachments: {
              _id: true,
              name: true,
            },
          },
          sort: {
            postedAt: SortOrder.Ascending,
          },
          skip: 0,
          limit: LIMIT_PER_PROJECT,
          props: {
            isRoot: true,
          },
        });
    }

    let scheduledMaintenanceStateTimelines: Array<ScheduledMaintenanceStateTimeline> =
      [];

    if (scheduledMaintenanceEventsOnStatusPage.length > 0) {
      scheduledMaintenanceStateTimelines =
        await ScheduledMaintenanceStateTimelineService.findBy({
          query: {
            scheduledMaintenanceId: QueryHelper.any(
              scheduledMaintenanceEventsOnStatusPage,
            ),
            projectId: statusPage.projectId!,
          },
          select: {
            _id: true,
            createdAt: true,
            startsAt: true,
            scheduledMaintenanceId: true,
            scheduledMaintenanceState: {
              _id: true,
              color: true,
              name: true,
              order: true,
              isScheduledState: true,
              isOngoingState: true,
              isEndedState: true,
              isResolvedState: true,
            },
          },

          sort: {
            startsAt: SortOrder.Descending, // newer state changes first
          },
          skip: 0,
          limit: LIMIT_PER_PROJECT,
          props: {
            isRoot: true,
          },
        });
    }

    // get all status page bar chart rules
    const statusPageHistoryChartBarColorRules: Array<StatusPageHistoryChartBarColorRule> =
      await StatusPageHistoryChartBarColorRuleService.findBy({
        query: {
          statusPageId: statusPageId,
        },
        select: {
          _id: true,
          barColor: true,
          order: true,
          statusPageId: true,
          uptimePercentGreaterThanOrEqualTo: true,
        },
        sort: {
          order: SortOrder.Ascending,
        },
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: {
          isRoot: true,
        },
      });

    /*
     * Fetch all incidents (active + resolved) in the timeline date range
     * for the uptime bar tooltip and click-through
     */
    let timelineIncidents: Array<Incident> = [];
    if (
      monitorsOnStatusPage.length > 0 &&
      statusPage.showIncidentsOnStatusPage
    ) {
      /*
       * Only the incidents in scope for this page; see getIncidents. The
       * uptime bars stay as they are - a monitor's status is shared by every
       * page that lists it - but an incident limited to other pages is not
       * named in their tooltips.
       */
      timelineIncidents =
        await IncidentStatusPageScope.findIncidentsForStatusPage({
          statusPage: statusPage,
          query: {
            monitors: monitorsOnStatusPage as any,
            declaredAt: QueryHelper.inBetween(startDate, endDate),
            projectId: statusPage.projectId!,
          },
          select: {
            _id: true,
            title: true,
            declaredAt: true,
            incidentSeverity: {
              name: true,
              color: true,
            },
            currentIncidentState: {
              _id: true,
              name: true,
              color: true,
            },
            monitors: {
              _id: true,
            },
          },
          sort: {
            declaredAt: SortOrder.Descending,
          },
          skip: 0,
          limit: LIMIT_PER_PROJECT,
          props: {
            isRoot: true,
          },
        });
    }

    /*
     * A page that shows episodes but not incidents names no incident, so
     * its uptime history's day details list, for each incident of the day,
     * the episode it belongs to (#10767). When grouped by episode with
     * related incidents hidden, grouped incidents are likewise replaced by
     * their visible episode in the uptime history's day details so internal
     * incident titles never surface there either, while standalone incidents
     * stay in timelineIncidents.
     */
    const showRelatedIncidentsOnEpisodes: boolean =
      StatusPageIncidentGrouping.showsRelatedIncidentsOnEpisodes(statusPage);

    let timelineEpisodes: JSONArray = [];
    if (incidentListMode === StatusPageIncidentListMode.EpisodesOnly) {
      timelineEpisodes = await this.getTimelineEpisodes({
        statusPage: statusPage,
        monitorsOnStatusPage: monitorsOnStatusPage,
        startDate: startDate,
        endDate: endDate,
      });
    } else if (
      StatusPageIncidentGrouping.isGroupedByEpisode(incidentListMode) &&
      !showRelatedIncidentsOnEpisodes &&
      timelineIncidents.length > 0
    ) {
      const groupedTimeline: {
        episodes: JSONArray;
        groupedIncidentIds: Set<string>;
      } = await this.getTimelineEpisodesFromIncidents({
        statusPage: statusPage,
        monitorsOnStatusPage: monitorsOnStatusPage,
        incidents: timelineIncidents,
      });

      timelineEpisodes = groupedTimeline.episodes;

      if (groupedTimeline.groupedIncidentIds.size > 0) {
        timelineIncidents = timelineIncidents.filter(
          (incident: Incident): boolean => {
            const incidentId: string = (
              incident.id?.toString() ||
              incident._id?.toString() ||
              ""
            )
              .trim()
              .toLowerCase();

            return (
              !incidentId || !groupedTimeline.groupedIncidentIds.has(incidentId)
            );
          },
        );
      }
    }

    /*
     * The scheduled maintenance of the uptime history, for its tooltips and
     * day dialogs, beside the incidents above (Common/Utils/Uptime/
     * UptimeMaintenanceUtil): see getTimelineScheduledMaintenanceEvents.
     */
    const timelineScheduledMaintenanceEvents: Array<ScheduledMaintenance> =
      await this.getTimelineScheduledMaintenanceEvents({
        statusPage: statusPage,
        statusPageId: statusPageId,
        monitorsOnStatusPage: monitorsOnStatusPage,
        scheduledMaintenanceStates: scheduledMaintenanceStates,
        startDate: startDate,
        endDate: endDate,
      });

    const overallStatus: MonitorStatus | null =
      StatusPageService.getOverallMonitorStatus({
        statusPageResources,
        monitorStatuses,
        monitorGroupCurrentStatuses,
        statusPageGroups,
        notMonitoredResourceIds,
      });

    /*
     * The project's incident states, read only when an active incident or
     * episode is drawn: its timeline marks a row in the resolved state, or in
     * one placed after it, as resolved (Common/Utils/ResolvedState).
     */
    const incidentStates: Array<IncidentState> =
      activeIncidents.length > 0 || activeEpisodes.length > 0
        ? await this.getIncidentStatesForStatusPage(statusPage.projectId!)
        : [];

    const response: JSONObject = {
      overallStatus: overallStatus
        ? BaseModel.toJSON(overallStatus, MonitorStatus)
        : null,

      scheduledMaintenanceEventsPublicNotes: BaseModel.toJSONArray(
        scheduledMaintenanceEventsPublicNotes,
        ScheduledMaintenancePublicNote,
      ),
      statusPageHistoryChartBarColorRules: BaseModel.toJSONArray(
        statusPageHistoryChartBarColorRules,
        StatusPageHistoryChartBarColorRule,
      ),
      scheduledMaintenanceEvents: BaseModel.toJSONArray(
        scheduledMaintenanceEvents,
        ScheduledMaintenance,
      ),
      activeAnnouncements: BaseModel.toJSONArray(
        activeAnnouncements,
        StatusPageAnnouncement,
      ),
      incidentPublicNotes: BaseModel.toJSONArray(
        incidentPublicNotes,
        IncidentPublicNote,
      ),

      activeIncidents: this.serializeIncidentsForStatusPage(
        activeIncidents,
        monitorsOnStatusPage,
      ),
      incidentStates: BaseModel.toJSONArray(incidentStates, IncidentState),

      activeEpisodes: activeEpisodesJson,
      episodePublicNotes: BaseModel.toJSONArray(
        episodePublicNotes,
        IncidentEpisodePublicNote,
      ),
      episodeStateTimelines: BaseModel.toJSONArray(
        episodeStateTimelines,
        IncidentEpisodeStateTimeline,
      ),

      monitorGroupMergedDowntime: MonitorGroupMergedDowntimeUtil.toJSON(
        mergedDowntimeByMonitorGroupId,
      ),
      resourceGroups: BaseModel.toJSONArray(statusPageGroups, StatusPageGroup),
      monitorStatuses: BaseModel.toJSONArray(monitorStatuses, MonitorStatus),
      statusPageResources: BaseModel.toJSONArray(
        statusPageResources,
        StatusPageResource,
      ),
      incidentStateTimelines: BaseModel.toJSONArray(
        incidentStateTimelines,
        IncidentStateTimeline,
      ),
      statusPage: (() => {
        const statusPageJson: JSONObject = BaseModel.toJSONObject(
          statusPage,
          StatusPage,
        );
        delete statusPageJson["projectId"];
        /*
         * Read only to decide which incidents the overview shows; the page
         * itself has no use for it.
         */
        delete statusPageJson["onlyShowScopedIncidents"];
        return statusPageJson;
      })(),
      scheduledMaintenanceStateTimelines: BaseModel.toJSONArray(
        scheduledMaintenanceStateTimelines,
        ScheduledMaintenanceStateTimeline,
      ),
      scheduledMaintenanceStates: BaseModel.toJSONArray(
        scheduledMaintenanceStates,
        ScheduledMaintenanceState,
      ),

      monitorGroupCurrentStatuses: JSONFunctions.serialize(
        monitorGroupCurrentStatuses,
      ),
      /*
       * The resources the page draws as Not monitored, in gray, in place of
       * a status: nothing checks them right now, or nothing has yet
       * (FrozenMonitorResources).
       */
      notMonitoredResourceIds: notMonitoredResourceIds,
      // Of those, the ones nothing has checked yet: Not monitored yet.
      notMonitoredYetResourceIds: notMonitoredYetResourceIds,
      monitorsInGroup: JSONFunctions.serialize(monitorsInGroup),
      timelineIncidents: this.serializeIncidentsForStatusPage(
        timelineIncidents,
        monitorsOnStatusPage,
      ),
      timelineEpisodes: timelineEpisodes,
      incidentListMode: incidentListMode,
      timelineScheduledMaintenanceEvents: BaseModel.toJSONArray(
        timelineScheduledMaintenanceEvents,
        ScheduledMaintenance,
      ),
    };

    return {
      response: response,
      uptimeHistory: {
        monitorIds: monitorsOnStatusPageForTimeline,
        monitorGroups: StatusPageServiceType.getMonitorGroupsForUptimeHistory({
          statusPageResources: statusPageResources,
          monitorsInGroup: monitorsInGroup,
        }),
        rankedMonitorStatusIds:
          MonitorGroupUptimeDailyAggregateUtil.getRankedMonitorStatusIds({
            monitorStatuses: monitorStatuses,
            downtimeMonitorStatusIds: (statusPage.downtimeMonitorStatuses || [])
              .map((status: MonitorStatus): string => {
                return status.id?.toString() || "";
              })
              .filter(Boolean),
          }),
        startDate: startDate,
        endDate: endDate,
      },
    };
  }

  /*
   * The scheduled maintenance a status page's uptime history shows: each
   * event the page shows (StatusPageVisibilityQuery - the one rule every
   * read of a page's maintenance goes through: an event reaches a page by
   * naming it, never through its monitors) that has started - in progress
   * or over (ScheduledMaintenanceStartUtil.getStartedStateIds) - and whose
   * planned window touches the history's: it starts by the window's end and
   * ends after its start. An event still to come is no part of any day's
   * history; the page lists it under Scheduled Maintenance.
   *
   * Of those, the events that hold one of the page's monitors - the history
   * draws an event on the resources of its monitors, and one that holds none
   * is on no resource - each naming only the page's own monitors: which
   * other monitors an event holds is the project's business. None when the
   * page does not show scheduled maintenance, as it shows no event anywhere
   * else then. Newest first, so a window holding more than the limit keeps
   * the recent days.
   */
  /*
   * THE UPTIME HISTORY'S EPISODES (#10767): what a page that shows episodes
   * but not incidents lists in a day's details, in place of the incidents
   * it names nowhere. Each episode the page shows (visible on status pages,
   * not private) that holds an incident declared in the history's window
   * which the page would show on its own - visible on status pages, not
   * private, in scope for the page and on one of its monitors - once, with
   * its title, severity and state; and of each such incident only when it
   * was declared and which of the page's monitors it is on: the day and the
   * resources the episode is listed on (TimelineEpisodes). The incident's
   * own id and title stay off the page, as they do everywhere else on it.
   *
   * A hidden or private incident places its episode on no day, as it names
   * no resource on the episode's card. Newest first, so a window holding
   * more than the limit keeps the recent days.
   */
  @CaptureSpan()
  public async getTimelineEpisodes(data: {
    statusPage: StatusPage;
    monitorsOnStatusPage: Array<ObjectID>;
    startDate: Date;
    endDate: Date;
  }): Promise<JSONArray> {
    if (data.monitorsOnStatusPage.length === 0) {
      return [];
    }

    const incidents: Array<Incident> =
      await IncidentStatusPageScope.findIncidentsForStatusPage({
        statusPage: data.statusPage,
        query: {
          monitors: data.monitorsOnStatusPage as any,
          declaredAt: QueryHelper.inBetween(data.startDate, data.endDate),
          projectId: data.statusPage.projectId!,
        },
        select: {
          _id: true,
          declaredAt: true,
          monitors: {
            _id: true,
          },
        },
        sort: {
          declaredAt: SortOrder.Descending,
        },
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: {
          isRoot: true,
        },
      });

    if (incidents.length === 0) {
      return [];
    }

    const result: {
      episodes: JSONArray;
      groupedIncidentIds: Set<string>;
    } = await this.getTimelineEpisodesFromIncidents({
      statusPage: data.statusPage,
      monitorsOnStatusPage: data.monitorsOnStatusPage,
      incidents: incidents,
    });

    return result.episodes;
  }

  private async getTimelineEpisodesFromIncidents(data: {
    statusPage: StatusPage;
    monitorsOnStatusPage: Array<ObjectID>;
    incidents: Array<Incident>;
  }): Promise<{
    episodes: JSONArray;
    groupedIncidentIds: Set<string>;
  }> {
    if (data.incidents.length === 0 || data.monitorsOnStatusPage.length === 0) {
      return {
        episodes: [],
        groupedIncidentIds: new Set<string>(),
      };
    }

    const members: Array<IncidentEpisodeMember> =
      await IncidentEpisodeMemberService.findBy({
        query: {
          incidentId: QueryHelper.any(
            data.incidents.map((incident: Incident): ObjectID => {
              return incident.id!;
            }),
          ),
          projectId: data.statusPage.projectId!,
        },
        select: {
          incidentEpisodeId: true,
          incidentId: true,
        },
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: {
          isRoot: true,
        },
      });

    const episodeIds: Array<string> = [];

    for (const member of members) {
      const episodeId: string | undefined = member.incidentEpisodeId
        ?.toString()
        .toLowerCase();

      if (episodeId && !episodeIds.includes(episodeId)) {
        episodeIds.push(episodeId);
      }
    }

    if (episodeIds.length === 0) {
      return {
        episodes: [],
        groupedIncidentIds: new Set<string>(),
      };
    }

    const episodes: Array<IncidentEpisode> =
      await IncidentEpisodeService.findBy({
        query: StatusPageVisibilityQuery.shownEpisodes({
          _id: QueryHelper.any(
            episodeIds.map((id: string): ObjectID => {
              return new ObjectID(id);
            }),
          ),
          projectId: data.statusPage.projectId!,
        }),
        select: {
          _id: true,
          title: true,
          declaredAt: true,
          incidentSeverity: {
            name: true,
            color: true,
          },
          currentIncidentState: {
            _id: true,
            name: true,
            color: true,
          },
        },
        sort: {
          declaredAt: SortOrder.Descending,
        },
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: {
          isRoot: true,
        },
      });

    const groupedIncidentIds: Set<string> = new Set<string>();

    const episodesJson: JSONArray = episodes.map(
      (episode: IncidentEpisode): JSONObject => {
        const episodeId: string = episode.id!.toString().toLowerCase();

        const incidentsOfEpisode: Array<Incident> = data.incidents.filter(
          (incident: Incident): boolean => {
            const incidentId: string = (
              incident.id?.toString() ||
              incident._id?.toString() ||
              ""
            )
              .trim()
              .toLowerCase();

            return members.some((member: IncidentEpisodeMember): boolean => {
              return (
                member.incidentEpisodeId?.toString().toLowerCase() ===
                  episodeId &&
                member.incidentId?.toString().toLowerCase() === incidentId
              );
            });
          },
        );

        for (const incident of incidentsOfEpisode) {
          const incidentId: string = (
            incident.id?.toString() ||
            incident._id?.toString() ||
            ""
          )
            .trim()
            .toLowerCase();

          if (incidentId) {
            groupedIncidentIds.add(incidentId);
          }
        }

        return {
          ...BaseModel.toJSON(episode, IncidentEpisode),
          [EPISODE_INCIDENTS_KEY]: this.serializeIncidentsForStatusPage(
            incidentsOfEpisode,
            data.monitorsOnStatusPage,
          ).map((item: unknown): JSONObject => {
            const json: JSONObject = item as JSONObject;

            // When and where, never which: no id or title of the incident.
            return {
              declaredAt: json["declaredAt"] || null,
              monitors: json["monitors"] || [],
            };
          }),
        };
      },
    );

    return {
      episodes: episodesJson,
      groupedIncidentIds: groupedIncidentIds,
    };
  }

  @CaptureSpan()
  public async getTimelineScheduledMaintenanceEvents(data: {
    statusPage: StatusPage;
    statusPageId: ObjectID;
    monitorsOnStatusPage: Array<ObjectID>;
    scheduledMaintenanceStates: Array<ScheduledMaintenanceState>;
    startDate: Date;
    endDate: Date;
  }): Promise<Array<ScheduledMaintenance>> {
    if (
      !data.statusPage.showScheduledMaintenanceEventsOnStatusPage ||
      data.monitorsOnStatusPage.length === 0
    ) {
      return [];
    }

    const startedStateIds: Array<ObjectID> =
      ScheduledMaintenanceStartUtil.getStartedStateIds({
        states: data.scheduledMaintenanceStates,
      });

    if (startedStateIds.length === 0) {
      return [];
    }

    const events: Array<ScheduledMaintenance> =
      await ScheduledMaintenanceService.findBy({
        query: StatusPageVisibilityQuery.shownScheduledMaintenance({
          statusPages: data.statusPageId as any,
          currentScheduledMaintenanceStateId: QueryHelper.any(startedStateIds),
          startsAt: QueryHelper.lessThanEqualTo(data.endDate),
          endsAt: QueryHelper.greaterThanEqualTo(data.startDate),
          projectId: data.statusPage.projectId!,
        }),
        select: {
          _id: true,
          title: true,
          startsAt: true,
          endsAt: true,
          currentScheduledMaintenanceState: {
            _id: true,
            name: true,
            color: true,
            order: true,
            isScheduledState: true,
            isOngoingState: true,
            isEndedState: true,
            isResolvedState: true,
          },
          monitors: {
            _id: true,
          },
        },
        sort: {
          startsAt: SortOrder.Descending,
        },
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: {
          isRoot: true,
        },
      });

    const pageMonitorIds: Set<string> = new Set<string>(
      data.monitorsOnStatusPage.map((id: ObjectID): string => {
        return id.toString();
      }),
    );

    const eventsOnThePagesMonitors: Array<ScheduledMaintenance> = [];

    for (const event of events) {
      event.monitors = (event.monitors || []).filter(
        (monitor: Monitor): boolean => {
          return pageMonitorIds.has(
            (monitor._id || monitor.id?.toString() || "").toString(),
          );
        },
      );

      if (event.monitors.length > 0) {
        eventsOnThePagesMonitors.push(event);
      }
    }

    return eventsOnThePagesMonitors;
  }

  private async getStatusPageAnnouncementAttachment(
    req: ExpressRequest,
    res: ExpressResponse,
  ): Promise<void> {
    const statusPageIdParam: string | undefined = req.params["statusPageId"];
    const announcementIdParam: string | undefined =
      req.params["announcementId"];
    const fileIdParam: string | undefined = req.params["fileId"];

    if (!statusPageIdParam || !announcementIdParam || !fileIdParam) {
      throw new NotFoundException("Attachment not found");
    }

    let statusPageId: ObjectID;
    let announcementId: ObjectID;
    let fileId: ObjectID;

    try {
      statusPageId = new ObjectID(statusPageIdParam);
      announcementId = new ObjectID(announcementIdParam);
      fileId = new ObjectID(fileIdParam);
    } catch {
      throw new NotFoundException("Attachment not found");
    }

    await this.checkHasReadAccess({
      statusPageId: statusPageId,
      req: req,
    });

    const statusPage: StatusPage | null = await StatusPageService.findOneBy({
      query: {
        _id: statusPageId.toString(),
      },
      select: {
        _id: true,
        projectId: true,
        showAnnouncementsOnStatusPage: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (
      !statusPage ||
      !statusPage.projectId ||
      !statusPage.showAnnouncementsOnStatusPage
    ) {
      throw new NotFoundException("Attachment not found");
    }

    // Only an announcement the page shows already.
    const announcement: StatusPageAnnouncement | null =
      await StatusPageAnnouncementService.findOneBy({
        query: StatusPageVisibilityQuery.shownAnnouncements(
          {
            _id: announcementId.toString(),
            projectId: statusPage.projectId!,
            statusPages: [statusPageId] as any,
          },
          { now: OneUptimeDate.getCurrentDate() },
        ),
        select: {
          attachments: {
            _id: true,
            file: true,
            fileType: true,
            name: true,
            // Read with the file, so serving it asks nothing more.
            projectId: true,
          },
        },
        props: {
          isRoot: true,
        },
      });

    if (!announcement) {
      throw new NotFoundException("Attachment not found");
    }

    // One of its files, uploaded in the page's own project.
    const attachment: File | undefined =
      await FileOwnership.findProjectAttachment({
        files: announcement.attachments,
        fileId: fileId,
        projectId: statusPage.projectId,
      });

    if (!attachment) {
      throw new NotFoundException("Attachment not found");
    }

    Response.setNoCacheHeaders(res);
    return Response.sendFileResponse(req, res, attachment);
  }

  private async getScheduledMaintenancePublicNoteAttachment(
    req: ExpressRequest,
    res: ExpressResponse,
  ): Promise<void> {
    const statusPageIdParam: string | undefined = req.params["statusPageId"];
    const scheduledMaintenanceIdParam: string | undefined =
      req.params["scheduledMaintenanceId"];
    const noteIdParam: string | undefined = req.params["noteId"];
    const fileIdParam: string | undefined = req.params["fileId"];

    if (
      !statusPageIdParam ||
      !scheduledMaintenanceIdParam ||
      !noteIdParam ||
      !fileIdParam
    ) {
      throw new NotFoundException("Attachment not found");
    }

    let statusPageId: ObjectID;
    let scheduledMaintenanceId: ObjectID;
    let noteId: ObjectID;
    let fileId: ObjectID;

    try {
      statusPageId = new ObjectID(statusPageIdParam);
      scheduledMaintenanceId = new ObjectID(scheduledMaintenanceIdParam);
      noteId = new ObjectID(noteIdParam);
      fileId = new ObjectID(fileIdParam);
    } catch {
      throw new NotFoundException("Attachment not found");
    }

    await this.checkHasReadAccess({
      statusPageId: statusPageId,
      req: req,
    });

    const statusPage: StatusPage | null = await StatusPageService.findOneBy({
      query: {
        _id: statusPageId.toString(),
      },
      select: {
        _id: true,
        projectId: true,
        showScheduledMaintenanceEventsOnStatusPage: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (
      !statusPage ||
      !statusPage.projectId ||
      !statusPage.showScheduledMaintenanceEventsOnStatusPage
    ) {
      throw new NotFoundException("Attachment not found");
    }

    // Only an event the page shows.
    const scheduledMaintenance: ScheduledMaintenance | null =
      await ScheduledMaintenanceService.findOneBy({
        query: StatusPageVisibilityQuery.shownScheduledMaintenance({
          _id: scheduledMaintenanceId.toString(),
          projectId: statusPage.projectId!,
          statusPages: statusPageId as any,
        }),
        select: {
          _id: true,
        },
        props: {
          isRoot: true,
        },
      });

    if (!scheduledMaintenance) {
      throw new NotFoundException("Attachment not found");
    }

    const scheduledMaintenancePublicNote: ScheduledMaintenancePublicNote | null =
      await ScheduledMaintenancePublicNoteService.findOneBy({
        query: {
          _id: noteId.toString(),
          scheduledMaintenanceId: scheduledMaintenanceId.toString(),
          projectId: statusPage.projectId!,
          // Published notes only: one waiting for approval is shown nowhere.
          isPublished: true,
        },
        select: {
          attachments: {
            _id: true,
            file: true,
            fileType: true,
            name: true,
            // Read with the file, so serving it asks nothing more.
            projectId: true,
          },
        },
        props: {
          isRoot: true,
        },
      });

    if (!scheduledMaintenancePublicNote) {
      throw new NotFoundException("Attachment not found");
    }

    // One of its files, uploaded in the page's own project.
    const attachment: File | undefined =
      await FileOwnership.findProjectAttachment({
        files: scheduledMaintenancePublicNote.attachments,
        fileId: fileId,
        projectId: statusPage.projectId,
      });

    if (!attachment) {
      throw new NotFoundException("Attachment not found");
    }

    Response.setNoCacheHeaders(res);
    return Response.sendFileResponse(req, res, attachment);
  }

  private async getIncidentPostmortemAttachment(
    req: ExpressRequest,
    res: ExpressResponse,
  ): Promise<void> {
    const statusPageIdParam: string | undefined = req.params["statusPageId"];
    const incidentIdParam: string | undefined = req.params["incidentId"];
    const fileIdParam: string | undefined = req.params["fileId"];

    if (!statusPageIdParam || !incidentIdParam || !fileIdParam) {
      throw new NotFoundException("Attachment not found");
    }

    let statusPageId: ObjectID;
    let incidentId: ObjectID;
    let fileId: ObjectID;

    try {
      statusPageId = new ObjectID(statusPageIdParam);
      incidentId = new ObjectID(incidentIdParam);
      fileId = new ObjectID(fileIdParam);
    } catch {
      throw new NotFoundException("Attachment not found");
    }

    await this.checkHasReadAccess({
      statusPageId,
      req,
    });

    const statusPage: StatusPage | null = await StatusPageService.findOneBy({
      query: {
        _id: statusPageId.toString(),
      },
      select: {
        _id: true,
        projectId: true,
        showIncidentsOnStatusPage: true,
        // Read by IncidentStatusPageScope to decide which incidents it shows.
        onlyShowScopedIncidents: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (
      !statusPage ||
      !statusPage.projectId ||
      !statusPage.showIncidentsOnStatusPage
    ) {
      throw new NotFoundException("Attachment not found");
    }

    const { monitorsOnStatusPage } =
      await StatusPageService.getMonitorIdsOnStatusPage({
        statusPageId,
      });

    if (!monitorsOnStatusPage || monitorsOnStatusPage.length === 0) {
      throw new NotFoundException("Attachment not found");
    }

    // Only an incident this page shows: on its monitors and in its scope.
    const incident: Incident | null =
      await IncidentStatusPageScope.findOneIncidentForStatusPage({
        statusPage: statusPage,
        query: {
          _id: incidentId.toString(),
          projectId: statusPage.projectId!,
          showPostmortemOnStatusPage: true,
          monitors: monitorsOnStatusPage as any,
        },
        select: {
          postmortemAttachments: {
            _id: true,
            file: true,
            fileType: true,
            name: true,
            // Read with the file, so serving it asks nothing more.
            projectId: true,
          },
        },
        props: {
          isRoot: true,
        },
      });

    if (!incident) {
      throw new NotFoundException("Attachment not found");
    }

    // One of its files, uploaded in the page's own project.
    const attachment: File | undefined =
      await FileOwnership.findProjectAttachment({
        files: incident.postmortemAttachments,
        fileId: fileId,
        projectId: statusPage.projectId,
      });

    if (!attachment) {
      throw new NotFoundException("Attachment not found");
    }

    Response.setNoCacheHeaders(res);
    return Response.sendFileResponse(req, res, attachment);
  }

  private async getIncidentPublicNoteAttachment(
    req: ExpressRequest,
    res: ExpressResponse,
  ): Promise<void> {
    const statusPageIdParam: string | undefined = req.params["statusPageId"];
    const incidentIdParam: string | undefined = req.params["incidentId"];
    const noteIdParam: string | undefined = req.params["noteId"];
    const fileIdParam: string | undefined = req.params["fileId"];

    if (
      !statusPageIdParam ||
      !incidentIdParam ||
      !noteIdParam ||
      !fileIdParam
    ) {
      throw new NotFoundException("Attachment not found");
    }

    let statusPageId: ObjectID;
    let incidentId: ObjectID;
    let noteId: ObjectID;
    let fileId: ObjectID;

    try {
      statusPageId = new ObjectID(statusPageIdParam);
      incidentId = new ObjectID(incidentIdParam);
      noteId = new ObjectID(noteIdParam);
      fileId = new ObjectID(fileIdParam);
    } catch {
      throw new NotFoundException("Attachment not found");
    }

    await this.checkHasReadAccess({
      statusPageId: statusPageId,
      req: req,
    });

    const statusPage: StatusPage | null = await StatusPageService.findOneBy({
      query: {
        _id: statusPageId.toString(),
      },
      select: {
        _id: true,
        projectId: true,
        showIncidentsOnStatusPage: true,
        // Read by IncidentStatusPageScope to decide which incidents it shows.
        onlyShowScopedIncidents: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!statusPage || !statusPage.projectId) {
      throw new NotFoundException("Attachment not found");
    }

    if (!statusPage.showIncidentsOnStatusPage) {
      throw new NotFoundException("Attachment not found");
    }

    const { monitorsOnStatusPage } =
      await StatusPageService.getMonitorIdsOnStatusPage({
        statusPageId: statusPageId,
      });

    if (!monitorsOnStatusPage || monitorsOnStatusPage.length === 0) {
      throw new NotFoundException("Attachment not found");
    }

    // Only an incident this page shows: on its monitors and in its scope.
    const incident: Incident | null =
      await IncidentStatusPageScope.findOneIncidentForStatusPage({
        statusPage: statusPage,
        query: {
          _id: incidentId.toString(),
          projectId: statusPage.projectId!,
          monitors: monitorsOnStatusPage as any,
        },
        select: {
          _id: true,
        },
        props: {
          isRoot: true,
        },
      });

    if (!incident) {
      throw new NotFoundException("Attachment not found");
    }

    const incidentPublicNote: IncidentPublicNote | null =
      await IncidentPublicNoteService.findOneBy({
        query: {
          _id: noteId.toString(),
          incidentId: incidentId.toString(),
          projectId: statusPage.projectId!,
          // Published notes only: one waiting for approval is shown nowhere.
          isPublished: true,
        },
        select: {
          attachments: {
            _id: true,
            file: true,
            fileType: true,
            name: true,
            // Read with the file, so serving it asks nothing more.
            projectId: true,
          },
        },
        props: {
          isRoot: true,
        },
      });

    if (!incidentPublicNote) {
      throw new NotFoundException("Attachment not found");
    }

    // One of its files, uploaded in the page's own project.
    const attachment: File | undefined =
      await FileOwnership.findProjectAttachment({
        files: incidentPublicNote.attachments,
        fileId: fileId,
        projectId: statusPage.projectId,
      });

    if (!attachment) {
      throw new NotFoundException("Attachment not found");
    }

    Response.setNoCacheHeaders(res);
    return Response.sendFileResponse(req, res, attachment);
  }

  private async getIncidentEpisodePublicNoteAttachment(
    req: ExpressRequest,
    res: ExpressResponse,
  ): Promise<void> {
    const statusPageIdParam: string | undefined = req.params["statusPageId"];
    const episodeIdParam: string | undefined = req.params["episodeId"];
    const noteIdParam: string | undefined = req.params["noteId"];
    const fileIdParam: string | undefined = req.params["fileId"];

    if (!statusPageIdParam || !episodeIdParam || !noteIdParam || !fileIdParam) {
      throw new NotFoundException("Attachment not found");
    }

    let statusPageId: ObjectID;
    let episodeId: ObjectID;
    let noteId: ObjectID;
    let fileId: ObjectID;

    try {
      statusPageId = new ObjectID(statusPageIdParam);
      episodeId = new ObjectID(episodeIdParam);
      noteId = new ObjectID(noteIdParam);
      fileId = new ObjectID(fileIdParam);
    } catch {
      throw new NotFoundException("Attachment not found");
    }

    await this.checkHasReadAccess({
      statusPageId: statusPageId,
      req: req,
    });

    const statusPage: StatusPage | null = await StatusPageService.findOneBy({
      query: {
        _id: statusPageId.toString(),
      },
      select: {
        _id: true,
        projectId: true,
        showEpisodesOnStatusPage: true,
        // Read by IncidentStatusPageScope to decide which incidents it shows.
        onlyShowScopedIncidents: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!statusPage || !statusPage.projectId) {
      throw new NotFoundException("Attachment not found");
    }

    if (!statusPage.showEpisodesOnStatusPage) {
      throw new NotFoundException("Attachment not found");
    }

    const { monitorsOnStatusPage } =
      await StatusPageService.getMonitorIdsOnStatusPage({
        statusPageId: statusPageId,
      });

    if (!monitorsOnStatusPage || monitorsOnStatusPage.length === 0) {
      throw new NotFoundException("Attachment not found");
    }

    // Get episode members (incidents) that are linked to monitors on the status page
    const episodeMembers: Array<IncidentEpisodeMember> =
      await IncidentEpisodeMemberService.findBy({
        query: {
          incidentEpisodeId: episodeId,
          projectId: statusPage.projectId!,
        },
        select: {
          incidentId: true,
        },
        limit: LIMIT_PER_PROJECT,
        skip: 0,
        props: {
          isRoot: true,
        },
      });

    if (episodeMembers.length === 0) {
      throw new NotFoundException("Attachment not found");
    }

    const incidentIds: Array<ObjectID> = episodeMembers
      .map((member: IncidentEpisodeMember) => {
        return member.incidentId;
      })
      .filter((id: ObjectID | undefined): id is ObjectID => {
        return Boolean(id);
      });

    /*
     * Check if any of the incidents are linked to monitors on the status
     * page, and in scope for it: an episode whose incidents are all limited
     * to other status pages is not this page's to serve.
     */
    const incident: Incident | null =
      await IncidentStatusPageScope.findOneIncidentForStatusPage({
        statusPage: statusPage,
        query: {
          _id: QueryHelper.any(incidentIds),
          projectId: statusPage.projectId!,
          monitors: monitorsOnStatusPage as any,
        },
        select: {
          _id: true,
        },
        props: {
          isRoot: true,
        },
      });

    if (!incident) {
      throw new NotFoundException("Attachment not found");
    }

    // Verify the episode exists and the page shows it: visible, not private.
    const episode: IncidentEpisode | null =
      await IncidentEpisodeService.findOneBy({
        query: StatusPageVisibilityQuery.shownEpisodes({
          _id: episodeId.toString(),
          projectId: statusPage.projectId!,
        }),
        select: {
          _id: true,
        },
        props: {
          isRoot: true,
        },
      });

    if (!episode) {
      throw new NotFoundException("Attachment not found");
    }

    const episodePublicNote: IncidentEpisodePublicNote | null =
      await IncidentEpisodePublicNoteService.findOneBy({
        query: {
          _id: noteId.toString(),
          incidentEpisodeId: episodeId.toString(),
          projectId: statusPage.projectId!,
          // Published notes only: one waiting for approval is shown nowhere.
          isPublished: true,
        },
        select: {
          attachments: {
            _id: true,
            file: true,
            fileType: true,
            name: true,
            // Read with the file, so serving it asks nothing more.
            projectId: true,
          },
        },
        props: {
          isRoot: true,
        },
      });

    if (!episodePublicNote) {
      throw new NotFoundException("Attachment not found");
    }

    // One of its files, uploaded in the page's own project.
    const attachment: File | undefined =
      await FileOwnership.findProjectAttachment({
        files: episodePublicNote.attachments,
        fileId: fileId,
        projectId: statusPage.projectId,
      });

    if (!attachment) {
      throw new NotFoundException("Attachment not found");
    }

    Response.setNoCacheHeaders(res);
    return Response.sendFileResponse(req, res, attachment);
  }

  /*
   * What a page's HTML is rendered with (/seo): its title, description,
   * language, whether search engines may index it and its theme. null for a
   * page that does not exist or is archived.
   */
  public static async readSeo(
    statusPageId: ObjectID,
  ): Promise<JSONObject | null> {
    const entry: StatusPageSeoEntry | null =
      await StatusPageAPI.readSeoEntry(statusPageId);

    return entry ? entry.seo : null;
  }

  private static async readSeoEntry(
    statusPageId: ObjectID,
  ): Promise<StatusPageSeoEntry | null> {
    const statusPage: StatusPage | null = await StatusPageService.findOneBy({
      query: {
        _id: statusPageId,
      },
      select: {
        pageTitle: true,
        pageDescription: true,
        name: true,
        defaultLanguage: true,
        enableSearchEngineIndexing: true,
        theme: true,
        visualTheme: true,
        isArchived: true,
        isPublicStatusPage: true,
        ipWhitelist: true,
        enableMasterPassword: true,
        masterPassword: true,
        requireSsoForLogin: true,
        headerHTML: true,
        footerHTML: true,
        customJavaScript: true,
      },
      props: {
        isRoot: true,
      },
    });

    // An archived page is offline: it reads as a page that does not exist.
    if (!statusPage || statusPage.isArchived) {
      return null;
    }

    return {
      // Any the page has; whether the host serves it is the frontend's to ask.
      hasCustomCode: Boolean(
        statusPage.headerHTML ||
          statusPage.footerHTML ||
          statusPage.customJavaScript,
      ),
      customCodeClasses: getStatusPageCustomCodeClasses({
        headerHTML: statusPage.headerHTML,
        footerHTML: statusPage.footerHTML,
        customJavaScript: statusPage.customJavaScript,
      }),
      seo: {
        // Its Page Title, else its name: what its header and tab say (#7467).
        title: getStatusPagePublicName(statusPage),
        description: statusPage.pageDescription,
        _id: statusPage._id?.toString(),
        defaultLanguage: statusPage.defaultLanguage || null,
        /*
         * Drives <meta name="robots"> and X-Robots-Tag on the rendered page.
         * Normalised here rather than shipping the raw column, so the two
         * frontend servers never have to decide what a missing value means.
         */
        [SEARCH_ENGINE_INDEXING_FLAG_NAME]: isSearchEngineIndexingEnabled(
          statusPage.enableSearchEngineIndexing,
        ),
        /*
         * Light, Dark or System, for the theme the page's HTML is sent with,
         * so a dark page is dark before its first paint. Read here the way
         * the app reads it, so the two servers that render the page never
         * decide what an empty column means.
         */
        [STATUS_PAGE_THEME_COLUMN]: parseStatusPageTheme(statusPage.theme),
        [STATUS_PAGE_VISUAL_THEME_COLUMN]: parseStatusPageVisualTheme(
          statusPage.visualTheme,
        ),
      },
      isOpenToEveryone: StatusPageAccessRulesUtil.isOpenToEveryone(
        StatusPageAccessRulesUtil.fromStatusPage(statusPage),
      ),
    };
  }

  /*
   * A page's settings as the status page app loads them (/master-page): the
   * page's columns it draws, its images, its header and footer links and
   * whether it signs in with single sign-on - its custom code only when
   * allowStatusPageCustomizations, which the host decides. The same for
   * every visitor of the page on that kind of host. Throws for no such page.
   *
   * Each image is named by its file and its route (logoUrl and the like),
   * never sent as its bytes - only with includeImageFiles, for a tab still
   * running the app from before #12390, whose header draws them from these.
   */
  public static async readMasterPage(data: {
    statusPageId: ObjectID;
    allowStatusPageCustomizations: boolean;
    includeImageFiles?: boolean | undefined;
  }): Promise<JSONObject> {
    const includeImageFiles: boolean = data.includeImageFiles === true;
    const imageSelect: Select<File> = includeImageFiles
      ? SERVED_IMAGE_SELECT
      : SERVED_IMAGE_OWNERSHIP_SELECT;

    const select: Select<StatusPage> = {
      _id: true,
      // Only to hold the page's images to its project; never sent.
      projectId: true,
      slug: true,
      coverImageFileId: true,
      logoFileId: true,
      // The logo for the dark theme, shown where the page is dark.
      darkThemeLogoFileId: true,
      faviconFileId: true,
      logoAltText: true,
      coverImageAltText: true,
      pageTitle: true,
      /*
       * Only to name a page that has no Page Title (below); never sent as
       * itself.
       */
      name: true,
      pageDescription: true,
      copyrightText: true,
      hidePoweredByOneUptimeBranding: true,
      enableEmailSubscribers: true,
      enableSlackSubscribers: true,
      enableMicrosoftTeamsSubscribers: true,
      enableWebhookSubscribers: true,
      enableSmsSubscribers: true,
      isPublicStatusPage: true,
      enableMasterPassword: true,
      // Only to tell whether one is set; never sent (see below).
      masterPassword: true,
      allowSubscribersToChooseResources: true,
      allowSubscribersToChooseEventTypes: true,
      // Whether a reader subscribes with the address they sign in with.
      limitSubscribersToPrivateUsers: true,
      requireSsoForLogin: true,
      // Whether private users may ask for a sign-in link (see below).
      enableMagicLinkLogin: true,
      coverImageFile: imageSelect,
      faviconFile: imageSelect,
      logoFile: imageSelect,
      darkThemeLogoFile: imageSelect,
      showIncidentsOnStatusPage: true,
      showAnnouncementsOnStatusPage: true,
      showScheduledMaintenanceEventsOnStatusPage: true,
      showSubscriberPageOnStatusPage: true,
      defaultLanguage: true,
      enabledLanguages: true,
      // Light, Dark or System: how the page looks to its visitors.
      theme: true,
      // Modern, Bold, Minimal or Compact: visual layout and design preset.
      visualTheme: true,
      isArchived: true,
      // Only to decide whether to show the Requests tab; never serialized on master-page.
      forms: {
        _id: true,
        projectId: true,
        isEnabled: true,
        requireSignIn: true,
      },
    };

    if (data.allowStatusPageCustomizations) {
      select.customCSS = true;
      select.customJavaScript = true;
      select.headerHTML = true;
      select.footerHTML = true;
    }

    const hasEnabledSSO: PositiveNumber = await StatusPageSsoService.countBy({
      query: {
        isEnabled: true,
        statusPageId: data.statusPageId,
      },
      props: {
        isRoot: true,
      },
    });

    const item: StatusPage | null = await StatusPageService.findOneById({
      id: data.statusPageId,
      select,
      props: {
        isRoot: true,
      },
    });

    /*
     * The first thing the status page app loads. An archived page stops
     * here with the same answer a missing one gets.
     */
    if (!item || item.isArchived) {
      throw new BadDataException("Status Page not found");
    }

    // Not part of what the page renders.
    delete item.isArchived;

    /*
     * The page's name as visitors read it (StatusPagePublicName): its Page
     * Title, else its name. A page made by Create Status Page or the guided
     * setup has no Page Title, and its header and tab named nothing - the
     * tab read "Status Page" (#7467). The page app reads pageTitle, so it
     * carries that name; the name itself is never sent, as a page with a
     * Page Title may keep a name its team uses among themselves.
     */
    const publicName: string = getStatusPagePublicName(item);

    if (publicName) {
      item.pageTitle = publicName;
    }

    delete item.name;

    /*
     * The page's project, to hold its forms to (below):
     * keepOwnStatusPageImages takes it off the page.
     */
    const projectId: ObjectID | undefined = item.projectId;

    // Only images of the page's own project, and no project id.
    keepOwnStatusPageImages(item);

    const statusPageIdStr: string = data.statusPageId.toString();
    const imageUrls: JSONObject = {};

    if (!includeImageFiles) {
      if (item.logoFileId) {
        imageUrls["logoUrl"] =
          StatusPageEmailLogo.getLogoRoutePath(statusPageIdStr);
      }
      if (item.darkThemeLogoFileId) {
        imageUrls["darkThemeLogoUrl"] =
          `${StatusPageApiRoute.toString()}/dark-theme-logo/${statusPageIdStr}`;
      }
      if (item.coverImageFileId) {
        imageUrls["coverImageUrl"] =
          `${StatusPageApiRoute.toString()}/cover-image/${statusPageIdStr}`;
      }
      if (item.faviconFileId) {
        imageUrls["faviconUrl"] =
          `${StatusPageApiRoute.toString()}/favicon/${statusPageIdStr}`;
      }

      delete item.logoFile;
      delete item.darkThemeLogoFile;
      delete item.coverImageFile;
      delete item.faviconFile;
    }

    /*
     * "Powered by OneUptime" goes only while the Enterprise feature
     * that removes it is active (StatusPagePoweredBy): the Community
     * Edition, and a self-hosted install whose license lapsed, show it
     * on every page, whatever the page's switch says.
     */
    item.hidePoweredByOneUptimeBranding = isPoweredByOneUptimeHidden(
      item.hidePoweredByOneUptimeBranding,
    );

    /*
     * Whether the page asks visitors for the master password, by the
     * rule the server enforces (Types/StatusPage/StatusPageAccess): not
     * public, the switch on and a password set. The switch alone said
     * yes on a private page with no password set, and the app sent
     * every visitor - private users included - to a password prompt
     * that could never let anyone in, while the server treated the
     * page as a sign-in page.
     */
    /*
     * Whether the sign-in page offers a sign-in link, by the rule the
     * server enforces when one is asked for and when one is used
     * (Types/StatusPage/StatusPageMagicLink): a page visitors sign in
     * to, that does not require SSO, with the switch on. Read before
     * enableMasterPassword is replaced below.
     */
    item.enableMagicLinkLogin = isStatusPageMagicLinkAvailable({
      isPublicStatusPage: item.isPublicStatusPage,
      enableMasterPassword: item.enableMasterPassword,
      hasMasterPassword: Boolean(item.masterPassword),
      requireSsoForLogin: item.requireSsoForLogin,
      enableMagicLinkLogin: item.enableMagicLinkLogin,
    });

    const hasForms: boolean = await StatusPageForms.hasReachableForms({
      projectId: projectId,
      isPublicStatusPage: Boolean(item.isPublicStatusPage),
      enableMasterPassword: item.enableMasterPassword,
      hasMasterPassword: Boolean(item.masterPassword),
      forms: item.forms,
    });

    // Attached form metadata never leaves /master-page before sign-in.
    delete item.forms;

    item.enableMasterPassword = isStatusPageMasterPasswordRequired({
      isPublicStatusPage: Boolean(item.isPublicStatusPage),
      enableMasterPassword: item.enableMasterPassword,
      hasMasterPassword: Boolean(item.masterPassword),
    });

    // The password's hash and salt never leave the server.
    delete item.masterPassword;
    delete item.masterPasswordSalt;

    if (!data.allowStatusPageCustomizations) {
      /*
       * The conditional select above keeps these values out of the
       * normal database result. Explicit redaction is the second half
       * of the boundary: it prevents a future eager-load, hook, cache,
       * or over-populated service result from serializing tenant code
       * onto the authenticated application's origin.
       */
      delete item.customCSS;
      delete item.customJavaScript;
      delete item.headerHTML;
      delete item.footerHTML;
    }

    const footerLinks: Array<StatusPageFooterLink> =
      await StatusPageFooterLinkService.findBy({
        query: {
          statusPageId: data.statusPageId,
        },
        select: {
          _id: true,
          link: true,
          title: true,
          order: true,
        },
        sort: {
          order: SortOrder.Ascending,
        },
        limit: LIMIT_PER_PROJECT,
        skip: 0,
        props: {
          isRoot: true,
        },
      });

    const headerLinks: Array<StatusPageHeaderLink> =
      await StatusPageHeaderLinkService.findBy({
        query: {
          statusPageId: data.statusPageId,
        },
        select: {
          _id: true,
          link: true,
          title: true,
          order: true,
        },
        sort: {
          order: SortOrder.Ascending,
        },
        limit: LIMIT_PER_PROJECT,
        skip: 0,
        props: {
          isRoot: true,
        },
      });

    const response: JSONObject = {
      statusPage: BaseModel.toJSON(item, StatusPage),
      footerLinks: BaseModel.toJSONArray(footerLinks, StatusPageFooterLink),
      headerLinks: BaseModel.toJSONArray(headerLinks, StatusPageHeaderLink),
      hasEnabledSSO: hasEnabledSSO.toNumber(),
      hasForms: hasForms,
      allowStatusPageCustomizations: data.allowStatusPageCustomizations,
      ...imageUrls,
    };

    return response;
  }

  /*
   * One of a page's images (StatusPageImageCache): only a file of the
   * page's own project (keepOwnStatusPageImages), none for an archived page.
   */
  public static async readStatusPageImage(
    statusPageId: ObjectID,
    relation: StatusPageImageRelation,
  ): Promise<StatusPageImageFile | null> {
    const statusPage: StatusPage | null = await StatusPageService.findOneBy({
      query: {
        _id: statusPageId,
        // An archived page serves none of its branding.
        isArchived: false,
      },
      select: SERVED_IMAGE_SELECTS[relation],
      props: {
        isRoot: true,
      },
    });

    // Only a file of the page's own project. See keepOwnStatusPageImages.
    const file: File | undefined = FileOwnership.keepProjectFile(
      statusPage?.[relation],
      statusPage?.projectId,
    );

    if (!file || !file.file) {
      return null;
    }

    return {
      bytes: Buffer.from(file.file),
      fileType: file.fileType || "",
      name: file.name || "",
    };
  }

  /*
   * A page's image, from memory (StatusPageImageCache), with its ETag - 304
   * for a browser that has it - and a Cache-Control decided on every request
   * by the page's rules (StatusPageAccessRules): any cache may keep the
   * image of a page that is for everyone; for any other page - private,
   * behind a password, single sign-on or an allow list - only the visitor's
   * own browser may. A page without the image answers as sendNone does, or
   * 404 with notFoundMessage.
   */
  private async serveStatusPageImage(data: {
    req: ExpressRequest;
    res: ExpressResponse;
    image: StatusPageImageName;
    relation: StatusPageImageRelation;
    notFoundMessage: string;
    sendNone?: (() => void) | undefined;
  }): Promise<void> {
    const req: ExpressRequest = data.req;
    const res: ExpressResponse = data.res;

    try {
      const statusPageId: ObjectID = await resolveStatusPageIdOrThrow(
        req.params["statusPageIdOrDomain"] as string,
      );

      const image: StatusPageImage | null =
        await StatusPageImageCache.getOrRead({
          statusPageId: statusPageId,
          image: data.image,
          readProjectId: (): Promise<ObjectID | null> => {
            return StatusPageService.getProjectIdOfStatusPage(statusPageId);
          },
          read: (): Promise<StatusPageImageFile | null> => {
            return StatusPageAPI.readStatusPageImage(
              statusPageId,
              data.relation,
            );
          },
        });

      if (!image) {
        if (data.sendNone) {
          return data.sendNone();
        }

        return Response.sendErrorResponse(
          req,
          res,
          new NotFoundException(data.notFoundMessage),
        );
      }

      const rules: StatusPageAccessRules | null =
        await StatusPageService.getAccessRules(statusPageId);

      return Response.sendCachedFileResponse(
        req,
        res,
        image,
        StatusPageAccessRulesUtil.getImageCacheControl(rules),
      );
    } catch (error) {
      if (error instanceof NotFoundException) {
        return Response.sendErrorResponse(req, res, error);
      }

      logger.error(error, getLogAttributesFromRequest(req as any));
      return Response.sendErrorResponse(
        req,
        res,
        new NotFoundException(data.notFoundMessage),
      );
    }
  }

  public async checkHasReadAccess(data: {
    statusPageId: ObjectID;
    req: ExpressRequest;
  }): Promise<{ isOpenToEveryone: boolean }> {
    const accessResult: {
      hasReadAccess: boolean;
      isOpenToEveryone?: boolean | undefined;
      error?:
        | NotAuthenticatedException
        | ForbiddenException
        | NotFoundException;
    } = await this.service.hasReadAccess({
      statusPageId: data.statusPageId,
      req: data.req,
    });

    if (!accessResult.hasReadAccess) {
      throw (
        accessResult.error ||
        new NotAuthenticatedException(
          "You are not authenticated to access this status page",
        )
      );
    }

    return {
      isOpenToEveryone: accessResult.isOpenToEveryone === true,
    };
  }
}
