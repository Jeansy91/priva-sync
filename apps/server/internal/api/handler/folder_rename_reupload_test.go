package handler

import (
	"bytes"
	"context"
	"encoding/base64"
	"encoding/hex"
	"encoding/json"
	"errors"
	"io"
	"math/rand/v2"
	"net/http"
	"net/http/httptest"
	"net/url"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"testing"
	"time"

	"lukechampine.com/blake3"

	"privasync/server/internal/model"
	"privasync/server/internal/outbox"
	syncpkg "privasync/server/internal/sync"
)

// A client renames a folder while a file in it is still uploading, then puts a
// new file under the old name:
//
//	upload o/f.bin (old)  ->  move o -> o-neu  ->  upload o/f.bin (new)
//
// Both files must survive, however far the outbox lags behind. While it lags, a
// download may answer 404.

// renameRig runs the outbox the way main.go wires it.
type renameRig struct {
	moveRig
	t        *testing.T
	rootRec  *model.SyncRoot
	failNext bool // the next folder rename on disk fails once
}

func (r *renameRig) worker() *outbox.Worker {
	handlers := outbox.Registry{}
	for kind, h := range r.env.handlers {
		handlers[kind] = h
	}
	rename := handlers[outbox.KindStorageRename]
	handlers[outbox.KindStorageRename] = func(ctx context.Context, raw json.RawMessage) error {
		var p syncpkg.RenamePayload
		if r.failNext && json.Unmarshal(raw, &p) == nil && p.From == "/o" {
			r.failNext = false
			return errors.New("injected: rename failed")
		}
		return rename(ctx, raw)
	}
	w := outbox.NewWorker(r.env.outRep, handlers)
	w.Effect = syncpkg.OutboxEffect
	w.Holds = syncpkg.OutboxHolds(r.env.storage)
	w.Backoff = func(int) time.Duration { return time.Hour } // re-due by hand
	return w
}

func (r *renameRig) drain() { r.worker().Drain(context.Background()) }

// settle makes every retry due until nothing is left, or gives up.
func (r *renameRig) settle() (pending int) {
	ctx := context.Background()
	for range 6 {
		if _, err := r.env.pool.Exec(ctx, `UPDATE outbox SET next_attempt_at = NOW() WHERE done_at IS NULL`); err != nil {
			r.t.Fatal(err)
		}
		r.drain()
		if err := r.env.pool.QueryRow(ctx,
			`SELECT COUNT(*) FROM outbox WHERE done_at IS NULL AND starts_with(kind, 'storage_')`).Scan(&pending); err != nil {
			r.t.Fatal(err)
		}
		if pending == 0 {
			break
		}
	}
	return pending
}

func (r *renameRig) putBody(p string, body io.Reader, size int) {
	r.t.Helper()
	rec := httptest.NewRecorder()
	req := reqWithClaims("PUT", "/x?"+url.Values{"path": {p}}.Encode(), body, r.claims)
	req.ContentLength = int64(size)
	req = withURLParams(req, "rootID", r.root.String())
	r.env.handler.UploadFile(rec, req)
	if rec.Code != http.StatusOK {
		r.t.Fatalf("PUT %s: %d %s", p, rec.Code, rec.Body)
	}
}

func (r *renameRig) chunked(p string, data []byte) {
	r.t.Helper()
	id := initUpload(r.t, r.env, r.claims, r.root, p, len(data))
	const chunk = 4 << 20
	for off := 0; off < len(data); off += chunk {
		part := data[off:min(off+chunk, len(data))]
		req := reqWithClaims("PUT", "/x", bytes.NewReader(part), r.claims)
		req.ContentLength = int64(len(part))
		req = withURLParams(req, "rootID", r.root.String(), "uploadID", id.String(), "offset", strconv.Itoa(off))
		rec := httptest.NewRecorder()
		r.env.uploadH.UploadChunk(rec, req)
		if rec.Code != http.StatusOK {
			r.t.Fatalf("chunk %s@%d: %d %s", p, off, rec.Code, rec.Body)
		}
	}
	if rec := completeUpload(r.env, r.claims, r.rootRec, id, ""); rec.Code != http.StatusOK {
		r.t.Fatalf("complete %s: %d %s", p, rec.Code, rec.Body)
	}
}

// delta changes p, whose bytes are base, by copying its head and sending the
// rest. It reports whether the server took it; without the base it must not.
func (r *renameRig) delta(p string, base, next []byte) bool {
	r.t.Helper()
	sum := blake3.Sum256(next)
	body, _ := json.Marshal(map[string]any{
		"path": p, "expected_hash": hex.EncodeToString(sum[:]),
		"ops": []any{
			map[string]any{"copy": map[string]any{"offset": 0, "length": 1000}},
			map[string]any{"data": base64.StdEncoding.EncodeToString(next[1000:])},
		},
	})
	if !bytes.Equal(base[:1000], next[:1000]) {
		r.t.Fatal("delta: versions must share their head")
	}
	row, err := r.env.files.FindByPath(context.Background(), r.root, p)
	if err != nil {
		r.t.Fatal(err)
	}
	req := reqWithClaims("POST", "/x", bytes.NewReader(body), r.claims)
	req = withURLParams(req, "rootID", r.root.String())
	req.Header.Set("If-Match", strconv.FormatInt(row.ServerVersion, 10))
	rec := httptest.NewRecorder()
	r.env.deltaH.DeltaApply(rec, req)
	switch rec.Code {
	case http.StatusOK:
		return true
	case http.StatusUnprocessableEntity:
		return false
	}
	r.t.Fatalf("delta %s: %d %s", p, rec.Code, rec.Body)
	return false
}

// verify downloads p: the wanted bytes, or with lagging also a 404.
func (r *renameRig) verify(when, p string, want []byte, lagging bool) {
	r.t.Helper()
	rec := r.serve(r.t, r.env.handler.DownloadFile, "GET", url.Values{"path": {p}}.Encode(), "")
	switch {
	case rec.Code == http.StatusNotFound && lagging:
	case rec.Code != http.StatusOK:
		r.t.Errorf("%s: GET %s = %d", when, p, rec.Code)
	case !bytes.Equal(rec.Body.Bytes(), want):
		r.t.Errorf("%s: GET %s serves %d wrong bytes, want %d", when, p, rec.Body.Len(), len(want))
	}
}

// onRead runs fn once, halfway through the body: the staging file exists then.
type onRead struct {
	first, rest io.Reader
	fn          func()
}

func (o *onRead) Read(p []byte) (int, error) {
	if n, err := o.first.Read(p); err != io.EOF {
		return n, err
	}
	if o.fn != nil {
		o.fn()
		o.fn = nil
	}
	return o.rest.Read(p)
}

func randomBytes(n int, seed byte) []byte {
	b := make([]byte, n)
	_, _ = rand.NewChaCha8([32]byte{seed}).Read(b)
	return b
}

func TestFolderRenameThenReupload(t *testing.T) {
	oldData := randomBytes(9_961_952, 1)
	newData := randomBytes(61_440, 2)
	changed := append(append([]byte{}, newData[:1000]...), randomBytes(60_000, 3)...)

	olds := []string{"put", "chunked"}
	news := []string{"put", "chunked", "delta", "put-in-flight"}
	// When the worker runs: after the old upload (1), after the move (2), both,
	// never before the end (0), or all the time beside the requests.
	workers := []string{"stalled", "after-upload", "after-move", "after-each", "parallel"}
	// What goes wrong with the folder rename on disk.
	faults := []string{"none", "fails-once", "leftover-dir"}

	for _, oldKind := range olds {
		for _, newKind := range news {
			for _, mode := range workers {
				for _, fault := range faults {
					name := strings.Join([]string{"old-" + oldKind, "new-" + newKind, mode, fault}, "/")
					t.Run(name, func(t *testing.T) {
						base := newMoveRig(t)
						rec, err := base.env.syncRoots.GetSyncRoot(context.Background(), base.root, base.claims.UserID)
						if err != nil {
							t.Fatal(err)
						}
						r := &renameRig{moveRig: base, t: t, rootRec: rec, failNext: fault == "fails-once"}
						if fault == "leftover-dir" {
							dir := filepath.Join(r.env.storDir, r.claims.UserID.String(), r.root.String(), "o-neu")
							if err := os.MkdirAll(dir, 0o755); err != nil {
								t.Fatal(err)
							}
						}
						step := func(after string) {
							if mode == "after-each" || mode == "after-"+after {
								r.drain()
							}
						}
						if mode == "parallel" {
							ctx, cancel := context.WithCancel(context.Background())
							w := r.worker()
							w.PollInterval = time.Millisecond
							done := make(chan struct{})
							go func() { defer close(done); w.Run(ctx) }()
							stop := func() { cancel(); <-done }
							defer stop()
							r.run(oldKind, newKind, oldData, newData, changed, step, stop)
							return
						}
						r.run(oldKind, newKind, oldData, newData, changed, step, func() {})
					})
				}
			}
		}
	}
}

func (r *renameRig) run(oldKind, newKind string, oldData, newData, changed []byte, step func(string), stop func()) {
	t := r.t
	t.Helper()
	upload := func(kind string, data []byte) {
		if kind == "chunked" {
			r.chunked("/o/f.bin", data)
			return
		}
		r.putBody("/o/f.bin", bytes.NewReader(data), len(data))
	}

	upload(oldKind, oldData)
	step("upload")
	if rec := r.move(t, "/o", "/o-neu"); rec.Code != http.StatusOK {
		t.Fatalf("move: %d %s", rec.Code, rec.Body)
	}
	step("move")

	want := newData
	switch newKind {
	case "put-in-flight":
		// The worker catches up while the new upload's staging file is in /o.
		r.putBody("/o/f.bin", &onRead{
			first: bytes.NewReader(newData[:1000]), rest: bytes.NewReader(newData[1000:]),
			fn: func() {
				stop()
				r.drain()
			},
		}, len(newData))
	case "delta":
		upload("put", newData)
		if r.delta("/o/f.bin", newData, changed) {
			want = changed
		}
	default:
		upload(newKind, newData)
	}
	stop()

	r.verify("lagging", "/o-neu/f.bin", oldData, true)
	r.verify("lagging", "/o/f.bin", want, true)

	if n := r.settle(); n != 0 {
		t.Errorf("%d storage entries never ran", n)
	}
	r.verify("settled", "/o-neu/f.bin", oldData, false)
	r.verify("settled", "/o/f.bin", want, false)
}
