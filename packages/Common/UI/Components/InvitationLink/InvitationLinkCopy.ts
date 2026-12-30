import { translationKey } from "../../Utils/TranslateTemplate";

/*
 * What the invitation link's dialog says (InvitationLinkModal), and the forms
 * and lists around it. Apart from the dialog, so a form that says what happens
 * to whoever it adds (JoinWithoutInvitation) does not load it.
 */
export const INVITATION_LINK_COPY: {
  inviteDescription: string;
  inviteDescriptionForAdmin: string;
  invitedPill: string;
  notSignedUpPill: string;
  title: string;
  description: string;
  registeredDescription: string;
  memberDescription: string;
  failed: string;
  done: string;
  getLink: string;
  notSentDescription: string;
  notSentRegisteredDescription: string;
  notSentMemberDescription: string;
  bouncedDescription: string;
  bouncedRegisteredDescription: string;
  bouncedMemberDescription: string;
  notSentFailed: string;
} = {
  // What an invite dialog says before Invite is pressed.
  inviteDescription: translationKey(
    "This server cannot send email yet, so they get no invitation email. The invitation is still created: ask your server's admin to set up email.",
  ),
  // The same, for a master admin.
  inviteDescriptionForAdmin: translationKey(
    "This server cannot send email yet, so they get no invitation email. The invitation is still created, and you get a link to send them yourself.",
  ),
  // A pending member's pill, where "Invitation Sent" would not be true.
  invitedPill: translationKey("Invited"),
  /*
   * Beside Member, for someone whose invitation was accepted for them
   * before they had an account: they still have to sign up (#8191).
   */
  notSignedUpPill: translationKey("Not Signed Up Yet"),
  title: translationKey("Send them their invitation link"),
  description: translationKey(
    "This server cannot send email, so {{email}} was not emailed. Copy this link and send it yourself. It works once, only for this address, for 7 days.",
  ),
  registeredDescription: translationKey(
    "This server cannot send email, so {{email}} was not emailed. They already have an account: send them this link to sign in and accept the invitation.",
  ),
  // Someone with an account, already a member: nothing left to accept (#8191).
  memberDescription: translationKey(
    "This server cannot send email, so {{email}} was not emailed. They already have an account and are a member now: send them this link to sign in.",
  ),
  failed: translationKey(
    "The invitation was created, but its link could not be read. Open the Admin Dashboard to set their password instead.",
  ),
  done: translationKey("Done"),
  // A pending person's row action, which opens this dialog for them (#7168).
  getLink: translationKey("Get Invitation Link"),
  /*
   * Opened from an invitation email the server failed to send (the
   * server's email log, #7169): the email may have failed on a server that
   * sends others, so the dialog says that this one was not sent.
   */
  notSentDescription: translationKey(
    "The invitation email to {{email}} was not sent. Copy this link and send it yourself. It works once, only for this address, for 7 days.",
  ),
  notSentRegisteredDescription: translationKey(
    "The invitation email to {{email}} was not sent. They already have an account: send them this link to sign in and accept the invitation.",
  ),
  notSentMemberDescription: translationKey(
    "The invitation email to {{email}} was not sent. They already have an account and are a member now: send them this link to sign in.",
  ),
  /*
   * Opened for a person whose latest invitation email bounced (#13093):
   * the mail service sent it, and their own mail server refused it for
   * good. It was sent, so the dialog says what their row's Email Bounced
   * says - their mail server refused it, and to check the address - and
   * hands the link over for a right one: it works for this address only.
   */
  bouncedDescription: translationKey(
    "Their mail server refused the invitation email to {{email}}. Check their email address. If it is right, copy this link and send it yourself. It works once, only for this address, for 7 days.",
  ),
  bouncedRegisteredDescription: translationKey(
    "Their mail server refused the invitation email to {{email}}. Check their email address. They already have an account: send them this link to sign in and accept the invitation.",
  ),
  bouncedMemberDescription: translationKey(
    "Their mail server refused the invitation email to {{email}}. Check their email address. They already have an account and are a member now: send them this link to sign in.",
  ),
  notSentFailed: translationKey(
    "Their invitation link could not be read. They may not be invited to this project any more: invite them again from its Users page.",
  ),
};
