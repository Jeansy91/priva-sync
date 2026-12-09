package webdav

import (
	"fmt"
	"net/http"
	"path"
	"strings"
)

// maxBodyNonPut bounds the request body of every method except PUT. PROPFIND,
// PROPPATCH, LOCK and REPORT carry small XML documents; a client that sends
// more is not speaking WebDAV.
const maxBodyNonPut = 1 << 20

// setSecurityHeaders puts the defensive response headers on every WebDAV
// answer. The WebDAV port serves user-controlled bytes (a recipient with write
// access can store an .html or .svg file), so the answer must never be
// rendered by a browser as active content on this origin.
func setSecurityHeaders(w http.ResponseWriter, r *http.Request) {
	h := w.Header()
	h.Set("X-Content-Type-Options", "nosniff")
	h.Set("X-Frame-Options", "DENY")
	h.Set("Referrer-Policy", "no-referrer")
	if r.Method != http.MethodGet && r.Method != http.MethodHead {
		return
	}
	// A sandboxed document without any allowed sources cannot run script, load
	// subresources or reach the origin's cookies/storage, even if a browser
	// ignores the attachment disposition. DAV clients do not look at either
	// header: they read the body and the DAV properties.
	h.Set("Content-Security-Policy", "default-src 'none'; sandbox")
	if name := path.Base(path.Clean("/" + r.URL.Path)); name != "/" && name != "." {
		h.Set("Content-Disposition", contentDisposition(name))
	}
}

// contentDisposition builds an RFC 6266 attachment header: an ASCII fallback
// filename parameter plus the exact name as an RFC 5987/8187 extended
// filename* parameter (UTF-8 charset, percent-encoded).
func contentDisposition(name string) string {
	var ascii strings.Builder
	for _, r := range name {
		if r < 0x20 || r > 0x7E || r == '"' || r == '\\' || r == '%' {
			ascii.WriteByte('_')
			continue
		}
		ascii.WriteRune(r)
	}
	return fmt.Sprintf(`attachment; filename="%s"; filename*=UTF-8''%s`, ascii.String(), rfc5987Escape(name))
}

// rfc5987Escape percent-encodes everything outside RFC 5987's attr-char set.
func rfc5987Escape(s string) string {
	const hexdigits = "0123456789ABCDEF"
	var b strings.Builder
	for i := 0; i < len(s); i++ {
		c := s[i]
		switch {
		case c >= 'a' && c <= 'z', c >= 'A' && c <= 'Z', c >= '0' && c <= '9',
			strings.IndexByte("!#$&+-.^_`|~", c) >= 0:
			b.WriteByte(c)
		default:
			b.WriteByte('%')
			b.WriteByte(hexdigits[c>>4])
			b.WriteByte(hexdigits[c&0x0F])
		}
	}
	return b.String()
}
