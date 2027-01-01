//! greetd backend. Speaks the greetd IPC protocol over $GREETD_SOCK, one connection per login attempt.
//!
//! Two facts about greetd drive the design here (checked against its source, not just its docs):
//!
//! * greetd has ONE slot for "the session being configured", shared by every connection. It is
//!   cleared only by an explicit `CancelSession` or by starting the session; a client disconnecting
//!   does not clear it, and neither does an error. After any error the client must cancel (the reference
//!   greeter, agreety, does), or the next `CreateSession` fails with "a session is already being configured".
//! * Because the slot is global, a stale conversation must never touch it once a newer one has begun.
//!   All operations are therefore serialised through a gate, and a conversation that has been
//!   superseded by a newer `begin` refuses to send anything.

use crate::auth::{
    AuthBackend, AuthError, AuthSession, Next, Notice, NoticeKind, Prompt, Turn, sanitize,
};
use crate::sessions::SessionEntry;
use greetd_ipc::{AuthMessageType, ErrorType, Request, Response, codec::SyncCodec};
use std::{
    error::Error as _,
    io::ErrorKind,
    os::unix::net::UnixStream,
    path::PathBuf,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use zeroize::Zeroizing;

/// Default bound on a single greetd IPC read (enough for slow PAM/2FA, prevents permanent hangs).
const DEFAULT_READ_TIMEOUT: Duration = Duration::from_secs(30);
/// Sending a small JSON frame on a local Unix socket should never stall.
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
/// A wedged greetd must not hang the login screen while we cancel.
const CANCEL_TIMEOUT: Duration = Duration::from_secs(3);

struct Gate {
    lock: Mutex<()>,
    /// Incremented by every `begin`; a conversation only acts while its own number is the latest.
    epoch: AtomicU64,
}

impl Gate {
    fn lock(&self) -> MutexGuard<'_, ()> {
        self.lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

pub struct GreetdBackend {
    sock: PathBuf,
    read_timeout: Option<Duration>,
    write_timeout: Duration,
    gate: Arc<Gate>,
}

impl GreetdBackend {
    pub fn new(sock: PathBuf) -> Self {
        Self::with_timeout(sock, Some(DEFAULT_READ_TIMEOUT))
    }

    pub fn with_timeout(sock: PathBuf, read_timeout: Option<Duration>) -> Self {
        Self::with_timeouts(sock, read_timeout, WRITE_TIMEOUT)
    }

    pub fn with_timeouts(sock: PathBuf, read_timeout: Option<Duration>, write_timeout: Duration) -> Self {
        Self {
            sock,
            read_timeout,
            write_timeout,
            gate: Arc::new(Gate { lock: Mutex::new(()), epoch: AtomicU64::new(0) }),
        }
    }
}

fn is_timeout(e: &greetd_ipc::codec::Error) -> bool {
    if e.source()
        .and_then(|s| s.downcast_ref::<std::io::Error>())
        .is_some_and(|io| matches!(io.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock))
    {
        return true;
    }
    let msg = e.to_string();
    msg.contains("Resource temporarily unavailable") || msg.to_ascii_lowercase().contains("timed out")
}

fn io_err(e: greetd_ipc::codec::Error) -> AuthError {
    if is_timeout(&e) {
        AuthError::Unavailable("greetd did not respond in time".into())
    } else {
        AuthError::Unavailable(e.to_string())
    }
}

impl AuthBackend for GreetdBackend {
    fn begin(&self, username: &str) -> Result<(Box<dyn AuthSession>, Turn), AuthError> {
        let gate = self.gate.clone();
        let _guard = gate.lock();
        let epoch = gate.epoch.fetch_add(1, Ordering::SeqCst) + 1;

        let stream = UnixStream::connect(&self.sock)
            .map_err(|e| AuthError::Unavailable(format!("cannot reach greetd: {e}")))?;
        let mut session = GreetdSession {
            stream,
            done: false,
            read_timeout: self.read_timeout,
            write_timeout: self.write_timeout,
            gate: gate.clone(),
            epoch,
        };
        session.apply_timeouts()?;

        // Clear whatever an earlier attempt, an uncancelled error or a crashed greeter left in greetd's
        // single slot. Harmless when the slot is empty. (An Error reply is ignored on purpose; a
        // timeout means greetd is wedged so we fail fast instead of waiting a second full timeout.)
        if let Err(e) = session.cancel_now() {
            session.done = true;
            return Err(e);
        }

        let sent = Request::CreateSession { username: username.to_string() }
            .write_to(&mut session.stream)
            .map_err(io_err);
        if let Err(e) = sent {
            session.done = true; // the connection is broken: nothing to cancel
            return Err(e);
        }
        let turn = session.read_turn()?;
        Ok((Box::new(session), turn))
    }
}

struct GreetdSession {
    stream: UnixStream,
    /// Nothing is left to cancel: the session started, was cancelled, or the connection failed.
    done: bool,
    read_timeout: Option<Duration>,
    write_timeout: Duration,
    gate: Arc<Gate>,
    epoch: u64,
}

impl GreetdSession {
    fn apply_timeouts(&self) -> Result<(), AuthError> {
        self.stream
            .set_write_timeout(Some(self.write_timeout))
            .and_then(|()| self.stream.set_read_timeout(self.read_timeout))
            .map_err(|e| AuthError::Unavailable(format!("cannot configure greetd socket timeouts: {e}")))
    }

    /// Sends `CancelSession` and waits (briefly) for the reply. Does not take the gate: callers hold it.
    fn cancel_now(&mut self) -> Result<(), AuthError> {
        if let Err(e) = self
            .stream
            .set_write_timeout(Some(CANCEL_TIMEOUT))
            .and_then(|()| self.stream.set_read_timeout(Some(CANCEL_TIMEOUT)))
        {
            log::warn!("failed to set greetd cancel timeouts: {e}");
        }
        let res = match Request::CancelSession.write_to(&mut self.stream) {
            Ok(()) => match Response::read_from(&mut self.stream) {
                Ok(_) => Ok(()),
                Err(e) if is_timeout(&e) => Err(io_err(e)),
                Err(e) => {
                    log::debug!("greetd cancel read failed: {e}");
                    Ok(())
                }
            },
            Err(e) if is_timeout(&e) => Err(io_err(e)),
            Err(e) => {
                log::debug!("greetd cancel write failed: {e}");
                Ok(())
            }
        };
        if let Err(e) = self.apply_timeouts() {
            log::warn!("failed to restore greetd socket timeouts: {e}");
        }
        res
    }

    /// greetd keeps a half-configured session after an error until it is cancelled.
    fn finish_after_error(&mut self) {
        if !self.done {
            let _ = self.cancel_now();
        }
        self.done = true;
    }

    /// Runs one operation on this conversation, serialised with every other greetd operation.
    /// A conversation that a newer `begin` has superseded sends nothing.
    fn with_gate<T>(
        &mut self,
        f: impl FnOnce(&mut Self) -> Result<T, AuthError>,
    ) -> Result<T, AuthError> {
        let gate = self.gate.clone();
        let _guard = gate.lock();
        if self.done {
            return Err(AuthError::Unavailable("the login attempt has already ended".into()));
        }
        if gate.epoch.load(Ordering::SeqCst) != self.epoch {
            self.done = true;
            return Err(AuthError::Unavailable("this login attempt was superseded".into()));
        }
        f(self)
    }

    /// Reads greetd's replies until it needs input from the user or authentication is complete.
    /// Info and error messages are acknowledged here and handed to the UI as notices.
    /// The gate must be held.
    fn read_turn(&mut self) -> Result<Turn, AuthError> {
        let result = self.read_turn_inner();
        if result.is_err() {
            self.finish_after_error();
        }
        result
    }

    fn read_turn_inner(&mut self) -> Result<Turn, AuthError> {
        let mut notices = vec![];
        loop {
            match Response::read_from(&mut self.stream).map_err(io_err)? {
                Response::Success => return Ok(Turn { notices, next: Next::Authenticated }),
                Response::AuthMessage { auth_message_type, auth_message } => {
                    let text = sanitize(&auth_message);
                    match auth_message_type {
                        AuthMessageType::Secret => {
                            return Ok(Turn {
                                notices,
                                next: Next::Prompt(Prompt { text, secret: true }),
                            });
                        }
                        AuthMessageType::Visible => {
                            return Ok(Turn {
                                notices,
                                next: Next::Prompt(Prompt { text, secret: false }),
                            });
                        }
                        AuthMessageType::Info | AuthMessageType::Error => {
                            let kind = if matches!(auth_message_type, AuthMessageType::Error) {
                                NoticeKind::Error
                            } else {
                                NoticeKind::Info
                            };
                            log::info!("pam: {text}");
                            notices.push(Notice { kind, text });
                            Request::PostAuthMessageResponse { response: None }
                                .write_to(&mut self.stream)
                                .map_err(io_err)?;
                        }
                    }
                }
                Response::Error { error_type: ErrorType::AuthError, .. } => {
                    return Err(AuthError::InvalidCredentials);
                }
                Response::Error { description, .. } => {
                    return Err(AuthError::Unavailable(description));
                }
            }
        }
    }
}

impl AuthSession for GreetdSession {
    fn answer(&mut self, answer: Zeroizing<String>) -> Result<Turn, AuthError> {
        self.with_gate(|s| {
            // greetd_ipc takes an owned String and serializes into its own buffer, so a brief
            // unzeroized copy of the answer exists inside this call.
            let sent = Request::PostAuthMessageResponse { response: Some(answer.to_string()) }
                .write_to(&mut s.stream)
                .map_err(io_err);
            if let Err(e) = sent {
                s.finish_after_error();
                return Err(e);
            }
            s.read_turn()
        })
    }

    fn start(&mut self, session: &SessionEntry) -> Result<(), AuthError> {
        self.with_gate(|s| {
            // greetd runs `$SHELL -c "exec <cmd joined by spaces>"` without quoting anything itself, so each
            // word is quoted here: a path with a space, or shell syntax, must stay one argument.
            let cmd = session.cmd.iter().map(|word| crate::shell::quote(word)).collect();
            let sent = Request::StartSession { cmd, env: session.env.clone() }
                .write_to(&mut s.stream)
                .map_err(io_err);
            if let Err(e) = sent {
                s.finish_after_error();
                return Err(e);
            }
            match Response::read_from(&mut s.stream).map_err(io_err) {
                Ok(Response::Success) => {
                    s.done = true; // the session runs now; there is nothing to cancel
                    Ok(())
                }
                Ok(Response::Error { description, .. }) => {
                    s.finish_after_error();
                    Err(AuthError::Unavailable(description))
                }
                Ok(Response::AuthMessage { .. }) => {
                    s.finish_after_error();
                    Err(AuthError::Unavailable("unexpected prompt after login".into()))
                }
                Err(e) => {
                    s.finish_after_error();
                    Err(e)
                }
            }
        })
    }

    fn cancel(&mut self) {
        if self.done {
            return; // checked before taking the gate: `begin` may drop a failed session while holding it
        }
        self.done = true;
        let gate = self.gate.clone();
        let _guard = gate.lock();
        // Only the newest conversation may cancel: greetd has a single slot, and a late cancel from a
        // stale conversation would kill the newer one.
        if gate.epoch.load(Ordering::SeqCst) == self.epoch {
            let _ = self.cancel_now();
        }
    }
}

impl Drop for GreetdSession {
    fn drop(&mut self) {
        self.cancel();
    }
}
