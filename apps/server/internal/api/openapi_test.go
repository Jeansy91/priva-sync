package api_test

import (
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"os"
	"regexp"
	"slices"
	"strings"
	"testing"

	"github.com/go-chi/chi/v5"
	"go.yaml.in/yaml/v3"

	"privasync/server/internal/api"
	"privasync/server/internal/api/handler"
	"privasync/server/internal/clientrelease"
	"privasync/server/internal/config"
)

// These tests hold api/openapi.yaml, the contract of the mobile app (ADR-0094),
// to the server. None of them needs a database.

const openAPIFile = "../../api/openapi.yaml"

var httpMethods = []string{"get", "put", "post", "delete", "options", "head", "patch", "trace"}

func loadSpec(t *testing.T) map[string]any {
	t.Helper()
	raw, err := os.ReadFile(openAPIFile)
	if err != nil {
		t.Fatalf("read spec: %v", err)
	}
	var doc map[string]any
	if err := yaml.Unmarshal(raw, &doc); err != nil {
		t.Fatalf("parse spec: %v", err)
	}
	return doc
}

func object(t *testing.T, v any, what string) map[string]any {
	t.Helper()
	m, ok := v.(map[string]any)
	if !ok {
		t.Fatalf("%s: want an object, got %T", what, v)
	}
	return m
}

// resolve follows a local reference such as "#/components/schemas/Error".
func resolve(doc map[string]any, ref string) (map[string]any, bool) {
	rest, ok := strings.CutPrefix(ref, "#/")
	if !ok {
		return nil, false
	}
	node := doc
	for _, part := range strings.Split(rest, "/") {
		part = strings.ReplaceAll(strings.ReplaceAll(part, "~1", "/"), "~0", "~")
		if node, ok = node[part].(map[string]any); !ok {
			return nil, false
		}
	}
	return node, true
}

// documentedOperations returns the operations keyed by "METHOD /path".
func documentedOperations(t *testing.T, doc map[string]any) map[string]map[string]any {
	t.Helper()
	ops := map[string]map[string]any{}
	for path, item := range object(t, doc["paths"], "paths") {
		for method, op := range object(t, item, path) {
			if slices.Contains(httpMethods, method) {
				ops[strings.ToUpper(method)+" "+path] = object(t, op, path+" "+method)
			}
		}
	}
	if len(ops) == 0 {
		t.Fatal("spec documents no operations")
	}
	return ops
}

// routerWithoutDeps builds the real router with no database behind it. Only
// requests that are answered before any repository is used may be sent to it.
func routerWithoutDeps() *api.Router {
	return api.NewRouter(api.Deps{Config: &config.Config{
		// NewAuthHandler's WebAuthn setup needs a real domain.
		Server: config.ServerConfig{BaseURL: "http://localhost"},
		Auth:   config.AuthConfig{JWTSecret: "openapi-test-secret-at-least-32-bytes"},
	}})
}

// Every documented method and path, including the parameter names, must be a
// registered route.
func TestOpenAPI_OperationsAreRegisteredRoutes(t *testing.T) {
	registered := map[string]bool{}
	err := chi.Walk(routerWithoutDeps().Routes(), func(method, route string, _ http.Handler, _ ...func(http.Handler) http.Handler) error {
		registered[method+" "+route] = true
		return nil
	})
	if err != nil {
		t.Fatalf("walk routes: %v", err)
	}
	for key := range documentedOperations(t, loadSpec(t)) {
		if !registered[key] {
			t.Errorf("documented but not registered: %s", key)
		}
	}
}

func TestOpenAPI_OperationIDsArePresentAndUnique(t *testing.T) {
	camelCase := regexp.MustCompile(`^[a-z][a-zA-Z0-9]*$`)
	seen := map[string]string{}
	for key, op := range documentedOperations(t, loadSpec(t)) {
		id, _ := op["operationId"].(string)
		if !camelCase.MatchString(id) {
			t.Errorf("%s: operationId %q is missing or not camelCase", key, id)
			continue
		}
		if other, dup := seen[id]; dup {
			t.Errorf("operationId %q used by %s and %s", id, other, key)
		}
		seen[id] = key
	}
}

// The parameters declared as "in: path" must be exactly those of the template.
func TestOpenAPI_PathParametersMatchTemplate(t *testing.T) {
	doc := loadSpec(t)
	template := regexp.MustCompile(`\{([^}]+)\}`)
	for key, op := range documentedOperations(t, doc) {
		var want, got []string
		for _, m := range template.FindAllStringSubmatch(key, -1) {
			want = append(want, m[1])
		}
		params, _ := op["parameters"].([]any)
		for _, p := range params {
			param := object(t, p, key+" parameter")
			if ref, ok := param["$ref"].(string); ok {
				if param, ok = resolve(doc, ref); !ok {
					t.Fatalf("%s: unresolved %s", key, ref)
				}
			}
			if param["in"] == "path" {
				name, _ := param["name"].(string)
				got = append(got, name)
				if param["required"] != true {
					t.Errorf("%s: path parameter %s must be required", key, name)
				}
			}
		}
		slices.Sort(want)
		slices.Sort(got)
		if !slices.Equal(want, got) {
			t.Errorf("%s: path parameters %v, template has %v", key, got, want)
		}
	}
}

func TestOpenAPI_ReferencesResolve(t *testing.T) {
	doc := loadSpec(t)
	var walk func(v any)
	walk = func(v any) {
		switch n := v.(type) {
		case map[string]any:
			if ref, ok := n["$ref"].(string); ok {
				if _, found := resolve(doc, ref); !found {
					t.Errorf("unresolved reference %q", ref)
				}
			}
			for _, child := range n {
				walk(child)
			}
		case []any:
			for _, child := range n {
				walk(child)
			}
		}
	}
	walk(doc)
}

// checkProperties compares the keys of a JSON object with a component schema:
// no undocumented key, no required key missing.
func checkProperties(t *testing.T, doc map[string]any, schemaName string, got map[string]any) {
	t.Helper()
	schema, ok := resolve(doc, "#/components/schemas/"+schemaName)
	if !ok {
		t.Fatalf("schema %s not found", schemaName)
	}
	props := object(t, schema["properties"], schemaName+".properties")
	for key := range got {
		if _, ok := props[key]; !ok {
			t.Errorf("%s: response field %q is not documented", schemaName, key)
		}
	}
	required, _ := schema["required"].([]any)
	for _, r := range required {
		name, _ := r.(string)
		if _, ok := got[name]; !ok {
			t.Errorf("%s: required field %q is missing in the response", schemaName, name)
		}
	}
}

func serveJSON(t *testing.T, h http.Handler, r *http.Request, wantStatus int) map[string]any {
	t.Helper()
	w := httptest.NewRecorder()
	h.ServeHTTP(w, r)
	if w.Code != wantStatus {
		t.Fatalf("%s %s: status %d, want %d, body=%s", r.Method, r.URL.Path, w.Code, wantStatus, w.Body.String())
	}
	var body map[string]any
	if err := json.Unmarshal(w.Body.Bytes(), &body); err != nil {
		t.Fatalf("%s %s: decode: %v, body=%s", r.Method, r.URL.Path, err, w.Body.String())
	}
	return body
}

func TestOpenAPI_ResponsesMatchSchemas(t *testing.T) {
	doc := loadSpec(t)
	h := routerWithoutDeps().Handler()

	cases := []struct {
		name, method, target, body, schema string
		status                             int
	}{
		{"client downloads", http.MethodGet, "/api/v1/client/downloads", "", "ClientDownloads", http.StatusOK},
		{"handler error", http.MethodPost, "/api/v1/auth/login", "{", "Error", http.StatusBadRequest},
		{"unknown media token", http.MethodGet, "/media/unknown", "", "Error", http.StatusNotFound},
		{"middleware error", http.MethodGet, "/api/v1/sync-roots", "", "Error", http.StatusUnauthorized},
	}
	for _, c := range cases {
		t.Run(c.name, func(t *testing.T) {
			r := httptest.NewRequest(c.method, c.target, strings.NewReader(c.body))
			checkProperties(t, doc, c.schema, serveJSON(t, h, r, c.status))
		})
	}

	// The embedded manifest is empty in the repository, so the entries of the
	// download listing need a handler with a filled one.
	t.Run("client download entry", func(t *testing.T) {
		manifest := clientrelease.Manifest{Version: "1.2.3", Platforms: map[string]clientrelease.Platform{
			"linux-x86_64": {Asset: "a", Signature: "s", Installer: "a"},
		}}
		updates := handler.NewUpdateHandler(manifest, "1.2.3")
		r := httptest.NewRequest(http.MethodGet, "/api/v1/client/downloads", nil)
		body := serveJSON(t, http.HandlerFunc(updates.ListDownloads), r, http.StatusOK)
		checkProperties(t, doc, "ClientDownloads", body)
		downloads, _ := body["downloads"].([]any)
		if len(downloads) != 1 {
			t.Fatalf("downloads = %v, want one entry", body["downloads"])
		}
		checkProperties(t, doc, "ClientDownload", object(t, downloads[0], "download"))
	})
}
