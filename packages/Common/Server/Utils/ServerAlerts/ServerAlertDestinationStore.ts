import GlobalConfigService from "../../Services/GlobalConfigService";
import ProjectService from "../../Services/ProjectService";
import CaptureSpan from "../Telemetry/CaptureSpan";
import MicrosoftTeamsUtil from "../Workspace/MicrosoftTeams/MicrosoftTeams";
import SlackUtil from "../Workspace/Slack/Slack";
import GlobalConfig from "../../../Models/DatabaseModels/GlobalConfig";
import Project from "../../../Models/DatabaseModels/Project";
import URL from "../../../Types/API/URL";
import BadDataException from "../../../Types/Exception/BadDataException";
import ObjectID from "../../../Types/ObjectID";
import ServerAlertDestinationsUtil, {
  MAX_SERVER_ALERT_DESTINATIONS,
  SERVER_ALERT_DESTINATION_PROBLEMS,
  ServerAlertDestination,
  ServerAlertDestinationKind,
  ServerAlertDestinationRow,
} from "../../../Types/ServerSending/ServerAlertDestinations";

/*
 * THE ALERT DESTINATIONS, AS THE SERVER KEEPS THEM (#12789).
 *
 * One encrypted column of the settings row
 * (GlobalConfig.serverAlertDestinations), written here only, as OneUptime
 * itself, once each destination was checked: what Types/ServerSending/
 * ServerAlertDestinations checks, and a Slack or Teams address against
 * the hosts their senders post to, and a project against this server's
 * projects. Read by the Outage Notifications card's routes and the
 * server-alerts job.
 */

export default class ServerAlertDestinationStore {
  @CaptureSpan()
  public static async read(): Promise<Array<ServerAlertDestination>> {
    const config: GlobalConfig | null = await GlobalConfigService.findOneById({
      id: ObjectID.getZeroObjectID(),
      select: { serverAlertDestinations: true },
      props: { isRoot: true },
    });

    return ServerAlertDestinationsUtil.read(config?.serverAlertDestinations);
  }

  // Finds one by its id; refuses one that is not there.
  public static async find(id: string): Promise<ServerAlertDestination> {
    const destination: ServerAlertDestination | undefined = (
      await ServerAlertDestinationStore.read()
    ).find((candidate: ServerAlertDestination): boolean => {
      return candidate.id === id;
    });

    if (!destination) {
      throw new BadDataException(SERVER_ALERT_DESTINATION_PROBLEMS.notFound);
    }

    return destination;
  }

  /*
   * Adds what a master admin sent, once it is checked, and answers the
   * destinations. Refuses it with why, in the card's words.
   */
  @CaptureSpan()
  public static async add(
    input: unknown,
  ): Promise<Array<ServerAlertDestination>> {
    const destinations: Array<ServerAlertDestination> =
      await ServerAlertDestinationStore.read();

    if (destinations.length >= MAX_SERVER_ALERT_DESTINATIONS) {
      throw new BadDataException(SERVER_ALERT_DESTINATION_PROBLEMS.tooMany);
    }

    const destination: ServerAlertDestination | null =
      ServerAlertDestinationsUtil.fromInput({
        input: input,
        id: ObjectID.generate().toString(),
        now: new Date(),
      });

    const problem: string | null =
      ServerAlertDestinationsUtil.getProblem(destination) ||
      (destination
        ? await ServerAlertDestinationStore.getServerProblem(destination)
        : null);

    if (problem || !destination) {
      throw new BadDataException(
        problem || SERVER_ALERT_DESTINATION_PROBLEMS.kind,
      );
    }

    const kept: Array<ServerAlertDestination> = [...destinations, destination];

    await ServerAlertDestinationStore.write(kept);

    return kept;
  }

  // Removes one, and answers the destinations; one already gone changes nothing.
  @CaptureSpan()
  public static async remove(
    id: string,
  ): Promise<Array<ServerAlertDestination>> {
    const destinations: Array<ServerAlertDestination> =
      await ServerAlertDestinationStore.read();
    const kept: Array<ServerAlertDestination> = destinations.filter(
      (destination: ServerAlertDestination): boolean => {
        return destination.id !== id;
      },
    );

    if (kept.length !== destinations.length) {
      await ServerAlertDestinationStore.write(kept);
    }

    return kept;
  }

  /*
   * What the card shows of each: a project on this server by its name,
   * where it can be read.
   */
  public static async toRows(
    destinations: Array<ServerAlertDestination>,
  ): Promise<Array<ServerAlertDestinationRow>> {
    const rows: Array<ServerAlertDestinationRow> = [];

    for (const destination of destinations) {
      const row: ServerAlertDestinationRow =
        ServerAlertDestinationsUtil.toRow(destination);

      if (
        destination.kind === ServerAlertDestinationKind.ProjectOnThisServer &&
        destination.projectId &&
        ObjectID.isValidUUID(destination.projectId)
      ) {
        const project: Project | null = await ProjectService.findOneById({
          id: new ObjectID(destination.projectId),
          select: { name: true },
          props: { isRoot: true },
        }).catch((): null => {
          return null;
        });

        if (project?.name) {
          row.target = project.name;
        }
      }

      rows.push(row);
    }

    return rows;
  }

  private static async write(
    destinations: Array<ServerAlertDestination>,
  ): Promise<void> {
    await GlobalConfigService.updateOneById({
      id: ObjectID.getZeroObjectID(),
      data: {
        serverAlertDestinations:
          ServerAlertDestinationsUtil.toStored(destinations),
      },
      props: { isRoot: true },
    });
  }

  // What only the server can check: the hosts a sender posts to, a project that is one.
  private static async getServerProblem(
    destination: ServerAlertDestination,
  ): Promise<string | null> {
    switch (destination.kind) {
      case ServerAlertDestinationKind.Slack:
        return SlackUtil.isValidSlackIncomingWebhookUrl(destination.url || "")
          ? null
          : SERVER_ALERT_DESTINATION_PROBLEMS.slackUrl;
      case ServerAlertDestinationKind.MicrosoftTeams: {
        let url: URL;

        try {
          url = URL.fromString(destination.url || "");
        } catch {
          return SERVER_ALERT_DESTINATION_PROBLEMS.teamsUrl;
        }

        return MicrosoftTeamsUtil.isValidMicrosoftTeamsIncomingWebhookUrl(url)
          ? null
          : SERVER_ALERT_DESTINATION_PROBLEMS.teamsUrl;
      }
      case ServerAlertDestinationKind.ProjectOnThisServer: {
        const project: Project | null = await ProjectService.findOneById({
          id: new ObjectID(destination.projectId || ""),
          select: { _id: true },
          props: { isRoot: true },
        });

        return project ? null : SERVER_ALERT_DESTINATION_PROBLEMS.project;
      }
      default:
        return null;
    }
  }
}
