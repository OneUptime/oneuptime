import { ServerEmail, cannotSendEmail } from "./ServerEmail";
import PermissionGate, { ModelAction } from "Common/UI/Utils/PermissionGate";
import EmailLog from "Common/Models/DatabaseModels/EmailLog";

/*
 * Whether a list asks which of its pending people's latest invitation
 * email was not sent (#9511, useInvitationEmailsNotSent): for a reader who
 * may read the project's Email Logs, where the failure and its reason are
 * kept - the server reads them with the reader's own permissions whatever a
 * page asks - on a server not known to be unable to send email, where
 * every pending person says Invited already.
 *
 * Beside ServerEmail, not in it: the check reads the Email Log model's
 * permissions, and the model brings each record an email is kept for - an
 * on-call page's notification among them (#13086), and through it the
 * on-call logs - which the lists that ask (Users, a user's teams, a team's
 * members) load when they are opened, while every page's frame loads
 * ServerEmail before it can draw.
 */
export const canReadInvitationEmailsNotSent: (
  serverEmail: ServerEmail,
) => boolean = (serverEmail: ServerEmail): boolean => {
  return (
    !cannotSendEmail(serverEmail) &&
    PermissionGate.check(new EmailLog(), ModelAction.Read).isAllowed
  );
};
