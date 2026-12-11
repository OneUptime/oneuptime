import ObjectID from "../../../Types/ObjectID";
import Semaphore, { SemaphoreMutex } from "../../Infrastructure/Semaphore";
import logger, { LogAttributes } from "../Logger";

/*
 * THE LOCK THAT KEEPS AN EPISODE FROM RESOLVING AS A NEW MEMBER JOINS IT
 * (#13294).
 *
 * A grouping rule adds an incident (alert) to an episode in steps: it finds
 * the episode, reopens it when it is resolved, then adds the incident. The
 * episode jobs resolve an episode in steps too: they read its members, then
 * resolve it, and the episode's resolve moves every incident in it to
 * resolved. Run side by side, a job could read an episode just reopened -
 * its old incidents all resolved, the new one not in it yet - resolve it,
 * and resolve the new incident with it seconds after it was created (or
 * leave a resolved episode with an open incident in it).
 *
 * So both hold the episode's membership lock for their steps:
 *
 *   - the grouping engine, from the moment it checks the episode is (still)
 *     open until the incident is in it, and reopens a resolved one only
 *     once the incident is in it - an add that is refused reopens nothing
 *     (#13596);
 *   - the grouping engine opening a new episode, from before the episode
 *     exists - its id is picked first - until the incidents it opens it
 *     with are in it and it is named after, and as severe as, those that
 *     joined (#13624), and, when none of them could join it, until it is
 *     taken out again (#13596);
 *   - a new episode's rules and paging, while they read the episode back:
 *     so its privacy, owner, label and on-call rules match one a rule opened
 *     only once the rule is done with it - with the severity its founding
 *     records raised it to and any rename (#13624, #13653) - and one that
 *     was taken out runs no rules and pages nobody (#13596);
 *   - IncidentEpisode:AutoResolve and AlertEpisode:AutoResolve, while they
 *     count the episode's unresolved members again and resolve it;
 *   - the ResolveInactiveEpisodes jobs, while they check again that the
 *     episode is quiet and resolve it.
 *
 * It is not the episode's state change lock (StateChangeLock): the reopen
 * and the resolve take that one inside this one, for each state change.
 * Nothing takes this one while holding a state change lock, the grouping
 * engine takes it inside its grouping key's lock, which the jobs never
 * take, and a new episode's rules and paging take it holding no other lock,
 * so the locks are always taken in the same order.
 *
 * Without Valkey - or when the lock cannot be had in time - the work goes
 * ahead without it, as a state change does: grouping and auto-resolve keep
 * working, as they always have.
 */

export enum EpisodeMembershipLockKind {
  Incident = "IncidentEpisode",
  Alert = "AlertEpisode",
}

/*
 * Where an episode is, as the grouping engine reads it again under the
 * lock: open, resolved, or gone (deleted since it was found).
 */
export enum EpisodeOpenState {
  Open = "open",
  Resolved = "resolved",
  Missing = "missing",
}

// An episode as read (its resolvedAt), or null when it is not found.
export function getEpisodeOpenState(
  episode: { resolvedAt?: Date | null | undefined } | null | undefined,
): EpisodeOpenState {
  if (!episode) {
    return EpisodeOpenState.Missing;
  }

  return episode.resolvedAt ? EpisodeOpenState.Resolved : EpisodeOpenState.Open;
}

/*
 * How long a caller waits for the lock: a reopen and an add, or a resolve
 * that moves a few hundred incidents, take seconds at most.
 */
export const EPISODE_MEMBERSHIP_LOCK_ACQUIRE_TIMEOUT_MS: number = 60000;

/*
 * How long the lock lasts once its holder stops renewing it (it is renewed
 * while held): a holder that died lets go of it this soon.
 */
export const EPISODE_MEMBERSHIP_LOCK_TIMEOUT_MS: number = 30000;

export default class EpisodeMembershipLock {
  // The lock's namespace for a kind of episode: never the other kind's.
  public static getNamespace(kind: EpisodeMembershipLockKind): string {
    return `${kind}.membership`;
  }

  /*
   * Runs `work` holding the episode's membership lock, and gives the lock
   * back however the work ends. Returns what the work returns, and throws
   * what it throws.
   */
  public static async run<T>(data: {
    kind: EpisodeMembershipLockKind;
    episodeId: ObjectID;
    work: () => Promise<T>;
  }): Promise<T> {
    const logAttributes: LogAttributes = {
      episodeId: data.episodeId.toString(),
    } as LogAttributes;

    let mutex: SemaphoreMutex | null = null;

    try {
      mutex = await Semaphore.lock({
        key: data.episodeId.toString(),
        namespace: EpisodeMembershipLock.getNamespace(data.kind),
        lockTimeout: EPISODE_MEMBERSHIP_LOCK_TIMEOUT_MS,
        acquireTimeout: EPISODE_MEMBERSHIP_LOCK_ACQUIRE_TIMEOUT_MS,
        // Lost to a Valkey restart: logged, never an unhandled rejection.
        onLockLost: (err: Error): void => {
          logger.error(
            `Lost the membership lock of ${data.kind} ${data.episodeId.toString()}: ${err}`,
            logAttributes,
          );
        },
      });
    } catch (err) {
      logger.error(
        `Could not take the membership lock of ${data.kind} ${data.episodeId.toString()}, going ahead without it: ${err}`,
        logAttributes,
      );
      mutex = null;
    }

    try {
      return await data.work();
    } finally {
      if (mutex) {
        try {
          await Semaphore.release(mutex);
        } catch (err) {
          logger.error(err, logAttributes);
        }
      }
    }
  }
}
