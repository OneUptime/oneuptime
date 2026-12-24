package provider

/*
 * What only an update of a record gives it, through the provider's real
 * protocol server and against a fake OneUptime API (#18787):
 *
 *   - a yes that is asked for (serverowned.go): a domain is verified once its
 *     TXT record is there. Asked for in the configuration, it is a change that
 *     the apply sends, and OneUptime's refusal is what the apply says. Given in
 *     the dashboard, no configuration takes it back;
 *   - a value no create takes, such as what OneUptime AI may do on a cluster: a
 *     new record gets it with an update of its own, so that it is what was
 *     planned.
 */

import (
	"bytes"
	"encoding/json"
	"io"
	"net/http"
	"net/http/httptest"
	"reflect"
	"slices"
	"strings"
	"testing"

	"github.com/hashicorp/terraform-plugin-go/tfprotov6"
	"github.com/hashicorp/terraform-plugin-go/tftypes"
)

const askedRecordID = "5e771e00-0000-4000-8000-0000000000d1"

// askedAPI is OneUptime with one table, which may refuse a write.
type askedAPI struct {
	*settleAPI
	table   string
	created []map[string]interface{}
	// What OneUptime fills in by itself when a record is created.
	filled map[string]interface{}
	// Why a write of data is refused, if it is.
	refusal func(isCreate bool, data map[string]interface{}) string
}

func newAskedTerraform(t *testing.T, table, typeName string) (*settleTerraform, *askedAPI) {
	t.Helper()
	api := &askedAPI{
		settleAPI: &settleAPI{
			t:       t,
			rows:    map[string]map[string]map[string]interface{}{table: {}},
			updates: map[string][]map[string]interface{}{},
			columns: map[string]map[string]settleColumn{table: settleColumnsOf(t, typeName)},
		},
		table:   table,
		refusal: func(bool, map[string]interface{}) string { return "" },
	}
	api.server = httptest.NewServer(http.HandlerFunc(api.take))
	t.Cleanup(api.server.Close)
	return newSettleTerraformAt(t, api.server.URL), api
}

// take creates a record and refuses what refusal says; the rest is settleAPI's.
func (a *askedAPI) take(w http.ResponseWriter, r *http.Request) {
	isCreate := r.Method == http.MethodPost && strings.TrimPrefix(r.URL.Path, "/api") == a.table
	if !isCreate && r.Method != http.MethodPut {
		a.handle(w, r)
		return
	}
	raw, _ := io.ReadAll(r.Body)
	r.Body = io.NopCloser(bytes.NewReader(raw))
	var body struct {
		Data map[string]interface{} `json:"data"`
	}
	if err := json.Unmarshal(raw, &body); err != nil {
		a.t.Errorf("%s %s sent a body that is not JSON: %s", r.Method, r.URL.Path, err)
	}
	if why := a.refusal(isCreate, body.Data); why != "" {
		a.reply(w, http.StatusBadRequest, map[string]interface{}{"message": why})
		return
	}
	if !isCreate {
		a.handle(w, r)
		return
	}
	a.mu.Lock()
	defer a.mu.Unlock()
	a.created = append(a.created, body.Data)
	row := map[string]interface{}{}
	for key, value := range a.filled {
		row[key] = value
	}
	for key, value := range body.Data {
		row[key] = value
	}
	a.rows[a.table][askedRecordID] = row
	a.reply(w, http.StatusOK, a.answer(a.table, askedRecordID, row, nil))
}

// says has the record say so, as OneUptime or somebody in the dashboard does.
func (a *askedAPI) says(column string, value interface{}) {
	a.mu.Lock()
	defer a.mu.Unlock()
	a.rows[a.table][askedRecordID][column] = value
}

func (a *askedAPI) requireUpdates(want ...map[string]interface{}) {
	a.t.Helper()
	got := a.updatesOf(a.table)
	if len(got) != len(want) || (len(want) > 0 && !reflect.DeepEqual(got, want)) {
		a.t.Fatalf("OneUptime was sent the updates %v, want %v", got, want)
	}
}

func recordConfig(tf *settleTerraform, typeName string, values map[string]interface{}) tftypes.Value {
	written := map[string]tftypes.Value{}
	for name, value := range values {
		switch value.(type) {
		case bool:
			written[name] = tftypes.NewValue(tftypes.Bool, value)
		default:
			written[name] = tftypes.NewValue(tftypes.String, value)
		}
	}
	return objectWith(tf.objectType(typeName), written)
}

// refusedApply applies a configuration that OneUptime refuses: what the apply
// says, and the state it leaves.
func refusedApply(tf *settleTerraform, typeName string, prior settled, config tftypes.Value) (string, tftypes.Value) {
	tf.t.Helper()
	planned := tf.plan(typeName, prior, config)
	applied, err := tf.server.ApplyResourceChange(tf.ctx, &tfprotov6.ApplyResourceChangeRequest{
		TypeName:       typeName,
		PriorState:     tf.encode(typeName, prior.state),
		PlannedState:   planned.PlannedState,
		Config:         tf.encode(typeName, config),
		PlannedPrivate: planned.PlannedPrivate,
	})
	if err != nil {
		tf.t.Fatalf("ApplyResourceChange: %s", err)
	}
	return errorTextOf(applied.Diagnostics), tf.decode(typeName, applied.NewState)
}

func TestADomainIsVerifiedByTheConfigurationOnceItsTXTRecordIsThere(t *testing.T) {
	t.Run("under Terraform", func(t *testing.T) {
		runUnderTerraform(t)
		requireThatADomainIsVerified(t)
	})
	t.Run("under Crossplane", func(t *testing.T) {
		runUnderCrossplane(t)
		requireThatADomainIsVerified(t)
	})
}

func requireThatADomainIsVerified(t *testing.T) {
	t.Helper()
	const domain = "oneuptime_domain"
	const missing = "Verification TXT record oneuptime-verification-1 not found in domain example.com."
	tf, api := newAskedTerraform(t, "/domain", domain)
	hasRecord := false
	api.refusal = func(isCreate bool, data map[string]interface{}) string {
		if data["isVerified"] != true || hasRecord {
			return ""
		}
		if isCreate {
			return "Domain cannot be verified during creation."
		}
		return missing
	}
	unverified := recordConfig(tf, domain, map[string]interface{}{"domain": "example.com"})
	verified := recordConfig(tf, domain, map[string]interface{}{"domain": "example.com", "is_verified": true})

	created := tf.create(domain, unverified)
	tf.requireNoChanges(domain, created, unverified)
	if changed := tf.changes(domain, created, verified); !slices.Contains(changed, "is_verified") {
		t.Fatalf("is_verified = true on a domain that is not verified changes %v", changed)
	}

	said, left := refusedApply(tf, domain, created, verified)
	if !strings.Contains(said, missing) {
		t.Errorf("without its TXT record, the apply says %q", said)
	}
	if !left.Equal(created.state) {
		t.Errorf("the refused apply left %s in state, want %s", left, created.state)
	}
	api.requireUpdates()

	hasRecord = true
	applied := tf.apply(domain, created, verified)
	api.requireUpdates(map[string]interface{}{"isVerified": true})
	tf.requireNoChanges(domain, tf.refresh(domain, applied), verified)

	// Taken out of the configuration again, or set to false, it stays.
	refused := recordConfig(tf, domain, map[string]interface{}{"domain": "example.com", "is_verified": false})
	for _, config := range []tftypes.Value{unverified, refused} {
		tf.requireNoChanges(domain, applied, config)
	}
}

// A yes that somebody gave since: no configuration takes it back, and an update
// of something else does not send it.
func TestAYesGivenSinceStaysWhateverTheConfigurationSays(t *testing.T) {
	for _, c := range []struct {
		table, typeName, attribute, column string
		record                             map[string]interface{}
		changed                            string
	}{
		{"/domain", "oneuptime_domain", "is_verified", "isVerified", map[string]interface{}{"domain": "example.com"}, "domain"},
		{"/status-page-subscriber", "oneuptime_status_page_subscriber", "is_unsubscribed", "isUnsubscribed", map[string]interface{}{"status_page_id": settleScheduleID, "internal_note": "A"}, "internal_note"},
		{"/status-page-subscriber", "oneuptime_status_page_subscriber", "is_subscription_confirmed", "isSubscriptionConfirmed", map[string]interface{}{"status_page_id": settleScheduleID, "internal_note": "A"}, "internal_note"},
	} {
		t.Run(c.typeName+"."+c.attribute, func(t *testing.T) {
			tf, api := newAskedTerraform(t, c.table, c.typeName)
			api.filled = map[string]interface{}{"isAddedByTeam": true}
			with := func(values map[string]interface{}) tftypes.Value {
				all := map[string]interface{}{}
				for name, value := range c.record {
					all[name] = value
				}
				for name, value := range values {
					all[name] = value
				}
				return recordConfig(tf, c.typeName, all)
			}
			silent, no := with(nil), with(map[string]interface{}{c.attribute: false})

			created := tf.create(c.typeName, no)
			api.says(c.column, true)
			for _, config := range []tftypes.Value{silent, no} {
				refreshed := tf.refresh(c.typeName, created)
				tf.requireNoChanges(c.typeName, refreshed, config)
			}
			tf.apply(c.typeName, tf.refresh(c.typeName, created), with(map[string]interface{}{c.attribute: false, c.changed: "example.org"}))
			sent := api.updatesOf(c.table)
			if len(sent) != 1 || len(sent[0]) != 1 {
				t.Fatalf("a change of %s sent %v", c.changed, sent)
			}

			// Asked for before anybody gave it, it is sent.
			api.says(c.column, false)
			refreshed := tf.refresh(c.typeName, created)
			tf.apply(c.typeName, refreshed, with(map[string]interface{}{c.attribute: true, c.changed: "example.org"}))
			sent = api.updatesOf(c.table)
			if last := sent[len(sent)-1]; !reflect.DeepEqual(last, map[string]interface{}{c.column: true}) {
				t.Fatalf("%s = true sent %v", c.attribute, last)
			}
		})
	}
}

// What OneUptime AI may do on a cluster is written by an update alone.
func TestANewRecordGetsWhatNoCreateTakes(t *testing.T) {
	const cluster = "oneuptime_kubernetes_cluster"
	tf, api := newAskedTerraform(t, "/kubernetes-cluster", cluster)
	plain := map[string]interface{}{"name": "Production", "cluster_identifier": "production"}
	tf.create(cluster, recordConfig(tf, cluster, plain))
	api.requireUpdates()

	config := recordConfig(tf, cluster, map[string]interface{}{
		"name":                        "Production",
		"cluster_identifier":          "production",
		"ai_remediation_mode":         "RequireApproval",
		"is_ai_investigation_enabled": false,
	})
	created := tf.create(cluster, config)
	for _, data := range api.created {
		for _, column := range []string{"aiRemediationMode", "isAiInvestigationEnabled"} {
			if _, sent := data[column]; sent {
				t.Errorf("a create sent %s, which no create takes: %v", column, data)
			}
		}
	}
	api.requireUpdates(map[string]interface{}{"aiRemediationMode": "RequireApproval", "isAiInvestigationEnabled": false})
	tf.requireNoChanges(cluster, tf.refresh(cluster, created), config)

	// Refused, the apply says so and the cluster it made is in state.
	api.refusal = func(isCreate bool, _ map[string]interface{}) string {
		if isCreate {
			return ""
		}
		return "Nobody may turn that on here."
	}
	said, left := refusedApply(tf, cluster, settled{state: tftypes.NewValue(tf.objectType(cluster), nil)}, config)
	if !strings.Contains(said, "Created the kubernetes cluster") || !strings.Contains(said, "Nobody may turn that on here.") {
		t.Errorf("the refused update says %q", said)
	}
	if id := settledString(t, attributesOf(t, left)["id"]); id != askedRecordID {
		t.Errorf("the cluster that was made is %q in state, want %s", id, askedRecordID)
	}
}
