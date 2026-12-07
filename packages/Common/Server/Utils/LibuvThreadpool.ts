/*
 * LIBUV'S THREADPOOL, SIZED FOR THE CPUS A PROCESS MAY USE (#12172).
 *
 * Node runs part of its work on libuv's threadpool, off the event loop:
 *   - every zlib stream, which includes the gzip and deflate request bodies
 *     the API inflates (OTLP and the other ingest routes);
 *   - scrypt, which verifies a password at every sign-in (PasswordHash);
 *   - async fs, which includes the dashboard's static files;
 *   - dns.lookup, behind every outbound connection by name.
 * The pool has four threads unless UV_THREADPOOL_SIZE says otherwise, and
 * nothing set it. So a pod with 8 CPUs ran all of that on four threads.
 * A burst of 100 sign-ins (scrypt, ~50 ms each) held all four for a second
 * or more, and every request body waited behind it to be inflated.
 *
 * libuv reads UV_THREADPOOL_SIZE once, when the pool is first used. So a
 * process sizes it before anything uses the pool: SizeLibuvThreadpool,
 * which the App's Index.ts imports first, runs sizeThreadpool. It reads
 * nothing but this file and os.
 *
 * The size is twice the CPUs the process may use (os.availableParallelism:
 * the cgroup's CPU quota and the CPUs it may run on), at least libuv's
 * four and at most 64. Twice, because a thread is not always busy on a CPU
 * either: a lookup or a read waits on others. At least four, because on a
 * pod with one or two CPUs more threads only take CPU from the event loop
 * (8 threads inflated 5% to 20% fewer bodies there than 4). Measured in
 * containers limited to 1, 2, 4 and 8 CPUs, see #12172.
 *
 * What a bigger pool buys is room: a body to inflate no longer waits for
 * a thread behind a burst of sign-ins (which PasswordHash also holds to
 * half the pool). It does not inflate more bodies a second: with 4 or 8
 * CPUs, 4, 8 and 16 threads all inflated about 3,000 bodies of 300 KB a
 * second: the event loop, not the pool, set that rate.
 *
 * An operator's UV_THREADPOOL_SIZE wins (Helm: <service>.extraEnv), when it
 * is a number of threads. Anything else (libuv would read "abc" as one
 * thread, and "-1" as 1024) is replaced with the size for the CPUs.
 */

// libuv's own size when UV_THREADPOOL_SIZE is unset.
export const LIBUV_DEFAULT_THREADPOOL_SIZE: number = 4;

// The most libuv takes.
export const LIBUV_MAX_THREADPOOL_SIZE: number = 1024;

// The most this sizing gives, however many CPUs.
export const MAX_THREADPOOL_SIZE_FOR_CPUS: number = 64;

export const THREADPOOL_SIZE_VARIABLE: string = "UV_THREADPOOL_SIZE";

/*
 * The number of threads `value` asks for, as libuv reads a number: null
 * when it is unset or is no number of threads (blank, not a number, zero
 * or below). At most LIBUV_MAX_THREADPOOL_SIZE.
 */
export function readThreadpoolSize(value: string | undefined): number | null {
  const size: number = parseInt((value || "").trim(), 10);

  if (!Number.isInteger(size) || size < 1) {
    return null;
  }

  return Math.min(size, LIBUV_MAX_THREADPOOL_SIZE);
}

/*
 * libuv's threadpool, as this process runs it: UV_THREADPOOL_SIZE, and
 * four when unset or unreadable.
 */
export function getThreadpoolSize(
  value: string | undefined = process.env[THREADPOOL_SIZE_VARIABLE],
): number {
  return readThreadpoolSize(value) ?? LIBUV_DEFAULT_THREADPOOL_SIZE;
}

// The pool for `cpus` CPUs: twice them, from 4 to 64.
export function getThreadpoolSizeForCpus(cpus: number): number {
  const usable: number =
    Number.isFinite(cpus) && cpus >= 1 ? Math.floor(cpus) : 1;

  return Math.min(
    MAX_THREADPOOL_SIZE_FOR_CPUS,
    Math.max(LIBUV_DEFAULT_THREADPOOL_SIZE, usable * 2),
  );
}

export interface ThreadpoolSizing {
  // The threads libuv starts the pool with.
  size: number;
  // The CPUs the process may use.
  cpus: number;
  // Who chose the size: the operator's UV_THREADPOOL_SIZE, or the CPUs.
  setBy: "operator" | "cpus";
  // An operator's UV_THREADPOOL_SIZE that was no number of threads, replaced.
  replacedValue?: string | undefined;
}

/*
 * Sizes the pool: writes UV_THREADPOOL_SIZE into `env` (process.env) as the
 * plain number libuv will read. Takes effect only before the pool is first
 * used (see above).
 */
export function sizeThreadpool(
  env: Record<string, string | undefined>,
  cpus: number,
): ThreadpoolSizing {
  const asked: string | undefined = env[THREADPOOL_SIZE_VARIABLE];
  const askedSize: number | null = readThreadpoolSize(asked);
  const size: number = askedSize ?? getThreadpoolSizeForCpus(cpus);

  env[THREADPOOL_SIZE_VARIABLE] = String(size);

  return {
    size: size,
    cpus: cpus,
    setBy: askedSize === null ? "cpus" : "operator",
    // A blank one too: libuv would read it as one thread.
    replacedValue:
      askedSize === null && asked !== undefined ? asked : undefined,
  };
}

// The line a process logs when it starts.
export function describeThreadpoolSizing(sizing: ThreadpoolSizing): string {
  const cpus: string = `${sizing.cpus} CPU${sizing.cpus === 1 ? "" : "s"}`;

  if (sizing.setBy === "operator") {
    return `libuv threadpool: ${sizing.size} threads, as UV_THREADPOOL_SIZE asks (this process may use ${cpus}).`;
  }

  const replaced: string =
    sizing.replacedValue !== undefined
      ? ` UV_THREADPOOL_SIZE="${sizing.replacedValue}" is not a number of threads, so it was replaced.`
      : "";

  return `libuv threadpool: ${sizing.size} threads for the ${cpus} this process may use (UV_THREADPOOL_SIZE overrides it).${replaced}`;
}
