import net from "net";

/*
 * How long a connection this side has ended stays open for the far end to
 * close it, with nothing passing either way.
 */
export const FAR_END_CLOSE_GRACE_IN_MS: number = 2_000;

/*
 * A TCP connection that leaves no port behind.
 *
 * The end that closes a connection first keeps its port for about a minute
 * more (TIME_WAIT), and this machine has some 28,000 ports towards one
 * address and port, for all that is on it. So this socket is never the first
 * to close. Letting go of it while the far end is still open resets the
 * connection, which keeps no port. Ending it says nothing to the far end,
 * which has a moment to take the last bytes and close, and is reset then.
 */
export default class ResettingSocket extends net.Socket {
  private isReset: boolean = false;
  private resetError: Error | undefined = undefined;

  public constructor() {
    super();

    /*
     * Node gives up on one address of a name for the next, and closes its
     * handle without destroy(). The address may have connected while the
     * process was busy, which only the handle could tell.
     */
    this.on("connectionAttemptTimeout", (): void => {
      (
        this as unknown as { _handle?: { reset?: () => void } }
      )._handle?.reset?.();
    });
  }

  // Ends `socket`, this one or the TLS one over it, without telling the far end.
  public static endInSilence(
    socket: net.Socket,
    callback: (error?: Error | null) => void,
  ): void {
    socket.setTimeout(FAR_END_CLOSE_GRACE_IN_MS, (): void => {
      socket.destroy();
    });
    callback();
  }

  public override _final(callback: (error?: Error | null) => void): void {
    ResettingSocket.endInSilence(this, callback);
  }

  public override destroy(error?: Error): this {
    if (this.isReset || this.pending || this.readableEnded) {
      return super.destroy(error ?? this.resetError);
    }

    // Comes back to destroy() once the reset is asked for.
    this.isReset = true;
    this.resetError = error;
    return this.resetAndDestroy();
  }
}
