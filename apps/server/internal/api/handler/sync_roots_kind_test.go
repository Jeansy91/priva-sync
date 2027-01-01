package handler

import (
	"context"
	"encoding/json"
	"net/http/httptest"
	"strings"
	"testing"

	"privasync/server/internal/model"
)

type kindResponse struct {
	ID   string             `json:"id"`
	Name string             `json:"name"`
	Kind model.SyncRootKind `json:"kind"`
	Code string             `json:"code"`
}

// POST /sync-roots takes an optional kind and returns it, and so does the list.
func TestCreateSyncRoot_Kind(t *testing.T) {
	env := newTestEnv(t)

	for _, tc := range []struct {
		body       string
		wantStatus int
		wantKind   model.SyncRootKind
	}{
		{`{"name":"Plain"}`, 201, model.SyncRootKindFolder},
		{`{"name":"Folder","kind":"folder"}`, 201, model.SyncRootKindFolder},
		{`{"name":"Phone","kind":"device"}`, 201, model.SyncRootKindDevice},
		{`{"name":"Bad","kind":"tablet"}`, 400, ""},
		{`{"name":"Empty","kind":""}`, 400, ""},
	} {
		claims := createTestUser(t, env)
		w := httptest.NewRecorder()
		env.handler.CreateSyncRoot(w, reqWithClaims("POST", "/api/v1/sync-roots", strings.NewReader(tc.body), claims))
		if w.Code != tc.wantStatus {
			t.Fatalf("%s: status = %d, want %d (body: %s)", tc.body, w.Code, tc.wantStatus, w.Body.String())
		}
		var resp kindResponse
		if err := json.Unmarshal(w.Body.Bytes(), &resp); err != nil {
			t.Fatalf("decode: %v", err)
		}
		if tc.wantStatus == 400 {
			if resp.Code != ErrInvalidRootKind {
				t.Fatalf("%s: code = %q, want %q", tc.body, resp.Code, ErrInvalidRootKind)
			}
			continue
		}
		if resp.Kind != tc.wantKind {
			t.Fatalf("%s: kind = %q, want %q", tc.body, resp.Kind, tc.wantKind)
		}

		w = httptest.NewRecorder()
		env.handler.ListSyncRoots(w, reqWithClaims("GET", "/api/v1/sync-roots", nil, claims))
		var list []kindResponse
		if err := json.Unmarshal(w.Body.Bytes(), &list); err != nil {
			t.Fatalf("decode list: %v", err)
		}
		if len(list) != 1 || list[0].Kind != tc.wantKind {
			t.Fatalf("%s: list = %+v, want one root of kind %q", tc.body, list, tc.wantKind)
		}
	}
}

// PATCH changes kind, name or both; what is not sent stays.
func TestRenameSyncRoot_Kind(t *testing.T) {
	env := newTestEnv(t)
	claims := createTestUser(t, env)
	root := createTestSyncRoot(t, env, claims.UserID, "Pixel")

	for _, tc := range []struct {
		body       string
		wantStatus int
		wantName   string
		wantKind   model.SyncRootKind
	}{
		{`{"kind":"device"}`, 200, "Pixel", model.SyncRootKindDevice},
		{`{"name":"Pixel 8"}`, 200, "Pixel 8", model.SyncRootKindDevice},
		{`{"name":"Photos","kind":"folder"}`, 200, "Photos", model.SyncRootKindFolder},
		{`{"kind":"tablet"}`, 400, "Photos", model.SyncRootKindFolder},
		{`{"name":"x","kind":""}`, 400, "Photos", model.SyncRootKindFolder},
		{`{"name":" ","kind":"device"}`, 400, "Photos", model.SyncRootKindFolder},
		{`{}`, 400, "Photos", model.SyncRootKindFolder},
	} {
		r := reqWithClaims("PATCH", "/api/v1/sync-roots/"+root.ID.String(), strings.NewReader(tc.body), claims)
		r = withURLParams(r, "rootID", root.ID.String())
		w := httptest.NewRecorder()
		env.handler.RenameSyncRoot(w, r)
		if w.Code != tc.wantStatus {
			t.Fatalf("%s: status = %d, want %d (body: %s)", tc.body, w.Code, tc.wantStatus, w.Body.String())
		}
		got, err := env.syncRoots.GetSyncRoot(context.Background(), root.ID, claims.UserID)
		if err != nil {
			t.Fatalf("reload root: %v", err)
		}
		if got.Name != tc.wantName || got.Kind != tc.wantKind {
			t.Fatalf("%s: row = %q/%q, want %q/%q", tc.body, got.Name, got.Kind, tc.wantName, tc.wantKind)
		}
	}
}
