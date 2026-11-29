import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import IconProp from "Common/Types/Icon/IconProp";
import Navigation from "Common/UI/Utils/Navigation";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";

/*
 * A LIST OF CONNECTIONS OPENED ON THE ONE A LINK NAMES (#11553).
 *
 * A security case's step links its lines to the connection they mean: an
 * AWS connection under Cloud > Connect, a Google Workspace connection under
 * Security Events > Connections. For a reader who may change connections
 * the link opens that connection's form (?connection=<id>, #11039, #11376).
 * One who may only see them - a Security Member, a Project Member on Cloud
 * > Connect - landed on the whole list with nothing to say which row the
 * case meant, and with several connections had to guess.
 *
 * Such a reader now gets the list on that one connection, named, read-only
 * - its row's actions say what they take, as every row's do - until they
 * choose Show all connections. A filter rather than a mark on a row: it
 * holds on whichever page of the list the row would be on, stays until
 * the reader clears it, and says which connection in words.
 *
 *   - The list is filtered from the first render, by the id the link
 *     names, so it never shows every connection first; the connection is
 *     read beside it, for its name.
 *   - A connection gone since, another project's, or one the reader may
 *     not read is no filter: once its read says so, the list shows every
 *     connection, as before.
 *   - Show all connections forgets the link, so a refresh opens the whole
 *     list too.
 */

export interface LinkedConnection {
  id: string;
  name: string;
}

export const LINKED_CONNECTION_NOTICE: string = translationKey(
  "Showing {{name}}, the connection a security case links to.",
);

export const SHOW_ALL_CONNECTIONS: string = translationKey(
  "Show all connections",
);

export interface LinkedConnectionState {
  // The id the list is filtered to: while the connection is read, and once it is found.
  filterId: string | null;
  // The connection, once read: what the notice names.
  connection: LinkedConnection | null;
  // Forgets the link and shows every connection.
  showAll: () => void;
}

export function useLinkedConnection(data: {
  // The link's query parameter: "connection".
  queryParam: string;
  // Whether a value is a connection's id as a link carries one.
  isIdInLink: (value: string | null | undefined) => value is string;
  /*
   * Whether to open the list on it: for a reader who may not change
   * connections. One who may opens the connection's form instead.
   */
  isOn: boolean;
  // The connection by its id, as this page lists it: null when it is none of its.
  read: (connectionId: string) => Promise<LinkedConnection | null>;
}): LinkedConnectionState {
  const [filterId, setFilterId] = useState<string | null>(() => {
    const linked: string | null = Navigation.getQueryStringByName(
      data.queryParam,
    );

    return data.isOn && data.isIdInLink(linked) ? linked : null;
  });
  const [connection, setConnection] = useState<LinkedConnection | null>(null);

  useEffect(() => {
    if (!filterId) {
      return;
    }

    let isCurrent: boolean = true;
    const readingId: string = filterId;

    data
      .read(readingId)
      .catch((): null => {
        return null;
      })
      .then((found: LinkedConnection | null) => {
        if (!isCurrent) {
          return;
        }

        // The one the link names: an id is a UUID, its case aside.
        if (found && found.id.toLowerCase() === readingId.toLowerCase()) {
          setConnection(found);
          return;
        }

        // Gone, or none of this page's: every connection, as before.
        setFilterId(null);
      });

    return () => {
      isCurrent = false;
    };
  }, [filterId]);

  const showAll: () => void = (): void => {
    setFilterId(null);
    setConnection(null);

    // A list opened from a link is not opened on it again by a refresh.
    if (Navigation.getQueryStringByName(data.queryParam)) {
      Navigation.setQueryString({ [data.queryParam]: "" });
    }
  };

  return { filterId, connection, showAll };
}

export interface LinkedConnectionNoticeProps {
  connection: LinkedConnection;
  onShowAll: () => void;
  dataTestId: string;
}

// Which connection the list shows, and the way back to all of them.
const LinkedConnectionNotice: FunctionComponent<LinkedConnectionNoticeProps> = (
  props: LinkedConnectionNoticeProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  return (
    <Alert
      className="mb-4"
      type={AlertType.INFO}
      icon={IconProp.Filter}
      title={translator.translateTemplate(LINKED_CONNECTION_NOTICE, {
        name: props.connection.name,
      })}
      textOnRight={SHOW_ALL_CONNECTIONS}
      onClick={props.onShowAll}
      dataTestId={props.dataTestId}
    />
  );
};

export default LinkedConnectionNotice;
