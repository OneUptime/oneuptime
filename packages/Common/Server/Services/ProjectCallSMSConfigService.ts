import TrialFeatureGate, {
  TrialHeldBackFeature,
} from "../Utils/Billing/TrialFeatureGate";
import DatabaseService from "./DatabaseService";
import TwilioConfig from "../../Types/CallAndSMS/TwilioConfig";
import {
  extractProviderOutboundUrls,
  extractProviderTcpTargets,
  ProviderTcpTarget,
  ResolvedCallAndSmsProviderConfig,
  validateProviderConfiguration,
} from "../../Types/CallAndSMS/CallAndSmsProviderConfig";
import CallAndSmsProviderTypes, {
  CALL_AND_SMS_PROVIDER_CATALOG,
  CallAndSmsProviderType,
} from "../../Types/CallAndSMS/CallAndSmsProviderType";
import {
  mergeFlatProviderSecrets,
  parseProviderSecretsJSON,
  stringifyProviderSecretsJSON,
} from "../../Types/CallAndSMS/ProviderSecretMerge";
import { JSONObject } from "../../Types/JSON";
import BadDataException from "../../Types/Exception/BadDataException";
import DatabaseNotConnectedException from "../../Types/Exception/DatabaseNotConnectedException";
import Model from "../../Models/DatabaseModels/ProjectCallSMSConfig";
import TwilioPhoneNumbers from "../../Types/CallAndSMS/TwilioPhoneNumbers";
import TwilioConfigUses, {
  SMS_PHONE_NUMBERS_TITLE,
  TwilioConfigUse,
} from "../../Types/CallAndSMS/TwilioConfigUse";
import TwilioConfigWrite, {
  TwilioUseAndNumbers,
} from "../../Types/CallAndSMS/TwilioConfigWrite";
import TwilioConfigDefaults, {
  ProjectTwilioConfigDefaultRow,
  TwilioConfigDefaultChange,
  TwilioConfigDefaultColumn,
  TwilioConfigDefaultFlags,
} from "../../Types/CallAndSMS/TwilioConfigDefaults";
import { TwilioMessageKind } from "../../Utils/Project/TwilioAccount";
import Phone from "../../Types/Phone";
import {
  getCallVoiceError,
  toCallVoiceValue,
  toStoredCallVoice,
} from "../../Types/Call/CallVoice";
import CreateBy from "../Types/Database/CreateBy";
import DeleteBy from "../Types/Database/DeleteBy";
import UpdateBy from "../Types/Database/UpdateBy";
import { OnCreate, OnDelete, OnUpdate } from "../Types/Database/Hooks";
import LIMIT_MAX from "../../Types/Database/LimitMax";
import PartialEntity from "../../Types/Database/PartialEntity";
import ObjectID from "../../Types/ObjectID";
import QueryHelper from "../Types/Database/QueryHelper";
import SortOrder from "../../Types/BaseDatabase/SortOrder";
import IncomingCallPolicyService from "./IncomingCallPolicyService";
import IncomingCallPolicy from "../../Models/DatabaseModels/IncomingCallPolicy";
import releaseIncomingCallPhoneNumber from "../Utils/IncomingCallPhoneNumber";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import logger from "../Utils/Logger";
import Semaphore, { SemaphoreMutex } from "../Infrastructure/Semaphore";
import IncomingCallPolicyPhoneNumberService from "./IncomingCallPolicyPhoneNumberService";
import IncomingCallPolicyPhoneNumber from "../../Models/DatabaseModels/IncomingCallPolicyPhoneNumber";
import PositiveNumber from "../../Types/PositiveNumber";
import WriteOnlyCredentialChanges from "../Utils/AuditLog/WriteOnlyCredentialChanges";
import SSRFProtection from "../Utils/SSRFProtection";
import crypto from "crypto";
import {
  PROJECT_DEFAULT_TWILIO_CONFIG_SELECT,
  PROJECT_TWILIO_CONFIG_USE_SELECT,
} from "../Utils/TwilioConfigSelect";
import Select from "../Types/Database/Select";
import ProjectSendingHealthUtil, {
  ProjectSendingHealth,
} from "../../Types/ProjectSending/ProjectSendingHealth";

/*
 * The list of SMS numbers a config stores is checked, by the name the forms
 * give it (SMS_PHONE_NUMBERS_TITLE), when it is written, so a number that
 * could never send is refused as it is typed rather than when an alert goes
 * out. The older list of secondary numbers is read as tolerantly as ever and
 * is not refused here: the API and Terraform keep accepting what they always
 * did.
 */

// The columns of a config - stored, or a write's - that what it is used for reads.
interface UseAndNumberColumns {
  usedFor?: unknown;
  twilioPrimaryPhoneNumber?: unknown;
  twilioSmsPhoneNumbers?: unknown;
}

// A config's use and numbers, as TwilioConfigWrite reads them.
const useAndNumbersOf: (config: UseAndNumberColumns) => TwilioUseAndNumbers = (
  config: UseAndNumberColumns,
): TwilioUseAndNumbers => {
  return {
    use: config.usedFor,
    primaryPhoneNumber: config.twilioPrimaryPhoneNumber,
    smsPhoneNumbers: config.twilioSmsPhoneNumbers,
  };
};

/*
 * What the project-default rule (Types/CallAndSMS/TwilioConfigDefaults)
 * reads of each of a project's configs.
 */
const PROJECT_DEFAULTS_RULE_SELECT: {
  _id: true;
  usedFor: true;
  isProjectDefault: true;
  isProjectDefaultForSms: true;
  isProjectDefaultForCalls: true;
} = {
  _id: true,
  usedFor: true,
  isProjectDefault: true,
  isProjectDefaultForSms: true,
  isProjectDefaultForCalls: true,
};

/*
 * The columns only the rule writes. A write that holds one is the rule's
 * own - nobody else may write them - and is not settled again.
 */
const RULE_COLUMNS: ReadonlyArray<string> = [
  "isProjectDefaultForSms",
  "isProjectDefaultForCalls",
];

/*
 * The columns whose change can move a project's defaults: the switch
 * itself, and what a config is used for - a default made "SMS only" stops
 * being the default for calls, and one made "Calls and SMS" takes the calls
 * when no config has them.
 */
const COLUMNS_THE_DEFAULTS_FOLLOW: ReadonlyArray<string> = [
  "isProjectDefault",
  "usedFor",
];

/*
 * The columns a config's SMS and calls go out with: its account, its
 * numbers and what it is used for. Saved, a config starts again at
 * untested - what its sends taught was learned with the settings before
 * (#12937), as the server's own channels start again when theirs are saved.
 */
const SENDING_COLUMNS: ReadonlyArray<string> = [
  "twilioAccountSID",
  "twilioAuthToken",
  "twilioPrimaryPhoneNumber",
  "twilioSecondaryPhoneNumbers",
  "twilioSmsPhoneNumbers",
  "usedFor",
];

// A project's default config for a kind of message, and how its sends went (#12937).
export interface ProjectDefaultTwilioConfigHealth {
  config: TwilioConfig;
  health: ProjectSendingHealth;
}

// What a delete carries to onDeleteSuccess: the projects that lose a default.
interface DeleteCarryForward {
  projectIdsLosingADefault: Array<ObjectID>;
}

const isWritten: (data: Record<string, unknown>, column: string) => boolean = (
  data: Record<string, unknown>,
  column: string,
): boolean => {
  return data[column] !== undefined;
};

export const PROJECT_CALL_SMS_WRITE_ONLY_CREDENTIAL_COLUMNS: ReadonlyArray<string> =
  ["providerSecrets"];

const PROJECT_GATEWAY_SECRET_BYTES: number = 32;

export class Service extends DatabaseService<Model> {
  public constructor() {
    super(Model);
  }

  /*
   * Strip write-only encrypted providerSecrets from create() return value so
   * BaseAPI and workflows never serialize ciphertext back (mirrors
   * ProjectSmtpConfigService.create).
   */
  @CaptureSpan()
  public override async create(createBy: CreateBy<Model>): Promise<Model> {
    const created: Model = await super.create(createBy);
    const row: Record<string, unknown> = created as unknown as Record<
      string,
      unknown
    >;

    for (const column of PROJECT_CALL_SMS_WRITE_ONLY_CREDENTIAL_COLUMNS) {
      row[column] = undefined;
    }

    return created;
  }

  private static generateGatewaySecret(): string {
    return crypto.randomBytes(PROJECT_GATEWAY_SECRET_BYTES).toString("hex");
  }

  private static isAwsProviderType(
    providerType: CallAndSmsProviderType,
  ): boolean {
    return (
      providerType === CallAndSmsProviderType.AwsEndUserMessaging ||
      providerType === CallAndSmsProviderType.AmazonSns
    );
  }

  private static async assertProviderUrlsSafe(
    providerType: CallAndSmsProviderType,
    config: JSONObject | undefined,
  ): Promise<void> {
    const urls: Array<string> = extractProviderOutboundUrls(
      providerType,
      config,
    );

    for (const url of urls) {
      await SSRFProtection.validateWebhookTargetIsSafe(url, {
        allowPrivateNetworkTargets: true,
      });
    }

    const tcpTargets: Array<ProviderTcpTarget> = extractProviderTcpTargets(
      providerType,
      config,
    );

    for (const target of tcpTargets) {
      await SSRFProtection.validateWebhookTargetIsSafe(
        SSRFProtection.formatTcpTargetUrl(target.host, target.port),
        {
          allowPrivateNetworkTargets: true,
          allowedProtocols: ["tcp"],
          targetLabel: target.label,
        },
      );
    }
  }

  private static assertNonTwilioConfigValid(data: {
    providerType: CallAndSmsProviderType;
    use: TwilioConfigUse;
    config: JSONObject;
    secrets: JSONObject;
    requireCredentials: boolean;
  }): void {
    const kinds: Array<TwilioMessageKind> = [];

    if (TwilioConfigUses.sendsSms(data.use)) {
      kinds.push(TwilioMessageKind.SMS);
    }

    if (TwilioConfigUses.makesCalls(data.use)) {
      kinds.push(TwilioMessageKind.Call);
    }

    for (const kind of kinds) {
      const error: string | null = validateProviderConfiguration({
        providerType: data.providerType,
        config: data.config,
        secrets: data.secrets,
        scope: "project",
        kind,
        requireCredentials: data.requireCredentials,
      });

      if (error) {
        throw new BadDataException(error);
      }
    }
  }

  @CaptureSpan()
  protected override async onBeforeCreate(
    createBy: CreateBy<Model>,
  ): Promise<OnCreate<Model>> {
    /*
     * A provider at a host the project names - a gateway, an HTTP template,
     * SMPP, SNPP or SIP - is held back from a trial without a card
     * (Utils/Billing/TrialFeatureGate). A cloud provider's account is not.
     */
    if (Service.isAtProjectHost(createBy.data.providerType)) {
      await TrialFeatureGate.assertMayUse({
        projectId: createBy.props.tenantId || createBy.data.projectId,
        feature: TrialHeldBackFeature.SmsAndCallProviders,
        props: createBy.props,
      });
    }

    const providerError: string | null =
      CallAndSmsProviderTypes.getProviderTypeError(createBy.data.providerType);

    if (providerError) {
      throw new BadDataException(providerError);
    }

    const providerType: CallAndSmsProviderType =
      CallAndSmsProviderTypes.toProviderType(createBy.data.providerType);
    createBy.data.providerType = providerType;

    if (
      createBy.data.usedFor === undefined &&
      providerType !== CallAndSmsProviderType.Twilio
    ) {
      createBy.data.usedFor =
        CallAndSmsProviderTypes.getDefaultUse(providerType);
    }

    Service.assertUseIsValid(createBy.data.usedFor);

    const resolvedUse: TwilioConfigUse = TwilioConfigUses.getUse(
      createBy.data.usedFor,
    );
    const incompatibleUseError: string | null =
      CallAndSmsProviderTypes.getUseIncompatibleError(
        providerType,
        resolvedUse,
      );

    if (incompatibleUseError) {
      throw new BadDataException(incompatibleUseError);
    }

    if (providerType === CallAndSmsProviderType.Twilio) {
      TwilioPhoneNumbers.assertListIsValid({
        title: SMS_PHONE_NUMBERS_TITLE,
        text: createBy.data.twilioSmsPhoneNumbers,
      });

      // A voice from OneUptime's list, or none (#10948).
      Service.assertCallVoiceIsValid(createBy.data);

      const missingNumberError: string | null =
        TwilioConfigWrite.getMissingNumberError(useAndNumbersOf(createBy.data));

      if (missingNumberError) {
        throw new BadDataException(missingNumberError);
      }
    } else {
      const config: JSONObject =
        createBy.data.providerConfig &&
        typeof createBy.data.providerConfig === "object" &&
        !Array.isArray(createBy.data.providerConfig)
          ? { ...(createBy.data.providerConfig as JSONObject) }
          : {};
      const secrets: JSONObject = parseProviderSecretsJSON(
        createBy.data.providerSecrets,
      );

      if (
        Service.isAwsProviderType(providerType) &&
        config["authenticationType"] === "IAM Role"
      ) {
        delete config["accessKeyId"];
        delete secrets["secretAccessKey"];
      }

      if (
        providerType === CallAndSmsProviderType.Gateway &&
        typeof config["url"] === "string" &&
        config["url"].trim() &&
        (!secrets["secret"] ||
          (typeof secrets["secret"] === "string" && !secrets["secret"].trim()))
      ) {
        secrets["secret"] = Service.generateGatewaySecret();
      }

      Service.assertNonTwilioConfigValid({
        providerType,
        use: resolvedUse,
        config,
        secrets,
        requireCredentials: true,
      });
      await Service.assertProviderUrlsSafe(providerType, config);

      createBy.data.providerConfig = config;
      const serializedSecrets: string | null =
        stringifyProviderSecretsJSON(secrets);
      createBy.data.providerSecrets =
        serializedSecrets === null
          ? (null as unknown as string)
          : serializedSecrets;
    }

    const projectId: ObjectID | undefined = createBy.data.projectId;

    /*
     * A project's first Twilio config becomes its default, so SMS and calls
     * to the project's members go through it as soon as it is saved: adding
     * your own Twilio account is asking for exactly that, and a config that
     * nothing uses until someone finds a switch is a trap. Only when the
     * caller leaves the choice out - an explicit false (the dashboard's
     * switch turned off, an API call, Terraform, which always sends one) is
     * kept. A project that already has a config keeps the one it uses.
     */
    if (
      projectId &&
      !this.isProjectDefaultChoiceGiven(createBy.data.isProjectDefault)
    ) {
      if (await this.isFirstConfigOfProject(projectId)) {
        createBy.data.isProjectDefault = true;
      }
    }

    /*
     * What the config is the default for - its SMS, its calls - is the
     * rule's to say once the config is saved (onCreateSuccess), never the
     * create's: the columns are computed, which a create's column check
     * lets through, so a value a create gives is dropped here.
     */
    createBy.data.isProjectDefaultForSms = false;
    createBy.data.isProjectDefaultForCalls = false;

    return { createBy, carryForward: [] };
  }

  /*
   * A config saved as the project default becomes the default for
   * everything it is used for, taking that from the project's other
   * configs - only now that it exists, so a create that is refused or fails
   * leaves the project's defaults where they were. The config handed back
   * says what it became the default for.
   */
  @CaptureSpan()
  protected override async onCreateSuccess(
    _onCreate: OnCreate<Model>,
    createdItem: Model,
  ): Promise<Model> {
    const id: ObjectID | null = createdItem.id;
    const projectId: ObjectID | undefined = createdItem.projectId;

    if (createdItem.isProjectDefault !== true || !id || !projectId) {
      return createdItem;
    }

    const defaults: Map<string, TwilioConfigDefaultFlags> =
      await this.settleProjectDefaults({
        projectId: projectId,
        madeDefaultIds: [id],
      });

    const flags: TwilioConfigDefaultFlags | undefined = defaults.get(
      id.toString(),
    );

    if (flags) {
      createdItem.isProjectDefault = flags.isProjectDefault;
      createdItem.isProjectDefaultForSms = flags.isProjectDefaultForSms;
      createdItem.isProjectDefaultForCalls = flags.isProjectDefaultForCalls;
    }

    return createdItem;
  }

  /*
   * Whether a create says whether the config is the project default. Null
   * says nothing either: DatabaseService stores the column default for it.
   */
  private isProjectDefaultChoiceGiven(
    isProjectDefault: boolean | null | undefined,
  ): boolean {
    return isProjectDefault !== undefined && isProjectDefault !== null;
  }

  // Whether the project has no Twilio config yet, so this one is its first.
  private async isFirstConfigOfProject(projectId: ObjectID): Promise<boolean> {
    const configCount: PositiveNumber = await this.countBy({
      query: {
        projectId: projectId,
      },
      props: {
        isRoot: true,
      },
    });

    return configCount.toNumber() === 0;
  }

  @CaptureSpan()
  protected override async onBeforeUpdate(
    updateBy: UpdateBy<Model>,
  ): Promise<OnUpdate<Model>> {
    WriteOnlyCredentialChanges.recordInAuditLog(
      updateBy,
      PROJECT_CALL_SMS_WRITE_ONLY_CREDENTIAL_COLUMNS,
    );

    const providerError: string | null =
      CallAndSmsProviderTypes.getProviderTypeError(updateBy.data.providerType);

    if (providerError) {
      throw new BadDataException(providerError);
    }

    TwilioPhoneNumbers.assertListIsValid({
      title: SMS_PHONE_NUMBERS_TITLE,
      text: updateBy.data.twilioSmsPhoneNumbers,
    });

    Service.assertUseIsValid(updateBy.data.usedFor);

    // A voice from OneUptime's list, or none (#10948).
    Service.assertCallVoiceIsValid(updateBy.data);

    const touchesNonTwilioColumns: boolean =
      updateBy.data.providerType !== undefined ||
      updateBy.data.providerConfig !== undefined ||
      updateBy.data.providerSecrets !== undefined ||
      updateBy.data.usedFor !== undefined;

    if (touchesNonTwilioColumns) {
      await this.prepareProviderUpdate(updateBy);
    }

    await this.assertUpdateKeepsNumbersForUse(updateBy);

    return { updateBy, carryForward: null };
  }

  // Whether a provider of this type sends through a host the project names.
  private static isAtProjectHost(providerType: unknown): boolean {
    return (
      CALL_AND_SMS_PROVIDER_CATALOG[
        CallAndSmsProviderTypes.toProviderType(providerType)
      ].category === "self-hosted"
    );
  }

  private async prepareProviderUpdate(
    updateBy: UpdateBy<Model>,
  ): Promise<void> {
    const rows: Array<Model> = await this.findRowsAndHoldUpdateToThem(
      updateBy,
      {
        _id: true,
        providerType: true,
        usedFor: true,
        providerConfig: true,
        providerSecrets: true,
      },
    );

    for (const row of rows) {
      const effectiveProvider: CallAndSmsProviderType =
        CallAndSmsProviderTypes.toProviderType(
          updateBy.data.providerType !== undefined
            ? updateBy.data.providerType
            : row.providerType,
        );

      // A provider at a host the project names: held back from a trial without a card.
      if (Service.isAtProjectHost(effectiveProvider)) {
        await TrialFeatureGate.assertMayUse({
          projectId: updateBy.props.tenantId,
          feature: TrialHeldBackFeature.SmsAndCallProviders,
          props: updateBy.props,
        });
      }
      const effectiveUse: TwilioConfigUse = TwilioConfigUses.getUse(
        updateBy.data.usedFor !== undefined
          ? updateBy.data.usedFor
          : row.usedFor,
      );

      const incompatibleUseError: string | null =
        CallAndSmsProviderTypes.getUseIncompatibleError(
          effectiveProvider,
          effectiveUse,
        );

      if (incompatibleUseError) {
        throw new BadDataException(incompatibleUseError);
      }

      if (effectiveProvider === CallAndSmsProviderType.Twilio) {
        continue;
      }

      const updateRecord: Record<string, unknown> =
        updateBy.data as unknown as Record<string, unknown>;
      const incomingConfigRaw: unknown = updateRecord["providerConfig"];
      const incomingConfig: JSONObject | undefined =
        incomingConfigRaw !== undefined
          ? incomingConfigRaw &&
            typeof incomingConfigRaw === "object" &&
            !Array.isArray(incomingConfigRaw)
            ? { ...(incomingConfigRaw as JSONObject) }
            : {}
          : undefined;

      const mergedConfig: JSONObject = incomingConfig
        ? incomingConfig
        : row.providerConfig &&
            typeof row.providerConfig === "object" &&
            !Array.isArray(row.providerConfig)
          ? { ...(row.providerConfig as JSONObject) }
          : {};

      const existingSecrets: JSONObject = parseProviderSecretsJSON(
        row.providerSecrets,
      );
      const mergedSecrets: JSONObject =
        updateBy.data.providerSecrets !== undefined
          ? mergeFlatProviderSecrets(
              existingSecrets,
              updateBy.data.providerSecrets,
            )
          : existingSecrets;

      if (
        Service.isAwsProviderType(effectiveProvider) &&
        mergedConfig["authenticationType"] === "IAM Role"
      ) {
        delete mergedConfig["accessKeyId"];
        delete mergedSecrets["secretAccessKey"];

        if (incomingConfig) {
          (updateBy.data as unknown as Record<string, unknown>)[
            "providerConfig"
          ] = mergedConfig;
        }
      }

      if (
        effectiveProvider === CallAndSmsProviderType.Gateway &&
        typeof mergedConfig["url"] === "string" &&
        mergedConfig["url"].trim() &&
        (!mergedSecrets["secret"] ||
          (typeof mergedSecrets["secret"] === "string" &&
            !mergedSecrets["secret"].trim()))
      ) {
        mergedSecrets["secret"] = Service.generateGatewaySecret();
      }

      Service.assertNonTwilioConfigValid({
        providerType: effectiveProvider,
        use: effectiveUse,
        config: mergedConfig,
        secrets: mergedSecrets,
        requireCredentials: true,
      });
      await Service.assertProviderUrlsSafe(effectiveProvider, mergedConfig);

      if (
        updateBy.data.providerSecrets !== undefined ||
        (Service.isAwsProviderType(effectiveProvider) &&
          mergedConfig["authenticationType"] === "IAM Role") ||
        effectiveProvider === CallAndSmsProviderType.Gateway
      ) {
        const serialized: string | null =
          stringifyProviderSecretsJSON(mergedSecrets);
        updateBy.data.providerSecrets =
          serialized === null ? (null as unknown as string) : serialized;
      }
    }
  }

  // A value for what a config is used for that is not one of the uses is refused.
  private static assertUseIsValid(value: unknown): void {
    const error: string | null = TwilioConfigUses.getUseError(value);

    if (error) {
      throw new BadDataException(error);
    }
  }

  /*
   * The voice a config's calls speak with is one from OneUptime's list
   * (Types/Call/CallVoice), or none - left out, null or empty - for the
   * account's default voice: a voice the list does not hold is refused,
   * so a typo through the API or Terraform says so. An empty one is stored
   * as none.
   */
  private static assertCallVoiceIsValid(data: {
    twilioCallVoice?: unknown;
  }): void {
    const value: unknown = data.twilioCallVoice;
    const error: string | null = getCallVoiceError(value);

    if (error) {
      throw new BadDataException(error);
    }

    if (value !== undefined) {
      data.twilioCallVoice = toStoredCallVoice(value);
    }
  }

  /*
   * An update that changes what a config is used for, or its number or its
   * SMS numbers, must leave it with the numbers its use takes - checked on
   * every row it writes, as that row will be once written
   * (TwilioConfigWrite). An update that changes none of them is let through
   * as it always was, whatever the row holds: renaming a config, or making
   * it the default, never fails over numbers a row made before the rule
   * lacks, and an API or Terraform write that sends every field back
   * unchanged changes nothing.
   */
  private async assertUpdateKeepsNumbersForUse(
    updateBy: UpdateBy<Model>,
  ): Promise<void> {
    const written: TwilioUseAndNumbers = useAndNumbersOf(updateBy.data);

    if (TwilioConfigWrite.getWrittenKeys(written).length === 0) {
      return;
    }

    const rows: Array<Model> = await this.findRowsAndHoldUpdateToThem(
      updateBy,
      PROJECT_TWILIO_CONFIG_USE_SELECT,
    );

    const providerRows: Array<Model> =
      updateBy.data.providerType !== undefined
        ? []
        : await this.findRowsAndHoldUpdateToThem(updateBy, {
            _id: true,
            providerType: true,
          });
    const providerById: Map<string, CallAndSmsProviderType> = new Map();

    for (const pRow of providerRows) {
      if (pRow.id) {
        providerById.set(
          pRow.id.toString(),
          CallAndSmsProviderTypes.toProviderType(pRow.providerType),
        );
      }
    }

    for (const row of rows) {
      const effectiveProvider: CallAndSmsProviderType =
        updateBy.data.providerType !== undefined
          ? CallAndSmsProviderTypes.toProviderType(updateBy.data.providerType)
          : (row.id ? providerById.get(row.id.toString()) : undefined) ||
            CallAndSmsProviderType.Twilio;

      if (effectiveProvider !== CallAndSmsProviderType.Twilio) {
        continue;
      }

      const error: string | null = TwilioConfigWrite.getUpdateError({
        stored: useAndNumbersOf(row),
        written: written,
      });

      if (error) {
        throw new BadDataException(error);
      }
    }
  }

  /*
   * Once an update that sets whether configs are the project default, or
   * what they are used for, has been saved (so after every permission
   * check), the projects of the configs it actually wrote are settled by
   * the rule: Set as Project Default makes them the default for everything
   * they are used for; Stop Using as Project Default leaves what they were
   * the default for to another default used for it, or to nobody; a default
   * made "SMS only" stops being the default for calls. The rule's own
   * writes - the only ones that write what a config is the default for -
   * are not settled again.
   */
  @CaptureSpan()
  protected override async onUpdateSuccess(
    onUpdate: OnUpdate<Model>,
    updatedItemIds: Array<ObjectID>,
  ): Promise<OnUpdate<Model>> {
    const data: Record<string, unknown> = onUpdate.updateBy.data as Record<
      string,
      unknown
    >;

    await this.forgetSendingHealthOnceSaved({
      data: data,
      updatedItemIds: updatedItemIds,
    });

    if (
      updatedItemIds.length === 0 ||
      RULE_COLUMNS.some((column: string): boolean => {
        return isWritten(data, column);
      }) ||
      !COLUMNS_THE_DEFAULTS_FOLLOW.some((column: string): boolean => {
        return isWritten(data, column);
      })
    ) {
      return onUpdate;
    }

    const updatedConfigs: Array<Model> = await this.findBy({
      query: {
        _id: QueryHelper.any(updatedItemIds),
      },
      select: {
        _id: true,
        projectId: true,
      },
      limit: updatedItemIds.length,
      skip: 0,
      props: {
        isRoot: true,
      },
    });

    // The configs the update wrote, by their project.
    const idsByProject: Map<string, Array<ObjectID>> = new Map();

    for (const config of updatedConfigs) {
      if (!config.id || !config.projectId) {
        continue;
      }

      const projectKey: string = config.projectId.toString();
      const ids: Array<ObjectID> = idsByProject.get(projectKey) || [];
      ids.push(config.id);
      idsByProject.set(projectKey, ids);
    }

    for (const [projectKey, ids] of idsByProject) {
      await this.settleProjectDefaults({
        projectId: new ObjectID(projectKey),
        madeDefaultIds: data["isProjectDefault"] === true ? ids : [],
      });
    }

    return onUpdate;
  }

  /*
   * The configs an update saved their account, auth token, numbers or use
   * on start again at untested (SENDING_COLUMNS, #12937): Setup Health and
   * project-can-send stop saying they fail, and their owners are told
   * again if they still do. A passive write, in one statement a config,
   * after the update itself has passed every check.
   */
  private async forgetSendingHealthOnceSaved(data: {
    data: Record<string, unknown>;
    updatedItemIds: Array<ObjectID>;
  }): Promise<void> {
    if (
      !SENDING_COLUMNS.some((column: string): boolean => {
        return isWritten(data.data, column);
      })
    ) {
      return;
    }

    try {
      for (const id of data.updatedItemIds) {
        await this.updateColumnsByIdWithoutHooks({
          id: id,
          data: {
            sendingHealth: null,
            failingNoticeSentToOwners: false,
          } as unknown as PartialEntity<Model>,
          skipUpdateDateColumn: true,
        });
      }
    } catch (err) {
      // Saved all the same: the next SMS or call through it says how it does.
      logger.warn(
        "Could not start a saved Twilio config again at untested after its settings were saved.",
      );
      logger.warn(err);
    }
  }

  /*
   * Settles one project's defaults by the rule (Types/CallAndSMS/
   * TwilioConfigDefaults): reads every config of the project as it stands
   * now that a write has been saved, and writes the flags the rule changes,
   * the configs that give something up first. Written as root - the caller
   * may not be able to read every config - and through the normal update
   * path, so each config's workflows, live updates and audit log run as for
   * any other change.
   *
   * Held to the project's lock while it reads and writes, so two writes
   * settled at once do not both read the configs before either has written
   * them and leave two configs the default for SMS. Without Valkey it
   * settles unlocked, as a project's default always was.
   *
   * Returns what each of the project's configs is the default for, once
   * settled.
   */
  private async settleProjectDefaults(data: {
    projectId: ObjectID;
    madeDefaultIds: Array<ObjectID>;
  }): Promise<Map<string, TwilioConfigDefaultFlags>> {
    let mutex: SemaphoreMutex | null = null;

    try {
      mutex = await Semaphore.lock({
        key: data.projectId.toString(),
        namespace: "ProjectCallSMSConfigService.settleProjectDefaults",
        lockTimeout: 15000,
        acquireTimeout: 15000,
        retryInterval: 100,
      });
    } catch (err) {
      logger.debug(
        "Settling the project's default Twilio configs without the project's lock (could not take it) for projectId: " +
          data.projectId.toString(),
      );
      logger.debug(err);
    }

    try {
      const configs: Array<Model> = await this.findBy({
        query: {
          projectId: data.projectId,
        },
        select: PROJECT_DEFAULTS_RULE_SELECT,
        sort: {
          createdAt: SortOrder.Ascending,
        },
        limit: LIMIT_MAX,
        skip: 0,
        props: {
          isRoot: true,
        },
      });

      const rows: Array<ProjectTwilioConfigDefaultRow> = [];

      for (const config of configs) {
        if (!config.id) {
          continue;
        }

        rows.push({
          id: config.id.toString(),
          use: config.usedFor,
          isProjectDefault: config.isProjectDefault,
          isProjectDefaultForSms: config.isProjectDefaultForSms,
          isProjectDefaultForCalls: config.isProjectDefaultForCalls,
        });
      }

      const madeDefaultIds: Array<string> = data.madeDefaultIds.map(
        (id: ObjectID): string => {
          return id.toString();
        },
      );

      const changes: Array<TwilioConfigDefaultChange> =
        TwilioConfigDefaults.getProjectDefaultChanges({
          configs: rows,
          madeDefaultIds: madeDefaultIds,
        });

      for (const change of changes) {
        await this.updateOneById({
          id: new ObjectID(change.id),
          data: {
            isProjectDefault: change.flags.isProjectDefault,
            isProjectDefaultForSms: change.flags.isProjectDefaultForSms,
            isProjectDefaultForCalls: change.flags.isProjectDefaultForCalls,
          },
          props: {
            isRoot: true,
          },
        });
      }

      return TwilioConfigDefaults.getProjectDefaults({
        configs: rows,
        madeDefaultIds: madeDefaultIds,
      });
    } finally {
      if (mutex) {
        try {
          await Semaphore.release(mutex);
        } catch (err) {
          logger.error(err);
        }
      }
    }
  }

  @CaptureSpan()
  protected override async onBeforeDelete(
    deleteBy: DeleteBy<Model>,
  ): Promise<OnDelete<Model>> {
    /*
     * When a Call/SMS config is deleted, release any incoming-call numbers
     * provisioned through it (so they don't keep billing on the provider) and
     * clear the now-dangling number fields on those policies. The config still
     * exists at this point, so the provider can be built to release the numbers.
     *
     * Only the configs the delete removes - the ones the caller may delete, in
     * the delete's own window - are read, and the delete is held to exactly
     * them before any provider call, so a window that shifts while the
     * provider answers cannot change which rows go.
     */
    const configs: Array<Model> = await this.findRowsAndHoldDeleteToThem(
      deleteBy,
      {
        _id: true,
        projectId: true,
        isProjectDefault: true,
      },
    );

    /*
     * The projects that lose a default with these configs: once they are
     * gone, what they were the default for goes to another default used for
     * it, or to nobody (onDeleteSuccess).
     */
    const carryForward: DeleteCarryForward = {
      projectIdsLosingADefault: [],
    };

    for (const config of configs) {
      if (config.isProjectDefault !== true || !config.projectId) {
        continue;
      }

      const projectId: ObjectID = config.projectId;

      if (
        !carryForward.projectIdsLosingADefault.some(
          (losing: ObjectID): boolean => {
            return losing.toString() === projectId.toString();
          },
        )
      ) {
        carryForward.projectIdsLosingADefault.push(projectId);
      }
    }

    for (const config of configs) {
      if (!config.id) {
        continue;
      }

      const phoneNumbers: Array<IncomingCallPolicyPhoneNumber> =
        await IncomingCallPolicyPhoneNumberService.findAllBy({
          query: {
            projectCallSMSConfigId: config.id,
          },
          select: {
            _id: true,
            callProviderPhoneNumberId: true,
            projectCallSMSConfigId: true,
          },
          props: {
            isRoot: true,
          },
        });

      /*
       * Snapshot scalar-only attachments before deleting child rows. The child
       * delete hook updates the compatibility mirror and can otherwise erase
       * an unmatched legacy SID before it is released from the provider.
       */
      const policies: Array<IncomingCallPolicy> =
        await IncomingCallPolicyService.findAllBy({
          query: {
            projectCallSMSConfigId: config.id,
          },
          select: {
            _id: true,
            callProviderPhoneNumberId: true,
            projectCallSMSConfigId: true,
          },
          props: {
            isRoot: true,
          },
        });

      const releasedProviderPhoneNumberIds: Set<string> = new Set();

      for (const phoneNumber of phoneNumbers) {
        if (
          !phoneNumber.callProviderPhoneNumberId ||
          !phoneNumber.projectCallSMSConfigId
        ) {
          continue;
        }

        if (
          releasedProviderPhoneNumberIds.has(
            phoneNumber.callProviderPhoneNumberId,
          )
        ) {
          continue;
        }

        await releaseIncomingCallPhoneNumber({
          projectCallSMSConfigId: phoneNumber.projectCallSMSConfigId,
          callProviderPhoneNumberId: phoneNumber.callProviderPhoneNumberId,
        });

        releasedProviderPhoneNumberIds.add(
          phoneNumber.callProviderPhoneNumberId,
        );
      }

      for (const policy of policies) {
        if (
          !policy.callProviderPhoneNumberId ||
          !policy.projectCallSMSConfigId ||
          releasedProviderPhoneNumberIds.has(policy.callProviderPhoneNumberId)
        ) {
          continue;
        }

        await releaseIncomingCallPhoneNumber({
          projectCallSMSConfigId: policy.projectCallSMSConfigId,
          callProviderPhoneNumberId: policy.callProviderPhoneNumberId,
        });

        releasedProviderPhoneNumberIds.add(policy.callProviderPhoneNumberId);
      }

      /*
       * Delete through the child service before the config itself is removed.
       * Its hooks re-select the oldest remaining number for each affected
       * policy and update the legacy compatibility fields accordingly.
       */
      const phoneNumberIds: Array<ObjectID> = phoneNumbers
        .map((phoneNumber: IncomingCallPolicyPhoneNumber): ObjectID | null => {
          return phoneNumber.id;
        })
        .filter((phoneNumberId: ObjectID | null): phoneNumberId is ObjectID => {
          return Boolean(phoneNumberId);
        });

      /*
       * deleteBy is intentionally bounded, so delete the exact snapshotted
       * child ids in batches. This covers configs with more than LIMIT_MAX
       * attached numbers and keeps the explicit cleanup bound to the rows
       * whose provider resources were released above.
       */
      for (
        let offset: number = 0;
        offset < phoneNumberIds.length;
        offset += LIMIT_MAX
      ) {
        const phoneNumberIdBatch: Array<ObjectID> = phoneNumberIds.slice(
          offset,
          offset + LIMIT_MAX,
        );

        await IncomingCallPolicyPhoneNumberService.deleteBy({
          query: {
            _id: QueryHelper.any(phoneNumberIdBatch),
          },
          limit: phoneNumberIdBatch.length,
          skip: 0,
          props: {
            isRoot: true,
          },
        });
      }

      for (const policy of policies) {
        if (!policy.id) {
          continue;
        }

        const remainingPhoneNumber: IncomingCallPolicyPhoneNumber | null =
          await IncomingCallPolicyPhoneNumberService.findOneBy({
            query: {
              incomingCallPolicyId: policy.id,
            },
            select: {
              _id: true,
            },
            props: {
              isRoot: true,
            },
          });

        if (remainingPhoneNumber) {
          await IncomingCallPolicyPhoneNumberService.syncPrimaryPhoneNumberToPolicy(
            policy.id,
          );
          continue;
        }

        await IncomingCallPolicyService.updateOneById({
          id: policy.id,
          data: {
            routingPhoneNumber: null,
            callProviderPhoneNumberId: null,
            phoneNumberCountryCode: null,
            phoneNumberAreaCode: null,
            phoneNumberPurchasedAt: null,
            // eslint-disable-next-line @typescript-eslint/no-explicit-any
          } as any,
          props: {
            isRoot: true,
          },
        });
      }
    }

    return { deleteBy, carryForward: carryForward };
  }

  /*
   * Once a project's default is deleted, what it was the default for goes
   * to another of the project's defaults that is used for it - the config
   * that is the default for calls takes the SMS back, when it is used for
   * calls and SMS - or to nobody.
   */
  @CaptureSpan()
  protected override async onDeleteSuccess(
    onDelete: OnDelete<Model>,
    _itemIdsBeforeDelete: Array<ObjectID>,
  ): Promise<OnDelete<Model>> {
    const carryForward: DeleteCarryForward | null | undefined =
      onDelete.carryForward as DeleteCarryForward | null | undefined;

    for (const projectId of carryForward?.projectIdsLosingADefault || []) {
      await this.settleProjectDefaults({
        projectId: projectId,
        madeDefaultIds: [],
      });
    }

    return onDelete;
  }

  /*
   * The project's default Twilio config for one kind of message, as the
   * senders take it: the config that is the project default for SMS, for
   * an SMS - and for calls, for a call (Types/CallAndSMS/
   * TwilioConfigDefaults).
   *
   * When no config is the default for that kind but one is the default for
   * the other, that one: it is not used for this kind (a default used for
   * it would be its default too), so it cannot send it
   * (TwilioPhoneNumbers.canSend), and the message goes as a project
   * without a config sends it - through the OneUptime server's own account,
   * paid for from the project's balance - with a note that says what the
   * project's config is used for (getNoTwilioAccountMessage).
   *
   * Undefined when the project has no default, or its default lacks its
   * account or numbers: the message goes through the server's own account.
   */
  @CaptureSpan()
  public async getProjectDefaultTwilioConfig(
    projectId: ObjectID | undefined,
    kind: TwilioMessageKind,
  ): Promise<TwilioConfig | undefined> {
    if (!projectId) {
      return undefined;
    }

    const config: Model | null = await this.findProjectDefaultForKind({
      projectId: projectId,
      kind: kind,
      select: PROJECT_DEFAULT_TWILIO_CONFIG_SELECT,
    });

    if (!config) {
      return undefined;
    }

    if (
      CallAndSmsProviderTypes.toProviderType(config.providerType) !==
      CallAndSmsProviderType.Twilio
    ) {
      return undefined;
    }

    try {
      return this.toTwilioConfig(config);
    } catch {
      // If the default config is incomplete, fall back to global by returning undefined.
      return undefined;
    }
  }

  /*
   * Resolves a project's default Call/SMS provider config for a given channel
   * (SMS or Call), supporting mix-and-match across any CallAndSmsProviderType
   * (for example SMPP for SMS and Telnyx or SIP Voice Gateway for Calls).
   */
  @CaptureSpan()
  public async getProjectDefaultProviderConfig(
    projectId: ObjectID | undefined,
    kind: TwilioMessageKind,
  ): Promise<ResolvedCallAndSmsProviderConfig | undefined> {
    if (!projectId) {
      return undefined;
    }

    const config: Model | null = await this.findProjectDefaultForKind({
      projectId: projectId,
      kind: kind,
      select: PROJECT_DEFAULT_TWILIO_CONFIG_SELECT,
    });

    if (!config) {
      return undefined;
    }

    try {
      return this.toResolvedProviderConfig(config, kind);
    } catch {
      return undefined;
    }
  }

  /*
   * Safe helper for senders that already resolved Twilio via
   * getProjectDefaultTwilioConfig: looks up a non-Twilio project default
   * (AWS, Telnyx, Vonage, Plivo, Azure ACS, Sinch, HTTP Template, SMPP, SNPP,
   * SIP Voice Gateway, or project Gateway). Swallows DatabaseNotConnectedException
   * so unit tests that mock only getProjectDefaultTwilioConfig without a live
   * Postgres pool keep working cleanly.
   */
  public async getProjectDefaultNonTwilioProviderConfig(
    projectId: ObjectID | undefined,
    kind: TwilioMessageKind,
  ): Promise<ResolvedCallAndSmsProviderConfig | undefined> {
    if (!projectId) {
      return undefined;
    }

    try {
      const resolved: ResolvedCallAndSmsProviderConfig | undefined =
        await this.getProjectDefaultProviderConfig(projectId, kind);

      if (
        !resolved ||
        resolved.providerType === CallAndSmsProviderType.Twilio
      ) {
        return undefined;
      }

      return resolved;
    } catch (err: unknown) {
      if (err instanceof DatabaseNotConnectedException) {
        return undefined;
      }

      throw err;
    }
  }

  /*
   * Converts a non-Twilio stored ProjectCallSMSConfig row (e.g. attached to a
   * StatusPage) into a ResolvedCallAndSmsProviderConfig. Returns undefined for
   * Twilio rows so callers continue passing Twilio via toTwilioConfig.
   */
  public toNonTwilioResolvedProviderConfig(
    projectCallSmsConfig: Model | undefined,
    kind?: TwilioMessageKind | undefined,
  ): ResolvedCallAndSmsProviderConfig | undefined {
    if (!projectCallSmsConfig) {
      return undefined;
    }

    const providerType: CallAndSmsProviderType =
      CallAndSmsProviderTypes.toProviderType(projectCallSmsConfig.providerType);

    if (providerType === CallAndSmsProviderType.Twilio) {
      return undefined;
    }

    return this.toResolvedProviderConfig(projectCallSmsConfig, kind);
  }

  /*
   * Converts any stored ProjectCallSMSConfig row (Twilio or non-Twilio) into
   * a ResolvedCallAndSmsProviderConfig ready for the Notification engine.
   */
  public toResolvedProviderConfig(
    projectCallSmsConfig: Model | undefined,
    kind?: TwilioMessageKind | undefined,
  ): ResolvedCallAndSmsProviderConfig | undefined {
    if (!projectCallSmsConfig) {
      return undefined;
    }

    const providerType: CallAndSmsProviderType =
      CallAndSmsProviderTypes.toProviderType(projectCallSmsConfig.providerType);
    const use: TwilioConfigUse = TwilioConfigUses.getUse(
      projectCallSmsConfig.usedFor,
    );

    if (kind) {
      if (!CallAndSmsProviderTypes.supportsKind(providerType, kind)) {
        return undefined;
      }

      if (kind === TwilioMessageKind.SMS && !TwilioConfigUses.sendsSms(use)) {
        return undefined;
      }

      if (
        kind === TwilioMessageKind.Call &&
        !TwilioConfigUses.makesCalls(use)
      ) {
        return undefined;
      }
    }

    if (providerType === CallAndSmsProviderType.Twilio) {
      const twilioConfig: TwilioConfig | undefined = this.toTwilioConfig(
        projectCallSmsConfig,
        kind,
      );

      if (!twilioConfig) {
        return undefined;
      }

      return {
        providerType: CallAndSmsProviderType.Twilio,
        configId: projectCallSmsConfig.id?.toString(),
        use,
        twilioConfig,
        callVoice: twilioConfig.callVoice,
      };
    }

    const config: JSONObject =
      projectCallSmsConfig.providerConfig &&
      typeof projectCallSmsConfig.providerConfig === "object" &&
      !Array.isArray(projectCallSmsConfig.providerConfig)
        ? { ...(projectCallSmsConfig.providerConfig as JSONObject) }
        : {};
    const secrets: JSONObject = parseProviderSecretsJSON(
      projectCallSmsConfig.providerSecrets,
    );

    const validationError: string | null = validateProviderConfiguration({
      providerType,
      config,
      secrets,
      scope: "project",
      kind,
      requireCredentials: true,
    });

    if (validationError) {
      throw new BadDataException(validationError);
    }

    const resolved: ResolvedCallAndSmsProviderConfig = {
      providerType,
      configId: projectCallSmsConfig.id?.toString(),
      use,
      providerConfig: config,
      providerSecrets: secrets,
      callVoice:
        typeof config["callVoice"] === "string"
          ? config["callVoice"]
          : undefined,
    };

    if (providerType === CallAndSmsProviderType.Gateway) {
      const url: string =
        typeof config["url"] === "string" ? config["url"].trim() : "";

      if (url) {
        resolved.gateway = {
          url,
          secret:
            typeof secrets["secret"] === "string" ? secrets["secret"] : "",
          ...(config["enableStatusCallback"] === true
            ? { enableStatusCallback: true }
            : {}),
        };
      }
    }

    return resolved;
  }

  /*
   * The project's default config for a kind of message, as the senders
   * take it (getProjectDefaultTwilioConfig), with how the sends through it
   * have gone (#12937) - for whether that kind of message can reach the
   * project's people (ProjectCanSendReader). Null when the senders would
   * not send this kind through a config of the project's: it has no
   * default, its default lacks its account or numbers, or is not used for
   * this kind - the message then goes through the server's own account.
   */
  @CaptureSpan()
  public async getProjectDefaultTwilioConfigHealth(
    projectId: ObjectID,
    kind: TwilioMessageKind,
  ): Promise<ProjectDefaultTwilioConfigHealth | null> {
    const config: Model | null = await this.findProjectDefaultForKind({
      projectId: projectId,
      kind: kind,
      select: {
        ...PROJECT_DEFAULT_TWILIO_CONFIG_SELECT,
        sendingHealth: true,
      },
    });

    if (!config) {
      return null;
    }

    let twilioConfig: TwilioConfig | undefined = undefined;

    try {
      twilioConfig = this.toTwilioConfig(config, kind);
    } catch {
      return null;
    }

    if (!twilioConfig) {
      return null;
    }

    return {
      config: twilioConfig,
      health: ProjectSendingHealthUtil.readHealth(config.sendingHealth),
    };
  }

  /*
   * The project's default for a kind of message: the config that is the
   * default for that kind, else the one that is the project default.
   */
  private async findProjectDefaultForKind(data: {
    projectId: ObjectID;
    kind: TwilioMessageKind;
    select: Select<Model>;
  }): Promise<Model | null> {
    return (
      (await this.findProjectDefault({
        projectId: data.projectId,
        defaultColumn: TwilioConfigDefaults.getDefaultColumn(data.kind),
        select: data.select,
      })) ||
      (await this.findProjectDefault({
        projectId: data.projectId,
        defaultColumn: "isProjectDefault",
        select: data.select,
      }))
    );
  }

  // The project's first config (by when it was made) that is a default of this kind.
  private async findProjectDefault(data: {
    projectId: ObjectID;
    defaultColumn: "isProjectDefault" | TwilioConfigDefaultColumn;
    select: Select<Model>;
  }): Promise<Model | null> {
    return await this.findOneBy({
      query: {
        projectId: data.projectId,
        [data.defaultColumn]: true,
      },
      select: data.select,
      sort: {
        createdAt: SortOrder.Ascending,
      },
      props: {
        isRoot: true,
      },
    });
  }

  /*
   * A stored config as the senders take it. Refused when it lacks its
   * account, or the numbers what it is used for takes (a row written before
   * the forms and the server asked for them can): a project's default is
   * then passed over for the server's own account
   * (getProjectDefaultTwilioConfig), and a status page's message is not
   * sent. Given a kind of message, undefined when the config is not used
   * for that kind: such a message goes as it would without a config - a
   * status page's SMS through a config used for calls only goes through the
   * server's own account, as a page's without a config does.
   */
  public toTwilioConfig(
    projectCallSmsConfig: Model | undefined,
    kind?: TwilioMessageKind | undefined,
  ): TwilioConfig | undefined {
    if (!projectCallSmsConfig) {
      return undefined;
    }

    if (
      CallAndSmsProviderTypes.toProviderType(
        projectCallSmsConfig.providerType,
      ) !== CallAndSmsProviderType.Twilio
    ) {
      return undefined;
    }

    if (!projectCallSmsConfig.id) {
      throw new BadDataException("Project Call and SMS Config id is not set");
    }

    if (!projectCallSmsConfig.twilioAccountSID) {
      throw new BadDataException(
        "Project Call and SMS Config twilio account SID is not set",
      );
    }

    // Read with the rest (PROJECT_TWILIO_CONFIG_SELECT): calls and SMS when unset.
    const use: TwilioConfigUse = TwilioConfigUses.getUse(
      projectCallSmsConfig.usedFor,
    );

    /*
     * A number to make calls from, unless the config is used for SMS only:
     * it then sends every SMS from its SMS numbers, and makes no calls.
     */
    if (
      !projectCallSmsConfig.twilioPrimaryPhoneNumber &&
      use !== TwilioConfigUse.SmsOnly
    ) {
      throw new BadDataException(
        "Project Call and SMS Config twilio phone number is not set",
      );
    }

    if (!projectCallSmsConfig.twilioAuthToken) {
      throw new BadDataException(
        "Project Call and SMS Config twilio auth token is not set",
      );
    }

    const twilioConfig: TwilioConfig = {
      accountSid: projectCallSmsConfig.twilioAccountSID.toString(),
      authToken: projectCallSmsConfig.twilioAuthToken.toString(),
      secondaryPhoneNumbers: TwilioPhoneNumbers.parseList(
        projectCallSmsConfig.twilioSecondaryPhoneNumbers,
      ),
      // Which config it is, so how its sends go is written on it (#12937).
      projectCallSmsConfigId: projectCallSmsConfig.id,
    };

    // Left out for calls and SMS, as on every config before the choice.
    if (use !== TwilioConfigUse.CallsAndSms) {
      twilioConfig.use = use;
    }

    if (projectCallSmsConfig.twilioPrimaryPhoneNumber) {
      twilioConfig.primaryPhoneNumber =
        projectCallSmsConfig.twilioPrimaryPhoneNumber;
    }

    /*
     * The numbers every SMS goes out from, when the config lists them: read
     * with the rest (PROJECT_TWILIO_CONFIG_SELECT), and left out when it
     * lists none, so SMS go out from the numbers calls do.
     */
    const smsPhoneNumbers: Array<Phone> = TwilioPhoneNumbers.parseList(
      projectCallSmsConfig.twilioSmsPhoneNumbers,
    );

    if (smsPhoneNumbers.length > 0) {
      twilioConfig.smsPhoneNumbers = smsPhoneNumbers;
    }

    // Used for SMS only, it sends every SMS from these: it must list one.
    if (use === TwilioConfigUse.SmsOnly && smsPhoneNumbers.length === 0) {
      throw new BadDataException(
        "Project Call and SMS Config is used for SMS only and has no SMS phone numbers",
      );
    }

    /*
     * The voice its calls speak with (#10948), read with the rest
     * (PROJECT_TWILIO_CONFIG_SELECT): one from OneUptime's list, or none -
     * the account's default voice. A stored value the list no longer holds
     * is none, never a reason not to call.
     */
    const callVoice: string | undefined = toCallVoiceValue(
      projectCallSmsConfig.twilioCallVoice,
    );

    if (callVoice) {
      twilioConfig.callVoice = callVoice;
    }

    if (kind && !TwilioPhoneNumbers.canSend(twilioConfig, kind)) {
      return undefined;
    }

    return twilioConfig;
  }
}
export default new Service();
