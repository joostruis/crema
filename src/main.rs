mod theme;

use crema_core::config::{Config, PowerConfig};
use crema_core::i18n::{self, Catalog, Locale};
use crema_core::{auth, clock, greetd, logging, nav, power, remember, sessions, users};

use auth::{
    AuthBackend, AuthError, AuthSession, MockBackend, MockFlow, Next, Notice, NoticeKind, Prompt, Turn,
};
use gpui::{
    AnyElement, App, AppContext, Bounds, ClickEvent, Context, FocusHandle, FontWeight,
    KeyDownEvent, ModifiersChangedEvent, ObjectFit, QuitMode, SharedString, StyledImage, Window, WindowBounds,
    WindowOptions, div, img, linear_color_stop, linear_gradient, prelude::*, px, size,
    transparent_black,
};
use gpui_platform::application;
use greetd::GreetdBackend;
use power::PowerAction;
use remember::Remembered;
use sessions::SessionEntry;
use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use theme::{Fit, Theme};
use users::User;
use zeroize::{Zeroize, Zeroizing};

const MAX_PASSWORD_BYTES: usize = 256;

/// Exit statuses. Anything non-zero makes `contrib/crema-greeter-session` start the fallback greeter.
/// 0 means a session was started.
const EXIT_NO_WINDOW: i32 = 1;
const EXIT_NO_USERS: i32 = 2;
const EXIT_NO_SESSIONS: i32 = 3;
const EXIT_STARTUP_TIMEOUT: i32 = 4;

/// Set by the first frame; the startup watchdog waits for it.
static READY: AtomicBool = AtomicBool::new(false);
static WINDOW_FAILED: AtomicBool = AtomicBool::new(false);

/// Where start-up is. It is logged with the time since the process began, and the watchdog names it when it
/// gives up, so a stall can be placed without a debugger.
static STAGE: Mutex<&'static str> = Mutex::new("starting");
static STARTED: OnceLock<Instant> = OnceLock::new();

fn stage(name: &'static str) {
    let ms = STARTED.get_or_init(Instant::now).elapsed().as_millis();
    log::info!("[{ms} ms] {name}");
    *STAGE.lock().unwrap_or_else(|p| p.into_inner()) = name;
}

fn current_stage() -> &'static str {
    *STAGE.lock().unwrap_or_else(|p| p.into_inner())
}

/// UI strings for the detected language (see docs/localization.md).
static CATALOG: OnceLock<Catalog> = OnceLock::new();

/// Looks up a UI string. A missing message shows its id, which makes gaps easy to spot.
fn tr(id: &'static str) -> &'static str {
    CATALOG.get().map(|c| c.get(id)).unwrap_or(id)
}

fn trf(id: &'static str, args: &[(&str, &str)]) -> String {
    match CATALOG.get() {
        Some(c) => c.format(id, args),
        None => id.to_string(),
    }
}

fn new_password_buf() -> Zeroizing<String> {
    Zeroizing::new(String::with_capacity(MAX_PASSWORD_BYTES))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Menu {
    None,
    Users,
    Sessions,
    Power(PowerAction),
}

type Handler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

/// Where the login conversation stands.
enum Phase {
    /// Nothing started yet: the user picks an account and types a password.
    Idle,
    /// A call to the auth backend is in flight (PAM can take seconds).
    Busy,
    /// PAM asked for something and is waiting for the user.
    Prompt(Prompt),
}

type Conversation = Arc<Mutex<Box<dyn AuthSession>>>;

fn lock(conv: &Conversation) -> std::sync::MutexGuard<'_, Box<dyn AuthSession>> {
    conv.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Cancel a conversation off the UI thread (it may be waiting for an in-flight call to finish).
fn cancel_in_background(cx: &App, conv: Conversation) {
    cx.background_executor()
        .spawn(async move { lock(&conv).cancel() })
        .detach();
}

struct GreeterState {
    error: Option<String>,
    clock: String,
    date: String,
}

struct Greeter {
    theme: Theme,
    state: GreeterState,
    users: Vec<User>,
    sessions: Vec<SessionEntry>,
    user_ix: usize,
    session_ix: usize,
    menu: Menu,
    /// Highlighted row in the open user/session menu (arrow keys).
    cursor: usize,
    remembered: Remembered,
    // Preallocated and never grown past MAX_PASSWORD_BYTES, so reallocation
    // can't leave stray copies of the password in freed memory.
    password: Zeroizing<String>,
    backend: Arc<dyn AuthBackend>,
    phase: Phase,
    /// PAM messages that need no answer ("Last login...", "Your password has expired").
    notices: Vec<Notice>,
    conv: Option<Conversation>,
    /// Bumped whenever a conversation starts or is cancelled, so late results can be ignored.
    conv_gen: u64,
    /// Answers sent in the current conversation.
    answered: usize,
    focus: FocusHandle,
    /// false in mock mode: power actions only log, so testing can't power off your machine.
    real_power: bool,
    state_dir: PathBuf,
    power_cfg: PowerConfig,
    locale: Locale,
    /// The first installed family from the theme's list (see `theme::pick_family`).
    font_family: SharedString,
}

impl Greeter {
    fn refocus(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
    }

    fn refresh_clock(&mut self, cx: &mut Context<Self>) {
        let (time, date) = clock::format_now(
            &self.theme.clock.time_format,
            self.theme.clock.date_format.as_deref(),
            &self.locale,
        );
        if time != self.state.clock || date != self.state.date {
            self.state.clock = time;
            self.state.date = date;
            cx.notify();
        }
    }

    /// Wakes up at each minute boundary. Stops when the greeter is dropped.
    fn start_clock(cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(clock::until_next_minute()).await;
                if this.update(cx, |this, cx| this.refresh_clock(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn is_busy(&self) -> bool {
        matches!(self.phase, Phase::Busy)
    }

    fn in_conversation(&self) -> bool {
        !matches!(self.phase, Phase::Idle)
    }

    fn toggle_menu(&mut self, menu: Menu, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_busy() {
            return;
        }
        if menu == Menu::Users && self.in_conversation() {
            self.cancel_login(cx);
        }
        let empty = match menu {
            Menu::Users => self.users.len() < 2,
            Menu::Sessions => self.sessions.is_empty(),
            Menu::None | Menu::Power(_) => false,
        };
        self.menu = if self.menu == menu || empty { Menu::None } else { menu };
        self.cursor = match self.menu {
            Menu::Users => self.user_ix,
            Menu::Sessions => self.session_ix,
            _ => 0,
        };
        self.refocus(window, cx);
        cx.notify();
    }

    fn select_user(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if ix >= self.users.len() {
            return;
        }
        self.cancel_login(cx);
        self.user_ix = ix;
        // Restore this user's last session if we have one.
        let username = &self.users[ix].username;
        if let Some(pos) = self
            .remembered
            .sessions
            .get(username)
            .and_then(|id| self.sessions.iter().position(|s| &s.id == id))
        {
            self.session_ix = pos;
        }
        self.state.error = None;
        self.menu = Menu::None;
        self.refocus(window, cx);
        cx.notify();
    }

    fn select_session(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if ix < self.sessions.len() {
            self.session_ix = ix;
        }
        self.menu = Menu::None;
        self.refocus(window, cx);
        cx.notify();
    }

    fn close_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = Menu::None;
        self.refocus(window, cx);
        cx.notify();
    }

    fn power_clicked(&mut self, action: PowerAction, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_busy() {
            return;
        }
        if action.needs_confirm() {
            self.menu = if self.menu == Menu::Power(action) { Menu::None } else { Menu::Power(action) };
            self.refocus(window, cx);
            cx.notify();
        } else {
            self.run_power(action, window, cx);
        }
    }

    fn run_power(&mut self, action: PowerAction, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = Menu::None;
        self.refocus(window, cx);
        self.state.error = None;

        if !self.real_power {
            log::info!("mock mode, would run: {}", action.label());
            self.state.error = Some(format!("Mock mode: would run \"{}\"", action.label()));
            cx.notify();
            return;
        }

        let custom = self.power_cfg.for_action(action).map(|c| c.to_vec());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { power::run(action, custom.as_deref()) })
                .await;
            if let Err(e) = result {
                log::error!("{} failed: {e}", action.label());
                this.update(cx, |this, cx| {
                    this.state.error = Some(trf(
                        "power_failed",
                        &[("action", tr(action.key())), ("error", &e)],
                    ));
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &ev.keystroke;
        // Shortcuts for the pickers (also close/switch an open menu).
        match k.key.as_str() {
            "f2" => {
                self.toggle_menu(Menu::Sessions, window, cx);
                return;
            }
            "f3" => {
                self.toggle_menu(Menu::Users, window, cx);
                return;
            }
            _ => {}
        }
        if self.menu != Menu::None {
            let len = match self.menu {
                Menu::Users => self.users.len(),
                Menu::Sessions => self.sessions.len(),
                _ => 0,
            };
            match (self.menu, k.key.as_str()) {
                (Menu::Power(a), "enter") => self.run_power(a, window, cx),
                (Menu::Users, "enter") => self.select_user(self.cursor, window, cx),
                (Menu::Sessions, "enter") => self.select_session(self.cursor, window, cx),
                (_, "escape") => self.close_menu(window, cx),
                (Menu::Users | Menu::Sessions, "down") => {
                    self.cursor = nav::step(self.cursor, len, 1);
                    cx.notify();
                }
                (Menu::Users | Menu::Sessions, "up") => {
                    self.cursor = nav::step(self.cursor, len, -1);
                    cx.notify();
                }
                (Menu::Users | Menu::Sessions, "home") => {
                    self.cursor = 0;
                    cx.notify();
                }
                (Menu::Users | Menu::Sessions, "end") => {
                    self.cursor = len.saturating_sub(1);
                    cx.notify();
                }
                _ => {}
            }
            return;
        }
        if self.is_busy() {
            if k.key == "escape" {
                self.cancel_login(cx);
            }
            return;
        }
        match k.key.as_str() {
            "enter" => self.submit(cx),
            "backspace" => {
                self.password.pop();
                self.state.error = None;
                cx.notify();
            }
            "escape" => {
                if self.password.is_empty() && self.in_conversation() {
                    self.cancel_login(cx);
                } else {
                    self.password.zeroize();
                    self.state.error = None;
                    cx.notify();
                }
            }
            _ => {
                if k.modifiers.control || k.modifiers.alt || k.modifiers.platform {
                    return;
                }
                let Some(text) = k.key_char.as_deref() else { return };
                if text.is_empty() || text.chars().any(|c| c.is_control()) {
                    return;
                }
                if self.password.len() + text.len() > MAX_PASSWORD_BYTES {
                    return;
                }
                self.password.push_str(text);
                self.state.error = None;
                cx.notify();
            }
        }
    }

    // ---- the login conversation ----

    /// Enter / the button: starts a conversation, or answers the current prompt.
    fn submit(&mut self, cx: &mut Context<Self>) {
        let idle = matches!(self.phase, Phase::Idle);
        let prompting = matches!(self.phase, Phase::Prompt(_));
        if idle {
            self.begin_login(cx);
        } else if prompting {
            // Move the buffer into the answer (no copy), leaving a fresh one behind.
            let answer = std::mem::replace(&mut self.password, new_password_buf());
            self.send_answer(answer, cx);
        }
    }

    fn begin_login(&mut self, cx: &mut Context<Self>) {
        let Some(user) = self.users.get(self.user_ix) else {
            self.state.error = Some(tr("no_users").into());
            cx.notify();
            return;
        };
        if self.sessions.get(self.session_ix).is_none() {
            self.state.error = Some(tr("no_sessions").into());
            cx.notify();
            return;
        }
        let username = user.username.clone();

        self.conv_gen += 1;
        let generation = self.conv_gen;
        self.phase = Phase::Busy;
        self.answered = 0;
        self.notices.clear();
        self.state.error = None;
        cx.notify();

        let backend = self.backend.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { backend.begin(&username) })
                .await;
            this.update(cx, move |this, cx| this.on_begin(generation, result, cx)).ok();
        })
        .detach();
    }

    fn on_begin(
        &mut self,
        generation: u64,
        result: Result<(Box<dyn AuthSession>, Turn), AuthError>,
        cx: &mut Context<Self>,
    ) {
        if generation != self.conv_gen {
            // Cancelled while it was starting: don't leave a half-open session behind.
            if let Ok((session, _)) = result {
                cancel_in_background(cx, Arc::new(Mutex::new(session)));
            }
            return;
        }
        match result {
            Ok((session, turn)) => {
                self.conv = Some(Arc::new(Mutex::new(session)));
                self.handle_turn(turn, cx);
            }
            Err(e) => self.fail(e, cx),
        }
    }

    fn handle_turn(&mut self, turn: Turn, cx: &mut Context<Self>) {
        let Turn { notices, next } = turn;
        self.notices.extend(notices);
        match next {
            Next::Authenticated => self.start_session(cx),
            Next::Prompt(prompt) => {
                if self.answered == 0 && prompt.secret && !self.password.is_empty() {
                    // The common case: the user already typed their password before pressing Enter.
                    let answer = std::mem::replace(&mut self.password, new_password_buf());
                    self.send_answer(answer, cx);
                } else {
                    // Never send text typed earlier to a visible or unexpected prompt.
                    self.password.zeroize();
                    self.phase = Phase::Prompt(prompt);
                    cx.notify();
                }
            }
        }
    }

    fn send_answer(&mut self, answer: Zeroizing<String>, cx: &mut Context<Self>) {
        let Some(conv) = self.conv.clone() else { return };
        self.phase = Phase::Busy;
        self.answered += 1;
        self.state.error = None;
        cx.notify();

        let generation = self.conv_gen;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { lock(&conv).answer(answer) })
                .await;
            this.update(cx, move |this, cx| {
                if generation != this.conv_gen {
                    return; // cancelled meanwhile
                }
                match result {
                    Ok(turn) => this.handle_turn(turn, cx),
                    Err(e) => this.fail(e, cx),
                }
            })
            .ok();
        })
        .detach();
    }

    fn start_session(&mut self, cx: &mut Context<Self>) {
        let Some(conv) = self.conv.clone() else { return };
        let Some(session) = self.sessions.get(self.session_ix).cloned() else {
            self.fail(AuthError::Unavailable("no desktop session".into()), cx);
            return;
        };
        let username = self.users.get(self.user_ix).map(|u| u.username.clone()).unwrap_or_default();
        let session_id = session.id.clone();
        self.phase = Phase::Busy;
        cx.notify();

        let generation = self.conv_gen;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { lock(&conv).start(&session) })
                .await;
            this.update(cx, move |this, cx| {
                if generation != this.conv_gen {
                    return;
                }
                match result {
                    Ok(()) => {
                        log::info!("login ok for {username}, session {session_id}");
                        this.remembered.sessions.insert(username.clone(), session_id);
                        this.remembered.last_user = Some(username);
                        this.remembered.save(&this.state_dir);
                        // greetd now starts the session; the greeter's job is done.
                        cx.quit();
                    }
                    Err(e) => this.fail(e, cx),
                }
            })
            .ok();
        })
        .detach();
    }

    /// What the user sees for a failed login. PAM's own wording is not revealed (it can leak whether
    /// an account exists), so credential failures use our fixed, translated texts.
    fn error_text(&self, e: &AuthError) -> String {
        match e {
            // A failure on the very first answer is nearly always a wrong password.
            AuthError::InvalidCredentials if self.answered <= 1 => tr("incorrect_password").to_string(),
            AuthError::InvalidCredentials => tr("auth_failed").to_string(),
            AuthError::Rejected(why) => why.clone(),
            AuthError::Unavailable(why) => trf("login_unavailable", &[("why", why)]),
        }
    }

    /// The conversation ended in failure; greetd has already cancelled it.
    fn fail(&mut self, e: AuthError, cx: &mut Context<Self>) {
        let who = self.users.get(self.user_ix).map(|u| u.username.as_str()).unwrap_or("?");
        log::warn!("login failed for {who}: {e}");
        let message = self.error_text(&e);
        self.conv = None;
        self.phase = Phase::Idle;
        self.password.zeroize();
        self.answered = 0;
        self.state.error = Some(message);
        cx.notify();
    }

    /// The user gave up (Esc, Cancel, switching user). Results still in flight are ignored.
    fn cancel_login(&mut self, cx: &mut Context<Self>) {
        self.conv_gen += 1;
        self.phase = Phase::Idle;
        self.password.zeroize();
        self.notices.clear();
        self.answered = 0;
        if let Some(conv) = self.conv.take() {
            cancel_in_background(cx, conv);
        }
        cx.notify();
    }
}

impl Render for Greeter {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !READY.swap(true, Ordering::Relaxed) {
            stage("first frame drawn");
        }
        let t = &self.theme;
        let c = &t.colors;
        let len = self.password.chars().count();
        let caps_lock = window.capslock().on;
        let layout = {
            let name = cx.keyboard_layout().name();
            (!name.is_empty() && name != "unknown").then(|| name.to_string())
        };

        let power: Vec<(PowerAction, Handler)> = PowerAction::ALL
            .iter()
            .map(|&a| {
                let h: Handler = Box::new(
                    cx.listener(move |this, _: &ClickEvent, w, cx| this.power_clicked(a, w, cx)),
                );
                (a, h)
            })
            .collect();

        let card: AnyElement = match (self.menu, self.users.get(self.user_ix)) {
            (Menu::Power(a), _) => power_confirm_card(
                t,
                a,
                cx.listener(move |this, _: &ClickEvent, w, cx| this.run_power(a, w, cx)),
                cx.listener(|this, _: &ClickEvent, w, cx| this.close_menu(w, cx)),
            )
            .into_any_element(),
            (_, None) => message_card(t, tr("no_users")).into_any_element(),
            (Menu::Users, _) => {
                user_list_card(t, &self.users, self.user_ix, self.cursor, cx).into_any_element()
            }
            (_, Some(user)) => {
                let view = LoginView {
                    user,
                    can_switch: self.users.len() > 1,
                    error: self.state.error.as_deref(),
                    notices: &self.notices,
                    prompt: match &self.phase {
                        Phase::Prompt(p) => Some(p),
                        _ => None,
                    },
                    busy: self.is_busy(),
                    typed_len: len,
                    typed_text: &self.password,
                    caps_lock,
                };
                login_card(
                    t,
                    &view,
                    cx.listener(|this, _: &ClickEvent, _w, cx| this.submit(cx)),
                    Box::new(cx.listener(|this, _: &ClickEvent, w, cx| {
                        this.toggle_menu(Menu::Users, w, cx)
                    })),
                    Box::new(cx.listener(|this, _: &ClickEvent, _w, cx| this.cancel_login(cx))),
                )
                .into_any_element()
            }
        };

        let account: Option<(String, Handler)> = (self.users.len() > 1).then(|| {
            let name = self
                .users
                .get(self.user_ix)
                .map(|u| u.display_name.clone())
                .unwrap_or_default();
            let h: Handler = Box::new(cx.listener(|this, _: &ClickEvent, w, cx| {
                this.toggle_menu(Menu::Users, w, cx)
            }));
            (name, h)
        });

        let session_label = self
            .sessions
            .get(self.session_ix)
            .map(|s| s.name.clone())
            .unwrap_or_else(|| tr("no_session_chip").into());

        let session_menu_el = if self.menu == Menu::Sessions && !self.sessions.is_empty() {
            Some(session_menu(t, &self.sessions, self.session_ix, self.cursor, cx))
        } else {
            None
        };

        div()
            .size_full()
            .relative()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, w, cx| this.on_key(ev, w, cx)))
            .on_modifiers_changed(cx.listener(|_this, _: &ModifiersChangedEvent, _w, cx| cx.notify()))
            .flex()
            .flex_col()
            .justify_between()
            .p(px(48.0))
            .font_family(self.font_family.clone())
            .text_size(px(t.font.base_size))
            .text_color(c.text.hsla())
            .bg(linear_gradient(
                180.0,
                linear_color_stop(c.bg_top.hsla(), 0.0),
                linear_color_stop(c.bg_bottom.hsla(), 1.0),
            ))
            .children(background_layers(t))
            .child(header(t, &self.state))
            .child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(card),
            )
            .child(footer(
                t,
                session_label,
                account,
                layout,
                cx.listener(|this, _: &ClickEvent, w, cx| this.toggle_menu(Menu::Sessions, w, cx)),
                power,
            ))
            .children(session_menu_el)
    }
}

/// Wallpaper plus tint, painted first so everything else sits on top.
fn background_layers(t: &Theme) -> Vec<AnyElement> {
    let Some(path) = &t.background_file else {
        return vec![];
    };
    let fit = match t.background.fit {
        Fit::Cover => ObjectFit::Cover,
        Fit::Contain => ObjectFit::Contain,
        Fit::Fill => ObjectFit::Fill,
    };
    vec![
        img(path.clone())
            .object_fit(fit)
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .into_any_element(),
        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .bg(t.background.tint.hsla())
            .into_any_element(),
    ]
}

fn header(t: &Theme, s: &GreeterState) -> impl IntoElement {
    let c = &t.colors;
    div()
        .flex()
        .justify_between()
        .items_start()
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(
                    div()
                        .text_size(px(t.font.clock_size))
                        .font_weight(FontWeight::LIGHT)
                        .child(s.clock.clone()),
                )
                .child(
                    div()
                        .text_size(px(t.font.base_size + 3.0))
                        .text_color(c.text_muted.hsla())
                        .child(s.date.clone()),
                ),
        )
        .child({
            let mut badge = div()
                .flex()
                .items_center()
                .gap(px(10.0))
                .mt(px(12.0))
                .child(div().size(px(10.0)).rounded_full().bg(c.accent.hsla()));
            let brand = match t.brand.as_deref() {
                None => "MocaccinoOS",
                Some(b) => b,
            };
            if !brand.is_empty() {
                badge = badge.child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c.text_muted.hsla())
                        .child(brand.to_string()),
                );
            }
            badge
        })
}

fn card_shell(t: &Theme) -> gpui::Div {
    let c = &t.colors;
    div()
        .w(px(t.layout.card_width))
        .flex()
        .flex_col()
        .items_center()
        .gap(px(20.0))
        .p(px(36.0))
        .rounded(px(t.shape.card_radius))
        .bg(c.surface.hsla())
        .border_1()
        .border_color(c.border.hsla())
        .shadow_lg()
}

fn message_card(t: &Theme, text: &'static str) -> impl IntoElement {
    card_shell(t).child(div().text_color(t.colors.text_muted.hsla()).child(text))
}

/// Everything the login card needs to draw one frame.
struct LoginView<'a> {
    user: &'a User,
    can_switch: bool,
    error: Option<&'a str>,
    notices: &'a [Notice],
    /// Some while PAM waits for an answer.
    prompt: Option<&'a Prompt>,
    busy: bool,
    typed_len: usize,
    /// Only drawn for visible (non-secret) prompts.
    typed_text: &'a str,
    caps_lock: bool,
}

fn login_card(
    t: &Theme,
    v: &LoginView,
    on_submit: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_switch: Handler,
    on_cancel: Handler,
) -> impl IntoElement {
    let c = &t.colors;
    let secret = v.prompt.map(|p| p.secret).unwrap_or(true);
    let label = v
        .prompt
        .map(|p| auth::prompt_label(&p.text))
        .unwrap_or_else(|| tr("password").to_string());

    let mut card = card_shell(t)
        .child(avatar(t, &v.user.display_name, t.layout.avatar_size))
        .child(
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(4.0))
                .child(
                    div()
                        .text_size(px(t.font.base_size + 8.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(v.user.display_name.clone()),
                )
                .child(
                    div()
                        .text_color(c.text_muted.hsla())
                        .child(format!("@{}", v.user.username)),
                ),
        );

    for n in v.notices {
        let color = match n.kind {
            NoticeKind::Info => c.text_muted.hsla(),
            NoticeKind::Error => c.danger.hsla(),
        };
        card = card.child(div().w_full().text_center().text_color(color).child(n.text.clone()));
    }

    card = card.child(input_field(t, &label, secret, v.typed_len, v.typed_text));

    if v.caps_lock && secret && !v.busy {
        card = card.child(
            div()
                .text_size(px(t.font.base_size - 1.0))
                .text_color(c.danger.hsla())
                .child(tr("caps_lock")),
        );
    }

    if let Some(err) = v.error {
        card = card.child(div().text_color(c.danger.hsla()).child(err.to_string()));
    }

    let button = if v.busy {
        tr("please_wait")
    } else if v.prompt.is_some() {
        tr("continue")
    } else {
        tr("sign_in")
    };
    card = card.child(primary_button(t, "sign-in", button, on_submit));

    if v.prompt.is_some() || v.busy {
        card = card.child(text_link(t, "cancel-login", tr("cancel"), on_cancel));
    } else if v.can_switch {
        card = card.child(text_link(t, "switch-user", tr("switch_user"), on_switch));
    }
    card
}

fn text_link(t: &Theme, id: &'static str, label: &'static str, on_click: Handler) -> impl IntoElement {
    let c = &t.colors;
    let hover = c.text.hsla();
    div()
        .id(id)
        .text_color(c.text_muted.hsla())
        .cursor_pointer()
        .hover(move |s| s.text_color(hover))
        .on_click(on_click)
        .child(label)
}

fn user_list_card(
    t: &Theme,
    users: &[User],
    selected: usize,
    cursor: usize,
    cx: &mut Context<Greeter>,
) -> impl IntoElement + use<> {
    let c = &t.colors;
    let mut list = div()
        .id("user-list")
        .w_full()
        .max_h(px(320.0))
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(px(6.0));

    for (ix, u) in users.iter().enumerate() {
        let hover = c.surface_hover.hsla();
        let mut row = div()
            .id(("user", ix))
            .w_full()
            .flex()
            .items_center()
            .gap(px(14.0))
            .p(px(10.0))
            .rounded(px(t.shape.control_radius))
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .on_click(cx.listener(move |this, _: &ClickEvent, w, cx| this.select_user(ix, w, cx)));
        if ix == cursor {
            row = row.bg(c.surface_hover.hsla());
        }
        let marker = div().ml_auto().size(px(8.0)).rounded_full().bg(if ix == selected {
            c.accent.hsla()
        } else {
            transparent_black()
        });
        list = list.child(
            row.child(avatar(t, &u.display_name, 40.0))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .child(div().font_weight(FontWeight::SEMIBOLD).child(u.display_name.clone()))
                        .child(
                            div()
                                .text_color(c.text_muted.hsla())
                                .child(format!("@{}", u.username)),
                        ),
                )
                .child(marker),
        );
    }

    card_shell(t)
        .gap(px(16.0))
        .p(px(28.0))
        .child(div().font_weight(FontWeight::SEMIBOLD).child(tr("choose_account")))
        .child(list)
        .child(
            div()
                .text_size(px(t.font.base_size - 2.0))
                .text_color(c.text_muted.hsla())
                .child(tr("menu_hint")),
        )
}

fn avatar(t: &Theme, name: &str, diameter: f32) -> impl IntoElement {
    let c = &t.colors;
    let initial = name.chars().next().unwrap_or('?').to_uppercase().to_string();
    div()
        .size(px(diameter))
        .flex_none()
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(c.accent.hsla())
        .text_color(c.accent_text.hsla())
        .text_size(px(diameter * 0.42))
        .font_weight(FontWeight::SEMIBOLD)
        .child(initial)
}

/// The answer box. Secret prompts show dots, visible prompts (a second-factor code) show the text.
fn input_field(
    t: &Theme,
    placeholder: &str,
    secret: bool,
    len: usize,
    text: &str,
) -> impl IntoElement {
    let c = &t.colors;
    let caret = div()
        .w(px(2.0))
        .h(px(20.0))
        .rounded(px(1.0))
        .bg(c.accent.hsla());

    let content = if len == 0 {
        div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(caret)
            .child(div().text_color(c.text_muted.hsla()).child(placeholder.to_string()))
    } else if secret {
        let mut dots = div().flex().items_center().gap(px(8.0));
        for _ in 0..len {
            dots = dots.child(div().size(px(9.0)).rounded_full().bg(c.text.hsla()));
        }
        dots.child(caret)
    } else {
        div()
            .flex()
            .items_center()
            .gap(px(2.0))
            .child(div().child(text.to_string()))
            .child(caret)
    };

    div()
        .w_full()
        .h(px(52.0))
        .px(px(18.0))
        .flex()
        .items_center()
        .rounded(px(t.shape.control_radius))
        .bg(c.field_bg.hsla())
        .border_1()
        .border_color(c.field_focus.hsla())
        .child(content)
}

fn primary_button(
    t: &Theme,
    id: &'static str,
    label: &'static str,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let c = &t.colors;
    let hover = c.accent_hover.hsla();
    div()
        .id(id)
        .w_full()
        .h(px(52.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(t.shape.control_radius))
        .bg(c.accent.hsla())
        .text_color(c.accent_text.hsla())
        .font_weight(FontWeight::SEMIBOLD)
        .cursor_pointer()
        .hover(move |s| s.bg(hover))
        .on_click(on_click)
        .child(label)
}

/// A pill in the footer that opens a picker: dot, caption, current value, arrow and shortcut hint.
fn picker_chip(
    t: &Theme,
    id: &'static str,
    caption: &'static str,
    value: String,
    hint: &'static str,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let c = &t.colors;
    let hover_bg = c.surface_hover.hsla();
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(10.0))
        .px(px(16.0))
        .py(px(10.0))
        .rounded_full()
        .bg(c.surface.hsla())
        .border_1()
        .border_color(c.border.hsla())
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .on_click(on_click)
        .child(div().size(px(8.0)).rounded_full().bg(c.accent.hsla()))
        .child(div().text_color(c.text_muted.hsla()).child(caption))
        .child(div().font_weight(FontWeight::MEDIUM).child(value))
        .child(div().text_color(c.text_muted.hsla()).child("▾"))
        .child(
            div()
                .text_size(px(t.font.base_size - 2.0))
                .text_color(c.text_muted.hsla())
                .child(hint),
        )
}

/// Bottom bar. `account` is the current account name plus the handler that opens the account list,
/// and is only given when there are two or more users.
fn footer(
    t: &Theme,
    session_label: String,
    account: Option<(String, Handler)>,
    layout: Option<String>,
    on_session: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    power: Vec<(PowerAction, Handler)>,
) -> impl IntoElement {
    let c = &t.colors;

    // The session chip stays first: its menu is anchored under the left edge.
    let mut pickers = div().flex().items_center().gap(px(12.0)).child(picker_chip(
        t,
        "session-chip",
        tr("session"),
        session_label,
        "F2",
        on_session,
    ));
    if let Some((name, on_account)) = account {
        pickers = pickers.child(picker_chip(t, "account-chip", tr("account"), name, "F3", on_account));
    }

    let mut buttons = div().flex().items_center().gap(px(8.0));
    if let Some(name) = layout {
        buttons = buttons.child(div().px(px(10.0)).text_color(c.text_muted.hsla()).child(name));
    }
    for (action, handler) in power {
        buttons = buttons.child(power_button(t, action.id(), tr(action.key()), handler));
    }

    div()
        .flex()
        .justify_between()
        .items_center()
        .child(pickers)
        .child(buttons)
}

fn session_menu(
    t: &Theme,
    sessions: &[SessionEntry],
    selected: usize,
    cursor: usize,
    cx: &mut Context<Greeter>,
) -> impl IntoElement + use<> {
    let c = &t.colors;
    let mut menu = div()
        .absolute()
        .left(px(48.0))
        .bottom(px(104.0))
        .w(px(280.0))
        .flex()
        .flex_col()
        .gap(px(2.0))
        .p(px(6.0))
        .rounded(px(t.shape.control_radius + 6.0))
        .bg(c.surface.hsla())
        .border_1()
        .border_color(c.border.hsla())
        .shadow_lg();

    for (ix, s) in sessions.iter().enumerate() {
        let hover = c.surface_hover.hsla();
        let is_sel = ix == selected;
        let mut item = div()
            .id(("session", ix))
            .flex()
            .items_center()
            .gap(px(10.0))
            .px(px(12.0))
            .py(px(10.0))
            .rounded(px(t.shape.control_radius))
            .cursor_pointer()
            .hover(move |st| st.bg(hover))
            .on_click(cx.listener(move |this, _: &ClickEvent, w, cx| {
                this.select_session(ix, w, cx)
            }));
        if ix == cursor {
            item = item.bg(c.surface_hover.hsla());
        }
        menu = menu.child(
            item.child(div().size(px(8.0)).rounded_full().bg(if is_sel {
                c.accent.hsla()
            } else {
                transparent_black()
            }))
            .child(
                div()
                    .font_weight(if is_sel { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
                    .child(s.name.clone()),
            ),
        );
    }
    menu
}

fn power_button(
    t: &Theme,
    id: &'static str,
    label: &'static str,
    on_click: Handler,
) -> impl IntoElement {
    let c = &t.colors;
    let hover_bg = c.surface_hover.hsla();
    let hover_text = c.text.hsla();
    div()
        .id(id)
        .px(px(14.0))
        .py(px(10.0))
        .rounded(px(t.shape.control_radius))
        .text_color(c.text_muted.hsla())
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg).text_color(hover_text))
        .on_click(on_click)
        .child(label)
}

fn secondary_button(
    t: &Theme,
    id: &'static str,
    label: &'static str,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let c = &t.colors;
    let hover = c.surface_hover.hsla();
    div()
        .id(id)
        .w_full()
        .h(px(52.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(t.shape.control_radius))
        .border_1()
        .border_color(c.border.hsla())
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .hover(move |s| s.bg(hover))
        .on_click(on_click)
        .child(label)
}

fn power_confirm_card(
    t: &Theme,
    action: PowerAction,
    on_confirm: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_cancel: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let c = &t.colors;
    card_shell(t)
        .child(
            div()
                .text_size(px(t.font.base_size + 8.0))
                .font_weight(FontWeight::SEMIBOLD)
                .child(trf("confirm_title", &[("action", tr(action.key()))])),
        )
        .child(
            div()
                .text_color(c.text_muted.hsla())
                .child(action.confirm_key().map(tr).unwrap_or("")),
        )
        .child(
            div()
                .w_full()
                .flex()
                .gap(px(12.0))
                .child(div().flex_1().child(secondary_button(t, "power-cancel", tr("cancel"), on_cancel)))
                .child(div().flex_1().child(primary_button(t, "power-confirm", tr(action.key()), on_confirm))),
        )
}

fn main() {
    STARTED.get_or_init(Instant::now);
    logging::init(log::LevelFilter::Info, log::LevelFilter::Warn);
    let cfg = Config::load();
    logging::set_levels(cfg.log_level(), cfg.deps_log_level());
    stage("configuration loaded");

    // Under greetd the greeter's stderr does not reach the journal, so also log to a file. Everything
    // logged so far (the config, for instance) was buffered and ends up in it.
    let greetd_sock = std::env::var_os("GREETD_SOCK");
    let under_greetd = greetd_sock.is_some();
    let state_dir = cfg.resolve_state_dir(under_greetd, |k| std::env::var_os(k));
    if let Some(path) = cfg.log_file(under_greetd, &state_dir) {
        logging::set_file(&path);
    }
    log::info!("crema-greeter {} from {}", env!("CARGO_PKG_VERSION"), logging::binary_stamp());

    // The greeter usually has no LANG of its own, so this also looks at the system's locale files.
    let locale = i18n::detect(
        cfg.greeter.locale.as_deref(),
        |k| std::env::var(k).ok(),
        |p| std::fs::read_to_string(p).ok(),
    );
    log::info!("locale {}", locale.tag());
    let _ = CATALOG.set(Catalog::load(&locale, &cfg.greeter.locale_dir));

    let theme = theme::load(cfg.greeter.theme.as_deref());
    log::info!("theme \"{}\"", theme.name);
    let (clock_text, date_text) = clock::format_now(
        &theme.clock.time_format,
        theme.clock.date_format.as_deref(),
        &locale,
    );

    let real_power = under_greetd;
    let backend: Arc<dyn AuthBackend> = match greetd_sock {
        Some(sock) => {
            log::info!("using greetd at {sock:?}");
            Arc::new(GreetdBackend::with_timeout(sock.into(), cfg.greeter.greetd_timeout()))
        }
        None => {
            let flow = match std::env::var("CREMA_MOCK_FLOW") {
                Ok(v) => v.parse().unwrap_or_else(|e| {
                    log::warn!("{e}; using the plain password flow");
                    MockFlow::default()
                }),
                Err(_) => MockFlow::default(),
            };
            log::warn!(
                "GREETD_SOCK not set: MOCK backend ({flow:?} flow; password mocaccino, code 123456), power actions only log"
            );
            Arc::new(MockBackend::new(flow))
        }
    };

    let users = users::discover(&cfg.users.hide);
    let exe_dir = std::env::current_exe().ok().and_then(|p| p.parent().map(std::path::Path::to_path_buf));
    let x11_wrapper = sessions::x11_wrapper(
        cfg.sessions.x11_wrapper.as_deref(),
        exe_dir.as_deref(),
        |p| p.exists(),
    );
    let discovery = sessions::discover_all(&sessions::Sources {
        wayland_dirs: &cfg.sessions.dirs,
        x11_dirs: &cfg.sessions.x11_dirs,
        name_keys: &locale.name_keys(),
        x11_wrapper: &x11_wrapper,
    });
    let sessions = discovery.sessions.clone();
    log::debug!("state dir {}", state_dir.display());
    let remembered = Remembered::load_from(&state_dir);
    log::info!(
        "{} users, {} sessions ({} X11)",
        users.len(),
        sessions.len(),
        sessions.iter().filter(|s| s.is_x11()).count()
    );
    if users.is_empty() {
        log::error!("no login users found");
    }
    if sessions.is_empty() {
        log::error!(
            "no sessions found in {:?} or {:?}",
            cfg.sessions.dirs,
            cfg.sessions.x11_dirs
        );
    }
    // A dead-end login screen is worse than a plain one: under greetd, hand over to the fallback
    // greeter, which can log in users this one does not list (LDAP, hidden accounts, odd shells).
    if under_greetd && users.is_empty() {
        log::error!("no login users: exiting so the fallback greeter takes over");
        std::process::exit(EXIT_NO_USERS);
    }
    if under_greetd && sessions.is_empty() {
        log::error!("no sessions: exiting so the fallback greeter takes over");
        std::process::exit(EXIT_NO_SESSIONS);
    }

    let user_ix = remembered
        .last_user
        .as_ref()
        .and_then(|u| users.iter().position(|x| &x.username == u))
        .unwrap_or(0);
    let session_ix = discovery.initial_index(
        users
            .get(user_ix)
            .and_then(|u| remembered.sessions.get(&u.username))
            .map(String::as_str),
        cfg.sessions.default.as_deref(),
    );
    let power_cfg = cfg.power.clone();

    // Watchdog: a greeter that never draws anything (GPU or compositor trouble) would leave a black
    // screen. Exit instead, so the fallback greeter takes over.
    if under_greetd && cfg.greeter.startup_timeout_secs > 0 {
        let limit = Duration::from_secs(cfg.greeter.startup_timeout_secs);
        std::thread::spawn(move || {
            let started = Instant::now();
            while started.elapsed() < limit {
                if READY.load(Ordering::Relaxed) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(200));
            }
            if !READY.load(Ordering::Relaxed) {
                log::error!(
                    "no window after {limit:?} (last step: {}): exiting so the fallback greeter takes over",
                    current_stage()
                );
                std::process::exit(EXIT_STARTUP_TIMEOUT);
            }
        });
    }

    log::info!(
        "preselected user {}, session {}",
        users.get(user_ix).map_or("-", |u| u.username.as_str()),
        sessions.get(session_ix).map_or("-", |x| x.id.as_str()),
    );

    stage("starting the toolkit");
    application()
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(move |cx: &mut App| {
            stage("toolkit running, opening the window");
            let bounds = Bounds::centered(None, size(px(1280.0), px(800.0)), cx);
            let opened = cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    ..Default::default()
                },
                move |window, cx| {
                    stage("building the view");
                    let installed = cx.text_system().all_font_names();
                    let font_family = SharedString::from(theme::pick_family(
                        &theme.font.family.candidates(),
                        &installed,
                    ));
                    log::info!("font {font_family}");
                    let view = cx.new(|cx| {
                        Greeter::start_clock(cx);
                        Greeter {
                        theme,
                        state: GreeterState {
                            error: None,
                            clock: clock_text,
                            date: date_text,
                        },
                        users,
                        sessions,
                        user_ix,
                        session_ix,
                        menu: Menu::None,
                        cursor: 0,
                        remembered,
                        password: new_password_buf(),
                        backend,
                        phase: Phase::Idle,
                        notices: Vec::new(),
                        conv: None,
                        conv_gen: 0,
                        answered: 0,
                        focus: cx.focus_handle(),
                        real_power,
                        state_dir,
                        power_cfg,
                        locale,
                        font_family,
                        }
                    });
                    let weak = view.downgrade();
                    cx.on_keyboard_layout_change(move |cx| {
                        weak.update(cx, |_, cx| cx.notify()).ok();
                    })
                    .detach();
                    let focus = view.read(cx).focus.clone();
                    window.focus(&focus, cx);
                    view
                },
            );
            // The window is created asynchronously; if that fails there is nothing to show and
            // nothing to close, so quit with a failure status instead of idling on a black screen.
            cx.spawn(async move |cx| {
                if let Err(e) = opened.await {
                    log::error!("cannot open the window: {e}");
                    WINDOW_FAILED.store(true, Ordering::Relaxed);
                    cx.update(|cx| cx.quit());
                }
            })
            .detach();
            cx.activate(true);
        });

    if WINDOW_FAILED.load(Ordering::Relaxed) {
        std::process::exit(EXIT_NO_WINDOW);
    }
}
