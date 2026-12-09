import { Green, Red, Yellow } from "Common/Types/BrandColors";
import Color from "Common/Types/Color";
import MigrationRunUtil, {
  MigrationRunPhase,
  MigrationRunRunner,
  MigrationRunSnapshot,
  MigrationRunStatus,
} from "Common/Types/Database/MigrationRun";
import ProgressBar, {
  ProgressBarSize,
} from "Common/UI/Components/ProgressBar/ProgressBar";
import Statusbubble from "Common/UI/Components/StatusBubble/StatusBubble";
import { getValueOrQuietDash } from "Common/UI/Components/Table/TableEmptyValue";
import { translationKey } from "Common/Types/Translator";
import {
  InstallKindWords,
  getInstallKindWords,
} from "Common/Types/InstallationHealth/InstallKindWords";
import { ServerInstallKind } from "Common/Types/ServerSetup/ServerSetupChecklist";
import { getPageServerInstallKind } from "Common/UI/Utils/ServerInstallKind";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import {
  CompactDuration,
  formatCompactDuration,
  formatCompactDurationAgo,
} from "Common/Utils/Milliseconds";
import React, { FunctionComponent, ReactElement, ReactNode } from "react";
import { formatHealthDateTime as formatDateTime } from "./HealthTime";

/*
 * THE LATEST RUN OF THE MIGRATIONS, ON THE MIGRATIONS PAGE (#12883).
 *
 * During a Kubernetes upgrade the old release's pods serve while the new
 * release's migrate Job applies its migrations, so this page is answered by
 * the old release, whose own migrations are all applied: it read "Up to
 * date" while the upgrade was stuck. The run's row (MigrationRun) says what
 * the Job is doing: the release, the step, the migration it is on and its
 * place, how long it has run, and how it ended. While it runs, the page
 * reads it again every 15 seconds (MIGRATION_RUN_REFRESH_MS).
 */

// How often the page reads a run that goes on again.
export const MIGRATION_RUN_REFRESH_MS: number = 15 * 1000;

/*
 * The block's heading, as the Migrations page's other sections have theirs:
 * a fix that sends the admin here names it ("under Latest migration run",
 * when OneUptime Health runs the pending migrations, #12802).
 */
export const MIGRATION_RUN_COPY: { title: string; description: string } = {
  title: translationKey("Latest migration run"),
  description: translationKey(
    "What the migrate Job, or OneUptime as it started, applied last. During an upgrade, these are the new release's migrations, while this release serves.",
  ),
};

// Whether `value` - the answer's `run` - is a run that goes on: the page follows it.
export const isMigrationRunGoingOn: (value: unknown) => boolean = (
  value: unknown,
): boolean => {
  const run: MigrationRunSnapshot | null = MigrationRunUtil.read(value);

  return Boolean(run) && run!.status === MigrationRunStatus.Running;
};

// "4m 05s", "1h 02m", "2d 5h": the two largest units a duration has.
export const compactDurationOf: (ms: number) => CompactDuration = (
  ms: number,
): CompactDuration => {
  const totalSeconds: number = Math.max(0, Math.floor(ms / 1000));
  const days: number = Math.floor(totalSeconds / 86400);
  const hours: number = Math.floor((totalSeconds % 86400) / 3600);
  const minutes: number = Math.floor((totalSeconds % 3600) / 60);
  const seconds: number = totalSeconds % 60;

  if (days > 0) {
    return { days: days, hours: hours };
  }

  if (hours > 0) {
    return { hours: hours, minutes: minutes };
  }

  if (minutes > 0) {
    return { minutes: minutes, seconds: seconds };
  }

  return { seconds: seconds };
};

// "10s ago", "3m ago", "2h ago": an age in the largest unit it has.
const compactAgeOf: (ms: number) => CompactDuration = (
  ms: number,
): CompactDuration => {
  const totalSeconds: number = Math.max(0, Math.floor(ms / 1000));

  if (totalSeconds >= 86400) {
    return { days: Math.floor(totalSeconds / 86400) };
  }

  if (totalSeconds >= 3600) {
    return { hours: Math.floor(totalSeconds / 3600) };
  }

  if (totalSeconds >= 60) {
    return { minutes: Math.floor(totalSeconds / 60) };
  }

  return { seconds: totalSeconds };
};

// A step's name, as the page calls it.
const PHASE_WORDS: Record<MigrationRunPhase, string> = {
  // A run that failed here was refused, and migrated nothing (#13116).
  [MigrationRunPhase.MajorVersionCheck]:
    "The check for a skipped major version",
  [MigrationRunPhase.PreUpgradeBackup]: "The backup before the upgrade",
  [MigrationRunPhase.PostgresSchema]: "PostgreSQL schema migrations",
  [MigrationRunPhase.ClickhouseSchema]: "ClickHouse tables and views",
  [MigrationRunPhase.DataMigration]: "Data migrations",
  [MigrationRunPhase.StartupMigration]: "Startup migrations",
};

const RUNNER_WORDS: Record<MigrationRunRunner, string> = {
  [MigrationRunRunner.MigrateJob]: "The migrate Job",
  [MigrationRunRunner.AppBoot]: "OneUptime, as it started",
};

/*
 * What to do about a run that stopped saying it goes on, by what applied
 * it. The migrate Job runs again once it is deleted and helm upgrade runs.
 * A run OneUptime applied as it started had no Job: the app applies the
 * migrations that are left when it starts again, on Docker Compose and on
 * Kubernetes with migrate.enabled: false alike.
 */
const STOPPED_WORDS: Record<MigrationRunRunner, string> = {
  [MigrationRunRunner.MigrateJob]: translationKey(
    "It stopped saying it goes on: what applied it was killed, or lost the database, before it could say how it ended. On Kubernetes, see why with kubectl describe job on the migrate Job, then delete the Job and run helm upgrade again.",
  ),
  [MigrationRunRunner.AppBoot]: translationKey(
    "It stopped saying it goes on: OneUptime was killed, or lost the database, before it could say how the run ended. OneUptime applied these migrations as it started, and applies the ones left when it starts again: see why it stopped in the app's log, then restart the app. On Docker Compose: npm run logs --services=app, then npm stop and npm start. On Kubernetes: kubectl describe pod on the pod under Applied by, then kubectl rollout restart on the app's Deployment.",
  ),
};

/*
 * The same, on the standalone quickstart (#13059), which has neither npm
 * nor kubectl: its app's log and its restart are commands of
 * compose.quickstart.yml. The migrate Job is Kubernetes' alone.
 */
export const MIGRATION_RUN_STOPPED_WORDS_ON: Readonly<
  Partial<Record<MigrationRunRunner, InstallKindWords>>
> = {
  [MigrationRunRunner.AppBoot]: {
    [ServerInstallKind.DockerComposeQuickstart]: translationKey(
      "It stopped saying it goes on: OneUptime was killed, or lost the database, before it could say how the run ended. OneUptime applied these migrations as it started, and applies the ones left when it starts again: see why it stopped in the app's log with docker compose -f compose.quickstart.yml logs app, then restart the app with docker compose -f compose.quickstart.yml restart app.",
    ),
  },
};

// What to do about a run that stopped, in the words of the page's install.
export const getMigrationRunStoppedWords: (
  runner: MigrationRunRunner,
  installKind: ServerInstallKind | undefined,
) => string = (
  runner: MigrationRunRunner,
  installKind: ServerInstallKind | undefined,
): string => {
  return getInstallKindWords({
    installKind: installKind,
    both: STOPPED_WORDS[runner],
    byInstallKind: MIGRATION_RUN_STOPPED_WORDS_ON[runner],
  });
};

const Row: FunctionComponent<{
  label: string;
  children: ReactNode;
  testId: string;
}> = (props: {
  label: string;
  children: ReactNode;
  testId: string;
}): ReactElement => {
  return (
    <div className="flex justify-between gap-4" data-testid={props.testId}>
      <span className="text-gray-500 flex-shrink-0">{props.label}</span>
      <span className="font-mono text-right break-all">{props.children}</span>
    </div>
  );
};

const MigrationRunBlock: FunctionComponent<{ run: unknown }> = (props: {
  run: unknown;
}): ReactElement => {
  const translator: Translator = useTranslator();
  const run: MigrationRunSnapshot | null = MigrationRunUtil.read(props.run);

  // Before a run was ever written, there is nothing to say.
  if (!run) {
    return <></>;
  }

  const isStopped: boolean = MigrationRunUtil.isStopped(run);
  const isRunning: boolean =
    run.status === MigrationRunStatus.Running && !isStopped;
  const text: (words: string) => string = (words: string): string => {
    return translator.translateText(words) as string;
  };
  const duration: (ms: number) => string = (ms: number): string => {
    return formatCompactDuration(translator, compactDurationOf(ms), {
      padsAfterTheFirst: true,
    });
  };

  let statusText: string = text("Done");
  let statusColor: Color = Green;

  if (isRunning) {
    statusText = text("Running");
    statusColor = Yellow;
  } else if (isStopped) {
    statusText = text("Stopped");
    statusColor = Red;
  } else if (run.status === MigrationRunStatus.Failed) {
    statusText = text("Failed");
    statusColor = Red;
  }

  const index: number | null = run.migrationIndex;
  const total: number | null = run.migrationTotal;
  const isPlaced: boolean =
    Boolean(run.migrationName) &&
    index !== null &&
    total !== null &&
    index >= 1 &&
    index <= total;
  const silentForMs: number = MigrationRunUtil.getSilentForMs(run);

  return (
    <div
      className="rounded-lg border border-gray-200 p-4"
      data-testid="migration-run"
      data-status={isStopped ? "Stopped" : run.status}
    >
      <div className="flex items-center justify-between gap-4">
        <div>
          <div className="text-sm font-semibold text-gray-900">
            {text(MIGRATION_RUN_COPY.title)}
          </div>
          <div className="text-xs text-gray-500 mt-0.5">
            {text(MIGRATION_RUN_COPY.description)}
          </div>
        </div>
        <Statusbubble
          text={statusText}
          isUserContent={true}
          color={statusColor}
          shouldAnimate={isRunning}
        />
      </div>

      <div className="mt-4 space-y-1 text-xs text-gray-600">
        <Row label={text("Release")} testId="migration-run-release">
          {run.appVersion}
        </Row>
        <Row label={text("Applied by")} testId="migration-run-runner">
          {run.hostName
            ? translator.translateTemplate(
                "{{runner}} on {{host}}",
                { runner: text(RUNNER_WORDS[run.runner]), host: run.hostName },
                { setsValuesApart: true },
              )
            : text(RUNNER_WORDS[run.runner])}
        </Row>
        {run.phase ? (
          <Row label={text("Step")} testId="migration-run-step">
            {text(PHASE_WORDS[run.phase])}
          </Row>
        ) : (
          <></>
        )}
        {run.migrationName ? (
          <Row label={text("Migration")} testId="migration-run-migration">
            {isPlaced
              ? translator.translateTemplate(
                  "{{name}} ({{index}} of {{total}})",
                  {
                    name: run.migrationName,
                    index: translator.formatNumber(index!),
                    total: translator.formatNumber(total!),
                  },
                  { setsValuesApart: true },
                )
              : run.migrationName}
          </Row>
        ) : (
          <></>
        )}
        <Row label={text("Started")} testId="migration-run-started">
          {getValueOrQuietDash(formatDateTime(run.startedAt))}
        </Row>
        <Row
          label={text(isRunning ? "Running for" : "Ran for")}
          testId="migration-run-elapsed"
        >
          {duration(MigrationRunUtil.getRunForMs(run))}
        </Row>
        {run.migrationName && run.status === MigrationRunStatus.Running ? (
          <Row
            label={text("This migration, for")}
            testId="migration-run-migration-elapsed"
          >
            {duration(MigrationRunUtil.getRunningForMs(run))}
          </Row>
        ) : (
          <></>
        )}
        {run.status === MigrationRunStatus.Running ? (
          <Row label={text("Last heard from")} testId="migration-run-heartbeat">
            {formatCompactDurationAgo(translator, compactAgeOf(silentForMs))}
          </Row>
        ) : (
          <></>
        )}
        {run.finishedAt ? (
          <Row label={text("Finished")} testId="migration-run-finished">
            {getValueOrQuietDash(formatDateTime(run.finishedAt))}
          </Row>
        ) : (
          <></>
        )}
      </div>

      {isPlaced && run.status === MigrationRunStatus.Running ? (
        <div className="mt-4" data-testid="migration-run-progress">
          <ProgressBar
            count={index! - 1}
            totalCount={total!}
            suffix="migrations applied"
            size={ProgressBarSize.Small}
          />
        </div>
      ) : (
        <></>
      )}

      {isStopped ? (
        <div
          className="mt-4 rounded-md border border-red-200 bg-red-50 px-3 py-2 text-xs text-red-700"
          data-testid="migration-run-stopped"
        >
          {text(
            getMigrationRunStoppedWords(run.runner, getPageServerInstallKind()),
          )}
        </div>
      ) : (
        <></>
      )}

      {run.status === MigrationRunStatus.Failed && run.errorMessage ? (
        <div
          className="mt-4 rounded-md border border-red-200 bg-red-50 p-3 text-xs font-mono text-red-700 whitespace-pre-wrap break-words"
          data-testid="migration-run-error"
        >
          {run.errorMessage}
        </div>
      ) : (
        <></>
      )}
    </div>
  );
};

export default MigrationRunBlock;
