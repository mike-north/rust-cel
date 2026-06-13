// Command celgo-diff is the cel-go side of the rust-cel differential testing
// harness. It runs a newline-delimited JSON (NDJSON) request/response loop over
// stdio: each line on stdin is a request describing a CEL expression to
// evaluate, and each line on stdout is the corresponding response.
//
// The Rust driver (xtask diff-conformance) spawns this program, streams
// expressions, evaluates the same expressions through the rust-cel `cel` crate,
// normalizes both outcomes into the same tagged-JSON value encoding, and diffs
// them.
//
// # Protocol
//
// Requests (one JSON object per line):
//
//	{"expr": "1 + 1"}
//
// Responses (one JSON object per line). Exactly one outcome field is present:
//
//	{"outcome": "result",      "value": {"int": "2"}}
//	{"outcome": "parse_error", "message": "..."}
//	{"outcome": "check_error", "message": "..."}
//	{"outcome": "eval_error",  "message": "..."}
//
// A request {"op": "shutdown"} terminates the loop cleanly.
//
// # Value normalization (tagged JSON)
//
// Both sides encode CEL values into a single-key tagged JSON object so that
// types that JSON cannot distinguish (int vs uint vs double, list vs map order)
// round-trip losslessly and compare structurally:
//
//	null      -> {"null": null}
//	bool      -> {"bool": true}
//	int       -> {"int": "42"}          (decimal string; int64 range)
//	uint      -> {"uint": "7"}          (decimal string; uint64 range)
//	double    -> {"double": 1.5}        (or "NaN" / "Inf" / "-Inf" as strings)
//	string    -> {"string": "hi"}
//	bytes     -> {"bytes": "aGk="}      (standard base64)
//	list      -> {"list": [<tagged>...]}
//	map       -> {"map": [[<k>,<v>]...]} (key/value pairs sorted by json.Marshal(keyTag) for determinism)
//	type      -> {"type": "int"}
//	timestamp -> {"timestamp": "1970-01-01T00:00:01Z"} (RFC3339, UTC)
//	duration  -> {"duration": "3600s"}  (CEL canonical seconds form)
//
// Doubles that are integral are still encoded as JSON numbers; non-finite
// doubles use the string sentinels above to survive JSON.
package main

import (
	"bufio"
	"encoding/base64"
	"encoding/json"
	"fmt"
	"math"
	"os"
	"sort"
	"strconv"
	"time"

	"github.com/google/cel-go/cel"
	"github.com/google/cel-go/common/types"
	"github.com/google/cel-go/common/types/ref"
	"github.com/google/cel-go/common/types/traits"
	"github.com/google/cel-go/ext"

	dpb "google.golang.org/protobuf/types/known/durationpb"
	tpb "google.golang.org/protobuf/types/known/timestamppb"
)

// request is one line of stdin.
type request struct {
	Op   string `json:"op,omitempty"`
	Expr string `json:"expr"`
}

// response is one line of stdout. Exactly one of value/message is meaningful
// depending on Outcome.
type response struct {
	Outcome string          `json:"outcome"`
	Value   json.RawMessage `json:"value,omitempty"`
	Message string          `json:"message,omitempty"`
}

func main() {
	env, err := newEnv()
	if err != nil {
		fmt.Fprintf(os.Stderr, "celgo-diff: failed to construct environment: %v\n", err)
		os.Exit(1)
	}

	reader := bufio.NewReaderSize(os.Stdin, 1<<20)
	writer := bufio.NewWriterSize(os.Stdout, 1<<20)
	defer writer.Flush()

	decoder := json.NewDecoder(reader)
	for {
		var req request
		if err := decoder.Decode(&req); err != nil {
			// EOF or a malformed stream terminates the loop. The driver
			// controls the stream, so this is the normal shutdown path.
			return
		}
		if req.Op == "shutdown" {
			return
		}

		resp := evaluate(env, req.Expr)
		line, err := json.Marshal(resp)
		if err != nil {
			fmt.Fprintf(os.Stderr, "celgo-diff: failed to marshal response: %v\n", err)
			os.Exit(1)
		}
		writer.Write(line)
		writer.WriteByte('\n')
		// Flush per response so the driver's blocking read makes progress.
		if err := writer.Flush(); err != nil {
			fmt.Fprintf(os.Stderr, "celgo-diff: failed to flush response: %v\n", err)
			os.Exit(1)
		}
	}
}

// newEnv constructs the cel-go environment with the extension set closest to
// rust-cel's default. See tools/diffharness/README.md for the parity table.
func newEnv() (*cel.Env, error) {
	return cel.NewEnv(
		// rust-cel's Env::default() enables cross-type numeric comparisons
		// (double<int, int<uint, ...). cel-go leaves them off by default, so
		// enable the matching option here to keep the two checkers aligned;
		// otherwise every cross-type comparison would surface as a cel-go
		// check error against a rust-cel value. See the extension-parity table
		// in tools/diffharness/README.md.
		cel.CrossTypeNumericComparisons(true),
		cel.OptionalTypes(),
		ext.Strings(),
		ext.Math(),
		ext.Lists(),
		ext.Sets(),
		ext.Encoders(),
		ext.Bindings(),
		ext.TwoVarComprehensions(),
	)
}

// evaluate compiles and runs one expression, classifying any failure as a
// parse, check, or eval error.
func evaluate(env *cel.Env, expr string) response {
	// cel-go's Parse and Check are separate steps, which lets us distinguish
	// parse errors from check errors precisely.
	ast, iss := env.Parse(expr)
	if iss != nil && iss.Err() != nil {
		return response{Outcome: "parse_error", Message: iss.Err().Error()}
	}

	checked, iss := env.Check(ast)
	if iss != nil && iss.Err() != nil {
		return response{Outcome: "check_error", Message: iss.Err().Error()}
	}

	prg, err := env.Program(checked)
	if err != nil {
		// Program construction failure is a planning/check-adjacent failure.
		return response{Outcome: "check_error", Message: err.Error()}
	}

	out, _, err := prg.Eval(cel.NoVars())
	if err != nil {
		return response{Outcome: "eval_error", Message: err.Error()}
	}

	// A returned *types.Err is an evaluation error surfaced as a value.
	if errVal, ok := out.(*types.Err); ok {
		return response{Outcome: "eval_error", Message: errVal.String()}
	}

	tagged, nerr := normalize(out)
	if nerr != nil {
		// A value we cannot normalize is treated as an eval error so the diff
		// driver records a comparable class rather than crashing.
		return response{Outcome: "eval_error", Message: "normalize: " + nerr.Error()}
	}
	raw, err := json.Marshal(tagged)
	if err != nil {
		return response{Outcome: "eval_error", Message: "marshal: " + err.Error()}
	}
	return response{Outcome: "result", Value: raw}
}

// normalize converts a cel-go ref.Val into the tagged-JSON representation
// described in this file's package comment.
func normalize(v ref.Val) (any, error) {
	switch val := v.(type) {
	case types.Null:
		return map[string]any{"null": nil}, nil
	case types.Bool:
		return map[string]any{"bool": bool(val)}, nil
	case types.Int:
		return map[string]any{"int": strconv.FormatInt(int64(val), 10)}, nil
	case types.Uint:
		return map[string]any{"uint": strconv.FormatUint(uint64(val), 10)}, nil
	case types.Double:
		return map[string]any{"double": normalizeDouble(float64(val))}, nil
	case types.String:
		return map[string]any{"string": string(val)}, nil
	case types.Bytes:
		return map[string]any{"bytes": base64.StdEncoding.EncodeToString([]byte(val))}, nil
	case types.Duration:
		// CEL's canonical duration string form is seconds with an `s` suffix.
		d := val.Duration
		return map[string]any{"duration": formatDuration(d)}, nil
	case types.Timestamp:
		return map[string]any{"timestamp": formatTimestamp(val.Time)}, nil
	case *types.Type:
		return map[string]any{"type": val.TypeName()}, nil
	}

	// Aggregate types are handled via traits so the concrete list/map
	// implementation does not matter.
	if lister, ok := v.(traits.Lister); ok {
		return normalizeList(lister)
	}
	if mapper, ok := v.(traits.Mapper); ok {
		return normalizeMap(mapper)
	}

	// Fall back to the underlying Go value for well-known wrappers.
	switch native := v.Value().(type) {
	case *tpb.Timestamp:
		return map[string]any{"timestamp": formatTimestamp(native.AsTime())}, nil
	case *dpb.Duration:
		return map[string]any{"duration": formatDuration(native.AsDuration())}, nil
	}

	return nil, fmt.Errorf("unsupported cel value type %s", v.Type().TypeName())
}

func normalizeList(lister traits.Lister) (any, error) {
	size, ok := lister.Size().(types.Int)
	if !ok {
		return nil, fmt.Errorf("list size is not an int")
	}
	items := make([]any, 0, int(size))
	for i := types.Int(0); i < size; i++ {
		elem := lister.Get(i)
		if err, ok := elem.(*types.Err); ok {
			return nil, fmt.Errorf("list element error: %s", err.String())
		}
		norm, err := normalize(elem)
		if err != nil {
			return nil, err
		}
		items = append(items, norm)
	}
	return map[string]any{"list": items}, nil
}

func normalizeMap(mapper traits.Mapper) (any, error) {
	size, ok := mapper.Size().(types.Int)
	if !ok {
		return nil, fmt.Errorf("map size is not an int")
	}

	type kv struct {
		keyTag  any
		valTag  any
		sortStr string
	}
	pairs := make([]kv, 0, int(size))

	it := mapper.Iterator()
	for it.HasNext() == types.True {
		key := it.Next()
		val := mapper.Get(key)
		if err, ok := val.(*types.Err); ok {
			return nil, fmt.Errorf("map value error: %s", err.String())
		}
		keyTag, err := normalize(key)
		if err != nil {
			return nil, err
		}
		valTag, err := normalize(val)
		if err != nil {
			return nil, err
		}
		// cel-go map iteration order is not deterministic across runs, so we
		// sort pairs by a canonical key string to make the encoding stable and
		// comparable with the Rust side (which also sorts map entries).
		ks, err := json.Marshal(keyTag)
		if err != nil {
			return nil, err
		}
		pairs = append(pairs, kv{keyTag: keyTag, valTag: valTag, sortStr: string(ks)})
	}
	sort.Slice(pairs, func(i, j int) bool { return pairs[i].sortStr < pairs[j].sortStr })

	entries := make([]any, 0, len(pairs))
	for _, p := range pairs {
		entries = append(entries, []any{p.keyTag, p.valTag})
	}
	return map[string]any{"map": entries}, nil
}

// normalizeDouble encodes a float64 so non-finite values survive JSON.
func normalizeDouble(d float64) any {
	switch {
	case math.IsNaN(d):
		return "NaN"
	case math.IsInf(d, 1):
		return "Inf"
	case math.IsInf(d, -1):
		return "-Inf"
	default:
		return d
	}
}

// formatTimestamp renders a timestamp in canonical RFC3339 UTC form. Nanosecond
// precision is preserved when present.
func formatTimestamp(t time.Time) string {
	return t.UTC().Format(time.RFC3339Nano)
}

// formatDuration renders a duration in CEL's canonical `<seconds>s` form,
// preserving fractional seconds without trailing zeros.
func formatDuration(d time.Duration) string {
	secs := d.Seconds()
	// Use the shortest representation that round-trips, then append the unit.
	s := strconv.FormatFloat(secs, 'f', -1, 64)
	return s + "s"
}
