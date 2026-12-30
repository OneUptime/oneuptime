import React, { useState } from "react";
import { Link, useParams } from "react-router-dom";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import IconProp from "Common/Types/Icon/IconProp";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
import Modal from "Common/UI/Components/Modal/Modal";
import Table from "Common/UI/Components/Table/Table";
import FieldType from "Common/UI/Components/Types/FieldType";

/*
 * Enough of a page to scroll: cards, a card a link lands on (#handoffs), a
 * long table whose header sticks under the top bar, links to other pages and
 * a dialog.
 */

const HANDOFFS = Array.from({ length: 40 }, (_value, index) => {
  return {
    _id: `handoff-${index + 1}`,
    who: index % 2 === 0 ? "Ada Lovelace" : "Bob Builder",
    when: `Week ${index + 1}`,
  };
});

const HANDOFF_COLUMNS = [
  { title: "On call", type: FieldType.Text, key: "who" },
  { title: "Starts", type: FieldType.Text, key: "when" },
];

export function LongPage() {
  const [isDialogOpen, setIsDialogOpen] = useState(false);
  const { projectId } = useParams();
  const schedules = `/dashboard/${projectId}/on-call-duty/schedules`;

  return (
    <>
      {[1, 2, 3].map((layer) => {
        return (
          <Card
            key={layer}
            title={`Layer ${layer}`}
            description="Who takes turns, and when they hand over."
          >
            <div className="h-64 rounded-lg bg-gray-50" />
          </Card>
        );
      })}
      <Card
        id="handoffs"
        title="Handoffs"
        description="Every turn of the year, one after another."
        buttons={[
          {
            title: "Remove a turn",
            icon: IconProp.Trash,
            buttonStyle: ButtonStyleType.NORMAL,
            onClick: () => {
              setIsDialogOpen(true);
            },
          },
        ]}
      >
        <Table
          id="handoffs-table"
          data={HANDOFFS}
          columns={HANDOFF_COLUMNS}
          singularLabel="Handoff"
          pluralLabel="Handoffs"
          currentPageNumber={1}
          totalItemsCount={HANDOFFS.length}
          itemsOnPage={HANDOFFS.length}
          onNavigateToPage={() => {}}
          error=""
          isLoading={false}
          sortOrder={SortOrder.Ascending}
          sortBy={null}
          onSortChanged={() => {}}
        />
      </Card>
      <Card title="See also" description="Other pages of this project.">
        <div className="flex flex-col gap-2 text-sm text-indigo-600">
          <Link to={`${schedules}/00000000-0000-4000-8000-000000000a02`}>
            The other schedule
          </Link>
          <Link to={schedules}>All schedules</Link>
        </div>
      </Card>
      <Card title="Notes" description="What the team wrote down.">
        <div className="h-96 rounded-lg bg-gray-50" />
      </Card>
      {isDialogOpen ? (
        <Modal
          title="Remove a turn"
          onClose={() => {
            setIsDialogOpen(false);
          }}
          onSubmit={() => {
            setIsDialogOpen(false);
          }}
          submitButtonText="Remove"
        >
          <p className="text-sm text-gray-700">The turn after it moves up.</p>
        </Modal>
      ) : (
        <></>
      )}
    </>
  );
}
