import CreateBy from "../Types/Database/CreateBy";
import DeleteBy from "../Types/Database/DeleteBy";
import { OnCreate, OnDelete, OnUpdate } from "../Types/Database/Hooks";
import UpdateBy from "../Types/Database/UpdateBy";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import logger from "../Utils/Logger";
import HolidayService from "./HolidayService";
import OnCallDutyPolicyScheduleService from "./OnCallDutyPolicyScheduleService";
import ProjectReferencesService from "./ProjectReferencesService";
import Model from "../../Models/DatabaseModels/HolidayCalendar";
import OneUptimeDate from "../../Types/Date";
import BadDataException from "../../Types/Exception/BadDataException";
import ObjectID from "../../Types/ObjectID";
import {
  HOLIDAY_CALENDAR_LIMIT_MESSAGE,
  HOLIDAY_CALENDARS_PER_PROJECT,
} from "../../Types/OnCallDutyPolicy/HolidayCalendar";
import PositiveNumber from "../../Types/PositiveNumber";
import {
  EXTERNAL_CALENDAR_LINK_PROBLEM_MESSAGES,
  ExternalCalendarLinkResult,
  normalizeExternalCalendarLink,
} from "../../Types/ScheduledMaintenance/ExternalCalendar";

/*
 * The project's holiday calendars (HolidayCalendar, #12639).
 *
 *   - At most HOLIDAY_CALENDARS_PER_PROJECT a project; a name is trimmed.
 *   - A calendar may follow an iCalendar (.ics) link. The link is checked
 *     and written the one way OneUptime reads it, as the maintenance
 *     calendar's are (normalizeExternalCalendarLink: webcal:// as https://),
 *     on create and on change alike, and refused with a sentence saying why
 *     when it cannot be one. Its host is kept beside it, readable, and it is
 *     read at the Workers' next run (HolidayCalendarRefresher).
 *   - Changing the link forgets what the old one gave: its holidays, its
 *     status, and when it is next read - the new one is read at once.
 *     Writing an empty link removes it, with its holidays: the calendar
 *     keeps those typed in.
 *   - Deleting a calendar deletes its holidays (ON DELETE CASCADE) and
 *     leaves the layers off on it on every day, and the rules that left it
 *     out of their working hours on every working day (ON DELETE SET NULL).
 *
 * Whenever the holidays a calendar gives change, every schedule with a layer
 * off on it is worked out again (HolidayService.tellCalendarsChanged). The
 * status columns are the Workers' alone: computed, so no request writes
 * them, and the resets above are written as OneUptime once the caller's own
 * update has passed every check.
 */

// What an update carries to onUpdateSuccess: what it did to the link.
interface LinkChange {
  // The new link's host; null when the update leaves the link as it is.
  linkHost: string | null;
  isLinkRemoved: boolean;
}

// What a delete carries to onDeleteSuccess: whom its calendars' holidays reached.
interface CalendarsDeleted {
  scheduleIds: Array<ObjectID>;
  projectId: ObjectID | null;
}

export class Service extends ProjectReferencesService<Model> {
  public constructor() {
    super(Model);
  }

  // The link as stored, or a refusal saying why it cannot be one.
  public static checkLink(value: unknown): { url: string; host: string } {
    const result: ExternalCalendarLinkResult = normalizeExternalCalendarLink(
      typeof value === "string" ? value : "",
    );

    if ("problem" in result) {
      throw new BadDataException(
        EXTERNAL_CALENDAR_LINK_PROBLEM_MESSAGES[result.problem],
      );
    }

    return result;
  }

  // Whether a written link is none at all: the calendar's holidays are typed in.
  public static isNoLink(value: unknown): boolean {
    return (
      value === null ||
      value === undefined ||
      (typeof value === "string" && value.trim() === "")
    );
  }

  @CaptureSpan()
  protected override async onBeforeCreate(
    createBy: CreateBy<Model>,
  ): Promise<OnCreate<Model>> {
    await super.onBeforeCreate(createBy);

    const projectId: ObjectID | undefined =
      createBy.data.projectId || createBy.props.tenantId;

    if (!projectId) {
      throw new BadDataException(
        "A holiday calendar needs a project. Send the project's ID in the request.",
      );
    }

    createBy.data.projectId = projectId;

    const existing: PositiveNumber = await this.countBy({
      query: {
        projectId: projectId,
      },
      props: {
        isRoot: true,
      },
    });

    if (existing.toNumber() >= HOLIDAY_CALENDARS_PER_PROJECT) {
      throw new BadDataException(HOLIDAY_CALENDAR_LIMIT_MESSAGE);
    }

    if (typeof createBy.data.name === "string") {
      createBy.data.name = createBy.data.name.trim();
    }

    if (Service.isNoLink(createBy.data.calendarUrl)) {
      delete (createBy.data as unknown as Record<string, unknown>)[
        "calendarUrl"
      ];
    } else {
      const link: { url: string; host: string } = Service.checkLink(
        createBy.data.calendarUrl,
      );

      createBy.data.calendarUrl = link.url;
      // Computed: written by OneUptime, never by the request.
      createBy.data.calendarHost = link.host;
      // Read at the next run of the Workers' job.
      createBy.data.nextReadAt = OneUptimeDate.getCurrentDate();
    }

    return { createBy, carryForward: null };
  }

  @CaptureSpan()
  protected override async onBeforeUpdate(
    updateBy: UpdateBy<Model>,
  ): Promise<OnUpdate<Model>> {
    await super.onBeforeUpdate(updateBy);

    const change: LinkChange = { linkHost: null, isLinkRemoved: false };

    if (updateBy.data.calendarUrl !== undefined) {
      if (Service.isNoLink(updateBy.data.calendarUrl)) {
        updateBy.data.calendarUrl = null as unknown as string;
        change.isLinkRemoved = true;
      } else {
        const link: { url: string; host: string } = Service.checkLink(
          updateBy.data.calendarUrl,
        );

        updateBy.data.calendarUrl = link.url;
        change.linkHost = link.host;
      }
    }

    if (typeof updateBy.data.name === "string") {
      updateBy.data.name = updateBy.data.name.trim();
    }

    return { updateBy, carryForward: change };
  }

  @CaptureSpan()
  protected override async onUpdateSuccess(
    onUpdate: OnUpdate<Model>,
    updatedItemIds: Array<ObjectID>,
  ): Promise<OnUpdate<Model>> {
    const change: LinkChange | null =
      (onUpdate.carryForward as LinkChange | null) || null;

    if (!change || (change.linkHost === null && !change.isLinkRemoved)) {
      return onUpdate;
    }

    for (const id of updatedItemIds) {
      // Nothing the old link gave still applies.
      await this.updateColumnsByIdWithoutHooks({
        id: id,
        data: {
          calendarHost: change.linkHost as string,
          nextReadAt: (change.linkHost !== null
            ? OneUptimeDate.getCurrentDate()
            : null) as unknown as Date,
          lastReadAt: null as unknown as Date,
          lastReadAttemptAt: null as unknown as Date,
          lastReadError: null as unknown as string,
          lastReadHttpStatus: null as unknown as number,
          contentDigest: null as unknown as string,
        },
      });

      await HolidayService.deleteLinkHolidaysOfCalendar(id);
    }

    await HolidayService.tellCalendarsChanged({
      holidayCalendarIds: updatedItemIds,
      projectId: null,
    });

    return onUpdate;
  }

  @CaptureSpan()
  protected override async onBeforeDelete(
    deleteBy: DeleteBy<Model>,
  ): Promise<OnDelete<Model>> {
    const rows: Array<Model> = await this.findRowsAndHoldDeleteToThem(
      deleteBy,
      {
        _id: true,
        projectId: true,
      },
    );

    const calendarIds: Array<ObjectID> = rows
      .map((row: Model): ObjectID | undefined => {
        return row.id || undefined;
      })
      .filter((id: ObjectID | undefined): id is ObjectID => {
        return Boolean(id);
      });

    /*
     * The schedules off on them, read before the delete leaves their layers
     * on every day: they are worked out again once it is done.
     */
    let scheduleIds: Array<ObjectID> = [];

    if (calendarIds.length > 0) {
      try {
        scheduleIds =
          await OnCallDutyPolicyScheduleService.getScheduleIdsOffOnHolidayCalendars(
            calendarIds,
          );
      } catch (err) {
        logger.error(err);
      }
    }

    const carryForward: CalendarsDeleted = {
      scheduleIds: scheduleIds,
      projectId: rows[0]?.projectId || null,
    };

    return { deleteBy, carryForward: carryForward };
  }

  @CaptureSpan()
  protected override async onDeleteSuccess(
    onDelete: OnDelete<Model>,
    _itemIdsBeforeDelete: Array<ObjectID>,
  ): Promise<OnDelete<Model>> {
    const deleted: CalendarsDeleted | null =
      (onDelete.carryForward as CalendarsDeleted | null) || null;

    if (deleted && deleted.scheduleIds.length > 0) {
      await OnCallDutyPolicyScheduleService.tellHolidaysChanged({
        scheduleIds: deleted.scheduleIds,
        projectId: deleted.projectId,
      });
    }

    return onDelete;
  }

  /*
   * Claims a calendar for a read: moves its next read to `leaseUntil` if it
   * is still `expectedNextReadAt`, so of two readers that race for it - the
   * Workers' job and Read now - exactly one wins.
   */
  @CaptureSpan()
  public async claimForRead(data: {
    id: ObjectID;
    expectedNextReadAt: Date | null;
    leaseUntil: Date;
  }): Promise<boolean> {
    return await this.compareAndSetColumnsByIdWithoutHooks({
      id: data.id,
      data: {
        nextReadAt: data.leaseUntil,
      },
      expectedData: {
        nextReadAt: data.expectedNextReadAt as unknown as Date,
      },
      skipUpdateDateColumn: true,
    });
  }
}

export default new Service();
