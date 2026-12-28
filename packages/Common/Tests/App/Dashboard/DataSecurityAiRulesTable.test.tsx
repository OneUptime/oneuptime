import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { cleanup, render, waitFor } from "@testing-library/react";
import * as React from "react";

/*
 * The AI rules of Data Security and of savings: what their forms ask for the
 * work a rule has done. Only the props the tables hand to ModelTable are
 * under test, so the table is captured instead of rendered.
 */
const mockCapturedTableProps: Array<Record<string, unknown>> = [];

jest.mock("../../../UI/Components/ModelTable/ModelTable", () => {
  return {
    __esModule: true,
    default: (props: Record<string, unknown>): null => {
      mockCapturedTableProps.push(props);
      return null;
    },
  };
});

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (value: string): string => {
          return value;
        },
      };
    },
  };
});

import { AI_RULE_AI_CONTEXT_FIELD_COPY } from "../../../../App/FeatureSet/Dashboard/src/Components/AISettings/AiContextCopy";
import CloudSavingsAiRulesTable from "../../../../App/FeatureSet/Dashboard/src/Components/Cloud/Savings/CloudSavingsAiRulesTable";
import DataSecurityAiRulesTable from "../../../../App/FeatureSet/Dashboard/src/Components/DataSecurity/DataSecurityAiRulesTable";
import {
  mockRuleLlmProviders,
  projectProvidersAnswer,
} from "./RuleLlmProviderFixtures";
import AutoRemediationRule from "../../../Models/DatabaseModels/AutoRemediationRule";
import FormFieldSchemaType from "../../../UI/Components/Forms/Types/FormFieldSchemaType";
import FormValues from "../../../UI/Components/Forms/Types/FormValues";
import PermissionGate from "../../../UI/Utils/PermissionGate";

type Values = FormValues<AutoRemediationRule>;

interface CapturedField {
  field?: Record<string, unknown>;
  description?: string;
  stepId?: string;
  fieldType?: FormFieldSchemaType;
  showIf?: (values: Values) => boolean;
  collapsibleSection?: {
    getSummary?: (values: Values) => Array<string> | undefined;
  };
  customValidation?: (values: Values) => string | null;
}

// The fields of the form the table drawn last asks.
function fieldsAsked(): Array<CapturedField> {
  const props: Record<string, unknown> | undefined =
    mockCapturedTableProps[mockCapturedTableProps.length - 1];

  return (props?.["formFields"] || []) as Array<CapturedField>;
}

function keyOf(field: CapturedField): string {
  return Object.keys(field.field || {})[0] || "";
}

function fieldNamed(key: string): CapturedField {
  const found: CapturedField | undefined = fieldsAsked().find(
    (field: CapturedField): boolean => {
      return keyOf(field) === key;
    },
  );

  if (!found) {
    throw new Error(`No ${key} field`);
  }

  return found;
}

beforeEach(() => {
  mockCapturedTableProps.length = 0;
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("the Data Security AI rules table", () => {
  test("asks which LLM provider the rule's work uses and for notes about its issues, under More fields", () => {
    mockRuleLlmProviders();
    render(<DataSecurityAiRulesTable />);

    const folded: Array<Array<string>> = fieldsAsked()
      .filter((field: CapturedField): boolean => {
        return Boolean(field.collapsibleSection);
      })
      .map((field: CapturedField): Array<string> => {
        return [field.stepId || "", keyOf(field)];
      });

    expect(folded).toEqual([
      ["work", "llmProviderId"],
      ["work", "aiContext"],
      ["name", "description"],
    ]);

    const notes: CapturedField = fieldNamed("aiContext");

    expect(notes.description).toBe(AI_RULE_AI_CONTEXT_FIELD_COPY.description);
    expect(notes.fieldType).toBe(FormFieldSchemaType.Markdown);
    // Whatever work the rule turns on, a model is asked for it.
    expect(notes.showIf).toBeUndefined();
    expect(fieldNamed("llmProviderId").showIf).toBeUndefined();
    expect(
      notes.customValidation!({ aiContext: "a".repeat(5001) } as Values),
    ).toBe("Use 5,000 characters or fewer.");
  });

  test("folded, the section says which provider a rule that picks none uses", async () => {
    mockRuleLlmProviders(projectProvidersAnswer());
    render(<DataSecurityAiRulesTable />);

    await waitFor(() => {
      expect(
        fieldNamed("llmProviderId").collapsibleSection?.getSummary?.(
          {} as Values,
        ),
      ).toEqual([expect.stringContaining("Azure GPT-4o")]);
    });
  });

  test("is not drawn for who may not read AI rules, nor are the providers read for them", () => {
    const post: ReturnType<typeof mockRuleLlmProviders> =
      mockRuleLlmProviders();
    jest.spyOn(PermissionGate, "check").mockReturnValue({
      isAllowed: false,
      disabledReason: "You need the Read AI Rule permission.",
    });
    render(<DataSecurityAiRulesTable />);

    expect(mockCapturedTableProps).toEqual([]);
    expect(post).not.toHaveBeenCalled();
  });
});

describe("the savings AI rules table", () => {
  test("asks for no notes: OneUptime AI asks no model about a saving, and the server refuses them", () => {
    render(<CloudSavingsAiRulesTable />);

    const keys: Array<string> = fieldsAsked().map(keyOf);

    expect(keys).toContain("cloudSavingAutonomy");
    expect(keys).not.toContain("aiContext");
    expect(keys).not.toContain("llmProviderId");
  });
});
