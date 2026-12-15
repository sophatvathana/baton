//! Two real daemons talking over QUIC on localhost, with fake input/clipboard backends.

use baton::clip::ClipItem;
use baton::config::{Config, Paths, PeerConfig};
use baton::daemon::{self, Options};
use baton::ipc::{self, Request, Response, Status};
use baton::net::Identity;
use baton::platform::fake::Fake;
use baton::platform::Route;
use baton::proto::{Input, KeyState};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

struct Machine {
    _dir: tempfile::TempDir,
    paths: Paths,
    fake: Fake,
    addr: SocketAddr,
    fp: String,
}

fn free_addr() -> SocketAddr {
    let s = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    s.local_addr().unwrap()
}

fn machine() -> Machine {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::under(dir.path().to_path_buf());
    let fp = Identity::load_or_create(&paths.config_dir).unwrap().fingerprint;
    Machine { _dir: dir, paths, fake: Fake::default(), addr: free_addr(), fp }
}

fn write_config(m: &Machine, name: &str, capture: bool, peer: Option<(&str, &Machine)>) {
    let mut cfg = Config::default();
    cfg.name = name.into();
    cfg.discovery = false;
    cfg.input.capture = capture;
    cfg.displays.clear();
    cfg.osd.enabled = false;
    if let Some((pname, p)) = peer {
        cfg.peers.push(PeerConfig { name: pname.into(), fingerprint: p.fp.clone(), address: Some(p.addr.to_string()) });
    }
    cfg.save(&m.paths.config_file()).unwrap();
}

fn start(m: &Machine) {
    let opts = Options {
        paths: m.paths.clone(),
        platform: Arc::new(m.fake.clone()),
        listen: Some(m.addr),
        no_discovery: true,
    };
    tokio::spawn(async move {
        if let Err(e) = daemon::run(opts).await {
            panic!("daemon failed: {e:#}");
        }
    });
}

async fn req(m: &Machine, r: Request) -> Response {
    let sock: PathBuf = m.paths.socket.clone();
    tokio::task::spawn_blocking(move || {
        for _ in 0..50 {
            match ipc::request(&sock, &r) {
                Ok(resp) => return Ok(resp),
                Err(e) if e.to_string().contains("cannot reach") => std::thread::sleep(Duration::from_millis(100)),
                Err(e) => return Err(e),
            }
        }
        ipc::request(&sock, &r)
    })
    .await
    .unwrap()
    .unwrap_or_else(|e| Response::Error { message: e.to_string() })
}

async fn status(m: &Machine) -> Status {
    match req(m, Request::Status).await {
        Response::Status(s) => s,
        other => panic!("unexpected {other:?}"),
    }
}

async fn wait_for<F: Fn(&Status) -> bool>(m: &Machine, what: &str, f: F) -> Status {
    for _ in 0..100 {
        let s = status(m).await;
        if f(&s) {
            return s;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("timed out waiting for: {what}\n{:#?}", status(m).await);
}

async fn wait_until(what: &str, f: impl Fn() -> bool) {
    for _ in 0..100 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("timed out waiting for: {what}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn switch_input_clipboard_and_failover() {
    let pc = machine();
    let mac = machine();
    write_config(&pc, "pc", true, Some(("mac", &mac)));
    write_config(&mac, "mac", false, Some(("pc", &pc)));
    start(&pc);
    start(&mac);

    wait_for(&pc, "pc connected", |s| s.peers.iter().any(|p| p.connected)).await;
    let s = wait_for(&mac, "mac connected and agrees pc is active", |s| s.peers.iter().any(|p| p.connected) && s.active == "pc").await;
    assert_eq!(s.machines, vec!["mac".to_string(), "pc".to_string()]);

    // Switch to the Mac.
    assert_eq!(req(&pc, Request::Switch { machine: Some("mac".into()) }).await, Response::Ok);
    wait_for(&pc, "pc forwarding", |s| s.active == "mac" && s.forwarding_to.as_deref() == Some("mac")).await;
    wait_for(&mac, "mac receiving", |s| s.active == "mac" && s.receiving_from.as_deref() == Some("pc")).await;

    // Typing on the PC lands on the Mac.
    let mut router = pc.fake.router().expect("capture started");
    assert_eq!(router.key(30, KeyState::Down), Route::Remote);
    assert_eq!(router.key(30, KeyState::Up), Route::Remote);
    assert_eq!(router.motion(5, -3), Route::Remote);
    wait_until("mac got input", || mac.fake.injected().len() >= 3).await;
    // Keys keep their order on the reliable stream; motion is a datagram and may overtake them.
    let got = mac.fake.injected();
    let keys: Vec<_> = got.iter().filter(|i| !i.is_lossy()).cloned().collect();
    assert_eq!(keys, vec![Input::Key { code: 30, state: KeyState::Down }, Input::Key { code: 30, state: KeyState::Up }]);
    assert!(got.contains(&Input::Motion { dx: 5, dy: -3 }));

    // Clipboard both ways, without ping-pong.
    pc.fake.local_copy(ClipItem::text("hello from pc"));
    wait_until("mac clipboard", || mac.fake.clipboard().and_then(|c| c.text_str().map(str::to_string)).as_deref() == Some("hello from pc")).await;
    mac.fake.local_copy(ClipItem::text("hello from mac"));
    wait_until("pc clipboard", || pc.fake.clipboard().and_then(|c| c.text_str().map(str::to_string)).as_deref() == Some("hello from mac")).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    match req(&pc, Request::ClipboardHistory).await {
        Response::History { entries } => {
            assert_eq!(entries.len(), 2, "{entries:#?}");
            assert_eq!(entries[0].origin, "mac");
        }
        other => panic!("{other:?}"),
    }

    // Secrets never leave the machine.
    pc.fake.local_copy(ClipItem { secret: true, ..ClipItem::text("hunter2") });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(mac.fake.clipboard().unwrap().text_str(), Some("hello from mac"));

    // Hotkey: switching back releases nothing stuck and stops forwarding.
    assert_eq!(router.key(baton::keys::KEY_LEFTCTRL, KeyState::Down), Route::Remote);
    assert_eq!(req(&pc, Request::Switch { machine: Some("pc".into()) }).await, Response::Ok);
    wait_for(&mac, "mac released", |s| s.active == "pc" && s.receiving_from.is_none()).await;
    wait_until("release all on mac", || mac.fake.injected().contains(&Input::ReleaseAll)).await;
    assert_eq!(router.key(baton::keys::KEY_LEFTCTRL, KeyState::Up), Route::Drop);
    assert_eq!(router.key(30, KeyState::Down), Route::Local);

    // Failover: Mac disappears while active → PC takes control back on its own.
    assert_eq!(req(&pc, Request::Switch { machine: None }).await, Response::Ok);
    wait_for(&pc, "forwarding again", |s| s.forwarding_to.is_some()).await;
    assert_eq!(req(&mac, Request::Shutdown).await, Response::Ok);
    let s = wait_for(&pc, "pc took control back", |s| s.active == "pc" && s.forwarding_to.is_none()).await;
    assert!(!s.peers[0].connected);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pairing_with_codes() {
    let a = machine();
    let b = machine();
    write_config(&a, "alpha", false, None);
    write_config(&b, "beta", false, None);
    start(&a);
    start(&b);

    assert_eq!(req(&b, Request::PairStart { address: None }).await, Response::Ok);
    assert_eq!(req(&a, Request::PairStart { address: Some(b.addr.to_string()) }).await, Response::Ok);

    let sa = wait_for(&a, "prompt on a", |s| !s.pending_pairs.is_empty()).await;
    let sb = wait_for(&b, "prompt on b", |s| !s.pending_pairs.is_empty()).await;
    let pa = &sa.pending_pairs[0];
    let pb = &sb.pending_pairs[0];
    assert_eq!(pa.code, pb.code, "both sides must show the same code");
    assert_eq!(pa.name, "beta");
    assert_eq!(pb.name, "alpha");

    assert_eq!(req(&a, Request::PairRespond { fingerprint: pa.fingerprint.clone(), accept: true }).await, Response::Ok);
    assert_eq!(req(&b, Request::PairRespond { fingerprint: pb.fingerprint.clone(), accept: true }).await, Response::Ok);

    wait_for(&a, "a paired", |s| s.peers.iter().any(|p| p.name == "beta" && p.connected)).await;
    wait_for(&b, "b paired", |s| s.peers.iter().any(|p| p.name == "alpha" && p.connected)).await;
    let cfg = Config::load(&a.paths.config_file()).unwrap();
    assert_eq!(cfg.peers[0].fingerprint, b.fp);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unpaired_machines_are_rejected() {
    let a = machine();
    let b = machine();
    write_config(&a, "alpha", true, None);
    // b knows a's address, but a never paired with b.
    write_config(&b, "beta", false, Some(("alpha", &a)));
    start(&a);
    start(&b);
    tokio::time::sleep(Duration::from_secs(8)).await;
    let s = status(&a).await;
    assert!(s.peers.is_empty());
    assert_eq!(s.machines, vec!["alpha".to_string()]);
    let s = status(&b).await;
    assert!(!s.peers[0].connected);
}

/// A Mac that goes to sleep sends no close: it just goes silent. Control must come home
/// well before the QUIC idle timeout (2 s).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn silent_peer_returns_control_quickly() {
    let pc = machine();
    let mac = machine();
    write_config(&pc, "pc", true, Some(("mac", &mac)));
    write_config(&mac, "mac", false, Some(("pc", &pc)));
    start(&pc);
    // The Mac lives on its own runtime so it can be frozen without saying goodbye.
    let mac_rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    {
        let _g = mac_rt.enter();
        start(&mac);
    }

    wait_for(&pc, "pc connected", |s| s.peers.iter().any(|p| p.connected)).await;
    wait_for(&mac, "mac agrees pc is active", |s| s.peers.iter().any(|p| p.connected) && s.active == "pc").await;
    assert_eq!(req(&pc, Request::Switch { machine: Some("mac".into()) }).await, Response::Ok);
    wait_for(&pc, "pc forwarding", |s| s.forwarding_to.as_deref() == Some("mac")).await;
    // Stays in control while the Mac answers, even with no input flowing.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(status(&pc).await.forwarding_to.as_deref(), Some("mac"));

    let t = std::time::Instant::now();
    mac_rt.shutdown_background();
    wait_for(&pc, "pc took control back", |s| s.active == "pc" && s.forwarding_to.is_none()).await;
    let took = t.elapsed();
    assert!(took < Duration::from_millis(1700), "took {took:?}");
    let mut router = pc.fake.router().expect("capture started");
    assert_eq!(router.key(30, KeyState::Down), Route::Local);
}
