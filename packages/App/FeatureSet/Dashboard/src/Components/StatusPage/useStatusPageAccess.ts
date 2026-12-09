import { getStatusPageAccessState } from "./StatusPageAccessCopy";
import Select from "Common/Types/BaseDatabase/Select";
import ObjectID from "Common/Types/ObjectID";
import {
  getStatusPageAccess,
  StatusPageAccess,
} from "Common/Types/StatusPage/StatusPageAccess";
import StatusPage from "Common/Models/DatabaseModels/StatusPage";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import { useEffect, useState } from "react";

/*
 * Who can see a status page, read once for a page that depends on it: the
 * Private Users, Single Sign-On and SCIM pages, whose settings do nothing
 * while the page is public (StatusPagePrivateOnlySettings), and Private
 * Users, whose people cannot sign in while visitors enter the password.
 *
 * `access` is undefined until it is read, and stays so when it cannot be:
 * the page then says what went wrong (`error`) and draws its settings as
 * they are.
 */
export interface StatusPageAccessRead {
  access: StatusPageAccess | undefined;
  error: string | null;
}

/*
 * The columns who can see a status page is read from, and who that is, read
 * from them. A card that reads the page anyway asks for these in its own
 * read rather than send this one beside it: the Forms card, whose notice on
 * a form that asks visitors to sign in depends on it.
 */
export const STATUS_PAGE_ACCESS_SELECT: Select<StatusPage> = {
  isPublicStatusPage: true,
  enableMasterPassword: true,
  masterPassword: true,
};

export const getAccessOfStatusPage: (
  statusPage: StatusPage | null,
) => StatusPageAccess | undefined = (
  statusPage: StatusPage | null,
): StatusPageAccess | undefined => {
  return statusPage
    ? getStatusPageAccess(getStatusPageAccessState(statusPage))
    : undefined;
};

const useStatusPageAccess: (statusPageId: ObjectID) => StatusPageAccessRead = (
  statusPageId: ObjectID,
): StatusPageAccessRead => {
  const [read, setRead] = useState<StatusPageAccessRead>({
    access: undefined,
    error: null,
  });

  useEffect(() => {
    let isCurrent: boolean = true;

    const fetchAccess: () => Promise<void> = async (): Promise<void> => {
      try {
        const statusPage: StatusPage | null = await ModelAPI.getItem({
          modelType: StatusPage,
          id: statusPageId,
          select: STATUS_PAGE_ACCESS_SELECT,
        });

        if (!isCurrent) {
          return;
        }

        setRead({
          access: getAccessOfStatusPage(statusPage),
          error: null,
        });
      } catch (error) {
        if (!isCurrent) {
          return;
        }

        setRead({
          access: undefined,
          error: API.getFriendlyMessage(error),
        });
      }
    };

    void fetchAccess();

    return () => {
      isCurrent = false;
    };
  }, [statusPageId.toString()]);

  return read;
};

export default useStatusPageAccess;
