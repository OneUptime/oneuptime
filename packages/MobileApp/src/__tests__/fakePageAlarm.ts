import * as PageAlarm from "../notifications/pageAlarm";
import type { PageHeldBackBy, PageSound } from "../notifications/pageAlarm";
import {
  CRITICAL_ALERT_SOUND_OPTIONS,
  type CriticalAlertSoundOption,
} from "../notifications/criticalAlertSounds";

/*
 * A phone's alarm channels, as the app's native module (modules/page-alarm)
 * keeps them on Android and answers for them.
 *
 * An answer that flips from "may not interrupt Do Not Disturb" to "may" is
 * how the critical alert tests used to simulate "the responder granted Do Not
 * Disturb access" - and it let a real bug through: the stored channel does NOT
 * change when access is granted. These rules, from Android's own
 * PreferencesHelper.createNotificationChannel, are what decide it:
 *
 *   - A NEW channel written by the app keeps its bypass only if the app holds
 *     Do Not Disturb (notification policy) access at that moment; otherwise
 *     it is stored without, and without an error.
 *   - Writing an EXISTING channel changes its bypass only if the app holds the
 *     access AND the user has not changed any of that channel's settings.
 *   - A user changing a channel in system settings locks it: from then on the
 *     app cannot change it.
 *
 * The module writes every alarm channel when it is asked to prepare them, and
 * whenever it is asked about one.
 *
 * install() puts this phone behind notifications/pageAlarm.ts, so the code
 * under test talks to it exactly as it talks to the real one.
 */

export interface StoredAlarmChannel {
  bypassDnd: boolean;
  // The user changed it in system settings: the app can no longer.
  isUserChanged: boolean;
}

/** A page's sound on a phone where nothing is in its way. */
export function pageSound(overrides: Partial<PageSound> = {}): PageSound {
  return {
    channelId: "oncall_alarm",
    bypassesDoNotDisturb: true,
    hasDoNotDisturbAccess: true,
    heldBackBy: null,
    isSamsung: false,
    ...overrides,
  };
}

/** The same phone before anybody gave the app Do Not Disturb access. */
export function pageSoundWithoutAccess(
  overrides: Partial<PageSound> = {},
): PageSound {
  return pageSound({
    bypassesDoNotDisturb: false,
    hasDoNotDisturbAccess: false,
    ...overrides,
  });
}

export class FakePageAlarm {
  private readonly channels: Map<string, StoredAlarmChannel> = new Map();

  private readonly listeners: Set<() => void> = new Set();

  private hasDndAccess: boolean = false;

  private heldBackBy: PageHeldBackBy | null = null;

  // Whether the phone is a Samsung.
  public isSamsung: boolean = false;

  // The channels JavaScript asked about, by the server's names, in order.
  public readonly reads: Array<string> = [];

  public install(): void {
    jest
      .spyOn(PageAlarm, "preparePageAlarm")
      .mockImplementation(async (): Promise<void> => {
        this.writeChannels();
      });

    jest
      .spyOn(PageAlarm, "readPageSound")
      .mockImplementation(
        async (criticalChannelId: string): Promise<PageSound | null> => {
          this.reads.push(criticalChannelId);
          this.writeChannels();

          const channelId: string =
            FakePageAlarm.alarmChannel(criticalChannelId);

          return pageSound({
            channelId: channelId,
            bypassesDoNotDisturb: this.channels.get(channelId)!.bypassDnd,
            hasDoNotDisturbAccess: this.hasDndAccess,
            heldBackBy: this.heldBackBy,
            isSamsung: this.isSamsung,
          });
        },
      );

    jest
      .spyOn(PageAlarm, "onPhoneChange")
      .mockImplementation((listener: () => void): (() => void) => {
        this.listeners.add(listener);

        return (): void => {
          this.listeners.delete(listener);
        };
      });
  }

  public grantDoNotDisturbAccess(): void {
    this.hasDndAccess = true;
  }

  public revokeDoNotDisturbAccess(): void {
    this.hasDndAccess = false;
  }

  /*
   * The person puts the phone on Mute, turns alarms off in Do Not Disturb,
   * and so on - or undoes it (null) - with the app open.
   */
  public phoneChanges(heldBackBy: PageHeldBackBy | null): void {
    this.heldBackBy = heldBackBy;

    for (const listener of [...this.listeners]) {
      listener();
    }
  }

  public get listenerCount(): number {
    return this.listeners.size;
  }

  /*
   * The person changing a channel in system settings: anything about it,
   * which locks it against the app, and its bypass when that is named.
   */
  public userChangesChannel(
    id: string,
    changes: { bypassDnd?: boolean } = {},
  ): void {
    const stored: StoredAlarmChannel | undefined = this.channels.get(id);

    if (!stored) {
      throw new Error(`No channel ${id} to change`);
    }

    stored.isUserChanged = true;
    stored.bypassDnd = changes.bypassDnd ?? stored.bypassDnd;
  }

  public stored(id: string): StoredAlarmChannel | undefined {
    const channel: StoredAlarmChannel | undefined = this.channels.get(id);

    return channel ? { ...channel } : undefined;
  }

  /** The channel this phone plays a page on that names the server's. */
  private static alarmChannel(criticalChannelId: string): string {
    const isKnown: boolean = CRITICAL_ALERT_SOUND_OPTIONS.some(
      (option: CriticalAlertSoundOption): boolean => {
        return option.channelId === criticalChannelId;
      },
    );

    return isKnown
      ? criticalChannelId.replace("oncall_critical", "oncall_alarm")
      : "oncall_alarm";
  }

  private writeChannels(): void {
    for (const option of CRITICAL_ALERT_SOUND_OPTIONS) {
      const id: string = FakePageAlarm.alarmChannel(option.channelId);
      const existing: StoredAlarmChannel | undefined = this.channels.get(id);

      if (!existing) {
        this.channels.set(id, {
          bypassDnd: this.hasDndAccess,
          isUserChanged: false,
        });
      } else if (!existing.isUserChanged && this.hasDndAccess) {
        existing.bypassDnd = true;
      }
    }
  }
}
