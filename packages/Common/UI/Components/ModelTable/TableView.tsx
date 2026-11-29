import {
  getDeleteWhatFailed,
  getDialogWhatFailed,
} from "../../Utils/DialogWhatFailed";
import React, { ReactElement, useEffect, useRef, useState } from "react";
import { Translator } from "../../Utils/TranslateTemplate";
import useTranslator from "../../Utils/UseTranslator";
import TableView from "../../../Models/DatabaseModels/TableView";
import ObjectID from "../../../Types/ObjectID";
import MoreMenu from "../MoreMenu/MoreMenu";
import MoreMenuItem from "../MoreMenu/MoreMenuItem";
import ModelAPI from "../../Utils/ModelAPI/ModelAPI";
import { LIMIT_PER_PROJECT } from "../../../Types/Database/LimitMax";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import API from "../../Utils/API/API";
import MoreMenuSection from "../MoreMenu/MoreMenuSection";
import { ButtonStyleType } from "../Button/Button";
import IconProp from "../../../Types/Icon/IconProp";
import { BarLoader } from "react-spinners";
import ConfirmModal from "../Modal/ConfirmModal";
import DeleteConfirmationMessage from "../DeleteConfirmation/DeleteConfirmationMessage";
import { getRecordDisplayName } from "../../Utils/ModelDisplayName";
import ModelFormModal from "../ModelFormModal/ModelFormModal";
import { FormType, ModelField } from "../Forms/ModelForm";
import FormFieldSchemaType from "../Forms/Types/FormFieldSchemaType";
import { PromiseVoidFunction } from "../../../Types/FunctionTypes";
import { GetReactElementArrayFunction } from "../../Types/FunctionTypes";
import ProjectUtil from "../../Utils/Project";
import User from "../../Utils/User";
import PermissionUtil from "../../Utils/Permission";
import Permission from "../../../Types/Permission";
import Toast, { CHANGES_SAVED } from "../../Utils/Toast";
import Icon from "../Icon/Icon";
import GenericObject from "../../../Types/GenericObject";
import Query from "../../../Types/BaseDatabase/Query";
import DatabaseBaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import AnalyticsBaseModel from "../../../Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import Sort from "../../../Types/BaseDatabase/Sort";
import ListResult from "../../../Types/BaseDatabase/ListResult";
import { JSONObject } from "../../../Types/JSON";
import { getReaderNumberLocale } from "../../../Types/DateLanguage";
import { ErrorInSentence } from "../ErrorMessage/ErrorSentence";
import {
  buildTableViewFacets,
  getTableViewFacetSelections,
  isTableViewSharedWithProject,
  setTableViewSharedInFacets,
} from "../../../Types/TableView/TableViewState";

export interface ComponentProps<T extends GenericObject> {
  tableId: string;
  onViewChange: (tableView: TableView | null) => void;
  currentQuery: Query<T>;
  currentSortOrder: SortOrder | null;
  currentSortBy: keyof T | null;
  defaultSortBy?: keyof T | null | undefined;
  defaultSortOrder?: SortOrder | null | undefined;
  currentItemsOnPage: number;
  currentSearchText?: string | undefined;
  currentSearchLabelIds?: Array<string> | undefined;
  /**
   * Opaque facet snapshot persisted alongside the saved view (stored on
   * `TableView.facets`). Owner: the parent's filter hook.
   */
  currentFacetState?: JSONObject | undefined;
  /**
   * The viewer's current column layout ({ order, hidden }), persisted on
   * `TableView.columns` so a saved view restores the columns it was saved
   * with. `undefined` means "the table's default layout", which is stored as
   * no value at all.
   */
  currentColumns?: JSONObject | undefined;
  tableView: TableView | null;
}

/*
 * The chip operators that filter with no value picked - "is empty" and "is
 * not empty" (useResourceOwners' operator strings): on their own they are a
 * filter, and a view worth saving.
 */
export const VALUELESS_FACET_OPERATORS: ReadonlyArray<string> = [
  "is_empty",
  "is_not_empty",
];

export const isValuelessFacetOperator: (value: string) => boolean = (
  value: string,
): boolean => {
  return VALUELESS_FACET_OPERATORS.includes(value);
};

const TableViewElement: <T extends DatabaseBaseModel | AnalyticsBaseModel>(
  props: ComponentProps<T>,
) => ReactElement = <T extends DatabaseBaseModel | AnalyticsBaseModel>(
  props: ComponentProps<T>,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [error, setError] = useState<string>("");
  const [errorAction, setErrorAction] = useState<"delete" | "update">("delete");
  /*
   * Kept apart from `error` because the two deserve different treatment.
   * `error` is the result of something the user asked for - deleting or
   * updating a view - and is worth a modal. This one is the mount-time list
   * fetch, which every table in the product runs whether or not anybody went
   * looking for a saved view, so it must not put a dialog over a page the
   * user came to read.
   */
  const [loadError, setLoadError] = useState<string>("");
  const [isLoading, setIsLoading] = useState<boolean>(false);
  const [allTableViews, setAllTableViews] = useState<Array<TableView>>([]);
  const [tableViewToDelete, setTableViewToDelete] = useState<
    TableView | undefined
  >(undefined);
  const [tableViewToEdit, setTableViewToEdit] = useState<TableView | undefined>(
    undefined,
  );
  const [showCreateNewViewModal, setShowCreateNewViewModel] =
    useState<boolean>(false);

  const moreMenuRef: React.MutableRefObject<undefined> = useRef();

  const [currentlySelectedView, setCurrentlySelectedView] =
    useState<TableView | null>(null);

  useEffect(() => {
    setCurrentlySelectedView(props.tableView);
  }, [props.tableView]);

  const currentUserId: string = User.getUserId()?.toString() || "";

  const canManageSharedViews: boolean = ((): boolean => {
    if (User.isMasterAdmin()) {
      return true;
    }

    const permissions: Array<Permission> =
      PermissionUtil.getAllPermissions?.() || [];

    return (
      permissions.includes(Permission.ProjectOwner) ||
      permissions.includes(Permission.ProjectAdmin) ||
      permissions.includes(Permission.CreateTableView) ||
      permissions.includes(Permission.EditTableView)
    );
  })();

  const canEditView: (tableView: TableView) => boolean = (
    tableView: TableView,
  ): boolean => {
    if (isTableViewSharedWithProject(tableView)) {
      return canManageSharedViews;
    }

    if (!tableView.createdByUserId || !currentUserId) {
      return true;
    }

    return tableView.createdByUserId.toString() === currentUserId;
  };

  type IsViewInUseFunction = (tableView: TableView) => boolean;

  const isViewInUse: IsViewInUseFunction = (tableView: TableView): boolean => {
    return Boolean(
      currentlySelectedView?.id &&
        tableView.id &&
        currentlySelectedView.id.toString() === tableView.id.toString(),
    );
  };

  /*
   * The view in use, as the list last read has it. Renaming it from the
   * menu reads the list again, and the chip shows the new name at once: it
   * used to show the copy picked from the menu, under its old name, until
   * the view was picked again (issue #6766).
   */
  const viewInUse: TableView | null = currentlySelectedView
    ? allTableViews.find(isViewInUse) || currentlySelectedView
    : null;

  // Load personal and project-shared views for this table.
  const fetchTableViews: PromiseVoidFunction = async (): Promise<void> => {
    try {
      setLoadError("");
      setIsLoading(true);

      const tableViews: ListResult<TableView> = await ModelAPI.getList({
        modelType: TableView,
        query: {
          projectId: ProjectUtil.getCurrentProjectId()!,
          tableId: props.tableId,
        },
        limit: LIMIT_PER_PROJECT,
        skip: 0,
        select: {
          sort: true,
          itemsOnPage: true,
          query: true,
          name: true,
          facets: true,
          columns: true,
          createdByUserId: true,
        },
        sort: {
          name: SortOrder.Ascending,
        },
      });

      const visibleViews: Array<TableView> = (tableViews.data || []).filter(
        (view: TableView): boolean => {
          if (isTableViewSharedWithProject(view)) {
            return true;
          }

          if (!view.createdByUserId || !currentUserId) {
            return true;
          }

          return view.createdByUserId.toString() === currentUserId;
        },
      );

      setAllTableViews(visibleViews);
    } catch (err) {
      setAllTableViews([]);
      setLoadError(API.getFriendlyErrorMessage(err as Error));
    }

    setIsLoading(false);
  };

  type DeleteTableViewFunction = (tableView: TableView) => Promise<void>;

  const deleteTableView: DeleteTableViewFunction = async (
    tableView: TableView,
  ): Promise<void> => {
    const tableViewId: ObjectID = tableView.id!;

    try {
      setError("");
      setErrorAction("delete");
      setIsLoading(true);

      await ModelAPI.deleteItem({
        modelType: TableView,
        id: tableViewId,
      });

      /*
       * The view in use is gone: the table leaves it, as Clear saved view
       * does, rather than keep naming a view that no longer exists.
       */
      if (isViewInUse(tableView)) {
        setCurrentlySelectedView(null);
        props.onViewChange?.(null);
      }

      await fetchTableViews();
    } catch (err) {
      setErrorAction("delete");
      setError(API.getFriendlyErrorMessage(err as Error));
    }

    setIsLoading(false);
  };

  const updateCurrentView: PromiseVoidFunction = async (): Promise<void> => {
    if (!viewInUse?.id) {
      return;
    }

    try {
      setError("");
      setErrorAction("update");
      setIsLoading(true);

      let sort: Sort<T> = {};

      if (props.currentSortOrder && props.currentSortBy) {
        sort = {
          [props.currentSortBy]: props.currentSortOrder,
        } as Sort<T>;
      }

      const nextFacets: JSONObject | undefined = buildTableViewFacets({
        facets: props.currentFacetState,
        searchText: props.currentSearchText,
        searchLabelIds: props.currentSearchLabelIds,
        isSharedWithProject: isTableViewSharedWithProject(viewInUse),
      });

      const nextQuery: Query<DatabaseBaseModel | AnalyticsBaseModel> =
        (props.currentQuery as Query<DatabaseBaseModel | AnalyticsBaseModel>) ||
        {};
      const nextItemsOnPage: number = props.currentItemsOnPage || 10;

      await ModelAPI.updateById<TableView>({
        modelType: TableView,
        id: viewInUse.id,
        data: {
          query: nextQuery,
          sort: sort || {},
          itemsOnPage: nextItemsOnPage,
          facets: nextFacets || null,
          columns: props.currentColumns || null,
        } as unknown as JSONObject,
      });

      const updatedView: TableView = Object.assign(new TableView(), viewInUse, {
        query: nextQuery,
        sort: sort || {},
        itemsOnPage: nextItemsOnPage,
        facets: nextFacets,
        columns: props.currentColumns,
      });

      setCurrentlySelectedView(updatedView);
      await fetchTableViews();
      Toast.success(translator.translateText(CHANGES_SAVED) || CHANGES_SAVED);
    } catch (err) {
      setErrorAction("update");
      setError(API.getFriendlyErrorMessage(err as Error));
    }

    setIsLoading(false);
  };

  useEffect(() => {
    fetchTableViews().catch((err: Error) => {
      setLoadError(API.getFriendlyErrorMessage(err as Error));
    });
  }, []);

  type RenderViewItemsFunction = (
    views: Array<TableView>,
    icon: IconProp,
  ) => Array<ReactElement>;

  const renderViewItems: RenderViewItemsFunction = (
    views: Array<TableView>,
    icon: IconProp,
  ): Array<ReactElement> => {
    return views.map((item: TableView, index: number) => {
      const editable: boolean = canEditView(item);

      return (
        <MoreMenuItem
          key={item.id?.toString() || index}
          text={item.name || ""}
          // A saved view's name is whoever saved it's, drawn as written.
          isUserContent={true}
          className="text-gray-600 hover:text-gray-800"
          icon={icon}
          onClick={() => {
            props.onViewChange?.(item);
            setCurrentlySelectedView(item);
          }}
          /*
           * Rename and Delete beside the view, each a button of its own the
           * arrow keys reach after the view and a screen reader names with
           * it: "Rename view Errors" (#6922). Only shown when the current user
           * is allowed to edit/delete this view.
           */
          actions={
            editable
              ? [
                  {
                    icon: IconProp.Edit,
                    label: translator.translateTemplate(
                      "Rename view {{name}}",
                      {
                        name: item.name || "",
                      },
                    ),
                    dataTestId: "table-view-rename",
                    onClick: () => {
                      setTableViewToEdit(item);
                    },
                  },
                  {
                    icon: IconProp.Trash,
                    label: translator.translateTemplate(
                      "Delete view {{name}}",
                      {
                        name: item.name || "",
                      },
                    ),
                    isDestructive: true,
                    dataTestId: "table-view-delete",
                    onClick: () => {
                      setTableViewToDelete(item);
                    },
                  },
                ]
              : undefined
          }
        />
      );
    });
  };

  const hasQueryFilters: boolean =
    Boolean(props.currentQuery) &&
    Object.keys(props.currentQuery as Record<string, unknown>).length > 0;

  const cleanedFacetState: JSONObject | null = getTableViewFacetSelections(
    props.currentFacetState,
  );

  /*
   * A facet snapshot is "active" only when it contains real selections —
   * a non-empty array, or an object whose nested values are non-empty.
   * Primitive top-level values (e.g. operator strings like "is") are
   * default settings emitted by useResourceOwners even with zero
   * selections, and must not count as active state — otherwise the
   * Saved Views trigger would always show on tables that wire up
   * useResourceOwners, even with no views and no user-applied filters.
   *
   * Except "is empty" and "is not empty", which filter with no value
   * picked: "Owner is empty" - the schedules nobody owns - is a view worth
   * saving, and Saved Views stayed hidden for it.
   */
  const hasFacetState: boolean = Boolean(
    cleanedFacetState &&
      Object.values(cleanedFacetState).some((v: unknown) => {
        if (v === null || v === undefined) {
          return false;
        }
        if (Array.isArray(v)) {
          return v.length > 0;
        }
        if (typeof v === "string") {
          return isValuelessFacetOperator(v);
        }
        if (typeof v === "object") {
          return Object.values(v as Record<string, unknown>).some(
            (inner: unknown) => {
              return Array.isArray(inner) ? inner.length > 0 : Boolean(inner);
            },
          );
        }
        return false;
      }),
  );

  const hasSearchState: boolean = Boolean(
    (props.currentSearchText && props.currentSearchText.trim().length > 0) ||
      (props.currentSearchLabelIds && props.currentSearchLabelIds.length > 0),
  );

  const hasCustomSort: boolean = Boolean(
    props.currentSortBy &&
      (props.currentSortBy !== props.defaultSortBy ||
        (props.defaultSortOrder &&
          props.currentSortOrder !== props.defaultSortOrder)),
  );

  const hasActiveFilters: boolean =
    hasQueryFilters || hasFacetState || hasSearchState;

  /*
   * A customized column layout is worth saving on its own - "the columns I
   * care about, in my order" is a view even when nothing is filtered.
   */
  const hasColumnLayout: boolean = Boolean(
    props.currentColumns &&
      Object.keys(props.currentColumns as JSONObject).length > 0,
  );

  const hasSavableState: boolean =
    hasActiveFilters || hasColumnLayout || hasCustomSort;

  const personalViews: Array<TableView> = allTableViews.filter(
    (view: TableView): boolean => {
      return !isTableViewSharedWithProject(view);
    },
  );

  const sharedViews: Array<TableView> = allTableViews.filter(
    (view: TableView): boolean => {
      return isTableViewSharedWithProject(view);
    },
  );

  const getMenuContents: GetReactElementArrayFunction =
    (): Array<ReactElement> => {
      if (isLoading) {
        return [<BarLoader key={-1} color="var(--ou-link, #4f46e5)" />];
      }

      const elements: Array<ReactElement> = [];

      /*
       * Say why the list is empty rather than showing an empty menu. The reason
       * lives inside the control it belongs to, so the rest of the page is
       * untouched.
       */
      if (loadError) {
        elements.push(
          <MoreMenuSection title="Saved Views" key={"saved-views-error"}>
            <div className="px-3 pb-2 text-sm text-red-600">
              <ErrorInSentence message={loadError} showWhereToLook={true} />
            </div>
          </MoreMenuSection>,
        );
      }

      if (personalViews.length > 0) {
        elements.push(
          <MoreMenuSection
            title={sharedViews.length > 0 ? "Personal Views" : "Saved Views"}
            key={"saved-views"}
          >
            {renderViewItems(personalViews, IconProp.Window)}
          </MoreMenuSection>,
        );
      }

      if (sharedViews.length > 0) {
        elements.push(
          <MoreMenuSection title="Project Views" key={"project-views"}>
            {renderViewItems(sharedViews, IconProp.Team)}
          </MoreMenuSection>,
        );
      }

      const hasSectionsAbove: boolean =
        Boolean(loadError) ||
        personalViews.length > 0 ||
        sharedViews.length > 0;

      if (viewInUse && canEditView(viewInUse)) {
        elements.push(
          <MoreMenuItem
            key={"update-current-view"}
            text="Update Current View"
            className={`bg-gray-50 hover:bg-gray-100 text-gray-700 hover:text-gray-900 font-medium ${
              hasSectionsAbove ? "-mt-2" : ""
            }`}
            icon={IconProp.Check}
            iconClassName=""
            onClick={() => {
              void updateCurrentView();
            }}
          />,
        );
      }

      if (hasSavableState) {
        elements.push(
          <MoreMenuItem
            key={"save-new-view"}
            text="Save as New View"
            className={`bg-gray-50 hover:bg-gray-100 text-gray-700 hover:text-gray-900 font-medium ${
              viewInUse && canEditView(viewInUse)
                ? ""
                : hasSectionsAbove
                  ? "-mt-2"
                  : ""
            }`}
            icon={IconProp.Add}
            iconClassName=""
            onClick={() => {
              setShowCreateNewViewModel(true);
            }}
          ></MoreMenuItem>,
        );
      }

      return elements;
    };

  /*
   * The dialog a menu item opened, drawn beside the control rather than in
   * its place: the Saved Views button stays on the page, so the focus goes
   * back to it when the dialog closes, as a keyboard needs. Drawn in its
   * place, the button was taken away while the dialog was up, and closing
   * it left the focus on nothing (#6922).
   */
  type GetDialogFunction = () => ReactElement | null;

  const getDialog: GetDialogFunction = (): ReactElement | null => {
    if (error) {
      return (
        <ConfirmModal
          title={`Something went wrong...`}
          description={error}
          errorWhatFailed={
            errorAction === "delete"
              ? getDeleteWhatFailed(translator, "Table View")
              : getDialogWhatFailed(translator, "Update Current View")
          }
          isLoading={false}
          submitButtonText={"Close"}
          onSubmit={() => {
            return setError("");
          }}
        />
      );
    }

    if (tableViewToEdit) {
      const editFields: Array<ModelField<TableView>> = [
        {
          field: {
            name: true,
          },
          fieldType: FormFieldSchemaType.Text,
          placeholder: "Name of the view",
          description: "Please enter the new name of the view",
          title: "Name",
          required: true,
        },
      ];

      if (canManageSharedViews) {
        editFields.push({
          field: {
            facets: true,
          },
          overrideFieldKey: "shareWithProject",
          formOnly: true,
          fieldType: FormFieldSchemaType.Toggle,
          title: "Share with project",
          description: "Everyone in this project can see and use this view.",
          defaultValue: isTableViewSharedWithProject(tableViewToEdit),
          required: false,
        });
      }

      return (
        <ModelFormModal<TableView>
          modelType={TableView}
          modelIdToEdit={tableViewToEdit.id!}
          name="Edit View"
          title="Edit View"
          description="You can rename this table view to any name you like."
          onClose={() => {
            setTableViewToEdit(undefined);
          }}
          submitButtonText="Save Changes"
          onBeforeUpdate={(
            tableView: TableView,
            _miscDataProps: JSONObject,
            formValues: JSONObject,
          ) => {
            if (
              canManageSharedViews &&
              formValues &&
              formValues["shareWithProject"] !== undefined
            ) {
              const nextShared: boolean = Boolean(
                formValues["shareWithProject"],
              );
              const wasShared: boolean =
                isTableViewSharedWithProject(tableViewToEdit);

              if (nextShared !== wasShared) {
                const updatedFacets: JSONObject | undefined =
                  setTableViewSharedInFacets(
                    tableViewToEdit.facets,
                    nextShared,
                  );
                tableView.facets = updatedFacets || {};
              }
            }

            return Promise.resolve(tableView);
          }}
          onSuccess={async () => {
            setTableViewToEdit(undefined);

            await fetchTableViews();
          }}
          formProps={{
            name: "Edit View",
            modelType: TableView,
            id: "edit-table-view",
            fields: editFields,
            formType: FormType.Update,
          }}
        />
      );
    }

    if (tableViewToDelete) {
      return (
        <ConfirmModal
          /*
           * Titled by kind and named in the sentence, like every other delete:
           * "Delete View" / "Are you sure you want to delete Open incidents?".
           */
          description={
            <DeleteConfirmationMessage
              kind="question"
              name={getRecordDisplayName(tableViewToDelete)}
              typeLabel="view"
            />
          }
          title="Delete View"
          isLoading={isLoading}
          onSubmit={async () => {
            await deleteTableView(tableViewToDelete);
            setTableViewToDelete(undefined);
          }}
          onClose={() => {
            setTableViewToDelete(undefined);
          }}
          submitButtonText={`Delete`}
          submitButtonType={ButtonStyleType.DANGER}
        />
      );
    }

    if (showCreateNewViewModal) {
      const createFields: Array<ModelField<TableView>> = [
        {
          field: {
            name: true,
          },
          fieldType: FormFieldSchemaType.Text,
          placeholder: "Name of the view",
          description: "Please enter the new name of the view",
          title: "Name",
          required: true,
        },
      ];

      if (canManageSharedViews) {
        createFields.push({
          field: {
            facets: true,
          },
          overrideFieldKey: "shareWithProject",
          formOnly: true,
          fieldType: FormFieldSchemaType.Toggle,
          title: "Share with project",
          description: "Everyone in this project can see and use this view.",
          defaultValue: false,
          required: false,
        });
      }

      return (
        <ModelFormModal<TableView>
          modelType={TableView}
          name="Save New View"
          title="Save New View"
          description="You can save the current table settings as a new view."
          onClose={() => {
            setShowCreateNewViewModel(false);
          }}
          submitButtonText="Save Changes"
          onBeforeCreate={(
            tableView: TableView,
            _miscDataProps: JSONObject,
            formValues: JSONObject,
          ) => {
            let sort: Sort<T> = {};

            if (props.currentSortOrder && props.currentSortBy) {
              sort = {
                [props.currentSortBy]: props.currentSortOrder,
              } as Sort<T>;
            }

            const isShared: boolean =
              canManageSharedViews && Boolean(formValues?.["shareWithProject"]);

            tableView.tableId = props.tableId;
            tableView.query =
              (props.currentQuery as Query<
                DatabaseBaseModel | AnalyticsBaseModel
              >) || {};
            tableView.itemsOnPage = props?.currentItemsOnPage || 10;
            tableView.sort = sort || {};

            const facetsPayload: JSONObject | undefined = buildTableViewFacets({
              facets: props.currentFacetState,
              searchText: props.currentSearchText,
              searchLabelIds: props.currentSearchLabelIds,
              isSharedWithProject: isShared,
            });

            if (facetsPayload) {
              tableView.facets = facetsPayload;
            }
            if (props.currentColumns) {
              tableView.columns = props.currentColumns;
            }
            return Promise.resolve(tableView);
          }}
          onSuccess={async (tableView: TableView) => {
            setShowCreateNewViewModel(false);
            await fetchTableViews();
            // set as current view
            props.onViewChange?.(tableView);
          }}
          formProps={{
            name: "Save New View",
            modelType: TableView,
            id: "save-table-view",
            fields: createFields,
            formType: FormType.Create,
          }}
        />
      );
    }

    return null;
  };

  const closeDropdownMenu: VoidFunction = (): void => {
    if (moreMenuRef.current) {
      (moreMenuRef.current as any).closeDropdown();
    }
  };

  /*
   * Shared shape so the trigger lines up with the search bar + Create button
   * (text-sm font-medium + px-3 py-2 + 1px border → ~38px tall).
   */
  const triggerBase: string =
    "inline-flex cursor-pointer items-center gap-2 rounded-md border px-3 py-2 text-sm font-medium shadow-sm transition-colors focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 focus-visible:ring-offset-1";

  type GetTriggerFunction = () => ReactElement;

  /*
   * The button that opens the menu, a real <button> (MoreMenu's own native
   * trigger, which it hands its id, aria-expanded and click), named for a
   * screen reader by what it shows.
   */
  const getTrigger: GetTriggerFunction = (): ReactElement => {
    if (viewInUse) {
      const savedViewName: string = translator.translateTemplate(
        "Saved view: {{name}}",
        {
          name: viewInUse.name || "",
        },
      );

      return (
        <button
          type="button"
          className={`${triggerBase} rounded-r-none border-indigo-200 bg-indigo-50 text-indigo-700 hover:border-indigo-300 hover:bg-indigo-100`}
          title={savedViewName}
          aria-label={savedViewName}
        >
          <Icon
            icon={
              isTableViewSharedWithProject(viewInUse)
                ? IconProp.Team
                : IconProp.Bookmark
            }
            className="h-4 w-4 flex-none text-indigo-500"
          />
          <span className="inline-flex items-baseline gap-1.5 whitespace-nowrap leading-none">
            <span className="text-xs font-medium uppercase tracking-wider text-indigo-400">
              {translator.translateText("View")}
            </span>
            <span className="max-w-[14rem] truncate text-sm font-semibold">
              {viewInUse.name}
            </span>
          </span>
          <Icon
            icon={IconProp.ChevronDown}
            className="h-3.5 w-3.5 flex-none text-indigo-400"
          />
        </button>
      );
    }

    const savedViewsWord: string =
      translator.translateText("Saved Views") || "Saved Views";

    return (
      <button
        type="button"
        className={`${triggerBase} border-gray-200 bg-white text-gray-700 hover:border-gray-300 hover:bg-gray-50`}
        title={savedViewsWord}
        aria-label={savedViewsWord}
      >
        <Icon
          icon={IconProp.Bookmark}
          className="h-4 w-4 flex-none text-gray-400"
        />
        <span className="text-sm">{savedViewsWord}</span>
        {allTableViews.length > 0 && (
          <span className="inline-flex h-5 min-w-[20px] items-center justify-center rounded-full bg-gray-100 px-1.5 text-[11px] font-medium text-gray-600">
            {allTableViews.length.toLocaleString(getReaderNumberLocale())}
          </span>
        )}
        <Icon
          icon={IconProp.ChevronDown}
          className="h-3.5 w-3.5 flex-none text-gray-400"
        />
      </button>
    );
  };

  const dialog: ReactElement | null = getDialog();

  /*
   * Nothing to offer and nothing to say: no saved views, nothing worth saving,
   * and no view applied. A failed load is deliberately not a reason to render -
   * a user who never opens the menu should not be told the menu is broken.
   */
  if (
    !isLoading &&
    allTableViews.length === 0 &&
    !hasSavableState &&
    !viewInUse
  ) {
    return dialog || <></>;
  }

  const menu: ReactElement = (
    <MoreMenu elementToBeShownInsteadOfButton={getTrigger()} ref={moreMenuRef}>
      {getMenuContents()}
    </MoreMenu>
  );

  return (
    <>
      {viewInUse ? (
        <div className="inline-flex items-stretch">
          {menu}
          <button
            type="button"
            aria-label={translator.translateText("Clear saved view")}
            title={translator.translateText("Clear saved view")}
            className="-ml-px inline-flex flex-none items-center justify-center rounded-r-md border border-indigo-200 bg-indigo-50 px-2 text-indigo-500 shadow-sm transition-colors hover:bg-indigo-100 hover:text-indigo-900 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 [@media(pointer:coarse)]:min-w-11"
            data-testid="table-view-clear"
            onClick={() => {
              setCurrentlySelectedView(null);
              props.onViewChange?.(null);
              closeDropdownMenu();
            }}
          >
            <Icon icon={IconProp.Close} className="h-3.5 w-3.5" />
          </button>
        </div>
      ) : (
        menu
      )}
      {dialog}
    </>
  );
};

export default TableViewElement;
