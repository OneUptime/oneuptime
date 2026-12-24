package provider

/*
 * A change that a plan shows reaches OneUptime (#18883): an update sends the
 * attribute, or the record is replaced. For some records OneUptime has no
 * update, such as a file, a packet capture or the entries of a feed. A change
 * of one was planned in place and sent nowhere: the apply ended with
 * "Provider returned invalid result object after apply", and OneUptime kept
 * what it had. The provider is asked for every attribute of every resource
 * here, so a resource that is added later is held to it from its first day.
 */

import (
	"context"
	"fmt"
	"slices"
	"strings"
	"testing"

	"github.com/hashicorp/terraform-plugin-framework/resource/schema"
	"github.com/hashicorp/terraform-plugin-framework/schema/validator"
	"github.com/hashicorp/terraform-plugin-go/tftypes"
)

func TestEveryChangeReachesOneUptime(t *testing.T) {
	api := newSpellingAPI(t)
	driver := newSettleTerraformAt(t, api.server.URL)
	checked, replaced := 0, []string{}
	for _, described := range everyResource(t) {
		if described.typeName == resourceOfAllLayers {
			// It has tests of its own (resource_on_call_schedule_layers_test.go).
			continue
		}
		checked++
		t.Run(described.typeName, func(t *testing.T) {
			tf := *driver
			tf.t = t
			if checkChangesReachOneUptime(&tf, api, described) {
				replaced = append(replaced, described.typeName)
			}
		})
	}
	// Floors, not counts: a test that read no attribute would pass.
	if checked < 400 {
		t.Errorf("checked %d resources, expected at least 400", checked)
	}
	for _, name := range []string{"oneuptime_file", "oneuptime_packet_capture", "oneuptime_alert_feed"} {
		if !slices.Contains(replaced, name) {
			t.Errorf("OneUptime has no update for %s, and a change of its attributes does not replace it", name)
		}
	}
}

// checkChangesReachOneUptime changes every attribute of a record at once,
// twice: from no value to one, for all that a configuration may leave out, and
// then from one value to another. It says whether each change replaces the
// record.
func checkChangesReachOneUptime(tf *settleTerraform, api *spellingAPI, described spelledResource) bool {
	t := tf.t
	t.Helper()
	api.holds(described, func(_, text string) string { return text })
	objectType := tf.objectType(described.typeName)
	config := described.config(tf, nil)
	held := tf.create(described.typeName, config)

	isAlwaysReplaced := true
	for change := 1; change <= 2; change++ {
		before := attributeValues(held.state)
		changed := map[string]tftypes.Value{}
		for name, attribute := range described.schema.Attributes {
			if (attribute.IsRequired() || attribute.IsOptional()) && !isChangedAnotherWay(name, attribute) {
				changed[name] = anotherValue(t, name, attribute, before[name], change)
			}
		}
		if !checkChangeReachesOneUptime(tf, api, described.typeName, held, changed, config) {
			isAlwaysReplaced = false
		}
		for name, value := range changed {
			before[name] = value
		}
		held.state = objectWith(objectType, before)
	}
	return isAlwaysReplaced
}

func checkChangeReachesOneUptime(tf *settleTerraform, api *spellingAPI, typeName string, held settled, changed map[string]tftypes.Value, config tftypes.Value) bool {
	t := tf.t
	t.Helper()
	values := attributeValues(config)
	for name, value := range changed {
		values[name] = value
	}
	written := objectWith(tf.objectType(typeName), values)

	response := tf.plan(typeName, held, written)
	before := attributesOf(t, held.state)
	planned := attributesOf(t, tf.decode(typeName, response.PlannedState))
	replaces, isOneUptimes := map[string]bool{}, map[string]bool{}
	for _, path := range response.RequiresReplace {
		replaces[attributeAt(path)] = true
	}
	for _, diagnostic := range response.Diagnostics {
		// OneUptime sets it once the record exists, and the plan says that the
		// configuration's value is never sent (serverowned.go).
		if strings.Contains(diagnostic.Summary, "is OneUptime's once the record exists") {
			isOneUptimes[attributeAt(diagnostic.Attribute)] = true
		}
	}
	sent := api.sentBy(tf, typeName, held, written)

	isAlwaysReplaced := len(changed) > 0
	for name := range changed {
		isAlwaysReplaced = isAlwaysReplaced && replaces[name]
		// A value OneUptime keeps once the record exists: no plan changes it.
		isUnchanged := sameToTerraform(t, before[name], planned[name])
		if !isUnchanged && !replaces[name] && !sent[name] && !isOneUptimes[name] {
			t.Errorf("a change of %s from %s is planned in place, and no update sends it", name, before[name])
		}
	}
	return isAlwaysReplaced
}

// attributeAt is the attribute that a path of the plan is in.
func attributeAt(path *tftypes.AttributePath) string {
	if path == nil || len(path.Steps()) == 0 {
		return ""
	}
	name, _ := path.Steps()[0].(tftypes.AttributeName)
	return string(name)
}

/*
 * isChangedAnotherWay says whether a change of an attribute is told by
 * something else than the attribute itself: the email address of a person,
 * whose ID the plan finds by it (people.go), a monitor's steps, compared step
 * by step (monitorsteps.go), and what a delete does, which no record holds
 * (deletechoices.go).
 */
func isChangedAnotherWay(name string, attribute schema.Attribute) bool {
	ctx := context.Background()
	validators := []validator.Describer{}
	switch described := attribute.(type) {
	case schema.ListNestedAttribute:
		return true
	case schema.StringAttribute:
		for _, check := range described.Validators {
			validators = append(validators, check)
		}
	case schema.SetAttribute:
		for _, check := range described.Validators {
			validators = append(validators, check)
		}
	}
	isAddress := slices.ContainsFunc(validators, func(check validator.Describer) bool {
		return strings.Contains(check.Description(ctx), emailAddressValidator{}.Description(ctx))
	})
	return isAddress || strings.HasSuffix(name, "_on_delete")
}

// anotherValue is a value an attribute does not hold, another one for each
// change.
func anotherValue(t *testing.T, name string, attribute schema.Attribute, held tftypes.Value, change int) tftypes.Value {
	t.Helper()
	valueType := held.Type()
	switch {
	case valueType.Is(tftypes.Bool):
		var was *bool
		if err := held.As(&was); err != nil {
			t.Fatalf("reading %s: %s", name, err)
		}
		return tftypes.NewValue(tftypes.Bool, was == nil || !*was)
	case valueType.Is(tftypes.Number):
		return tftypes.NewValue(tftypes.Number, 4240+change)
	case valueType.Is(tftypes.String):
		switch attribute.GetType().(type) {
		case RFC3339Type:
			return str(fmt.Sprintf("2031-06-%02dT12:00:00.000Z", change))
		case JSONSubsetType:
			return str(fmt.Sprintf(`{"changed":%d}`, change))
		case PermissionKeyType:
			return str([]string{"ProjectMember", "Viewer"}[change-1])
		}
		return str(spellingRecordID(424240 + change))
	case valueType.Is(tftypes.Set{}), valueType.Is(tftypes.List{}):
		return tftypes.NewValue(valueType, []tftypes.Value{str(spellingRecordID(424240 + change))})
	}
	t.Fatalf("%s is a %s, which this test has no value for", name, valueType)
	return tftypes.Value{}
}
