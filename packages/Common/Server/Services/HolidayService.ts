import CreateBy from "../Types/Database/CreateBy";
import DeleteBy from "../Types/Database/DeleteBy";
import { OnCreate, OnDelete, OnUpdate } from "../Types/Database/Hooks";
import QueryHelper from "../Types/Database/QueryHelper";
import UpdateBy from "../Types/Database/UpdateBy";
import { OnCallRuleHolidays } from "../Utils/OnCall/OnCallRulePagingHold";
import RelationIdUtil from "../Utils/Database/RelationIdUtil";
import logger from "../Utils/Logger";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import OnCallDutyPolicyScheduleService from "./OnCallDutyPolicyScheduleService";
import ProjectReferencesService from "./ProjectReferencesService";
import Model from "../../Models/DatabaseModels/Holiday";
import SortOrder from "../../Types/BaseDatabase/SortOrder";
import BadDataException from "../../Types/Exception/BadDataException";
import ObjectID from "../../Types/ObjectID";
import HolidayCalendarUtil, {
  HOLIDAY_FROM_LINK_READ_ONLY_MESSAGE,
  HOLIDAY_MAX_NAME_LENGTH,
  HOLIDAY_NAME_MISSING_MESSAGE,
  HOLIDAYS_PER_CALENDAR,
  HOLIDAYS_PER_CALENDAR_LIMIT_MESSAGE,
  HolidayDates,
  NamedHoliday,
} from "../../Types/OnCallDutyPolicy/HolidayCalendar";
import OnCallRuleWhenToPage from "../../Types/OnCallDutyPolicy/OnCallRuleWhenToPage";
import PositiveNumber from "../../Types/PositiveNumber";
import { EntityManager } from "typeorm";

/*
 * The holidays of the project's holiday calendars (Holiday, #12639).
 *
 *   - A holiday's days are written YYYY-MM-DD, its last no earlier than its
 *     first and at most a year after it (HolidayCalendarUtil.getProblem); a
 *     holiday of one day may leave its last day out. Its name is trimmed,
 *     and needed.
 *   - A calendar holds at most HOLIDAYS_PER_CALENDAR holidays typed in, and
 *     as many read from its link.
 *   - Those read from the link are the Workers' (HolidayCalendarRefresher):
 *     each read replaces them all in one transaction
 *     (replaceLinkHolidaysOfCalendar), and no request changes or deletes
 *     one - the calendar the link points at is where they change.
 *   - Who is on call changes with the holidays: after a holiday is added,
 *     changed or deleted, every schedule with a layer off on its calendar is
 *     worked out again and its calendar feeds told
 *     (OnCallDutyPolicyScheduleService.tellHolidaysChanged).
 *
 * The rule engines and the schedules read a calendar's holidays through
 * getHolidaysOfCalendars, as OneUptime.
 */

// Holidays a statement writes at once.
export const HOLIDAY_INSERT_CHUNK_SIZE: number = 500;

// The two names a write can give a holiday's calendar by, the ID column first.
const HOLIDAY_CALENDAR_KEYS: Array<string> = [
  "holidayCalendarId",
  "holidayCalendar",
];

export const DELETE_LINK_HOLIDAYS_OF_CALENDAR_SQL: string = `DELETE FROM "Holiday" WHERE "holidayCalendarId" = $1 AND "isFromCalendarLink" = true`;

export const INSERT_LINK_HOLIDAYS_SQL: string = `INSERT INTO "Holiday" ("projectId", "holidayCalendarId", "name", "startsOn", "endsOn", "isFromCalendarLink", "version") SELECT $1::uuid, $2::uuid, "holiday"."name", "holiday"."startsOn", "holiday"."endsOn", true, 1 FROM unnest($3::text[], $4::text[], $5::text[]) AS "holiday"("name", "startsOn", "endsOn")`;

// What an update of holidays carries to onUpdateSuccess: their calendars.
interface HolidayWriteCarryForward {
  holidayCalendarIds: Array<ObjectID>;
  projectId: ObjectID | null;
}

// Any on-call rule, as far as the holidays it leaves out of its working hours go.
export interface RuleWithHolidayCalendar {
  whenToPage?: OnCallRuleWhenToPage | string | null | undefined;
  workingHoursHolidayCalendarId?: { toString: () => string } | null | undefined;
}

export class Service extends ProjectReferencesService<Model> {
  public constructor() {
    super(Model);
  }

  @CaptureSpan()
  protected override async onBeforeCreate(
    createBy: CreateBy<Model>,
  ): Promise<OnCreate<Model>> {
    await super.onBeforeCreate(createBy);

    createBy.data.name = this.readName(createBy.data.name);

    const startsOn: unknown = this.readDate(createBy.data.startsOn);
    let endsOn: unknown = this.readDate(createBy.data.endsOn);

    if (endsOn === undefined || endsOn === null || endsOn === "") {
      endsOn = startsOn;
    }

    this.checkDays({ startsOn: startsOn, endsOn: endsOn });

    createBy.data.startsOn = startsOn as string;
    createBy.data.endsOn = endsOn as string;

    /*
     * The calendar under either of its names - a form posts the relation,
     * server code the ID column - left in the ID column for the hooks after.
     */
    const calendarId: ObjectID | null = RelationIdUtil.readIntoIdColumn(
      createBy.data as unknown as Record<string, unknown>,
      HOLIDAY_CALENDAR_KEYS,
      "Holiday Calendar",
    );

    if (calendarId) {
      const typedIn: PositiveNumber = await this.countBy({
        query: {
          holidayCalendarId: calendarId,
          isFromCalendarLink: false,
        },
        props: {
          isRoot: true,
        },
      });

      if (typedIn.toNumber() >= HOLIDAYS_PER_CALENDAR) {
        throw new BadDataException(HOLIDAYS_PER_CALENDAR_LIMIT_MESSAGE);
      }
    }

    return { createBy, carryForward: null };
  }

  @CaptureSpan()
  protected override async onCreateSuccess(
    onCreate: OnCreate<Model>,
    createdItem: Model,
  ): Promise<Model> {
    const calendarId: ObjectID | null =
      createdItem.holidayCalendarId ||
      RelationIdUtil.readConsistent(
        onCreate.createBy.data as unknown as Record<string, unknown>,
        HOLIDAY_CALENDAR_KEYS,
        "Holiday Calendar",
      );

    if (calendarId) {
      await this.tellCalendarsChanged({
        holidayCalendarIds: [calendarId],
        projectId:
          createdItem.projectId || onCreate.createBy.data.projectId || null,
      });
    }

    return createdItem;
  }

  @CaptureSpan()
  protected override async onBeforeUpdate(
    updateBy: UpdateBy<Model>,
  ): Promise<OnUpdate<Model>> {
    await super.onBeforeUpdate(updateBy);

    const rows: Array<Model> = await this.findRowsAndHoldUpdateToThem(
      updateBy,
      {
        _id: true,
        projectId: true,
        holidayCalendarId: true,
        startsOn: true,
        endsOn: true,
        isFromCalendarLink: true,
      },
    );

    if (
      !updateBy.props.isRoot &&
      rows.some((row: Model): boolean => {
        return row.isFromCalendarLink === true;
      })
    ) {
      throw new BadDataException(HOLIDAY_FROM_LINK_READ_ONLY_MESSAGE);
    }

    if (updateBy.data.name !== undefined) {
      updateBy.data.name = this.readName(updateBy.data.name);
    }

    const writesStart: boolean = updateBy.data.startsOn !== undefined;
    const writesEnd: boolean = updateBy.data.endsOn !== undefined;

    if (writesStart || writesEnd) {
      const writtenStart: unknown = this.readDate(updateBy.data.startsOn);
      let writtenEnd: unknown = this.readDate(updateBy.data.endsOn);

      if (writesStart) {
        this.checkDays({ startsOn: writtenStart });
      }

      const clearsEnd: boolean =
        writesEnd &&
        (writtenEnd === null || writtenEnd === "" || writtenEnd === undefined);

      if (clearsEnd) {
        // A holiday of one day: its last day is its first.
        if (writesStart) {
          writtenEnd = writtenStart;
        } else {
          const firstDays: Set<string> = new Set<string>(
            rows.map((row: Model): string => {
              return row.startsOn || "";
            }),
          );

          if (firstDays.size > 1) {
            throw new BadDataException(
              "Write each holiday's last day on its own: these holidays start on different days.",
            );
          }

          writtenEnd = rows[0]?.startsOn;
        }
      }

      // Each holiday as the update leaves it.
      for (const row of rows) {
        this.checkDays({
          startsOn: writesStart ? writtenStart : row.startsOn,
          endsOn: writesEnd ? writtenEnd : row.endsOn,
        });
      }

      if (writesStart) {
        updateBy.data.startsOn = writtenStart as string;
      }

      if (writesEnd) {
        updateBy.data.endsOn = writtenEnd as string;
      }
    }

    const carryForward: HolidayWriteCarryForward = {
      holidayCalendarIds: this.getCalendarIdsOf(rows),
      projectId: rows[0]?.projectId || null,
    };

    return { updateBy, carryForward: carryForward };
  }

  @CaptureSpan()
  protected override async onUpdateSuccess(
    onUpdate: OnUpdate<Model>,
    _updatedItemIds: Array<ObjectID>,
  ): Promise<OnUpdate<Model>> {
    const carryForward: HolidayWriteCarryForward | null =
      (onUpdate.carryForward as HolidayWriteCarryForward | null) || null;

    if (carryForward && carryForward.holidayCalendarIds.length > 0) {
      await this.tellCalendarsChanged(carryForward);
    }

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
        holidayCalendarId: true,
        isFromCalendarLink: true,
      },
    );

    if (
      !deleteBy.props.isRoot &&
      rows.some((row: Model): boolean => {
        return row.isFromCalendarLink === true;
      })
    ) {
      throw new BadDataException(HOLIDAY_FROM_LINK_READ_ONLY_MESSAGE);
    }

    const carryForward: HolidayWriteCarryForward = {
      holidayCalendarIds: this.getCalendarIdsOf(rows),
      projectId: rows[0]?.projectId || null,
    };

    return { deleteBy, carryForward: carryForward };
  }

  @CaptureSpan()
  protected override async onDeleteSuccess(
    onDelete: OnDelete<Model>,
    _itemIdsBeforeDelete: Array<ObjectID>,
  ): Promise<OnDelete<Model>> {
    const carryForward: HolidayWriteCarryForward | null =
      (onDelete.carryForward as HolidayWriteCarryForward | null) || null;

    if (carryForward && carryForward.holidayCalendarIds.length > 0) {
      await this.tellCalendarsChanged(carryForward);
    }

    return onDelete;
  }

  /*
   * The holidays of each calendar, by the calendar's id (as it prints):
   * typed in and read from its link alike. A calendar with none - or that
   * does not exist - is not in it. Read as OneUptime.
   */
  @CaptureSpan()
  public async getHolidaysOfCalendars(
    calendarIds: Array<ObjectID>,
  ): Promise<Map<string, Array<HolidayDates>>> {
    const byCalendar: Map<string, Array<HolidayDates>> = new Map<
      string,
      Array<HolidayDates>
    >();

    const ids: Array<ObjectID> = this.dedupe(calendarIds);

    if (ids.length === 0) {
      return byCalendar;
    }

    const holidays: Array<Model> = await this.findAllBy({
      query: {
        holidayCalendarId: QueryHelper.any(ids),
      },
      select: {
        _id: true,
        holidayCalendarId: true,
        startsOn: true,
        endsOn: true,
      },
      sort: {
        _id: SortOrder.Ascending,
      },
      props: {
        isRoot: true,
      },
    });

    for (const holiday of holidays) {
      const calendarId: string | undefined = holiday.holidayCalendarId
        ?.toString()
        .toLowerCase();

      if (!calendarId || !holiday.startsOn) {
        continue;
      }

      const list: Array<HolidayDates> = byCalendar.get(calendarId) || [];

      list.push({
        startsOn: holiday.startsOn,
        endsOn: holiday.endsOn || holiday.startsOn,
      });

      byCalendar.set(calendarId, list);
    }

    return byCalendar;
  }

  /*
   * The holidays the rules leave out of their working hours, by calendar:
   * read only for the rules that page during working hours and name a
   * calendar, and not at all when none does - most projects' rules.
   */
  @CaptureSpan()
  public async getHolidaysOfRules(
    rules: Array<RuleWithHolidayCalendar>,
  ): Promise<OnCallRuleHolidays> {
    const calendarIds: Array<ObjectID> = [];

    for (const rule of rules) {
      if (
        rule.whenToPage !== OnCallRuleWhenToPage.WorkingHours ||
        !rule.workingHoursHolidayCalendarId
      ) {
        continue;
      }

      const id: string = rule.workingHoursHolidayCalendarId.toString();

      if (ObjectID.isValidUUID(id)) {
        calendarIds.push(new ObjectID(id));
      }
    }

    if (calendarIds.length === 0) {
      return new Map<string, Array<HolidayDates>>();
    }

    try {
      return await this.getHolidaysOfCalendars(calendarIds);
    } catch (err) {
      /*
       * A page is never lost for want of its holidays: read none, the rule
       * holds its page for its working hours as if every day were a
       * working day.
       */
      logger.error(err);
      return new Map<string, Array<HolidayDates>>();
    }
  }

  /*
   * Replaces every holiday a calendar's link gave it with `holidays`, in one
   * transaction, so a schedule never reads half of one read and half of the
   * next. The holidays typed in are left as they are.
   */
  @CaptureSpan()
  public async replaceLinkHolidaysOfCalendar(data: {
    projectId: ObjectID;
    calendarId: ObjectID;
    holidays: Array<NamedHoliday>;
  }): Promise<void> {
    await this.executeTransaction(
      async (manager: EntityManager): Promise<void> => {
        await manager.query(DELETE_LINK_HOLIDAYS_OF_CALENDAR_SQL, [
          data.calendarId.toString(),
        ]);

        for (
          let start: number = 0;
          start < data.holidays.length;
          start += HOLIDAY_INSERT_CHUNK_SIZE
        ) {
          const chunk: Array<NamedHoliday> = data.holidays.slice(
            start,
            start + HOLIDAY_INSERT_CHUNK_SIZE,
          );

          await manager.query(INSERT_LINK_HOLIDAYS_SQL, [
            data.projectId.toString(),
            data.calendarId.toString(),
            chunk.map((holiday: NamedHoliday): string => {
              return holiday.name.slice(0, HOLIDAY_MAX_NAME_LENGTH);
            }),
            chunk.map((holiday: NamedHoliday): string => {
              return holiday.startsOn;
            }),
            chunk.map((holiday: NamedHoliday): string => {
              return holiday.endsOn;
            }),
          ]);
        }
      },
    );
  }

  // Forgets every holiday a calendar's link gave it: the link was removed or replaced.
  @CaptureSpan()
  public async deleteLinkHolidaysOfCalendar(
    calendarId: ObjectID,
  ): Promise<void> {
    await this.getRepository().manager.query(
      DELETE_LINK_HOLIDAYS_OF_CALENDAR_SQL,
      [calendarId.toString()],
    );
  }

  /*
   * After the holidays of calendars changed: every schedule with a layer off
   * on one of them is worked out again, and its calendar feeds and reminders
   * told. Never throws - the holidays are written already.
   */
  @CaptureSpan()
  public async tellCalendarsChanged(data: {
    holidayCalendarIds: Array<ObjectID>;
    projectId: ObjectID | null;
  }): Promise<void> {
    try {
      const scheduleIds: Array<ObjectID> =
        await OnCallDutyPolicyScheduleService.getScheduleIdsOffOnHolidayCalendars(
          data.holidayCalendarIds,
        );

      await OnCallDutyPolicyScheduleService.tellHolidaysChanged({
        scheduleIds: scheduleIds,
        projectId: data.projectId,
      });
    } catch (err) {
      logger.error(
        "Error telling the schedules off on holiday calendars that their holidays changed.",
      );
      logger.error(err);
    }
  }

  // A name as it is kept: trimmed, and needed.
  private readName(value: unknown): string {
    const name: string = typeof value === "string" ? value.trim() : "";

    if (!name) {
      throw new BadDataException(HOLIDAY_NAME_MISSING_MESSAGE);
    }

    return name;
  }

  // A day as it is kept: trimmed, when it is text.
  private readDate(value: unknown): unknown {
    return typeof value === "string" ? value.trim() : value;
  }

  private checkDays(data: { startsOn: unknown; endsOn?: unknown }): void {
    const problem: string | null = HolidayCalendarUtil.getProblem(data);

    if (problem) {
      throw new BadDataException(problem);
    }
  }

  private getCalendarIdsOf(rows: Array<Model>): Array<ObjectID> {
    return this.dedupe(
      rows
        .map((row: Model): ObjectID | undefined => {
          return row.holidayCalendarId;
        })
        .filter((id: ObjectID | undefined): id is ObjectID => {
          return Boolean(id);
        }),
    );
  }

  private dedupe(ids: Array<ObjectID>): Array<ObjectID> {
    const seen: Set<string> = new Set<string>();
    const kept: Array<ObjectID> = [];

    for (const id of ids) {
      const key: string = id.toString().toLowerCase();

      if (!seen.has(key)) {
        seen.add(key);
        kept.push(id);
      }
    }

    return kept;
  }
}

export default new Service();
