import SecurityEventConnection from "../../Models/DatabaseModels/SecurityEventConnection";
import DatabaseCommonInteractionProps from "../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import BadDataException from "../../Types/Exception/BadDataException";
import { JSONArray, JSONObject, JSONValue } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import { SecurityConnectorTestReport } from "../../Types/SecurityEvent/Connectors/ConnectorDiagnostics";
import {
  ConnectorFieldChoice,
  ConnectorFieldChoicesReport,
} from "../../Types/SecurityEvent/Connectors/ConnectorFieldChoices";
import {
  PUSHED_ALERTS_NOTHING_TO_POLL,
  areSecurityEventConnectorAlertsPushed,
  getSecurityEventConnectorTitle,
} from "../../Types/SecurityEvent/Connectors/SecurityEventConnectorCatalog";
import { SecurityEventConnectionRunOptions } from "../../Types/SecurityEvent/Connectors/SecurityEventConnectionDiagnostics";
import UserMiddleware from "../Middleware/UserAuthorization";
import SecurityEventConnectionService, {
  Service as SecurityEventConnectionServiceType,
} from "../Services/SecurityEventConnectionService";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../Utils/Express";
import Response from "../Utils/Response";
import CrowdSecOwnAddressBans from "../Utils/SecurityEvent/Connectors/CrowdSec/CrowdSecOwnAddressBans";
import SecurityEventConnectionRunExecutor from "../Utils/SecurityEvent/Connectors/SecurityEventConnectionRunExecutor";
import SecurityEventConnectionTester, {
  CONNECTION_TEST_REQUEST_TIMEOUT_IN_MS,
} from "../Utils/SecurityEvent/Connectors/SecurityEventConnectionTester";
import SecurityEventConnectorRegistry from "../Utils/SecurityEvent/Connectors/SecurityEventConnectorRegistry";
import {
  SecurityConnectorSettings,
  SecurityEventConnector,
} from "../Utils/SecurityEvent/Connectors/Types";
import BaseAPI from "./BaseAPI";
import CommonAPI from "./CommonAPI";
import ServerProductRoutes from "../Utils/ServerProducts/ServerProductRoutes";
import ProductKey from "../../Types/Product/ProductKey";
import CloudflareBlockingControl, {
  CloudflareBlockingCheckResult,
} from "../Utils/SecurityEvent/Connectors/Cloudflare/CloudflareBlockingControl";
import OneUptimeDate from "../../Types/Date";

// Who may turn blocking on and off: whoever may change the connection.
export const BLOCKING_REFUSED_MESSAGE: string =
  "Project Owners, Project Admins and Security Admins can turn blocking on and off.";

// Who may lift CrowdSec's ban of the project's own address through a connection (#11519).
export const LIFT_CROWDSEC_BAN_REFUSED_MESSAGE: string =
  "Project Owners, Project Admins and Security Admins can lift CrowdSec's bans through a connection. Ask one of them, or lift it on the CrowdSec host.";

// What the blocking route does (`/:connectionId/blocking/:action`).
export const BLOCKING_ACTIONS: ReadonlyArray<string> = [
  "check",
  "turn-on",
  "turn-off",
  "put-back",
];

/*
 * The settings a test or a field-choices request names: a saved
 * connection's, with the form's unsaved values over them, or settings never
 * saved. recordRun is true only for a saved connection tested exactly as
 * stored (see overlaysStoredSettings).
 */
interface ResolvedConnectionSettings {
  settings: SecurityConnectorSettings;
  connection: SecurityEventConnection | undefined;
  recordRun: boolean;
}

export default class SecurityEventConnectionAPI extends BaseAPI<
  SecurityEventConnection,
  SecurityEventConnectionServiceType
> {
  public constructor() {
    super(SecurityEventConnection, SecurityEventConnectionService);

    const basePath: string =
      new this.entityType().getCrudApiPath()?.toString() || "";

    /*
     * Lift CrowdSec's ban of one of the project's own addresses through
     * the connection (#11519), as the case of that ban offers it in its
     * Response Plan. Body: { value, securityCaseId? }. It changes CrowdSec,
     * so it takes what changing the connection takes, and the connection's
     * own leave to change CrowdSec (Block addresses with CrowdSec); the
     * case, when named, says it was done. Answers how many decisions ended.
     */
    this.router.post(
      `${basePath}/:connectionId/crowdsec/lift-ban`,
      UserMiddleware.getUserMiddleware,
      UserMiddleware.requireUserAuthentication,
      ServerProductRoutes.refuseWhileOff(ProductKey.SecurityEvents),
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const props: DatabaseCommonInteractionProps =
            await CommonAPI.getDatabaseCommonInteractionProps(req);
          const projectId: ObjectID =
            CommonAPI.assertAuthenticatedProjectMember(props);
          CommonAPI.assertPermittedInProject({
            databaseProps: props,
            allowedPermissions:
              new SecurityEventConnection().getUpdatePermissions(),
            errorMessage: LIFT_CROWDSEC_BAN_REFUSED_MESSAGE,
          });

          const connectionId: string | undefined = req.params["connectionId"];

          if (!connectionId || !ObjectID.isValidUUID(connectionId)) {
            throw new BadDataException("A valid connection ID is required.");
          }

          const body: JSONObject = SecurityEventConnectionAPI.readBody(req);
          const caseId: JSONValue | undefined = body["securityCaseId"];

          const lifted: { ended: number } = await CrowdSecOwnAddressBans.lift({
            projectId,
            connectionId: new ObjectID(connectionId),
            value: typeof body["value"] === "string" ? body["value"] : "",
            securityCaseId:
              typeof caseId === "string" && ObjectID.isValidUUID(caseId)
                ? new ObjectID(caseId)
                : undefined,
            userId: props.userId,
          });

          return Response.sendJsonObjectResponse(req, res, {
            ended: lifted.ended,
          });
        } catch (error) {
          next(error);
        }
      },
    );

    /*
     * Queue an operation (test, poll, preview, backfill) for the worker.
     * Same gate as editing the connection: whoever may configure it may
     * operate it.
     */
    this.router.post(
      `${basePath}/:connectionId/run`,
      UserMiddleware.getUserMiddleware,
      UserMiddleware.requireUserAuthentication,
      ServerProductRoutes.refuseWhileOff(ProductKey.SecurityEvents),
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const props: DatabaseCommonInteractionProps =
            await CommonAPI.getDatabaseCommonInteractionProps(req);
          const projectId: ObjectID =
            CommonAPI.assertAuthenticatedProjectMember(props);
          this.assertCanOperate(props);

          const connectionId: string | undefined = req.params["connectionId"];

          if (!connectionId || !ObjectID.isValidUUID(connectionId)) {
            throw new BadDataException("A valid connection ID is required.");
          }

          const connection: SecurityEventConnection | null =
            await this.service.findOneBy({
              query: { _id: connectionId, projectId },
              select: { _id: true, projectId: true, provider: true },
              props,
            });
          CommonAPI.assertResourceBelongsToProject({
            resourceProjectId: connection?.projectId,
            projectId,
          });

          const options: SecurityEventConnectionRunOptions =
            SecurityEventConnectionRunExecutor.validateOptions(req.body);

          // A product that sends its alerts (CrowdSec, #11158) has nothing to poll.
          if (
            options.type !== "test" &&
            areSecurityEventConnectorAlertsPushed(connection?.provider)
          ) {
            throw new BadDataException(PUSHED_ALERTS_NOTHING_TO_POLL);
          }

          const runId: ObjectID =
            await SecurityEventConnectionRunExecutor.enqueue({
              projectId,
              connectionId: new ObjectID(connectionId),
              options,
              requestedByUserId: props.userId,
            });

          return Response.sendJsonObjectResponse(req, res, {
            runId: runId.toString(),
          });
        } catch (error) {
          next(error);
        }
      },
    );

    /*
     * Synchronous connection test. Body is either
     *   { connectionId, config?, secrets?, alertingOnly? } — a saved
     *     connection, optionally with the edit form's unsaved values
     *     overlaid by the same rule a save applies: a config replaces the
     *     stored one; a secret value replaces the stored one, "" or
     *     undefined keeps it, null removes it (so the edit form can test a
     *     cleared optional credential before saving); a boolean alertingOnly
     *     replaces the stored one, null or undefined keeps it. The stored
     *     secrets are read here with root props and never returned, because
     *     an edit form can never read them back. Or
     *   { provider, config, secrets, alertingOnly? } — settings that were
     *     never saved, so the create form can test before storing anything.
     * Nothing is persisted except a run-history row for a saved connection
     * tested exactly as stored: a row describing settings that were never
     * saved would misstate that connection's history (see
     * overlaysStoredSettings).
     */
    this.router.post(
      `${basePath}/test`,
      UserMiddleware.getUserMiddleware,
      UserMiddleware.requireUserAuthentication,
      ServerProductRoutes.refuseWhileOff(ProductKey.SecurityEvents),
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const props: DatabaseCommonInteractionProps =
            await CommonAPI.getDatabaseCommonInteractionProps(req);
          const projectId: ObjectID =
            CommonAPI.assertAuthenticatedProjectMember(props);
          this.assertCanOperate(props);

          const resolved: ResolvedConnectionSettings =
            await this.resolveSettings({
              body: SecurityEventConnectionAPI.readBody(req),
              props,
              projectId,
              isComplete: true,
            });

          const report: SecurityConnectorTestReport =
            await SecurityEventConnectionTester.test({
              settings: resolved.settings,
              connection: resolved.connection,
              recordRun: resolved.recordRun,
            });

          return Response.sendJsonObjectResponse(
            req,
            res,
            report as unknown as JSONObject,
          );
        } catch (error) {
          next(error);
        }
      },
    );

    /*
     * The choices of a provider's fields that are the product's own
     * (ConnectorField.choicesFromProvider): a Cloudflare token's accounts
     * and zones, for the connection form's pickers. The body is the test's:
     * a saved connection's id with the edit form's credentials over its
     * stored ones, or settings never saved. The settings may not name a
     * choice yet - the form asks for them after the credentials - so only
     * the credentials have to be complete. The product is read through the
     * provider's own connector, as every other read of it is, with the same
     * gate as a test: whoever may configure the connection. Nothing is
     * stored, and the credentials are never returned.
     */
    this.router.post(
      `${basePath}/field-choices`,
      UserMiddleware.getUserMiddleware,
      UserMiddleware.requireUserAuthentication,
      ServerProductRoutes.refuseWhileOff(ProductKey.SecurityEvents),
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const props: DatabaseCommonInteractionProps =
            await CommonAPI.getDatabaseCommonInteractionProps(req);
          const projectId: ObjectID =
            CommonAPI.assertAuthenticatedProjectMember(props);
          this.assertCanOperate(props);

          const resolved: ResolvedConnectionSettings =
            await this.resolveSettings({
              body: SecurityEventConnectionAPI.readBody(req),
              props,
              projectId,
              isComplete: false,
            });
          const connector: SecurityEventConnector =
            SecurityEventConnectorRegistry.getConnector(
              resolved.settings.provider,
            );

          if (!connector.listFieldChoices) {
            throw new BadDataException(
              `${getSecurityEventConnectorTitle(resolved.settings.provider)} has no settings to choose from its own lists.`,
            );
          }

          const choices: Record<
            string,
            Array<ConnectorFieldChoice>
          > = await connector.listFieldChoices(resolved.settings, {
            requestTimeoutInMs: CONNECTION_TEST_REQUEST_TIMEOUT_IN_MS,
          });
          const report: ConnectorFieldChoicesReport = {
            provider: resolved.settings.provider,
            choices,
          };

          return Response.sendJsonObjectResponse(
            req,
            res,
            report as unknown as JSONObject,
          );
        } catch (error) {
          next(error);
        }
      },
    );

    /*
     * Blocking addresses at Cloudflare (#10343), off until a person turns it
     * on, with the same gate as editing the connection
     * (CloudflareBlockingControl):
     *
     *   check      { zoneIds?, secrets?: { apiToken } } - how blocking would
     *              be set up, and whether the token (or one pasted to
     *              replace it) may write what that needs; changes nothing;
     *   turn-on    the same body: on only when every check passes, with the
     *              token pasted saved, and the zones (none: every zone);
     *   turn-off   { removeFromCloudflare } - off, OneUptime's lists and
     *              rules taken away from Cloudflare or kept as they are;
     *   put-back   { zoneIds? } - what was turned off, deleted or changed at
     *              Cloudflare, set up again.
     */
    this.router.post(
      `${basePath}/:connectionId/blocking/:action`,
      UserMiddleware.getUserMiddleware,
      UserMiddleware.requireUserAuthentication,
      ServerProductRoutes.refuseWhileOff(ProductKey.SecurityEvents),
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const props: DatabaseCommonInteractionProps =
            await CommonAPI.getDatabaseCommonInteractionProps(req);
          const projectId: ObjectID =
            CommonAPI.assertAuthenticatedProjectMember(props);
          CommonAPI.assertPermittedInProject({
            databaseProps: props,
            allowedPermissions:
              new SecurityEventConnection().getUpdatePermissions(),
            errorMessage: BLOCKING_REFUSED_MESSAGE,
          });

          const action: string = String(req.params["action"] || "");

          if (!BLOCKING_ACTIONS.includes(action)) {
            throw new BadDataException(
              `Blocking has no "${action.slice(0, 40)}": choose check, turn-on, turn-off or put-back.`,
            );
          }

          const connectionId: string | undefined = req.params["connectionId"];

          if (!connectionId || !ObjectID.isValidUUID(connectionId)) {
            throw new BadDataException("A valid connection ID is required.");
          }

          const accessible: SecurityEventConnection | null =
            await this.service.findOneBy({
              query: { _id: connectionId, projectId },
              select: { _id: true, projectId: true },
              props,
            });
          CommonAPI.assertResourceBelongsToProject({
            resourceProjectId: accessible?.projectId,
            projectId,
          });

          const connection: SecurityEventConnection =
            await CloudflareBlockingControl.loadConnection(
              new ObjectID(connectionId),
            );
          const body: JSONObject = SecurityEventConnectionAPI.readBody(req);
          const now: Date = OneUptimeDate.getCurrentDate();

          if (action === "check") {
            const result: CloudflareBlockingCheckResult =
              await CloudflareBlockingControl.check({ connection, body });

            return Response.sendJsonObjectResponse(req, res, {
              isReady: result.isReady,
              checks: result.checks as unknown as JSONArray,
            });
          }

          if (action === "turn-on") {
            const result: CloudflareBlockingCheckResult =
              await CloudflareBlockingControl.turnOn({
                connection,
                body,
                props,
                now,
              });

            return Response.sendJsonObjectResponse(req, res, {
              isOn: result.isReady,
              checks: result.checks as unknown as JSONArray,
            });
          }

          if (action === "turn-off") {
            await CloudflareBlockingControl.turnOff({ connection, body, now });

            return Response.sendJsonObjectResponse(req, res, { isOn: false });
          }

          await CloudflareBlockingControl.putBack({ connection, body, now });

          return Response.sendJsonObjectResponse(req, res, { isOn: true });
        } catch (error) {
          next(error);
        }
      },
    );
  }

  private static readBody(req: ExpressRequest): JSONObject {
    return req.body && typeof req.body === "object" && !Array.isArray(req.body)
      ? (req.body as JSONObject)
      : {};
  }

  /*
   * The settings a test or a field-choices body names. isComplete is false
   * for a form still being filled in (field choices): only its credentials
   * must be complete then, and the connector reads what it needs from them.
   */
  private async resolveSettings(data: {
    body: JSONObject;
    props: DatabaseCommonInteractionProps;
    projectId: ObjectID;
    isComplete: boolean;
  }): Promise<ResolvedConnectionSettings> {
    const { body, props, projectId } = data;

    /*
     * Rejected the way a save rejects it, instead of being read as "not
     * provided" and silently testing a different selection than the one on
     * screen. null is the one non-boolean accepted: it keeps the stored
     * value, as it did on the Google SecOps test route this endpoint
     * replaces.
     */
    const alertingOnlyValue: JSONValue | undefined = body["alertingOnly"];

    if (
      alertingOnlyValue !== undefined &&
      alertingOnlyValue !== null &&
      typeof alertingOnlyValue !== "boolean"
    ) {
      throw new BadDataException(
        "Alerting records only must be true or false.",
      );
    }

    const validate: (settings: {
      provider: unknown;
      config: JSONObject;
      secrets: JSONObject;
      alertingOnly: boolean;
    }) => Promise<SecurityConnectorSettings> = async (settings: {
      provider: unknown;
      config: JSONObject;
      secrets: JSONObject;
      alertingOnly: boolean;
    }): Promise<SecurityConnectorSettings> => {
      if (!data.isComplete) {
        return SecurityEventConnectionServiceType.validateCredentials(settings);
      }

      return SecurityEventConnectionServiceType.validateSettings({
        ...settings,
        requireRequiredSecrets: true,
      });
    };

    const connectionIdValue: JSONValue | undefined = body["connectionId"];

    if (connectionIdValue === undefined || connectionIdValue === null) {
      return {
        settings: await validate({
          provider: body["provider"],
          config: SecurityEventConnectionServiceType.parseJsonObject(
            body["config"],
            "Configuration",
          ),
          secrets: SecurityEventConnectionServiceType.parseJsonObject(
            body["secrets"],
            "Credentials",
          ),
          alertingOnly: alertingOnlyValue !== false,
        }),
        connection: undefined,
        recordRun: false,
      };
    }

    const connectionId: string = String(connectionIdValue);

    if (!ObjectID.isValidUUID(connectionId)) {
      throw new BadDataException("A valid connection ID is required.");
    }

    const accessible: SecurityEventConnection | null =
      await this.service.findOneBy({
        query: { _id: connectionId, projectId },
        select: { _id: true, projectId: true },
        props,
      });
    CommonAPI.assertResourceBelongsToProject({
      resourceProjectId: accessible?.projectId,
      projectId,
    });

    const loaded: SecurityEventConnection | null =
      await this.service.findOneById({
        id: new ObjectID(connectionId),
        select: {
          _id: true,
          projectId: true,
          name: true,
          provider: true,
          config: true,
          secrets: true,
          alertingOnly: true,
          isEnabled: true,
          pollIntervalInMinutes: true,
          createdAt: true,
          lastPolledAt: true,
          lastSuccessfulPollAt: true,
          lastEventIngestedAt: true,
          lastError: true,
          // Blocking on: the test checks its write access too (#10343).
          blockingSettings: true,
        },
        props: { isRoot: true },
      });

    if (!loaded || !loaded.provider) {
      throw new BadDataException("The connection no longer exists.");
    }

    const stored: SecurityConnectorSettings =
      await this.service.getConnectorSettings(loaded);
    const config: JSONObject =
      body["config"] !== undefined
        ? SecurityEventConnectionServiceType.parseJsonObject(
            body["config"],
            "Configuration",
          )
        : stored.config;
    const overlay: JSONObject =
      body["secrets"] !== undefined
        ? SecurityEventConnectionServiceType.parseJsonObject(
            body["secrets"],
            "Credentials",
          )
        : {};
    /*
     * The merge a save would apply. Testing with a different rule would
     * pass settings that cannot be stored, or report a cleared credential
     * as still in use (review finding optional-secret-cannot-be-cleared).
     */
    const secrets: JSONObject = SecurityEventConnectionServiceType.mergeSecrets(
      {
        definition: SecurityEventConnectionServiceType.getDefinitionOrThrow(
          loaded.provider,
        ),
        stored: stored.secrets,
        provided: overlay,
      },
    );
    const alertingOnly: boolean =
      typeof alertingOnlyValue === "boolean"
        ? alertingOnlyValue
        : stored.alertingOnly;

    const settings: SecurityConnectorSettings = await validate({
      provider: loaded.provider,
      config,
      secrets,
      alertingOnly,
    });

    return {
      settings,
      connection: loaded,
      recordRun:
        data.isComplete &&
        !SecurityEventConnectionAPI.overlaysStoredSettings({
          stored,
          config,
          providedSecrets: overlay,
          alertingOnly,
        }),
    };
  }

  private assertCanOperate(props: DatabaseCommonInteractionProps): void {
    CommonAPI.assertPermittedInProject({
      databaseProps: props,
      allowedPermissions: new SecurityEventConnection().getUpdatePermissions(),
      errorMessage:
        "Project Owners, Project Admins, and Security Admins can run connection diagnostics.",
    });
  }

  /*
   * Whether a saved connection is tested with anything other than what it
   * stores (the edit form's unsaved values). Such a test is not recorded in
   * the connection's run history: a row describing settings that were
   * never saved would misstate that history, the defect the Google SecOps
   * test route fixed with the same rule (review finding
   * edit-form-test-ignores-edited-settings). Called only once the tested
   * settings have validated.
   *
   *  - config is compared by value, not by shape. Connectors trim what they
   *    read (readSettingString) and a form sends an optional field it left
   *    empty as "" where the stored row may have no key at all, so " us "
   *    equals "us", and "" or null equals an absent key. Anything else that
   *    differs is an overlay.
   *  - ANY provided secret is an overlay: a non-empty value even when it
   *    equals the stored one, and null even for a key that is not stored.
   *    Comparing against the stored secrets would let "was a row recorded"
   *    tell the caller whether a guessed credential, or an optional one, is
   *    stored, and secrets are write-only. "" and undefined keep the stored
   *    value (mergeSecrets), so they test what is saved.
   *  - alertingOnly is an overlay only when the tested value differs from
   *    the stored one; an equal value tests what is saved.
   */
  private static overlaysStoredSettings(data: {
    stored: SecurityConnectorSettings;
    config: JSONObject;
    providedSecrets: JSONObject;
    alertingOnly: boolean;
  }): boolean {
    if (
      !SecurityEventConnectionAPI.haveSameConfigValues(
        data.stored.config,
        data.config,
      )
    ) {
      return true;
    }

    for (const key of Object.keys(data.providedSecrets)) {
      const value: JSONValue | undefined = data.providedSecrets[key];

      if (value === null || (value !== undefined && value !== "")) {
        return true;
      }
    }

    return data.alertingOnly !== data.stored.alertingOnly;
  }

  private static haveSameConfigValues(
    stored: JSONObject,
    tested: JSONObject,
  ): boolean {
    const storedValues: Record<string, string> =
      SecurityEventConnectionAPI.normalizeConfigValues(stored);
    const testedValues: Record<string, string> =
      SecurityEventConnectionAPI.normalizeConfigValues(tested);
    const storedKeys: Array<string> = Object.keys(storedValues);

    if (storedKeys.length !== Object.keys(testedValues).length) {
      return false;
    }

    return storedKeys.every((key: string): boolean => {
      return testedValues[key] === storedValues[key];
    });
  }

  private static normalizeConfigValues(
    config: JSONObject,
  ): Record<string, string> {
    const normalized: Record<string, string> = {};

    for (const key of Object.keys(config)) {
      const value: JSONValue | undefined = config[key];

      if (value === undefined || value === null) {
        continue;
      }

      const text: string =
        typeof value === "object"
          ? JSON.stringify(value)
          : String(value).trim();

      if (text) {
        normalized[key] = text;
      }
    }

    return normalized;
  }
}
