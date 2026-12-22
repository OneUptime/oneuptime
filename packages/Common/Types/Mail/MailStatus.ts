enum MailStatus {
  Success = "Success",
  Error = "Error",
  /*
   * What the mail service said later, through its events (#12950,
   * EmailEvents): the recipient's mail server took the email, refused it
   * for good (a hard bounce), or the recipient marked it as spam. Each is
   * stored as the Email Log's Status pill says it.
   */
  Delivered = "Delivered",
  Bounced = "Bounced",
  Complained = "Marked as Spam",
}

export default MailStatus;
