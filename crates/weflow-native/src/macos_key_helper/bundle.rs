//! 微信的应用包（`WeChat.app`）的 `Info.plist` 中的版本。

/// 由可执行文件的路径得到 `Info.plist` 的路径，如 `/Applications/WeChat.app/Contents/MacOS/WeChat` ->
/// `/Applications/WeChat.app/Contents/Info.plist`。
fn info_plist_path(executable: &str) -> Option<String> {
    let end = executable
        .find(".app/")
        .or_else(|| executable.find(".app\\"))?
        + ".app".len();
    Some(format!("{}/Contents/Info.plist", &executable[..end]))
}

/// 从应用包的 `Info.plist` 中读出 `CFBundleShortVersionString`。
pub(super) fn read_version(executable: &str) -> Option<String> {
    let path = info_plist_path(executable)?;
    let plist = std::fs::read_to_string(path).ok()?;
    let regex =
        regex::Regex::new(r"<key>CFBundleShortVersionString</key>\s*<string>([^<]+)</string>")
            .ok()?;
    let captures = regex.captures(&plist)?;
    Some(captures.get(1)?.as_str().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_version_information_the_original_read() {
        let path = "/Applications/WeChat.app/Contents/MacOS/WeChat";
        assert_eq!(
            info_plist_path(path).as_deref(),
            Some("/Applications/WeChat.app/Contents/Info.plist")
        );
        assert_eq!(info_plist_path("/tmp/WeChat"), None);
    }

    #[test]
    fn reads_the_version_from_the_bundle() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("WeChat.app");
        std::fs::create_dir_all(app.join("Contents")).unwrap();
        std::fs::write(
            app.join("Contents/Info.plist"),
            "<plist><dict><key>CFBundleShortVersionString</key>\n<string>4.1.8.53</string></dict></plist>",
        )
        .unwrap();
        let executable = app.join("Contents/MacOS/WeChat");
        assert_eq!(
            read_version(executable.to_str().unwrap()).as_deref(),
            Some("4.1.8.53")
        );
    }
}
