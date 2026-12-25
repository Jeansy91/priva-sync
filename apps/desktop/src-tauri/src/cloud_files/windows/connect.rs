//! CF callback registration plus the FETCH_DATA / CANCEL handlers.
//! `connect` returns a [`Connection`] whose Drop tears the registration
//! down again so the lifetime of the provider matches the watcher loop.

use std::ffi::c_void;
use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result};
use tracing::{error, info, warn};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    NTSTATUS, STATUS_CLOUD_FILE_NETWORK_UNAVAILABLE, STATUS_CLOUD_FILE_NOT_IN_SYNC,
    STATUS_CLOUD_FILE_UNSUCCESSFUL, STATUS_SUCCESS,
};
use windows::Win32::Storage::CloudFilters::{
    CfConnectSyncRoot, CfExecute, CfUpdateSyncProviderStatus,
    CF_CALLBACK_REGISTRATION,
    CF_CALLBACK_TYPE_CANCEL_FETCH_DATA,
    CF_CALLBACK_TYPE_FETCH_DATA, CF_CALLBACK_TYPE_NONE,
    CF_CONNECT_FLAG_REQUIRE_FULL_FILE_PATH, CF_CONNECTION_KEY,
    CF_OPERATION_INFO, CF_OPERATION_PARAMETERS,
    CF_OPERATION_TYPE_TRANSFER_DATA,
    CF_OPERATION_TRANSFER_DATA_FLAG_NONE,
    CF_PROVIDER_STATUS_IDLE,
};

use super::{Connection, HydrationCtx, to_hstring};
use crate::cloud_files;

pub fn connect(local_path: &Path, ctx: Arc<HydrationCtx>) -> Result<Connection> {
    let path_w  = to_hstring(local_path)?;
    let ctx_ptr = Arc::as_ptr(&ctx) as *const c_void;

    let callbacks: [CF_CALLBACK_REGISTRATION; 3] = [
        CF_CALLBACK_REGISTRATION {
            Type:     CF_CALLBACK_TYPE_FETCH_DATA,
            Callback: Some(fetch_data_callback),
        },
        CF_CALLBACK_REGISTRATION {
            Type:     CF_CALLBACK_TYPE_CANCEL_FETCH_DATA,
            Callback: Some(cancel_fetch_callback),
        },
        CF_CALLBACK_REGISTRATION {
            Type:     CF_CALLBACK_TYPE_NONE,
            Callback: None,
        },
    ];

    let key = unsafe {
        CfConnectSyncRoot(
            PCWSTR(path_w.as_ptr()),
            callbacks.as_ptr(),
            Some(ctx_ptr),
            // Without it `NormalizedPath` is NULL in the callbacks.
            CF_CONNECT_FLAG_REQUIRE_FULL_FILE_PATH,
        )
        .context("CfConnectSyncRoot")?
    };

    // Switch the provider to IDLE — without this Explorer treats the sync
    // root as connected-but-not-active, suppresses the cloud-folder icon on
    // the root, and leaves the Status column blank for the root entry.
    if let Err(e) = unsafe { CfUpdateSyncProviderStatus(key, CF_PROVIDER_STATUS_IDLE) } {
        warn!("CfUpdateSyncProviderStatus(IDLE) failed for '{}': {e}", local_path.display());
    }

    // NB: the sync-root directory itself is marked in-sync at the end of a
    // settled sync cycle (see SyncEngine::mark_root_in_sync), not here: the
    // CF filter clears a directory's in-sync bit on every descendant change,
    // so a mark set at connect time is wiped by the placeholder-init and
    // transfer passes that follow.

    info!("connected cloud callbacks: {}", local_path.display());
    Ok(Connection::__new(key, ctx))
}

/// `None` for a NULL pointer, which reading would be an access violation.
unsafe fn wide_string(p: PCWSTR) -> Option<String> {
    if p.is_null() { None } else { p.to_string().ok() }
}

// ─── FETCH_DATA callback ──────────────────────────────────────────────────────

unsafe extern "system" fn fetch_data_callback(
    info:   *const windows::Win32::Storage::CloudFilters::CF_CALLBACK_INFO,
    params: *const windows::Win32::Storage::CloudFilters::CF_CALLBACK_PARAMETERS,
) {
    let info   = &*info;
    let params = &*params;

    let ctx = &*(info.CallbackContext as *const HydrationCtx);

    // File identity bytes hold the server-relative path we stored at
    // placeholder creation time. Left empty without them, then the location
    // of the file has to do.
    let blob = if info.FileIdentityLength > 0 && !info.FileIdentity.is_null() {
        std::str::from_utf8(std::slice::from_raw_parts(
            info.FileIdentity as *const u8,
            info.FileIdentityLength as usize,
        ))
        .unwrap_or("")
        .to_string()
    } else {
        String::new()
    };

    let required_offset = params.Anonymous.FetchData.RequiredFileOffset;
    let required_length = params.Anonymous.FetchData.RequiredLength;
    let connection_key  = info.ConnectionKey;
    let transfer_key    = info.TransferKey;
    let request_key     = info.RequestKey;

    // Read the placeholder's row before the transfer, not after: this takes
    // the SQLite mutex, and doing it afterwards would queue it behind whatever
    // else the process is transferring. A renamed placeholder may still store
    // its old path (ADR-0101).
    // Volume-relative, without a drive letter.
    let on_disk = wide_string(info.NormalizedPath).unwrap_or_default();
    let target = crate::sync::hydration_target(
        &ctx.db, &ctx.server_root_id, &blob, &on_disk, info.FileId,
    );
    let Some((server_path, placeholder_version)) = target else {
        warn!("hydration of '{blob}' at '{on_disk}' refused: no unambiguous server path");
        // A later read succeeds.
        fail_transfer(connection_key, transfer_key, request_key,
                      required_offset, required_length, STATUS_CLOUD_FILE_NOT_IN_SYNC);
        return;
    };

    // Ask for the window Explorer touched, not the whole file. Downloading the
    // whole file per FETCH_DATA meant a sequential read of a large file pulled
    // it across the wire once per window.
    //
    // Safe to block_on here because Windows thread-pool threads are not Tokio
    // executor threads.
    let result = ctx.rt.block_on(async {
        let range = Some((required_offset.max(0) as u64, required_length.max(0) as u64));
        let stream = ctx.api
            .call_client(|c| {
                let server_path = &server_path;
                async move {
                    c.read().await
                        .download_stream(&ctx.server_root_id, server_path, ctx.is_mount, range)
                        .await
                }
            })
            .await?;
        let is_partial     = stream.is_partial;
        let server_version = stream.server_version;
        // Bounded by the requested window, so this stays in memory: it has to,
        // CfExecute takes a slice.
        let data = stream.collect().await?;
        anyhow::Ok((data, is_partial, server_version))
    });

    match result {
        Ok((data, is_partial, server_version)) => {
            // A move recorded meanwhile may have put another file at the path
            // asked for.
            let again = crate::sync::hydration_target(
                &ctx.db, &ctx.server_root_id, &blob, &on_disk, info.FileId,
            );
            let moved = again.is_none_or(|(path, _)| path != server_path);
            let healed = !moved
                && !cloud_files::hydration_version_matches(placeholder_version, server_version)
                && server_version.is_some_and(|v| heal_by_stat(ctx, &server_path, v));
            if moved || !healed && !cloud_files::hydration_version_matches(placeholder_version, server_version) {
                warn!(
                    "hydration of '{server_path}' aborted: placeholder is version {placeholder_version:?}, server answered {server_version:?}"
                );
                // Windows fails the read; the next reconcile cycle refreshes
                // the placeholder and a retry then hydrates from one
                // consistent version.
                fail_transfer(connection_key, transfer_key, request_key,
                              required_offset, required_length, STATUS_CLOUD_FILE_NOT_IN_SYNC);
                return;
            }

            let window = cloud_files::hydration_window(
                &data, is_partial, required_offset, required_length,
            );
            // Nothing to hand over is a failure too: Windows rejects an empty
            // success and keeps the read waiting.
            if window.is_empty() && required_length > 0 {
                warn!("hydration of '{server_path}' got no data for offset {required_offset}");
                fail_transfer(connection_key, transfer_key, request_key,
                              required_offset, required_length, STATUS_CLOUD_FILE_UNSUCCESSFUL);
                return;
            }
            do_transfer(connection_key, transfer_key, request_key,
                        required_offset, window, STATUS_SUCCESS);

            // Deliberately no DB write here. The placeholder's row already
            // carries the server's hash and version from the moment it was
            // created (see `SyncEngine::apply_server_file_entry`), so there is
            // nothing to learn from a window — and the write that used to
            // happen here was unconditional, which reset an open `conflict`
            // row to `synced` and orphaned its `.conflict.` copy.
        }
        Err(e) => {
            error!("hydration failed for '{server_path}': {e}");
            fail_transfer(connection_key, transfer_key, request_key,
                          required_offset, required_length, STATUS_CLOUD_FILE_NETWORK_UNAVAILABLE);
        }
    }
}

/// The server is at `version`: when it still is the file and content the row
/// knows, the row takes the version over and the read goes on.
fn heal_by_stat(ctx: &HydrationCtx, server_path: &str, version: i64) -> bool {
    let paths = [server_path.to_string()];
    let stats = ctx.rt.block_on(ctx.api.call_client(|c| {
        let paths = &paths;
        async move { c.read().await.stat_files(&ctx.server_root_id, ctx.is_mount, paths).await }
    }));
    stats.ok().is_some_and(|stats| {
        stats.iter().any(|s| {
            s.path == server_path
                && s.server_version == version
                && crate::sync::heal_version(&ctx.db, &ctx.server_root_id, server_path, s)
        })
    })
}

unsafe extern "system" fn cancel_fetch_callback(
    _info:   *const windows::Win32::Storage::CloudFilters::CF_CALLBACK_INFO,
    _params: *const windows::Win32::Storage::CloudFilters::CF_CALLBACK_PARAMETERS,
) {}

// ─── CfExecute helper ─────────────────────────────────────────────────────────

fn do_transfer(
    connection_key: CF_CONNECTION_KEY,
    transfer_key:   i64,
    request_key:    i64,
    offset:         i64,
    data:           &[u8],
    status:         NTSTATUS,
) {
    execute_transfer(connection_key, transfer_key, request_key,
                     data.as_ptr() as *const c_void, offset, data.len() as i64, status);
}

/// Fail the requested range. `offset` and `length` have to name it: a length of
/// 0 is rejected (0x8007017C), and Windows then waits out its own timeout.
fn fail_transfer(
    connection_key: CF_CONNECTION_KEY,
    transfer_key:   i64,
    request_key:    i64,
    offset:         i64,
    length:         i64,
    status:         NTSTATUS,
) {
    execute_transfer(connection_key, transfer_key, request_key,
                     std::ptr::null(), offset, length, status);
}

fn execute_transfer(
    connection_key: CF_CONNECTION_KEY,
    transfer_key:   i64,
    request_key:    i64,
    buffer:         *const c_void,
    offset:         i64,
    length:         i64,
    status:         NTSTATUS,
) {
    let op_info = CF_OPERATION_INFO {
        StructSize:        std::mem::size_of::<CF_OPERATION_INFO>() as u32,
        Type:              CF_OPERATION_TYPE_TRANSFER_DATA,
        ConnectionKey:     connection_key,
        TransferKey:       transfer_key,
        CorrelationVector: std::ptr::null(),
        SyncStatus:        std::ptr::null(),
        RequestKey:        request_key,
    };

    // Build the operation parameters using zeroed memory to handle any
    // padding or version differences safely.
    let mut op_params: CF_OPERATION_PARAMETERS = unsafe { std::mem::zeroed() };
    op_params.ParamSize = std::mem::size_of::<CF_OPERATION_PARAMETERS>() as u32;
    unsafe {
        let td = &mut op_params.Anonymous.TransferData;
        td.Flags            = CF_OPERATION_TRANSFER_DATA_FLAG_NONE;
        td.CompletionStatus = status;
        td.Offset           = offset;
        td.Buffer           = buffer;
        td.Length           = length;
    }

    unsafe {
        if let Err(e) = CfExecute(&op_info, &mut op_params) {
            warn!("CfExecute failed: {e}");
        }
    }
}
