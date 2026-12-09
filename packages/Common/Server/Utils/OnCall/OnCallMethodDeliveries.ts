import SmsLog from "../../../Models/DatabaseModels/SmsLog";
import UserOnCallLogTimeline from "../../../Models/DatabaseModels/UserOnCallLogTimeline";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import { LIMIT_PER_PROJECT } from "../../../Types/Database/LimitMax";
import OneUptimeDate from "../../../Types/Date";
import ObjectID from "../../../Types/ObjectID";
import {
  getOnCallMethodUndelivered,
  isOnCallMethodDeliveryJudged,
  ON_CALL_METHOD_DELIVERY_LOOKBACK_IN_DAYS,
  ON_CALL_METHOD_FAILED_PAGE_COUNT,
  ON_CALL_METHOD_PAGE_SENT_STATUSES,
  OnCallMethodPage,
  OnCallMethodUndelivered,
} from "../../../Types/OnCallDutyPolicy/OnCallMethodDelivery";
import {
  ReadinessMethod,
  ReadinessMethodType,
} from "../../../Types/OnCallDutyPolicy/OnCallReadiness";
import { readProviderDeliveryStatusMessage } from "../../../Types/OnCallDutyPolicy/OnCallSentLine";
import { isOnCallNotificationNotDelivered } from "../../../Types/OnCallDutyPolicy/OnCallUndeliveredLevel";
import SmsLogService from "../../Services/SmsLogService";
import UserOnCallLogTimelineService from "../../Services/UserOnCallLogTimelineService";
import QueryHelper from "../../Types/Database/QueryHelper";
import logger from "../Logger";
import CaptureSpan from "../Telemetry/CaptureSpan";

/*
 * WHICH OF A PROJECT'S RESPONDERS' METHODS NO LONGER GET THEIR PAGES
 * (#12946), as on-call readiness reads it: the rule is in
 * Types/OnCallDutyPolicy/OnCallMethodDelivery.
 *
 * Bounded, as readiness's every read is: one read per channel judged, over
 * every responder's methods of it at once - the pages sent to them in the
 * last 30 days, the latest first, at most LIMIT_PER_PROJECT - and one more
 * read, only when some method's last 3 pages all failed as they were sent,
 * of the codes their SMS logs kept. A read cut short at its limit still
 * holds every page newer than the oldest it read, so a method with 3 pages
 * in it is judged on its latest 3; one with fewer is not judged.
 *
 * Never throws: a read that fails leaves every method usable, as readiness
 * read them before, and is logged.
 */

// The column of a person's page's notification that names the method of each channel judged.
type MethodColumn = "userSmsId" | "userWhatsAppId" | "userEmailId";

const METHOD_COLUMNS: Readonly<
  Partial<Record<ReadinessMethodType, MethodColumn>>
> = {
  [ReadinessMethodType.SMS]: "userSmsId",
  [ReadinessMethodType.WhatsApp]: "userWhatsAppId",
  // A bounce is written onto the notification of the email's page (#13086).
  [ReadinessMethodType.Email]: "userEmailId",
};

// A page sent to a method, with what it was.
interface SentPage extends OnCallMethodPage {
  notificationId: string;
}

export default class OnCallMethodDeliveries {
  /*
   * The methods among these - the responders' methods of one project -
   * whose last pages were all not delivered, by method id (lower case).
   * Only verified methods are read, and those a page reaches unverified.
   */
  @CaptureSpan()
  public static async readUndelivered(data: {
    projectId: ObjectID;
    methods: Array<ReadinessMethod>;
  }): Promise<Map<string, OnCallMethodUndelivered>> {
    const undelivered: Map<string, OnCallMethodUndelivered> = new Map();

    try {
      // A length of time, the same on every server's clock (DaysAsLengthsOfTimeGuard).
      const since: Date = OneUptimeDate.addRemoveDurationInDays(
        OneUptimeDate.getCurrentDate(),
        -ON_CALL_METHOD_DELIVERY_LOOKBACK_IN_DAYS,
      );

      for (const methodType of Object.keys(
        METHOD_COLUMNS,
      ) as Array<ReadinessMethodType>) {
        const methodIds: Array<string> = this.getMethodIds({
          methods: data.methods,
          methodType: methodType,
        });

        if (methodIds.length === 0) {
          continue;
        }

        const pagesByMethodId: Map<
          string,
          Array<SentPage>
        > = await this.readLastPages({
          projectId: data.projectId,
          methodType: methodType,
          methodIds: methodIds,
          since: since,
        });

        if (methodType === ReadinessMethodType.SMS) {
          await this.readSendErrorCodes({
            projectId: data.projectId,
            pagesByMethodId: pagesByMethodId,
          });
        }

        for (const [methodId, pages] of pagesByMethodId) {
          const result: OnCallMethodUndelivered | null =
            getOnCallMethodUndelivered({
              methodType: methodType,
              pages: pages,
            });

          if (result) {
            undelivered.set(methodId, result);
          }
        }
      }
    } catch (err) {
      logger.error(
        `On-call readiness of project ${data.projectId.toString()}: could not read whether its responders' recent pages were delivered; every method counts as getting them.`,
      );
      logger.error(err as Error);

      return new Map();
    }

    return undelivered;
  }

  // The ids of the methods of a channel a page reaches, lower case, each once.
  private static getMethodIds(data: {
    methods: Array<ReadinessMethod>;
    methodType: ReadinessMethodType;
  }): Array<string> {
    const ids: Set<string> = new Set();

    for (const method of data.methods) {
      if (
        method.methodType === data.methodType &&
        isOnCallMethodDeliveryJudged(method.methodType) &&
        (method.isVerified || method.isUsableUnverified) &&
        method.methodId
      ) {
        ids.add(method.methodId.toString().toLowerCase());
      }
    }

    return Array.from(ids);
  }

  /*
   * The latest pages sent to each of these methods, the latest first - at
   * most 3 each, those that went out.
   */
  private static async readLastPages(data: {
    projectId: ObjectID;
    methodType: ReadinessMethodType;
    methodIds: Array<string>;
    since: Date;
  }): Promise<Map<string, Array<SentPage>>> {
    const column: MethodColumn = METHOD_COLUMNS[data.methodType]!;

    const notifications: Array<UserOnCallLogTimeline> =
      await UserOnCallLogTimelineService.findBy({
        query: {
          projectId: data.projectId,
          [column]: QueryHelper.any(data.methodIds),
          status: QueryHelper.any(
            ON_CALL_METHOD_PAGE_SENT_STATUSES as Array<string>,
          ),
          createdAt: QueryHelper.greaterThanEqualTo(data.since),
        },
        select: {
          _id: true,
          status: true,
          statusMessage: true,
          [column]: true,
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

    const pagesByMethodId: Map<string, Array<SentPage>> = new Map();

    for (const notification of notifications || []) {
      const methodId: string = (notification[column]?.toString() || "")
        .trim()
        .toLowerCase();
      const notificationId: string = notification.id?.toString() || "";

      if (!methodId || !notificationId) {
        continue;
      }

      const pages: Array<SentPage> = pagesByMethodId.get(methodId) || [];

      if (pages.length >= ON_CALL_METHOD_FAILED_PAGE_COUNT) {
        continue;
      }

      pages.push({
        notificationId: notificationId,
        status: notification.status,
        statusMessage: notification.statusMessage,
      });
      pagesByMethodId.set(methodId, pages);
    }

    return pagesByMethodId;
  }

  /*
   * The code Twilio refused each SMS with, from its log, for the methods
   * whose last 3 pages all failed - only those of them the carrier did
   * not report on: a refused send keeps its code on the SMS's log alone.
   */
  private static async readSendErrorCodes(data: {
    projectId: ObjectID;
    pagesByMethodId: Map<string, Array<SentPage>>;
  }): Promise<void> {
    const refusedPages: Map<string, SentPage> = new Map();

    for (const pages of data.pagesByMethodId.values()) {
      const isEveryPageFailed: boolean =
        pages.length >= ON_CALL_METHOD_FAILED_PAGE_COUNT &&
        pages.every((page: SentPage): boolean => {
          return isOnCallNotificationNotDelivered(page);
        });

      if (!isEveryPageFailed) {
        continue;
      }

      for (const page of pages) {
        if (!readProviderDeliveryStatusMessage(page.statusMessage)) {
          refusedPages.set(page.notificationId.toLowerCase(), page);
        }
      }
    }

    if (refusedPages.size === 0) {
      return;
    }

    const logs: Array<SmsLog> = await SmsLogService.findBy({
      query: {
        projectId: data.projectId,
        userOnCallLogTimelineId: QueryHelper.any(
          Array.from(refusedPages.keys()),
        ),
      },
      select: {
        userOnCallLogTimelineId: true,
        errorCode: true,
      },
      // The latest first: a send tried again keeps its last code.
      sort: {
        createdAt: SortOrder.Descending,
      },
      skip: 0,
      limit: LIMIT_PER_PROJECT,
      props: {
        isRoot: true,
      },
    });

    const seen: Set<string> = new Set();

    for (const log of logs || []) {
      const notificationId: string = (
        log.userOnCallLogTimelineId?.toString() || ""
      ).toLowerCase();
      const page: SentPage | undefined = refusedPages.get(notificationId);

      if (!page || seen.has(notificationId)) {
        continue;
      }

      seen.add(notificationId);
      page.sendErrorCode = log.errorCode || null;
    }
  }
}
