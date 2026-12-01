import { JSONObject } from "../JSON";
import Permission from "../Permission";

/*
 * GUIDED MEMBER ONBOARDING (issue #11797).
 *
 * A project can guide newly joined members through setting up how OneUptime
 * reaches them on one focused page (/user-settings/onboarding):
 *
 *   1. Phone (SMS & voice calls) — plus email and push/mobile app status
 *   2. Chat workspace account (Slack / Microsoft Teams) — shown only when the
 *      project has connected one
 *   3. Send yourself a test page — prove alerts actually arrive and acknowledge
 *   4. Custom team instructions — optional org-specific runbooks & safe links
 *
 * Each step is configurable per project as Required, Optional, or Off:
 *   - Required: cannot be skipped inside the guided flow; onboarding finishes
 *     only once the step's real outcome is satisfied (unless blocked by server
 *     or project configuration). A member can still leave to Home via "Finish
 *     later" so nobody is ever locked out during a live incident.
 *   - Optional: shown with a "Skip for now" action.
 *   - Off: omitted from the guided flow.
 *
 * Stored as one JSON column on Project (Project.memberOnboardingConfig) and
 * per-member completion/deferral timestamps on ProjectUserPreference
 * (ProjectUserPreference.memberOnboardingState), served via MemberOnboardingAPI.
 *
 * Pure: no models, no database, no React — shared by Server, Dashboard and tests.
 */

export const MEMBER_ONBOARDING_ROUTE: string = "/member-onboarding";
export const MEMBER_ONBOARDING_CONFIG_ROUTE: string =
  "/member-onboarding/config";
export const MEMBER_ONBOARDING_COMPLETE_ROUTE: string =
  "/member-onboarding/complete";
export const MEMBER_ONBOARDING_DEFER_ROUTE: string =
  "/member-onboarding/defer";

// Who may change a project's member onboarding settings.
export const MEMBER_ONBOARDING_EDIT_PERMISSIONS: ReadonlyArray<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.EditProject,
];

export enum MemberOnboardingStepKey {
  Phone = "phone",
  Workspace = "workspace",
  TestPage = "test_page",
  CustomInstructions = "custom_instructions",
}

export const MEMBER_ONBOARDING_STEP_KEYS: ReadonlyArray<MemberOnboardingStepKey> =
  [
    MemberOnboardingStepKey.Phone,
    MemberOnboardingStepKey.Workspace,
    MemberOnboardingStepKey.TestPage,
    MemberOnboardingStepKey.CustomInstructions,
  ];

export enum MemberOnboardingStepMode {
  Required = "required",
  Optional = "optional",
  Off = "off",
}

export const MEMBER_ONBOARDING_STEP_MODES: ReadonlyArray<MemberOnboardingStepMode> =
  [
    MemberOnboardingStepMode.Required,
    MemberOnboardingStepMode.Optional,
    MemberOnboardingStepMode.Off,
  ];

export const MEMBER_ONBOARDING_TITLE_MAX_LENGTH: number = 120;
export const MEMBER_ONBOARDING_INSTRUCTIONS_MAX_LENGTH: number = 8000;

export const DEFAULT_CUSTOM_INSTRUCTIONS_TITLE: string = "Team instructions";

export interface MemberOnboardingConfig {
  // Automatically take newly joined members to guided onboarding once on first entry.
  openForNewMembersOnJoin: boolean;
  // ISO timestamp when automatic onboarding was turned on, or null when off.
  enabledAt: string | null;
  phoneStepMode: MemberOnboardingStepMode;
  workspaceStepMode: MemberOnboardingStepMode;
  testPageStepMode: MemberOnboardingStepMode;
  customInstructionsStepMode: MemberOnboardingStepMode;
  customInstructionsTitle: string;
  customInstructionsMarkdown: string;
}

export interface MemberOnboardingUserState {
  // ISO timestamp when the member finished onboarding, or null.
  completedAt: string | null;
  // ISO timestamp when the member chose "Finish later", or null.
  deferredAt: string | null;
}

export interface MemberOnboardingAnswer {
  config: MemberOnboardingConfig;
  /*
   * Effective mode for the phone step: inherits Required when the project
   * turned on "Require a phone method for people on call" and did not
   * explicitly choose another mode in Member Onboarding settings.
   */
  effectivePhoneStepMode: MemberOnboardingStepMode;
  isRequirePhoneForOnCallOn: boolean;
  userState: MemberOnboardingUserState;
  /*
   * Whether Home should route this member straight into guided onboarding:
   * true only when openForNewMembersOnJoin is on, this member is not the
   * project creator, they have neither completed nor deferred onboarding,
   * at least one step is enabled, and they joined after enabledAt (when set).
   */
  shouldAutoOpen: boolean;
  // Whether this caller may edit the project's onboarding configuration.
  canEditConfig: boolean;
}

export const MemberOnboardingProblems: {
  invalidStepMode: string;
  titleTooLong: string;
  titleHtml: string;
  titleControlCharacters: string;
  instructionsTooLong: string;
  instructionsHtml: string;
  instructionsUnsafeLink: string;
  instructionsControlCharacters: string;
  instructionsMissingWhenEnabled: string;
} = {
  invalidStepMode:
    "Each onboarding step must be set to Required, Optional, or Off.",
  titleTooLong: `The instructions heading can be at most ${MEMBER_ONBOARDING_TITLE_MAX_LENGTH} characters.`,
  titleHtml:
    "The instructions heading is plain text and cannot contain < or >.",
  titleControlCharacters:
    "The instructions heading can hold letters, numbers, and punctuation only.",
  instructionsTooLong: `Custom instructions can be at most ${MEMBER_ONBOARDING_INSTRUCTIONS_MAX_LENGTH} characters.`,
  instructionsHtml:
    "Custom instructions use Markdown rather than raw HTML. Remove HTML tags and use Markdown formatting or [label](https://...) links instead.",
  instructionsUnsafeLink:
    "Links in custom instructions must start with https://, http://, or mailto:. Other link schemes are refused for security.",
  instructionsControlCharacters:
    "Custom instructions can hold text, punctuation, and line breaks only.",
  instructionsMissingWhenEnabled:
    "Write custom instructions before turning on the team instructions step, or set that step to Off.",
};

export const getDefaultMemberOnboardingConfig: () => MemberOnboardingConfig =
  (): MemberOnboardingConfig => {
    return {
      openForNewMembersOnJoin: false,
      enabledAt: null,
      phoneStepMode: MemberOnboardingStepMode.Optional,
      workspaceStepMode: MemberOnboardingStepMode.Optional,
      testPageStepMode: MemberOnboardingStepMode.Optional,
      customInstructionsStepMode: MemberOnboardingStepMode.Off,
      customInstructionsTitle: "",
      customInstructionsMarkdown: "",
    };
  };

export const getEmptyMemberOnboardingUserState: () => MemberOnboardingUserState =
  (): MemberOnboardingUserState => {
    return {
      completedAt: null,
      deferredAt: null,
    };
  };

export const getEmptyMemberOnboardingAnswer: () => MemberOnboardingAnswer =
  (): MemberOnboardingAnswer => {
    const config: MemberOnboardingConfig = getDefaultMemberOnboardingConfig();

    return {
      config: config,
      effectivePhoneStepMode: config.phoneStepMode,
      isRequirePhoneForOnCallOn: false,
      userState: getEmptyMemberOnboardingUserState(),
      shouldAutoOpen: false,
      canEditConfig: false,
    };
  };

export const isMemberOnboardingStepMode: (
  value: unknown,
) => value is MemberOnboardingStepMode = (
  value: unknown,
): value is MemberOnboardingStepMode => {
  return (
    typeof value === "string" &&
    (MEMBER_ONBOARDING_STEP_MODES as ReadonlyArray<string>).includes(value)
  );
};

const isPlainObject: (value: unknown) => value is Record<string, unknown> = (
  value: unknown,
): value is Record<string, unknown> => {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
};

const hasControlCharacter: (
  value: string,
  allowLineBreaks: boolean,
) => boolean = (value: string, allowLineBreaks: boolean): boolean => {
  for (let index: number = 0; index < value.length; index++) {
    const code: number = value.charCodeAt(index);

    if (allowLineBreaks && (code === 0x0a || code === 0x09)) {
      continue;
    }

    if (code < 0x20 || (code >= 0x7f && code <= 0x9f)) {
      return true;
    }
  }

  return false;
};

// Normalize CRLF/CR to LF and trim trailing blank lines.
export const normalizeInstructionsMarkdown: (value: string) => string = (
  value: string,
): string => {
  return value.replace(/\r\n?/g, "\n").trim();
};

const SAFE_AUTOLINK_PREFIX: RegExp = /^<(?:https?:\/\/|mailto:)/i;
// Raw HTML tag or HTML comment: <tag, </tag, <!--
const RAW_HTML_TAG_PATTERN: RegExp = /<(?:\/?[a-zA-Z]|!--)/g;

const containsRawHtmlTag: (markdown: string) => boolean = (
  markdown: string,
): boolean => {
  RAW_HTML_TAG_PATTERN.lastIndex = 0;
  let match: RegExpExecArray | null = RAW_HTML_TAG_PATTERN.exec(markdown);

  while (match !== null) {
    const tail: string = markdown.slice(match.index);

    if (!SAFE_AUTOLINK_PREFIX.test(tail)) {
      return true;
    }

    match = RAW_HTML_TAG_PATTERN.exec(markdown);
  }

  return false;
};

/*
 * Markdown link destinations: [label](target) or [label](target "title")
 * or reference definitions [id]: target. Only https://, http://, and mailto:
 * are permitted.
 */
const SAFE_LINK_SCHEME: RegExp = /^(?:https?:\/\/|mailto:)/i;
const INLINE_MARKDOWN_LINK: RegExp = /\[[^\]]*\]\(\s*([^)\s]+)(?:[^)]*)\)/g;
const REF_MARKDOWN_LINK: RegExp = /^\s*\[[^\]]+\]:\s*<?([^\s>]+)>?/gm;
const DANGEROUS_SCHEME_IN_TEXT: RegExp = /\b(?:javascript|vbscript|data):/i;

const hasUnsafeMarkdownLink: (markdown: string) => boolean = (
  markdown: string,
): boolean => {
  if (DANGEROUS_SCHEME_IN_TEXT.test(markdown)) {
    return true;
  }

  for (const pattern of [INLINE_MARKDOWN_LINK, REF_MARKDOWN_LINK]) {
    pattern.lastIndex = 0;
    let match: RegExpExecArray | null = pattern.exec(markdown);

    while (match !== null) {
      const rawTarget: string = (match[1] || "").replace(/^<|>$/g, "").trim();

      if (!rawTarget || !SAFE_LINK_SCHEME.test(rawTarget)) {
        return true;
      }

      match = pattern.exec(markdown);
    }
  }

  return false;
};

export const getCustomInstructionsTitleProblem: (
  value: unknown,
) => string | null = (value: unknown): string | null => {
  if (value === undefined || value === null || value === "") {
    return null;
  }

  if (typeof value !== "string") {
    return MemberOnboardingProblems.titleControlCharacters;
  }

  const trimmed: string = value.trim();

  if (trimmed.length > MEMBER_ONBOARDING_TITLE_MAX_LENGTH) {
    return MemberOnboardingProblems.titleTooLong;
  }

  if (trimmed.includes("<") || trimmed.includes(">")) {
    return MemberOnboardingProblems.titleHtml;
  }

  if (hasControlCharacter(trimmed, false)) {
    return MemberOnboardingProblems.titleControlCharacters;
  }

  return null;
};

export const getCustomInstructionsMarkdownProblem: (
  value: unknown,
) => string | null = (value: unknown): string | null => {
  if (value === undefined || value === null || value === "") {
    return null;
  }

  if (typeof value !== "string") {
    return MemberOnboardingProblems.instructionsControlCharacters;
  }

  const normalized: string = normalizeInstructionsMarkdown(value);

  if (normalized.length > MEMBER_ONBOARDING_INSTRUCTIONS_MAX_LENGTH) {
    return MemberOnboardingProblems.instructionsTooLong;
  }

  if (hasControlCharacter(normalized, true)) {
    return MemberOnboardingProblems.instructionsControlCharacters;
  }

  if (containsRawHtmlTag(normalized)) {
    return MemberOnboardingProblems.instructionsHtml;
  }

  if (hasUnsafeMarkdownLink(normalized)) {
    return MemberOnboardingProblems.instructionsUnsafeLink;
  }

  return null;
};

// Parse stored config leniently: malformed/unsafe stored fields fall back to safe defaults.
export const parseMemberOnboardingConfig: (
  value: unknown,
) => MemberOnboardingConfig = (value: unknown): MemberOnboardingConfig => {
  const defaults: MemberOnboardingConfig = getDefaultMemberOnboardingConfig();

  if (!isPlainObject(value)) {
    return defaults;
  }

  const openForNewMembersOnJoin: boolean =
    value["openForNewMembersOnJoin"] === true;

  const enabledAt: string | null =
    openForNewMembersOnJoin &&
    typeof value["enabledAt"] === "string" &&
    value["enabledAt"].trim().length > 0
      ? value["enabledAt"].trim()
      : null;

  const phoneStepMode: MemberOnboardingStepMode = isMemberOnboardingStepMode(
    value["phoneStepMode"],
  )
    ? value["phoneStepMode"]
    : defaults.phoneStepMode;

  const workspaceStepMode: MemberOnboardingStepMode =
    isMemberOnboardingStepMode(value["workspaceStepMode"])
      ? value["workspaceStepMode"]
      : defaults.workspaceStepMode;

  const testPageStepMode: MemberOnboardingStepMode = isMemberOnboardingStepMode(
    value["testPageStepMode"],
  )
    ? value["testPageStepMode"]
    : defaults.testPageStepMode;

  const rawTitle: unknown = value["customInstructionsTitle"];
  const customInstructionsTitle: string =
    typeof rawTitle === "string" &&
    getCustomInstructionsTitleProblem(rawTitle) === null
      ? rawTitle.trim()
      : "";

  const rawMarkdown: unknown = value["customInstructionsMarkdown"];
  const customInstructionsMarkdown: string =
    typeof rawMarkdown === "string" &&
    getCustomInstructionsMarkdownProblem(rawMarkdown) === null
      ? normalizeInstructionsMarkdown(rawMarkdown)
      : "";

  const rawCustomMode: MemberOnboardingStepMode = isMemberOnboardingStepMode(
    value["customInstructionsStepMode"],
  )
    ? value["customInstructionsStepMode"]
    : defaults.customInstructionsStepMode;

  // Custom instructions step with empty text cannot be shown.
  const customInstructionsStepMode: MemberOnboardingStepMode =
    customInstructionsMarkdown.length > 0
      ? rawCustomMode
      : MemberOnboardingStepMode.Off;

  return {
    openForNewMembersOnJoin: openForNewMembersOnJoin,
    enabledAt: enabledAt,
    phoneStepMode: phoneStepMode,
    workspaceStepMode: workspaceStepMode,
    testPageStepMode: testPageStepMode,
    customInstructionsStepMode: customInstructionsStepMode,
    customInstructionsTitle: customInstructionsTitle,
    customInstructionsMarkdown: customInstructionsMarkdown,
  };
};

// Whether the stored config explicitly set phoneStepMode.
export const hasExplicitPhoneStepMode: (rawConfig: unknown) => boolean = (
  rawConfig: unknown,
): boolean => {
  return (
    isPlainObject(rawConfig) &&
    isMemberOnboardingStepMode(rawConfig["phoneStepMode"])
  );
};

// Resolve effective phone step mode, inheriting Project.requirePhoneMethodForOnCall when unset.
export const getEffectivePhoneStepMode: (data: {
  rawConfig: unknown;
  config: MemberOnboardingConfig;
  isRequirePhoneForOnCallOn: boolean;
}) => MemberOnboardingStepMode = (data: {
  rawConfig: unknown;
  config: MemberOnboardingConfig;
  isRequirePhoneForOnCallOn: boolean;
}): MemberOnboardingStepMode => {
  if (
    !hasExplicitPhoneStepMode(data.rawConfig) &&
    data.isRequirePhoneForOnCallOn
  ) {
    return MemberOnboardingStepMode.Required;
  }

  return data.config.phoneStepMode;
};

export interface MemberOnboardingConfigUpdate {
  openForNewMembersOnJoin?: boolean | undefined;
  phoneStepMode?: MemberOnboardingStepMode | undefined;
  workspaceStepMode?: MemberOnboardingStepMode | undefined;
  testPageStepMode?: MemberOnboardingStepMode | undefined;
  customInstructionsStepMode?: MemberOnboardingStepMode | undefined;
  customInstructionsTitle?: string | undefined;
  customInstructionsMarkdown?: string | undefined;
}

/*
 * Validate and apply a partial or full config update from POST /member-onboarding/config.
 * Returns the next config, or a clear error sentence when invalid.
 */
export const applyMemberOnboardingConfigUpdate: (data: {
  current: MemberOnboardingConfig;
  body: unknown;
  now: Date;
}) => { config: MemberOnboardingConfig } | { error: string } = (data: {
  current: MemberOnboardingConfig;
  body: unknown;
  now: Date;
}): { config: MemberOnboardingConfig } | { error: string } => {
  if (!isPlainObject(data.body)) {
    return { error: "Send an object of onboarding settings to update." };
  }

  const body: Record<string, unknown> = data.body;

  const stepFields: ReadonlyArray<
    | "phoneStepMode"
    | "workspaceStepMode"
    | "testPageStepMode"
    | "customInstructionsStepMode"
  > = [
    "phoneStepMode",
    "workspaceStepMode",
    "testPageStepMode",
    "customInstructionsStepMode",
  ];

  for (const field of stepFields) {
    if (body[field] !== undefined && !isMemberOnboardingStepMode(body[field])) {
      return { error: MemberOnboardingProblems.invalidStepMode };
    }
  }

  if (body["customInstructionsTitle"] !== undefined) {
    const titleProblem: string | null = getCustomInstructionsTitleProblem(
      body["customInstructionsTitle"],
    );

    if (titleProblem) {
      return { error: titleProblem };
    }
  }

  if (body["customInstructionsMarkdown"] !== undefined) {
    const markdownProblem: string | null = getCustomInstructionsMarkdownProblem(
      body["customInstructionsMarkdown"],
    );

    if (markdownProblem) {
      return { error: markdownProblem };
    }
  }

  const nextOpenOnJoin: boolean =
    typeof body["openForNewMembersOnJoin"] === "boolean"
      ? body["openForNewMembersOnJoin"]
      : data.current.openForNewMembersOnJoin;

  const nextEnabledAt: string | null = nextOpenOnJoin
    ? data.current.openForNewMembersOnJoin && data.current.enabledAt
      ? data.current.enabledAt
      : data.now.toISOString()
    : null;

  const nextTitle: string =
    body["customInstructionsTitle"] !== undefined
      ? typeof body["customInstructionsTitle"] === "string"
        ? body["customInstructionsTitle"].trim()
        : ""
      : data.current.customInstructionsTitle;

  const nextMarkdown: string =
    body["customInstructionsMarkdown"] !== undefined
      ? typeof body["customInstructionsMarkdown"] === "string"
        ? normalizeInstructionsMarkdown(body["customInstructionsMarkdown"])
        : ""
      : data.current.customInstructionsMarkdown;

  const nextCustomMode: MemberOnboardingStepMode =
    body["customInstructionsStepMode"] !== undefined
      ? (body["customInstructionsStepMode"] as MemberOnboardingStepMode)
      : data.current.customInstructionsStepMode;

  if (
    nextCustomMode !== MemberOnboardingStepMode.Off &&
    nextMarkdown.length === 0
  ) {
    return {
      error: MemberOnboardingProblems.instructionsMissingWhenEnabled,
    };
  }

  return {
    config: {
      openForNewMembersOnJoin: nextOpenOnJoin,
      enabledAt: nextEnabledAt,
      phoneStepMode:
        body["phoneStepMode"] !== undefined
          ? (body["phoneStepMode"] as MemberOnboardingStepMode)
          : data.current.phoneStepMode,
      workspaceStepMode:
        body["workspaceStepMode"] !== undefined
          ? (body["workspaceStepMode"] as MemberOnboardingStepMode)
          : data.current.workspaceStepMode,
      testPageStepMode:
        body["testPageStepMode"] !== undefined
          ? (body["testPageStepMode"] as MemberOnboardingStepMode)
          : data.current.testPageStepMode,
      customInstructionsStepMode: nextCustomMode,
      customInstructionsTitle: nextTitle,
      customInstructionsMarkdown: nextMarkdown,
    },
  };
};

export const toMemberOnboardingConfigJSON: (
  config: MemberOnboardingConfig,
) => JSONObject = (config: MemberOnboardingConfig): JSONObject => {
  return {
    openForNewMembersOnJoin: config.openForNewMembersOnJoin,
    enabledAt: config.enabledAt,
    phoneStepMode: config.phoneStepMode,
    workspaceStepMode: config.workspaceStepMode,
    testPageStepMode: config.testPageStepMode,
    customInstructionsStepMode: config.customInstructionsStepMode,
    customInstructionsTitle: config.customInstructionsTitle,
    customInstructionsMarkdown: config.customInstructionsMarkdown,
  };
};

export const parseMemberOnboardingUserState: (
  value: unknown,
) => MemberOnboardingUserState = (
  value: unknown,
): MemberOnboardingUserState => {
  if (!isPlainObject(value)) {
    return getEmptyMemberOnboardingUserState();
  }

  const readIso: (raw: unknown) => string | null = (
    raw: unknown,
  ): string | null => {
    return typeof raw === "string" && raw.trim().length > 0 ? raw.trim() : null;
  };

  return {
    completedAt: readIso(value["completedAt"]),
    deferredAt: readIso(value["deferredAt"]),
  };
};

export const toMemberOnboardingUserStateJSON: (
  state: MemberOnboardingUserState,
) => JSONObject = (state: MemberOnboardingUserState): JSONObject => {
  return {
    completedAt: state.completedAt,
    deferredAt: state.deferredAt,
  };
};

// Whether at least one step can be shown in the onboarding flow.
export const hasAnyEnabledOnboardingStep: (data: {
  config: MemberOnboardingConfig;
  effectivePhoneStepMode: MemberOnboardingStepMode;
}) => boolean = (data: {
  config: MemberOnboardingConfig;
  effectivePhoneStepMode: MemberOnboardingStepMode;
}): boolean => {
  return (
    data.effectivePhoneStepMode !== MemberOnboardingStepMode.Off ||
    data.config.workspaceStepMode !== MemberOnboardingStepMode.Off ||
    data.config.testPageStepMode !== MemberOnboardingStepMode.Off ||
    (data.config.customInstructionsStepMode !== MemberOnboardingStepMode.Off &&
      data.config.customInstructionsMarkdown.trim().length > 0)
  );
};

/*
 * Whether a member entering Home should be taken automatically into guided
 * onboarding once. Never triggers for the project creator, never repeats once
 * completed or deferred, and respects enabledAt so existing members from before
 * the admin enabled automatic onboarding are not interrupted.
 */
export const shouldAutoOpenMemberOnboarding: (data: {
  config: MemberOnboardingConfig;
  effectivePhoneStepMode: MemberOnboardingStepMode;
  userState: MemberOnboardingUserState;
  isProjectCreator: boolean;
  memberJoinedAt: Date | null;
}) => boolean = (data: {
  config: MemberOnboardingConfig;
  effectivePhoneStepMode: MemberOnboardingStepMode;
  userState: MemberOnboardingUserState;
  isProjectCreator: boolean;
  memberJoinedAt: Date | null;
}): boolean => {
  if (!data.config.openForNewMembersOnJoin) {
    return false;
  }

  if (data.isProjectCreator) {
    return false;
  }

  if (data.userState.completedAt || data.userState.deferredAt) {
    return false;
  }

  if (
    !hasAnyEnabledOnboardingStep({
      config: data.config,
      effectivePhoneStepMode: data.effectivePhoneStepMode,
    })
  ) {
    return false;
  }

  if (data.config.enabledAt && data.memberJoinedAt) {
    const enabledAtMs: number = Date.parse(data.config.enabledAt);
    const joinedAtMs: number = data.memberJoinedAt.getTime();

    if (
      Number.isFinite(enabledAtMs) &&
      Number.isFinite(joinedAtMs) &&
      joinedAtMs < enabledAtMs
    ) {
      return false;
    }
  }

  return true;
};

export const toMemberOnboardingAnswerJSON: (
  answer: MemberOnboardingAnswer,
) => JSONObject = (answer: MemberOnboardingAnswer): JSONObject => {
  return {
    config: toMemberOnboardingConfigJSON(answer.config),
    effectivePhoneStepMode: answer.effectivePhoneStepMode,
    isRequirePhoneForOnCallOn: answer.isRequirePhoneForOnCallOn,
    userState: toMemberOnboardingUserStateJSON(answer.userState),
    shouldAutoOpen: answer.shouldAutoOpen,
    canEditConfig: answer.canEditConfig,
  };
};

export const parseMemberOnboardingAnswer: (
  value: unknown,
) => MemberOnboardingAnswer | null = (
  value: unknown,
): MemberOnboardingAnswer | null => {
  if (!isPlainObject(value)) {
    return null;
  }

  const config: MemberOnboardingConfig = parseMemberOnboardingConfig(
    value["config"],
  );
  const effectivePhoneStepMode: MemberOnboardingStepMode =
    isMemberOnboardingStepMode(value["effectivePhoneStepMode"])
      ? value["effectivePhoneStepMode"]
      : config.phoneStepMode;

  return {
    config: config,
    effectivePhoneStepMode: effectivePhoneStepMode,
    isRequirePhoneForOnCallOn: value["isRequirePhoneForOnCallOn"] === true,
    userState: parseMemberOnboardingUserState(value["userState"]),
    shouldAutoOpen: value["shouldAutoOpen"] === true,
    canEditConfig: value["canEditConfig"] === true,
  };
};
