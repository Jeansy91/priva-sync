import { useEffect, useMemo, useState, type ReactNode } from "react";
import {
  AlertTriangle, CheckCircle, FileWarning, RefreshCw,
  CheckCheck, TriangleAlert, X, AlertOctagon, ShieldCheck, Loader2,
  ChevronDown, ChevronRight,
} from "lucide-react";
import { Button } from "@privasync/ui";
import { Trans, useTranslation } from "@privasync/i18n";
import { cmd, onSyncConflict, onSyncFailure, type LocalFile, type SyncFailure, type LongPathsStatus } from "../tauri";
import { commandErrorMessage } from "../commandError";
import { useAppStore, groupPathWarnings, type PathWarningGroup } from "../store";
import ConflictResolveDialog, { type DesktopConflictTarget } from "./ConflictResolveDialog";

export default function ConflictsTab() {
  const { t } = useTranslation();
  const { syncRoots, pathWarnings, dismissPathWarning, dismissPathWarningsByCode } = useAppStore();
  const [conflicts, setConflicts] = useState<LocalFile[]>([]);
  const [failures, setFailures]   = useState<SyncFailure[]>([]);
  const [error, setError]         = useState("");
  const [loading, setLoading]     = useState(true);
  const [resolveTarget, setResolveTarget] = useState<DesktopConflictTarget | null>(null);
  const [retrying, setRetrying]   = useState<string | null>(null);
  const [longPaths, setLongPaths] = useState<LongPathsStatus | null>(null);
  const [lpBusy, setLpBusy]       = useState(false);
  const [lpNote, setLpNote]       = useState<"enabled" | "cancelled" | null>(null);
  const [lpError, setLpError]     = useState("");

  const groups = useMemo(() => groupPathWarnings(pathWarnings), [pathWarnings]);

  // Query the long-path status once; errors are ignored (feature just stays hidden).
  useEffect(() => {
    Promise.resolve()
      .then(() => cmd.getLongPathsStatus())
      .then(setLongPaths)
      .catch(() => {});
  }, []);

  // Already enabled: any path_too_long warning is stale, drop it.
  useEffect(() => {
    if (longPaths?.enabled && pathWarnings.some((w) => w.code === "path_too_long")) {
      dismissPathWarningsByCode("path_too_long");
    }
  }, [longPaths, pathWarnings, dismissPathWarningsByCode]);

  async function load() {
    setLoading(true);
    try {
      const [c, f] = await Promise.all([
        cmd.getConflicts(),
        cmd.listSyncFailures(),
      ]);
      setConflicts(c);
      setFailures(f);
      setError("");
    } catch (err) {
      setError(commandErrorMessage(err));
    } finally {
      setLoading(false);
    }
  }

  useEffect(() => {
    load();
    const unlistenC = onSyncConflict(() => load());
    const unlistenF = onSyncFailure(() => load());
    return () => {
      unlistenC.then((fn) => fn());
      unlistenF.then((fn) => fn());
    };
  }, []);

  function openResolve(f: LocalFile) {
    setResolveTarget({ rootId: f.sync_root_id, path: f.path });
  }

  async function handleRetry(f: SyncFailure) {
    const key = `${f.kind}:${f.root_id}:${f.path}`;
    setRetrying(key);
    try {
      await cmd.retrySyncFailure(f.kind, f.root_id, f.path);
      await load();
    } catch (err) {
      setError(commandErrorMessage(err));
    } finally {
      setRetrying(null);
    }
  }

  function rootName(id: string) {
    return syncRoots.find((r) => r.id === id)?.name ?? id;
  }

  async function handleEnableLongPaths() {
    setLpBusy(true);
    setLpError("");
    setLpNote(null);
    try {
      const out = await cmd.enableLongPaths();
      setLongPaths(out.status);
      if (out.status.enabled) {
        dismissPathWarningsByCode("path_too_long");
        setLpNote("enabled");
      } else if (out.cancelled) {
        setLpNote("cancelled");
      }
    } catch (err) {
      setLpError(commandErrorMessage(err));
    } finally {
      setLpBusy(false);
    }
  }

  function formatNextRetry(ts: number | null): string {
    if (ts == null) return t("desktop.conflicts.nextRetryDash");
    if (ts >= Number.MAX_SAFE_INTEGER / 2) return t("desktop.conflicts.nextRetryManual");
    const diff = ts - Math.floor(Date.now() / 1000);
    if (diff <= 0)   return t("desktop.conflicts.nextRetryNow");
    if (diff < 60)   return t("desktop.conflicts.nextRetrySec",  { n: diff });
    if (diff < 3600) return t("desktop.conflicts.nextRetryMin",  { n: Math.floor(diff / 60) });
    return                  t("desktop.conflicts.nextRetryHour", { n: Math.floor(diff / 3600) });
  }

  const hasIssues = conflicts.length > 0 || pathWarnings.length > 0 || failures.length > 0;

  if (loading) {
    return (
      <div className="flex items-center justify-center py-16">
        <div className="h-6 w-6 animate-spin rounded-full border-4 border-blue-500 border-t-transparent" />
      </div>
    );
  }

  return (
    <div className="space-y-4">
      <div className="flex items-center justify-between">
        <h2 className="text-sm font-semibold text-foreground">
          {t("desktop.conflicts.title")}
          {hasIssues && (
            <span className="ml-2 inline-flex items-center rounded-full bg-red-100 dark:bg-red-900/40
                             px-2 py-0.5 text-xs font-medium text-red-700 dark:text-red-300">
              {conflicts.length + groups.length}
            </span>
          )}
        </h2>
        <Button variant="outline" size="sm" onClick={load} className="gap-1 text-muted-foreground">
          <RefreshCw className="h-3.5 w-3.5" />
          {t("desktop.common.refresh")}
        </Button>
      </div>

      {error && (
        <p className="rounded-lg bg-red-50 dark:bg-red-950/40 px-3 py-2 text-xs text-red-700 dark:text-red-300">{error}</p>
      )}

      {conflicts.length > 0 && (
        <section className="space-y-2">
          <p className="text-xs font-medium text-muted-foreground uppercase tracking-wide">
            {t("desktop.conflicts.sections.conflicts")}
          </p>
          <ul className="space-y-2">
            {conflicts.map((f) => {
              const key = `${f.sync_root_id}:${f.path}`;
              return (
                <li
                  key={key}
                  className="rounded-xl border border-yellow-200 dark:border-yellow-900 bg-yellow-50 dark:bg-yellow-950/40 p-3"
                >
                  <div className="flex items-start gap-3">
                    <FileWarning className="mt-0.5 h-5 w-5 shrink-0 text-yellow-600 dark:text-yellow-400" />
                    <div className="min-w-0 flex-1">
                      <p className="truncate text-sm font-medium text-foreground">
                        {f.path}
                      </p>
                      <p className="text-xs text-muted-foreground">
                        {t("desktop.conflicts.folder")}:{" "}
                        <span className="font-medium text-foreground">
                          {rootName(f.sync_root_id)}
                        </span>
                      </p>
                      <p className="mt-1 text-xs text-yellow-700 dark:text-yellow-300">
                        <Trans
                          i18nKey="desktop.conflicts.copySaved"
                          components={[<code className="rounded-sm bg-yellow-100 dark:bg-yellow-900/40 px-1" />]}
                        />
                      </p>
                    </div>
                    <button
                      onClick={() => openResolve(f)}
                      title={t("desktop.conflicts.markResolved")}
                      className="shrink-0 flex items-center gap-1 rounded-lg
                                 border border-green-300 dark:border-green-800 bg-card px-2 py-1.5
                                 text-xs text-green-700 dark:text-green-300 hover:bg-green-50 dark:hover:bg-green-950/40
                                 disabled:opacity-50"
                    >
                      <CheckCheck className="h-3.5 w-3.5" />
                      {t("desktop.conflicts.resolved")}
                    </button>
                  </div>
                </li>
              );
            })}
          </ul>
        </section>
      )}

      {failures.length > 0 && (
        <section className="space-y-2">
          <p className="text-xs font-medium text-muted-foreground uppercase tracking-wide">
            {t("desktop.conflicts.sections.failures")}
          </p>
          <ul className="space-y-2">
            {failures.map((f) => {
              const key = `${f.kind}:${f.root_id}:${f.path}`;
              const isRetrying = retrying === key;
              return (
                <li
                  key={key}
                  className="rounded-xl border border-red-200 dark:border-red-900 bg-red-50 dark:bg-red-950/40 p-3"
                >
                  <div className="flex items-start gap-3">
                    <AlertOctagon className="mt-0.5 h-5 w-5 shrink-0 text-red-600 dark:text-red-400" />
                    <div className="min-w-0 flex-1">
                      <p className="truncate text-sm font-medium text-foreground">
                        {f.path}
                      </p>
                      <p className="text-xs text-muted-foreground">
                        {t("desktop.conflicts.folder")}:{" "}
                        <span className="font-medium text-foreground">
                          {rootName(f.root_id)}
                        </span>
                        {" · "}{t("desktop.conflicts.kind")}:{" "}
                        <span className="font-medium text-foreground">{f.kind}</span>
                        {" · "}{t("desktop.conflicts.attempts")}:{" "}
                        <span className="font-medium text-foreground">{f.attempt_count}</span>
                        {" · "}{t("desktop.conflicts.nextRetry")}:{" "}
                        <span className="font-medium text-foreground">{formatNextRetry(f.next_retry_at)}</span>
                      </p>
                      <p className="mt-1 wrap-break-word text-xs text-red-700 dark:text-red-300">
                        {f.last_error}
                      </p>
                    </div>
                    <button
                      onClick={() => handleRetry(f)}
                      disabled={isRetrying}
                      title={t("desktop.conflicts.retryNow")}
                      className="shrink-0 flex items-center gap-1 rounded-lg
                                 border border-red-300 dark:border-red-800 bg-card px-2 py-1.5
                                 text-xs text-red-700 dark:text-red-300 hover:bg-red-50 dark:hover:bg-red-950/40
                                 disabled:opacity-50"
                    >
                      {isRetrying
                        ? <div className="h-3.5 w-3.5 animate-spin rounded-full border-2
                                          border-red-500 border-t-transparent" />
                        : <RefreshCw className="h-3.5 w-3.5" />}
                      {t("desktop.common.retry")}
                    </button>
                  </div>
                </li>
              );
            })}
          </ul>
        </section>
      )}

      {(pathWarnings.length > 0 || lpNote || lpError) && (
        <section className="space-y-2">
          <p className="text-xs font-medium text-muted-foreground uppercase tracking-wide">
            {t("desktop.conflicts.sections.warnings")}
          </p>
          {lpNote === "enabled" && (
            <p className="rounded-lg bg-green-50 dark:bg-green-950/40 px-3 py-2 text-xs text-green-700 dark:text-green-300">
              {t("desktop.conflicts.longPaths.enabled")}
            </p>
          )}
          {lpNote === "cancelled" && (
            <p className="rounded-lg bg-muted/40 px-3 py-2 text-xs text-muted-foreground">
              {t("desktop.conflicts.longPaths.cancelled")}
            </p>
          )}
          {lpError && (
            <p className="rounded-lg bg-red-50 dark:bg-red-950/40 px-3 py-2 text-xs text-red-700 dark:text-red-300">{lpError}</p>
          )}
          <ul className="space-y-2">
            {groups.map((g) => (
              <WarningGroupCard
                key={g.code}
                group={g}
                rootName={rootName}
                onDismissOne={dismissPathWarning}
                onDismissAll={() => dismissPathWarningsByCode(g.code)}
              >
                {g.code === "path_too_long" && longPaths?.supported && !longPaths.enabled && (
                  <LongPathsActions busy={lpBusy} onEnable={handleEnableLongPaths} />
                )}
              </WarningGroupCard>
            ))}
          </ul>
        </section>
      )}

      {!hasIssues && (
        <div className="flex flex-col items-center gap-3 rounded-xl border-2 border-dashed
                        border-border py-12 text-center">
          <CheckCircle className="h-10 w-10 text-green-400" />
          <p className="text-sm font-medium text-muted-foreground">{t("desktop.conflicts.allClearTitle")}</p>
          <p className="text-xs text-muted-foreground/70">{t("desktop.conflicts.allClearSubtitle")}</p>
        </div>
      )}

      <div className="rounded-lg bg-muted/40 p-3 text-xs text-muted-foreground space-y-1">
        <p>
          <AlertTriangle className="mr-1 inline h-3.5 w-3.5 text-yellow-500" />
          <strong>{t("desktop.conflicts.info.conflictTitle")}</strong>
          <Trans
            i18nKey="desktop.conflicts.info.conflictBody"
            components={[<code className="rounded-sm bg-muted px-1" />]}
          />
        </p>
        <p>
          <TriangleAlert className="mr-1 inline h-3.5 w-3.5 text-orange-400" />
          <strong>{t("desktop.conflicts.info.warningTitle")}</strong>
          {t("desktop.conflicts.info.warningBody")}
        </p>
      </div>

      <ConflictResolveDialog
        target={resolveTarget}
        onClose={() => setResolveTarget(null)}
        onResolved={load}
      />
    </div>
  );
}

const MAX_VISIBLE_ROWS = 100;
const AUTO_EXPAND_LIMIT = 3;
const PS_COMMAND =
  'New-ItemProperty -Path "HKLM:\\SYSTEM\\CurrentControlSet\\Control\\FileSystem" -Name LongPathsEnabled -Value 1 -PropertyType DWORD -Force';

// One card per warning code; the per-file list is collapsible.
function WarningGroupCard({
  group, rootName, onDismissOne, onDismissAll, children,
}: {
  group: PathWarningGroup;
  rootName: (id: string) => string;
  onDismissOne: (path: string) => void;
  onDismissAll: () => void;
  children?: ReactNode;
}) {
  const { t } = useTranslation();
  const { code, items } = group;
  const [expanded, setExpanded] = useState(items.length <= AUTO_EXPAND_LIMIT);
  const visible = items.slice(0, MAX_VISIBLE_ROWS);
  const hidden = items.length - visible.length;

  const headlineKey =
    code === "path_too_long" ? "desktop.conflicts.group.pathTooLong"
    : code === "invalid_chars" ? "desktop.conflicts.group.invalidChars"
    : code === "case_collision" ? "desktop.conflicts.group.caseCollision"
    : "desktop.conflicts.group.unknown";
  const description =
    code === "path_too_long" ? t("desktop.conflicts.warn.pathTooLong", items[0]?.params)
    : code === "invalid_chars" ? t("desktop.conflicts.warn.invalidChars")
    : code === "case_collision" ? t("desktop.conflicts.warn.caseCollision")
    : "";
  const blocking = items.some((w) => w.blocking);

  return (
    <li className="rounded-xl border border-orange-200 dark:border-orange-900 bg-orange-50 dark:bg-orange-950/40 p-3">
      <div className="flex items-start gap-3">
        <TriangleAlert className="mt-0.5 h-5 w-5 shrink-0 text-orange-500" />
        <div className="min-w-0 flex-1">
          <p className="text-sm font-medium text-foreground">
            {t(headlineKey, { count: items.length, code })}
          </p>
          {description && (
            <p className="mt-0.5 text-xs text-orange-700 dark:text-orange-300">{description}</p>
          )}
          <p className="mt-1 text-xs text-muted-foreground">
            {blocking
              ? t("desktop.conflicts.warningSkipped", { count: items.length })
              : t("desktop.conflicts.warningSyncedAnyway", { count: items.length })}
          </p>

          {children}

          <div className="mt-2 flex flex-wrap items-center gap-3 text-xs">
            <button
              type="button"
              onClick={() => setExpanded((v) => !v)}
              aria-expanded={expanded}
              className="inline-flex items-center gap-1 text-muted-foreground hover:text-foreground"
            >
              {expanded ? <ChevronDown className="h-3.5 w-3.5" /> : <ChevronRight className="h-3.5 w-3.5" />}
              {expanded ? t("desktop.conflicts.group.hideFiles") : t("desktop.conflicts.group.showFiles")}
            </button>
            <button
              type="button"
              onClick={onDismissAll}
              className="text-muted-foreground hover:text-foreground"
            >
              {t("desktop.conflicts.group.dismissAll")}
            </button>
          </div>

          {expanded && (
            <ul className="mt-2 space-y-1">
              {visible.map((w) => (
                <li key={w.path} className="flex items-start gap-2 rounded-lg bg-card/60 px-2 py-1">
                  <div className="min-w-0 flex-1">
                    <p className="truncate text-xs font-medium text-foreground" title={w.path}>{w.path}</p>
                    <p className="text-xs text-muted-foreground">
                      {t("desktop.conflicts.folder")}:{" "}
                      <span className="font-medium text-foreground">{rootName(w.root_id)}</span>
                      {w.code === "path_too_long" && typeof w.params?.len === "number" && (
                        <>{" · "}{t("desktop.conflicts.group.pathLength", { len: w.params.len })}</>
                      )}
                    </p>
                  </div>
                  <button
                    onClick={() => onDismissOne(w.path)}
                    title={t("desktop.conflicts.warningDismiss")}
                    className="shrink-0 rounded-sm p-1 text-muted-foreground/70 hover:bg-orange-100 dark:hover:bg-orange-900/40
                               hover:text-foreground"
                  >
                    <X className="h-3.5 w-3.5" />
                  </button>
                </li>
              ))}
              {hidden > 0 && (
                <li className="px-2 text-xs text-muted-foreground">
                  {t("desktop.conflicts.group.moreFiles", { count: hidden })}
                </li>
              )}
            </ul>
          )}
        </div>
      </div>
    </li>
  );
}

// Enable-button plus manual instructions, shown inside the path_too_long group.
function LongPathsActions({ busy, onEnable }: { busy: boolean; onEnable: () => void }) {
  const { t } = useTranslation();
  const [manualOpen, setManualOpen] = useState(false);
  return (
    <div className="mt-2 space-y-2">
      <div className="flex flex-wrap items-center gap-2">
        <Button size="sm" onClick={onEnable} disabled={busy} className="gap-1">
          {busy ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <ShieldCheck className="h-3.5 w-3.5" />}
          {t("desktop.conflicts.longPaths.enable")}
        </Button>
        <span className="text-xs text-muted-foreground">{t("desktop.conflicts.longPaths.adminNote")}</span>
      </div>
      <div className="text-xs text-muted-foreground">
        {/* Same chevron toggle as the file list below, not the native <details> marker. */}
        <button
          type="button"
          onClick={() => setManualOpen((v) => !v)}
          aria-expanded={manualOpen}
          className="inline-flex items-center gap-1 text-muted-foreground hover:text-foreground"
        >
          {manualOpen ? <ChevronDown className="h-3.5 w-3.5" /> : <ChevronRight className="h-3.5 w-3.5" />}
          {t("desktop.conflicts.longPaths.manualTitle")}
        </button>
        {manualOpen && (
        <div className="mt-1 space-y-2 pl-4.5">
          <div>
            <p className="font-medium text-foreground">{t("desktop.conflicts.longPaths.manualGpoTitle")}</p>
            <p>{t("desktop.conflicts.longPaths.manualGpoSteps")}</p>
          </div>
          <div>
            <p className="font-medium text-foreground">{t("desktop.conflicts.longPaths.manualPsTitle")}</p>
            <code className="block wrap-break-word rounded-sm bg-muted px-1 py-0.5">{PS_COMMAND}</code>
          </div>
          <p>{t("desktop.conflicts.longPaths.manualRestart")}</p>
        </div>
        )}
      </div>
    </div>
  );
}
