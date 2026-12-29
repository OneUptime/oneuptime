import GlobalConfigUtil, { GlobalConfigVars } from "../../Utils/GlobalConfig";
import { translationKey } from "../../Utils/TranslateTemplate";
import { INVITATION_LINK_COPY } from "./InvitationLinkModal";
import { useEffect, useState } from "react";

/*
 * WHERE PEOPLE JOIN A TEAM WITHOUT AN INVITATION (#14611).
 *
 * The master admin of a self-hosted server can have people added to a team
 * join at once (Admin Dashboard > Settings > Authentication). A form that
 * adds someone then says that they join, and that their email says so, where
 * it said that they are emailed an invitation. The buttons that open the
 * forms keep their names, Invite User among them: the docs name them, for
 * every server.
 *
 * Both dashboards ask GET /global-config/vars, read once per page load. Until
 * it answers, and when it cannot be read, a form says what it always said:
 * the server decides either way.
 */

export const JOIN_WITHOUT_INVITATION_COPY: {
  joinDescription: string;
  joinWithoutEmailDescription: string;
  joinWithoutEmailDescriptionForAdmin: string;
} = {
  joinDescription: translationKey(
    "They join the team at once, and get an email that says so.",
  ),
  // On a server that cannot send email: as OneUptime AI's card says it.
  joinWithoutEmailDescription: translationKey(
    "This server cannot send email yet, so they get no email about it. They are still added: ask your server's admin to set up email.",
  ),
  joinWithoutEmailDescriptionForAdmin: translationKey(
    "This server cannot send email yet, so they get no email about it. They are still added, and you get a link to send them yourself.",
  ),
};

export const useJoinsWithoutInvitation: () => boolean = (): boolean => {
  const [joins, setJoins] = useState<boolean>(false);

  useEffect(() => {
    let isMounted: boolean = true;

    GlobalConfigUtil.fetchVars()
      .then((vars: GlobalConfigVars): void => {
        if (isMounted) {
          setJoins(vars.addTeamMembersWithoutInvitation === true);
        }
      })
      .catch((): void => {
        // Not known: the form says what it always said.
      });

    return () => {
      isMounted = false;
    };
  }, []);

  return joins;
};

/*
 * What a form says happens to whoever it adds to a team. A server that
 * cannot send email says so first, and a master admin is told of the link
 * they get to send.
 */
export const getAddToTeamDescription: (data: {
  joinsWithoutInvitation: boolean;
  cannotSendEmail: boolean;
  isMasterAdmin: boolean;
  // What the form says where they are emailed an invitation.
  inviteDescription: string;
  // What it says where they join at once; the shared line unless it says more.
  joinDescription?: string | undefined;
}) => string = (data: {
  joinsWithoutInvitation: boolean;
  cannotSendEmail: boolean;
  isMasterAdmin: boolean;
  inviteDescription: string;
  joinDescription?: string | undefined;
}): string => {
  if (data.joinsWithoutInvitation) {
    if (!data.cannotSendEmail) {
      return (
        data.joinDescription || JOIN_WITHOUT_INVITATION_COPY.joinDescription
      );
    }

    return data.isMasterAdmin
      ? JOIN_WITHOUT_INVITATION_COPY.joinWithoutEmailDescriptionForAdmin
      : JOIN_WITHOUT_INVITATION_COPY.joinWithoutEmailDescription;
  }

  if (!data.cannotSendEmail) {
    return data.inviteDescription;
  }

  return data.isMasterAdmin
    ? INVITATION_LINK_COPY.inviteDescriptionForAdmin
    : INVITATION_LINK_COPY.inviteDescription;
};
