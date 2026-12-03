import SecurityWatchlist from "../../Models/DatabaseModels/SecurityWatchlist";
import SecurityWatchlistItem from "../../Models/DatabaseModels/SecurityWatchlistItem";
import DatabaseCommonInteractionProps from "../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import BadDataException from "../../Types/Exception/BadDataException";
import { JSONObject } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import {
  SecurityWatchlistImportMode,
  SecurityWatchlistImportProblem,
  isSecurityWatchlistImportMode,
} from "../../Types/SecurityEvent/SecurityWatchlist";
import {
  SECURITY_WATCHLIST_READERS_PATH,
  SecurityWatchlistReadersByKey,
  toSecurityWatchlistReadersAnswerJSON,
} from "../../Types/SecurityEvent/SecurityWatchlistReaders";
import UserMiddleware from "../Middleware/UserAuthorization";
import SecurityWatchlistItemService, {
  SecurityWatchlistImportSummary,
} from "../Services/SecurityWatchlistItemService";
import SecurityWatchlistService, {
  Service as SecurityWatchlistServiceType,
} from "../Services/SecurityWatchlistService";
import SecurityWatchlistReadersQuery from "../Utils/SecurityEvent/Watchlists/SecurityWatchlistReadersQuery";
import SecurityWatchlistUrlImport, {
  SecurityWatchlistUrlReadOutcome,
} from "../Utils/SecurityEvent/Watchlists/SecurityWatchlistUrlImport";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../Utils/Express";
import Response from "../Utils/Response";
import BaseAPI from "./BaseAPI";
import CommonAPI from "./CommonAPI";
import ServerProductRoutes from "../Utils/ServerProducts/ServerProductRoutes";
import ProductKey from "../../Types/Product/ProductKey";

/*
 * Watchlists: their CRUD, and
 *
 *   POST /security-watchlist/import    values from a file or a paste, added
 *                                      to a list the team keeps or replacing
 *                                      what it holds
 *   POST /security-watchlist/read-now  a list read from an address, read at
 *                                      once rather than at its next turn
 *   POST /security-watchlist/readers   what reads each of the project's
 *                                      lists: its rules, Security Events
 *                                      monitors and hunts (#12433)
 *
 * An import adds values, so it takes the permission to add them - and, to
 * replace a list, to remove them; the list is read as the caller, so a list
 * they cannot read is not found. What it did comes back: how many values
 * were added, removed and already there, and the lines it left out.
 *
 * Read Now changes what a list holds as its schedule would, so it takes the
 * permission to edit watchlists; what it did - or why it could not - comes
 * back, and is recorded on the list as a scheduled read's is.
 */
export default class SecurityWatchlistAPI extends BaseAPI<
  SecurityWatchlist,
  SecurityWatchlistServiceType
> {
  public constructor() {
    super(SecurityWatchlist, SecurityWatchlistService);

    const basePath: string =
      new this.entityType().getCrudApiPath()?.toString() || "";

    this.router.post(
      `${basePath}/import`,
      UserMiddleware.getUserMiddleware,
      UserMiddleware.requireUserAuthentication,
      ServerProductRoutes.refuseWhileOff(ProductKey.SecurityEvents),
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const props: DatabaseCommonInteractionProps =
            await CommonAPI.getDatabaseCommonInteractionProps(req);

          CommonAPI.assertAuthenticatedProjectMember(props);

          CommonAPI.assertCanCreateTable({
            modelType: SecurityWatchlistItem,
            props,
            errorMessage:
              "Importing values takes a role that can add values to watchlists.",
          });

          const body: JSONObject =
            req.body && typeof req.body === "object" && !Array.isArray(req.body)
              ? (req.body as JSONObject)
              : {};

          const watchlistId: unknown = body["securityWatchlistId"];

          if (
            typeof watchlistId !== "string" ||
            !ObjectID.isValidUUID(watchlistId)
          ) {
            throw new BadDataException("Choose the watchlist to import into.");
          }

          const mode: SecurityWatchlistImportMode =
            isSecurityWatchlistImportMode(body["mode"])
              ? body["mode"]
              : SecurityWatchlistImportMode.Add;

          if (mode === SecurityWatchlistImportMode.Replace) {
            CommonAPI.assertPermittedInProject({
              databaseProps: props,
              allowedPermissions:
                new SecurityWatchlistItem().getDeletePermissions(),
              errorMessage:
                "Replacing a list takes a role that can remove values from watchlists.",
            });
          }

          const text: string =
            typeof body["text"] === "string" ? (body["text"] as string) : "";

          const summary: SecurityWatchlistImportSummary =
            await SecurityWatchlistItemService.importValues({
              watchlistId: new ObjectID(watchlistId),
              text,
              mode,
              props,
            });

          return Response.sendJsonObjectResponse(req, res, {
            added: summary.added,
            removed: summary.removed,
            unchanged: summary.unchanged,
            duplicates: summary.duplicates,
            problemCount: summary.problemCount,
            valueCount: summary.valueCount,
            problems: summary.problems.map(
              (problem: SecurityWatchlistImportProblem): JSONObject => {
                return {
                  line: problem.line,
                  value: problem.value,
                  message: problem.message,
                };
              },
            ),
          });
        } catch (error) {
          next(error);
        }
      },
    );

    /*
     * What reads each of the project's watchlists, by name key (#12433):
     * the detection rules, Security Events monitors and hunts that name a
     * list, each one's kind, id and name (SecurityWatchlistReadersQuery).
     * The Watchlists list and a list's page read every rule's YAML, every
     * monitor's steps and every hunt's search to find them.
     *
     * For a member of the project, read as the member: one who may not read
     * the rules is refused - the pages say the readers are not known - and
     * the monitors and hunts they may not read are left out, as the pages
     * left them out.
     */
    this.router.post(
      `${basePath}${SECURITY_WATCHLIST_READERS_PATH}`,
      UserMiddleware.getUserMiddleware,
      ServerProductRoutes.refuseWhileOff(ProductKey.SecurityEvents),
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const props: DatabaseCommonInteractionProps =
            await CommonAPI.getDatabaseCommonInteractionProps(req);

          const projectId: ObjectID =
            CommonAPI.assertAuthenticatedProjectMember(props);

          const readersByKey: SecurityWatchlistReadersByKey =
            await SecurityWatchlistReadersQuery.findReaders({
              projectId,
              props,
            });

          Response.setNoCacheHeaders(res);

          return Response.sendJsonObjectResponse(
            req,
            res,
            toSecurityWatchlistReadersAnswerJSON(
              readersByKey,
            ) as unknown as JSONObject,
          );
        } catch (error) {
          next(error);
        }
      },
    );

    this.router.post(
      `${basePath}/read-now`,
      UserMiddleware.getUserMiddleware,
      UserMiddleware.requireUserAuthentication,
      ServerProductRoutes.refuseWhileOff(ProductKey.SecurityEvents),
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const props: DatabaseCommonInteractionProps =
            await CommonAPI.getDatabaseCommonInteractionProps(req);

          CommonAPI.assertAuthenticatedProjectMember(props);

          CommonAPI.assertPermittedInProject({
            databaseProps: props,
            allowedPermissions: new SecurityWatchlist().getUpdatePermissions(),
            errorMessage:
              "Reading a list from its address takes a role that can edit watchlists.",
          });

          const body: JSONObject =
            req.body && typeof req.body === "object" && !Array.isArray(req.body)
              ? (req.body as JSONObject)
              : {};

          const watchlistId: unknown = body["securityWatchlistId"];

          if (
            typeof watchlistId !== "string" ||
            !ObjectID.isValidUUID(watchlistId)
          ) {
            throw new BadDataException("Choose the watchlist to read.");
          }

          const outcome: SecurityWatchlistUrlReadOutcome =
            await SecurityWatchlistUrlImport.readNow({
              watchlistId: new ObjectID(watchlistId),
              props,
            });

          return Response.sendJsonObjectResponse(req, res, {
            error: outcome.error,
            errorDetail: outcome.errorDetail,
            added: outcome.summary?.added || 0,
            removed: outcome.summary?.removed || 0,
            unchanged: outcome.summary?.unchanged || 0,
            problemCount: outcome.summary?.problemCount || 0,
            valueCount: outcome.summary?.valueCount || 0,
          });
        } catch (error) {
          next(error);
        }
      },
    );
  }
}
