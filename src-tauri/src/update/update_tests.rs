use super::*;

/// 只在测试里用的钥匙（`tauri signer generate` 现生成的，私钥没留），和发版的钥匙没有关系
pub(super) const TEST_PUBKEY: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IDQ1MTBCRTUyMzM0RkE2REUKUldUZXBrOHpVcjRRUmRLZFlkY1cya0twRkNGcVFnWXY0bDZTVlA3aExmQmxYYzgrMytiWWdaWHgK";

pub(super) fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("dato-update-test-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn version_compare() {
    assert!(is_newer("0.3.0", "0.2.0"));
    assert!(is_newer("v1.0.0", "0.9.9"));
    assert!(is_newer("0.2.1", "0.2.0"));
    assert!(!is_newer("0.2.0", "0.2.0"));
    assert!(!is_newer("0.1.9", "0.2.0"));
    assert!(!is_newer("0.3.0-beta.1", "0.3.0"));
    assert!(!is_newer("garbage", "0.2.0"));
}

fn manifest(version: &str) -> Manifest {
    let json = format!(
        r#"{{
          "version": "{version}",
          "notes": "多端同步",
          "pub_date": "2026-10-06T00:00:00Z",
          "changes": {{ "added": ["多设备同步剪贴板"], "fixed": ["取色保存失败"] }},
          "platforms": {{ "windows-x86_64": {{ "signature": "c2ln", "url": "https://x/a.exe", "size": 123 }} }}
        }}"#
    );
    serde_json::from_str(&json).unwrap()
}

#[test]
fn manifest_parses_tauri_format_with_changes() {
    let m = manifest("0.3.0");
    assert_eq!(m.version, "0.3.0");
    assert_eq!(m.changes.added, vec!["多设备同步剪贴板"]);
    assert!(m.changes.improved.is_empty());
    assert_eq!(m.platforms["windows-x86_64"].size, Some(123));
}

#[test]
fn manifest_offers_only_newer_packages_for_this_platform() {
    let t = manifest("v0.4.0").newer("0.3.5", "windows-x86_64", "u").unwrap();
    assert_eq!((t.info.version.as_str(), t.info.size), ("0.4.0", Some(123)));
    assert_eq!((t.package.url.as_str(), t.source.as_str()), ("https://x/a.exe", "u"));
    // 清单本身没有签名，防降级先靠这里（后面还有签名里的文件名）
    assert!(manifest("0.3.5").newer("0.3.5", "windows-x86_64", "u").is_none());
    assert!(manifest("0.3.4").newer("0.3.5", "windows-x86_64", "u").is_none());
    // 这个平台的包还没传上去
    assert!(manifest("0.4.0").newer("0.3.5", "darwin-aarch64", "u").is_none());
}

#[test]
fn channel_order_and_fallback() {
    let cn = endpoints("cn");
    assert!(cn[0].contains("gitee.com"));
    assert!(cn[1].contains("github"));
    let global = endpoints("global");
    assert!(global[0].contains("github"));
    assert!(global[1].contains("gitee.com"));
}

/// 起一个本地服务器，几个地址各放一份清单（None = 404）
async fn serve_manifests(files: &[(&'static str, Option<String>)]) -> Vec<String> {
    let mut router = axum::Router::new();
    for (path, body) in files {
        if let Some(body) = body.clone() {
            router = router.route(path, axum::routing::get(move || async move { body }));
        }
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    files.iter().map(|(path, _)| format!("http://127.0.0.1:{port}{path}")).collect()
}

fn package_json(version: &str, url: &str) -> Option<String> {
    let key = platform_key();
    Some(format!(
        r#"{{ "version": "{version}", "platforms": {{ "{key}": {{ "signature": "c2ln", "url": "{url}" }} }} }}"#
    ))
}

/// 选的渠道读不到就读另一个，并记住是哪份清单说的
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn second_channel_takes_over() {
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let urls = serve_manifests(&[("/cn.json", None), ("/global.json", package_json("0.4.0", "https://g/a"))]).await;
    let (source, manifest) = first_manifest(&client, &urls).await.unwrap();
    assert_eq!((source, manifest.version.as_str()), (urls[1].clone(), "0.4.0"));

    // 两边都有：用先选的那个
    let urls = serve_manifests(&[("/a", package_json("0.4.1", "https://c/a")), ("/b", package_json("0.4.0", "https://g/a"))]).await;
    assert_eq!(first_manifest(&client, &urls).await.unwrap().1.version, "0.4.1");

    // 清单写坏了的也换一个；都不行就把原因都带回来
    let urls = serve_manifests(&[("/a", Some("<html>".into())), ("/b", None)]).await;
    let errors = first_manifest(&client, &urls).await.unwrap_err();
    assert_eq!(errors.len(), 2);
    assert!(check_error(&errors).contains("格式不对"));
}

/// 换地址下载时，另一个渠道的版本号要一样，地址不能是刚才下不动的那个
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_the_same_version_elsewhere_counts() {
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let urls = serve_manifests(&[
        ("/self", package_json("0.4.0", "https://self/x")),
        ("/older", package_json("0.3.9", "https://older/x")),
        ("/dup", package_json("0.4.0", "https://a/pkg")),
        ("/same", package_json("v0.4.0", "https://b/pkg")),
        ("/gone", None),
    ])
    .await;
    let target = Target {
        info: UpdateInfo {
            version: "0.4.0".into(),
            ..Default::default()
        },
        package: Platform {
            url: "https://a/pkg".into(),
            signature: String::new(),
            size: None,
        },
        source: urls[0].clone(),
    };
    let found = same_version_elsewhere(&client, &urls, &target).await;
    assert_eq!(found.iter().map(|p| p.url.as_str()).collect::<Vec<_>>(), ["https://b/pkg"]);
}

#[test]
fn check_error_prefers_the_useful_reason() {
    let missing = || AppError::Network("HTTP 404".into());
    let offline = || AppError::Network("无法连接服务器".into());
    assert!(check_error(&[missing(), offline()]).starts_with("连不上"));
    assert!(check_error(&[offline(), missing()]).starts_with("连不上"));
    assert!(check_error(&[missing(), missing()]).contains("还没有发布"));
    assert_eq!(check_error(&[missing(), AppError::msg("更新信息格式不对：x")]), "更新信息格式不对：x");
    assert!(!check_error(&[]).is_empty());
}

#[test]
fn signed_file_name_must_carry_version() {
    assert!(signed_for_version("timestamp:1791270708\tfile:DATO-COR_0.3.0_x64-setup.exe", "0.3.0"));
    assert!(!signed_for_version("timestamp:1791270708\tfile:DATO-COR_0.2.0_x64-setup.exe", "0.3.0"));
    assert!(!signed_for_version("timestamp:1791270708", "0.3.0"));
    assert!(signed_for_version("timestamp:1\tfile:DATO-OCR_0.3.4_macos-arm64.app.tar.gz", "0.3.4"));
}

/// 用发版私钥签过的一个小文件（文件名 `DATO-COR_9.9.9_x64-setup.exe`，品牌改名前签的；
/// 内容和文件名都在签名里，不能跟着改名）：
/// 证明内置公钥和发版私钥是一对、验签和版本号检查都走得通。
const FIXTURE: &[u8] = b"DATO COR updater test fixture\n";
const FIXTURE_SIG: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUlVRK3F5ZUpBMEtwdVNEaEhyblhwYkRuZkhRUXNDWGhDQUxXTjJqcVVRNXl3aUVIU0NBWndldlZtOEp5S3NrNTVnV0pDZXdSaERNZmFkanZEdkR5OFh2bHNpcS9YWmgvQndzPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzkxMjcwODE1CWZpbGU6REFUTy1DT1JfOS45LjlfeDY0LXNldHVwLmV4ZQpRYUltcmIvU3NXUllqR0EwTEZMY0EwTlJ6NHc3enJlR2pkYW5ObTN0Z2VRZjgwNFI5OUhFLzEzaldNVmhIVTlvZ3BBeUNlcVluaURLdFJmMEU3NHlCQT09Cg==";

#[test]
fn real_signature_verifies() {
    let dir = scratch("verify");
    let file = dir.join("a.exe");
    std::fs::write(&file, FIXTURE).unwrap();
    verify(&file, PUBKEY, FIXTURE_SIG, "9.9.9").unwrap();
    // 冒充别的版本、换一把钥匙，都不行
    assert!(verify(&file, PUBKEY, FIXTURE_SIG, "9.9.10").is_err());
    assert!(verify(&file, TEST_PUBKEY, FIXTURE_SIG, "9.9.9").is_err());
    // 内容改一个字节也不行
    std::fs::write(&file, b"DATO COR updater test fixturE\n").unwrap();
    let err = verify(&file, PUBKEY, FIXTURE_SIG, "9.9.9").unwrap_err();
    assert!(err.to_string().contains("签名校验失败"), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn rejects_bad_signatures() {
    let dir = scratch("badsig");
    let file = dir.join("a.exe");
    std::fs::write(&file, b"data").unwrap();
    assert!(verify(&file, PUBKEY, "not-base64!!", "0.3.0").is_err());
    // 格式对但不是这把钥匙签的：用一个随便的 minisign 签名
    let foreign = base64::engine::general_purpose::STANDARD.encode(
        "untrusted comment: x\nRUQ+qyeJA0KpuR3a0WbHDYhfWd2aVOhAwq9ZbNt+K8L9Z5DK7Xw4gKbLbuGiY+M+DcJ4G6r1pLzlzJwKHYhaN9cS7WNd1Ql9Ewo=\ntrusted comment: timestamp:1\tfile:DATO-COR_0.3.0_x64-setup.exe\nAAAA\n",
    );
    assert!(verify(&file, PUBKEY, &foreign, "0.3.0").is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn progress_is_throttled() {
    let mut t = Throttle::default();
    let start = Instant::now();
    let at = |ms: u64| start + Duration::from_millis(ms);
    assert!(t.pass(Some(0.001), at(0)));
    assert!(!t.pass(Some(0.05), at(50)), "太快");
    assert!(!t.pass(Some(0.002), at(500)), "整数百分比没变");
    assert!(t.pass(Some(0.06), at(500)));
    assert!(t.pass(Some(1.0), at(501)), "到头了马上报");
    assert!(!t.pass(Some(1.0), at(900)));
    // 不知道总大小：报一次就行，没有数可变
    let mut t = Throttle::default();
    assert!(t.pass(None, at(0)));
    assert!(!t.pass(None, at(900)));
}
