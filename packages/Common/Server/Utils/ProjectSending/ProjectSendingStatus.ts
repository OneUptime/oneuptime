import ProjectCallSMSConfigService from "../../Services/ProjectCallSMSConfigService";
import ProjectService from "../../Services/ProjectService";
import ProjectSmtpConfigService from "../../Services/ProjectSmtpConfigService";
import logger from "../Logger";
import CaptureSpan from "../Telemetry/CaptureSpan";
import ProjectSenderFailingOwnerNotice, {
  ProjectSenderFailingEmail,
} from "./ProjectSenderFailingOwnerNotice";
import ProjectSendingOutcomes, {
  ProjectSenderType,
  ProjectSendingRecord,
} from "./ProjectSendingOutcomes";
import Project from "../../../Models/DatabaseModels/Project";
import ProjectCallSMSConfig from "../../../Models/DatabaseModels/ProjectCallSMSConfig";
import ProjectSmtpConfig from "../../../Models/DatabaseModels/ProjectSmtpConfig";
import PartialEntity from "../../../Types/Database/PartialEntity";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import ProjectSendingHealthUtil, {
  ProjectSenderStatus,
  ProjectSendingHealth,
  ProjectSendingPart,
  ProjectTwilioFailing,
  SMTP_CONFIG_SENDING_PARTS,
  TWILIO_CONFIG_SENDING_PARTS,
} from "../../../Types/ProjectSending/ProjectSendingHealth";

/*
 * WHAT A PROJECT'S OWN SENDERS' SENDS TAUGHT, WRITTEN DOWN ON THEM (#12937).
 *
 * How each SMS, call and email through a project's Twilio config or mail
 * server went (ProjectSendingOutcomes) is written on the config
 * (sendingHealth), by the rules the server's own channels are written by
 * (Types/ProjectSending/ProjectSendingHealth): news at once, the same news
 * at most once an hour. Whether it is news is read from a copy each
 * process keeps for a minute, then again from the database before a write,
 * so a config that sends ten thousand SMS is read about once a minute and
 * written a handful of times.
 *
 * The first time a config fails, the project's owners are emailed - once,
 * whichever server sees it first (the notice is claimed in one statement),
 * and again only after a send has gone out through it, or its settings
 * were saved, and it fails anew.
 */

// How long a process trusts its copy of a config's health.
export const PROJECT_SENDING_HEALTH_CACHE_TTL_MS: number = 60 * 1000;

// The most configs a process keeps a copy of, before it forgets them all.
const MAX_CACHED_CONFIGS: number = 2000;

interface CachedHealth {
  health: ProjectSendingHealth;
  readAt: number;
}

// A config as the recorder reads it.
interface SenderRow {
  id: ObjectID;
  name: string;
  // What a Twilio config is used for; none for a mail server.
  use: string | undefined;
  health: ProjectSendingHealth;
  isNoticeSent: boolean;
}

const getCacheKey: (record: ProjectSendingRecord) => string = (
  record: ProjectSendingRecord,
): string => {
  return `${record.senderType}:${record.senderId.toString()}`;
};

const getParts: (
  senderType: ProjectSenderType,
) => ReadonlyArray<ProjectSendingPart> = (
  senderType: ProjectSenderType,
): ReadonlyArray<ProjectSendingPart> => {
  return senderType === ProjectSenderType.TwilioConfig
    ? TWILIO_CONFIG_SENDING_PARTS
    : SMTP_CONFIG_SENDING_PARTS;
};

export default class ProjectSendingStatus {
  private static cache: Map<string, CachedHealth> = new Map<
    string,
    CachedHealth
  >();

  public static clearCache(): void {
    ProjectSendingStatus.cache.clear();
  }

  /*
   * Writes down how one send through a project's config went, when it is
   * news; tells the project's owners when the config starts failing.
   */
  @CaptureSpan()
  public static async recordOutcome(
    record: ProjectSendingRecord,
  ): Promise<void> {
    const now: Date = new Date();

    // What this process knows of the config: its copy, while it is fresh.
    const cached: CachedHealth | undefined = ProjectSendingStatus.cache.get(
      getCacheKey(record),
    );

    let fresh: SenderRow | null = null;
    let known: ProjectSendingHealth | null = null;

    if (
      cached &&
      Date.now() - cached.readAt < PROJECT_SENDING_HEALTH_CACHE_TTL_MS
    ) {
      known = cached.health;
    } else {
      fresh = await ProjectSendingStatus.readSender(record);
      known = fresh ? fresh.health : null;
    }

    if (
      !known ||
      !ProjectSendingHealthUtil.isNews(known, record.outcome, now)
    ) {
      return;
    }

    // News by the copy: decided again on the config as it is now.
    if (!fresh) {
      fresh = await ProjectSendingStatus.readSender(record);

      if (
        !fresh ||
        !ProjectSendingHealthUtil.isNews(fresh.health, record.outcome, now)
      ) {
        return;
      }
    }

    const health: ProjectSendingHealth = ProjectSendingHealthUtil.withOutcome(
      fresh.health,
      record.outcome,
      now,
    );

    const isFailing: boolean = ProjectSendingHealthUtil.isFailing(
      health,
      getParts(record.senderType),
    );

    // A config that works again is told of anew the next time it fails.
    await ProjectSendingStatus.writeHealth({
      record: record,
      health: health,
      rearmNotice: !isFailing && fresh.isNoticeSent,
    });

    if (isFailing && !fresh.isNoticeSent) {
      await ProjectSendingStatus.tellOwnersOnce({
        record: record,
        sender: fresh,
        health: health,
      });
    }
  }

  private static remember(
    record: ProjectSendingRecord,
    health: ProjectSendingHealth,
  ): void {
    if (ProjectSendingStatus.cache.size >= MAX_CACHED_CONFIGS) {
      ProjectSendingStatus.cache.clear();
    }

    ProjectSendingStatus.cache.set(getCacheKey(record), {
      health: health,
      readAt: Date.now(),
    });
  }

  /*
   * The config the send went through, read as OneUptime: only one of the
   * project the send was for - an id from another project names nothing.
   */
  private static async readSender(
    record: ProjectSendingRecord,
  ): Promise<SenderRow | null> {
    let sender: SenderRow | null = null;

    if (record.senderType === ProjectSenderType.TwilioConfig) {
      const config: ProjectCallSMSConfig | null =
        await ProjectCallSMSConfigService.findOneBy({
          query: {
            _id: record.senderId,
            projectId: record.projectId,
          },
          select: {
            _id: true,
            name: true,
            usedFor: true,
            sendingHealth: true,
            failingNoticeSentToOwners: true,
          },
          props: {
            isRoot: true,
          },
        });

      sender = config
        ? {
            id: record.senderId,
            name: config.name || "",
            use: config.usedFor || undefined,
            health: ProjectSendingHealthUtil.readHealth(config.sendingHealth),
            isNoticeSent: Boolean(config.failingNoticeSentToOwners),
          }
        : null;
    } else {
      const config: ProjectSmtpConfig | null =
        await ProjectSmtpConfigService.findOneBy({
          query: {
            _id: record.senderId,
            projectId: record.projectId,
          },
          select: {
            _id: true,
            name: true,
            sendingHealth: true,
            failingNoticeSentToOwners: true,
          },
          props: {
            isRoot: true,
          },
        });

      sender = config
        ? {
            id: record.senderId,
            name: config.name || "",
            use: undefined,
            health: ProjectSendingHealthUtil.readHealth(config.sendingHealth),
            isNoticeSent: Boolean(config.failingNoticeSentToOwners),
          }
        : null;
    }

    if (sender) {
      ProjectSendingStatus.remember(record, sender.health);
    } else {
      ProjectSendingStatus.cache.delete(getCacheKey(record));
    }

    return sender;
  }

  /*
   * A passive bookkeeping write, in one statement: no hooks, no version or
   * updatedAt bump, so it never reads as the config being changed.
   */
  private static async writeHealth(data: {
    record: ProjectSendingRecord;
    health: ProjectSendingHealth;
    rearmNotice: boolean;
  }): Promise<void> {
    const columns: Record<string, unknown> = {
      sendingHealth: ProjectSendingHealthUtil.toJSON(data.health) as JSONObject,
    };

    if (data.rearmNotice) {
      columns["failingNoticeSentToOwners"] = false;
    }

    if (data.record.senderType === ProjectSenderType.TwilioConfig) {
      await ProjectCallSMSConfigService.updateColumnsByIdWithoutHooks({
        id: data.record.senderId,
        data: columns as PartialEntity<ProjectCallSMSConfig>,
        skipUpdateDateColumn: true,
      });
    } else {
      await ProjectSmtpConfigService.updateColumnsByIdWithoutHooks({
        id: data.record.senderId,
        data: columns as PartialEntity<ProjectSmtpConfig>,
        skipUpdateDateColumn: true,
      });
    }

    ProjectSendingStatus.remember(data.record, data.health);
  }

  // Whether this process is the one to tell the owners: one statement, one winner.
  private static async claimNotice(
    record: ProjectSendingRecord,
  ): Promise<boolean> {
    if (record.senderType === ProjectSenderType.TwilioConfig) {
      return await ProjectCallSMSConfigService.compareAndSetColumnsByIdWithoutHooks(
        {
          id: record.senderId,
          data: { failingNoticeSentToOwners: true },
          expectedData: { failingNoticeSentToOwners: false },
          skipUpdateDateColumn: true,
        },
      );
    }

    return await ProjectSmtpConfigService.compareAndSetColumnsByIdWithoutHooks({
      id: record.senderId,
      data: { failingNoticeSentToOwners: true },
      expectedData: { failingNoticeSentToOwners: false },
      skipUpdateDateColumn: true,
    });
  }

  /*
   * Emails the project's owners that the config stopped sending, once a
   * time it fails. A failure to email is logged: the config's row and
   * Setup Health still say it.
   */
  private static async tellOwnersOnce(data: {
    record: ProjectSendingRecord;
    sender: SenderRow;
    health: ProjectSendingHealth;
  }): Promise<void> {
    if (!(await ProjectSendingStatus.claimNotice(data.record))) {
      return;
    }

    try {
      const project: Project | null = await ProjectService.findOneById({
        id: data.record.projectId,
        select: { name: true },
        props: { isRoot: true },
      });

      const email: ProjectSenderFailingEmail | null =
        ProjectSendingStatus.getOwnerEmail({
          record: data.record,
          sender: data.sender,
          health: data.health,
          projectName: project?.name || "your project",
        });

      if (!email) {
        return;
      }

      await ProjectService.sendEmailToProjectOwners(
        data.record.projectId,
        email.subject,
        email.html,
      );
    } catch (err) {
      logger.error(
        `Could not tell the owners of project ${data.record.projectId.toString()} that one of its own senders stopped sending.`,
      );
      logger.error(err);
    }
  }

  private static getOwnerEmail(data: {
    record: ProjectSendingRecord;
    sender: SenderRow;
    health: ProjectSendingHealth;
    projectName: string;
  }): ProjectSenderFailingEmail | null {
    const status: ProjectSenderStatus = ProjectSendingHealthUtil.getStatus(
      data.health,
      getParts(data.record.senderType),
    );

    if (!status.failingSince) {
      return null;
    }

    if (data.record.senderType === ProjectSenderType.SmtpConfig) {
      return ProjectSenderFailingOwnerNotice.getSmtpEmail({
        projectId: data.record.projectId,
        projectName: data.projectName,
        configName: data.sender.name,
        failingSince: status.failingSince,
        lastFailure: status.lastFailure,
      });
    }

    const failing: ProjectTwilioFailing | null =
      ProjectSendingHealthUtil.getTwilioFailing(data.health, data.sender.use);

    if (!failing) {
      return null;
    }

    return ProjectSenderFailingOwnerNotice.getTwilioEmail({
      projectId: data.record.projectId,
      projectName: data.projectName,
      configName: data.sender.name,
      failing: failing,
      failingSince: status.failingSince,
      lastFailure: status.lastFailure,
      errorCode: status.errorCode,
    });
  }

  /*
   * Points the senders at recordOutcome (ProjectSendingOutcomes). Called
   * once by the Notification service as it starts.
   */
  public static startRecordingOutcomes(): void {
    ProjectSendingOutcomes.register(
      async (record: ProjectSendingRecord): Promise<void> => {
        try {
          await ProjectSendingStatus.recordOutcome(record);
        } catch (err) {
          logger.warn(
            `Could not write down how a send through one of project ${record.projectId.toString()}'s own senders went.`,
          );
          logger.warn(err);
        }
      },
    );
  }
}
