import {
  BUTTON_DISABLED_CLASS_NAME,
  getRestingClassName,
} from "Common/UI/Components/Button/ButtonStates";
import CardListSkeleton from "Common/UI/Components/Skeleton/CardListSkeleton";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import GlossaryTerm from "Common/Types/Docs/GlossaryTerm";
import DefinedTerm from "Common/UI/Components/Glossary/DefinedTerm";
import { usePrivateRecordGateOptions } from "Common/UI/Utils/PrivateRecordScope";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Team from "Common/Models/DatabaseModels/Team";
import User from "Common/Models/DatabaseModels/User";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
import Icon, { SizeProp } from "Common/UI/Components/Icon/Icon";
import ConfirmModal from "Common/UI/Components/Modal/ConfirmModal";
import { OWNERS_ADD_BUTTON_TEXT } from "Common/UI/Components/PeoplePicker/OwnersFormField";
import PeopleAvatar, {
  PeopleAvatarItem,
} from "Common/UI/Components/PeoplePicker/PeopleAvatar";
import {
  getPeoplePickerOptionKey,
  PeoplePickerKind,
} from "Common/UI/Components/PeoplePicker/PeoplePickerTypes";
import Tooltip from "Common/UI/Components/Tooltip/Tooltip";
import {
  AnchoredFieldPopup,
  getAnchoredPopupTriggerProps,
} from "Common/UI/Types/UseAnchoredFieldPopup";
import API from "Common/UI/Utils/API/API";
import PermissionGate, {
  ModelAction,
  PermissionGateOptions,
  PermissionGateResult,
} from "Common/UI/Utils/PermissionGate";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "Common/UI/Utils/Project";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";
import {
  translatableTerm,
  TranslatableTerm,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import useProjectMembership from "../../Utils/UseProjectMembership";
import {
  ProjectMembershipAnswer,
  ProjectMembershipStatus,
} from "../../Utils/ProjectMembershipLoader";
import { getAddOwnersGate, OwnersTarget } from "./AddOwners";
import AddOwnersPopup, { useAddOwnersPopup } from "./AddOwnersPopup";
import useOwnersFollowChanges, {
  toOwnerRowKey,
} from "./UseOwnersFollowChanges";
import React, {
  FunctionComponent,
  MutableRefObject,
  ReactElement,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { ErrorInSentence } from "Common/UI/Components/ErrorMessage/ErrorSentence";
import { formatReaderNumber } from "Common/Types/DateLanguage";

/*
 * A record's Owners page: the people and teams who own it, as avatars, and
 * one "Add owner" list of people and teams to add more from - the Add owners
 * list (AddOwnersPopup) that a record's header, a monitor's, an SLO's and a
 * postmortem open right where they name the owners, so an owner is added
 * the same way, under the same rules, wherever it is added. A reader who
 * may add no owner finds Add owner locked, saying why.
 */

/*
 * The Owners page's two controls that open the Add owners list - the "+"
 * after the owners' avatars and, with nobody owning the record yet, the
 * empty state's "Add owner" - each with an open state of its own: while the
 * list is open, the control that opened it stays as the pointer draws it
 * (filled), so it is clear which control the list belongs to, as a header's
 * place button and AddOwnersTextButton stay lit. Their colours are one set
 * or the other, never both: the Dashboard's Tailwind would let whichever
 * rule it wrote last win.
 *
 * The "+" is the control's only mark, so it is grey-500 (4.8:1 on white),
 * not a decoration's grey-400 (2.5:1).
 */
export const OWNERS_ADD_CIRCLE_CLASS_NAME: string =
  "-ml-2 relative z-10 flex h-11 w-11 items-center justify-center rounded-full border-2 border-dashed transition-all duration-200 focus:outline-none focus:ring-2 focus:ring-indigo-400 focus:ring-offset-1";

export const OWNERS_ADD_CIRCLE_IDLE_CLASS_NAME: string =
  "border-gray-300 bg-white text-gray-500 hover:-translate-y-0.5 hover:scale-105 hover:border-indigo-500 hover:bg-indigo-600 hover:text-white hover:shadow-md";

export const OWNERS_ADD_CIRCLE_OPEN_CLASS_NAME: string =
  "border-indigo-500 bg-indigo-600 text-white shadow-md";

export const OWNERS_ADD_BUTTON_CLASS_NAME: string =
  "inline-flex items-center gap-1.5 rounded-md px-3 py-1.5 text-sm font-medium text-white shadow-sm transition-colors focus:outline-none focus:ring-2 focus:ring-indigo-500 focus:ring-offset-1";

export const OWNERS_ADD_BUTTON_IDLE_CLASS_NAME: string =
  "bg-indigo-600 hover:bg-indigo-700";

export const OWNERS_ADD_BUTTON_OPEN_CLASS_NAME: string = "bg-indigo-700";

interface OwnerCircle extends PeopleAvatarItem {
  rowId: ObjectID;
  email?: string | undefined;
  // The person's or the team's id: what the search list leaves out.
  existingId: string;
}

interface OwnerCircleViewProps {
  item: OwnerCircle;
  isOverlapping: boolean;
  // Left out for a reader who may not remove this owner: no remove button.
  onRemoveClick?: (() => void) | undefined;
}

const OwnerCircleView: FunctionComponent<OwnerCircleViewProps> = (
  props: OwnerCircleViewProps,
): ReactElement => {
  const { item, isOverlapping } = props;
  const translator: Translator = useTranslator();

  /*
   * An owner who has left the project is kept as the record of who owned it
   * (a closed incident's owners are its history), but nothing of the project
   * reaches them any more: the avatar fades and says so. The same for an
   * owner who has not accepted their invitation yet, until they do.
   */
  const membership: ProjectMembershipAnswer = useProjectMembership(
    item.kind === PeoplePickerKind.User ? item.userId : null,
  );
  const isNotProjectMember: boolean =
    membership === ProjectMembershipStatus.NotMember;
  const hasPendingInvitation: boolean =
    membership === ProjectMembershipStatus.Invited;

  const tooltipContent: ReactElement = (
    <div className="flex items-center gap-3 p-1.5 min-w-[180px]">
      <div className="flex-shrink-0">
        <PeopleAvatar item={item} size="lg" />
      </div>
      <div className="flex flex-col min-w-0">
        <div className="text-sm font-semibold text-gray-900 truncate">
          {item.name}
        </div>
        {isNotProjectMember ? (
          <div className="text-xs font-medium text-amber-700 truncate">
            {translator.translateText("No longer a member")}
          </div>
        ) : hasPendingInvitation ? (
          <div className="text-xs font-medium text-amber-700 truncate">
            {translator.translateText("Invitation not accepted yet")}
          </div>
        ) : (
          <div className="text-xs text-gray-500 truncate">
            {item.kind === PeoplePickerKind.Team
              ? translator.translateText("Team")
              : item.email || translator.translateText("Owner")}
          </div>
        )}
      </div>
    </div>
  );

  return (
    <div
      className={`relative group transition-all duration-200 hover:z-20 hover:-translate-y-0.5 ${
        isOverlapping ? "-ml-2 first:ml-0" : ""
      }`}
    >
      <Tooltip richContent={tooltipContent}>
        <div className="cursor-default">
          <div
            data-testid={
              isNotProjectMember
                ? "owner-not-project-member"
                : hasPendingInvitation
                  ? "owner-invitation-pending"
                  : undefined
            }
            className={`transition-transform duration-200 group-hover:scale-105${
              isNotProjectMember || hasPendingInvitation
                ? " opacity-50 grayscale"
                : ""
            }`}
          >
            <PeopleAvatar item={item} size="md" />
            {isNotProjectMember ? (
              <span className="sr-only">
                {translator.translateText("No longer a member")}
              </span>
            ) : hasPendingInvitation ? (
              <span className="sr-only">
                {translator.translateText("Invitation not accepted yet")}
              </span>
            ) : (
              <></>
            )}
          </div>
        </div>
      </Tooltip>
      {props.onRemoveClick && (
        <button
          type="button"
          onClick={props.onRemoveClick}
          aria-label={translator.translateTemplate("Remove {{name}}", {
            name: item.name,
          })}
          className="absolute -top-1 -right-1 h-5 w-5 rounded-full bg-gray-900 text-white flex items-center justify-center shadow-md opacity-0 scale-75 group-hover:opacity-100 group-hover:scale-100 hover:bg-red-600 focus:opacity-100 focus:scale-100 focus:outline-none focus:ring-2 focus:ring-red-500 focus:ring-offset-1 transition-all duration-150"
        >
          <Icon
            icon={IconProp.Close}
            className="h-3 w-3"
            size={SizeProp.Small}
          />
        </button>
      )}
    </div>
  );
};

export interface ComponentProps<
  TOwnerUser extends BaseModel,
  TOwnerTeam extends BaseModel,
> {
  resourceId: ObjectID;
  /**
   * Foreign-key column on the owner models that points back to the resource,
   * e.g. "runbookId", "monitorId", "alertId".
   */
  resourceIdField: string;
  /**
   * Lowercase singular noun used in user-facing copy ("this {name} ...").
   * Example: "runbook", "monitor", "incident".
   */
  resourceDisplayName: string;
  ownerUserModelType: { new (): TOwnerUser };
  ownerTeamModelType: { new (): TOwnerTeam };
  /*
   * What owning the resource means, under the title. Default: they are
   * responsible for it and notified about changes - right for an incident,
   * not for a template, whose owners own what is declared from it. A whole
   * English sentence, looked up as one in the locale files.
   */
  description?: string | undefined;
  /*
   * The empty state's sentence. Default: add someone to be notified. Looked
   * up as one sentence too.
   */
  emptyDescription?: string | undefined;
}

function OwnersCard<TOwnerUser extends BaseModel, TOwnerTeam extends BaseModel>(
  props: ComponentProps<TOwnerUser, TOwnerTeam>,
): ReactElement {
  const translator: Translator = useTranslator();
  const resourceIdString: string = props.resourceId.toString();
  const { resourceIdField, resourceDisplayName } = props;
  const projectIdString: string | null =
    ProjectUtil.getCurrentProjectId()?.toString() ?? null;

  const [items, setItems] = useState<Array<OwnerCircle>>([]);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [loadError, setLoadError] = useState<string>("");

  const [confirmRemove, setConfirmRemove] = useState<OwnerCircle | null>(null);
  const [isRemoving, setIsRemoving] = useState<boolean>(false);
  const [removeError, setRemoveError] = useState<string>("");

  /*
   * One list for both "Add owner" buttons - the empty state's and the "+"
   * after the avatars; only one is ever on screen. It follows the "+" as
   * owners are added in front of it.
   */
  const popup: AnchoredFieldPopup = useAddOwnersPopup(items.length);

  const target: OwnersTarget = {
    ownerUserModelType: props.ownerUserModelType,
    ownerTeamModelType: props.ownerTeamModelType,
    resourceIdField: resourceIdField,
    resourceId: props.resourceId,
  };

  /*
   * On a private record's page, adding and removing owners take the
   * permission of a team of the reader's that owns it (PrivateRecordScope).
   */
  const privateRecordOptions: PermissionGateOptions | undefined =
    usePrivateRecordGateOptions(new props.ownerUserModelType());

  // Locked, with why, for a reader who may add neither people nor teams.
  const addGate: PermissionGateResult = getAddOwnersGate(
    target,
    privateRecordOptions,
  );

  /*
   * An owner's remove button, for each kind of owner: not offered to a
   * reader who may not remove that kind - a shortcut to a change, never to
   * a refusal. It is a hover shortcut on the avatar, so such a reader is
   * shown none rather than a locked one; the locked Add owner says why.
   * Before the permissions are known it is offered, as Add owner is
   * (getAddOwnersGate): the server decides, and the confirmation says why
   * it refused (a permission limited to what the reader owns, say).
   */
  const isRemoveOffered: (gate: PermissionGateResult) => boolean = (
    gate: PermissionGateResult,
  ): boolean => {
    return gate.isAllowed || !gate.disabledReason;
  };
  const mayRemovePeople: boolean = isRemoveOffered(
    PermissionGate.check(
      new props.ownerUserModelType(),
      ModelAction.Delete,
      privateRecordOptions,
    ),
  );
  const mayRemoveTeams: boolean = isRemoveOffered(
    PermissionGate.check(
      new props.ownerTeamModelType(),
      ModelAction.Delete,
      privateRecordOptions,
    ),
  );

  /*
   * Which read is the latest: an answer overtaken by a newer read - the
   * reader's own after a change, or one after someone else's - is dropped.
   */
  const latestReadRef: MutableRefObject<number> = useRef<number>(0);
  // How many reads are on their way, and whether one has been shown.
  const readsOutRef: MutableRefObject<number> = useRef<number>(0);
  const hasShownOwnersRef: MutableRefObject<boolean> = useRef<boolean>(false);
  // The owners on show, for a change to ask whether it is one of them.
  const itemsRef: MutableRefObject<Array<OwnerCircle>> = useRef<
    Array<OwnerCircle>
  >([]);
  itemsRef.current = items;

  /*
   * Reads the record's owners. A read nobody asked for - after an owner
   * someone else added or took off - is quiet: one that fails keeps the
   * owners on show and says nothing, once some have been shown.
   */
  const readOwners: (isBackground: boolean) => Promise<void> = useCallback(
    async (isBackground: boolean): Promise<void> => {
      if (!projectIdString) {
        setIsLoading(false);
        return;
      }

      const projectId: ObjectID = new ObjectID(projectIdString);
      const resourceId: ObjectID = new ObjectID(resourceIdString);

      latestReadRef.current += 1;
      const readNumber: number = latestReadRef.current;
      readsOutRef.current += 1;

      if (!isBackground) {
        setLoadError("");
      }

      try {
        const ownerQuery: Record<string, unknown> = {
          [resourceIdField]: resourceId,
          projectId,
        };

        const [userOwnersResult, teamOwnersResult]: [
          ListResult<TOwnerUser>,
          ListResult<TOwnerTeam>,
        ] = await Promise.all([
          ModelAPI.getList<TOwnerUser>({
            modelType: props.ownerUserModelType,
            query: ownerQuery as Parameters<
              typeof ModelAPI.getList<TOwnerUser>
            >[0]["query"],
            limit: LIMIT_PER_PROJECT,
            skip: 0,
            select: {
              _id: true,
              createdAt: true,
              user: {
                _id: true,
                name: true,
                email: true,
                profilePictureId: true,
              },
            } as Parameters<typeof ModelAPI.getList<TOwnerUser>>[0]["select"],
            sort: { createdAt: SortOrder.Ascending } as Parameters<
              typeof ModelAPI.getList<TOwnerUser>
            >[0]["sort"],
          }),
          ModelAPI.getList<TOwnerTeam>({
            modelType: props.ownerTeamModelType,
            query: ownerQuery as Parameters<
              typeof ModelAPI.getList<TOwnerTeam>
            >[0]["query"],
            limit: LIMIT_PER_PROJECT,
            skip: 0,
            select: {
              _id: true,
              createdAt: true,
              team: {
                _id: true,
                name: true,
              },
            } as Parameters<typeof ModelAPI.getList<TOwnerTeam>>[0]["select"],
            sort: { createdAt: SortOrder.Ascending } as Parameters<
              typeof ModelAPI.getList<TOwnerTeam>
            >[0]["sort"],
          }),
        ]);

        const next: Array<OwnerCircle> = [];

        for (const row of userOwnersResult.data) {
          const rowRecord: Record<string, unknown> = row as unknown as Record<
            string,
            unknown
          >;
          const u: User | undefined = rowRecord["user"] as User | undefined;
          if (!u || !row.id) {
            continue;
          }
          next.push({
            rowId: row.id,
            kind: PeoplePickerKind.User,
            name: u.name?.toString() || u.email?.toString() || "User",
            userId: u.id ?? undefined,
            hasProfilePicture: Boolean(u.profilePictureId),
            email: u.email?.toString(),
            existingId: u._id?.toString() || "",
          });
        }

        for (const row of teamOwnersResult.data) {
          const rowRecord: Record<string, unknown> = row as unknown as Record<
            string,
            unknown
          >;
          const t: Team | undefined = rowRecord["team"] as Team | undefined;
          if (!t || !row.id) {
            continue;
          }
          next.push({
            rowId: row.id,
            kind: PeoplePickerKind.Team,
            name: t.name?.toString() || "Team",
            hasProfilePicture: false,
            existingId: t._id?.toString() || "",
          });
        }

        if (readNumber !== latestReadRef.current) {
          return;
        }

        hasShownOwnersRef.current = true;
        setItems(next);
        setLoadError("");
      } catch (err) {
        if (
          readNumber === latestReadRef.current &&
          (!isBackground || !hasShownOwnersRef.current)
        ) {
          setLoadError(API.getFriendlyMessage(err));
        }
      } finally {
        readsOutRef.current -= 1;

        if (readNumber === latestReadRef.current) {
          setIsLoading(false);
        }
      }
    },
    [
      resourceIdString,
      projectIdString,
      resourceIdField,
      props.ownerUserModelType,
      props.ownerTeamModelType,
    ],
  );

  // The card's own reads: as it loads, and after the reader's own changes.
  const loadOwners: () => Promise<void> =
    useCallback(async (): Promise<void> => {
      await readOwners(false);
    }, [readOwners]);

  useEffect(() => {
    hasShownOwnersRef.current = false;
    setIsLoading(true);
    void loadOwners();
  }, [loadOwners]);

  /*
   * An owner someone else adds or takes off shows without a reload (#12715):
   * the owner tables that announce their changes - an incident's and an
   * alert's - are heard for the project, and the record's owners read again.
   */
  useOwnersFollowChanges({
    ownerUserModelType: props.ownerUserModelType,
    ownerTeamModelType: props.ownerTeamModelType,
    isEnabled: Boolean(projectIdString),
    getOwnerRowIdsOnShow: (): ReadonlySet<string> => {
      return new Set(
        itemsRef.current.map((item: OwnerCircle): string => {
          return toOwnerRowKey(item.rowId);
        }),
      );
    },
    isReadInFlight: (): boolean => {
      return readsOutRef.current > 0;
    },
    refresh: (): Promise<void> => {
      return readOwners(true);
    },
  });

  const takenKeys: Set<string> = useMemo(() => {
    return new Set(
      items.map((i: OwnerCircle) => {
        return getPeoplePickerOptionKey(i.kind, i.existingId);
      }),
    );
  }, [items]);

  const handleRemoveConfirm: () => Promise<void> = async (): Promise<void> => {
    if (!confirmRemove) {
      return;
    }

    setIsRemoving(true);
    setRemoveError("");

    try {
      if (confirmRemove.kind === PeoplePickerKind.User) {
        await ModelAPI.deleteItem<TOwnerUser>({
          modelType: props.ownerUserModelType,
          id: confirmRemove.rowId,
        });
      } else {
        await ModelAPI.deleteItem<TOwnerTeam>({
          modelType: props.ownerTeamModelType,
          id: confirmRemove.rowId,
        });
      }

      setConfirmRemove(null);
      await loadOwners();
    } catch (err) {
      setRemoveError(API.getFriendlyMessage(err));
    } finally {
      setIsRemoving(false);
    }
  };

  const userCount: number = useMemo(() => {
    return items.filter((i: OwnerCircle) => {
      return i.kind === PeoplePickerKind.User;
    }).length;
  }, [items]);

  const teamCount: number = useMemo(() => {
    return items.filter((i: OwnerCircle) => {
      return i.kind === PeoplePickerKind.Team;
    }).length;
  }, [items]);

  const countLabel: string = useMemo(() => {
    if (items.length === 0) {
      return "";
    }
    const parts: Array<string> = [];
    if (userCount > 0) {
      parts.push(
        translator.translatePlural(
          { one: "{{count}} person", other: "{{count}} people" },
          userCount,
        ),
      );
    }
    if (teamCount > 0) {
      parts.push(
        translator.translatePlural(
          { one: "{{count}} team", other: "{{count}} teams" },
          teamCount,
        ),
      );
    }
    return parts.join(" · ");
  }, [items.length, userCount, teamCount, translator.language]);

  // The resource's noun as it reads in the middle of a sentence.
  const resourceName: TranslatableTerm = translatableTerm(resourceDisplayName, {
    inSentence: true,
  });

  const addOwnerText: string =
    translator.translateText(OWNERS_ADD_BUTTON_TEXT) || OWNERS_ADD_BUTTON_TEXT;

  const titleNode: ReactElement = (
    <span className="inline-flex items-center gap-2">
      {/*
       * Every record's Owners page is where a newcomer first meets the
       * word, so the title says what an owner is (DefinedTerm).
       */}
      <DefinedTerm term={GlossaryTerm.Owner}>
        {translator.translateText("Owners")}
      </DefinedTerm>
      {items.length > 0 && (
        <span className="inline-flex items-center justify-center min-w-[1.5rem] h-6 px-2 rounded-full bg-indigo-50 text-indigo-700 text-xs font-semibold ring-1 ring-inset ring-indigo-100">
          {formatReaderNumber(items.length)}
        </span>
      )}
    </span>
  );

  const descriptionNode: ReactElement = (
    <span>
      {props.description
        ? translator.translateText(props.description)
        : translator.translateTemplate(
            "People and teams responsible for this {{resourceName}}. They are notified about changes.",
            { resourceName: resourceName },
          )}
      {countLabel && <span className="ml-1 text-gray-500">· {countLabel}</span>}
    </span>
  );

  /*
   * The page re-reads its owners after every pick, so the new avatar is
   * there by the time its row leaves the list.
   */
  const searchPopup: ReactElement = (
    <AddOwnersPopup
      popup={popup}
      target={target}
      ownerKeys={takenKeys}
      onOwnersChanged={loadOwners}
      ariaLabel={OWNERS_ADD_BUTTON_TEXT}
    />
  );

  const lockReason: string = addGate.isAllowed
    ? ""
    : addGate.disabledReason || "";

  return (
    <Card title={titleNode} description={descriptionNode}>
      <>
        {isLoading ? (
          <div className="flex items-center justify-center py-6">
            <CardListSkeleton count={2} lines={1} />
          </div>
        ) : items.length === 0 ? (
          <div className="rounded-xl border border-dashed border-gray-200 bg-gray-50/60 px-6 py-8 flex flex-col items-center text-center">
            <div className="h-12 w-12 rounded-full bg-white ring-1 ring-gray-200 flex items-center justify-center shadow-sm mb-3">
              <Icon
                icon={IconProp.User}
                size={SizeProp.Large}
                className="h-6 w-6 text-gray-400"
              />
            </div>
            <div className="text-sm font-medium text-gray-900">
              {translator.translateText("No owners yet")}
            </div>
            <div className="text-xs text-gray-500 mt-1 max-w-xs">
              {props.emptyDescription
                ? translator.translateText(props.emptyDescription)
                : translator.translateTemplate(
                    "Add a teammate or a team so they get notified about changes to this {{resourceName}}.",
                    { resourceName: resourceName },
                  )}
            </div>
            <div ref={popup.anchorRef} className="mt-4 inline-block">
              {lockReason ? (
                <Tooltip text={lockReason} isTextTranslated={true}>
                  {/*
                   * Locked: still on screen, saying why. A disabled button
                   * takes no pointer or focus, so the wrapper carries the
                   * tooltip and the keyboard's stop.
                   */}
                  <span
                    tabIndex={0}
                    data-testid="owners-add-locked"
                    className="inline-flex rounded-md focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 focus-visible:ring-offset-1"
                  >
                    <button
                      type="button"
                      disabled={true}
                      aria-disabled={true}
                      className={`pointer-events-none ${OWNERS_ADD_BUTTON_CLASS_NAME} ${getRestingClassName(OWNERS_ADD_BUTTON_IDLE_CLASS_NAME)} ${BUTTON_DISABLED_CLASS_NAME}`}
                    >
                      <Icon
                        icon={IconProp.Lock}
                        className="h-3.5 w-3.5"
                        size={SizeProp.Small}
                      />
                      <span>{addOwnerText}</span>
                    </button>
                  </span>
                </Tooltip>
              ) : (
                <button
                  type="button"
                  data-testid="owners-add"
                  {...getAnchoredPopupTriggerProps(popup)}
                  className={`${OWNERS_ADD_BUTTON_CLASS_NAME} ${
                    popup.isPopupOpen
                      ? OWNERS_ADD_BUTTON_OPEN_CLASS_NAME
                      : OWNERS_ADD_BUTTON_IDLE_CLASS_NAME
                  }`}
                >
                  <Icon
                    icon={IconProp.Add}
                    className="h-3.5 w-3.5"
                    size={SizeProp.Small}
                  />
                  <span>{addOwnerText}</span>
                </button>
              )}
            </div>
          </div>
        ) : (
          <div className="flex items-center flex-wrap gap-y-3">
            <div className="flex items-center">
              {items.map((item: OwnerCircle) => {
                return (
                  <OwnerCircleView
                    key={`${item.kind}-${item.rowId.toString()}`}
                    item={item}
                    isOverlapping={true}
                    onRemoveClick={
                      (
                        item.kind === PeoplePickerKind.Team
                          ? mayRemoveTeams
                          : mayRemovePeople
                      )
                        ? () => {
                            setRemoveError("");
                            setConfirmRemove(item);
                          }
                        : undefined
                    }
                  />
                );
              })}
              <div ref={popup.anchorRef} className="relative">
                {lockReason ? (
                  <Tooltip text={lockReason} isTextTranslated={true}>
                    <span
                      tabIndex={0}
                      data-testid="owners-add-locked"
                      className="-ml-2 relative z-10 inline-flex rounded-full focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-400 focus-visible:ring-offset-1"
                    >
                      <button
                        type="button"
                        disabled={true}
                        aria-disabled={true}
                        aria-label={addOwnerText}
                        className={`pointer-events-none flex h-11 w-11 items-center justify-center rounded-full border-2 border-dashed ${getRestingClassName(OWNERS_ADD_CIRCLE_IDLE_CLASS_NAME)} ${BUTTON_DISABLED_CLASS_NAME}`}
                      >
                        <Icon
                          icon={IconProp.Lock}
                          className="h-4 w-4"
                          size={SizeProp.Small}
                        />
                      </button>
                    </span>
                  </Tooltip>
                ) : (
                  <Tooltip text={addOwnerText} isTextTranslated={true}>
                    <button
                      type="button"
                      data-testid="owners-add-circle"
                      {...getAnchoredPopupTriggerProps(popup)}
                      aria-label={addOwnerText}
                      className={`${OWNERS_ADD_CIRCLE_CLASS_NAME} ${
                        popup.isPopupOpen
                          ? OWNERS_ADD_CIRCLE_OPEN_CLASS_NAME
                          : OWNERS_ADD_CIRCLE_IDLE_CLASS_NAME
                      }`}
                    >
                      <Icon
                        icon={IconProp.Add}
                        className="h-5 w-5"
                        size={SizeProp.Five}
                      />
                    </button>
                  </Tooltip>
                )}
              </div>
            </div>
          </div>
        )}

        {searchPopup}

        {loadError && (
          <div className="mt-3 flex items-center gap-2 text-sm text-red-600">
            <Icon
              icon={IconProp.Alert}
              className="h-4 w-4"
              size={SizeProp.Small}
            />
            <span>
              <ErrorInSentence message={loadError} showWhereToLook={true} />
            </span>
          </div>
        )}

        {confirmRemove && (
          <ConfirmModal
            title="Remove owner"
            description={
              <span>
                <TranslatedSentence
                  template={
                    confirmRemove.kind === PeoplePickerKind.Team
                      ? "Are you sure you want to remove {{name}} (Team) as an owner of this {{resourceName}}?"
                      : "Are you sure you want to remove {{name}} as an owner of this {{resourceName}}?"
                  }
                  slots={{
                    name: (
                      <span className="font-semibold text-gray-900">
                        {confirmRemove.name}
                      </span>
                    ),
                  }}
                  values={{ resourceName: resourceName }}
                />
              </span>
            }
            submitButtonText="Remove"
            submitButtonType={ButtonStyleType.DANGER}
            isLoading={isRemoving}
            error={removeError}
            onClose={() => {
              setConfirmRemove(null);
              setRemoveError("");
            }}
            onSubmit={() => {
              void handleRemoveConfirm();
            }}
          />
        )}
      </>
    </Card>
  );
}

export default OwnersCard;
