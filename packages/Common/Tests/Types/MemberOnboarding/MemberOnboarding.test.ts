import {
  DEFAULT_CUSTOM_INSTRUCTIONS_TITLE,
  MEMBER_ONBOARDING_INSTRUCTIONS_MAX_LENGTH,
  MEMBER_ONBOARDING_TITLE_MAX_LENGTH,
  MemberOnboardingAnswer,
  MemberOnboardingConfig,
  MemberOnboardingProblems,
  MemberOnboardingStepMode,
  applyMemberOnboardingConfigUpdate,
  getCustomInstructionsMarkdownProblem,
  getCustomInstructionsTitleProblem,
  getDefaultMemberOnboardingConfig,
  getEffectivePhoneStepMode,
  getEmptyMemberOnboardingUserState,
  hasAnyEnabledOnboardingStep,
  parseMemberOnboardingAnswer,
  parseMemberOnboardingConfig,
  parseMemberOnboardingUserState,
  shouldAutoOpenMemberOnboarding,
  toMemberOnboardingAnswerJSON,
} from "../../../Types/MemberOnboarding/MemberOnboarding";
import { describe, expect, test } from "@jest/globals";

describe("MemberOnboarding types and validation", () => {
  const NOW: Date = new Date("2026-12-01T12:00:00.000Z");
  const LATER: Date = new Date("2026-12-02T12:00:00.000Z");

  describe("defaults and lenient parsing", () => {
    test("defaults are safe and non-intrusive for existing projects", () => {
      const defaults: MemberOnboardingConfig =
        getDefaultMemberOnboardingConfig();

      expect(defaults).toEqual({
        openForNewMembersOnJoin: false,
        enabledAt: null,
        phoneStepMode: MemberOnboardingStepMode.Optional,
        workspaceStepMode: MemberOnboardingStepMode.Optional,
        testPageStepMode: MemberOnboardingStepMode.Optional,
        customInstructionsStepMode: MemberOnboardingStepMode.Off,
        customInstructionsTitle: "",
        customInstructionsMarkdown: "",
      });
    });

    test("malformed stored JSON falls back to defaults", () => {
      expect(parseMemberOnboardingConfig(null)).toEqual(
        getDefaultMemberOnboardingConfig(),
      );
      expect(parseMemberOnboardingConfig("bad")).toEqual(
        getDefaultMemberOnboardingConfig(),
      );
      expect(parseMemberOnboardingConfig([])).toEqual(
        getDefaultMemberOnboardingConfig(),
      );
    });

    test("unsafe stored HTML or javascript links are dropped on read and force custom step off", () => {
      const parsed: MemberOnboardingConfig = parseMemberOnboardingConfig({
        openForNewMembersOnJoin: true,
        enabledAt: NOW.toISOString(),
        phoneStepMode: "required",
        workspaceStepMode: "bogus",
        testPageStepMode: "off",
        customInstructionsStepMode: "required",
        customInstructionsTitle: "<script>alert(1)</script>",
        customInstructionsMarkdown: "Click [here](javascript:alert(1))",
      });

      expect(parsed.openForNewMembersOnJoin).toBe(true);
      expect(parsed.enabledAt).toBe(NOW.toISOString());
      expect(parsed.phoneStepMode).toBe(MemberOnboardingStepMode.Required);
      expect(parsed.workspaceStepMode).toBe(MemberOnboardingStepMode.Optional);
      expect(parsed.testPageStepMode).toBe(MemberOnboardingStepMode.Off);
      expect(parsed.customInstructionsTitle).toBe("");
      expect(parsed.customInstructionsMarkdown).toBe("");
      expect(parsed.customInstructionsStepMode).toBe(
        MemberOnboardingStepMode.Off,
      );
    });

    test("parses valid custom instructions and user state cleanly", () => {
      const parsed: MemberOnboardingConfig = parseMemberOnboardingConfig({
        openForNewMembersOnJoin: true,
        enabledAt: NOW.toISOString(),
        customInstructionsStepMode: "optional",
        customInstructionsTitle: "  On-Call Handbook  ",
        customInstructionsMarkdown:
          "Read [Runbook](https://docs.example.com/oncall)\r\nEmail <mailto:oncall@example.com>",
      });

      expect(parsed.customInstructionsTitle).toBe("On-Call Handbook");
      expect(parsed.customInstructionsMarkdown).toBe(
        "Read [Runbook](https://docs.example.com/oncall)\nEmail <mailto:oncall@example.com>",
      );
      expect(parsed.customInstructionsStepMode).toBe(
        MemberOnboardingStepMode.Optional,
      );

      expect(
        parseMemberOnboardingUserState({
          completedAt: NOW.toISOString(),
          deferredAt: null,
        }),
      ).toEqual({
        completedAt: NOW.toISOString(),
        deferredAt: null,
      });
      expect(parseMemberOnboardingUserState("invalid")).toEqual(
        getEmptyMemberOnboardingUserState(),
      );
    });
  });

  describe("custom instructions security validation", () => {
    test("accepts plain Markdown with https, http, and mailto links and autolinks", () => {
      const validMarkdown: string = [
        "# Welcome to SRE",
        "",
        "- Read our [runbook](https://wiki.example.com/on-call)",
        "- Legacy tool: [internal](http://status.internal.local/health)",
        "- Contact [SRE lead](mailto:sre@example.com)",
        "- Direct links: <https://oneuptime.com> and <mailto:help@example.com>",
        "- Compare 2 < 5 and x > 0 in prose",
      ].join("\n");

      expect(getCustomInstructionsMarkdownProblem(validMarkdown)).toBeNull();
      expect(
        getCustomInstructionsTitleProblem(DEFAULT_CUSTOM_INSTRUCTIONS_TITLE),
      ).toBeNull();
    });

    test.each([
      "<script>alert(1)</script>",
      "<img src=x onerror=alert(1)>",
      "<iframe src='https://evil.example'></iframe>",
      "<a href='https://evil.example'>click</a>",
      "<!-- hidden html comment -->",
      "hello </div>",
    ])("rejects raw HTML tag in markdown: %s", (payload: string) => {
      expect(getCustomInstructionsMarkdownProblem(payload)).toBe(
        MemberOnboardingProblems.instructionsHtml,
      );
    });

    test.each([
      "[click](javascript:alert(1))",
      "[click](JAVASCRIPT:alert(1))",
      "[click](vbscript:msgbox(1))",
      "[click](data:text/html;base64,PHNjcmlwdD4=)",
      "[click](ftp://files.example.com/file)",
      "[click](/relative/path)",
      "[ref]: javascript:alert(1)",
    ])("rejects unsafe link scheme in markdown: %s", (payload: string) => {
      expect(getCustomInstructionsMarkdownProblem(payload)).toBe(
        MemberOnboardingProblems.instructionsUnsafeLink,
      );
    });

    test("rejects overly long title or markdown and control characters", () => {
      expect(
        getCustomInstructionsTitleProblem(
          "a".repeat(MEMBER_ONBOARDING_TITLE_MAX_LENGTH + 1),
        ),
      ).toBe(MemberOnboardingProblems.titleTooLong);
      expect(getCustomInstructionsTitleProblem("Bad <title>")).toBe(
        MemberOnboardingProblems.titleHtml,
      );
      expect(getCustomInstructionsTitleProblem("Line\nbreak")).toBe(
        MemberOnboardingProblems.titleControlCharacters,
      );

      expect(
        getCustomInstructionsMarkdownProblem(
          "a".repeat(MEMBER_ONBOARDING_INSTRUCTIONS_MAX_LENGTH + 1),
        ),
      ).toBe(MemberOnboardingProblems.instructionsTooLong);
      expect(getCustomInstructionsMarkdownProblem("Null\u0000byte")).toBe(
        MemberOnboardingProblems.instructionsControlCharacters,
      );
    });
  });

  describe("applyMemberOnboardingConfigUpdate", () => {
    test("sets enabledAt when turning auto-open on, preserves it on edits, and clears when turning off", () => {
      const first: { config: MemberOnboardingConfig } | { error: string } =
        applyMemberOnboardingConfigUpdate({
          current: getDefaultMemberOnboardingConfig(),
          body: { openForNewMembersOnJoin: true },
          now: NOW,
        });

      expect("config" in first).toBe(true);
      if (!("config" in first)) {
        return;
      }

      expect(first.config.openForNewMembersOnJoin).toBe(true);
      expect(first.config.enabledAt).toBe(NOW.toISOString());

      const second: { config: MemberOnboardingConfig } | { error: string } =
        applyMemberOnboardingConfigUpdate({
          current: first.config,
          body: { testPageStepMode: MemberOnboardingStepMode.Required },
          now: LATER,
        });

      expect("config" in second).toBe(true);
      if (!("config" in second)) {
        return;
      }

      expect(second.config.enabledAt).toBe(NOW.toISOString());
      expect(second.config.testPageStepMode).toBe(
        MemberOnboardingStepMode.Required,
      );

      const third: { config: MemberOnboardingConfig } | { error: string } =
        applyMemberOnboardingConfigUpdate({
          current: second.config,
          body: { openForNewMembersOnJoin: false },
          now: LATER,
        });

      expect("config" in third).toBe(true);
      if (!("config" in third)) {
        return;
      }

      expect(third.config.openForNewMembersOnJoin).toBe(false);
      expect(third.config.enabledAt).toBeNull();
    });

    test("refuses enabling custom instructions when markdown is empty", () => {
      const result: { config: MemberOnboardingConfig } | { error: string } =
        applyMemberOnboardingConfigUpdate({
          current: getDefaultMemberOnboardingConfig(),
          body: {
            customInstructionsStepMode: MemberOnboardingStepMode.Optional,
          },
          now: NOW,
        });

      expect(result).toEqual({
        error: MemberOnboardingProblems.instructionsMissingWhenEnabled,
      });
    });

    test("refuses invalid step modes and non-object bodies", () => {
      expect(
        applyMemberOnboardingConfigUpdate({
          current: getDefaultMemberOnboardingConfig(),
          body: null,
          now: NOW,
        }),
      ).toHaveProperty("error");

      expect(
        applyMemberOnboardingConfigUpdate({
          current: getDefaultMemberOnboardingConfig(),
          body: { phoneStepMode: "mandatory" },
          now: NOW,
        }),
      ).toEqual({ error: MemberOnboardingProblems.invalidStepMode });
    });
  });

  describe("effective phone step mode", () => {
    test("inherits Required from requirePhoneMethodForOnCall when phoneStepMode was not explicitly saved", () => {
      const config: MemberOnboardingConfig = getDefaultMemberOnboardingConfig();

      expect(
        getEffectivePhoneStepMode({
          rawConfig: null,
          config: config,
          isRequirePhoneForOnCallOn: true,
        }),
      ).toBe(MemberOnboardingStepMode.Required);

      expect(
        getEffectivePhoneStepMode({
          rawConfig: { openForNewMembersOnJoin: true },
          config: config,
          isRequirePhoneForOnCallOn: true,
        }),
      ).toBe(MemberOnboardingStepMode.Required);
    });

    test("respects explicit phoneStepMode even when requirePhoneMethodForOnCall is on", () => {
      const config: MemberOnboardingConfig = {
        ...getDefaultMemberOnboardingConfig(),
        phoneStepMode: MemberOnboardingStepMode.Optional,
      };

      expect(
        getEffectivePhoneStepMode({
          rawConfig: { phoneStepMode: "optional" },
          config: config,
          isRequirePhoneForOnCallOn: true,
        }),
      ).toBe(MemberOnboardingStepMode.Optional);
    });
  });

  describe("shouldAutoOpenMemberOnboarding", () => {
    const enabledConfig: MemberOnboardingConfig = {
      ...getDefaultMemberOnboardingConfig(),
      openForNewMembersOnJoin: true,
      enabledAt: NOW.toISOString(),
    };

    test("returns true for a newly joined member after enabledAt", () => {
      expect(
        shouldAutoOpenMemberOnboarding({
          config: enabledConfig,
          effectivePhoneStepMode: MemberOnboardingStepMode.Optional,
          userState: getEmptyMemberOnboardingUserState(),
          isProjectCreator: false,
          memberJoinedAt: LATER,
        }),
      ).toBe(true);
    });

    test("returns false when disabled, for project creator, for existing member, after completion or deferral, or when all steps are off", () => {
      // Disabled
      expect(
        shouldAutoOpenMemberOnboarding({
          config: getDefaultMemberOnboardingConfig(),
          effectivePhoneStepMode: MemberOnboardingStepMode.Optional,
          userState: getEmptyMemberOnboardingUserState(),
          isProjectCreator: false,
          memberJoinedAt: LATER,
        }),
      ).toBe(false);

      // Project creator
      expect(
        shouldAutoOpenMemberOnboarding({
          config: enabledConfig,
          effectivePhoneStepMode: MemberOnboardingStepMode.Optional,
          userState: getEmptyMemberOnboardingUserState(),
          isProjectCreator: true,
          memberJoinedAt: LATER,
        }),
      ).toBe(false);

      // Existing member who joined before enabledAt
      expect(
        shouldAutoOpenMemberOnboarding({
          config: enabledConfig,
          effectivePhoneStepMode: MemberOnboardingStepMode.Optional,
          userState: getEmptyMemberOnboardingUserState(),
          isProjectCreator: false,
          memberJoinedAt: new Date("2026-11-01T00:00:00.000Z"),
        }),
      ).toBe(false);

      // Completed
      expect(
        shouldAutoOpenMemberOnboarding({
          config: enabledConfig,
          effectivePhoneStepMode: MemberOnboardingStepMode.Optional,
          userState: { completedAt: LATER.toISOString(), deferredAt: null },
          isProjectCreator: false,
          memberJoinedAt: LATER,
        }),
      ).toBe(false);

      // Deferred
      expect(
        shouldAutoOpenMemberOnboarding({
          config: enabledConfig,
          effectivePhoneStepMode: MemberOnboardingStepMode.Optional,
          userState: { completedAt: null, deferredAt: LATER.toISOString() },
          isProjectCreator: false,
          memberJoinedAt: LATER,
        }),
      ).toBe(false);

      // All steps off
      const allOff: MemberOnboardingConfig = {
        ...enabledConfig,
        phoneStepMode: MemberOnboardingStepMode.Off,
        workspaceStepMode: MemberOnboardingStepMode.Off,
        testPageStepMode: MemberOnboardingStepMode.Off,
        customInstructionsStepMode: MemberOnboardingStepMode.Off,
      };
      expect(
        hasAnyEnabledOnboardingStep({
          config: allOff,
          effectivePhoneStepMode: MemberOnboardingStepMode.Off,
        }),
      ).toBe(false);
      expect(
        shouldAutoOpenMemberOnboarding({
          config: allOff,
          effectivePhoneStepMode: MemberOnboardingStepMode.Off,
          userState: getEmptyMemberOnboardingUserState(),
          isProjectCreator: false,
          memberJoinedAt: LATER,
        }),
      ).toBe(false);
    });
  });

  describe("answer JSON round-trip", () => {
    test("serializes and parses MemberOnboardingAnswer faithfully", () => {
      const answer: MemberOnboardingAnswer = {
        config: {
          ...getDefaultMemberOnboardingConfig(),
          openForNewMembersOnJoin: true,
          enabledAt: NOW.toISOString(),
          phoneStepMode: MemberOnboardingStepMode.Required,
          customInstructionsStepMode: MemberOnboardingStepMode.Optional,
          customInstructionsTitle: "Team Rules",
          customInstructionsMarkdown: "Check [wiki](https://wiki.example.com)",
        },
        effectivePhoneStepMode: MemberOnboardingStepMode.Required,
        isRequirePhoneForOnCallOn: true,
        userState: {
          completedAt: LATER.toISOString(),
          deferredAt: null,
        },
        shouldAutoOpen: false,
        canEditConfig: true,
      };

      expect(
        parseMemberOnboardingAnswer(toMemberOnboardingAnswerJSON(answer)),
      ).toEqual(answer);
      expect(parseMemberOnboardingAnswer(null)).toBeNull();
    });
  });
});
