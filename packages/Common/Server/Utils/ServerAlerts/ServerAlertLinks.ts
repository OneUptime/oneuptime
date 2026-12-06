import {
  Host,
  HttpProtocol,
  IsEnterpriseEdition,
} from "../../EnvironmentConfig";
import Route from "../../../Types/API/Route";
import URL from "../../../Types/API/URL";
import { INSTALLATION_HEALTH_ADMIN_PATHS } from "../../../Types/InstallationHealth/InstallationHealth";
import { getFindingAlertPath } from "../../../Types/InstallationHealth/InstallationHealthFindingLink";
import { FindingAlertItem } from "../../../Types/ServerSending/FindingAlerts";
import { ServerAlertDestinationLinks } from "../../../Types/ServerSending/ServerAlertDestinationEvents";

/*
 * WHERE OUTAGE NOTIFICATIONS TAKE THE ADMIN (#12789, #12790).
 *
 * OneUptime Health's overview, which lists everything it found; a
 * finding's own page, where its title links in OneUptime Health
 * (InstallationHealthFindingLink, with this server's edition); and its
 * guide, which the server serves itself (InstallationHealthGuides). As
 * paths for a push's click, which opens them on the server that sent it,
 * and as URLs of this server's HOST for everything read elsewhere.
 */

export default class ServerAlertLinks {
  // A path of this server, as a URL.
  public static getUrl(path: string): string {
    try {
      return new URL(HttpProtocol, Host, new Route(path)).toString();
    } catch {
      // A HOST the URL type cannot read: the path on it, as it is.
      return `${HttpProtocol}${Host}${path}`;
    }
  }

  // OneUptime Health's overview: "/admin/health".
  public static getHealthPath(): string {
    return INSTALLATION_HEALTH_ADMIN_PATHS.overview;
  }

  public static getHealthUrl(): string {
    return ServerAlertLinks.getUrl(ServerAlertLinks.getHealthPath());
  }

  // The page a finding's title links, or OneUptime Health's overview.
  public static getFindingPath(
    item: Pick<FindingAlertItem, "findingKey" | "findingId" | "adminPath">,
  ): string {
    return getFindingAlertPath({
      finding: {
        id: item.findingId || item.findingKey,
        adminPath: item.adminPath || null,
      },
      isEnterpriseEdition: IsEnterpriseEdition,
    });
  }

  public static getDestinationLinks(): ServerAlertDestinationLinks {
    return {
      healthUrl: ServerAlertLinks.getHealthUrl(),
      getFindingUrl: (item: FindingAlertItem): string => {
        return ServerAlertLinks.getUrl(ServerAlertLinks.getFindingPath(item));
      },
      getGuideUrl: (guidePath: string): string => {
        return ServerAlertLinks.getUrl(guidePath);
      },
    };
  }
}
