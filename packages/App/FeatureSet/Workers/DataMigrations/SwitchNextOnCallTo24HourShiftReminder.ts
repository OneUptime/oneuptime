import DataMigrationBase from "./DataMigrationBase";
import Project from "Common/Models/DatabaseModels/Project";
import TeamMember from "Common/Models/DatabaseModels/TeamMember";
import UserNotificationSetting from "Common/Models/DatabaseModels/UserNotificationSetting";
import ProjectService from "Common/Server/Services/ProjectService";
import TeamMemberService from "Common/Server/Services/TeamMemberService";
import UserNotificationSettingService from "Common/Server/Services/UserNotificationSettingService";
import UserOnCallShiftReminderService from "Common/Server/Services/UserOnCallShiftReminderService";
import logger from "Common/Server/Utils/Logger";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import NotificationSettingEventType from "Common/Types/NotificationSetting/NotificationSettingEventType";
import ObjectID from "Common/Types/ObjectID";
import PositiveNumber from "Common/Types/PositiveNumber";

const NON_EMAIL_CHANNELS: ReadonlyArray<keyof UserNotificationSetting> = [
  "alertBySMS",
  "alertByCall",
  "alertByPush",
  "alertByWhatsApp",
  "alertByTelegram",
  "alertBySlack",
  "alertByMicrosoftTeams",
  "alertByMattermost",
  "alertByWebhook",
  "alertByCustomChannel",
];

const ALL_CHANNELS: ReadonlyArray<keyof UserNotificationSetting> = [
  "alertByEmail",
  ...NON_EMAIL_CHANNELS,
];

const SETTING_CHANNEL_SELECT: Record<string, boolean> = {
  _id: true,
  alertByEmail: true,
  alertBySMS: true,
  alertByCall: true,
  alertByPush: true,
  alertByWhatsApp: true,
  alertByTelegram: true,
  alertBySlack: true,
  alertByMicrosoftTeams: true,
  alertByMattermost: true,
  alertByWebhook: true,
  alertByCustomChannel: true,
};

/*
 * Switches existing project members who are still on the untouched old
 * default ("You are up next on-call" email-only, with no shift reminders
 * configured) over to the new default: a 24-hour (1 day) shift reminder
 * before their shift starts, with the immediate handoff "You are up next
 * on-call" email switched off (#11840).
 *
 * Users who already made a choice are never touched:
 *   - already configured one or more UserOnCallShiftReminder lead times;
 *   - already turned off SEND_WHEN_USER_IS_NEXT_ON_CALL_ROSTER;
 *   - customized SEND_WHEN_USER_IS_NEXT_ON_CALL_ROSTER with any non-email
 *     channel (SMS, Call, Push, Slack, Microsoft Teams, etc.);
 *   - explicitly muted SEND_BEFORE_USER_ON_CALL_SHIFT_STARTS (row exists with
 *     every channel off).
 *
 * Idempotent and safe to run twice concurrently: each write is either a
 * count-checked create with unique-violation tolerance or an idempotent
 * boolean update, and one project's or member's error never stops the rest.
 */
export default class SwitchNextOnCallTo24HourShiftReminder extends DataMigrationBase {
  public constructor() {
    super("SwitchNextOnCallTo24HourShiftReminder");
  }

  public static isUntouchedEmailOnlyDefault(
    setting: UserNotificationSetting,
  ): boolean {
    if (!setting.alertByEmail) {
      return false;
    }

    return NON_EMAIL_CHANNELS.every(
      (channel: keyof UserNotificationSetting): boolean => {
        return !setting[channel];
      },
    );
  }

  public static hasAnyChannelEnabled(
    setting: UserNotificationSetting,
  ): boolean {
    return ALL_CHANNELS.some(
      (channel: keyof UserNotificationSetting): boolean => {
        return Boolean(setting[channel]);
      },
    );
  }

  public override async migrate(): Promise<void> {
    const projects: Array<Project> = await ProjectService.findAllBy({
      query: {},
      select: {
        _id: true,
      },
      props: {
        isRoot: true,
      },
    });

    for (const project of projects) {
      const projectId: ObjectID | null = project.id;

      if (!projectId) {
        continue;
      }

      let teamMembers: Array<TeamMember> = [];

      try {
        teamMembers = await TeamMemberService.findBy({
          query: {
            projectId: projectId,
          },
          select: {
            userId: true,
          },
          skip: 0,
          limit: LIMIT_PER_PROJECT,
          props: {
            isRoot: true,
          },
        });
      } catch (err) {
        logger.error(
          `SwitchNextOnCallTo24HourShiftReminder: could not list members of project ${projectId.toString()}: ${err}`,
        );
        continue;
      }

      const seenUserIds: Set<string> = new Set<string>();

      for (const teamMember of teamMembers) {
        const userId: ObjectID | undefined = teamMember.userId;

        if (!userId || seenUserIds.has(userId.toString())) {
          continue;
        }

        seenUserIds.add(userId.toString());

        try {
          await SwitchNextOnCallTo24HourShiftReminder.migrateMember(
            userId,
            projectId,
          );
        } catch (err) {
          logger.error(
            `SwitchNextOnCallTo24HourShiftReminder: failed to migrate user ${userId.toString()} in project ${projectId.toString()}: ${err}`,
          );
        }
      }
    }
  }

  public static async migrateMember(
    userId: ObjectID,
    projectId: ObjectID,
  ): Promise<boolean> {
    const existingReminderCount: PositiveNumber =
      await UserOnCallShiftReminderService.countBy({
        query: {
          projectId: projectId,
          userId: userId,
        },
        props: {
          isRoot: true,
        },
      });

    if (existingReminderCount.toNumber() > 0) {
      return false;
    }

    const nextOnCallSetting: UserNotificationSetting | null =
      await UserNotificationSettingService.findOneBy({
        query: {
          projectId: projectId,
          userId: userId,
          eventType:
            NotificationSettingEventType.SEND_WHEN_USER_IS_NEXT_ON_CALL_ROSTER,
        },
        select: SETTING_CHANNEL_SELECT as never,
        props: {
          isRoot: true,
        },
      });

    if (
      !nextOnCallSetting?.id ||
      !SwitchNextOnCallTo24HourShiftReminder.isUntouchedEmailOnlyDefault(
        nextOnCallSetting,
      )
    ) {
      return false;
    }

    const beforeShiftSetting: UserNotificationSetting | null =
      await UserNotificationSettingService.findOneBy({
        query: {
          projectId: projectId,
          userId: userId,
          eventType:
            NotificationSettingEventType.SEND_BEFORE_USER_ON_CALL_SHIFT_STARTS,
        },
        select: SETTING_CHANNEL_SELECT as never,
        props: {
          isRoot: true,
        },
      });

    if (
      beforeShiftSetting &&
      !SwitchNextOnCallTo24HourShiftReminder.hasAnyChannelEnabled(
        beforeShiftSetting,
      )
    ) {
      return false;
    }

    if (!beforeShiftSetting) {
      await UserNotificationSettingService.addShiftReminderNotificationSettings(
        userId,
        projectId,
      );
    }

    await UserOnCallShiftReminderService.addDefaultReminderForUser(
      userId,
      projectId,
    );

    await UserNotificationSettingService.updateOneById({
      id: nextOnCallSetting.id,
      data: {
        alertByEmail: false,
      },
      props: {
        isRoot: true,
      },
    });

    return true;
  }

  public override async rollback(): Promise<void> {
    return;
  }
}
