//! Tests the greetd adapter against a scripted fake greetd on a Unix socket.
//! No root, no real greetd, no display.
//!
//! The fake follows greetd's real behavior (read from its source): there is one global slot for the
//! session being configured, an error does NOT clear it, and the client has to send `CancelSession`.

use crema_core::{
    auth::{AuthBackend, AuthError, AuthSession, Next, Notice, NoticeKind, Prompt, Turn},
    greetd::GreetdBackend,
    sessions::SessionEntry,
};
use greetd_ipc::{AuthMessageType, ErrorType, Request, Response, codec::SyncCodec};
use std::{
    fs,
    io::Read,
    os::unix::net::{UnixListener, UnixStream},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};
use zeroize::Zeroizing;

static COUNTER: AtomicUsize = AtomicUsize::new(0);

/// A fake greetd. Each accepted connection runs the script on its own thread; assertions in the script
/// fail the test via `finish()`. Drop the client's sessions before `finish()` so scripts see the
/// connections close.
struct Fake {
    path: PathBuf,
    server: Option<JoinHandle<()>>,
}

impl Fake {
    /// One connection.
    fn start(script: impl Fn(&mut UnixStream) + Send + Sync + 'static) -> Self {
        Self::start_many(1, move |_, s| script(s))
    }

    /// `count` connections; the script gets the connection's index (0, 1, ...).
    fn start_many(count: usize, script: impl Fn(usize, &mut UnixStream) + Send + Sync + 'static) -> Self {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!("crema-greetd-{}-{n}.sock", std::process::id()));
        let _ = fs::remove_file(&path);
        let listener = UnixListener::bind(&path).unwrap();
        let script = Arc::new(script);
        let server = thread::spawn(move || {
            let mut handlers = vec![];
            for i in 0..count {
                let (mut stream, _) = listener.accept().unwrap();
                // A script waiting for a request that never comes fails instead of hanging.
                stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                let script = script.clone();
                handlers.push(thread::spawn(move || script(i, &mut stream)));
            }
            for h in handlers {
                h.join().expect("fake greetd script failed");
            }
        });
        Fake { path, server: Some(server) }
    }

    fn backend(&self) -> GreetdBackend {
        GreetdBackend::new(self.path.clone())
    }

    fn begin(&self) -> (Box<dyn AuthSession>, Turn) {
        self.backend().begin("alice").unwrap_or_else(|e| panic!("begin failed: {e}"))
    }

    fn finish(mut self) {
        self.server.take().unwrap().join().expect("fake greetd failed");
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

// ---- server-side helpers ----

fn recv(s: &mut UnixStream) -> Request {
    Request::read_from(s).expect("fake greetd: could not read request")
}

fn send(s: &mut UnixStream, r: Response) {
    r.write_to(s).expect("fake greetd: could not write response");
}

fn msg(kind: AuthMessageType, text: &str) -> Response {
    Response::AuthMessage { auth_message_type: kind, auth_message: text.to_string() }
}

fn secret(text: &str) -> Response {
    msg(AuthMessageType::Secret, text)
}

fn expect_create(s: &mut UnixStream, user: &str) {
    match recv(s) {
        Request::CreateSession { username } => assert_eq!(username, user),
        _ => panic!("expected CreateSession"),
    }
}

fn expect_response(s: &mut UnixStream, want: Option<&str>) {
    match recv(s) {
        Request::PostAuthMessageResponse { response } => assert_eq!(response.as_deref(), want),
        _ => panic!("expected PostAuthMessageResponse"),
    }
}

fn expect_cancel(s: &mut UnixStream) {
    match recv(s) {
        Request::CancelSession => {}
        _ => panic!("expected CancelSession"),
    }
}

/// greetd answers a cancel with Success whether or not a session was being configured.
fn expect_cancel_reply(s: &mut UnixStream) {
    expect_cancel(s);
    send(s, Response::Success);
}

/// Every conversation opens with a cancel (to clear a stale slot), then CreateSession.
fn expect_open(s: &mut UnixStream, user: &str) {
    expect_cancel_reply(s);
    expect_create(s, user);
}

fn expect_start(s: &mut UnixStream) {
    match recv(s) {
        Request::StartSession { cmd, env } => {
            assert_eq!(cmd, ["startplasma-wayland"]);
            assert_eq!(env, ["XDG_SESSION_TYPE=wayland", "XDG_CURRENT_DESKTOP=KDE"]);
        }
        _ => panic!("expected StartSession"),
    }
}

/// The client closed the connection without sending anything more.
fn expect_silence(s: &mut UnixStream) {
    let mut buf = [0u8; 1];
    assert_eq!(s.read(&mut buf).unwrap(), 0, "client sent data when it should have stayed silent");
}

// ---- client-side helpers ----

fn session() -> SessionEntry {
    SessionEntry {
        id: "plasma".into(),
        name: "Plasma".into(),
        cmd: vec!["startplasma-wayland".into()],
        env: vec!["XDG_SESSION_TYPE=wayland".into(), "XDG_CURRENT_DESKTOP=KDE".into()],
    }
}

fn pw(s: &str) -> Zeroizing<String> {
    Zeroizing::new(s.to_string())
}

fn prompt(text: &str, secret: bool) -> Next {
    Next::Prompt(Prompt { text: text.to_string(), secret })
}

fn notice(kind: NoticeKind, text: &str) -> Notice {
    Notice { kind, text: text.to_string() }
}

// ---- the happy paths ----

#[test]
fn password_login_starts_the_chosen_session() {
    let fake = Fake::start(|s| {
        expect_open(s, "alice");
        send(s, secret("Password: "));
        expect_response(s, Some("hunter2"));
        send(s, Response::Success);
        expect_start(s);
        send(s, Response::Success);
    });
    let (mut conv, turn) = fake.begin();
    assert_eq!(turn, Turn { notices: vec![], next: prompt("Password:", true) });
    assert_eq!(conv.answer(pw("hunter2")).unwrap().next, Next::Authenticated);
    conv.start(&session()).unwrap();
    drop(conv);
    fake.finish();
}

#[test]
fn notices_before_the_first_prompt_are_acknowledged_and_returned() {
    let fake = Fake::start(|s| {
        expect_open(s, "alice");
        send(s, msg(AuthMessageType::Info, "Welcome back"));
        expect_response(s, None);
        send(s, msg(AuthMessageType::Error, "Account expires in 3 days"));
        expect_response(s, None);
        send(s, secret("Password: "));
        expect_response(s, Some("hunter2"));
        send(s, Response::Success);
    });
    let (mut conv, turn) = fake.begin();
    assert_eq!(
        turn.notices,
        [
            notice(NoticeKind::Info, "Welcome back"),
            notice(NoticeKind::Error, "Account expires in 3 days")
        ]
    );
    assert_eq!(turn.next, prompt("Password:", true));
    assert_eq!(conv.answer(pw("hunter2")).unwrap().next, Next::Authenticated);
    drop(conv);
    fake.finish();
}

#[test]
fn second_factor_with_a_visible_prompt() {
    let fake = Fake::start(|s| {
        expect_open(s, "alice");
        send(s, secret("Password: "));
        expect_response(s, Some("hunter2"));
        send(s, msg(AuthMessageType::Visible, "Verification code: "));
        expect_response(s, Some("123456"));
        send(s, Response::Success);
        expect_start(s);
        send(s, Response::Success);
    });
    let (mut conv, _) = fake.begin();
    let turn = conv.answer(pw("hunter2")).unwrap();
    assert_eq!(turn.next, prompt("Verification code:", false));
    assert_eq!(conv.answer(pw("123456")).unwrap().next, Next::Authenticated);
    conv.start(&session()).unwrap();
    drop(conv);
    fake.finish();
}

#[test]
fn expired_password_is_changed_through_the_same_conversation() {
    let fake = Fake::start(|s| {
        expect_open(s, "alice");
        send(s, secret("Password: "));
        expect_response(s, Some("old"));
        send(s, msg(AuthMessageType::Error, "You are required to change your password immediately."));
        expect_response(s, None);
        send(s, secret("Current password: "));
        expect_response(s, Some("old"));
        send(s, secret("New password: "));
        expect_response(s, Some("new1"));
        send(s, secret("Retype new password: "));
        expect_response(s, Some("new1"));
        send(s, Response::Success);
        expect_start(s);
        send(s, Response::Success);
    });
    let (mut conv, _) = fake.begin();

    let turn = conv.answer(pw("old")).unwrap();
    assert_eq!(
        turn.notices,
        [notice(NoticeKind::Error, "You are required to change your password immediately.")]
    );
    assert_eq!(turn.next, prompt("Current password:", true));

    assert_eq!(conv.answer(pw("old")).unwrap().next, prompt("New password:", true));
    assert_eq!(conv.answer(pw("new1")).unwrap().next, prompt("Retype new password:", true));
    assert_eq!(conv.answer(pw("new1")).unwrap().next, Next::Authenticated);
    conv.start(&session()).unwrap();
    drop(conv);
    fake.finish();
}

#[test]
fn unicode_answers_arrive_intact() {
    let password = "pässwörd-日本語-🔑";
    let fake = Fake::start(move |s| {
        expect_open(s, "alice");
        send(s, secret("Password: "));
        expect_response(s, Some(password));
        send(s, Response::Success);
    });
    let (mut conv, _) = fake.begin();
    assert_eq!(conv.answer(pw(password)).unwrap().next, Next::Authenticated);
    drop(conv);
    fake.finish();
}

#[test]
fn prompt_text_from_pam_is_sanitised() {
    let fake = Fake::start(|s| {
        expect_open(s, "alice");
        send(s, msg(AuthMessageType::Info, "line one\nline two \x1b[31mred"));
        expect_response(s, None);
        send(s, secret("Pass\x07word: "));
    });
    let (conv, turn) = fake.begin();
    assert!(turn.notices[0].text.chars().all(|c| !c.is_control()), "{:?}", turn.notices[0].text);
    match turn.next {
        Next::Prompt(p) => assert!(p.text.chars().all(|c| !c.is_control()), "{:?}", p.text),
        Next::Authenticated => panic!("expected a prompt"),
    }
    drop(conv); // sends CancelSession into a connection the script has already closed: ignored
    fake.finish();
}

#[test]
fn session_words_are_quoted_because_greetd_runs_them_through_a_shell() {
    let fake = Fake::start(|s| {
        expect_open(s, "alice");
        send(s, secret("Password: "));
        expect_response(s, Some("hunter2"));
        send(s, Response::Success);
        match recv(s) {
            Request::StartSession { cmd, env } => {
                // greetd will run: exec <these, joined by spaces>
                assert_eq!(
                    cmd,
                    [
                        "'/opt/My App/run'".to_string(),
                        "--name".to_string(),
                        r"'it'\''s'".to_string(),
                        "'$(id)'".to_string(),
                        "plain-word".to_string(),
                    ]
                );
                assert_eq!(env, ["XDG_SESSION_TYPE=x11"]);
            }
            _ => panic!("expected StartSession"),
        }
        send(s, Response::Success);
    });
    let (mut conv, _) = fake.begin();
    conv.answer(pw("hunter2")).unwrap();
    let session = SessionEntry {
        id: "x11:odd".into(),
        name: "Odd".into(),
        cmd: ["/opt/My App/run", "--name", "it's", "$(id)", "plain-word"].map(String::from).to_vec(),
        env: vec!["XDG_SESSION_TYPE=x11".into()],
    };
    conv.start(&session).unwrap();
    drop(conv);
    fake.finish();
}

// ---- errors must be cancelled: greetd keeps the half-configured session otherwise ----

#[test]
fn wrong_password_is_invalid_credentials_and_the_session_is_cancelled() {
    let fake = Fake::start(|s| {
        expect_open(s, "alice");
        send(s, secret("Password: "));
        expect_response(s, Some("nope"));
        send(
            s,
            Response::Error {
                error_type: ErrorType::AuthError,
                description: "Authentication failed".into(),
            },
        );
        // The bug this guards against: without this cancel greetd keeps the session under
        // configuration, and the next attempt fails with "a session is already being configured".
        expect_cancel_reply(s);
        expect_silence(s);
    });
    let (mut conv, _) = fake.begin();
    assert_eq!(conv.answer(pw("nope")).unwrap_err(), AuthError::InvalidCredentials);
    conv.cancel(); // already cancelled: must not send a second one
    drop(conv);
    fake.finish();
}

#[test]
fn failure_in_the_middle_of_a_password_change_is_cancelled_too() {
    let fake = Fake::start(|s| {
        expect_open(s, "alice");
        send(s, secret("New password: "));
        expect_response(s, Some("a"));
        send(s, msg(AuthMessageType::Error, "Password too short"));
        expect_response(s, None);
        send(s, Response::Error { error_type: ErrorType::AuthError, description: "chauthtok".into() });
        expect_cancel_reply(s);
        expect_silence(s);
    });
    let (mut conv, _) = fake.begin();
    assert_eq!(conv.answer(pw("a")).unwrap_err(), AuthError::InvalidCredentials);
    drop(conv);
    fake.finish();
}

#[test]
fn auth_error_right_after_create_session_is_invalid_credentials_and_cancelled() {
    let fake = Fake::start(|s| {
        expect_open(s, "alice");
        send(s, Response::Error { error_type: ErrorType::AuthError, description: "denied".into() });
        expect_cancel_reply(s);
        expect_silence(s);
    });
    let r = fake.backend().begin("alice");
    assert!(matches!(r.err(), Some(AuthError::InvalidCredentials)));
    fake.finish();
}

#[test]
fn non_auth_error_is_unavailable_not_wrong_password_and_cancelled() {
    let fake = Fake::start(|s| {
        expect_open(s, "alice");
        send(s, Response::Error { error_type: ErrorType::Error, description: "internal failure".into() });
        expect_cancel_reply(s);
        expect_silence(s);
    });
    let r = fake.backend().begin("alice");
    assert!(matches!(r.err(), Some(AuthError::Unavailable(_))));
    fake.finish();
}

#[test]
fn start_session_failure_reports_greetds_reason_and_cancels_defensively() {
    let fake = Fake::start(|s| {
        expect_open(s, "alice");
        send(s, secret("Password: "));
        expect_response(s, Some("hunter2"));
        send(s, Response::Success);
        expect_start(s);
        send(
            s,
            Response::Error { error_type: ErrorType::Error, description: "cannot execute session".into() },
        );
        expect_cancel_reply(s);
        expect_silence(s);
    });
    let (mut conv, _) = fake.begin();
    conv.answer(pw("hunter2")).unwrap();
    match conv.start(&session()) {
        Err(AuthError::Unavailable(why)) => assert!(why.contains("cannot execute"), "{why}"),
        other => panic!("unexpected result: {other:?}"),
    }
    drop(conv);
    fake.finish();
}

#[test]
fn prompt_after_start_cancels_instead_of_hanging() {
    let fake = Fake::start(|s| {
        expect_open(s, "alice");
        send(s, secret("Password: "));
        expect_response(s, Some("hunter2"));
        send(s, Response::Success);
        expect_start(s);
        send(s, secret("Surprise: "));
        expect_cancel_reply(s);
        expect_silence(s);
    });
    let (mut conv, _) = fake.begin();
    conv.answer(pw("hunter2")).unwrap();
    assert!(matches!(conv.start(&session()), Err(AuthError::Unavailable(_))));
    drop(conv);
    fake.finish();
}

#[test]
fn answering_after_a_failure_is_an_error_and_sends_nothing() {
    let fake = Fake::start(|s| {
        expect_open(s, "alice");
        send(s, secret("Password: "));
        expect_response(s, Some("nope"));
        send(s, Response::Error { error_type: ErrorType::AuthError, description: "x".into() });
        expect_cancel_reply(s);
        expect_silence(s);
    });
    let (mut conv, _) = fake.begin();
    assert!(conv.answer(pw("nope")).is_err());
    assert!(matches!(conv.answer(pw("again")), Err(AuthError::Unavailable(_))));
    drop(conv);
    fake.finish();
}

// ---- cancel semantics ----

#[test]
fn cancel_sends_cancel_session_exactly_once() {
    let fake = Fake::start(|s| {
        expect_open(s, "alice");
        send(s, secret("Password: "));
        expect_cancel_reply(s);
        expect_silence(s);
    });
    let (mut conv, _) = fake.begin();
    conv.cancel();
    conv.cancel();
    drop(conv);
    fake.finish();
}

#[test]
fn dropping_an_unfinished_conversation_cancels_it() {
    let fake = Fake::start(|s| {
        expect_open(s, "alice");
        send(s, secret("Password: "));
        expect_cancel_reply(s);
    });
    let (conv, _) = fake.begin();
    drop(conv);
    fake.finish();
}

#[test]
fn a_started_session_is_not_cancelled_on_drop() {
    let fake = Fake::start(|s| {
        expect_open(s, "alice");
        send(s, secret("Password: "));
        expect_response(s, Some("hunter2"));
        send(s, Response::Success);
        expect_start(s);
        send(s, Response::Success);
        expect_silence(s);
    });
    let (mut conv, _) = fake.begin();
    conv.answer(pw("hunter2")).unwrap();
    conv.start(&session()).unwrap();
    drop(conv);
    fake.finish();
}

// ---- the single global slot ----

#[test]
fn a_stale_slot_is_cleared_first_and_an_error_reply_to_that_cancel_is_ignored() {
    let fake = Fake::start(|s| {
        // greetd answers the opening cancel with an error: the conversation must carry on regardless.
        expect_cancel(s);
        send(s, Response::Error { error_type: ErrorType::Error, description: "whatever".into() });
        expect_create(s, "alice");
        send(s, secret("Password: "));
        expect_cancel_reply(s);
    });
    let (conv, turn) = fake.begin();
    assert_eq!(turn.next, prompt("Password:", true));
    drop(conv);
    fake.finish();
}

#[test]
fn a_superseded_conversation_cannot_touch_the_newer_one() {
    let fake = Fake::start_many(2, |i, s| {
        if i == 0 {
            expect_open(s, "alice");
            send(s, secret("Password: "));
            // The first conversation is superseded by the second: it must send nothing at all.
            expect_silence(s);
        } else {
            expect_open(s, "bob");
            send(s, secret("Password: "));
            expect_response(s, Some("bobs-password"));
            send(s, Response::Success);
        }
    });
    let backend = fake.backend(); // one backend, as in the real greeter
    let (mut first, _) = backend.begin("alice").unwrap_or_else(|e| panic!("{e}"));
    let (mut second, _) = backend.begin("bob").unwrap_or_else(|e| panic!("{e}"));

    // Alice's conversation was superseded when Bob's began: its late answer would land in Bob's
    // session (greetd has one slot), so it must be refused without sending anything.
    assert!(matches!(first.answer(pw("alices-late-password")), Err(AuthError::Unavailable(_))));
    first.cancel(); // would clear bob's session if it were sent
    drop(first);

    assert_eq!(second.answer(pw("bobs-password")).unwrap().next, Next::Authenticated);
    drop(second);
    fake.finish();
}

#[test]
fn the_newest_conversation_can_still_cancel() {
    let fake = Fake::start_many(2, |i, s| {
        if i == 0 {
            expect_open(s, "alice");
            send(s, secret("Password: "));
            expect_silence(s);
        } else {
            expect_open(s, "bob");
            send(s, secret("Password: "));
            expect_cancel_reply(s);
        }
    });
    let backend = fake.backend();
    let (first, _) = backend.begin("alice").unwrap_or_else(|e| panic!("{e}"));
    let (mut second, _) = backend.begin("bob").unwrap_or_else(|e| panic!("{e}"));
    drop(first);
    second.cancel();
    drop(second);
    fake.finish();
}

// ---- connection trouble ----

#[test]
fn connection_dropped_before_the_first_prompt_is_unavailable() {
    let fake = Fake::start(|s| {
        expect_open(s, "alice");
        // the script ends: the server closes the connection without answering
    });
    let r = fake.backend().begin("alice");
    assert!(matches!(r.err(), Some(AuthError::Unavailable(_))));
    fake.finish();
}

#[test]
fn connection_dropped_after_an_answer_is_unavailable() {
    let fake = Fake::start(|s| {
        expect_open(s, "alice");
        send(s, secret("Password: "));
        expect_response(s, Some("hunter2"));
    });
    let (mut conv, _) = fake.begin();
    assert!(matches!(conv.answer(pw("hunter2")), Err(AuthError::Unavailable(_))));
    drop(conv);
    fake.finish();
}

#[test]
fn unreachable_socket_is_unavailable() {
    let backend = GreetdBackend::new(PathBuf::from("/nonexistent/crema-test/greetd.sock"));
    match backend.begin("alice").err() {
        Some(AuthError::Unavailable(why)) => assert!(why.contains("cannot reach greetd"), "{why}"),
        other => panic!("unexpected result: {other:?}"),
    }
}

#[test]
fn read_timeout_during_begin_returns_explicit_error_and_releases_gate() {
    let fake = Fake::start_many(2, |i, s| {
        if i == 0 {
            expect_open(s, "alice");
            thread::sleep(Duration::from_millis(150));
        } else {
            expect_open(s, "bob");
            send(s, secret("Password: "));
            expect_cancel_reply(s);
        }
    });
    let backend = GreetdBackend::with_timeout(fake.path.clone(), Some(Duration::from_millis(50)));
    match backend.begin("alice").err() {
        Some(AuthError::Unavailable(why)) => {
            assert!(why.contains("did not respond in time"), "{why}")
        }
        other => panic!("unexpected result: {other:?}"),
    }
    let (conv, turn) = backend.begin("bob").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(turn.next, prompt("Password:", true));
    drop(conv);
    fake.finish();
}

#[test]
fn read_timeout_during_answer_returns_explicit_error_and_releases_gate() {
    let fake = Fake::start_many(2, |i, s| {
        if i == 0 {
            expect_open(s, "alice");
            send(s, secret("Password: "));
            expect_response(s, Some("hunter2"));
            thread::sleep(Duration::from_millis(150));
        } else {
            expect_open(s, "bob");
            send(s, secret("Password: "));
            expect_cancel_reply(s);
        }
    });
    let backend = GreetdBackend::with_timeout(fake.path.clone(), Some(Duration::from_millis(50)));
    let (mut conv, _) = backend.begin("alice").unwrap_or_else(|e| panic!("{e}"));
    match conv.answer(pw("hunter2")).err() {
        Some(AuthError::Unavailable(why)) => {
            assert!(why.contains("did not respond in time"), "{why}")
        }
        other => panic!("unexpected result: {other:?}"),
    }
    drop(conv);
    let (conv2, turn) = backend.begin("bob").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(turn.next, prompt("Password:", true));
    drop(conv2);
    fake.finish();
}

#[test]
fn write_timeout_returns_explicit_error_and_releases_gate() {
    let fake = Fake::start_many(2, |i, s| {
        if i == 0 {
            expect_cancel_reply(s);
            // Stop consuming from the socket so a large CreateSession fills SO_SNDBUF and times out.
            thread::sleep(Duration::from_millis(500));
        } else {
            expect_open(s, "bob");
            send(s, secret("Password: "));
            expect_cancel_reply(s);
        }
    });
    let backend = GreetdBackend::with_timeouts(
        fake.path.clone(),
        Some(Duration::from_secs(1)),
        Duration::from_millis(50),
    );
    let oversized_user = "a".repeat(1024 * 1024);
    match backend.begin(&oversized_user).err() {
        Some(AuthError::Unavailable(why)) => {
            assert!(why.contains("did not respond in time"), "{why}")
        }
        other => panic!("unexpected result: {other:?}"),
    }
    let (conv, turn) = backend.begin("bob").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(turn.next, prompt("Password:", true));
    drop(conv);
    fake.finish();
}
