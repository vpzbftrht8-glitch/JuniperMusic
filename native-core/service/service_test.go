package service

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"github.com/InkCitrus/apple-music-native-core/native"
	"strings"
	"testing"
)

type cancelledPrompt struct{}

func TestBoundedRequestsAndCloseDuringStalledSetup(t *testing.T) {
	// Setup serializes on authMu. Nothing can complete until close cancels
	// the context, so admission is deterministic regardless of scheduling.
	const requests = 512
	s := New(Config{Setup: func(ctx context.Context) error {
		<-ctx.Done()
		return ctx.Err()
	}})
	var input, output bytes.Buffer
	for i := 1; i <= requests; i++ {
		fmt.Fprintf(&input, "{\"id\":%d,\"method\":\"setup\"}\n", i)
	}
	fmt.Fprintf(&input, "{\"id\":%d,\"method\":\"state\"}\n", requests+1)
	fmt.Fprintf(&input, "{\"id\":%d,\"method\":\"close\"}\n", requests+2)
	if err := s.Serve(context.Background(), &input, &output); err != nil {
		t.Fatal(err)
	}
	seen := map[int64]bool{}
	accepted := 0
	for _, line := range bytes.Split(bytes.TrimSpace(output.Bytes()), []byte{'\n'}) {
		var r response
		if err := json.Unmarshal(line, &r); err != nil || r.ID < 1 || r.ID > requests+2 || seen[r.ID] {
			t.Fatalf("invalid or duplicate response %q", line)
		}
		seen[r.ID] = true
		if r.ID > requests {
			if !r.OK {
				t.Fatal("state or close rejected under load")
			}
		} else if r.Error == nil || r.Error.Code != "busy" {
			accepted++
		}
	}
	if len(seen) != requests+2 || accepted != 64 {
		t.Fatalf("responses=%d, outstanding setup jobs=%d, want 64", len(seen), accepted)
	}
}

func (cancelledPrompt) Credentials(context.Context) (string, string, error) {
	return "", "", errors.New("SENSITIVE_ERROR_MUST_NOT_LEAVE_PROMPT")
}
func (cancelledPrompt) Code(context.Context) (string, error) { panic("unexpected code prompt") }
func TestJSONLContractAndSanitizedFailure(t *testing.T) {
	s := New(Config{Native: native.Config{Profile: t.TempDir()}, Prompt: cancelledPrompt{}})
	input := `{"id":1,"method":"hello"}
{"id":2,"method":"volume","params":{"percent":0}}
{"id":3,"method":"state"}
{"id":4,"method":"auth"}
{"id":5,"method":"no-such-method"}
`
	var out bytes.Buffer
	if e := s.Serve(context.Background(), strings.NewReader(input), &out); e != nil {
		t.Fatal(e)
	}
	if strings.Contains(out.String(), "SENSITIVE") {
		t.Fatal("prompt error leaked")
	}
	seen := map[int64]response{}
	for _, line := range strings.Split(strings.TrimSpace(out.String()), "\n") {
		var r response
		if e := json.Unmarshal([]byte(line), &r); e != nil {
			t.Fatal(e)
		}
		seen[r.ID] = r
	}
	if len(seen) != 5 || !seen[1].OK || !seen[2].OK || seen[4].Error.Code != "signIn" || seen[5].Error.Code != "unsupported" {
		t.Fatal(out.String())
	}
}
func TestLogoutRefusesRoot(t *testing.T) {
	s := New(Config{Native: native.Config{Profile: "/"}})
	defer s.player.Close()
	if _, e := s.Call(context.Background(), Request{Method: "logout"}); e == nil {
		t.Fatal("root profile accepted")
	}
}

func TestSongNormalizationProtocol(t *testing.T) {
	s := New(Config{})
	defer s.player.Close()
	ctx := context.Background()
	hello, err := s.Call(ctx, Request{Method: "hello"})
	if err != nil || hello.(map[string]any)["normalization"] != true {
		t.Fatal("normalization capability not advertised")
	}
	if err := s.player.Volume(37); err != nil {
		t.Fatal(err)
	}
	for _, mode := range []string{"normal", "loud", "quiet", "off"} {
		req := Request{Method: "normalization", Params: json.RawMessage(`{"mode":"` + mode + `"}`)}
		if ok, err := s.Call(ctx, req); err != nil || ok != true || s.player.State().Volume != 37 {
			t.Fatalf("mode=%q ok=%v err=%v state=%+v", mode, ok, err, s.player.State())
		}
	}
	for _, params := range []string{`{}`, `{"mode":"max"}`, `{"mode":-14}`} {
		_, err := s.Call(ctx, Request{Method: "normalization", Params: json.RawMessage(params)})
		if err == nil || err.Error() != "invalid" {
			t.Fatalf("params=%s err=%v", params, err)
		}
	}
}
