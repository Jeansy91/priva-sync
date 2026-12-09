package httpx

import "sync"

// SetForwardedWarnHook swaps the warning hook and re-arms the once-guard.
func SetForwardedWarnHook(f func()) {
	warnForwardedHeaders = f
	forwardedWarnOnce = sync.Once{}
}
