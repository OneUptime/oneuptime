import { translationKey } from "Common/Types/Translator";

/*
 * The license's contacts (#13779), in the words the create form and the
 * edit form share: the people at the customer who are sent the license
 * email, its renewal and its reminders, and who can open its license page.
 */

export const CUSTOMER_EMAIL_DESCRIPTION: string = translationKey(
  "The customer's email address. OneUptime emails the license to it, with a link to the license page, and joins this license to the conversion that produced it.",
);

export const OTHER_CONTACTS_TITLE: string = translationKey("Other Contacts");

export const OTHER_CONTACTS_DESCRIPTION: string = translationKey(
  "More email addresses at the customer, separated by commas: whoever installs or renews OneUptime. They get the license emails too, and can open the license page.",
);

// An example the admin types over: addresses, as written in every language.
export const OTHER_CONTACTS_PLACEHOLDER: string = translationKey(
  "it@acme.com, ops@acme.com",
);

export const EMAIL_LICENSE_TITLE: string = translationKey(
  "Email License to Customer",
);

export const EMAIL_LICENSE_DESCRIPTION: string = translationKey(
  "Email the contacts a link to their license page, with the key and how to apply it, as soon as the license is created.",
);
