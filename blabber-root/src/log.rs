use std::fmt::Display;
use std::fs::File;
use std::io;
use std::os::fd::AsFd;
use std::os::unix::fs::MetadataExt;
use std::sync::OnceLock;

fn line(journal: bool, level: u8, message: impl Display) -> String {
    let message = message.to_string();
    if !journal {
        return message;
    }
    if message.is_empty() {
        return format!("<{level}>");
    }
    message.lines().map(|line| format!("<{level}>{line}")).collect::<Vec<_>>().join("\n")
}

fn is_journal_stream(journal_stream: Option<&str>, device: u64, inode: u64) -> bool {
    let Some((dev, ino)) = journal_stream.and_then(|value| value.split_once(':')) else {
        return false;
    };
    dev.parse() == Ok(device) && ino.parse() == Ok(inode)
}

fn connected(stream: impl AsFd, journal_stream: Option<&str>) -> bool {
    let Ok(fd) = stream.as_fd().try_clone_to_owned() else {
        return false;
    };
    let Ok(metadata) = File::from(fd).metadata() else {
        return false;
    };
    is_journal_stream(journal_stream, metadata.dev(), metadata.ino())
}

fn stdout_journal() -> bool {
    static JOURNAL: OnceLock<bool> = OnceLock::new();
    *JOURNAL.get_or_init(|| connected(io::stdout(), std::env::var("JOURNAL_STREAM").ok().as_deref()))
}

fn stderr_journal() -> bool {
    static JOURNAL: OnceLock<bool> = OnceLock::new();
    *JOURNAL.get_or_init(|| connected(io::stderr(), std::env::var("JOURNAL_STREAM").ok().as_deref()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Error,
    Warn,
    Info,
}

pub fn emit(level: Level, message: String) {
    match level {
        Level::Error => error(message),
        Level::Warn => warn(message),
        Level::Info => info(message),
    }
}

pub fn info(message: impl Display) {
    println!("{}", line(stdout_journal(), 6, message));
}

pub fn warn(message: impl Display) {
    eprintln!("{}", line(stderr_journal(), 4, message));
}

pub fn error(message: impl Display) {
    eprintln!("{}", line(stderr_journal(), 3, message));
}

#[cfg(test)]
#[path = "unit_tests/log.rs"]
mod tests;
