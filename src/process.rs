use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub type LineFn = Arc<dyn Fn(&str, bool) + Send + Sync>;

#[derive(Clone, Debug, Default)]
pub struct ProcessSpec {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub env: Vec<(String, String)>,
    pub merge_stderr: bool,
    pub timeout: Option<Duration>,
    // 下载进度条只用 \r 刷新；开启后按 \r 也切分回调。
    pub split_carriage_returns: bool,
}

#[derive(Clone, Debug)]
pub struct ProcessResult {
    pub started: bool,
    pub cancelled: bool,
    pub timed_out: bool,
    pub exit_code: i32,
    pub out: String,
    pub err: String,
}

impl Default for ProcessResult {
    fn default() -> Self {
        Self {
            started: false,
            cancelled: false,
            timed_out: false,
            exit_code: -1,
            out: String::new(),
            err: String::new(),
        }
    }
}

struct Collector {
    out: Mutex<String>,
    err: Mutex<String>,
    line_lock: Mutex<()>,
    on_line: Option<LineFn>,
}

impl Collector {
    fn new(on_line: Option<LineFn>) -> Self {
        Self {
            out: Mutex::new(String::new()),
            err: Mutex::new(String::new()),
            line_lock: Mutex::new(()),
            on_line,
        }
    }

    fn add(&self, line: &str, to_err: bool, callback_is_stderr: bool) {
        {
            let mut target = if to_err {
                self.err.lock().unwrap_or_else(|error| error.into_inner())
            } else {
                self.out.lock().unwrap_or_else(|error| error.into_inner())
            };
            target.push_str(line);
            target.push('\n');
        }
        if let Some(callback) = &self.on_line {
            let _guard = self
                .line_lock
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            callback(line, callback_is_stderr);
        }
    }
}

fn read_stream<R: Read>(
    mut reader: R,
    to_err: bool,
    callback_is_stderr: bool,
    collector: Arc<Collector>,
    split_carriage_returns: bool,
) {
    let mut buffer: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 4096];
    let mut pending_cr = false;

    fn emit(buffer: &mut Vec<u8>, to_err: bool, callback_is_stderr: bool, collector: &Collector) {
        if buffer.is_empty() {
            return;
        }
        let line = String::from_utf8_lossy(buffer).into_owned();
        buffer.clear();
        collector.add(&line, to_err, callback_is_stderr);
    }

    loop {
        let count = match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(count) => count,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        for &byte in &chunk[..count] {
            if split_carriage_returns {
                match byte {
                    b'\r' => {
                        // tqdm 风格的进度条只用 \r 刷新；把每次刷新都当作一行。
                        emit(&mut buffer, to_err, callback_is_stderr, &collector);
                        pending_cr = true;
                    }
                    b'\n' => {
                        if !pending_cr {
                            emit(&mut buffer, to_err, callback_is_stderr, &collector);
                        }
                        pending_cr = false;
                    }
                    _ => {
                        pending_cr = false;
                        buffer.push(byte);
                    }
                }
            } else if byte == b'\n' {
                if buffer.last() == Some(&b'\r') {
                    buffer.pop();
                }
                emit(&mut buffer, to_err, callback_is_stderr, &collector);
            } else {
                buffer.push(byte);
            }
        }
    }
    if !split_carriage_returns && buffer.last() == Some(&b'\r') {
        buffer.pop();
    }
    emit(&mut buffer, to_err, callback_is_stderr, &collector);
}

#[cfg(unix)]
fn send_signal(pid: i32, signal: i32) {
    if pid <= 0 {
        return;
    }
    unsafe {
        if libc::kill(-pid, signal) != 0 {
            libc::kill(pid, signal);
        }
    }
}

#[cfg(windows)]
fn terminate_tree(pid: u32) {
    if pid == 0 {
        return;
    }
    let _ = Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

pub struct ProcessRunner;

impl ProcessRunner {
    pub fn new() -> Self {
        Self
    }

    pub fn run(
        &self,
        spec: &ProcessSpec,
        on_line: Option<LineFn>,
        cancel: Option<Arc<AtomicBool>>,
        pid_out: Option<Arc<AtomicI32>>,
    ) -> ProcessResult {
        if let Some(pid) = &pid_out {
            pid.store(-1, Ordering::SeqCst);
        }
        let mut result = ProcessResult::default();
        if spec.program.as_os_str().is_empty() {
            result.err = "未指定要执行的程序".to_string();
            return result;
        }

        let mut command = Command::new(&spec.program);
        command.args(&spec.args);
        command.stdin(Stdio::null());
        command.stdout(Stdio::piped());
        command.stderr(Stdio::piped());
        command.env("PYTHONUNBUFFERED", "1");
        command.env("PYTHONIOENCODING", "utf-8");
        command.env("PYTHONUTF8", "1");
        for (key, value) in &spec.env {
            command.env(key, value);
        }
        if let Some(cwd) = &spec.cwd {
            command.current_dir(cwd);
        }

        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
            command.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
        }

        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                result.err = format!("启动进程失败：{error}");
                return result;
            }
        };
        result.started = true;
        let pid = child.id() as i32;
        if let Some(output) = &pid_out {
            output.store(pid, Ordering::SeqCst);
        }

        let collector = Arc::new(Collector::new(on_line));
        let mut readers = Vec::new();
        if let Some(stdout) = child.stdout.take() {
            let collector = collector.clone();
            let split = spec.split_carriage_returns;
            readers.push(std::thread::spawn(move || {
                read_stream(stdout, false, false, collector, split);
            }));
        }
        if let Some(stderr) = child.stderr.take() {
            let collector = collector.clone();
            let merge = spec.merge_stderr;
            let split = spec.split_carriage_returns;
            readers.push(std::thread::spawn(move || {
                read_stream(stderr, !merge, false, collector, split);
            }));
        }

        let started_at = Instant::now();
        let mut stop_requested = false;
        let mut stage = 0u8;
        let mut stage_started = Instant::now();
        let mut status = None;

        loop {
            match child.try_wait() {
                Ok(Some(value)) => {
                    status = Some(value);
                    break;
                }
                Ok(None) => {}
                Err(_) => break,
            }

            if !stop_requested {
                if let Some(flag) = &cancel {
                    if flag.load(Ordering::SeqCst) {
                        stop_requested = true;
                        result.cancelled = true;
                        stage = 1;
                        stage_started = Instant::now();
                        #[cfg(unix)]
                        send_signal(pid, libc::SIGINT);
                    }
                }
                if !stop_requested {
                    if let Some(timeout) = spec.timeout {
                        if !timeout.is_zero() && started_at.elapsed() >= timeout {
                            stop_requested = true;
                            result.timed_out = true;
                            stage = 1;
                            stage_started = Instant::now();
                            #[cfg(unix)]
                            send_signal(pid, libc::SIGINT);
                        }
                    }
                }
            }

            if stop_requested {
                let elapsed = stage_started.elapsed();
                if stage == 1 && elapsed > Duration::from_secs(5) {
                    #[cfg(unix)]
                    send_signal(pid, libc::SIGTERM);
                    #[cfg(windows)]
                    terminate_tree(pid as u32);
                    stage = 2;
                    stage_started = Instant::now();
                } else if stage == 2 && elapsed > Duration::from_secs(2) {
                    #[cfg(unix)]
                    send_signal(pid, libc::SIGKILL);
                    #[cfg(windows)]
                    terminate_tree(pid as u32);
                    stage = 3;
                }
            }

            std::thread::sleep(Duration::from_millis(40));
        }

        for reader in readers {
            let _ = reader.join();
        }

        #[cfg(unix)]
        {
            use std::os::unix::process::ExitStatusExt;
            result.exit_code = match status {
                Some(value) => value
                    .code()
                    .unwrap_or_else(|| 128 + value.signal().unwrap_or(0)),
                None => -1,
            };
        }
        #[cfg(not(unix))]
        {
            result.exit_code = status.and_then(|value| value.code()).unwrap_or(-1);
        }

        result.out = std::mem::take(
            &mut *collector
                .out
                .lock()
                .unwrap_or_else(|error| error.into_inner()),
        );
        result.err = std::mem::take(
            &mut *collector
                .err
                .lock()
                .unwrap_or_else(|error| error.into_inner()),
        );

        if let Some(output) = &pid_out {
            output.store(-1, Ordering::SeqCst);
        }
        result
    }
}

impl Default for ProcessRunner {
    fn default() -> Self {
        Self::new()
    }
}
