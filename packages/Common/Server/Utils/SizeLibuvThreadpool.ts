import { sizeThreadpool, ThreadpoolSizing } from "./LibuvThreadpool";
import os from "os";

/*
 * Sizes libuv's threadpool for the CPUs this process may use, when it is
 * imported (LibuvThreadpool says how and why). libuv reads the size once,
 * when the pool is first used, so this must run before anything uses it:
 *
 *   - a process imports it first, before any other module (the App's
 *     Index.ts does, and Tests/Server/Utils/LibuvThreadpool.test.ts checks
 *     that it stays first);
 *   - it imports nothing but os and LibuvThreadpool, which imports nothing.
 *
 * os.availableParallelism follows the container's CPU quota and the CPUs
 * it may run on.
 */
const sizing: ThreadpoolSizing = sizeThreadpool(
  process.env,
  os.availableParallelism(),
);

export default sizing;
