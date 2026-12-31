package api

import "github.com/go-chi/chi/v5"

// Routes exposes the route tree to tests that walk it.
func (rt *Router) Routes() chi.Routes { return rt.mux }
