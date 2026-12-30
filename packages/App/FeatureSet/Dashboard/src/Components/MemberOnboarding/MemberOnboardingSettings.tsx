import MemberOnboardingApi from "../GuidedSetup/MemberOnboarding/MemberOnboardingApi";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import IconProp from "Common/Types/Icon/IconProp";
import {
  DEFAULT_CUSTOM_INSTRUCTIONS_TITLE,
  MEMBER_ONBOARDING_INSTRUCTIONS_MAX_LENGTH,
  MEMBER_ONBOARDING_TITLE_MAX_LENGTH,
  MemberOnboardingAnswer,
  MemberOnboardingConfig,
  MemberOnboardingConfigUpdate,
  MemberOnboardingStepKey,
  MemberOnboardingStepMode,
  getCustomInstructionsMarkdownProblem,
  getCustomInstructionsTitleProblem,
  getEmptyMemberOnboardingAnswer,
} from "Common/Types/MemberOnboarding/MemberOnboarding";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
import Dropdown, {
  DropdownOption,
  DropdownValue,
} from "Common/UI/Components/Dropdown/Dropdown";
import { ErrorInSentence } from "Common/UI/Components/ErrorMessage/ErrorSentence";
import Input from "Common/UI/Components/Input/Input";
import MarkdownViewer from "Common/UI/Components/Markdown.tsx/LazyMarkdownViewer";
import PageSkeleton from "Common/UI/Components/Page/PageSkeleton";
import Pill, { PillSize } from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import TextArea from "Common/UI/Components/TextArea/TextArea";
import Toggle from "Common/UI/Components/Toggle/Toggle";
import API from "Common/UI/Utils/API/API";
import Navigation from "Common/UI/Utils/Navigation";
import Toast from "Common/UI/Utils/Toast";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useMemo,
  useState,
} from "react";
import { formatReaderNumber } from "Common/Types/DateLanguage";

/*
 * PROJECT SETTINGS > BASIC > MEMBER ONBOARDING (issue #11797).
 *
 * Lets Project Owners and Project Admins configure:
 *   1. Automatic Member Onboarding toggle (saves immediately on flip)
 *   2. Per-step mode (Required / Optional / Off) for Phone, Chat workspace,
 *      Test page, and Team welcome instructions (each saves immediately)
 *   3. Custom Markdown instructions with safe links and live preview
 */

export const MEMBER_ONBOARDING_SETTINGS_COPY: {
  autoCardTitle: string;
  autoCardDescription: string;
  autoToggleTitle: string;
  autoToggleDescription: string;
  previewButton: string;
  readOnlyNotice: string;
  savedBadge: string;
  stepsCardTitle: string;
  stepsCardDescription: string;
  phoneStepTitle: string;
  phoneStepDescription: string;
  phoneInheritedNote: string;
  workspaceStepTitle: string;
  workspaceStepDescription: string;
  testPageStepTitle: string;
  testPageStepDescription: string;
  customStepTitle: string;
  customStepDescription: string;
  customStepNeedsText: string;
  modeRequired: string;
  modeOptional: string;
  modeOff: string;
  instructionsCardTitle: string;
  instructionsCardDescription: string;
  instructionsTitleLabel: string;
  instructionsTitlePlaceholder: string;
  instructionsMarkdownLabel: string;
  instructionsMarkdownPlaceholder: string;
  instructionsMarkdownHelp: string;
  instructionsPreviewLabel: string;
  saveInstructionsButton: string;
  clearInstructionsButton: string;
  instructionsSavedToast: string;
  instructionsSavedAndEnabledToast: string;
  instructionsClearedToast: string;
} = {
  autoCardTitle: translationKey("Automatic Member Onboarding"),
  autoCardDescription: translationKey(
    "Open the guided onboarding flow automatically the first time a newly invited member joins this project.",
  ),
  autoToggleTitle: translationKey(
    "Open guided onboarding when a new member joins",
  ),
  autoToggleDescription: translationKey(
    "Existing members and project creators are not interrupted.",
  ),
  previewButton: translationKey("Preview onboarding flow"),
  readOnlyNotice: translationKey(
    "Only Project Owners and Project Admins can change member onboarding settings.",
  ),
  savedBadge: translationKey("Saved"),
  stepsCardTitle: translationKey("Onboarding Steps"),
  stepsCardDescription: translationKey(
    "Choose which steps are required, optional, or turned off in your team's guided onboarding flow.",
  ),
  phoneStepTitle: translationKey("Phone number (SMS and calls)"),
  phoneStepDescription: translationKey(
    "Ask members to verify a phone number for SMS and voice call pages.",
  ),
  phoneInheritedNote: translationKey(
    "Currently inherited as Required because this project requires a phone method for on-call responders.",
  ),
  workspaceStepTitle: translationKey("Chat workspace (Slack and Teams)"),
  workspaceStepDescription: translationKey(
    "Ask members to link their account when Slack or Microsoft Teams is connected to this project.",
  ),
  testPageStepTitle: translationKey("Send a test page"),
  testPageStepDescription: translationKey(
    "Ask members to send themselves a safe test page and acknowledge it.",
  ),
  customStepTitle: translationKey("Team welcome instructions"),
  customStepDescription: translationKey(
    "Show custom Markdown instructions and links written below.",
  ),
  customStepNeedsText: translationKey(
    "Write team welcome instructions below before turning this step on.",
  ),
  modeRequired: translationKey("Required"),
  modeOptional: translationKey("Optional"),
  modeOff: translationKey("Off"),
  instructionsCardTitle: translationKey("Team Welcome Instructions"),
  instructionsCardDescription: translationKey(
    "Share runbooks, Slack channels, or escalation links new members should review during onboarding.",
  ),
  instructionsTitleLabel: translationKey("Step heading"),
  instructionsTitlePlaceholder: translationKey(
    DEFAULT_CUSTOM_INSTRUCTIONS_TITLE,
  ),
  instructionsMarkdownLabel: translationKey("Instructions (Markdown)"),
  instructionsMarkdownPlaceholder: translationKey(
    "## Welcome to the team\n\n- Read our [on-call handbook](https://example.com/runbook)\n- Join #incidents in Slack",
  ),
  instructionsMarkdownHelp: translationKey(
    "Supports Markdown and https://, http://, or mailto: links. Raw HTML is not allowed.",
  ),
  instructionsPreviewLabel: translationKey("Live preview"),
  saveInstructionsButton: translationKey("Save instructions"),
  clearInstructionsButton: translationKey("Clear instructions"),
  instructionsSavedToast: translationKey("Team welcome instructions saved."),
  instructionsSavedAndEnabledToast: translationKey(
    "Team welcome instructions saved and enabled as Optional.",
  ),
  instructionsClearedToast: translationKey(
    "Team welcome instructions cleared.",
  ),
};

const MemberOnboardingSettings: FunctionComponent = (): ReactElement => {
  const translator: Translator = useTranslator();

  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [loadError, setLoadError] = useState<string>("");
  const [answer, setAnswer] = useState<MemberOnboardingAnswer>(
    getEmptyMemberOnboardingAnswer(),
  );

  // Automatic switch save state
  const [isSavingAuto, setIsSavingAuto] = useState<boolean>(false);
  const [autoSaved, setAutoSaved] = useState<boolean>(false);
  const [autoError, setAutoError] = useState<string>("");

  // Step mode dropdowns save state
  const [savingStep, setSavingStep] = useState<MemberOnboardingStepKey | null>(
    null,
  );
  const [stepSaved, setStepSaved] = useState<MemberOnboardingStepKey | null>(
    null,
  );
  const [stepsError, setStepsError] = useState<string>("");

  // Custom instructions draft state
  const [titleDraft, setTitleDraft] = useState<string>("");
  const [markdownDraft, setMarkdownDraft] = useState<string>("");
  const [isSavingInstructions, setIsSavingInstructions] =
    useState<boolean>(false);
  const [instructionsError, setInstructionsError] = useState<string>("");

  const modeOptions: Array<DropdownOption> = useMemo(() => {
    return [
      {
        value: MemberOnboardingStepMode.Required,
        label: MEMBER_ONBOARDING_SETTINGS_COPY.modeRequired,
      },
      {
        value: MemberOnboardingStepMode.Optional,
        label: MEMBER_ONBOARDING_SETTINGS_COPY.modeOptional,
      },
      {
        value: MemberOnboardingStepMode.Off,
        label: MEMBER_ONBOARDING_SETTINGS_COPY.modeOff,
      },
    ];
  }, []);

  const optionForMode: (mode: MemberOnboardingStepMode) => DropdownOption = (
    mode: MemberOnboardingStepMode,
  ): DropdownOption => {
    return (
      modeOptions.find((option: DropdownOption): boolean => {
        return option.value === mode;
      }) || modeOptions[1]!
    );
  };

  useEffect(() => {
    let isActive: boolean = true;

    const load: () => Promise<void> = async (): Promise<void> => {
      const loaded: MemberOnboardingAnswer =
        await MemberOnboardingApi.getAnswer();

      if (!isActive) {
        return;
      }

      setAnswer(loaded);
      setTitleDraft(loaded.config.customInstructionsTitle);
      setMarkdownDraft(loaded.config.customInstructionsMarkdown);
      setIsLoading(false);
    };

    load().catch((err: Error) => {
      if (isActive) {
        setLoadError(API.getFriendlyMessage(err));
        setIsLoading(false);
      }
    });

    return () => {
      isActive = false;
    };
  }, []);

  if (isLoading) {
    return <PageSkeleton />;
  }

  if (loadError) {
    return <Alert type={AlertType.DANGER} title={loadError} />;
  }

  const canEdit: boolean = answer.canEditConfig;
  const config: MemberOnboardingConfig = answer.config;

  const isPhoneInheritedRequired: boolean =
    answer.isRequirePhoneForOnCallOn &&
    answer.effectivePhoneStepMode === MemberOnboardingStepMode.Required &&
    config.phoneStepMode !== MemberOnboardingStepMode.Required;

  const applySavedConfig: (
    nextConfig: MemberOnboardingConfig,
    explicitPhoneUpdate?: boolean,
  ) => void = (
    nextConfig: MemberOnboardingConfig,
    explicitPhoneUpdate?: boolean,
  ): void => {
    setAnswer((previous: MemberOnboardingAnswer): MemberOnboardingAnswer => {
      return {
        ...previous,
        config: nextConfig,
        effectivePhoneStepMode: explicitPhoneUpdate
          ? nextConfig.phoneStepMode
          : previous.isRequirePhoneForOnCallOn &&
              previous.effectivePhoneStepMode ===
                MemberOnboardingStepMode.Required &&
              previous.config.phoneStepMode !==
                MemberOnboardingStepMode.Required
            ? MemberOnboardingStepMode.Required
            : nextConfig.phoneStepMode,
      };
    });
  };

  const handleToggleAuto: (nextValue: boolean) => Promise<void> = async (
    nextValue: boolean,
  ): Promise<void> => {
    if (!canEdit || isSavingAuto) {
      return;
    }

    setAutoError("");
    setAutoSaved(false);
    setIsSavingAuto(true);

    try {
      const updated: MemberOnboardingConfig =
        await MemberOnboardingApi.updateConfig({
          openForNewMembersOnJoin: nextValue,
        });
      applySavedConfig(updated);
      setAutoSaved(true);
    } catch (err) {
      setAutoError(API.getFriendlyMessage(err));
    } finally {
      setIsSavingAuto(false);
    }
  };

  const handleStepModeChange: (
    stepKey: MemberOnboardingStepKey,
    value: DropdownValue | Array<DropdownValue> | null,
  ) => Promise<void> = async (
    stepKey: MemberOnboardingStepKey,
    value: DropdownValue | Array<DropdownValue> | null,
  ): Promise<void> => {
    if (!canEdit || typeof value !== "string") {
      return;
    }

    const mode: MemberOnboardingStepMode = value as MemberOnboardingStepMode;
    setStepsError("");
    setStepSaved(null);

    if (
      stepKey === MemberOnboardingStepKey.CustomInstructions &&
      mode !== MemberOnboardingStepMode.Off &&
      config.customInstructionsMarkdown.trim().length === 0
    ) {
      setStepsError(
        translator.translateText(
          MEMBER_ONBOARDING_SETTINGS_COPY.customStepNeedsText,
        ) || MEMBER_ONBOARDING_SETTINGS_COPY.customStepNeedsText,
      );
      return;
    }

    const update: MemberOnboardingConfigUpdate = {};

    if (stepKey === MemberOnboardingStepKey.Phone) {
      update.phoneStepMode = mode;
    } else if (stepKey === MemberOnboardingStepKey.Workspace) {
      update.workspaceStepMode = mode;
    } else if (stepKey === MemberOnboardingStepKey.TestPage) {
      update.testPageStepMode = mode;
    } else {
      update.customInstructionsStepMode = mode;
    }

    setSavingStep(stepKey);

    try {
      const updated: MemberOnboardingConfig =
        await MemberOnboardingApi.updateConfig(update);
      applySavedConfig(updated, stepKey === MemberOnboardingStepKey.Phone);
      setStepSaved(stepKey);
    } catch (err) {
      setStepsError(API.getFriendlyMessage(err));
    } finally {
      setSavingStep(null);
    }
  };

  const titleProblem: string | null =
    getCustomInstructionsTitleProblem(titleDraft);
  const markdownProblem: string | null =
    getCustomInstructionsMarkdownProblem(markdownDraft);
  const isInstructionsDirty: boolean =
    titleDraft.trim() !== config.customInstructionsTitle ||
    markdownDraft.trim() !== config.customInstructionsMarkdown;

  const handleSaveInstructions: () => Promise<void> =
    async (): Promise<void> => {
      if (!canEdit || isSavingInstructions) {
        return;
      }

      if (titleProblem) {
        setInstructionsError(titleProblem);
        return;
      }

      if (markdownProblem) {
        setInstructionsError(markdownProblem);
        return;
      }

      const trimmedMarkdown: string = markdownDraft.trim();
      const shouldAutoEnable: boolean =
        trimmedMarkdown.length > 0 &&
        config.customInstructionsMarkdown.length === 0 &&
        config.customInstructionsStepMode === MemberOnboardingStepMode.Off;

      const nextCustomMode: MemberOnboardingStepMode =
        trimmedMarkdown.length === 0
          ? MemberOnboardingStepMode.Off
          : shouldAutoEnable
            ? MemberOnboardingStepMode.Optional
            : config.customInstructionsStepMode;

      setInstructionsError("");
      setIsSavingInstructions(true);

      try {
        const updated: MemberOnboardingConfig =
          await MemberOnboardingApi.updateConfig({
            customInstructionsTitle: titleDraft.trim(),
            customInstructionsMarkdown: trimmedMarkdown,
            customInstructionsStepMode: nextCustomMode,
          });

        applySavedConfig(updated);
        setTitleDraft(updated.customInstructionsTitle);
        setMarkdownDraft(updated.customInstructionsMarkdown);

        Toast.success(
          translator.translateText(
            shouldAutoEnable
              ? MEMBER_ONBOARDING_SETTINGS_COPY.instructionsSavedAndEnabledToast
              : MEMBER_ONBOARDING_SETTINGS_COPY.instructionsSavedToast,
          ) || MEMBER_ONBOARDING_SETTINGS_COPY.instructionsSavedToast,
        );
      } catch (err) {
        setInstructionsError(API.getFriendlyMessage(err));
      } finally {
        setIsSavingInstructions(false);
      }
    };

  const handleClearInstructions: () => Promise<void> =
    async (): Promise<void> => {
      if (!canEdit || isSavingInstructions) {
        return;
      }

      setInstructionsError("");
      setIsSavingInstructions(true);

      try {
        const updated: MemberOnboardingConfig =
          await MemberOnboardingApi.updateConfig({
            customInstructionsTitle: "",
            customInstructionsMarkdown: "",
            customInstructionsStepMode: MemberOnboardingStepMode.Off,
          });
        applySavedConfig(updated);
        setTitleDraft("");
        setMarkdownDraft("");
        Toast.success(
          translator.translateText(
            MEMBER_ONBOARDING_SETTINGS_COPY.instructionsClearedToast,
          ) || MEMBER_ONBOARDING_SETTINGS_COPY.instructionsClearedToast,
        );
      } catch (err) {
        setInstructionsError(API.getFriendlyMessage(err));
      } finally {
        setIsSavingInstructions(false);
      }
    };

  interface StepRow {
    key: MemberOnboardingStepKey;
    title: string;
    description: string;
    mode: MemberOnboardingStepMode;
    note?: string | undefined;
  }

  const stepRows: Array<StepRow> = [
    {
      key: MemberOnboardingStepKey.Phone,
      title: MEMBER_ONBOARDING_SETTINGS_COPY.phoneStepTitle,
      description: MEMBER_ONBOARDING_SETTINGS_COPY.phoneStepDescription,
      mode: answer.effectivePhoneStepMode,
      note: isPhoneInheritedRequired
        ? MEMBER_ONBOARDING_SETTINGS_COPY.phoneInheritedNote
        : undefined,
    },
    {
      key: MemberOnboardingStepKey.Workspace,
      title: MEMBER_ONBOARDING_SETTINGS_COPY.workspaceStepTitle,
      description: MEMBER_ONBOARDING_SETTINGS_COPY.workspaceStepDescription,
      mode: config.workspaceStepMode,
    },
    {
      key: MemberOnboardingStepKey.TestPage,
      title: MEMBER_ONBOARDING_SETTINGS_COPY.testPageStepTitle,
      description: MEMBER_ONBOARDING_SETTINGS_COPY.testPageStepDescription,
      mode: config.testPageStepMode,
    },
    {
      key: MemberOnboardingStepKey.CustomInstructions,
      title: MEMBER_ONBOARDING_SETTINGS_COPY.customStepTitle,
      description: MEMBER_ONBOARDING_SETTINGS_COPY.customStepDescription,
      mode: config.customInstructionsStepMode,
      note:
        config.customInstructionsMarkdown.trim().length === 0
          ? MEMBER_ONBOARDING_SETTINGS_COPY.customStepNeedsText
          : undefined,
    },
  ];

  return (
    <div className="space-y-6" data-testid="member-onboarding-settings">
      {!canEdit ? (
        <Alert
          type={AlertType.INFO}
          title={MEMBER_ONBOARDING_SETTINGS_COPY.readOnlyNotice}
          dataTestId="member-onboarding-settings-readonly"
        />
      ) : (
        <></>
      )}

      <Card
        title="Automatic Member Onboarding"
        description={MEMBER_ONBOARDING_SETTINGS_COPY.autoCardDescription}
        rightElement={
          <Button
            title={MEMBER_ONBOARDING_SETTINGS_COPY.previewButton}
            icon={IconProp.RocketLaunch}
            buttonStyle={ButtonStyleType.NORMAL}
            buttonSize={ButtonSize.Small}
            dataTestId="member-onboarding-preview-button"
            onClick={() => {
              Navigation.navigate(
                RouteUtil.populateRouteParams(
                  RouteMap[PageMap.USER_SETTINGS_ONBOARDING] as Route,
                ),
              );
            }}
          />
        }
      >
        <div className="space-y-3">
          <div className="flex flex-wrap items-center justify-between gap-3">
            <Toggle
              title={MEMBER_ONBOARDING_SETTINGS_COPY.autoToggleTitle}
              description={
                MEMBER_ONBOARDING_SETTINGS_COPY.autoToggleDescription
              }
              value={config.openForNewMembersOnJoin}
              disabled={!canEdit || isSavingAuto}
              dataTestId="member-onboarding-auto-toggle"
              onChange={(value: boolean) => {
                void handleToggleAuto(value);
              }}
            />
            {autoSaved ? (
              <Pill
                text={MEMBER_ONBOARDING_SETTINGS_COPY.savedBadge}
                tone={PillTone.Success}
                size={PillSize.Small}
                isDotHidden={true}
                dataTestId="member-onboarding-auto-saved"
              />
            ) : (
              <></>
            )}
          </div>
          {autoError ? (
            <p
              role="alert"
              className="text-sm text-red-600"
              data-testid="member-onboarding-auto-error"
            >
              <ErrorInSentence message={autoError} showWhereToLook={true} />
            </p>
          ) : (
            <></>
          )}
        </div>
      </Card>

      <Card
        title="Onboarding Steps"
        description={MEMBER_ONBOARDING_SETTINGS_COPY.stepsCardDescription}
      >
        <div className="space-y-4">
          {stepsError ? (
            <Alert
              type={AlertType.DANGER}
              title={stepsError}
              dataTestId="member-onboarding-steps-error"
            />
          ) : (
            <></>
          )}
          <div className="divide-y divide-gray-100">
            {stepRows.map((row: StepRow): ReactElement => {
              return (
                <div
                  key={row.key}
                  data-testid={`member-onboarding-step-row-${row.key}`}
                  className="flex flex-col gap-3 py-4 first:pt-0 last:pb-0 sm:flex-row sm:items-start sm:justify-between"
                >
                  <div className="min-w-0 flex-1">
                    <div className="flex flex-wrap items-center gap-2">
                      <p className="text-sm font-medium text-gray-900">
                        {translator.translateText(row.title)}
                      </p>
                      {stepSaved === row.key ? (
                        <Pill
                          text={MEMBER_ONBOARDING_SETTINGS_COPY.savedBadge}
                          tone={PillTone.Success}
                          size={PillSize.Small}
                          isDotHidden={true}
                          dataTestId={`member-onboarding-step-saved-${row.key}`}
                        />
                      ) : (
                        <></>
                      )}
                    </div>
                    <p className="mt-0.5 text-sm text-gray-500">
                      {translator.translateText(row.description)}
                    </p>
                    {row.note ? (
                      <p className="mt-1 text-xs text-gray-500">
                        {translator.translateText(row.note)}
                      </p>
                    ) : (
                      <></>
                    )}
                  </div>
                  <div className="w-full flex-none sm:w-44">
                    <Dropdown
                      options={modeOptions}
                      value={optionForMode(row.mode)}
                      isClearable={false}
                      disabled={!canEdit || savingStep === row.key}
                      ariaLabel={row.title}
                      dataTestId={`member-onboarding-mode-${row.key}`}
                      onChange={(
                        value: DropdownValue | Array<DropdownValue> | null,
                      ) => {
                        void handleStepModeChange(row.key, value);
                      }}
                    />
                  </div>
                </div>
              );
            })}
          </div>
        </div>
      </Card>

      <Card
        title="Team Welcome Instructions"
        description={
          MEMBER_ONBOARDING_SETTINGS_COPY.instructionsCardDescription
        }
      >
        <div className="space-y-4">
          <div className="space-y-1.5">
            <label
              htmlFor="member-onboarding-instructions-title"
              className="block text-sm font-medium text-gray-700"
            >
              {translator.translateText(
                MEMBER_ONBOARDING_SETTINGS_COPY.instructionsTitleLabel,
              )}
            </label>
            <Input
              id="member-onboarding-instructions-title"
              value={titleDraft}
              placeholder={
                MEMBER_ONBOARDING_SETTINGS_COPY.instructionsTitlePlaceholder
              }
              maxLength={MEMBER_ONBOARDING_TITLE_MAX_LENGTH}
              readOnly={!canEdit}
              error={titleProblem || undefined}
              dataTestId="member-onboarding-instructions-title"
              onChange={(value: string) => {
                setTitleDraft(value);
                setInstructionsError("");
              }}
            />
          </div>

          <div className="space-y-1.5">
            <label
              htmlFor="member-onboarding-instructions-markdown"
              className="block text-sm font-medium text-gray-700"
            >
              {translator.translateText(
                MEMBER_ONBOARDING_SETTINGS_COPY.instructionsMarkdownLabel,
              )}
            </label>
            {canEdit ? (
              <TextArea
                id="member-onboarding-instructions-markdown"
                value={markdownDraft}
                placeholder={
                  MEMBER_ONBOARDING_SETTINGS_COPY.instructionsMarkdownPlaceholder
                }
                autoGrow={true}
                rows={6}
                error={markdownProblem || undefined}
                dataTestId="member-onboarding-instructions-markdown"
                onChange={(value: string) => {
                  setMarkdownDraft(value);
                  setInstructionsError("");
                }}
              />
            ) : (
              <div className="rounded-lg border border-gray-200 bg-gray-50 p-3 text-sm text-gray-700">
                {markdownDraft ? (
                  <MarkdownViewer text={markdownDraft} />
                ) : (
                  <p className="text-gray-500">
                    {translator.translateText(
                      MEMBER_ONBOARDING_SETTINGS_COPY.customStepNeedsText,
                    )}
                  </p>
                )}
              </div>
            )}
            <div className="flex flex-wrap items-center justify-between gap-2 text-xs text-gray-500">
              <span>
                {translator.translateText(
                  MEMBER_ONBOARDING_SETTINGS_COPY.instructionsMarkdownHelp,
                )}
              </span>
              <span>
                {formatReaderNumber(markdownDraft.length)} /{" "}
                {formatReaderNumber(MEMBER_ONBOARDING_INSTRUCTIONS_MAX_LENGTH)}
              </span>
            </div>
          </div>

          {canEdit && markdownDraft.trim().length > 0 && !markdownProblem ? (
            <div
              className="rounded-xl border border-gray-200 bg-gray-50/50 p-4"
              data-testid="member-onboarding-instructions-preview"
            >
              <p className="mb-2 text-xs font-semibold uppercase tracking-wide text-gray-500">
                {translator.translateText(
                  MEMBER_ONBOARDING_SETTINGS_COPY.instructionsPreviewLabel,
                )}
              </p>
              <MarkdownViewer text={markdownDraft} />
            </div>
          ) : (
            <></>
          )}

          {instructionsError ? (
            <p
              role="alert"
              className="text-sm text-red-600"
              data-testid="member-onboarding-instructions-error"
            >
              <ErrorInSentence
                message={instructionsError}
                showWhereToLook={true}
              />
            </p>
          ) : (
            <></>
          )}

          {canEdit ? (
            <div className="flex flex-wrap items-center gap-3">
              <Button
                title={MEMBER_ONBOARDING_SETTINGS_COPY.saveInstructionsButton}
                buttonStyle={ButtonStyleType.PRIMARY}
                isLoading={isSavingInstructions}
                disabled={
                  !isInstructionsDirty ||
                  Boolean(titleProblem) ||
                  Boolean(markdownProblem)
                }
                dataTestId="member-onboarding-save-instructions"
                onClick={() => {
                  void handleSaveInstructions();
                }}
              />
              {config.customInstructionsMarkdown.length > 0 ? (
                <Button
                  title={
                    MEMBER_ONBOARDING_SETTINGS_COPY.clearInstructionsButton
                  }
                  buttonStyle={ButtonStyleType.SECONDARY_LINK}
                  disabled={isSavingInstructions}
                  dataTestId="member-onboarding-clear-instructions"
                  onClick={() => {
                    void handleClearInstructions();
                  }}
                />
              ) : (
                <></>
              )}
            </div>
          ) : (
            <></>
          )}
        </div>
      </Card>
    </div>
  );
};

export default MemberOnboardingSettings;
