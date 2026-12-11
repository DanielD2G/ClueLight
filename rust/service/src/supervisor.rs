//! Service supervisor; the child is the Rust streaming executable in the active session.

use crate::{
    process::{Process, Signal},
    tasks,
};
use anyhow::{Context, Result};
use std::{
    ffi::OsString,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use windows::Win32::Foundation::DBG_TERMINATE_PROCESS;
use windows_service::{
    define_windows_service,
    service::{
        ServiceControl, ServiceControlAccept, ServiceExitCode, ServiceState, ServiceStatus,
        ServiceType, SessionChangeReason,
    },
    service_control_handler::{self, ServiceControlHandlerResult},
    service_dispatcher,
};
/// The service's name, kept from Apollo for migration compatibility; setup
/// and the host use the same (`butterpollo_windows::service::NAME`).
pub const NAME: &str = "ApolloService";
/// The exit code with which the host asks to be started again at once
/// (`butterpollo_windows::service::RESTART_EXIT_CODE`).
pub const RESTART_EXIT_CODE: u32 = 75;

#[derive(Default)]
struct RestartPolicy {
    failures: std::collections::VecDeque<Instant>,
}
/// How long failures count toward the restart cap: five failures inside
/// it mean the host cannot start (or stay up) and restarting it again
/// only churns. A session change resets the count (the user signing in
/// may have fixed what ailed the previous session's host).
const FAILURE_WINDOW: Duration = Duration::from_secs(300);
const FAILURE_CAP: usize = 5;
impl RestartPolicy {
    /// Count one failure (a crash, a Windows termination, a wedged host
    /// the watchdog ended, a launch that failed): the delay before the
    /// next start, or `None` when the cap is reached and restarting
    /// stops. The first failures retry in a second, a run of them in
    /// thirty.
    fn failure(&mut self, now: Instant) -> Option<Duration> {
        self.failures
            .retain(|failure| now.duration_since(*failure) < FAILURE_WINDOW);
        self.failures.push_back(now);
        if self.failures.len() >= FAILURE_CAP {
            None
        } else if self.failures.len() >= 3 {
            Some(Duration::from_secs(30))
        } else {
            Some(Duration::from_secs(1))
        }
    }
    fn exited(&mut self, code: u32, now: Instant) -> Option<Duration> {
        match code {
            // A clean exit stops the service, as it always has.
            0 => None,
            // The host asked for this restart itself; it is not a failure.
            RESTART_EXIT_CODE => Some(Duration::ZERO),
            // Every other ending - a crash or Windows terminating the
            // host - counts the same way toward the cap.
            _ => self.failure(now),
        }
    }
}

/// The restart-limit marker's path in the profile directory
/// (`crate::installed_profile()`, the host's `--config-dir`): the host reads
/// and deletes this same file at startup to surface the give-up once (see
/// `surface_service_restart_limit` in the host's `server.rs`).
fn restart_limit_marker(config: &std::path::Path) -> std::path::PathBuf {
    config.join("service-restart-limit.json")
}

/// Why restarting stopped, recorded for the host to surface at its next
/// start: the marker file in the profile directory says how often the host
/// failed. The give-up breaks the supervision loop, so nothing here revives
/// hosting on its own (no session-change listener remains): only restarting
/// the service itself (or Windows) starts the host again.
fn record_restart_limit(config: &std::path::Path, failures: usize, cause: &str) {
    tracing::error!(
        failures,
        cause,
        "the service host kept failing; the service stops restarting it. Restart the Rubylight service (or Windows) to host again"
    );
    let marker = restart_limit_marker(config);
    let body = format!("{{\"failures\":{failures},\"cause\":{cause:?},\"restarted\":false}}\n");
    if let Err(error) = std::fs::write(&marker, body) {
        tracing::error!(%error, "the restart-limit marker could not be written");
    }
}

/// A host that now starts cleanly ends the previous give-up episode: its
/// stale marker (if the host itself did not already surface and delete it)
/// is cleared here, on spawn success only — never on the give-up itself,
/// which is what writes it.
fn clear_restart_limit(config: &std::path::Path) {
    match std::fs::remove_file(restart_limit_marker(config)) {
        Ok(()) => {
            tracing::info!("the stale restart-limit marker was cleared; the host started again")
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            tracing::warn!(%error, "the stale restart-limit marker could not be removed")
        }
    }
}

/// How long the host's session journal may go without a heartbeat before
/// the host counts as wedged: three of its 60 s beats
/// (`session_state::HEARTBEAT_MS` in the host crate), so a host merely
/// busy for a minute is left alone.
const HEARTBEAT_STALE_MS: u64 = 180_000;

/// The supervisor's view of the host's journal heartbeat: watches the
/// `last_seen_unix_ms` a live session's journal beats with, through the
/// session file the host already writes. Only the states in which the
/// host ticks while a session runs are watched (preparing, launching,
/// streaming, stopping); a suspended or idle host beats nothing and is
/// never declared wedged, and neither is a host with no journal at all.
#[derive(Default)]
struct HeartbeatWatch {
    beat: Option<u64>,
    unchanged_since: Option<Instant>,
}
impl HeartbeatWatch {
    fn restarted(&mut self) {
        *self = Self::default();
    }
    /// Notes the journal's current beat (`None` for no journal, a journal
    /// without a beat yet, or an unwatched state) and whether the host is
    /// wedged: the same beat, already old, unchanged for the whole stale
    /// window. `now` is the loop's clock, `now_ms` the wall clock the
    /// beat itself uses.
    fn stale(&mut self, beat: Option<u64>, watched: bool, now_ms: u64, now: Instant) -> bool {
        let Some(beat) = beat.filter(|beat| *beat > 0) else {
            self.beat = None;
            self.unchanged_since = None;
            return false;
        };
        if !watched {
            self.beat = Some(beat);
            self.unchanged_since = None;
            return false;
        }
        if self.beat != Some(beat) {
            self.beat = Some(beat);
            self.unchanged_since = Some(now);
            return false;
        }
        let unchanged = self.unchanged_since.is_some_and(|since| {
            now.duration_since(since) > Duration::from_millis(HEARTBEAT_STALE_MS)
        });
        unchanged && now_ms.saturating_sub(beat) > HEARTBEAT_STALE_MS
    }
}

/// The host journal's last heartbeat and whether its state is one whose
/// host ticks (`None` when there is no readable journal).
fn journal_beat(config: &std::path::Path) -> Option<(u64, bool)> {
    let bytes = std::fs::read(config.join("session.json")).ok()?;
    let journal: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    let beat = journal.get("last_seen_unix_ms")?.as_u64()?;
    let watched = matches!(
        journal.get("state")?.as_str()?,
        "preparing" | "launching" | "streaming" | "stopping"
    );
    Some((beat, watched))
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        })
}

fn shutdown_child(process: Process) {
    let started = Instant::now();
    match process.shutdown_host() {
        Ok(outcome) => tracing::info!(
            pid = process.pid,
            elapsed_ms = started.elapsed().as_millis(),
            ?outcome,
            "service host stopped"
        ),
        Err(error) => {
            tracing::error!(pid=process.pid, %error, "service host shutdown failed; closing its owned job")
        }
    }
}
define_windows_service!(ffi_main, service_main);
pub fn run() -> Result<()> {
    service_dispatcher::start(NAME, ffi_main)?;
    Ok(())
}
fn service_main(_args: Vec<OsString>) {
    if let Err(e) = supervise() {
        tracing::error!(error=%e,"Windows service failed");
    }
}
fn status(state: ServiceState, checkpoint: u32) -> ServiceStatus {
    ServiceStatus {
        service_type: ServiceType::OWN_PROCESS,
        current_state: state,
        controls_accepted: if state == ServiceState::Running {
            ServiceControlAccept::STOP
                | ServiceControlAccept::SHUTDOWN
                | ServiceControlAccept::SESSION_CHANGE
        } else {
            ServiceControlAccept::empty()
        },
        exit_code: ServiceExitCode::Win32(0),
        checkpoint,
        wait_hint: if checkpoint != 0 {
            Duration::from_secs(25)
        } else {
            Duration::ZERO
        },
        process_id: None,
    }
}
/// Wait up to `timeout` for a worker that ends with the service.
fn join_bounded(worker: std::thread::JoinHandle<()>, timeout: Duration, what: &str) {
    let started = Instant::now();
    while !worker.is_finished() && started.elapsed() < timeout {
        std::thread::sleep(Duration::from_millis(50));
    }
    if worker.is_finished() {
        let _ = worker.join();
    } else {
        tracing::warn!("{what} did not end with the service");
    }
}

/// Whether a change of `session` may be the user signing in at the console
/// (session `console`), when what a Nucleus Co-op session left is put back
/// ([`tasks::restore_nucleus`]). Another user signing in remotely leaves the
/// console's session as it is.
fn signs_in(reason: SessionChangeReason, session: u32, console: u32) -> bool {
    session == console
        && matches!(
            reason,
            SessionChangeReason::SessionLogon | SessionChangeReason::ConsoleConnect
        )
}
/// When the Nucleus Co-op restore ([`tasks::restore_nucleus`]) that a sign-in
/// asked for runs: on a worker, so that a stop, the host's exit or a session
/// change is handled while it runs, and only while a host runs. A request
/// waits for a restore that runs to finish, then runs again, since the
/// sign-in came after that one began. A host launched while one is due puts
/// it back itself as it starts (rust/host/src/service_tasks.rs), which serves
/// the request.
#[derive(Default)]
struct RestoreDue(bool);
impl RestoreDue {
    fn requested(&mut self) {
        self.0 = true;
    }
    fn launched(&mut self) {
        self.0 = false;
    }
    /// Whether to start the restore now: it is due, a host runs (`host`) and no
    /// restore runs (`running`).
    fn start(&mut self, host: bool, running: bool) -> bool {
        let start = self.0 && host && !running;
        if start {
            self.0 = false;
        }
        start
    }
}

fn supervise() -> Result<()> {
    let stop = Arc::new(AtomicBool::new(false));
    let event_stop = stop.clone();
    let wake = Arc::new(Signal::new()?);
    let event_wake = wake.clone();
    // Set once as the service stops, never reset: it ends the tasks that run
    // and the driver watch.
    let stopping = Arc::new(Signal::new()?);
    let event_stopping = stopping.clone();
    // Due as the user signs in at the console while a host runs; a host puts
    // back what an earlier one left as it starts (service_tasks.rs).
    let restore = Arc::new(AtomicBool::new(false));
    let event_restore = restore.clone();
    let reporter = service_control_handler::register(NAME, move |control| match control {
        ServiceControl::Stop | ServiceControl::Shutdown => {
            event_stop.store(true, Ordering::Release);
            let _ = event_stopping.set();
            let _ = event_wake.set();
            ServiceControlHandlerResult::NoError
        }
        ServiceControl::SessionChange(change) => {
            let console = crate::process::console_session();
            if signs_in(change.reason, change.notification.session_id, console) {
                event_restore.store(true, Ordering::Release);
            }
            let _ = event_wake.set();
            ServiceControlHandlerResult::NoError
        }
        ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
        _ => ServiceControlHandlerResult::NotImplemented,
    })?;
    struct ReportStopped(
        windows_service::service_control_handler::ServiceStatusHandle,
        bool,
    );
    impl Drop for ReportStopped {
        fn drop(&mut self) {
            if !self.1 {
                let mut failed = status(ServiceState::Stopped, 0);
                failed.exit_code = ServiceExitCode::Win32(1067);
                let _ = self.0.set_service_status(failed);
            }
        }
    }
    let mut cleanup = ReportStopped(reporter, false);
    reporter.set_service_status(status(ServiceState::StartPending, 1))?;
    let executable = std::env::current_exe()?
        .parent()
        .context("service directory unavailable")?
        .join("butterpollo.exe");
    let config = crate::installed_profile();
    // Interfaces come from bind_address and address_family (IPv4 by default).
    let args = vec![
        OsString::from("--config-dir"),
        config.clone().into_os_string(),
    ];
    reporter.set_service_status(status(ServiceState::Running, 0))?;
    tracing::info!(
        version = crate::SERVICE_VERSION,
        "Rubylight service started"
    );
    // An update that power loss or a crash interrupted is rolled back (or,
    // stopped before it changed a file, recorded as failed) before a host starts.
    if let Some(install) = executable.parent() {
        match crate::update_recovery::recover(&config, install) {
            Ok(Some(outcome)) => tracing::warn!(outcome, "interrupted update ended"),
            Ok(None) => {}
            // The host still starts: it serves the console that reports the
            // failure, and the next start or setup tries again. Stopping the
            // service here would leave no host at all, even for an unreadable
            // record.
            Err(error) => tracing::error!(
                error = %format!("{error:#}"),
                "rolling back an interrupted update failed"
            ),
        }
    }
    let driver_repair = executable
        .parent()
        .and_then(|install| crate::driver_watch::watch(install, &executable, stopping.clone()));
    let mut child: Option<Process> = None;
    let mut session = u32::MAX;
    let mut restart = RestartPolicy::default();
    let mut heartbeat = HeartbeatWatch::default();
    let mut retry_at = Instant::now();
    let mut due = RestoreDue::default();
    // The restore's worker, and whether it still runs: it clears the flag,
    // then wakes this loop.
    let mut restorer: Option<std::thread::JoinHandle<()>> = None;
    let restoring = Arc::new(AtomicBool::new(false));
    loop {
        wake.reset()?;
        if stop.load(Ordering::Acquire) {
            break;
        }
        let current = crate::process::console_session();
        if current != session {
            if let Some(process) = child.take() {
                shutdown_child(process);
            }
            session = current;
            restart = RestartPolicy::default();
            retry_at = Instant::now();
        }
        if let Some(process) = &child
            && let Some(code) = process.exit_code()?
        {
            child = None;
            let now = Instant::now();
            let Some(delay) = restart.exited(code, now) else {
                // A clean exit stops the service; any other ending that
                // reaches here exhausted the restart cap.
                if code != 0 {
                    record_restart_limit(&config, restart.failures.len(), "host exit");
                }
                stop.store(true, Ordering::Release);
                break;
            };
            if code == RESTART_EXIT_CODE {
                tracing::info!("host requested a restart");
            } else if code == DBG_TERMINATE_PROCESS.0 as u32 {
                tracing::info!(
                    code,
                    retry_seconds = delay.as_secs(),
                    "Windows terminated the host; retrying the console session"
                );
            } else {
                tracing::warn!(
                    code,
                    retry_seconds = delay.as_secs(),
                    "host exited unexpectedly"
                );
            }
            retry_at = now + delay;
        }
        // A live-but-wedged host never exits, so the exit check above
        // cannot see it: its session journal stops beating instead. End
        // it (the journal makes the restart safe: the next host reports
        // the interrupted session) and count it as a failure.
        if let Some(process) = &child {
            let beat = journal_beat(&config);
            let wedged = heartbeat.stale(
                beat.map(|(beat, _)| beat),
                beat.is_some_and(|(_, watched)| watched),
                now_ms(),
                Instant::now(),
            );
            if wedged {
                tracing::error!(
                    pid = process.pid,
                    "the host's session journal stopped beating; it is wedged and will be restarted"
                );
                let process = child.take().expect("child checked above");
                shutdown_child(process);
                match restart.failure(Instant::now()) {
                    Some(delay) => retry_at = Instant::now() + delay,
                    None => {
                        record_restart_limit(&config, restart.failures.len(), "wedged host");
                        stop.store(true, Ordering::Release);
                        break;
                    }
                }
            }
        }
        // As the user signs in while a host runs: a session it runs holds its
        // file's lock, and the restore skips it. Without a host, the next one
        // puts it back as it starts.
        if restore.swap(false, Ordering::AcqRel) {
            due.requested();
        }
        let running = restoring.load(Ordering::Acquire);
        if !running && let Some(worker) = restorer.take() {
            let _ = worker.join();
        }
        if due.start(child.is_some(), running) {
            restoring.store(true, Ordering::Release);
            let (host, profile) = (executable.clone(), config.clone());
            let (stopping, wake, restoring) = (stopping.clone(), wake.clone(), restoring.clone());
            restorer = Some(std::thread::spawn(move || {
                tasks::restore_nucleus(&host, &profile, &stopping);
                restoring.store(false, Ordering::Release);
                let _ = wake.set();
            }));
        }
        // A stop can arrive while a host shuts down above; a new host would
        // only delay it.
        if child.is_none()
            && session != u32::MAX
            && Instant::now() >= retry_at
            && !stop.load(Ordering::Acquire)
        {
            match Process::spawn_host(&executable, &args, executable.parent(), session) {
                Ok(process) => {
                    tracing::info!(pid = process.pid, session, "service host launched");
                    child = Some(process);
                    heartbeat.restarted();
                    due.launched();
                    clear_restart_limit(&config);
                }
                Err(e) => {
                    tracing::warn!(error=%e,"service host launch failed");
                    // A host that cannot even start counts toward the same
                    // cap as one that crashes: five in the window and the
                    // service stops restarting it instead of churning.
                    match restart.failure(Instant::now()) {
                        Some(delay) => {
                            retry_at = Instant::now() + delay.max(Duration::from_secs(5))
                        }
                        None => {
                            record_restart_limit(&config, restart.failures.len(), "host launch");
                            stop.store(true, Ordering::Release);
                            break;
                        }
                    }
                }
            }
        }
        let mut handles = vec![wake.raw()];
        let timeout = if let Some(process) = &child {
            handles.push(process.handle());
            // Not infinite: the loop must wake to check the host's
            // heartbeat (a wedged host never exits, so its handle alone
            // would wait forever).
            5_000
        } else if session == u32::MAX {
            1000
        } else {
            retry_at
                .saturating_duration_since(Instant::now())
                .as_millis()
                .min(u128::from(u32::MAX - 1)) as u32
        };
        // SAFETY: The event and optional child own these handles throughout the wait.
        if unsafe {
            windows::Win32::System::Threading::WaitForMultipleObjects(&handles, false, timeout)
        } == windows::Win32::Foundation::WAIT_FAILED
        {
            return Err(windows::core::Error::from_thread().into());
        }
    }
    reporter.set_service_status(status(ServiceState::StopPending, 1))?;
    // Also when the host's exit stopped the service: the tasks that run end.
    let _ = stopping.set();
    if let Some(process) = child.take() {
        shutdown_child(process);
    }
    // The restore's task has ended with its job; its worker reads what is left.
    if let Some(worker) = restorer.take() {
        join_bounded(worker, Duration::from_secs(10), "the co-op restore");
    }
    if let Some(worker) = driver_repair {
        join_bounded(worker, Duration::from_secs(10), "the driver watch");
    }
    // All process and job handles are released before SCM observes STOPPED.
    reporter.set_service_status(status(ServiceState::Stopped, 0))?;
    cleanup.1 = true;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_sign_in_at_the_console_puts_back_what_nucleus_left() {
        assert!(signs_in(SessionChangeReason::SessionLogon, 1, 1));
        assert!(signs_in(SessionChangeReason::ConsoleConnect, 2, 2));
        // Someone signing in over Remote Desktop.
        assert!(!signs_in(SessionChangeReason::SessionLogon, 3, 1));
        for reason in [
            SessionChangeReason::SessionLock,
            SessionChangeReason::SessionUnlock,
            SessionChangeReason::SessionLogoff,
            SessionChangeReason::RemoteConnect,
            SessionChangeReason::ConsoleDisconnect,
        ] {
            assert!(!signs_in(reason, 1, 1), "{reason:?}");
        }
    }
    #[test]
    fn the_restore_runs_only_with_a_host_and_no_request_is_lost() {
        let mut due = RestoreDue::default();
        assert!(!due.start(true, false), "nothing asked for it");
        // A sign-in while no host runs: no restore without a host.
        due.requested();
        assert!(!due.start(false, false));
        assert!(!due.start(false, false));
        // It stays due until the host that is launched next, which puts it
        // back itself as it starts.
        assert!(due.0);
        due.launched();
        assert!(!due.start(true, false));
        // A sign-in while a host runs starts it once.
        due.requested();
        assert!(due.start(true, false));
        assert!(!due.start(true, true));
        // Another while it runs waits for it, then runs again.
        due.requested();
        assert!(!due.start(true, true));
        assert!(!due.start(true, true));
        assert!(due.start(true, false));
        assert!(!due.start(true, false));
        // One that comes while a restore runs and the host restarts goes to
        // the new host (restores take the journal's lock in turn).
        due.requested();
        assert!(!due.start(false, true));
        assert!(!due.start(false, false));
        due.launched();
        assert!(!due.start(true, false));
    }
    #[test]
    fn windows_termination_counts_toward_the_same_cap_as_a_crash() {
        let mut policy = RestartPolicy::default();
        let now = Instant::now();
        // A Windows termination is a failure like any crash: quick
        // retries first, then the backoff, then the cap stops restarts.
        let expected = [
            Some(Duration::from_secs(1)),
            Some(Duration::from_secs(1)),
            Some(Duration::from_secs(30)),
            Some(Duration::from_secs(30)),
            None,
        ];
        for (second, want) in expected.iter().enumerate() {
            assert_eq!(
                policy.exited(
                    DBG_TERMINATE_PROCESS.0 as u32,
                    now + Duration::from_secs(second as u64)
                ),
                *want,
                "termination {second}"
            );
        }
        assert_eq!(policy.failures.len(), FAILURE_CAP);
    }
    #[test]
    fn requested_restarts_do_not_trigger_crash_backoff_or_stop_the_service() {
        let mut policy = RestartPolicy::default();
        let now = Instant::now();
        for second in 0..10 {
            assert_eq!(
                policy.exited(RESTART_EXIT_CODE, now + Duration::from_secs(second)),
                Some(Duration::ZERO)
            );
        }
        assert!(policy.failures.is_empty());
        assert_eq!(
            policy.exited(1, now + Duration::from_secs(10)),
            Some(Duration::from_secs(1))
        );
        assert_eq!(policy.exited(0, now + Duration::from_secs(11)), None);
    }
    #[test]
    fn repeated_crashes_back_off_and_old_failures_expire() {
        let mut policy = RestartPolicy::default();
        let now = Instant::now();
        for second in 0..3 {
            let expected = if second == 2 { 30 } else { 1 };
            assert_eq!(
                policy.exited(1, now + Duration::from_secs(second)),
                Some(Duration::from_secs(expected))
            );
        }
        assert_eq!(
            policy.exited(RESTART_EXIT_CODE, now + Duration::from_secs(3)),
            Some(Duration::ZERO)
        );
        assert_eq!(policy.failures.len(), 3);
        // Within the five-minute window the failures still count (and a
        // fourth backs off without yet reaching the cap).
        assert_eq!(
            policy.exited(1, now + Duration::from_secs(62)),
            Some(Duration::from_secs(30))
        );
        assert_eq!(policy.failures.len(), 4);
        // Once every failure is older than the window, the count restarts.
        assert_eq!(
            policy.exited(1, now + Duration::from_secs(62 + 301)),
            Some(Duration::from_secs(1))
        );
        assert_eq!(policy.failures.len(), 1);
    }
    #[test]
    fn a_wedged_hosts_beat_is_stale_only_when_watched_and_unchanged() {
        let mut watch = HeartbeatWatch::default();
        let started = Instant::now();
        let beat = 1_000_000u64;
        // First sighting: never stale, however old the beat already is.
        assert!(!watch.stale(Some(beat), true, beat + 10 * HEARTBEAT_STALE_MS, started));
        // The same beat, unchanged past the window and itself old: stale.
        assert!(watch.stale(
            Some(beat),
            true,
            beat + HEARTBEAT_STALE_MS + 1,
            started + Duration::from_millis(HEARTBEAT_STALE_MS + 1)
        ));
        // A new beat clears it.
        assert!(!watch.stale(Some(beat + 60_000), true, beat + 120_000, started));
        // An unwatched state (suspended, say) beats nothing and is never
        // stale, however old its journal's last beat is.
        let mut suspended = HeartbeatWatch::default();
        assert!(!suspended.stale(Some(beat), false, beat + 10 * HEARTBEAT_STALE_MS, started));
        assert!(!suspended.stale(
            Some(beat),
            false,
            beat + 20 * HEARTBEAT_STALE_MS,
            started + Duration::from_secs(3600)
        ));
        // No journal at all: nothing to watch.
        assert!(!suspended.stale(None, false, beat, started));
        assert!(!suspended.stale(Some(0), true, beat, started));
    }
    #[test]
    fn the_restart_limit_marker_is_recorded_and_cleared_on_a_clean_start() {
        let dir = std::env::temp_dir().join(format!(
            "rubylight-restart-limit-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let marker = restart_limit_marker(&dir);
        assert_eq!(marker, dir.join("service-restart-limit.json"));
        assert!(!marker.exists());
        // Clearing nothing is not an error.
        clear_restart_limit(&dir);
        record_restart_limit(&dir, 5, "host exit");
        let body = std::fs::read_to_string(&marker).unwrap();
        assert!(body.contains("\"failures\":5"), "{body}");
        assert!(body.contains("\"restarted\":false"), "{body}");
        // A successful spawn clears the stale marker from the last episode.
        clear_restart_limit(&dir);
        assert!(!marker.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
