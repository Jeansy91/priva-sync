package handler

import (
	"context"
	"encoding/json"
	"fmt"
	"net/http"
	"net/http/httptest"
	"net/url"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
	"time"

	"github.com/google/uuid"
	"golang.org/x/text/unicode/norm"

	"privasync/server/internal/auth"
)

// A move onto a path in use is answered, never with a 500.

type moveRig struct {
	env    *testEnv
	claims *auth.Claims
	root   uuid.UUID
}

func newMoveRig(t *testing.T) moveRig {
	t.Helper()
	env := newTestEnv(t)
	claims := createTestUser(t, env)
	root := createTestSyncRoot(t, env, claims.UserID, "move-"+uuid.NewString()[:8])
	return moveRig{env: env, claims: claims, root: root.ID}
}

// serve runs one handler and turns a panic into the 500 the router answers.
func (m moveRig) serve(t *testing.T, h http.HandlerFunc, method, query, body string, params ...string) (rec *httptest.ResponseRecorder) {
	t.Helper()
	rec = httptest.NewRecorder()
	req := reqWithClaims(method, "/x?"+query, strings.NewReader(body), m.claims)
	req = withURLParams(req, append([]string{"rootID", m.root.String()}, params...)...)
	defer func() {
		if p := recover(); p != nil {
			t.Logf("handler panic: %v", p)
			rec.Code = http.StatusInternalServerError
		}
	}()
	h(rec, req)
	return rec
}

func (m moveRig) put(t *testing.T, p string) {
	t.Helper()
	rec := m.serve(t, m.env.handler.UploadFile, "PUT", url.Values{"path": {p}}.Encode(), "body of "+p)
	if rec.Code != http.StatusOK {
		t.Fatalf("upload %s: %d %s", p, rec.Code, rec.Body)
	}
	m.env.drainOutbox(t)
}

func (m moveRig) mkdir(t *testing.T, p string) {
	t.Helper()
	if _, err := m.env.files.CreateDirectory(context.Background(), m.claims.UserID, m.root, p, time.Now()); err != nil {
		t.Fatalf("mkdir %s: %v", p, err)
	}
}

func (m moveRig) del(t *testing.T, p string) {
	t.Helper()
	rec := m.serve(t, m.env.handler.DeleteFile, "DELETE", url.Values{"path": {p}}.Encode(), "")
	if rec.Code != http.StatusNoContent {
		t.Fatalf("delete %s: %d %s", p, rec.Code, rec.Body)
	}
	m.env.drainOutbox(t)
}

func (m moveRig) move(t *testing.T, from, to string) *httptest.ResponseRecorder {
	t.Helper()
	body, _ := json.Marshal(map[string]string{"op": "move", "from": from, "to": to})
	return m.serve(t, m.env.handler.MoveFile, "PATCH", "", string(body))
}

func (m moveRig) live(t *testing.T) []string {
	t.Helper()
	rows, err := m.env.pool.Query(context.Background(),
		`SELECT path || CASE WHEN is_dir THEN '/' ELSE '' END FROM files
		 WHERE sync_root_id = $1 AND is_deleted = FALSE ORDER BY path COLLATE "C"`, m.root)
	if err != nil {
		t.Fatal(err)
	}
	defer rows.Close()
	var out []string
	for rows.Next() {
		var p string
		if err := rows.Scan(&p); err != nil {
			t.Fatal(err)
		}
		out = append(out, p)
	}
	return out
}

func (m moveRig) wantBytes(t *testing.T, p, body string) {
	t.Helper()
	got, err := os.ReadFile(filepath.Join(m.env.storDir, m.claims.UserID.String(), m.root.String(), p))
	if err != nil || string(got) != body {
		t.Fatalf("bytes at %s = %q, %v; want %q", p, got, err, body)
	}
}

// source is the folder that gets moved, after its files have been out to the
// target folder and back.
func (m moveRig) source(t *testing.T) {
	t.Helper()
	m.put(t, "/alt/d0.txt")
	m.put(t, "/alt/d1.txt")
}

func TestMoveFolder_EmptyDestinationIsAbsorbed(t *testing.T) {
	nfc, nfd := norm.NFC.String("/alt-wég0"), norm.NFD.String("/alt-wég0")
	cases := map[string]struct {
		to      string
		prepare func(t *testing.T, m moveRig)
	}{
		"left behind by single moves": {"/alt-weg0", func(t *testing.T, m moveRig) {
			for _, f := range []string{"d0", "d1"} {
				m.move(t, "/alt/"+f+".txt", "/alt-weg0/"+f+".txt")
				m.move(t, "/alt-weg0/"+f+".txt", "/alt/"+f+".txt")
			}
			m.env.drainOutbox(t)
		}},
		"empty row": {"/alt-weg0", func(t *testing.T, m moveRig) { m.mkdir(t, "/alt-weg0") }},
		"tombstones below a live row": {"/alt-weg0", func(t *testing.T, m moveRig) {
			m.put(t, "/alt-weg0/d0.txt")
			m.del(t, "/alt-weg0/d0.txt")
		}},
		"tombstone only": {"/alt-weg0", func(t *testing.T, m moveRig) {
			m.put(t, "/alt-weg0/d0.txt")
			m.del(t, "/alt-weg0")
		}},
		"other case":        {"/alt-weg0", func(t *testing.T, m moveRig) { m.mkdir(t, "/Alt-Weg0") }},
		"other normal form": {nfc, func(t *testing.T, m moveRig) { m.mkdir(t, nfd) }},
	}
	for name, tc := range cases {
		t.Run(name, func(t *testing.T) {
			m := newMoveRig(t)
			m.source(t)
			tc.prepare(t, m)
			var seq int64
			if err := m.env.pool.QueryRow(context.Background(),
				`SELECT coalesce(max(seq), 0) FROM files WHERE sync_root_id = $1`, m.root).Scan(&seq); err != nil {
				t.Fatal(err)
			}

			rec := m.move(t, "/alt", tc.to)
			if rec.Code != http.StatusOK {
				t.Fatalf("move: %d %s", rec.Code, rec.Body)
			}
			m.env.drainOutbox(t)
			m.wantBytes(t, tc.to+"/d0.txt", "body of /alt/d0.txt")
			m.wantBytes(t, tc.to+"/d1.txt", "body of /alt/d1.txt")

			// The feed says one thing about it: the folder moved. No row turns
			// up as deleted at the destination.
			moves, err := m.env.files.ListMoveEventsSince(context.Background(), m.root, seq, 10)
			if err != nil || len(moves) != 1 || moves[0].OldPrefix != "/alt" || moves[0].NewPrefix != tc.to {
				t.Fatalf("move events = %+v, %v", moves, err)
			}
			changed, err := m.env.files.GetChangedSince(context.Background(), m.root, seq, 100)
			if err != nil || len(changed) != 0 {
				t.Fatalf("changed rows = %+v, %v", changed, err)
			}
		})
	}
}

func TestMoveFolder_OccupiedDestinationIs409(t *testing.T) {
	share := func(t *testing.T, m moveRig, p string) {
		t.Helper()
		if _, err := m.env.shares.EnsurePublicShare(context.Background(), m.claims.UserID, m.root, p); err != nil {
			t.Fatal(err)
		}
	}
	cases := map[string]func(t *testing.T, m moveRig){
		"other file":   func(t *testing.T, m moveRig) { m.put(t, "/alt-weg0/other.txt") },
		"same name":    func(t *testing.T, m moveRig) { m.put(t, "/alt-weg0/d0.txt") },
		"empty folder": func(t *testing.T, m moveRig) { m.mkdir(t, "/alt-weg0/sub") },
		"file":         func(t *testing.T, m moveRig) { m.put(t, "/alt-weg0") },
		"shared empty": func(t *testing.T, m moveRig) { m.mkdir(t, "/alt-weg0"); share(t, m, "/alt-weg0") },
		"no row of its own": func(t *testing.T, m moveRig) {
			m.put(t, "/alt-weg0/other.txt")
			if _, err := m.env.pool.Exec(context.Background(),
				`DELETE FROM files WHERE sync_root_id = $1 AND path = '/alt-weg0'`, m.root); err != nil {
				t.Fatal(err)
			}
		},
	}
	for name, prepare := range cases {
		t.Run(name, func(t *testing.T) {
			m := newMoveRig(t)
			m.source(t)
			prepare(t, m)
			before := fmt.Sprint(m.live(t))

			rec := m.move(t, "/alt", "/alt-weg0")
			var answer struct {
				Error   string `json:"error"`
				Current string `json:"current_path"`
				Version *int64 `json:"server_version"`
			}
			if rec.Code != http.StatusConflict {
				t.Fatalf("move: %d %s", rec.Code, rec.Body)
			}
			if err := json.Unmarshal(rec.Body.Bytes(), &answer); err != nil ||
				answer.Error != "move conflict" || answer.Current != "/alt" || answer.Version == nil {
				t.Fatalf("answer = %s", rec.Body)
			}
			if after := fmt.Sprint(m.live(t)); after != before {
				t.Fatalf("rows changed: %s -> %s", before, after)
			}
			m.env.drainOutbox(t)
			m.wantBytes(t, "/alt/d0.txt", "body of /alt/d0.txt")
		})
	}
}

// Two trashed versions of one path: restoring both ends on the same name, which
// is a conflict and not a server error.
// Two deletions of one path within the same second keep their own bytes.
func TestDeleteFile_TwiceInOneSecondKeepsBothVersions(t *testing.T) {
	m := newMoveRig(t)
	want := []string{"first version", "second version"}
	for _, body := range want {
		rec := m.serve(t, m.env.handler.UploadFile, "PUT", "path=/f.txt", body)
		if rec.Code != http.StatusOK {
			t.Fatalf("upload: %d %s", rec.Code, rec.Body)
		}
		m.env.drainOutbox(t)
		m.del(t, "/f.txt")
	}
	trashed, err := m.env.trash.ListTrash(context.Background(), m.root)
	if err != nil || len(trashed) != 2 {
		t.Fatalf("trash = %d, %v", len(trashed), err)
	}
	var got []string
	for _, f := range trashed {
		b, err := os.ReadFile(filepath.Join(m.env.storDir, m.claims.UserID.String(), m.root.String(), *f.TrashPath))
		if err != nil {
			t.Fatal(err)
		}
		got = append(got, string(b))
	}
	slices.Sort(got)
	if !slices.Equal(got, want) {
		t.Errorf("trash holds %q, want %q", got, want)
	}
}

// Two conflicts on one path within the same second keep both losing versions.
func TestUpload_TwoConflictsInOneSecondKeepBothCopies(t *testing.T) {
	m := newMoveRig(t)
	m.put(t, "/a.txt")
	want := []string{"first loser", "second loser"}
	for _, body := range want {
		rec := m.serve(t, m.env.handler.UploadFile, "PUT", "path=/a.txt", body)
		if rec.Code != http.StatusConflict {
			t.Fatalf("upload: %d %s", rec.Code, rec.Body)
		}
		m.env.drainOutbox(t)
	}
	list, err := m.env.conflicts.ListOpenConflicts(context.Background(), m.claims.UserID, m.root)
	if err != nil || len(list) != 2 {
		t.Fatalf("conflicts = %d, %v", len(list), err)
	}
	var got []string
	for _, c := range list {
		b, err := os.ReadFile(filepath.Join(m.env.storDir, m.claims.UserID.String(), m.root.String(), c.ConflictPath))
		if err != nil {
			t.Fatal(err)
		}
		got = append(got, string(b))
	}
	slices.Sort(got)
	if !slices.Equal(got, want) {
		t.Errorf("copies hold %q, want %q", got, want)
	}
}

func TestRestoreTrash_PathInUseIsNot500(t *testing.T) {
	m := newMoveRig(t)
	for range 2 {
		m.put(t, "/f.txt")
		m.del(t, "/f.txt")
	}
	m.put(t, "/f.txt")
	trashed, err := m.env.trash.ListTrash(context.Background(), m.root)
	if err != nil || len(trashed) != 2 {
		t.Fatalf("trash = %d, %v", len(trashed), err)
	}
	for i, f := range trashed {
		rec := m.serve(t, m.env.handler.RestoreTrash, "POST", "", "", "fileID", f.ID.String())
		m.env.drainOutbox(t)
		if rec.Code != http.StatusOK {
			t.Fatalf("restore %d: %d %s", i+1, rec.Code, rec.Body)
		}
	}
}
