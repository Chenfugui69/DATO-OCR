#[path = "src/brand_ids.rs"]
mod brand_ids;

fn main() {
    // macOS 在 exFAT / FAT / 网络盘上会给带扩展属性的文件生成 `._名字` 伴生文件。
    // tauri-build 把 capabilities/ 下的每个文件都当权限配置解析，读到它们就报
    // "stream did not contain valid UTF-8"；前端产物目录里的也会被原样打进程序。构建前清掉。
    #[cfg(target_os = "macos")]
    for dir in ["capabilities", "../dist"] {
        remove_apple_double(std::path::Path::new(dir));
    }
    let windows = tauri_build::WindowsAttributes::new().append_rc_content(icon_resources());
    let attributes = tauri_build::Attributes::new().windows_attributes(windows);
    if let Err(error) = tauri_build::try_build(attributes) {
        println!("{error:#}");
        std::process::exit(1);
    }
}

/// 几款配色的软件图标放进 exe 的资源里，运行时按资源号取（见 `platform/windows/brand_icon.rs`）。
/// 只有给 Windows 编译时用得上，别的平台 tauri-build 不看这一段
fn icon_resources() -> String {
    let root = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default();
    let dir = std::path::Path::new(&root).join("icons");
    println!("cargo:rerun-if-changed=src/brand_ids.rs");
    let mut resources = String::new();
    for (folder, suffix, first) in [
        ("variants", "", brand_ids::FIRST_RESOURCE),
        ("taskbar", "-light", brand_ids::TRAY_LIGHT),
        ("taskbar", "-dark", brand_ids::TRAY_DARK),
        ("taskbar", "-window", brand_ids::WINDOW_RESOURCE),
    ] {
        for (id, number) in brand_ids::VARIANTS.iter().zip(first..) {
            let file = dir.join(folder).join(format!("{id}{suffix}.ico"));
            println!("cargo:rerun-if-changed={}", file.display());
            // RC 文件的字符串里反斜杠要写两遍
            let path = file.display().to_string().replace('\\', "\\\\");
            resources.push_str(&format!("{number} ICON \"{path}\"\n"));
        }
    }
    resources
}

#[cfg(target_os = "macos")]
fn remove_apple_double(dir: &std::path::Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            remove_apple_double(&path);
        } else if entry.file_name().to_string_lossy().starts_with("._") {
            let _ = std::fs::remove_file(&path);
        }
    }
}
