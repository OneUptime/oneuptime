import UniqueNameWhenRequired from "../../Types/Database/UniqueNameWhenRequired";
import UNSYNCHRONIZED_INDEX from "../../Types/Database/UnsynchronizedIndex";
import Project from "./Project";
import User from "./User";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import Route from "../../Types/API/Route";
import { PlanType } from "../../Types/Billing/SubscriptionPlan";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import TableBillingAccessControl from "../../Types/Database/AccessControl/TableBillingAccessControl";
import ColumnLength from "../../Types/Database/ColumnLength";
import ColumnType from "../../Types/Database/ColumnType";
import CrudApiEndpoint from "../../Types/Database/CrudApiEndpoint";
import SlugifyColumn from "../../Types/Database/SlugifyColumn";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import TenantColumn from "../../Types/Database/TenantColumn";
import IconProp from "../../Types/Icon/IconProp";
import ObjectID from "../../Types/ObjectID";
import Permission from "../../Types/Permission";
import {
  Column,
  Entity,
  Index,
  JoinColumn,
  ManyToOne,
  VirtualColumn,
} from "typeorm";
import EnableDocumentation from "../../Types/Database/EnableDocumentation";
import LlmType from "../../Types/LLM/LlmType";
import { JSONObject } from "../../Types/JSON";

/*
 * Who reads a project's LLM providers: the project's members who may see its
 * settings, and Read LLM. They read all of a provider but what it sends the
 * provider besides its address and model (SECRET_READERS) and who created
 * it (its owners').
 */
const PROVIDER_READERS: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.ProjectMember,
  Permission.Viewer,
  Permission.SettingsAdmin,
  Permission.SettingsMember,
  Permission.SettingsViewer,
  Permission.ReadProjectLlm,
];

/*
 * Who reads what a provider sends to the provider besides its address and
 * model - the API key and the Additional Parameters - and who changes where
 * they are sent, its Base URL. Project owners and admins alone; everyone
 * else who reads the provider sees whether parameters are saved
 * (hasAdditionalParams), never what they are.
 */
const SECRET_READERS: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
];

/*
 * Whether a provider has Additional Parameters, as a Postgres expression over
 * the row aliased `tableAlias` (already quoted): anything saved but nothing,
 * JSON null or an empty object, list or text. The hasAdditionalParams
 * virtual column reads it; the one definition of the rule.
 */
export const getHasAdditionalParamsSql: (tableAlias: string) => string = (
  tableAlias: string,
): string => {
  return `COALESCE(${tableAlias}."additionalParams" NOT IN ('null'::jsonb, '{}'::jsonb, '[]'::jsonb, '""'::jsonb), false)`;
};

@EnableDocumentation()
@TableBillingAccessControl({
  create: PlanType.Growth,
  read: PlanType.Free,
  update: PlanType.Growth,
  delete: PlanType.Free,
})
@TenantColumn("projectId")
@CrudApiEndpoint(new Route("/llm-provider"))
@SlugifyColumn("name", "slug")
/*
 * Serves the lookup of a name the project requires to be one of its kind
 * (RequiredUniqueNames, #10761): the project and the name as it reads, an
 * expression index built by migration 1809187640010-AddUniqueNameIndexes
 * that @Index() cannot express. Declared here only so the schema builder
 * leaves it alone (UNSYNCHRONIZED_INDEX).
 */
@Index(
  "IDX_LLMPROVIDER_PROJECT_NAME_KEY",
  ["projectId", "name"],
  UNSYNCHRONIZED_INDEX,
)
@Entity({
  name: "LlmProvider",
})
@TableMetadata({
  tableName: "LlmProvider",
  singularName: "LLM Provider",
  pluralName: "LLM Providers",
  icon: IconProp.Bolt,
  tableDescription:
    "Manage LLM Provider configurations. Connect to OpenAI, Azure OpenAI, Anthropic, Groq, Mistral, Ollama, OpenAI-compatible servers (e.g. vLLM, LocalAI), or other LLM providers to enable AI features.",
})
@TableAccessControl({
  create: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.ProjectMember,
    Permission.SettingsAdmin,
    Permission.SettingsMember,
    Permission.CreateProjectLlm,
  ],
  /*
   * The project's members who may see its settings: a provider's base URL
   * and model are its own configuration, never anyone's at all. What it
   * sends the provider besides - the API key and the Additional Parameters,
   * which can carry a token or a header - is read by the project's owners
   * and admins alone (SECRET_READERS). The shared global providers are
   * listed to signed-in members by LlmProviderAPI's global-llms route (their
   * name, description and price only), and the chat's provider picker by
   * AIChatAPI's providers route.
   */
  read: PROVIDER_READERS,
  delete: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.ProjectMember,
    Permission.SettingsAdmin,
    Permission.SettingsMember,
    Permission.DeleteProjectLlm,
  ],
  update: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.ProjectMember,
    Permission.SettingsAdmin,
    Permission.SettingsMember,
    Permission.EditProjectLlm,
  ],
})
export default class LlmProvider extends BaseModel {
  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateProjectLlm,
    ],
    read: PROVIDER_READERS,
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditProjectLlm,
    ],
  })
  @UniqueNameWhenRequired()
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    title: "Name",
    description: "A friendly name for this LLM configuration.",
  })
  @Column({
    nullable: false,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public name?: string = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateProjectLlm,
    ],
    read: PROVIDER_READERS,
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditProjectLlm,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.LongText,
    title: "Description",
    description: "Description of this LLM configuration.",
  })
  @Column({
    nullable: true,
    type: ColumnType.LongText,
  })
  public description?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: PROVIDER_READERS,
    update: [],
  })
  @TableColumn({
    required: true,
    unique: true,
    type: TableColumnType.Slug,
    computed: true,
    title: "Slug",
    description: "Friendly globally unique name for your object",
  })
  @Column({
    nullable: false,
    type: ColumnType.Slug,
    length: ColumnLength.Slug,
  })
  public slug?: string = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateProjectLlm,
    ],
    read: PROVIDER_READERS,
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditProjectLlm,
    ],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(LlmType),
    title: "LLM Type",
    description:
      "The type of LLM provider (OpenAI, Azure OpenAI, Anthropic, Groq, Mistral, Ollama, OpenAICompatible, etc.)",
  })
  @Column({
    nullable: false,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public llmType?: LlmType = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateProjectLlm,
    ],
    read: SECRET_READERS,
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditProjectLlm,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.LongText,
    title: "API Key",
    description:
      "The API key for the LLM provider. Required for OpenAI, Azure OpenAI / Microsoft Foundry (one of the resource's keys), Anthropic, Groq, and Mistral.",
    encrypted: true,
  })
  @Column({
    nullable: true,
    type: ColumnType.LongText,
  })
  public apiKey?: string = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateProjectLlm,
    ],
    read: PROVIDER_READERS,
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditProjectLlm,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    title: "Model Name",
    description:
      "The model to use (e.g., gpt-5.1, claude-sonnet-5-5, llama3.1). For Azure OpenAI / Microsoft Foundry, the deployment's name. Optional: left empty, the provider's default model is used, and an OpenAI-compatible server is asked for the first model it lists.",
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public modelName?: string = undefined;

  /*
   * A smaller model of the same provider for OneUptime AI's short, bounded
   * calls (#12383): what asks for it sets AILogRequest.useFastModel - the
   * confidence classification and the grade after an investigation, a
   * postmortem template pick, an Ask AI title, Data Security's group
   * names, owner proposals and field suggestions. Everything else - the
   * investigations, Ask AI's answers, drafts, code - keeps the Model Name,
   * and so do those calls while this is empty. Read and written by whoever
   * reads and writes the Model Name.
   */
  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateProjectLlm,
    ],
    read: PROVIDER_READERS,
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditProjectLlm,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    title: "Fast Model Name",
    description:
      "A smaller, cheaper model of the same provider for short calls, such as classifying an investigation or titling a conversation (e.g., gpt-5.1-mini, claude-haiku-5-5). Optional: left empty, those calls use the Model Name.",
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public fastModelName?: string = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateProjectLlm,
    ],
    read: PROVIDER_READERS,
    /*
     * The API key and the Additional Parameters go to this address with
     * every request, so it is changed by who may read them (SECRET_READERS).
     * A provider's creator gives it with the provider's own key.
     */
    update: SECRET_READERS,
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortURL,
    title: "Base URL",
    description:
      "The base URL for the LLM API. Required for Azure OpenAI / Microsoft Foundry (the resource's endpoint, such as https://<resource>.openai.azure.com/openai/v1), Ollama and OpenAI-compatible servers, optional for others. The API key and the Additional Parameters are sent to it, so only Project Owners and Project Admins can change it. Everyone who may read the project's settings can read it, so never put a key, a token or a password in it: use the API Key.",
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortURL,
    length: ColumnLength.ShortURL,
  })
  public baseUrl?: string = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateProjectLlm,
    ],
    /*
     * Sent to the provider with every request, so it can carry a token or a
     * header the provider needs: read like the API key. Whoever may change
     * the provider may replace it without reading it.
     */
    read: SECRET_READERS,
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditProjectLlm,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.JSON,
    title: "Additional Parameters",
    description:
      "Optional JSON object with extra parameters sent directly to the provider API. These are merged last and override any defaults. Read only by Project Owners and Project Admins, like the API key.",
  })
  @Column({
    nullable: true,
    type: ColumnType.JSON,
  })
  public additionalParams?: JSONObject = undefined;

  /*
   * Whether Additional Parameters are saved, for the members who read the
   * provider but not its parameters: anything but nothing, JSON null or an
   * empty object, list or text. Postgres works it out from the parameters on
   * every read that selects it. It is never stored, so nothing can write it
   * and it cannot disagree with them.
   */
  @ColumnAccessControl({
    create: [],
    read: PROVIDER_READERS,
    update: [],
  })
  @TableColumn({
    computed: true,
    required: false,
    type: TableColumnType.Boolean,
    title: "Has Additional Parameters",
    description:
      "Whether Additional Parameters are saved. Worked out from the parameters on every read.",
  })
  @VirtualColumn({
    type: ColumnType.Boolean,
    query: (alias: string): string => {
      return getHasAdditionalParamsSql(alias);
    },
  })
  public hasAdditionalParams?: boolean = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateProjectLlm,
    ],
    read: PROVIDER_READERS,
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Entity,
    required: false,
    modelType: Project,
    title: "Project",
    description:
      "The project this LLM belongs to. If null, it is a global LLM.",
  })
  @ManyToOne(
    () => {
      return Project;
    },
    {
      cascade: false,
      eager: false,
      nullable: true,
      onDelete: "CASCADE",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "projectId" })
  public project?: Project = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateProjectLlm,
    ],
    read: PROVIDER_READERS,
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "Project ID",
    description:
      "ID of the project this LLM belongs to. If null, it is a global LLM.",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public projectId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateProjectLlm,
    ],
    read: [Permission.ProjectOwner],
    update: [],
  })
  @TableColumn({ type: TableColumnType.Entity, modelType: User })
  @ManyToOne(
    () => {
      return User;
    },
    {
      eager: false,
      nullable: true,
      onDelete: "SET NULL",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "createdByUserId" })
  public createdByUser?: User = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateProjectLlm,
    ],
    read: [Permission.ProjectOwner],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Created by User ID",
    description:
      "User ID who created this object (if this object was created by a User)",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public createdByUserId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    isDefaultValueColumn: true,
    required: true,
    type: TableColumnType.Boolean,
    canReadOnRelationQuery: true,
    title: "Is Global LLM",
    description:
      "Is this a global LLM that is available to all projects? Only admins can create global LLMs.",
    defaultValue: false,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    unique: false,
    default: false,
  })
  public isGlobalLlm?: boolean = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateProjectLlm,
    ],
    read: PROVIDER_READERS,
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditProjectLlm,
    ],
  })
  @TableColumn({
    isDefaultValueColumn: true,
    required: true,
    type: TableColumnType.Boolean,
    title: "Is Default",
    description:
      "Is this the default LLM provider for the project? When set, the global LLM provider will not be used.",
    defaultValue: false,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    unique: false,
    default: false,
  })
  public isDefault?: boolean = undefined;

  @ColumnAccessControl({
    create: [],
    read: PROVIDER_READERS,
    update: [],
  })
  @TableColumn({
    isDefaultValueColumn: true,
    required: true,
    type: TableColumnType.Number,
    title: "Cost Per Million Tokens (USD Cents)",
    description:
      "Cost per million tokens in USD cents. Used for billing when using global LLM providers.",
    defaultValue: 0,
  })
  @Column({
    type: ColumnType.Number,
    nullable: false,
    default: 0,
  })
  public costPerMillionTokensInUSDCents?: number = undefined;

  /*
   * What a call on the Fast Model Name costs per million tokens (#12611),
   * set by the server like the price above: a vendor's small model usually
   * costs a fraction of its large one. A global provider's call that ran on
   * the fast model is charged this, and every other call, and a fast one
   * while this is empty, the price above (getCostPerMillionTokensForCall).
   */
  @ColumnAccessControl({
    create: [],
    read: PROVIDER_READERS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Fast Model Cost Per Million Tokens (USD Cents)",
    description:
      "Cost per million tokens of calls on the Fast Model Name, in USD cents. Used for billing on global providers. Empty: the Cost Per Million Tokens.",
  })
  @Column({
    type: ColumnType.Number,
    nullable: true,
  })
  public fastModelCostPerMillionTokensInUSDCents?: number = undefined;

  /*
   * How long OneUptime waits for the provider to answer one request
   * (issue #6438). Empty: 120 seconds, 300 for Ollama. A slow or
   * self-hosted model that takes longer on an investigation's long
   * requests needs more, or every request runs out of time.
   */
  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateProjectLlm,
    ],
    read: PROVIDER_READERS,
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditProjectLlm,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Response Timeout (Seconds)",
    description:
      "How long to wait for the provider to answer one request, in seconds (10 to 3600). Leave empty for the default: 120 seconds, or 300 for Ollama. Raise it for a slow or self-hosted model.",
  })
  @Column({
    type: ColumnType.Number,
    nullable: true,
  })
  public requestTimeoutInSeconds?: number = undefined;
}
