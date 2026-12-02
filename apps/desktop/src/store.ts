/**
 * Global Zustand store for desktop app state.
 */
import { create } from "zustand";
import type { ClientConfig, SyncStatus, SyncRootEntry, SyncProgressEvent, PathWarning } from "./tauri";

interface AppState {
  config:       ClientConfig | null;
  status:       SyncStatus   | null;
  syncRoots:    SyncRootEntry[];
  // Progress per sync-root id, nested by file path — lets us surface parallel
  // uploads/downloads individually. An entry lives until the file_done
  // event (per file) or the done event (whole root) arrives.
  rootProgress: Record<string, Record<string, SyncProgressEvent>>;
  // Path warnings emitted by the sync engine (cleared on app restart)
  pathWarnings: PathWarning[];

  setConfig:          (c: ClientConfig)      => void;
  setStatus:          (s: SyncStatus)        => void;
  setSyncRoots:       (r: SyncRootEntry[])   => void;
  setRootProgress:    (e: SyncProgressEvent) => void;
  addPathWarning:     (w: PathWarning)       => void;
  dismissPathWarning: (path: string)         => void;
  dismissPathWarningsByCode: (code: string)  => void;
}

export const useAppStore = create<AppState>((set) => ({
  config:       null,
  status:       null,
  syncRoots:    [],
  rootProgress: {},
  pathWarnings: [],

  setConfig:    (config)    => set({ config }),
  setStatus:    (status)    => set({ status }),
  setSyncRoots: (syncRoots) => set({ syncRoots }),

  setRootProgress: (e) => set((state) => {
    // Root-level done: alle aktiven Slots clearen.
    if (e.action === "done") {
      const next = { ...state.rootProgress };
      delete next[e.root_id];
      return { rootProgress: next };
    }
    const rootMap = { ...(state.rootProgress[e.root_id] ?? {}) };
    // Per-file done: einzelnen Slot entfernen.
    if (e.action === "file_done") {
      delete rootMap[e.file];
    } else {
      rootMap[e.file] = e;
    }
    const next = { ...state.rootProgress };
    if (Object.keys(rootMap).length === 0) {
      delete next[e.root_id];
    } else {
      next[e.root_id] = rootMap;
    }
    return { rootProgress: next };
  }),

  addPathWarning: (w) => set((state) => ({
    pathWarnings: state.pathWarnings.some((x) => x.path === w.path)
      ? state.pathWarnings
      : [...state.pathWarnings, w],
  })),

  dismissPathWarning: (path) => set((state) => ({
    pathWarnings: state.pathWarnings.filter((w) => w.path !== path),
  })),

  dismissPathWarningsByCode: (code) => set((state) => ({
    pathWarnings: state.pathWarnings.filter((w) => w.code !== code),
  })),
}));

export interface PathWarningGroup {
  code:  string;
  items: PathWarning[];
}

/** Groups path warnings by code, preserving first-seen order. */
export function groupPathWarnings(warnings: PathWarning[]): PathWarningGroup[] {
  const groups = new Map<string, PathWarning[]>();
  for (const w of warnings) {
    const list = groups.get(w.code);
    if (list) list.push(w);
    else groups.set(w.code, [w]);
  }
  return Array.from(groups, ([code, items]) => ({ code, items }));
}

/** Number of distinct warning groups (each group counts once, not per file). */
export function pathWarningGroupCount(warnings: PathWarning[]): number {
  return new Set(warnings.map((w) => w.code)).size;
}
