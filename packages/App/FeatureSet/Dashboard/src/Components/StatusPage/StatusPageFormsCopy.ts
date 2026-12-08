/*
 * Copy for the Status Page -> Settings -> Forms card (StatusPageFormsCard).
 * Kept in a standalone, React-free module so unit and i18n tests can import
 * and verify every displayed string directly.
 */

export const STATUS_PAGE_FORMS_CARD_TEST_ID: string = "status-page-forms-card";
export const STATUS_PAGE_FORMS_PICKER_TEST_ID: string = "status-page-forms";

export const StatusPageFormsCopy: {
  cardTitle: string;
  cardDescription: string;
  pickerLabel: string;
  pickerPlaceholder: string;
  pickerDescription: string;
  noFormsYet: string;
  openFormsLink: string;
  publicPageSignInFormNotice: string;
  disabledFormNotice: string;
} = {
  cardTitle: "Forms",
  cardDescription:
    "Attach forms to this status page so visitors can submit requests and follow up on them in a Requests tab. On a private status page, visitors reuse their existing sign-in and SSO session.",
  pickerLabel: "Attached Forms",
  pickerPlaceholder: "Select forms to show on this status page",
  pickerDescription:
    "When at least one enabled form is attached, the status page shows a Requests tab where visitors can submit new requests and reply to open ones.",
  noFormsYet: "No forms have been created in this project yet.",
  openFormsLink: "Create a form in Forms",
  publicPageSignInFormNotice:
    "Forms that require sign-in only appear to signed-in visitors on private status pages.",
  disabledFormNotice:
    "Disabled forms stay attached but do not appear to visitors until Accepting Submissions is turned back on.",
};

export const isSameFormIdList: (
  first: ReadonlyArray<string>,
  second: ReadonlyArray<string>,
) => boolean = (
  first: ReadonlyArray<string>,
  second: ReadonlyArray<string>,
): boolean => {
  if (first.length !== second.length) {
    return false;
  }

  const firstSorted: Array<string> = [...first].sort();
  const secondSorted: Array<string> = [...second].sort();

  return firstSorted.every((id: string, index: number): boolean => {
    return id === secondSorted[index];
  });
};

export default StatusPageFormsCopy;
