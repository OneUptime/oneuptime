import {
  UserOverrideFormTeamLimit,
  getUserOverrideFormFields,
  getUserOverrideFormTeamLimitKey,
  prepareUserOverrideForCreate,
  readUserOverridePeople,
} from "../UserOverrides/UserOverrideForm";
import {
  UserOverrideTeamLimit,
  getUserOverrideTeamHint,
  getUserOverrideTeamLimit,
} from "../UserOverrides/UserOverrideTeamLimit";
import useUserOverrideTeamPeople, {
  UserOverrideTeamPeople,
} from "../UserOverrides/UseUserOverrideTeamPeople";
import { ModelAction } from "Common/UI/Utils/PermissionGate";
import {
  UserOverrideEditTarget,
  toUserOverrideEditTarget,
} from "../UserOverrides/UserOverrideFormModal";
import {
  UserOverrideDialogTarget,
  getUserOverrideOverlapKey,
  getUserOverrideSkipCandidates,
} from "../UserOverrides/UserOverrideOverlapCheck";
import UserOverrideOverlapNotice from "../UserOverrides/UserOverrideOverlapNotice";
import {
  UserOverridePolicy,
  addUserOverrideOnPolicies,
} from "../UserOverrides/UserOverridePolicies";
import ScheduleOverrideScopePicker from "../UserOverrides/ScheduleOverrideScopePicker";
import {
  ScheduleOverrideScope,
  findScheduleOverrideScope,
  getScheduleOverrideScopeKey,
  getScheduleOverrideTarget,
} from "../UserOverrides/ScheduleOverrideScopes";
import OnCallDutyPolicyUserOverride from "Common/Models/DatabaseModels/OnCallDutyPolicyUserOverride";
import BadDataException from "Common/Types/Exception/BadDataException";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import { UserOverrideTimes } from "Common/Types/OnCallDutyPolicy/UserOverrideOverlap";
import { UserOverrideScope } from "Common/Types/OnCallDutyPolicy/UserOverrideUtil";
import { CategoryCheckboxOption } from "Common/UI/Components/CategoryCheckbox/CategoryCheckboxTypes";
import { FormType, ModelField } from "Common/UI/Components/Forms/ModelForm";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import { translateValidationMessage } from "Common/UI/Components/Forms/Validation";
import ModelFormModal from "Common/UI/Components/ModelFormModal/ModelFormModal";
import ProjectUtil from "Common/UI/Utils/Project";
import UserUtil from "Common/UI/Utils/User";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import OnCallDutyPolicy from "Common/Models/DatabaseModels/OnCallDutyPolicy";
import { SharedNameKind } from "Common/Types/Database/SharedNames";
import { useSharedNameFacts } from "Common/UI/Utils/SharedNameFactsReads";
import {
  SharedNameFacts,
  SharedNameMark,
  getSharedNameMarks,
  getSharedNameOptionKey,
} from "Common/UI/Utils/SharedNameOptions";
import {
  SharedNameDetail,
  SharedNamePill,
} from "Common/UI/Components/Dropdown/SharedNameOptionLines";
import React, {
  FunctionComponent,
  MutableRefObject,
  ReactElement,
  useMemo,
  useRef,
  useState,
} from "react";

/*
 * "SKIP UNTIL..." ON A PERSON IN A SCHEDULE LAYER.
 *
 * Where people look when somebody goes on holiday: the person's row in the
 * rotation. It opens the Add User Override form - the one form for time
 * away (UserOverrideForm) - with them as "Who is away?", the rotation as
 * "Who covers?", and starting now, so all that is left is when they are
 * back. Saved as it opens, it skips them: each of their turns in this
 * schedule goes to the next person in the rotation who is not away, and
 * they are back in their usual place afterwards. Picking somebody under
 * "Who covers?" makes it a named cover instead.
 *
 * It is for this schedule, as every override added from one is unless
 * "Applies to" says otherwise (ScheduleOverrideScopes, issue #16273): for
 * somebody on holiday, "All policies" skips them in every schedule they are
 * in. Wherever it applies, it is listed on this schedule's Overrides page,
 * where End Now brings them back early.
 *
 * A reader whose permission covers neither this schedule nor every policy,
 * but several of the policies that use it, ticks those under "On-call
 * policies" instead, every one ticked to start with: the skip is added on
 * each. Where the server allows nothing, the page locks each row's button
 * and says why, and this dialog never opens.
 *
 * The dialog names the person "Who is away?" holds - "Skip Alex Kim" - and
 * follows it when it is changed, so the title and the button never name
 * somebody the form will not skip. The description says only what the
 * fields do not: how to end it early. It is true whoever covers.
 *
 * Under Ends it says, as the times are picked, what they overlap (issue
 * #7898), as Add User Override does (UserOverrideOverlapNotice): another
 * override of the same person in the same scope holds the form back, with
 * "Edit that override", which the page opens in this dialog's place
 * (onEditOverride); one of another scope is said plainly. Added on several
 * policies, each is asked about, and a conflict names its policy.
 */

export interface ComponentProps {
  // The person to skip, and how the dialog names them.
  userId: string;
  name: string;
  /*
   * The names of the other people the page knows - everybody on the
   * schedule's layers - by user id, so the dialog can name whoever "Who is
   * away?" is changed to.
   */
  nameById?: Record<string, string> | undefined;
  // The schedule whose layer they are in.
  onCallDutyPolicyScheduleId: ObjectID;
  // Where the reader may add the skip, the one it starts on first.
  scopes: Array<ScheduleOverrideScope>;
  onClose: () => void;
  // Saved: the page reads the overrides again.
  onSkipped: () => void;
  /*
   * "Edit that override" under Ends, on a conflict: the page opens that
   * override's Edit in this dialog's place. Left out, it is not offered.
   */
  onEditOverride?: ((target: UserOverrideEditTarget) => void) | undefined;
}

// The form value that holds the policies ticked under "On-call policies".
export const SKIP_POLICIES_FIELD_KEY: string = "onCallDutyPolicyIds";

export const SKIP_NO_POLICY_PICKED_MESSAGE: string = translationKey(
  "Tick at least one on-call policy.",
);

/*
 * The policies to tick, when the skip may go on several policies and nowhere
 * wider: neither on the schedule nor on every policy. None otherwise.
 */
export function getSkipPolicies(
  scopes: Array<ScheduleOverrideScope>,
): Array<UserOverridePolicy> {
  const policies: Array<UserOverridePolicy> = scopes.flatMap(
    (scope: ScheduleOverrideScope): Array<UserOverridePolicy> => {
      return scope.policy ? [scope.policy] : [];
    },
  );

  return policies.length > 1 && policies.length === scopes.length
    ? policies
    : [];
}

// The policies a form's values have ticked, of `policies`, in their order.
export function getPickedSkipPolicies(data: {
  values: unknown;
  policies: Array<UserOverridePolicy>;
}): Array<UserOverridePolicy> {
  const record: Record<string, unknown> =
    data.values && typeof data.values === "object"
      ? (data.values as Record<string, unknown>)
      : {};
  const ticked: unknown = record[SKIP_POLICIES_FIELD_KEY];

  if (!Array.isArray(ticked)) {
    return [];
  }

  return data.policies.filter((policy: UserOverridePolicy): boolean => {
    return ticked.some((value: unknown): boolean => {
      return (
        typeof value === "string" &&
        value.toLowerCase() === policy.id.toLowerCase()
      );
    });
  });
}

/*
 * The name of the person the dialog skips: whoever "Who is away?" holds -
 * the person whose row it was opened from, or somebody it was changed to -
 * or null while it holds nobody, or somebody the page cannot name.
 */
export function getSkippedPersonName(data: {
  awayUserId: string | null;
  person: { userId: string; name: string };
  nameById?: Record<string, string> | undefined;
}): string | null {
  if (!data.awayUserId) {
    return null;
  }

  const awayUserId: string = data.awayUserId.toLowerCase();

  if (awayUserId === data.person.userId.toLowerCase()) {
    return data.person.name || null;
  }

  const nameById: Record<string, string> = data.nameById || {};

  for (const userId in nameById) {
    if (userId.toLowerCase() === awayUserId) {
      return nameById[userId] || null;
    }
  }

  return null;
}

const SkipLayerUserModal: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  // Who "Who is away?" would start as anywhere else: the person signed in.
  const currentUserId: string = UserUtil.getUserId()?.toString() || "";

  // Who "Who is away?" holds now: the person whose row it was, until changed.
  const [awayUserId, setAwayUserId] = useState<string | null>(props.userId);

  // Where the skip applies, by its key; none picked, it is the first offered.
  const [pickedScopeKey, setPickedScopeKey] = useState<string | null>(null);

  const scope: ScheduleOverrideScope | undefined = findScheduleOverrideScope(
    props.scopes,
    pickedScopeKey,
  );

  /*
   * The policies ticked under "On-call policies", for a reader who may add
   * it on several of them and nowhere wider: one override on each. None for
   * everyone else, who picks where it applies.
   */
  const policies: Array<UserOverridePolicy> = getSkipPolicies(props.scopes);

  /*
   * Policies named alike before names were held to one policy each
   * (#10314): each wears its list's pill, and what sets it apart under its
   * name - read on their own, since the policies come by their names alone.
   */
  const policyFacts: Map<string, SharedNameFacts> = useSharedNameFacts(
    OnCallDutyPolicy,
    policies,
  );
  const policyMarks: Map<string, SharedNameMark> = getSharedNameMarks(
    policies.map((policy: UserOverridePolicy) => {
      return {
        value: policy.id,
        label: policy.name,
        sharedName: policyFacts.get(policy.id) || {
          kind: SharedNameKind.OnCallPolicy,
        },
      };
    }),
    translator,
  );
  // What the fields are rebuilt for once what sets each twin apart is read.
  const policyMarksSignature: string = Array.from(policyMarks.entries())
    .map(([id, mark]: [string, SharedNameMark]): string => {
      return `${id}:${mark.detail || ""}`;
    })
    .join("|");

  /*
   * The policies a save has added the skip on so far. A save that fails
   * part way says why in place of the form; closed then, the page reads
   * the overrides again, so the ones added show.
   */
  const savedPolicyIds: MutableRefObject<Set<string>> = useRef<Set<string>>(
    new Set<string>(),
  );

  /*
   * What each question asked under Ends found (issue #7898): whether the
   * skip, on each policy it is added on, overlaps an override it may not.
   * Ends is checked against it when the form is sent.
   */
  const knownConflicts: MutableRefObject<Map<string, boolean>> = useRef<
    Map<string, boolean>
  >(new Map<string, boolean>());

  // The latest callback, for the fields made once per person.
  const onEditOverrideRef: MutableRefObject<ComponentProps["onEditOverride"]> =
    useRef<ComponentProps["onEditOverride"]>(props.onEditOverride);
  onEditOverrideRef.current = props.onEditOverride;

  /*
   * For a reader who manages the user overrides of their own team's people
   * only (issue #9733): the pickers offer those people, saying why, and
   * somebody outside them - the person whose row it was opened from - is
   * said under "Who is away?" before anything is sent (UserOverrideTeamLimit).
   */
  const teamLimit: UserOverrideTeamLimit | null = getUserOverrideTeamLimit({
    action: ModelAction.Create,
    isGlobal: scope?.kind === UserOverrideScope.Global,
  });

  const teamPeople: UserOverrideTeamPeople = useUserOverrideTeamPeople({
    teamIds: teamLimit ? teamLimit.teamIds : null,
    withMembers: true,
  });

  const formTeamLimit: UserOverrideFormTeamLimit | undefined = teamLimit
    ? {
        teamIds: teamLimit.teamIds,
        hint: teamPeople.teamNames
          ? getUserOverrideTeamHint({
              translator: translator,
              teamNames: teamPeople.teamNames,
            })
          : null,
        memberIds: teamPeople.memberIds,
      }
    : undefined;

  // What the fields are rebuilt for when the team limit is known.
  const teamLimitSignature: string =
    getUserOverrideFormTeamLimitKey(formTeamLimit);

  const formFields: Array<ModelField<OnCallDutyPolicyUserOverride>> =
    useMemo((): Array<ModelField<OnCallDutyPolicyUserOverride>> => {
      // The overrides the values would add: one where it applies, or one per policy ticked.
      const candidatesOf: (values: unknown) => Array<UserOverrideTimes> = (
        values: unknown,
      ): Array<UserOverrideTimes> => {
        return getUserOverrideSkipCandidates({
          values: values,
          targets: (policies.length > 0
            ? getPickedSkipPolicies({ values, policies }).map(
                (policy: UserOverridePolicy): ScheduleOverrideScope => {
                  return { kind: UserOverrideScope.Policy, policy: policy };
                },
              )
            : scope
              ? [scope]
              : []
          ).map((target: ScheduleOverrideScope): UserOverrideDialogTarget => {
            return getScheduleOverrideTarget(
              target,
              props.onCallDutyPolicyScheduleId.toString(),
            );
          }),
        });
      };

      const fields: Array<ModelField<OnCallDutyPolicyUserOverride>> =
        getUserOverrideFormFields<OnCallDutyPolicyUserOverride>({
          currentUserId: currentUserId,
          awayUserId: props.userId,
          scope: policies.length > 0 ? undefined : scope?.kind,
          teamLimit: formTeamLimit,
          /*
           * Under Ends, as Add User Override says it: what the times picked
           * overlap, as soon as they are picked - a conflict holds the form
           * back, with Edit that override; one of another scope is said
           * plainly.
           */
          isKnownOverlap: (values: unknown): boolean => {
            return candidatesOf(values).some(
              (candidate: UserOverrideTimes): boolean => {
                return Boolean(
                  knownConflicts.current.get(
                    getUserOverrideOverlapKey(candidate),
                  ),
                );
              },
            );
          },
          getEndsFooter: (values: unknown, error?: string): ReactElement => {
            return (
              <UserOverrideOverlapNotice
                candidates={candidatesOf(values)}
                fieldError={error}
                onChecked={(key: string, isConflict: boolean) => {
                  knownConflicts.current.set(key, isConflict);
                }}
                onEditOverride={
                  onEditOverrideRef.current
                    ? (other: OnCallDutyPolicyUserOverride) => {
                        const target: UserOverrideEditTarget | null =
                          toUserOverrideEditTarget(other);

                        if (target) {
                          onEditOverrideRef.current?.(target);
                        }
                      }
                    : undefined
                }
              />
            );
          },
        });

      if (policies.length === 0) {
        return fields;
      }

      fields.push({
        overrideField: { onCallDutyPolicyId: true },
        overrideFieldKey: SKIP_POLICIES_FIELD_KEY,
        formOnly: true,
        title: "On-call policies",
        description:
          "The ones you may add user overrides on. Untick any it should leave alone.",
        fieldType: FormFieldSchemaType.CategoryCheckbox,
        required: true,
        dataTestId: "skip-layer-user-policies",
        categoryCheckboxProps: {
          categories: [],
          // A policy's name is the project's own: shown as written.
          options: policies.map(
            (policy: UserOverridePolicy): CategoryCheckboxOption => {
              const mark: SharedNameMark | undefined = policyMarks.get(
                getSharedNameOptionKey(policy.id),
              );

              return {
                value: policy.id,
                label: mark ? (
                  <span className="inline-flex flex-col">
                    <span className="inline-flex flex-wrap items-center gap-2">
                      <span>{policy.name}</span>
                      <SharedNamePill mark={mark} />
                    </span>
                    <SharedNameDetail
                      mark={mark}
                      className="text-xs font-normal text-gray-500"
                    />
                  </span>
                ) : (
                  <span>{policy.name}</span>
                ),
              };
            },
          ),
        },
        customValidation: (values: unknown): string | null => {
          return getPickedSkipPolicies({ values, policies }).length > 0
            ? null
            : translateValidationMessage(SKIP_NO_POLICY_PICKED_MESSAGE);
        },
      });

      return fields;
    }, [
      currentUserId,
      props.userId,
      props.onCallDutyPolicyScheduleId.toString(),
      scope ? getScheduleOverrideScopeKey(scope) : "",
      policies
        .map((policy: UserOverridePolicy): string => {
          return policy.id;
        })
        .join(","),
      teamLimitSignature,
      policyMarksSignature,
    ]);

  const skippedName: string | null = getSkippedPersonName({
    awayUserId,
    person: { userId: props.userId, name: props.name },
    nameById: props.nameById,
  });

  /*
   * "Skip Alex Kim" on the title and the button. With nobody under "Who is
   * away?", or somebody the page cannot name, the title is the button the
   * dialog was opened with, and the button saves.
   */
  const skipText: string | null = skippedName
    ? translator.translateTemplate("Skip {{name}}", { name: skippedName })
    : null;

  if (!scope) {
    return <></>;
  }

  return (
    <ModelFormModal<OnCallDutyPolicyUserOverride>
      title={skipText || (translator.translateText("Skip until…") as string)}
      isTitleTranslated={true}
      name="Skip in the rotation"
      description="To end it early, choose End Now on this schedule's Overrides page."
      beforeFormElement={
        policies.length > 0 ? undefined : (
          <ScheduleOverrideScopePicker
            scopes={props.scopes}
            selected={scope}
            onChange={(next: ScheduleOverrideScope) => {
              setPickedScopeKey(getScheduleOverrideScopeKey(next));
            }}
          />
        )
      }
      modelType={OnCallDutyPolicyUserOverride}
      submitButtonText={skipText || "Save"}
      onClose={() => {
        if (savedPolicyIds.current.size > 0) {
          props.onSkipped();
          return;
        }

        props.onClose();
      }}
      onSuccess={() => {
        props.onSkipped();
      }}
      initialValues={
        policies.length > 0
          ? ({
              [SKIP_POLICIES_FIELD_KEY]: policies.map(
                (policy: UserOverridePolicy): string => {
                  return policy.id;
                },
              ),
            } as unknown as JSONObject)
          : undefined
      }
      onBeforeCreate={async (
        item: OnCallDutyPolicyUserOverride,
        _miscDataProps: JSONObject,
        values: JSONObject,
      ): Promise<OnCallDutyPolicyUserOverride> => {
        const projectId: ObjectID = ProjectUtil.getCurrentProjectId()!;

        if (policies.length === 0) {
          const target: UserOverrideDialogTarget = getScheduleOverrideTarget(
            scope,
            props.onCallDutyPolicyScheduleId.toString(),
          );

          return prepareUserOverrideForCreate(item, {
            projectId: projectId,
            onCallDutyPolicyId: target.onCallDutyPolicyId
              ? new ObjectID(target.onCallDutyPolicyId)
              : undefined,
            onCallDutyPolicyScheduleId: target.onCallDutyPolicyScheduleId
              ? new ObjectID(target.onCallDutyPolicyScheduleId)
              : undefined,
          });
        }

        const override: OnCallDutyPolicyUserOverride =
          prepareUserOverrideForCreate(item, { projectId: projectId });

        /*
         * One override on each policy: those before the last are added
         * here, and the form adds the last, as it adds any override.
         */
        const picked: Array<UserOverridePolicy> = getPickedSkipPolicies({
          values,
          policies,
        });

        if (picked.length === 0) {
          throw new BadDataException(
            translateValidationMessage(SKIP_NO_POLICY_PICKED_MESSAGE),
          );
        }

        await addUserOverrideOnPolicies({
          override: override,
          onCallDutyPolicyIds: picked
            .slice(0, -1)
            .map((policy: UserOverridePolicy): string => {
              return policy.id;
            }),
          saved: savedPolicyIds.current,
        });

        override.onCallDutyPolicyId = new ObjectID(
          picked[picked.length - 1]!.id,
        );

        return override;
      }}
      formProps={{
        name: "Skip in the rotation",
        modelType: OnCallDutyPolicyUserOverride,
        id: "skip-layer-user-form",
        formType: FormType.Create,
        fields: formFields,
        onChange: (values: unknown): void => {
          setAwayUserId(readUserOverridePeople(values).awayUserId);
        },
      }}
    />
  );
};

export default SkipLayerUserModal;
