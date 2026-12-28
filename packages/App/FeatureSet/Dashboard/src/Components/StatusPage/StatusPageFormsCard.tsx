import Form from "Common/Models/DatabaseModels/Form";
import StatusPage from "Common/Models/DatabaseModels/StatusPage";
import Route from "Common/Types/API/Route";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { PlanType } from "Common/Types/Billing/SubscriptionPlan";
import { Yellow } from "Common/Types/BrandColors";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import { StatusPageAccess } from "Common/Types/StatusPage/StatusPageAccess";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import Button, { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
import Dropdown, {
  DropdownOption,
  DropdownValue,
} from "Common/UI/Components/Dropdown/Dropdown";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import { ErrorInSentence } from "Common/UI/Components/ErrorMessage/ErrorSentence";
import Link from "Common/UI/Components/Link/Link";
import {
  getPlanNeededToChangeColumn,
  getPlanNeededToWriteColumn,
} from "Common/UI/Components/ModelSwitch/ModelSwitchUtil";
import Pill from "Common/UI/Components/Pill/Pill";
import SaveStatus from "Common/UI/Components/SaveStatus/SaveStatus";
import useSaveOnChange, {
  SaveOnChange,
} from "Common/UI/Components/SaveStatus/useSaveOnChange";
import DetailListSkeleton from "Common/UI/Components/Skeleton/DetailListSkeleton";
import Tooltip from "Common/UI/Components/Tooltip/Tooltip";
import API from "Common/UI/Utils/API/API";
import DropdownUtil from "Common/UI/Utils/Dropdown";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import PermissionGate, {
  PermissionGateResult,
} from "Common/UI/Utils/PermissionGate";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useId,
  useMemo,
  useState,
} from "react";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import StatusPageFormsCopy, {
  isSameFormIdList,
  STATUS_PAGE_FORMS_CARD_TEST_ID,
  STATUS_PAGE_FORMS_PICKER_TEST_ID,
  STATUS_PAGE_FORMS_PLAN_LEFTOVER_TEST_ID,
  STATUS_PAGE_FORMS_REMOVE_TEST_ID,
} from "./StatusPageFormsCopy";
import {
  getAccessOfStatusPage,
  STATUS_PAGE_ACCESS_SELECT,
} from "./useStatusPageAccess";

/*
 * Status Page -> Settings -> Forms: attach one or more project forms to this
 * status page. Saves immediately on change (like Downtime Monitor Statuses)
 * with no extra Edit modal.
 */

export interface ComponentProps {
  statusPageId: ObjectID;
}

const getFormId: (form: Form) => string = (form: Form): string => {
  return form._id?.toString() || form.id?.toString() || "";
};

const getFormIds: (forms: Array<Form>) => Array<string> = (
  forms: Array<Form>,
): Array<string> => {
  return forms.map(getFormId).filter((id: string): boolean => {
    return Boolean(id);
  });
};

interface InnerPickerProps {
  statusPageId: ObjectID;
  hasPrivateUserSession: boolean;
  initialForms: Array<Form>;
  projectForms: Array<Form>;
  /*
   * Whether the project's forms were read: the list is refused to a reader
   * without Form read, and to every reader below the plan that sells forms.
   */
  isProjectFormsRead: boolean;
}

const StatusPageFormsPicker: FunctionComponent<InnerPickerProps> = (
  props: InnerPickerProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const id: string = useId();
  const labelId: string = `status-page-forms-label-${id}`;

  const statusPageModel: StatusPage = useMemo((): StatusPage => {
    return new StatusPage();
  }, []);

  const updateGate: PermissionGateResult = PermissionGate.checkColumnUpdate(
    statusPageModel,
    "forms",
  );

  /*
   * The plan attaching forms needs, while the project is below it (null on
   * the plan, and with billing off). Below it the status page shows no
   * forms (StatusPageForms), and the server takes one change of the
   * column: every form taken off, the empty list - a paid feature can
   * always be switched off (PlanGatedColumnDefault). Taking one off and
   * leaving the rest attached still needs the plan. So the picker is
   * locked there, with the plan's pill beside it as on every setting a
   * plan sells, and forms a trial or a higher plan left attached come off
   * together with Remove Forms (#13480).
   */
  const planNeeded: PlanType | null = getPlanNeededToChangeColumn(
    statusPageModel,
    "forms",
  );
  const isDisabled: boolean = !updateGate.isAllowed || Boolean(planNeeded);

  /*
   * The project's forms come last, so they win: read on the Form itself,
   * they carry whether each form takes submissions and asks its visitors to
   * sign in, which the notices below read. For a reader the forms list is
   * refused to (no Form read, or a plan below Growth), an attached form
   * shows its name only, and no notice.
   */
  const knownForms: Map<string, Form> = useMemo((): Map<string, Form> => {
    const map: Map<string, Form> = new Map();

    for (const form of [...props.initialForms, ...props.projectForms]) {
      const formId: string = getFormId(form);

      if (formId) {
        map.set(formId, form);
      }
    }

    return map;
  }, [props.initialForms, props.projectForms]);

  const setting: SaveOnChange<Array<string>> = useSaveOnChange<Array<string>>({
    initialValue: getFormIds(props.initialForms),
    isSame: isSameFormIdList,
    save: async (formIds: Array<string>): Promise<void> => {
      await ModelAPI.updateById<StatusPage>({
        modelType: StatusPage,
        id: props.statusPageId,
        data: { forms: [...formIds] } as JSONObject,
      });
    },
  });

  const options: Array<DropdownOption> = useMemo((): Array<DropdownOption> => {
    const listed: Array<Form> =
      props.projectForms.length > 0 ? props.projectForms : props.initialForms;

    const offered: Array<DropdownOption> =
      DropdownUtil.getDropdownOptionsFromEntityArray<Form>({
        array: listed,
        labelField: "name",
        valueField: "_id",
      });

    const offeredIds: Set<string> = new Set(
      offered.map((option: DropdownOption): string => {
        return String(option.value);
      }),
    );

    const missing: Array<Form> = getFormIds(props.initialForms)
      .filter((formId: string): boolean => {
        return !offeredIds.has(formId);
      })
      .map((formId: string): Form => {
        return knownForms.get(formId)!;
      });

    return [
      ...offered,
      ...DropdownUtil.getDropdownOptionsFromEntityArray<Form>({
        array: missing,
        labelField: "name",
        valueField: "_id",
      }),
    ];
  }, [props.projectForms, props.initialForms, knownForms]);

  const selectedOptions: Array<DropdownOption> =
    useMemo((): Array<DropdownOption> => {
      const byValue: Map<string, DropdownOption> = new Map(
        options.map((option: DropdownOption): [string, DropdownOption] => {
          return [String(option.value), option];
        }),
      );

      return setting.value
        .map((formId: string): DropdownOption | undefined => {
          return byValue.get(formId);
        })
        .filter((option: DropdownOption | undefined): boolean => {
          return Boolean(option);
        }) as Array<DropdownOption>;
    }, [options, setting.value]);

  const selectedForms: Array<Form> = useMemo((): Array<Form> => {
    return setting.value
      .map((formId: string): Form | undefined => {
        return knownForms.get(formId);
      })
      .filter((form: Form | undefined): boolean => {
        return Boolean(form);
      }) as Array<Form>;
  }, [setting.value, knownForms]);

  const hasSignInFormWithoutPrivateUsers: boolean =
    !props.hasPrivateUserSession &&
    selectedForms.some((form: Form): boolean => {
      return form.requireSignIn === true;
    });

  const hasDisabledSelectedForm: boolean = selectedForms.some(
    (form: Form): boolean => {
      return form.isEnabled === false;
    },
  );

  /*
   * Forms still attached below the plan, shown to someone who may change
   * them: what the page shows its visitors (nothing), and Remove Forms.
   * Only while taking every form off needs no plan, which is the rule the
   * server holds the write to (getPlanNeededToWriteColumn).
   */
  const isPlanLeftover: boolean =
    Boolean(planNeeded) &&
    updateGate.isAllowed &&
    setting.value.length > 0 &&
    !getPlanNeededToWriteColumn(statusPageModel, "forms", []);

  // Every form off at once: the one change the server takes below the plan.
  const removeAllForms: () => void = (): void => {
    setting.change([]);
  };

  const handleChange: (
    value: DropdownValue | Array<DropdownValue> | null,
  ) => void = (value: DropdownValue | Array<DropdownValue> | null): void => {
    if (isDisabled) {
      return;
    }

    const nextIds: Array<string> = Array.isArray(value)
      ? value
          .map((item: DropdownValue): string => {
            return String(item);
          })
          .filter(Boolean)
      : value
        ? [String(value)]
        : [];

    setting.change(nextIds);
  };

  const formsRoute: Route = RouteUtil.populateRouteParams(
    RouteMap[PageMap.FORMS] as Route,
  );

  const pickerElement: ReactElement = (
    <div data-testid={STATUS_PAGE_FORMS_PICKER_TEST_ID}>
      <Dropdown
        key={setting.revision}
        id={id}
        ariaLabelledby={labelId}
        isMultiSelect={true}
        options={options}
        value={selectedOptions}
        placeholder={StatusPageFormsCopy.pickerPlaceholder}
        disabled={isDisabled}
        onChange={handleChange}
      />
    </div>
  );

  return (
    <div
      className="space-y-3"
      data-testid={`${STATUS_PAGE_FORMS_PICKER_TEST_ID}-row`}
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex items-center gap-2">
          <label
            id={labelId}
            htmlFor={id}
            className="text-sm font-medium text-gray-900"
          >
            {translator.translateText(StatusPageFormsCopy.pickerLabel)}
          </label>
          {planNeeded ? (
            <Pill
              color={Yellow}
              text={translator.translateTemplate("{{planName}} Plan", {
                planName: planNeeded,
              })}
              isUserContent={true}
            />
          ) : (
            <></>
          )}
        </div>
        <SaveStatus
          state={setting.saveState}
          dataTestId={`${STATUS_PAGE_FORMS_PICKER_TEST_ID}-status`}
        />
      </div>

      {!updateGate.isAllowed && updateGate.disabledReason ? (
        <Tooltip text={updateGate.disabledReason} isTextTranslated={true}>
          <div>{pickerElement}</div>
        </Tooltip>
      ) : (
        pickerElement
      )}

      <p className="text-xs text-gray-500">
        {translator.translateText(StatusPageFormsCopy.pickerDescription)}
      </p>

      {isPlanLeftover && planNeeded ? (
        <div
          className="space-y-3"
          data-testid={STATUS_PAGE_FORMS_PLAN_LEFTOVER_TEST_ID}
        >
          <Alert
            type={AlertType.WARNING}
            title={translator.translateTemplate(
              StatusPageFormsCopy.planLeftoverNotice,
              { planName: planNeeded },
            )}
          />
          <div>
            <Button
              title={StatusPageFormsCopy.removeFormsButton}
              buttonStyle={ButtonStyleType.NORMAL}
              icon={IconProp.Close}
              dataTestId={STATUS_PAGE_FORMS_REMOVE_TEST_ID}
              onClick={removeAllForms}
            />
          </div>
        </div>
      ) : (
        <></>
      )}

      {/*
       * Only where the project's forms were read: below the plan, or without
       * Form read, the list is refused, and the project may well have forms.
       */}
      {props.isProjectFormsRead &&
      props.projectForms.length === 0 &&
      selectedForms.length === 0 ? (
        <p className="text-xs text-gray-500">
          {translator.translateText(StatusPageFormsCopy.noFormsYet)}{" "}
          <Link
            to={formsRoute}
            className="font-medium text-indigo-600 hover:text-indigo-500"
          >
            {translator.translateText(StatusPageFormsCopy.openFormsLink)}
          </Link>
        </p>
      ) : (
        <></>
      )}

      {hasSignInFormWithoutPrivateUsers ? (
        <Alert
          type={AlertType.INFO}
          title={StatusPageFormsCopy.publicPageSignInFormNotice}
          dataTestId="status-page-forms-public-signin-notice"
        />
      ) : (
        <></>
      )}

      {hasDisabledSelectedForm ? (
        <Alert
          type={AlertType.WARNING}
          title={StatusPageFormsCopy.disabledFormNotice}
          dataTestId="status-page-forms-disabled-notice"
        />
      ) : (
        <></>
      )}

      {setting.error ? (
        <Alert
          type={AlertType.DANGER}
          title={
            <span>
              <ErrorInSentence message={setting.error} showWhereToLook={true} />
            </span>
          }
          dataTestId={`${STATUS_PAGE_FORMS_PICKER_TEST_ID}-error`}
        />
      ) : (
        <></>
      )}
    </div>
  );
};

const StatusPageFormsCard: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const [statusPage, setStatusPage] = useState<StatusPage | null>(null);
  const [projectForms, setProjectForms] = useState<Array<Form>>([]);
  const [isProjectFormsRead, setIsProjectFormsRead] = useState<boolean>(false);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [error, setError] = useState<string>("");

  useEffect(() => {
    let isCurrent: boolean = true;

    const load: () => Promise<void> = async (): Promise<void> => {
      setIsLoading(true);
      setError("");

      try {
        const [loadedPage, formsList]: [
          StatusPage | null,
          ListResult<Form> | null,
        ] = await Promise.all([
          ModelAPI.getItem<StatusPage>({
            modelType: StatusPage,
            id: props.statusPageId,
            /*
             * Which forms the page attaches, by id and name: all a
             * relation reads of a form, for every reader of the status
             * page. Whether a form takes submissions and asks its visitors
             * to sign in are the form's own, kept to who may read forms
             * (a status page role may not): the server refuses the whole
             * read if they are asked for here, so they come from the
             * forms list below, read on the Form itself.
             *
             * And who can open the page, for the notice on a form that
             * asks visitors to sign in: the columns useStatusPageAccess
             * reads it from, which the roles that read the page's forms
             * read too, asked for in this read rather than a second one.
             */
            select: {
              ...STATUS_PAGE_ACCESS_SELECT,
              forms: {
                _id: true,
                name: true,
              },
            },
          }),
          ModelAPI.getList<Form>({
            modelType: Form,
            query: {},
            limit: LIMIT_PER_PROJECT,
            skip: 0,
            select: {
              _id: true,
              name: true,
              isEnabled: true,
              requireSignIn: true,
            },
            sort: {
              name: SortOrder.Ascending,
            },
          }).catch((): null => {
            // A user without ReadForm or below Growth can still view this page cleanly.
            return null;
          }),
        ]);

        if (!isCurrent) {
          return;
        }

        setStatusPage(loadedPage);
        setProjectForms(formsList?.data || []);
        setIsProjectFormsRead(formsList !== null);
      } catch (err) {
        if (isCurrent) {
          setError(API.getFriendlyMessage(err));
        }
      } finally {
        if (isCurrent) {
          setIsLoading(false);
        }
      }
    };

    void load();

    return () => {
      isCurrent = false;
    };
  }, [props.statusPageId.toString()]);

  const getBody: () => ReactElement = (): ReactElement => {
    if (isLoading) {
      return <DetailListSkeleton fields={1} columns={1} />;
    }

    if (error || !statusPage) {
      return <ErrorMessage message={error || "Status page not found."} />;
    }

    const access: StatusPageAccess | undefined =
      getAccessOfStatusPage(statusPage);
    const hasPrivateUserSession: boolean =
      access === undefined || access === StatusPageAccess.SignIn;

    return (
      <StatusPageFormsPicker
        statusPageId={props.statusPageId}
        hasPrivateUserSession={hasPrivateUserSession}
        initialForms={statusPage.forms || []}
        projectForms={projectForms}
        isProjectFormsRead={isProjectFormsRead}
      />
    );
  };

  return (
    <div data-testid={STATUS_PAGE_FORMS_CARD_TEST_ID}>
      <Card
        title={StatusPageFormsCopy.cardTitle}
        description={StatusPageFormsCopy.cardDescription}
      >
        {getBody()}
      </Card>
    </div>
  );
};

export default StatusPageFormsCard;
