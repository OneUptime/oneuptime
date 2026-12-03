import RunCron from "../../Utils/Cron";
import { forEachKeysetPage } from "../../Utils/BatchedWork";
import { EVERY_MINUTE } from "Common/Utils/CronTime";
import IncidentSlaService from "Common/Server/Services/IncidentSlaService";
import IncidentSla from "Common/Models/DatabaseModels/IncidentSla";
import logger from "Common/Server/Utils/Logger";
import IncidentInternalNoteService from "Common/Server/Services/IncidentInternalNoteService";
import IncidentPublicNoteService from "Common/Server/Services/IncidentPublicNoteService";
import IncidentService from "Common/Server/Services/IncidentService";
import Incident from "Common/Models/DatabaseModels/Incident";
import IncidentInternalNote from "Common/Models/DatabaseModels/IncidentInternalNote";
import IncidentPublicNote from "Common/Models/DatabaseModels/IncidentPublicNote";
import OneUptimeDate from "Common/Types/Date";
import PrivateRecordPublicNotes from "Common/Types/StatusPage/PrivateRecordPublicNotes";
import { IncidentSlaNoteKind } from "Common/Server/Utils/Incident/IncidentSlaDue";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import ObjectID from "Common/Types/ObjectID";

import FeedMarkdown from "Common/Utils/Markdown/FeedMarkdown";
/**
 * This job sends automatic internal and public note reminders for incidents
 * based on the SLA rule configuration.
 * Runs every minute.
 *
 * It reads only the open SLAs a reminder is due for, and every one of them:
 * a page of their ids at a time, in _id order, each page after the last id
 * of the one before (IncidentSlaService.findIdsDueForNoteReminder, #12331).
 * Each read used to take up to 10,000 open SLAs every minute, so past that
 * many the oldest got no reminders.
 */

const SEND_NOTE_REMINDERS_JOB_NAME: string = "IncidentSla:SendNoteReminders";

// How many due SLAs a page reads.
const SEND_NOTE_REMINDERS_PAGE_SIZE: number = 500;

// One run of the job: the moment it reads what is due at, and when its time is up.
interface ReminderRun {
  now: Date;
  deadline: JobDeadline;
}

// Default templates
const DEFAULT_INTERNAL_NOTE_TEMPLATE: string = `**SLA Reminder**: This incident has been open for {{elapsedTime}}.

- Response Deadline: {{responseDeadline}}
- Resolution Deadline: {{resolutionDeadline}}
- Current Status: {{slaStatus}}

Please provide an update on the incident progress.`;

const DEFAULT_PUBLIC_NOTE_TEMPLATE: string = `**Status Update**: Our team continues to work on resolving this incident.

- Current Status: {{slaStatus}}
- Time Open: {{elapsedTime}}

We appreciate your patience and will provide another update soon.`;

RunCron(
  SEND_NOTE_REMINDERS_JOB_NAME,
  {
    schedule: EVERY_MINUTE,
    runOnStartup: false,
  },
  async (deadline: JobDeadline = JobDeadline.none()): Promise<void> => {
    const run: ReminderRun = {
      now: OneUptimeDate.getCurrentDate(),
      deadline: deadline,
    };

    // Process internal note reminders
    await processInternalNoteReminders(run);

    // Process public note reminders
    await processPublicNoteReminders(run);
  },
);

/*
 * Hands each page of the open SLAs a reminder of `kind` is due for to
 * `readPage`, and each SLA it reads to `onSla`, one at a time, until none
 * is left or the run's time is up. The SLAs not reached are left to the
 * next run: they are due still.
 */
async function forEachSlaDueForReminder(data: {
  kind: IncidentSlaNoteKind;
  run: ReminderRun;
  readPage: (ids: Array<ObjectID>) => Promise<Array<IncidentSla>>;
  onSla: (sla: IncidentSla) => Promise<void>;
}): Promise<void> {
  await forEachKeysetPage<ObjectID>({
    jobName: SEND_NOTE_REMINDERS_JOB_NAME,
    pageSize: SEND_NOTE_REMINDERS_PAGE_SIZE,
    deadline: data.run.deadline,
    readPage: (afterId: ObjectID | null): Promise<Array<ObjectID>> => {
      return IncidentSlaService.findIdsDueForNoteReminder({
        kind: data.kind,
        now: data.run.now,
        afterId: afterId,
        limit: SEND_NOTE_REMINDERS_PAGE_SIZE,
      });
    },
    getId: (id: ObjectID): ObjectID => {
      return id;
    },
    onPage: async (ids: Array<ObjectID>): Promise<void> => {
      const slasNeedingReminder: Array<IncidentSla> = await data.readPage(ids);

      for (const sla of slasNeedingReminder) {
        if (data.run.deadline.hasPassed()) {
          return;
        }

        await data.onSla(sla);
      }
    },
  });
}

async function processInternalNoteReminders(run: ReminderRun): Promise<void> {
  try {
    await forEachSlaDueForReminder({
      kind: "internal",
      run: run,
      readPage: (ids: Array<ObjectID>): Promise<Array<IncidentSla>> => {
        return IncidentSlaService.getIncidentsNeedingInternalNoteReminder({
          ids: ids,
          now: run.now,
        });
      },
      onSla: sendInternalNoteReminder,
    });
  } catch (error) {
    logger.error(`Error processing internal note reminders: ${error}`);
  }
}

// Posts an SLA's internal note reminder. Never throws.
async function sendInternalNoteReminder(sla: IncidentSla): Promise<void> {
  if (!sla.id || !sla.incidentId || !sla.projectId) {
    return;
  }

  try {
    // Get incident details for template variables
    const incident: Incident | null = await IncidentService.findOneById({
      id: sla.incidentId,
      select: {
        _id: true,
        title: true,
        incidentNumber: true,
        incidentNumberWithPrefix: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!incident) {
      return;
    }

    // Get the template from the rule or use default
    const template: string =
      sla.incidentSlaRule?.internalNoteReminderTemplate ||
      DEFAULT_INTERNAL_NOTE_TEMPLATE;

    // Process template with variables
    const noteContent: string = processTemplate(template, sla, incident);

    // Create the internal note
    const internalNote: IncidentInternalNote = new IncidentInternalNote();
    internalNote.incidentId = sla.incidentId;
    internalNote.projectId = sla.projectId;
    internalNote.note = noteContent;
    internalNote.isOwnerNotified = true; // Mark as already notified since this is automated

    await IncidentInternalNoteService.create({
      data: internalNote,
      props: {
        isRoot: true,
      },
    });

    // Update the last reminder sent timestamp
    await IncidentSlaService.updateOneById({
      id: sla.id,
      data: {
        lastInternalNoteReminderSentAt: OneUptimeDate.getCurrentDate(),
      },
      props: {
        isRoot: true,
      },
    });

    logger.info(
      `Sent internal note reminder for incident ${sla.incidentId} (SLA ${sla.id})`,
      {
        projectId: sla.projectId?.toString(),
        incidentId: sla.incidentId?.toString(),
      },
    );
  } catch (error) {
    logger.error(
      `Error sending internal note reminder for SLA ${sla.id}: ${error}`,
      {
        projectId: sla.projectId?.toString(),
        incidentId: sla.incidentId?.toString(),
      },
    );
  }
}

async function processPublicNoteReminders(run: ReminderRun): Promise<void> {
  try {
    await forEachSlaDueForReminder({
      kind: "public",
      run: run,
      readPage: (ids: Array<ObjectID>): Promise<Array<IncidentSla>> => {
        return IncidentSlaService.getIncidentsNeedingPublicNoteReminder({
          ids: ids,
          now: run.now,
        });
      },
      onSla: sendPublicNoteReminder,
    });
  } catch (error) {
    logger.error(`Error processing public note reminders: ${error}`);
  }
}

// Posts an SLA's public note reminder. Never throws.
async function sendPublicNoteReminder(sla: IncidentSla): Promise<void> {
  if (!sla.id || !sla.incidentId || !sla.projectId) {
    return;
  }

  try {
    // Get incident details for template variables
    const incident: Incident | null = await IncidentService.findOneById({
      id: sla.incidentId,
      select: {
        _id: true,
        title: true,
        incidentNumber: true,
        isPrivate: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!incident) {
      return;
    }

    /*
     * A private incident takes no public notes
     * (PrivateRecordPublicNotes): its customer update is not posted,
     * and the server would refuse it. Nothing is recorded as sent, so
     * an incident made public again gets its update on the next run.
     */
    if (!PrivateRecordPublicNotes.takesPublicNotes(incident)) {
      logger.debug(
        `Skipped the public note reminder for incident ${sla.incidentId} (SLA ${sla.id}): the incident is private.`,
        {
          projectId: sla.projectId?.toString(),
          incidentId: sla.incidentId?.toString(),
        },
      );
      return;
    }

    // Get the template from the rule or use default
    const template: string =
      sla.incidentSlaRule?.publicNoteReminderTemplate ||
      DEFAULT_PUBLIC_NOTE_TEMPLATE;

    // Process template with variables
    const noteContent: string = processTemplate(template, sla, incident);

    // Create the public note
    const publicNote: IncidentPublicNote = new IncidentPublicNote();
    publicNote.incidentId = sla.incidentId;
    publicNote.projectId = sla.projectId;
    publicNote.note = noteContent;
    publicNote.isOwnerNotified = true; // Mark as already notified since this is automated
    /*
     * No time of its own: posted now - or, when the project asks for
     * public notes to be approved, when an approver approves it.
     */

    await IncidentPublicNoteService.create({
      data: publicNote,
      props: {
        isRoot: true,
      },
    });

    // Update the last reminder sent timestamp
    await IncidentSlaService.updateOneById({
      id: sla.id,
      data: {
        lastPublicNoteReminderSentAt: OneUptimeDate.getCurrentDate(),
      },
      props: {
        isRoot: true,
      },
    });

    logger.info(
      `Sent public note reminder for incident ${sla.incidentId} (SLA ${sla.id})`,
      {
        projectId: sla.projectId?.toString(),
        incidentId: sla.incidentId?.toString(),
      },
    );
  } catch (error) {
    logger.error(
      `Error sending public note reminder for SLA ${sla.id}: ${error}`,
      {
        projectId: sla.projectId?.toString(),
        incidentId: sla.incidentId?.toString(),
      },
    );
  }
}

function processTemplate(
  template: string,
  sla: IncidentSla,
  incident: Incident,
): string {
  const now: Date = OneUptimeDate.getCurrentDate();

  // Calculate elapsed time
  const elapsedMinutes: number = sla.slaStartedAt
    ? OneUptimeDate.getDifferenceInMinutes(now, sla.slaStartedAt)
    : 0;

  const elapsedTime: string = formatDuration(elapsedMinutes);

  // Calculate time to deadlines
  const timeToResponseDeadline: string = sla.responseDeadline
    ? formatDuration(
        OneUptimeDate.getDifferenceInMinutes(sla.responseDeadline, now),
      )
    : "N/A";

  const timeToResolutionDeadline: string = sla.resolutionDeadline
    ? formatDuration(
        OneUptimeDate.getDifferenceInMinutes(sla.resolutionDeadline, now),
      )
    : "N/A";

  // Format deadlines
  const responseDeadline: string = sla.responseDeadline
    ? OneUptimeDate.getDateAsLocalFormattedString(sla.responseDeadline)
    : "N/A";

  const resolutionDeadline: string = sla.resolutionDeadline
    ? OneUptimeDate.getDateAsLocalFormattedString(sla.resolutionDeadline)
    : "N/A";

  // Replace template variables
  let result: string = template;

  /*
   * The note is Markdown, posted without anyone reading it first - a public
   * one to the status page too - and the title is plain text, which anyone
   * holding an incident form's link may have typed. Escaped as MarkdownEscape
   * says a title must be (as the note composer's own {{incidentTitle}} is),
   * so it cannot become an image, raw HTML or a link that hides where it
   * goes; and put in by a function, so a "$&" in it is not read as a
   * replacement pattern.
   */
  const incidentTitle: string = FeedMarkdown.templateText(incident.title || "");

  result = result.replace(/\{\{incidentTitle\}\}/g, (): string => {
    return incidentTitle;
  });
  result = result.replace(
    /\{\{incidentNumber\}\}/g,
    incident.incidentNumberWithPrefix ||
      incident.incidentNumber?.toString() ||
      "",
  );
  result = result.replace(/\{\{elapsedTime\}\}/g, elapsedTime);
  result = result.replace(/\{\{responseDeadline\}\}/g, responseDeadline);
  result = result.replace(/\{\{resolutionDeadline\}\}/g, resolutionDeadline);
  result = result.replace(/\{\{slaStatus\}\}/g, sla.status || "");
  result = result.replace(
    /\{\{timeToResponseDeadline\}\}/g,
    timeToResponseDeadline,
  );
  result = result.replace(
    /\{\{timeToResolutionDeadline\}\}/g,
    timeToResolutionDeadline,
  );

  return result;
}

function formatDuration(minutes: number): string {
  if (minutes < 0) {
    return "Overdue by " + formatDuration(Math.abs(minutes));
  }

  if (minutes < 60) {
    return `${Math.round(minutes)} minutes`;
  }

  const hours: number = Math.floor(minutes / 60);
  const remainingMinutes: number = Math.round(minutes % 60);

  if (hours < 24) {
    if (remainingMinutes > 0) {
      return `${hours} hours ${remainingMinutes} minutes`;
    }
    return `${hours} hours`;
  }

  const days: number = Math.floor(hours / 24);
  const remainingHours: number = hours % 24;

  if (remainingHours > 0) {
    return `${days} days ${remainingHours} hours`;
  }
  return `${days} days`;
}
