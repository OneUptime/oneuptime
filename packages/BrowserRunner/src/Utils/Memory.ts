import fs from "fs";
import os from "os";

const UNLIMITED_CGROUP_THRESHOLD_BYTES: number = 2 ** 60;

const CGROUP_V2_ROOT: string = "/sys/fs/cgroup";
const CGROUP_V1_LIMIT: string = "/sys/fs/cgroup/memory/memory.limit_in_bytes";
const OWN_CGROUP_FILE: string = "/proc/self/cgroup";

const CGROUP_LIMIT_PATTERN: RegExp = /^[0-9]{1,15}$/;

export type ReadTextFile = (path: string) => string;

export default class MemoryUtil {
  /**
   * The memory limit of the container this process runs in, in bytes, or
   * null when it has none - or none this process can read.
   */
  public static getContainerMemoryLimitInBytes(
    readTextFile: ReadTextFile = (filePath: string): string => {
      return fs.readFileSync(filePath, "utf8");
    },
  ): number | null {
    let ownCgroup: string = "";

    try {
      // "0::<path>" is the process's cgroup v2; v1 hierarchies are numbered.
      ownCgroup =
        readTextFile(OWN_CGROUP_FILE)
          .split("\n")
          .find((line: string): boolean => {
            return line.startsWith("0::");
          })
          ?.slice("0::".length)
          .trim() || "";
    } catch {
      // Not Linux, or no /proc: only the fixed paths below can say.
    }

    for (const filePath of [
      `${CGROUP_V2_ROOT}${ownCgroup}/memory.max`,
      `${CGROUP_V2_ROOT}/memory.max`,
      CGROUP_V1_LIMIT,
    ]) {
      let value: string;

      try {
        value = readTextFile(filePath).trim();
      } catch {
        continue;
      }

      if (CGROUP_LIMIT_PATTERN.test(value) && Number(value) > 0) {
        return Number(value);
      }
    }

    return null;
  }

  public static getHostFreeMemoryInBytes(): number {
    return os.freemem();
  }

  public static getContainerAwareAvailableMemoryInBytes(): number {
    const hostFreeMemory: number = this.getHostFreeMemoryInBytes();
    const cgroupAvailableMemory: number | null =
      this.getCgroupAvailableMemoryInBytes();

    if (cgroupAvailableMemory === null) {
      return hostFreeMemory;
    }

    return Math.min(hostFreeMemory, cgroupAvailableMemory);
  }

  public static getCgroupAvailableMemoryInBytes(): number | null {
    // cgroup v2
    const v2Limit: number | null = this.readNumericFile(
      "/sys/fs/cgroup/memory.max",
    );
    const v2Usage: number | null = this.readNumericFile(
      "/sys/fs/cgroup/memory.current",
    );

    if (
      v2Limit &&
      v2Usage !== null &&
      v2Limit > 0 &&
      v2Limit < UNLIMITED_CGROUP_THRESHOLD_BYTES
    ) {
      return Math.max(v2Limit - v2Usage, 0);
    }

    // cgroup v1
    const v1Limit: number | null = this.readNumericFile(
      "/sys/fs/cgroup/memory/memory.limit_in_bytes",
    );
    const v1Usage: number | null = this.readNumericFile(
      "/sys/fs/cgroup/memory/memory.usage_in_bytes",
    );

    if (
      v1Limit &&
      v1Usage !== null &&
      v1Limit > 0 &&
      v1Limit < UNLIMITED_CGROUP_THRESHOLD_BYTES
    ) {
      return Math.max(v1Limit - v1Usage, 0);
    }

    return null;
  }

  private static readNumericFile(filePath: string): number | null {
    try {
      const rawValue: string = fs.readFileSync(filePath, "utf8").trim();

      if (!rawValue || rawValue === "max") {
        return null;
      }

      const value: number = Number(rawValue);

      if (!Number.isFinite(value) || value <= 0) {
        return null;
      }

      return value;
    } catch {
      return null;
    }
  }
}
