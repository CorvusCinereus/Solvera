use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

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

#[cfg(all(unix, not(target_os = "macos")))]
fn command_exists(program: &str) -> bool {
    Command::new(program)
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok()
}

#[cfg(all(unix, not(target_os = "macos")))]
fn pick_linux(title: &str, directory: bool, filter: &str) -> String {
    let zenity_title = format!("--title={title}");
    if command_exists("zenity") {
        let mut command = Command::new("zenity");
        command.arg("--file-selection");
        if directory {
            command.arg("--directory");
        } else {
            let (description, pattern) = filter_description(filter);
            command.arg(format!("--file-filter={description} | {pattern}"));
        }
        command.arg(zenity_title);
        if let Ok(output) = command.output() {
            if output.status.success() {
                return String::from_utf8_lossy(&output.stdout).trim().to_string();
            }
        }
        return String::new();
    }
    if command_exists("kdialog") {
        let mut command = Command::new("kdialog");
        if directory {
            command.arg("--getexistingdirectory").arg(".");
        } else {
            let (_, pattern) = filter_description(filter);
            command.arg("--getopenfilename").arg(".").arg(pattern);
        }
        command.arg("--title").arg(title);
        if let Ok(output) = command.output() {
            if output.status.success() {
                return String::from_utf8_lossy(&output.stdout).trim().to_string();
            }
        }
    }
    String::new()
}

fn filter_description(filter: &str) -> (String, String) {
    if filter.starts_with("*.") {
        (format!("匹配 {filter}"), filter.to_string())
    } else {
        (
            if filter.is_empty() {
                "All files".to_string()
            } else {
                filter.to_string()
            },
            "*".to_string(),
        )
    }
}

pub fn pick_directory(title: &str) -> String {
    #[cfg(target_os = "macos")]
    {
        let script = format!(
            "POSIX path of (choose folder with prompt \"{}\")",
            title.replace('"', "\\\"")
        );
        let output = Command::new("osascript").args(["-e", &script]).output();
        return output
            .ok()
            .filter(|value| value.status.success())
            .map(|value| String::from_utf8_lossy(&value.stdout).trim().to_string())
            .unwrap_or_default();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        pick_linux(title, true, "")
    }
    #[cfg(windows)]
    {
        let script = format!(
            "Add-Type -AssemblyName System.Windows.Forms; $d=New-Object System.Windows.Forms.FolderBrowserDialog; $d.Description='{}'; if($d.ShowDialog() -eq 'OK'){{$d.SelectedPath}}",
            title.replace('\'', "''")
        );
        let output = Command::new("powershell")
            .args(["-NoProfile", "-STA", "-Command", &script])
            .output();
        output
            .ok()
            .filter(|value| value.status.success())
            .map(|value| String::from_utf8_lossy(&value.stdout).trim().to_string())
            .unwrap_or_default()
    }
}

pub fn pick_file(title: &str, filter: &str) -> String {
    #[cfg(target_os = "macos")]
    {
        let script = format!(
            "POSIX path of (choose file with prompt \"{}\")",
            title.replace('"', "\\\"")
        );
        let output = Command::new("osascript").args(["-e", &script]).output();
        return output
            .ok()
            .filter(|value| value.status.success())
            .map(|value| String::from_utf8_lossy(&value.stdout).trim().to_string())
            .unwrap_or_default();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        pick_linux(title, false, filter)
    }
    #[cfg(windows)]
    {
        let (description, pattern) = filter_description(filter);
        let script = format!(
            "Add-Type -AssemblyName System.Windows.Forms; $d=New-Object System.Windows.Forms.OpenFileDialog; $d.Title='{}'; $d.Filter='{}|{}'; if($d.ShowDialog() -eq 'OK'){{$d.FileName}}",
            title.replace('\'', "''"),
            description.replace('\'', "''"),
            pattern.replace('\'', "''")
        );
        let output = Command::new("powershell")
            .args(["-NoProfile", "-STA", "-Command", &script])
            .output();
        output
            .ok()
            .filter(|value| value.status.success())
            .map(|value| String::from_utf8_lossy(&value.stdout).trim().to_string())
            .unwrap_or_default()
    }
}
