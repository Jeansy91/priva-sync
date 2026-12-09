package handler

import (
	"net/http"
	"sync"
)

const (
	// maxZipStreamsPerKey bounds the ZIP streams one share (or one user) may
	// have open at once.
	maxZipStreamsPerKey = 2
	// maxZipStreamsGlobal bounds them across the whole server. A ZIP stream
	// walks the tree and reads every file, so unlimited parallel streams are a
	// cheap way to exhaust disk I/O and connections.
	maxZipStreamsGlobal = 32
)

// zipStreamLimiter counts open ZIP streams. The zero value is ready to use.
type zipStreamLimiter struct {
	mu     sync.Mutex
	perKey map[string]int
	total  int
}

// acquire reserves a stream slot for key. ok=false means the per-key or the
// global budget is spent; otherwise release must be called when the stream ends.
func (l *zipStreamLimiter) acquire(key string) (release func(), ok bool) {
	l.mu.Lock()
	defer l.mu.Unlock()
	if l.perKey == nil {
		l.perKey = make(map[string]int)
	}
	if l.total >= maxZipStreamsGlobal || l.perKey[key] >= maxZipStreamsPerKey {
		return nil, false
	}
	l.perKey[key]++
	l.total++
	var once sync.Once
	return func() {
		once.Do(func() {
			l.mu.Lock()
			defer l.mu.Unlock()
			if l.perKey[key]--; l.perKey[key] <= 0 {
				delete(l.perKey, key)
			}
			l.total--
		})
	}, true
}

// ErrTooManyDownloads is the API code for a refused parallel ZIP stream.
const ErrTooManyDownloads = "TOO_MANY_DOWNLOADS"

// zipStreams is shared by every ZIP-producing endpoint.
var zipStreams zipStreamLimiter

// acquireZipStream takes a slot or answers 429 and reports false.
func acquireZipStream(w http.ResponseWriter, key string) (release func(), ok bool) {
	release, ok = zipStreams.acquire(key)
	if !ok {
		w.Header().Set("Retry-After", "10")
		writeError(w, http.StatusTooManyRequests, ErrTooManyDownloads, "too many parallel downloads")
	}
	return release, ok
}
