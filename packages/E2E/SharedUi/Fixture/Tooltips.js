/*
 * What carries a tooltip (?section=tooltips), on one monitor's card. What a
 * press uses loses its tooltip as it is pressed, and a finger never brings
 * one up; what a press only asks about keeps it, and a tap opens it (#22182).
 *
 *   - the bell is a link named by its tooltip alone, to the monitor's
 *     incidents (?page=incidents), which are drawn in the same place;
 *   - Refresh is busy for a moment once pressed, so its button is drawn anew
 *     twice under the pointer that pressed it;
 *   - Edit opens a dialog, which hands the focus back as it closes;
 *   - Delete is locked and says why;
 *   - the name is cut, the uptime has an (i), and the ID's Copy answers
 *     "Copied!".
 */
import React, { useState } from "react";
import { useLocation } from "react-router-dom";
import Button from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
import DetailIdLine from "Common/UI/Components/Detail/DetailIdLine";
import BasicFormModal from "Common/UI/Components/FormModal/BasicFormModal";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import Icon from "Common/UI/Components/Icon/Icon";
import AppLink from "Common/UI/Components/Link/Link";
import Tooltip from "Common/UI/Components/Tooltip/Tooltip";
import WordsWithInfoTooltip from "Common/UI/Components/Tooltip/WordsWithInfoTooltip";
import Route from "Common/Types/API/Route";
import IconProp from "Common/Types/Icon/IconProp";

const MONITOR_ID = "44000000-0000-4000-8000-000000000001";
const MONITOR_NAME = "Checkout API (production, eu-central-1)";

// Long enough to look at a busy button, short enough to wait for.
const REFRESH_MS = 700;

export function Tooltips() {
  const location = useLocation();
  const [isRefreshing, setIsRefreshing] = useState(false);
  const [isEditing, setIsEditing] = useState(false);
  const isOnIncidents =
    new URLSearchParams(location.search).get("page") === "incidents";

  return (
    <div data-testid="section-tooltips">
      <Card
        title="Checkout API"
        description="A website monitor, checked every minute."
      >
        <div className="space-y-6">
          <div className="flex flex-wrap items-center gap-2">
            <Tooltip
              text="Incidents of this monitor"
              isShownOnFocusWithin={true}
            >
              <span className="inline-flex">
                <AppLink
                  to={
                    new Route(
                      `${location.pathname}?section=tooltips&page=incidents`,
                    )
                  }
                  className="inline-flex h-11 w-11 items-center justify-center rounded-md border border-gray-300 text-gray-500"
                >
                  <>
                    <Icon icon={IconProp.Bell} className="h-5 w-5" />
                    <span className="sr-only">Incidents</span>
                  </>
                </AppLink>
              </span>
            </Tooltip>
            <Button
              title="Refresh"
              tooltip="Check it again now"
              icon={IconProp.Refresh}
              isLoading={isRefreshing}
              dataTestId="refresh"
              onClick={() => {
                setIsRefreshing(true);
                setTimeout(() => {
                  setIsRefreshing(false);
                }, REFRESH_MS);
              }}
            />
            <Button
              title="Edit"
              tooltip="Change its name"
              icon={IconProp.Edit}
              dataTestId="edit"
              onClick={() => {
                setIsEditing(true);
              }}
            />
            <Button
              title="Delete"
              tooltip="Only an owner can delete this monitor."
              icon={IconProp.Trash}
              disabled={true}
              dataTestId="delete"
            />
          </div>

          <h3
            className="text-sm font-semibold text-gray-900"
            data-testid="tab-title"
          >
            {isOnIncidents ? "Incidents" : "Overview"}
          </h3>

          <div className="flex flex-wrap items-center gap-x-8 gap-y-3 text-sm text-gray-700">
            <Tooltip text={MONITOR_NAME} isTextUserContent={true}>
              <span className="block w-40 truncate" data-testid="cut-name">
                {MONITOR_NAME}
              </span>
            </Tooltip>
            <WordsWithInfoTooltip
              text="Uptime"
              label="Uptime"
              description="The share of the last 30 days in which every check passed."
            />
          </div>

          <DetailIdLine recordId={MONITOR_ID} />
        </div>
      </Card>

      {isEditing ? (
        <BasicFormModal
          title="Edit Monitor"
          submitButtonText="Save Changes"
          onClose={() => {
            setIsEditing(false);
          }}
          onSubmit={() => {
            setIsEditing(false);
          }}
          formProps={{
            id: "edit-monitor",
            initialValues: { name: MONITOR_NAME },
            fields: [
              {
                field: { name: true },
                title: "Name",
                fieldType: FormFieldSchemaType.Text,
                required: true,
              },
            ],
          }}
        />
      ) : null}
    </div>
  );
}
