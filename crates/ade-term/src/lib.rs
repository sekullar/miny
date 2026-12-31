//! termcore: PTY + alacritty_terminal ile ince bir terminal oturumu cekirdegi.
//! Arayuzden bagimsiz: cizim yapmaz, sadece ekran tamponunu ve girdi yolunu verir.

use std::borrow::Cow;
use std::path::PathBuf;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::event_loop::{EventLoop, EventLoopSender, Msg};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::{Config, MIN_COLUMNS, MIN_SCREEN_LINES, Term};
use alacritty_terminal::tty::{self, Options, Shell};

pub use alacritty_terminal;

/// Smallest grid the terminal core supports. With a single column, reflowing a double-width
/// character never terminates: alacritty wraps it onto a new line forever, allocating a row each
/// time while holding the terminal lock.
pub fn clamp_grid_size(cols: u16, lines: u16) -> (u16, u16) {
    (cols.max(MIN_COLUMNS as u16), lines.max(MIN_SCREEN_LINES as u16))
}

/// Terminal olaylarini arayuze "yeniden ciz" diye ileten kopru.
#[derive(Clone)]
pub struct Proxy {
    wake: Arc<dyn Fn() + Send + Sync>,
    exit_code: Arc<Mutex<Option<Option<i32>>>>,
    visible: Arc<AtomicBool>,
    wake_count: Arc<AtomicUsize>,
}

impl EventListener for Proxy {
    fn send_event(&self, event: Event) {
        match event {
            Event::ChildExit(status) => {
                *self.exit_code.lock().unwrap_or_else(|e| e.into_inner()) = Some(status.code());
                (self.wake)();
                self.wake_count.fetch_add(1, Ordering::Relaxed);
            }
            Event::Wakeup if self.visible.load(Ordering::Relaxed) => {
                (self.wake)();
                self.wake_count.fetch_add(1, Ordering::Relaxed);
            }
            _ => {}
        }
    }
}

struct Size {
    cols: usize,
    lines: usize,
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.lines
    }
    fn screen_lines(&self) -> usize {
        self.lines
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

pub struct Session {
    pub term: Arc<FairMutex<Term<Proxy>>>,
    sender: EventLoopSender,
    cell: (u16, u16),
    exit_code: Arc<Mutex<Option<Option<i32>>>>,
    visible: Arc<AtomicBool>,
    wake_count: Arc<AtomicUsize>,
    opts: SpawnOptions,
    wake: Arc<dyn Fn() + Send + Sync>,
    process_id: Option<u32>,
    #[cfg(windows)]
    _job: windows_job::JobGuard,
}

#[derive(Clone)]
pub struct SpawnOptions {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub cols: u16,
    pub lines: u16,
    pub cell_width: u16,
    pub cell_height: u16,
    pub scrollback: usize,
}

impl Default for SpawnOptions {
    fn default() -> Self {
        Self {
            program: "powershell.exe".into(),
            args: vec!["-NoLogo".into()],
            cwd: None,
            cols: 100,
            lines: 30,
            cell_width: 8,
            cell_height: 16,
            scrollback: 5_000,
        }
    }
}

impl Session {
    /// `wake`: ekran degisince (herhangi bir thread'den) cagrilir; arayuz bunda yeniden cizim ister.
    pub fn spawn(
        mut opts: SpawnOptions,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> std::io::Result<Session> {
        (opts.cols, opts.lines) = clamp_grid_size(opts.cols, opts.lines);
        let restart_opts = opts.clone();
        let restart_wake = wake.clone();
        let exit_code = Arc::new(Mutex::new(None));
        let visible = Arc::new(AtomicBool::new(true));
        let wake_count = Arc::new(AtomicUsize::new(0));
        let proxy = Proxy {
            wake,
            exit_code: exit_code.clone(),
            visible: visible.clone(),
            wake_count: wake_count.clone(),
        };
        let config = Config {
            scrolling_history: opts.scrollback,
            ..Config::default()
        };
        let size = Size {
            cols: opts.cols as usize,
            lines: opts.lines as usize,
        };
        let term = Arc::new(FairMutex::new(Term::new(config, &size, proxy.clone())));

        let pty_opts = Options {
            shell: Some(Shell::new(opts.program, opts.args)),
            working_directory: opts.cwd,
            drain_on_exit: false,
            env: Default::default(),
            #[cfg(target_os = "windows")]
            escape_args: true,
        };
        let ws = WindowSize {
            num_lines: opts.lines,
            num_cols: opts.cols,
            cell_width: opts.cell_width,
            cell_height: opts.cell_height,
        };
        let pty = tty::new(&pty_opts, ws, 0)?;
        #[cfg(windows)]
        let (process_id, job) = {
            let process_id = pty.child_watcher().pid().map(|pid| pid.get());
            let job = windows_job::JobGuard::new(pty.child_watcher().raw_handle())?;
            (process_id, job)
        };
        #[cfg(not(windows))]
        let process_id = None;
        let el = EventLoop::new(term.clone(), proxy, pty, false, false)?;
        let sender = el.channel();
        let _join = el.spawn();
        Ok(Session {
            term,
            sender,
            cell: (opts.cell_width, opts.cell_height),
            exit_code,
            visible,
            wake_count,
            opts: restart_opts,
            wake: restart_wake,
            process_id,
            #[cfg(windows)]
            _job: job,
        })
    }

    /// Restart the child in place while preserving the owning session identity.
    pub fn restart(&mut self) -> std::io::Result<()> {
        self.restart_with_size(self.opts.cols, self.opts.lines)
    }

    /// Restart with the latest terminal grid dimensions.
    pub fn restart_with_size(&mut self, cols: u16, lines: u16) -> std::io::Result<()> {
        (self.opts.cols, self.opts.lines) = clamp_grid_size(cols, lines);
        let next = Self::spawn(self.opts.clone(), self.wake.clone())?;
        next.set_visible(self.visible.load(Ordering::Relaxed));
        *self = next;
        Ok(())
    }

    /// Child exit status, once the PTY event loop has observed process termination.
    /// `None` means either still running or the platform did not provide a numeric status.
    pub fn exit_code(&self) -> Option<i32> {
        self.exit_code
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .copied()
            .flatten()
    }

    /// PID of the actual process created by the PTY implementation.
    pub fn process_id(&self) -> Option<u32> {
        self.process_id
    }

    /// PIDs of every live process in this session's job object. Unlike the parent chain this also
    /// covers processes whose parent already exited (Git Bash `exec`, detached helpers).
    pub fn job_process_ids(&self) -> Vec<u32> {
        #[cfg(windows)]
        {
            self._job.process_ids()
        }
        #[cfg(not(windows))]
        {
            Vec::new()
        }
    }

    /// Whether the child exit event has arrived, including when the OS supplied no code.
    pub fn has_exited(&self) -> bool {
        self.exit_code
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
    }

    /// Control whether terminal content events may request a UI frame.
    pub fn set_visible(&self, visible: bool) {
        self.visible.store(visible, Ordering::Relaxed);
    }

    /// Number of UI wake requests issued by this terminal event listener.
    pub fn wake_count(&self) -> usize {
        self.wake_count.load(Ordering::Relaxed)
    }

    pub fn write(&self, bytes: Vec<u8>) {
        let _ = self.sender.send(Msg::Input(Cow::Owned(bytes)));
    }

    pub fn resize(&self, cols: u16, lines: u16) {
        let (cols, lines) = clamp_grid_size(cols, lines);
        let ws = WindowSize {
            num_lines: lines,
            num_cols: cols,
            cell_width: self.cell.0,
            cell_height: self.cell.1,
        };
        let _ = self.sender.send(Msg::Resize(ws));
        self.term.lock().resize(Size {
            cols: cols as usize,
            lines: lines as usize,
        });
    }
}

#[cfg(windows)]
mod windows_job {
    use std::{ffi::c_void, io};
    type Handle = *mut c_void;
    #[repr(C)]
    struct BasicLimitInformation {
        per_process_user_time_limit: i64,
        per_job_user_time_limit: i64,
        limit_flags: u32,
        minimum_working_set_size: usize,
        maximum_working_set_size: usize,
        active_process_limit: u32,
        affinity: usize,
        priority_class: u32,
        scheduling_class: u32,
    }
    #[repr(C)]
    struct IoCounters {
        values: [u64; 6],
    }
    #[repr(C)]
    struct ExtendedLimitInformation {
        basic: BasicLimitInformation,
        io: IoCounters,
        process_memory_limit: usize,
        job_memory_limit: usize,
        peak_process_memory_used: usize,
        peak_job_memory_used: usize,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateJobObjectW(attributes: *mut c_void, name: *const u16) -> Handle;
        fn SetInformationJobObject(
            job: Handle,
            class: i32,
            info: *const c_void,
            length: u32,
        ) -> i32;
        fn AssignProcessToJobObject(job: Handle, process: Handle) -> i32;
        fn QueryInformationJobObject(
            job: Handle,
            class: i32,
            info: *mut c_void,
            length: u32,
            returned: *mut u32,
        ) -> i32;
        fn TerminateProcess(process: Handle, exit_code: u32) -> i32;
        fn WaitForSingleObject(handle: Handle, milliseconds: u32) -> u32;
        fn CloseHandle(handle: Handle) -> i32;
        #[cfg(test)]
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> Handle;
        #[cfg(test)]
        fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> Handle;
        #[cfg(test)]
        fn Process32FirstW(snapshot: Handle, entry: *mut ProcessEntry32W) -> i32;
        #[cfg(test)]
        fn Process32NextW(snapshot: Handle, entry: *mut ProcessEntry32W) -> i32;
    }
    #[cfg(test)]
    #[repr(C)]
    struct ProcessEntry32W {
        size: u32,
        usage: u32,
        pid: u32,
        heap: usize,
        module: u32,
        threads: u32,
        parent: u32,
        priority: i32,
        flags: u32,
        exe: [u16; 260],
    }
    pub struct JobGuard(Handle);
    impl JobGuard {
        pub fn new(process: Handle) -> io::Result<Self> {
            const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x2000;
            const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION: i32 = 9;
            unsafe {
                let job = CreateJobObjectW(std::ptr::null_mut(), std::ptr::null());
                if job.is_null() {
                    return Err(io::Error::last_os_error());
                }
                let mut info = ExtendedLimitInformation {
                    basic: BasicLimitInformation {
                        per_process_user_time_limit: 0,
                        per_job_user_time_limit: 0,
                        limit_flags: JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
                        minimum_working_set_size: 0,
                        maximum_working_set_size: 0,
                        active_process_limit: 0,
                        affinity: 0,
                        priority_class: 0,
                        scheduling_class: 0,
                    },
                    io: IoCounters { values: [0; 6] },
                    process_memory_limit: 0,
                    job_memory_limit: 0,
                    peak_process_memory_used: 0,
                    peak_job_memory_used: 0,
                };
                let set = SetInformationJobObject(
                    job,
                    JOB_OBJECT_EXTENDED_LIMIT_INFORMATION,
                    (&mut info as *mut ExtendedLimitInformation).cast(),
                    std::mem::size_of_val(&info) as u32,
                );
                if set == 0 {
                    let error = io::Error::last_os_error();
                    CloseHandle(job);
                    return Err(error);
                }
                if AssignProcessToJobObject(job, process) == 0 {
                    let error = io::Error::last_os_error();
                    // ConPTY's launcher does not expose CREATE_SUSPENDED. If job
                    // assignment loses that race, stop our root before unwinding.
                    let _ = TerminateProcess(process, 1);
                    let _ = WaitForSingleObject(process, 5_000);
                    CloseHandle(job);
                    return Err(error);
                }
                Ok(Self(job))
            }
        }

        /// Live members of the job, including nested jobs. Empty when the query fails.
        pub fn process_ids(&self) -> Vec<u32> {
            const JOB_OBJECT_BASIC_PROCESS_ID_LIST: i32 = 3;
            const ERROR_MORE_DATA: i32 = 234;
            // JOBOBJECT_BASIC_PROCESS_ID_LIST: two u32 counters, then one usize per process.
            const HEADER: usize = 8 / std::mem::size_of::<usize>();
            let mut capacity = 64usize;
            loop {
                let mut buffer = vec![0usize; HEADER + capacity];
                let ok = unsafe {
                    QueryInformationJobObject(
                        self.0,
                        JOB_OBJECT_BASIC_PROCESS_ID_LIST,
                        buffer.as_mut_ptr().cast(),
                        std::mem::size_of_val(buffer.as_slice()) as u32,
                        std::ptr::null_mut(),
                    )
                };
                if ok == 0 {
                    let more = io::Error::last_os_error().raw_os_error() == Some(ERROR_MORE_DATA);
                    if more && capacity < 16_384 {
                        capacity *= 4;
                        continue;
                    }
                    return Vec::new();
                }
                let listed = unsafe { *buffer.as_ptr().cast::<u32>().add(1) } as usize;
                return buffer[HEADER..]
                    .iter()
                    .take(listed)
                    .map(|&pid| pid as u32)
                    .collect();
            }
        }
    }
    impl Drop for JobGuard {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
    #[cfg(test)]
    pub fn process_is_running(pid: u32) -> bool {
        const SYNCHRONIZE: u32 = 0x0010_0000;
        const WAIT_TIMEOUT: u32 = 0x0000_0102;
        unsafe {
            let handle = OpenProcess(SYNCHRONIZE, 0, pid);
            if handle.is_null() {
                return false;
            }
            let running = WaitForSingleObject(handle, 0) == WAIT_TIMEOUT;
            CloseHandle(handle);
            running
        }
    }

    #[cfg(test)]
    fn snapshot_processes() -> Vec<(u32, u32, String)> {
        const TH32CS_SNAPPROCESS: u32 = 2;
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snap as isize == -1 {
                return Vec::new();
            }
            let mut entry: ProcessEntry32W = std::mem::zeroed();
            entry.size = std::mem::size_of::<ProcessEntry32W>() as u32;
            let mut rows = Vec::new();
            if Process32FirstW(snap, &mut entry) != 0 {
                loop {
                    let end = entry
                        .exe
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(entry.exe.len());
                    let name = String::from_utf16_lossy(&entry.exe[..end]);
                    rows.push((entry.pid, entry.parent, name));
                    entry.size = std::mem::size_of::<ProcessEntry32W>() as u32;
                    if Process32NextW(snap, &mut entry) == 0 {
                        break;
                    }
                }
            }
            CloseHandle(snap);
            rows
        }
    }

    #[cfg(test)]
    pub fn descendants(root: u32) -> Vec<(u32, String)> {
        let rows = snapshot_processes();
        let mut found = std::collections::HashSet::from([root]);
        let mut details = Vec::new();
        loop {
            let before = found.len();
            for (pid, parent, name) in &rows {
                if found.contains(parent) && found.insert(*pid) {
                    details.push((*pid, name.clone()));
                }
            }
            if found.len() == before {
                break;
            }
        }
        details
    }

    #[cfg(test)]
    pub fn direct_children_named(parent_pid: u32, exe_name: &str) -> Vec<u32> {
        snapshot_processes()
            .into_iter()
            .filter_map(|(pid, parent, name)| {
                (parent == parent_pid && name.eq_ignore_ascii_case(exe_name)).then_some(pid)
            })
            .collect()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.sender.send(Msg::Shutdown);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[cfg(windows)]
    static TERM_TEST_LOCK: Mutex<()> = Mutex::new(());

    #[cfg(windows)]
    #[test]
    fn reports_real_cmd_exit_codes() {
        let _guard = TERM_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        for requested in [7, 0] {
            let session = Session::spawn(
                SpawnOptions {
                    program: "cmd.exe".into(),
                    args: vec!["/C".into(), format!("exit {requested}")],
                    ..Default::default()
                },
                Arc::new(|| {}),
            )
            .unwrap();
            let until = Instant::now() + Duration::from_secs(3);
            while !session.has_exited() && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(session.has_exited(), "child exit event timed out");
            assert_eq!(session.exit_code(), Some(requested));
        }
    }

    #[cfg(windows)]
    #[test]
    fn dropping_session_closes_its_job_and_reaps_pty_child() {
        let _guard = TERM_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let me = std::process::id();
        let before_conhosts: std::collections::HashSet<u32> =
            windows_job::direct_children_named(me, "conhost.exe")
                .into_iter()
                .collect();

        let session = Session::spawn(
            SpawnOptions {
                program: "cmd.exe".into(),
                args: vec!["/C".into(), "ping -n 30 127.0.0.1 >NUL".into()],
                ..Default::default()
            },
            Arc::new(|| {}),
        )
        .unwrap();
        let pid = session.process_id().expect("ConPTY child PID");
        assert!(windows_job::process_is_running(pid));

        // Wait for grandchild ping.exe to actually spawn before dropping.
        let mut ping_pids = Vec::new();
        let wait_ping = Instant::now() + Duration::from_secs(5);
        while Instant::now() < wait_ping {
            ping_pids = windows_job::descendants(pid)
                .into_iter()
                .filter(|(_, name)| name.eq_ignore_ascii_case("ping.exe"))
                .map(|(child_pid, _)| child_pid)
                .collect();
            if !ping_pids.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            !ping_pids.is_empty(),
            "grandchild ping.exe did not spawn under ConPTY cmd.exe"
        );
        let new_conhosts: Vec<u32> = windows_job::direct_children_named(me, "conhost.exe")
            .into_iter()
            .filter(|c| !before_conhosts.contains(c))
            .collect();
        assert!(
            !new_conhosts.is_empty(),
            "ConPTY conhost.exe did not spawn under test process"
        );

        drop(session);

        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            let root_alive = windows_job::process_is_running(pid);
            let ping_alive = ping_pids
                .iter()
                .any(|&p| windows_job::process_is_running(p));
            let conhost_alive = new_conhosts
                .iter()
                .any(|&c| windows_job::process_is_running(c));
            if !root_alive && !ping_alive && !conhost_alive {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            !windows_job::process_is_running(pid),
            "Job Object left the PTY root cmd.exe alive"
        );
        assert!(
            ping_pids
                .iter()
                .all(|&p| !windows_job::process_is_running(p)),
            "Job Object left grandchild ping.exe alive: {ping_pids:?}"
        );
        assert!(
            new_conhosts
                .iter()
                .all(|&c| !windows_job::process_is_running(c)),
            "Dropping Session left conhost.exe alive: {new_conhosts:?}"
        );
    }

    #[cfg(windows)]
    #[test]
    fn restart_resets_exit_event_on_the_same_session_value() {
        let _guard = TERM_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut session = Session::spawn(
            SpawnOptions {
                program: "cmd.exe".into(),
                args: vec!["/C".into(), "exit 7".into()],
                ..Default::default()
            },
            Arc::new(|| {}),
        )
        .unwrap();
        let wait_exit = |session: &Session| {
            let until = Instant::now() + Duration::from_secs(3);
            while !session.has_exited() && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(session.has_exited(), "child exit event timed out");
        };
        wait_exit(&session);
        assert_eq!(session.exit_code(), Some(7));
        session.restart_with_size(91, 37).unwrap();
        assert!(!session.has_exited());
        assert_eq!(session.term.lock().columns(), 91);
        assert_eq!(session.term.lock().screen_lines(), 37);
        wait_exit(&session);
        assert_eq!(session.exit_code(), Some(7));
    }

    /// Regression: a one-column resize with a double-width character on screen used to loop
    /// forever inside alacritty's reflow and eat all memory.
    #[cfg(windows)]
    #[test]
    fn one_column_resize_is_clamped_and_wide_chars_reflow() {
        let _guard = TERM_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let session = Session::spawn(
            SpawnOptions {
                program: "cmd.exe".into(),
                args: vec!["/C".into(), "exit 0".into()],
                ..Default::default()
            },
            Arc::new(|| {}),
        )
        .unwrap();
        // Checked before any wide character exists, so a regression fails here instead of hanging.
        session.resize(1, 1);
        assert_eq!(session.term.lock().columns(), MIN_COLUMNS);
        session.resize(80, 24);
        {
            let mut parser: alacritty_terminal::vte::ansi::Processor = Default::default();
            parser.advance(&mut *session.term.lock(), "a\u{65e5}\u{672c}\u{8a9e}".as_bytes());
        }
        session.resize(1, 1);
        assert_eq!(session.term.lock().columns(), MIN_COLUMNS);
        session.resize(80, 24);
        assert_eq!(session.term.lock().columns(), 80);
    }

    #[test]
    fn invisible_terminal_content_does_not_wake_ui() {
        use alacritty_terminal::event::EventListener;
        let count = Arc::new(AtomicUsize::new(0));
        let proxy = Proxy {
            wake: {
                let count = count.clone();
                Arc::new(move || {
                    count.fetch_add(1, Ordering::Relaxed);
                })
            },
            exit_code: Arc::new(Mutex::new(None)),
            visible: Arc::new(AtomicBool::new(false)),
            wake_count: Arc::new(AtomicUsize::new(0)),
        };
        proxy.send_event(Event::Wakeup);
        assert_eq!(proxy.wake_count.load(Ordering::Relaxed), 0);
        assert_eq!(count.load(Ordering::Relaxed), 0);
    }
}
