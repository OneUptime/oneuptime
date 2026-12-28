import {
  INSTALLATION_HEALTH_ADMIN_PATHS,
  InstallationHealthFinding,
  InstallationHealthFindingId,
} from "./InstallationHealth";
import { TelemetryIngestLossReason } from "../Telemetry/TelemetryIngestLossReason";

/*
 * WHERE A FINDING TAKES THE ADMIN (#12785), IN THE ADMIN DASHBOARD AND IN
 * EVERY ALERT ABOUT IT (#12789, #12790).
 *
 * Each finding names the page it is fixed on (adminPath), and its title
 * links there. Three of those pages draw the Enterprise Edition's live
 * dashboards: PostgreSQL, Valkey and Background Queues. The Community
 * Edition shows an upsell in their place, so a title that linked one
 * offered a license where the admin looked for what was wrong.
 *
 * Two of them now draw, on every edition, what some findings need: the
 * PostgreSQL page its lock waits, the Background Queues page the jobs that
 * failed and why (#13558). Where the Enterprise Edition's dashboard is not
 * drawn, a title links one of these pages only for the findings it draws,
 * whose fixes name what to read there; every other finding's title is no
 * link, and its words, fix and guide say the rest. Where the dashboard is drawn,
 * every title links its page, as it did.
 *
 * The Admin Dashboard's FindingLink reads it with the plugins its build
 * ships; an alert about a finding - a push, an alert destination - with
 * the server's edition, and takes the admin to OneUptime Health's
 * overview where the title is no link (getFindingAlertPath).
 *
 * Pure, with no Node or browser APIs.
 */

// The Admin Dashboard's plugins that draw the dashboards of these pages.
export type EnterpriseHealthPagePlugin =
  | "HealthPostgres"
  | "HealthRedis"
  | "HealthQueues";

export interface EnterpriseHealthPage {
  path: string;
  // The plugin that draws the page's dashboard: absent on the Community Edition.
  plugin: EnterpriseHealthPagePlugin;
  // The findings the page draws on every edition: a catalogue ID, or a finding's own.
  drawnOnEveryEdition: ReadonlyArray<string>;
}

export const ENTERPRISE_HEALTH_PAGES: ReadonlyArray<EnterpriseHealthPage> = [
  {
    path: INSTALLATION_HEALTH_ADMIN_PATHS.postgres,
    plugin: "HealthPostgres",
    // Under Lock waits.
    drawnOnEveryEdition: [
      InstallationHealthFindingId.PostgresBlockedQueries,
      `${InstallationHealthFindingId.TelemetryLost}-${TelemetryIngestLossReason.ScrubRulesUnreadable}`,
    ],
  },
  {
    path: INSTALLATION_HEALTH_ADMIN_PATHS.redis,
    plugin: "HealthRedis",
    drawnOnEveryEdition: [],
  },
  {
    path: INSTALLATION_HEALTH_ADMIN_PATHS.queues,
    plugin: "HealthQueues",
    // Under Background jobs that failed (#13558), and under Why jobs failed.
    drawnOnEveryEdition: [
      InstallationHealthFindingId.BackgroundJobsFailing,
      InstallationHealthFindingId.QueueBacklog,
      `${InstallationHealthFindingId.TelemetryLost}-${TelemetryIngestLossReason.BodyExpired}`,
    ],
  },
];

// Whether a finding is the one named, or one of its kind ("queue-backlog-<queue>").
const isFindingOf: (findingId: string, id: string) => boolean = (
  findingId: string,
  id: string,
): boolean => {
  return findingId === id || findingId.startsWith(`${id}-`);
};

/*
 * The page a finding's title links: its adminPath, unless the page draws
 * an upsell in place of anything about it. isPluginShown says whether a
 * page draws its Enterprise plugin.
 */
export const getFindingLinkPath: (data: {
  finding: Pick<InstallationHealthFinding, "id" | "adminPath">;
  isPluginShown: (plugin: EnterpriseHealthPagePlugin) => boolean;
}) => string | null = (data: {
  finding: Pick<InstallationHealthFinding, "id" | "adminPath">;
  isPluginShown: (plugin: EnterpriseHealthPagePlugin) => boolean;
}): string | null => {
  const adminPath: string | null = data.finding.adminPath;

  if (!adminPath) {
    return null;
  }

  const page: EnterpriseHealthPage | undefined = ENTERPRISE_HEALTH_PAGES.find(
    (candidate: EnterpriseHealthPage): boolean => {
      return candidate.path === adminPath;
    },
  );

  if (!page || data.isPluginShown(page.plugin)) {
    return adminPath;
  }

  return page.drawnOnEveryEdition.some((id: string): boolean => {
    return isFindingOf(data.finding.id, id);
  })
    ? adminPath
    : null;
};

/*
 * Where an alert about a finding takes the admin: the page its title links,
 * or OneUptime Health's overview, which lists it, where its title is no
 * link. `isEnterpriseEdition` stands for every plugin: an Enterprise build
 * ships them all.
 */
export const getFindingAlertPath: (data: {
  finding: Pick<InstallationHealthFinding, "id" | "adminPath">;
  isEnterpriseEdition: boolean;
}) => string = (data: {
  finding: Pick<InstallationHealthFinding, "id" | "adminPath">;
  isEnterpriseEdition: boolean;
}): string => {
  return (
    getFindingLinkPath({
      finding: data.finding,
      isPluginShown: (): boolean => {
        return data.isEnterpriseEdition;
      },
    }) || INSTALLATION_HEALTH_ADMIN_PATHS.overview
  );
};
