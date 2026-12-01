import CreateBy from "../Types/Database/CreateBy";
import UpdateBy from "../Types/Database/UpdateBy";
import { OnCreate, OnUpdate } from "../Types/Database/Hooks";
import DatabaseService from "./DatabaseService";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import Model, {
  DEFAULT_MINUTES_BEFORE_SHIFT,
  MAX_MINUTES_BEFORE_SHIFT,
  MIN_MINUTES_BEFORE_SHIFT,
} from "../../Models/DatabaseModels/UserOnCallShiftReminder";
import BadDataException from "../../Types/Exception/BadDataException";
import ObjectID from "../../Types/ObjectID";
import PostgresErrorTranslator from "../Utils/Database/PostgresErrorTranslator";
import RelationIdUtil from "../Utils/Database/RelationIdUtil";
import PositiveNumber from "../../Types/PositiveNumber";

/*
 * "Remind me N minutes before my shift" rows.
 *
 * The hooks keep the table honest for the reminder worker: every row has an
 * owner (defaulted to the session user when the client did not send one, so
 * the settings page can post `{ minutesBeforeShift }` and nothing else), a
 * project, and a lead time inside 15 minutes ... 2 weeks. A duplicate lead
 * is answered with a message rather than a unique-violation 500.
 */
// The two names of the reminder's owner, ID column first.
const USER_KEYS: Array<string> = ["userId", "user"];

export class Service extends DatabaseService<Model> {
  public constructor() {
    super(Model);
  }

  @CaptureSpan()
  protected override async onBeforeCreate(
    createBy: CreateBy<Model>,
  ): Promise<OnCreate<Model>> {
    const projectId: ObjectID | undefined =
      createBy.data.projectId || createBy.props.tenantId;

    if (!projectId) {
      throw new BadDataException("projectId is required");
    }

    /*
     * The owner the client sent, under either of its names (the two must
     * agree), or the session user when it sent none - written under the ID
     * column alone, so the duplicate check below and the row agree on whose
     * reminder it is.
     */
    const userId: ObjectID | null =
      RelationIdUtil.readConsistent(
        createBy.data as unknown as Record<string, unknown>,
        USER_KEYS,
        "User",
      ) ||
      createBy.props.userId ||
      null;

    if (!userId) {
      throw new BadDataException("userId is required");
    }

    RelationIdUtil.stamp(
      createBy.data as unknown as Record<string, unknown>,
      USER_KEYS,
      userId,
    );

    createBy.data.projectId = projectId;

    createBy.data.minutesBeforeShift = Service.validateMinutesBeforeShift(
      createBy.data.minutesBeforeShift,
    );

    const duplicates: PositiveNumber = await this.countBy({
      query: {
        projectId: projectId,
        userId: userId,
        minutesBeforeShift: createBy.data.minutesBeforeShift,
      },
      props: {
        isRoot: true,
      },
    });

    if (duplicates.toNumber() > 0) {
      throw new BadDataException(
        `You already have a reminder ${createBy.data.minutesBeforeShift} minutes before your shifts.`,
      );
    }

    return { createBy, carryForward: null };
  }

  @CaptureSpan()
  protected override async onBeforeUpdate(
    updateBy: UpdateBy<Model>,
  ): Promise<OnUpdate<Model>> {
    if (updateBy.data.minutesBeforeShift !== undefined) {
      updateBy.data.minutesBeforeShift = Service.validateMinutesBeforeShift(
        updateBy.data.minutesBeforeShift,
      );
    }

    return { updateBy, carryForward: null };
  }

  /*
   * Seeds the default 24-hour (1 day) reminder when a user joins a project and
   * has no reminders configured there yet (#11840). Idempotent and safe under
   * concurrent calls: leaves existing reminders untouched and ignores a racing
   * duplicate insert. Returns true when a row was created, false otherwise.
   */
  @CaptureSpan()
  public async addDefaultReminderForUser(
    userId: ObjectID,
    projectId: ObjectID,
  ): Promise<boolean> {
    const existingCount: PositiveNumber = await this.countBy({
      query: {
        projectId: projectId,
        userId: userId,
      },
      props: {
        isRoot: true,
      },
    });

    if (existingCount.toNumber() > 0) {
      return false;
    }

    const reminder: Model = new Model();
    reminder.projectId = projectId;
    reminder.userId = userId;
    reminder.minutesBeforeShift = DEFAULT_MINUTES_BEFORE_SHIFT;

    try {
      await this.create({
        data: reminder,
        props: {
          isRoot: true,
        },
      });
      return true;
    } catch (err) {
      if (
        err instanceof BadDataException ||
        PostgresErrorTranslator.isUniqueViolation(err)
      ) {
        return false;
      }

      throw err;
    }
  }

  /*
   * A whole number of minutes between MIN_MINUTES_BEFORE_SHIFT and
   * MAX_MINUTES_BEFORE_SHIFT. Numeric strings are accepted (a form may post
   * one); missing, fractional, negative or out-of-range values are a 400.
   */
  public static validateMinutesBeforeShift(value: unknown): number {
    const parsed: number =
      typeof value === "string" && value.trim() !== ""
        ? Number(value)
        : (value as number);

    if (
      typeof parsed !== "number" ||
      !Number.isInteger(parsed) ||
      parsed < MIN_MINUTES_BEFORE_SHIFT ||
      parsed > MAX_MINUTES_BEFORE_SHIFT
    ) {
      throw new BadDataException(
        `Reminder lead time must be a whole number of minutes between ${MIN_MINUTES_BEFORE_SHIFT} and ${MAX_MINUTES_BEFORE_SHIFT} (two weeks).`,
      );
    }

    return parsed;
  }
}

export default new Service();
