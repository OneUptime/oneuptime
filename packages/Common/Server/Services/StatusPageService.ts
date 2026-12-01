import DatabaseConfig from "../DatabaseConfig";
import InMemoryTTLCache from "../Infrastructure/InMemoryTTLCache";
import CreateBy from "../Types/Database/CreateBy";
import CreateLimit from "../Types/Database/CreateLimit";
import { OnCreate, OnUpdate } from "../Types/Database/Hooks";
import UpdateBy from "../Types/Database/UpdateBy";
import PartialEntity from "../../Types/Database/PartialEntity";
import CookieUtil from "../Utils/Cookie";
import { ExpressRequest } from "../Utils/Express";
import JSONWebToken from "../Utils/JsonWebToken";
import logger, { LogAttributes } from "../Utils/Logger";
import ProductAnalytics from "../Utils/ProductAnalytics";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import ProjectCountLimit from "../Utils/Database/ProjectCountLimit";
import ProjectReferencesService from "./ProjectReferencesService";
import MonitorStatusService from "./MonitorStatusService";
import ProjectService, { CurrentPlan } from "./ProjectService";
import StatusPageDomainService from "./StatusPageDomainService";
import StatusPageLabelRuleEngineService from "./StatusPageLabelRuleEngineService";
import StatusPageOwnerRuleEngineService from "./StatusPageOwnerRuleEngineService";
import StatusPageOwnerTeamService from "./StatusPageOwnerTeamService";
import StatusPageOwnerUserService from "./StatusPageOwnerUserService";
import StatusPagePrivateUserSessionService from "./StatusPagePrivateUserSessionService";
import TeamMemberService from "./TeamMemberService";
import Hostname from "../../Types/API/Hostname";
import Protocol from "../../Types/API/Protocol";
import URL from "../../Types/API/URL";
import DatabaseCommonInteractionProps from "../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import { Green } from "../../Types/BrandColors";
import LIMIT_MAX, { LIMIT_PER_PROJECT } from "../../Types/Database/LimitMax";
import BadDataException from "../../Types/Exception/BadDataException";
import JSONWebTokenData from "../../Types/JsonWebTokenData";
import JsonWebTokenPurpose from "../../Types/JsonWebTokenPurpose";
import ObjectID from "../../Types/ObjectID";
import PositiveNumber from "../../Types/PositiveNumber";
import MonitorStatus from "../../Models/DatabaseModels/MonitorStatus";
import StatusPage from "../../Models/DatabaseModels/StatusPage";
import StatusPageDomain from "../../Models/DatabaseModels/StatusPageDomain";
import StatusPageOwnerTeam from "../../Models/DatabaseModels/StatusPageOwnerTeam";
import StatusPageOwnerUser from "../../Models/DatabaseModels/StatusPageOwnerUser";
import StatusPagePrivateUserSession from "../../Models/DatabaseModels/StatusPagePrivateUserSession";
import User from "../../Models/DatabaseModels/User";
import {
  AllowedStatusPageCountInFreePlan,
  IsBillingEnabled,
  LetsEncryptAccountKey,
} from "../EnvironmentConfig";
import { PlanType } from "../../Types/Billing/SubscriptionPlan";
import Email from "../../Types/Email";
import StatusPageSubscriberService from "./StatusPageSubscriberService";
import StatusPageSubscriber from "../../Models/DatabaseModels/StatusPageSubscriber";
import MailService from "./MailService";
import EmailTemplateType from "../../Types/Email/EmailTemplateType";
import StatusPageSubscriberNotificationTemplateService from "./StatusPageSubscriberNotificationTemplateService";
import StatusPageSubscriberNotificationTemplate from "../../Models/DatabaseModels/StatusPageSubscriberNotificationTemplate";
import StatusPageSubscriberNotificationEventType from "../../Types/StatusPage/StatusPageSubscriberNotificationEventType";
import StatusPageSubscriberNotificationMethod from "../../Types/StatusPage/StatusPageSubscriberNotificationMethod";
import ProjectSMTPConfigService from "./ProjectSmtpConfigService";
import StatusPageResource from "../../Models/DatabaseModels/StatusPageResource";
import StatusPageResourceService from "./StatusPageResourceService";
import Dictionary from "../../Types/Dictionary";
import { JSONObject } from "../../Types/JSON";
import MonitorGroupResource from "../../Models/DatabaseModels/MonitorGroupResource";
import MonitorGroupService from "./MonitorGroupService";
import QueryHelper from "../Types/Database/QueryHelper";
import OneUptimeDate from "../../Types/Date";
import IncidentStatusPageScope from "../Utils/StatusPage/IncidentStatusPageScope";
import Select from "../Types/Database/Select";
import MonitorStatusTimeline from "../../Models/DatabaseModels/MonitorStatusTimeline";
import MonitorStatusTimelineService, {
  MergedDowntimeTotals,
} from "./MonitorStatusTimelineService";
import {
  MonitorGroupUptimeDailyAggregate,
  UptimeDailyAggregate,
  UptimeDayBucket,
} from "../../Types/StatusPage/UptimeDailyAggregate";
import UptimeDailyAggregateUtil, {
  DEFAULT_UPTIME_AGGREGATE_TIMEZONE,
} from "../../Utils/StatusPage/UptimeDailyAggregateUtil";
import SortOrder from "../../Types/BaseDatabase/SortOrder";
import UptimeUtil, { UptimeWindow } from "../../Utils/Uptime/UptimeUtil";
import UptimePrecision from "../../Types/StatusPage/UptimePrecision";
import IP from "../../Types/IP/IP";
import { STATUS_PAGE_SMS_SUBSCRIPTIONS_SMS_OFF_MESSAGE } from "../../Utils/Project/NotificationChannels";
import { resolveClientIp } from "../Utils/ClientIp";
import OwnerRuleAssignment, {
  OwnersAdded,
} from "../Utils/Rules/OwnerRuleAssignment";
import NotAuthenticatedException from "../../Types/Exception/NotAuthenticatedException";
import ForbiddenException from "../../Types/Exception/ForbiddenException";
import NotFoundException from "../../Types/Exception/NotFoundException";
import FrozenMonitorResources, {
  NotMonitoredResourceIds,
} from "../../Utils/StatusPage/FrozenMonitorResources";
import {
  STATUS_PAGE_ARCHIVED_SENDS_NOTHING_MESSAGE,
  STATUS_PAGE_NOT_FOUND_MESSAGE,
} from "../../Types/StatusPage/StatusPageArchive";
import { STATUS_PAGE_OF_BLOCKED_PROJECT_SENDS_NOTHING_MESSAGE } from "../../Types/StatusPage/StatusPageProjectBlock";
import BlockedProjectStatusPages from "../Utils/StatusPage/BlockedProjectStatusPages";
import SubscriberNotificationFanOut from "../Utils/StatusPage/SubscriberNotificationFanOut";
import JobDeadline from "../Utils/JobDeadline";
import StatusPageAccessRulesUtil, {
  STATUS_PAGE_ACCESS_RULES_SELECT,
  StatusPageAccessRules,
} from "../Utils/StatusPage/StatusPageAccessRules";
import StatusPageReadCache from "../Utils/StatusPage/StatusPageReadCache";
import MasterPasswordRequiredException from "../../Types/Exception/MasterPasswordRequiredException";
import {
  MASTER_PASSWORD_COOKIE_IDENTIFIER,
  MASTER_PASSWORD_REQUIRED_MESSAGE,
} from "../../Types/StatusPage/MasterPassword";
import { isStatusPageMasterPasswordRequired } from "../../Types/StatusPage/StatusPageAccess";
import { STATUS_PAGE_SIGN_IN_TO_VIEW_MESSAGE } from "../../Types/StatusPage/StatusPageSignInMessages";
import {
  getPrivateUserSessionLengthProblem,
  PRIVATE_USER_SESSION_LENGTH_COLUMN,
} from "../../Types/StatusPage/PrivateUserSessionLength";
import { isSendingSubscriberNotifications } from "../../Types/StatusPage/SubscriberNotificationsSwitch";
import {
  ALLOWED_SUBSCRIBER_EMAIL_DOMAINS_COLUMN,
  getAllowedEmailDomainsProblem,
  normalizeAllowedEmailDomains,
} from "../../Types/StatusPage/SubscriberRestrictions";
import {
  getStatusPageThemeProblem,
  NEW_STATUS_PAGE_THEME,
  STATUS_PAGE_THEME_COLUMN,
} from "../../Types/StatusPage/StatusPageTheme";
import {
  getStatusPageVisualThemeProblem,
  STATUS_PAGE_VISUAL_THEME_COLUMN,
  STATUS_PAGE_VISUAL_THEME_FALLBACK,
} from "../../Types/StatusPage/StatusPageVisualTheme";
import StatusPageGroup from "../../Models/DatabaseModels/StatusPageGroup";
import StatusPageGroupService from "./StatusPageGroupService";
import StatusPageGroupTreeUtil from "../../Utils/StatusPage/GroupTree";
import StatusPageReportTreeUtil, {
  StatusPageReportResourceEntry,
  StatusPageReportStructure,
} from "../../Utils/StatusPage/Report";
import {
  StatusPageReport,
  StatusPageReportGroup,
  StatusPageReportGroupMetrics,
  StatusPageReportItem,
  StatusPageReportRow,
} from "../../Types/StatusPage/StatusPageReport";
import StatusPageReportPeriodUtil, {
  StatusPageReportPeriod,
} from "../../Utils/StatusPage/ReportPeriod";
import StatusPageReportText, {
  StatusPageReportUptimeText,
} from "../../Utils/StatusPage/ReportText";
import { EMPTY_VALUE_MARK } from "../../Types/EmptyValueMark";
import MonitorMeasuredFrom from "../Utils/Monitor/MonitorMeasuredFrom";
import SubscriberLanguage from "../Utils/StatusPage/SubscriberLanguage";
import { SubscriberEmailText } from "../Utils/StatusPage/SubscriberMessageText";
import { writeInLanguage } from "../Utils/ServerTranslation";
import { DEFAULT_READER_LANGUAGE } from "../../Types/ReaderLanguage";
import { Translator } from "../../Types/Translator";
import StatusPageReportScheduleUtil, {
  StatusPageReportScheduleColumns,
  StatusPageReportScheduleWrite,
} from "../../Utils/StatusPage/ReportSchedule";
import StatusPageEmailLogo from "../Utils/StatusPage/StatusPageEmailLogo";
import StatusPageHistoryChartBarColorRuleService from "./StatusPageHistoryChartBarColorRuleService";
import {
  DEFAULT_SUBSCRIBER_EMAIL_FOOTER_TEXT,
  getSubscriberEmailFooterText,
} from "../../Types/StatusPage/SubscriberEmailFooter";
import StatusPageHistoryChartBarColorRule from "../../Models/DatabaseModels/StatusPageHistoryChartBarColorRule";
import Color from "../../Types/Color";
import {
  ADD_RECOMMENDED_BAR_COLOR_RULES_MISC_DATA_KEY,
  RECOMMENDED_HISTORY_CHART_BAR_COLOR_RULES,
} from "../../Utils/StatusPage/HistoryChartBarColors";

export {
  StatusPageReport,
  StatusPageReportGroup,
  StatusPageReportItem,
  StatusPageReportRow,
};

/*
 * The report columns one status page's update has to carry as well
 * (StatusPageReportScheduleUtil.getScheduleWrite), kept for after an update
 * that matched several pages needing different ones - one write cannot hold
 * a different first report date or next send for each.
 */
interface ReportScheduleWriteForPage {
  statusPageId: ObjectID;
  write: StatusPageReportScheduleWrite;
}

interface StatusPageUpdateCarryForward {
  reportScheduleWrites: Array<ReportScheduleWriteForPage>;
}

// The report columns a write carries, as the schedule rules read them.
const getReportScheduleColumns: (
  data: Partial<StatusPage> | Record<string, unknown>,
) => StatusPageReportScheduleColumns = (
  data: Partial<StatusPage> | Record<string, unknown>,
): StatusPageReportScheduleColumns => {
  const values: Record<string, unknown> = data as Record<string, unknown>;

  return {
    isReportEnabled: values["isReportEnabled"] as boolean | null | undefined,
    reportStartDateTime: values["reportStartDateTime"] as
      | Date
      | string
      | null
      | undefined,
    reportRecurringInterval: values[
      "reportRecurringInterval"
    ] as StatusPageReportScheduleColumns["reportRecurringInterval"],
    reportTimezone: values["reportTimezone"] as string | null | undefined,
    reportPeriodType: values["reportPeriodType"] as string | null | undefined,
    sendNextReportBy: values["sendNextReportBy"] as
      | Date
      | string
      | null
      | undefined,
  };
};

// Whether a computed write carries anything.
const isEmptyReportScheduleWrite: (
  write: StatusPageReportScheduleWrite,
) => boolean = (write: StatusPageReportScheduleWrite): boolean => {
  return Object.values(write).every((value: unknown): boolean => {
    return value === undefined;
  });
};

// Whether two pages need exactly the same report columns written.
const isSameReportScheduleWrite: (
  first: StatusPageReportScheduleWrite,
  second: StatusPageReportScheduleWrite,
) => boolean = (
  first: StatusPageReportScheduleWrite,
  second: StatusPageReportScheduleWrite,
): boolean => {
  return (
    first.reportStartDateTime?.getTime() ===
      second.reportStartDateTime?.getTime() &&
    first.sendNextReportBy?.getTime() === second.sendNextReportBy?.getTime() &&
    first.reportRecurringInterval?.toString() ===
      second.reportRecurringInterval?.toString() &&
    first.reportPeriodType === second.reportPeriodType
  );
};

// Copies a computed write onto a create's or an update's data.
const applyReportScheduleWrite: (
  data: Partial<StatusPage> | Record<string, unknown>,
  write: StatusPageReportScheduleWrite,
) => void = (
  data: Partial<StatusPage> | Record<string, unknown>,
  write: StatusPageReportScheduleWrite,
): void => {
  const target: Record<string, unknown> = data as Record<string, unknown>;

  for (const [column, value] of Object.entries(write)) {
    if (value !== undefined) {
      target[column] = value;
    }
  }
};

/*
 * What a report's incident counts read of the status page: which project's
 * incidents to count, and whether the page only shows incidents limited to
 * it (IncidentStatusPageScope decides from that which incidents count).
 */
// A status page asked for that is not there any more (#6836).
export const STATUS_PAGE_GONE_MESSAGE: string =
  "This status page no longer exists. It may have been deleted.";

export const INCIDENT_COUNT_STATUS_PAGE_SELECT: Select<StatusPage> = {
  _id: true,
  projectId: true,
  onlyShowScopedIncidents: true,
};

/*
 * Refuses a status page write holding a value no reader of it can use
 * (checkCreateBeforeReferences, checkUpdateBeforeReferences), and writes
 * the Allowed Email Domains it holds the way every reader reads them: one
 * valid domain a line, lower-cased, or nothing. A theme is Light, Dark or
 * System, spelled exactly so (Types/StatusPage/StatusPageTheme), or nothing.
 */
export const assertStatusPageWriteValues: (
  data: Record<string, unknown>,
) => void = (data: Record<string, unknown>): void => {
  const sessionLengthProblem: string | null =
    getPrivateUserSessionLengthProblem(
      data[PRIVATE_USER_SESSION_LENGTH_COLUMN],
    );

  if (sessionLengthProblem) {
    throw new BadDataException(sessionLengthProblem);
  }

  const themeProblem: string | null = getStatusPageThemeProblem(
    data[STATUS_PAGE_THEME_COLUMN],
  );

  if (themeProblem) {
    throw new BadDataException(themeProblem);
  }

  const visualThemeProblem: string | null = getStatusPageVisualThemeProblem(
    data[STATUS_PAGE_VISUAL_THEME_COLUMN],
  );

  if (visualThemeProblem) {
    throw new BadDataException(visualThemeProblem);
  }

  if (data[ALLOWED_SUBSCRIBER_EMAIL_DOMAINS_COLUMN] !== undefined) {
    const domainsProblem: string | null = getAllowedEmailDomainsProblem(
      data[ALLOWED_SUBSCRIBER_EMAIL_DOMAINS_COLUMN],
    );

    if (domainsProblem) {
      throw new BadDataException(domainsProblem);
    }

    data[ALLOWED_SUBSCRIBER_EMAIL_DOMAINS_COLUMN] =
      normalizeAllowedEmailDomains(
        data[ALLOWED_SUBSCRIBER_EMAIL_DOMAINS_COLUMN] as string | null,
      );
  }
};

/*
 * THE FREE PLAN'S LIMIT ON STATUS PAGES (AllowedStatusPageCountInFreePlan).
 *
 * Asked twice: early, in onBeforeCreate, and again with the INSERT, in its
 * own transaction under the limit's lock in the project (getCreateLimit,
 * ProjectCountLimit), so status pages created at the same moment cannot all
 * pass. The lock's name, what it counts - every status page of the project,
 * as the early check counts them - and the refusal both checks give.
 */
export const FREE_PLAN_STATUS_PAGE_LIMIT_NAME: string =
  "free-plan-status-pages";

export const STATUS_PAGE_COUNT_STATEMENT: string =
  'SELECT COUNT(*)::int AS "count" FROM "StatusPage" WHERE "projectId" = $1 AND "deletedAt" IS NULL';

export const FREE_PLAN_STATUS_PAGE_LIMIT_MESSAGE: string =
  "You have reached the maximum allowed status page limit for the free plan. Please upgrade your plan to add more status pages.";

// What a project whose subscription is unpaid is told when it adds a status page.
export const UNPAID_SUBSCRIPTION_STATUS_PAGE_MESSAGE: string =
  "Your subscription is unpaid. Please update your payment method and pay all the outstanding invoices to add more status pages.";

export class Service extends ProjectReferencesService<StatusPage> {
  /*
   * Caches the resolved status page URL per statusPageId. `getStatusPageURL`
   * is called inside per-subscriber notification loops (see
   * `StatusPageSubscriberService`), where a single batch can fire N×
   * Postgres lookups against `StatusPageDomain`. Usable custom domains
   * change rarely (provisioning/verification takes minutes), so a 60s
   * staleness window is acceptable. Callers that need stronger consistency can call
   * `clearStatusPageUrlCache` after writes to the underlying domain.
   */
  private statusPageUrlCache: InMemoryTTLCache<string> = new InMemoryTTLCache(
    10_000,
  );

  /*
   * Caches verified custom-domain -> statusPageId resolution. Every public
   * status-page API call served on a custom domain (overview, incidents,
   * announcements, polling — several per page view) starts with this lookup,
   * and the mapping only changes when a customer provisions or removes a
   * domain (which takes minutes anyway), so a 60s staleness window is the
   * same tradeoff `statusPageUrlCache` above already accepts. Only
   * SUCCESSFUL resolutions are cached: misses re-query, so a freshly
   * verified domain works immediately and attacker-controlled Host headers
   * cannot fill the cache with negative entries.
   */
  private statusPageDomainToIdCache: InMemoryTTLCache<string> =
    new InMemoryTTLCache(10_000);

  private static readonly DOMAIN_TO_ID_CACHE_TTL_MS: number = 60 * 1000;

  /*
   * The project of each status page, which never changes, kept per process
   * (getProjectIdOfStatusPage). Only pages that were found are kept: a page
   * made a moment ago is found at once, and ids nobody has cannot fill it.
   */
  private projectIdOfStatusPageCache: InMemoryTTLCache<string> =
    new InMemoryTTLCache(10_000);

  private static readonly PROJECT_ID_OF_STATUS_PAGE_CACHE_TTL_MS: number =
    60 * 60 * 1000;

  /*
   * Each page's rules of who may read it (StatusPageAccessRules), which every
   * public request of a page asks (hasReadAccess) - once per request of
   * every view, until they were kept. Kept for ACCESS_RULES_TTL_MS under
   * the page's project generation, and only while that generation is read
   * from Redis: a change to the page (made private, an allow list, a
   * password, archived) is a write to it that starts a new generation, so
   * it takes effect at once in the process that made it, within a second
   * (CacheGenerations.SHARED_READ_TTL_MS) in every other, and - while Redis
   * cannot be reached - at once everywhere, as every request reads them
   * again. Who is signed in is never kept (findSignedInSession).
   */
  public static readonly ACCESS_RULES_TTL_MS: number = 5_000;

  private static accessRulesCache: StatusPageReadCache<StatusPageAccessRules | null> =
    new StatusPageReadCache<StatusPageAccessRules | null>({
      kind: "access",
      ttlMs: Service.ACCESS_RULES_TTL_MS,
      maxEntries: 10_000,
      keepOnlyWhileShared: true,
    });

  public constructor() {
    super(StatusPage);
  }

  public clearStatusPageUrlCache(statusPageId?: ObjectID): void {
    if (statusPageId) {
      this.statusPageUrlCache.delete(statusPageId.toString());
      return;
    }
    this.statusPageUrlCache.clear();
  }

  public clearStatusPageDomainToIdCache(fullDomain?: string): void {
    if (fullDomain) {
      this.statusPageDomainToIdCache.delete(fullDomain);
      return;
    }
    this.statusPageDomainToIdCache.clear();
  }

  public clearProjectIdOfStatusPageCache(): void {
    this.projectIdOfStatusPageCache.clear();
  }

  /*
   * The project a status page belongs to, which never changes: its project
   * column alone, read by its id as root, and kept per process for an hour.
   * Every public request for a page asks it (BlockedProjectStatusPages), and
   * the page's cached overview is kept by its project's generation
   * (StatusPageOverviewCache). Null when there is no such page.
   */
  @CaptureSpan()
  public async getProjectIdOfStatusPage(
    statusPageId: ObjectID,
  ): Promise<ObjectID | null> {
    if (!ObjectID.isValidUUID(statusPageId.toString())) {
      return null;
    }

    const key: string = statusPageId.toString().toLowerCase();

    const kept: string | undefined = this.projectIdOfStatusPageCache.get(key);

    if (kept) {
      return new ObjectID(kept);
    }

    const statusPage: StatusPage | null = await this.findOneById({
      id: statusPageId,
      select: { projectId: true },
      props: { isRoot: true },
    });

    const projectId: ObjectID | null = statusPage?.projectId || null;

    if (projectId) {
      this.projectIdOfStatusPageCache.set(
        key,
        projectId.toString(),
        Service.PROJECT_ID_OF_STATUS_PAGE_CACHE_TTL_MS,
      );
    }

    return projectId;
  }

  /*
   * Mirrors `resolveStatusPageIdOrThrow` in `Common/Server/API/StatusPageAPI.ts`
   * (module-private there), but returns null instead of throwing so callers can
   * collapse "no such page" and "page exists but is gated" into one answer.
   * The dot check — not a UUID check — is the discriminator, so both resolvers
   * agree on dotless hostnames like "localhost".
   */
  @CaptureSpan()
  public async resolveStatusPageIdOrNull(
    statusPageIdOrDomain: string,
  ): Promise<ObjectID | null> {
    if (!statusPageIdOrDomain) {
      return null;
    }

    if (statusPageIdOrDomain.includes(".")) {
      return await this.resolveCustomDomainOrNull(statusPageIdOrDomain);
    }

    try {
      ObjectID.validateUUID(statusPageIdOrDomain);
      return new ObjectID(statusPageIdOrDomain);
    } catch (err) {
      logger.error(
        `Error converting statusPageIdOrDomain to ObjectID: ${statusPageIdOrDomain}`,
      );
      logger.error(err);
      return null;
    }
  }

  /*
   * The status page a verified custom domain serves, or null: through the
   * cache every public route shares (statusPageDomainToIdCache), so a view
   * on a custom domain - its HTML, the app asking which page it is (the
   * /domain route), and every API call after - looks the domain up once per
   * DOMAIN_TO_ID_CACHE_TTL_MS, not once per request.
   */
  @CaptureSpan()
  public async resolveCustomDomainOrNull(
    fullDomain: string,
  ): Promise<ObjectID | null> {
    if (!fullDomain) {
      return null;
    }

    const cachedStatusPageId: string | undefined =
      this.statusPageDomainToIdCache.get(fullDomain);

    if (cachedStatusPageId) {
      return new ObjectID(cachedStatusPageId);
    }

    const statusPageDomain: StatusPageDomain | null =
      await StatusPageDomainService.findOneBy({
        query: {
          fullDomain: fullDomain,
          domain: {
            isVerified: true,
          } as any,
        },
        select: {
          statusPageId: true,
        },
        props: {
          isRoot: true,
        },
      });

    if (!statusPageDomain || !statusPageDomain.statusPageId) {
      return null;
    }

    this.statusPageDomainToIdCache.set(
      fullDomain,
      statusPageDomain.statusPageId.toString(),
      Service.DOMAIN_TO_ID_CACHE_TTL_MS,
    );

    return statusPageDomain.statusPageId;
  }

  /*
   * Folds existence and the `enableMcpServer` flag into a single query so the
   * caller cannot distinguish "not found" from "disabled". The public MCP tools
   * need no API key, so a distinct "disabled" message would be a status page
   * enumeration oracle.
   *
   * Throws on database failure rather than returning false, so the caller
   * reports an error instead of reporting the page as gated.
   */
  @CaptureSpan()
  public async isMcpServerEnabled(
    statusPageIdOrDomain: string,
  ): Promise<boolean> {
    const statusPageId: ObjectID | null =
      await this.resolveStatusPageIdOrNull(statusPageIdOrDomain);

    if (!statusPageId) {
      return false;
    }

    const statusPage: StatusPage | null = await this.findOneBy({
      query: {
        _id: statusPageId,
        enableMcpServer: true,
        // An archived status page is offline, its MCP server included.
        isArchived: false,
      },
      select: {
        _id: true,
      },
      props: {
        isRoot: true,
      },
    });

    return Boolean(statusPage);
  }

  /*
   * Whether this status page exists and is archived. For the places that
   * find nothing because archived pages are filtered out, and want to say
   * so to a dashboard user rather than report the page missing.
   */
  @CaptureSpan()
  public async isStatusPageArchived(statusPageId: ObjectID): Promise<boolean> {
    const statusPage: StatusPage | null = await this.findOneById({
      id: statusPageId,
      select: {
        _id: true,
        isArchived: true,
      },
      props: {
        isRoot: true,
      },
    });

    return statusPage?.isArchived === true;
  }

  /*
   * The line subscriber emails end with, by the rule the dashboard's Email
   * Footer card reads too (Types/StatusPage/SubscriberEmailFooter).
   */
  public static getDefaultEmailFooterText(): string {
    return DEFAULT_SUBSCRIBER_EMAIL_FOOTER_TEXT;
  }

  public static getSubscriberEmailFooterText(statusPage: StatusPage): string {
    return getSubscriberEmailFooterText(statusPage);
  }

  /*
   * What a write may hold, answered before anything is looked up
   * (ProjectReferencesService runs these first, in the base hooks): Sign
   * Readers Out After is a whole number of hours in range, or nothing for
   * no limit (Types/StatusPage/PrivateUserSessionLength).
   */
  protected override async checkCreateBeforeReferences(
    createBy: CreateBy<StatusPage>,
  ): Promise<void> {
    assertStatusPageWriteValues(
      createBy.data as unknown as Record<string, unknown>,
    );
  }

  protected override async checkUpdateBeforeReferences(
    updateBy: UpdateBy<StatusPage>,
  ): Promise<void> {
    assertStatusPageWriteValues(
      updateBy.data as unknown as Record<string, unknown>,
    );
  }

  @CaptureSpan()
  protected override async onBeforeCreate(
    createBy: CreateBy<StatusPage>,
  ): Promise<OnCreate<StatusPage>> {
    await super.onBeforeCreate(createBy);

    // The owners picked in the form are asked about now, before anything is saved.
    await OwnerRuleAssignment.checkOwnersPickedOnCreate({
      ownerUserService: StatusPageOwnerUserService,
      ownerTeamService: StatusPageOwnerTeamService,
      resourceIdColumn: "statusPageId",
      resourceModelType: StatusPage,
      resource: createBy.data,
      miscDataProps: createBy.miscDataProps,
      props: createBy.props,
    });

    if (!createBy.data.projectId) {
      throw new BadDataException("The status page has no project.");
    }

    // The project's plan: an unpaid subscription adds none, the Free plan one.
    const planRefusal: string | null = await this.getCreateRefusal({
      projectId: createBy.data.projectId,
    });

    if (planRefusal) {
      throw new BadDataException(planRefusal);
    }

    if (!createBy.data.downtimeMonitorStatuses) {
      const monitorStatuses: Array<MonitorStatus> =
        await MonitorStatusService.findBy({
          query: {
            projectId: createBy.data.projectId,
          },
          select: {
            _id: true,
            isOperationalState: true,
          },
          props: {
            isRoot: true,
          },
          skip: 0,
          limit: LIMIT_PER_PROJECT,
        });

      const getNonOperationStatuses: Array<MonitorStatus> =
        monitorStatuses.filter((monitorStatus: MonitorStatus) => {
          return !monitorStatus.isOperationalState;
        });

      createBy.data.downtimeMonitorStatuses = getNonOperationStatuses;
    }

    if (!createBy.data.defaultBarColor) {
      createBy.data.defaultBarColor = Green;
    }

    /*
     * A page made from now on follows each visitor's device, light or dark,
     * unless its create names a theme. The column's default stays Light: it
     * is what the pages made before the setting were given, and what the
     * Terraform provider sends for a configuration that names no theme
     * (StatusPage.theme).
     */
    if (createBy.data.theme === undefined || createBy.data.theme === null) {
      createBy.data.theme = NEW_STATUS_PAGE_THEME;
    }

    if (
      createBy.data.visualTheme === undefined ||
      createBy.data.visualTheme === null
    ) {
      createBy.data.visualTheme = STATUS_PAGE_VISUAL_THEME_FALLBACK;
    }

    /*
     * For new status pages, set enableCustomSubscriberEmailNotificationFooterText to false by default
     * and provide a default custom footer text only if not provided
     */
    if (
      createBy.data.enableCustomSubscriberEmailNotificationFooterText ===
      undefined
    ) {
      createBy.data.enableCustomSubscriberEmailNotificationFooterText = false;
    }

    if (!createBy.data.subscriberEmailNotificationFooterText) {
      createBy.data.subscriberEmailNotificationFooterText =
        "This is an automated email sent to you because you are subscribed to " +
        (createBy.data?.pageTitle || createBy.data?.name || "Status Page");
    }

    /*
     * A status page created with its reports on but no schedule (through the
     * API or Terraform) gets the default one - every month, on the 1st at
     * 09:00 in the report timezone - and, with any schedule, the time its
     * first report goes out, which the report worker waits for. A schedule
     * the caller sent is kept, once it can be read.
     */
    const reportWrite: StatusPageReportScheduleColumns =
      getReportScheduleColumns(createBy.data);

    const reportWriteProblem: string | null =
      StatusPageReportScheduleUtil.getWriteProblem(reportWrite);

    if (reportWriteProblem) {
      throw new BadDataException(reportWriteProblem);
    }

    applyReportScheduleWrite(
      createBy.data,
      StatusPageReportScheduleUtil.getScheduleWrite({
        write: reportWrite,
      }),
    );

    return {
      createBy,
      carryForward: null,
    };
  }

  /*
   * WHY THE PROJECT'S PLAN REFUSES `adding` MORE STATUS PAGES NOW, or null
   * when it does not: an unpaid subscription adds none, and OneUptime
   * Cloud's Free plan allows AllowedStatusPageCountInFreePlan in all. The
   * early check of every create (onBeforeCreate), and the answer Ask AI
   * gives before its card (PublishStatusPageTool.checkBeforeApproval, #7250),
   * so the two never disagree. Null without billing. Not under the limit's
   * lock: an answer for now, which the INSERT's own check makes again
   * (getCreateLimit).
   */
  @CaptureSpan()
  public async getCreateRefusal(data: {
    projectId: ObjectID;
    adding?: number | undefined;
  }): Promise<string | null> {
    const adding: number = data.adding ?? 1;

    if (!IsBillingEnabled || adding <= 0) {
      return null;
    }

    const currentPlan: CurrentPlan = await ProjectService.getCurrentPlan(
      data.projectId,
    );

    if (currentPlan.isSubscriptionUnpaid) {
      return UNPAID_SUBSCRIPTION_STATUS_PAGE_MESSAGE;
    }

    if (currentPlan.plan !== PlanType.Free) {
      return null;
    }

    const statusPageCount: PositiveNumber = await this.countBy({
      query: {
        projectId: data.projectId,
      },
      props: {
        isRoot: true,
      },
    });

    if (
      statusPageCount.toNumber() + adding >
      AllowedStatusPageCountInFreePlan
    ) {
      return FREE_PLAN_STATUS_PAGE_LIMIT_MESSAGE;
    }

    return null;
  }

  /*
   * The Free plan's limit on status pages, decided again with the INSERT:
   * counted in the INSERT's own transaction, under the limit's lock in the
   * project, so status pages created at the same moment - each of which
   * passed the early count in onBeforeCreate - cannot all be added. Every
   * create is asked, one that skips its hooks too. Null on a plan with no
   * such limit, and without billing.
   */
  protected override async getCreateLimit(
    createBy: CreateBy<StatusPage>,
  ): Promise<CreateLimit | null> {
    const projectId: ObjectID | undefined = createBy.data.projectId;

    if (!IsBillingEnabled || !projectId) {
      return null;
    }

    const currentPlan: CurrentPlan =
      await ProjectService.getCurrentPlan(projectId);

    if (currentPlan.plan !== PlanType.Free) {
      return null;
    }

    return ProjectCountLimit.getCreateLimit({
      limitName: FREE_PLAN_STATUS_PAGE_LIMIT_NAME,
      projectId: projectId,
      allowed: AllowedStatusPageCountInFreePlan,
      statement: STATUS_PAGE_COUNT_STATEMENT,
      parameters: [projectId.toString()],
      refusal: FREE_PLAN_STATUS_PAGE_LIMIT_MESSAGE,
    });
  }

  /*
   * The owners picked when a status page is created are added once the
   * whole create has returned, not in onCreateSuccess: by then the creator
   * owns the page (DatabaseService.create makes them an owner after the
   * success hook), so a teammate whose read of status pages reaches only the
   * ones they own adds them as themselves, with the same checks as adding
   * them by hand - an owner row is created only under a page its creator may
   * read (CreatePermission.checkParentPermission).
   *
   * Whether the creator may add owners at all is asked before anything is
   * saved (OwnerRuleAssignment.checkOwnersPickedOnCreate, from
   * onBeforeCreate): a refused pick refuses the create, so nobody gets a
   * page without the owners they asked for. A creator whose read of status
   * pages does not reach the page they just made - limited to labels it
   * does not carry - has OneUptime add the owners for them
   * (OwnerRuleAssignment.createOwner), rather than lose what they picked. In
   * the background, as before: any other failure is logged, and the page is
   * kept.
   */
  @CaptureSpan()
  public override async create(
    createBy: CreateBy<StatusPage>,
  ): Promise<StatusPage> {
    const createdItem: StatusPage = await super.create(createBy);

    if (!createBy.props.ignoreHooks) {
      this.addOwnersPickedOnCreate(createBy, createdItem);
    }

    return createdItem;
  }

  // See create.
  private addOwnersPickedOnCreate(
    createBy: CreateBy<StatusPage>,
    createdItem: StatusPage,
  ): void {
    const ownerUsers: Array<ObjectID> =
      (createBy.miscDataProps?.["ownerUsers"] as Array<ObjectID>) || [];
    const ownerTeams: Array<ObjectID> =
      (createBy.miscDataProps?.["ownerTeams"] as Array<ObjectID>) || [];

    if (
      !createdItem.projectId ||
      !createdItem.id ||
      (ownerUsers.length === 0 && ownerTeams.length === 0)
    ) {
      return;
    }

    this.addOwners(
      createdItem.projectId,
      createdItem.id,
      ownerUsers,
      ownerTeams,
      false,
      createBy.props,
      true,
    ).catch((error: Error) => {
      logger.error(`Error in StatusPageService owner assignment: ${error}`, {
        projectId: createdItem.projectId?.toString(),
        statusPageId: createdItem.id?.toString(),
      } as LogAttributes);
    });
  }

  @CaptureSpan()
  protected override async onCreateSuccess(
    onCreate: OnCreate<StatusPage>,
    createdItem: StatusPage,
  ): Promise<StatusPage> {
    // Activation event for marketing funnels.
    ProductAnalytics.captureForUser({
      userId: onCreate.createBy.props.userId || createdItem.createdByUserId,
      event: "server/status_page_created",
      properties: {
        project_id: createdItem.projectId?.toString() || "",
      },
    });

    /*
     * Before the create returns, so the page the dashboard opens next
     * already has them. A failure is logged, and the page kept: it then
     * colors its days by status, as every page without rules does.
     */
    if (
      onCreate.createBy.miscDataProps?.[
        ADD_RECOMMENDED_BAR_COLOR_RULES_MISC_DATA_KEY
      ] === true &&
      createdItem.projectId &&
      createdItem.id
    ) {
      try {
        await this.addRecommendedHistoryChartBarColorRules({
          projectId: createdItem.projectId,
          statusPageId: createdItem.id,
        });
      } catch (error) {
        logger.error(
          `Error adding the recommended bar color rules in StatusPageService.onCreateSuccess: ${error}`,
          {
            projectId: createdItem.projectId?.toString(),
            statusPageId: createdItem.id?.toString(),
          } as LogAttributes,
        );
      }
    }

    /*
     * Apply label rules first so rule-added labels are persisted before owner
     * rules run. Owner rules re-fetch labels from the DB, so this lets owner
     * rules key on rule-added labels.
     */
    if (createdItem.projectId && createdItem.id) {
      Promise.resolve()
        .then(async () => {
          await StatusPageLabelRuleEngineService.applyRulesToStatusPage(
            createdItem,
          );
        })
        .then(async () => {
          await StatusPageOwnerRuleEngineService.applyRulesToStatusPage(
            createdItem,
          );
        })
        .catch((error: Error) => {
          logger.error(
            `Error applying status page rules in StatusPageService.onCreateSuccess: ${error}`,
            {
              projectId: createdItem.projectId?.toString(),
              statusPageId: createdItem.id?.toString(),
            } as LogAttributes,
          );
        });
    }

    return createdItem;
  }

  /*
   * The recommended bar color rules (Utils/StatusPage/HistoryChartBarColors),
   * in their order, for a status page that has none yet. Asked for on a
   * create with miscDataProps.addRecommendedBarColorRules: the dashboard and
   * the tool importer always ask; Terraform and scripts declare their own
   * rules, and rules added for them would sit above theirs and win. Made as
   * part of making the page, like its default bar color, so as OneUptime
   * rather than as a creator whose role may not reach the rules.
   */
  @CaptureSpan()
  public async addRecommendedHistoryChartBarColorRules(data: {
    projectId: ObjectID;
    statusPageId: ObjectID;
  }): Promise<Array<StatusPageHistoryChartBarColorRule>> {
    const created: Array<StatusPageHistoryChartBarColorRule> = [];
    let order: number = 1;

    try {
      for (const recommended of RECOMMENDED_HISTORY_CHART_BAR_COLOR_RULES) {
        const rule: StatusPageHistoryChartBarColorRule =
          new StatusPageHistoryChartBarColorRule();
        rule.projectId = data.projectId;
        rule.statusPageId = data.statusPageId;
        rule.uptimePercentGreaterThanOrEqualTo =
          recommended.uptimePercentGreaterThanOrEqualTo;
        rule.barColor = new Color(recommended.barColor.toString());
        rule.order = order++;

        created.push(
          await StatusPageHistoryChartBarColorRuleService.create({
            data: rule,
            props: {
              isRoot: true,
            },
          }),
        );
      }
    } catch (error) {
      /*
       * All of them or none. Some of them would be worse than none: a day
       * the rules made so far do not reach takes the page's default bar
       * color, green on a new page - a day spent down drawn as a good one.
       * With none, a day takes the color of its worst status, as before.
       */
      await this.removeHistoryChartBarColorRules(created);

      throw error;
    }

    return created;
  }

  // Best effort: a rule that cannot be removed is logged.
  private async removeHistoryChartBarColorRules(
    rules: Array<StatusPageHistoryChartBarColorRule>,
  ): Promise<void> {
    for (const rule of rules) {
      if (!rule.id) {
        continue;
      }

      try {
        await StatusPageHistoryChartBarColorRuleService.deleteOneById({
          id: rule.id,
          props: {
            isRoot: true,
          },
        });
      } catch (error) {
        logger.error(
          `Error removing a recommended bar color rule after a failed add: ${error}`,
          {
            projectId: rule.projectId?.toString(),
            statusPageId: rule.statusPageId?.toString(),
          } as LogAttributes,
        );
      }
    }
  }

  @CaptureSpan()
  public async findOwners(statusPageId: ObjectID): Promise<Array<User>> {
    if (!statusPageId) {
      throw new BadDataException("No status page was named.");
    }

    const ownerUsers: Array<StatusPageOwnerUser> =
      await StatusPageOwnerUserService.findBy({
        query: {
          statusPageId: statusPageId,
        },
        select: {
          _id: true,
          projectId: true,
          user: {
            _id: true,
            email: true,
            name: true,
          },
        },
        props: {
          isRoot: true,
        },
        limit: LIMIT_PER_PROJECT,
        skip: 0,
      });

    const ownerTeams: Array<StatusPageOwnerTeam> =
      await StatusPageOwnerTeamService.findBy({
        query: {
          statusPageId: statusPageId,
        },
        select: {
          _id: true,
          projectId: true,
          teamId: true,
        },
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: {
          isRoot: true,
        },
      });

    const users: Array<User> =
      ownerUsers.map((ownerUser: StatusPageOwnerUser) => {
        return ownerUser.user!;
      }) || [];

    if (ownerTeams.length > 0) {
      const teamIds: Array<ObjectID> =
        ownerTeams.map((ownerTeam: StatusPageOwnerTeam) => {
          return ownerTeam.teamId!;
        }) || [];

      const teamUsers: Array<User> =
        await TeamMemberService.getUsersInTeams(teamIds);

      for (const teamUser of teamUsers) {
        //check if the user is already added.
        const isUserAlreadyAdded: User | undefined = users.find(
          (user: User) => {
            return user.id!.toString() === teamUser.id!.toString();
          },
        );

        if (!isUserAlreadyAdded) {
          users.push(teamUser);
        }
      }
    }

    const projectId: ObjectID | undefined =
      ownerUsers[0]?.projectId || ownerTeams[0]?.projectId;

    if (!projectId) {
      return [];
    }

    // Owners who left the project are not notified, nor listed as notified.
    return await TeamMemberService.filterUsersToProjectMembers({
      projectId: projectId,
      users: users,
    });
  }

  @CaptureSpan()
  public async addOwners(
    projectId: ObjectID,
    statusPageId: ObjectID,
    userIds: Array<ObjectID>,
    teamIds: Array<ObjectID>,
    notifyOwners: boolean,
    props: DatabaseCommonInteractionProps,
    /*
     * True for the owners picked in the form that created the resource:
     * written for its creator when their own permissions do not reach the
     * new resource (OwnerRuleAssignment.createOwner).
     */
    onCreatorsBehalf: boolean = false,
  ): Promise<OwnersAdded> {
    /*
     * Owners already on the status page are skipped, not added a second time.
     * Resolves to the owners added, and the ones skipped and why (#9933).
     */
    return await OwnerRuleAssignment.addOwners({
      ownerUserService: StatusPageOwnerUserService,
      ownerTeamService: StatusPageOwnerTeamService,
      resourceIdColumn: "statusPageId",
      resourceId: statusPageId,
      projectId: projectId,
      userIds: userIds,
      teamIds: teamIds,
      isOwnerNotified: !notifyOwners,
      props: props,
      onCreatorsBehalf: onCreatorsBehalf,
    });
  }

  @CaptureSpan()
  public async getStatusPageLinkInDashboard(
    projectId: ObjectID,
    statusPageId: ObjectID,
  ): Promise<URL> {
    if (!projectId) {
      throw new BadDataException(
        "A link to a status page in the Dashboard needs its project.",
      );
    }

    if (!statusPageId) {
      throw new BadDataException(
        "A link to a status page in the Dashboard needs the status page.",
      );
    }

    const dashboardUrl: URL = await DatabaseConfig.getDashboardUrl();

    // Defensive: ensure objects have toString
    const projectIdStr: string = projectId.toString();
    const statusPageIdStr: string = statusPageId.toString();

    return URL.fromString(dashboardUrl.toString()).addRoute(
      `/${projectIdStr}/status-pages/${statusPageIdStr}`,
    );
  }

  @CaptureSpan()
  public async hasReadAccess(data: {
    statusPageId: ObjectID;
    req: ExpressRequest;
  }): Promise<{
    hasReadAccess: boolean;
    isOpenToEveryone?: boolean | undefined;
    error?: NotAuthenticatedException | ForbiddenException | NotFoundException;
  }> {
    const statusPageId: ObjectID = data.statusPageId;
    const req: ExpressRequest = data.req;

    try {
      // The page's rules, kept for a few seconds (getAccessRules).
      const statusPage: StatusPageAccessRules | null =
        await this.getAccessRules(statusPageId);

      /*
       * An archived status page is offline: nobody reads it, signed in or
       * not, and it answers exactly as a page that does not exist would, so
       * a visitor cannot tell an archived page from a missing one. This is
       * the gate every public read goes through (StatusPageAPI's
       * checkHasReadAccess), so one check takes the whole page down.
       */
      if (statusPage?.isArchived) {
        return {
          hasReadAccess: false,
          error: new NotFoundException(STATUS_PAGE_NOT_FOUND_MESSAGE),
        };
      }

      if (statusPage?.ipWhitelist && statusPage.ipWhitelist.length > 0) {
        const ipWhitelist: Array<string> = statusPage.ipWhitelist?.split("\n");

        /*
         * One address, resolved from the trusted end of X-Forwarded-For.
         * Never the raw header: a caller can prepend any address they like to
         * it, so checking the chain rather than a single resolved address let
         * anyone who knew an allowlisted address walk straight in.
         */
        const ipAccessedFrom: string | undefined = resolveClientIp(req);

        if (!ipAccessedFrom) {
          logger.error("IP address not found in request.", {
            statusPageId: statusPageId?.toString(),
          } as LogAttributes);
          return {
            hasReadAccess: false,
            error: new ForbiddenException(
              "Unable to verify IP address for status page access.",
            ),
          };
        }

        const isIPWhitelisted: boolean = IP.isInWhitelist({
          ip: ipAccessedFrom,
          whitelist: ipWhitelist,
        });

        if (!isIPWhitelisted) {
          logger.error(
            `IP address ${ipAccessedFrom} is not whitelisted for status page ${statusPageId.toString()}.`,
            { statusPageId: statusPageId?.toString() } as LogAttributes,
          );

          return {
            hasReadAccess: false,
            error: new ForbiddenException(
              `Your IP address ${ipAccessedFrom} is blocked from accessing this status page.`,
            ),
          };
        }
      }

      if (statusPage && statusPage.isPublicStatusPage) {
        return {
          hasReadAccess: true,
          isOpenToEveryone:
            StatusPageAccessRulesUtil.isOpenToEveryone(statusPage),
        };
      }

      // token decode.
      if (statusPage) {
        try {
          const session: StatusPagePrivateUserSession | null =
            await this.findSignedInSession({
              statusPage: statusPage,
              statusPageId: statusPageId,
              req: req,
              select: ["session._id", "session.additionalInfo"],
            });

          if (session) {
            return {
              hasReadAccess: true,
            };
          }
        } catch (err) {
          logger.error(err, {
            statusPageId: statusPageId?.toString(),
          } as LogAttributes);
        }
      }

      /*
       * Who can see the page is one choice (Types/StatusPage/StatusPageAccess):
       * the password is asked for only on a page that is not public, with the
       * switch on and a password set. A public page returned above, so a page
       * here is private, as the check above read it.
       */
      const shouldEnforceMasterPassword: boolean = Boolean(
        statusPage &&
          isStatusPageMasterPasswordRequired({
            isPublicStatusPage: Boolean(statusPage.isPublicStatusPage),
            enableMasterPassword: statusPage.enableMasterPassword,
            hasMasterPassword: statusPage.hasMasterPassword,
          }),
      );

      if (shouldEnforceMasterPassword) {
        const hasValidMasterPassword: boolean =
          this.hasValidMasterPasswordCookie({
            req,
            statusPageId,
          });

        if (hasValidMasterPassword) {
          return {
            hasReadAccess: true,
          };
        }

        return {
          hasReadAccess: false,
          error: new MasterPasswordRequiredException(
            MASTER_PASSWORD_REQUIRED_MESSAGE,
          ),
        };
      }
    } catch (err) {
      logger.error(err, {
        statusPageId: statusPageId?.toString(),
      } as LogAttributes);
    }

    return {
      hasReadAccess: false,
      error: new NotAuthenticatedException(STATUS_PAGE_SIGN_IN_TO_VIEW_MESSAGE),
    };
  }

  /*
   * A page's rules of who may read it (StatusPageAccessRules): null when
   * there is no such page. Read with one primary-key lookup, and kept for
   * ACCESS_RULES_TTL_MS by the page's project generation while Redis
   * answers (accessRulesCache). They are what the page is; who is asking is
   * decided from them on every request (hasReadAccess).
   */
  @CaptureSpan()
  public async getAccessRules(
    statusPageId: ObjectID,
  ): Promise<StatusPageAccessRules | null> {
    return await Service.accessRulesCache.getOrRead({
      statusPageId: statusPageId,
      readProjectId: (): Promise<ObjectID | null> => {
        return this.getProjectIdOfStatusPage(statusPageId);
      },
      read: async (): Promise<StatusPageAccessRules | null> => {
        const statusPage: StatusPage | null = await this.findOneById({
          id: statusPageId,
          props: {
            isRoot: true,
          },
          select: STATUS_PAGE_ACCESS_RULES_SELECT,
        });

        return statusPage
          ? StatusPageAccessRulesUtil.fromStatusPage(statusPage)
          : null;
      },
    });
  }

  /*
   * The session of the private user signed in to this status page on this
   * request, or null: the page's sign-in cookie, its claims for this page,
   * and the session behind it read live - not revoked, not expired, its
   * private user not deleted, its sign-in still counting under the page's
   * Require SSO to Sign In and Sign Readers Out After
   * (StatusPagePrivateUserSessionService.addSignInRule). One primary-key
   * lookup joined to the private user. Do not cache authorization:
   * revocation and soft deletion must take effect on the next request, even
   * while the access JWT remains unexpired. A login-code session - the
   * moment between an SSO sign-in and the code exchange - is no sign-in.
   */
  private async findSignedInSession(data: {
    // The page as read, or its rules (StatusPageAccessRules).
    statusPage: {
      requireSsoForLogin?: boolean | undefined;
      privateUserSessionLengthInHours?: number | undefined;
    };
    statusPageId: ObjectID;
    req: ExpressRequest;
    select: Array<string>;
  }): Promise<StatusPagePrivateUserSession | null> {
    const statusPageId: ObjectID = data.statusPageId;

    const token: string | undefined = CookieUtil.getCookieFromExpressRequest(
      data.req,
      CookieUtil.getUserTokenKey(statusPageId),
    );

    if (!token) {
      return null;
    }

    const decoded: JSONWebTokenData = JSONWebToken.decode(
      token as string,
      JsonWebTokenPurpose.StatusPageSession,
    );

    if (
      decoded.statusPageId?.toString() !== statusPageId.toString() ||
      !decoded.sessionId ||
      !ObjectID.isValidUUID(decoded.sessionId.toString()) ||
      !decoded.userId ||
      !ObjectID.isValidUUID(decoded.userId.toString())
    ) {
      return null;
    }

    const session: StatusPagePrivateUserSession | null =
      await StatusPagePrivateUserSessionService.addSignInRule(
        StatusPagePrivateUserSessionService.getQueryBuilder("session")
          .select(data.select)
          .innerJoin("session.statusPagePrivateUser", "privateUser")
          .where("session._id = :sessionId", {
            sessionId: decoded.sessionId.toString(),
          })
          .andWhere("session.statusPageId = :statusPageId", {
            statusPageId: statusPageId.toString(),
          })
          .andWhere("session.statusPagePrivateUserId = :userId", {
            userId: decoded.userId.toString(),
          })
          .andWhere("privateUser.statusPageId = :statusPageId")
          .andWhere("privateUser.deletedAt IS NULL")
          .andWhere("session.isRevoked = false")
          .andWhere("session.refreshTokenExpiresAt > :now", {
            now: OneUptimeDate.getCurrentDate(),
          }),
        {
          requiresSso: Boolean(data.statusPage.requireSsoForLogin),
          sessionLengthInHours: data.statusPage.privateUserSessionLengthInHours,
        },
      ).getOne();

    if (
      !session ||
      StatusPagePrivateUserSessionService.isLoginCodeSession(session)
    ) {
      return null;
    }

    return session;
  }

  /*
   * The email address of the private user signed in to this status page on
   * this request, or null when no one is (findSignedInSession). What a page
   * that takes only its private users as subscribers holds a sign-up to
   * (Types/StatusPage/SubscriberRestrictions): the address comes from the
   * private user's own row, never from the token, so a reader renamed or
   * removed since they signed in subscribes no one.
   */
  @CaptureSpan()
  public async getSignedInPrivateUserEmail(data: {
    statusPageId: ObjectID;
    req: ExpressRequest;
  }): Promise<string | null> {
    try {
      const statusPage: StatusPage | null = await this.findOneById({
        id: data.statusPageId,
        props: {
          isRoot: true,
        },
        select: {
          _id: true,
          requireSsoForLogin: true,
          privateUserSessionLengthInHours: true,
        },
      });

      if (!statusPage) {
        return null;
      }

      const session: StatusPagePrivateUserSession | null =
        await this.findSignedInSession({
          statusPage: statusPage,
          statusPageId: data.statusPageId,
          req: data.req,
          select: [
            "session._id",
            "session.additionalInfo",
            "privateUser.email",
          ],
        });

      const email: string = (
        session?.statusPagePrivateUser?.email?.toString() || ""
      ).trim();

      return email || null;
    } catch (err) {
      logger.error(err, {
        statusPageId: data.statusPageId?.toString(),
      } as LogAttributes);

      return null;
    }
  }

  private hasValidMasterPasswordCookie(data: {
    req: ExpressRequest;
    statusPageId: ObjectID;
  }): boolean {
    const token: string | undefined = CookieUtil.getCookieFromExpressRequest(
      data.req,
      CookieUtil.getStatusPageMasterPasswordKey(data.statusPageId),
    );

    if (!token) {
      return false;
    }

    try {
      const payload: JSONObject = JSONWebToken.decodeJsonPayload(token);

      return (
        payload["statusPageId"] === data.statusPageId.toString() &&
        payload["type"] === MASTER_PASSWORD_COOKIE_IDENTIFIER
      );
    } catch (err) {
      logger.error(err, {
        statusPageId: data.statusPageId?.toString(),
      } as LogAttributes);
    }

    return false;
  }

  /**
   * Per-monitor, per-day status durations for this status page's bars.
   *
   * This is what the uptime bars are painted from. It exists because the raw
   * row fetch below is capped at LIMIT_MAX across EVERY monitor on the page,
   * sorted newest-first - a bound that silently destroyed history. Measured
   * on a real page: 254,550 rows matched the window, 10,000 came back, and
   * three flapping monitors held 9,995 of those slots, starving the quiet
   * monitors out entirely. See MonitorStatusTimelineService for the full
   * account and for the traps in the SQL.
   */
  @CaptureSpan()
  public async getUptimeDailyAggregateForStatusPage(data: {
    monitorIds: Array<ObjectID>;
    startDate: Date;
    endDate: Date;
    timezone?: string | undefined;
  }): Promise<UptimeDailyAggregate> {
    return await MonitorStatusTimelineService.getDailyUptimeAggregate({
      monitorIds: data.monitorIds,
      startDate: data.startDate,
      endDate: data.endDate,
      timezone: data.timezone,
    });
  }

  /**
   * Downtime merged over a SET of monitors - a monitor group, a status page
   * group, the whole page: the time at least one of them was in a downtime
   * status, and the time at least one was recorded, both uncapped. What the
   * per-monitor aggregate above cannot say, and what the capped row fetch
   * below said only for the newest few days. See
   * MonitorStatusTimelineService.getMergedDowntimeSeconds.
   */
  @CaptureSpan()
  public async getMergedDowntimeForStatusPage(data: {
    monitorIds: Array<ObjectID>;
    downtimeMonitorStatusIds: Array<ObjectID | string>;
    startDate: Date;
    endDate: Date;
  }): Promise<MergedDowntimeTotals> {
    return await MonitorStatusTimelineService.getMergedDowntimeSeconds({
      monitorIds: data.monitorIds,
      downtimeMonitorStatusIds: data.downtimeMonitorStatusIds,
      startDate: data.startDate,
      endDate: data.endDate,
    });
  }

  /**
   * Each monitor group's day buckets on a status page: how long the GROUP
   * spent in each status each day, the worst status among its monitors at
   * each instant, cut in `timezone` on the same grid as the monitors'
   * buckets. See MonitorStatusTimelineService.getMonitorGroupDailyUptimeAggregate.
   */
  @CaptureSpan()
  public async getMonitorGroupUptimeDailyAggregateForStatusPage(data: {
    monitorGroups: Array<{
      monitorGroupId: ObjectID;
      monitorIds: Array<ObjectID>;
    }>;
    rankedMonitorStatusIds: Array<ObjectID | string>;
    startDate: Date;
    endDate: Date;
    timezone?: string | undefined;
  }): Promise<MonitorGroupUptimeDailyAggregate> {
    return await MonitorStatusTimelineService.getMonitorGroupDailyUptimeAggregate(
      {
        monitorGroups: data.monitorGroups,
        rankedMonitorStatusIds: data.rankedMonitorStatusIds,
        startDate: data.startDate,
        endDate: data.endDate,
        timezone: data.timezone,
      },
    );
  }

  /*
   * The monitor groups a status page's uptime history is cut for: every
   * group whose resource shows its history chart or its uptime, once
   * however many resources name it, with its monitors. A resource that
   * names a monitor as well is that monitor's (StatusPageResourceUptimeUtil
   * measures it so), and adds no group.
   */
  public static getMonitorGroupsForUptimeHistory(data: {
    statusPageResources: Array<StatusPageResource>;
    monitorsInGroup: Dictionary<Array<ObjectID>>;
  }): Array<{ monitorGroupId: ObjectID; monitorIds: Array<ObjectID> }> {
    const monitorGroups: Array<{
      monitorGroupId: ObjectID;
      monitorIds: Array<ObjectID>;
    }> = [];
    const seen: Set<string> = new Set<string>();

    for (const resource of data.statusPageResources) {
      if (
        !resource.monitorGroupId ||
        resource.monitorId ||
        !(resource.showStatusHistoryChart || resource.showUptimePercent)
      ) {
        continue;
      }

      const monitorGroupId: string = resource.monitorGroupId.toString();

      if (seen.has(monitorGroupId)) {
        continue;
      }

      seen.add(monitorGroupId);
      monitorGroups.push({
        monitorGroupId: resource.monitorGroupId,
        monitorIds: data.monitorsInGroup[monitorGroupId] || [],
      });
    }

    return monitorGroups;
  }

  /*
   * One key per distinct set of monitors, whatever order they come in and
   * however often one repeats, for caching a figure that depends only on
   * the set.
   */
  public static getMonitorSetKey(monitorIds: Array<ObjectID>): string {
    return Array.from(
      new Set<string>(
        monitorIds.map((monitorId: ObjectID): string => {
          return monitorId.toString();
        }),
      ),
    )
      .sort()
      .join(",");
  }

  @CaptureSpan()
  public async getMonitorStatusTimelineForStatusPage(data: {
    monitorIds: Array<ObjectID>;
    startDate: Date;
    endDate: Date;
  }): Promise<Array<MonitorStatusTimeline>> {
    const startDate: Date = data.startDate;
    const endDate: Date = data.endDate;

    let monitorStatusTimelines: Array<MonitorStatusTimeline> = [];

    if (data.monitorIds.length > 0) {
      /*
       * Select every row that actually OVERLAPS [startDate, endDate]:
       * it started on or before the window ends, and it either ended on or after the window
       * started or is still open (endsAt IS NULL).
       *
       * This used to be two queries that were concatenated - one keyed on
       * `endsAt BETWEEN startDate AND endDate`, and one on `endsAt IS NULL` with NO date bound
       * at all. That had two bugs. The unbounded open-row query pulled orphaned rows from
       * months (or years) before the window into the report, and the endsAt-only window
       * excluded any event that spanned the ENTIRE window but closed after it, so a total
       * outage could render as a silent 100% uptime.
       *
       * `greaterThanEqualToOrNull` emits `(endsAt >= :date or endsAt IS NULL)` - the inclusive
       * `>=` is deliberate so a row that ends exactly at `startDate` still counts as overlapping.
       * `greaterThanOrNull` would emit a strict `>` and drop that boundary row, so it is NOT
       * interchangeable here.
       *
       * Supported by the (monitorId, startsAt) and (endsAt) indexes.
       */
      monitorStatusTimelines = await MonitorStatusTimelineService.findBy({
        query: {
          monitorId: QueryHelper.any(data.monitorIds),
          startsAt: QueryHelper.lessThanEqualTo(endDate),
          endsAt: QueryHelper.greaterThanEqualToOrNull(startDate),
        },
        select: {
          monitorId: true,
          createdAt: true,
          endsAt: true,
          startsAt: true,
          /*
           * Whether the monitor's monitoring was off for the row: uptime
           * leaves that time out (UptimeUtil.getMonitorEventsForId, issue
           * #6480), and needs it to know which time that is.
           */
          isMonitoringOff: true,
          /*
           * And what paused it, when a pause left the time out rather than
           * monitoring turned off (#11433): the bars say "paused" and why.
           */
          pausedBy: true,
          /*
           * `_id` is selected explicitly because UptimeUtil reads `monitorStatus.id` (a getter
           * over `_id`) to match events against the downtime statuses. It works today only
           * because SelectUtil.sanitizeSelect force injects `_id: true` into every relation
           * select - state that dependency here rather than rely on it implicitly. Note `_id`
           * is the decorated primary column; `id` itself has no TableColumnMetadata.
           */
          monitorStatus: {
            _id: true,
            name: true,
            color: true,
            priority: true,
          } as any,
        },
        sort: {
          startsAt: SortOrder.Descending,
        },
        skip: 0,
        limit: LIMIT_MAX, // This can be optimized.
        props: {
          isRoot: true,
        },
      });

      /*
       * Sort by startsAt and NOT by createdAt. createdAt is generated DB side with now(),
       * while startsAt is generated on the worker pod with moment(). Those are different
       * clocks with measured skew, so ordering by createdAt does not reliably reproduce the
       * real chronological order of the timeline.
       */
      monitorStatusTimelines = monitorStatusTimelines.sort(
        (a: MonitorStatusTimeline, b: MonitorStatusTimeline) => {
          if (!a.startsAt || !b.startsAt) {
            return 0;
          }

          return b.startsAt!.getTime() - a.startsAt!.getTime();
        },
      );
    }

    return monitorStatusTimelines;
  }

  /*
   * Picks the custom domain to use when linking to this status page from
   * subscriber notifications (email/SMS/Slack/Teams/webhooks) and SSO
   * redirects. A domain is usable when any of these holds, in order of
   * preference:
   * 1. `isSslProvisioned` — OneUptime ordered the certificate and confirmed
   *    the domain serves HTTPS.
   * 2. `isCustomCertificate` + `isCnameVerified` — the user uploaded their
   *    own certificate (the SSL provisioning jobs skip these domains, so
   *    `isSslProvisioned` never becomes true for them) and the CNAME check
   *    confirmed the domain actually routes to this instance. CNAME alone
   *    guards against certs uploaded before DNS is pointed.
   * 3. `isCnameVerified`, but only when this instance has no Let's Encrypt
   *    account key — self-hosted installs that terminate TLS at their own
   *    proxy can never provision SSL, so CNAME verification is the
   *    strongest available signal that the domain routes to this instance.
   *    (With Let's Encrypt configured, a verified-but-unprovisioned domain
   *    is just mid-provisioning and will be picked up by rule 1 shortly.)
   * Without rules 2 and 3, such status pages fall back to the installation
   * URL in every subscriber notification
   * (https://github.com/OneUptime/oneuptime/issues/1951).
   */
  @CaptureSpan()
  public async getUsableCustomDomain(
    statusPageId: ObjectID,
  ): Promise<StatusPageDomain | null> {
    const domains: Array<StatusPageDomain> =
      await StatusPageDomainService.findBy({
        query: {
          statusPageId: statusPageId,
        },
        select: {
          fullDomain: true,
          isSslProvisioned: true,
          isCustomCertificate: true,
          isCnameVerified: true,
        },
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: {
          isRoot: true,
          ignoreHooks: true,
        },
      });

    const domainsWithFullDomain: Array<StatusPageDomain> = domains.filter(
      (domain: StatusPageDomain) => {
        return Boolean(domain.fullDomain);
      },
    );

    return (
      domainsWithFullDomain.find((domain: StatusPageDomain) => {
        return domain.isSslProvisioned;
      }) ||
      domainsWithFullDomain.find((domain: StatusPageDomain) => {
        return domain.isCustomCertificate && domain.isCnameVerified;
      }) ||
      (!LetsEncryptAccountKey
        ? domainsWithFullDomain.find((domain: StatusPageDomain) => {
            return domain.isCnameVerified;
          })
        : undefined) ||
      null
    );
  }

  /*
   * SSL-provisioned and custom-certificate domains are known to serve
   * HTTPS. A CNAME-verified-only domain (self-hosted instance behind the
   * user's own proxy) follows the instance protocol instead — CNAME
   * verification can succeed over plain HTTP, so an HTTP-only install
   * gets http:// links that actually work.
   */
  private async getProtocolForCustomDomain(
    domain: StatusPageDomain,
  ): Promise<Protocol> {
    if (domain.isSslProvisioned || domain.isCustomCertificate) {
      return Protocol.HTTPS;
    }

    return DatabaseConfig.getHttpProtocol();
  }

  @CaptureSpan()
  public async getStatusPageURL(statusPageId: ObjectID): Promise<string> {
    const cacheKey: string = statusPageId.toString();
    const cached: string | undefined = this.statusPageUrlCache.get(cacheKey);
    if (cached !== undefined) {
      return cached;
    }

    const domain: StatusPageDomain | null =
      await this.getUsableCustomDomain(statusPageId);

    let statusPageURL: string = "";

    if (domain?.fullDomain) {
      const protocol: Protocol = await this.getProtocolForCustomDomain(domain);
      statusPageURL = `${protocol}${domain.fullDomain}`;
    }

    if (!statusPageURL) {
      const host: Hostname = await DatabaseConfig.getHost();

      const httpProtocol: Protocol = await DatabaseConfig.getHttpProtocol();

      // 'https://local.oneuptime.com/status-page/40092fb5-cc33-4995-b532-b4e49c441c98'
      statusPageURL = new URL(httpProtocol, host)
        .addRoute("/status-page/" + statusPageId.toString())
        .toString();
    }

    this.statusPageUrlCache.set(cacheKey, statusPageURL, 60_000);

    return statusPageURL;
  }

  @CaptureSpan()
  public async getStatusPageFirstURL(statusPageId: ObjectID): Promise<string> {
    const domain: StatusPageDomain | null =
      await this.getUsableCustomDomain(statusPageId);

    if (domain?.fullDomain) {
      const protocol: Protocol = await this.getProtocolForCustomDomain(domain);
      return `${protocol}${domain.fullDomain}`;
    }

    const host: Hostname = await DatabaseConfig.getHost();

    const httpProtocol: Protocol = await DatabaseConfig.getHttpProtocol();

    // 'https://local.oneuptime.com/status-page/40092fb5-cc33-4995-b532-b4e49c441c98'
    return new URL(httpProtocol, host)
      .addRoute("/status-page/" + statusPageId.toString())
      .toString();
  }

  @CaptureSpan()
  protected override async onBeforeUpdate(
    updateBy: UpdateBy<StatusPage>,
  ): Promise<OnUpdate<StatusPage>> {
    await super.onBeforeUpdate(updateBy);

    // is enabling SMS subscribers.

    if (updateBy.data.enableSmsSubscribers) {
      const statusPagesToBeUpdated: Array<StatusPage> =
        await this.findRowsAndHoldUpdateToThem(updateBy, {
          _id: true,
          projectId: true,
        });

      for (const statusPage of statusPagesToBeUpdated) {
        const isSMSEnabled: boolean =
          await ProjectService.isSMSNotificationsEnabled(statusPage.projectId!);

        if (!isSMSEnabled) {
          throw new BadDataException(
            STATUS_PAGE_SMS_SUBSCRIPTIONS_SMS_OFF_MESSAGE,
          );
        }
      }
    }

    const carryForward: StatusPageUpdateCarryForward | null =
      await this.addReportScheduleToUpdate(updateBy);

    return {
      carryForward: carryForward,
      updateBy: updateBy,
    };
  }

  /*
   * The report columns an update has to carry as well, worked out per page
   * from what it holds (StatusPageReportScheduleUtil.getScheduleWrite):
   *
   * - switching reports on - or rescheduling them - without a whole schedule
   *   fills in the missing parts of the default one (every month, on the 1st
   *   at 09:00 in the report timezone), so the dashboard's switch, an API
   *   call or Terraform can switch reports on with nothing else. A schedule
   *   the page holds or the caller sends is kept;
   * - the next send (sendNextReportBy) is worked out again whenever the
   *   schedule changes, reports are switched on, or the report worker moves
   *   it on - calendar-correct and in the report timezone, so "the 1st at
   *   09:00" stays the 1st at 09:00;
   * - switching reports off needs, and adds, nothing.
   *
   * An update of one page - every update through the API or the dashboard -
   * carries its columns in the same write. One that matched several pages
   * needing different values (a workflow updating many) writes each page's
   * after the update (onUpdateSuccess), as one write cannot hold them all.
   */
  private async addReportScheduleToUpdate(
    updateBy: UpdateBy<StatusPage>,
  ): Promise<StatusPageUpdateCarryForward | null> {
    const write: StatusPageReportScheduleColumns = getReportScheduleColumns(
      updateBy.data as Record<string, unknown>,
    );

    if (!StatusPageReportScheduleUtil.isReportWrite(write)) {
      return null;
    }

    const problem: string | null =
      StatusPageReportScheduleUtil.getWriteProblem(write);

    if (problem) {
      throw new BadDataException(problem);
    }

    const statusPages: Array<StatusPage> =
      await this.findRowsAndHoldUpdateToThem(updateBy, {
        _id: true,
        isReportEnabled: true,
        reportStartDateTime: true,
        reportRecurringInterval: true,
        reportTimezone: true,
      });

    const now: Date = OneUptimeDate.getCurrentDate();

    const writes: Array<ReportScheduleWriteForPage> = statusPages.map(
      (statusPage: StatusPage): ReportScheduleWriteForPage => {
        return {
          statusPageId: statusPage.id!,
          write: StatusPageReportScheduleUtil.getScheduleWrite({
            write: write,
            stored: getReportScheduleColumns(statusPage),
            now: now,
          }),
        };
      },
    );

    const first: ReportScheduleWriteForPage | undefined = writes[0];

    if (!first) {
      return null;
    }

    const isSameForEveryPage: boolean = writes.every(
      (entry: ReportScheduleWriteForPage): boolean => {
        return isSameReportScheduleWrite(entry.write, first.write);
      },
    );

    if (isSameForEveryPage) {
      applyReportScheduleWrite(
        updateBy.data as Record<string, unknown>,
        first.write,
      );
      return null;
    }

    return {
      reportScheduleWrites: writes.filter(
        (entry: ReportScheduleWriteForPage): boolean => {
          return !isEmptyReportScheduleWrite(entry.write);
        },
      ),
    };
  }

  @CaptureSpan()
  protected override async onUpdateSuccess(
    onUpdate: OnUpdate<StatusPage>,
    updatedItemIds: Array<ObjectID>,
  ): Promise<OnUpdate<StatusPage>> {
    const carryForward: StatusPageUpdateCarryForward | null =
      onUpdate.carryForward as StatusPageUpdateCarryForward | null;

    if (!carryForward?.reportScheduleWrites?.length) {
      return onUpdate;
    }

    const updatedIds: Set<string> = new Set<string>(
      updatedItemIds.map((id: ObjectID): string => {
        return id.toString();
      }),
    );

    /*
     * Each page's own report columns, for an update that matched several
     * pages needing different ones. Only for the pages the update wrote, and
     * without the hooks: the values are worked out already.
     */
    for (const entry of carryForward.reportScheduleWrites) {
      if (!updatedIds.has(entry.statusPageId.toString())) {
        continue;
      }

      const data: Record<string, unknown> = {};
      applyReportScheduleWrite(data, entry.write);

      await this.updateOneById({
        id: entry.statusPageId,
        data: data as PartialEntity<StatusPage>,
        props: {
          isRoot: true,
          ignoreHooks: true,
        },
      });
    }

    return onUpdate;
  }

  /*
   * The window the next report off this status page will cover. Static because
   * the settings screen resolves the very same window from the very same
   * columns to show the user what they are about to schedule.
   */
  public static getReportPeriodForStatusPage(
    statusPage: StatusPage,
    sentAt?: Date | undefined,
  ): StatusPageReportPeriod {
    return StatusPageReportPeriodUtil.getReportPeriod({
      periodType: statusPage.reportPeriodType,
      reportRecurringInterval: statusPage.reportRecurringInterval,
      reportDataInDays: statusPage.reportDataInDays,
      timezone: statusPage.reportTimezone,
      sentAt: sentAt,
    });
  }

  @CaptureSpan()
  public async sendEmailReport(data: {
    statusPageId: ObjectID;
    email?: Email | undefined;
    deadline?: JobDeadline | undefined;
  }): Promise<void> {
    const host: Hostname = await DatabaseConfig.getHost();
    const httpProtocol: Protocol = await DatabaseConfig.getHttpProtocol();

    const statusPages: Array<StatusPage> =
      await StatusPageSubscriberService.getStatusPagesToSendNotification([
        data.statusPageId,
      ]);

    if (statusPages.length === 0) {
      /*
       * getStatusPagesToSendNotification leaves out archived pages and the
       * pages of a blocked project, so a test report sent from the dashboard
       * for one lands here. Say why, rather than "not found" for a page the
       * sender is looking at - the block first, which unarchiving would not
       * lift.
       */
      if (
        await BlockedProjectStatusPages.isStatusPageOfBlockedProject(
          data.statusPageId,
        )
      ) {
        throw new BadDataException(
          STATUS_PAGE_OF_BLOCKED_PROJECT_SENDS_NOTHING_MESSAGE,
        );
      }

      if (await this.isStatusPageArchived(data.statusPageId)) {
        throw new BadDataException(STATUS_PAGE_ARCHIVED_SENDS_NOTHING_MESSAGE);
      }

      throw new BadDataException(STATUS_PAGE_GONE_MESSAGE);
    }

    const statuspage: StatusPage = statusPages[0]!;

    if (!statuspage.id) {
      throw new BadDataException(STATUS_PAGE_GONE_MESSAGE);
    }

    const statusPageURL: string = await this.getStatusPageURL(statuspage.id);
    const statusPageName: string =
      statuspage.pageTitle || statuspage.name || "Status Page";

    const reportPeriod: StatusPageReportPeriod =
      Service.getReportPeriodForStatusPage(statuspage);

    const report: StatusPageReport = await this.getReportByStatusPage({
      statusPageId: statuspage.id!,
      reportPeriod: reportPeriod,
    });

    /*
     * The report in each language it goes out in, each written once: its
     * period, dates, percentages and durations (StatusPageReportText), in
     * the same language as the email's own words. English is the report as
     * it was built.
     */
    const reportsByLanguage: Map<string, StatusPageReport> = new Map<
      string,
      StatusPageReport
    >();

    const getReportInLanguage: (language: string) => StatusPageReport = (
      language: string,
    ): StatusPageReport => {
      let written: StatusPageReport | undefined =
        reportsByLanguage.get(language);

      if (!written) {
        written = writeInLanguage(
          language,
          (translator: Translator): StatusPageReport => {
            return StatusPageReportText.writeReportInLanguage({
              report: report,
              period: reportPeriod,
              translator: translator,
            });
          },
        );

        reportsByLanguage.set(language, written);
      }

      return written;
    };

    /*
     * The language every subscriber without one of their own reads
     * (SubscriberLanguage): a test report and a custom template's values
     * are written in it.
     */
    const pageLanguage: string =
      SubscriberLanguage.getStatusPageLanguage(statuspage);

    /*
     * Look up a custom report email template for this status page (if any).
     * When present (and a custom SMTP is configured, mirroring the gating used
     * for other subscriber notifications), the subscriber receives the custom
     * template instead of the built-in StatusPageSubscriberReport.hbs. The
     * custom body is rendered through Handlebars on the notification side
     * (templateType omitted => MailService compiles the body string with the
     * same `report` vars, helpers and partials), so it supports loops/
     * conditionals such as {{#each report.resources}}.
     */
    const customReportEmailTemplate: StatusPageSubscriberNotificationTemplate | null =
      await StatusPageSubscriberNotificationTemplateService.getTemplateForStatusPage(
        {
          statusPageId: statuspage.id!,
          eventType: StatusPageSubscriberNotificationEventType.SubscriberReport,
          notificationMethod: StatusPageSubscriberNotificationMethod.Email,
        },
      );

    type SendEmailFunction = (
      email: Email,
      unsubscribeUrl: URL | null,
      language: string,
    ) => Promise<void>;

    /*
     * One report email, in `language`: the built-in email's words and the
     * report's figures (the email's language, EmailLanguage.ts), and
     * OneUptime's subject.
     */
    const sendEmail: SendEmailFunction = async (
      email: Email,
      unsubscribeUrl: URL | null,
      language: string,
    ): Promise<void> => {
      /*
       * Use the custom template only when a custom SMTP is configured for the
       * status page, matching the gating used by the other subscriber
       * notifications (e.g. Incident). Custom-authored HTML is then sent from
       * the customer's own mail server rather than the shared servers.
       */
      const useCustomTemplate: boolean = Boolean(
        customReportEmailTemplate?.templateBody && statuspage.smtpConfig,
      );

      const vars: Dictionary<string | JSONObject> = {
        statusPageName: statusPageName,
        subscriberEmailNotificationFooterText:
          Service.getSubscriberEmailFooterText(statuspage),
        statusPageUrl: statusPageURL,
        detailsUrl: statusPageURL,
        hasResources: report.totalResources > 0 ? "true" : "false",
        // Whether anything on the page was measured in the period (#9030).
        hasUptime: report.hasUptime === false ? "false" : "true",
        /*
         * A custom template is the team's own words, written once: the
         * report it is filled with reads in the page's default language,
         * as every custom template's values do. The built-in email is the
         * reader's.
         */
        report: getReportInLanguage(
          useCustomTemplate ? pageLanguage : language,
        ) as any,
        logoUrl: StatusPageEmailLogo.getLogoUrl({
          statusPage: statuspage,
          host: host,
          httpProtocol: httpProtocol,
        }),
        isPublicStatusPage: statuspage.isPublicStatusPage ? "true" : "false",

        unsubscribeUrl: unsubscribeUrl?.toString() || "",
      };

      // OneUptime's subject, in the reader's language: "[Report] <page>".
      const subject: string = writeInLanguage(
        language,
        (translator: Translator): string => {
          return translator.translateTemplate(
            SubscriberEmailText.reportSubject,
            { statusPageName: statusPageName },
          );
        },
      );

      MailService.sendMail(
        useCustomTemplate
          ? {
              toEmail: email,
              // templateType omitted => body is compiled as a Handlebars string.
              body: customReportEmailTemplate!.templateBody!,
              vars: vars,
              // A custom subject is a Handlebars template, like the body.
              subject: customReportEmailTemplate!.emailSubject
                ? customReportEmailTemplate!.emailSubject
                : subject,
              isSubjectLiteral: !customReportEmailTemplate!.emailSubject,
            }
          : {
              toEmail: email,
              templateType: EmailTemplateType.StatusPageSubscriberReport,
              vars: vars,
              subject: subject,
              isSubjectLiteral: true,
              // The template's own words, in the reader's language.
              ...(language !== DEFAULT_READER_LANGUAGE
                ? { language: language }
                : {}),
            },
        {
          mailServer: ProjectSMTPConfigService.toEmailServer(
            statuspage.smtpConfig,
          ),
          projectId: statuspage.projectId,
          statusPageId: statuspage.id!,
        },
      ).catch((err: Error) => {
        logger.error(err, {
          projectId: statuspage.projectId?.toString(),
          statusPageId: statuspage.id?.toString(),
        } as LogAttributes);
      });
    };

    if (data.email) {
      /*
       * Send Test Report: to this address alone, as the page's subscribers
       * without a language of their own get it - in the page's default
       * language.
       */
      await sendEmail(data.email, null, pageLanguage);
      return; // don't notify subscribers when explicitly sending a test email.
    }

    /*
     * A report is a notification: a page that sends its subscribers nothing
     * (Send Notifications to Subscribers off) sends none. A test report,
     * above, still goes to the address the team asked for.
     */
    if (!isSendingSubscriberNotifications(statuspage)) {
      logger.debug(
        `Status page ${statuspage.id.toString()} does not send notifications to its subscribers; no report sent.`,
        { statusPageId: statuspage.id.toString() } as LogAttributes,
      );
      return;
    }

    await SubscriberNotificationFanOut.forEachSubscriberPaginated({
      statusPageId: statuspage.id!,
      deadline: data.deadline,
      logAttributes: {
        projectId: statuspage.projectId?.toString(),
        statusPageId: statuspage.id?.toString(),
      } as LogAttributes,
      handler: async (subscriber: StatusPageSubscriber): Promise<void> => {
        try {
          if (!subscriber._id) {
            return;
          }

          const shouldNotifySubscriber: boolean = !subscriber.isUnsubscribed;

          if (!shouldNotifySubscriber) {
            return;
          }

          if (subscriber.subscriberPhone && !subscriber.subscriberEmail) {
            return; // Can't send Status Page reports to SMS-only subscribers.
          }

          const unsubscribeUrl: string =
            StatusPageSubscriberService.getUnsubscribeLink(
              URL.fromString(statusPageURL),
              subscriber,
            ).toString();

          if (subscriber.subscriberEmail) {
            // In their language: their own, else the page's (SubscriberLanguage).
            await sendEmail(
              subscriber.subscriberEmail,
              URL.fromString(unsubscribeUrl),
              SubscriberLanguage.getLanguage({
                subscriber: subscriber,
                statusPage: statuspage,
              }),
            );
          }
        } catch (err) {
          logger.error(err, {
            projectId: statuspage.projectId?.toString(),
            statusPageId: statuspage.id?.toString(),
          } as LogAttributes);
        }
      },
    });
  }

  @CaptureSpan()
  public async getReportByStatusPage(data: {
    statusPageId: ObjectID;
    /*
     * The exact window to measure. Resolved by StatusPageReportPeriodUtil from
     * the status page's report settings, so a monthly report can cover July
     * rather than "the 30 days ending whenever the cron happened to fire".
     */
    reportPeriod: StatusPageReportPeriod;
  }): Promise<StatusPageReport> {
    const statusPage: StatusPage | null = await this.findOneById({
      id: data.statusPageId,
      props: {
        isRoot: true,
      },
      select: {
        downtimeMonitorStatuses: true,
        // What the incident counts below are scoped by.
        ...INCIDENT_COUNT_STATUS_PAGE_SELECT,
      },
    });

    if (!statusPage) {
      throw new BadDataException(STATUS_PAGE_GONE_MESSAGE);
    }

    const statusPageResources: StatusPageResource[] =
      await this.getStatusPageResources({
        statusPageId: data.statusPageId,
      });

    const startDate: Date = data.reportPeriod.startDate;
    const endDate: Date = data.reportPeriod.endDate;

    /*
     * This window is what every uptime number below has to be measured against.
     * It used to be computed only to fetch the timeline and was then discarded,
     * which let an event that started before the window contribute its whole
     * duration to the downtime total, and made the denominator "first event ->
     * now" instead of the window - so the reported percentage drifted upwards
     * every day.
     */
    const reportWindow: UptimeWindow = {
      startDate: startDate,
      endDate: endDate,
    };

    const periodStrings: Pick<
      StatusPageReport,
      | "reportDates"
      | "reportPeriodName"
      | "reportStartDate"
      | "reportEndDate"
      | "reportTimezone"
    > = {
      reportDates: data.reportPeriod.reportDates,
      reportPeriodName: data.reportPeriod.periodName,
      reportStartDate: OneUptimeDate.getDateAsCustomFormattedStringInTimezone({
        date: startDate,
        format: "MMM D, YYYY",
        timezone: data.reportPeriod.timezone,
      }),
      reportEndDate: OneUptimeDate.getDateAsCustomFormattedStringInTimezone({
        date: endDate,
        format: "MMM D, YYYY",
        timezone: data.reportPeriod.timezone,
      }),
      reportTimezone: data.reportPeriod.timezone,
    };

    // Nothing to measure: no figures, never a 0% uptime (issue #9030).
    if (statusPageResources.length === 0) {
      return {
        ...periodStrings,
        totalResources: 0,
        totalIncidents: 0,
        averageUptimePercent: EMPTY_VALUE_MARK,
        hasUptime: false,
        totalDowntimeInHoursAndMinutes: EMPTY_VALUE_MARK,
        resources: [],
        groups: [],
        ungroupedResources: [],
        rows: [],
        hasGroups: false,
      };
    }

    const incidentCount: number = await this.getIncidentCountOnStatusPage({
      statusPage: statusPage,
      startDate: startDate,
      endDate: endDate,
    });

    const monitors: {
      monitorsOnStatusPage: Array<ObjectID>;
      monitorsInGroup: Dictionary<Array<ObjectID>>;
    } = await this.getMonitorIdsOnStatusPage({
      statusPageId: data.statusPageId,
    });

    /*
     * What a single-monitor resource's uptime and downtime are read from.
     *
     * Every figure in the report used to come from
     * getMonitorStatusTimelineForStatusPage, whose rows arrive under one
     * LIMIT_MAX (10,000) across every monitor on the page, newest first. On a
     * page with a flapping monitor that is the last few days of the window -
     * status.chainflip.io matched 255,733 rows in 60 days - so a figure
     * computed from it covers only those days and overstates uptime:
     * lp.chainflip.io read 99.876% against a true 99.667%. The per-day
     * aggregate has no cap.
     *
     * Asked for single-monitor resources only. A monitor-group resource is
     * down whenever one of its monitors is, and per-monitor sums cannot say
     * when that was - nor can they for the page and group downtime totals -
     * so those are merged by getMergedDowntimeForStatusPage, which has no cap
     * either. Nothing in the report reads the capped rows any more.
     *
     * Days are cut in UTC, never in the report's timezone. The report reads
     * only whole-window totals, and those do not depend on where the cut
     * falls, because every bucket is clipped to the window. The report's
     * timezone (a legacy name such as US/Eastern or GB that rows saved
     * before Types/TimezoneAlias.ts, or an API caller, still hold) is never
     * a reason for the read to fail: the days are worked out with moment's
     * data (UptimeDayGrid) and handed to Postgres as instants, so no zone
     * reaches the database (issue #10039).
     */
    const singleMonitorIds: Dictionary<ObjectID> = {};

    for (const resource of statusPageResources) {
      if (resource.monitorId && !resource.monitorGroupId) {
        singleMonitorIds[resource.monitorId.toString()] = resource.monitorId;
      }
    }

    const uptimeDailyAggregate: UptimeDailyAggregate =
      await this.getUptimeDailyAggregateForStatusPage({
        monitorIds: Object.values(singleMonitorIds),
        startDate: startDate,
        endDate: endDate,
        timezone: DEFAULT_UPTIME_AGGREGATE_TIMEZONE,
      });

    const downtimeMonitorStatusIds: Array<string> = (
      statusPage.downtimeMonitorStatuses || []
    )
      .map((status: MonitorStatus) => {
        return status.id?.toString() || "";
      })
      .filter(Boolean);

    /*
     * Merged downtime by monitor set, shared by the monitor-group resources,
     * the page total and every group below. A monitor group often holds
     * exactly the monitors of the status page group it sits in, so the same
     * set is asked about more than once.
     */
    const mergedDowntimeByMonitorSet: Dictionary<MergedDowntimeTotals> = {};

    const entries: Array<StatusPageReportResourceEntry> = [];

    /*
     * Kept alongside `entries` so a group can roll up the monitors of every
     * resource beneath it without expanding monitor groups a second time.
     */
    const monitorIdsByResourceIndex: Array<Array<ObjectID>> = [];

    // each entry's downtime in seconds, which the rollups below are floored at.
    const downtimeInSecondsByResourceIndex: Array<number> = [];

    for (const resource of statusPageResources) {
      // for each of these resource, calculate uptime percent.

      let monitorIdsForThisResource: Array<ObjectID> = [];

      if (resource.monitorId) {
        monitorIdsForThisResource.push(resource.monitorId);
      }

      if (resource.monitorGroupId) {
        const groupId: string = resource.monitorGroupId.toString();
        monitorIdsForThisResource = monitorIdsForThisResource.concat(
          monitors.monitorsInGroup[groupId] || [],
        );
      }

      const precision: UptimePrecision =
        resource.uptimePercentPrecision || UptimePrecision.TWO_DECIMAL;

      let uptimePercent: number | null = null;
      let downtimeInSeconds: number = 0;

      if (resource.monitorId && !resource.monitorGroupId) {
        const buckets: Array<UptimeDayBucket> =
          UptimeDailyAggregateUtil.getBucketsForMonitor(
            uptimeDailyAggregate,
            resource.monitorId,
          );

        // the percentage and the downtime beside it, from the same seconds.
        uptimePercent = UptimeDailyAggregateUtil.getUptimePercent({
          buckets: buckets,
          downtimeMonitorStatusIds: downtimeMonitorStatusIds,
          precision: precision,
        });

        downtimeInSeconds = UptimeDailyAggregateUtil.getTotals({
          buckets: buckets,
          downtimeMonitorStatusIds: downtimeMonitorStatusIds,
        }).downtimeSeconds;
      } else {
        /*
         * A monitor group: down whenever at least one of its monitors is,
         * over the time any of them was recorded.
         */
        const merged: MergedDowntimeTotals =
          await this.getMergedDowntimeForMonitorSet({
            monitorIds: monitorIdsForThisResource,
            downtimeMonitorStatusIds: downtimeMonitorStatusIds,
            reportWindow: reportWindow,
            mergedDowntimeByMonitorSet: mergedDowntimeByMonitorSet,
          });

        uptimePercent = UptimeUtil.calculateUptimePercentOfCoveredSeconds({
          coveredSeconds: merged.coveredSeconds,
          downtimeSeconds: merged.downtimeSeconds,
          precision: precision,
        });

        downtimeInSeconds = merged.downtimeSeconds;
      }

      /*
       * Nothing measured in the window (issue #9030): a monitor nothing had
       * checked yet - the uptime statements leave out the time before a
       * monitor's first check (#8960) - or one whose monitoring was off the
       * whole time. The live page shows no uptime for it, a dash, and so
       * does the report, downtime and all: it used to print 100% and no
       * downtime, and average that 100% into its group and the page.
       */
      const isMeasured: boolean = uptimePercent !== null;

      entries.push({
        statusPageResource: resource,
        reportItem: {
          resourceName: resource.displayName || "",
          totalIncidentCount: await this.getIncidentCountByMonitorIds({
            statusPage: statusPage,
            monitorIds: monitorIdsForThisResource,
            startDate: startDate,
            endDate: endDate,
          }),
          uptimePercent: uptimePercent,
          uptimePercentAsString: isMeasured
            ? `${uptimePercent}%`
            : EMPTY_VALUE_MARK,
          downtimeInHoursAndMinutes: isMeasured
            ? this.getDowntimeInHoursAndMinutes(downtimeInSeconds)
            : EMPTY_VALUE_MARK,
          ...(isMeasured
            ? {
                downtimeInMinutes: this.getDowntimeInMinutes(downtimeInSeconds),
              }
            : {}),
        },
      });

      monitorIdsByResourceIndex.push(monitorIdsForThisResource);
      // Nothing measured is no downtime in the rollups above it.
      downtimeInSecondsByResourceIndex.push(isMeasured ? downtimeInSeconds : 0);
    }

    // What the page shows beside such a resource instead of a status.
    await this.writeNotMonitoredTexts({
      entries: entries,
      monitorIdsByResourceIndex: monitorIdsByResourceIndex,
      projectId: statusPage.projectId!,
      windowEnd: endDate,
    });

    // The page's average, of the resources measured: none, no figure.
    const measuredUptimePercents: Array<number> =
      this.getMeasuredUptimePercents(
        entries.map((entry: StatusPageReportResourceEntry) => {
          return entry.reportItem;
        }),
      );

    const hasUptime: boolean = measuredUptimePercents.length > 0;

    const avgUptimePercentString: string = hasUptime
      ? (
          measuredUptimePercents.reduce((acc: number, percent: number) => {
            return acc + percent;
          }, 0) / measuredUptimePercents.length
        ).toFixed(2) + "%"
      : EMPTY_VALUE_MARK;

    // the time at least one monitor on the page was down.
    const pageDowntime: MergedDowntimeTotals =
      await this.getMergedDowntimeForMonitorSet({
        monitorIds: monitors.monitorsOnStatusPage,
        downtimeMonitorStatusIds: downtimeMonitorStatusIds,
        reportWindow: reportWindow,
        mergedDowntimeByMonitorSet: mergedDowntimeByMonitorSet,
      });

    const pageDowntimeInSeconds: number = this.getRolledUpDowntimeInSeconds({
      mergedDowntimeInSeconds: pageDowntime.downtimeSeconds,
      resourceDowntimesInSeconds: downtimeInSecondsByResourceIndex,
    });

    /*
     * The status page arranges its resources into a tree of groups and shows a
     * rolled up number at every level. Recipients of this email usually have no
     * login, so the report has to carry that hierarchy too - see
     * StatusPageReportTreeUtil.
     */
    const statusPageGroups: Array<StatusPageGroup> =
      await this.getStatusPageGroups({
        statusPageId: data.statusPageId,
      });

    const groupMetricsByGroupId: Dictionary<StatusPageReportGroupMetrics> =
      await this.getReportGroupMetrics({
        statusPage: statusPage,
        statusPageGroups: statusPageGroups,
        entries: entries,
        monitorIdsByResourceIndex: monitorIdsByResourceIndex,
        downtimeInSecondsByResourceIndex: downtimeInSecondsByResourceIndex,
        downtimeMonitorStatusIds: downtimeMonitorStatusIds,
        reportWindow: reportWindow,
        mergedDowntimeByMonitorSet: mergedDowntimeByMonitorSet,
      });

    const structure: StatusPageReportStructure = StatusPageReportTreeUtil.build(
      {
        entries: entries,
        statusPageGroups: statusPageGroups,
        groupMetricsByGroupId: groupMetricsByGroupId,
      },
    );

    return {
      ...periodStrings,
      totalResources: statusPageResources.length,
      totalIncidents: incidentCount,
      averageUptimePercent: avgUptimePercentString,
      hasUptime: hasUptime,
      resources: structure.resources,
      groups: structure.groups,
      ungroupedResources: structure.resourcesWithoutGroup,
      rows: structure.rows,
      hasGroups: structure.groups.length > 0,
      // Nothing on the page measured: no downtime figure either.
      totalDowntimeInHoursAndMinutes: hasUptime
        ? this.getDowntimeInHoursAndMinutes(pageDowntimeInSeconds)
        : EMPTY_VALUE_MARK,
      ...(hasUptime
        ? {
            totalDowntimeInMinutes: this.getDowntimeInMinutes(
              pageDowntimeInSeconds,
            ),
          }
        : {}),
    };
  }

  // The uptime of each item something was measured for, in order.
  private getMeasuredUptimePercents(
    items: Array<{ uptimePercent: number | null }>,
  ): Array<number> {
    const percents: Array<number> = [];

    for (const item of items) {
      if (item.uptimePercent !== null) {
        percents.push(item.uptimePercent);
      }
    }

    return percents;
  }

  /*
   * What the report says beside a resource it measured nothing for (issue
   * #9030), as the status page says it of the resource's row: "Not
   * monitored yet" when nothing had checked its monitors by the end of the
   * window - a monitor group none of whose monitors had been checked -
   * and "Not monitored" otherwise, its monitoring having been off. A
   * resource with no monitors says nothing but its dash. The monitors are
   * read only when the report holds such a resource.
   */
  private async writeNotMonitoredTexts(data: {
    entries: Array<StatusPageReportResourceEntry>;
    monitorIdsByResourceIndex: Array<Array<ObjectID>>;
    projectId: ObjectID;
    windowEnd: Date;
  }): Promise<void> {
    const notMeasuredIndexes: Array<number> = [];
    const monitorIds: Dictionary<ObjectID> = {};

    data.entries.forEach(
      (entry: StatusPageReportResourceEntry, index: number): void => {
        if (entry.reportItem.uptimePercent !== null) {
          return;
        }

        notMeasuredIndexes.push(index);

        for (const monitorId of data.monitorIdsByResourceIndex[index] || []) {
          monitorIds[monitorId.toString()] = monitorId;
        }
      },
    );

    if (Object.keys(monitorIds).length === 0) {
      return;
    }

    const notCheckedMonitorIds: Set<string> =
      await MonitorMeasuredFrom.getMonitorIdsNotCheckedBy({
        projectId: data.projectId,
        monitorIds: Object.values(monitorIds),
        at: data.windowEnd,
      });

    for (const index of notMeasuredIndexes) {
      const resourceMonitorIds: Array<ObjectID> =
        data.monitorIdsByResourceIndex[index] || [];

      if (resourceMonitorIds.length === 0) {
        continue;
      }

      data.entries[index]!.reportItem.notMonitoredText =
        resourceMonitorIds.every((monitorId: ObjectID): boolean => {
          return notCheckedMonitorIds.has(monitorId.toString());
        })
          ? StatusPageReportUptimeText.notMonitoredYet
          : StatusPageReportUptimeText.notMonitored;
    }
  }

  /*
   * A set of monitors' merged downtime over the report window, asked of the
   * database once per distinct set however many rollups share it.
   */
  private async getMergedDowntimeForMonitorSet(data: {
    monitorIds: Array<ObjectID>;
    downtimeMonitorStatusIds: Array<string>;
    reportWindow: UptimeWindow;
    mergedDowntimeByMonitorSet: Dictionary<MergedDowntimeTotals>;
  }): Promise<MergedDowntimeTotals> {
    const monitorSetKey: string = Service.getMonitorSetKey(data.monitorIds);

    let merged: MergedDowntimeTotals | undefined =
      data.mergedDowntimeByMonitorSet[monitorSetKey];

    if (!merged) {
      merged = await this.getMergedDowntimeForStatusPage({
        monitorIds: data.monitorIds,
        downtimeMonitorStatusIds: data.downtimeMonitorStatusIds,
        startDate: data.reportWindow.startDate,
        endDate: data.reportWindow.endDate,
      });

      data.mergedDowntimeByMonitorSet[monitorSetKey] = merged;
    }

    return merged;
  }

  /*
   * Downtime merged across several monitors, floored at the largest downtime
   * of any one resource beneath it.
   *
   * Both figures are uncapped now, and a union over several monitors covers
   * each of them, so the merge is at least any resource's own - except where
   * two rows of one monitor overlap each other (a row deleted from the middle
   * of a timeline leaves that, see getRollingUptimeTotals). A single
   * monitor's downtime comes from the day aggregate, which counts such an
   * overlap twice, and the union once. The floor keeps the report from
   * printing a group below one of its own resources when that happens.
   */
  private getRolledUpDowntimeInSeconds(data: {
    mergedDowntimeInSeconds: number;
    resourceDowntimesInSeconds: Array<number>;
  }): number {
    return data.resourceDowntimesInSeconds.reduce(
      (largest: number, downtimeInSeconds: number) => {
        return Math.max(largest, downtimeInSeconds);
      },
      data.mergedDowntimeInSeconds,
    );
  }

  /*
   * Downtime as the report prints it, rounded UP to the minute so any
   * downtime at all shows. Rounded to the millisecond first: the aggregate's
   * seconds are sums of doubles, and 7200.000000001 must still read as two
   * hours rather than two hours and a minute.
   */
  private getDowntimeInHoursAndMinutes(downtimeInSeconds: number): string {
    return OneUptimeDate.convertMinutesToDaysHoursAndMinutes(
      this.getDowntimeInMinutes(downtimeInSeconds),
    );
  }

  /*
   * The minutes getDowntimeInHoursAndMinutes writes, which a report in a
   * subscriber's language writes its own duration from.
   */
  private getDowntimeInMinutes(downtimeInSeconds: number): number {
    const downtimeInMilliseconds: number = Math.round(downtimeInSeconds * 1000);

    return Math.ceil(downtimeInMilliseconds / 60000);
  }

  /*
   * Uptime, downtime and incidents for each group, measured over the group and
   * every group nested under it - the same set of resources the live status page
   * rolls a group's number over.
   */
  @CaptureSpan()
  public async getReportGroupMetrics(data: {
    /*
     * The status page the report is for, which the incident counts are
     * scoped by: loaded with INCIDENT_COUNT_STATUS_PAGE_SELECT.
     */
    statusPage: StatusPage;
    statusPageGroups: Array<StatusPageGroup>;
    entries: Array<StatusPageReportResourceEntry>;
    monitorIdsByResourceIndex: Array<Array<ObjectID>>;
    // each entry's own downtime; the group's is floored at the largest.
    downtimeInSecondsByResourceIndex?: Array<number> | undefined;
    downtimeMonitorStatusIds: Array<string>;
    reportWindow: UptimeWindow;
    // the report's merged downtime by monitor set, when it has one to share.
    mergedDowntimeByMonitorSet?: Dictionary<MergedDowntimeTotals> | undefined;
  }): Promise<Dictionary<StatusPageReportGroupMetrics>> {
    const groupMetricsByGroupId: Dictionary<StatusPageReportGroupMetrics> = {};
    const incidentCountByMonitorSet: Dictionary<number> = {};
    const mergedDowntimeByMonitorSet: Dictionary<MergedDowntimeTotals> =
      data.mergedDowntimeByMonitorSet || {};

    for (const group of data.statusPageGroups) {
      const groupId: string | undefined = group._id?.toString();

      if (!groupId) {
        continue;
      }

      const groupIdsInSubtree: Set<string> = new Set<string>(
        StatusPageGroupTreeUtil.getGroupAndDescendants({
          statusPageGroup: group,
          statusPageGroups: data.statusPageGroups,
        }).map((groupInSubtree: StatusPageGroup) => {
          return groupInSubtree._id?.toString() || "";
        }),
      );

      const uptimePercentsInSubtree: Array<number> = [];
      const downtimesInSecondsInSubtree: Array<number> = [];
      const monitorIdsInSubtree: Dictionary<ObjectID> = {};

      data.entries.forEach(
        (entry: StatusPageReportResourceEntry, index: number) => {
          const resourceGroupId: string | undefined =
            entry.statusPageResource.statusPageGroupId?.toString();

          if (!resourceGroupId || !groupIdsInSubtree.has(resourceGroupId)) {
            return;
          }

          // Only what was measured: the live page's rollup leaves the rest out.
          if (entry.reportItem.uptimePercent !== null) {
            uptimePercentsInSubtree.push(entry.reportItem.uptimePercent);
          }

          downtimesInSecondsInSubtree.push(
            data.downtimeInSecondsByResourceIndex?.[index] || 0,
          );

          for (const monitorId of data.monitorIdsByResourceIndex[index] || []) {
            // de-duplicated: the same monitor can back more than one resource.
            monitorIdsInSubtree[monitorId.toString()] = monitorId;
          }
        },
      );

      const monitorIds: Array<ObjectID> = Object.values(monitorIdsInSubtree);

      /*
       * A chain like Corporate -> Region -> Market -> Unit rolls up the exact
       * same monitors at every level, so the merged downtime and the incident
       * count are cached by the monitor set rather than issuing one identical
       * query per level.
       */
      const monitorSetKey: string = Service.getMonitorSetKey(monitorIds);

      // the time at least one monitor in the subtree was down.
      const downtime: MergedDowntimeTotals =
        await this.getMergedDowntimeForMonitorSet({
          monitorIds: monitorIds,
          downtimeMonitorStatusIds: data.downtimeMonitorStatusIds,
          reportWindow: data.reportWindow,
          mergedDowntimeByMonitorSet: mergedDowntimeByMonitorSet,
        });

      /*
       * Averaging the resources' percentages (rather than recomputing from the
       * merged downtime) is what the live page does, so a group in the email
       * shows the number a reader can compare against the page. A group
       * nothing beneath which was measured - or that holds no resource - has
       * no figure, as on the page (issue #9030): it used to read 0%.
       */
      const uptimePercent: number | null =
        uptimePercentsInSubtree.length > 0
          ? UptimeUtil.calculateAvgUptimePercentage({
              uptimePercentages: uptimePercentsInSubtree,
              precision:
                group.uptimePercentPrecision || UptimePrecision.TWO_DECIMAL,
            })
          : null;

      let totalIncidentCount: number | undefined =
        incidentCountByMonitorSet[monitorSetKey];

      if (totalIncidentCount === undefined) {
        totalIncidentCount =
          monitorIds.length > 0
            ? await this.getIncidentCountByMonitorIds({
                statusPage: data.statusPage,
                monitorIds: monitorIds,
                startDate: data.reportWindow.startDate,
                endDate: data.reportWindow.endDate,
              })
            : 0;

        incidentCountByMonitorSet[monitorSetKey] = totalIncidentCount;
      }

      const rolledUpDowntimeInSeconds: number =
        this.getRolledUpDowntimeInSeconds({
          mergedDowntimeInSeconds: downtime.downtimeSeconds,
          resourceDowntimesInSeconds: downtimesInSecondsInSubtree,
        });

      groupMetricsByGroupId[groupId] =
        uptimePercent === null
          ? {
              uptimePercent: null,
              uptimePercentAsString: EMPTY_VALUE_MARK,
              downtimeInHoursAndMinutes: EMPTY_VALUE_MARK,
              totalIncidentCount: totalIncidentCount,
            }
          : {
              uptimePercent: uptimePercent,
              uptimePercentAsString: `${uptimePercent}%`,
              downtimeInHoursAndMinutes: this.getDowntimeInHoursAndMinutes(
                rolledUpDowntimeInSeconds,
              ),
              downtimeInMinutes: this.getDowntimeInMinutes(
                rolledUpDowntimeInSeconds,
              ),
              totalIncidentCount: totalIncidentCount,
            };
    }

    return groupMetricsByGroupId;
  }

  @CaptureSpan()
  public async getStatusPageGroups(data: {
    statusPageId: ObjectID;
  }): Promise<Array<StatusPageGroup>> {
    return await StatusPageGroupService.findBy({
      query: {
        statusPageId: data.statusPageId,
      },
      select: {
        name: true,
        order: true,
        parentStatusPageGroupId: true,
        uptimePercentPrecision: true,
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
  }

  /*
   * How many incidents the status page shows on these monitors, created in
   * the window: the report's count for a resource, a group or the page.
   *
   * It counts what the page shows, through IncidentStatusPageScope - an
   * incident limited to other status pages is not counted, nor is an
   * unlimited one on a page that only shows incidents limited to it - and
   * only the project's incidents visible on status pages. (Before the scope,
   * this counted every incident on the monitors, hidden ones and all.)
   *
   * The status page must be loaded with INCIDENT_COUNT_STATUS_PAGE_SELECT. It
   * is passed in rather than read here because a report counts once for each
   * resource and group.
   */
  @CaptureSpan()
  public async getIncidentCountByMonitorIds(data: {
    statusPage: StatusPage;
    monitorIds: Array<ObjectID>;
    startDate: Date;
    endDate: Date;
  }): Promise<number> {
    // No monitor, so no incident on one to count.
    if (data.monitorIds.length === 0) {
      return 0;
    }

    if (!data.statusPage.projectId) {
      throw new BadDataException(
        "Cannot count the incidents on a status page without its project.",
      );
    }

    return await IncidentStatusPageScope.countIncidentsForStatusPage({
      statusPage: data.statusPage,
      projectId: data.statusPage.projectId,
      query: {
        monitors: data.monitorIds as any,
        createdAt: QueryHelper.inBetween(data.startDate, data.endDate),
      },
      props: {
        isRoot: true,
      },
    });
  }

  // How many incidents the status page shows, over all of its monitors.
  @CaptureSpan()
  public async getIncidentCountOnStatusPage(data: {
    // Loaded with INCIDENT_COUNT_STATUS_PAGE_SELECT.
    statusPage: StatusPage;
    startDate: Date;
    endDate: Date;
  }): Promise<number> {
    if (!data.statusPage.id) {
      throw new BadDataException(
        "Cannot count the incidents on a status page without its id.",
      );
    }

    const monitorsOnStatusPage: {
      monitorsOnStatusPage: Array<ObjectID>;
      monitorsInGroup: Dictionary<Array<ObjectID>>;
    } = await this.getMonitorIdsOnStatusPage({
      statusPageId: data.statusPage.id,
    });

    return this.getIncidentCountByMonitorIds({
      statusPage: data.statusPage,
      monitorIds: monitorsOnStatusPage.monitorsOnStatusPage,
      startDate: data.startDate,
      endDate: data.endDate,
    });
  }

  @CaptureSpan()
  public async getMonitorIdsOnStatusPage(data: {
    statusPageId: ObjectID;
    /*
     * Pass when the caller has already loaded the page's resources —
     * several public endpoints fetch them right before calling this, and
     * without this parameter the identical StatusPageResource query used to
     * run twice per request.
     */
    statusPageResources?: Array<StatusPageResource> | undefined;
  }): Promise<{
    monitorsOnStatusPage: Array<ObjectID>;
    monitorsInGroup: Dictionary<Array<ObjectID>>;
  }> {
    const statusPageResources: Array<StatusPageResource> =
      data.statusPageResources ||
      (await this.getStatusPageResources({
        statusPageId: data.statusPageId,
      }));

    const monitorGroupIds: Array<ObjectID> = statusPageResources
      .map((resource: StatusPageResource) => {
        return resource.monitorGroupId!;
      })
      .filter((id: ObjectID) => {
        return Boolean(id); // remove nulls
      });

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

    return {
      monitorsOnStatusPage: monitorsOnStatusPage,
      monitorsInGroup: monitorsInGroup,
    };
  }

  @CaptureSpan()
  public async getStatusPageResources(data: {
    statusPageId: ObjectID;
  }): Promise<Array<StatusPageResource>> {
    // get monitors on status page.
    const statusPageResources: Array<StatusPageResource> =
      await StatusPageResourceService.findBy({
        query: {
          statusPageId: data.statusPageId,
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
          monitor: {
            _id: true,
            currentMonitorStatusId: true,
            isArchived: true,
          },
          monitorGroupId: true,
          order: true,
          /*
           * needed so the emailed report rounds to the same precision the status page renders
           * with. Without it `resource.uptimePercentPrecision` is always undefined and the
           * report silently falls back to two decimals.
           */
          uptimePercentPrecision: true,
        },
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: {
          isRoot: true,
        },
      });

    /*
     * An archived monitor is retired and its status frozen, so it is not
     * shown (see FrozenMonitorResources). Everything that works out which
     * monitors are on the page - incidents, maintenance, reports - reads it
     * from here and so skips it too. A monitor whose monitoring is off stays:
     * the page still shows it, as Not monitored, with its incidents and
     * maintenance.
     */
    return FrozenMonitorResources.withoutArchivedMonitors(
      statusPageResources,
    ).sort((a: StatusPageResource, b: StatusPageResource) => {
      return a.order! - b.order!;
    });
  }

  /*
   * The status of each monitor group on the page, by its id: what the
   * embedded badge reads. The status the group has everywhere else
   * (MonitorGroupService.getCurrentStatusesForMonitorGroups, as the page's
   * overview reads it): the WORST status among its monitors that are
   * checked - an archived monitor, or one whose monitoring is off, holds a
   * frozen status (FrozenMonitorResources) - so a group whose monitors all
   * have monitoring off has no entry, and colors nothing. This used to keep
   * the best status instead (the lowest priority number), so a group with
   * one monitor Offline and one Operational colored the badge Operational.
   *
   * monitorGroupResources, when the caller has them, are the groups'
   * members as MonitorGroupService.getMonitorGroupResourcesByGroupIds reads
   * them; without them they are read here.
   */
  @CaptureSpan()
  public async getMonitorGroupCurrentStatuses(data: {
    statusPageResources: Array<StatusPageResource>;
    monitorStatuses: Array<MonitorStatus>;
    monitorGroupResources?: Dictionary<Array<MonitorGroupResource>> | undefined;
  }): Promise<Dictionary<ObjectID>> {
    const monitorGroupCurrentStatuses: Dictionary<ObjectID> = {};

    const monitorGroupIds: Array<ObjectID> = [];
    const seen: Set<string> = new Set<string>();

    for (const resource of data.statusPageResources) {
      const monitorGroupId: string | undefined =
        resource.monitorGroupId?.toString();

      if (!monitorGroupId || seen.has(monitorGroupId)) {
        continue;
      }

      seen.add(monitorGroupId);
      monitorGroupIds.push(resource.monitorGroupId!);
    }

    if (monitorGroupIds.length === 0) {
      return monitorGroupCurrentStatuses;
    }

    /*
     * Batched: this used to issue one MonitorGroupResource query per status
     * page resource (not even per distinct group) on every badge render and
     * subscriber report. One query now serves all groups.
     */
    const resourcesByGroupId: Dictionary<Array<MonitorGroupResource>> =
      data.monitorGroupResources ||
      (await MonitorGroupService.getMonitorGroupResourcesByGroupIds(
        monitorGroupIds,
      ));

    /*
     * Without each group whose monitors are all off, or not monitored yet
     * (issue #8899): the statuses in hand say which a monitor starts in.
     */
    const monitorGroupStatuses: Dictionary<MonitorStatus> =
      FrozenMonitorResources.withoutNotMonitoredMonitorGroups({
        monitorGroupStatuses:
          await MonitorGroupService.getCurrentStatusesForMonitorGroups({
            monitorGroupIds: monitorGroupIds,
            monitorStatuses: data.monitorStatuses,
            monitorGroupResources: resourcesByGroupId,
          }),
        monitorGroupResources: resourcesByGroupId,
        startingStatusIds: FrozenMonitorResources.getStartingStatusIds(
          data.monitorStatuses,
        ),
      });

    for (const monitorGroupId of Object.keys(monitorGroupStatuses)) {
      const statusId: ObjectID | null =
        monitorGroupStatuses[monitorGroupId]?.id || null;

      if (statusId) {
        monitorGroupCurrentStatuses[monitorGroupId] = statusId;
      }
    }

    return monitorGroupCurrentStatuses;
  }

  /*
   * The page's overall status - its banner, its badge, its summary: the
   * worst status among its resources, from the first of monitorStatuses
   * (sorted by priority) up.
   *
   * A resource the page draws as Not monitored decides nothing: one in
   * notMonitoredResourceIds (FrozenMonitorResources.getNotMonitoredResourceIds),
   * and a monitor whose monitoring is off, listed or not. Neither does an
   * archived monitor, nor a monitor group missing from
   * monitorGroupCurrentStatuses. When every resource on the page is Not
   * monitored there is no status to give: null, which the page draws as
   * Not monitored.
   */
  @CaptureSpan()
  public getOverallMonitorStatus(data: {
    statusPageResources: Array<StatusPageResource>;
    monitorStatuses: Array<MonitorStatus>;
    monitorGroupCurrentStatuses: Dictionary<ObjectID>;
    notMonitoredResourceIds?: NotMonitoredResourceIds | undefined;
  }): MonitorStatus | null {
    const notMonitoredResourceIds: NotMonitoredResourceIds =
      data.notMonitoredResourceIds || [];

    const isNotMonitored: (resource: StatusPageResource) => boolean = (
      resource: StatusPageResource,
    ): boolean => {
      return (
        FrozenMonitorResources.isMonitoringOff(resource) ||
        FrozenMonitorResources.isNotMonitored(resource, notMonitoredResourceIds)
      );
    };

    if (
      data.statusPageResources.length > 0 &&
      data.statusPageResources.every(isNotMonitored)
    ) {
      return null;
    }

    let currentStatus: MonitorStatus | null =
      data.monitorStatuses.length > 0 && data.monitorStatuses[0]
        ? data.monitorStatuses[0]
        : null;

    const dict: Dictionary<number> = {};

    for (const resource of data.statusPageResources) {
      if (
        FrozenMonitorResources.isMonitorArchived(resource) ||
        isNotMonitored(resource)
      ) {
        continue;
      }

      if (resource.monitor?.currentMonitorStatusId) {
        if (
          !Object.keys(dict).includes(
            resource.monitor?.currentMonitorStatusId.toString() || "",
          )
        ) {
          dict[resource.monitor?.currentMonitorStatusId?.toString()] = 1;
        } else {
          dict[resource.monitor!.currentMonitorStatusId!.toString()]!++;
        }
      }
    }

    // check status of monitor groups.

    for (const groupId in data.monitorGroupCurrentStatuses) {
      const statusId: ObjectID | undefined =
        data.monitorGroupCurrentStatuses[groupId];

      if (statusId) {
        if (!Object.keys(dict).includes(statusId.toString() || "")) {
          dict[statusId.toString()] = 1;
        } else {
          dict[statusId.toString()]!++;
        }
      }
    }

    for (const monitorStatus of data.monitorStatuses) {
      if (monitorStatus._id && dict[monitorStatus._id]) {
        currentStatus = monitorStatus;
      }
    }

    return currentStatus;
  }
}
export default new Service();
