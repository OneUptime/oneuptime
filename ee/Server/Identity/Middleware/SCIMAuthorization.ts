import {
  getScimBelowPlanResponse,
  getScimRefusedOperationType,
  getScimRequestBelowPlan,
  SCIM_BELOW_PLAN_STATUS,
  ScimBelowPlanRefusal,
  ScimRequestBelowPlan,
  sendScimBelowPlanRefusal,
  setScimMissingPlan,
} from "../Utils/SCIMBelowPlan";
import {
  createProjectSCIMLog,
  createStatusPageSCIMLog,
} from "../Utils/SCIMLogger";
import { sendScimError } from "../Utils/SCIMUtils";
import {
  isLiveScimClientSecretFingerprint,
  readScimAccessToken,
  ScimAccessTokenClaims,
} from "../Utils/SCIMOAuth";
import OneUptimeDate from "Common/Types/Date";
import ProjectSCIMService from "Common/Server/Services/ProjectSCIMService";
import StatusPageSCIMService from "Common/Server/Services/StatusPageSCIMService";
import PlanCutoffCredentialAccess from "Common/Server/Utils/Billing/PlanCutoffCredentialAccess";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
  OneUptimeRequest,
} from "Common/Server/Utils/Express";
import ObjectID from "Common/Types/ObjectID";
import HashedString from "Common/Types/HashedString";
import DatabaseCommonInteractionProps from "Common/Types/BaseDatabase/DatabaseCommonInteractionProps";
import Query from "Common/Server/Types/Database/Query";
import Select from "Common/Server/Types/Database/Select";
import PresentedKey from "Common/Server/Utils/PresentedKey/PresentedKey";
import RehashOnUse, {
  RehashedCredential,
} from "Common/Server/Utils/EncryptionSecretRotation/RehashOnUse";
import ProjectSCIM from "Common/Models/DatabaseModels/ProjectSCIM";
import StatusPageSCIM from "Common/Models/DatabaseModels/StatusPageSCIM";
import { PlanCutoffCredential } from "Common/Types/Billing/PlanCutoffCredentials";
import { PlanType } from "Common/Types/Billing/SubscriptionPlan";
import NotAuthorizedException from "Common/Types/Exception/NotAuthorizedException";
import BadRequestException from "Common/Types/Exception/BadRequestException";
import { JSONObject } from "Common/Types/JSON";
import SCIMLogStatus from "Common/Types/SCIM/SCIMLogStatus";
import CaptureSpan from "Common/Server/Utils/Telemetry/CaptureSpan";
import SpanUtil from "Common/Server/Utils/Telemetry/SpanUtil";
import logger, {
  getLogAttributesFromRequest,
} from "Common/Server/Utils/Logger";

/*
 * The HTTP status a SCIM request gets when it is refused because the project
 * is below the plan SCIM needs: 402, as the REST API answers a project below
 * a plan, with the reason in the SCIM error body (RFC 7644, section 3.12).
 * SCIM's own list of statuses has no 402, so an identity provider that does
 * not know it treats it as the 4xx it is (RFC 9110, section 15): a refusal
 * it does not retry at once, whose detail it shows its administrators - Okta
 * among its provisioning errors, Entra ID in its provisioning logs, where a
 * job that keeps failing is quarantined until it is restarted. Which
 * requests are refused below the plan, and which still go through, is
 * Utils/SCIMBelowPlan's to say.
 */
export { SCIM_BELOW_PLAN_STATUS, getScimBelowPlanResponse };

// The client secrets an access token is held to, read with its connection.
const CLIENT_SECRETS_SELECT: {
  oauthClientSecretHash: true;
  oauthClientSecretExpiresAt: true;
  oauthPreviousClientSecretHash: true;
  oauthPreviousClientSecretExpiresAt: true;
} = {
  oauthClientSecretHash: true,
  oauthClientSecretExpiresAt: true,
  oauthPreviousClientSecretHash: true,
  oauthPreviousClientSecretExpiresAt: true,
};

export const ACCESS_TOKEN_SECRET_ENDED_MESSAGE: string =
  "The client secret this access token was issued with has expired, or is no longer one of the connection's secrets. Request a new access token with a current client secret.";

// What getMissingPlanOrRefuse returns once it has answered the request.
type Refused = "refused";
const REFUSED: Refused = "refused";

// A request refused at the door, for the connection's SCIM log.
interface RefusedAtTheDoor {
  refusal: ScimBelowPlanRefusal;
  // As the SCIM log names it: CreateUser, CreateGroup, BulkOperation.
  operationType: string;
  missingPlan: PlanType;
  steps: Array<string>;
}

// The request's body, as the SCIM log keeps it: a JSON object, or nothing.
const getLoggedRequestBody: (req: ExpressRequest) => JSONObject | undefined = (
  req: ExpressRequest,
): JSONObject | undefined => {
  const body: unknown = req.body;

  return body && typeof body === "object" && !Array.isArray(body)
    ? (body as JSONObject)
    : undefined;
};

export default class SCIMMiddleware {
  @CaptureSpan()
  public static async isAuthorizedSCIMRequest(
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> {
    try {
      const oneuptimeRequest: OneUptimeRequest = req as OneUptimeRequest;

      /*
       * The connection the route names: a project's on /scim/v2/..., a
       * status page's on /status-page-scim/v2/.... Each takes its own kind
       * of connection only, so a status page's credential never reaches a
       * project's members, nor a project's a status page's users.
       */
      const isProjectRoute: boolean = Boolean(req.params["projectScimId"]);
      const scimId: string | undefined =
        req.params["projectScimId"] || req.params["statusPageScimId"];
      if (!scimId) {
        throw new BadRequestException("SCIM ID is required");
      }

      // Extract bearer token from Authorization header
      let bearerToken: string | undefined;
      if (req.headers?.["authorization"]) {
        const authHeader: string = req.headers["authorization"] as string;
        if (authHeader.startsWith("Bearer ")) {
          bearerToken = authHeader.substring(7);
        }
      }

      logger.debug(
        `SCIM Authorization: scimId=${scimId}, bearerToken=${
          bearerToken ? "***" : "missing"
        }`,
        getLogAttributesFromRequest(req as OneUptimeRequest),
      );

      if (!bearerToken) {
        throw new NotAuthorizedException(
          "Bearer token is required for SCIM authentication",
        );
      }

      // Connection ids are UUIDs: anything else names no connection.
      if (!ObjectID.isValidUUID(scimId)) {
        throw new NotAuthorizedException(
          "Invalid bearer token or SCIM configuration not found",
        );
      }

      // Try to find Project SCIM configuration first
      /*
       * An OAuth 2.0 access token (Utils/SCIMOAuth.ts) names its connection
       * and the secret it was issued with: the connection is found by id
       * alone, and held to that secret still being one of its own. A
       * connection's own bearer token is matched in the query itself, as
       * it always was - by the hash it is kept as (#9012), or, for a token
       * stored as written before and not hashed yet, as written
       * (findConnection). A token shaped like an access token that is not
       * one is tried as a bearer token, so no bearer token is ever refused
       * for its shape.
       */
      const accessToken: ScimAccessTokenClaims | null = readScimAccessToken({
        token: bearerToken,
        connectionId: scimId,
      });

      const projectScimConfig: ProjectSCIM | null =
        isProjectRoute &&
        (!accessToken || accessToken.connectionType === "project")
          ? SCIMMiddleware.withLiveSecret(
              accessToken,
              await SCIMMiddleware.findConnection<ProjectSCIM>({
                service: ProjectSCIMService,
                scimId: scimId,
                accessToken: accessToken,
                bearerToken: bearerToken,
                select: {
                  _id: true,
                  projectId: true,
                  autoProvisionUsers: true,
                  autoDeprovisionUsers: true,
                  enablePushGroups: true,
                  teams: {
                    _id: true,
                    name: true,
                  },
                  ...(accessToken ? CLIENT_SECRETS_SELECT : {}),
                },
              }),
            )
          : null;

      if (projectScimConfig) {
        const projectMissingPlan: PlanType | null | Refused =
          await SCIMMiddleware.getMissingPlanOrRefuse({
            req: req,
            res: res,
            projectId: projectScimConfig.projectId,
            credential: PlanCutoffCredential.ProjectSCIM,
            logRefusal: (refused: RefusedAtTheDoor): void => {
              void createProjectSCIMLog({
                projectId: projectScimConfig.projectId!,
                projectScimId: new ObjectID(scimId),
                operationType: refused.operationType,
                status: SCIMLogStatus.Error,
                statusMessage: refused.refusal.message,
                httpMethod: req.method,
                requestPath: req.path,
                httpStatusCode: refused.refusal.statusCode,
                requestBody: getLoggedRequestBody(req),
                responseBody: refused.refusal.body,
                steps: refused.steps,
                additionalContext: {
                  refusedBelowPlan: refused.missingPlan,
                },
              });
            },
          });

        if (projectMissingPlan === REFUSED) {
          return;
        }

        // Store Project SCIM configuration
        oneuptimeRequest.bearerTokenData = {
          scimConfig: projectScimConfig,
          projectId: projectScimConfig.projectId,
          projectScimId: new ObjectID(scimId),
          type: "project-scim",
        };

        // Below the plan: its handler takes access away only.
        if (projectMissingPlan) {
          setScimMissingPlan(req, projectMissingPlan);
        }

        return next();
      }

      // A status page's route: its Status Page SCIM configuration.
      const statusPageScimConfig: StatusPageSCIM | null =
        !isProjectRoute &&
        (!accessToken || accessToken.connectionType === "status-page")
          ? SCIMMiddleware.withLiveSecret(
              accessToken,
              await SCIMMiddleware.findConnection<StatusPageSCIM>({
                service: StatusPageSCIMService,
                scimId: scimId,
                accessToken: accessToken,
                bearerToken: bearerToken,
                select: {
                  _id: true,
                  projectId: true,
                  statusPageId: true,
                  autoProvisionUsers: true,
                  autoDeprovisionUsers: true,
                  ...(accessToken ? CLIENT_SECRETS_SELECT : {}),
                },
              }),
            )
          : null;

      if (statusPageScimConfig) {
        const statusPageMissingPlan: PlanType | null | Refused =
          await SCIMMiddleware.getMissingPlanOrRefuse({
            req: req,
            res: res,
            projectId: statusPageScimConfig.projectId,
            credential: PlanCutoffCredential.StatusPageSCIM,
            logRefusal: (refused: RefusedAtTheDoor): void => {
              void createStatusPageSCIMLog({
                projectId: statusPageScimConfig.projectId!,
                statusPageId: statusPageScimConfig.statusPageId!,
                statusPageScimId: new ObjectID(scimId),
                operationType: refused.operationType,
                status: SCIMLogStatus.Error,
                statusMessage: refused.refusal.message,
                httpMethod: req.method,
                requestPath: req.path,
                httpStatusCode: refused.refusal.statusCode,
                requestBody: getLoggedRequestBody(req),
                responseBody: refused.refusal.body,
                steps: refused.steps,
                additionalContext: {
                  refusedBelowPlan: refused.missingPlan,
                },
              });
            },
          });

        if (statusPageMissingPlan === REFUSED) {
          return;
        }

        // Store Status Page SCIM configuration
        oneuptimeRequest.bearerTokenData = {
          scimConfig: statusPageScimConfig,
          projectId: statusPageScimConfig.projectId,
          statusPageId: statusPageScimConfig.statusPageId,
          statusPageScimId: new ObjectID(scimId),
          type: "status-page-scim",
        };

        // Below the plan: its handler takes access away only.
        if (statusPageMissingPlan) {
          setScimMissingPlan(req, statusPageMissingPlan);
        }

        return next();
      }

      // If neither found, throw error
      throw new NotAuthorizedException(
        "Invalid bearer token or SCIM configuration not found",
      );
    } catch (err) {
      /*
       * Record on THIS middleware's own @CaptureSpan span before answering.
       * The decorator sees a normal return (we answer rather than rethrow -
       * Express 4 does not catch a rejection from an async middleware), so
       * its recorder never runs and without this the error is invisible on
       * the span it actually belongs to. Goes through SpanUtil so the event
       * is typed by class name rather than by HTTP status, and so a rejected
       * credential produces a `fault` event instead of an Issue.
       */
      SpanUtil.recordExceptionOnCurrentSpan(err);

      /*
       * Answered here, in the SCIM error format, rather than by Express's
       * error handler: that one writes { error } - which an identity
       * provider cannot read - and answers a refused credential (a
       * NotAuthorizedException) with 422. A SCIM client is told 401, with
       * how to authenticate (sendScimError), as Okta's SCIM spec test
       * checks.
       */
      return sendScimError(req, res, err);
    }
  }

  /*
   * The connection a request names: by its id, held to the bearer token the
   * request presents in the query itself, so a wrong token matches no row.
   * A token is kept only as its hash (#9012: PresentedKey.toStoredHash), so
   * the connection is looked up by the hash of the token presented - and,
   * for a token stored as written before it was kept hashed and not hashed
   * yet, by the token as written, while any may be stored so
   * (DatabaseService.mayHoldPresentedKeysAsWritten). Never by a value
   * shaped like a stored hash: a hash read from a backup is not a token. A
   * request with an OAuth 2.0 access token is found by id alone, and held to
   * its secret (withLiveSecret).
   */
  public static async findConnection<
    T extends ProjectSCIM | StatusPageSCIM,
  >(data: {
    service: {
      findOneBy: (findBy: {
        query: Query<T>;
        select: Select<T>;
        props: DatabaseCommonInteractionProps;
      }) => Promise<T | null>;
      mayHoldPresentedKeysAsWritten: () => Promise<boolean>;
      getModel: () => { tableName: string | null };
    };
    scimId: string;
    accessToken: ScimAccessTokenClaims | null;
    bearerToken: string;
    select: Select<T>;
  }): Promise<T | null> {
    const find: (query: Query<T>) => Promise<T | null> = async (
      query: Query<T>,
    ): Promise<T | null> => {
      return await data.service.findOneBy({
        query: { ...query, _id: new ObjectID(data.scimId) } as Query<T>,
        select: data.select,
        props: {
          isRoot: true,
        },
      });
    };

    if (data.accessToken) {
      return await find({} as Query<T>);
    }

    const currentHash: string = PresentedKey.toStoredHash(data.bearerToken);

    const byHash: T | null = await find({
      bearerToken: new HashedString(currentHash, true),
    } as Query<T>);

    /*
     * Where the token's hash is kept, for a rotation of ENCRYPTION_SECRET
     * (#12875): presented and found, it is off the list of tokens still to
     * hash again with the current secret.
     */
    const credential: RehashedCredential = {
      tableName: data.service.getModel().tableName || "",
      columnName: "bearerToken",
      recordId: data.scimId,
    };

    if (byHash) {
      await RehashOnUse.markPresented(credential);
      return byHash;
    }

    /*
     * While ENCRYPTION_SECRET is rotated: a token hashed with the previous
     * secret - hashed again with the current one, now.
     */
    const previousSecret: ObjectID | null = RehashOnUse.getPreviousSecret();

    if (previousSecret && !PresentedKey.isStoredHash(data.bearerToken)) {
      const previousHash: string = PresentedKey.toStoredHashUnder(
        data.bearerToken,
        previousSecret,
      );

      const byPreviousHash: T | null = await find({
        bearerToken: new HashedString(previousHash, true),
      } as Query<T>);

      if (byPreviousHash) {
        await RehashOnUse.replaceHash({
          ...credential,
          previousHash,
          currentHash,
        });

        return byPreviousHash;
      }
    }

    if (
      PresentedKey.isStoredHash(data.bearerToken) ||
      !(await data.service.mayHoldPresentedKeysAsWritten())
    ) {
      return byHash;
    }

    return await find({ bearerToken: data.bearerToken } as Query<T>);
  }

  /*
   * The connection an access token found, while the secret it was issued
   * with is still one of the connection's own: once it is deleted, expires
   * or is pushed out by two newer secrets, the tokens it gave end at once.
   * Without an access token - a connection's own bearer token, matched in
   * the query - the connection as found.
   */
  private static withLiveSecret<T extends ProjectSCIM | StatusPageSCIM | null>(
    accessToken: ScimAccessTokenClaims | null,
    connection: T,
  ): T | null {
    if (!accessToken || !connection) {
      return connection;
    }

    if (
      !isLiveScimClientSecretFingerprint({
        secretFingerprint: accessToken.secretFingerprint,
        connection: connection,
        now: OneUptimeDate.getCurrentDate(),
      })
    ) {
      throw new NotAuthorizedException(ACCESS_TOKEN_SECRET_ENDED_MESSAGE);
    }

    return connection;
  }

  /*
   * SCIM works fully only while the project is on the plan that sells it
   * (Types/Billing/PlanCutoffCredentials): Scale, for a project's SCIM
   * connections and its status pages' alike. Below it - after a downgrade -
   * a connection still answers lookups and takes access away, but gives or
   * changes none (Utils/SCIMBelowPlan). The requests that can only give
   * access - creating a user or a group, and a Bulk request that is not all
   * DELETEs - are refused here, once the bearer token has checked out, so a
   * caller without the token learns nothing about the project's plan. The
   * rest go on, marked as below the plan, to handlers that check what they
   * would change before they change anything. Nothing is deleted, and the
   * connection works fully again, with the same token and the same identity
   * provider setup, as soon as the project is back on the plan. Billing off:
   * no plans, nothing refused.
   *
   * A refusal is answered here, in the SCIM error format, so the identity
   * provider shows the reason - not through next(err), whose generic JSON
   * error an identity provider cannot read. Nor is it logged as an error: a
   * project below the plan is an expected state, and identity providers keep
   * calling on their sync schedule. It is written to the connection's SCIM
   * log (logRefusal), as the requests the handlers answer are, so the
   * project's admins see there what their identity provider was refused.
   *
   * Returns the plan the project is missing - null when it is on the plan,
   * or billing is off - or REFUSED once it has answered the request.
   */
  private static async getMissingPlanOrRefuse(data: {
    req: ExpressRequest;
    res: ExpressResponse;
    projectId: ObjectID | undefined;
    credential: PlanCutoffCredential;
    logRefusal: (refused: RefusedAtTheDoor) => void;
  }): Promise<PlanType | null | Refused> {
    // Every SCIM connection belongs to a project; one without is no connection.
    if (!data.projectId) {
      throw new NotAuthorizedException(
        "Invalid bearer token or SCIM configuration not found",
      );
    }

    const missingPlan: PlanType | null =
      await PlanCutoffCredentialAccess.getMissingPlan({
        projectId: data.projectId,
        credential: data.credential,
      });

    if (!missingPlan) {
      return null;
    }

    const routePath: unknown = (
      data.req.route as { path?: unknown } | undefined
    )?.path;

    if (
      getScimRequestBelowPlan({
        method: data.req.method,
        routePath: typeof routePath === "string" ? routePath : undefined,
        body: data.req.body,
      }) === ScimRequestBelowPlan.Answered
    ) {
      return missingPlan;
    }

    logger.debug(
      "SCIM Authorization: refused, the project is below the " +
        missingPlan +
        " plan SCIM needs and this request can only give access",
      getLogAttributesFromRequest(data.req as OneUptimeRequest),
    );

    const refusal: ScimBelowPlanRefusal = sendScimBelowPlanRefusal({
      res: data.res,
      missingPlan: missingPlan,
    });

    data.logRefusal({
      refusal: refusal,
      operationType: getScimRefusedOperationType({
        method: data.req.method,
        routePath: typeof routePath === "string" ? routePath : undefined,
      }),
      missingPlan: missingPlan,
      steps: [
        `Refused below the ${missingPlan} plan SCIM needs: this request can only give access - creating a user or a group, or a Bulk request that is not all DELETEs`,
      ],
    });

    return REFUSED;
  }
}
