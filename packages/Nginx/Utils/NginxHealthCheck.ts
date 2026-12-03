import fs from "fs";
import ServerException from "Common/Types/Exception/ServerException";

const DEFAULT_NGINX_PID_FILE: string = "/var/run/nginx.pid";

export default class NginxHealthCheck {
  public static async checkLocalNginxReady(options?: {
    pidFilePath?: string | undefined;
    signalProcess?: ((pid: number, signal: number) => void) | undefined;
  }): Promise<void> {
    const pidFilePath: string =
      options?.pidFilePath ||
      process.env["NGINX_PID_FILE"] ||
      DEFAULT_NGINX_PID_FILE;

    let rawPid: string;
    try {
      rawPid = await fs.promises.readFile(pidFilePath, "utf8");
    } catch (err) {
      const code: string | undefined = (err as NodeJS.ErrnoException)?.code;
      if (code === "ENOENT") {
        /*
         * When running the sidecar outside a full nginx container (e.g. unit
         * tests or local dev), no PID file exists; do not fail readiness.
         */
        return;
      }
      throw new ServerException(
        `Unable to read nginx PID file at ${pidFilePath}: ${
          err instanceof Error ? err.message : String(err)
        }.`,
      );
    }

    const trimmed: string = rawPid.trim();
    const digitsOnly: RegExp = /^\d+$/;
    if (!digitsOnly.test(trimmed)) {
      throw new ServerException(
        `Invalid nginx PID file contents at ${pidFilePath}.`,
      );
    }

    const pid: number = Number.parseInt(trimmed, 10);
    if (!Number.isSafeInteger(pid) || pid <= 0) {
      throw new ServerException(
        `Invalid nginx master PID ${trimmed} in ${pidFilePath}.`,
      );
    }

    const signalProcess: (targetPid: number, signal: number) => void =
      options?.signalProcess ||
      ((targetPid: number, signal: number): void => {
        process.kill(targetPid, signal);
      });

    try {
      signalProcess(pid, 0);
    } catch (err) {
      const code: string | undefined = (err as NodeJS.ErrnoException)?.code;
      if (code === "EPERM") {
        // EPERM means the process exists, owned by another UID.
        return;
      }
      throw new ServerException(
        `Nginx master process (PID ${pid}) is not running.`,
      );
    }
  }
}
