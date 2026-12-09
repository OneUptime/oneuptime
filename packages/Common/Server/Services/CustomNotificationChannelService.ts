import CreateBy from "../Types/Database/CreateBy";
import DeleteBy from "../Types/Database/DeleteBy";
import UpdateBy from "../Types/Database/UpdateBy";
import { OnCreate, OnDelete, OnUpdate } from "../Types/Database/Hooks";
import DatabaseService from "./DatabaseService";
import UserNotificationRuleService from "./UserNotificationRuleService";
import Queue, { QueueName } from "../Infrastructure/Queue";
import QueryHelper from "../Types/Database/QueryHelper";
import NameTakenBy from "../Utils/Database/NameTakenBy";
import DatabaseCommonInteractionProps from "../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import logger from "../Utils/Logger";
import SSRFProtection from "../Utils/SSRFProtection";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import URL from "../../Types/API/URL";
import LIMIT_MAX from "../../Types/Database/LimitMax";
import BadDataException from "../../Types/Exception/BadDataException";
import NameTakenException from "../../Types/Exception/NameTakenException";
import ObjectID from "../../Types/ObjectID";
import Model from "../../Models/DatabaseModels/CustomNotificationChannel";
import {
  CustomChannelTransport,
  DEFAULT_CUSTOM_CHANNEL_TRANSPORT,
  DEFAULT_MQTT_QOS,
  DEFAULT_MQTT_TOPIC_TEMPLATE,
  MQTT_ALLOWED_SCHEMES,
  isCustomChannelTransport,
  normalizeCustomChannelTransport,
  validateMqttClientIdPrefix,
  validateMqttTopicTemplate,
} from "../../Types/CustomNotificationChannel/CustomChannelTransport";
import CustomChannelEdition from "../Utils/Notification/CustomChannelEdition";
import crypto from "crypto";

/*
 * The worker job that adds a channel to everybody's on-call rules, enqueued by
 * name: it is the Enterprise Edition's
 * (ee/Server/CustomNotificationChannels/Jobs/AddCustomChannelToEveryonesRules.ts),
 * and core never imports the Enterprise Edition. The job reads this name from
 * here.
 */
export const ADD_CUSTOM_CHANNEL_TO_EVERYONES_RULES_JOB_NAME: string =
  "OnCallDutyPolicy:AddCustomChannelToEveryonesRules";

// A signing secret's bytes: 32 random bytes, sent and stored as 64 hex digits.
const GENERATED_SECRET_BYTES: number = 32;

// What an update carries from onBeforeUpdate to onUpdateSuccess.
interface ChannelUpdateCarryForward {
  // The ids of the rows the update holds to that did not page everyone before.
  notPagingEveryoneBefore: Array<string>;
}

/*
 * Whether a channel pages everyone right now: it is on, and adds itself to
 * everyone's rules. A value never written reads as the column's default, true.
 */
export const isPagingEveryone: (channel: {
  isEnabled?: boolean | undefined;
  pageEveryoneByDefault?: boolean | undefined;
}) => boolean = (channel: {
  isEnabled?: boolean | undefined;
  pageEveryoneByDefault?: boolean | undefined;
}): boolean => {
  return channel.isEnabled !== false && channel.pageEveryoneByDefault !== false;
};

export const MQTT_TARGET_VALIDATION_OPTIONS: {
  allowPrivateNetworkTargets: true;
  allowedProtocols: ReadonlyArray<string>;
  targetLabel: string;
} = {
  allowPrivateNetworkTargets: true,
  allowedProtocols: MQTT_ALLOWED_SCHEMES,
  targetLabel: "MQTT broker URL",
};

const DELIVERY_TARGET_FIELDS: ReadonlyArray<keyof Model> = [
  "transport",
  "webhookUrl",
  "secret",
  "mqttBrokerUrl",
  "mqttTopicTemplate",
  "mqttQos",
  "mqttRetain",
  "mqttClientIdPrefix",
  "mqttUsername",
  "mqttPassword",
  "mqttClientCertPem",
  "mqttClientKeyPem",
  "mqttCaCertPem",
];

const normalizeComparableField: (value: unknown) => string = (
  value: unknown,
): string => {
  if (value === null || value === undefined) {
    return "";
  }

  return String(value).trim();
};

/*
 * Whether an update gives a channel another transport, endpoint, topic,
 * credential, TLS setting, or signing secret than it has: what its pages
 * taught (deliveryHealth) was learned with the old ones.
 */
export const isChangingDeliveryTarget: (data: {
  rows: Array<Model>;
  webhookUrl?: unknown;
  secret?: unknown;
  updates?: Record<string, unknown> | undefined;
}) => boolean = (data: {
  rows: Array<Model>;
  webhookUrl?: unknown;
  secret?: unknown;
  updates?: Record<string, unknown> | undefined;
}): boolean => {
  const updates: Record<string, unknown> = {
    ...(data.updates || {}),
    ...(data.webhookUrl !== undefined ? { webhookUrl: data.webhookUrl } : {}),
    ...(data.secret !== undefined ? { secret: data.secret } : {}),
  };

  return data.rows.some((row: Model): boolean => {
    for (const field of DELIVERY_TARGET_FIELDS) {
      const next: unknown = updates[field as string];

      if (next === undefined) {
        continue;
      }

      if (field === "secret" || field === "mqttPassword") {
        if (String(next || "") !== String(row[field] || "")) {
          return true;
        }
        continue;
      }

      if (field === "transport") {
        if (
          normalizeCustomChannelTransport(next) !==
          normalizeCustomChannelTransport(row.transport)
        ) {
          return true;
        }
        continue;
      }

      if (field === "mqttRetain") {
        if (Boolean(next) !== Boolean(row.mqttRetain)) {
          return true;
        }
        continue;
      }

      if (field === "mqttQos") {
        const nextQos: number = Number(next);
        const currentQos: number =
          row.mqttQos === undefined || row.mqttQos === null
            ? DEFAULT_MQTT_QOS
            : Number(row.mqttQos);
        if (nextQos !== currentQos) {
          return true;
        }
        continue;
      }

      if (
        normalizeComparableField(next) !== normalizeComparableField(row[field])
      ) {
        return true;
      }
    }

    return false;
  });
};

export class Service extends DatabaseService<Model> {
  public constructor() {
    super(Model);
  }

  // A new signing secret, for a channel created without one.
  public static generateSecret(): string {
    return crypto.randomBytes(GENERATED_SECRET_BYTES).toString("hex");
  }

  /*
   * A channel's URL and signing secret are stored encrypted (#9013): the
   * create's answer carries them as they were written, as the master
   * admin's read of the channel gives them, never the ciphertext stored
   * (handBackAsGiven).
   */
  @CaptureSpan()
  public override async create(createBy: CreateBy<Model>): Promise<Model> {
    return this.handBackAsGiven(await super.create(createBy), [
      "webhookUrl",
      "secret",
      "mqttBrokerUrl",
      "mqttPassword",
      "mqttClientCertPem",
      "mqttClientKeyPem",
      "mqttCaCertPem",
    ]);
  }

  @CaptureSpan()
  protected override async onBeforeCreate(
    createBy: CreateBy<Model>,
  ): Promise<OnCreate<Model>> {
    createBy.data.name = this.readName(createBy.data.name);

    await this.assertNameIsFree({
      name: createBy.data.name,
      props: createBy.props,
    });

    const transport: CustomChannelTransport = this.readTransport(
      createBy.data.transport,
    );
    createBy.data.transport = transport;

    if (transport === CustomChannelTransport.Mqtt) {
      await this.validateMqttFields({
        mqttBrokerUrl: createBy.data.mqttBrokerUrl,
        mqttTopicTemplate: createBy.data.mqttTopicTemplate,
        mqttQos: createBy.data.mqttQos,
        mqttClientIdPrefix: createBy.data.mqttClientIdPrefix,
        mqttClientCertPem: createBy.data.mqttClientCertPem,
        mqttClientKeyPem: createBy.data.mqttClientKeyPem,
        applyDefaults: true,
        target: createBy.data as unknown as Record<string, unknown>,
      });

      if (createBy.data.webhookUrl) {
        const trimmedUrl: string = createBy.data.webhookUrl.toString().trim();
        if (trimmedUrl) {
          await SSRFProtection.validateWebhookTargetIsSafe(trimmedUrl, {
            allowPrivateNetworkTargets: true,
          });
        }
      }
    } else {
      if (!createBy.data.webhookUrl) {
        throw new BadDataException("A webhook URL is required.");
      }

      /*
       * The admin's own service, often on the installation's private network,
       * so private targets are allowed - as for a person's own webhook, and
       * checked again by every send (CustomNotificationChannel's sender).
       */
      await SSRFProtection.validateWebhookTargetIsSafe(
        createBy.data.webhookUrl.toString(),
        {
          allowPrivateNetworkTargets: true,
        },
      );
    }

    if (!createBy.data.secret || !createBy.data.secret.trim()) {
      createBy.data.secret = Service.generateSecret();
    }

    /*
     * Nobody's rules have it yet, whatever the request says: the worker job
     * adds it to them once the channel is on and pages everyone
     * (AddCustomChannelToEveryonesRules), and records when it did.
     */
    delete (createBy.data as unknown as Record<string, unknown>)[
      "addedToEveryonesRulesAt"
    ];

    return {
      createBy,
      carryForward: null,
    };
  }

  @CaptureSpan()
  protected override async onCreateSuccess(
    _onCreate: OnCreate<Model>,
    createdItem: Model,
  ): Promise<Model> {
    if (isPagingEveryone(createdItem)) {
      await this.enqueueAddToEveryonesRules(createdItem.id);
    }

    return createdItem;
  }

  @CaptureSpan()
  protected override async onBeforeUpdate(
    updateBy: UpdateBy<Model>,
  ): Promise<OnUpdate<Model>> {
    const data: Record<string, unknown> = updateBy.data as Record<
      string,
      unknown
    >;

    const rows: Array<Model> = await this.findRowsAndHoldUpdateToThem(
      updateBy,
      {
        _id: true,
        isEnabled: true,
        pageEveryoneByDefault: true,
        transport: true,
        webhookUrl: true,
        secret: true,
        mqttBrokerUrl: true,
        mqttTopicTemplate: true,
        mqttQos: true,
        mqttRetain: true,
        mqttClientIdPrefix: true,
        mqttUsername: true,
        mqttPassword: true,
        mqttClientCertPem: true,
        mqttClientKeyPem: true,
        mqttCaCertPem: true,
      },
    );

    if (data["name"] !== undefined) {
      const name: string = this.readName(data["name"]);
      data["name"] = name;

      await this.assertNameIsFree({
        name: name,
        exceptIds: rows.map((row: Model): ObjectID => {
          return row.id!;
        }),
        props: updateBy.props,
      });
    }

    let requestedTransport: CustomChannelTransport | undefined = undefined;
    if (data["transport"] !== undefined) {
      requestedTransport = this.readTransport(data["transport"]);
      data["transport"] = requestedTransport;
    }

    /*
     * Create-time validation on its own is not a control: the endpoint and
     * transport settings are editable afterwards. Validate every affected row's
     * resulting transport state.
     */
    const webhookUrl: unknown = data["webhookUrl"];
    const mqttBrokerUrl: unknown = data["mqttBrokerUrl"];
    const effectiveRows: Array<Model> = rows.length > 0 ? rows : [new Model()];

    let validatedWebhookOnce: boolean = false;

    for (const row of effectiveRows) {
      const effectiveTransport: CustomChannelTransport =
        requestedTransport ?? normalizeCustomChannelTransport(row.transport);

      if (effectiveTransport === CustomChannelTransport.Mqtt) {
        const effectiveBrokerUrl: unknown =
          mqttBrokerUrl !== undefined ? mqttBrokerUrl : row.mqttBrokerUrl;
        const effectiveTopicTemplate: unknown =
          data["mqttTopicTemplate"] !== undefined
            ? data["mqttTopicTemplate"]
            : row.mqttTopicTemplate;
        const effectiveQos: unknown =
          data["mqttQos"] !== undefined ? data["mqttQos"] : row.mqttQos;
        const effectiveClientIdPrefix: unknown =
          data["mqttClientIdPrefix"] !== undefined
            ? data["mqttClientIdPrefix"]
            : row.mqttClientIdPrefix;
        const effectiveClientCert: unknown =
          data["mqttClientCertPem"] !== undefined
            ? data["mqttClientCertPem"]
            : row.mqttClientCertPem;
        const effectiveClientKey: unknown =
          data["mqttClientKeyPem"] !== undefined
            ? data["mqttClientKeyPem"]
            : row.mqttClientKeyPem;

        const switchingToMqtt: boolean =
          requestedTransport === CustomChannelTransport.Mqtt &&
          normalizeCustomChannelTransport(row.transport) !==
            CustomChannelTransport.Mqtt;

        await this.validateMqttFields({
          mqttBrokerUrl: effectiveBrokerUrl,
          mqttTopicTemplate: effectiveTopicTemplate,
          mqttQos: effectiveQos,
          mqttClientIdPrefix: effectiveClientIdPrefix,
          mqttClientCertPem: effectiveClientCert,
          mqttClientKeyPem: effectiveClientKey,
          applyDefaults: switchingToMqtt,
          target: data,
        });
      } else {
        const effectiveWebhookUrl: unknown =
          webhookUrl !== undefined ? webhookUrl : row.webhookUrl;

        const needsWebhookValidation: boolean =
          webhookUrl !== undefined ||
          (requestedTransport === CustomChannelTransport.Http &&
            normalizeCustomChannelTransport(row.transport) !==
              CustomChannelTransport.Http);

        if (needsWebhookValidation) {
          if (
            !effectiveWebhookUrl ||
            (typeof effectiveWebhookUrl !== "string" &&
              !(effectiveWebhookUrl instanceof URL)) ||
            !effectiveWebhookUrl.toString().trim()
          ) {
            throw new BadDataException("A webhook URL is required.");
          }

          if (!validatedWebhookOnce) {
            await SSRFProtection.validateWebhookTargetIsSafe(
              effectiveWebhookUrl,
              {
                allowPrivateNetworkTargets: true,
              },
            );
            validatedWebhookOnce = true;
          }
        }
      }
    }

    if (
      webhookUrl !== undefined &&
      !validatedWebhookOnce &&
      webhookUrl !== null &&
      String(webhookUrl).trim() !== ""
    ) {
      if (typeof webhookUrl !== "string" && !(webhookUrl instanceof URL)) {
        throw new BadDataException("A webhook URL is required.");
      }

      await SSRFProtection.validateWebhookTargetIsSafe(webhookUrl, {
        allowPrivateNetworkTargets: true,
      });
    }

    const secret: unknown = data["secret"];

    if (
      secret !== undefined &&
      (typeof secret !== "string" || !secret.trim())
    ) {
      throw new BadDataException(
        "A signing secret is required: your service checks every request with it.",
      );
    }

    /*
     * How the pages went was learned with the transport, endpoint, credentials
     * and secret the channel had (#12943): a new one starts it again, untested,
     * so a fixed destination is not shown failing, nor a broken one working.
     * Saving the form unchanged, its name or its switches, keeps it.
     */
    if (
      isChangingDeliveryTarget({
        rows: rows,
        webhookUrl: webhookUrl,
        secret: secret,
        updates: data,
      })
    ) {
      data["deliveryHealth"] = null;
    }

    const carryForward: ChannelUpdateCarryForward = {
      notPagingEveryoneBefore: rows
        .filter((row: Model): boolean => {
          return !isPagingEveryone(row);
        })
        .map((row: Model): string => {
          return row.id!.toString();
        }),
    };

    return {
      updateBy,
      carryForward: carryForward,
    };
  }

  /*
   * A channel that starts paging everyone - turned on while it pages
   * everyone, or set to page everyone while it is on - is added to
   * everybody's rules again: whoever joined while it did not page everyone
   * has it from no rule, and the admin has just asked for everybody.
   */
  @CaptureSpan()
  protected override async onUpdateSuccess(
    onUpdate: OnUpdate<Model>,
    updatedItemIds: Array<ObjectID>,
  ): Promise<OnUpdate<Model>> {
    const carryForward: ChannelUpdateCarryForward | null =
      (onUpdate.carryForward as ChannelUpdateCarryForward | null) || null;

    const notPagingEveryoneBefore: Set<string> = new Set<string>(
      carryForward?.notPagingEveryoneBefore || [],
    );

    const candidateIds: Array<ObjectID> = updatedItemIds.filter(
      (id: ObjectID): boolean => {
        return notPagingEveryoneBefore.has(id.toString());
      },
    );

    if (candidateIds.length === 0) {
      return onUpdate;
    }

    const channels: Array<Model> = await this.findBy({
      query: {
        _id: QueryHelper.any(candidateIds),
      },
      select: {
        _id: true,
        isEnabled: true,
        pageEveryoneByDefault: true,
      },
      limit: LIMIT_MAX,
      skip: 0,
      props: {
        isRoot: true,
      },
    });

    for (const channel of channels) {
      if (!isPagingEveryone(channel)) {
        continue;
      }

      await this.updateOneById({
        id: channel.id!,
        data: {
          addedToEveryonesRulesAt: null,
        },
        props: {
          isRoot: true,
          ignoreHooks: true,
        },
      });

      await this.enqueueAddToEveryonesRules(channel.id);
    }

    return onUpdate;
  }

  /*
   * The rules that page through a channel go with it. The foreign key would
   * delete them anyway; deleting them here, through the rule service, keeps
   * that in the one place rules are deleted.
   */
  @CaptureSpan()
  protected override async onBeforeDelete(
    deleteBy: DeleteBy<Model>,
  ): Promise<OnDelete<Model>> {
    const channels: Array<Model> = await this.findRowsAndHoldDeleteToThem(
      deleteBy,
      {
        _id: true,
      },
    );

    for (const channel of channels) {
      await UserNotificationRuleService.deleteBy({
        query: {
          customNotificationChannelId: channel.id!,
        },
        limit: LIMIT_MAX,
        skip: 0,
        props: {
          isRoot: true,
        },
      });
    }

    return {
      deleteBy,
      carryForward: null,
    };
  }

  /*
   * Whether anything may reach a custom channel right now: an Enterprise
   * feature, active while the Enterprise Edition runs with a license that
   * includes it - or during its trial and grace period (CustomChannelEdition).
   * On the Community Edition it never is.
   */
  public static isFeatureActive(): boolean {
    return CustomChannelEdition.isActive();
  }

  /*
   * The channels people may pick in their rules: the ones that are on, by
   * name. Their id and name only, so nothing else of a channel ever reaches a
   * project member (CustomNotificationChannel). None while the feature is not
   * active (isFeatureActive): no rule, readiness check, fallback or
   * notification reaches a channel then, and no screen offers one.
   */
  @CaptureSpan()
  public async getChannelsThatAreOn(): Promise<Array<Model>> {
    if (!Service.isFeatureActive()) {
      return [];
    }

    return await this.findBy({
      query: {
        isEnabled: true,
      },
      select: {
        _id: true,
        name: true,
        pageEveryoneByDefault: true,
      },
      sort: {
        name: "ASC",
      } as any,
      limit: LIMIT_MAX,
      skip: 0,
      props: {
        isRoot: true,
      },
    });
  }

  /*
   * The channels a person joining a project gets in their rules: on, and
   * paging everyone. None while the feature is not active (isFeatureActive).
   */
  @CaptureSpan()
  public async getChannelsPagingEveryone(): Promise<Array<Model>> {
    if (!Service.isFeatureActive()) {
      return [];
    }

    return await this.findBy({
      query: {
        isEnabled: true,
        pageEveryoneByDefault: true,
      },
      select: {
        _id: true,
        name: true,
      },
      limit: LIMIT_MAX,
      skip: 0,
      props: {
        isRoot: true,
      },
    });
  }

  private readTransport(value: unknown): CustomChannelTransport {
    if (value === undefined || value === null || value === "") {
      return DEFAULT_CUSTOM_CHANNEL_TRANSPORT;
    }

    if (isCustomChannelTransport(value)) {
      return value;
    }

    throw new BadDataException(
      "Transport must be either http (HTTP Webhook) or mqtt (MQTT Broker).",
    );
  }

  private async validateMqttFields(input: {
    mqttBrokerUrl: unknown;
    mqttTopicTemplate: unknown;
    mqttQos: unknown;
    mqttClientIdPrefix: unknown;
    mqttClientCertPem: unknown;
    mqttClientKeyPem: unknown;
    applyDefaults: boolean;
    target: Record<string, unknown>;
  }): Promise<void> {
    const brokerUrl: string =
      typeof input.mqttBrokerUrl === "string"
        ? input.mqttBrokerUrl.trim()
        : input.mqttBrokerUrl instanceof URL
          ? input.mqttBrokerUrl.toString().trim()
          : "";

    if (!brokerUrl) {
      throw new BadDataException("An MQTT broker URL is required.");
    }

    await SSRFProtection.validateWebhookTargetIsSafe(
      brokerUrl,
      MQTT_TARGET_VALIDATION_OPTIONS,
    );

    if (input.target["mqttBrokerUrl"] !== undefined) {
      input.target["mqttBrokerUrl"] = brokerUrl;
    }

    let topicTemplate: string =
      typeof input.mqttTopicTemplate === "string"
        ? input.mqttTopicTemplate.trim()
        : "";

    if (!topicTemplate && input.applyDefaults) {
      topicTemplate = DEFAULT_MQTT_TOPIC_TEMPLATE;
      input.target["mqttTopicTemplate"] = topicTemplate;
    }

    const topicError: string | null = validateMqttTopicTemplate(topicTemplate);
    if (topicError) {
      throw new BadDataException(topicError);
    }

    if (input.target["mqttTopicTemplate"] !== undefined) {
      input.target["mqttTopicTemplate"] = topicTemplate;
    }

    if (input.mqttQos !== undefined && input.mqttQos !== null) {
      const qosNumber: number =
        typeof input.mqttQos === "string"
          ? Number(input.mqttQos.trim())
          : Number(input.mqttQos);

      if (qosNumber !== 0 && qosNumber !== 1 && qosNumber !== 2) {
        throw new BadDataException("MQTT QoS must be 0, 1, or 2.");
      }

      if (input.target["mqttQos"] !== undefined) {
        input.target["mqttQos"] = qosNumber;
      }
    } else if (input.applyDefaults) {
      input.target["mqttQos"] = DEFAULT_MQTT_QOS;
    }

    if (input.mqttClientIdPrefix !== undefined) {
      const prefixError: string | null = validateMqttClientIdPrefix(
        typeof input.mqttClientIdPrefix === "string"
          ? input.mqttClientIdPrefix
          : null,
      );
      if (prefixError) {
        throw new BadDataException(prefixError);
      }
    }

    const hasClientCert: boolean =
      typeof input.mqttClientCertPem === "string" &&
      input.mqttClientCertPem.trim().length > 0;
    const hasClientKey: boolean =
      typeof input.mqttClientKeyPem === "string" &&
      input.mqttClientKeyPem.trim().length > 0;

    if (hasClientCert !== hasClientKey) {
      throw new BadDataException(
        "Both a client certificate and a client private key are required for mTLS.",
      );
    }
  }

  // A channel's name, trimmed, and refused when there is nothing left.
  private readName(value: unknown): string {
    const name: string = typeof value === "string" ? value.trim() : "";

    if (!name) {
      throw new BadDataException(
        "A name is required: it is what people see in their notification methods and on-call rules.",
      );
    }

    return name;
  }

  /*
   * Two channels with one name would be two identical entries in everybody's
   * rules, with nothing to tell them apart. Compared without regard to case,
   * as people read them.
   */
  private async assertNameIsFree(data: {
    name: string;
    exceptIds?: Array<ObjectID> | undefined;
    // The caller's: the channel that has the name is named only where they may read it.
    props: DatabaseCommonInteractionProps;
  }): Promise<void> {
    const channels: Array<Model> = await this.findBy({
      query: {
        name: QueryHelper.findWithSameText(data.name),
      },
      select: {
        _id: true,
        name: true,
      },
      limit: LIMIT_MAX,
      skip: 0,
      props: {
        isRoot: true,
      },
    });

    const exceptIds: Set<string> = new Set<string>(
      (data.exceptIds || []).map((id: ObjectID): string => {
        return id.toString();
      }),
    );

    const taken: Model | undefined = channels.find(
      (channel: Model): boolean => {
        return (
          !exceptIds.has(channel.id?.toString() || "") &&
          (channel.name || "").trim().toLowerCase() === data.name.toLowerCase()
        );
      },
    );

    /*
     * With the code a program tells a taken name by (#10065), and the
     * channel that has it, by its id, where the caller may read it
     * (NameTakenBy, #11397).
     */
    if (taken) {
      throw new NameTakenException(
        `A custom channel named ${data.name} already exists. Give this one another name, so people can tell them apart.`,
        await NameTakenBy.getHolder({
          service: this,
          record: taken,
          props: data.props,
        }),
      );
    }
  }

  /*
   * Ring the worker's bell (AddCustomChannelToEveryonesRules). Adding a
   * channel to every member's rules in every project is far too slow for the
   * request that saved it, so the worker owns the work. Best effort on
   * purpose: the job also sweeps on its own schedule every channel still to
   * do, so a dropped enqueue costs minutes, not coverage.
   */
  private async enqueueAddToEveryonesRules(
    channelId: ObjectID | null | undefined,
  ): Promise<void> {
    try {
      await Queue.addJob(
        QueueName.Worker,
        `${ADD_CUSTOM_CHANNEL_TO_EVERYONES_RULES_JOB_NAME}-${channelId?.toString() || ""}`,
        ADD_CUSTOM_CHANNEL_TO_EVERYONES_RULES_JOB_NAME,
        {
          customNotificationChannelId: channelId?.toString() || "",
        },
        {
          // One run covers every channel still to do.
          deduplication: {
            id: ADD_CUSTOM_CHANNEL_TO_EVERYONES_RULES_JOB_NAME,
            keepLastIfActive: true,
          },
          /*
           * The channel's id is added again each time it is saved to page
           * everyone, while its last run may still be stored: it runs again.
           */
          replaceExisting: true,
        },
      );
    } catch (err) {
      logger.error(
        "Could not enqueue adding a custom channel to everyone's on-call rules. The scheduled sweep will still pick it up.",
      );
      logger.error(err);
    }
  }
}

export default new Service();
