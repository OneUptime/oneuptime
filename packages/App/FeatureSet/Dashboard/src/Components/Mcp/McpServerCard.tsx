import {
  DEFAULT_MCP_TOOLSETS,
  MCP_CLIENTS,
  MCP_CLIENT_CONFIG_FILES,
  MCP_CLIENT_NAMES,
  MCP_SIGN_IN_ANSWERS,
  MCP_SIGN_IN_COPY,
  MCP_SIGN_IN_TITLE,
  MCP_TOOLSET_OPTIONS,
  McpClient,
  McpConnectSetupStep,
  McpSignIn,
  McpToolsetId,
  McpToolsetOption,
  buildMcpUrlWithToolsets,
  getEstimatedToolCountForToolsets,
  getMcpConnectSetup,
  toggleMcpToolset,
} from "./McpConnectSetup";
import { getDefaultApiKeyExpiry } from "../ApiKey/ApiKeyCreateForm";
import { RoleAccessHolder, giveRoleAccess } from "../Permission/RoleAccess";
import ApiKey from "Common/Models/DatabaseModels/ApiKey";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import Route from "Common/Types/API/Route";
import { getKeyShownOnCreate } from "Common/Types/ApiKey/ApiKeyShownOnce";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import Permission from "Common/Types/Permission";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
import CodeBlock from "Common/UI/Components/CodeBlock/CodeBlock";
import ErrorSentence from "Common/UI/Components/ErrorMessage/ErrorSentence";
import FieldError from "Common/UI/Components/Forms/Fields/FieldError";
import Input from "Common/UI/Components/Input/Input";
import Link from "Common/UI/Components/Link/Link";
import Pill, { PillSize } from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import Radio, {
  RadioOption,
  RadioValue,
} from "Common/UI/Components/Radio/Radio";
import { Tab } from "Common/UI/Components/Tabs/Tab";
import Tabs from "Common/UI/Components/Tabs/Tabs";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";
import API from "Common/UI/Utils/API/API";
import Clipboard from "Common/UI/Utils/Clipboard";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "Common/UI/Utils/Project";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  ReactNode,
  useId,
  useMemo,
  useState,
} from "react";

export interface ComponentProps {
  // This instance's own /mcp address.
  mcpUrl: string;
  // Project Settings > Advanced > API Keys, for the API key's note.
  apiKeysRoute: Route;
}

export const MCP_SERVER_CARD_DESCRIPTION: string = translationKey(
  "Connect AI agents such as Claude, Cursor and GitHub Copilot to work in this project.",
);

export const MCP_SIGNED_IN_NOTE: string = translationKey(
  "Clients connected this way are listed under Connected MCP Clients, where you can disconnect them.",
);

export const MCP_API_KEY_NOTE: string = translationKey(
  "Create a key in {{apiKeysLink}} with the least access the agent needs. Never give an agent a master API key: it grants admin access to the whole instance.",
);

export const MCP_TOOLSETS_TITLE: string = translationKey("Toolsets");

export const MCP_TOOLSETS_DESCRIPTION: string = translationKey(
  "Choose which tool groups are listed for your client. Core stays within IDE tool limits.",
);

export const MCP_TOOL_COUNT_TEMPLATE: string =
  translationKey("{{count}} tools");

export const MCP_CHECK_HEALTH_LABEL: string = translationKey("Check health");

export const MCP_HEALTH_HEALTHY_LABEL: string = translationKey("Healthy");

export const MCP_HEALTH_UNREACHABLE_LABEL: string =
  translationKey("Unreachable");

export const MCP_CREATE_API_KEY_BUTTON: string =
  translationKey("Create MCP API Key");

export const MCP_CREATE_API_KEY_PROMPT: string = translationKey(
  "Need a scoped key now? Create one here and fill it straight into the snippets below.",
);

export const MCP_KEY_NAME_LABEL: string = translationKey("API key name");

export const MCP_KEY_ACCESS_LABEL: string = translationKey("Key access");

export const MCP_KEY_ACCESS_READ_ONLY_DESC: string = translationKey(
  "Can list and inspect resources without making changes.",
);

export const MCP_KEY_ACCESS_READ_WRITE_DESC: string = translationKey(
  "Can inspect and manage incidents, alerts, monitors and other project resources.",
);

export const MCP_KEY_CREATED_NOTICE: string = translationKey(
  "API key created and filled into the snippets below. Copy it now — it will not be shown again.",
);

export const MCP_KEY_NAME_REQUIRED_ERROR: string = translationKey(
  "Enter a name for the API key.",
);

export const MCP_KEY_NO_PROJECT_ERROR: string = translationKey(
  "Select a project before creating an API key.",
);

export const MCP_KEY_MISSING_SECRET_ERROR: string = translationKey(
  "The key was created, but its secret was not returned. Open API Keys to reset it.",
);

export const MCP_KEY_ROLE_WARNING_TEMPLATE: string = translationKey(
  "The key was created, but its role could not be added ({{error}}). Add permissions on the API Keys page.",
);

export const MCP_COPY_KEY_BUTTON: string = translationKey("Copy API key");
export const MCP_HIDE_KEY_BUTTON: string = translationKey("Hide key");
export const MCP_CREATE_KEY_SUBMIT: string = translationKey("Create key");

enum McpKeyAccessScope {
  ReadOnly = "read-only",
  ReadWrite = "read-write",
}

interface EndpointHealthState {
  status: "idle" | "checking" | "healthy" | "unreachable";
  toolCount?: number | undefined;
  protocolVersion?: string | undefined;
  error?: string | undefined;
}

/*
 * Project Settings > AI > MCP Server: the server's address, live health check,
 * toolset profile chips, sign-in choice (with inline scoped API key creation),
 * and a tab per client showing its setup for that way only.
 *
 * What it says is the card's body, not its description: Card draws a
 * description inside a <p> that phones never show, which hid the address
 * and every setup from a phone, and nested the page's paragraphs and code
 * blocks inside that <p>.
 */
const McpServerCard: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [signIn, setSignIn] = useState<McpSignIn>(McpSignIn.OneUptime);
  const [selectedToolsets, setSelectedToolsets] = useState<Array<McpToolsetId>>(
    () => {
      return [...DEFAULT_MCP_TOOLSETS];
    },
  );
  const [liveToolsetCounts, setLiveToolsetCounts] = useState<
    Record<string, number>
  >({});
  const [healthState, setHealthState] = useState<EndpointHealthState>({
    status: "idle",
  });

  // Inline "Create MCP API Key" state (secret stays in memory only, never stored).
  const [showCreateKeyForm, setShowCreateKeyForm] = useState<boolean>(false);
  const [newKeyName, setNewKeyName] = useState<string>("MCP Agent Key");
  const [newKeyAccess, setNewKeyAccess] = useState<McpKeyAccessScope>(
    McpKeyAccessScope.ReadOnly,
  );
  const [isCreatingKey, setIsCreatingKey] = useState<boolean>(false);
  const [createKeyError, setCreateKeyError] = useState<string | null>(null);
  const [createdKeySecret, setCreatedKeySecret] = useState<string | null>(null);
  const [createdKeyRoleError, setCreatedKeyRoleError] = useState<string | null>(
    null,
  );
  const [copiedSecret, setCopiedSecret] = useState<boolean>(false);

  const signInLabelId: string = useId();
  const keyNameInputId: string = useId();
  const keyAccessLabelId: string = useId();

  const effectiveMcpUrl: string = useMemo((): string => {
    return buildMcpUrlWithToolsets(props.mcpUrl, selectedToolsets);
  }, [props.mcpUrl, selectedToolsets]);

  const toolsetCacheKey: string = selectedToolsets.join(",");
  const displayedToolCount: number =
    liveToolsetCounts[toolsetCacheKey] ??
    getEstimatedToolCountForToolsets(selectedToolsets);

  const handleToggleToolset: (toolset: McpToolsetId) => void = (
    toolset: McpToolsetId,
  ): void => {
    setSelectedToolsets((prev: Array<McpToolsetId>): Array<McpToolsetId> => {
      return toggleMcpToolset(prev, toolset);
    });
  };

  const handleCheckHealth: () => Promise<void> = async (): Promise<void> => {
    setHealthState({ status: "checking" });

    try {
      const baseUrl: string = props.mcpUrl.replace(/\/+$/, "");
      const response: Response = await fetch(`${baseUrl}/health`, {
        method: "GET",
        headers: { Accept: "application/json" },
      });

      if (!response.ok) {
        setHealthState({
          status: "unreachable",
          error: `HTTP ${response.status}`,
        });
        return;
      }

      const payload: {
        status?: string;
        tools?: number;
        latestProtocolVersion?: string;
      } = (await response.json()) as {
        status?: string;
        tools?: number;
        latestProtocolVersion?: string;
      };

      const isHealthy: boolean =
        !payload.status || payload.status.toLowerCase() === "healthy";

      setHealthState({
        status: isHealthy ? "healthy" : "unreachable",
        toolCount:
          typeof payload.tools === "number" ? payload.tools : undefined,
        protocolVersion: payload.latestProtocolVersion,
      });

      // Also sync the exact live tool count for the currently selected toolsets.
      try {
        const toolsQuery: string =
          selectedToolsets.length === 1 && selectedToolsets[0] === "core"
            ? ""
            : `?toolsets=${encodeURIComponent(toolsetCacheKey)}`;
        const toolsResponse: Response = await fetch(
          `${baseUrl}/tools${toolsQuery}`,
          {
            method: "GET",
            headers: { Accept: "application/json" },
          },
        );
        if (toolsResponse.ok) {
          const toolsPayload: { count?: number } =
            (await toolsResponse.json()) as { count?: number };
          if (typeof toolsPayload.count === "number") {
            const count: number = toolsPayload.count;
            setLiveToolsetCounts(
              (prev: Record<string, number>): Record<string, number> => {
                return { ...prev, [toolsetCacheKey]: count };
              },
            );
          }
        }
      } catch {
        // Health succeeded; fall back to estimated toolset count cleanly.
      }
    } catch (error) {
      setHealthState({
        status: "unreachable",
        error: error instanceof Error ? error.message : String(error),
      });
    }
  };

  const handleCreateMcpApiKey: () => Promise<void> =
    async (): Promise<void> => {
      const trimmedName: string = newKeyName.trim();
      if (!trimmedName) {
        setCreateKeyError(
          translator.translateText(MCP_KEY_NAME_REQUIRED_ERROR) ||
            MCP_KEY_NAME_REQUIRED_ERROR,
        );
        return;
      }

      const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();
      if (!projectId) {
        setCreateKeyError(
          translator.translateText(MCP_KEY_NO_PROJECT_ERROR) ||
            MCP_KEY_NO_PROJECT_ERROR,
        );
        return;
      }

      setIsCreatingKey(true);
      setCreateKeyError(null);
      setCreatedKeyRoleError(null);

      try {
        const model: ApiKey = new ApiKey();
        model.name = trimmedName;
        model.description = "Scoped API key created from MCP Server settings";
        model.projectId = projectId;
        model.expiresAt = getDefaultApiKeyExpiry();

        const response: HTTPResponse<
          JSONObject | JSONArray | ApiKey | Array<ApiKey>
        > = await ModelAPI.create<ApiKey>({
          model,
          modelType: ApiKey,
        });

        const created: ApiKey = response.data as ApiKey;
        const secret: string | null = getKeyShownOnCreate(created?.apiKey);

        if (!secret) {
          setCreateKeyError(
            translator.translateText(MCP_KEY_MISSING_SECRET_ERROR) ||
              MCP_KEY_MISSING_SECRET_ERROR,
          );
          return;
        }

        if (created.id) {
          const role: Permission =
            newKeyAccess === McpKeyAccessScope.ReadWrite
              ? Permission.ProjectMember
              : Permission.Viewer;

          try {
            await giveRoleAccess({
              holder: RoleAccessHolder.ApiKey,
              holderId: created.id,
              projectId,
              role,
            });
          } catch (roleError) {
            setCreatedKeyRoleError(API.getFriendlyMessage(roleError));
          }
        }

        setCreatedKeySecret(secret);
        setShowCreateKeyForm(false);
        setCopiedSecret(false);
      } catch (err) {
        setCreateKeyError(API.getFriendlyMessage(err));
      } finally {
        setIsCreatingKey(false);
      }
    };

  const handleCopyCreatedKey: () => Promise<void> = async (): Promise<void> => {
    if (!createdKeySecret) {
      return;
    }
    const copied: boolean = await Clipboard.copyToClipboard(createdKeySecret);
    if (copied) {
      setCopiedSecret(true);
    }
  };

  /*
   * What an instruction's {{slots}} draw. A sentence is given only the
   * slots it has: TranslatedSentence falls back to plain text when a slot
   * it was given is not in the sentence.
   */
  const getSlots: (
    setup: McpConnectSetupStep,
    client: McpClient,
  ) => Record<string, ReactNode> = (
    setup: McpConnectSetupStep,
    client: McpClient,
  ): Record<string, ReactNode> => {
    const slots: Record<string, ReactNode> = {
      command: <code>/mcp</code>,
      codexLogin: <code>codex mcp login oneuptime</code>,
      file: <code>{MCP_CLIENT_CONFIG_FILES[client]}</code>,
      connectorsMenu: (
        <strong>{translator.translateText("Customize → Connectors")}</strong>
      ),
      addConnector: (
        <strong>{translator.translateText("Add custom connector")}</strong>
      ),
      chatgptAppsMenu: (
        <strong>
          {translator.translateText("Settings → Apps & Connectors")}
        </strong>
      ),
      createApp: <strong>{translator.translateText("Create")}</strong>,
    };

    return Object.fromEntries(
      Object.entries(slots).filter(([name]: [string, ReactNode]) => {
        return setup.instruction.includes(`{{${name}}}`);
      }),
    );
  };

  const tabs: Array<Tab> = MCP_CLIENTS.map((client: McpClient): Tab => {
    const setup: McpConnectSetupStep = getMcpConnectSetup({
      client: client,
      signIn: signIn,
      mcpUrl: effectiveMcpUrl,
      apiKey:
        signIn === McpSignIn.ApiKey ? createdKeySecret ?? undefined : undefined,
    });

    return {
      name: MCP_CLIENT_NAMES[client],
      // A product's name: Japanese has "Cursor" as a text cursor's word.
      isName: true,
      children: (
        <div className="space-y-2" data-testid={`mcp-setup-${client}`}>
          <p className="text-sm text-gray-600">
            <TranslatedSentence
              template={setup.instruction}
              slots={getSlots(setup, client)}
            />
          </p>
          {/*
           * A command is one line, read whole and copied: it wraps rather
           * than running under the copy button on a phone. A file's JSON
           * reads best as written.
           */}
          {setup.code ? (
            <CodeBlock
              language={setup.code.language}
              code={setup.code.text}
              wrapLongLines={setup.code.language === "bash"}
            />
          ) : (
            <></>
          )}
        </div>
      ),
    };
  });

  const healthTooltip: string | undefined = useMemo((): string | undefined => {
    if (healthState.status === "healthy") {
      if (healthState.protocolVersion) {
        return `MCP ${healthState.protocolVersion}`;
      }
      return undefined;
    }
    if (healthState.status === "unreachable" && healthState.error) {
      return healthState.error;
    }
    return undefined;
  }, [healthState]);

  return (
    <Card title="MCP Server" description={MCP_SERVER_CARD_DESCRIPTION}>
      <div className="space-y-6" data-testid="mcp-server-connect">
        <div className="space-y-2">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <h3 className="text-sm font-medium text-gray-900">
              {translator.translateText("Server URL")}
            </h3>
            <div className="flex items-center gap-2">
              {healthState.status === "healthy" ? (
                <Pill
                  text={MCP_HEALTH_HEALTHY_LABEL}
                  tone={PillTone.Success}
                  size={PillSize.Small}
                  tooltip={healthTooltip}
                  isTooltipUserContent={true}
                  dataTestId="mcp-health-status"
                />
              ) : healthState.status === "unreachable" ? (
                <Pill
                  text={MCP_HEALTH_UNREACHABLE_LABEL}
                  tone={PillTone.Danger}
                  size={PillSize.Small}
                  tooltip={healthTooltip}
                  isTooltipUserContent={true}
                  dataTestId="mcp-health-status"
                />
              ) : (
                <></>
              )}
              <Button
                title={MCP_CHECK_HEALTH_LABEL}
                buttonStyle={ButtonStyleType.OUTLINE}
                buttonSize={ButtonSize.Small}
                icon={IconProp.Refresh}
                isLoading={healthState.status === "checking"}
                onClick={() => {
                  void handleCheckHealth();
                }}
                dataTestId="mcp-health-check-btn"
              />
            </div>
          </div>
          <CodeBlock
            language="text"
            code={effectiveMcpUrl}
            wrapLongLines={true}
          />
        </div>

        <div className="space-y-2" data-testid="mcp-toolsets-section">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <h3 className="text-sm font-medium text-gray-900">
              {translator.translateText(MCP_TOOLSETS_TITLE)}
            </h3>
            <Pill
              text={translator.translateTemplate(MCP_TOOL_COUNT_TEMPLATE, {
                count: displayedToolCount,
              })}
              isUserContent={true}
              tone={PillTone.Neutral}
              size={PillSize.Small}
              isDotHidden={true}
              dataTestId="mcp-toolset-count"
            />
          </div>
          <p className="text-xs text-gray-500">
            {translator.translateText(MCP_TOOLSETS_DESCRIPTION)}
          </p>
          <div
            className="flex flex-wrap gap-1.5"
            role="group"
            aria-label={translator.translateText(MCP_TOOLSETS_TITLE)}
            data-testid="mcp-toolset-chips"
          >
            {MCP_TOOLSET_OPTIONS.map((option: McpToolsetOption) => {
              const isSelected: boolean = selectedToolsets.includes(option.id);
              return (
                <button
                  key={option.id}
                  type="button"
                  aria-pressed={isSelected}
                  data-testid={`mcp-toolset-chip-${option.id}`}
                  onClick={() => {
                    handleToggleToolset(option.id);
                  }}
                  className={
                    isSelected
                      ? "inline-flex items-center rounded-full border border-indigo-300 bg-indigo-50 px-2.5 py-1 text-xs font-medium text-indigo-700 hover:bg-indigo-100 focus:outline-none focus:ring-2 focus:ring-indigo-500 focus:ring-offset-1"
                      : "inline-flex items-center rounded-full border border-gray-300 bg-white px-2.5 py-1 text-xs font-medium text-gray-700 hover:bg-gray-50 focus:outline-none focus:ring-2 focus:ring-indigo-500 focus:ring-offset-1"
                  }
                >
                  {translator.translateText(option.label)}
                </button>
              );
            })}
          </div>
        </div>

        <div>
          <h3 id={signInLabelId} className="text-sm font-medium text-gray-900">
            {translator.translateText(MCP_SIGN_IN_TITLE)}
          </h3>
          <Radio
            className=""
            ariaLabelledby={signInLabelId}
            dataTestId="mcp-sign-in"
            value={signIn}
            options={MCP_SIGN_IN_ANSWERS.map(
              (answer: McpSignIn): RadioOption => {
                const copy: { title: string; description: string } =
                  MCP_SIGN_IN_COPY[answer];

                return {
                  value: answer,
                  label: translator.translateText(copy.title) || copy.title,
                  description:
                    translator.translateText(copy.description) ||
                    copy.description,
                };
              },
            )}
            onChange={(value: RadioValue | null) => {
              if (value === McpSignIn.OneUptime || value === McpSignIn.ApiKey) {
                setSignIn(value);
              }
            }}
          />
          <p
            className="mt-3 text-sm text-gray-500"
            data-testid="mcp-sign-in-note"
          >
            {signIn === McpSignIn.ApiKey ? (
              <TranslatedSentence
                template={MCP_API_KEY_NOTE}
                slots={{
                  apiKeysLink: (
                    <Link to={props.apiKeysRoute} className="underline">
                      {translator.translateText(
                        "Project Settings → Advanced → API Keys",
                      )}
                    </Link>
                  ),
                }}
              />
            ) : (
              translator.translateText(MCP_SIGNED_IN_NOTE)
            )}
          </p>

          {signIn === McpSignIn.ApiKey ? (
            <div
              className="mt-4 rounded-md border border-gray-200 bg-gray-50 p-4 space-y-3"
              data-testid="mcp-inline-api-key-box"
            >
              {createdKeySecret ? (
                <div
                  className="space-y-3"
                  data-testid="mcp-created-api-key-banner"
                >
                  <p className="text-sm font-medium text-gray-900">
                    {translator.translateText(MCP_KEY_CREATED_NOTICE)}
                  </p>
                  {createdKeyRoleError ? (
                    <p
                      className="text-xs text-amber-700"
                      data-testid="mcp-created-api-key-role-warning"
                    >
                      <ErrorSentence
                        template={MCP_KEY_ROLE_WARNING_TEMPLATE}
                        error={createdKeyRoleError}
                      />
                    </p>
                  ) : (
                    <></>
                  )}
                  <div className="flex flex-wrap items-center gap-2">
                    <Button
                      title={copiedSecret ? "Copied" : MCP_COPY_KEY_BUTTON}
                      buttonStyle={ButtonStyleType.OUTLINE}
                      buttonSize={ButtonSize.Small}
                      icon={copiedSecret ? IconProp.Check : IconProp.Copy}
                      onClick={() => {
                        void handleCopyCreatedKey();
                      }}
                      dataTestId="mcp-copy-created-key-btn"
                    />
                    <Button
                      title={MCP_HIDE_KEY_BUTTON}
                      buttonStyle={ButtonStyleType.NORMAL}
                      buttonSize={ButtonSize.Small}
                      onClick={() => {
                        setCreatedKeySecret(null);
                        setCreatedKeyRoleError(null);
                        setCopiedSecret(false);
                      }}
                      dataTestId="mcp-hide-created-key-btn"
                    />
                  </div>
                </div>
              ) : showCreateKeyForm ? (
                <div
                  className="space-y-3"
                  data-testid="mcp-create-api-key-form"
                >
                  <div className="space-y-1">
                    <label
                      htmlFor={keyNameInputId}
                      className="block text-xs font-medium text-gray-700"
                    >
                      {translator.translateText(MCP_KEY_NAME_LABEL)}
                    </label>
                    <Input
                      id={keyNameInputId}
                      value={newKeyName}
                      onChange={(value: string) => {
                        setNewKeyName(value);
                        if (createKeyError) {
                          setCreateKeyError(null);
                        }
                      }}
                      dataTestId="mcp-create-api-key-name-input"
                    />
                  </div>

                  <div>
                    <p
                      id={keyAccessLabelId}
                      className="text-xs font-medium text-gray-700"
                    >
                      {translator.translateText(MCP_KEY_ACCESS_LABEL)}
                    </p>
                    <Radio
                      className=""
                      ariaLabelledby={keyAccessLabelId}
                      dataTestId="mcp-create-api-key-access"
                      value={newKeyAccess}
                      options={[
                        {
                          value: McpKeyAccessScope.ReadOnly,
                          label:
                            translator.translateText("Read only") ||
                            "Read only",
                          description:
                            translator.translateText(
                              MCP_KEY_ACCESS_READ_ONLY_DESC,
                            ) || MCP_KEY_ACCESS_READ_ONLY_DESC,
                        },
                        {
                          value: McpKeyAccessScope.ReadWrite,
                          label:
                            translator.translateText("Read and write") ||
                            "Read and write",
                          description:
                            translator.translateText(
                              MCP_KEY_ACCESS_READ_WRITE_DESC,
                            ) || MCP_KEY_ACCESS_READ_WRITE_DESC,
                        },
                      ]}
                      onChange={(value: RadioValue | null) => {
                        if (
                          value === McpKeyAccessScope.ReadOnly ||
                          value === McpKeyAccessScope.ReadWrite
                        ) {
                          setNewKeyAccess(value);
                        }
                      }}
                    />
                  </div>

                  {createKeyError ? (
                    <FieldError
                      message={createKeyError}
                      dataTestId="mcp-create-api-key-error"
                    />
                  ) : (
                    <></>
                  )}

                  <div className="flex flex-wrap items-center gap-2">
                    <Button
                      title={MCP_CREATE_KEY_SUBMIT}
                      buttonStyle={ButtonStyleType.PRIMARY}
                      buttonSize={ButtonSize.Small}
                      isLoading={isCreatingKey}
                      onClick={() => {
                        void handleCreateMcpApiKey();
                      }}
                      dataTestId="mcp-create-api-key-submit"
                    />
                    <Button
                      title="Cancel"
                      buttonStyle={ButtonStyleType.NORMAL}
                      buttonSize={ButtonSize.Small}
                      disabled={isCreatingKey}
                      onClick={() => {
                        setShowCreateKeyForm(false);
                        setCreateKeyError(null);
                      }}
                      dataTestId="mcp-create-api-key-cancel"
                    />
                  </div>
                </div>
              ) : (
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <p className="text-xs text-gray-600">
                    {translator.translateText(MCP_CREATE_API_KEY_PROMPT)}
                  </p>
                  <Button
                    title={MCP_CREATE_API_KEY_BUTTON}
                    buttonStyle={ButtonStyleType.OUTLINE}
                    buttonSize={ButtonSize.Small}
                    icon={IconProp.Key}
                    onClick={() => {
                      setShowCreateKeyForm(true);
                      setCreateKeyError(null);
                    }}
                    dataTestId="mcp-create-api-key-toggle"
                  />
                </div>
              )}
            </div>
          ) : (
            <></>
          )}
        </div>

        <div>
          <h3 className="text-sm font-medium text-gray-900">
            {translator.translateText("Your client")}
          </h3>
          {/*
           * Multiple clients do not fit one line on a phone: the row wraps, so
           * none are scrolled out of sight.
           */}
          <Tabs
            label="Clients"
            tabs={tabs}
            wrap={true}
            onTabChange={() => {
              // Each tab draws its own setup; nothing else follows the tab.
            }}
          />
        </div>
      </div>
    </Card>
  );
};

export default McpServerCard;
