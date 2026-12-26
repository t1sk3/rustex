//! Runs compilers that are programs of their own.

use std::{
    io::ErrorKind,
    process::{Child, Command},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result, bail};

/// Stops the build it was handed to.
#[derive(Clone, Default)]
pub struct Cancel(Arc<AtomicBool>);

impl Cancel {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

/// Ream is quitting: every build stops, and no new one starts.
static QUITTING: AtomicBool = AtomicBool::new(false);
/// Programs that `run` waits for.
static RUNNING: AtomicUsize = AtomicUsize::new(0);

/// Stops every build, for quitting, and waits up to `patience` for the
/// programs to end. Returns whether they all did.
pub fn stop_all(patience: Duration) -> bool {
    QUITTING.store(true, Ordering::Relaxed);
    let start = Instant::now();
    while RUNNING.load(Ordering::Relaxed) > 0 {
        if start.elapsed() > patience {
            return false;
        }
        thread::sleep(Duration::from_millis(10));
    }
    true
}

/// Counts a running program for as long as it lives.
struct Counted;

impl Counted {
    fn new() -> Self {
        RUNNING.fetch_add(1, Ordering::Relaxed);
        Self
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        RUNNING.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Keeps Windows from opening a console.
#[cfg(windows)]
const NO_WINDOW: u32 = 0x0800_0000;

/// Runs a program called `name` for people. Returns whether the command succeeded, or `None` if it was cancelled.
pub fn run(command: &mut Command, name: &str, cancel: &Cancel) -> Result<Option<bool>> {
    // latexmk starts other programs, which have to stop with it.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(command, 0);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(command, NO_WINDOW);
    let is_stopped = || cancel.is_cancelled() || QUITTING.load(Ordering::Relaxed);
    if is_stopped() {
        return Ok(None);
    }
    let _counted = Counted::new();
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) if error.kind() == ErrorKind::NotFound => {
            bail!("{name} is not installed")
        }
        Err(error) => return Err(error).with_context(|| format!("starting {name}")),
    };
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status.success()));
        }
        if is_stopped() {
            stop(&mut child);
            child.wait()?;
            return Ok(None);
        }
        thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(unix)]
fn stop(child: &mut Child) {
    use rustix::process::{Pid, Signal, kill_process_group};
    if let Some(group) = Pid::from_raw(child.id().cast_signed()) {
        kill_process_group(group, Signal::KILL).ok();
    }
}

#[cfg(windows)]
fn stop(child: &mut Child) {
    use std::process::Stdio;
    ream_toolchain::hidden("taskkill")
        .args(["/T", "/F", "/PID", &child.id().to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .ok();
    child.kill().ok();
}
