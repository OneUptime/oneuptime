import DatabaseService from "./DatabaseService";
import Model from "../../Models/DatabaseModels/SecurityEventConnection";
import CreateBy from "../Types/Database/CreateBy";
import DeleteBy from "../Types/Database/DeleteBy";
import UpdateBy from "../Types/Database/UpdateBy";
import { OnCreate, OnDelete, OnUpdate } from "../Types/Database/Hooks";
import BadDataException from "../../Types/Exception/BadDataException";
import { JSONObject, JSONValue } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import SecurityEventConnectorProvider, {
  isSecurityEventConnectorProvider,
} from "../../Types/SecurityEvent/Connectors/SecurityEventConnectorProvider";
import {
  ConnectorField,
  SecurityEventConnectorDefinition,
  getSecurityEventConnectorDefinition,
  isBlockingTurnedOn,
} from "../../Types/SecurityEvent/Connectors/SecurityEventConnectorCatalog";
import DataSourceEgressGuard from "../Utils/DataSource/EgressGuard";
import SecurityBlocklistJobs from "../Utils/SecurityBlocklist/SecurityBlocklistJobs";
import SecurityEventConnectorRegistry from "../Utils/SecurityEvent/Connectors/SecurityEventConnectorRegistry";
import { SecurityConnectorSettings } from "../Utils/SecurityEvent/Connectors/Types";
import {
  CloudflareBlockingSettings,
  isCloudflareBlockingRemovalPending,
  readCloudflareBlockingSettings,
  readCloudflareBlockingStatus,
} from "../../Types/SecurityBlocklist/CloudflareBlocking";

/*
 * Validation happens at save time so a connection that stores is a
 * connection the poller can use: a wrong key, a missing secret or an
 * unsupported URL surfaces to the person configuring it, not as a
 * lastError on the cron an hour later.
 */
export class Service extends DatabaseService<Model> {
  public constructor() {
    super(Model);
  }

  /*
   * Parse the JSON a form submits for `config`/`secrets`. Both may arrive
   * as an object or as a JSON string; anything else is a 400.
   */
  public static parseJsonObject(value: unknown, fieldName: string): JSONObject {
    if (value === undefined || value === null || value === "") {
      return {};
    }

    let parsed: unknown = value;

    if (typeof value === "string") {
      try {
        parsed = JSON.parse(value);
      } catch {
        throw new BadDataException(`${fieldName} must be a JSON object.`);
      }
    }

    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
      throw new BadDataException(`${fieldName} must be a JSON object.`);
    }

    return parsed as JSONObject;
  }

  /*
   * Keys are the catalog's; values are strings, numbers or booleans. Unknown
   * keys are rejected rather than stored, so a typo in a field key cannot
   * silently become "the setting was never provided".
   *
   * A "json" field (a Google Cloud service-account key) holds the JSON
   * document as the text that was pasted. It must parse to an object, so a
   * truncated paste is a form error rather than a poll that fails forever,
   * but it is stored and handed to the connector as that string, never as
   * a parsed object: the secrets blob only holds scalar values and the
   * connector parses the document itself.
   */
  public static validateFields(data: {
    // Only its title is read, so a SIEM destination's definition fits too.
    definition: Pick<SecurityEventConnectorDefinition, "title">;
    fields: Array<ConnectorField>;
    values: JSONObject;
    label: string;
    requireRequiredFields: boolean;
  }): void {
    const fieldsByKey: Map<string, ConnectorField> = new Map(
      data.fields.map((field: ConnectorField): [string, ConnectorField] => {
        return [field.key, field];
      }),
    );

    for (const key of Object.keys(data.values)) {
      const field: ConnectorField | undefined = fieldsByKey.get(key);

      if (!field) {
        throw new BadDataException(
          `${data.label} contains an unknown setting "${key}" for ${data.definition.title}.`,
        );
      }

      const value: JSONValue = data.values[key] as JSONValue;

      if (
        field.type === "json" &&
        value !== null &&
        value !== undefined &&
        typeof value === "object"
      ) {
        /*
         * An API client, or a form that converted its editor's text, sent
         * the document already parsed. "Must be a JSON object" would read
         * as nonsense for an object, so name the shape that is expected.
         */
        throw new BadDataException(
          `${field.title} must be sent as JSON text (a string), not as a parsed object.`,
        );
      }

      if (
        value !== null &&
        value !== undefined &&
        typeof value !== "string" &&
        typeof value !== "number" &&
        typeof value !== "boolean"
      ) {
        throw new BadDataException(
          `${data.label} setting "${key}" must be a string, number or boolean.`,
        );
      }
    }

    for (const field of data.fields) {
      const raw: JSONValue | undefined = data.values[field.key];
      const isEmpty: boolean =
        raw === undefined ||
        raw === null ||
        (typeof raw === "string" && raw.trim() === "");

      if (isEmpty) {
        if (field.required && data.requireRequiredFields) {
          throw new BadDataException(
            `${field.title} is required for ${data.definition.title}.`,
          );
        }

        continue;
      }

      if (field.type === "dropdown" && field.options) {
        const allowed: Array<string> = field.options.map(
          (option: { value: string }): string => {
            return option.value;
          },
        );

        if (!allowed.includes(String(raw))) {
          throw new BadDataException(
            `${field.title} must be one of: ${allowed.join(", ")}.`,
          );
        }
      }

      if (field.type === "number") {
        const numeric: number = Number(raw);

        if (!Number.isFinite(numeric)) {
          throw new BadDataException(`${field.title} must be a number.`);
        }
      }

      if (field.type === "toggle" && typeof raw !== "boolean") {
        throw new BadDataException(`${field.title} must be true or false.`);
      }

      if (field.type === "json" && !Service.isJsonObjectText(raw)) {
        throw new BadDataException(`${field.title} must be a JSON object.`);
      }

      if (field.type === "url") {
        let parsed: URL;

        try {
          parsed = new URL(String(raw));
        } catch {
          throw new BadDataException(
            `${field.title} must be an absolute https URL.`,
          );
        }

        if (parsed.protocol !== "https:" && parsed.protocol !== "http:") {
          throw new BadDataException(
            `${field.title} must be an http or https URL.`,
          );
        }

        if (parsed.username || parsed.password) {
          throw new BadDataException(
            `${field.title} must not embed credentials in the URL.`,
          );
        }
      }
    }
  }

  /*
   * True for text that parses to a JSON object. An array, a scalar or text
   * that is not JSON at all cannot be a service-account key, and neither
   * can a value that is not text (see validateFields).
   */
  private static isJsonObjectText(value: unknown): boolean {
    if (typeof value !== "string") {
      return false;
    }

    let parsed: unknown;

    try {
      parsed = JSON.parse(value);
    } catch {
      return false;
    }

    return (
      Boolean(parsed) && typeof parsed === "object" && !Array.isArray(parsed)
    );
  }

  /*
   * Tenant-chosen hosts go through the same egress policy every other
   * outbound connector uses. Validated here so a blocked address is a
   * form error rather than a poll that fails forever.
   */
  private static async assertUrlsAllowed(
    definition: SecurityEventConnectorDefinition,
    config: JSONObject,
  ): Promise<void> {
    for (const field of definition.configFields) {
      if (field.type !== "url") {
        continue;
      }

      const value: JSONValue | undefined = config[field.key];

      if (typeof value !== "string" || !value.trim()) {
        continue;
      }

      await DataSourceEgressGuard.assertUrlAllowed(value.trim());
    }
  }

  public static getDefinitionOrThrow(
    provider: unknown,
  ): SecurityEventConnectorDefinition {
    if (!isSecurityEventConnectorProvider(provider)) {
      throw new BadDataException(
        "Provider must be one of the supported security event connectors.",
      );
    }

    const definition: SecurityEventConnectorDefinition | undefined =
      getSecurityEventConnectorDefinition(provider);

    if (!definition) {
      throw new BadDataException(
        "Provider must be one of the supported security event connectors.",
      );
    }

    return definition;
  }

  /*
   * Full validation of unsaved settings: catalog shape, provider-specific
   * rules and egress policy. Used on create, on update (with the merged
   * secrets) and by the synchronous connection test for settings that were
   * never stored.
   */
  public static async validateSettings(data: {
    provider: unknown;
    config: JSONObject;
    secrets: JSONObject;
    alertingOnly: boolean;
    requireRequiredSecrets: boolean;
  }): Promise<SecurityConnectorSettings> {
    const definition: SecurityEventConnectorDefinition =
      this.getDefinitionOrThrow(data.provider);

    this.validateFields({
      definition,
      fields: definition.configFields,
      values: data.config,
      label: "Configuration",
      requireRequiredFields: true,
    });

    this.validateFields({
      definition,
      fields: definition.secretFields,
      values: data.secrets,
      label: "Credentials",
      requireRequiredFields: data.requireRequiredSecrets,
    });

    const settings: SecurityConnectorSettings = {
      provider: definition.provider,
      config: data.config,
      secrets: data.secrets,
      alertingOnly: data.alertingOnly,
    };

    SecurityEventConnectorRegistry.getConnector(
      definition.provider,
    ).validateSettings(settings);

    await this.assertUrlsAllowed(definition, data.config);

    return settings;
  }

  /*
   * Validation of settings a form holds before it has asked for all of
   * them: the credentials in full, and only the shape of the configuration
   * there is (no required field may be missing yet). A Cloudflare form
   * lists the token's accounts and zones (POST /field-choices) before
   * either is picked. The connector checks the credentials themselves when
   * it lists.
   */
  public static validateCredentials(data: {
    provider: unknown;
    config: JSONObject;
    secrets: JSONObject;
    alertingOnly: boolean;
  }): SecurityConnectorSettings {
    const definition: SecurityEventConnectorDefinition =
      this.getDefinitionOrThrow(data.provider);

    this.validateFields({
      definition,
      fields: definition.configFields,
      values: data.config,
      label: "Configuration",
      requireRequiredFields: false,
    });

    this.validateFields({
      definition,
      fields: definition.secretFields,
      values: data.secrets,
      label: "Credentials",
      requireRequiredFields: true,
    });

    return {
      provider: definition.provider,
      config: data.config,
      secrets: data.secrets,
      alertingOnly: data.alertingOnly,
    };
  }

  /*
   * Secrets are write-only, so an edit form cannot echo them back and a
   * rotation may replace only one key. Each submitted key is read as:
   *   - a non-empty value: replaces the stored one;
   *   - "" or undefined: keeps the stored one (an untouched password input);
   *   - null: removes the stored key.
   * Without the null case nothing could ever clear an optional credential,
   * and a stale one keeps winning downstream: a leftover AWS session token
   * is sent with a new long-lived key, a revoked Splunk token outranks the
   * username and password now on the form (review finding
   * optional-secret-cannot-be-cleared).
   *
   * The result is not validated here. Callers validate the merged object,
   * so clearing a required secret fails with that field's "is required"
   * message. A null for a key that is neither a credential of this
   * provider nor stored is refused, so a typo in a clear request is not
   * silently a no-op that leaves the credential in place.
   */
  public static mergeSecrets(data: {
    // A SIEM destination's definition has the same title and secret fields.
    definition: Pick<
      SecurityEventConnectorDefinition,
      "title" | "secretFields"
    >;
    stored: JSONObject;
    provided: JSONObject;
  }): JSONObject {
    const knownKeys: Set<string> = new Set(
      data.definition.secretFields.map((field: ConnectorField): string => {
        return field.key;
      }),
    );
    const merged: JSONObject = { ...data.stored };

    for (const key of Object.keys(data.provided)) {
      const value: JSONValue | undefined = data.provided[key];

      if (value === null) {
        if (
          !knownKeys.has(key) &&
          !Object.prototype.hasOwnProperty.call(data.stored, key)
        ) {
          throw new BadDataException(
            `Credentials contains an unknown setting "${key}" for ${data.definition.title}.`,
          );
        }

        delete merged[key];
        continue;
      }

      if (value === undefined || value === "") {
        continue;
      }

      merged[key] = value;
    }

    return merged;
  }

  private static validatePollInterval(value: unknown): void {
    if (value === undefined) {
      return;
    }

    if (
      typeof value !== "number" ||
      !Number.isInteger(value) ||
      value < 1 ||
      value > 1440
    ) {
      throw new BadDataException(
        "Poll interval must be a whole number of minutes between 1 and 1440.",
      );
    }
  }

  protected override async onBeforeCreate(
    createBy: CreateBy<Model>,
  ): Promise<OnCreate<Model>> {
    const definition: SecurityEventConnectorDefinition =
      Service.getDefinitionOrThrow(createBy.data.provider);

    const config: JSONObject = Service.parseJsonObject(
      createBy.data.config,
      "Configuration",
    );
    const secrets: JSONObject = Service.parseJsonObject(
      createBy.data.secrets,
      "Credentials",
    );

    Service.validatePollInterval(createBy.data.pollIntervalInMinutes);

    if (
      createBy.data.alertingOnly !== undefined &&
      typeof createBy.data.alertingOnly !== "boolean"
    ) {
      throw new BadDataException(
        "Alerting records only must be true or false.",
      );
    }

    await Service.validateSettings({
      provider: definition.provider,
      config,
      secrets,
      alertingOnly: createBy.data.alertingOnly !== false,
      requireRequiredSecrets: true,
    });

    createBy.data.config = config;
    createBy.data.secrets = JSON.stringify(secrets);

    if (createBy.data.pollIntervalInMinutes === undefined) {
      createBy.data.pollIntervalInMinutes =
        definition.defaultPollIntervalInMinutes;
    }

    return { createBy, carryForward: null };
  }

  /*
   * A connection that blocks (Microsoft Defender, CrowdStrike, CrowdSec) is
   * a new destination of the blocklist: its project is reconciled at once,
   * not at the sweep (#12162).
   */
  protected override async onCreateSuccess(
    onCreate: OnCreate<Model>,
    createdItem: Model,
  ): Promise<Model> {
    const projectId: ObjectID | undefined =
      createdItem.projectId || onCreate.createBy.data.projectId;

    if (
      projectId &&
      isBlockingTurnedOn(createdItem.config || onCreate.createBy.data.config)
    ) {
      await SecurityBlocklistJobs.queueReconcile(projectId);
    }

    return createdItem;
  }

  /*
   * Provided secrets are merged over the stored ones by mergeSecrets (a
   * value replaces, "" or undefined keeps, null removes); the merged object
   * is what gets validated and re-encrypted.
   */
  protected override async onBeforeUpdate(
    updateBy: UpdateBy<Model>,
  ): Promise<OnUpdate<Model>> {
    /*
     * Read through a plain JSON view: the typed partial of a model with JSON
     * columns is recursive enough that TypeScript gives up instantiating it
     * ("excessively deep"), and the values are validated by hand anyway.
     */
    const incoming: JSONObject = updateBy.data as unknown as JSONObject;

    if (incoming["provider"] !== undefined) {
      throw new BadDataException(
        "The provider of a connection cannot be changed. Create a new connection instead.",
      );
    }

    Service.validatePollInterval(incoming["pollIntervalInMinutes"]);

    if (
      incoming["alertingOnly"] !== undefined &&
      typeof incoming["alertingOnly"] !== "boolean"
    ) {
      throw new BadDataException(
        "Alerting records only must be true or false.",
      );
    }

    const touchesSettings: boolean =
      incoming["config"] !== undefined || incoming["secrets"] !== undefined;

    if (!touchesSettings) {
      return { updateBy, carryForward: null };
    }

    // The one connection an update names by its id.
    const connectionId: string | undefined = Service.getOneRowIdNamedBy(
      updateBy.query,
    )?.toString();

    if (!connectionId || !ObjectID.isValidUUID(connectionId)) {
      throw new BadDataException(
        "Configuration and credentials can only be updated one connection at a time.",
      );
    }

    const current: Model | null = await this.findOneById({
      id: new ObjectID(connectionId),
      select: {
        _id: true,
        projectId: true,
        provider: true,
        config: true,
        secrets: true,
        alertingOnly: true,
      },
      props: { isRoot: true },
    });

    if (!current || !current.provider) {
      throw new BadDataException("The connection no longer exists.");
    }

    const config: JSONObject =
      incoming["config"] !== undefined
        ? Service.parseJsonObject(incoming["config"], "Configuration")
        : Service.parseJsonObject(current.config, "Configuration");

    const storedSecrets: JSONObject = Service.parseJsonObject(
      current.secrets,
      "Credentials",
    );
    const providedSecrets: JSONObject =
      incoming["secrets"] !== undefined
        ? Service.parseJsonObject(incoming["secrets"], "Credentials")
        : {};

    const mergedSecrets: JSONObject = Service.mergeSecrets({
      definition: Service.getDefinitionOrThrow(current.provider),
      stored: storedSecrets,
      provided: providedSecrets,
    });

    await Service.validateSettings({
      provider: current.provider,
      config,
      secrets: mergedSecrets,
      alertingOnly:
        typeof incoming["alertingOnly"] === "boolean"
          ? incoming["alertingOnly"]
          : current.alertingOnly !== false,
      requireRequiredSecrets: true,
    });

    incoming["config"] = config;
    incoming["secrets"] = JSON.stringify(mergedSecrets);

    // Blocking turned on or off, or its credentials changed: the blocklist is reconciled once the update is saved.
    const isBlockingChanged: boolean =
      isBlockingTurnedOn(current.config) || isBlockingTurnedOn(config);

    return {
      updateBy,
      carryForward:
        isBlockingChanged && current.projectId
          ? { blocklistProjectId: current.projectId }
          : null,
    };
  }

  /*
   * A connection whose blocking was turned on or off, or whose settings
   * changed while it blocks: its project's blocklist is reconciled at once,
   * not at the sweep (#12162).
   */
  protected override async onUpdateSuccess(
    onUpdate: OnUpdate<Model>,
    _updatedItemIds: Array<ObjectID>,
  ): Promise<OnUpdate<Model>> {
    const projectId: ObjectID | undefined = (
      onUpdate.carryForward as { blocklistProjectId?: ObjectID } | null
    )?.blocklistProjectId;

    if (projectId) {
      await SecurityBlocklistJobs.queueReconcile(projectId);
    }

    return onUpdate;
  }

  /*
   * A Cloudflare connection that blocks addresses, or whose lists and rules
   * OneUptime is still taking away, is not deleted (#10343): turning blocking
   * off first asks whether to take OneUptime's lists and rules away from
   * Cloudflare, and does so - which takes the connection's token, gone with
   * the connection. Turned off and settled, it deletes as any other.
   */
  protected override async onBeforeDelete(
    deleteBy: DeleteBy<Model>,
  ): Promise<OnDelete<Model>> {
    const rows: Array<Model> = await this.findRowsAndHoldDeleteToThem(
      deleteBy,
      {
        _id: true,
        projectId: true,
        name: true,
        provider: true,
        config: true,
        blockingSettings: true,
        blockingStatus: true,
      },
    );

    for (const row of rows) {
      if (row.provider !== SecurityEventConnectorProvider.Cloudflare) {
        continue;
      }

      const settings: CloudflareBlockingSettings =
        readCloudflareBlockingSettings(row.blockingSettings);

      if (settings.isEnabled) {
        throw new BadDataException(
          `${row.name || "This connection"} blocks addresses at Cloudflare. Turn blocking off first: OneUptime then asks whether to remove its lists and rules from Cloudflare.`,
        );
      }

      if (
        isCloudflareBlockingRemovalPending(
          settings,
          readCloudflareBlockingStatus(row.blockingStatus),
        )
      ) {
        throw new BadDataException(
          `OneUptime is still removing its lists and rules from Cloudflare for ${row.name || "this connection"}. Delete it once that is done, in a few minutes.`,
        );
      }
    }

    // The projects that lose a destination of their blocklist: reconciled once the delete is done.
    const blocklistProjects: Map<string, ObjectID> = new Map();

    for (const row of rows) {
      if (row.projectId && isBlockingTurnedOn(row.config)) {
        blocklistProjects.set(row.projectId.toString(), row.projectId);
      }
    }

    return {
      deleteBy,
      carryForward: Array.from(blocklistProjects.values()),
    };
  }

  /*
   * A deleted connection that blocked is no longer a destination: its
   * blocks' rows there say so at once, not at the sweep (#12162).
   */
  protected override async onDeleteSuccess(
    onDelete: OnDelete<Model>,
    _itemIdsBeforeDelete: Array<ObjectID>,
  ): Promise<OnDelete<Model>> {
    await SecurityBlocklistJobs.queueReconciles(
      (onDelete.carryForward as Array<ObjectID> | null) || [],
    );

    return onDelete;
  }

  /*
   * Decrypted settings for the poller and the tester. Root read; the
   * returned object must never be serialized into a response or a log.
   */
  public async getConnectorSettings(
    connection: Model,
  ): Promise<SecurityConnectorSettings> {
    let secretsJson: string | undefined = connection.secrets;
    let config: JSONObject | undefined = connection.config;
    let provider: SecurityEventConnectorProvider | undefined =
      connection.provider;
    let alertingOnly: boolean = connection.alertingOnly !== false;
    let blockingSettings: JSONObject | undefined = connection.blockingSettings;
    let projectId: ObjectID | undefined = connection.projectId;

    if (
      (secretsJson === undefined ||
        config === undefined ||
        provider === undefined) &&
      connection.id
    ) {
      const loaded: Model | null = await this.findOneById({
        id: connection.id,
        select: {
          _id: true,
          projectId: true,
          provider: true,
          config: true,
          secrets: true,
          alertingOnly: true,
          blockingSettings: true,
        },
        props: { isRoot: true },
      });

      if (!loaded) {
        throw new BadDataException("The connection no longer exists.");
      }

      secretsJson = loaded.secrets;
      config = loaded.config;
      provider = loaded.provider;
      alertingOnly = loaded.alertingOnly !== false;
      blockingSettings = loaded.blockingSettings;
      projectId = loaded.projectId;
    }

    const definition: SecurityEventConnectorDefinition =
      Service.getDefinitionOrThrow(provider);
    const blocking: CloudflareBlockingSettings =
      readCloudflareBlockingSettings(blockingSettings);

    return {
      provider: definition.provider,
      config: Service.parseJsonObject(config, "Configuration"),
      secrets: Service.parseJsonObject(secretsJson, "Credentials"),
      alertingOnly,
      // Blocking on: Test Connection checks the write access it needs (#10343).
      ...(blocking.isEnabled && projectId
        ? {
            blocking: {
              projectId: projectId.toString(),
              zoneIds: blocking.zoneIds,
            },
          }
        : {}),
    };
  }
}

export default new Service();
