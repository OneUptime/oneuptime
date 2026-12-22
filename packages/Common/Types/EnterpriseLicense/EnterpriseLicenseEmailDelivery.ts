/*
 * How an email of an enterprise license's (EnterpriseLicenseActivityType)
 * went: to every person it was for, to some of them, or to nobody - the
 * mail service refused it, or there was nobody to send it to.
 */
enum EnterpriseLicenseEmailDelivery {
  Sending = "Sending",
  Sent = "Sent",
  PartlySent = "PartlySent",
  Failed = "Failed",
  NoRecipients = "NoRecipients",
}

export default EnterpriseLicenseEmailDelivery;
