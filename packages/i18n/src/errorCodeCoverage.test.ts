import { describe, it, expect } from "vitest";
import de from "./locales/de.json";
import en from "./locales/en.json";

// Vite reads the server sources at transform time, so the test needs no
// node:fs access. The options have to be inline.
declare global {
  interface ImportMeta {
    glob(
      pattern: string,
      options: { query: string; import: string; eager: true },
    ): Record<string, string>;
  }
}

const sources = import.meta.glob("../../../apps/server/internal/**/*.go", {
  query: "?raw",
  import: "default",
  eager: true,
});

// Error codes are string constants: `ErrXyz = "CODE"` anywhere in the server,
// plus everything declared in the errcode package.
function serverErrorCodes(): string[] {
  const codes = new Set<string>();
  for (const [path, source] of Object.entries(sources)) {
    if (path.endsWith("_test.go")) continue;
    const name = path.includes("/errcode/") ? "\\w+" : "Err\\w+";
    const decl = new RegExp(`^\\s*(?:const\\s+)?${name}\\s*=\\s*"([A-Z][A-Z0-9_]*)"`, "gm");
    for (const match of source.matchAll(decl)) codes.add(match[1]);
  }
  return [...codes].sort();
}

describe("server error codes", () => {
  const codes = serverErrorCodes();

  it("are found in the server sources", () => {
    // One per declaration site, so a moved file cannot silently empty the list.
    expect(codes).toEqual(
      expect.arrayContaining([
        "INTERNAL_ERROR",
        "ASSEMBLY_ABANDONED",
        "DESTINATION_INSIDE_SOURCE",
        "TOO_MANY_DOWNLOADS",
      ]),
    );
  });

  it.each([
    ["de", de.errors],
    ["en", en.errors],
  ])("all have a %s translation", (_lang, errors: Record<string, string>) => {
    expect(codes.filter((code) => !errors[code])).toEqual([]);
  });
});

describe("password length in texts", () => {
  const validation = Object.entries(sources).find(([path]) =>
    path.endsWith("/account_validation.go"),
  )?.[1];
  const minimum = validation?.match(/minPasswordLen = (\d+)/)?.[1];

  it.each([
    ["de", de],
    ["en", en],
  ])("matches the server policy in %s", (_lang, locale) => {
    expect(minimum).toBeDefined();
    for (const text of [
      locale.errors.PASSWORD_TOO_SHORT,
      locale.errors.NEW_PASSWORD_TOO_SHORT,
      locale.setup.passwordMin,
      locale.passwordReset.passwordMin,
      locale.settings.password.minLength,
    ]) {
      expect(text).toContain(` ${minimum} `);
    }
  });
});
