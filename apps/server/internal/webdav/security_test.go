package webdav_test

import (
	"bytes"
	"context"
	"io"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
)

const lockBodyXML = `<?xml version="1.0"?><D:lockinfo xmlns:D="DAV:"><D:lockscope><D:exclusive/></D:lockscope><D:locktype><D:write/></D:locktype><D:owner>a</D:owner></D:lockinfo>`

// ─── #8 ──────────────────────────────────────────────────────────────────────

func TestGet_ActiveContentIsServedAsSandboxedAttachment(t *testing.T) {
	r := newRig(t)
	u := r.makeUser(t)
	root := r.makeRoot(t, u.ID, "Docs")
	r.putFile(t, u, root, "/page.html", []byte("<script>alert(1)</script>"))
	r.putFile(t, u, root, "/Übersicht \"x\".svg", []byte("<svg onload=alert(1)/>"))

	for _, target := range []string{"/Docs/page.html", "/Docs/%C3%9Cbersicht%20%22x%22.svg"} {
		for _, method := range []string{"GET", "HEAD"} {
			rec := r.do(t, u, method, target, nil, "")
			if rec.Code != http.StatusOK {
				t.Fatalf("%s %s = %d", method, target, rec.Code)
			}
			h := rec.Header()
			if h.Get("X-Content-Type-Options") != "nosniff" {
				t.Errorf("%s %s: missing nosniff", method, target)
			}
			if !strings.Contains(h.Get("Content-Security-Policy"), "sandbox") {
				t.Errorf("%s %s: CSP = %q, want sandbox", method, target, h.Get("Content-Security-Policy"))
			}
			cd := h.Get("Content-Disposition")
			if !strings.HasPrefix(cd, "attachment;") {
				t.Errorf("%s %s: Content-Disposition = %q, want attachment", method, target, cd)
			}
			if strings.Contains(cd, `"x"`) {
				t.Errorf("%s %s: unescaped quote in %q", method, target, cd)
			}
			if h.Get("X-Frame-Options") != "DENY" || h.Get("Referrer-Policy") == "" {
				t.Errorf("%s %s: missing frame/referrer headers", method, target)
			}
		}
	}

	rec := r.do(t, u, "GET", "/Docs/%C3%9Cbersicht%20%22x%22.svg", nil, "")
	if cd := rec.Header().Get("Content-Disposition"); !strings.Contains(cd, "filename*=UTF-8''%C3%9Cbersicht%20%22x%22.svg") {
		t.Errorf("RFC 6266 filename* missing or wrong: %q", cd)
	}
}

func TestWebDAV_AllResponsesCarrySecurityHeaders(t *testing.T) {
	r := newRig(t)
	u := r.makeUser(t)
	r.makeRoot(t, u.ID, "Docs")

	rec := r.do(t, u, "PROPFIND", "/", nil, "1")
	if rec.Header().Get("X-Content-Type-Options") != "nosniff" ||
		rec.Header().Get("X-Frame-Options") != "DENY" ||
		rec.Header().Get("Referrer-Policy") == "" {
		t.Errorf("PROPFIND is missing security headers: %v", rec.Header())
	}
	if rec.Header().Get("Content-Disposition") != "" {
		t.Errorf("PROPFIND must not carry a Content-Disposition")
	}

	req := httptest.NewRequest("GET", "/Docs/x", nil)
	un := httptest.NewRecorder()
	r.handler.ServeHTTP(un, req)
	if un.Code != http.StatusUnauthorized || un.Header().Get("X-Content-Type-Options") != "nosniff" {
		t.Errorf("401 answer = %d %v", un.Code, un.Header())
	}
}

// ─── #9 ──────────────────────────────────────────────────────────────────────

func TestNonPutBody_IsLimitedTo1MiB(t *testing.T) {
	r := newRig(t)
	u := r.makeUser(t)
	r.makeRoot(t, u.ID, "Docs")

	huge := strings.Repeat("a", 2<<20)
	// Declared length: refused before anything is read.
	rec := r.do(t, u, "PROPFIND", "/Docs", strings.NewReader(huge), "0")
	if rec.Code != http.StatusRequestEntityTooLarge {
		t.Fatalf("PROPFIND with 2 MiB body = %d, want 413", rec.Code)
	}
	// Unknown length (chunked): the reader is cut off at the limit.
	req := httptest.NewRequest("LOCK", "/Docs/big.txt", io.MultiReader(strings.NewReader(`<?xml version="1.0"?><D:lockinfo xmlns:D="DAV:"><D:owner>`), strings.NewReader(huge)))
	req.SetBasicAuth(u.Username, r.davSecret(t, u))
	rec2 := httptest.NewRecorder()
	r.handler.ServeHTTP(rec2, req)
	if rec2.Code < 400 {
		t.Fatalf("chunked LOCK with 2 MiB body = %d, want an error", rec2.Code)
	}
}

// ─── #31 ─────────────────────────────────────────────────────────────────────

func TestLock_InfiniteTimeoutIsCappedToOneHour(t *testing.T) {
	r := newRig(t)
	u := r.makeUser(t)
	r.makeRoot(t, u.ID, "Docs")

	for _, timeout := range []string{"Infinite", "", "Second-99999999", "Infinite, Second-4100000000"} {
		req := httptest.NewRequest("LOCK", "/Docs", strings.NewReader(lockBodyXML))
		req.SetBasicAuth(u.Username, r.davSecret(t, u))
		if timeout != "" {
			req.Header.Set("Timeout", timeout)
		}
		rec := httptest.NewRecorder()
		r.handler.ServeHTTP(rec, req)
		if rec.Code != http.StatusOK {
			t.Fatalf("LOCK (Timeout %q) = %d %s", timeout, rec.Code, rec.Body.String())
		}
		body := rec.Body.String()
		if strings.Contains(body, "Infinite") || !strings.Contains(body, "Second-3600") {
			t.Errorf("LOCK (Timeout %q) reports %s, want Second-3600", timeout, body)
		}
		// Release so the next iteration does not hit the exclusive lock.
		tok := strings.Trim(rec.Header().Get("Lock-Token"), "<>")
		un := httptest.NewRequest("UNLOCK", "/Docs", nil)
		un.SetBasicAuth(u.Username, r.davSecret(t, u))
		un.Header.Set("Lock-Token", "<"+tok+">")
		urec := httptest.NewRecorder()
		r.handler.ServeHTTP(urec, un)
		if urec.Code != http.StatusNoContent {
			t.Fatalf("UNLOCK = %d", urec.Code)
		}
	}
}

func TestLock_ShortTimeoutIsKept(t *testing.T) {
	r := newRig(t)
	u := r.makeUser(t)
	r.makeRoot(t, u.ID, "Docs")
	req := httptest.NewRequest("LOCK", "/Docs", strings.NewReader(lockBodyXML))
	req.SetBasicAuth(u.Username, r.davSecret(t, u))
	req.Header.Set("Timeout", "Second-120")
	rec := httptest.NewRecorder()
	r.handler.ServeHTTP(rec, req)
	if rec.Code != http.StatusOK || !strings.Contains(rec.Body.String(), "Second-120") {
		t.Fatalf("LOCK = %d %s", rec.Code, rec.Body.String())
	}
}

// ─── #42 ─────────────────────────────────────────────────────────────────────

type failingReader struct {
	data []byte
	err  error
}

func (f *failingReader) Read(p []byte) (int, error) {
	if len(f.data) == 0 {
		return 0, f.err
	}
	n := copy(p, f.data)
	f.data = f.data[n:]
	return n, nil
}

func TestPut_TruncatedUploadIsNotCommitted(t *testing.T) {
	r := newRig(t)
	u := r.makeUser(t)
	root := r.makeRoot(t, u.ID, "Docs")
	original := []byte("the original, complete content")
	r.putFile(t, u, root, "/doc.txt", original)

	put := func(target string, body io.Reader, contentLength int64) int {
		req := httptest.NewRequest("PUT", target, body)
		req.ContentLength = contentLength
		req.SetBasicAuth(u.Username, r.davSecret(t, u))
		rec := httptest.NewRecorder()
		r.handler.ServeHTTP(rec, req)
		return rec.Code
	}

	// Chunked upload whose connection dies halfway.
	if code := put("/Docs/doc.txt", &failingReader{data: []byte("partial"), err: io.ErrUnexpectedEOF}, -1); code < 400 {
		t.Errorf("aborted chunked PUT = %d, want an error", code)
	}
	// Declared length longer than what arrived.
	if code := put("/Docs/doc.txt", bytes.NewReader([]byte("short")), 100); code < 400 {
		t.Errorf("short PUT = %d, want an error", code)
	}
	// The same on a path that does not exist yet.
	if code := put("/Docs/new.txt", bytes.NewReader([]byte("short")), 100); code < 400 {
		t.Errorf("short PUT (new file) = %d, want an error", code)
	}

	get := r.do(t, u, "GET", "/Docs/doc.txt", nil, "")
	if get.Body.String() != string(original) {
		t.Errorf("existing file was overwritten by a truncated upload: %q", get.Body.String())
	}
	if _, err := r.files.FindByPath(context.Background(), root.ID, "/new.txt"); err == nil {
		t.Errorf("truncated upload created a file row")
	}
	r.drainOutbox(t)

	// A complete upload still goes through afterwards.
	if code := put("/Docs/doc.txt", strings.NewReader("complete"), int64(len("complete"))); code != http.StatusNoContent && code != http.StatusCreated {
		t.Errorf("complete PUT = %d", code)
	}
}
