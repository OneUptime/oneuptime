package provider

import (
	"encoding/json"
	"net/http"
	"strings"
	"testing"
)

/*
 * EVERY REFUSAL OF A TAKEN NAME, AS THE SERVER ANSWERS IT
 * (OneUptime/oneuptime#11397).
 *
 * Since #11019 the client names the record that holds a taken name, with
 * the exact `terraform import` line, when the server's refusal carries its
 * ID (takenById). The server now sends it from every check that refuses a
 * taken name, to a key that may read that record. Each refusal below is the
 * one OneUptime answers, recorded from the server itself on Postgres:
 * packages/Common/Tests/Server/Infrastructure/Postgres/
 * NameTakenByPostgres.test.ts holds the server to every body here, so the
 * two never drift apart.
 *
 *   - To a key that may read the record: its words, its code and its ID.
 *     Once the client has asked again for the whole window, its error names
 *     the record, with the line that imports it - into this resource on a
 *     create, into a resource of its own on a rename.
 *   - To a key that may not read it: its words and its code alone. The
 *     error is the advice it always was, and names no record.
 *   - A name only an archived record has keeps the server's sentence alone,
 *     whoever asks: nothing an apply does gives it up, and nothing is
 *     imported.
 */

// The record that has the name, as the server's suite writes it.
const recordedHolderID = "7f0b1d7e-0000-4000-8000-000000011397"

type recordedNameTakenRefusal struct {
	// The check that refused it, as the server's suite names it.
	thrower string
	// Who was refused: a key that "may read it" (the record), or one that "may not read it".
	reader string
	// The resource whose write was refused: "" for a record no resource manages.
	resource string
	method   string
	// The answer, as the server sends it.
	body string
}

var recordedNameTakenRefusals = []recordedNameTakenRefusal{
	{
		thrower:  "UniqueColumnBy, a create",
		reader:   "may read it",
		resource: "oneuptime_incident_severity",
		method:   http.MethodPost,
		body:     `{"refusalCode":"name_taken","takenById":"7f0b1d7e-0000-4000-8000-000000011397","error":"Incident Severity with the same name already exists."}`,
	},
	{
		thrower:  "UniqueColumnBy, a rename",
		reader:   "may read it",
		resource: "oneuptime_incident_severity",
		method:   http.MethodPut,
		body:     `{"refusalCode":"name_taken","takenById":"7f0b1d7e-0000-4000-8000-000000011397","error":"Incident Severity with the same name already exists."}`,
	},
	{
		thrower:  "ArchivableValueGuard, a create",
		reader:   "may read it",
		resource: "oneuptime_incident_severity",
		method:   http.MethodPost,
		body:     `{"refusalCode":"name_taken_by_archived","takenById":"7f0b1d7e-0000-4000-8000-000000011397","error":"An archived incident severity is already called \"Sev 1\". Unarchive it in Incidents > Settings > Incident Severity, or choose another name."}`,
	},
	{
		thrower:  "UniqueNameInProject, a create",
		reader:   "may read it",
		resource: "oneuptime_team",
		method:   http.MethodPost,
		body:     `{"refusalCode":"name_taken","takenById":"7f0b1d7e-0000-4000-8000-000000011397","error":"There is already a team called platform in this project. Pick another name."}`,
	},
	{
		thrower:  "UniqueNameInProject, a rename",
		reader:   "may read it",
		resource: "oneuptime_team",
		method:   http.MethodPut,
		body:     `{"refusalCode":"name_taken","takenById":"7f0b1d7e-0000-4000-8000-000000011397","error":"There is already a team called Platform in this project. Pick another name."}`,
	},
	{
		thrower:  "LabelService, a create",
		reader:   "may read it",
		resource: "oneuptime_label",
		method:   http.MethodPost,
		body:     `{"refusalCode":"name_taken","takenById":"7f0b1d7e-0000-4000-8000-000000011397","error":"There is already a label called production in this project. Pick another name."}`,
	},
	{
		thrower:  "CustomRoleService, a create",
		reader:   "may read it",
		resource: "oneuptime_custom_role",
		method:   http.MethodPost,
		body:     `{"refusalCode":"name_taken","takenById":"7f0b1d7e-0000-4000-8000-000000011397","error":"There is already a role called Responder in this project. Pick another name."}`,
	},
	{
		thrower:  "CustomRoleService, a rename",
		reader:   "may read it",
		resource: "oneuptime_custom_role",
		method:   http.MethodPut,
		body:     `{"refusalCode":"name_taken","takenById":"7f0b1d7e-0000-4000-8000-000000011397","error":"There is already a role called responder in this project. Pick another name."}`,
	},
	{
		thrower:  "RunbookVariableService, a rename",
		reader:   "may read it",
		resource: "oneuptime_runbook_variable",
		method:   http.MethodPut,
		body:     `{"refusalCode":"name_taken","takenById":"7f0b1d7e-0000-4000-8000-000000011397","error":"A global variable named \"API_TOKEN\" already exists in this project. Global variable names must be unique."}`,
	},
	{
		thrower:  "WorkflowVariableService, a rename",
		reader:   "may read it",
		resource: "oneuptime_workflow_variable",
		method:   http.MethodPut,
		body:     `{"refusalCode":"name_taken","takenById":"7f0b1d7e-0000-4000-8000-000000011397","error":"A global variable named \"API_TOKEN\" already exists in this project. Global variable names must be unique."}`,
	},
	{
		thrower:  "IncidentCustomFieldService, a rename",
		reader:   "may read it",
		resource: "oneuptime_incident_custom_field",
		method:   http.MethodPut,
		body:     `{"refusalCode":"name_taken","takenById":"7f0b1d7e-0000-4000-8000-000000011397","error":"Another incident custom field already has this name. Choose a different name."}`,
	},
	{
		thrower:  "CustomNotificationChannelService, a create",
		reader:   "may read it",
		resource: "",
		method:   http.MethodPost,
		body:     `{"refusalCode":"name_taken","takenById":"7f0b1d7e-0000-4000-8000-000000011397","error":"A custom channel named ops pager already exists. Give this one another name, so people can tell them apart."}`,
	},
	{
		thrower:  "SecurityWatchlistService, a rename",
		reader:   "may read it",
		resource: "oneuptime_security_watchlist",
		method:   http.MethodPut,
		body:     `{"refusalCode":"name_taken","takenById":"7f0b1d7e-0000-4000-8000-000000011397","error":"This project already has a watchlist named VIP_users."}`,
	},
	{
		thrower:  "ProjectService, a create",
		reader:   "may read it",
		resource: "",
		method:   http.MethodPost,
		body:     `{"refusalCode":"name_taken","takenById":"7f0b1d7e-0000-4000-8000-000000011397","error":"You already have a project with the same name. Choose another name."}`,
	},
	{
		thrower:  "DiscoveredResourceCreate, a create",
		reader:   "may read it",
		resource: "oneuptime_kubernetes_cluster",
		method:   http.MethodPost,
		body:     `{"refusalCode":"name_taken","takenById":"7f0b1d7e-0000-4000-8000-000000011397","error":"Another Kubernetes cluster is already named \"Prod-Cluster\". Give this one a different display name."}`,
	},
	{
		thrower:  "DiscoveredResourceUpdate, a rename",
		reader:   "may read it",
		resource: "oneuptime_ceph_cluster",
		method:   http.MethodPut,
		body:     `{"refusalCode":"name_taken","takenById":"7f0b1d7e-0000-4000-8000-000000011397","error":"Another Ceph cluster is already named \"CEPH-PROD\"."}`,
	},
	{
		thrower:  "a unique index, a create",
		reader:   "may read it",
		resource: "oneuptime_data_product",
		method:   http.MethodPost,
		body:     `{"refusalCode":"name_taken","takenById":"7f0b1d7e-0000-4000-8000-000000011397","error":"A Data Product with the same Project Id, Name already exists. Please use different values and try again."}`,
	},
	{
		thrower:  "a unique index, a rename",
		reader:   "may read it",
		resource: "oneuptime_data_product",
		method:   http.MethodPut,
		body:     `{"refusalCode":"name_taken","takenById":"7f0b1d7e-0000-4000-8000-000000011397","error":"A Data Product with the same Project Id, Name already exists. Please use different values and try again."}`,
	},
	{
		thrower:  "RequiredUniqueNames, a create",
		reader:   "may read it",
		resource: "oneuptime_monitor_group",
		method:   http.MethodPost,
		body:     `{"refusalCode":"name_taken","takenById":"7f0b1d7e-0000-4000-8000-000000011397","error":"Another monitor group in this project is already called Edge, and the project requires unique names. Pick another name."}`,
	},
	{
		thrower:  "RequiredUniqueNames, a rename",
		reader:   "may read it",
		resource: "oneuptime_monitor_group",
		method:   http.MethodPut,
		body:     `{"refusalCode":"name_taken","takenById":"7f0b1d7e-0000-4000-8000-000000011397","error":"Another monitor group in this project is already called Edge, and the project requires unique names. Pick another name."}`,
	},
	{
		thrower:  "UniqueColumnBy, a create",
		reader:   "may not read it",
		resource: "oneuptime_incident_severity",
		method:   http.MethodPost,
		body:     `{"refusalCode":"name_taken","error":"Incident Severity with the same name already exists."}`,
	},
	{
		thrower:  "ArchivableValueGuard, a create",
		reader:   "may not read it",
		resource: "oneuptime_incident_severity",
		method:   http.MethodPost,
		body:     `{"refusalCode":"name_taken_by_archived","error":"An archived incident severity is already called \"Sev 1\". Unarchive it in Incidents > Settings > Incident Severity, or choose another name."}`,
	},
	{
		thrower:  "UniqueNameInProject, a create",
		reader:   "may not read it",
		resource: "oneuptime_team",
		method:   http.MethodPost,
		body:     `{"refusalCode":"name_taken","error":"There is already a team called platform in this project. Pick another name."}`,
	},
	{
		thrower:  "LabelService, a create",
		reader:   "may not read it",
		resource: "oneuptime_label",
		method:   http.MethodPost,
		body:     `{"refusalCode":"name_taken","error":"There is already a label called production in this project. Pick another name."}`,
	},
	{
		thrower:  "DiscoveredResourceCreate, a create",
		reader:   "may not read it",
		resource: "oneuptime_kubernetes_cluster",
		method:   http.MethodPost,
		body:     `{"refusalCode":"name_taken","error":"Another Kubernetes cluster is already named \"Prod-Cluster\". Give this one a different display name."}`,
	},
	{
		thrower:  "DiscoveredResourceUpdate, a rename",
		reader:   "may not read it",
		resource: "oneuptime_ceph_cluster",
		method:   http.MethodPut,
		body:     `{"refusalCode":"name_taken","error":"Another Ceph cluster is already named \"CEPH-PROD\"."}`,
	},
	{
		thrower:  "a unique index, a create",
		reader:   "may not read it",
		resource: "oneuptime_data_product",
		method:   http.MethodPost,
		body:     `{"refusalCode":"name_taken","error":"A Data Product with the same Project Id, Name already exists. Please use different values and try again."}`,
	},
	{
		thrower:  "RequiredUniqueNames, a create",
		reader:   "may not read it",
		resource: "oneuptime_monitor_group",
		method:   http.MethodPost,
		body:     `{"refusalCode":"name_taken","error":"Another monitor group in this project is already called edge, and the project requires unique names. Pick another name."}`,
	},
	{
		thrower:  "RequiredUniqueNames, a rename",
		reader:   "may not read it",
		resource: "oneuptime_monitor_group",
		method:   http.MethodPut,
		body:     `{"refusalCode":"name_taken","error":"Another monitor group in this project is already called EDGE, and the project requires unique names. Pick another name."}`,
	},
}

// A recorded refusal's sentence, code and ID, as the server sent them.
type recordedRefusalBody struct {
	Error       string `json:"error"`
	RefusalCode string `json:"refusalCode"`
	TakenByID   string `json:"takenById"`
}

func readRecordedRefusal(t *testing.T, refusal recordedNameTakenRefusal) recordedRefusalBody {
	t.Helper()
	var body recordedRefusalBody
	if err := json.Unmarshal([]byte(refusal.body), &body); err != nil {
		t.Fatalf("%s (%s): the recorded body is not JSON: %s", refusal.thrower, refusal.reader, err)
	}
	return body
}

// The address the import line writes: the resource's own, or one to fill in.
func recordedImportAddress(refusal recordedNameTakenRefusal) string {
	if refusal.resource == "" {
		return "<address>"
	}
	return refusal.resource + ".<name>"
}

// Every check that refuses a taken name, and both of its keys where it has a key that may not read.
func TestRecordedNameTakenRefusals_EachSaysWhatItsKeyMayKnow(t *testing.T) {
	if len(recordedNameTakenRefusals) == 0 {
		t.Fatalf("no refusal is recorded")
	}

	readable := map[string]bool{}
	for _, refusal := range recordedNameTakenRefusals {
		body := readRecordedRefusal(t, refusal)

		if body.Error == "" {
			t.Errorf("%s (%s): the refusal has no sentence", refusal.thrower, refusal.reader)
		}
		if body.RefusalCode != nameTakenRefusalCode && body.RefusalCode != nameTakenByArchivedRefusalCode {
			t.Errorf("%s (%s): %q is no code of a taken name", refusal.thrower, refusal.reader, body.RefusalCode)
		}

		switch refusal.reader {
		case "may read it":
			readable[refusal.thrower] = true
			if body.TakenByID != recordedHolderID {
				t.Errorf("%s: a key that may read the record is told its ID, got %q", refusal.thrower, body.TakenByID)
			}
		case "may not read it":
			if body.TakenByID != "" || strings.Contains(refusal.body, recordedHolderID) {
				t.Errorf("%s: a key that may not read the record is told nothing of it: %s", refusal.thrower, refusal.body)
			}
		default:
			t.Errorf("%s: %q is neither key", refusal.thrower, refusal.reader)
		}

		isRename := strings.HasSuffix(refusal.thrower, ", a rename")
		if isRename != (refusal.method == http.MethodPut) {
			t.Errorf("%s: a rename is a PUT and a create a POST, got %s", refusal.thrower, refusal.method)
		}
	}

	// Each check the server holds to it, read by a key that may read the record.
	for _, thrower := range []string{
		"UniqueColumnBy, a create",
		"UniqueColumnBy, a rename",
		"ArchivableValueGuard, a create",
		"UniqueNameInProject, a create",
		"UniqueNameInProject, a rename",
		"LabelService, a create",
		"CustomRoleService, a create",
		"CustomRoleService, a rename",
		"RunbookVariableService, a rename",
		"WorkflowVariableService, a rename",
		"IncidentCustomFieldService, a rename",
		"CustomNotificationChannelService, a create",
		"SecurityWatchlistService, a rename",
		"ProjectService, a create",
		"DiscoveredResourceCreate, a create",
		"DiscoveredResourceUpdate, a rename",
		"a unique index, a create",
		"a unique index, a rename",
		"RequiredUniqueNames, a create",
		"RequiredUniqueNames, a rename",
	} {
		if !readable[thrower] {
			t.Errorf("%s: no refusal is recorded for a key that may read the record", thrower)
		}
	}
}

// A key that may read the record: once nothing gave the name up, the error names it, with the line that imports it.
func TestRecordedNameTakenRefusals_AKeyThatMayReadTheRecordIsToldWhichOneAndTheLineThatImportsIt(t *testing.T) {
	for _, refusal := range recordedNameTakenRefusals {
		body := readRecordedRefusal(t, refusal)
		if refusal.reader != "may read it" || body.RefusalCode != nameTakenRefusalCode {
			continue
		}

		t.Run(refusal.thrower, func(t *testing.T) {
			err := writeAs(t, refusingServer(t, refusal.body), refusal.method, refusal.resource)
			if err == nil {
				t.Fatalf("a refused write went through")
			}

			importInto := " If it is outside this configuration, such as one OneUptime made with the project, give this resource another name, or import that record into this resource, at the address Terraform shows with this error:"
			if refusal.method == http.MethodPut {
				importInto = " If it is outside this configuration, such as one OneUptime made with the project, give this resource another name, or import that record into a resource of its own and rename it there:"
			}

			want := "the OneUptime API returned status 400: " + body.Error +
				" The name was still taken after asking again for 30ms." +
				" The record that has it is " + recordedHolderID + "." +
				importInto +
				"\n\n  terraform import " + recordedImportAddress(refusal) + " " + recordedHolderID +
				"\n\n" + swapAdvice
			if err.Error() != want {
				t.Errorf("expected\n%s\ngot\n%s", want, err)
			}
		})
	}
}

// A key that may not read the record: the advice it always had, naming none.
func TestRecordedNameTakenRefusals_AKeyThatMayNotReadTheRecordIsToldNothingOfIt(t *testing.T) {
	for _, refusal := range recordedNameTakenRefusals {
		body := readRecordedRefusal(t, refusal)
		if refusal.reader != "may not read it" || body.RefusalCode != nameTakenRefusalCode {
			continue
		}

		t.Run(refusal.thrower, func(t *testing.T) {
			err := writeAs(t, refusingServer(t, refusal.body), refusal.method, refusal.resource)
			if err == nil {
				t.Fatalf("a refused write went through")
			}

			if err.Error() != adviceWithoutTheRecord(body.Error) {
				t.Errorf("expected\n%s\ngot\n%s", adviceWithoutTheRecord(body.Error), err)
			}
			for _, words := range []string{"terraform import", "The record that has it", recordedHolderID} {
				if strings.Contains(err.Error(), words) {
					t.Errorf("the error names a record the key may not read (%q): %s", words, err)
				}
			}
		})
	}
}

// A name only an archived record has: the server's sentence alone, at once, whoever asks.
func TestRecordedNameTakenRefusals_ANameOnlyAnArchivedRecordHasIsTheServersSentenceAlone(t *testing.T) {
	archived := 0
	for _, refusal := range recordedNameTakenRefusals {
		body := readRecordedRefusal(t, refusal)
		if body.RefusalCode != nameTakenByArchivedRefusalCode {
			continue
		}
		archived++

		t.Run(refusal.thrower+", "+refusal.reader, func(t *testing.T) {
			err := writeAs(t, refusingServer(t, refusal.body), refusal.method, refusal.resource)
			if err == nil {
				t.Fatalf("a refused write went through")
			}

			if err.Error() != "the OneUptime API returned status 400: "+body.Error {
				t.Errorf("expected the server's sentence alone, got\n%s", err)
			}
		})
	}

	if archived == 0 {
		t.Errorf("no refusal of a name an archived record has is recorded")
	}
}
