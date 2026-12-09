import DatabaseService from "./DatabaseService";
import Model from "../../Models/DatabaseModels/InstanceVapidKey";
import Encryption from "../Utils/Encryption";
import logger from "../Utils/Logger";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import VapidKeys, {
  VapidEnvironmentKeys,
  VapidKeyPair,
} from "../Utils/VapidKeys";
import ObjectID from "../../Types/ObjectID";

/*
 * The one row of InstanceVapidKey. A fixed id, so "store a key pair unless
 * one is stored" is a primary-key conflict Postgres settles by itself.
 */
export const INSTANCE_VAPID_KEY_ROW_ID: string =
  ObjectID.getZeroObjectID().toString();

export const UNUSABLE_VAPID_KEY_MESSAGE: string =
  "The InstanceVapidKey table holds no usable browser push key pair, so OneUptime pushes nothing to browsers. Delete its row and restart every OneUptime app and worker to make a new pair; then everybody registers their browsers for push notifications again. Or set VAPID_PUBLIC_KEY and VAPID_PRIVATE_KEY to a pair of your own.";

export const INSTALLATION_VAPID_KEYS_LOADED_MESSAGE: string =
  "VAPID_PUBLIC_KEY and VAPID_PRIVATE_KEY are not set, so browser notifications are pushed with this installation's own key pair, kept in the database.";

// What the app says at start when only one of the two keys is set.
export const describeOneVapidKeySet: (data: {
  set: string;
  missing: string;
}) => string = (data: { set: string; missing: string }): string => {
  return `${data.set} is set but ${data.missing} is not, so OneUptime pushes nothing to browsers: a browser takes a push only from the pair a key is part of. Set ${data.missing} to the other half of that pair, or remove ${data.set} to have OneUptime use a key pair of its own.`;
};

export class Service extends DatabaseService<Model> {
  public constructor() {
    super(Model);
  }

  /*
   * This installation's own browser push key pair, made by whichever
   * process asked first.
   *
   * Read first, so a process that finds a pair stored makes none. When none
   * is, a new pair is offered with "insert unless one is stored", and then
   * the stored one is read: a statement of its own, it sees a row another
   * process committed while the insert waited on it. So any number of app
   * and worker processes starting at once all come away with the same pair,
   * and a restart reads the one it had.
   *
   * Throws when the stored row holds no usable pair - a damaged or
   * hand-edited row, or one encrypted with another ENCRYPTION_SECRET -
   * rather than push with whatever it holds.
   */
  @CaptureSpan()
  public async getOrCreateKeyPair(): Promise<VapidKeyPair> {
    const stored: VapidKeyPair | null = await this.readStoredKeyPair();

    if (stored) {
      return stored;
    }

    const made: VapidKeyPair = VapidKeys.generateKeyPair();

    await this.getRepository().manager.query(
      `INSERT INTO "InstanceVapidKey" ("_id", "publicKey", "privateKey", "version")
        VALUES ($1, $2, $3, 1)
        ON CONFLICT ("_id") DO NOTHING`,
      [
        INSTANCE_VAPID_KEY_ROW_ID,
        made.publicKey,
        await Encryption.encrypt(made.privateKey),
      ],
    );

    const afterInsert: VapidKeyPair | null = await this.readStoredKeyPair();

    if (!afterInsert) {
      throw new Error(UNUSABLE_VAPID_KEY_MESSAGE);
    }

    return afterInsert;
  }

  /*
   * Run once by every App process at boot, right after it connects to
   * Postgres and before it serves a request or starts a worker
   * (App/Index.ts).
   *
   * An installation whose environment sets both VAPID keys pushes with
   * those, as it always did: nothing is read or written here. One that sets
   * neither pushes with its own pair from now on. One that sets one of them
   * is told which is missing.
   *
   * Never throws: without a pair, browser push is off - the server's setup
   * checklist says so - and everything else runs.
   */
  @CaptureSpan()
  public async loadVapidKeys(): Promise<void> {
    const environment: VapidEnvironmentKeys = VapidKeys.readEnvironment();

    if (environment.state === "both") {
      return;
    }

    if (environment.state === "one") {
      logger.warn(describeOneVapidKeySet(environment));
      return;
    }

    try {
      VapidKeys.useInstallationKeys(await this.getOrCreateKeyPair());
    } catch (err) {
      logger.warn(
        `OneUptime could not load or make its browser push key pair, so it pushes nothing to browsers until it restarts: ${
          err instanceof Error ? err.message : String(err)
        }`,
      );
      return;
    }

    logger.info(INSTALLATION_VAPID_KEYS_LOADED_MESSAGE);
  }

  /*
   * The stored pair, or null when no row is stored. Throws when the row
   * holds a key that does not read, or a pair that is not one.
   */
  private async readStoredKeyPair(): Promise<VapidKeyPair | null> {
    const rows: Array<{ publicKey?: unknown; privateKey?: unknown }> =
      await this.getRepository().manager.query(
        `SELECT "publicKey", "privateKey" FROM "InstanceVapidKey" WHERE "_id" = $1`,
        [INSTANCE_VAPID_KEY_ROW_ID],
      );

    const row: { publicKey?: unknown; privateKey?: unknown } | undefined =
      rows?.[0];

    if (!row) {
      return null;
    }

    if (
      typeof row.publicKey !== "string" ||
      typeof row.privateKey !== "string"
    ) {
      throw new Error(UNUSABLE_VAPID_KEY_MESSAGE);
    }

    let privateKey: string;

    try {
      privateKey = Encryption.looksEncrypted(row.privateKey)
        ? await Encryption.decrypt(row.privateKey)
        : row.privateKey;
    } catch {
      throw new Error(UNUSABLE_VAPID_KEY_MESSAGE);
    }

    const keyPair: VapidKeyPair = { publicKey: row.publicKey, privateKey };

    if (!VapidKeys.isKeyPair(keyPair)) {
      throw new Error(UNUSABLE_VAPID_KEY_MESSAGE);
    }

    return keyPair;
  }
}

export default new Service();
