import { OFFLINE_DATABASE_NAME, OFFLINE_PENDING_KEY } from "./OfflineStore";

/*
 * A consent that is withdrawn on a page where nothing records: recording is
 * off in the policy, its budget is spent, the visitor asks not to be tracked,
 * or OneUptime cannot be reached. What earlier pages kept in the browser is
 * the visitor's to have deleted there too.
 *
 * In the loader as well as in the recorder, so it has to stay small.
 */

/*
 * Commands queued by the page before the artifact finished loading: see
 * Index.ts, which applies them.
 */
export const COMMAND_QUEUE_GLOBAL: string = "OneUptimeReplayQueue";

/* Fired at the document when the visitor opens a prerendered page. */
export const PRERENDERING_CHANGE_EVENT: string = "prerenderingchange";

/*
 * The keys the recorder keeps its ids under, in localStorage and in
 * sessionStorage. Each by its name: OneUptime's Dashboard, which records
 * itself, keeps what people set up in it under names that begin the same.
 */
const ID_KEY_PATTERN: RegExp =
  /^oneuptime\.(?:replay\.(?:session|visitor|user|reloads|tab|chunkIndex\..+)|analytics\.session)$/;

/*
 * Whether the browser is prerendering this page: running it before anybody
 * has opened it (speculation rules, or Chrome's address bar guessing where
 * the visitor is going).
 */
export function isPrerendering(): boolean {
  try {
    return (
      (document as unknown as Record<string, unknown>)["prerendering"] === true
    );
  } catch {
    return false;
  }
}

/*
 * Delete the ids of the visitor and of the session, and whose the session
 * was. A user who withdraws consent must not be re-linked to their earlier
 * recordings the moment they come back.
 */
export function forgetIds(): void {
  for (const name of ["localStorage", "sessionStorage"] as const) {
    try {
      const storage: Storage = window[name];

      for (const key of Object.keys(storage)) {
        if (ID_KEY_PATTERN.test(key)) {
          storage.removeItem(key);
        }
      }
    } catch {
      /* Storage is blocked: nothing was ever kept in it. */
    }
  }
}

/*
 * Delete all that the recorder keeps of a visitor: the ids, and the footage
 * that waits for a connection.
 */
export function forgetVisitor(): void {
  forgetIds();

  try {
    window.localStorage.removeItem(OFFLINE_PENDING_KEY);

    /* Another tab's recorder closes the database for this, and goes on. */
    indexedDB.deleteDatabase(OFFLINE_DATABASE_NAME);
  } catch {
    /* As above. */
  }
}

/*
 * Called when a page ends up without a recorder. Nobody reads its command
 * queue then, so a withdrawal in it, or pushed onto it later, is acted on
 * here. Every entry stays in the queue, for the recorder that a later start()
 * may bring. Nothing is done for a page that is only being prerendered until
 * the visitor opens it.
 */
export function watchForWithdrawal(): void {
  if (isPrerendering()) {
    document.addEventListener(PRERENDERING_CHANGE_EVENT, watchForWithdrawal, {
      once: true,
    });
    return;
  }

  const globalRecord: Record<string, unknown> = globalThis as unknown as Record<
    string,
    unknown
  >;
  const queue: unknown = (globalRecord[COMMAND_QUEUE_GLOBAL] =
    globalRecord[COMMAND_QUEUE_GLOBAL] || []);

  /* One with a push() of its own is read already, by a recorder or by this. */
  if (
    !Array.isArray(queue) ||
    Object.prototype.hasOwnProperty.call(queue, "push")
  ) {
    return;
  }

  const read: (entries: Array<unknown>) => void = (
    entries: Array<unknown>,
  ): void => {
    for (const entry of entries) {
      if (Array.isArray(entry) && entry[0] === "revokeConsent") {
        forgetVisitor();
        return;
      }
    }
  };

  read(queue);

  /* Not enumerable, as the push() it stands in for is not. */
  Object.defineProperty(queue, "push", {
    configurable: true,
    writable: true,
    value: (...entries: Array<unknown>): number => {
      read(entries);

      return Array.prototype.push.apply(queue, entries);
    },
  });
}
