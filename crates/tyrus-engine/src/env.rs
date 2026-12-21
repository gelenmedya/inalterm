//! The child's environment, built as Windows Terminal builds it: the user's current environment as the registry has it
//! (user + system variables, a fresh PATH), not whatever launched Tyrus. Then the terminal's own variables, then the
//! caller's. Without the registry block (the API failed), the inherited environment is used minus the identity
//! variables of other terminals.

use std::ffi::OsString;

/// Variables that name the terminal a process runs in. Inherited from another terminal they lie about this one.
const FOREIGN_EXACT: &[&str] = &[
    "WT_SESSION",
    "WT_PROFILE_ID",
    "TERM_PROGRAM",
    "TERM_PROGRAM_VERSION",
    "TERM_SESSION_ID",
    "TERMINAL_EMULATOR",
    "TERM_FEATURES",
    "LC_TERMINAL",
    "LC_TERMINAL_VERSION",
    "COLORTERM",
    "TERM",
    "WINDOWID",
    "ConEmuANSI",
    "ConEmuPID",
    "ConEmuHWND",
];
const FOREIGN_PREFIX: &[&str] = &["ALACRITTY_", "WEZTERM_", "KITTY_", "VSCODE_", "ITERM_", "KONSOLE_", "GHOSTTY_"];

/// Tyrus's own development variables: never inherited from the parent process.
const OWN_PREFIX: &str = "TYRUS_";

/// Explicit terminal-identity and IPC variables that `extra` IS allowed to inject into child shells.
const OWN_ALLOWLIST: &[&str] = &[
    "TYRUS_ID",
    "TYRUS_SESSION",
    "TYRUS_CTL",
    "TYRUS_META",
    "TYRUS_SOCKET",
    "TYRUS_TOKEN",
];

fn upper(k: &OsString) -> String {
    k.to_string_lossy().to_ascii_uppercase()
}

fn is_own(key: &str) -> bool {
    key.starts_with(OWN_PREFIX)
}

pub fn is_allowed_tyrus_var(key: &str) -> bool {
    OWN_ALLOWLIST.iter().any(|k| k.eq_ignore_ascii_case(key))
}

fn is_foreign(key: &str) -> bool {
    FOREIGN_EXACT.iter().any(|k| k.eq_ignore_ascii_case(key)) || FOREIGN_PREFIX.iter().any(|p| key.starts_with(p))
}

/// The child's variables, sorted by name (case-insensitive, as CreateProcess wants them) with no duplicate names.
///
/// `fresh`: the user's environment block (`None` when it could not be made). `inherited`: this process's environment.
/// `extra`: set last, in order, each replacing an earlier variable of the same name.
pub fn child_env(
    fresh: Option<Vec<(OsString, OsString)>>,
    inherited: impl IntoIterator<Item = (OsString, OsString)>,
    extra: &[(String, String)],
) -> Vec<(OsString, OsString)> {
    let base: Vec<(OsString, OsString)> = match fresh {
        Some(f) => f.into_iter().filter(|(k, _)| !is_own(&upper(k))).collect(),
        None => inherited.into_iter().filter(|(k, _)| { let u = upper(k); !is_own(&u) && !is_foreign(&u) }).collect(),
    };
    // keyed by upper-case name: the last one written wins, its own spelling kept
    let mut map: std::collections::BTreeMap<String, (OsString, OsString)> = std::collections::BTreeMap::new();
    for (k, v) in base {
        // "=C:" style per-drive folders are kept (they start with '='), empty names are not
        if k.is_empty() {
            continue;
        }
        map.insert(upper(&k), (k, v));
    }
    for (k, v) in extra {
        let u = k.to_ascii_uppercase();
        if k.is_empty() || (is_own(&u) && !is_allowed_tyrus_var(&u)) {
            continue;
        }
        map.insert(u, (k.into(), v.into()));
    }
    map.into_values().collect()
}

/// Prepends `dirs` to the child's `PATH` entry (skipping directories already present, preserving the fresh registry
/// `PATH` on Windows and inheriting `PATH` on Unix).
pub fn prepend_path(vars: &mut Vec<(OsString, OsString)>, dirs: &[std::path::PathBuf]) {
    if dirs.is_empty() {
        return;
    }
    let idx = vars.iter().position(|(k, _)| k.to_string_lossy().eq_ignore_ascii_case("PATH"));
    let existing: Vec<std::path::PathBuf> = idx
        .map(|i| std::env::split_paths(&vars[i].1).collect())
        .unwrap_or_default();
    let mut merged: Vec<std::path::PathBuf> = Vec::with_capacity(dirs.len() + existing.len());
    let same = |a: &std::path::Path, b: &std::path::Path| {
        if cfg!(windows) {
            a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy())
        } else {
            a == b
        }
    };
    for d in dirs {
        if !merged.iter().any(|m| same(m, d)) && !existing.iter().any(|e| same(e, d)) {
            merged.push(d.clone());
        }
    }
    merged.extend(existing);
    if let Ok(joined) = std::env::join_paths(&merged) {
        if let Some(i) = idx {
            vars[i].1 = joined;
        } else {
            vars.push((OsString::from("PATH"), joined));
        }
    }
}

/// The variables as a CreateProcess environment block (UTF-16, `name=value\0` each, an extra `\0` at the end).
#[cfg(windows)]
pub fn to_block(vars: &[(OsString, OsString)]) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    let mut out = Vec::new();
    for (k, v) in vars {
        out.extend(k.encode_wide());
        out.push('=' as u16);
        out.extend(v.encode_wide());
        out.push(0);
    }
    if vars.is_empty() {
        out.push(0);
    }
    out.push(0);
    out
}

/// Splits an environment block (as CreateEnvironmentBlock makes it) into its variables.
#[cfg(windows)]
pub fn parse_block(units: &[u16]) -> Vec<(OsString, OsString)> {
    use std::os::windows::ffi::OsStringExt;
    let mut out = Vec::new();
    for entry in units.split(|&u| u == 0) {
        if entry.is_empty() {
            break;
        }
        // a name may start with '=' ("=C:=C:\x"): the separator is the first '=' after the first unit
        let Some(eq) = entry.iter().skip(1).position(|&u| u == '=' as u16).map(|i| i + 1) else { continue };
        out.push((OsString::from_wide(&entry[..eq]), OsString::from_wide(&entry[eq + 1..])));
    }
    out
}

/// The user's current environment from the registry (CreateEnvironmentBlock with this process's token, nothing
/// inherited). `None` when Windows says no.
#[cfg(windows)]
pub fn user_environment() -> Option<Vec<(OsString, OsString)>> {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Security::{TOKEN_DUPLICATE, TOKEN_IMPERSONATE, TOKEN_QUERY};
    use windows::Win32::System::Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock};
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    unsafe {
        let mut token = HANDLE::default();
        if let Err(e) = OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_IMPERSONATE, &mut token) {
            log::warn!("OpenProcessToken: {e}");
            return None;
        }
        let mut block: *mut core::ffi::c_void = std::ptr::null_mut();
        let made = CreateEnvironmentBlock(&mut block, Some(token), false);
        let _ = CloseHandle(token);
        if let Err(e) = made {
            log::warn!("CreateEnvironmentBlock: {e}");
            return None;
        }
        // the block ends with two zero units
        let p = block as *const u16;
        let mut len = 0usize;
        while !(*p.add(len) == 0 && *p.add(len + 1) == 0) {
            len += 1;
        }
        let vars = parse_block(std::slice::from_raw_parts(p, len + 2));
        let _ = DestroyEnvironmentBlock(block);
        Some(vars)
    }
}

#[cfg(test)]
mod tests {
    use super::child_env;
    use std::ffi::OsString;

    fn vars(list: &[(&str, &str)]) -> Vec<(OsString, OsString)> {
        list.iter().map(|(k, v)| (OsString::from(*k), OsString::from(*v))).collect()
    }

    fn get<'a>(env: &'a [(OsString, OsString)], key: &str) -> Option<&'a str> {
        env.iter().find(|(k, _)| k.to_string_lossy().eq_ignore_ascii_case(key)).map(|(_, v)| v.to_str().unwrap())
    }

    #[test]
    fn the_fresh_block_wins_over_what_launched_us() {
        let fresh = vars(&[("Path", "C:\\new"), ("USERPROFILE", "C:\\Users\\u")]);
        let inherited = vars(&[("Path", "C:\\old"), ("NO_COLOR", "1"), ("WT_SESSION", "x"), ("TYRUS_TYPE", "ls")]);
        let env = child_env(Some(fresh), inherited, &[("TERM".into(), "xterm-256color".into())]);
        assert_eq!(get(&env, "PATH"), Some("C:\\new"));
        assert_eq!(get(&env, "NO_COLOR"), None);
        assert_eq!(get(&env, "WT_SESSION"), None);
        assert_eq!(get(&env, "TYRUS_TYPE"), None);
        assert_eq!(get(&env, "TERM"), Some("xterm-256color"));
    }

    #[test]
    fn without_the_block_foreign_terminal_variables_are_dropped() {
        let inherited = vars(&[
            ("Path", "C:\\old"),
            ("NO_COLOR", "1"),
            ("WT_SESSION", "x"),
            ("WT_PROFILE_ID", "{y}"),
            ("TERM_PROGRAM", "vscode"),
            ("VSCODE_INJECTION", "1"),
            ("TYRUS_CONFIG_DIR", "C:\\t"),
        ]);
        let env = child_env(None, inherited, &[("TERM_PROGRAM".into(), "tyrus".into())]);
        assert_eq!(get(&env, "PATH"), Some("C:\\old"));
        assert_eq!(get(&env, "NO_COLOR"), Some("1"));
        assert_eq!(get(&env, "WT_SESSION"), None);
        assert_eq!(get(&env, "WT_PROFILE_ID"), None);
        assert_eq!(get(&env, "VSCODE_INJECTION"), None);
        assert_eq!(get(&env, "TYRUS_CONFIG_DIR"), None);
        assert_eq!(get(&env, "TERM_PROGRAM"), Some("tyrus"));
    }

    #[test]
    fn allowed_tyrus_identity_vars_pass_through_extra_but_not_inherited() {
        let fresh = vars(&[("Path", "C:\\w"), ("TYRUS_ID", "999"), ("TYRUS_TYPE", "evil")]);
        let env = child_env(
            Some(fresh),
            vec![],
            &[
                ("TYRUS_ID".into(), "2".into()),
                ("TYRUS_SESSION".into(), "default".into()),
                ("TYRUS_TYPE".into(), "blocked".into()),
            ],
        );
        assert_eq!(get(&env, "TYRUS_ID"), Some("2"));
        assert_eq!(get(&env, "TYRUS_SESSION"), Some("default"));
        assert_eq!(get(&env, "TYRUS_TYPE"), None);
    }

    #[test]
    fn prepend_path_keeps_existing_and_deduplicates() {
        let mut env = vars(&[("Path", "/usr/bin:/bin")]);
        super::prepend_path(
            &mut env,
            &[std::path::PathBuf::from("/opt/tyrus"), std::path::PathBuf::from("/usr/bin")],
        );
        let p = get(&env, "PATH").unwrap();
        let parts: Vec<std::path::PathBuf> = std::env::split_paths(p).collect();
        assert_eq!(parts[0], std::path::Path::new("/opt/tyrus"));
        assert_eq!(parts.iter().filter(|d| d.as_path() == std::path::Path::new("/usr/bin")).count(), 1);
    }

    #[test]
    fn names_are_case_insensitive_sorted_and_later_wins() {
        let fresh = vars(&[("b", "1"), ("A", "2"), ("=C:", "C:\\x")]);
        let env = child_env(Some(fresh), vec![], &[("B".into(), "3".into()), ("c".into(), "4".into())]);
        let names: Vec<String> = env.iter().map(|(k, _)| k.to_string_lossy().into_owned()).collect();
        assert_eq!(names, vec!["=C:", "A", "B", "c"]);
        assert_eq!(get(&env, "b"), Some("3"));
    }

    #[cfg(windows)]
    #[test]
    fn blocks_round_trip_and_the_user_block_has_a_path() {
        let v = vars(&[("=C:", "C:\\x"), ("A", "b=c"), ("Path", "C:\\w")]);
        assert_eq!(super::parse_block(&super::to_block(&v)), v);
        let user = super::user_environment().expect("CreateEnvironmentBlock");
        assert!(user.iter().any(|(k, _)| k.to_string_lossy().eq_ignore_ascii_case("PATH")));
    }
}
