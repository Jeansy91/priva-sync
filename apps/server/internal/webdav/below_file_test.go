package webdav_test

import (
	"bytes"
	"context"
	"testing"
)

// Nothing is created below a file, and the refusal is the client's to handle.
func TestWritesBelowAFileAreRefused(t *testing.T) {
	r := newRig(t)
	u := r.makeUser(t)
	root := r.makeRoot(t, u.ID, "Docs")
	r.putFile(t, u, root, "/P", []byte("a file"))
	r.putFile(t, u, root, "/a.txt", []byte("movable"))
	r.drainOutbox(t)

	for name, code := range map[string]int{
		"put":   r.do(t, u, "PUT", "/Docs/P/c", bytes.NewReader([]byte("x")), "").Code,
		"mkcol": r.do(t, u, "MKCOL", "/Docs/P/d", nil, "").Code,
		"move":  r.doMove(t, u, "/Docs/a.txt", "/Docs/P/c").Code,
		"copy":  r.doCopy(t, u, "/Docs/a.txt", "/Docs/P/c", "infinity").Code,
	} {
		if code < 400 || code >= 500 {
			t.Errorf("%s = %d, want a 4xx", name, code)
		}
	}
	var below int
	if err := getPool(t).QueryRow(context.Background(),
		`SELECT count(*) FROM files WHERE sync_root_id = $1 AND path LIKE '/P/%'`, root.ID).Scan(&below); err != nil {
		t.Fatal(err)
	}
	if below != 0 {
		t.Errorf("%d rows below the file", below)
	}
}
