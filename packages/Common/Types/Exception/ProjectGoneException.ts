import BadDataException from "./BadDataException";
import { getProjectGoneMessage } from "../Billing/ProjectBillingRefusals";

/*
 * A PROJECT THAT IS NOT ON THIS SERVER ANY MORE (#11704).
 *
 * Its refusal is bad data (400), in the words a person reads
 * (getProjectGoneMessage): "Project ... is not on this server any more, so
 * nothing was changed or charged." Its type is how the server tells it
 * from any other refusal, in every release, whatever those words become.
 * The sign-in rule lookup (ProjectService.getSignInRule) throws it for a
 * project it cannot find, and the user middleware then leaves that project
 * out of a request across a person's projects, which can be a minute behind
 * a deletion, and answers a request in it with TenantNotFoundException.
 * The middleware compared the message's English before, and the refusal's
 * rewording (6ba5b7e490e) left every such request refused.
 *
 * React-free and server-safe.
 */
export default class ProjectGoneException extends BadDataException {
  public constructor(projectId: string) {
    super(getProjectGoneMessage(projectId));
  }
}
