//! Authentication boundary: a *conversation*, not a single call.
//!
//! PAM can ask for several things in a row: a password, a second factor, a new password after expiry.
//! The UI only talks to these traits, so nothing greetd-specific leaks into it:
//!
//! 1. `AuthBackend::begin(user)` opens a conversation and returns the first [`Turn`].
//! 2. While a turn asks for a [`Prompt`], the UI collects an answer and calls `AuthSession::answer`.
//! 3. When a turn says [`Next::Authenticated`], `AuthSession::start` launches the chosen session.
//!
//! Informational and error messages from PAM arrive as [`Notice`]s attached to a turn; the adapter
//! acknowledges them itself. Every call blocks (PAM can take seconds), so the UI calls them from a
//! background thread.

use crate::sessions::SessionEntry;
use std::{collections::VecDeque, fmt, str::FromStr, thread, time::Duration};
use zeroize::Zeroizing;

#[derive(Debug, PartialEq, Eq)]
pub enum AuthError {
    /// PAM said no. Its reason is deliberately not revealed.
    InvalidCredentials,
    /// A specific, user-presentable rejection (for example "Passwords do not match").
    Rejected(String),
    /// greetd or the connection to it misbehaved.
    Unavailable(String),
}

impl fmt::Display for AuthError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AuthError::InvalidCredentials => write!(f, "Authentication failed"),
            AuthError::Rejected(why) => write!(f, "{why}"),
            AuthError::Unavailable(why) => write!(f, "Login unavailable: {why}"),
        }
    }
}

impl AuthError {
    /// What to show the user. A failure on the very first answer is nearly always a wrong password.
    pub fn user_message(&self, answers_given: usize) -> String {
        match self {
            AuthError::InvalidCredentials if answers_given <= 1 => "Incorrect password".into(),
            other => other.to_string(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoticeKind {
    Info,
    Error,
}

/// A message from PAM that needs no answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub kind: NoticeKind,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prompt {
    /// As PAM wrote it, for example "Password: " or "Verification code: ".
    pub text: String,
    /// Secret answers are never echoed.
    pub secret: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Next {
    Prompt(Prompt),
    Authenticated,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Turn {
    pub notices: Vec<Notice>,
    pub next: Next,
}

pub trait AuthSession: Send {
    fn answer(&mut self, answer: Zeroizing<String>) -> Result<Turn, AuthError>;
    /// Only valid after a turn returned [`Next::Authenticated`].
    fn start(&mut self, session: &SessionEntry) -> Result<(), AuthError>;
    /// Abandon the conversation. Safe to call more than once, and after a failure.
    fn cancel(&mut self);
}

pub trait AuthBackend: Send + Sync {
    fn begin(&self, username: &str) -> Result<(Box<dyn AuthSession>, Turn), AuthError>;
}

/// Replaces control characters and trims. Text from PAM or other untrusted sources.
pub fn sanitize(text: &str) -> String {
    text.chars()
        .filter_map(|c| {
            if c.is_control() {
                Some(' ')
            } else if is_dangerous_bidi(c) {
                None
            } else {
                Some(c)
            }
        })
        .collect::<String>()
        .trim()
        .to_string()
}

/// Dangerous Unicode bidirectional formatting controls that can spoof display order.
fn is_dangerous_bidi(c: char) -> bool {
    matches!(
        c,
        '\u{061C}' // ALM
            | '\u{200E}' // LRM
            | '\u{200F}' // RLM
            | '\u{202A}'..='\u{202E}' // LRE, RLE, PDF, LRO, RLO
            | '\u{2066}'..='\u{2069}' // LRI, RLI, FSI, PDI
            | '\u{206A}'..='\u{206F}' // deprecated bidi/format controls
    )
}

/// "Password: " -> "Password". Falls back to "Password" for an empty prompt.
pub fn prompt_label(text: &str) -> String {
    let t = sanitize(text);
    let t = t.strip_suffix(':').unwrap_or(&t).trim();
    if t.is_empty() {
        "Password".to_string()
    } else {
        t.to_string()
    }
}

// ---------------------------------------------------------------------------------------------
// Development mock
// ---------------------------------------------------------------------------------------------

/// Which conversation the mock plays out (`CREMA_MOCK_FLOW`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MockFlow {
    /// "Password:" only.
    #[default]
    Password,
    /// Password, then a visible "Verification code:" prompt (code 123456).
    Otp,
    /// An info notice, then the password prompt.
    Notice,
    /// Password, an "expired" error notice, then current / new / retype password prompts.
    Expired,
}

impl FromStr for MockFlow {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "password" => Ok(MockFlow::Password),
            "otp" => Ok(MockFlow::Otp),
            "notice" => Ok(MockFlow::Notice),
            "expired" => Ok(MockFlow::Expired),
            other => Err(format!(
                "unknown mock flow {other:?} (password, otp, notice, expired)"
            )),
        }
    }
}

/// Development only. The password is "mocaccino", the code "123456".
pub struct MockBackend {
    flow: MockFlow,
    delay: Duration,
}

impl MockBackend {
    pub fn new(flow: MockFlow) -> Self {
        Self {
            flow,
            delay: Duration::from_millis(400),
        }
    }

    /// No artificial delay (for tests).
    pub fn instant(flow: MockFlow) -> Self {
        Self {
            flow,
            delay: Duration::ZERO,
        }
    }
}

#[derive(Clone, Copy)]
enum Ask {
    Password,
    Otp,
    Current,
    New,
    Retype,
}

impl Ask {
    fn prompt(self) -> Prompt {
        let (text, secret) = match self {
            Ask::Password => ("Password: ", true),
            Ask::Otp => ("Verification code: ", false),
            Ask::Current => ("Current password: ", true),
            Ask::New => ("New password: ", true),
            Ask::Retype => ("Retype new password: ", true),
        };
        Prompt {
            text: text.to_string(),
            secret,
        }
    }
}

enum MockStep {
    Notice(NoticeKind, &'static str),
    Ask(Ask),
}

fn script(flow: MockFlow) -> VecDeque<MockStep> {
    use MockStep::{Ask as A, Notice as N};
    match flow {
        MockFlow::Password => VecDeque::from([A(Ask::Password)]),
        MockFlow::Otp => VecDeque::from([A(Ask::Password), A(Ask::Otp)]),
        MockFlow::Notice => VecDeque::from([
            N(NoticeKind::Info, "Last login: yesterday on tty1"),
            A(Ask::Password),
        ]),
        MockFlow::Expired => VecDeque::from([
            A(Ask::Password),
            N(
                NoticeKind::Error,
                "Your password has expired. You must set a new one.",
            ),
            A(Ask::Current),
            A(Ask::New),
            A(Ask::Retype),
        ]),
    }
}

struct MockSession {
    steps: VecDeque<MockStep>,
    pending: Option<Ask>,
    new_password: Option<Zeroizing<String>>,
    delay: Duration,
    cancelled: bool,
}

impl MockSession {
    /// Runs the script up to the next prompt (collecting notices on the way) or to the end.
    fn advance(&mut self) -> Turn {
        let mut notices = vec![];
        loop {
            match self.steps.pop_front() {
                Some(MockStep::Notice(kind, text)) => notices.push(Notice {
                    kind,
                    text: text.to_string(),
                }),
                Some(MockStep::Ask(ask)) => {
                    self.pending = Some(ask);
                    return Turn {
                        notices,
                        next: Next::Prompt(ask.prompt()),
                    };
                }
                None => {
                    self.pending = None;
                    return Turn {
                        notices,
                        next: Next::Authenticated,
                    };
                }
            }
        }
    }
}

impl AuthSession for MockSession {
    fn answer(&mut self, answer: Zeroizing<String>) -> Result<Turn, AuthError> {
        thread::sleep(self.delay);
        let Some(ask) = self.pending.take() else {
            return Err(AuthError::Unavailable("no prompt is pending".into()));
        };
        match ask {
            Ask::Password | Ask::Current if answer.as_str() == "mocaccino" => Ok(self.advance()),
            Ask::Otp if answer.as_str() == "123456" => Ok(self.advance()),
            Ask::Password | Ask::Current | Ask::Otp => Err(AuthError::InvalidCredentials),
            Ask::New if answer.is_empty() => Err(AuthError::Rejected(
                "The new password must not be empty".into(),
            )),
            Ask::New => {
                self.new_password = Some(answer);
                Ok(self.advance())
            }
            Ask::Retype => match &self.new_password {
                Some(new) if new.as_str() == answer.as_str() => Ok(self.advance()),
                _ => Err(AuthError::Rejected("Passwords do not match".into())),
            },
        }
    }

    fn start(&mut self, session: &SessionEntry) -> Result<(), AuthError> {
        thread::sleep(self.delay);
        if self.cancelled || self.pending.is_some() || !self.steps.is_empty() {
            return Err(AuthError::Unavailable("not authenticated".into()));
        }
        log::info!("mock: would start session {}", session.id);
        Ok(())
    }

    fn cancel(&mut self) {
        self.cancelled = true;
    }
}

impl AuthBackend for MockBackend {
    fn begin(&self, _username: &str) -> Result<(Box<dyn AuthSession>, Turn), AuthError> {
        thread::sleep(self.delay);
        let mut session = MockSession {
            steps: script(self.flow),
            pending: None,
            new_password: None,
            delay: self.delay,
            cancelled: false,
        };
        let turn = session.advance();
        Ok((Box::new(session), turn))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session() -> SessionEntry {
        SessionEntry {
            id: "t".into(),
            name: "T".into(),
            cmd: vec!["true".into()],
            env: vec![],
        }
    }

    fn pw(s: &str) -> Zeroizing<String> {
        Zeroizing::new(s.to_string())
    }

    fn begin(flow: MockFlow) -> (Box<dyn AuthSession>, Turn) {
        MockBackend::instant(flow).begin("u").unwrap()
    }

    fn prompt(text: &str, secret: bool) -> Next {
        Next::Prompt(Prompt {
            text: text.into(),
            secret,
        })
    }

    #[test]
    fn password_flow() {
        let (mut s, turn) = begin(MockFlow::Password);
        assert_eq!(turn.next, prompt("Password: ", true));
        assert_eq!(
            s.answer(pw("wrong")).unwrap_err(),
            AuthError::InvalidCredentials
        );

        let (mut s, _) = begin(MockFlow::Password);
        assert_eq!(s.answer(pw("mocaccino")).unwrap().next, Next::Authenticated);
        assert!(s.start(&session()).is_ok());
    }

    #[test]
    fn otp_flow_asks_for_a_visible_code() {
        let (mut s, _) = begin(MockFlow::Otp);
        let turn = s.answer(pw("mocaccino")).unwrap();
        assert_eq!(turn.next, prompt("Verification code: ", false));
        assert_eq!(
            s.answer(pw("000000")).unwrap_err(),
            AuthError::InvalidCredentials
        );

        let (mut s, _) = begin(MockFlow::Otp);
        s.answer(pw("mocaccino")).unwrap();
        assert_eq!(s.answer(pw("123456")).unwrap().next, Next::Authenticated);
    }

    #[test]
    fn notice_flow_shows_a_message_before_the_prompt() {
        let (_, turn) = begin(MockFlow::Notice);
        assert_eq!(turn.notices.len(), 1);
        assert_eq!(turn.notices[0].kind, NoticeKind::Info);
        assert_eq!(turn.next, prompt("Password: ", true));
    }

    #[test]
    fn expired_flow_changes_the_password() {
        let (mut s, _) = begin(MockFlow::Expired);
        let turn = s.answer(pw("mocaccino")).unwrap();
        assert_eq!(turn.notices.len(), 1);
        assert_eq!(turn.notices[0].kind, NoticeKind::Error);
        assert_eq!(turn.next, prompt("Current password: ", true));
        assert_eq!(
            s.answer(pw("mocaccino")).unwrap().next,
            prompt("New password: ", true)
        );
        assert_eq!(
            s.answer(pw("n3w")).unwrap().next,
            prompt("Retype new password: ", true)
        );
        assert_eq!(s.answer(pw("n3w")).unwrap().next, Next::Authenticated);
        assert!(s.start(&session()).is_ok());
    }

    #[test]
    fn expired_flow_rejects_mismatch_and_empty() {
        let (mut s, _) = begin(MockFlow::Expired);
        s.answer(pw("mocaccino")).unwrap();
        s.answer(pw("mocaccino")).unwrap();
        s.answer(pw("n3w")).unwrap();
        assert_eq!(
            s.answer(pw("different")).unwrap_err(),
            AuthError::Rejected("Passwords do not match".into())
        );

        let (mut s, _) = begin(MockFlow::Expired);
        s.answer(pw("mocaccino")).unwrap();
        s.answer(pw("mocaccino")).unwrap();
        assert!(matches!(s.answer(pw("")), Err(AuthError::Rejected(_))));
    }

    #[test]
    fn cannot_start_before_authentication_or_after_cancel() {
        let (mut s, _) = begin(MockFlow::Password);
        assert!(s.start(&session()).is_err());

        let (mut s, _) = begin(MockFlow::Password);
        s.answer(pw("mocaccino")).unwrap();
        s.cancel();
        assert!(s.start(&session()).is_err());
    }

    #[test]
    fn answering_without_a_pending_prompt_is_an_error() {
        let (mut s, _) = begin(MockFlow::Password);
        s.answer(pw("mocaccino")).unwrap();
        assert!(matches!(
            s.answer(pw("again")),
            Err(AuthError::Unavailable(_))
        ));
    }

    #[test]
    fn mock_flow_parsing() {
        assert_eq!("otp".parse::<MockFlow>(), Ok(MockFlow::Otp));
        assert_eq!(" Expired ".parse::<MockFlow>(), Ok(MockFlow::Expired));
        assert!("bogus".parse::<MockFlow>().is_err());
        assert_eq!(MockFlow::default(), MockFlow::Password);
    }

    #[test]
    fn sanitize_replaces_controls_and_trims() {
        assert_eq!(sanitize("  Password: \n"), "Password:");
        assert_eq!(sanitize("a\x1b[31mb"), "a [31mb");
        assert_eq!(sanitize(""), "");
    }

    #[test]
    fn sanitize_removes_dangerous_bidi_but_keeps_legitimate_unicode() {
        let bidi = "abc\u{202E}def\u{2066}ghi\u{2069}j\u{200F}k\u{061C}l";
        assert_eq!(sanitize(bidi), "abcdefghijkl");
        assert_eq!(sanitize("محمد علي"), "محمد علي");
        assert_eq!(sanitize("דוד לוי"), "דוד לוי");
        assert_eq!(sanitize("Zoë Łukasz"), "Zoë Łukasz");
        assert_eq!(sanitize("A\u{200D}B\u{200C}C"), "A\u{200D}B\u{200C}C");
    }

    #[test]
    fn prompt_labels() {
        assert_eq!(prompt_label("Password: "), "Password");
        assert_eq!(prompt_label("Verification code:"), "Verification code");
        assert_eq!(prompt_label("Retype new password: "), "Retype new password");
        assert_eq!(prompt_label(":"), "Password");
        assert_eq!(prompt_label("   "), "Password");
        assert_eq!(prompt_label("Token\n"), "Token");
    }

    #[test]
    fn user_messages() {
        assert_eq!(
            AuthError::InvalidCredentials.user_message(1),
            "Incorrect password"
        );
        assert_eq!(
            AuthError::InvalidCredentials.user_message(0),
            "Incorrect password"
        );
        assert_eq!(
            AuthError::InvalidCredentials.user_message(2),
            "Authentication failed"
        );
        assert_eq!(AuthError::Rejected("No.".into()).user_message(1), "No.");
        assert!(
            AuthError::Unavailable("down".into())
                .user_message(1)
                .contains("down")
        );
    }
}
