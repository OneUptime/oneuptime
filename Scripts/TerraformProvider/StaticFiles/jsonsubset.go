package provider

import (
	"context"
	"encoding/json"
	"fmt"
	"reflect"

	"github.com/hashicorp/terraform-plugin-framework/attr"
	"github.com/hashicorp/terraform-plugin-framework/diag"
	"github.com/hashicorp/terraform-plugin-framework/types/basetypes"
	"github.com/hashicorp/terraform-plugin-go/tftypes"
)

// JSONSubsetType is a Plugin Framework string type for complex-JSON fields.
// Its semantic-equality returns true when the planned JSON is a structural
// subset of the actual JSON: same shape, same scalars at every leaf, but the
// actual side may have additional keys filled in by the server (e.g. defaults).
// This prevents "Provider produced inconsistent result after apply" without
// having to teach the provider about every server-side default.
type JSONSubsetType struct {
	basetypes.StringType
}

var _ basetypes.StringTypable = JSONSubsetType{}

func (t JSONSubsetType) Equal(o attr.Type) bool {
	other, ok := o.(JSONSubsetType)
	if !ok {
		return false
	}
	return t.StringType.Equal(other.StringType)
}

func (t JSONSubsetType) String() string {
	return "JSONSubsetType"
}

func (t JSONSubsetType) ValueType(_ context.Context) attr.Value {
	return JSONSubsetValue{}
}

func (t JSONSubsetType) ValueFromString(_ context.Context, in basetypes.StringValue) (basetypes.StringValuable, diag.Diagnostics) {
	return JSONSubsetValue{StringValue: in}, nil
}

func (t JSONSubsetType) ValueFromTerraform(ctx context.Context, in tftypes.Value) (attr.Value, error) {
	val, err := t.StringType.ValueFromTerraform(ctx, in)
	if err != nil {
		return nil, err
	}
	sv, ok := val.(basetypes.StringValue)
	if !ok {
		return nil, fmt.Errorf("unexpected base value type: %T", val)
	}
	return JSONSubsetValue{StringValue: sv}, nil
}

// JSONSubsetValue is the value half of JSONSubsetType. It embeds the standard
// StringValue, so all the usual accessors (ValueString, IsNull, IsUnknown)
// keep working without change at call sites.
type JSONSubsetValue struct {
	basetypes.StringValue
}

var _ basetypes.StringValuableWithSemanticEquals = JSONSubsetValue{}

func (v JSONSubsetValue) Type(_ context.Context) attr.Type {
	return JSONSubsetType{}
}

func (v JSONSubsetValue) Equal(o attr.Value) bool {
	other, ok := o.(JSONSubsetValue)
	if !ok {
		return false
	}
	return v.StringValue.Equal(other.StringValue)
}

// StringSemanticEquals reports the new state and the prior planned value as
// equal when the planned JSON is a structural subset of the new-state JSON.
//
// The Plugin Framework invokes this as
// proposedNewValuable.StringSemanticEquals(ctx, priorValuable), so the
// receiver (newState below) is the post-apply / refreshed value and the
// argument (plan) is the prior planned value. We treat them as equal iff
// plan ⊆ newState — i.e. the only difference is keys the server filled in
// as defaults.
func (v JSONSubsetValue) StringSemanticEquals(_ context.Context, priorValuable basetypes.StringValuable) (bool, diag.Diagnostics) {
	var diags diag.Diagnostics
	newState := v
	plan, ok := priorValuable.(JSONSubsetValue)
	if !ok {
		return false, diags
	}
	// Null/unknown is a byte-level concept; subset semantics don't apply.
	if newState.IsNull() || newState.IsUnknown() || plan.IsNull() || plan.IsUnknown() {
		return newState.StringValue.Equal(plan.StringValue), diags
	}
	// Identical strings are trivially equal — skip the JSON parse.
	if newState.StringValue.Equal(plan.StringValue) {
		return true, diags
	}
	// For values that aren't JSON (color codes, base64, etc.) byte equality
	// is the only meaningful comparison, and it already failed above.
	var planJSON, stateJSON interface{}
	if json.Unmarshal([]byte(plan.ValueString()), &planJSON) != nil {
		return false, diags
	}
	if json.Unmarshal([]byte(newState.ValueString()), &stateJSON) != nil {
		return false, diags
	}
	return jsonIsSubset(planJSON, stateJSON), diags
}

// NewJSONSubsetNull returns a typed null value.
func NewJSONSubsetNull() JSONSubsetValue {
	return JSONSubsetValue{StringValue: basetypes.NewStringNull()}
}

// NewJSONSubsetUnknown returns a typed unknown value.
func NewJSONSubsetUnknown() JSONSubsetValue {
	return JSONSubsetValue{StringValue: basetypes.NewStringUnknown()}
}

// NewJSONSubsetValue wraps a concrete string.
func NewJSONSubsetValue(s string) JSONSubsetValue {
	return JSONSubsetValue{StringValue: basetypes.NewStringValue(s)}
}

// jsonIsSubset returns true when every leaf in plan exists with the same
// value in actual. Maps: every key in plan must exist in actual (with a
// subset value); actual may have extra keys. In a RestrictionTimes value, a
// restriction's type is read under either of its spellings
// (restrictionTimesValueIsSubset). Slices: same length, positional subset
// comparison. Strings: equal, or the same instant (sameInstant). Other
// scalars: reflect.DeepEqual.
func jsonIsSubset(plan, actual interface{}) bool {
	switch p := plan.(type) {
	case map[string]interface{}:
		a, ok := actual.(map[string]interface{})
		if !ok {
			return false
		}
		plannedRestriction, actualRestriction, isRestriction := restrictionTimesValues(p, a)
		for key, pv := range p {
			av, exists := a[key]
			if !exists {
				return false
			}
			if isRestriction && key == "value" {
				if !restrictionTimesValueIsSubset(plannedRestriction, actualRestriction) {
					return false
				}
				continue
			}
			if !jsonIsSubset(pv, av) {
				return false
			}
		}
		return true
	case []interface{}:
		a, ok := actual.([]interface{})
		if !ok {
			return false
		}
		if len(p) != len(a) {
			return false
		}
		for i := range p {
			if !jsonIsSubset(p[i], a[i]) {
				return false
			}
		}
		return true
	case string:
		a, ok := actual.(string)
		if !ok {
			return false
		}
		return p == a || sameInstant(p, a)
	default:
		return reflect.DeepEqual(plan, actual)
	}
}

/*
 * A RESTRICTION'S TYPE, UNDER EITHER OF ITS SPELLINGS
 * (OneUptime/oneuptime#11514).
 *
 * A RestrictionTimes value - a schedule layer's restriction_times, an
 * on-call rule's working_hours - names its type under restrictionType. The
 * key was spelled restictionType, without the second "r", and until
 * OneUptime 18.0.0 that was the only spelling a server read
 * (OneUptime/oneuptime#11269). Since 18.0.0 a server reads both on write,
 * for good, and answers with the type under both. The older spelling in
 * answers is deprecated, and goes in the first major version released on or
 * after 1 June 2027 (OneUptime/oneuptime#11456, #11515).
 *
 * Every configuration copied from the provider's examples before then writes
 * restictionType, and jsonIsSubset wants every key a configuration writes to
 * be in the answer. Once answers carry restrictionType alone, each of those
 * configurations would fail its apply with "Provider produced inconsistent
 * result after apply", and plan a change after every refresh. So inside a
 * RestrictionTimes value, and only there, a type written under either
 * spelling is compared with the type the answer names, read as OneUptime
 * reads one: under restrictionType, else under restictionType, which is all
 * a server before 18.0.0 answers with. Against an answer that names no type,
 * the keys are compared as they are, as before.
 */

// The keys a restriction's type is written under, in the order OneUptime
// reads them (RestrictionTimes.readRestrictionType): its name, then its
// older spelling.
var restrictionTypeKeys = []string{"restrictionType", "restictionType"}

func isRestrictionTypeKey(key string) bool {
	for _, typeKey := range restrictionTypeKeys {
		if key == typeKey {
			return true
		}
	}
	return false
}

// restrictionTypeOf is the type a restriction's value names, as OneUptime
// reads it: None, Daily or Weekly under restrictionType, else under
// restictionType. "" when neither names one.
func restrictionTypeOf(value map[string]interface{}) string {
	for _, key := range restrictionTypeKeys {
		if text, ok := value[key].(string); ok {
			switch text {
			case "None", "Daily", "Weekly":
				return text
			}
		}
	}
	return ""
}

// restrictionTimesValues is the value of each side when both are a
// RestrictionTimes value: {"_type": "RestrictionTimes", "value": {...}}.
func restrictionTimesValues(plan, actual map[string]interface{}) (map[string]interface{}, map[string]interface{}, bool) {
	if plan["_type"] != "RestrictionTimes" || actual["_type"] != "RestrictionTimes" {
		return nil, nil, false
	}
	plannedValue, plannedOK := plan["value"].(map[string]interface{})
	actualValue, actualOK := actual["value"].(map[string]interface{})
	if !plannedOK || !actualOK {
		return nil, nil, false
	}
	return plannedValue, actualValue, true
}

// restrictionTimesValueIsSubset is jsonIsSubset for a restriction's value,
// with its type read under either spelling: each type the plan writes, under
// either, must be the one the answer names. A plan whose two spellings name
// different types is never a subset.
func restrictionTimesValueIsSubset(plan, actual map[string]interface{}) bool {
	named := restrictionTypeOf(actual)
	for key, pv := range plan {
		if named != "" && isRestrictionTypeKey(key) {
			if written, ok := pv.(string); !ok || written != named {
				return false
			}
			continue
		}
		av, exists := actual[key]
		if !exists || !jsonIsSubset(pv, av) {
			return false
		}
	}
	return true
}

// sameInstant reports two strings as equal when both are RFC 3339 timestamps
// of the same instant. The server writes a DateTime inside JSON back with
// toISOString(), in UTC and always with milliseconds, so
// "2026-08-17T07:00:00Z", which is what timeadd() returns, came back as
// "2026-08-17T07:00:00.000Z" and failed the apply
// (OneUptime/terraform-provider-oneuptime#11). Top-level timestamp attributes
// are held to the same rule by RFC3339Type.
func sameInstant(plan, actual string) bool {
	planned, err := parseRFC3339(plan)
	if err != nil {
		return false
	}
	returned, err := parseRFC3339(actual)
	if err != nil {
		return false
	}
	return planned.Equal(returned)
}
