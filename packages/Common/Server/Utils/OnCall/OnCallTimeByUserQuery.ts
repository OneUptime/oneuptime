import OnCallDutyPolicyTimeLogService from "../../Services/OnCallDutyPolicyTimeLogService";
import UserService from "../../Services/UserService";
import SelectPermission from "../../Types/Database/Permissions/SelectPermission";
import QueryHelper from "../../Types/Database/QueryHelper";
import CaptureSpan from "../Telemetry/CaptureSpan";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import OnCallDutyPolicyTimeLog from "../../../Models/DatabaseModels/OnCallDutyPolicyTimeLog";
import User from "../../../Models/DatabaseModels/User";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import LIMIT_MAX from "../../../Types/Database/LimitMax";
import OneUptimeDate from "../../../Types/Date";
import ObjectID from "../../../Types/ObjectID";
import {
  OnCallMinutesOfUser,
  OnCallTimeByUserEntryJSON,
  OnCallTimeByUserJSON,
  OnCallTimeByUserTally,
} from "../../../Types/OnCallDutyPolicy/OnCallTimeByUser";
import { OnCallTimeRange } from "../../../Types/OnCallDutyPolicy/OnCallTimeInRange";

/*
 * USER ON-CALL TIME: EACH PERSON'S MINUTES ON CALL IN A RANGE, READ AND
 * ADDED UP ON THE SERVER (#12444; see Types/OnCallDutyPolicy/OnCallTimeByUser).
 *
 *   1. The logs are the ones the page read: in the project, started before
 *      the range ends, and ended after it starts or still going on. They
 *      are read with the caller's props, so every rule the page's read was
 *      held to holds here - the table's permissions, the plan it needs, and
 *      the policies an Owned-scoped reader owns (OwnedThrough) - and a log
 *      the caller could not list counts for nothing. Of each, only its
 *      person's id and its times are read, past the last id of the batch
 *      before (forEachBatchByKeyset): no join to the person on every log,
 *      no OFFSET that reads every earlier log again.
 *   2. Each person's minutes are added up as the page added them
 *      (OnCallTimeByUserTally, getMinutesOnCallInRange), with one moment
 *      for "now" for every stint still going on.
 *   3. The people are read last, once each: what the page drew of them,
 *      which its read joined in - name, email and profile picture.
 */
export default class OnCallTimeByUserQuery {
  @CaptureSpan()
  public static async getMinutesByUser(data: {
    projectId: ObjectID;
    range: OnCallTimeRange;
    props: DatabaseCommonInteractionProps;
  }): Promise<OnCallTimeByUserJSON> {
    // The person on each log, which the page's read selected: refused as it was there.
    if (!data.props.isRoot && !data.props.isMasterAdmin) {
      SelectPermission.checkSelectPermission<OnCallDutyPolicyTimeLog>(
        OnCallDutyPolicyTimeLog,
        { user: true },
        data.props,
      );
    }

    const now: Date = OneUptimeDate.getCurrentDate();

    const tally: OnCallTimeByUserTally = new OnCallTimeByUserTally({
      range: data.range,
      now: now,
    });

    await OnCallDutyPolicyTimeLogService.forEachBatchByKeyset({
      query: {
        projectId: data.projectId,
        startsAt: QueryHelper.lessThan(data.range.endsAt),
        endsAt: QueryHelper.greaterThanOrNull(data.range.startsAt),
      },
      select: {
        _id: true,
        userId: true,
        startsAt: true,
        endsAt: true,
      },
      props: data.props,
      batchSize: LIMIT_MAX,
      onBatch: (logs: Array<OnCallDutyPolicyTimeLog>): void => {
        for (const log of logs) {
          tally.add({
            id: log.id?.toString() || "",
            userId: log.userId?.toString(),
            startsAt: log.startsAt,
            endsAt: log.endsAt,
          });
        }
      },
    });

    const minutesByUser: Array<OnCallMinutesOfUser> = tally.getMinutesByUser();

    const users: Map<string, User> = await OnCallTimeByUserQuery.readUsers(
      minutesByUser.map((entry: OnCallMinutesOfUser): string => {
        return entry.userId;
      }),
    );

    const entries: Array<OnCallTimeByUserEntryJSON> = [];

    for (const entry of minutesByUser) {
      const user: User | undefined = users.get(entry.userId);

      // A log whose person is gone named nobody on the page either.
      if (!user) {
        continue;
      }

      entries.push({
        userId: entry.userId,
        minutes: entry.minutes,
        user: BaseModel.toJSON(user, User),
      });
    }

    return { users: entries };
  }

  /*
   * The people the caller's logs name, read as OneUptime by the ids that
   * read returned, with the columns of a User that a join from a log reads
   * (canReadOnRelationQuery): what the page's read joined in for the same
   * people, and nothing more.
   */
  private static async readUsers(
    userIds: Array<string>,
  ): Promise<Map<string, User>> {
    const users: Map<string, User> = new Map<string, User>();

    for (let start: number = 0; start < userIds.length; start += LIMIT_MAX) {
      const ids: Array<string> = userIds.slice(start, start + LIMIT_MAX);

      const page: Array<User> = await UserService.findBy({
        query: {
          _id: QueryHelper.any(ids),
        },
        select: {
          _id: true,
          name: true,
          email: true,
          profilePictureId: true,
        },
        skip: 0,
        limit: ids.length,
        props: {
          isRoot: true,
        },
      });

      for (const user of page) {
        if (user.id) {
          users.set(user.id.toString(), user);
        }
      }
    }

    return users;
  }
}
