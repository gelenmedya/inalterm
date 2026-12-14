//! Command line. rustyfiles starts its add-ons with `--lang <code>` and `--theme <system|light|dark|black>`, and
//! Tyrus with `--cwd <folder>` ("open a terminal here"); `--x v` and `--x=v` both work. A bare path is taken as the
//! folder too. Unknown options are ignored, so a newer rustyfiles never stops an older Tyrus from starting.

use std::path::PathBuf;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Args {
    pub lang: Option<String>,
    /// rustyfiles' `theme` setting; used while its settings.toml can't be found.
    pub theme: Option<String>,
    /// The folder the first terminal and the file tree start in.
    pub cwd: Option<PathBuf>,
}

pub fn parse(args: impl IntoIterator<Item = String>) -> Args {
    let mut out = Args::default();
    let mut it = args.into_iter().peekable();
    while let Some(a) = it.next() {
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
}
