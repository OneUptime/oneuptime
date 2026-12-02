import { changeIncidentState } from "./incidents";
import { changeAlertState } from "./alerts";
import {
  changeIncidentEpisodeState,
  createIncidentEpisodeNote,
} from "./incidentEpisodes";
import {
  changeAlertEpisodeState,
  createAlertEpisodeNote,
} from "./alertEpisodes";
import { createIncidentNote } from "./incidentNotes";
import { createAlertNote } from "./alertNotes";
import {
  createIncidentEpisodePublicNote,
  createIncidentPublicNote,
} from "./incidentCommander";
import {
  setOfflineMutationExecutor,
  type OfflineMutationPayload,
} from "./offlineMutationQueue";

export async function replayOfflineMutationPayload(
  payload: OfflineMutationPayload,
): Promise<void> {
  switch (payload.type) {
    case "incident-state-change":
      await changeIncidentState(
        payload.projectId,
        payload.incidentId,
        payload.incidentStateId,
      );
      return;
    case "alert-state-change":
      await changeAlertState(
        payload.projectId,
        payload.alertId,
        payload.alertStateId,
      );
      return;
    case "incident-episode-state-change":
      await changeIncidentEpisodeState(
        payload.projectId,
        payload.episodeId,
        payload.incidentStateId,
      );
      return;
    case "alert-episode-state-change":
      await changeAlertEpisodeState(
        payload.projectId,
        payload.episodeId,
        payload.alertStateId,
      );
      return;
    case "incident-note":
      if (payload.isPublic) {
        await createIncidentPublicNote(
          payload.projectId,
          payload.incidentId,
          payload.note,
          {
            shouldStatusPageSubscribersBeNotifiedOnNoteCreated:
              payload.notifySubscribers ?? true,
          },
        );
      } else {
        await createIncidentNote(
          payload.projectId,
          payload.incidentId,
          payload.note,
        );
      }
      return;
    case "alert-note":
      await createAlertNote(payload.projectId, payload.alertId, payload.note);
      return;
    case "incident-episode-note":
      if (payload.isPublic) {
        await createIncidentEpisodePublicNote(
          payload.projectId,
          payload.episodeId,
          payload.note,
          {
            shouldStatusPageSubscribersBeNotifiedOnNoteCreated:
              payload.notifySubscribers ?? true,
          },
        );
      } else {
        await createIncidentEpisodeNote(
          payload.projectId,
          payload.episodeId,
          payload.note,
        );
      }
      return;
    case "alert-episode-note":
      await createAlertEpisodeNote(
        payload.projectId,
        payload.episodeId,
        payload.note,
      );
      return;
  }
}

export function registerDefaultOfflineMutationExecutor(): void {
  setOfflineMutationExecutor(replayOfflineMutationPayload);
}
