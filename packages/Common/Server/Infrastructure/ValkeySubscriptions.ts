import GracefulShutdown, { ShutdownPriority } from "../Utils/GracefulShutdown";
import logger from "../Utils/Logger";
import Redis, { ClientType } from "./Redis";

/*
 * ONE CONNECTION HEARS EVERY CHANNEL THIS PROCESS LISTENS TO (#12177).
 *
 * A Valkey connection that has subscribed can do nothing else, so channels
 * are heard on a connection of their own. Each feature that listened made
 * one: the socket.io cluster bus (SocketIOCluster), access changes
 * (RealtimeAccessChanges), cache generation bumps (CacheGenerations) and
 * runner job signals (RunnerJobService) - up to four on an app server,
 * each with its own ready check, keepalive and reconnects, and after a
 * failover each reconnecting and subscribing again on its own. None needs
 * a connection to itself: one carries every channel, and each message
 * says which channel it came on.
 *
 * So they subscribe here. The connection is a duplicate of the app's,
 * made when the first channel is asked for and closed when the last one is
 * given up. A message goes to the handlers of its channel. When the
 * connection drops, onDown's listeners are told: nothing is heard until it
 * is back. Back, every channel is subscribed again, and then
 * onListeningAgain's listeners are told.
 */

export type ChannelHandler = (channel: string, message: string) => void;

export default abstract class ValkeySubscriptions {
  private static subscriber: ClientType | null = null;

  // The app's connection it is a duplicate of: when that is replaced, so is it.
  private static duplicateOf: ClientType | null = null;

  private static handlers: Map<string, Set<ChannelHandler>> = new Map<
    string,
    Set<ChannelHandler>
  >();

  // The channels Valkey acknowledged on this connection.
  private static subscribed: Set<string> = new Set<string>();

  // Up, with every channel in `subscribed` heard.
  private static listening: boolean = false;

  // This connection has listened at least once: a ready after it is a reconnect.
  private static hasListened: boolean = false;

  // onDown's listeners were told: onListeningAgain's are, once it hears again.
  private static listensAgain: boolean = false;

  private static downListeners: Set<() => void> = new Set<() => void>();
  private static upListeners: Set<() => void> = new Set<() => void>();
  private static shutdownRegistered: boolean = false;

  /*
   * Hears `channels` with `handler` from now on. Resolves once Valkey has
   * acknowledged them; rejects, hearing none of them, when Valkey is not
   * connected or refuses. A channel already acknowledged costs no command,
   * and resolves at once even while the connection is down: it is
   * subscribed again when the connection is back (isListening says when).
   */
  public static async subscribe(
    channels: Array<string>,
    handler: ChannelHandler,
  ): Promise<void> {
    for (const channel of channels) {
      const handlers: Set<ChannelHandler> =
        ValkeySubscriptions.handlers.get(channel) || new Set<ChannelHandler>();
      handlers.add(handler);
      ValkeySubscriptions.handlers.set(channel, handlers);
    }

    try {
      await ValkeySubscriptions.subscribeAll();
    } catch (err) {
      await ValkeySubscriptions.unsubscribe(channels, handler);
      throw err;
    }
  }

  /*
   * Stops hearing `channels` with `handler`. A channel no handler hears any
   * more is given up; with none left, the connection is closed. Everything
   * but the UNSUBSCRIBE itself is done before it returns its promise.
   */
  public static async unsubscribe(
    channels: Array<string>,
    handler: ChannelHandler,
  ): Promise<void> {
    const unheard: Array<string> = [];

    for (const channel of channels) {
      const handlers: Set<ChannelHandler> | undefined =
        ValkeySubscriptions.handlers.get(channel);

      if (!handlers) {
        continue;
      }

      handlers.delete(handler);

      if (handlers.size === 0) {
        ValkeySubscriptions.handlers.delete(channel);

        if (ValkeySubscriptions.subscribed.delete(channel)) {
          unheard.push(channel);
        }
      }
    }

    if (ValkeySubscriptions.handlers.size === 0) {
      ValkeySubscriptions.close();
      return;
    }

    const subscriber: ClientType | null = ValkeySubscriptions.subscriber;

    if (!subscriber || unheard.length === 0) {
      return;
    }

    try {
      await subscriber.unsubscribe(...unheard);
    } catch (err) {
      // What it still hears of them has no handler, and is dropped.
      logger.debug(err);
    }
  }

  /*
   * Whether the connection is up with every one of `channels` subscribed
   * (with none given: whether it is up).
   */
  public static isListening(channels: Array<string> = []): boolean {
    if (!ValkeySubscriptions.subscriber || !ValkeySubscriptions.listening) {
      return false;
    }

    return channels.every((channel: string): boolean => {
      return ValkeySubscriptions.subscribed.has(channel);
    });
  }

  // Told when the connection drops. Returns what stops telling it.
  public static onDown(listener: () => void): () => void {
    ValkeySubscriptions.downListeners.add(listener);

    return (): void => {
      ValkeySubscriptions.downListeners.delete(listener);
    };
  }

  /*
   * Told when the connection hears again after a drop, every channel
   * subscribed again. Returns what stops telling it.
   */
  public static onListeningAgain(listener: () => void): () => void {
    ValkeySubscriptions.upListeners.add(listener);

    return (): void => {
      ValkeySubscriptions.upListeners.delete(listener);
    };
  }

  /*
   * Closes the connection, telling no one: it was asked for. The handlers
   * stay, for the next subscribe.
   */
  public static close(): void {
    const subscriber: ClientType | null = ValkeySubscriptions.subscriber;

    ValkeySubscriptions.forgetConnection();
    ValkeySubscriptions.listensAgain = false;

    if (subscriber) {
      ValkeySubscriptions.disconnect(subscriber);
    }
  }

  // Forgets everything, the connection with it. For tests.
  public static reset(): void {
    ValkeySubscriptions.close();
    ValkeySubscriptions.handlers.clear();
    ValkeySubscriptions.downListeners.clear();
    ValkeySubscriptions.upListeners.clear();
  }

  // Subscribes every channel a handler hears that Valkey has not acknowledged.
  private static async subscribeAll(): Promise<void> {
    const subscriber: ClientType = ValkeySubscriptions.connection();

    const channels: Array<string> = Array.from(
      ValkeySubscriptions.handlers.keys(),
    ).filter((channel: string): boolean => {
      return !ValkeySubscriptions.subscribed.has(channel);
    });

    if (channels.length === 0) {
      return;
    }

    await subscriber.subscribe(...channels);

    // Closed or replaced meanwhile: what it acknowledged went with it.
    if (ValkeySubscriptions.subscriber !== subscriber) {
      throw new Error("The Valkey subscriber connection closed.");
    }

    /*
     * Acknowledged now, so the connection is up. Had it dropped meanwhile,
     * the client subscribed the channels it already had again before it
     * sent these, so they are heard too.
     */
    ValkeySubscriptions.acknowledged(channels);
    ValkeySubscriptions.heard();
  }

  private static connection(): ClientType {
    const client: ClientType | null = Redis.getClient();

    if (!client) {
      throw new Error("Valkey is not connected.");
    }

    const current: ClientType | null = ValkeySubscriptions.subscriber;

    /*
     * The app's connection was replaced: this one goes with it, as a drop,
     * and every channel is subscribed on a duplicate of the new one.
     */
    if (current && ValkeySubscriptions.duplicateOf !== client) {
      ValkeySubscriptions.dropped(current);
      ValkeySubscriptions.forgetConnection();
      ValkeySubscriptions.disconnect(current);
    }

    if (ValkeySubscriptions.subscriber) {
      return ValkeySubscriptions.subscriber;
    }

    const subscriber: ClientType = client.duplicate();

    subscriber.on("message", (channel: string, message: string): void => {
      // A connection given up hears nothing more.
      if (ValkeySubscriptions.subscriber !== subscriber) {
        return;
      }

      for (const handler of Array.from(
        ValkeySubscriptions.handlers.get(channel) || [],
      )) {
        try {
          handler(channel, message);
        } catch (err) {
          logger.error(err);
        }
      }
    });

    /*
     * The app's connection logs Valkey's errors as errors: this one's are
     * the same ones, while it reconnects.
     */
    subscriber.on("error", (err: Error): void => {
      logger.debug(err);
    });

    subscriber.on("close", (): void => {
      ValkeySubscriptions.dropped(subscriber);
    });

    /*
     * Ended without close() - the client gave up reconnecting: forgotten,
     * so the next subscribe makes a new one and subscribes every channel.
     */
    subscriber.on("end", (): void => {
      if (ValkeySubscriptions.subscriber !== subscriber) {
        return;
      }

      ValkeySubscriptions.dropped(subscriber);
      ValkeySubscriptions.forgetConnection();
    });

    subscriber.on("ready", (): void => {
      void ValkeySubscriptions.back(subscriber);
    });

    ValkeySubscriptions.subscriber = subscriber;
    ValkeySubscriptions.duplicateOf = client;

    if (!ValkeySubscriptions.shutdownRegistered) {
      ValkeySubscriptions.shutdownRegistered = true;

      GracefulShutdown.registerHandler(
        "ValkeySubscriptions",
        ShutdownPriority.DataStores,
        (): Promise<void> => {
          ValkeySubscriptions.close();
          return Promise.resolve();
        },
      );
    }

    return subscriber;
  }

  private static dropped(subscriber: ClientType): void {
    if (
      ValkeySubscriptions.subscriber !== subscriber ||
      !ValkeySubscriptions.listening
    ) {
      return;
    }

    ValkeySubscriptions.listening = false;
    ValkeySubscriptions.listensAgain = true;

    ValkeySubscriptions.tell(ValkeySubscriptions.downListeners);
  }

  /*
   * Ready again after a drop: every channel again, and then the listeners.
   * (The client subscribes those it had again by itself, but says nothing
   * of when Valkey has acknowledged them.)
   */
  private static async back(subscriber: ClientType): Promise<void> {
    if (
      ValkeySubscriptions.subscriber !== subscriber ||
      ValkeySubscriptions.listening ||
      !ValkeySubscriptions.hasListened
    ) {
      return;
    }

    const channels: Array<string> = Array.from(
      ValkeySubscriptions.handlers.keys(),
    );

    if (channels.length === 0) {
      return;
    }

    try {
      await subscriber.subscribe(...channels);
    } catch (err) {
      logger.debug(err);

      // The next subscribe sends every channel again.
      if (
        ValkeySubscriptions.subscriber === subscriber &&
        !ValkeySubscriptions.listening
      ) {
        ValkeySubscriptions.subscribed.clear();
      }

      return;
    }

    if (
      ValkeySubscriptions.subscriber !== subscriber ||
      ValkeySubscriptions.listening
    ) {
      return;
    }

    ValkeySubscriptions.acknowledged(channels);
    ValkeySubscriptions.heard();
  }

  // Those of `channels` a handler still hears count as subscribed.
  private static acknowledged(channels: Array<string>): void {
    for (const channel of channels) {
      if (ValkeySubscriptions.handlers.has(channel)) {
        ValkeySubscriptions.subscribed.add(channel);
      }
    }
  }

  private static heard(): void {
    ValkeySubscriptions.listening = true;
    ValkeySubscriptions.hasListened = true;

    if (ValkeySubscriptions.listensAgain) {
      ValkeySubscriptions.listensAgain = false;
      ValkeySubscriptions.tell(ValkeySubscriptions.upListeners);
    }
  }

  private static forgetConnection(): void {
    ValkeySubscriptions.subscriber = null;
    ValkeySubscriptions.duplicateOf = null;
    ValkeySubscriptions.subscribed.clear();
    ValkeySubscriptions.listening = false;
    ValkeySubscriptions.hasListened = false;
  }

  private static disconnect(subscriber: ClientType): void {
    try {
      subscriber.disconnect();
    } catch (err) {
      logger.debug(err);
    }
  }

  private static tell(listeners: Set<() => void>): void {
    for (const listener of Array.from(listeners)) {
      try {
        listener();
      } catch (err) {
        logger.error(err);
      }
    }
  }
}
