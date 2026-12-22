//! Real ConPTY tests (Windows). No network.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use orkestra_pty::{
    OpenOptions, PtyError, PtyEvent, ShellKind, TerminalId, TerminalManager, resolve_program,
};
use tokio::sync::broadcast::Receiver;
use tokio::sync::broadcast::error::TryRecvError;

const TIMEOUT: Duration = Duration::from_secs(10);

fn wait_until(timeout: Duration, mut f: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    loop {
        if f() {
            return true;
        }
        if start.elapsed() >= timeout {
            return false;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// Moves everything currently queued in `rx` into `acc`. Returns the number
/// of chunks reported as lost (lag).
fn drain(rx: &mut Receiver<Bytes>, acc: &mut Vec<u8>) -> u64 {
    let mut lost = 0;
    loop {
        match rx.try_recv() {
            Ok(b) => acc.extend_from_slice(&b),
            Err(TryRecvError::Lagged(n)) => lost += n,
            Err(TryRecvError::Empty) | Err(TryRecvError::Closed) => return lost,
        }
    }
}

fn contains(hay: &[u8], needle: &str) -> bool {
    hay.windows(needle.len()).any(|w| w == needle.as_bytes())
}

fn cmd_opts() -> OpenOptions {
    OpenOptions {
        shell: Some(ShellKind::Cmd),
        ..Default::default()
    }
}

fn screen_has_line(mgr: &TerminalManager, id: TerminalId, line: &str) -> bool {
    mgr.read_screen(id, 1000)
        .map(|s| s.text.lines().any(|l| l.trim() == line))
        .unwrap_or(false)
}

fn wait_exited(rx: &mut Receiver<PtyEvent>, id: TerminalId) -> Option<Option<i64>> {
    let start = Instant::now();
    while start.elapsed() < TIMEOUT {
        match rx.try_recv() {
            Ok(PtyEvent::Exited { id: got, exit_code }) if got == id => return Some(exit_code),
            Ok(_) | Err(TryRecvError::Lagged(_)) => {}
            Err(TryRecvError::Empty) => std::thread::sleep(Duration::from_millis(20)),
            Err(TryRecvError::Closed) => return None,
        }
    }
    None
}

// 1. echo shows up on the screen; close empties the list.
#[test]
fn cmd_echo_appears_on_screen_and_close_removes_terminal() {
    let mgr = TerminalManager::new(256 * 1024);
    let info = mgr.open(cmd_opts()).expect("open cmd");
    assert!(info.running);
    assert_eq!((info.cols, info.rows), (120, 30));
    assert!(info.pid.is_some());
    assert_eq!(mgr.list().len(), 1);

    mgr.write(info.id, b"echo orkestra-ok\r\n").expect("write");
    // The typed command line also contains the text; only a line that is
    // exactly `orkestra-ok` proves that cmd ran the echo.
    let ok = wait_until(TIMEOUT, || screen_has_line(&mgr, info.id, "orkestra-ok"));
    let screen = mgr
        .read_screen(info.id, 0)
        .map(|s| s.text)
        .unwrap_or_default();
    assert!(ok, "screen was:\n{screen}");
    assert!(!screen.contains('\x1b'), "plain text expected:\n{screen}");

    mgr.close(info.id).expect("close");
    assert!(mgr.list().is_empty());
    assert!(matches!(mgr.get(info.id), Err(PtyError::NotFound(_))));
    assert!(matches!(mgr.close(info.id), Err(PtyError::NotFound(_))));
}

// 2. two live subscribers see the same bytes; a late subscriber's replay has
// the earlier output; replay + live stream has no gap and no duplicate.
#[test]
fn two_subscribers_get_same_stream_and_late_replay_has_history() {
    let mgr = TerminalManager::new(1024 * 1024);
    let id = mgr.open(cmd_opts()).expect("open").id;
    let (replay1, mut rx1) = mgr.subscribe(id).expect("sub1");
    let (replay2, mut rx2) = mgr.subscribe(id).expect("sub2");

    mgr.write(id, b"echo marker-two-subs\r\n").expect("write");
    let (mut live1, mut live2) = (Vec::new(), Vec::new());
    let both = wait_until(TIMEOUT, || {
        drain(&mut rx1, &mut live1);
        drain(&mut rx2, &mut live2);
        contains(&live1, "marker-two-subs") && contains(&live2, "marker-two-subs")
    });
    assert!(
        both,
        "live1={:?}\nlive2={:?}",
        String::from_utf8_lossy(&live1),
        String::from_utf8_lossy(&live2)
    );
    assert!(wait_until(TIMEOUT, || screen_has_line(
        &mgr,
        id,
        "marker-two-subs"
    )));

    // Late subscriber: replay holds the earlier output.
    let (replay3, _rx3) = mgr.subscribe(id).expect("sub3");
    assert!(contains(&replay3, "marker-two-subs"));

    // replay3 is a snapshot taken after everything both receivers saw up to
    // now; stream 1 (replay + live) must start with exactly replay3.
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(drain(&mut rx1, &mut live1), 0, "receiver 1 lagged");
    assert_eq!(drain(&mut rx2, &mut live2), 0, "receiver 2 lagged");
    let mut full1 = replay1.to_vec();
    full1.extend_from_slice(&live1);
    let mut full2 = replay2.to_vec();
    full2.extend_from_slice(&live2);
    assert!(full1.len() >= replay3.len());
    assert_eq!(&full1[..replay3.len()], &replay3[..], "gap or duplicate");
    assert_eq!(full1, full2, "both subscribers must see the same bytes");

    mgr.close(id).expect("close");
}

// 3. the ring buffer is capped.
#[test]
fn ring_buffer_is_capped() {
    let mgr = TerminalManager::new(4096);
    let mut events = mgr.events();
    let id = mgr
        .open(OpenOptions {
            program: Some("cmd.exe".into()),
            args: vec![
                "/c".into(),
                "for /L %i in (1,1,1500) do @echo cap-line-%i-xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"
                    .into(),
            ],
            ..Default::default()
        })
        .expect("open")
        .id;
    let (replay0, mut rx) = mgr.subscribe(id).expect("sub");
    let mut live = Vec::new();
    let mut lost = 0;
    let start = Instant::now();
    let mut exited = None;
    while start.elapsed() < Duration::from_secs(30) {
        lost += drain(&mut rx, &mut live);
        if let Ok(PtyEvent::Exited { id: got, exit_code }) = events.try_recv() {
            if got == id {
                exited = Some(exit_code);
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    lost += drain(&mut rx, &mut live);
    assert!(exited.is_some(), "program did not exit");
    let total = replay0.len() + live.len();
    assert!(
        total > 20_000,
        "only {total} bytes produced (lost chunks: {lost})"
    );

    let (replay, _rx) = mgr.subscribe(id).expect("late sub");
    assert!(replay.len() <= 4096, "replay {} bytes", replay.len());
    assert!(replay.len() > 0);
    if lost == 0 {
        // The ring holds the newest bytes of the stream.
        let mut full = replay0.to_vec();
        full.extend_from_slice(&live);
        assert_eq!(&full[full.len() - replay.len()..], &replay[..]);
    }
    mgr.close(id).expect("close");
}

// 4. resize changes the reported size.
#[test]
fn resize_changes_size() {
    let mgr = TerminalManager::new(64 * 1024);
    let id = mgr
        .open(OpenOptions {
            cols: 80,
            rows: 24,
            ..cmd_opts()
        })
        .expect("open")
        .id;
    let before = mgr.get(id).unwrap();
    assert_eq!((before.cols, before.rows), (80, 24));

    mgr.resize(id, 100, 40).expect("resize");
    let after = mgr.get(id).unwrap();
    assert_eq!((after.cols, after.rows), (100, 40));
    let screen = mgr.read_screen(id, 0).unwrap();
    assert_eq!((screen.cols, screen.rows), (100, 40));

    assert!(matches!(mgr.resize(id, 0, 40), Err(PtyError::Io(_))));
    assert!(matches!(
        mgr.resize(9999, 10, 10),
        Err(PtyError::NotFound(9999))
    ));
    mgr.close(id).expect("close");
}

// 5. a program that exits by itself reports its exit code.
#[test]
fn self_exiting_program_emits_exited_with_code() {
    let mgr = TerminalManager::new(64 * 1024);
    let mut events = mgr.events();
    let info = mgr
        .open(OpenOptions {
            program: Some("cmd.exe".into()),
            args: vec!["/c".into(), "exit".into(), "7".into()],
            ..Default::default()
        })
        .expect("open");
    let code = wait_exited(&mut events, info.id);
    assert_eq!(code, Some(Some(7)));
    let after = mgr.get(info.id).expect("still listed until closed");
    assert!(!after.running);
    assert_eq!(after.exit_code, Some(7));
    assert!(matches!(mgr.write(info.id, b"x"), Err(PtyError::Io(_))));
    mgr.close(info.id).expect("close");
    assert!(mgr.list().is_empty());
}

fn pwsh_present() -> bool {
    let on_path = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).any(|d| d.join("pwsh.exe").is_file()))
        .unwrap_or(false);
    let installed = ["ProgramFiles", "ProgramW6432", "ProgramFiles(x86)"]
        .iter()
        .filter_map(std::env::var_os)
        .map(|b| PathBuf::from(b).join("PowerShell"))
        .filter_map(|d| std::fs::read_dir(d).ok())
        .flatten()
        .filter_map(Result::ok)
        .any(|e| e.path().join("pwsh.exe").is_file());
    on_path || installed
}

// 6. pwsh: ProgramNotFound on a machine without it (checked independently).
#[test]
fn pwsh_resolution_matches_machine() {
    let opts = OpenOptions {
        shell: Some(ShellKind::Pwsh),
        ..Default::default()
    };
    let result = resolve_program(&opts);
    if pwsh_present() {
        let (prog, args) = result.expect("pwsh present, must resolve");
        assert!(prog.to_ascii_lowercase().ends_with("pwsh.exe"));
        assert_eq!(args, vec!["-NoLogo".to_string()]);
    } else {
        match result {
            Err(PtyError::ProgramNotFound(name)) => assert_eq!(name, "pwsh.exe"),
            other => panic!("expected ProgramNotFound, got {other:?}"),
        }
        let mgr = TerminalManager::new(1024);
        assert!(matches!(mgr.open(opts), Err(PtyError::ProgramNotFound(_))));
        assert!(mgr.list().is_empty());
    }
}

// Extra: scrollback lines are included above the screen.
#[test]
fn read_screen_includes_scrollback() {
    let mgr = TerminalManager::new(256 * 1024);
    let id = mgr
        .open(OpenOptions {
            rows: 10,
            cols: 80,
            ..cmd_opts()
        })
        .expect("open")
        .id;
    mgr.write(id, b"for /L %i in (1,1,40) do @echo sb-%i\r\n")
        .expect("write");
    assert!(wait_until(TIMEOUT, || screen_has_line(&mgr, id, "sb-40")));
    let screen_only = mgr.read_screen(id, 0).unwrap();
    assert!(screen_only.text.lines().count() <= 10);
    assert!(!screen_only.text.lines().any(|l| l.trim() == "sb-1"));
    let with_history = mgr.read_screen(id, 1000).unwrap();
    let lines: Vec<&str> = with_history.text.lines().collect();
    assert!(lines.len() > 10, "{}", with_history.text);
    let pos1 = lines.iter().position(|l| l.trim() == "sb-1");
    let pos40 = lines.iter().position(|l| l.trim() == "sb-40");
    assert!(
        matches!((pos1, pos40), (Some(a), Some(b)) if a < b),
        "{}",
        with_history.text
    );
    assert!(with_history.cursor_row < 10);
    mgr.close(id).expect("close");
}

// Extra: fixed ids for restore; later ids continue above; rename; env.
#[test]
fn open_with_id_rename_env_and_shutdown() {
    let mgr: Arc<TerminalManager> = TerminalManager::new(64 * 1024);
    let a = mgr
        .open_with_id(
            50,
            OpenOptions {
                env: vec![("ORKESTRA_TERMINAL_ID".into(), "50".into())],
                title: Some("first".into()),
                ..cmd_opts()
            },
        )
        .expect("open 50");
    assert_eq!(a.id, 50);
    assert_eq!(a.title, "first");
    let b = mgr.open(cmd_opts()).expect("open next");
    assert_eq!(b.id, 51);
    assert!(matches!(
        mgr.open_with_id(50, cmd_opts()),
        Err(PtyError::Io(ref s)) if s == "id_in_use"
    ));

    mgr.rename(50, "renamed").unwrap();
    assert_eq!(mgr.get(50).unwrap().title, "renamed");

    mgr.write(50, b"echo id=%ORKESTRA_TERMINAL_ID% term=%TERM%\r\n")
        .unwrap();
    assert!(
        wait_until(TIMEOUT, || screen_has_line(
            &mgr,
            50,
            "id=50 term=xterm-256color"
        )),
        "{}",
        mgr.read_screen(50, 0).unwrap().text
    );

    let ids: Vec<TerminalId> = mgr.list().iter().map(|t| t.id).collect();
    assert_eq!(ids, vec![50, 51]);
    mgr.shutdown();
    assert!(mgr.list().is_empty());
}

/// True when `tasklist` (a tool outside this crate) still lists process `pid`.
fn pid_alive(pid: u32) -> bool {
    let out = std::process::Command::new("tasklist")
        .args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"])
        .output()
        .expect("tasklist runs");
    String::from_utf8_lossy(&out.stdout).contains(&format!("\"{pid}\""))
}

// K6: closing a terminal closes its whole process tree. The shell starts a hidden grandchild
// in its own console (it would survive the pseudo console's close); after close it is gone.
#[test]
fn close_ends_the_whole_process_tree() {
    let mgr = TerminalManager::new(256 * 1024);
    let info = mgr.open(cmd_opts()).expect("open cmd");
    let cmd = "powershell -NoProfile -Command \"$p = Start-Process ping -ArgumentList '-n','120','127.0.0.1' -WindowStyle Hidden -PassThru; 'GPID=' + $p.Id\"\r\n";
    mgr.write(info.id, cmd.as_bytes()).expect("write");
    let mut gpid = 0u32;
    let found = wait_until(Duration::from_secs(30), || {
        let text = mgr.read_screen(info.id, 1000).map(|s| s.text).unwrap_or_default();
        gpid = text
            .lines()
            .filter_map(|l| l.trim().strip_prefix("GPID="))
            .filter_map(|n| n.trim().parse().ok())
            .next()
            .unwrap_or(0);
        gpid != 0
    });
    assert!(found, "the grandchild's pid never appeared");
    assert!(pid_alive(gpid), "grandchild {gpid} must be alive before close (positive control)");
    let tree = mgr.process_ids(info.id).expect("process ids");
    assert!(tree.contains(&gpid), "grandchild {gpid} must be in the terminal's tree {tree:?}");
    assert!(tree.len() >= 2, "{tree:?}");

    let report = mgr.close(info.id).expect("close");
    assert!(report.processes >= 2, "{report:?}");
    assert_eq!(report.processes_left, 0, "{report:?}");
    let gone = wait_until(Duration::from_secs(5), || !pid_alive(gpid));
    assert!(gone, "grandchild {gpid} survived the terminal's close");
    for pid in tree {
        assert!(!pid_alive(pid), "process {pid} of the tree survived");
    }
}

/// Adım 2 karar 9b: a quiet terminal's program runs at idle priority on exactly one
/// processor (values read back from Windows); a normal terminal keeps the normal class.
#[test]
fn quiet_mode_lowers_priority_and_uses_one_processor() {
    let mgr = TerminalManager::new(64 * 1024);
    let quiet = mgr.open(OpenOptions { quiet: true, ..cmd_opts() }).expect("open quiet");
    let normal = mgr.open(cmd_opts()).expect("open normal");
    assert!(matches!(quiet.quiet.as_deref(), Some("job") | Some("process")), "{:?}", quiet.quiet);
    assert_eq!(normal.quiet, None);
    let (class, mask) = mgr.priority(quiet.id).unwrap().expect("priority of the quiet program");
    assert_eq!(class, orkestra_pty::procs::IDLE_PRIORITY_CLASS, "quiet class {class:#x}");
    assert_eq!(mask.count_ones(), 1, "quiet mask {mask:#b}");
    let (nclass, nmask) = mgr.priority(normal.id).unwrap().expect("priority of the normal program");
    assert_ne!(nclass, orkestra_pty::procs::IDLE_PRIORITY_CLASS, "a normal terminal must not be lowered");
    assert!(nmask.count_ones() > 1 || std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1) == 1);
    // A child started later inside the quiet terminal is lowered too.
    mgr.write(quiet.id, b"ping -n 30 127.0.0.1 > nul\r\n").unwrap();
    let mut child = None;
    assert!(wait_until(TIMEOUT, || {
        child = mgr.process_ids(quiet.id).unwrap().into_iter().find(|p| Some(*p) != quiet.pid);
        child.is_some()
    }));
    let (cclass, cmask) = orkestra_pty::procs::priority(child.unwrap()).expect("child priority");
    assert_eq!((cclass, cmask.count_ones()), (orkestra_pty::procs::IDLE_PRIORITY_CLASS, 1));
    mgr.close(quiet.id).unwrap();
    mgr.close(normal.id).unwrap();
}

/// Adım 2 karar 4: the core finds the terminal of a process in its tree (the program and
/// a child it started), and no terminal for a process outside every tree.
#[test]
fn terminal_of_pid_follows_the_process_tree() {
    let mgr = TerminalManager::new(64 * 1024);
    let t = mgr.open(cmd_opts()).expect("open");
    assert_eq!(mgr.terminal_of_pid(t.pid.unwrap()), Some(t.id));
    mgr.write(t.id, b"ping -n 30 127.0.0.1 > nul\r\n").unwrap();
    let mut child = None;
    assert!(wait_until(TIMEOUT, || {
        child = mgr.process_ids(t.id).unwrap().into_iter().find(|p| Some(*p) != t.pid);
        child.is_some()
    }));
    assert_eq!(mgr.terminal_of_pid(child.unwrap()), Some(t.id));
    assert_eq!(mgr.terminal_of_pid(std::process::id()), None, "the test process is in no terminal");
    // Usage of the tree: two processes, some memory, a readable processor time.
    let u = mgr.usage(t.id).unwrap();
    assert!(u.processes >= 2, "{u:?}");
    assert!(u.memory_bytes > 1024 * 1024, "{u:?}");
    mgr.close(t.id).unwrap();
}

/// The client process of a local TCP connection is found from the connection's ports.
#[test]
fn peer_pid_names_the_connecting_process() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let server_port = listener.local_addr().unwrap().port();
    let client = std::net::TcpStream::connect(("127.0.0.1", server_port)).unwrap();
    let (_conn, peer) = listener.accept().unwrap();
    assert_eq!(peer.port(), client.local_addr().unwrap().port());
    assert_eq!(orkestra_pty::procs::peer_pid(peer.port(), server_port), Some(std::process::id()));
    // A port pair with no connection gives nothing.
    assert_eq!(orkestra_pty::procs::peer_pid(peer.port(), server_port.wrapping_add(1)), None);
    // Running programs by file name, without case.
    let me = std::env::current_exe().unwrap().file_name().unwrap().to_string_lossy().to_uppercase();
    assert_eq!(orkestra_pty::procs::running(&[me.clone(), "yok-boyle-bir-program.exe".into()]).len(), 1, "{me}");
}
