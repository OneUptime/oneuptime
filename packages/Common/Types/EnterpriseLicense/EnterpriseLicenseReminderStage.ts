/*
 * The reminders an enterprise license's customer gets about its expiry
 * (#13779), each sent once for each expiry date, in this order:
 *
 *   FirstNotice   when the reminder period starts (GlobalConfig's
 *                 enterpriseLicenseExpiryReminderDays, 45 days by default)
 *   TwoWeeks      14 days before it expires
 *   OneWeek       7 days before
 *   OneDay        1 day before
 *   Expired       the day it expires: the grace period starts
 *   GraceEnding   7 days before the grace period ends
 *   GraceEnded    the day the grace period ends
 *
 * A stage that falls before the reminder period starts (14 days, when the
 * period is 10) is left out. The license server's job works out which one
 * is due (ee/Server/LicenseServer/CustomerAccess/ExpiryReminderSchedule).
 */
enum EnterpriseLicenseReminderStage {
  FirstNotice = "FirstNotice",
  TwoWeeks = "TwoWeeks",
  OneWeek = "OneWeek",
  OneDay = "OneDay",
  Expired = "Expired",
  GraceEnding = "GraceEnding",
  GraceEnded = "GraceEnded",
}

export default EnterpriseLicenseReminderStage;
