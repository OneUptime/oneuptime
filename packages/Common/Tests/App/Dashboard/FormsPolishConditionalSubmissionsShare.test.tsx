import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock, SpyInstance } from "jest-mock";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import React, { useState } from "react";
import { MemoryRouter } from "react-router-dom";
import FormBuilder from "../../../../App/FeatureSet/Dashboard/src/Components/FormBuilder/Builder/FormBuilder";
import FormPreviewModal from "../../../../App/FeatureSet/Dashboard/src/Components/FormBuilder/Builder/FormPreviewModal";
import QuestionCard, {
  getExpectedAnswerControl,
  getVisibilityConditionSummary,
} from "../../../../App/FeatureSet/Dashboard/src/Components/FormBuilder/Builder/QuestionCard";
import * as FormBuilderData from "../../../../App/FeatureSet/Dashboard/src/Components/FormBuilder/FormBuilderData";
import FormShareEmbedSection, {
  buildFormEmbedSnippet,
  decodeSvgFromDataUrl,
  normalizeEmbedHeight,
} from "../../../../App/FeatureSet/Dashboard/src/Components/FormBuilder/FormShareEmbedSection";
import {
  buildFormSubmissionsAnswersCsv,
  formatFormSubmissionAnswersForCopy,
} from "../../../../App/FeatureSet/Dashboard/src/Components/FormBuilder/Submissions/FormSubmissionPresentation";
import FormSubmissionsTable, {
  FormSubmissionAnswersModal,
} from "../../../../App/FeatureSet/Dashboard/src/Components/FormBuilder/Submissions/FormSubmissionsTable";
import Form from "../../../Models/DatabaseModels/Form";
import FormSubmission from "../../../Models/DatabaseModels/FormSubmission";
import Incident from "../../../Models/DatabaseModels/Incident";
import CustomFieldType from "../../../Types/CustomField/CustomFieldType";
import Email from "../../../Types/Email";
import {
  FormField,
  FormFieldSource,
  FormFieldVisibilityOperator,
  isFormFieldVisible,
} from "../../../Types/Form/FormField";
import { FormRecordOption } from "../../../Types/Form/FormPublic";
import { FormTargetOptionsSource } from "../../../Types/Form/FormTargetCatalog";
import FormTargetType from "../../../Types/Form/FormTargetType";
import { JSONArray, JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import { createTranslator, Translator } from "../../../Types/Translator";
import { DropdownOption } from "../../../UI/Components/Dropdown/Dropdown";
import * as QRCodeLoader from "../../../UI/Components/QR/QRCodeLoader";
import TableColumnsToCsv from "../../../UI/Utils/TableColumnsToCsv";
import Toast, { ToastOptions } from "../../../UI/Utils/Toast";
import Clipboard from "../../../UI/Utils/Clipboard";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import PermissionUtil from "../../../UI/Utils/Permission";
import { goTo, PROJECT_ID } from "./SideMenuHarness";

const SEVERITY_CRITICAL_ID: string = "11111111-0000-4000-8000-000000000001";
const SEVERITY_MAJOR_ID: string = "11111111-0000-4000-8000-000000000002";
const FORM_ID: string = "22222222-0000-4000-8000-000000000001";
const INCIDENT_ID: string = "33333333-0000-4000-8000-000000000001";

const RECORD_OPTIONS: Partial<
  Record<FormTargetOptionsSource, Array<FormRecordOption>>
> = {
  [FormTargetOptionsSource.IncidentSeverity]: [
    { id: SEVERITY_CRITICAL_ID, name: "Critical" },
    { id: SEVERITY_MAJOR_ID, name: "Major" },
  ],
};

function makeSeverityField(): FormField {
  return {
    id: "q-severity",
    source: FormFieldSource.TargetField,
    targetField: "incidentSeverityId",
    label: "Incident Severity",
    isRequired: true,
  };
}

function makeDropdownField(): FormField {
  return {
    id: "q-service",
    source: FormFieldSource.Question,
    type: CustomFieldType.Dropdown,
    label: "Affected Service",
    dropdownOptions: "Checkout\nBilling\nSearch",
    isRequired: false,
  };
}

function makeBooleanField(): FormField {
  return {
    id: "q-customer-impact",
    source: FormFieldSource.Question,
    type: CustomFieldType.Boolean,
    label: "Customer facing?",
    isRequired: false,
  };
}

function makeShortTextField(): FormField {
  return {
    id: "q-summary",
    source: FormFieldSource.Question,
    type: CustomFieldType.Text,
    label: "Short Summary",
    isRequired: false,
  };
}

function makeDependentField(visibleWhen: FormField["visibleWhen"]): FormField {
  return {
    id: "q-followup",
    source: FormFieldSource.Question,
    type: CustomFieldType.LongText,
    label: "Escalation Details",
    isRequired: false,
    visibleWhen,
  };
}

function makeSubmission(options: {
  id: string;
  name?: string;
  email?: string;
  createdAt: Date;
  incidentNumber?: number;
  answers: Array<JSONObject>;
}): FormSubmission {
  const sub: FormSubmission = new FormSubmission();
  sub._id = options.id;
  if (options.name !== undefined) {
    sub.submitterName = options.name;
  }
  if (options.email !== undefined) {
    sub.submitterEmail = new Email(options.email);
  }
  sub.createdAt = options.createdAt;
  if (options.incidentNumber !== undefined) {
    const incident: Incident = new Incident();
    incident._id = INCIDENT_ID;
    incident.incidentNumber = options.incidentNumber;
    incident.incidentNumberWithPrefix = `INC-${options.incidentNumber}`;
    sub.incident = incident;
    sub.incidentId = new ObjectID(INCIDENT_ID);
  }
  sub.answers = options.answers as never;
  return sub;
}

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("QuestionCard adaptive Conditional Visibility picker & collapsed preview", () => {
  test("getExpectedAnswerControl adapts to TargetField record pickers, Dropdown options, Boolean checkboxes, and free text", () => {
    const translate: (text: string) => string = (text: string): string => {
      return text;
    };

    // TargetField record picker stores ObjectIDs with human-readable labels.
    const sevControl: ReturnType<typeof getExpectedAnswerControl> =
      getExpectedAnswerControl({
        controllingField: makeSeverityField(),
        targetType: FormTargetType.Incident,
        customFields: [],
        recordOptions: RECORD_OPTIONS,
        translate,
      });
    expect(sevControl.kind).toBe("dropdown");
    if (sevControl.kind === "dropdown") {
      expect(
        sevControl.options.map((o: DropdownOption) => {
          return { label: o.label, value: o.value };
        }),
      ).toEqual([
        { label: "Critical", value: SEVERITY_CRITICAL_ID },
        { label: "Major", value: SEVERITY_MAJOR_ID },
      ]);
    }

    // Dropdown custom question uses its defined options.
    const ddControl: ReturnType<typeof getExpectedAnswerControl> =
      getExpectedAnswerControl({
        controllingField: makeDropdownField(),
        targetType: FormTargetType.Incident,
        customFields: [],
        recordOptions: RECORD_OPTIONS,
        translate,
      });
    expect(ddControl.kind).toBe("dropdown");
    if (ddControl.kind === "dropdown") {
      expect(
        ddControl.options.map((o: DropdownOption) => {
          return o.value;
        }),
      ).toEqual(["Checkout", "Billing", "Search"]);
    }

    // Boolean question offers Checked (Yes) = "true" / Unchecked (No) = "false".
    const boolControl: ReturnType<typeof getExpectedAnswerControl> =
      getExpectedAnswerControl({
        controllingField: makeBooleanField(),
        targetType: FormTargetType.Incident,
        customFields: [],
        recordOptions: RECORD_OPTIONS,
        translate,
      });
    expect(boolControl.kind).toBe("dropdown");
    if (boolControl.kind === "dropdown") {
      expect(
        boolControl.options.map((o: DropdownOption) => {
          return { label: o.label, value: o.value };
        }),
      ).toEqual([
        { label: "Checked (Yes)", value: "true" },
        { label: "Unchecked (No)", value: "false" },
      ]);
    }

    // Short text falls back to free-text input.
    const textControl: ReturnType<typeof getExpectedAnswerControl> =
      getExpectedAnswerControl({
        controllingField: makeShortTextField(),
        targetType: FormTargetType.Incident,
        customFields: [],
        recordOptions: RECORD_OPTIONS,
        translate,
      });
    expect(textControl.kind).toBe("input");
  });

  test("collapsed conditional card shows human-readable rule preview & stored ObjectID matches isFormFieldVisible", () => {
    const translator: Translator = createTranslator(undefined, "en");
    const severityField: FormField = makeSeverityField();
    const serviceField: FormField = makeDropdownField();
    const boolField: FormField = makeBooleanField();
    const dependent: FormField = makeDependentField({
      fieldId: severityField.id,
      operator: FormFieldVisibilityOperator.Equals,
      value: SEVERITY_CRITICAL_ID,
    });

    const summary: string | null = getVisibilityConditionSummary({
      condition: dependent.visibleWhen!,
      allFields: [severityField, serviceField, boolField, dependent],
      targetType: FormTargetType.Incident,
      customFields: [],
      recordOptions: RECORD_OPTIONS,
      translator,
    });
    expect(summary).toBe("When Incident Severity = Critical");

    // Stored ObjectID reliably matches isFormFieldVisible against a submission answer.
    expect(
      isFormFieldVisible(dependent, {
        [severityField.id]: SEVERITY_CRITICAL_ID,
      }),
    ).toBe(true);
    expect(
      isFormFieldVisible(dependent, { [severityField.id]: SEVERITY_MAJOR_ID }),
    ).toBe(false);

    // Other operators render cleanly too.
    expect(
      getVisibilityConditionSummary({
        condition: {
          fieldId: serviceField.id,
          operator: FormFieldVisibilityOperator.NotEquals,
          value: "Billing",
        },
        allFields: [serviceField, dependent],
        targetType: FormTargetType.Incident,
        customFields: [],
        recordOptions: RECORD_OPTIONS,
        translator,
      }),
    ).toBe("When Affected Service ≠ Billing");

    expect(
      getVisibilityConditionSummary({
        condition: {
          fieldId: boolField.id,
          operator: FormFieldVisibilityOperator.IsNotEmpty,
        },
        allFields: [boolField, dependent],
        targetType: FormTargetType.Incident,
        customFields: [],
        recordOptions: RECORD_OPTIONS,
        translator,
      }),
    ).toBe("When Customer facing? is answered");

    // Render collapsed QuestionCard and verify the conditional pill renders the preview.
    render(
      <QuestionCard
        field={dependent}
        allFields={[severityField, dependent]}
        index={1}
        count={2}
        isSelected={false}
        isReadOnly={false}
        targetType={FormTargetType.Incident}
        customFields={[]}
        recordOptions={RECORD_OPTIONS}
        onSelect={() => {}}
        onDeselect={() => {}}
        onChange={() => {}}
        onMove={() => {}}
        onDuplicate={() => {}}
        onDelete={() => {}}
      />,
    );

    expect(
      screen.getByTestId(`form-question-conditional-badge-${dependent.id}`),
    ).toHaveTextContent("When Incident Severity = Critical");
  });

  test("selected QuestionCard renders adaptive Dropdown for TargetField record picker and stores ObjectID on pick", async () => {
    const severityField: FormField = makeSeverityField();
    const initialDependent: FormField = makeDependentField({
      fieldId: severityField.id,
      operator: FormFieldVisibilityOperator.Equals,
      value: "",
    });
    const updates: Array<Partial<FormField>> = [];

    const Harness: React.FC = () => {
      const [field, setField] = useState<FormField>(initialDependent);
      return (
        <QuestionCard
          field={field}
          allFields={[severityField, makeShortTextField(), field]}
          index={1}
          count={2}
          isSelected={true}
          isReadOnly={false}
          targetType={FormTargetType.Incident}
          customFields={[]}
          recordOptions={RECORD_OPTIONS}
          onSelect={() => {}}
          onDeselect={() => {}}
          onChange={(changes: Partial<FormField>) => {
            updates.push(changes);
            setField((prev: FormField) => {
              return { ...prev, ...changes };
            });
          }}
          onMove={() => {}}
          onDuplicate={() => {}}
          onDelete={() => {}}
        />
      );
    };

    render(<Harness />);

    // Adaptive Dropdown combobox is rendered for Incident Severity instead of raw text Input.
    const combo: HTMLElement = screen.getByRole("combobox", {
      name: "Expected answer",
    });
    fireEvent.mouseDown(combo);
    fireEvent.keyDown(combo, { key: "ArrowDown" });
    const option: HTMLElement = await screen.findByText("Critical");
    fireEvent.click(option);

    expect(updates[updates.length - 1]?.visibleWhen?.value).toBe(
      SEVERITY_CRITICAL_ID,
    );
  });
});

describe("FormSubmissionsTable Answers Modal, Stepping, Copy & CSV Export", () => {
  const submissions: Array<FormSubmission> = [
    makeSubmission({
      id: "sub-1",
      name: "Alice Ops",
      email: "alice@example.com",
      createdAt: new Date("2026-10-27T10:00:00.000Z"),
      incidentNumber: 42,
      answers: [
        {
          fieldId: "q-summary",
          label: "What is wrong?",
          value: "Checkout timeout",
          displayValue: "Checkout timeout",
        },
        {
          fieldId: "q-region",
          label: "Region",
          value: "us-east-1",
          displayValue: "us-east-1",
        },
      ],
    }),
    makeSubmission({
      id: "sub-2",
      name: "Bob SRE",
      email: "bob@example.com",
      createdAt: new Date("2026-10-27T11:30:00.000Z"),
      answers: [
        {
          fieldId: "q-summary",
          label: "What is wrong?",
          value: "=SUM(A1:A2)",
          displayValue: "=SUM(A1:A2)",
        },
        {
          fieldId: "q-extra",
          label: "Extra Notes",
          value: "Only on sub 2",
          displayValue: "Only on sub 2",
        },
      ],
    }),
  ];

  test("flattens dynamic question labels into CSV columns safely and formats copy text", () => {
    const translator: Translator = createTranslator(undefined, "en");

    const csv: string = buildFormSubmissionsAnswersCsv({
      submissions,
      translator,
    });
    const lines: Array<string> = csv.trim().split("\n");
    expect(lines).toHaveLength(3);
    expect(lines[0]).toContain("What is wrong?");
    expect(lines[0]).toContain("Region");
    expect(lines[0]).toContain("Extra Notes");
    expect(lines[1]).toContain("Alice Ops");
    expect(lines[1]).toContain("Checkout timeout");
    expect(lines[1]).toContain("INC-42");
    // Formula-injection guard prefixes leading "=" cell safely.
    expect(lines[2]).toContain("'=SUM(A1:A2)");
    expect(lines[2]).toContain("Only on sub 2");

    const copiedText: string = formatFormSubmissionAnswersForCopy({
      submission: submissions[0]!,
      translator,
    });
    expect(copiedText).toContain("Alice Ops");
    expect(copiedText).toContain("alice@example.com");
    expect(copiedText).toContain("INC-42");
    expect(copiedText).toContain("What is wrong?: Checkout timeout");
  });

  test("FormSubmissionAnswersModal shows metadata header, copies answers, and steps with buttons & arrow keys", async () => {
    const copySpy: SpyInstance<typeof Clipboard.copyToClipboard> = jest
      .spyOn(Clipboard, "copyToClipboard")
      .mockResolvedValue(true);

    goTo(`/dashboard/${PROJECT_ID}/forms/${FORM_ID}/submissions`);

    const ModalHarness: React.FC = () => {
      const [current, setCurrent] = useState<FormSubmission>(submissions[0]!);
      return (
        <MemoryRouter>
          <input data-testid="unrelated-input" />
          <FormSubmissionAnswersModal
            submission={current}
            submissions={submissions}
            onSelectSubmission={setCurrent}
            onClose={() => {}}
          />
        </MemoryRouter>
      );
    };

    render(<ModalHarness />);

    // Metadata header displays submitter, created link, and position.
    const meta: HTMLElement = screen.getByTestId("form-submission-metadata");
    expect(meta).toHaveTextContent("Alice Ops");
    expect(meta).toHaveTextContent("alice@example.com");
    const createdLink: HTMLElement = within(
      screen.getByTestId("form-submission-created-record"),
    ).getByRole("link");
    expect(createdLink).toHaveTextContent("Incident");
    expect(createdLink).toHaveTextContent("INC-42");
    expect(screen.getByTestId("form-submission-position")).toHaveTextContent(
      "1 of 2",
    );

    // Copy answers uses Clipboard.copyToClipboard.
    fireEvent.click(screen.getByTestId("form-submission-copy-answers"));
    await waitFor(() => {
      expect(copySpy).toHaveBeenCalledWith(
        expect.stringContaining("Checkout timeout"),
      );
    });

    // Previous is disabled on first submission; Next advances to second.
    expect(screen.getByTestId("form-submission-prev")).toBeDisabled();
    fireEvent.click(screen.getByTestId("form-submission-next"));
    expect(screen.getByTestId("form-submission-position")).toHaveTextContent(
      "2 of 2",
    );
    expect(screen.getByTestId("form-submission-metadata")).toHaveTextContent(
      "Bob SRE",
    );

    // ArrowLeft steps back to submission 1.
    fireEvent.keyDown(window, { key: "ArrowLeft" });
    expect(screen.getByTestId("form-submission-position")).toHaveTextContent(
      "1 of 2",
    );

    // ArrowRight inside an input is suppressed.
    const input: HTMLElement = screen.getByTestId("unrelated-input");
    fireEvent.keyDown(input, { key: "ArrowRight" });
    expect(screen.getByTestId("form-submission-position")).toHaveTextContent(
      "1 of 2",
    );

    // ArrowRight on window steps forward to submission 2.
    fireEvent.keyDown(window, { key: "ArrowRight" });
    expect(screen.getByTestId("form-submission-position")).toHaveTextContent(
      "2 of 2",
    );
  });

  test("per-form FormSubmissionsTable exposes Export Answers (CSV) and triggers CSV download", async () => {
    goTo(`/dashboard/${PROJECT_ID}/forms/${FORM_ID}/submissions`);

    jest
      .spyOn(PermissionUtil, "getAllPermissions")
      .mockReturnValue([
        Permission.ProjectOwner,
        Permission.ReadFormSubmission,
      ]);

    jest.spyOn(ModelAPI, "getList").mockResolvedValue({
      data: submissions,
      count: submissions.length,
      skip: 0,
      limit: 100,
    } as never);

    const downloadSpy: SpyInstance<typeof TableColumnsToCsv.downloadCsv> = jest
      .spyOn(TableColumnsToCsv, "downloadCsv")
      .mockImplementation(() => {});

    render(
      <MemoryRouter>
        <FormSubmissionsTable formId={new ObjectID(FORM_ID)} />
      </MemoryRouter>,
    );

    // Wait for rows to load so the Export Answers (CSV) action becomes enabled.
    await screen.findByText("Alice Ops");

    // Card header folds extra actions under More options when combined with Refresh/Filter.
    let exportControl: HTMLElement | null = screen.queryByRole("button", {
      name: "Export Answers (CSV)",
    });
    if (!exportControl) {
      fireEvent.click(screen.getByRole("button", { name: "More options" }));
      exportControl = await screen.findByRole("menuitem", {
        name: "Export Answers (CSV)",
      });
    }

    fireEvent.click(exportControl);

    await waitFor(() => {
      expect(downloadSpy).toHaveBeenCalledTimes(1);
    });

    const callArg: {
      csv: string;
      filename: string;
    } = downloadSpy.mock.calls[0]?.[0] as {
      csv: string;
      filename: string;
    };
    expect(callArg.filename).toContain("csv");
    expect(callArg.csv).toContain("What is wrong?");
    expect(callArg.csv).toContain("Checkout timeout");
    expect(callArg.csv).toContain("Only on sub 2");
  });
});

describe("FormShareEmbedSection & FormPreviewModal viewport toggle", () => {
  test("embed & QR disclosure starts collapsed, updates iframe height, copies snippet, and downloads SVG QR", async () => {
    const fakeSvg: string =
      '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"></svg>';
    const fakeDataUrl: string =
      "data:image/svg+xml;charset=utf-8," + encodeURIComponent(fakeSvg);

    expect(normalizeEmbedHeight("900")).toBe(900);
    expect(normalizeEmbedHeight("50")).toBe(200);
    expect(normalizeEmbedHeight("9999")).toBe(3000);
    expect(decodeSvgFromDataUrl(fakeDataUrl)).toBe(fakeSvg);
    expect(buildFormEmbedSnippet("https://example.com/f/abc", 850)).toContain(
      'height="850"',
    );

    jest.spyOn(QRCodeLoader, "loadQRCodeImage").mockResolvedValue(fakeDataUrl);
    const copySpy: SpyInstance<typeof Clipboard.copyToClipboard> = jest
      .spyOn(Clipboard, "copyToClipboard")
      .mockResolvedValue(true);

    const createObjectUrlSpy: Mock = jest
      .fn()
      .mockReturnValue("blob:form-qr-svg");
    const revokeObjectUrlSpy: Mock = jest.fn();
    Object.defineProperty(window.URL, "createObjectURL", {
      configurable: true,
      value: createObjectUrlSpy,
    });
    Object.defineProperty(window.URL, "revokeObjectURL", {
      configurable: true,
      value: revokeObjectUrlSpy,
    });

    render(<FormShareEmbedSection url="https://forms.example.com/f/demo" />);

    const toggle: HTMLElement = screen.getByTestId("form-share-embed-toggle");
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(
      screen.queryByTestId("form-share-embed-panel"),
    ).not.toBeInTheDocument();

    fireEvent.click(toggle);
    expect(toggle).toHaveAttribute("aria-expanded", "true");
    expect(screen.getByTestId("form-share-embed-panel")).toBeInTheDocument();

    // Update embed height and verify snippet updates.
    fireEvent.change(screen.getByTestId("form-share-embed-height"), {
      target: { value: "950" },
    });
    expect(screen.getByTestId("form-share-embed-snippet")).toHaveTextContent(
      'height="950"',
    );

    // Copy embed code uses Clipboard.copyToClipboard.
    fireEvent.click(screen.getByTestId("form-share-embed-copy"));
    await waitFor(() => {
      expect(copySpy).toHaveBeenCalledWith(
        expect.stringContaining('height="950"'),
      );
    });

    // QR image loads and SVG download triggers Blob download.
    const qrImg: HTMLElement = await screen.findByTestId("form-share-qr-image");
    expect(qrImg).toHaveAttribute("src", fakeDataUrl);

    const anchorClickSpy: SpyInstance<
      typeof HTMLAnchorElement.prototype.click
    > = jest
      .spyOn(HTMLAnchorElement.prototype, "click")
      .mockImplementation(() => {});

    const downloadBtn: HTMLElement = screen.getByTestId(
      "form-share-qr-download",
    );
    expect(downloadBtn).not.toBeDisabled();
    fireEvent.click(downloadBtn);
    expect(anchorClickSpy).toHaveBeenCalledTimes(1);
    expect(createObjectUrlSpy).toHaveBeenCalledTimes(1);
    expect(revokeObjectUrlSpy).toHaveBeenCalledWith("blob:form-qr-svg");
  });

  test("FormPreviewModal switches between Desktop (max-w-2xl) and Mobile (max-w-[390px]) viewports", () => {
    render(
      <FormPreviewModal
        name="Incident Report"
        fields={[makeShortTextField()]}
        targetType={FormTargetType.Incident}
        customFields={[]}
        recordOptions={{}}
        onClose={() => {}}
      />,
    );

    const frame: HTMLElement = screen.getByTestId("form-preview-frame");
    const desktopBtn: HTMLElement = screen.getByTestId(
      "form-preview-viewport-desktop",
    );
    const mobileBtn: HTMLElement = screen.getByTestId(
      "form-preview-viewport-mobile",
    );

    expect(desktopBtn).toHaveAttribute("aria-pressed", "true");
    expect(mobileBtn).toHaveAttribute("aria-pressed", "false");
    expect(frame).toHaveClass("max-w-2xl");

    fireEvent.click(mobileBtn);
    expect(desktopBtn).toHaveAttribute("aria-pressed", "false");
    expect(mobileBtn).toHaveAttribute("aria-pressed", "true");
    expect(frame).toHaveClass("max-w-[390px]");
  });
});

describe("FormBuilder delete Undo toast (with dependent warning) & Cmd+S shortcut", () => {
  beforeEach(() => {
    goTo(`/dashboard/${PROJECT_ID}/forms/${FORM_ID}`);

    jest
      .spyOn(PermissionUtil, "getAllPermissions")
      .mockReturnValue([Permission.ProjectOwner, Permission.EditForm]);
  });

  test("deleting a controlling question warns about cleared conditions, Undo restores both, and Cmd+S saves", async () => {
    const severityField: FormField = makeSeverityField();
    const dependentField: FormField = makeDependentField({
      fieldId: severityField.id,
      operator: FormFieldVisibilityOperator.Equals,
      value: SEVERITY_CRITICAL_ID,
    });

    const form: Form = new Form();
    form._id = FORM_ID;
    form.name = "Report Outage";
    form.targetType = FormTargetType.Incident;
    form.fields = [severityField, dependentField] as unknown as JSONArray;

    jest.spyOn(ModelAPI, "getItem").mockResolvedValue(form as never);
    const captured: {
      savedPayload: JSONObject | null;
      lastToast: {
        title: string;
        options?: ToastOptions | undefined;
      } | null;
    } = {
      savedPayload: null,
      lastToast: null,
    };
    jest.spyOn(ModelAPI, "updateById").mockImplementation((async (args: {
      data: JSONObject;
    }) => {
      captured.savedPayload = args.data;
      return {} as never;
    }) as unknown as typeof ModelAPI.updateById);

    jest.spyOn(FormBuilderData, "loadFormCustomFields").mockResolvedValue([]);
    jest
      .spyOn(FormBuilderData, "loadFormRecordOptions")
      .mockResolvedValue(
        RECORD_OPTIONS[FormTargetOptionsSource.IncidentSeverity]!,
      );

    jest
      .spyOn(Toast, "info")
      .mockImplementation((title: string, options?: ToastOptions) => {
        captured.lastToast = { title, options };
        return "form-undo-toast";
      });

    await act(async () => {
      render(
        <MemoryRouter>
          <FormBuilder formId={new ObjectID(FORM_ID)} />
        </MemoryRouter>,
      );
    });

    // Wait for both question cards to appear.
    await screen.findByTestId(`form-question-${severityField.id}`);
    expect(
      screen.getByTestId(
        `form-question-conditional-badge-${dependentField.id}`,
      ),
    ).toHaveTextContent("When Incident Severity = Critical");

    // Select the controlling question (to expose Delete Question) and delete it.
    fireEvent.click(
      screen.getByTestId(`form-question-select-${severityField.id}`),
    );
    fireEvent.click(
      screen.getByTestId(`form-question-delete-${severityField.id}`),
    );

    expect(
      screen.queryByTestId(`form-question-${severityField.id}`),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByTestId(
        `form-question-conditional-badge-${dependentField.id}`,
      ),
    ).not.toBeInTheDocument();
    expect(captured.lastToast?.title).toBe("Question removed");
    expect(captured.lastToast?.options?.description).toBe(
      "Conditional visibility was cleared on 1 dependent question.",
    );
    expect(captured.lastToast?.options?.action?.title).toBe("Undo");

    // Click Undo -> restores BOTH the controlling question AND the dependent conditional badge!
    act(() => {
      captured.lastToast?.options?.action?.onClick();
    });

    expect(
      screen.getByTestId(`form-question-${severityField.id}`),
    ).toBeInTheDocument();
    expect(
      screen.getByTestId(
        `form-question-conditional-badge-${dependentField.id}`,
      ),
    ).toHaveTextContent("When Incident Severity = Critical");

    // Select the second question, duplicate it, then press Cmd+S to save.
    fireEvent.click(
      screen.getByTestId(`form-question-select-${dependentField.id}`),
    );
    fireEvent.click(
      screen.getByTestId(`form-question-duplicate-${dependentField.id}`),
    );
    fireEvent.keyDown(window, { key: "s", metaKey: true });

    await waitFor(() => {
      expect(captured.savedPayload).not.toBeNull();
    });
    expect(
      (captured.savedPayload?.["fields"] as unknown as Array<FormField>).length,
    ).toBe(3);
  });
});
