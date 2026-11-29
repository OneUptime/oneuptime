import { execFileSync } from "child_process";
import fs from "fs";
import os from "os";
import path from "path";

/*
 * A SLOW NAMESERVER, AS dns.lookup MEETS IT (OneUptime issue #11558).
 *
 * dns.lookup runs getaddrinfo on one of libuv's threads, and the thread
 * waits there, blocked, until the nameserver answers. libuv has four of
 * them unless UV_THREADPOOL_SIZE says otherwise, and every fs call, zlib
 * stream and crypto call of the process, and the process's own lookups,
 * take turns on the same four. A slow nameserver therefore holds a thread
 * for as long as it takes to answer, from the moment the thread starts the
 * lookup; lookups past the pool's size wait for a thread, and so does
 * everything else behind them.
 *
 * This resolver does exactly that to a real thread of the real pool, with
 * no CPU spent and nothing leaving the machine. Each lookup is one write to
 * a FIFO of its own, which libuv runs on one of its threads; the write is
 * larger than the FIFO holds, so it blocks there once the FIFO is full,
 * until this "nameserver" drains it, `latencyInMs` after the write began.
 * A full FIFO is how the nameserver sees the lookup start, as a nameserver
 * sees a query arrive: one byte read off it says the write is under way,
 * and does not let it go, since a pipe's writer waits for a whole page to
 * free. Draining it lets the write finish, and the lookup answers from
 * `zone`.
 *
 * It counts what a test asserts: the names asked, the lookups answered, and
 * the most lookups that held a thread at once. Linux (mkfifo, and a pipe
 * that blocks its writer until a whole page frees).
 */

// More than a FIFO holds - 16 pages of 4 KiB - by one page.
const QUERY_BYTES: number = 64 * 1024 + 4 * 1024;

// How often the nameserver looks at its FIFOs.
const TICK_MS: number = 1;

// How many FIFOs are made at once, when the ones made are all in use.
const FIFOS_MADE_AT_ONCE: number = 256;

/*
 * How many lookups not started yet are looked at each tick: libuv runs its
 * queue in order, so only the first few can have started.
 */
const LOOKED_AT_PER_TICK: number = 32;

export interface ThreadpoolDnsResolverOptions {
  // How long the nameserver takes to answer a lookup, once it has started.
  latencyInMs: number;
  /*
   * What a name resolves to. A name it has nothing for does not exist
   * (ENOTFOUND), as a nameserver says.
   */
  zone: (hostname: string) => Array<string> | null;
}

interface Lookup {
  fifo: string;
  // The nameserver's end, read without blocking.
  readFd: number;
  // The lookup's end, written on one of libuv's threads.
  writeFd: number;
  // When the write began, as the nameserver saw it.
  startedAt?: number | undefined;
  /*
   * Answered: drained, so its write finishes and its thread is let go. It
   * no longer counts as holding one, though its callback may run later.
   */
  isAnswering: boolean;
  done: Promise<void>;
}

export default class ThreadpoolDnsResolver {
  // Every name asked, in the order asked, once per lookup.
  public readonly asked: Array<string> = [];

  private readonly latencyInMs: number;
  private readonly zone: (hostname: string) => Array<string> | null;
  private readonly directory: string;
  private readonly freeFifos: Array<string> = [];
  // The lookups under way, in the order asked.
  private readonly lookups: Set<Lookup> = new Set();
  private readonly drained: Buffer = Buffer.alloc(QUERY_BYTES);
  private readonly oneByte: Buffer = Buffer.alloc(1);
  private readonly query: Buffer = Buffer.alloc(QUERY_BYTES, 0x2e);
  private fifosMade: number = 0;
  private answeredCount: number = 0;
  private heldNow: number = 0;
  private mostHeldAtOnce: number = 0;
  private timer: ReturnType<typeof setInterval> | undefined = undefined;

  public constructor(options: ThreadpoolDnsResolverOptions) {
    this.latencyInMs = options.latencyInMs;
    this.zone = options.zone;
    this.directory = fs.mkdtempSync(
      path.join(os.tmpdir(), "oneuptime-slow-nameserver-"),
    );
  }

  // A ResolveHostnameFunction: holds one of libuv's threads until answered.
  public readonly resolve: (hostname: string) => Promise<Array<string>> =
    async (hostname: string): Promise<Array<string>> => {
      this.asked.push(hostname);

      const fifo: string = this.takeFifo();

      /*
       * The nameserver's end first, so the lookup's opens at once; the
       * lookup's end blocks, so its write waits for the nameserver.
       */
      const readFd: number = fs.openSync(
        fifo,
        fs.constants.O_RDONLY | fs.constants.O_NONBLOCK,
      );
      const writeFd: number = fs.openSync(fifo, fs.constants.O_WRONLY);

      let finish: () => void = (): void => {};
      let fail: (error: Error) => void = (): void => {};

      const lookup: Lookup = {
        fifo: fifo,
        readFd: readFd,
        writeFd: writeFd,
        isAnswering: false,
        done: new Promise<void>(
          (resolve: () => void, reject: (error: Error) => void): void => {
            finish = resolve;
            fail = reject;
          },
        ),
      };

      this.lookups.add(lookup);
      this.startTicking();

      // One write, run by libuv on one of its threads, as getaddrinfo is.
      fs.write(
        writeFd,
        this.query,
        0,
        this.query.length,
        null,
        (error: NodeJS.ErrnoException | null): void => {
          this.letGo(lookup);

          if (error) {
            fail(error);
            return;
          }

          finish();
        },
      );

      await lookup.done;

      const addresses: Array<string> | null = this.zone(hostname);

      if (!addresses) {
        throw Object.assign(new Error(`getaddrinfo ENOTFOUND ${hostname}`), {
          code: "ENOTFOUND",
        });
      }

      return [...addresses];
    };

  // How many lookups were answered.
  public getAnsweredCount(): number {
    return this.answeredCount;
  }

  // The most lookups that held one of libuv's threads at once.
  public getMostHeldAtOnce(): number {
    return this.mostHeldAtOnce;
  }

  // How many lookups hold a thread now.
  public getHeldNow(): number {
    return this.heldNow;
  }

  // Resolves once `count` lookups have been answered, or after `timeoutInMs`.
  public async waitForAnswered(
    count: number,
    timeoutInMs: number,
  ): Promise<void> {
    await this.waitFor((): boolean => {
      return this.answeredCount >= count;
    }, timeoutInMs);
  }

  // Resolves once `count` lookups hold a thread at once, or after `timeoutInMs`.
  public async waitForHeld(count: number, timeoutInMs: number): Promise<void> {
    await this.waitFor((): boolean => {
      return this.heldNow >= count;
    }, timeoutInMs);
  }

  /*
   * Answers every lookup still waiting, lets each thread go, and removes
   * the FIFOs: a test calls it when it is done with the nameserver.
   */
  public async close(): Promise<void> {
    const waiting: Array<Lookup> = Array.from(this.lookups);

    for (const lookup of waiting) {
      this.answer(lookup);
    }

    this.startTicking();

    await Promise.allSettled(
      waiting.map((lookup: Lookup): Promise<void> => {
        return lookup.done;
      }),
    );

    this.stopTicking();
    fs.rmSync(this.directory, { recursive: true, force: true });
  }

  private takeFifo(): string {
    if (this.freeFifos.length === 0) {
      const made: Array<string> = [];

      for (let index: number = 0; index < FIFOS_MADE_AT_ONCE; index++) {
        made.push(path.join(this.directory, `lookup-${this.fifosMade++}`));
      }

      execFileSync("mkfifo", made);
      this.freeFifos.push(...made);
    }

    return this.freeFifos.pop()!;
  }

  private startTicking(): void {
    if (this.timer === undefined) {
      this.timer = setInterval((): void => {
        this.onTick();
      }, TICK_MS);
    }
  }

  private stopTicking(): void {
    if (this.timer !== undefined) {
      clearInterval(this.timer);
      this.timer = undefined;
    }
  }

  private onTick(): void {
    const now: number = Date.now();
    let lookedAt: number = 0;

    for (const lookup of this.lookups) {
      if (lookup.startedAt === undefined && !lookup.isAnswering) {
        if (lookedAt >= LOOKED_AT_PER_TICK) {
          continue;
        }

        lookedAt++;

        // A byte in the FIFO: the lookup's write is under way on a thread.
        if (this.readSome(lookup, this.oneByte) > 0) {
          lookup.startedAt = now;
          this.heldNow++;
          this.mostHeldAtOnce = Math.max(this.mostHeldAtOnce, this.heldNow);
        }

        continue;
      }

      if (
        !lookup.isAnswering &&
        lookup.startedAt !== undefined &&
        now - lookup.startedAt >= this.latencyInMs
      ) {
        this.answer(lookup);
      }

      if (lookup.isAnswering) {
        // Drained, the write finishes and its thread is let go.
        while (this.readSome(lookup, this.drained) > 0) {
          // Read until the FIFO is empty for now.
        }
      }
    }

    if (this.lookups.size === 0) {
      this.stopTicking();
    }
  }

  // What could be read off the nameserver's end now: 0 when it is empty.
  private readSome(lookup: Lookup, into: Buffer): number {
    try {
      return fs.readSync(lookup.readFd, into, 0, into.length, null);
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "EAGAIN") {
        return 0;
      }

      throw error;
    }
  }

  // From now on it is drained, and its thread goes as its write finishes.
  private answer(lookup: Lookup): void {
    if (lookup.isAnswering) {
      return;
    }

    lookup.isAnswering = true;

    if (lookup.startedAt !== undefined) {
      this.heldNow = Math.max(0, this.heldNow - 1);
    }
  }

  private letGo(lookup: Lookup): void {
    if (!this.lookups.delete(lookup)) {
      return;
    }

    // A write that failed was never answered: it holds no thread now.
    this.answer(lookup);
    this.answeredCount++;

    fs.closeSync(lookup.writeFd);
    fs.closeSync(lookup.readFd);
    this.freeFifos.push(lookup.fifo);
  }

  private async waitFor(
    isMet: () => boolean,
    timeoutInMs: number,
  ): Promise<void> {
    const deadline: number = Date.now() + timeoutInMs;

    while (!isMet() && Date.now() < deadline) {
      await new Promise<void>((resolve: () => void): void => {
        setTimeout(resolve, 5);
      });
    }
  }
}
