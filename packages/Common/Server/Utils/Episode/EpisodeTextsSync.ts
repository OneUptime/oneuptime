import ObjectID from "../../../Types/ObjectID";
import logger, { LogAttributes } from "../Logger";

/*
 * AN EPISODE'S TEMPLATED TITLE AND DESCRIPTION STAY IN STEP WITH ITS COUNT
 * (#13665).
 *
 * When a waiting grouping rule opens a new episode and the oldest record it
 * opened with went into another episode meanwhile, the engine names the
 * episode after the records that joined it
 * (nameEpisodeAfterAlertsThatJoined / nameEpisodeAfterIncidentsThatJoined,
 * #13624): it reads the episode's count, renders the title and description
 * from the first joined record's templates at that count, and writes them -
 * with the new templates - through updateOneById.
 *
 * If another record joins the episode on its own between that read and that
 * write (through the API, a workflow, or a data alert's cause), its create
 * increments the count (countAlertsAdded / countIncidentsAdded) and renders
 * the title from the opening record's template, which the episode still
 * holds. The rename's updateOneById then writes over it with the title
 * rendered at the stale count it had read, leaving the episode showing one
 * fewer record in its title than it holds.
 *
 * Conversely, if a concurrent add read the opening record's template before
 * the rename's updateOneById and executes its compare-and-set after the
 * rename lands, guarding only on the count would let that add overwrite the
 * renamed episode back with the opening record's template.
 *
 * Two pieces close both halves of the race without a lock:
 *
 *   1. Every templated text compare-and-set guards on both the episode's
 *      count and the exact template(s) it rendered the written column(s)
 *      from (getChangesToWrite). A stale add that read an earlier template
 *      cannot land over a renamed episode.
 *   2. Once the rename's updateOneById has written the new templates, sync()
 *      reads the episode's current count and templates and re-renders any
 *      stale title or description through a bounded compare-and-set loop
 *      (up to MAX_EPISODE_TEXT_SYNC_ATTEMPTS). If nothing changed since the
 *      rename read the count, it writes nothing. If another add moves the
 *      count on between read and write, it re-reads and settles on the
 *      latest count before the membership lock is released and paging reads
 *      the episode. After MAX_EPISODE_TEXT_SYNC_ATTEMPTS it gives up,
 *      logged, rather than write over an unverified count.
 */

export const MAX_EPISODE_TEXT_SYNC_ATTEMPTS: number = 10;

export interface EpisodeTemplatedTexts {
  title?: string;
  description?: string;
}

export interface EpisodeTemplateGuard {
  titleTemplate?: string;
  descriptionTemplate?: string;
}

export interface EpisodeTextsAsRead {
  count: number | null | undefined;
  title?: string | null | undefined;
  description?: string | null | undefined;
  titleTemplate?: string | null | undefined;
  descriptionTemplate?: string | null | undefined;
}

export interface EpisodeTextsToWrite {
  texts: EpisodeTemplatedTexts;
  expectedTemplates: EpisodeTemplateGuard;
}

export default class EpisodeTextsSync {
  /*
   * Diffs the texts rendered for an episode at a count against what the
   * episode currently holds. Only the fields whose value changed are
   * included, paired with the exact template each was rendered from so a
   * compare-and-set refuses to land if a rename replaced that template
   * between the read and the write (#13665).
   */
  public static getChangesToWrite(data: {
    episode: Pick<
      EpisodeTextsAsRead,
      "title" | "description" | "titleTemplate" | "descriptionTemplate"
    >;
    rendered: EpisodeTemplatedTexts;
  }): EpisodeTextsToWrite | null {
    const texts: EpisodeTemplatedTexts = {};
    const expectedTemplates: EpisodeTemplateGuard = {};

    if (
      data.rendered.title !== undefined &&
      data.episode.title !== data.rendered.title
    ) {
      texts.title = data.rendered.title;
      if (data.episode.titleTemplate) {
        expectedTemplates.titleTemplate = data.episode.titleTemplate;
      }
    }

    if (
      data.rendered.description !== undefined &&
      data.episode.description !== data.rendered.description
    ) {
      texts.description = data.rendered.description;
      if (data.episode.descriptionTemplate) {
        expectedTemplates.descriptionTemplate =
          data.episode.descriptionTemplate;
      }
    }

    if (Object.keys(texts).length === 0) {
      return null;
    }

    return {
      texts: texts,
      expectedTemplates: expectedTemplates,
    };
  }

  /*
   * Re-renders the episode's templated title and description at whatever
   * count the episode holds now, writing them only while that count and the
   * templates they were rendered from still hold. Retries when another add
   * moves the count on between the read and the write. Returns whether a
   * write landed: false when the texts already matched, the episode was
   * deleted, its count could not be read as an integer, or it gave up after
   * MAX_EPISODE_TEXT_SYNC_ATTEMPTS.
   */
  public static async sync(data: {
    episodeId: ObjectID;
    readEpisode: () => Promise<EpisodeTextsAsRead | null>;
    renderForCount: (
      episode: EpisodeTextsAsRead,
      count: number,
    ) => EpisodeTemplatedTexts;
    writeIfUnchanged: (input: {
      texts: EpisodeTemplatedTexts;
      expectedCount: number;
      expectedTemplates: EpisodeTemplateGuard;
    }) => Promise<boolean>;
  }): Promise<boolean> {
    for (
      let attempt: number = 1;
      attempt <= MAX_EPISODE_TEXT_SYNC_ATTEMPTS;
      attempt++
    ) {
      const episode: EpisodeTextsAsRead | null = await data.readEpisode();

      if (
        !episode ||
        typeof episode.count !== "number" ||
        !Number.isInteger(episode.count)
      ) {
        return false;
      }

      const toWrite: EpisodeTextsToWrite | null =
        EpisodeTextsSync.getChangesToWrite({
          episode: episode,
          rendered: data.renderForCount(episode, episode.count),
        });

      if (!toWrite) {
        return false;
      }

      if (
        await data.writeIfUnchanged({
          texts: toWrite.texts,
          expectedCount: episode.count,
          expectedTemplates: toWrite.expectedTemplates,
        })
      ) {
        return true;
      }
    }

    logger.error(
      `The episode's templated title and description were not refreshed for its count: the episode changed each of the ${MAX_EPISODE_TEXT_SYNC_ATTEMPTS} times this refresh was about to write it.`,
      {
        episodeId: data.episodeId.toString(),
      } as LogAttributes,
    );

    return false;
  }
}
