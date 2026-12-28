/*
 * What happened to an enterprise license on its customer's side (#13779):
 * each email the license server sent the people at the customer, and each
 * thing they did on their license page. Kept per license
 * (Models/DatabaseModels/EnterpriseLicenseActivity), and shown to
 * OneUptime's master admins on the license's page in the Admin Dashboard.
 */
enum EnterpriseLicenseActivityType {
  // The email with the license page, the key and how to apply it.
  LicenseEmail = "LicenseEmail",
  // The email that says the license now runs to a later date.
  RenewalEmail = "RenewalEmail",
  // One of the reminders before and after the license expires.
  ExpiryReminder = "ExpiryReminder",
  // The email sent while the license is over its user limit.
  UserLimitEmail = "UserLimitEmail",
  // A link to the license page, asked for on the page by one of its contacts.
  PageLinkEmail = "PageLinkEmail",
  // The license key shown, copied or downloaded on the license page.
  LicenseKeyShown = "LicenseKeyShown",
  // An offline license token issued, for one installation.
  OfflineTokenIssued = "OfflineTokenIssued",
}

export default EnterpriseLicenseActivityType;
