import { randomUUID } from "crypto";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import GracefulShutdown, { ShutdownPriority } from "../GracefulShutdown";
import logger from "../Logger";
import WorkspaceCreatedMessageLine, {
  StoredLinePost,
} from "./WorkspaceCreatedMessageLine";
/*
 * A type only: WorkspaceRecordPeople reads through services that extend
 * DatabaseService, which holds records through this (holdAsWritten).
 */
import type { WorkspaceRecord } from "./WorkspaceRecordPeople";

/*
 * A RECORD'S CREATED MESSAGE IS THE FIRST THING ITS CHANNELS HEAR OF IT
 * (#11146, #11188), ON EVERY APP SERVER (#11198).
 *
 * A new incident's, alert's, episode's, maintenance event's, monitor's or
 * on-call policy's "Created" message is posted to Slack, Microsoft Teams
 * and Mattermost once everything a notification rule's conditions read is
 * on the record: the owners handed over with its create, the owners its
 * owner rules add, its creator and the owners the code that made it adds,
 * and the labels its label rules attach. So a rule that posts what a team
 * owns to an existing channel, or opens a channel for it, matches - and
 * that channel hears of the record from its Created message, then from its
 * updates.
 *
 * Adding those owners writes entries of their own, which are posted too:
 * "Added team Platform to the Alert as the owner". Posted as each is
 * written, they would reach the record's channels before the message that
 * announces it. So from the moment the record's create chain starts (hold)
 * until its Created message has been posted (postHeld), every other
 * message about the record is kept (keep), and posted right after the
 * Created message, in the order it was made: each once, wherever the
 * record's rules send it by then. The Created message says it announces the
 * record (announcesRecord) and is never kept.
 *
 * The hold starts as the record is written (#11352): DatabaseService.create
 * holds a record of these kinds right after its INSERT (holdAsWritten),
 * before anything else is written about it. A creator whose role creates
 * only what they own is made the record's owner right then, before its
 * create chain runs (makeCreatorOwnerOrUndo), and "Added Ana Lee to the
 * Incident INC-42 as the owner" reached chat before "Incident Created". The
 * chain takes the hold over as it begins (hold) and lets it go once its
 * Created message is out; a create that ends before any chain took it - the
 * creator could not be made the owner, and the record was taken out again -
 * lets it go as it ends (letGoIfNotTaken).
 *
 * A message about the record can be made on any App server while its chain
 * runs on one: the Incident Commander role the Dashboard gives the declarer
 * as the incident's page opens, a note, a monitor's first probe result. So
 * the hold is kept where every server sees it - the record's line in
 * Valkey (WorkspaceCreatedMessageLine) - and each server posts its own
 * messages in their turn there. It is set before the record's create
 * returns, so before any page, API call or probe can know of the record.
 * Without Valkey the hold is this server's alone, as it was (#11176): its
 * messages wait in memory, and another server's go out at once.
 *
 * A create chain that stops short of its Created message lets its kept
 * messages go as it stops, and a hold is let go after HELD_FOR_AT_MOST_MS
 * whatever happens, on every server, so no message waits for good. A server
 * shutting down posts what still waits on it rather than losing it.
 *
 * And a server that is killed outright - an OOM kill, a lost node - loses
 * none of it (#11235): each message waits in the line with what it says,
 * as its server would post it (keep's `stored`), and another App server
 * posts it from there, in its turn and once, when its own server's turn
 * stalls (takeOverForStoppedServers). A server holding a record says it
 * still holds its line every few seconds, so when the server running the
 * record's create chain is the one killed, before its Created message, the
 * others move its line on once it has said nothing for STALLED_AFTER_MS -
 * about 15 seconds, not the five minutes of HELD_FOR_AT_MOST_MS (#11314).
 */

// A message kept back, posted when it is let go.
export type KeptPost = () => Promise<void>;

/*
 * What another App server posts a kept message from, should the server
 * that made it stop before its turn: the message as JSON, which
 * takeOverForStoppedServers's `post` reads back.
 */
export type StoredMessage = () => JSONObject;

interface Hold {
  // The record's line is in Valkey, for every server; else this server's alone.
  isShared: boolean;
  /*
   * Valkey was asked to open the record's line. One that did not answer may
   * have opened it all the same: it is let go there too (#11314).
   */
  isLineAsked: boolean;
  // Settles once Valkey has said whether it keeps the line (hold).
  isReady: Promise<void>;
  /*
   * The messages this server keeps itself, in the order they were made:
   * every message, when the line is not in Valkey; one Valkey could not
   * take, when it is.
   */
  kept: Array<KeptPost>;
  // The Created message is out (or will not be): the line moves.
  isReleased: boolean;
  // Set once they are being posted: a message made meanwhile joins the line.
  posting: Promise<void> | null;
  // Lets the hold go after HELD_FOR_AT_MOST_MS, should nothing else.
  timer: ReturnType<typeof setTimeout>;
  /*
   * The record's create chain has it (hold), and lets it go once its
   * Created message is out. A hold its create set as it wrote the record
   * (holdAsWritten) is the create's until a chain takes it, and goes with
   * the create should none (letGoIfNotTaken).
   */
  isTaken: boolean;
}

/*
 * The fields that name a record, in the order WorkspaceRecordChannels
 * reads them: a message is about the first one it names.
 */
const RECORD_KEYS: ReadonlyArray<keyof WorkspaceRecord> = [
  "incidentId",
  "alertId",
  "incidentEpisodeId",
  "alertEpisodeId",
  "scheduledMaintenanceId",
  "monitorId",
  "onCallDutyPolicyId",
];

/*
 * The kinds of record whose create chain posts a Created message, by the
 * table each is kept in, with the field a message names one by
 * (RECORD_KEYS): what DatabaseService.create holds as soon as it has
 * written one (holdAsWritten). Each kind's service takes the hold over in
 * its create hook (onCreateSuccess) and lets it go once its Created message
 * is out.
 */
const RECORD_KEY_OF_TABLE: ReadonlyMap<string, keyof WorkspaceRecord> = new Map<
  string,
  keyof WorkspaceRecord
>([
  ["Incident", "incidentId"],
  ["Alert", "alertId"],
  ["IncidentEpisode", "incidentEpisodeId"],
  ["AlertEpisode", "alertEpisodeId"],
  ["ScheduledMaintenance", "scheduledMaintenanceId"],
  ["Monitor", "monitorId"],
  ["OnCallDutyPolicy", "onCallDutyPolicyId"],
]);

// The records this server holds, by keyOf.
const HOLDS: Map<string, Hold> = new Map<string, Hold>();

let isShutdownHandlerRegistered: boolean = false;

export default class WorkspaceCreatedMessageFirst {
  /*
   * How long a record's messages are held at most. Its Created message goes
   * out seconds after the record is written - once its owners are in and
   * its channels are open - so a hold this old belongs to a create chain
   * that stopped without saying so: its messages go out then, rather than
   * never.
   */
  public static readonly HELD_FOR_AT_MOST_MS: number = 5 * 60 * 1000;

  /*
   * How long a server shutting down lets its holds and lines go on by
   * themselves before it posts what still waits on it.
   */
  public static readonly SHUTDOWN_WAITS_AT_MOST_MS: number = 5 * 1000;

  /*
   * The most a kept message is stored with in Valkey, as JSON. What a
   * message about a record says is a few hundred bytes, and Slack takes
   * 40,000 characters of text at most; a larger one - a note with a
   * screenshot in it - waits on its own server, as every message did
   * before #11235, and is passed over should that server stop.
   */
  public static readonly MAX_STORED_MESSAGE_BYTES: number = 512 * 1024;

  /*
   * The record's create chain begins: every other message about it, on
   * every server, waits for its Created message, and the chain lets them go
   * once that is out (postHeld). A hold the record's create set as it wrote
   * it (holdAsWritten) is the chain's from now on. Settles once the record
   * is held, which the chain's create waits for, so nothing can know of the
   * record before. Nothing for a message about no record. Never throws.
   */
  public static async hold(record: WorkspaceRecord): Promise<void> {
    const key: string | null = this.keyOf(record);

    if (!key) {
      return;
    }

    const heldAlready: Hold | undefined = HOLDS.get(key);

    if (heldAlready) {
      // The chain's now: the create that set it no longer lets it go.
      heldAlready.isTaken = true;
      await heldAlready.isReady;
      return;
    }

    await this.startHold(key, record, true);
  }

  /*
   * DatabaseService.create has just written a record (#11352). When it is
   * of a kind whose create chain posts a Created message
   * (RECORD_KEY_OF_TABLE), every other message about it waits for that
   * message from this moment, on every server: before anything else is
   * written about the record - its creator's owner row, for a creator whose
   * role creates only what they own, first of all - and before the create
   * returns. Settles once that is so. The record, when this set its hold,
   * for the create to let go should no chain take it (letGoIfNotTaken);
   * null for a record of another kind, or one held already. Never throws.
   */
  public static async holdAsWritten(data: {
    tableName: string | null | undefined;
    id: ObjectID | null | undefined;
  }): Promise<WorkspaceRecord | null> {
    const field: keyof WorkspaceRecord | undefined = data.tableName
      ? RECORD_KEY_OF_TABLE.get(data.tableName)
      : undefined;

    if (!field || !data.id) {
      return null;
    }

    const record: WorkspaceRecord = {};
    record[field] = data.id;

    const key: string | null = this.keyOf(record);

    // Another hold of the record is not this create's to let go.
    if (!key || HOLDS.has(key)) {
      return null;
    }

    await this.startHold(key, record, false);

    return record;
  }

  /*
   * The create that wrote `record` and held it (holdAsWritten) is over. A
   * hold no create chain took goes now - the create stopped before its
   * chain began, or took the record out again - rather than once it has
   * lasted HELD_FOR_AT_MOST_MS; a hold a chain took is the chain's to let
   * go. Settles once what it kept is posted. Never throws.
   */
  public static async letGoIfNotTaken(record: WorkspaceRecord): Promise<void> {
    const key: string | null = this.keyOf(record);
    const hold: Hold | undefined = key ? HOLDS.get(key) : undefined;

    if (!key || !hold || hold.isTaken) {
      return;
    }

    await this.letGo(key);
  }

  // The tables whose records DatabaseService.create holds as it writes them.
  public static tablesHeldAsWritten(): Array<string> {
    return Array.from(RECORD_KEY_OF_TABLE.keys());
  }

  // Whether this server holds the record's messages now, or is posting them.
  public static isHeld(record: WorkspaceRecord): boolean {
    const key: string | null = this.keyOf(record);

    return Boolean(key && HOLDS.has(key));
  }

  /*
   * A message about `record`: kept - and true - while the record's messages
   * are held, on this server or another, to be posted with the rest; false
   * otherwise, for the caller to post it now. Kept in the order this is
   * called in, which is the order the messages were made: the first thing
   * it does is take its place in the record's line. Never throws.
   *
   * `stored` is the message as another App server would post it, should
   * this one stop before its turn: it waits in the line with it, and is
   * read only once the message has a place in a line in Valkey - so the
   * many messages about records nobody is creating cost nothing more.
   * Without it - or when it is larger than MAX_STORED_MESSAGE_BYTES - the
   * message waits on this server alone.
   */
  public static async keep(data: {
    record: WorkspaceRecord;
    post: KeptPost;
    stored?: StoredMessage | undefined;
  }): Promise<boolean> {
    const key: string | null = this.keyOf(data.record);

    if (!key) {
      return false;
    }

    const hold: Hold | undefined = HOLDS.get(key);

    if (hold) {
      await hold.isReady;

      if (!hold.isShared) {
        hold.kept.push(data.post);
        return true;
      }
    }

    // Its own id: the one server that claims it is the one that posts it.
    const messageId: string = randomUUID();

    // The record's line in Valkey, whichever server holds it.
    const ticket: number | null = WorkspaceCreatedMessageLine.isAvailable()
      ? await WorkspaceCreatedMessageLine.take(key, { messageId: messageId })
      : null;

    if (ticket === null || (ticket === 0 && hold && !hold.isReleased)) {
      /*
       * Valkey cannot be asked, or lost the line before the Created message
       * went out: a record this server holds keeps it here, posted after the
       * line. Anything else goes out at once.
       */
      if (hold) {
        hold.kept.push(data.post);
        return true;
      }

      return false;
    }

    if (ticket === 0) {
      // Not held anywhere, or no longer.
      return false;
    }

    // What another App server posts it from, should this one stop before its turn.
    const stored: string | null = this.storedText(data.stored);
    const isStored: boolean = stored
      ? await WorkspaceCreatedMessageLine.store(key, {
          ticket: ticket,
          messageId: messageId,
          stored: stored,
        })
      : false;

    WorkspaceCreatedMessageLine.wait({
      recordKey: key,
      ticket: ticket,
      messageId: messageId,
      isStored: isStored,
      post: data.post,
      isHeldHere: (): boolean => {
        return this.isHoldingLineHere(key);
      },
      heldForAtMostMs: this.HELD_FOR_AT_MOST_MS,
    });

    this.registerShutdownHandler();

    return true;
  }

  /*
   * The record's Created message has been posted - or will not be: the
   * messages kept are posted one after the other, in the order they were
   * made, and one made meanwhile joins the end of the line. On every
   * server, each posts its own in its turn. Settles once this server's are
   * posted and its hold is gone; a second call waits for the first. Never
   * throws: a message that fails is logged, and the next one is posted.
   */
  public static async postHeld(record: WorkspaceRecord): Promise<void> {
    const key: string | null = this.keyOf(record);

    if (!key) {
      return;
    }

    if (HOLDS.has(key)) {
      await this.letGo(key);
      return;
    }

    /*
     * A hold its create chain handed over (handOver), on this server or
     * another: the record's line in Valkey moves on from here.
     */
    await this.letGoHandedOver(key);
  }

  /*
   * The record's create chain hands what is left of it - its Created
   * message among it - to a job that may run on another App server
   * (RecordCreatedFollowUp, #12323), which lets the held messages go
   * there (postHeld). Its messages stay held, in the record's line in
   * Valkey, where every server sees them:
   *
   *   - this server goes on saying it holds the line (keepHeld) until it
   *     is released, from wherever: so it is never taken for a server that
   *     stopped, and its own messages wait for the Created message too;
   *   - a message made here from now on takes a ticket in the line like
   *     any other server's, and one Valkey could not take as it was made
   *     joins the line now, behind the rest;
   *   - the hold is still let go once it has lasted HELD_FOR_AT_MOST_MS,
   *     should the job never get to it.
   *
   * A hold only this server sees - Valkey had no line for it - could be
   * let go here alone, and nothing is left here to do so: it is let go now.
   * Never throws.
   */
  public static async handOver(record: WorkspaceRecord): Promise<void> {
    const key: string | null = this.keyOf(record);
    const hold: Hold | undefined = key ? HOLDS.get(key) : undefined;

    if (!key || !hold || hold.posting) {
      return;
    }

    await hold.isReady;

    if (HOLDS.get(key) !== hold || hold.posting) {
      return;
    }

    if (!hold.isShared) {
      await this.letGo(key);
      return;
    }

    HOLDS.delete(key);

    for (const post of hold.kept.splice(0)) {
      if (await this.keep({ record: record, post: post })) {
        continue;
      }

      try {
        await post();
      } catch (error) {
        logger.error(
          `Posting a message held for a record's Created message failed: ${error}`,
        );
      }
    }
  }

  /*
   * From now on this server also posts the messages another App server
   * kept and was killed before posting - an OOM kill, a lost node, SIGKILL
   * (#11235) - each in its turn and once, with `post`, from what that
   * server stored of it (keep's `stored`). Started as the App starts
   * (App/Index.ts), on every App server: the lines are looked after
   * whether or not this server has a message waiting in them. Nothing
   * without Valkey. A server shutting down stops.
   */
  public static takeOverForStoppedServers(post: StoredLinePost): void {
    WorkspaceCreatedMessageLine.lookAfterStoppedServers({
      post: post,
      heldForAtMostMs: (): number => {
        return this.HELD_FOR_AT_MOST_MS;
      },
    });

    this.registerShutdownHandler();
  }

  /*
   * This server shuts down. Its holds and lines go on by themselves for up
   * to SHUTDOWN_WAITS_AT_MOST_MS; then its holds are let go - their chains
   * stop with the server - and what still waits on it is posted now, out of
   * turn if need be, rather than lost with it. It takes over no other
   * server's messages from then on.
   */
  public static async postEverythingHeldHere(): Promise<void> {
    // A server shutting down takes over no other server's messages from now on.
    WorkspaceCreatedMessageLine.stopLookingAfterStoppedServers();

    const deadline: number = Date.now() + this.SHUTDOWN_WAITS_AT_MOST_MS;

    while (
      Date.now() < deadline &&
      (HOLDS.size > 0 || WorkspaceCreatedMessageLine.isAnyWaitingHere())
    ) {
      await new Promise<void>((resolve: () => void) => {
        setTimeout(resolve, WorkspaceCreatedMessageLine.ASKED_EVERY_MS);
      });
    }

    const holdsLetGo: Array<Promise<void>> = Array.from(HOLDS.keys()).map(
      (key: string): Promise<void> => {
        return this.letGo(key);
      },
    );

    await WorkspaceCreatedMessageLine.postEverythingNow();
    await Promise.all(holdsLetGo);
  }

  /*
   * A new hold of the record `key` names, by its create chain (`isTaken`)
   * or by the create that wrote it: its line opened in Valkey when Valkey
   * can be asked, this server's alone otherwise. Settles once Valkey has
   * answered. Never throws.
   */
  private static async startHold(
    key: string,
    record: WorkspaceRecord,
    isTaken: boolean,
  ): Promise<void> {
    let markReady: () => void = (): void => {
      // replaced below
    };

    const timer: ReturnType<typeof setTimeout> = setTimeout(() => {
      this.postHeld(record).catch((error: unknown) => {
        logger.error(
          `Posting the messages held for a record's Created message failed: ${error}`,
        );
      });
    }, this.HELD_FOR_AT_MOST_MS);

    // Never what keeps a process running.
    timer.unref?.();

    const hold: Hold = {
      isShared: false,
      isLineAsked: false,
      isReady: new Promise<void>((resolve: () => void) => {
        markReady = resolve;
      }),
      kept: [],
      isReleased: false,
      posting: null,
      timer: timer,
      isTaken: isTaken,
    };

    HOLDS.set(key, hold);

    try {
      if (WorkspaceCreatedMessageLine.isAvailable()) {
        hold.isLineAsked = true;
        hold.isShared = await WorkspaceCreatedMessageLine.start({
          recordKey: key,
          heldForAtMostMs: this.HELD_FOR_AT_MOST_MS,
        });
      }

      if (hold.isShared) {
        this.registerShutdownHandler();
      }
    } finally {
      markReady();
    }
  }

  // postHeld, for the record `key` names.
  private static async letGo(key: string): Promise<void> {
    const hold: Hold | undefined = HOLDS.get(key);

    if (!hold) {
      return;
    }

    if (!hold.posting) {
      clearTimeout(hold.timer);

      hold.posting = (async (): Promise<void> => {
        await hold.isReady;

        if (hold.isShared) {
          // Every server's messages may go now, each in its turn.
          await WorkspaceCreatedMessageLine.release(key);
          hold.isReleased = true;
          WorkspaceCreatedMessageLine.wake(key);
          await WorkspaceCreatedMessageLine.drained(key);
        } else if (hold.isLineAsked) {
          /*
           * Valkey's answer to opening the line was lost: it may have opened
           * it all the same, for other servers' messages to wait in, and
           * this server has said it holds it since. Let go there too.
           */
          await WorkspaceCreatedMessageLine.release(key);
        }

        hold.isReleased = true;

        while (hold.kept.length > 0) {
          const post: KeptPost = hold.kept.shift()!;

          try {
            await post();
          } catch (error) {
            logger.error(
              `Posting a message held for a record's Created message failed: ${error}`,
            );
          }
        }

        // Nothing left: from here on, a message about the record goes out at once.
        HOLDS.delete(key);
      })();
    }

    await hold.posting;
  }

  /*
   * What a kept message waits in the line with, as text: null when there is
   * nothing to store, it cannot be written, or it is larger than
   * MAX_STORED_MESSAGE_BYTES. Never throws.
   */
  private static storedText(stored: StoredMessage | undefined): string | null {
    if (!stored) {
      return null;
    }

    try {
      const text: string = JSON.stringify(stored());

      if (Buffer.byteLength(text, "utf8") > this.MAX_STORED_MESSAGE_BYTES) {
        logger.debug(
          "A message held for a record's Created message is too large to store: it waits on this server alone.",
        );
        return null;
      }

      return text;
    } catch (error) {
      logger.error(
        `A message held for a record's Created message could not be stored: ${error}. It waits on this server alone.`,
      );
      return null;
    }
  }

  /*
   * postHeld, for a record whose hold was handed over (handOver): its line
   * is released, wherever it was held, and this server's messages in it
   * are posted in their turn. Without Valkey there is nothing to let go.
   */
  private static async letGoHandedOver(key: string): Promise<void> {
    if (!WorkspaceCreatedMessageLine.isAvailable()) {
      return;
    }

    await WorkspaceCreatedMessageLine.release(key);
    WorkspaceCreatedMessageLine.wake(key);
    await WorkspaceCreatedMessageLine.drained(key);
  }

  // Whether this server holds the record's line in Valkey, not let go yet.
  private static isHoldingLineHere(key: string): boolean {
    const hold: Hold | undefined = HOLDS.get(key);

    if (!hold) {
      /*
       * Handed over (handOver): held for as long as this server says it
       * holds the line, until it is released from wherever.
       */
      return WorkspaceCreatedMessageLine.isHeldHere(key);
    }

    return hold.isShared && !hold.isReleased;
  }

  /*
   * Once this server keeps a line in Valkey, or takes over other servers'
   * messages: what waits on it is posted as it shuts down, rather than lost
   * with it, and it takes over nothing more.
   */
  private static registerShutdownHandler(): void {
    if (isShutdownHandlerRegistered) {
      return;
    }

    isShutdownHandlerRegistered = true;

    GracefulShutdown.registerHandler(
      "WorkspaceCreatedMessageFirst",
      ShutdownPriority.Buffers,
      (): Promise<void> => {
        return this.postEverythingHeldHere();
      },
    );
  }

  // The record a message is about, as one key: its kind and its id.
  private static keyOf(
    record: WorkspaceRecord | null | undefined,
  ): string | null {
    if (!record) {
      return null;
    }

    for (const field of RECORD_KEYS) {
      const id: unknown = record[field];

      if (id) {
        const text: string = String(id).trim().toLowerCase();

        if (text) {
          return `${field}:${text}`;
        }
      }
    }

    return null;
  }
}
