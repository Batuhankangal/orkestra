//! Thread accounting in its own test binary (own process), so that the
//! process-wide counter only sees this test's terminals.

use std::time::{Duration, Instant};

use orkestra_pty::{OpenOptions, PtyEvent, ShellKind, TerminalManager, live_threads};

fn wait_until(timeout: Duration, mut f: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    loop {
        if f() {
            return true;
        }
        if start.elapsed() >= timeout {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn no_thread_survives_close_or_exit() {
    assert_eq!(live_threads(), 0);
    let mgr = TerminalManager::new(64 * 1024);

    // Interactive shell: reader + waiter run until close.
    let id = mgr
        .open(OpenOptions {
            shell: Some(ShellKind::Cmd),
            ..Default::default()
        })
        .unwrap()
        .id;
    assert_eq!(live_threads(), 2);
    mgr.close(id).unwrap();
    // close joins both threads before returning.
    assert_eq!(live_threads(), 0, "threads leaked after close");

    // Program that exits by itself: both threads end without close.
    let mut events = mgr.events();
    let id = mgr
        .open(OpenOptions {
            program: Some("cmd.exe".into()),
            args: vec!["/c".into(), "exit".into(), "0".into()],
            ..Default::default()
        })
        .unwrap()
        .id;
    let got = wait_until(
        Duration::from_secs(10),
        || matches!(events.try_recv(), Ok(PtyEvent::Exited { id: got, .. }) if got == id),
    );
    assert!(got, "no Exited event");
    assert!(
        wait_until(Duration::from_secs(5), || live_threads() == 0),
        "threads still alive after exit: {}",
        live_threads()
    );
    assert!(mgr.get(id).is_ok());
    mgr.close(id).unwrap();

    // Dropping the manager with an open terminal frees it as well.
    let _ = mgr
        .open(OpenOptions {
            shell: Some(ShellKind::Cmd),
            ..Default::default()
        })
        .unwrap();
    drop(mgr);
    assert_eq!(live_threads(), 0, "threads leaked after manager drop");
}
