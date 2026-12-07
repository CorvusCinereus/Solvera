use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use rfd::FileDialog;

const MAX_TEXT_FILE: u64 = 8 * 1024 * 1024;

fn run_with_stdin(program: &str, args: &[&str], text: &str) -> Option<i32> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(text.as_bytes());
    }
    child.wait().ok().and_then(|status| status.code())
}

fn run_command(program: &str, args: &[&str]) -> Option<i32> {
    Command::new(program)
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .ok()
        .and_then(|status| status.code())
}

fn is_http_url(url: &str) -> bool {
    url.starts_with("http://") || url.starts_with("https://")
}

pub fn copy_text(text: &str) -> bool {
    if text.is_empty() {
        return false;
    }
    #[cfg(target_os = "macos")]
    {
        run_with_stdin("pbcopy", &[], text) == Some(0)
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if std::env::var_os("WAYLAND_DISPLAY").is_some()
            && run_with_stdin("wl-copy", &[], text) == Some(0)
        {
            return true;
        }
        if run_with_stdin("xclip", &["-selection", "clipboard"], text) == Some(0) {
            return true;
        }
        run_with_stdin("xsel", &["--clipboard", "--input"], text) == Some(0)
    }
    #[cfg(windows)]
    {
        let script = "[Console]::In.ReadToEnd() | Set-Clipboard";
        run_with_stdin(
            "powershell",
            &["-NoProfile", "-NonInteractive", "-Command", script],
            text,
        ) == Some(0)
    }
}

pub fn open_url(url: &str) -> bool {
    if !is_http_url(url) {
        return false;
    }
    #[cfg(target_os = "macos")]
    {
        run_command("open", &[url]) == Some(0)
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        run_command("xdg-open", &[url]) == Some(0)
    }
    #[cfg(windows)]
    {
        run_command("cmd", &["/C", "start", "", url]) == Some(0)
    }
}

pub fn reveal_directory(directory: &Path) -> bool {
    if !directory.is_dir() {
        return false;
    }
    let text = directory.to_string_lossy();
    #[cfg(target_os = "macos")]
    {
        run_command("open", &[&text]) == Some(0)
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        run_command("xdg-open", &[&text]) == Some(0)
    }
    #[cfg(windows)]
    {
        run_command("explorer", &[&text]).is_some()
    }
}

pub fn read_text_file(file: &Path) -> String {
    let Ok(metadata) = std::fs::metadata(file) else {
        return String::new();
    };
    if metadata.len() > MAX_TEXT_FILE {
        return String::new();
    }
    let Ok(bytes) = std::fs::read(file) else {
        return String::new();
    };
    let text = String::from_utf8_lossy(&bytes).into_owned();
    text.strip_prefix('\u{feff}').unwrap_or(&text).to_string()
}

pub fn pick_directory(title: &str) -> String {
    pick_dialog(title, None, true)
}

pub fn pick_file(title: &str, filter: &str) -> String {
    pick_dialog(title, Some(filter), false)
}

fn pick_dialog(title: &str, filter: Option<&str>, directory: bool) -> String {
    let mut dialog = FileDialog::new().set_title(title);
    if let Some(filter) = filter {
        dialog = with_filter(dialog, filter);
    }
    let picked = if directory {
        dialog.pick_folder()
    } else {
        dialog.pick_file()
    };
    picked
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// `filter` 形如 `*.txt`；rfd 需要扩展名列表，未知写法退回不过滤。
fn with_filter(dialog: FileDialog, filter: &str) -> FileDialog {
    let Some((name, extensions)) = filter_spec(filter) else {
        return dialog;
    };
    dialog.add_filter(name, &extensions)
}

fn filter_spec(filter: &str) -> Option<(String, Vec<String>)> {
    let extensions: Vec<String> = filter
        .split(';')
        .map(str::trim)
        .filter_map(|part| part.strip_prefix("*."))
        .map(|extension| extension.trim().trim_start_matches('.').to_string())
        .filter(|extension| !extension.is_empty() && !extension.contains('*'))
        .collect();
    if extensions.is_empty() {
        return None;
    }
    let name = if extensions == ["txt"] {
        "文本文件".to_string()
    } else {
        format!("*.{}", extensions.join("; *."))
    };
    Some((name, extensions))
}

#[cfg(test)]
mod tests {
    use super::filter_spec;

    #[test]
    fn parses_text_filter() {
        assert_eq!(
            filter_spec("*.txt"),
            Some(("文本文件".to_string(), vec!["txt".to_string()]))
        );
    }

    #[test]
    fn parses_multiple_extensions() {
        assert_eq!(
            filter_spec("*.png; *.jpg"),
            Some((
                "*.png; *.jpg".to_string(),
                vec!["png".to_string(), "jpg".to_string()]
            ))
        );
    }

    #[test]
    fn ignores_unknown_filter_syntax() {
        assert_eq!(filter_spec(""), None);
        assert_eq!(filter_spec("文本文件"), None);
        assert_eq!(filter_spec("*."), None);
    }
}
