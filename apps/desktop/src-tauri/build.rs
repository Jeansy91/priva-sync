fn main() {
    // Custom manifest = tauri-build's default (Common-Controls v6) plus
    // longPathAware, so the exe may use paths beyond MAX_PATH when the OS
    // "LongPathsEnabled" policy is on.
    let windows = tauri_build::WindowsAttributes::new()
        .app_manifest(include_str!("windows-app-manifest.xml"));
    tauri_build::try_build(tauri_build::Attributes::new().windows_attributes(windows))
        .expect("failed to run tauri-build");
}
