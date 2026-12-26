//! Finding and starting other programs (`executable-resolution/`, `utils/spawn.ts`,
//! `utils/windows-command.ts`).
//!
//! On Windows a bare name only ever starts `<name>.exe`, while npm installs commands as
//! `<name>.cmd` beside an extensionless script for Unix shells that Windows cannot run.
//! [`find`] returns the file that does start. Rust runs a `.cmd` or `.bat` given by its full
//! path through cmd.exe and escapes the arguments itself; [`args`] covers what it cannot.
//! Elsewhere a program is started by the name it was given.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use tokio::process::Command;

/// What Windows starts, in the order tried within one directory.
const WINDOWS_EXTENSIONS: [&str; 4] = ["exe", "com", "cmd", "bat"];

fn has_extension(path: &Path, extensions: &[&str]) -> bool {
    path.extension()
        .and_then(OsStr::to_str)
        .is_some_and(|e| extensions.iter().any(|x| e.eq_ignore_ascii_case(x)))
}

/// A batch script, which only cmd.exe can run.
pub fn is_batch(program: &Path) -> bool {
    has_extension(program, &["cmd", "bat"])
}

/// `path` itself when Windows can start it, else with an extension that makes it so.
fn windows_file(path: &Path) -> Option<PathBuf> {
    if has_extension(path, &WINDOWS_EXTENSIONS) {
        return path.is_file().then(|| path.to_path_buf());
    }
    WINDOWS_EXTENSIONS.iter().find_map(|ext| {
        let mut name = path.as_os_str().to_owned();
        name.push(".");
        name.push(ext);
        Some(PathBuf::from(name)).filter(|p| p.is_file())
    })
}

/// `windowsExecutableResolution.find`: a path as given, a name in `dirs`, then among the
/// packages WinGet unpacked without putting them on PATH.
fn find_windows(command: &str, dirs: &[PathBuf], local_app_data: Option<&Path>) -> Option<PathBuf> {
    if command.contains(['/', '\\']) {
        return windows_file(Path::new(command));
    }
    let found = dirs
        .iter()
        .filter(|dir| !dir.as_os_str().is_empty())
        .find_map(|dir| windows_file(&dir.join(command)));
    found.or_else(|| {
        let packages = local_app_data?.join("Microsoft/WinGet/Packages");
        std::fs::read_dir(packages)
            .ok()?
            .flatten()
            .map(|package| package.path().join(format!("{command}.exe")))
            .find(|p| p.is_file())
    })
}

fn find_unix(command: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
    if command.contains('/') {
        return Some(PathBuf::from(command)).filter(|p| p.is_file());
    }
    dirs.iter()
        .map(|dir| dir.join(command))
        .find(|p| p.is_file())
}

/// The file `command` starts when looked for in `dirs`.
pub fn find_in(command: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
    let command = command.trim();
    if command.is_empty() {
        return None;
    }
    if cfg!(windows) {
        let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
        find_windows(command, dirs, local.as_deref())
    } else {
        find_unix(command, dirs)
    }
}

fn dirs(path: Option<&OsStr>) -> Vec<PathBuf> {
    path.map(|p| std::env::split_paths(p).collect())
        .unwrap_or_default()
}

/// The file `command` starts on this host: a path to it, or a name on PATH.
pub fn find(command: &str) -> Option<PathBuf> {
    find_in(command, &dirs(std::env::var_os("PATH").as_deref()))
}

/// What to pass to `Command::new` so that `name` starts with `env` set.
fn program(name: &OsStr, env: &[(String, String)]) -> OsString {
    if !cfg!(windows) {
        return name.to_owned();
    }
    let own = env
        .iter()
        .rfind(|(k, _)| k.eq_ignore_ascii_case("PATH"))
        .map(|(_, v)| OsString::from(v))
        .or_else(|| std::env::var_os("PATH"));
    name.to_str()
        .and_then(|n| find_in(n, &dirs(own.as_deref())))
        .map_or_else(|| name.to_owned(), PathBuf::into_os_string)
}

/// A command for a tool that may be installed as a script on Windows: providers, npm and
/// other CLIs. One that cannot be found keeps its name, so starting it says so.
pub fn tool(name: impl AsRef<OsStr>) -> Command {
    tool_for(name, &[])
}

/// [`tool`], looked up on the PATH in `env` if it has one. The caller still sets `env`.
pub fn tool_for(name: impl AsRef<OsStr>, env: &[(String, String)]) -> Command {
    hidden(program(name.as_ref(), env))
}

/// [`tool_for`] for what `procs::spawn` starts, an agent above all: on Linux it takes no copy of
/// the daemon's memory map (`launch`). Not to be started another way: it ends with the thread
/// that started it.
pub fn agent_for(name: impl AsRef<OsStr>, env: &[(String, String)]) -> Command {
    launched(name.as_ref()).unwrap_or_else(|| tool_for(name, env))
}

fn launched(program: &OsStr) -> Option<Command> {
    #[cfg(target_os = "linux")]
    return crate::launch::command(program).map(Command::from);
    #[cfg(not(target_os = "linux"))]
    {
        let _ = program;
        None
    }
}

/// `windowsHide`: a daemon started in the background has no console to share, so Windows
/// would open a window for every console program it runs.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

/// A command that opens no console window on Windows and does not inherit this install's
/// internal settings (`startup_env::private_keys`). Nothing outside this file and tests
/// makes a `Command` another way.
pub fn hidden(program: impl AsRef<OsStr>) -> Command {
    hidden_std(program).into()
}

/// [`hidden`] for a blocking caller.
pub fn hidden_std(program: impl AsRef<OsStr>) -> std::process::Command {
    let mut command = daemon_std(program);
    crate::oom_score::raise(&mut command);
    command
}

/// [`hidden_std`] for the daemon's own short, frequent questions (`git status`, `ps`). Raising the
/// OOM score needs code between fork and exec, and that makes the kernel copy the page tables of
/// the whole daemon for every start: 50 ms per GB it holds, and page faults in every thread
/// after. Without it the child borrows the daemon's memory until it execs, in under 1 ms at any
/// size. So set nothing on it that needs a fork: no `pre_exec`, and no `PATH`.
pub fn quick_std(program: impl AsRef<OsStr>) -> std::process::Command {
    daemon_std(program)
}

/// [`hidden_std`] for what is a daemon or starts one (a restart, an update): it is not marked to
/// be killed first when memory runs out.
pub fn daemon_std(program: impl AsRef<OsStr>) -> std::process::Command {
    #[allow(unused_mut)]
    let mut command = std::process::Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    for key in crate::startup_env::private_keys() {
        command.env_remove(key);
    }
    command
}

/// The daemon starting itself again: in the console it was started from, when there is one.
#[cfg(windows)]
pub fn successor(program: impl AsRef<OsStr>) -> std::process::Command {
    // SAFETY: a plain query about this process.
    let console = unsafe { windows_sys::Win32::System::Console::GetConsoleWindow() };
    if console.is_null() {
        daemon_std(program)
    } else {
        std::process::Command::new(program)
    }
}

/// Variables that belong to this process: how it runs, and the Claude Code session it may have
/// been started from, which would stop another from starting.
const OWN_ENV: &[&str] = &[
    "FROGG_NODE_ENV",
    "FROGG_DESKTOP_MANAGED",
    "FROGG_SUPERVISED",
    "ELECTRON_RUN_AS_NODE",
    "ELECTRON_NO_ATTACH_CONSOLE",
    "ESBUILD_BINARY_PATH",
    "CLAUDECODE",
    "CLAUDE_CODE_ENTRYPOINT",
    "CLAUDE_CODE_SSE_PORT",
    "CLAUDE_AGENT_SDK_VERSION",
];

/// Whether a program that is not the daemon's own must not inherit `key`. A fork's daemon maps
/// its `<PREFIX>_*` settings onto `FROGG_*`; stock Frogg started below it would read those and
/// talk to the wrong daemon (`withoutInternalBrandEnv`).
fn is_daemon_env(key: &str, prefix: &str) -> bool {
    let prefix = prefix.trim_end_matches('_');
    OWN_ENV.contains(&key)
        || key.starts_with("FROGG_RS_")
        || (!prefix.is_empty()
            && prefix != "FROGG"
            && key.starts_with("FROGG_")
            && !key.starts_with(&format!("{prefix}_")))
}

/// A project's own command line (`buildStringCommandShellInvocation`): bash, or PowerShell on
/// Windows, without the startup files that could rewrite its environment.
pub fn project_shell(script: &str) -> Command {
    shell(script, |program| hidden(program))
}

/// [`project_shell`], as [`agent_for`]: only for `procs::spawn`, since it ends with the thread
/// that started it.
pub fn agent_shell(script: &str) -> Command {
    shell(script, |program| agent_for(program, &[]))
}

fn shell(script: &str, make: impl FnOnce(&str) -> Command) -> Command {
    let (shell, args) = project_shell_args(cfg!(windows));
    let mut command = make(shell);
    command.args(args).arg(script).env_remove("BASH_ENV");
    command
}

fn project_shell_args(windows: bool) -> (&'static str, &'static [&'static str]) {
    if windows {
        let args = &[
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
        ];
        return ("powershell", args);
    }
    ("bash", &["-c"])
}

/// Keeps the daemon's private variables from `command` (`createExternalProcessEnv`). Call it
/// after setting the command's own, which stay.
pub fn without_daemon_env(command: &mut Command) {
    let set: Vec<OsString> = command
        .as_std()
        .get_envs()
        .map(|(key, _)| key.to_owned())
        .collect();
    for key in daemon_env() {
        if !set.contains(&key) {
            command.env_remove(&key);
        }
    }
}

/// The variables [`without_daemon_env`] keeps back, for programs started another way.
pub fn daemon_env() -> Vec<OsString> {
    std::env::vars_os()
        .map(|(key, _)| key)
        .filter(|key| {
            key.to_str()
                .is_some_and(|k| is_daemon_env(k, crate::branding::ENV_PREFIX))
        })
        .collect()
}

/// This install's command line client (`resolveFroggCliExecutablePath`): the one it was told to
/// use, else the launcher beside the daemon.
pub fn own_cli() -> Option<PathBuf> {
    let configured = std::env::var("FROGG_CLI").unwrap_or_default();
    if !configured.trim().is_empty() {
        return std::path::absolute(configured.trim()).ok();
    }
    cli_in(std::env::current_exe().ok()?.parent()?)
}

fn cli_in(dir: &Path) -> Option<PathBuf> {
    let suffixes: &[&str] = if cfg!(windows) {
        &[".cmd", ".exe"]
    } else {
        &[""]
    };
    [crate::branding::CLI_NAME, "frogg"]
        .iter()
        .flat_map(|name| suffixes.iter().map(move |ext| format!("{name}{ext}")))
        .map(|file| dir.join(file))
        .find(|path| path.is_file())
}

/// cmd.exe ends its command line at a line break and has no escape for one.
fn one_line(arg: &str) -> String {
    arg.replace("\r\n", " ").replace(['\r', '\n'], " ")
}

/// Adds `args`, with line breaks as spaces when the program is a batch script: the text
/// after one would otherwise be lost.
pub fn args<S: AsRef<str>>(command: &mut Command, args: impl IntoIterator<Item = S>) {
    let batch = is_batch(Path::new(command.as_std().get_program()));
    for arg in args {
        if batch {
            command.arg(one_line(arg.as_ref()));
        } else {
            command.arg(arg.as_ref());
        }
    }
}

/// `escapeCmdExeMetaChars`.
fn escape_meta(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if "()%!^\"`<>&|;, *?".contains(c) {
            out.push('^');
        }
        out.push(c);
    }
    out
}

/// `escapeCmdExeArgument`: quoted for the program behind the script, then escaped for
/// cmd.exe twice, which reads the line once itself and again when the script passes `%*` on.
fn escape_argument(arg: &str) -> String {
    let mut quoted = String::from("\"");
    let mut slashes = 0;
    for c in one_line(arg).chars() {
        match c {
            '\\' => slashes += 1,
            '"' => {
                quoted.extend(std::iter::repeat_n('\\', slashes + 1));
                slashes = 0;
            }
            _ => slashes = 0,
        }
        quoted.push(c);
    }
    quoted.extend(std::iter::repeat_n('\\', slashes));
    quoted.push('"');
    escape_meta(&escape_meta(&quoted))
}

/// The cmd.exe command line that runs the batch `script` with `args`
/// (`resolveTerminalSpawnCommand`), for launchers that quote arguments their own way.
pub fn batch_line<S: AsRef<str>>(script: &str, args: &[S]) -> String {
    std::iter::once(escape_meta(script))
        .chain(args.iter().map(|a| escape_argument(a.as_ref())))
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
#[path = "command_tests.rs"]
mod tests;
