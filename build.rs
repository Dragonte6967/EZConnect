fn main() {
    // GPUI already embeds a PerMonitorV2 manifest with Common Controls v6.
    let windows = tauri_build::WindowsAttributes::new_without_app_manifest();
    tauri_build::try_build(tauri_build::Attributes::new().windows_attributes(windows))
        .expect("无法生成应用资源");
}
