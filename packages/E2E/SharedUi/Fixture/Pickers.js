/*
 * The pickers (?section=pickers), over records whose names are built from
 * parts and told apart only at their end: "Alpha Service - Team X -
 * Primary" and its Secondary (#14304).
 *
 *   - "Edit Escalation Rule", the dialog an on-call policy's rule is edited
 *     in, with its production Notify field: on-call schedules, the next in
 *     rotation of each, teams and people in one list, as wide as the field;
 *   - "Create New On-Call Schedule", its production fields: on a phone the
 *     people who take turns are asked for near the foot of the screen (#22203);
 *   - the same list opened from a small button, with no field around it;
 *   - a record's dropdown (EntityDropdown), a plain one (Dropdown) and a
 *     list's filter (FilterChipDropdown).
 *
 * readPickerRecords answers their reads as the server does: each condition of
 * a query narrows it, a Search by the column it is under, a MultiSearch by
 * any of its fields, whatever their case.
 *
 * ?names=usual is a project whose names take two lines at most in a narrow
 * list. The longer ones come after the page of them a list reads, so only a
 * search brings one.
 */
import React, { useMemo, useState } from "react";
import Button from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
import Dropdown from "Common/UI/Components/Dropdown/Dropdown";
import EntityDropdown from "Common/UI/Components/EntityDropdown/EntityDropdown";
import BasicFormModal from "Common/UI/Components/FormModal/BasicFormModal";
import { FormType } from "Common/UI/Components/Forms/ModelForm";
import ModelFormModal from "Common/UI/Components/ModelFormModal/ModelFormModal";
import PeopleSearchPopup, {
  PEOPLE_SEARCH_POPUP_MAX_HEIGHT_PX,
  PEOPLE_SEARCH_POPUP_WIDTH_PX,
} from "Common/UI/Components/PeoplePicker/PeopleSearchPopup";
import { PeoplePickerKind } from "Common/UI/Components/PeoplePicker/PeoplePickerTypes";
import useAnchoredFieldPopup, {
  getAnchoredPopupTriggerProps,
} from "Common/UI/Types/UseAnchoredFieldPopup";
import { getSharedNameFacts } from "Common/UI/Utils/SharedNameOptions";
import OnCallDutyPolicy from "Common/Models/DatabaseModels/OnCallDutyPolicy";
import OnCallDutyPolicySchedule from "Common/Models/DatabaseModels/OnCallDutyPolicySchedule";
import Team from "Common/Models/DatabaseModels/Team";
import TeamMember from "Common/Models/DatabaseModels/TeamMember";
import User from "Common/Models/DatabaseModels/User";
import MultiSearch from "Common/Types/BaseDatabase/MultiSearch";
import Search from "Common/Types/BaseDatabase/Search";
import Email from "Common/Types/Email";
import IconProp from "Common/Types/Icon/IconProp";
import Name from "Common/Types/Name";
import ObjectID from "Common/Types/ObjectID";
import { getEscalationRuleNotifyFormField } from "../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/EscalationRule/EscalationRuleForm";
import { getOnCallScheduleCreateFormFields } from "../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/OnCallScheduleCreateForm";
import FilterChipDropdown from "../../../App/FeatureSet/Dashboard/src/Components/ResourceOwners/FilterChipDropdown";

const PROJECT_ID = "10000000-0000-4000-8000-000000000001";

// As long as a schedule's name can be: 100 characters.
const LONGEST_NAME =
  "Customer payments platform (EMEA, APAC) - Follow the sun, weekends and bank holidays - Escalation 02";

const SCHEDULE_NAMES = [
  "Alpha Service - Team X - Business Hours - Primary",
  "Alpha Service - Team X - Business Hours - Secondary",
  "Alpha Service - Team X - Out of Hours - Primary",
  "Alpha Service - Team X - Out of Hours - Secondary",
  "Beta Service - Team Y - Business Hours - Primary",
  "Beta Service - Team Y - Business Hours - Secondary",
  LONGEST_NAME,
  "Database",
  // One word, as a name generated from a deployment is.
  "payments-platform-production-eu-west-1-checkout-latency-primary",
];

const TEAMS = [
  { name: "Database", description: "Looks after every Postgres cluster." },
  { name: "Database", description: "The reporting warehouse." },
  { name: "Platform Engineering - Observability and Reliability - APAC" },
  { name: "Platform Engineering - Observability and Reliability - EMEA" },
];

const PEOPLE = [
  { name: "Dana Kim", email: "dana.kim@example.com" },
  { name: "Kim Dana", email: "kim.dana@example.com" },
  {
    name: "Maximiliana Konstantinopolski-Featherstonehaugh",
    email:
      "maximiliana.konstantinopolski-featherstonehaugh@payments.emea.example.com",
  },
  // Somebody without a name is called by their email.
  { name: "", email: "on-call-robot@example.com" },
];

// The names that need more than two lines of a list 320 pixels wide.
const LONG_NAMES = [
  LONGEST_NAME,
  "payments-platform-production-eu-west-1-checkout-latency-primary",
  "Platform Engineering - Observability and Reliability - APAC",
  "Platform Engineering - Observability and Reliability - EMEA",
  "Maximiliana Konstantinopolski-Featherstonehaugh",
];

const HAS_USUAL_NAMES =
  new URLSearchParams(window.location.search).get("names") === "usual";

const POLICY_NAMES = [
  "Alpha Service - Team X - Critical alerts - Primary",
  "Alpha Service - Team X - Critical alerts - Secondary",
  LONGEST_NAME,
  "Everything else",
];

function idAt(prefix, index) {
  return `${prefix}-0000-4000-8000-${String(index + 1).padStart(12, "0")}`;
}

function record(ModelType, prefix, index, fields) {
  const item = new ModelType();
  item._id = idAt(prefix, index);
  item.projectId = new ObjectID(PROJECT_ID);
  item.createdAt = new Date("2026-10-10T09:00:00Z");
  return Object.assign(item, fields);
}

const RECORDS = {
  OnCallDutyPolicySchedule: SCHEDULE_NAMES.map((name, index) => {
    return record(OnCallDutyPolicySchedule, "50000000", index, { name });
  }),
  Team: TEAMS.map((team, index) => {
    return record(Team, "51000000", index, team);
  }),
  TeamMember: PEOPLE.map((person, index) => {
    return record(TeamMember, "52000000", index, {
      user: record(User, "53000000", index, {
        name: person.name ? new Name(person.name) : undefined,
        email: new Email(person.email),
      }),
    });
  }),
  OnCallDutyPolicy: POLICY_NAMES.map((name, index) => {
    return record(OnCallDutyPolicy, "54000000", index, { name });
  }),
  // The new schedule's form reads the labels it may be given: none here.
  Label: [],
};

function holds(value, text) {
  return String(value || "")
    .toLowerCase()
    .includes(String(text).toLowerCase());
}

function matches(item, query) {
  return Object.entries(query || {}).every(([key, condition]) => {
    if (condition instanceof MultiSearch) {
      return condition.fields.some((field) => {
        return holds(item[field], condition.value);
      });
    }
    if (condition instanceof Search) {
      return holds(item[key], condition.value);
    }
    if (key === "user") {
      return matches(item.user, condition);
    }
    // The project's own, not archived: every one of these is.
    return true;
  });
}

// Whether a query looks for a text, in the record or in its person.
function isSearch(query) {
  return Object.entries(query || {}).some(([key, condition]) => {
    return (
      condition instanceof Search ||
      condition instanceof MultiSearch ||
      (key === "user" && isSearch(condition))
    );
  });
}

function isPastTheFirstPage(item) {
  const { name } = item.user || item;
  return HAS_USUAL_NAMES && LONG_NAMES.includes(String(name));
}

// What a list read of one of the pickers' records finds; null for any other.
export function readPickerRecords(tableName, options) {
  if (!RECORDS[tableName]) {
    return null;
  }

  const found = RECORDS[tableName].filter((item) => {
    return (
      matches(item, options.query) &&
      (isSearch(options.query) || !isPastTheFirstPage(item))
    );
  });

  return {
    data: found.slice(0, options.limit),
    count: found.length,
    skip: 0,
    limit: options.limit,
  };
}

const NOTIFY_FIELD = getEscalationRuleNotifyFormField(undefined, {
  offerNextInRotation: true,
});

// The rule as it was saved: one responder of each kind picked already.
const RULE = {
  onCallSchedules: [new ObjectID(idAt("50000000", 6))],
  nextInRotationSchedules: [new ObjectID(idAt("50000000", 0))],
  teams: [new ObjectID(idAt("51000000", 3))],
  users: [new ObjectID(idAt("53000000", 0))],
};

function EscalationRuleDialog(props) {
  return (
    <BasicFormModal
      title="Edit Escalation Rule"
      submitButtonText="Save Changes"
      onClose={props.onClose}
      onSubmit={props.onClose}
      formProps={{
        name: "Edit Escalation Rule",
        fields: [NOTIFY_FIELD],
        initialValues: props.isEmpty ? {} : RULE,
      }}
    />
  );
}

const SCHEDULE_FIELDS = getOnCallScheduleCreateFormFields({
  canAddLayers: () => {
    return true;
  },
});

// As the list of schedules opens it.
function ScheduleDialog(props) {
  return (
    <ModelFormModal
      title="Create New On-Call Schedule"
      modelType={OnCallDutyPolicySchedule}
      submitButtonText="Create On-Call Schedule"
      onClose={props.onClose}
      onSuccess={props.onClose}
      formProps={{
        id: "create-on-call-schedule",
        name: "Create New On-Call Schedule",
        modelType: OnCallDutyPolicySchedule,
        formType: FormType.Create,
        fields: SCHEDULE_FIELDS,
      }}
    />
  );
}

const SEVERITIES = [
  { value: "critical", label: "Critical", group: "Severity" },
  {
    value: "alpha-primary",
    label: "Alpha Service - Team X - Pages the primary on-call engineer",
    group: "Rules",
  },
  {
    value: "alpha-secondary",
    label: "Alpha Service - Team X - Pages the secondary on-call engineer",
    group: "Rules",
  },
];

async function loadOwnerOptions(searchTerm) {
  return [
    ...RECORDS.TeamMember.map((member) => {
      const email = member.user.email.toString();
      const name = member.user.name ? member.user.name.toString() : email;
      return {
        value: member.user._id,
        label: name,
        sublabel: name === email ? undefined : email,
        group: "People",
        person: { kind: "user", userId: member.user._id },
      };
    }),
    ...RECORDS.Team.map((team) => {
      return {
        value: team._id,
        label: team.name,
        group: "Teams",
        person: { kind: "team" },
        sharedName: getSharedNameFacts(team),
      };
    }),
  ].filter((option) => {
    // One text at a time, in the name or the email, as a list's loader does.
    return (
      holds(option.label, searchTerm) || holds(option.sublabel, searchTerm)
    );
  });
}

export function Pickers() {
  const [dialog, setDialog] = useState("");
  const [policyId, setPolicyId] = useState(undefined);
  const [timeZone, setTimeZone] = useState(undefined);
  const [owners, setOwners] = useState([]);
  const [rules, setRules] = useState([]);
  const smallPopup = useAnchoredFieldPopup({
    popupMaxHeight: PEOPLE_SEARCH_POPUP_MAX_HEIGHT_PX,
    popupWidth: PEOPLE_SEARCH_POPUP_WIDTH_PX,
  });
  const nobody = useMemo(() => {
    return new Set();
  }, []);
  const closeDialog = () => {
    setDialog("");
  };

  return (
    <div className="space-y-5" data-testid="section-pickers">
      <Card
        title="Whom a rule pages"
        description="On-call schedules, teams and people in one list."
      >
        <div className="flex flex-wrap items-center gap-3">
          <Button
            title="Edit Escalation Rule"
            dataTestId="open-escalation-rule"
            onClick={() => {
              setDialog("edit");
            }}
          />
          <Button
            title="Add Escalation Rule"
            dataTestId="open-new-escalation-rule"
            onClick={() => {
              setDialog("new");
            }}
          />
          <Button
            title="Create On-Call Schedule"
            dataTestId="open-new-schedule"
            onClick={() => {
              setDialog("schedule");
            }}
          />
          <div ref={smallPopup.anchorRef} className="inline-flex">
            <button
              type="button"
              data-testid="open-small-list"
              className="rounded-md border border-gray-300 px-3 py-1.5 text-sm text-gray-700"
              {...getAnchoredPopupTriggerProps(smallPopup)}
            >
              Add owner
            </button>
          </div>
          <PeopleSearchPopup
            popup={smallPopup}
            kinds={[PeoplePickerKind.User, PeoplePickerKind.Team]}
            selectedKeys={nobody}
            selectionMode="add"
            onPick={() => {}}
            ariaLabel="Add owner"
          />
        </div>
      </Card>

      <Card
        title="A filter above a list"
        description="Its owners are searched on the server, its rules here."
      >
        <div className="flex flex-wrap items-center gap-2">
          <FilterChipDropdown
            label="Owner"
            emptyIcon={IconProp.User}
            loadOptions={loadOwnerOptions}
            value={owners}
            onChange={setOwners}
            isMultiSelect={true}
          />
          <FilterChipDropdown
            label="Rule"
            emptyIcon={IconProp.Filter}
            options={SEVERITIES}
            value={rules}
            onChange={setRules}
            isMultiSelect={true}
          />
        </div>
      </Card>

      <Card
        title="A record, and an option"
        description="As a form's fields are."
      >
        <div className="max-w-md space-y-4 pb-40">
          <div data-testid="record-picker">
            <EntityDropdown
              modelType={OnCallDutyPolicy}
              labelField="name"
              valueField="_id"
              value={policyId}
              onChange={setPolicyId}
              placeholder="Select a policy"
              ariaLabel="On-call policy"
            />
          </div>
          <div data-testid="option-picker">
            <Dropdown
              options={SCHEDULE_NAMES.map((name) => {
                return { value: name, label: name, isUserContent: true };
              })}
              value={timeZone}
              onChange={setTimeZone}
              placeholder="Select a schedule"
              ariaLabel="Schedule"
            />
          </div>
        </div>
      </Card>

      {dialog === "schedule" ? <ScheduleDialog onClose={closeDialog} /> : null}
      {dialog === "new" || dialog === "edit" ? (
        <EscalationRuleDialog
          isEmpty={dialog === "new"}
          onClose={closeDialog}
        />
      ) : null}
    </div>
  );
}
