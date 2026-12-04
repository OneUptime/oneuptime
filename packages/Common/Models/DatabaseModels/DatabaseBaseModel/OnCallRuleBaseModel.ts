import HolidayCalendar from "../HolidayCalendar";
import { ColumnAccessControl } from "../../../Types/BaseDatabase/AccessControl";
import ColumnLength from "../../../Types/Database/ColumnLength";
import ColumnType from "../../../Types/Database/ColumnType";
import TableColumn from "../../../Types/Database/TableColumn";
import TableColumnType from "../../../Types/Database/TableColumnType";
import Dictionary from "../../../Types/Dictionary";
import OnCallPageAs from "../../../Types/OnCallDutyPolicy/OnCallPageAs";
import OnCallRuleWhenToPage from "../../../Types/OnCallDutyPolicy/OnCallRuleWhenToPage";
import RestrictionTimes from "../../../Types/OnCallDutyPolicy/RestrictionTimes";
import ObjectID from "../../../Types/ObjectID";
import Timezone from "../../../Types/Timezone";
import { Column, JoinColumn, ManyToOne } from "typeorm";
import RuleBaseModel from "./RuleBaseModel";

/*
 * What every on-call rule - an alert's, an incident's, an alert episode's
 * and an incident episode's - says about WHEN its policies page
 * (OnCallRuleWhenToPage): right away, as rules always have, or only during
 * working hours, read on the clock of a time zone of the rule's own
 * (WorkingHours). A record that matches the rule outside its hours gets a
 * run that waits, and pages when they begin (OnCallDutyPolicyRunWait).
 *
 * Working hours can leave out the holidays of a holiday calendar
 * (HolidayCalendar, #12639): a holiday is outside them, so a record that
 * matches the rule on Christmas Day is paged about on the first working day
 * after it. Deleting the calendar leaves every day a working day again.
 *
 * An alert or incident rule can instead let OneUptime AI respond first, for
 * at most its hold time (OnCallPolicyAiHold).
 *
 * And what the people its policies page are asked to do (OnCallPageAs):
 * respond, as rules always have, or only be kept informed - paged as
 * observers (OnCallObserverPage), whose answer acknowledges nothing.
 *
 * The columns are the same on the four rules, so they are declared once,
 * here. Like the criteria column, they take the concrete rule's table
 * permissions: whoever may write the rule may say when it pages, and as
 * what.
 */
export default class OnCallRuleBaseModel extends RuleBaseModel {
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(OnCallRuleWhenToPage),
    title: "When to Page",
    description:
      "When the on-call policies of this rule page: Right Away, as soon as a record matches it; Working Hours, only during the working hours of this rule - a record that matches it outside them is paged about when they begin; or After OneUptime AI, for alert and incident rules - when OneUptime AI may fix what the record is about, it responds first, and the policies page only if it has not resolved the record within the hold time.",
    defaultValue: OnCallRuleWhenToPage.RightAway,
    isDefaultValueColumn: true,
    example: OnCallRuleWhenToPage.RightAway,
  })
  @Column({
    nullable: false,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    default: OnCallRuleWhenToPage.RightAway,
  })
  public whenToPage?: OnCallRuleWhenToPage = undefined;

  @TableColumn({
    required: false,
    type: TableColumnType.JSON,
    title: "Working Hours",
    description:
      "When this rule may page, when When to Page is Working Hours: the same daily or weekly windows as an on-call schedule layer's restriction times, read in the time zone of this rule. A weekly window is on the days it names: its startTime and endTime must fall on its startDay and endDay in that zone, or the write is refused with a 400 that names the window; a day left out is filled in from its time.",
  })
  @Column({
    nullable: true,
    type: ColumnType.JSON,
    transformer: RestrictionTimes.getDatabaseTransformer(),
  })
  public workingHours?: RestrictionTimes = undefined;

  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    title: "Working Hours Time Zone",
    description:
      "The IANA time zone the working hours of this rule are in: Europe/London. Written without the working hours, a new zone keeps them on its clock: 09:00 to 17:00 stays 09:00 to 17:00, on the same days.",
    example: "Europe/London",
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public workingHoursTimezone?: Timezone = undefined;

  @TableColumn({
    manyToOneRelationColumn: "workingHoursHolidayCalendarId",
    type: TableColumnType.Entity,
    modelType: HolidayCalendar,
    title: "Holiday Calendar",
    description:
      "The holiday calendar whose holidays are outside the working hours of this rule, when When to Page is Working Hours.",
  })
  @ManyToOne(
    () => {
      return HolidayCalendar;
    },
    {
      eager: false,
      nullable: true,
      onDelete: "SET NULL",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "workingHoursHolidayCalendarId" })
  public workingHoursHolidayCalendar?: HolidayCalendar = undefined;

  @TableColumn({
    required: false,
    type: TableColumnType.ObjectID,
    title: "Holiday Calendar ID",
    description:
      "When When to Page is Working Hours: the ID of a holiday calendar whose holidays are outside the working hours of this rule. A record that matches it on a holiday is paged about when the working hours after the holiday begin. Empty: every day of the working hours is a working day.",
    example: "5f8b9c0d-e1a2-4b3c-8d5e-6f7a8b9c0d1f",
  })
  @Column({
    nullable: true,
    type: ColumnType.ObjectID,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public workingHoursHolidayCalendarId?: ObjectID = undefined;

  /*
   * How long OneUptime AI may hold a page, when When to Page is After
   * OneUptime AI (OnCallPolicyAiHold). Empty is the default, 10 minutes;
   * any value is read within 1 to 30 (getAiHoldTimeInMinutes).
   */
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "OneUptime AI Hold Time In Minutes",
    description:
      "When When to Page is After OneUptime AI: how many minutes OneUptime AI may hold the page while it investigates and fixes (1 to 30). Empty: 10. If OneUptime AI has not resolved the record by then, the policies page as usual.",
    example: 10,
  })
  @Column({
    nullable: true,
    type: ColumnType.Number,
  })
  public aiHoldTimeInMinutes?: number = undefined;

  /*
   * WHAT THE PEOPLE THE RULE'S POLICIES PAGE ARE ASKED TO DO (OnCallPageAs):
   * take the record on, as rules always have, or only be kept informed while
   * somebody else responds (OnCallObserverPage). A record that two rules
   * page the same policy for pages it as responders when either rule does:
   * being asked to respond is never turned into being told.
   */
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(OnCallPageAs),
    title: "Page As",
    description:
      "What the people this rule's on-call policies page are asked to do: Responders take the record on - acknowledging their page acknowledges it and stops every other page about it; Observers are kept informed while somebody else responds - acknowledging their page only says they have seen it, and the record is not acknowledged.",
    defaultValue: OnCallPageAs.Responders,
    isDefaultValueColumn: true,
    example: OnCallPageAs.Responders,
  })
  @Column({
    nullable: false,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    default: OnCallPageAs.Responders,
  })
  public pageAs?: OnCallPageAs = undefined;

  public override getColumnAccessControlForAllColumns(): Dictionary<ColumnAccessControl> {
    const dictionary: Dictionary<ColumnAccessControl> = {
      ...super.getColumnAccessControlForAllColumns(),
    };

    for (const column of [
      "whenToPage",
      "workingHours",
      "workingHoursTimezone",
      "workingHoursHolidayCalendar",
      "workingHoursHolidayCalendarId",
      "aiHoldTimeInMinutes",
      "pageAs",
    ]) {
      dictionary[column] = {
        create: this.createRecordPermissions,
        read: this.readRecordPermissions,
        update: this.updateRecordPermissions,
      };
    }

    return dictionary;
  }
}
