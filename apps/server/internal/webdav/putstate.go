package webdav

import (
	"context"
	"errors"
	"io"
	"net/http"
	"sync"
)

type putStateKey struct{}

// putState records how the request body of one PUT ended, so the write handle
// -- which only sees the bytes x/net/webdav copies into it -- can tell a
// complete upload from one that was cut off.
type putState struct {
	declared int64 // Content-Length, or -1 when unknown (chunked)

	mu  sync.Mutex
	err error
}

func (s *putState) record(err error) {
	if err == nil || errors.Is(err, io.EOF) {
		return
	}
	s.mu.Lock()
	if s.err == nil {
		s.err = err
	}
	s.mu.Unlock()
}

func (s *putState) bodyError() error {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.err
}

type trackedBody struct {
	rc io.ReadCloser
	st *putState
}

func (b *trackedBody) Read(p []byte) (int, error) {
	n, err := b.rc.Read(p)
	b.st.record(err)
	return n, err
}

func (b *trackedBody) Close() error { return b.rc.Close() }

// trackPutBody returns a request whose body reports read failures (a client
// that disconnects mid-upload surfaces as io.ErrUnexpectedEOF) to the putState
// carried in its context.
func trackPutBody(r *http.Request) *http.Request {
	st := &putState{declared: r.ContentLength}
	if r.Body != nil {
		r.Body = &trackedBody{rc: r.Body, st: st}
	}
	return r.WithContext(context.WithValue(r.Context(), putStateKey{}, st))
}

func putStateFrom(ctx context.Context) *putState {
	st, _ := ctx.Value(putStateKey{}).(*putState)
	return st
}
