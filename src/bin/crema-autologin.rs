//! crema-autologin: turn autologin on or off by managing the `[initial_session]` block of
//! /etc/crema/greetd.toml (see the `autologin` module in crema_core). Built for live images, where the live
//! user is created at boot and has to be logged in without a password.

use crema_core::{autologin, config::Config, sessions, users};
use std::{
    fs,
    path::{Path, PathBuf},
    process::ExitCode,
};

const USAGE: &str = "\
usage: crema-autologin enable --user NAME [--session ID] [--file PATH] [--no-check]
       crema-autologin disable [--file PATH]
       crema-autologin status [--file PATH]

  enable    log NAME in automatically, once per boot, instead of showing the greeter
  disable   remove what 'enable' wrote
  status    exit status 0 when autologin is configured, 1 when it is not

  --session ID  an id as the greeter lists it (\"plasma\", \"x11:xfce\"; \"xfce\" and \"default\" work too).
                Default: sessions.default from crema.toml, else the first session.
  --file PATH   greetd's configuration for Crema (default /etc/crema/greetd.toml)
  --no-check    do not require NAME to exist in /etc/passwd
";

const DEFAULT_FILE: &str = "/etc/crema/greetd.toml";

struct Opts {
    user: Option<String>,
    session: Option<String>,
    file: PathBuf,
    no_check: bool,
}

fn parse_opts(args: &[String]) -> Result<Opts, String> {
    let mut opts = Opts { user: None, session: None, file: PathBuf::from(DEFAULT_FILE), no_check: false };
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let (flag, inline) = match arg.split_once('=') {
            Some((f, v)) if f.starts_with("--") => (f, Some(v.to_string())),
            _ => (arg.as_str(), None),
        };
        let mut value = |what: &str| -> Result<String, String> {
            inline.clone().or_else(|| it.next().cloned()).ok_or_else(|| format!("{what} needs a value"))
        };
        match flag {
            "--user" => opts.user = Some(value("--user")?),
            "--session" => opts.session = Some(value("--session")?),
            "--file" => opts.file = PathBuf::from(value("--file")?),
            "--no-check" => opts.no_check = true,
            other => return Err(format!("unknown option {other:?}\n{USAGE}")),
        }
    }
    Ok(opts)
}

fn read(file: &Path) -> Result<String, String> {
    fs::read_to_string(file).map_err(|e| {
        format!("cannot read {}: {e} (is the crema service installed? contrib/dev-install.sh --with-service)", file.display())
    })
}

/// Atomic, keeping the file's permissions.
fn write(file: &Path, content: &str) -> Result<(), String> {
    let mut tmp = file.as_os_str().to_owned();
    tmp.push(".crema-tmp");
    let tmp = PathBuf::from(tmp);
    fs::write(&tmp, content).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
    if let Ok(meta) = fs::metadata(file) {
        let _ = fs::set_permissions(&tmp, meta.permissions());
    }
    fs::rename(&tmp, file).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("cannot replace {}: {e}", file.display())
    })
}

fn enable(o: Opts) -> Result<u8, String> {
    let user = o.user.ok_or("enable needs --user NAME")?;
    if user == "root" {
        return Err("refusing to set up autologin for root".into());
    }
    if !o.no_check {
        let passwd = fs::read_to_string("/etc/passwd").unwrap_or_default();
        if !users::exists_in(&passwd, &user) {
            return Err(format!("no user {user:?} in /etc/passwd (--no-check skips this check)"));
        }
    }

    // The sessions exactly as the greeter sees them.
    let cfg = Config::load();
    let exe_dir = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf));
    let wrapper = sessions::x11_wrapper(cfg.sessions.x11_wrapper.as_deref(), exe_dir.as_deref(), |p| p.exists());
    let discovery = sessions::discover_all(&sessions::Sources {
        wayland_dirs: &cfg.sessions.dirs,
        x11_dirs: &cfg.sessions.x11_dirs,
        name_keys: &[],
        x11_wrapper: &wrapper,
    });
    if discovery.sessions.is_empty() {
        return Err(format!(
            "no sessions found in {:?} or {:?}",
            cfg.sessions.dirs, cfg.sessions.x11_dirs
        ));
    }
    let index = match o.session.as_deref().or(cfg.sessions.default.as_deref()) {
        Some(wanted) => discovery.find(wanted).ok_or_else(|| {
            let ids: Vec<&str> = discovery.sessions.iter().map(|s| s.id.as_str()).collect();
            format!("no session {wanted:?}; available: {}", ids.join(", "))
        })?,
        None => 0,
    };
    let session = &discovery.sessions[index];
    let command = autologin::session_command(session);

    let updated = autologin::enable(&read(&o.file)?, &user, &command).map_err(|e| e.to_string())?;
    write(&o.file, &updated)?;
    println!("autologin enabled: user {user}, session {} ({})", session.id, session.name);
    println!("  command: {command}");
    println!("It applies the next time greetd starts, and only once per boot.");
    Ok(0)
}

fn disable(o: Opts) -> Result<u8, String> {
    let text = read(&o.file)?;
    let (updated, found) = autologin::disable(&text).map_err(|e| e.to_string())?;
    if !found {
        println!("autologin was not enabled by crema-autologin: nothing to do");
        if let Ok(autologin::Status::Foreign { user, .. }) = autologin::status(&text) {
            println!("note: {} has an [initial_session] for {user:?} that was written by hand", o.file.display());
        }
        return Ok(0);
    }
    write(&o.file, &updated)?;
    println!("autologin disabled");
    Ok(0)
}

fn status(o: Opts) -> Result<u8, String> {
    match autologin::status(&read(&o.file)?).map_err(|e| e.to_string())? {
        autologin::Status::Disabled => {
            println!("autologin: off");
            Ok(1)
        }
        autologin::Status::Enabled { user, command } => {
            println!("autologin: on, user {user}");
            println!("  command: {command}");
            Ok(0)
        }
        autologin::Status::Foreign { user, command } => {
            println!("autologin: on, user {user} (written by hand, not by crema-autologin)");
            println!("  command: {command}");
            Ok(0)
        }
    }
}

fn run(args: &[String]) -> Result<u8, String> {
    let Some((command, rest)) = args.split_first() else {
        return Err(format!("missing command\n{USAGE}"));
    };
    match command.as_str() {
        "enable" => enable(parse_opts(rest)?),
        "disable" => disable(parse_opts(rest)?),
        "status" => status(parse_opts(rest)?),
        "-h" | "--help" | "help" => {
            print!("{USAGE}");
            Ok(0)
        }
        other => Err(format!("unknown command {other:?}\n{USAGE}")),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(code) => ExitCode::from(code),
        Err(message) => {
            eprintln!("crema-autologin: {message}");
            ExitCode::from(2)
        }
    }
}
