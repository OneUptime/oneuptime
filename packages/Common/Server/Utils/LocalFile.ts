import { PromiseRejectErrorFunction } from "../../Types/FunctionTypes";
import crypto from "crypto";
import fs from "fs";
import path from "path";
import CaptureSpan from "./Telemetry/CaptureSpan";

export interface WriteFileOptions {
  mode?: number | undefined;
  atomic?: boolean | undefined;
  ownerUser?: string | undefined;
}

interface UserIds {
  uid: number;
  gid: number;
}

export default class LocalFile {
  private static userIdCache: Map<string, UserIds | null> = new Map();

  private static async resolveUserIds(
    username: string,
  ): Promise<UserIds | null> {
    if (LocalFile.userIdCache.has(username)) {
      return LocalFile.userIdCache.get(username) || null;
    }

    try {
      const passwd: string = await fs.promises.readFile("/etc/passwd", "utf-8");
      for (const line of passwd.split("\n")) {
        const trimmed: string = line.trim();
        if (!trimmed || trimmed.startsWith("#")) {
          continue;
        }
        const parts: Array<string> = trimmed.split(":");
        if (parts[0] === username && parts.length >= 4) {
          const uid: number = Number.parseInt(parts[2] || "", 10);
          const gid: number = Number.parseInt(parts[3] || "", 10);
          if (Number.isInteger(uid) && Number.isInteger(gid)) {
            const ids: UserIds = { uid, gid };
            LocalFile.userIdCache.set(username, ids);
            return ids;
          }
        }
      }
    } catch {
      // /etc/passwd unavailable (e.g. non-POSIX platform); skip chown.
    }

    LocalFile.userIdCache.set(username, null);
    return null;
  }

  private static async applyOwnerIfRoot(
    filePath: string,
    ownerUser?: string | undefined,
  ): Promise<void> {
    if (
      !ownerUser ||
      typeof process.getuid !== "function" ||
      process.getuid() !== 0
    ) {
      return;
    }

    const ids: UserIds | null = await LocalFile.resolveUserIds(ownerUser);
    if (!ids) {
      return;
    }

    try {
      await fs.promises.chown(filePath, ids.uid, ids.gid);
    } catch {
      // Best-effort: restricted containers may disallow chown.
    }
  }
  @CaptureSpan()
  public static async copyDirectory(data: {
    source: string;
    destination: string;
  }): Promise<void> {
    const source: string = data.source;
    const destination: string = data.destination;

    // copy source to destination recursively
    return new Promise(
      (resolve: VoidFunction, reject: PromiseRejectErrorFunction) => {
        fs.cp(source, destination, { recursive: true }, (err: Error | null) => {
          if (err) {
            return reject(err);
          }
          resolve();
        });
      },
    );
  }

  @CaptureSpan()
  public static async copyFile(data: {
    source: string;
    destination: string;
  }): Promise<void> {
    return new Promise(
      (resolve: VoidFunction, reject: PromiseRejectErrorFunction) => {
        fs.copyFile(data.source, data.destination, (err: Error | null) => {
          if (err) {
            return reject(err);
          }
          resolve();
        });
      },
    );
  }

  @CaptureSpan()
  public static sanitizeFilePath(filePath: string): string {
    // remove double slashes
    return filePath.replace(/\/\//g, "/");
  }

  @CaptureSpan()
  public static getFileExtension(filePath: string): string {
    const fileExtention: Array<string> = filePath.split(".");
    return fileExtention[fileExtention.length - 1]?.toLowerCase() || "";
  }

  @CaptureSpan()
  public static async deleteFile(filePath: string): Promise<void> {
    if ((await this.doesFileExist(filePath)) === false) {
      return;
    }

    return new Promise(
      (resolve: VoidFunction, reject: PromiseRejectErrorFunction) => {
        fs.unlink(filePath, (err: Error | null) => {
          if (err) {
            return reject(err);
          }
          resolve();
        });
      },
    );
  }

  @CaptureSpan()
  public static async deleteDirectory(path: string): Promise<void> {
    if ((await this.doesDirectoryExist(path)) === false) {
      return;
    }

    return new Promise(
      (resolve: VoidFunction, reject: PromiseRejectErrorFunction) => {
        fs.rm(path, { recursive: true, force: true }, (err: Error | null) => {
          if (err) {
            return reject(err);
          }
          resolve();
        });
      },
    );
  }

  @CaptureSpan()
  public static async readDirectory(path: string): Promise<Array<fs.Dirent>> {
    return new Promise(
      (
        resolve: (entries: Array<fs.Dirent>) => void,
        reject: PromiseRejectErrorFunction,
      ) => {
        fs.readdir(
          path,
          { withFileTypes: true },
          (err: Error | null, entries: Array<fs.Dirent>) => {
            if (err) {
              return reject(err);
            }

            resolve(entries);
          },
        );
      },
    );
  }

  @CaptureSpan()
  public static async getListOfDirectories(path: string): Promise<string[]> {
    return new Promise(
      (
        resolve: (directories: string[]) => void,
        reject: PromiseRejectErrorFunction,
      ) => {
        fs.readdir(
          path,
          { withFileTypes: true },
          (err: Error | null, files: fs.Dirent[]) => {
            if (err) {
              return reject(err);
            }

            const directories: string[] = files
              .filter((file: fs.Dirent) => {
                return file.isDirectory();
              })
              .map((file: fs.Dirent) => {
                return file.name;
              });

            resolve(directories);
          },
        );
      },
    );
  }

  @CaptureSpan()
  public static async doesFileExist(path: string): Promise<boolean> {
    return new Promise(
      (
        resolve: (exists: boolean) => void,
        reject: PromiseRejectErrorFunction,
      ) => {
        fs.stat(path, (err: Error | null, stats: fs.Stats) => {
          if (err) {
            if ((err as any).code === "ENOENT") {
              return resolve(false);
            }
            return reject(err);
          }
          if (stats.isFile()) {
            return resolve(true);
          }
          return resolve(false);
        });
      },
    );
  }

  @CaptureSpan()
  public static async doesDirectoryExist(path: string): Promise<boolean> {
    return new Promise(
      (
        resolve: (exists: boolean) => void,
        reject: PromiseRejectErrorFunction,
      ) => {
        fs.stat(path, (err: Error | null, stats: fs.Stats) => {
          if (err) {
            if ((err as any).code === "ENOENT") {
              return resolve(false);
            }
            return reject(err);
          }
          if (stats.isDirectory()) {
            return resolve(true);
          }
          return resolve(false);
        });
      },
    );
  }

  @CaptureSpan()
  public static async deleteAllDataInDirectory(path: string): Promise<void> {
    if ((await this.doesDirectoryExist(path)) === false) {
      return;
    }

    return new Promise(
      (resolve: VoidFunction, reject: PromiseRejectErrorFunction) => {
        fs.rm(path, { recursive: true }, (err: Error | null) => {
          if (err) {
            return reject(err);
          }

          // now crate the directory again

          fs.mkdir(path, { recursive: true }, (err: Error | null) => {
            if (err) {
              return reject(err);
            }
            resolve();
          });
        });
      },
    );
  }

  @CaptureSpan()
  public static async makeDirectory(path: string): Promise<void> {
    return new Promise(
      (resolve: VoidFunction, reject: PromiseRejectErrorFunction) => {
        fs.mkdir(path, { recursive: true }, (err: Error | null) => {
          if (err) {
            return reject(err);
          }
          resolve();
        });
      },
    );
  }

  @CaptureSpan()
  public static async writeAtomically(
    filePath: string,
    data: string,
    options?: {
      mode?: number | undefined;
      ownerUser?: string | undefined;
    },
  ): Promise<void> {
    const directory: string = path.dirname(filePath);
    const filename: string = path.basename(filePath);
    const tempPath: string = path.join(
      directory,
      `.${filename}.${process.pid}.${crypto.randomBytes(6).toString("hex")}.tmp`,
    );

    try {
      await fs.promises.writeFile(tempPath, data, {
        encoding: "utf-8",
        ...(options?.mode !== undefined ? { mode: options.mode } : {}),
      });

      if (options?.mode !== undefined) {
        // Explicit chmod bypasses process umask so private keys are exact 0600.
        await fs.promises.chmod(tempPath, options.mode);
      }

      await LocalFile.applyOwnerIfRoot(tempPath, options?.ownerUser);

      await fs.promises.rename(tempPath, filePath);
    } catch (err) {
      try {
        await fs.promises.unlink(tempPath);
      } catch {
        // Ignore cleanup failure for temp file.
      }
      throw err;
    }
  }

  @CaptureSpan()
  public static async ensurePermissions(
    filePath: string,
    options: {
      mode: number;
      ownerUser?: string | undefined;
    },
  ): Promise<void> {
    try {
      const stats: fs.Stats = await fs.promises.stat(filePath);
      if ((stats.mode & 0o777) !== options.mode) {
        await fs.promises.chmod(filePath, options.mode);
      }
      await LocalFile.applyOwnerIfRoot(filePath, options.ownerUser);
    } catch {
      // File may not exist on disk (e.g. mocked tests) or be immutable; ignore.
    }
  }

  @CaptureSpan()
  public static async write(
    filePath: string,
    data: string,
    options?: WriteFileOptions,
  ): Promise<void> {
    if (options?.atomic) {
      await LocalFile.writeAtomically(filePath, data, {
        mode: options.mode,
        ownerUser: options.ownerUser,
      });
      return;
    }

    return new Promise(
      (resolve: VoidFunction, reject: PromiseRejectErrorFunction) => {
        fs.writeFile(
          filePath,
          data,
          options?.mode !== undefined ? { mode: options.mode } : {},
          (err: Error | null) => {
            if (err) {
              return reject(err);
            }
            resolve();
          },
        );
      },
    );
  }

  @CaptureSpan()
  public static async read(path: string): Promise<string> {
    return new Promise(
      (resolve: (data: string) => void, reject: PromiseRejectErrorFunction) => {
        fs.readFile(
          path,
          { encoding: "utf-8" },
          (err: Error | null, data: string) => {
            if (!err) {
              return resolve(data);
            }
            return reject(err);
          },
        );
      },
    );
  }

  @CaptureSpan()
  public static async readAsBuffer(path: string): Promise<Buffer> {
    return new Promise(
      (resolve: (data: Buffer) => void, reject: PromiseRejectErrorFunction) => {
        fs.readFile(path, (err: Error | null, data: Buffer) => {
          if (!err) {
            return resolve(data);
          }
          return reject(err);
        });
      },
    );
  }
}
