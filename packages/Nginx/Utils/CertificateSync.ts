import logger from "Common/Server/Utils/Logger";
import ServiceUnavailableException from "Common/Types/Exception/ServiceUnavailableException";

/*
 * Whether this pod's TLS certificates are on disk yet: what nginx's
 * readiness waits for.
 *
 * nginx serves every certificate from files: the primary host's from
 * ServerCerts, and every custom domain's (a status page's, a dashboard's or
 * a form's) from StatusPageCerts, chosen by TLS server name. Three jobs copy
 * them there from Postgres. Both directories are emptyDirs in the Helm
 * chart, so a new pod starts with no certificates, and every custom domain
 * fails its TLS handshake on it until the jobs have run once.
 *
 * So readiness waits for each job's first copy since this process started,
 * and for nothing after it. From then on the files on disk keep serving,
 * whatever happens to Postgres. A database that is down, or a password
 * rotated under a running pod, only holds back new and renewed
 * certificates. It must not take the ingress, and every request to
 * OneUptime with it, out of its Service (issue #12032).
 *
 * Two limits keep the wait short:
 *   - A job whose first copy fails tries again after FIRST_COPY_RETRY_MS
 *     rather than at its next tick, which is fifteen minutes away for the
 *     custom domains.
 *   - Readiness stops waiting FIRST_COPY_GRACE_MS after the first copy
 *     began, and says so in the log. A pod that serves its custom domains
 *     late is better than an ingress that never comes up.
 */

export enum CertificateJob {
  PrimaryHost = "PrimaryHost",
  LetsEncrypt = "LetsEncrypt",
  Uploaded = "Uploaded",
}

const DESCRIPTIONS: Record<CertificateJob, string> = {
  [CertificateJob.PrimaryHost]: "the primary host's certificate",
  [CertificateJob.LetsEncrypt]:
    "the custom domains' Let's Encrypt certificates",
  [CertificateJob.Uploaded]: "the custom domains' uploaded certificates",
};

const LOG_ATTRIBUTES: { service: string; job: string } = {
  service: "ingress",
  job: "CertificateSync",
};

export interface CertificateCopy {
  job: CertificateJob;
  /*
   * One copy of the job's certificates from Postgres to disk. Resolves true
   * when it read everything it needed from Postgres; one domain whose files
   * could not be written does not count against it. Resolves false or
   * throws when it could not read them.
   */
  copy: () => Promise<boolean>;
}

type RetryTimer = ReturnType<typeof setTimeout>;

export default class CertificateSync {
  public static readonly FIRST_COPY_RETRY_MS: number = 15 * 1000;
  public static readonly FIRST_COPY_GRACE_MS: number = 5 * 60 * 1000;

  private static copiedJobs: Set<CertificateJob> = new Set<CertificateJob>();
  private static copyingJobs: Set<CertificateJob> = new Set<CertificateJob>();
  private static retryTimers: Map<CertificateJob, RetryTimer> = new Map<
    CertificateJob,
    RetryTimer
  >();
  private static firstCopyStartedAt: number | null = null;
  private static hasLoggedGraceOver: boolean = false;

  /*
   * One copy of a job's certificates: what the job's cron runs on every
   * tick. An error goes to the caller, and BasicCron logs it. Until the
   * job's first copy succeeds, a copy that fails is tried again after
   * FIRST_COPY_RETRY_MS. A copy that starts while another copy of the same
   * job is still running (a retry and a tick) leaves that one to finish.
   */
  public static async run(data: CertificateCopy): Promise<void> {
    if (this.copyingJobs.has(data.job)) {
      return;
    }

    if (this.firstCopyStartedAt === null) {
      this.firstCopyStartedAt = Date.now();
    }

    this.copyingJobs.add(data.job);

    try {
      if (await data.copy()) {
        this.markCopied(data.job);
      }
    } finally {
      this.copyingJobs.delete(data.job);

      if (!this.copiedJobs.has(data.job)) {
        this.retrySoon(data);
      }
    }
  }

  public static hasCopied(job: CertificateJob): boolean {
    return this.copiedJobs.has(job);
  }

  /*
   * nginx's readiness: throws until every job has copied its certificates
   * once, or until FIRST_COPY_GRACE_MS after the first copy began.
   */
  public static assertFirstCopyDone(): void {
    const waitingFor: Array<CertificateJob> = Object.values(
      CertificateJob,
    ).filter((job: CertificateJob) => {
      return !this.copiedJobs.has(job);
    });

    if (waitingFor.length === 0) {
      return;
    }

    if (
      this.firstCopyStartedAt !== null &&
      Date.now() - this.firstCopyStartedAt >= this.FIRST_COPY_GRACE_MS
    ) {
      if (!this.hasLoggedGraceOver) {
        this.hasLoggedGraceOver = true;
        logger.error(
          `Ready without ${this.describe(waitingFor)}: they could not be copied from the database in ${this.FIRST_COPY_GRACE_MS / 60000} minutes. Until they are, TLS fails for the domains whose certificates are not on disk. The jobs keep trying.`,
          LOG_ATTRIBUTES,
        );
      }

      return;
    }

    throw new ServiceUnavailableException(
      `Not ready: copying ${this.describe(waitingFor)} from the database to disk.`,
    );
  }

  // Back to a process that has copied nothing. For tests.
  public static reset(): void {
    for (const timer of this.retryTimers.values()) {
      clearTimeout(timer);
    }

    this.retryTimers.clear();
    this.copiedJobs.clear();
    this.copyingJobs.clear();
    this.firstCopyStartedAt = null;
    this.hasLoggedGraceOver = false;
  }

  private static markCopied(job: CertificateJob): void {
    if (this.copiedJobs.has(job)) {
      return;
    }

    this.copiedJobs.add(job);

    if (this.copiedJobs.size === Object.values(CertificateJob).length) {
      logger.info(
        "Every TLS certificate has been copied from the database to disk.",
        LOG_ATTRIBUTES,
      );
    }
  }

  private static retrySoon(data: CertificateCopy): void {
    if (this.retryTimers.has(data.job)) {
      return;
    }

    const timer: RetryTimer = setTimeout(() => {
      this.retryTimers.delete(data.job);

      this.run(data).catch((err: unknown) => {
        logger.error(
          `Could not copy ${DESCRIPTIONS[data.job]} from the database to disk. Trying again in ${this.FIRST_COPY_RETRY_MS / 1000} seconds.`,
          LOG_ATTRIBUTES,
        );
        logger.error(err, LOG_ATTRIBUTES);
      });
    }, this.FIRST_COPY_RETRY_MS);

    // A retry never keeps the process alive on its own.
    timer.unref?.();

    this.retryTimers.set(data.job, timer);
  }

  private static describe(jobs: Array<CertificateJob>): string {
    const descriptions: Array<string> = jobs.map((job: CertificateJob) => {
      return DESCRIPTIONS[job];
    });

    if (descriptions.length <= 1) {
      return descriptions.join("");
    }

    return `${descriptions.slice(0, -1).join(", ")} and ${descriptions[descriptions.length - 1]}`;
  }
}
