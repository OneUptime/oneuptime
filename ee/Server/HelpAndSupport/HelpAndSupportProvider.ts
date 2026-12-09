import GlobalConfig from "Common/Models/DatabaseModels/GlobalConfig";
import GlobalConfigService from "Common/Server/Services/GlobalConfigService";
import logger from "Common/Server/Utils/Logger";
import {
  HelpAndSupportSettings,
  HelpItemChange,
  getDefaultHelpAndSupportSettings,
  readHelpAndSupportSettings,
  toHelpAndSupportJSON,
  withHelpItemChanged,
} from "Common/Types/HelpAndSupport/HelpAndSupport";
import { withSeededItemsKept } from "Common/Types/HelpAndSupport/HelpAndSupportSeed";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";

/*
 * WHERE THIS SERVER SENDS ITS PEOPLE FOR HELP, ON THE ENTERPRISE SERVER
 * (#10864-#10866).
 *
 * The rules are pure (Common/Types/HelpAndSupport/HelpAndSupport); this reads
 * what an admin saved (GlobalConfig.helpAndSupport) and writes what an admin
 * changes on Admin Dashboard > Settings > Help and Support.
 *
 * Every page's env.js, every single sign-on screen that needs an invitation
 * and every Give feedback asks, so what is saved is kept for
 * HELP_AND_SUPPORT_CACHE_TTL_MS. A write here takes effect on this server at
 * once; another server's copy runs out within the TTL.
 *
 * A read that fails keeps the settings read before, so a database hiccup
 * never puts a server's own links back to OneUptime's for a moment. Only a
 * server that has not read them once answers every default until it can.
 */

export const HELP_AND_SUPPORT_CACHE_TTL_MS: number = 30_000;

interface CachedSettings {
  settings: HelpAndSupportSettings;
  readAt: number;
}

export class HelpAndSupportProvider {
  private cached: CachedSettings | null = null;
  private lastRead: HelpAndSupportSettings | null = null;
  /*
   * Bumped by every write or forget, so a read that was on the wire when the
   * settings changed answers its own caller but never puts the old ones back.
   */
  private generation: number = 0;

  // The time, in milliseconds (tests replace it).
  public now(): number {
    return Date.now();
  }

  // What an admin saved, as it is stored (tests replace it).
  public async readStored(): Promise<unknown> {
    const config: GlobalConfig | null = await GlobalConfigService.findOneById({
      id: ObjectID.getZeroObjectID(),
      select: { helpAndSupport: true },
      props: { isRoot: true },
    });

    return config?.helpAndSupport || null;
  }

  // Stores what an admin saved (tests replace it).
  public async writeStored(settings: JSONObject): Promise<void> {
    await GlobalConfigService.writeHelpAndSupport(settings);
  }

  /*
   * Preloads the settings at boot. Never throws: a failed read is logged and
   * retried on the next ask.
   */
  public async refresh(): Promise<void> {
    this.forget();
    await this.getSettings();
  }

  /*
   * The settings, kept for HELP_AND_SUPPORT_CACHE_TTL_MS. On a failed read,
   * the ones read before, or every default when none were.
   */
  public async getSettings(): Promise<HelpAndSupportSettings> {
    const now: number = this.now();

    if (
      this.cached &&
      now - this.cached.readAt < HELP_AND_SUPPORT_CACHE_TTL_MS
    ) {
      return this.cached.settings;
    }

    const generation: number = this.generation;

    try {
      const settings: HelpAndSupportSettings = readHelpAndSupportSettings(
        await this.readStored(),
      );

      if (generation === this.generation) {
        this.cached = { settings: settings, readAt: now };
        this.lastRead = settings;
      }

      return settings;
    } catch (err) {
      logger.warn(
        `Could not read where this server sends people for help; ${
          this.lastRead
            ? "keeping the settings read before"
            : "showing OneUptime's own until they can be read"
        }.`,
      );
      logger.warn(err);

      return this.lastRead || getDefaultHelpAndSupportSettings();
    }
  }

  /*
   * Changes one item, read fresh first so a change another admin made since
   * is kept, and answers the settings as they now stand. The change was
   * checked by readHelpItemChange; it is checked again on the way in, as
   * everything stored is (readHelpAndSupportSettings).
   */
  public async save(change: HelpItemChange): Promise<HelpAndSupportSettings> {
    const stored: unknown = await this.readStored();
    const current: HelpAndSupportSettings = readHelpAndSupportSettings(stored);

    const next: HelpAndSupportSettings = readHelpAndSupportSettings(
      toHelpAndSupportJSON(withHelpItemChanged(current, change)),
    );

    /*
     * Which items were set from the server's configuration is kept for the
     * page (#10938), but for the one changed now: it is the admin's own.
     */
    await this.writeStored(
      withSeededItemsKept({
        stored: stored,
        next: next,
        changedItem: change.item,
      }),
    );

    this.generation++;
    this.cached = { settings: next, readAt: this.now() };
    this.lastRead = next;

    return next;
  }

  // Forgets this server's copy (after a write elsewhere or in tests).
  public forget(): void {
    this.generation++;
    this.cached = null;
  }
}

export default new HelpAndSupportProvider();
