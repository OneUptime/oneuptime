import RunCron from "../../Utils/Cron";
import { EVERY_MINUTE } from "Common/Utils/CronTime";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import IncidentPostmortemDocumentService, {
  POSTMORTEM_EDITING_SESSION_IDLE_MS,
  POSTMORTEM_WRITE_BACK_MAX_WAIT_MS,
} from "Common/Server/Services/IncidentPostmortemDocumentService";
import PostmortemCollaboration from "Common/Server/Utils/Realtime/PostmortemCollaboration";
import logger, { LogAttributes } from "Common/Server/Utils/Logger";
import ObjectID from "Common/Types/ObjectID";

/*
 * WHAT AN EDITING SESSION LEFT, SETTLED (#12071).
 *
 * The App server that hears a postmortem's edits writes them back to the
 * incident once they settle, and closes the editing session once nobody has
 * edited for a while (PostmortemCollaboration's timers). An App server that
 * stopped - a deploy, a crash - takes its timers with it, so once a minute
 * this settles every document whose edits were not written back for longer
 * than a write-back waits, or whose session has been idle past its idle
 * time: written back, the feed told once, the people it mentions told.
 * Settling is idempotent and takes each document's row lock, so a timer and
 * this never settle one twice.
 */

// The most documents one run settles; the rest are settled the next minute.
export const MAX_POSTMORTEM_DOCUMENTS_PER_RUN: number = 200;

RunCron(
  "PostmortemDocument:Settle",
  { schedule: EVERY_MINUTE, runOnStartup: false },
  async (deadline: JobDeadline = JobDeadline.none()): Promise<void> => {
    const now: number = Date.now();

    const incidentIds: Array<ObjectID> =
      await IncidentPostmortemDocumentService.findDocumentsToSettle({
        writeBackBefore: new Date(now - POSTMORTEM_WRITE_BACK_MAX_WAIT_MS),
        idleBefore: new Date(now - POSTMORTEM_EDITING_SESSION_IDLE_MS),
        limit: MAX_POSTMORTEM_DOCUMENTS_PER_RUN,
      });

    for (const incidentId of incidentIds) {
      if (deadline.hasPassed()) {
        return;
      }

      try {
        await PostmortemCollaboration.settle(incidentId);
      } catch (error) {
        // One document that could not settle holds up none of the others.
        logger.error(error, {
          incidentId: incidentId.toString(),
        } as LogAttributes);
      }
    }
  },
);
