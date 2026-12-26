import { defineConfig } from 'vitest/config'

export default defineConfig({
  test: {
    globals: true,
    passWithNoTests: true,
    coverage: {
      provider: 'v8',
      reporter: ['text', 'html', 'lcov'],
      all: true,
      include: ['src/**/*.ts'],
      exclude: ['src/**/*.test.ts'],
      // Just below the measured coverage (ADR-0028); raise only, never lower.
      thresholds: { lines: 44, statements: 42, functions: 29, branches: 39 },
    },
  },
})
