use std::path::PathBuf;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const NAME: &str = env!("CARGO_PKG_NAME");
pub const DESCRIPTION: &str = env!("CARGO_PKG_DESCRIPTION");

#[derive(Debug, PartialEq, Eq)]
pub enum CliAction {
    Help,
    Version,
    Run(CliOptions),
}

#[derive(Debug, Default, PartialEq, Eq, Clone)]
pub struct CliOptions {
    pub music_dir: Option<PathBuf>,
    pub play_file: Option<PathBuf>,
}

impl CliOptions {
    /// Parse the command line; a usage error is printed and ends the program (exit 2).
    pub fn parse<I, T>(args: I) -> CliAction
    where
        I: IntoIterator<Item = T>,
        T: Into<String>,
    {
        Self::try_parse(args).unwrap_or_else(|message| {
            eprintln!("{}: {}\nTry '{} --help'.", NAME, message, NAME);
            std::process::exit(2);
        })
    }

    fn try_parse<I, T>(args: I) -> Result<CliAction, String>
    where
        I: IntoIterator<Item = T>,
        T: Into<String>,
    {
        let args: Vec<String> = args.into_iter().map(Into::into).collect();
        // Skip program name if present
        let args_slice = if args.is_empty() {
            &args[..]
        } else {
            &args[1..]
        };

        let mut opts = CliOptions::default();
        let mut iter = args_slice.iter().peekable();

        while let Some(arg) = iter.next() {
            match arg.as_str() {
                "-h" | "--help" => return Ok(CliAction::Help),
                "-v" | "-V" | "--version" => return Ok(CliAction::Version),
                "-d" | "--dir" => {
                    let next = iter
                        .next()
                        .ok_or_else(|| format!("{} needs a value", arg))?;
                    opts.music_dir = Some(existing_dir(next)?);
                }
                "-p" | "--play" => {
                    let next = iter
                        .next()
                        .ok_or_else(|| format!("{} needs a value", arg))?;
                    opts.play_file = Some(existing_file(next)?);
                }
                _ if arg.starts_with("--dir=") => {
                    let val = &arg["--dir=".len()..];
                    opts.music_dir = Some(existing_dir(val)?);
                }
                _ if arg.starts_with("--play=") => {
                    let val = &arg["--play=".len()..];
                    opts.play_file = Some(existing_file(val)?);
                }
                _ if !arg.starts_with('-') => {
                    let path = PathBuf::from(arg);
                    if path.is_dir() {
                        opts.music_dir = Some(path);
                    } else if path.is_file() {
                        opts.play_file = Some(path);
                    } else {
                        return Err(format!("no such file or directory: {}", arg));
                    }
                }
                _ => {
                    return Err(format!("unknown option: {}", arg));
                }
            }
        }

        Ok(CliAction::Run(opts))
    }
}

fn existing_dir(arg: &str) -> Result<PathBuf, String> {
    let path = PathBuf::from(arg);
    if path.is_dir() {
        Ok(path)
    } else {
        Err(format!("not a directory: {}", arg))
    }
}

fn existing_file(arg: &str) -> Result<PathBuf, String> {
    let path = PathBuf::from(arg);
    if path.is_file() {
        Ok(path)
    } else {
        Err(format!("not a file: {}", arg))
    }
}

pub fn print_help() {
    println!(
        "{name} {version} - {description}\n\
        \n\
        USAGE:\n    \
            {name} [OPTIONS] [PATH]\n\
        \n\
        ARGS:\n    \
            <PATH>               Path to a music directory or audio file to play directly\n\
        \n\
        OPTIONS:\n    \
            -d, --dir <DIR>      Open {name} with the specified music library directory\n    \
            -p, --play <FILE>    Directly play the specified audio file on startup\n    \
            -h, --help           Print help information\n    \
            -v, -V, --version    Print version information\n\
        \n\
        KEYBOARD SHORTCUTS:\n    \
            F2-F6                Switch views (Queue, Library, Track, Search, Help)\n    \
            Space                Play / Pause\n    \
            Left / Right (h/l)   Previous / next track\n    \
            a / d                Seek backward / forward 5s\n    \
            Up / Down (j/k)      Navigate lists / tracks\n    \
            Enter                Play selected track / expand folder\n    \
            Shift+Enter          Play next\n    \
            Delete               Remove selected track from queue\n    \
            Tab                  Cycle active panels\n    \
            v                    Toggle visualizer mode\n    \
            s                    Toggle shuffle mode\n    \
            r                    Cycle repeat mode (Off, Track, Queue)\n    \
            + / -                Adjust volume\n    \
            q, Ctrl+C            Quit\n",
        name = NAME,
        version = VERSION,
        description = DESCRIPTION
    );
}

pub fn print_version() {
    println!("{} {}", NAME, VERSION);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_cli_help() {
        assert_eq!(CliOptions::parse(vec!["mixed", "--help"]), CliAction::Help);
        assert_eq!(CliOptions::parse(vec!["mixed", "-h"]), CliAction::Help);
    }

    #[test]
    fn test_cli_version() {
        assert_eq!(
            CliOptions::parse(vec!["mixed", "--version"]),
            CliAction::Version
        );
        assert_eq!(CliOptions::parse(vec!["mixed", "-v"]), CliAction::Version);
        assert_eq!(CliOptions::parse(vec!["mixed", "-V"]), CliAction::Version);
    }

    #[test]
    fn test_cli_dir_flag() {
        assert_eq!(
            CliOptions::parse(vec!["mixed", "--dir", env!("CARGO_MANIFEST_DIR")]),
            CliAction::Run(CliOptions {
                music_dir: Some(PathBuf::from(env!("CARGO_MANIFEST_DIR"))),
                play_file: None,
            })
        );
    }

    #[test]
    fn test_cli_play_flag() {
        let file = concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml");
        assert_eq!(
            CliOptions::parse(vec!["mixed", "--play", file]),
            CliAction::Run(CliOptions {
                music_dir: None,
                play_file: Some(PathBuf::from(file)),
            })
        );
    }

    #[test]
    fn test_cli_flag_without_value_is_an_error() {
        assert!(CliOptions::try_parse(vec!["mixed", "-d"]).is_err());
        assert!(CliOptions::try_parse(vec!["mixed", "--play"]).is_err());
    }

    #[test]
    fn test_cli_dir_and_play_must_exist() {
        let manifest = concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml");
        assert!(CliOptions::try_parse(vec!["mixed", "-d", "/no/such/dir"]).is_err());
        assert!(CliOptions::try_parse(vec!["mixed", "--dir=/no/such/dir"]).is_err());
        assert!(CliOptions::try_parse(vec!["mixed", "-d", manifest]).is_err());
        assert!(CliOptions::try_parse(vec!["mixed", "-p", "/no/such/file.mp3"]).is_err());
        assert!(CliOptions::try_parse(vec!["mixed", "--play=/no/such/file.mp3"]).is_err());
        assert!(CliOptions::try_parse(vec!["mixed", "-p", env!("CARGO_MANIFEST_DIR")]).is_err());
    }

    #[test]
    fn test_cli_missing_path_is_an_error() {
        assert!(CliOptions::try_parse(vec!["mixed", "/no/such/path.mp3"]).is_err());
        assert!(CliOptions::try_parse(vec!["mixed", "--bogus"]).is_err());
    }
}
