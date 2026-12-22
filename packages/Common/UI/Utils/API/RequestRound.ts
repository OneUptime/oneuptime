import RequestsInFlight from "./RequestsInFlight";

/*
 * A ROUND OF REQUESTS: EVERY REQUEST THE PAGE SENDS FROM THE ROUND'S START
 * UNTIL ALL OF THEM HAVE COME BACK.
 *
 * A dashboard refresh starts one as it tells its widgets to read again, and
 * says when they have all been told (allStarted): each widget sends its
 * reads as it is told. The round is over once allStarted was said and no
 * request it counted is still waiting for its answer, and none has been sent
 * in the quiet period after the last one came back: a read a widget sends
 * only once an earlier one has answered (a chart's fallback query, a
 * list's next page) is part of the same round.
 *
 * A request sent during the round for some other reason is counted too: the
 * round waits for it as well. And a request that never answers ends the
 * round at maxWaitInMs at the latest, so one stuck read cannot stop a
 * board's auto-refresh for good.
 */

export interface RequestRoundOptions {
  // How long the page must have no request of the round in flight.
  quietPeriodInMs: number;
  // The longest the round waits, from its start.
  maxWaitInMs: number;
}

export default class RequestRound {
  // Settles when the round is over. It never rejects.
  public readonly settled: Promise<void>;

  private readonly options: RequestRoundOptions;
  private resolveSettled: () => void = (): void => {
    // Replaced in the constructor, before anything can call it.
  };
  private pendingRequestCount: number = 0;
  private sentRequestCount: number = 0;
  private haveAllStarted: boolean = false;
  private isOver: boolean = false;
  private quietTimer: ReturnType<typeof setTimeout> | null = null;
  private maxWaitTimer: ReturnType<typeof setTimeout> | null = null;
  private readonly stopWatching: () => void;

  public constructor(options: RequestRoundOptions) {
    this.options = options;

    this.settled = new Promise<void>((resolve: () => void) => {
      this.resolveSettled = resolve;
    });

    this.stopWatching = RequestsInFlight.watch(
      (request: Promise<unknown>): void => {
        this.onRequestSent(request);
      },
    );

    this.maxWaitTimer = setTimeout(
      () => {
        this.maxWaitTimer = null;
        this.end();
      },
      Math.max(0, options.maxWaitInMs),
    );
  }

  /*
   * Everything the round was started for has been told to send its
   * requests: from now on, the round can be over.
   */
  public allStarted(): void {
    this.haveAllStarted = true;
    this.endWhenQuiet();
  }

  // Over now, whatever is still in flight: the page that started it is gone.
  public end(): void {
    if (this.isOver) {
      return;
    }

    this.isOver = true;
    this.stopWatching();
    this.clearQuietTimer();

    if (this.maxWaitTimer !== null) {
      clearTimeout(this.maxWaitTimer);
      this.maxWaitTimer = null;
    }

    this.resolveSettled();
  }

  public getIsOver(): boolean {
    return this.isOver;
  }

  // The requests the round has counted, and those still waiting for an answer.
  public getSentRequestCount(): number {
    return this.sentRequestCount;
  }

  public getPendingRequestCount(): number {
    return this.pendingRequestCount;
  }

  private onRequestSent(request: Promise<unknown>): void {
    if (this.isOver) {
      return;
    }

    this.sentRequestCount++;
    this.pendingRequestCount++;
    this.clearQuietTimer();

    const onAnswered: () => void = (): void => {
      this.pendingRequestCount--;
      this.endWhenQuiet();
    };

    // Answered or failed alike; the request's own caller sees its error.
    request.then(onAnswered, onAnswered);
  }

  private endWhenQuiet(): void {
    if (
      this.isOver ||
      !this.haveAllStarted ||
      this.pendingRequestCount > 0 ||
      this.quietTimer !== null
    ) {
      return;
    }

    this.quietTimer = setTimeout(
      () => {
        this.quietTimer = null;

        if (this.pendingRequestCount === 0) {
          this.end();
        }
      },
      Math.max(0, this.options.quietPeriodInMs),
    );
  }

  private clearQuietTimer(): void {
    if (this.quietTimer !== null) {
      clearTimeout(this.quietTimer);
      this.quietTimer = null;
    }
  }
}
