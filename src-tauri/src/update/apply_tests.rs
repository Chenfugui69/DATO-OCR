use super::*;

const UNSAVED_EDITOR: &str = "编辑图片窗口还开着，没保存的拼图和标注会丢";
const UNSAVED_PINS: &str = "屏幕上的贴图会消失";

#[test]
fn user_is_asked_again_about_new_losses() {
    let unsaved = |items: &[&'static str]| Some(UpdateBlock::Unsaved(items.to_vec()));
    assert_eq!(still_blocked(None, &[]), None);
    // 没点头的挡住，点过头的放行
    assert_eq!(still_blocked(unsaved(&[UNSAVED_PINS]), &[]), unsaved(&[UNSAVED_PINS]));
    assert_eq!(still_blocked(unsaved(&[UNSAVED_PINS]), &[UNSAVED_PINS, UNSAVED_EDITOR]), None);
    // 解包那一两秒里又打开了编辑窗口：得重新问
    let more = unsaved(&[UNSAVED_EDITOR, UNSAVED_PINS]);
    assert_eq!(still_blocked(more.clone(), &[UNSAVED_PINS]), more);
    // 正在干的活，点过头也不行
    let busy = Some(UpdateBlock::Busy("正在录屏"));
    assert_eq!(still_blocked(busy.clone(), &[UNSAVED_PINS]), busy);
}

#[test]
fn dir_sequence() {
    let p = Path::new("/Volumes/x/target/release/bundle/macos/DATO OCR.app");
    assert!(has_dirs(p, &["bundle", "macos"]));
    assert!(has_dirs(p, &["target", "release"]));
    assert!(!has_dirs(p, &["target", "bundle"]));
    assert!(!has_dirs(Path::new("/a"), &["a", "b", "c"]));
}

#[tokio::test]
async fn wait_until_gives_up() {
    assert!(wait_until(Duration::ZERO, || true).await);
    assert!(!wait_until(Duration::from_millis(1), || false).await);
}

#[cfg(target_os = "macos")]
mod macos {
    use std::os::unix::fs::PermissionsExt;

    use super::super::super::tests::{scratch, TEST_PUBKEY};
    use super::super::*;

    const ID: &str = "com.datocor.app";
    const VERSION: &str = "9.9.9";
    /// 真的打包、真的本机签名过的一个空壳 .app（签名参数和 `scripts/mac-sign.mjs` 一样），再用测试钥匙签名
    const PACKAGE: &[u8] = include_bytes!("testdata/DATO-OCR_9.9.9_macos-arm64.app.tar.gz");
    const SIGNATURE: &str = include_str!("testdata/DATO-OCR_9.9.9_macos-arm64.app.tar.gz.sig");

    fn fake_app(dir: &Path, marker: &str) -> PathBuf {
        let app = dir.join("DATO OCR.app");
        std::fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
        std::fs::write(app.join("Contents/MacOS/chenocr"), marker).unwrap();
        app
    }

    fn names(dir: &Path) -> Vec<String> {
        std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .collect()
    }

    #[test]
    fn mac_bundle_of_exe() {
        let b = mac::bundle_of(Path::new("/Applications/DATO OCR.app/Contents/MacOS/chenocr")).unwrap();
        assert_eq!(b, Path::new("/Applications/DATO OCR.app"));
        // 开发版不在 .app 里
        assert!(mac::bundle_of(Path::new("/x/target/debug/chenocr")).is_err());
        let err = mac::bundle_of(Path::new(
            "/private/var/folders/x/AppTranslocation/ABC/d/DATO OCR.app/Contents/MacOS/chenocr",
        ))
        .unwrap_err();
        assert!(err.to_string().contains("应用程序"), "{err}");
    }

    /// 能不能自己换：看程序在哪
    #[test]
    fn install_mode_by_location() {
        let mode = |p: &str| install_mode(Path::new(p)).map_err(|e| e.to_string());
        assert!(mode("/x/target/debug/chenocr").unwrap_err().contains("开发版"));
        assert!(mode("/Volumes/B/target/release/bundle/macos/DATO OCR.app/Contents/MacOS/chenocr")
            .unwrap_err()
            .contains("本机编译的测试版"));
        assert!(mode("/private/var/x/AppTranslocation/A/d/DATO OCR.app/Contents/MacOS/chenocr")
            .unwrap_err()
            .contains("应用程序"));

        // 装在外接盘的 Applications 里也算正常：只看写不写得进去
        let root = scratch("mode");
        let apps = root.join("Applications");
        let exe = fake_app(&apps, "x").join("Contents/MacOS/chenocr");
        assert!(install_mode(&exe).is_ok());
        std::fs::set_permissions(&apps, std::fs::Permissions::from_mode(0o555)).unwrap();
        let blocked = install_mode(&exe);
        std::fs::set_permissions(&apps, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(blocked.unwrap_err().to_string().contains("拖进"));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 打包 → 解开 → 换掉旧的：内容换成新的，旁边不留临时文件夹
    #[test]
    fn mac_extract_and_replace() {
        let root = scratch("replace");
        let installed = fake_app(&root.join("Applications"), "old");
        let src = root.join("src");
        fake_app(&src, "new");
        let archive = root.join("DATO-OCR_9.9.9_macos-arm64.app.tar.gz");
        let ok = std::process::Command::new("/usr/bin/tar")
            .env("COPYFILE_DISABLE", "1")
            .arg("-czf")
            .arg(&archive)
            .arg("-C")
            .arg(&src)
            .arg("DATO OCR.app")
            .status()
            .unwrap();
        assert!(ok.success());

        let work = root.join("work");
        std::fs::create_dir_all(&work).unwrap();
        let new_app = mac::extract(&archive, &work).unwrap();
        let staged = mac::stage(&installed, &new_app).unwrap();
        let read = || std::fs::read_to_string(installed.join("Contents/MacOS/chenocr")).unwrap();
        assert_eq!(read(), "old", "准备好了还没动手，用着的不能变");
        mac::swap(&installed, &staged).unwrap();
        assert_eq!(read(), "new");
        assert_eq!(names(&root.join("Applications")), vec!["DATO OCR.app"]);

        // 包里不是正好一个 .app 的不认
        let empty = root.join("empty");
        std::fs::create_dir_all(empty.join("x")).unwrap();
        let bad = root.join("bad.tar.gz");
        std::process::Command::new("/usr/bin/tar")
            .arg("-czf")
            .arg(&bad)
            .arg("-C")
            .arg(&empty)
            .arg("x")
            .status()
            .unwrap();
        let work2 = root.join("work2");
        std::fs::create_dir_all(&work2).unwrap();
        assert!(mac::extract(&bad, &work2).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 文件夹没有写权限时不动原来的应用，报一个能看懂的错
    #[test]
    fn mac_replace_without_permission_keeps_old() {
        let root = scratch("perm");
        let apps = root.join("Applications");
        let installed = apps.join("DATO OCR.app");
        std::fs::create_dir_all(&installed).unwrap();
        let new_app = root.join("new/DATO OCR.app");
        std::fs::create_dir_all(&new_app).unwrap();
        std::fs::set_permissions(&apps, std::fs::Permissions::from_mode(0o555)).unwrap();
        let err = mac::stage(&installed, &new_app).unwrap_err();
        std::fs::set_permissions(&apps, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(err.to_string().contains("没有权限"), "{err}");
        assert!(installed.exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 换到一半失败：原来的要放回去
    #[test]
    fn failed_swap_puts_the_old_one_back() {
        let root = scratch("swapfail");
        let installed = fake_app(&root, "old");
        let missing = root.join(".没有这个");
        assert!(mac::swap(&installed, &missing).is_err());
        let text = std::fs::read_to_string(installed.join("Contents/MacOS/chenocr")).unwrap();
        assert_eq!(text, "old");
        assert_eq!(names(&root), vec!["DATO OCR.app"]);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 整条走一遍，除了退出和重开：验签 → 解包 → 核对 → 放到旁边 → 换。中途停下来的话什么都不留
    #[test]
    fn whole_package_goes_in() {
        let root = scratch("whole");
        let apps = root.join("Applications");
        let installed = fake_app(&apps, "old");
        let cache = root.join("cache");
        std::fs::create_dir_all(&cache).unwrap();
        let file = cache.join(download::package_name(VERSION));
        std::fs::write(&file, PACKAGE).unwrap();
        super::super::super::verify(&file, TEST_PUBKEY, SIGNATURE, VERSION).unwrap();

        // 动手前发现用户又在录屏：收干净
        let prepared = prepare_at(installed.clone(), &file, VERSION, ID).unwrap();
        assert_eq!(names(&apps).len(), 2);
        prepared.abort();
        assert_eq!(names(&apps), vec!["DATO OCR.app"]);
        let read = || std::fs::read(installed.join("Contents/MacOS/chenocr")).unwrap();
        assert_eq!(read(), b"old");

        let prepared = prepare_at(installed.clone(), &file, VERSION, ID).unwrap();
        mac::swap(&prepared.target, &prepared.staged).unwrap();
        assert_ne!(read(), b"old");
        // 换进去的那个签名完整、身份没变
        mac::check_bundle(&installed, ID, VERSION).unwrap();
        assert_eq!(names(&apps), vec!["DATO OCR.app"]);
        assert_eq!(names(&cache).len(), 1, "解包用的文件夹收走了");

        // 别的应用、别的版本不要
        assert!(prepare_at(installed.clone(), &file, VERSION, "com.other").is_err());
        assert!(prepare_at(installed.clone(), &file, "9.9.8", ID).is_err());
        assert_eq!(names(&apps), vec!["DATO OCR.app"]);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 发版时忘了固定签名身份的包：换过去系统授权会全丢，不能装
    #[test]
    fn package_without_a_pinned_identity_is_refused() {
        let root = scratch("identity");
        let archive = root.join("a.tar.gz");
        std::fs::write(&archive, PACKAGE).unwrap();
        let app = mac::extract(&archive, &root).unwrap();
        mac::check_bundle(&app, ID, VERSION).unwrap();
        let ok = std::process::Command::new("/usr/bin/codesign")
            .args(["--force", "--deep", "--sign", "-", "--identifier", ID])
            .arg(&app)
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(ok.success());
        let err = mac::check_bundle(&app, ID, VERSION).unwrap_err();
        assert!(err.to_string().contains("系统授权"), "{err}");
        // 内容动过的更不行
        std::fs::write(app.join("Contents/MacOS/chenocr"), "x").unwrap();
        assert!(mac::check_bundle(&app, ID, VERSION).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }
}
