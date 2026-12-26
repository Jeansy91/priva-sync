package handler

import (
	"archive/zip"
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/google/uuid"

	"privasync/server/internal/thumbnail"
)

// swapRig is two folders that trade places while the outbox has not run yet:
// /Pub is shared, then /Privat moves away and /Pub takes its name. The rows
// describe the public files at /Privat, the disk still holds the private ones.
type swapRig struct {
	moveRig
	owner, bob  *userAndClaims
	grant       uuid.UUID // bob's mount of the shared folder
	publicToken string
	public      map[string]string
}

func newSwapRig(t *testing.T) swapRig {
	t.Helper()
	env := newTestEnv(t, testOfficeCfg)
	owner, bob := makeUser(t, env, "swap_owner"), makeUser(t, env, "swap_bob")
	root := createTestSyncRoot(t, env, owner.UserID, "swap-"+uniqueSuffix())
	s := swapRig{moveRig: moveRig{env: env, claims: owner.Claims, root: root.ID}, owner: owner, bob: bob}

	// Equal sizes, so that nothing but the outbox tells the two apart.
	s.public = map[string]string{
		"f.txt": "public-content", "i.svg": "<svg>public</svg>", "z.zip": zipBytes(t, "public.txt"),
	}
	private := map[string]string{
		"f.txt": "secret-content", "i.svg": "<svg>secret</svg>", "z.zip": zipBytes(t, "secret.txt"),
	}
	for name, body := range private {
		uploadHelper(t, env, owner.Claims, root, "/Privat/"+name, body, nil)
		uploadHelper(t, env, owner.Claims, root, "/Pub/"+name, s.public[name], nil)
	}
	s.grant = createUserShare(t, env, owner, bob, root.ID, "/Pub", true)
	s.publicToken = createPublicShare(t, env, owner, root.ID, "/Pub").ReadToken

	for _, mv := range [][2]string{{"/Privat", "/Archiv"}, {"/Pub", "/Privat"}} {
		if rec := s.move(t, mv[0], mv[1]); rec.Code != http.StatusOK {
			t.Fatalf("move %v: %d %s", mv, rec.Code, rec.Body)
		}
	}
	return s
}

// fetch runs a handler and reports whether it cut the connection.
func fetch(h http.HandlerFunc, r *http.Request) (w *httptest.ResponseRecorder, aborted bool) {
	w = httptest.NewRecorder()
	defer func() {
		if p := recover(); p != nil {
			if p != http.ErrAbortHandler {
				panic(p)
			}
			aborted = true
		}
	}()
	h(w, r)
	return w, false
}

// fetchers lists every way the shared files leave the server.
func (s swapRig) fetchers(t *testing.T) map[string]func(name string) (*httptest.ResponseRecorder, bool) {
	t.Helper()
	root, owner, bob := s.root.String(), s.owner.Claims, s.bob.Claims
	h, sh := s.env.handler, s.env.shareH
	own := func(f http.HandlerFunc, name string) (*httptest.ResponseRecorder, bool) {
		r := reqWithClaims("GET", "/x?path=/Privat/"+name, nil, owner)
		return fetch(f, withURLParams(r, "rootID", root))
	}
	mount := func(f http.HandlerFunc, name string) (*httptest.ResponseRecorder, bool) {
		r := reqWithClaims("GET", "/x?path=/"+name, nil, bob)
		return fetch(f, withURLParams(r, "shareID", s.grant.String()))
	}
	anonymous := func(f http.HandlerFunc, query, token string) (*httptest.ResponseRecorder, bool) {
		r := httptest.NewRequest("GET", "/x?"+query, nil)
		return fetch(f, withURLParams(r, "token", token))
	}
	return map[string]func(string) (*httptest.ResponseRecorder, bool){
		"own download":   func(n string) (*httptest.ResponseRecorder, bool) { return own(h.DownloadFile, n) },
		"mount download": func(n string) (*httptest.ResponseRecorder, bool) { return mount(sh.DownloadMountFile, n) },
		"public file": func(n string) (*httptest.ResponseRecorder, bool) {
			return anonymous(sh.PublicShareDownload, "sub=/"+n, s.publicToken)
		},
		"token download": func(n string) (*httptest.ResponseRecorder, bool) {
			return anonymous(h.ServeTokenDownload, "", mintDownloadToken(s.owner.UserID, s.root, "/Privat/"+n))
		},
		"media stream": func(n string) (*httptest.ResponseRecorder, bool) {
			return anonymous(h.ServeMediaStream, "", mintMediaStreamToken(s.owner.UserID, s.root, "/Privat/"+n))
		},
		"office document": func(n string) (*httptest.ResponseRecorder, bool) {
			return anonymous(h.ServeOfficeDocument, "", mintOfficeDocToken(s.owner.UserID, s.root, "/Privat/"+n))
		},
		"thumbnail":       func(n string) (*httptest.ResponseRecorder, bool) { return own(h.Thumbnail, n) },
		"mount thumbnail": func(n string) (*httptest.ResponseRecorder, bool) { return mount(h.MountThumbnail, n) },
		"archive list":    func(n string) (*httptest.ResponseRecorder, bool) { return own(h.ListArchive, n) },
		"mount archive":   func(n string) (*httptest.ResponseRecorder, bool) { return mount(h.MountArchive, n) },
	}
}

var swapDeliveries = map[string]string{
	"own download": "f.txt", "mount download": "f.txt", "public file": "f.txt",
	"token download": "f.txt", "media stream": "f.txt", "office document": "f.txt",
	"thumbnail": "i.svg", "mount thumbnail": "i.svg", "archive list": "z.zip", "mount archive": "z.zip",
}

func TestDelivery_FolderSwapNeverServesTheOtherFile(t *testing.T) {
	s := newSwapRig(t)
	fetchers := s.fetchers(t)

	for what, name := range swapDeliveries {
		w, aborted := fetchers[what](name)
		if aborted || w.Code != http.StatusNotFound || strings.Contains(w.Body.String(), "secret") {
			t.Errorf("%s while pending: aborted=%v %d %q", what, aborted, w.Code, w.Body)
		}
		if w.Header().Get("X-Content-Hash") != "" || w.Header().Get("Content-Disposition") != "" {
			t.Errorf("%s: headers of an unserved file: %v", what, w.Header())
		}
	}
	// Both ZIPs: nothing has been sent yet, so they can still say 404.
	r := httptest.NewRequest("GET", "/x", nil)
	w, aborted := fetch(s.env.shareH.PublicShareDownload, withURLParams(r, "token", s.publicToken))
	if aborted || w.Code != http.StatusNotFound || w.Header().Get("Content-Type") == "application/zip" {
		t.Errorf("public zip while pending: aborted=%v %d %v", aborted, w.Code, w.Header())
	}
	r = withURLParams(reqWithClaims("GET", "/x", nil, s.claims), "rootID", s.root.String())
	w, aborted = fetch(s.env.handler.DownloadSyncRoot, r)
	if aborted || w.Code != http.StatusNotFound {
		t.Errorf("root zip while pending: aborted=%v %d", aborted, w.Code)
	}

	s.env.drainOutbox(t)

	for what, name := range swapDeliveries {
		w, aborted := fetchers[what](name)
		want := s.public[name]
		if strings.Contains(what, "archive") {
			want = "public.txt"
		}
		if aborted || w.Code != http.StatusOK || !strings.Contains(w.Body.String(), want) {
			t.Errorf("%s after the outbox: aborted=%v %d %q", what, aborted, w.Code, w.Body)
		}
	}
	r = httptest.NewRequest("GET", "/x", nil)
	w, _ = fetch(s.env.shareH.PublicShareDownload, withURLParams(r, "token", s.publicToken))
	zr, err := zip.NewReader(bytes.NewReader(w.Body.Bytes()), int64(w.Body.Len()))
	if err != nil || len(zr.File) != 3 {
		t.Fatalf("public zip after the outbox: %d %v", w.Code, err)
	}
}

// Once a ZIP is on the wire, a file that is not ready cuts the stream: a
// finished archive that lacks it would pass for a complete download.
func TestDelivery_ZIPAbortsAtAPendingEntry(t *testing.T) {
	m := newMoveRig(t)
	m.put(t, "/P/a.txt")
	m.put(t, "/P/old/b.txt")
	if rec := m.move(t, "/P/old", "/P/zz"); rec.Code != http.StatusOK {
		t.Fatalf("move: %d %s", rec.Code, rec.Body)
	}
	r := withURLParams(reqWithClaims("GET", "/x", nil, m.claims), "rootID", m.root.String())
	w, aborted := fetch(m.env.handler.DownloadSyncRoot, r)
	if !aborted {
		t.Fatalf("zip was finished: %d", w.Code)
	}
	if _, err := zip.NewReader(bytes.NewReader(w.Body.Bytes()), int64(w.Body.Len())); err == nil {
		t.Error("the cut stream still reads as a complete archive")
	}
}

// A thumbnail of bytes that are not the row's must not reach the cache, which
// is keyed by the row's content hash.
func TestDelivery_PendingThumbnailIsNotCached(t *testing.T) {
	m := newMoveRig(t)
	root, err := m.env.syncRoots.GetSyncRoot(context.Background(), m.root, m.claims.UserID)
	if err != nil {
		t.Fatal(err)
	}
	uploadHelper(t, m.env, m.claims, root, "/a/p.png", string(smallPNG(t)), nil)
	if rec := m.move(t, "/a", "/b"); rec.Code != http.StatusOK {
		t.Fatalf("move: %d %s", rec.Code, rec.Body)
	}
	// Bytes of the right size wait at the new name.
	disk := filepath.Join(m.env.storDir, m.claims.UserID.String(), m.root.String(), "b")
	if err := os.MkdirAll(disk, 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(disk, "p.png"), smallPNG(t), 0o644); err != nil {
		t.Fatal(err)
	}
	r := reqWithClaims("GET", "/x?path=/b/p.png", nil, m.claims)
	w, _ := fetch(m.env.handler.Thumbnail, withURLParams(r, "rootID", m.root.String()))
	if w.Code != http.StatusNotFound {
		t.Fatalf("thumbnail while pending: %d", w.Code)
	}
	cached, _ := filepath.Glob(filepath.Join(m.env.storDir, "thumbs", thumbnail.CacheVersion, "*", "*", "*"))
	if len(cached) != 0 {
		t.Errorf("cached: %v", cached)
	}
}

// Conflict copies have no files row; pending storage work holds them back too.
func TestDelivery_ConflictCopyWaitsForTheOutbox(t *testing.T) {
	m := newMoveRig(t)
	m.put(t, "/a.txt")
	m.put(t, "/b.txt")
	// A move onto an occupied path queues a copy of the source as a conflict.
	rec := m.move(t, "/a.txt", "/b.txt")
	var conflictID string
	list, err := m.env.conflicts.ListOpenConflicts(context.Background(), m.claims.UserID, m.root)
	if err != nil || len(list) != 1 {
		t.Fatalf("conflicts: %d %v (move %d %s)", len(list), err, rec.Code, rec.Body)
	}
	conflictID = list[0].ID.String()
	get := func() *httptest.ResponseRecorder {
		r := reqWithClaims("GET", "/x", nil, m.claims)
		w, _ := fetch(m.env.handler.GetConflictFile, withURLParams(r, "conflictID", conflictID))
		return w
	}
	disk := filepath.Join(m.env.storDir, m.claims.UserID.String(), m.root.String(), list[0].ConflictPath)
	if err := os.WriteFile(disk, []byte("someone else's"), 0o644); err != nil {
		t.Fatal(err)
	}
	if w := get(); w.Code != http.StatusNotFound {
		t.Fatalf("while pending: %d %q", w.Code, w.Body)
	}
	m.env.drainOutbox(t)
	if w := get(); w.Code != http.StatusOK || w.Body.String() != "body of /a.txt" {
		t.Fatalf("after the outbox: %d %q", w.Code, w.Body)
	}
}

func TestDelivery_DeltaDeclinesAPendingBase(t *testing.T) {
	m := newMoveRig(t)
	m.put(t, "/a/f.bin")
	if _, err := m.env.pool.Exec(context.Background(),
		`UPDATE files SET size = $2, block_hashes = NULL WHERE sync_root_id = $1 AND path = '/a/f.bin'`,
		m.root, 64<<20); err != nil {
		t.Fatal(err)
	}
	if rec := m.move(t, "/a", "/b"); rec.Code != http.StatusOK {
		t.Fatalf("move: %d %s", rec.Code, rec.Body)
	}
	rec := m.serve(t, m.env.deltaH.DeltaRequest, "GET", "path=/b/f.bin", "")
	var answer map[string]any
	if err := json.Unmarshal(rec.Body.Bytes(), &answer); err != nil || answer["delta_available"] != false {
		t.Fatalf("delta request: %d %s %v", rec.Code, rec.Body, errors.Unwrap(err))
	}
}

// ─── Shares need a live path ─────────────────────────────────────────────────

func TestShares_OnlyOnLivePaths(t *testing.T) {
	m := newMoveRig(t)
	bob := makeUser(t, m.env, "share_bob")
	m.put(t, "/dir/f.txt")
	sh := m.env.shareH
	handlers := map[string]struct {
		h    http.HandlerFunc
		body func(path string) string
		want int
	}{
		"public share": {sh.CreateShare, func(p string) string { return `{"path":"` + p + `","share_type":"public"}` }, 201},
		"user share": {sh.CreateShare, func(p string) string {
			return `{"path":"` + p + `","share_type":"user","target_user_id":"` + bob.UserID.String() + `"}`
		}, 201},
		"public link":  {sh.UpsertPublicLink, func(p string) string { return `{"path":"` + p + `"}` }, 200},
		"public links": {sh.CreatePublicLink, func(p string) string { return `{"path":"` + p + `","kind":"read"}` }, 201},
	}
	for name, c := range handlers {
		for _, p := range []string{"/nothing", "/dir/nothing", "/dir/f.txt/below"} {
			rec := m.serve(t, c.h, "POST", "", c.body(p))
			if rec.Code != http.StatusNotFound || !strings.Contains(rec.Body.String(), ErrFileNotFound) {
				t.Errorf("%s on %s: %d %s", name, p, rec.Code, rec.Body)
			}
		}
		for _, p := range []string{"dir/", "/", "/x/../dir/f.txt"} {
			rec := m.serve(t, c.h, "POST", "", c.body(p))
			if rec.Code != c.want {
				t.Errorf("%s on %s: %d %s", name, p, rec.Code, rec.Body)
			}
		}
	}
	var stored string
	if err := m.env.pool.QueryRow(context.Background(),
		`SELECT string_agg(DISTINCT path, ' ' ORDER BY path) FROM shares WHERE sync_root_id = $1`, m.root,
	).Scan(&stored); err != nil || stored != "/ /dir /dir/f.txt" {
		t.Errorf("stored paths = %q, %v", stored, err)
	}
}

// ─── Mount conflicts stay inside the mount ───────────────────────────────────

func TestMountConflicts_CopyOutsideTheMountIsHidden(t *testing.T) {
	m := newMoveRig(t)
	owner := &userAndClaims{UserID: m.claims.UserID, Claims: m.claims}
	bob := makeUser(t, m.env, "conf_bob")
	m.put(t, "/shared/a.txt")
	m.put(t, "/private/a.txt")
	// The destination is taken and lies outside the share, so the copy does too.
	m.move(t, "/shared/a.txt", "/private/a.txt")
	m.env.drainOutbox(t)
	list, err := m.env.conflicts.ListOpenConflicts(context.Background(), m.claims.UserID, m.root)
	if err != nil || len(list) != 1 {
		t.Fatalf("conflicts: %d %v", len(list), err)
	}
	for _, share := range []string{"/shared", "/shared/a.txt"} {
		grant := createUserShare(t, m.env, owner, bob, m.root, share, true)
		call := func(h http.HandlerFunc) *httptest.ResponseRecorder {
			r := reqWithClaims("POST", "/x", nil, bob.Claims)
			w, _ := fetch(h, withURLParams(r, "shareID", grant.String(), "conflictID", list[0].ID.String()))
			return w
		}
		if w := call(m.env.shareH.MountConflicts); w.Code != http.StatusOK || strings.TrimSpace(w.Body.String()) != "[]" {
			t.Errorf("%s list: %d %s", share, w.Code, w.Body)
		}
		for name, h := range map[string]http.HandlerFunc{
			"versions": m.env.shareH.MountConflictVersions,
			"file":     m.env.shareH.MountConflictFile,
			"resolve":  m.env.shareH.ResolveMountConflict,
		} {
			want := http.StatusNotFound
			// A shared file is read-only and refused before any lookup.
			if name == "resolve" && share == "/shared/a.txt" {
				want = http.StatusForbidden
			}
			if w := call(h); w.Code != want {
				t.Errorf("%s %s: %d %s", share, name, w.Code, w.Body)
			}
		}
	}
}

// The copy of a shared file lies next to it, outside the share path, and stays
// the recipient's to see and resolve.
func TestMountConflicts_SharedFileKeepsItsOwnCopy(t *testing.T) {
	m := newMoveRig(t)
	owner := &userAndClaims{UserID: m.claims.UserID, Claims: m.claims}
	bob := makeUser(t, m.env, "conf_file_bob")
	m.put(t, "/d/a.txt")
	grant := createUserShare(t, m.env, owner, bob, m.root, "/d/a.txt", true)
	rec := m.serve(t, m.env.handler.UploadFile, "PUT", "path=/d/a.txt", "a second version")
	m.env.drainOutbox(t)
	list, err := m.env.conflicts.ListOpenConflicts(context.Background(), m.claims.UserID, m.root)
	if err != nil || len(list) != 1 {
		t.Fatalf("conflicts: %d %v (upload %d %s)", len(list), err, rec.Code, rec.Body)
	}
	r := reqWithClaims("GET", "/x", nil, bob.Claims)
	w, _ := fetch(m.env.shareH.MountConflictFile,
		withURLParams(r, "shareID", grant.String(), "conflictID", list[0].ID.String()))
	if w.Code != http.StatusOK || w.Body.String() != "a second version" {
		t.Fatalf("copy of the shared file: %d %q", w.Code, w.Body)
	}
}
