import BadDataException from "../../../Types/Exception/BadDataException";
import ObjectID from "../../../Types/ObjectID";
import logger, { LogAttributes } from "../Logger";

/*
 * AN EPISODE'S SEVERITY IS RAISED ONLY OVER THE SEVERITY IT WAS COMPARED
 * WITH (#13647).
 *
 * An episode's severity rises to that of a more severe record that joins it,
 * since its on-call rules match on severity. Every way a record joins raises
 * it - Add Alerts and Add Incidents, a grouping rule's join or reopen, a
 * member created on its own through the API, a workflow, Terraform or the
 * MCP server (#13623) - through its episode service's updateEpisodeSeverity,
 * onlyIfHigher: read the episode's severity, compare it with the new one,
 * write the new one.
 *
 * Those were three steps, and the write went over whatever the episode held
 * by then. Two records joining at the same moment could both read the old
 * severity, and the one written last stood: a Critical and a Major alert
 * joining a Minor episode together could leave it at Major, holding a
 * Critical alert its Critical on-call rules never saw. Nothing put it right
 * later, since a raise compares only with what the episode holds.
 *
 * So a raise is written only over the episode it compared with: held to the
 * version of the episode its read gave, which the database checks in the
 * write's own statement (a query that names a row's version is a
 * compare-and-set: DatabaseService). It is written through the episode
 * service's own update, so the write that lands is the one whose hooks run -
 * the episode's runs waiting for working hours start (onUpdateSuccess), and
 * its workflows, open pages and audit log hear of the change - and a write
 * that finds the episode written since writes nothing and runs none. The
 * raise then reads the episode again and decides again: a severity as severe
 * as its own got there first, and it is done; otherwise it writes over what
 * the episode holds now.
 *
 * A raise loses only to a write of the episode landing between its read and
 * its write - a raise to a severity above the episode's, of which there are
 * as many at most as the project has severities, or another change of the
 * episode - so an attempt or two settle it. After
 * MAX_SEVERITY_RAISE_ATTEMPTS it gives up, logged, rather than write over
 * what it did not compare with. No lock is taken: the database decides, with
 * Valkey or without it.
 *
 * What lowers a severity is a person's own choice, or the grouping rule that
 * names a new episode after the records that joined it (#13624). A record
 * that joins while that rename runs can have its raise compare with the
 * severity the rename then replaces, so once the rename's severity is in,
 * the episode is raised again to the records it holds
 * (raiseEpisodeToAlertsItHolds, raiseEpisodeToIncidentsItHolds).
 */

/*
 * How many times a raise reads the episode and writes, held to what it read,
 * before it gives up.
 */
export const MAX_SEVERITY_RAISE_ATTEMPTS: number = 10;

// The episode as a raise reads it.
export interface EpisodeSeverityAsRead {
  /*
   * Its severity's order, as the project's severities list them (1 is the
   * most severe), or null when it has no severity or its order is not known.
   */
  severityOrder: number | null;
  // Its version as read: the write is held to it.
  version: number | null | undefined;
}

export default class EpisodeSeverityRaise {
  /*
   * Whether a severity at `newOrder` raises an episode whose severity is at
   * `currentOrder`: a lower order is the more severe. Not knowing either - an
   * episode with no severity, a severity whose order could not be read -
   * raises, as a raise always has; a severity as severe as the episode's, or
   * less, does not.
   */
  public static isMoreSevere(data: {
    newOrder: number | null;
    currentOrder: number | null;
  }): boolean {
    if (data.newOrder === null || data.currentOrder === null) {
      return true;
    }

    return data.newOrder < data.currentOrder;
  }

  /*
   * Raises the episode's severity to the new one when that is the more
   * severe, written only while the episode is still at the version the
   * comparison read. Returns whether it was written: false when the episode's
   * severity is as severe already, or got so while this raise was being
   * written, and when it gave up. Throws when the episode is not found, as a
   * raise always has; one deleted after a write that did not land is not
   * raised.
   */
  public static async raise(data: {
    episodeId: ObjectID;
    // The episode as it is now, or null when it is not found.
    readEpisode: () => Promise<EpisodeSeverityAsRead | null>;
    /*
     * The new severity's order, or null when it is not known. Asked once,
     * and only of a raise of an episode whose own severity's order is known.
     */
    readNewSeverityOrder: () => Promise<number | null>;
    // The new severity, written only while the episode is at `version`: whether it was.
    writeAtVersion: (version: number) => Promise<boolean>;
  }): Promise<boolean> {
    let newOrder: number | null | undefined = undefined;

    for (
      let attempt: number = 1;
      attempt <= MAX_SEVERITY_RAISE_ATTEMPTS;
      attempt++
    ) {
      const episode: EpisodeSeverityAsRead | null = await data.readEpisode();

      if (!episode) {
        // Deleted since this raise's write found it changed: nothing to raise.
        if (attempt > 1) {
          return false;
        }

        throw new BadDataException("Episode not found.");
      }

      if (episode.severityOrder !== null && newOrder === undefined) {
        newOrder = await data.readNewSeverityOrder();
      }

      if (
        !EpisodeSeverityRaise.isMoreSevere({
          newOrder: newOrder ?? null,
          currentOrder: episode.severityOrder,
        })
      ) {
        return false;
      }

      if (
        await data.writeAtVersion(EpisodeSeverityRaise.readVersion(episode))
      ) {
        return true;
      }
    }

    logger.error(
      `The episode's severity was not raised: it was written by something else each of the ${MAX_SEVERITY_RAISE_ATTEMPTS} times this raise was about to write it.`,
      {
        episodeId: data.episodeId.toString(),
      } as LogAttributes,
    );

    return false;
  }

  /*
   * The version of the episode a raise read. Every row has one (the
   * @VersionColumn is never empty): an episode read without one is not
   * raised, as its write could not be held to what was compared.
   */
  private static readVersion(episode: EpisodeSeverityAsRead): number {
    const version: unknown = episode.version;

    if (typeof version !== "number" || !Number.isInteger(version)) {
      throw new BadDataException(
        "The episode's severity was not raised: its version could not be read.",
      );
    }

    return version;
  }
}
