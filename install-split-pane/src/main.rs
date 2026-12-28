//! install-split: the install screen's terminal host.
//!
//! Two panes side by side with no frame, a root shell on the left and the install guide on
//! the right, each running a program in its own PTY, drawn through a vt100 emulator.
//! The pane without the keyboard is drawn dimmer. The bottom row lists the host's
//! keys as keycaps. Every other key goes to the focused pane. A pane whose program
//! exits, or whose PTY fails, stays on screen and the bottom row gives the reason and
//! offers Enter to restart it; the host itself ends only when the user quits. A pane's
//! clipboard writes (OSC 52) go on to the host's own terminal, which the emulator
//! would drop.

use std::{
    env,
    io::{self, IsTerminal, Write},
    os::fd::RawFd,
    panic,
    path::Path,
    sync::atomic::{AtomicI32, Ordering},
    thread,
    time::{Duration, Instant},
};

use anyhow::{bail, Context, Result};
use crossterm::{
    event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers},
    execute,
    terminal::{
        disable_raw_mode, enable_raw_mode, size, EnterAlternateScreen, LeaveAlternateScreen,
    },
};
use distro_contract::install_ux::{PANE_TERM, SMOKE_OK};
use install_split_pane::{pane_terminal_size, screen_layout};
use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};
use ratatui::{
    backend::CrosstermBackend,
    buffer::Buffer,
    layout::{Position, Rect},
    style::{Color, Modifier, Style},
    Frame, Terminal,
};

/// How long the smoke check gives both panes to draw.
const SMOKE_TIMEOUT: Duration = Duration::from_secs(20);
/// A pane counts as drawn once its output has been quiet this long.
const SMOKE_QUIET: Duration = Duration::from_millis(500);
/// The console the smoke check lays the screen out on without a terminal: the
/// serial console, the smallest one the screen runs on.
const SMOKE_CONSOLE: (u16, u16) = (80, 24);
/// The longest OSC sequence passed on (a clipboard write carries base64 text).
const OSC_MAX: usize = 1 << 20;
/// Maximum number of queued OSC 52 sequences buffered per pane.
const OSC_MAX_QUEUED: usize = 16;
/// Maximum queued outbound PTY bytes per pane (1 MiB).
const PENDING_OUT_MAX: usize = 1 << 20;
/// How long to wait in `poll` before checking again when no pane has more output queued.
const INPUT_WAIT_MS: i32 = 30;
/// Caps on PTY output drained per pane per tick so heavy output never starves input or the other pane.
const DRAIN_MAX_READS: usize = 8;
const DRAIN_MAX_BYTES: usize = 65536;
/// How long to wait for an exiting child to be reaped after PTY EOF/EIO.
const EXIT_REAP_WAIT: Duration = Duration::from_millis(100);
const EXIT_REAP_POLL: Duration = Duration::from_millis(2);

/// The host's own keys, all Ctrl-<char>; the footer shows this table. Ctrl-] is free
/// in bash, less and the docs app (Ctrl-G, the obvious pick, is less's file info).
const HOST_KEYS: &[(HostKey, char, &str, &str)] = &[
    (HostKey::Switch, ']', "Ctrl-]", "switch pane"),
    (HostKey::Quit, 'q', "Ctrl-q", "quit"),
];

/// The palette roles the host draws with, given on the command line as
/// `--look ROLE=#RRGGBB`, one per role, from the distro's dark palette (terminal
/// apps are dark on both distros; the builder writes them into the launcher from the
/// contract's `[look.dark]`, and the terminal apps in the panes draw from the same palette). There is no built-in
/// palette: without all of them the host stops with a message.
const LOOK_ROLES: [&str; 5] = [
    "surface",
    "text",
    "text_muted",
    "rule",
    "warn",
];

/// How far a pane without the keyboard fades toward its background, in percent.
const DIM_PERCENT: u16 = 45;

/// The key bar's and the dimming's colours, by palette role.
#[derive(Clone, Copy)]
struct Look {
    /// The screen surface a dimmed pane fades toward (a light surface in light mode).
    surface: Color,
    /// The key bar's background: the same surface the apps draw their own key bars on.
    bar: Color,
    /// A keycap's text, and a default foreground when dimming.
    text: Color,
    /// The key bar's labels.
    label: Color,
    /// A keycap's cell.
    rule: Color,
    /// A pane's notice on the key bar.
    warn: Color,
}

static LOOK: std::sync::OnceLock<Look> = std::sync::OnceLock::new();

fn look() -> &'static Look {
    LOOK.get().expect("the look is set before anything is drawn")
}

fn parse_hex(role: &str, value: &str) -> Result<Color> {
    let digits = value.strip_prefix('#').unwrap_or("");
    if digits.len() != 6 || !digits.chars().all(|c| c.is_ascii_hexdigit()) {
        bail!("--look {role}={value}: expected #RRGGBB");
    }
    let byte = |i: usize| u8::from_str_radix(&digits[i..i + 2], 16).unwrap_or_default();
    Ok(Color::Rgb(byte(0), byte(2), byte(4)))
}

impl Look {
    /// The look from `--look ROLE=#RRGGBB` words; every role in [`LOOK_ROLES`] is required.
    fn from_words(words: &[String]) -> Result<Self> {
        let mut found: Vec<(&str, Color)> = Vec::new();
        for word in words {
            let (role, value) = word
                .split_once('=')
                .with_context(|| format!("--look {word}: expected ROLE=#RRGGBB"))?;
            let Some(known) = LOOK_ROLES.iter().find(|known| **known == role) else {
                bail!("--look {role}: unknown role (known: {})", LOOK_ROLES.join(", "));
            };
            found.push((known, parse_hex(role, value)?));
        }
        let get = |role: &str| -> Result<Color> {
            found
                .iter()
                .find(|(name, _)| *name == role)
                .map(|(_, color)| *color)
                .with_context(|| {
                    format!(
                        "the install screen's colours are missing --look {role}=#RRGGBB \
                         (the builder passes the distro's palette in the launcher; give all of: {})",
                        LOOK_ROLES.join(", ")
                    )
                })
        };
        Ok(Self {
            surface: get("surface")?,
            bar: get("surface")?,
            text: get("text")?,
            label: get("text_muted")?,
            rule: get("rule")?,
            warn: get("warn")?,
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HostKey {
    Switch,
    Quit,
}

fn main() -> Result<()> {
    match Command::parse(env::args().skip(1))? {
        Command::Help => print_help(),
        Command::Version => println!("install-split {}", env!("CARGO_PKG_VERSION")),
        Command::Run(args) => {
            let _ = LOOK.set(args.look);
            if args.smoke {
                run_smoke(&args)?
            } else {
                run_ui(&args)?
            }
        }
    }
    Ok(())
}

enum Command {
    Help,
    Version,
    Run(Args),
}

/// `install-split [--smoke] --look ROLE=#RRGGBB... --left PROGRAM [ARGS...] --right PROGRAM [ARGS...]`
struct Args {
    smoke: bool,
    look: Look,
    /// The left and right panes' argv.
    panes: [Vec<String>; 2],
}

impl Command {
    fn parse(mut args: impl Iterator<Item = String>) -> Result<Self> {
        let mut smoke = false;
        let mut look_words = Vec::new();
        let mut left = Vec::new();
        let mut right = Vec::new();
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--smoke" => smoke = true,
                "--look" => look_words.push(args.next().context("--look needs ROLE=#RRGGBB")?),
                "-h" | "--help" => return Ok(Self::Help),
                "--version" => return Ok(Self::Version),
                "--left" => {
                    for word in args.by_ref() {
                        if word == "--right" {
                            right = args.by_ref().collect();
                            break;
                        }
                        left.push(word);
                    }
                }
                other => bail!("unknown option '{other}'. Use --help for usage."),
            }
        }
        for (side, argv) in [(Side::Left, &left), (Side::Right, &right)] {
            let Some(program) = argv.first() else {
                bail!(
                    "give both panes a command: --left PROGRAM [ARGS...] --right PROGRAM [ARGS...]"
                );
            };
            if !program_exists(program) {
                bail!("{} pane: '{program}' is not a program on PATH", side.name());
            }
        }
        let look = Look::from_words(&look_words)?;
        Ok(Self::Run(Args {
            smoke,
            look,
            panes: [left, right],
        }))
    }
}

fn print_help() {
    println!("Usage:");
    println!("  install-split --look ROLE=#RRGGBB... --left PROGRAM [ARGS...] --right PROGRAM [ARGS...]");
    println!("  install-split --smoke --look ROLE=#RRGGBB... --left PROGRAM [ARGS...] --right PROGRAM [ARGS...]");
    println!();
    println!("Runs the left command (a root shell) beside the right one (the install guide).");
    println!();
    println!("Options:");
    println!("  --look R=#H Palette colours, repeated, one per role: {} (the builder", LOOK_ROLES.join(", "));
    println!("              passes the distro's palette of its starting mode; required).");
    println!("  --smoke     Start both panes at the screen's pane sizes (this terminal's, or");
    println!("              an 80x24 console's without one) and check that each draws and");
    println!("              keeps running; prints '{SMOKE_OK} ...' when they do.");
    println!("  --version   Print the version.");
    println!();
    println!("Keys:");
    for (_, _, key, action) in HOST_KEYS {
        println!("  {key:<10}{action}");
    }
    println!("  Enter     restart the focused pane's program after it exits");
}

fn program_exists(program: &str) -> bool {
    if program.contains('/') {
        return Path::new(program).is_file();
    }
    env::var_os("PATH")
        .is_some_and(|path| env::split_paths(&path).any(|dir| dir.join(program).is_file()))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Side {
    Left,
    Right,
}

impl Side {
    fn index(self) -> usize {
        match self {
            Self::Left => 0,
            Self::Right => 1,
        }
    }

    fn other(self) -> Self {
        match self {
            Self::Left => Self::Right,
            Self::Right => Self::Left,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Left => "Terminal",
            Self::Right => "Docs",
        }
    }
}

/// Non-zero when SIGTERM, SIGINT, or SIGHUP requested a clean exit.
static EXIT_SIGNAL: AtomicI32 = AtomicI32::new(0);
/// Write end of the SIGWINCH self-pipe, or -1 when uninstalled.
static WINCH_WRITE_FD: AtomicI32 = AtomicI32::new(-1);

extern "C" fn exit_signal_handler(sig: libc::c_int) {
    EXIT_SIGNAL.store(sig, Ordering::Relaxed);
}

extern "C" fn winch_signal_handler(_sig: libc::c_int) {
    let fd = WINCH_WRITE_FD.load(Ordering::Relaxed);
    if fd >= 0 {
        // SAFETY: save/restore errno around an async-signal-safe 1-byte write to a non-blocking pipe.
        unsafe {
            let saved = *libc::__errno_location();
            let byte: u8 = 1;
            let _ = libc::write(fd, (&raw const byte).cast(), 1);
            *libc::__errno_location() = saved;
        }
    }
}

/// Installed signal handlers and SIGWINCH self-pipe; restored on drop.
struct Signals {
    winch_read_fd: RawFd,
    winch_write_fd: RawFd,
    prev_winch: libc::sigaction,
    prev_sigpipe: libc::sigaction,
    prev_sigterm: libc::sigaction,
    prev_sigint: libc::sigaction,
    prev_sighup: libc::sigaction,
}

impl Signals {
    fn install() -> Result<Self> {
        EXIT_SIGNAL.store(0, Ordering::Relaxed);
        let mut pipe_fds = [-1 as RawFd; 2];
        // SAFETY: valid 2-fd array passed to pipe2 with O_CLOEXEC | O_NONBLOCK.
        if unsafe { libc::pipe2(pipe_fds.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) } < 0 {
            return Err(io::Error::last_os_error()).context("create SIGWINCH pipe");
        }
        let winch_read_fd = pipe_fds[0];
        let winch_write_fd = pipe_fds[1];

        let mut prev_sigpipe: libc::sigaction = unsafe { std::mem::zeroed() };
        let mut prev_sigterm: libc::sigaction = unsafe { std::mem::zeroed() };
        let mut prev_sigint: libc::sigaction = unsafe { std::mem::zeroed() };
        let mut prev_sighup: libc::sigaction = unsafe { std::mem::zeroed() };
        let mut prev_winch: libc::sigaction = unsafe { std::mem::zeroed() };

        // SAFETY: installing standard sigaction handlers with zeroed structs and empty masks.
        unsafe {
            let mut sa_ign: libc::sigaction = std::mem::zeroed();
            sa_ign.sa_sigaction = libc::SIG_IGN;
            libc::sigemptyset(&raw mut sa_ign.sa_mask);
            if libc::sigaction(libc::SIGPIPE, &raw const sa_ign, &raw mut prev_sigpipe) < 0 {
                let err = io::Error::last_os_error();
                libc::close(winch_read_fd);
                libc::close(winch_write_fd);
                return Err(err).context("ignore SIGPIPE");
            }

            let mut sa_exit: libc::sigaction = std::mem::zeroed();
            sa_exit.sa_sigaction = exit_signal_handler as *const () as usize;
            libc::sigemptyset(&raw mut sa_exit.sa_mask);
            sa_exit.sa_flags = 0;
            if libc::sigaction(libc::SIGTERM, &raw const sa_exit, &raw mut prev_sigterm) < 0 {
                let err = io::Error::last_os_error();
                libc::sigaction(libc::SIGPIPE, &raw const prev_sigpipe, std::ptr::null_mut());
                libc::close(winch_read_fd);
                libc::close(winch_write_fd);
                return Err(err).context("install SIGTERM handler");
            }
            if libc::sigaction(libc::SIGINT, &raw const sa_exit, &raw mut prev_sigint) < 0 {
                let err = io::Error::last_os_error();
                libc::sigaction(libc::SIGTERM, &raw const prev_sigterm, std::ptr::null_mut());
                libc::sigaction(libc::SIGPIPE, &raw const prev_sigpipe, std::ptr::null_mut());
                libc::close(winch_read_fd);
                libc::close(winch_write_fd);
                return Err(err).context("install SIGINT handler");
            }
            if libc::sigaction(libc::SIGHUP, &raw const sa_exit, &raw mut prev_sighup) < 0 {
                let err = io::Error::last_os_error();
                libc::sigaction(libc::SIGINT, &raw const prev_sigint, std::ptr::null_mut());
                libc::sigaction(libc::SIGTERM, &raw const prev_sigterm, std::ptr::null_mut());
                libc::sigaction(libc::SIGPIPE, &raw const prev_sigpipe, std::ptr::null_mut());
                libc::close(winch_read_fd);
                libc::close(winch_write_fd);
                return Err(err).context("install SIGHUP handler");
            }

            WINCH_WRITE_FD.store(winch_write_fd, Ordering::Release);
            let mut sa_winch: libc::sigaction = std::mem::zeroed();
            sa_winch.sa_sigaction = winch_signal_handler as *const () as usize;
            libc::sigemptyset(&raw mut sa_winch.sa_mask);
            sa_winch.sa_flags = libc::SA_RESTART;
            if libc::sigaction(libc::SIGWINCH, &raw const sa_winch, &raw mut prev_winch) < 0 {
                let err = io::Error::last_os_error();
                WINCH_WRITE_FD.store(-1, Ordering::Release);
                libc::sigaction(libc::SIGHUP, &raw const prev_sighup, std::ptr::null_mut());
                libc::sigaction(libc::SIGINT, &raw const prev_sigint, std::ptr::null_mut());
                libc::sigaction(libc::SIGTERM, &raw const prev_sigterm, std::ptr::null_mut());
                libc::sigaction(libc::SIGPIPE, &raw const prev_sigpipe, std::ptr::null_mut());
                libc::close(winch_read_fd);
                libc::close(winch_write_fd);
                return Err(err).context("install SIGWINCH handler");
            }
        }

        Ok(Self {
            winch_read_fd,
            winch_write_fd,
            prev_winch,
            prev_sigpipe,
            prev_sigterm,
            prev_sigint,
            prev_sighup,
        })
    }

    fn drain_winch(&self) {
        let mut buf = [0u8; 64];
        loop {
            // SAFETY: non-blocking read into stack buffer from owned pipe fd.
            let n = unsafe { libc::read(self.winch_read_fd, buf.as_mut_ptr().cast(), buf.len()) };
            if n <= 0 {
                break;
            }
        }
    }
}

impl Drop for Signals {
    fn drop(&mut self) {
        // Disarm the handler's fd before closing the pipe so a racing signal cannot write to a reused fd.
        WINCH_WRITE_FD.store(-1, Ordering::Release);
        // SAFETY: restoring previously saved sigaction structs and closing owned pipe fds.
        unsafe {
            libc::sigaction(libc::SIGWINCH, &raw const self.prev_winch, std::ptr::null_mut());
            libc::sigaction(libc::SIGHUP, &raw const self.prev_sighup, std::ptr::null_mut());
            libc::sigaction(libc::SIGINT, &raw const self.prev_sigint, std::ptr::null_mut());
            libc::sigaction(libc::SIGTERM, &raw const self.prev_sigterm, std::ptr::null_mut());
            libc::sigaction(libc::SIGPIPE, &raw const self.prev_sigpipe, std::ptr::null_mut());
            libc::close(self.winch_read_fd);
            libc::close(self.winch_write_fd);
        }
    }
}

fn set_nonblock(fd: RawFd) -> io::Result<()> {
    // SAFETY: fcntl F_GETFL/F_SETFL on an open PTY master descriptor.
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFL);
        if flags < 0 {
            return Err(io::Error::last_os_error());
        }
        if libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

fn read_eintr(fd: RawFd, buf: &mut [u8]) -> io::Result<usize> {
    loop {
        // SAFETY: `buf` is valid for `buf.len()` writable bytes.
        let n = unsafe { libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) };
        if n >= 0 {
            return Ok(n as usize);
        }
        let err = io::Error::last_os_error();
        if err.kind() != io::ErrorKind::Interrupted {
            return Err(err);
        }
    }
}

fn write_eintr(fd: RawFd, buf: &[u8]) -> io::Result<usize> {
    loop {
        // SAFETY: `buf` is valid for `buf.len()` readable bytes.
        let n = unsafe { libc::write(fd, buf.as_ptr().cast(), buf.len()) };
        if n >= 0 {
            return Ok(n as usize);
        }
        let err = io::Error::last_os_error();
        if err.kind() != io::ErrorKind::Interrupted {
            return Err(err);
        }
    }
}

/// A running program in a PTY.
struct Process {
    master: Option<Box<dyn MasterPty + Send>>,
    /// Borrowed from `master`; `-1` once `master` is closed.
    master_fd: RawFd,
    child: Box<dyn Child + Send + Sync>,
    stopped: bool,
}

fn kill_child_group(child: &mut Box<dyn Child + Send + Sync>) -> Result<(), String> {
    match child.process_id() {
        Some(pid) => {
            let pgid = -(pid as libc::pid_t);
            // SAFETY: child is a session/process-group leader in its PTY; kill the whole
            // process group first so grandchildren don't survive, falling back to pid on ESRCH.
            let rc = unsafe { libc::kill(pgid, libc::SIGKILL) };
            if rc < 0 {
                let err = io::Error::last_os_error();
                if err.raw_os_error() == Some(libc::ESRCH) {
                    let rc2 = unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) };
                    if rc2 < 0 {
                        let err2 = io::Error::last_os_error();
                        if err2.raw_os_error() == Some(libc::ESRCH) {
                            Ok(())
                        } else {
                            Err(format!("kill failed: {err2}"))
                        }
                    } else {
                        Ok(())
                    }
                } else {
                    Err(format!("kill failed: {err}"))
                }
            } else {
                Ok(())
            }
        }
        None => match child.kill() {
            // It exited between the two calls.
            Err(err) if err.raw_os_error() == Some(libc::ESRCH) => Ok(()),
            result => result.map_err(|err| format!("kill failed: {err}")),
        },
    }
}

impl Process {
    fn spawn(argv: &[String], size: PtySize) -> Result<Self> {
        let pair = native_pty_system().openpty(size).context("open PTY")?;
        let master_fd = pair
            .master
            .as_raw_fd()
            .context("PTY master has no raw descriptor")?;
        let mut cmd = CommandBuilder::new(&argv[0]);
        cmd.args(&argv[1..]);
        // The panes' terminal is this program's vt100 emulator, an xterm with 256 colours.
        cmd.env("TERM", PANE_TERM);
        let mut child = pair
            .slave
            .spawn_command(cmd)
            .with_context(|| format!("start '{}'", argv[0]))?;
        drop(pair.slave);
        if let Err(err) = set_nonblock(master_fd) {
            drop(pair.master);
            let _ = kill_child_group(&mut child);
            let _ = child.wait();
            return Err(err).context("configure PTY non-blocking");
        }
        Ok(Self {
            master: Some(pair.master),
            master_fd,
            child,
            stopped: false,
        })
    }

    /// Stops the program (it may have exited already) and reaps it.
    fn stop(&mut self) -> Result<(), String> {
        if self.stopped {
            return Ok(());
        }
        self.stopped = true;
        // Close master PTY fd before killing the child process group.
        self.master_fd = -1;
        drop(self.master.take());
        match self.child.try_wait() {
            Ok(Some(_)) => return Ok(()),
            Ok(None) => {}
            Err(err) => return Err(format!("wait failed: {err}")),
        }
        let killed = kill_child_group(&mut self.child);
        let waited = self
            .child
            .wait()
            .map(drop)
            .map_err(|err| format!("wait failed: {err}"));
        killed.and(waited)
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

struct DrainResult {
    got_output: bool,
    changed: bool,
    may_have_more: bool,
}

struct Pane {
    side: Side,
    argv: Vec<String>,
    size: PtySize,
    parser: vt100::Parser,
    process: Option<Process>,
    /// Why the program isn't running, once it isn't.
    ended: Option<String>,
    /// OSC 52 sequences the program wrote, for the host's terminal.
    clipboard: OscScan,
    /// Outbound bytes awaiting POLLOUT on a non-blocking PTY master.
    pending_out: Vec<u8>,
    pending_off: usize,
}

impl Pane {
    fn new(side: Side, argv: Vec<String>, size: PtySize) -> Self {
        Self {
            side,
            argv,
            size,
            parser: vt100::Parser::new(size.rows, size.cols, 0),
            process: None,
            ended: None,
            clipboard: OscScan::default(),
            pending_out: Vec::new(),
            pending_off: 0,
        }
    }

    fn master_fd(&self) -> RawFd {
        self.process.as_ref().map_or(-1, |process| process.master_fd)
    }

    fn has_pending(&self) -> bool {
        self.pending_off < self.pending_out.len()
    }

    fn start(&mut self) {
        if let Err(err) = self.stop() {
            self.ended = Some(format!("stopping the last run: {err}"));
            return;
        }
        self.parser = vt100::Parser::new(self.size.rows, self.size.cols, 0);
        self.clipboard = OscScan::default();
        match Process::spawn(&self.argv, self.size) {
            Ok(process) => {
                self.process = Some(process);
                self.ended = None;
            }
            Err(err) => self.ended = Some(format!("{err:#}")),
        }
    }

    fn close_reason(&mut self, error: Option<String>) -> String {
        if let Some(error) = error {
            return format!("read error: {error}");
        }
        let Some(process) = self.process.as_mut() else {
            return "exited".to_string();
        };
        let deadline = Instant::now() + EXIT_REAP_WAIT;
        loop {
            match process.child.try_wait() {
                Ok(Some(status)) if !status.success() => {
                    return format!("exit {}", status.exit_code());
                }
                Ok(Some(_)) => return "exited".to_string(),
                Ok(None) => {
                    if Instant::now() >= deadline {
                        return "exited".to_string();
                    }
                    thread::sleep(EXIT_REAP_POLL);
                }
                Err(err) => return format!("wait failed: {err}"),
            }
        }
    }

    fn drain_output(&mut self, collect_osc: bool) -> DrainResult {
        let mut result = DrainResult {
            got_output: false,
            changed: false,
            may_have_more: false,
        };
        let fd = self.master_fd();
        if fd < 0 {
            return result;
        }
        let mut reads = 0usize;
        let mut total_bytes = 0usize;
        let mut buf = [0u8; 8192];
        loop {
            if reads >= DRAIN_MAX_READS || total_bytes >= DRAIN_MAX_BYTES {
                result.may_have_more = true;
                break;
            }
            reads += 1;
            match read_eintr(fd, &mut buf) {
                Ok(0) => {
                    let reason = self.close_reason(None);
                    self.end(reason);
                    result.changed = true;
                    break;
                }
                Ok(n) => {
                    let chunk = &buf[..n];
                    if collect_osc {
                        self.clipboard.scan(chunk);
                    }
                    self.parser.process(chunk);
                    total_bytes += n;
                    result.got_output = true;
                    result.changed = true;
                }
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => break,
                // EIO is how Linux reports the last writer closing the PTY.
                Err(err) if err.raw_os_error() == Some(libc::EIO) => {
                    let reason = self.close_reason(None);
                    self.end(reason);
                    result.changed = true;
                    break;
                }
                Err(err) => {
                    let reason = self.close_reason(Some(err.to_string()));
                    self.end(reason);
                    result.changed = true;
                    break;
                }
            }
        }
        result
    }

    fn push_pending_bounded(&mut self, bytes: &[u8]) {
        if self.pending_off > 0 {
            self.pending_out.drain(..self.pending_off);
            self.pending_off = 0;
        }
        let avail = PENDING_OUT_MAX.saturating_sub(self.pending_out.len());
        if avail > 0 {
            let take = bytes.len().min(avail);
            self.pending_out.extend_from_slice(&bytes[..take]);
        }
    }

    /// Flushes queued outbound bytes; returns true if the pane ended on a write error.
    fn flush_pending(&mut self) -> bool {
        let fd = self.master_fd();
        if fd < 0 || !self.has_pending() {
            return false;
        }
        while self.pending_off < self.pending_out.len() {
            match write_eintr(fd, &self.pending_out[self.pending_off..]) {
                Ok(0) => {
                    self.end("write error: short write".to_string());
                    return true;
                }
                Ok(n) => {
                    self.pending_off += n;
                }
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                    if self.pending_off > 4096 && self.pending_off >= self.pending_out.len() / 2 {
                        self.pending_out.drain(..self.pending_off);
                        self.pending_off = 0;
                    }
                    return false;
                }
                Err(err) => {
                    self.end(format!("write error: {err}"));
                    return true;
                }
            }
        }
        self.pending_out.clear();
        self.pending_off = 0;
        if self.pending_out.capacity() > 65536 {
            self.pending_out.shrink_to(4096);
        }
        false
    }

    /// Writes bytes to the PTY master without blocking; returns true if the pane ended on error.
    fn write(&mut self, bytes: &[u8]) -> bool {
        let fd = self.master_fd();
        if fd < 0 || bytes.is_empty() {
            return false;
        }
        if self.has_pending() {
            self.push_pending_bounded(bytes);
            return self.flush_pending();
        }
        let mut off = 0usize;
        while off < bytes.len() {
            match write_eintr(fd, &bytes[off..]) {
                Ok(0) => {
                    self.end("write error: short write".to_string());
                    return true;
                }
                Ok(n) => off += n,
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                    self.push_pending_bounded(&bytes[off..]);
                    return false;
                }
                Err(err) => {
                    self.end(format!("write error: {err}"));
                    return true;
                }
            }
        }
        false
    }

    /// The program is done for: stop it, so Enter restarts it, and show why.
    fn end(&mut self, reason: String) {
        self.ended = Some(match self.stop() {
            Ok(()) => reason,
            Err(err) => format!("{reason}; {err}"),
        });
    }

    fn resize(&mut self, area: Rect) {
        self.size = pty_size_for_area(area);
        self.parser.set_size(self.size.rows, self.size.cols);
        if let Some(master) = self.process.as_mut().and_then(|p| p.master.as_mut()) {
            if let Err(err) = master.resize(self.size) {
                self.end(format!("resize error: {err:#}"));
            }
        }
    }

    /// Stops the program if it runs.
    fn stop(&mut self) -> Result<(), String> {
        self.pending_out.clear();
        self.pending_off = 0;
        match self.process.take() {
            Some(mut process) => process.stop(),
            None => Ok(()),
        }
    }
}

/// Picks OSC 52 (clipboard) sequences out of a pane's output, which may split them
/// across reads, for the host to pass on to its own terminal.
#[derive(Default)]
struct OscScan {
    /// The sequence so far: empty, a lone ESC, or an OSC from `ESC ]` on.
    pending: Vec<u8>,
    /// Whole OSC 52 sequences not yet passed on.
    found: Vec<Vec<u8>>,
}

fn is_valid_osc52(seq: &[u8]) -> bool {
    let Some(rest) = seq.strip_prefix(b"\x1b]52;") else {
        return false;
    };
    let body = if let Some(b) = rest.strip_suffix(b"\x07") {
        b
    } else if let Some(b) = rest.strip_suffix(b"\x1b\\") {
        b
    } else {
        return false;
    };
    if body
        .iter()
        .any(|&b| b < 0x20 || (0x7f..=0x9f).contains(&b))
    {
        return false;
    }
    let Some(semi) = body.iter().position(|&b| b == b';') else {
        return false;
    };
    let sel = &body[..semi];
    let b64 = &body[semi + 1..];
    if !sel
        .iter()
        .all(|&b| matches!(b, b'c' | b'p' | b's' | b'0'..=b'7'))
    {
        return false;
    }
    !b64.is_empty()
        && b64
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))
}

impl OscScan {
    fn scan(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            let in_osc = self.pending.starts_with(b"\x1b]");
            if !in_osc {
                match (self.pending.as_slice(), byte) {
                    (_, 0x1b) => {
                        self.pending.clear();
                        self.pending.push(byte);
                    }
                    ([0x1b], b']') => self.pending.push(byte),
                    _ => self.pending.clear(),
                }
                continue;
            }
            let after_esc = self.pending.last() == Some(&0x1b);
            self.pending.push(byte);
            // BEL or ST (ESC \) ends an OSC; ESC followed by anything else cancels it.
            if byte == 0x07 || (after_esc && byte == b'\\') {
                if self.found.len() < OSC_MAX_QUEUED && is_valid_osc52(&self.pending) {
                    self.found.push(std::mem::take(&mut self.pending));
                } else {
                    self.pending.clear();
                }
            } else if (after_esc && byte != 0x1b) || self.pending.len() > OSC_MAX {
                self.pending.clear();
            }
        }
    }

    fn take(&mut self) -> Vec<Vec<u8>> {
        std::mem::take(&mut self.found)
    }
}

fn poll_fds(fds: &mut [libc::pollfd], timeout_ms: i32) -> io::Result<i32> {
    // SAFETY: `fds` is a valid mutable slice of `libc::pollfd`.
    let rc = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, timeout_ms) };
    if rc < 0 {
        let err = io::Error::last_os_error();
        if err.kind() == io::ErrorKind::Interrupted {
            return Ok(0);
        }
        return Err(err);
    }
    Ok(rc)
}

/// Starts both panes as the screen does, at the pane sizes of this terminal (or of
/// the serial console without one), and checks that each program draws and is still
/// running once its output goes quiet.
fn run_smoke(args: &Args) -> Result<()> {
    let (columns, rows) = if io::stdout().is_terminal() {
        size().context("read terminal size")?
    } else {
        SMOKE_CONSOLE
    };
    let areas = screen_layout(Rect::new(0, 0, columns, rows)).panes;
    let mut panes = [Side::Left, Side::Right].map(|side| {
        let mut pane = Pane::new(
            side,
            args.panes[side.index()].clone(),
            pty_size_for_area(areas[side.index()]),
        );
        pane.start();
        pane
    });

    let deadline = Instant::now() + SMOKE_TIMEOUT;
    let mut last_output: [Option<Instant>; 2] = [None, None];
    let mut more_output = false;
    let ready_events = libc::POLLIN | libc::POLLHUP | libc::POLLERR | libc::POLLNVAL;
    loop {
        let now = Instant::now();
        let settled = |side: usize| {
            panes[side].ended.is_some()
                || last_output[side].is_some_and(|at| now.saturating_duration_since(at) >= SMOKE_QUIET)
        };
        if now >= deadline || (settled(0) && settled(1)) {
            break;
        }
        let timeout_ms = if more_output {
            0
        } else {
            let mut wait_until = deadline;
            for (side, last) in last_output.iter().enumerate() {
                if !settled(side) {
                    if let Some(at) = last {
                        wait_until = wait_until.min(*at + SMOKE_QUIET);
                    }
                }
            }
            let remaining = wait_until.saturating_duration_since(now);
            if remaining.is_zero() {
                0
            } else {
                remaining
                    .as_nanos()
                    .div_ceil(1_000_000)
                    .min(i32::MAX as u128) as i32
            }
        };
        let mut fds = [
            libc::pollfd {
                fd: panes[0].master_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: panes[1].master_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        poll_fds(&mut fds, timeout_ms).context("poll pane PTYs")?;
        more_output = false;
        for (side, pfd) in fds.iter().enumerate() {
            if pfd.revents & ready_events != 0 {
                let drained = panes[side].drain_output(false);
                if drained.got_output {
                    last_output[side] = Some(Instant::now());
                }
                if drained.may_have_more {
                    more_output = true;
                }
            }
        }
    }

    let mut report = Vec::new();
    let mut failed = false;
    for pane in &mut panes {
        let screen = pane.parser.screen().contents();
        let problem = match (&pane.ended, screen.trim().is_empty()) {
            (Some(reason), _) => Some(format!("ended ({reason})")),
            (None, true) => Some(format!("drew nothing in {}s", SMOKE_TIMEOUT.as_secs())),
            (None, false) => None,
        };
        let stopped = pane.stop();
        let size = format!("{}x{}", pane.size.cols, pane.size.rows);
        match (problem, stopped) {
            (None, Ok(())) => report.push(format!("{}={} ({size})", pane.side.name(), pane.argv[0])),
            (problem, stopped) => {
                failed = true;
                let mut why: Vec<String> = problem.into_iter().collect();
                why.extend(stopped.err());
                report.push(format!(
                    "{} pane `{}` ({size}): {}\nscreen:\n{}",
                    pane.side.name(),
                    pane.argv.join(" "),
                    why.join("; "),
                    tail(screen.trim_end())
                ));
            }
        }
    }
    if failed {
        bail!("split-smoke: failed on a {columns}x{rows} console\n{}", report.join("\n"));
    }
    println!("{SMOKE_OK} {}", report.join(" "));
    Ok(())
}

fn tail(s: &str) -> &str {
    const MAX: usize = 4000;
    let mut start = s.len().saturating_sub(MAX);
    while !s.is_char_boundary(start) {
        start += 1;
    }
    &s[start..]
}

fn run_ui(args: &Args) -> Result<()> {
    // Dropped in reverse: terminal is restored first while SIGPIPE is still ignored,
    // then previous signal handlers and the SIGWINCH pipe are restored.
    let signals = Signals::install()?;
    let _restore = TerminalRestore;
    install_panic_hook();
    enable_raw_mode().context("enable raw mode")?;
    execute!(io::stdout(), EnterAlternateScreen).context("enter alternate screen")?;
    let mut terminal =
        Terminal::new(CrosstermBackend::new(io::stdout())).context("create terminal backend")?;
    terminal.clear().context("clear terminal")?;

    let (mut columns, mut rows) = size().context("read terminal size")?;
    let areas = screen_layout(Rect::new(0, 0, columns, rows)).panes;
    let mut panes = [Side::Left, Side::Right].map(|side| {
        let mut pane = Pane::new(
            side,
            args.panes[side.index()].clone(),
            pty_size_for_area(areas[side.index()]),
        );
        pane.start();
        pane
    });
    let mut focus = Side::Left;
    let mut cache = DrawCache::default();
    let mut dirty = true;
    let mut more_output = false;
    let ready_events = libc::POLLIN | libc::POLLHUP | libc::POLLERR | libc::POLLNVAL;

    'ui: loop {
        if EXIT_SIGNAL.load(Ordering::Relaxed) != 0 {
            break;
        }
        if dirty {
            terminal
                .draw(|frame| draw(frame, &panes, focus, &mut cache))
                .context("draw")?;
            dirty = false;
        }

        let pane_events = |pane: &Pane| {
            if pane.has_pending() {
                libc::POLLIN | libc::POLLOUT
            } else {
                libc::POLLIN
            }
        };
        let mut fds = [
            libc::pollfd {
                fd: libc::STDIN_FILENO,
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: signals.winch_read_fd,
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: panes[0].master_fd(),
                events: pane_events(&panes[0]),
                revents: 0,
            },
            libc::pollfd {
                fd: panes[1].master_fd(),
                events: pane_events(&panes[1]),
                revents: 0,
            },
        ];
        let timeout_ms = if more_output { 0 } else { INPUT_WAIT_MS };
        poll_fds(&mut fds, timeout_ms).context("poll terminal events")?;
        if EXIT_SIGNAL.load(Ordering::Relaxed) != 0 {
            break;
        }
        more_output = false;

        if fds[1].revents != 0 {
            signals.drain_winch();
            if let Ok((new_cols, new_rows)) = size() {
                if new_cols != columns || new_rows != rows {
                    columns = new_cols;
                    rows = new_rows;
                    let areas = screen_layout(Rect::new(0, 0, columns, rows)).panes;
                    for pane in &mut panes {
                        pane.resize(areas[pane.side.index()]);
                    }
                }
            }
            cache.mark_all_dirty();
            dirty = true;
        }

        for side in 0..2 {
            let revents = fds[2 + side].revents;
            if revents & ready_events != 0 {
                let pane = &mut panes[side];
                let drained = pane.drain_output(true);
                if drained.changed {
                    for sequence in pane.clipboard.take() {
                        let backend = terminal.backend_mut();
                        backend
                            .write_all(&sequence)
                            .and_then(|()| backend.flush())
                            .context("pass a pane's clipboard write to the terminal")?;
                    }
                    cache.pane_dirty[side] = true;
                    dirty = true;
                }
                if drained.may_have_more {
                    more_output = true;
                }
            }
            if revents & libc::POLLOUT != 0 && panes[side].flush_pending() {
                cache.pane_dirty[side] = true;
                dirty = true;
            }
        }

        if fds[0].revents != 0 {
            if fds[0].revents & libc::POLLIN == 0
                && fds[0].revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0
            {
                break;
            }
            while event::poll(Duration::ZERO).context("poll terminal events")? {
                match event::read().context("read terminal event")? {
                    Event::Key(key) if key.kind != KeyEventKind::Release => match host_key(&key) {
                        Some(HostKey::Quit) => break 'ui,
                        Some(HostKey::Switch) => {
                            focus = focus.other();
                            cache.pane_dirty = [true, true];
                            dirty = true;
                        }
                        None => {
                            let idx = focus.index();
                            let pane = &mut panes[idx];
                            if pane.process.is_none() && key.code == KeyCode::Enter {
                                pane.start();
                                cache.pane_dirty[idx] = true;
                                cache.bar_dirty = true;
                                dirty = true;
                            } else if let Some(bytes) = key_bytes(key) {
                                if pane.write(&bytes) {
                                    cache.pane_dirty[idx] = true;
                                    cache.bar_dirty = true;
                                    dirty = true;
                                }
                            }
                        }
                    },
                    Event::Paste(text) => {
                        let idx = focus.index();
                        if panes[idx].write(text.as_bytes()) {
                            cache.pane_dirty[idx] = true;
                            cache.bar_dirty = true;
                            dirty = true;
                        }
                    }
                    Event::Resize(new_cols, new_rows) => {
                        columns = new_cols;
                        rows = new_rows;
                        let areas = screen_layout(Rect::new(0, 0, columns, rows)).panes;
                        for pane in &mut panes {
                            pane.resize(areas[pane.side.index()]);
                        }
                        cache.mark_all_dirty();
                        dirty = true;
                    }
                    _ => {}
                }
            }
        }
    }
    let errors: Vec<String> = panes
        .iter_mut()
        .filter_map(|pane| pane.stop().err().map(|err| format!("{} pane: {err}", pane.side.name())))
        .collect();
    if !errors.is_empty() {
        bail!("stopping the panes: {}", errors.join("; "));
    }
    Ok(())
}

/// Compared as the byte the key sends: terminals report some control characters
/// under another name (0x1D, Ctrl-], arrives as Ctrl-5).
fn host_key(key: &KeyEvent) -> Option<HostKey> {
    let bytes = key_bytes(*key)?;
    HOST_KEYS
        .iter()
        .find(|(_, ch, _, _)| control_byte(*ch).is_some_and(|byte| bytes == [byte]))
        .map(|(host_key, ..)| *host_key)
}

/// The byte an xterm sends for Ctrl-`c`.
fn control_byte(c: char) -> Option<u8> {
    match c.to_ascii_lowercase() {
        ' ' | '@' | '2' => Some(0),
        c @ '3'..='7' => Some(c as u8 - b'3' + 0x1b),
        '8' | '?' => Some(0x7f),
        c @ ('a'..='z' | '[' | '\\' | ']' | '^' | '_') => Some(c as u8 & 0x1f),
        _ => None,
    }
}

/// Per-pane and keybar rendered caches so unchanged panes and the key bar skip
/// re-rendering between frames while still supplying ratatui's double buffer.
struct DrawCache {
    area: Rect,
    panes: [Buffer; 2],
    footer: Buffer,
    pane_dirty: [bool; 2],
    bar_dirty: bool,
    prev_focus: Option<Side>,
    prev_ended: [Option<String>; 2],
}

impl Default for DrawCache {
    fn default() -> Self {
        Self {
            area: Rect::default(),
            panes: [Buffer::empty(Rect::default()), Buffer::empty(Rect::default())],
            footer: Buffer::empty(Rect::default()),
            pane_dirty: [true, true],
            bar_dirty: true,
            prev_focus: None,
            prev_ended: [None, None],
        }
    }
}

impl DrawCache {
    fn mark_all_dirty(&mut self) {
        self.pane_dirty = [true, true];
        self.bar_dirty = true;
    }
}

fn blit_buffer(dst: &mut Buffer, src: &Buffer) {
    let area = src.area;
    if area.width == 0 || area.height == 0 {
        return;
    }
    let dst_w = usize::from(dst.area.width);
    let src_w = usize::from(area.width);
    let dx = usize::from(area.x.saturating_sub(dst.area.x));
    let dy = usize::from(area.y.saturating_sub(dst.area.y));
    for row in 0..usize::from(area.height) {
        let s0 = row * src_w;
        let d0 = (dy + row) * dst_w + dx;
        dst.content[d0..d0 + src_w].clone_from_slice(&src.content[s0..s0 + src_w]);
    }
}

fn draw(frame: &mut Frame, panes: &[Pane; 2], focus: Side, cache: &mut DrawCache) {
    let frame_area = frame.area();
    let layout = screen_layout(frame_area);
    if cache.area != frame_area {
        cache.area = frame_area;
        cache.panes = [
            Buffer::empty(layout.panes[0]),
            Buffer::empty(layout.panes[1]),
        ];
        cache.footer = Buffer::empty(layout.footer);
        cache.mark_all_dirty();
    }
    if cache.prev_focus != Some(focus) {
        cache.prev_focus = Some(focus);
        cache.pane_dirty = [true, true];
    }
    if cache.prev_ended[0] != panes[0].ended || cache.prev_ended[1] != panes[1].ended {
        cache.prev_ended = [panes[0].ended.clone(), panes[1].ended.clone()];
        cache.bar_dirty = true;
    }

    let buffer = frame.buffer_mut();
    for (idx, pane) in panes.iter().enumerate() {
        let area = layout.panes[idx];
        if cache.pane_dirty[idx] {
            cache.panes[idx].reset();
            let focused = pane.side == focus;
            let screen = pane.parser.screen();
            render_screen(&mut cache.panes[idx], screen, area, !focused);
            cache.pane_dirty[idx] = false;
        }
        blit_buffer(buffer, &cache.panes[idx]);
    }
    if cache.bar_dirty {
        cache.footer.reset();
        draw_key_bar(&mut cache.footer, layout.footer, panes);
        cache.bar_dirty = false;
    }
    blit_buffer(buffer, &cache.footer);

    for pane in panes {
        if pane.side != focus || pane.process.is_none() {
            continue;
        }
        let screen = pane.parser.screen();
        if !screen.hide_cursor() {
            let area = layout.panes[pane.side.index()];
            let (row, col) = screen.cursor_position();
            if row < area.height && col < area.width {
                frame.set_cursor_position(Position::new(area.x + col, area.y + row));
            }
        }
    }
}

/// Writes `screen`'s cells directly into `buffer`, skipping intermediate line/span allocations.
fn render_screen(buffer: &mut Buffer, screen: &vt100::Screen, area: Rect, dim: bool) {
    let (rows, cols) = screen.size();
    let max_rows = rows.min(area.height);
    let max_cols = cols.min(area.width);
    for row in 0..max_rows {
        let y = area.y + row;
        for col in 0..max_cols {
            let Some(cell) = screen.cell(row, col) else {
                continue;
            };
            if cell.is_wide_continuation() {
                continue;
            }
            let x = area.x + col;
            let style = cell_style(cell, dim);
            let wide = cell.is_wide();
            if wide && col + 1 >= area.width {
                buffer[(x, y)].set_symbol(" ").set_style(style);
                continue;
            }
            let contents = cell.contents();
            let symbol = if contents.is_empty() {
                " "
            } else {
                contents.as_str()
            };
            buffer[(x, y)].set_symbol(symbol).set_style(style);
            if wide {
                buffer[(x + 1, y)].reset();
            }
        }
    }
}

/// The bottom row on the palette's sunken surface: the host's keys as keycaps at the right, and
/// at the left what a pane whose program ended says, with Enter to restart it.
fn draw_key_bar(buffer: &mut Buffer, area: Rect, panes: &[Pane; 2]) {
    let surface = Style::default().fg(look().label).bg(look().bar);
    for x in area.left()..area.right() {
        buffer[(x, area.y)].set_symbol(" ").set_style(surface);
    }
    let cap = Style::default().fg(look().text).bg(look().rule);
    let width: usize = HOST_KEYS
        .iter()
        .map(|(_, _, key, action)| key.chars().count() + 2 + 1 + action.chars().count() + 2)
        .sum::<usize>()
        .saturating_sub(2);
    let mut x = area.right().saturating_sub(width as u16).max(area.left());
    let keys_start = x;
    for (index, (_, _, key, action)) in HOST_KEYS.iter().enumerate() {
        if index > 0 {
            x = put(buffer, x, area, "  ", surface);
        }
        x = put(buffer, x, area, " ", cap);
        x = put(buffer, x, area, key, cap);
        x = put(buffer, x, area, " ", cap);
        x = put(buffer, x, area, " ", surface);
        x = put(buffer, x, area, action, surface);
    }
    let notice: Vec<String> = panes
        .iter()
        .filter_map(|pane| {
            pane.ended
                .as_ref()
                .map(|reason| format!("{} ended ({reason})", pane.side.title()))
        })
        .collect();
    if notice.is_empty() {
        return;
    }
    let room = usize::from(keys_start.saturating_sub(area.left())).saturating_sub(3);
    if room <= 1 {
        return;
    }
    let warn = Style::default().fg(look().warn).bg(look().bar);
    let text = format!("{}.  Enter restarts", notice.join(", "));
    if text.chars().count() > room {
        let end_x = put_chars(buffer, area.left() + 1, area, &text, room.saturating_sub(1), warn);
        put(buffer, end_x, area, "…", warn);
    } else {
        put(buffer, area.left() + 1, area, &text, warn);
    }
}

/// Writes up to `limit` chars of `text` on the bar's row from column `x` without allocating.
fn put_chars(
    buffer: &mut Buffer,
    x: u16,
    area: Rect,
    text: &str,
    limit: usize,
    style: Style,
) -> u16 {
    let room = usize::from(area.right().saturating_sub(x)).min(limit);
    let end_byte = text
        .char_indices()
        .nth(room)
        .map_or(text.len(), |(idx, _)| idx);
    let (end, _) = buffer.set_stringn(x, area.y, &text[..end_byte], room, style);
    end
}

/// Writes `text` on the bar's row from column `x`, stopping at the bar's end, and
/// returns the column after it.
fn put(buffer: &mut Buffer, x: u16, area: Rect, text: &str, style: Style) -> u16 {
    let room = usize::from(area.right().saturating_sub(x));
    put_chars(buffer, x, area, text, room, style)
}

/// A cell's style; when `dim`, its foreground faded toward its background (the
/// palette's surface where the cell sets none; a default foreground counts as its text).
fn cell_style(cell: &vt100::Cell, dim: bool) -> Style {
    let mut fg = color(cell.fgcolor());
    let mut bg = color(cell.bgcolor());
    if cell.inverse() {
        std::mem::swap(&mut fg, &mut bg);
    }
    if dim {
        let toward = bg.and_then(rgb_of).unwrap_or(rgb_of(look().surface).unwrap_or_default());
        let from = fg.and_then(rgb_of).unwrap_or(rgb_of(look().text).unwrap_or_default());
        fg = Some(fade(from, toward));
    }
    let mut style = Style::default();
    if let Some(fg) = fg {
        style = style.fg(fg);
    }
    if let Some(bg) = bg {
        style = style.bg(bg);
    }
    if cell.bold() {
        style = style.add_modifier(Modifier::BOLD);
    }
    if cell.italic() {
        style = style.add_modifier(Modifier::ITALIC);
    }
    if cell.underline() {
        style = style.add_modifier(Modifier::UNDERLINED);
    }
    style
}

/// `from` moved `DIM_PERCENT` of the way to `toward`.
fn fade(from: (u8, u8, u8), toward: (u8, u8, u8)) -> Color {
    let mix = |a: u8, b: u8| {
        let (a, b) = (i32::from(a), i32::from(b));
        (a + (b - a) * i32::from(DIM_PERCENT) / 100) as u8
    };
    Color::Rgb(
        mix(from.0, toward.0),
        mix(from.1, toward.1),
        mix(from.2, toward.2),
    )
}

/// The RGB of a colour the emulator reports (xterm's palette for indexed ones).
fn rgb_of(color: Color) -> Option<(u8, u8, u8)> {
    match color {
        Color::Rgb(r, g, b) => Some((r, g, b)),
        Color::Indexed(idx) => Some(match idx {
            0..=15 => {
                const BASE: [(u8, u8, u8); 16] = [
                    (0, 0, 0),
                    (205, 0, 0),
                    (0, 205, 0),
                    (205, 205, 0),
                    (0, 0, 238),
                    (205, 0, 205),
                    (0, 205, 205),
                    (229, 229, 229),
                    (127, 127, 127),
                    (255, 0, 0),
                    (0, 255, 0),
                    (255, 255, 0),
                    (92, 92, 255),
                    (255, 0, 255),
                    (0, 255, 255),
                    (255, 255, 255),
                ];
                BASE[usize::from(idx)]
            }
            16..=231 => {
                let n = idx - 16;
                let level = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
                (level(n / 36), level(n / 6 % 6), level(n % 6))
            }
            _ => {
                let grey = 8 + (idx - 232) * 10;
                (grey, grey, grey)
            }
        }),
        _ => None,
    }
}

fn color(color: vt100::Color) -> Option<Color> {
    match color {
        vt100::Color::Default => None,
        vt100::Color::Idx(idx) => Some(Color::Indexed(idx)),
        vt100::Color::Rgb(r, g, b) => Some(Color::Rgb(r, g, b)),
    }
}

fn pty_size_for_area(area: Rect) -> PtySize {
    let (cols, rows) = pane_terminal_size(area);
    PtySize {
        rows,
        cols,
        pixel_width: 0,
        pixel_height: 0,
    }
}

/// The bytes an xterm sends for `key`. Keys an xterm has no sequence for (media
/// keys, lone modifiers) give `None`.
fn key_bytes(key: KeyEvent) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    if key.modifiers.contains(KeyModifiers::ALT) {
        out.push(0x1b);
    }
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let csi_modified = |code: char| format!("\x1b[1;5{code}").into_bytes();
    let sequence: Vec<u8> = match key.code {
        KeyCode::Char(c) if ctrl && control_byte(c).is_some() => vec![control_byte(c)?],
        KeyCode::Left if ctrl => csi_modified('D'),
        KeyCode::Right if ctrl => csi_modified('C'),
        KeyCode::Up if ctrl => csi_modified('A'),
        KeyCode::Down if ctrl => csi_modified('B'),
        KeyCode::Char(c) => c.to_string().into_bytes(),
        KeyCode::Enter => b"\r".to_vec(),
        KeyCode::Tab => b"\t".to_vec(),
        KeyCode::BackTab => b"\x1b[Z".to_vec(),
        KeyCode::Backspace => vec![0x7f],
        KeyCode::Esc => vec![0x1b],
        KeyCode::Left => b"\x1b[D".to_vec(),
        KeyCode::Right => b"\x1b[C".to_vec(),
        KeyCode::Up => b"\x1b[A".to_vec(),
        KeyCode::Down => b"\x1b[B".to_vec(),
        KeyCode::Home => b"\x1b[H".to_vec(),
        KeyCode::End => b"\x1b[F".to_vec(),
        KeyCode::PageUp => b"\x1b[5~".to_vec(),
        KeyCode::PageDown => b"\x1b[6~".to_vec(),
        KeyCode::Delete => b"\x1b[3~".to_vec(),
        KeyCode::Insert => b"\x1b[2~".to_vec(),
        KeyCode::F(n @ 1..=4) => vec![0x1b, b'O', b'P' + (n - 1)],
        KeyCode::F(n @ 5..=12) => {
            let code = [15, 17, 18, 19, 20, 21, 23, 24][usize::from(n - 5)];
            format!("\x1b[{code}~").into_bytes()
        }
        _ => return None,
    };
    out.extend(sequence);
    Some(out)
}

fn install_panic_hook() {
    let previous = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        restore_terminal();
        previous(info);
    }));
}

/// Leaves raw mode and the alternate screen; a failure is reported on stderr, which
/// is all that is left by then.
fn restore_terminal() {
    if let Err(err) = disable_raw_mode() {
        eprintln!("install-split: leaving raw mode failed: {err}");
    }
    if let Err(err) = execute!(io::stdout(), LeaveAlternateScreen, crossterm::cursor::Show) {
        eprintln!("install-split: leaving the alternate screen failed: {err}");
    }
}

struct TerminalRestore;

impl Drop for TerminalRestore {
    fn drop(&mut self) {
        restore_terminal();
    }
}
