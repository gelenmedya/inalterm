//! Command line. rustyfiles starts its add-ons with `--lang <code>` and `--theme <system|light|dark|black>`, and
//! inalterm with `--cwd <folder>` ("open a terminal here"); `--x v` and `--x=v` both work. A bare path is taken as the
//! folder too. Unknown options are ignored, so a newer rustyfiles never stops an older inalterm from starting.

use std::path::PathBuf;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Args {
    pub lang: Option<String>,
    /// rustyfiles' `theme` setting; used while its settings.toml can't be found.
    pub theme: Option<String>,
    /// The folder the first terminal and the file tree start in.
    pub cwd: Option<PathBuf>,
    /// Everything after `--`: a command typed into the first terminal's shell once it starts.
    pub command: Option<String>,
}

/// Joins the argv after `--` back into one line. A single argument is a whole command line
/// already (a launcher passing `$cmd` as one string): typed verbatim, never re-quoted —
/// `"mimo -s x"` would be printed as an expression by PowerShell instead of running.
/// Several arguments are separate argv words: those with spaces get quoted.
fn join_command(parts: &[String]) -> String {
    if parts.len() == 1 {
        return parts[0].clone();
    }
    parts
        .iter()
        .map(|p| {
            if p.contains(' ') || p.contains('"') {
                format!("\"{}\"", p.replace('"', "\\\""))
            } else {
                p.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn parse(args: impl IntoIterator<Item = String>) -> Args {
    let mut out = Args::default();
    let mut it = args.into_iter().peekable();
    while let Some(a) = it.next() {
        // macOS LaunchServices passes `-psn_0_...` when launching an app bundle from Finder/Spotlight/Dock.
        if a.starts_with("-psn_") {
            continue;
        }
        // `--` ends the options: the rest is a command for the first terminal (wt-style).
        if a == "--" {
            let rest: Vec<String> = it.collect();
            if !rest.is_empty() {
                out.command = Some(join_command(&rest));
            }
            break;
        }
        if !a.starts_with("--") {
            if out.cwd.is_none() && !a.is_empty() {
                out.cwd = Some(PathBuf::from(a));
            }
            continue;
        }
        let (name, inline) = match a.split_once('=') {
            Some((n, v)) => (n.to_string(), Some(v.to_string())),
            None => (a, None),
        };
        let value = |it: &mut std::iter::Peekable<_>| -> Option<String> {
            inline.clone().or_else(|| it.next_if(|v: &String| !v.starts_with("--"))).filter(|v| !v.is_empty())
        };
        match name.as_str() {
            "--lang" => out.lang = value(&mut it),
            "--theme" => out.theme = value(&mut it),
            "--cwd" => out.cwd = value(&mut it).map(PathBuf::from),
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(a: &[&str]) -> Args {
        parse(a.iter().map(|s| s.to_string()))
    }

    #[test]
    fn options() {
        let a = p(&["--lang", "tr", "--theme=dark", "--cwd", r"C:\x y"]);
        assert_eq!(a.lang.as_deref(), Some("tr"));
        assert_eq!(a.theme.as_deref(), Some("dark"));
        assert_eq!(a.cwd, Some(PathBuf::from(r"C:\x y")));
        assert_eq!(a.command, None);
    }

    #[test]
    fn command_after_dashdash() {
        let a = p(&["--cwd", r"D:\x", "--", "mimo", "-s", "ses_abc"]);
        assert_eq!(a.cwd, Some(PathBuf::from(r"D:\x")));
        assert_eq!(a.command.as_deref(), Some("mimo -s ses_abc"));

        let b = p(&["--", "pwsh", "-Command", "1 + 1"]);
        assert_eq!(b.command.as_deref(), Some("pwsh -Command \"1 + 1\""));

        // `--` with nothing after it is not a command
        let c = p(&["--cwd", r"C:\y", "--"]);
        assert_eq!(c.cwd, Some(PathBuf::from(r"C:\y")));
        assert_eq!(c.command, None);

        // a whole command as ONE argument stays verbatim (no re-quoting)
        let d = p(&["--", "mimo -s ses_abc"]);
        assert_eq!(d.command.as_deref(), Some("mimo -s ses_abc"));
    }

    #[test]
    fn bare_path_is_the_folder() {
        assert_eq!(p(&[r"D:\code"]).cwd, Some(PathBuf::from(r"D:\code")));
        assert_eq!(p(&["--cwd", r"C:\a", r"D:\b"]).cwd, Some(PathBuf::from(r"C:\a")));
    }

    #[test]
    fn unknown_and_missing_values_are_ignored() {
        assert_eq!(p(&["--future", "--lang"]), Args::default());
        assert_eq!(p(&["--lang", "--theme", "dark"]).theme.as_deref(), Some("dark"));
    }

    #[test]
    fn macos_psn_arg_is_ignored() {
        assert_eq!(p(&["-psn_0_123456"]), Args::default());
    }
}
